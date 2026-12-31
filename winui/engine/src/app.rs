use anyhow::{Context, Result, anyhow, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{
    ImageEncoder,
    codecs::{
        jpeg::JpegEncoder,
        png::{CompressionType, FilterType, PngEncoder},
    },
};
use rusty_photos_engine::{
    catalog::{self, Analysis, Groups, Match, Photo, Pick},
    export::{self, Output},
    job::{Log, Progress},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs::File,
    io::BufReader,
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    sync::Arc,
    thread::{self, JoinHandle},
};
use windows_sys::Win32::{
    Storage::FileSystem::{FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW},
    System::WindowsProgramming::DRIVE_REMOTE,
};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request {
    Import {
        paths: Vec<PathBuf>,
        recursive: bool,
        mode: usize,
    },
    Regroup {
        mode: usize,
    },
    Thumbnails {
        ids: Vec<usize>,
    },
    Preview {
        id: usize,
    },
    Mark {
        id: usize,
        pick: Pick,
    },
    Suggest {
        singles: bool,
    },
    Undo,
    ClearMarks,
    Reset,
    Save {
        folder: PathBuf,
    },
    Restore {
        path: PathBuf,
    },
    Export {
        folder: PathBuf,
        columns: Option<usize>,
    },
    Poll,
    Cancel,
}

enum Completion {
    Import(Analysis),
    Export(Log),
}

struct Worker {
    progress: Arc<Progress>,
    task: JoinHandle<Result<Completion>>,
}

#[derive(Default)]
pub struct Engine {
    photos: Vec<Arc<Photo>>,
    groups: Groups,
    picks: Vec<Pick>,
    saved: Vec<Pick>,
    history: VecDeque<Vec<(usize, Pick)>>,
    log: Log,
    worker: Option<Worker>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.progress.cancel();
            let _ = worker.task.join();
        }
    }
}

fn match_mode(index: usize) -> Result<Match> {
    Match::ALL
        .get(index)
        .copied()
        .context("Choose a matching mode.")
}

fn local_metadata(path: &Path) -> Result<std::fs::Metadata> {
    ensure!(
        crate::store::local(path)
            && !path.components().any(|part| part == Component::ParentDir)
            && path.file_name().is_some(),
        "Choose a file or photo folder on a local drive, not a drive root."
    );
    let drive = [u16::from(path.as_os_str().as_encoded_bytes()[0]), 58, 92, 0];
    ensure!(
        unsafe { GetDriveTypeW(drive.as_ptr()) } != DRIVE_REMOTE,
        "Choose a local drive."
    );
    let mut selected = None;
    for part in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let meta = part
            .symlink_metadata()
            .with_context(|| format!("Cannot read {}", part.display()))?;
        ensure!(
            (meta.is_file() || meta.is_dir())
                && meta.file_attributes() & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_REPARSE_POINT)
                    == 0,
            "Choose local files and folders, not links or online-only placeholders."
        );
        selected = Some(meta);
    }
    selected.context("Choose a file or folder.")
}

fn direct_inputs(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    ensure!(
        (1..=catalog::MAX_PHOTOS).contains(&paths.len()),
        "Choose 1–2,000 photos or folders."
    );
    let mut files = Vec::new();
    for path in paths {
        let meta = local_metadata(path)?;
        if meta.is_file() {
            ensure!(
                (1..=96 << 20).contains(&meta.len())
                    && path.extension().is_some_and(|ext| catalog::FORMATS
                        .iter()
                        .any(|suffix| ext.eq_ignore_ascii_case(suffix))),
                "Choose supported photos up to 96 MiB: {}",
                path.display()
            );
            files.push(path.clone());
        }
    }
    Ok(files)
}

fn check_photo_format(path: &Path) -> Result<()> {
    let extension = path.extension().context("Missing photo extension.")?;
    let expected = if extension.eq_ignore_ascii_case("jfif") {
        image::ImageFormat::Jpeg
    } else {
        image::ImageFormat::from_extension(extension).context("Unsupported photo format.")?
    };
    let reader =
        image::ImageReader::new(BufReader::new(File::open(path)?)).with_guessed_format()?;
    ensure!(
        reader.format() == Some(expected),
        "The image does not match its file extension: {}. Table unchanged.",
        path.display()
    );
    Ok(())
}

impl Engine {
    fn photo(&self, id: usize) -> Result<&Photo> {
        self.photos
            .get(id)
            .map(AsRef::as_ref)
            .context("Select a photo in this table.")
    }

