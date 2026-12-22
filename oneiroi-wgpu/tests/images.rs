//! Loading the image files materials read, which needs no GPU.

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime},
};

use oneiroi_core::material::ColorSpace;
use oneiroi_wgpu::images::{ImageLoader, WATCH_INTERVAL};

/// Writes a PNG of one pixel of `color` to `path`, saved at `saved`.
fn save(path: &std::path::Path, color: [u8; 4], saved: SystemTime) {
    image::RgbaImage::from_pixel(1, 1, image::Rgba(color))
        .save(path)
        .unwrap();
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(saved)
        .unwrap();
}

/// A file is decoded on the loader's thread, which wakes the host, and
/// again whenever it is saved, until then never again.
#[test]
fn a_file_is_loaded_again_when_it_is_saved() {
    let dir = std::env::temp_dir().join(format!("oneiroi-images-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("tile.png");
    let start = SystemTime::now() - Duration::from_secs(60);
    save(&path, [255, 0, 0, 255], start);

    let wakes = Arc::new(AtomicUsize::new(0));
    let woken = wakes.clone();
    let loader = ImageLoader::new(move || {
        woken.fetch_add(1, Ordering::SeqCst);
    });
    loader.load(path.clone(), ColorSpace::Srgb);
    let first = loader.wait(Duration::from_secs(10)).expect("decoded");
    assert_eq!(first.path, path);
    assert_eq!(first.image.unwrap().pixels, [255, 0, 0, 255]);

    // Nothing changed: it is not decoded again.
    assert!(loader.wait(WATCH_INTERVAL * 3).is_none());

    save(&path, [0, 0, 255, 255], start + Duration::from_secs(1));
    let saved = loader.wait(Duration::from_secs(10)).expect("decoded again");
    assert_eq!(saved.image.unwrap().pixels, [0, 0, 255, 255]);

    // A file which is not there says so, and comes back once it is.
    let missing = dir.join("missing.png");
    loader.load(missing.clone(), ColorSpace::Linear);
    let error = loader.wait(Duration::from_secs(10)).expect("tried");
    assert!(error.image.is_err());
    save(&missing, [0, 255, 0, 255], start);
    let found = loader.wait(Duration::from_secs(10)).expect("found");
    assert_eq!(found.path, missing);
    assert_eq!(found.color, ColorSpace::Linear);
    assert_eq!(found.image.unwrap().pixels, [0, 255, 0, 255]);

    // Once for each of the four. The host is woken after the image is handed
    // over, so only without its thread is the last one sure to be counted.
    drop(loader);
    assert_eq!(wakes.load(Ordering::SeqCst), 4);
    std::fs::remove_dir_all(&dir).unwrap();
}
