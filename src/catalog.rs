use anyhow::{Context, Result, ensure};
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, RgbImage, imageops::FilterType};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::Arc,
};
use walkdir::WalkDir;

use crate::job::{Log, Progress};

pub const MAX_PHOTOS: usize = 2000;
pub const FORMATS: &[&str] = &[
    "jpg", "jpeg", "jfif", "png", "gif", "bmp", "webp", "tif", "tiff",
];
const MAX_FILE: u64 = 96 << 20;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pick {
    #[default]
    Unmarked,
    Keep,
    Pass,
}

impl Pick {
    pub fn label(self) -> &'static str {
        match self {
            Self::Unmarked => "Unmarked",
            Self::Keep => "Keep",
            Self::Pass => "Pass",
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Match {
    Exact,
    Tight,
    #[default]
    Balanced,
    Loose,
}

impl Match {
    pub const ALL: [Self; 4] = [Self::Exact, Self::Tight, Self::Balanced, Self::Loose];

    pub fn name(self) -> &'static str {
        match self {
            Self::Exact => "Exact only",
            Self::Tight => "Strict",
            Self::Balanced => "Balanced",
            Self::Loose => "Broad",
        }
    }
}

pub struct Photo {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
    pub digest: blake3::Hash,
    pub width: u32,
    pub height: u32,
    pub thumb: RgbImage,
    pub quality: Quality,
    fingerprint: Fingerprint,
}

impl Photo {
    fn read(path: PathBuf) -> Result<Self> {
        let bytes = read_capped(&path, MAX_FILE)?;
        let digest = blake3::hash(&bytes);
        let size = bytes.len() as u64;
        let image = decode(bytes)?;
        let (width, height) = (image.width(), image.height());
        let small = DynamicImage::ImageRgb8(review_pixels(image, 960));
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let quality = Quality::measure(&small, width * height);
        Ok(Self {
            path,
            name,
            bytes: size,
            digest,
            width,
            height,
            quality,
            thumb: small.resize(248, 160, FilterType::Triangle).into_rgb8(),
            fingerprint: Fingerprint::new(&small),
        })
    }

    pub fn verified(&self) -> Result<Vec<u8>> {
        let bytes = read_capped(&self.path, MAX_FILE)?;
        ensure!(
            self.digest == blake3::hash(&bytes),
            "File changed since import. Start a new table to review it again."
        );
        Ok(bytes)
    }

    pub fn preview(&self) -> Result<RgbImage> {
        Ok(review_pixels(decode(self.verified()?)?, 2400))
    }
}

fn review_pixels(mut image: DynamicImage, edge: u32) -> RgbImage {
    if image.width().max(image.height()) > edge {
        image = image.thumbnail(edge, edge);
    }
    if !image.color().has_alpha() {
        return image.into_rgb8();
    }
    // Hidden RGB under a transparent pixel must not influence focus or similarity.
    let mut result = RgbImage::new(image.width(), image.height());
    for (out, src) in result.pixels_mut().zip(image.into_rgba8().pixels()) {
        let a = u16::from(src[3]);
        out.0 = std::array::from_fn(|i| (255 - (255 - u16::from(src[i])) * a / 255) as u8);
    }
    result
}

pub fn read_capped(path: &Path, max: u64) -> Result<Vec<u8>> {
    let file = File::open(path).context("Cannot open file")?;
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "Not a regular file");
    ensure!(meta.len() <= max, "Larger than {} MiB", max >> 20);
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(max + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= max, "File grew while reading");
    Ok(bytes)
}

fn decode(bytes: Vec<u8>) -> Result<DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(256 << 20);
    reader.limits(limits);
    let mut decoder = reader
        .into_decoder()
        .context("Unsupported or damaged image")?;
    let (width, height) = decoder.dimensions();
    ensure!(
        width > 0
            && height > 0
            && u64::from(width) * u64::from(height) <= 48_000_000
            && decoder.total_bytes() <= 256 << 20,
        "Empty image or over the 48 MP / 256 MiB limit"
    );
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

pub struct Quality {
    pub focus: f32,
    pub clipped: f32,
    pub contrast: f32,
    pub score: u8,
}