    fn change(&mut self, changes: Vec<(usize, Pick)>) {
        let mut previous = Vec::new();
        for (id, pick) in changes {
            if self.picks[id] != pick {
                previous.push((id, std::mem::replace(&mut self.picks[id], pick)));
            }
        }
        if !previous.is_empty() {
            if self.history.len() == 128 {
                self.history.pop_front();
            }
            self.history.push_back(previous);
        }
    }

    fn table(&self) -> Value {
        let photos: Vec<_> = self.groups.order.iter().map(|&id| {
            let photo = &self.photos[id];
            let (stack, rank) = self.groups.locations[id];
            json!({
                "id": id, "name": photo.name, "path": photo.path.to_string_lossy(),
                "width": photo.width, "height": photo.height, "bytes": photo.bytes,
                "stack": stack + 1, "rank": rank + 1, "count": self.groups.stacks[stack].len(),
                "exact": self.groups.exact[id], "score": photo.quality.score,
                "focus": photo.quality.focus, "soft": photo.quality.soft(), "clipped": photo.quality.clipped,
                "contrast": photo.quality.contrast, "pick": self.picks[id].label()
            })
        }).collect();
        json!({
            "photos": photos, "stacks": self.groups.stacks.len(), "undo": !self.history.is_empty(),
            "dirty": self.saved != self.picks, "running": false,
            "summary": self.log.summary, "issues": self.log.issues, "failed": self.log.failed
        })
    }

    fn start(
        &mut self,
        work: impl FnOnce(&Progress) -> Result<Completion> + Send + 'static,
    ) -> Result<Value> {
        let progress = Arc::<Progress>::default();
        let reporter = progress.clone();
        let task = thread::Builder::new()
            .name("Photo review".into())
            .spawn(move || work(&reporter))?;
        self.worker = Some(Worker { progress, task });
        Ok(json!({"running": true, "summary": "Preparing…"}))
    }

    fn finish(&mut self) -> Result<Value> {
        let worker = self.worker.take().context("No operation in progress.")?;
        let result = worker
            .task
            .join()
            .map_err(|_| anyhow!("Could not finish. Try fewer photos."))??;
        match result {
            Completion::Import(_) if worker.progress.cancelled() => {
                self.log = Log {
                    summary: "Table and marks unchanged.".into(),
                    ..Log::default()
                };
            }
            Completion::Import(analysis) => {
                self.photos = analysis.photos;
                self.groups = analysis.groups;
                self.picks.resize(self.photos.len(), Pick::Unmarked);
                self.saved.resize(self.photos.len(), Pick::Unmarked);
                self.log = analysis.log;
            }
            Completion::Export(log) => self.log = log,
        }
        if worker.progress.cancelled() {
            self.log.summary.insert_str(0, "Stopped · ");
        }
        Ok(self.table())
    }

