use super::*;
use image::{ImageEncoder, Rgb, RgbImage, Rgba, RgbaImage, codecs::jpeg::JpegEncoder, imageops};
use std::fs;

fn fixture() -> RgbImage {
    RgbImage::from_fn(240, 160, |x, y| {
        let v = if (x / 12 + y / 16) % 2 == 0 { 35 } else { 203 };
        Rgb([v, v + (x / 10) as u8, v + (y / 10) as u8])
    })
}

fn progress() -> Progress {
    Progress::new(&Context::default())
}

#[test]
fn orientation_and_transparency_are_consistent_in_analysis_and_detail() {
    let dir = tempfile::tempdir_in(".").unwrap();
    let mut encoded = Vec::new();
    let mut jpeg = JpegEncoder::new(&mut encoded);
    jpeg.set_exif_metadata(vec![
        73, 73, 42, 0, 8, 0, 0, 0, 1, 0, 18, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0,
    ])
    .unwrap();
    jpeg.encode_image(&fixture()).unwrap();
    fs::write(dir.path().join("portrait.jpg"), &encoded).unwrap();
    RgbaImage::from_fn(120, 100, |x, y| {
        let hidden = u8::from((x + y) % 2 == 0) * 255;
        Rgba([hidden, 0, 0, 0])
    })
    .save(dir.path().join("transparent.png"))
    .unwrap();
    let batch = catalog::analyze(
        Vec::new(),
        vec![dir.path().to_owned()],
        true,
        Match::Balanced,
        &progress(),
    );
    let portrait = &batch.photos[0];
    assert_eq!((portrait.width, portrait.height), (160, 240));
    assert_eq!(portrait.preview().unwrap().dimensions(), (160, 240));
    assert!(portrait.thumb.width() < portrait.thumb.height());
    assert_eq!(portrait.verified().unwrap(), encoded);
    let transparent = &batch.photos[1];
    assert_eq!(transparent.quality.focus, 0.);
    assert!(
        transparent
            .preview()
            .unwrap()
            .pixels()
            .all(|p| p.0 == [255; 3])
    );
}

#[test]
fn stacks_distinguish_exact_from_related_and_rank_blur() {
    let dir = tempfile::tempdir_in(".").unwrap();
    let path = dir.path();
    let source = fixture();
    source.save(path.join("01.png")).unwrap();
    fs::copy(path.join("01.png"), path.join("02.png")).unwrap();
    imageops::brighten(&source, 9)
        .save(path.join("03.png"))
        .unwrap();
    imageops::blur(&source, 4.)
        .save(path.join("04.png"))
        .unwrap();
    RgbImage::from_pixel(180, 120, Rgb([225, 25, 35]))
        .save(path.join("05.png"))
        .unwrap();
    let a = catalog::analyze(
        Vec::new(),
        vec![path.to_owned(), path.join("01.png")],
        true,
        Match::Balanced,
        &progress(),
    );
    assert_eq!(a.photos.len(), 5);
    assert_eq!(a.groups.exact, [2, 2, 1, 1, 1]);
    assert_eq!(a.groups.locations[0].0, a.groups.locations[2].0);
    assert_ne!(a.groups.locations[4].0, a.groups.locations[0].0);
    assert!(a.photos[3].quality.soft());
    assert!(!a.photos[0].quality.soft());
    assert!(a.photos[0].quality.score > a.photos[3].quality.score);
    let exact = Groups::build(&a.photos, Match::Exact);
    assert_eq!(exact.stacks.len(), 4);
    let mut g = Gallery {
        photos: a.photos,
        groups: exact,
        picks: vec![Pick::Unmarked; 5],
        ..Gallery::default()
    };
    g.change(g.groups.suggestions(&g.picks, false));
    assert_eq!(g.picks[0], Pick::Keep);
    assert_eq!(g.picks[1], Pick::Unmarked);
    assert!(g.groups.suggestions(&g.picks, false).is_empty());
    g.undo();
    assert_eq!(g.picks, [Pick::Unmarked; 5]);
    g.change([(1, Pick::Pass)]);
    assert!(g.groups.suggestions(&g.picks, false).is_empty());
    assert_eq!(g.visible(Filter::Pass, "02.", 0), [1]);
}

#[test]
fn bad_files_and_oversized_dimensions_do_not_discard_valid_photos() {
    let dir = tempfile::tempdir_in(".").unwrap();
    let sub = dir.path().join("nested");
    fs::create_dir(&sub).unwrap();
    fixture().save(sub.join("ok.png")).unwrap();
    fs::write(dir.path().join("bad.jpg"), b"not an image").unwrap();
    RgbImage::new(16385, 1)
        .save(dir.path().join("too-wide.png"))
        .unwrap();
    let a = catalog::analyze(
        Vec::new(),
        vec![dir.path().to_owned()],
        false,
        Match::Tight,
        &progress(),
    );
    assert_eq!(a.log.failed, 2);
    assert!(a.photos.is_empty());
    let b = catalog::analyze(
        Vec::new(),
        vec![dir.path().to_owned()],
        true,
        Match::Tight,
        &progress(),
    );
    assert_eq!(b.log.failed, 2);
    assert_eq!(b.photos.len(), 1);
}

#[test]
fn exports_are_non_overwriting_paginated_and_detect_replaced_sources() {
    let dir = tempfile::tempdir_in(".").unwrap();
    let src = dir.path().join("photo.png");
    fixture().save(&src).unwrap();
    let before = fs::read(&src).unwrap();
    let photos = catalog::analyze(
        Vec::new(),
        vec![src.clone()],
        true,
        Match::Exact,
        &progress(),
    )
    .photos;
    let log = export::export(&photos, dir.path(), Output::Originals, &progress()).unwrap();
    assert_eq!(log.failed, 0);
    assert_eq!(fs::read(dir.path().join("photo (2).png")).unwrap(), before);
    assert_eq!(fs::read(&src).unwrap(), before);
    let many = vec![photos[0].clone(); 11];
    let log = export::export(&many, dir.path(), Output::Sheets(2), &progress()).unwrap();
    assert_eq!(log.failed, 0);
    let first = image::open(dir.path().join("Keepers-001.jpg")).unwrap();
    let last = image::open(dir.path().join("Keepers-002.jpg")).unwrap();
    assert!(first.height() > last.height());
    assert_eq!(first.width(), last.width());
    let list = export::save_decisions(dir.path(), &photos, &[Pick::Keep]).unwrap();
    assert_eq!(
        export::restore_decisions(&list, &photos).unwrap().0,
        [(0, Pick::Keep)]
    );
    imageops::brighten(&fixture(), 2).save(&src).unwrap();
    let log = export::export(&photos, dir.path(), Output::Originals, &progress()).unwrap();
    assert_eq!(log.failed, 1);
    assert!(!dir.path().join("photo (3).png").exists());
    let new = catalog::analyze(Vec::new(), vec![src], true, Match::Exact, &progress()).photos;
    let (changes, log) = export::restore_decisions(&list, &new).unwrap();
    assert_eq!(log.failed, 1);
    assert!(changes.is_empty());
    assert!(export::export(&[], dir.path(), Output::Originals, &progress()).is_err());
}
