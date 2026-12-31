use ab_glyph::{Font, FontRef, PxScale, ScaleFont, point};
use anyhow::{Context, Result, ensure};
use image::{Rgb, RgbImage, codecs::jpeg::JpegEncoder, imageops};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    ffi::OsString,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
};
use tempfile::NamedTempFile;

use crate::{
    catalog::{MAX_PHOTOS, Photo, Pick, read_capped},
    job::{Log, Progress},
};

#[derive(Clone, Copy)]
pub enum Output {
    Originals,
    Sheets(usize),
}

fn publish(dir: &Path, name: &Path, bytes: &[u8]) -> Result<PathBuf> {
    let mut tmp = NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    for number in 1..=10_000 {
        let mut candidate = OsString::from(name.file_stem().context("Missing file name")?);
        if number > 1 {
            candidate.push(format!(" ({number})"));
        }
        if let Some(ext) = name.extension() {
            candidate.push(".");
            candidate.push(ext);
        }
        let target = dir.join(candidate);
        match tmp.persist_noclobber(&target) {
            Ok(_) => return Ok(target),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => tmp = error.file,
            Err(error) => return Err(error.error.into()),
        }
    }
    anyhow::bail!("Too many name conflicts. Choose a new folder.")
}

fn label(
    img: &mut RgbImage,
    font: &FontRef<'_>,
    at: (u32, u32),
    width: u32,
    size: f32,
    text: &str,
) {
    let scale = font.as_scaled(PxScale::from(size));
    let mut x = at.0 as f32;
    for c in text.chars() {
        let mut glyph = scale.scaled_glyph(c);
        let advance = scale.h_advance(glyph.id);
        if x + advance > (at.0 + width) as f32 {
            break;
        }
        glyph.position = point(x, at.1 as f32 + scale.ascent());
        x += advance;
        if let Some(outline) = font.outline_glyph(glyph) {
            let min = outline.px_bounds().min;
            outline.draw(|dx, dy, a| {
                let x = min.x as i32 + dx as i32;
                let y = min.y as i32 + dy as i32;
                if let Some(pixel) = img.get_pixel_mut_checked(x as u32, y as u32) {
                    for (v, ink) in pixel.0.iter_mut().zip([19., 34., 54.]) {
                        *v = (ink * a + f32::from(*v) * (1. - a)) as u8;
                    }
                }
            });
        }
    }
}

fn contact_sheet(
    photos: &[Arc<Photo>],
    columns: usize,
    page: usize,
    total: usize,
) -> Result<Vec<u8>> {
    let font = FontRef::try_from_slice(epaint_default_fonts::HACK_REGULAR)?;
    let width = columns as u32 * 268 + 20;
    let height = 76 + photos.len().div_ceil(columns) as u32 * 222;
    let mut sheet = RgbImage::from_pixel(width, height, Rgb([246, 247, 250]));
    label(
        &mut sheet,
        &font,
        (20, 16),
        width - 40,
        26.,
        &format!("KEEPERS   /   {page} of {total}"),
    );
    for (i, photo) in photos.iter().enumerate() {
        let x = 20 + (i % columns) as u32 * 268;
        let y = 60 + (i / columns) as u32 * 222;
        let thumb = &photo.thumb;
        imageops::replace(
            &mut sheet,
            thumb,
            (x + (248 - thumb.width()) / 2).into(),
            (y + (160 - thumb.height()) / 2).into(),
        );
        label(&mut sheet, &font, (x, y + 167), 248, 16., &photo.name);
        label(
            &mut sheet,
            &font,
            (x, y + 186),
            248,
            14.,
            &format!(
                "{} x {}   /   {} pts",
                photo.width, photo.height, photo.quality.score
            ),
        );
    }
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, 94).encode_image(&sheet)?;
    Ok(bytes)
}

pub fn export(
    selected: &[Arc<Photo>],
    dir: &Path,
    output: Output,
    progress: &Progress,
) -> Result<Log> {
    ensure!(dir.is_dir(), "Choose an existing destination folder");
    ensure!(!selected.is_empty(), "No keepers selected");
    let chunk = match output {
        Output::Originals => 1,
        Output::Sheets(n) => n.clamp(2, 6) * 5,
    };
    let total = selected.len().div_ceil(chunk);
    let mut log = Log::default();
    let mut written = 0;
    for (i, batch) in selected.chunks(chunk).enumerate() {
        if progress.cancelled() {
            break;
        }
        progress.post(format!("Writing {} of {total}", i + 1));
        let (name, data) = match output {
            Output::Originals => (batch[0].path.clone(), batch[0].verified()),
            Output::Sheets(cols) => (
                PathBuf::from(format!("Keepers-{:03}.jpg", i + 1)),
                contact_sheet(batch, cols.clamp(2, 6), i + 1, total),
            ),
        };
        match data.and_then(|bytes| publish(dir, &name, &bytes)) {
            Ok(_) => written += 1,
            Err(e) => log.issue(format!("{} • {e:#}", name.display())),
        }
    }
    log.summary = format!("Wrote {written} of {total} to {}", dir.display());
    Ok(log)
}

#[derive(Serialize, Deserialize)]
struct Decision {
    file: PathBuf,
    digest: String,
    pick: Pick,
}

pub fn save_decisions(dir: &Path, photos: &[Arc<Photo>], picks: &[Pick]) -> Result<PathBuf> {
    let list: Vec<_> = photos
        .iter()
        .zip(picks)
        .map(|(p, &pick)| Decision {
            file: p.path.clone(),
            digest: p.digest.to_string(),
            pick,
        })
        .collect();
    let bytes = serde_json::to_vec_pretty(&list)?;
    ensure!(bytes.len() <= 8 << 20, "Review file would exceed 8 MiB");
    publish(dir, Path::new("Photo review.json"), &bytes)
}

pub fn restore_decisions(path: &Path, photos: &[Arc<Photo>]) -> Result<(Vec<(usize, Pick)>, Log)> {
    let bytes = read_capped(path, 8 << 20)?;
    let list: Vec<Decision> =
        serde_json::from_slice(&bytes).context("Not a Photos review JSON file")?;
    ensure!(list.len() <= MAX_PHOTOS, "Too many decisions");
    let index: HashMap<_, _> = photos
        .iter()
        .enumerate()
        .map(|(i, p)| (&p.path, i))
        .collect();
    let mut changes = Vec::new();
    let mut log = Log::default();
    // Never open a path supplied by a review file.
    for d in list {
        if let Some(&id) = index.get(&d.file)
            && photos[id].digest.to_string() == d.digest
        {
            changes.push((id, d.pick));
        } else {
            log.issue(format!(
                "Missing from table or changed: {}",
                d.file.display()
            ));
        }
    }
    log.summary = format!("Matched {} review records", changes.len());
    Ok((changes, log))
}