    pub fn handle(&mut self, request: &Value) -> Result<Value> {
        use Request::*;
        let command = serde_json::from_value(request.clone())?;
        if let Some(worker) = self.worker.as_ref() {
            ensure!(
                matches!(command, Poll | Cancel),
                "Wait for the current operation to finish."
            );
            if matches!(command, Cancel) {
                worker.progress.cancel();
            }
            return if worker.task.is_finished() {
                self.finish()
            } else {
                Ok(json!({"running":true, "summary":worker.progress.status()}))
            };
        }
        match command {
            Import {
                paths,
                recursive,
                mode,
            } => {
                let direct = direct_inputs(&paths)?;
                let previous = self.photos.clone();
                let mode = match_mode(mode)?;
                return self.start(move |progress| {
                    for path in &direct {
                        if progress.cancelled() {
                            break;
                        }
                        check_photo_format(path)?;
                        if let Some(known) = previous.iter().find(|photo| photo.path == *path) {
                            known.verified()?;
                        }
                    }
                    let provisional = catalog::analyze(previous, paths, recursive, mode, progress);
                    // A folder can contain non-images. Every individually selected file must decode.
                    if !progress.cancelled() {
                        for path in direct {
                            ensure!(provisional.photos.iter().any(|photo|photo.path == path),
                                "Could not import {}. Check its format, dimensions (48 MP) and the 2,000-photo limit. Table unchanged.",path.display());
                        }
                    }
                    Ok(Completion::Import(provisional))
                });
            }
            Regroup { mode } => self.groups = Groups::build(&self.photos, match_mode(mode)?),
            Thumbnails { ids } => {
                ensure!(ids.len() <= 36, "Choose a smaller page.");
                let mut images = Vec::new();
                for id in ids {
                    let mut bytes = Vec::new();
                    JpegEncoder::new_with_quality(&mut bytes, 89)
                        .encode_image(&self.photo(id)?.thumb)?;
                    images.push(json!({"id":id, "image":STANDARD.encode(bytes)}));
                }
                return Ok(Value::Array(images));
            }
            Preview { id } => {
                let image = self.photo(id)?.preview()?;
                let mut bytes = Vec::new();
                PngEncoder::new_with_quality(
                    &mut bytes,
                    CompressionType::Fast,
                    FilterType::Adaptive,
                )
                .write_image(
                    &image,
                    image.width(),
                    image.height(),
                    image::ExtendedColorType::Rgb8,
                )?;
                return Ok(json!({ "image": STANDARD.encode(bytes) }));
            }
            Mark { id, pick } => {
                self.photo(id)?;
                self.change(vec![(id, pick)]);
            }
            Suggest { singles } => {
                let changes = self.groups.suggestions(&self.picks, singles);
                self.log = Log {
                    summary: format!(
                        "{} suggested keepers · review before copying",
                        changes.len()
                    ),
                    ..Log::default()
                };
                self.change(changes);
            }
            Undo => {
                let previous = self.history.pop_back().context("Nothing to undo.")?;
                let focus = previous[0].0;
                for (id, pick) in previous.into_iter().rev() {
                    self.picks[id] = pick;
                }
                let mut state = self.table();
                state["focus"] = json!(focus);
                return Ok(state);
            }
            ClearMarks => self.change(
                (0..self.picks.len())
                    .map(|id| (id, Pick::Unmarked))
                    .collect(),
            ),
            Reset => *self = Self::default(),
            Save { folder } => {
                ensure!(!self.photos.is_empty(), "Add photos first.");
                ensure!(
                    local_metadata(&folder)?.is_dir(),
                    "Choose a local review folder."
                );
                let path = export::save_decisions(&folder, &self.photos, &self.picks)?;
                self.saved.clone_from(&self.picks);
                self.log = Log {
                    summary: format!("Saved {}", path.display()),
                    ..Log::default()
                };
            }
            Restore { path } => {
                ensure!(
                    local_metadata(&path)?.is_file()
                        && path
                            .extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("json")),
                    "Choose a local Photos review JSON file."
                );
                let (changes, log) = export::restore_decisions(&path, &self.photos)?;
                self.change(changes);
                self.log = log;
            }
            Export { folder, columns } => {
                ensure!(
                    local_metadata(&folder)?.is_dir(),
                    "Choose a local output folder."
                );
                let keepers: Vec<_> = self
                    .groups
                    .order
                    .iter()
                    .filter(|&&id| self.picks[id] == Pick::Keep)
                    .map(|&id| self.photos[id].clone())
                    .collect();
                ensure!(
                    !keepers.is_empty(),
                    "Mark some photos Keep before exporting."
                );
                let output = columns.map_or(Output::Originals, Output::Sheets);
                return self.start(move |progress| {
                    Ok(Completion::Export(export::export(
                        &keepers, &folder, output, progress,
                    )?))
                });
            }
            Poll | Cancel => {}
        }
        Ok(self.table())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};
    use std::fs;

    fn fixture() -> Result<(tempfile::TempDir, Engine)> {
        let root = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let a = root.path().join("a.png");
        let b = root.path().join("b.png");
        RgbImage::from_fn(80, 60, |x, y| {
            Rgb([if (x + y) % 2 == 0 { 32 } else { 242 }, 92, 75])
        })
        .save(&a)?;
        fs::copy(&a, &b)?;
        fs::write(root.path().join("broken.png"), b"fixture")?;
        let mut engine = Engine::default();
        engine.handle(&json!({"op":"import", "paths":[root.path()],"recursive":false,"mode":2}))?;
        engine.finish()?;
        Ok((root, engine))
    }

    #[test]
    fn duplicate_stack_suggestions_skip_reviewed_groups_and_allow_undo() -> Result<()> {
        let (_dir, mut engine) = fixture()?;
        let state = engine.table();
        assert_eq!(state["failed"], 1);
        assert_eq!(state["photos"][0]["exact"], 2);
        engine.handle(&json!({"op":"mark","id":1,"pick":"Pass"}))?;
        let suggest = json!({"op":"suggest","singles":false});
        assert_eq!(engine.handle(&suggest)?["photos"][0]["pick"], "Unmarked");
        assert_eq!(engine.handle(&json!({"op":"undo"}))?["dirty"], false);
        assert_eq!(engine.handle(&suggest)?["photos"][0]["pick"], "Keep");
        assert!(
            engine
                .handle(&json!({"op":"mark","id":9,"pick":"Keep"}))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn copy_never_clobbers_or_trusts_changed_files() -> Result<()> {
        let (dir, mut engine) = fixture()?;
        engine.handle(&json!({"op":"mark","id":0,"pick":"Keep"}))?;
        let export = json!({"op":"export","folder":dir.path()});
        engine.handle(&export)?;
        assert_eq!(engine.finish()?["failed"], 0);
        let source = dir.path().join("a.png");
        assert_eq!(fs::read(dir.path().join("a (2).png"))?, fs::read(&source)?);
        fs::write(&source, b"new source")?;
        assert!(engine.handle(&json!({"op":"preview","id":0})).is_err());
        engine.handle(&export)?;
        assert_eq!(engine.finish()?["failed"], 1);
        assert!(!dir.path().join("a (3).png").exists());
        Ok(())
    }

    #[test]
    fn review_restores_marks_and_sheet_export_is_a_real_image() -> Result<()> {
        let (dir, mut engine) = fixture()?;
        engine.handle(&json!({"op":"mark","id":0,"pick":"Keep"}))?;
        engine.handle(&json!({"op":"save","folder":dir.path()}))?;
        engine.handle(&json!({"op":"undo"}))?;
        engine.handle(&json!({"op":"restore","path":dir.path().join("Photo review.json")}))?;
        assert_eq!(engine.picks, [Pick::Keep, Pick::Unmarked]);
        engine.handle(&json!({"op":"export","folder":dir.path(),"columns":3}))?;
        engine.finish()?;
        assert_eq!(
            image::image_dimensions(dir.path().join("Keepers-001.jpg"))?,
            (824, 298)
        );
        Ok(())
    }

    #[test]
    fn rejected_selection_keeps_existing_marks_and_clear_is_one_undo() -> Result<()> {
        let (dir, mut engine) = fixture()?;
        engine.handle(&json!({"op":"mark","id":1,"pick":"Keep"}))?;
        let next = dir.path().join("extra.png");
        fs::copy(dir.path().join("a.png"), &next)?;
        engine.handle(&json!({"op":"import","paths":[next,dir.path().join("broken.png")],"recursive":false,"mode":1}))?;
        assert!(engine.finish().is_err());
        assert_eq!(engine.picks, [Pick::Unmarked, Pick::Keep]);
        engine.handle(&json!({"op":"clear_marks"}))?;
        assert_eq!(engine.picks, [Pick::Unmarked; 2]);
        assert_eq!(engine.handle(&json!({"op":"undo"}))?["focus"], 1);
        assert_eq!(engine.picks, [Pick::Unmarked, Pick::Keep]);
        Ok(())
    }

    #[test]
    fn mismatched_or_changed_direct_photos_do_not_replace_a_review() -> Result<()> {
        let (dir, mut engine) = fixture()?;
        let source = dir.path().join("a.png");
        let wrong = dir.path().join("wrong.jpg");
        fs::copy(&source, &wrong)?;
        engine.handle(&json!({"op":"mark","id":0,"pick":"Keep"}))?;
        for path in [wrong, source.clone()] {
            if path == source {
                RgbImage::new(20, 20).save(&source)?;
            }
            engine.handle(&json!({"op":"import","paths":[path],"recursive":true,"mode":1}))?;
            assert!(engine.finish().is_err());
            assert_eq!(engine.picks, [Pick::Keep, Pick::Unmarked]);
            assert!(engine.table()["dirty"].as_bool().unwrap());
        }
        Ok(())
    }

    #[test]
    fn shallow_scan_and_cancel_do_not_commit_nested_photos() -> Result<()> {
        let (dir, mut engine) = fixture()?;
        let nested = dir.path().join("subfolder");
        fs::create_dir(&nested)?;
        fs::copy(dir.path().join("a.png"), nested.join("other.png"))?;
        let mut import = json!({"op":"import","paths":[dir.path()],"recursive":false,"mode":2});
        engine.handle(&import)?;
        engine.finish()?;
        assert_eq!(engine.photos.len(), 2);
        import["recursive"] = json!(true);
        engine.handle(&import)?;
        engine.worker.as_ref().unwrap().progress.cancel();
        engine.finish()?;
        assert_eq!(engine.photos.len(), 2);
        engine.handle(&import)?;
        engine.finish()?;
        assert_eq!(engine.photos.len(), 3);
        Ok(())
    }
}
