//! Process-wide weak registry. Decoding and file I/O run on workers without
//! holding the registry lock. Only concurrent requests for the same asset wait.
use super::{
    Arc, DECODE_MAX_HEIGHT, DECODE_MAX_WIDTH, ImageKey, Pixels, Preview, RenderImage, Scene, Size,
    load_or_fetch_remote_image, px, size,
};
use std::{
    collections::HashMap,
    sync::{
        LazyLock, Mutex, OnceLock, Weak,
        atomic::{AtomicUsize, Ordering},
    },
};

/// One fully warm editor (48 MiB) and two reduced inactive caches (2 × 12 MiB = 72 MiB).
/// Visible images take precedence. Count each decoded bitmap once, excluding GPU copies.
const PROCESS_BUDGET: usize = super::BUDGET + super::BUDGET / 2;
static BYTES: AtomicUsize = AtomicUsize::new(0);
static LIVE_ASSETS: AtomicUsize = AtomicUsize::new(0);
static REGISTRY: LazyLock<Mutex<HashMap<ImageKey, Weak<Asset>>>> = LazyLock::new(Default::default);

/// Process-wide `(current_decoded_bytes, live_asset_count)` across all editors.
pub fn stats() -> (usize, usize) {
    (
        BYTES.load(Ordering::Relaxed),
        LIVE_ASSETS.load(Ordering::Relaxed),
    )
}

pub(super) fn under_pressure() -> bool {
    BYTES.load(Ordering::Relaxed) > PROCESS_BUDGET
}
pub(super) fn allow_prefetch() -> bool {
    BYTES.load(Ordering::Relaxed) < PROCESS_BUDGET * 3 / 4
}

pub(super) struct Asset {
    key: Option<ImageKey>,
    stamp: Option<papyrus_platform::FileStamp>,
    decoded: OnceLock<Option<Decoded>>,
}
pub(super) struct Decoded {
    pub bitmap: Option<Arc<RenderImage>>,
    pub scene: Option<Arc<Scene>>,
    pub size: Size<Pixels>,
    pub bytes: usize,
}

impl Asset {
    pub fn data(&self) -> &Decoded {
        self.decoded
            .get()
            .and_then(Option::as_ref)
            .expect("only successful loads reach an editor")
    }
}
impl Drop for Asset {
    fn drop(&mut self) {
        if let Some(Some(data)) = self.decoded.get() {
            BYTES.fetch_sub(data.bytes, Ordering::Relaxed);
            LIVE_ASSETS.fetch_sub(1, Ordering::Relaxed);
        }
        if let Some(key) = &self.key {
            let mut registry = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
            if registry
                .get(key)
                .is_some_and(|slot| std::ptr::eq(slot.as_ptr(), self))
            {
                registry.remove(key);
            }
        }
    }
}

fn acquire(key: &ImageKey) -> Arc<Asset> {
    let stamp = match key {
        ImageKey::Local(path) => std::fs::File::open(path)
            .and_then(|f| papyrus_platform::file_stamp(&f))
            .ok(),
        _ => None,
    };
    if matches!(key, ImageKey::Local(_)) && stamp.is_none() {
        return Arc::new(Asset {
            key: None,
            stamp: None,
            decoded: OnceLock::new(),
        });
    }
    let mut registry = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    let previous = registry.get(key).and_then(Weak::upgrade);
    if previous.as_ref().is_some_and(|a| a.stamp == stamp) {
        return previous.unwrap();
    }
    let asset = Arc::new(Asset {
        key: Some(key.clone()),
        stamp,
        decoded: OnceLock::new(),
    });
    registry.insert(key.clone(), Arc::downgrade(&asset));
    // Dropping the previous generation may itself remove a registry entry.
    drop(registry);
    asset
}

fn bitmap(image: Arc<RenderImage>, size: Size<Pixels>) -> Decoded {
    let bytes = image.as_bytes(0).map_or(0, |b| b.len());
    BYTES.fetch_add(bytes, Ordering::Relaxed);
    LIVE_ASSETS.fetch_add(1, Ordering::Relaxed);
    Decoded {
        size,
        bytes,
        bitmap: Some(image),
        scene: None,
    }
}

#[cfg(test)]
pub(super) fn fixture(image: Arc<RenderImage>, size: Size<Pixels>) -> Arc<Asset> {
    Arc::new(Asset {
        key: None,
        stamp: None,
        decoded: OnceLock::from(Some(bitmap(image, size))),
    })
}

enum DecodedPreview {
    Native(Scene),
    Bitmap(image::RgbaImage, Option<(f32, f32)>),
}