impl Quality {
    pub fn soft(&self) -> bool {
        self.focus < 6.
    }

    fn measure(image: &DynamicImage, pixels: u32) -> Self {
        let gray = image.to_luma8();
        let (w, h) = gray.dimensions();
        let n = f64::from(w * h);
        let (mut sum, mut squares, mut clips, mut edges) = (0., 0., 0., 0.);
        let lum = |x, y| f64::from(gray.get_pixel(x, y)[0]);
        for y in 0..h {
            for x in 0..w {
                let v = lum(x, y);
                sum += v;
                squares += v * v;
                if !(6.0..250.0).contains(&v) {
                    clips += 1.;
                }
                if x > 0 && x + 1 < w && y > 0 && y + 1 < h {
                    let lap =
                        4. * v - lum(x - 1, y) - lum(x + 1, y) - lum(x, y - 1) - lum(x, y + 1);
                    edges += lap * lap;
                }
            }
        }
        let inner = w.saturating_sub(2) * h.saturating_sub(2);
        let focus = (edges / f64::from(inner.max(1))).sqrt() as f32;
        let clipped = (clips / n) as f32;
        let contrast = (squares / n - (sum / n).powi(2)).max(0.).sqrt() as f32;
        let score = 55. * (focus / 32.).sqrt().min(1.)
            + 20. * (1. - clipped)
            + 15. * (contrast / 48.).min(1.)
            + 10. * (pixels as f32 / 12_000_000.).sqrt().min(1.);
        Self {
            focus,
            clipped,
            contrast,
            score: score.round() as u8,
        }
    }
}

struct Fingerprint {
    edges: u64,
    mean: [i16; 3],
    luma: [i16; 64],
    aspect: f32,
}

impl Fingerprint {
    fn new(image: &DynamicImage) -> Self {
        let grid = image.resize_exact(9, 8, FilterType::Triangle);
        let gray = grid.to_luma8();
        let mut edges = 0u64;
        let mut luma = [0; 64];
        for y in 0..8 {
            for x in 0..8 {
                let v = i16::from(gray.get_pixel(x, y)[0]);
                let next = i16::from(gray.get_pixel(x + 1, y)[0]);
                luma[(8 * y + x) as usize] = (v + next) / 2;
                edges = (edges << 1) | u64::from(v > next + 3);
            }
        }
        let avg = luma.iter().sum::<i16>() / 64;
        for v in &mut luma {
            *v -= avg;
        }
        let mean = grid
            .into_rgb8()
            .pixels()
            .fold([0i16; 3], |a, pixel| {
                std::array::from_fn(|i| a[i] + i16::from(pixel[i]))
            })
            .map(|v| v / 72);
        Self {
            edges,
            mean,
            luma,
            aspect: image.width() as f32 / image.height() as f32,
        }
    }

    fn similar(&self, b: &Self, mode: Match) -> bool {
        let (bits, color, deviation, ratio) = match mode {
            Match::Exact => return false,
            Match::Tight => (4, 12, 6, 0.04),
            Match::Balanced => (10, 32, 14, 0.12),
            Match::Loose => (17, 52, 24, 0.22),
        };
        if (self.edges ^ b.edges).count_ones() > bits
            || (self.aspect - b.aspect).abs() > ratio * self.aspect.max(b.aspect)
            || self
                .mean
                .iter()
                .zip(b.mean)
                .any(|(a, b)| (a - b).abs() > color)
        {
            return false;
        }
        let mut sum = 0;
        for (&v, other) in self.luma.iter().zip(b.luma) {
            sum += i32::from(v - other).pow(2);
            if sum > deviation * deviation * 64 {
                return false;
            }
        }
        true
    }
}

#[derive(Default)]
pub struct Groups {
    pub stacks: Vec<Vec<usize>>,
    pub locations: Vec<(usize, usize)>,
    pub order: Vec<usize>,
    pub exact: Vec<usize>,
}

impl Groups {
    pub fn build(photos: &[Arc<Photo>], mode: Match) -> Self {
        let mut stacks: Vec<Vec<usize>> = Vec::new();
        let mut hashes = HashMap::new();
        for (index, photo) in photos.iter().enumerate() {
            let (stack, count) = hashes.entry(photo.digest).or_insert_with(|| {
                // Compare to a fixed anchor, never chain two weak matches.
                let stack = if mode == Match::Exact {
                    None
                } else {
                    stacks
                        .iter()
                        .position(|s| photos[s[0]].fingerprint.similar(&photo.fingerprint, mode))
                };
                (
                    stack.unwrap_or_else(|| {
                        stacks.push(Vec::new());
                        stacks.len() - 1
                    }),
                    0,
                )
            });
            *count += 1;
            stacks[*stack].push(index);
        }
        let mut locations = vec![(0, 0); photos.len()];
        for (i, stack) in stacks.iter_mut().enumerate() {
            stack.sort_by_key(|&p| std::cmp::Reverse(photos[p].quality.score));
            for (rank, &p) in stack.iter().enumerate() {
                locations[p] = (i, rank);
            }
        }
        let order = stacks.iter().flatten().copied().collect();
        let exact = photos.iter().map(|p| hashes[&p.digest].1).collect();
        Self {
            stacks,
            locations,
            order,
            exact,
        }
    }

    pub fn suggestions(&self, picks: &[Pick], include_singles: bool) -> Vec<(usize, Pick)> {
        self.stacks
            .iter()
            .filter(|s| {
                (s.len() > 1 || include_singles) && s.iter().all(|&id| picks[id] == Pick::Unmarked)
            })
            .map(|s| (s[0], Pick::Keep))
            .collect()
    }
}

pub struct Analysis {
    pub photos: Vec<Arc<Photo>>,
    pub groups: Groups,
    pub mode: Match,
    pub log: Log,
}

pub fn analyze(
    mut photos: Vec<Arc<Photo>>,
    paths: Vec<PathBuf>,
    recursive: bool,
    mode: Match,
    progress: &Progress,
) -> Analysis {
    let start = photos.len();
    let mut log = Log::default();
    let mut known: HashSet<_> = photos.iter().map(|p| p.path.clone()).collect();
    let mut pending = Vec::new();
    let mut seen = 0;
    let mut repeats = 0;
    let importing = !paths.is_empty();
    progress.post("Finding images…");
    'roots: for root in paths {
        for entry in WalkDir::new(root)
            .follow_root_links(false)
            .max_depth(if recursive { 48 } else { 1 })
        {
            if progress.cancelled() {
                break 'roots;
            }
            seen += 1;
            if seen > 80_000 || pending.len() + start >= MAX_PHOTOS {
                log.issue("Import stopped at the 2,000-photo or 80,000-entry limit. Work in smaller batches.");
                break 'roots;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    log.issue(e.to_string());
                    continue;
                }
            };
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            if !path
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| FORMATS.iter().any(|e| e.eq_ignore_ascii_case(ext)))
            {
                if entry.depth() == 0 {
                    log.issue(format!("{} • Unsupported file type", path.display()));
                }
                continue;
            }
            if known.insert(path.to_owned()) {
                pending.push(path.to_owned());
            } else {
                repeats += 1;
            }
        }
    }
    pending.sort();
    let total = pending.len();
    for (i, path) in pending.into_iter().enumerate() {
        if progress.cancelled() {
            break;
        }
        progress.post(format!(
            "Analyzing {} of {total}  •  {}",
            i + 1,
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
        let photo = std::panic::catch_unwind(|| Photo::read(path.clone()))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("Decoder failed")));
        match photo {
            Ok(photo) => photos.push(Arc::new(photo)),
            Err(error) => log.issue(format!("{} • {error:#}", path.display())),
        }
    }
    progress.post("Ranking matches…");
    let groups = Groups::build(&photos, mode);
    log.summary = if importing {
        format!(
            "{} added  •  {repeats} already listed",
            photos.len() - start
        )
    } else {
        format!("{} stacks  •  {}", groups.stacks.len(), mode.name())
    };
    Analysis {
        photos,
        groups,
        mode,
        log,
    }
}