pub(super) fn load(key: &ImageKey) -> Option<Arc<Asset>> {
    let asset = acquire(key);
    asset
        .decoded
        .get_or_init(|| {
            Some(match decode(key).ok()? {
                DecodedPreview::Native(scene) => {
                    let scale = (DECODE_MAX_WIDTH as f32 / scene.width)
                        .min(DECODE_MAX_HEIGHT as f32 / scene.height)
                        .min(1.);
                    LIVE_ASSETS.fetch_add(1, Ordering::Relaxed);
                    Decoded {
                        size: size(px(scene.width * scale), px(scene.height * scale)),
                        scene: Some(Arc::new(scene)),
                        bitmap: None,
                        bytes: 0,
                    }
                }
                DecodedPreview::Bitmap(img, logical) => {
                    let dims = match logical {
                        Some((w, h)) => size(px(w.max(1.)), px(h.max(1.))),
                        None => size(px(img.width() as f32), px(img.height() as f32)),
                    };
                    bitmap(
                        Arc::new(RenderImage::new(vec![image::Frame::new(img)])),
                        dims,
                    )
                }
            })
        })
        .as_ref()?;
    Some(asset)
}

fn decode(key: &ImageKey) -> std::io::Result<DecodedPreview> {
    match key {
        ImageKey::Local(file) => {
            if file
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
            {
                let (preview, logical) = papyrus_media::vector::preview_at_density(
                    file,
                    DECODE_MAX_WIDTH,
                    DECODE_MAX_HEIGHT,
                    3.0,
                )?;
                Ok(match preview {
                    Preview::Native(scene) => DecodedPreview::Native(scene),
                    Preview::Bitmap(img) => DecodedPreview::Bitmap(img, Some(logical)),
                })
            } else {
                papyrus_media::thumbnail(file, DECODE_MAX_WIDTH, DECODE_MAX_HEIGHT)
                    .map(|img| DecodedPreview::Bitmap(img, None))
            }
        }
        ImageKey::Diagram {
            source,
            style,
            density_q,
            ..
        } => {
            let density = f32::from((*density_q).clamp(2, 12)) * 0.5;
            preview_bitmap_sized(papyrus_media::rich::diagram_preview_with_style(
                source, style, density,
            ))
        }
        ImageKey::Svg(src, density_q) => {
            let density = f32::from((*density_q).clamp(2, 12)) * 0.5;
            preview_bitmap_sized(papyrus_media::rich::standalone_svg_at_density(src, density))
        }
        ImageKey::Remote(url) => {
            load_or_fetch_remote_image(url).map(|img| DecodedPreview::Bitmap(img, None))
        }
    }
}

fn preview_bitmap_sized(
    image: Option<(image::RgbaImage, (f32, f32))>,
) -> std::io::Result<DecodedPreview> {
    let (mut img, logical) =
        image.ok_or_else(|| std::io::Error::other("Unsupported diagram or SVG"))?;
    for pixel in img.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(DecodedPreview::Bitmap(img, Some(logical)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "run alone to measure process-wide bitmap accounting"]
    fn shared_image_memory() {
        use super::super::{Entry, Pictures};
        use std::fs;
        let dir = std::env::temp_dir().join(format!(
            "papyrus-pool-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let first = dir.join("0.png");
        image::RgbaImage::new(1024, 640).save(&first).unwrap();
        for i in 1..12 {
            fs::copy(&first, dir.join(format!("{i}.png"))).unwrap();
        }
        let start = BYTES.load(Ordering::Relaxed);
        let mut tabs = Vec::new();
        let mut logical = 0;
        for _ in 0..4 {
            let mut cache = Pictures::default();
            for i in 0..12 {
                let key = ImageKey::Local(dir.join(format!("{i}.png")));
                let asset = load(&key).unwrap();
                logical += asset.data().bytes;
                cache.items.insert(key, Entry::loaded(asset, i));
            }
            cache.evict(drop);
            tabs.push(cache);
        }
        let unique = BYTES.load(Ordering::Relaxed) - start;
        assert_eq!(logical, 4 * unique);
        assert!(unique > 0);
        tabs.truncate(1);
        assert_eq!(BYTES.load(Ordering::Relaxed) - start, unique);
        drop(tabs);
        assert_eq!(BYTES.load(Ordering::Relaxed), start);
        println!(
            "tabs=4 images=12 logical_bytes={logical} decoded_bytes={unique} retained_after_close=0"
        );
        for i in 0..12 {
            fs::remove_file(dir.join(format!("{i}.png"))).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn concurrent_tabs_share_until_file_changes_and_drop_the_last_lease() {
        let path = std::env::temp_dir().join(format!(
            "papyrus-shared-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        image::RgbaImage::new(37, 17).save(&path).unwrap();
        let key = ImageKey::Local(path.clone());
        let barrier = std::sync::Barrier::new(4);
        let tabs = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        load(&key).unwrap()
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|job| job.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert!(tabs.iter().all(|asset| Arc::ptr_eq(asset, &tabs[0])));
        assert!(tabs[0].data().bytes > 0);
        let weak = Arc::downgrade(&tabs[0]);
        image::RgbaImage::new(121, 53).save(&path).unwrap();
        let current = load(&key).unwrap();
        assert_ne!(current.data().size, tabs[0].data().size);
        drop(tabs);
        assert!(weak.upgrade().is_none());
        assert!(Arc::ptr_eq(&current, &load(&key).unwrap()));
        drop(current);
        assert!(!REGISTRY.lock().unwrap().contains_key(&key));
        std::fs::remove_file(path).unwrap();
    }
}
