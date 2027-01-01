mod pool;
use super::*;
use papyrus_media::vector::{Preview, Primitive, Scene};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
/// In-memory decoded bitmap LRU budget (48 MiB active; 12 MiB inactive).
const BUDGET: usize = 48 * 1024 * 1024;
const DECODE_MAX_WIDTH: u32 = 2400;
const DECODE_MAX_HEIGHT: u32 = 1800;
const MAX_REMOTE_IMAGE_BYTES: usize = 16 * 1024 * 1024;
/// Bound concurrent background loads for images currently in the viewport/overscan.
const MAX_CONCURRENT_VISIBLE: usize = 4;
/// Bound concurrent speculative offscreen prefetches (only when no visible image is pending).
const MAX_CONCURRENT_PREFETCH: usize = 1;
const PREFETCH_BEFORE: usize = 2;
const PREFETCH_AFTER: usize = 4;

pub(crate) fn pool_stats() -> (usize, usize) {
    pool::stats()
}

/// Quantizes `zoom * scale_factor` into half-step physical raster density buckets
/// (`4` = 2.0× up to `12` = 6.0×) so zoomed diagrams and SVGs stay crisp on HiDPI.
pub(super) fn density_bucket(zoom: f32, scale_factor: f32) -> u8 {
    let target = (zoom * scale_factor).clamp(1.0, 6.0);
    ((target * 2.0).ceil() as i32).clamp(4, 12) as u8
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ImageSizing {
    Auto,
    WidthPx(f32),
    WidthPercent(f32),
    Zoom(f32),
}

#[derive(Clone, Debug)]
pub(super) enum ImageKey {
    Local(PathBuf),
    Remote(String),
    Diagram {
        source: String,
        style: Arc<papyrus_media::render_style::RenderStyle>,
        style_key: [u8; 32],
        density_q: u8,
    },
    Svg(String, u8),
}

impl PartialEq for ImageKey {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local(a), Self::Local(b)) => a == b,
            (Self::Remote(a), Self::Remote(b)) => a == b,
            (
                Self::Diagram {
                    source: s1,
                    style_key: k1,
                    density_q: d1,
                    ..
                },
                Self::Diagram {
                    source: s2,
                    style_key: k2,
                    density_q: d2,
                    ..
                },
            ) => s1 == s2 && k1 == k2 && d1 == d2,
            (Self::Svg(a, d1), Self::Svg(b, d2)) => a == b && d1 == d2,
            _ => false,
        }
    }
}

impl Eq for ImageKey {}

impl std::hash::Hash for ImageKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Self::Local(p) => p.hash(state),
            Self::Remote(u) => u.hash(state),
            Self::Diagram {
                source,
                style_key,
                density_q,
                ..
            } => {
                source.hash(state);
                style_key.hash(state);
                density_q.hash(state);
            }
            Self::Svg(s, d) => {
                s.hash(state);
                d.hash(state);
            }
        }
    }
}

impl ImageKey {
    fn resolve(doc: Option<&Path>, dest: &str) -> Option<Self> {
        let trimmed = dest.trim();
        let trimmed = trimmed
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
            .unwrap_or(trimmed)
            .trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
            return Some(Self::Remote(trimmed.to_string()));
        }
        let clean = percent_decode_path(trimmed);
        let path = Path::new(&clean);
        if path.is_absolute() {
            return Some(Self::Local(path.to_path_buf()));
        }
        if clean.contains(':') || path.has_root() {
            return None;
        }
        let parent = doc?.parent()?;
        Some(Self::Local(parent.join(clean)))
    }
}

fn percent_decode_path(input: &str) -> String {
    fn hex(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

#[derive(Default)]
pub(super) struct Pictures {
    items: HashMap<ImageKey, Entry>,
    loading: Vec<Arc<ImageKey>>,
    pub visible: Vec<ImageKey>,
    /// Ordered `(source_start, ImageKey)` table of document images for viewport-local prefetch.
    doc_images: Vec<(u64, ImageKey)>,
    clock: u64,
    inactive: bool,
}
struct Entry {
    asset: Option<Arc<pool::Asset>>,
    size: Size<Pixels>,
    last_access: u64,
    failed: bool,
}

impl Entry {
    fn loaded(asset: Arc<pool::Asset>, tick: u64) -> Self {
        Self {
            size: asset.data().size,
            asset: Some(asset),
            last_access: tick,
            failed: false,
        }
    }
    fn bitmap(&self) -> Option<Arc<RenderImage>> {
        self.asset.as_ref()?.data().bitmap.clone()
    }
    fn release(&mut self) -> Option<Arc<RenderImage>> {
        self.asset.take()?.data().bitmap.clone()
    }
}
pub(super) struct Picture {
    pub bounds: Bounds<Pixels>,
    pub scene: Option<Arc<Scene>>,
    pub bitmap: Option<Arc<RenderImage>>,
    pub source: u64,
}
impl Pictures {
    pub fn clear(&mut self, w: &mut Window) {
        for (_, mut e) in self.items.drain() {
            if let Some(img) = e.release() {
                let _ = w.drop_image(img);
            }
        }
        self.visible.clear();
        self.doc_images.clear();
        self.loading.clear();
    }
    /// Release decoded GPU/RAM bitmaps for an inactive tab while keeping
    /// intrinsic image dimensions so returning to the tab avoids layout jump.
    pub fn release_bitmaps(&mut self, w: &mut Window) {
        for e in self.items.values_mut() {
            if let Some(img) = e.release() {
                let _ = w.drop_image(img);
            }
        }
        self.visible.clear();
        self.doc_images.clear();
        self.loading.clear();
    }
    pub(super) fn has_resources(&self) -> bool {
        !self.loading.is_empty()
            || !self.doc_images.is_empty()
            || self.items.values().any(|e| e.asset.is_some())
    }
    pub(super) fn has_diagram_items(&self) -> bool {
        self.items
            .keys()
            .any(|k| matches!(k, ImageKey::Diagram { .. }))
    }

    pub fn set_document_images(&mut self, doc: Option<&Path>, projection: &Projection) {
        self.doc_images.clear();
        let mut seen = HashSet::new();
        let mut enqueue = |offset: u64, dest: &str| {
            if let Some(key) = ImageKey::resolve(doc, dest)
                && seen.insert(key.clone())
            {
                self.doc_images.push((offset, key));
            }
        };
        for block in &projection.blocks {
            let offset = block.source.start;
            if block.has_links() {
                for dest in block.image_destinations() {
                    enqueue(offset, dest);
                }
            }
            if block.has_html_img()
                || block.kind
                    == papyrus_markdown::BlockKind::Container(pulldown_cmark::TagEnd::HtmlBlock)
            {
                for line in block.display().lines() {
                    if let Some(spec) = preview::parse_standalone_html_img(line) {
                        enqueue(offset, &spec.src);
                    }
                }
            }
        }
    }
    pub fn place(
        &mut self,
        doc: Option<&Path>,
        dest: &str,
        source: u64,
        origin: Point<Pixels>,
        width: f32,
        zoom: f32,
    ) -> Option<Picture> {
        self.place_sized(doc, dest, source, origin, width, zoom, ImageSizing::Auto)
    }
    #[allow(clippy::too_many_arguments)]
    pub fn place_sized(
        &mut self,
        doc: Option<&Path>,
        dest: &str,
        source: u64,
        origin: Point<Pixels>,
        width: f32,
        zoom: f32,
        sizing: ImageSizing,
    ) -> Option<Picture> {
        let key = ImageKey::resolve(doc, dest)?;
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;
        if let Some(existing) = self.items.get_mut(&key) {
            existing.last_access = tick;
            if existing.failed {
                return None;
            }
        }
        if !self.visible.contains(&key) {
            self.visible.push(key.clone());
        }
        let z = zoom.clamp(0.25, 4.0);
        let entry = self.items.get(&key);
        let mut dims = entry.map_or(
            size(px((width.min(180.) * z).min(width)), px(48. * z)),
            |e| size(e.size.width * z, e.size.height * z),
        );
        match sizing {
            ImageSizing::Auto => {}
            ImageSizing::WidthPx(target_w) if dims.width > px(1.) => {
                let w = (target_w * z).max(16.);
                dims.height *= px(w) / dims.width;
                dims.width = px(w);
            }
            ImageSizing::WidthPercent(pct) if dims.width > px(1.) => {
                let w = (width * (pct / 100.).clamp(0.05, 1.0)).max(16.);
                dims.height *= px(w) / dims.width;
                dims.width = px(w);
            }
            ImageSizing::Zoom(factor) => {
                let f = factor.clamp(0.05, 4.0);
                dims.width *= f;
                dims.height *= f;
            }
            _ => {}
        }
        if dims.width > px(width) {
            dims.height *= px(width) / dims.width;
            dims.width = px(width);
        }
        let x_offset = ((width - f32::from(dims.width)) * 0.5).max(0.);
        Some(Picture {
            bounds: Bounds::new(point(origin.x + px(x_offset), origin.y), dims),
            scene: entry.and_then(|e| e.asset.as_ref()?.data().scene.clone()),
            bitmap: entry.and_then(Entry::bitmap),
            source,
        })
    }
    pub(super) fn diagram(
        &mut self,
        source: &str,
        style: &Arc<papyrus_media::render_style::RenderStyle>,
        density_q: u8,
    ) -> Option<(Arc<RenderImage>, Size<Pixels>)> {
        if source.len() > 65536 {
            return None;
        }
        let style_key = style.cache_key();
        let key = ImageKey::Diagram {
            source: source.to_owned(),
            style: style.clone(),
            style_key,
            density_q,
        };
        if let Some(hit) = self.visible_bitmap(key) {
            return Some(hit);
        }
        // Zero-flicker fallback while the new zoom density bucket decodes in the background:
        // ONLY reuse a loaded bucket matching BOTH `source` AND the exact `style_key`
        // (never reuse a bitmap from a different theme, font role, or stroke version).
        let fallback_key = self
            .items
            .iter()
            .filter_map(|(k, e)| match k {
                ImageKey::Diagram {
                    source: s,
                    style_key: sk,
                    density_q: q,
                    ..
                } if *sk == style_key && s == source && e.asset.is_some() => Some((*q, k.clone())),
                _ => None,
            })
            .max_by_key(|(q, _)| *q)
            .map(|(_, k)| k)?;
        let entry = self.items.get_mut(&fallback_key)?;
        self.clock = self.clock.wrapping_add(1);
        entry.last_access = self.clock;
        Some((entry.bitmap()?, entry.size))
    }
    pub(super) fn svg(
        &mut self,
        source: String,
        density_q: u8,
    ) -> Option<(Arc<RenderImage>, Size<Pixels>)> {
        let key = ImageKey::Svg(source.clone(), density_q);
        if let Some(hit) = self.visible_bitmap(key) {
            return Some(hit);
        }
        let fallback_key = self
            .items
            .iter()
            .filter_map(|(k, e)| match k {
                ImageKey::Svg(s, q) if *s == source && e.asset.is_some() => Some((*q, k.clone())),
                _ => None,
            })
            .max_by_key(|(q, _)| *q)
            .map(|(_, k)| k)?;
        let entry = self.items.get_mut(&fallback_key)?;
        self.clock = self.clock.wrapping_add(1);
        entry.last_access = self.clock;
        Some((entry.bitmap()?, entry.size))
    }
    fn visible_bitmap(&mut self, key: ImageKey) -> Option<(Arc<RenderImage>, Size<Pixels>)> {
        if !self.visible.contains(&key) {
            self.visible.push(key.clone());
        }
        let entry = self.items.get_mut(&key)?;
        self.clock = self.clock.wrapping_add(1);
        entry.last_access = self.clock;
        Some((entry.bitmap()?, entry.size))
    }
    fn evict(&mut self, mut release: impl FnMut(Arc<RenderImage>)) -> usize {
        let mut used = self
            .items
            .values()
            .filter_map(|e| e.asset.as_ref())
            .map(|a| a.data().bytes)
            .sum::<usize>();
        let limit = if self.inactive { BUDGET / 4 } else { BUDGET };
        if used > limit || pool::under_pressure() {
            let mut candidates: Vec<_> = self
                .items
                .iter_mut()
                .filter(|(k, e)| {
                    e.asset.as_ref().is_some_and(|a| a.data().bytes > 0)
                        && !self.visible.contains(k)
                })
                .map(|(_, e)| e)
                .collect();
            candidates.sort_unstable_by_key(|e| e.last_access);
            for entry in candidates {
                if used <= limit && !pool::under_pressure() {
                    break;
                }
                if let Some(asset) = entry.asset.take() {
                    used = used.saturating_sub(asset.data().bytes);
                    if let Some(image) = asset.data().bitmap.clone() {
                        release(image)
                    }
                }
            }
        }
        if self.items.len() > 4096 {
            self.items
                .retain(|k, e| self.visible.contains(k) || e.asset.is_some());
        }
        used
    }
    pub(super) fn suspend(&mut self, w: &mut Window) {
        self.inactive = true;
        self.visible.clear();
        self.evict(|image| {
            let _ = w.drop_image(image);
        });
    }
    fn needs_load(&self, key: &ImageKey) -> bool {
        !self.loading.iter().any(|l| l.as_ref() == key)
            && self
                .items
                .get(key)
                .is_none_or(|e| !e.failed && e.asset.is_none())
    }
    /// Select up to `PREFETCH_AFTER` (4) images immediately after `visible_source_range`
    /// and up to `PREFETCH_BEFORE` (2) images immediately before it (priority: after, then before).
    fn nearby_prefetch_keys(&self, visible_source_range: &Range<u64>) -> Vec<ImageKey> {
        let before_end = self
            .doc_images
            .partition_point(|(off, _)| *off < visible_source_range.start);
        let before_start = before_end.saturating_sub(PREFETCH_BEFORE);
        let after_start = self
            .doc_images
            .partition_point(|(off, _)| *off < visible_source_range.end);
        let after_end = (after_start + PREFETCH_AFTER).min(self.doc_images.len());
        let mut out = Vec::with_capacity(PREFETCH_AFTER + PREFETCH_BEFORE);
        for (_, key) in self.doc_images[after_start..after_end]
            .iter()
            .chain(self.doc_images[before_start..before_end].iter().rev())
        {
            if !self.visible.contains(key) && self.needs_load(key) {
                out.push(key.clone());
            }
        }
        out
    }
    fn evict_stale_diagram_styles(
        &mut self,
        active_style_key: [u8; 32],
        mut release: impl FnMut(Arc<RenderImage>),
    ) {
        let visible = &self.visible;
        self.items.retain(|k, e| {
            let is_stale = matches!(
                k,
                ImageKey::Diagram { style_key, .. } if *style_key != active_style_key
            );
            if is_stale && !visible.contains(k) {
                if let Some(img) = e.release() {
                    release(img);
                }
                false
            } else {
                true
            }
        });
    }
    fn evict_superseded_densities(
        &mut self,
        loaded_key: &ImageKey,
        mut release: impl FnMut(Arc<RenderImage>),
    ) {
        let visible = &self.visible;
        match loaded_key {
            ImageKey::Diagram {
                source: new_source,
                style_key: new_style_key,
                density_q: new_density_q,
                ..
            } => {
                self.items.retain(|k, e| {
                    let is_old_density = matches!(
                        k,
                        ImageKey::Diagram {
                            source,
                            style_key,
                            density_q,
                            ..
                        } if source == new_source
                            && style_key == new_style_key
                            && density_q != new_density_q
                    );
                    if is_old_density && !visible.contains(k) {
                        if let Some(img) = e.release() {
                            release(img);
                        }
                        false
                    } else {
                        true
                    }
                });
            }
            ImageKey::Svg(new_source, new_density_q) => {
                self.items.retain(|k, e| {
                    let is_old_density = matches!(
                        k,
                        ImageKey::Svg(source, density_q)
                            if source == new_source && density_q != new_density_q
                    );
                    if is_old_density && !visible.contains(k) {
                        if let Some(img) = e.release() {
                            release(img);
                        }
                        false
                    } else {
                        true
                    }
                });
            }
            ImageKey::Local(_) | ImageKey::Remote(_) => {}
        }
    }
    fn spawn_load(&mut self, key: ImageKey, w: &mut Window, cx: &mut Context<Editor>) {
        let key = Arc::new(key);
        self.loading.push(key.clone());
        let target = key.clone();
        let job = cx
            .background_executor()
            .spawn(async move { pool::load(&target) });
        cx.spawn_in(w, async move |view, cx| {
            let result = job.await;
            let _ = cx.update(|w, cx| {
                view.update(cx, |e, cx| {
                    let cache = &mut e.pictures;
                    let Some(pos) = cache
                        .loading
                        .iter()
                        .position(|current| Arc::ptr_eq(current, &key))
                    else {
                        return;
                    };
                    cache.loading.swap_remove(pos);
                    // Discard stale diagram completions if the editor switched theme/font
                    // while the background raster job was in flight.
                    let is_stale_diagram = match key.as_ref() {
                        ImageKey::Diagram { style_key, .. } => {
                            let active_key = crate::rich_media::diagram_render_style(
                                &e.snapshot,
                                &e.document_fonts,
                            )
                            .cache_key();
                            *style_key != active_key
                        }
                        _ => false,
                    };
                    if is_stale_diagram {
                        if let Some(asset) = result
                            && let Some(img) = asset.data().bitmap.clone()
                        {
                            let _ = w.drop_image(img);
                        }
                        cx.notify();
                        return;
                    }
                    cache.clock = cache.clock.wrapping_add(1);
                    let tick = cache.clock;
                    let loaded_ok = result.is_some();
                    let entry = match result {
                        Some(asset) => Entry::loaded(asset, tick),
                        None => Entry {
                            asset: None,
                            size: Default::default(),
                            last_access: tick,
                            failed: true,
                        },
                    };
                    if let Some(mut old) = cache.items.insert((*key).clone(), entry)
                        && let Some(img) = old.release()
                    {
                        let _ = w.drop_image(img);
                    }
                    if loaded_ok {
                        cache.evict_superseded_densities(&key, |image| {
                            let _ = w.drop_image(image);
                        });
                    }
                    cache.evict(|image| {
                        let _ = w.drop_image(image);
                    });
                    cx.notify();
                })
            });
        })
        .detach();
    }
    pub fn refresh(
        &mut self,
        _width: f32,
        visible_source_range: Range<u64>,
        active_diagram_style: Option<[u8; 32]>,
        w: &mut Window,
        cx: &mut Context<Editor>,
    ) {
        self.inactive = false;
        if let Some(active_key) = active_diagram_style {
            self.evict_stale_diagram_styles(active_key, |image| {
                let _ = w.drop_image(image);
            });
        }
        let used = self.evict(|image| {
            let _ = w.drop_image(image);
        });
        while self.loading.len() < MAX_CONCURRENT_VISIBLE {
            let Some(key) = self.visible.iter().find(|k| self.needs_load(k)).cloned() else {
                break;
            };
            self.spawn_load(key, w, cx);
        }
        // Keep a safety headroom before starting speculative offscreen prefetches,
        // and only prefetch nearby images when no visible image is waiting to load.
        let has_pending_visible = self.visible.iter().any(|k| self.needs_load(k));
        let allow_prefetch =
            !has_pending_visible && used < (BUDGET * 3) / 4 && pool::allow_prefetch();
        if allow_prefetch && self.loading.len() < MAX_CONCURRENT_PREFETCH {
            let nearby = self.nearby_prefetch_keys(&visible_source_range);
            for key in nearby {
                if self.loading.len() >= MAX_CONCURRENT_PREFETCH {
                    break;
                }
                self.spawn_load(key, w, cx);
            }
        }
    }
}

fn remote_cache_path(url: &str) -> PathBuf {
    let dir = papyrus_config::StoragePaths::resolve()
        .ok()
        .map(|p| p.cache_dir().join("images"))
        .unwrap_or_else(|| std::env::temp_dir().join("papyrus-cache").join("images"));
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    for &b in url.as_bytes() {
        h1 ^= u64::from(b);
        h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
        h2 = h2
            .wrapping_add(u64::from(b))
            .wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    dir.join(format!("{h1:016x}{h2:016x}_{}.img", url.len()))
}

fn load_or_fetch_remote_image(url: &str) -> std::io::Result<image::RgbaImage> {
    let cache_file = remote_cache_path(url);
    if cache_file.is_file()
        && let Ok(meta) = std::fs::metadata(&cache_file)
        && meta.len() > 0
        && meta.len() <= MAX_REMOTE_IMAGE_BYTES as u64
        && let Ok(cached_bytes) = std::fs::read(&cache_file)
    {
        if let Ok(decoded) =
            papyrus_media::thumbnail_bytes(&cached_bytes, DECODE_MAX_WIDTH, DECODE_MAX_HEIGHT)
        {
            return Ok(decoded);
        }
        let _ = std::fs::remove_file(&cache_file);
    }

    let bytes = papyrus_platform::http::fetch_url_bytes(url, MAX_REMOTE_IMAGE_BYTES)?;
    let decoded = papyrus_media::thumbnail_bytes(&bytes, DECODE_MAX_WIDTH, DECODE_MAX_HEIGHT)?;

    if let Some(parent) = cache_file.parent()
        && std::fs::create_dir_all(parent).is_ok()
    {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let tmp = cache_file.with_extension(format!("tmp-{}-{nanos}", std::process::id()));
        if std::fs::write(&tmp, &bytes).is_ok() && std::fs::rename(&tmp, &cache_file).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
    Ok(decoded)
}
impl Editor {
    pub(super) fn paste(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        if let Some(text) = item.text() {
            if self.grid_paste_tsv(&text, w, cx) {
                return;
            }
            self.update_text(self.range(), &text, w, cx);
            return;
        }
        let Some(img) = item.entries().iter().find_map(|i| {
            if let ClipboardEntry::Image(img) = i {
                Some(img)
            } else {
                None
            }
        }) else {
            return;
        };
        if self.read_only || !self.document.is_writable() || self.rectangle().is_some() {
            return;
        }
        let Some(doc) = self.path.clone() else {
            self.status = "请先保存文档，再粘贴图片".into();
            cx.notify();
            return;
        };
        let version = self.document.version();
        let range = self.range();
        if img.bytes.len() > 64 << 20 {
            self.status = "剪贴板图片超过 64 MiB".into();
            cx.notify();
            return;
        }
        let bytes = img.bytes.clone();
        let file = doc.clone();
        let identity = self.document.content_id();
        let job = cx
            .background_executor()
            .spawn(async move { store_image(&file, bytes) });
        cx.spawn_in(w, async move |view, cx| {
            let result = job.await;
            let _ = cx.update(|w, cx| {
                view.update(cx, |e, cx| {
                    match result {
                        Ok(link)
                            if e.path.as_ref() == Some(&doc)
                                && e.document.content_id() == identity
                                && e.document.version() == version
                                && e.range() == range
                                && e.composition.is_none() =>
                        {
                            e.update_text(range, &link, w, cx)
                        }
                        Ok(link) => {
                            e.status = format!("文档或选区已变化，图片已保存，未插入 {link}")
                        }
                        Err(err) => e.status = format!("图片粘贴失败 · {err}"),
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }
}

fn store_image(file: &Path, bytes: Vec<u8>) -> std::io::Result<String> {
    if matches!(image::guess_format(&bytes), Ok(image::ImageFormat::Bmp)) {
        let mut reader =
            image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Bmp);
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(64 << 20);
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        reader.limits(limits);
        let decoded = reader.decode().map_err(std::io::Error::other)?;
        let mut out = std::io::Cursor::new(Vec::new());
        decoded
            .write_to(&mut out, image::ImageFormat::Png)
            .map_err(std::io::Error::other)?;
        papyrus_media::save_clipboard(file, out.get_ref())
    } else {
        papyrus_media::save_clipboard(file, &bytes)
    }
}

pub(super) fn paint_scene(
    scene: &Scene,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let scale = f32::from(bounds.size.width) / scene.width;
    let pos = |x: f32, y: f32| bounds.origin + point(px(x * scale), px(y * scale));
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        for item in &scene.items {
            match *item {
                Primitive::Rect {
                    x,
                    y,
                    width,
                    height,
                    color,
                } => window.paint_quad(fill(
                    Bounds::new(pos(x, y), size(px(width * scale), px(height * scale))),
                    rgb(color),
                )),
                Primitive::Line {
                    start,
                    end,
                    stroke,
                    color,
                } => {
                    let mut path = PathBuilder::stroke(px(stroke * scale));
                    path.move_to(pos(start.0, start.1));
                    path.line_to(pos(end.0, end.1));
                    if let Ok(path) = path.build() {
                        window.paint_path(path, rgb(color));
                    }
                }
                Primitive::Text {
                    x,
                    y,
                    size,
                    color,
                    ref text,
                } => {
                    let run = TextRun {
                        len: text.len(),
                        font: window.text_style().font(),
                        color: rgb(color).into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let line = window.text_system().shape_line(
                        text.clone().into(),
                        px(size * scale),
                        &[run],
                        None,
                    );
                    let origin = pos(x, y) - point(px(0.), line.ascent);
                    let _ = line.paint(
                        origin,
                        line.ascent + line.descent,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{Arc, BUDGET, Entry, ImageKey, Pictures, RenderImage, px, size};
    #[test]
    fn dib_clipboard_bmp_roundtrips_through_a_relative_png_link() {
        let folder = std::env::temp_dir().join(format!(
            "papyrus-dib-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&folder).unwrap();
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(5, 3, image::Rgb([12, 34, 56])))
            .write_to(&mut encoded, image::ImageFormat::Bmp)
            .unwrap();
        let link = super::store_image(&folder.join("日记.md"), encoded.into_inner()).unwrap();
        let mut document = papyrus_core::Document::new("记录");
        document.replace(6..6, &link).unwrap();
        let text = document.read(0..document.len()).unwrap();
        let parsed = papyrus_markdown::parse(
            &document.snapshot(),
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        let projected = papyrus_markdown::project(&parsed, &text).unwrap();
        let image = projected.blocks[0].links().next().unwrap();
        assert!(image.is_image && image.destination.ends_with(".png"));
        let path = folder.join(&image.destination);
        let pixels = papyrus_media::thumbnail(&path, 100, 100).unwrap();
        assert_eq!(pixels.get_pixel(0, 0).0, [56, 34, 12, 255]);
        document.undo().unwrap();
        assert_eq!(document.read(0..document.len()).unwrap(), "记录");
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(folder).unwrap();
    }

    #[test]
    fn offscreen_bitmaps_remain_cached_within_budget_and_evict_lru_above_budget() {
        let mut cache = Pictures::default();
        let dims = size(px(1600.), px(600.));
        // Each 1600x600 RGBA image is 3,840,000 bytes (~3.66 MiB).
        // 4 images (~14.6 MiB) fit well inside the 48 MiB LRU budget even when offscreen!
        let mut first_batch = Vec::new();
        for i in 0usize..4 {
            let path = ImageKey::Local(std::path::PathBuf::from(format!("warm_{i}.png")));
            let img = image::RgbaImage::new(1600, 600);
            let data = Arc::new(RenderImage::new(vec![image::Frame::new(img)]));
            first_batch.push(Arc::downgrade(&data));
            cache.items.insert(
                path,
                Entry::loaded(super::pool::fixture(data, dims), (i + 1) as u64),
            );
        }
        cache.visible.clear();
        let used = cache.evict(drop);
        assert!(used > 0 && used <= BUDGET);
        assert!(
            first_batch.iter().all(|w| w.upgrade().is_some()),
            "offscreen bitmaps within the 48 MiB budget must stay warm on scroll"
        );

        // Now exceed 48 MiB (add 13 more 3.66 MiB images -> 17 * 3.84 MB = 65.28 MB > 50.33 MB).
        for i in 4usize..17 {
            let path = ImageKey::Local(std::path::PathBuf::from(format!("warm_{i}.png")));
            let img = image::RgbaImage::new(1600, 600);
            let data = Arc::new(RenderImage::new(vec![image::Frame::new(img)]));
            cache.items.insert(
                path,
                Entry::loaded(super::pool::fixture(data, dims), (i + 1) as u64),
            );
        }
        let used_after = cache.evict(drop);
        assert!(used_after <= BUDGET);
        // Oldest LRU items (`last_access` 1..=4) are evicted first while intrinsic dimensions remain.
        assert!(first_batch.iter().all(|w| w.upgrade().is_none()));
        assert_eq!(cache.items.len(), 17);
        assert!(cache.items.values().all(|e| e.size == dims));
        let visible = ImageKey::Local("warm_4.png".into());
        cache.visible.push(visible.clone());
        cache.inactive = true;
        assert!(cache.evict(drop) <= BUDGET / 4);
        assert!(cache.items[&visible].bitmap().is_some());
    }

    #[test]
    fn nearby_prefetch_selects_at_most_six_images_around_viewport_in_51_image_doc() {
        let mut md = String::new();
        for i in 0..51 {
            md.push_str(&format!(
                "![img-{i}](https://example.invalid/img_{i}.png)\n\n"
            ));
        }
        let doc = papyrus_core::Document::new(&md);
        let parsed =
            papyrus_markdown::parse(&doc.snapshot(), &std::sync::atomic::AtomicBool::new(false))
                .unwrap();
        let projection = papyrus_markdown::project(&parsed, &md).unwrap();

        let mut cache = Pictures::default();
        cache.set_document_images(None, &projection);
        assert_eq!(cache.doc_images.len(), 51);

        // Viewport covers images 10, 11, 12.
        let vis_start = cache.doc_images[10].0;
        let vis_end = cache.doc_images[13].0;
        let nearby = cache.nearby_prefetch_keys(&(vis_start..vis_end));
        assert_eq!(nearby.len(), 6);
        let expected: Vec<ImageKey> = [13, 14, 15, 16, 9, 8]
            .into_iter()
            .map(|i| ImageKey::Remote(format!("https://example.invalid/img_{i}.png")))
            .collect();
        assert_eq!(nearby, expected);
        // Far-off images (30..51) must never be queued for prefetch.
        for i in 30..51 {
            let far = ImageKey::Remote(format!("https://example.invalid/img_{i}.png"));
            assert!(!nearby.contains(&far));
        }

        // Viewport at top of document (images 0..3): only 4 after, 0 before.
        let top_nearby = cache.nearby_prefetch_keys(&(0..cache.doc_images[3].0));
        assert_eq!(top_nearby.len(), 4);
        assert_eq!(
            top_nearby,
            (3..7)
                .map(|i| ImageKey::Remote(format!("https://example.invalid/img_{i}.png")))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn stale_diagram_styles_are_evicted_on_theme_change() {
        let mut cache = Pictures::default();
        let dims = size(px(200.), px(120.));
        let style = Arc::new(papyrus_media::render_style::RenderStyle::fallback(false));
        let old_key_val = [0x11u8; 32];
        let active_key_val = [0x22u8; 32];

        let old_img = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::new(200, 120),
        )]));
        let old_weak = Arc::downgrade(&old_img);
        let old_diag = ImageKey::Diagram {
            source: "flowchart TD\nA-->B".into(),
            style: style.clone(),
            style_key: old_key_val,
            density_q: 4,
        };
        cache.items.insert(
            old_diag.clone(),
            Entry::loaded(super::pool::fixture(old_img, dims), 1),
        );

        let active_img = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::new(200, 120),
        )]));
        let active_weak = Arc::downgrade(&active_img);
        let active_diag = ImageKey::Diagram {
            source: "flowchart TD\nA-->B".into(),
            style,
            style_key: active_key_val,
            density_q: 4,
        };
        cache.items.insert(
            active_diag.clone(),
            Entry::loaded(super::pool::fixture(active_img, dims), 2),
        );

        let mut dropped = 0usize;
        cache.evict_stale_diagram_styles(active_key_val, |img| {
            dropped += 1;
            drop(img);
        });
        assert_eq!(dropped, 1);
        assert!(old_weak.upgrade().is_none());
        assert!(!cache.items.contains_key(&old_diag));
        assert!(active_weak.upgrade().is_some());
        assert!(cache.items.contains_key(&active_diag));
    }

    #[test]
    fn superseded_density_buckets_are_released_when_new_density_loads() {
        let mut cache = Pictures::default();
        let dims = size(px(200.), px(120.));
        let style = Arc::new(papyrus_media::render_style::RenderStyle::fallback(false));
        let sk = style.cache_key();

        // Diagram: old density_q=4 vs new density_q=8.
        let diag_old_img = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::new(200, 120),
        )]));
        let diag_old_weak = Arc::downgrade(&diag_old_img);
        let diag_old = ImageKey::Diagram {
            source: "flowchart LR\nA-->B".into(),
            style: style.clone(),
            style_key: sk,
            density_q: 4,
        };
        let diag_new_img = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::new(400, 240),
        )]));
        let diag_new_weak = Arc::downgrade(&diag_new_img);
        let diag_new = ImageKey::Diagram {
            source: "flowchart LR\nA-->B".into(),
            style,
            style_key: sk,
            density_q: 8,
        };
        cache.items.insert(
            diag_old.clone(),
            Entry::loaded(super::pool::fixture(diag_old_img, dims), 1),
        );
        cache.items.insert(
            diag_new.clone(),
            Entry::loaded(super::pool::fixture(diag_new_img, dims), 2),
        );
        cache.visible.push(diag_new.clone());

        let mut dropped = 0usize;
        cache.evict_superseded_densities(&diag_new, |img| {
            dropped += 1;
            drop(img);
        });
        assert_eq!(dropped, 1);
        assert!(diag_old_weak.upgrade().is_none());
        assert!(!cache.items.contains_key(&diag_old));
        assert!(diag_new_weak.upgrade().is_some());
        assert!(cache.items.contains_key(&diag_new));

        // Standalone SVG: old density_q=4 vs new density_q=6.
        let svg_src = "<svg width=\"40\" height=\"24\"/>".to_string();
        let svg_old_img = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::new(80, 48),
        )]));
        let svg_old_weak = Arc::downgrade(&svg_old_img);
        let svg_old = ImageKey::Svg(svg_src.clone(), 4);
        let svg_new_img = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::new(120, 72),
        )]));
        let svg_new_weak = Arc::downgrade(&svg_new_img);
        let svg_new = ImageKey::Svg(svg_src, 6);
        cache.items.insert(
            svg_old.clone(),
            Entry::loaded(super::pool::fixture(svg_old_img, dims), 3),
        );
        cache.items.insert(
            svg_new.clone(),
            Entry::loaded(super::pool::fixture(svg_new_img, dims), 4),
        );
        cache.visible.push(svg_new.clone());

        let mut svg_dropped = 0usize;
        cache.evict_superseded_densities(&svg_new, |img| {
            svg_dropped += 1;
            drop(img);
        });
        assert_eq!(svg_dropped, 1);
        assert!(svg_old_weak.upgrade().is_none());
        assert!(!cache.items.contains_key(&svg_old));
        assert!(svg_new_weak.upgrade().is_some());
        assert!(cache.items.contains_key(&svg_new));
    }

    #[test]
    fn remote_https_urls_resolve_without_saved_document_path() {
        let key = ImageKey::resolve(None, "https://s2.loli.net/2024/04/01/example.png");
        assert_eq!(
            key,
            Some(ImageKey::Remote(
                "https://s2.loli.net/2024/04/01/example.png".to_string()
            ))
        );
        assert_eq!(ImageKey::resolve(None, "relative.png"), None);
        assert_eq!(
            ImageKey::resolve(Some(std::path::Path::new("C:/docs/a.md")), "relative.png"),
            Some(ImageKey::Local(std::path::PathBuf::from(
                "C:/docs/relative.png"
            )))
        );
        assert_eq!(
            ImageKey::resolve(
                Some(std::path::Path::new("C:/docs/a.md")),
                "assets/%E4%B8%AD%E6%96%87%20%281%29.png"
            ),
            Some(ImageKey::Local(std::path::PathBuf::from(
                "C:/docs/assets/中文 (1).png"
            )))
        );
        assert_eq!(
            ImageKey::resolve(
                Some(std::path::Path::new("C:/docs/a.md")),
                "<assets/中文 图.png>"
            ),
            Some(ImageKey::Local(std::path::PathBuf::from(
                "C:/docs/assets/中文 图.png"
            )))
        );
    }
}

#[cfg(test)]
mod stable_layout {
    use super::{
        Arc, Bounds, Context, Document, Editor, Entry, ImageKey, RenderImage, Window, point, px,
        size,
    };
    use gpui::{AppContext, EntityInputHandler};

    fn prepare(src: &str, cx: &mut Context<Editor>) -> Editor {
        let mut e = Editor::new(Document::new(src), cx);
        e.caret = src.len() as u64;
        e.anchor = e.caret;
        let data = image::RgbaImage::new(650, 81);
        e.pictures.items.insert(
            ImageKey::Local("C:/probe.png".into()),
            Entry::loaded(
                super::pool::fixture(
                    Arc::new(RenderImage::new(vec![image::Frame::new(data)])),
                    size(px(650.), px(81.)),
                ),
                0,
            ),
        );
        e
    }
    fn snapshot(
        e: &mut Editor,
        w: &mut Window,
        cx: &mut Context<Editor>,
        label: &str,
    ) -> (usize, usize, usize, Option<f32>) {
        e.request_parse(w, cx);
        let surface = e.layout_surface(
            Bounds::new(point(px(0.), px(0.)), size(px(1000.), px(900.))),
            w,
            cx,
        );
        let valid = surface
            .pictures
            .iter()
            .filter(|p| p.bitmap.is_some())
            .count();
        let y = surface
            .rows
            .iter()
            .rfind(|r| r.start <= surface.caret && surface.caret <= r.end)
            .map(|r| f32::from(r.origin.y));
        let counts = (valid, surface.media.len(), surface.cells.len(), y);
        assert!(
            e.pictures
                .items
                .values()
                .any(|entry| entry.bitmap().is_some()),
            "lost cached image during {label}"
        );

        counts
    }
    #[gpui::test]
    fn standalone_svg_preview_preserves_source_and_reveals_on_edit(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="24"><rect width="40" height="24" fill="red"/></svg>"#;
        let multiline = svg
            .replace("><rect", ">\n<rect")
            .replace("/></svg>", "/>\n</svg>");
        cx.update(|w, cx| {
            for block in [svg.to_string(), multiline, format!("```svg\n{svg}\n```")] {
                let md = format!("前文\n\n{block}\n\n后文");
                let start = md.find(&block).unwrap() as u64;
                let editor = cx.new(|cx| Editor::new(Document::new(&md), cx));
                editor.update(cx, |e, cx| {
                    e.request_parse(w, cx);
                    let bounds = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.)));
                    let pending = e.layout_surface(bounds, w, cx);
                    assert!(pending.media.is_empty());
                    let key = e
                        .pictures
                        .visible
                        .iter()
                        .find(|k| matches!(k, ImageKey::Svg(_, _)))
                        .expect("visible SVG must be queued for background decoding")
                        .clone();
                    let asset = super::pool::load(&key).expect("SVG should decode");
                    assert_eq!(asset.data().size, size(px(40.), px(24.)));
                    e.pictures.items.insert(key, Entry::loaded(asset, 1));
                    let ready = e.layout_surface(bounds, w, cx);
                    let media = ready
                        .media
                        .iter()
                        .find(|m| m.source.start == start)
                        .expect("SVG preview");
                    assert_eq!(media.bounds.size, size(px(40.), px(24.)));
                    e.anchor = 0;
                    e.caret = md.len() as u64;
                    assert!(e.layout_surface(bounds, w, cx).media.is_empty());
                    e.caret = md.find("<rect").unwrap() as u64;
                    e.anchor = e.caret;
                    assert!(e.layout_surface(bounds, w, cx).media.is_empty());
                    assert_eq!(e.document.read(0..e.document.len()).unwrap(), md);
                });
            }
        });
    }

    #[gpui::test]
    fn mixed_or_rejected_svg_keeps_its_markdown(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|w, cx| {
            let invalid = r#"<svg xmlns="http://www.w3.org/2000/svg"><g></svg>"#;
            for block in [invalid, "前缀 <svg></svg>", "<svg></svg> 后缀"] {
                let md = format!("前文\n\n{block}\n\n后文");
                let editor = cx.new(|cx| Editor::new(Document::new(&md), cx));
                editor.update(cx, |e, cx| {
                    e.request_parse(w, cx);
                    let bounds = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.)));
                    let surface = e.layout_surface(bounds, w, cx);
                    assert!(surface.media.is_empty());
                    let key = e
                        .pictures
                        .visible
                        .iter()
                        .find(|k| matches!(k, ImageKey::Svg(_, _)));
                    if block == invalid {
                        assert!(
                            super::pool::load(key.expect("XML validation runs on worker"))
                                .is_none()
                        );
                    } else {
                        assert!(key.is_none());
                    }
                    assert_eq!(e.document.read(0..e.document.len()).unwrap(), md);
                });
            }
        });
    }

    #[gpui::test]
    fn isolated_preedit(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let cases = [
            "![sample](C:/probe.png)\n\n---\n\n正文段落\n\n开始输入",
            "![sample](C:/probe.png)\n\n$$a^2+b^2$$\n\n```mermaid\nflowchart TD\nA-->B\n```\n\n|a|b|\n|---|---|\n|1|2|\n\n开始输入",
            "![sample](C:/probe.png)\n开始输入",
            "开始输入",
        ];
        cx.update(|w, cx| {
            for src in cases {
                let ed = cx.new(|cx| prepare(src, cx));
                ed.update(cx, |e, cx| {
                    let v = e.document.version();
                    let start = snapshot(e, w, cx, "baseline");
                    if src.starts_with("![") {
                        assert_eq!(start.0, 1);
                    }
                    e.replace_and_mark_text_in_range(None, "w", None, w, cx);
                    let pre = snapshot(e, w, cx, "start");
                    e.replace_and_mark_text_in_range(None, "wo'yao", None, w, cx);
                    let upd = snapshot(e, w, cx, "update");
                    assert_eq!(e.document.version(), v);
                    assert!(!e.document.is_dirty());
                    e.unmark_text(w, cx);
                    let cancel = snapshot(e, w, cx, "cancel");
                    assert_eq!(e.document.version(), v);
                    e.replace_and_mark_text_in_range(None, "wo'yao", None, w, cx);
                    e.replace_text_in_range(None, "我要", w, cx);
                    let done = snapshot(e, w, cx, "commit");
                    assert_eq!(
                        e.document.read(0..e.document.len()).unwrap(),
                        format!("{src}我要")
                    );
                    assert_eq!(pre, upd);
                    assert_eq!(pre, start);
                    assert_eq!(start, cancel);
                    assert_eq!(start, done);
                    e.replace_text_in_range(None, "z", w, cx);
                    let ascii = snapshot(e, w, cx, "ASCII");
                    assert_eq!(start, ascii);
                });
            }
        });
    }

    #[gpui::test]
    fn composing_in_table_preserves_grid_and_following_image(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let src = "| a | b |\n|---|---|\n| 中 | next |\n\n![sample](C:/probe.png)";
        cx.update(|w, cx| {
            let editor = cx.new(|cx| prepare(src, cx));
            editor.update(cx, |e, cx| {
                e.caret = src.find("中").unwrap() as u64 + 3;
                e.anchor = e.caret;
                let before = snapshot(e, w, cx, "before");
                assert_eq!((before.0, before.2), (1, 4));
                e.replace_and_mark_text_in_range(None, "wen", None, w, cx);
                assert_eq!(snapshot(e, w, cx, "composing"), before);
                let surface = e.layout_surface(
                    Bounds::new(point(px(0.), px(0.)), size(px(1000.), px(900.))),
                    w,
                    cx,
                );
                assert_eq!(
                    surface.pictures[0].source,
                    src.find("sample").unwrap() as u64 + 3
                );
                assert!(
                    surface
                        .rows
                        .iter()
                        .any(|row| row.start == src.find("next").unwrap() as u64 + 3)
                );
            });
        });
    }
    #[gpui::test]
    fn async_gap(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let head = "![warm](C:/probe.png)\n\n正文";
        let src = format!(
            "{head}\n\n$$a+b$$\n\n```mermaid\nflowchart LR\nA-->B\n```\n\n{}",
            "pad pad pad pad pad pad pad pad pad pad pad pad pad pad pad pad\n\n".repeat(4200)
        );

        let ed = cx.update(|w, cx| {
            let ed = cx.new(|cx| prepare(&src, cx));
            ed.update(cx, |e, cx| {
                e.caret = head.len() as u64;
                e.anchor = e.caret;
                e.request_parse(w, cx);
            });
            ed
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            ed.update(cx, |e, cx| {
                let ready = snapshot(e, w, cx, "ready");
                assert_eq!(ready.0, 1);
                e.replace_text_in_range(None, "a", w, cx);
                assert_eq!(ready, snapshot(e, w, cx, "pending"));
            })
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            ed.update(cx, |e, cx| {
                let ready = snapshot(e, w, cx, "finished");
                assert_eq!(ready.0, 1);
            })
        });
    }

    #[gpui::test]
    fn zoom_scales_mermaid_svg_and_math_with_zero_flicker_density_fallback(
        cx: &mut gpui::TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        let svg_block = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="24"><rect width="40" height="24" fill="#2563eb"/></svg>"##;
        let md = format!(
            "前文\n\n{svg_block}\n\n$$E = mc^2$$\n\n```mermaid\nflowchart LR\nA[输入] --> B[输出]\n```\n\n后文"
        );
        let svg_start = md.find(svg_block).unwrap() as u64;
        let math_start = md.find("$$").unwrap() as u64;
        let mermaid_start = md.find("```mermaid").unwrap() as u64;

        cx.update(|w, cx| {
            let editor = cx.new(|cx| Editor::new(Document::new(&md), cx));
            editor.update(cx, |e, cx| {
                e.request_parse(w, cx);
                let bounds = Bounds::new(point(px(0.), px(0.)), size(px(1200.), px(900.)));
                let s100 = e.layout_surface(bounds, w, cx);
                // Decode initial 100% density buckets for SVG and Mermaid.
                let svg_key = e
                    .pictures
                    .visible
                    .iter()
                    .find(|k| matches!(k, ImageKey::Svg(_, _)))
                    .cloned()
                    .expect("svg queued");
                let diag_key = e
                    .pictures
                    .visible
                    .iter()
                    .find(|k| matches!(k, ImageKey::Diagram { .. }))
                    .cloned()
                    .expect("diagram queued");
                let svg_asset = super::pool::load(&svg_key).expect("svg decodes");
                let diag_asset = super::pool::load(&diag_key).expect("diagram decodes");
                e.pictures
                    .items
                    .insert(svg_key, Entry::loaded(svg_asset, 1));
                e.pictures
                    .items
                    .insert(diag_key, Entry::loaded(diag_asset, 2));

                let ready100 = e.layout_surface(bounds, w, cx);
                let svg_h_100 = f32::from(
                    ready100
                        .media
                        .iter()
                        .find(|m| m.source.start == svg_start)
                        .expect("svg at 100%")
                        .bounds
                        .size
                        .height,
                );
                let math_h_100 = f32::from(
                    s100.media
                        .iter()
                        .find(|m| m.source.start == math_start)
                        .expect("math at 100%")
                        .bounds
                        .size
                        .height,
                );
                let diag_h_100 = f32::from(
                    ready100
                        .media
                        .iter()
                        .find(|m| m.source.start == mermaid_start)
                        .expect("mermaid at 100%")
                        .bounds
                        .size
                        .height,
                );

                // Zoom in to 172% (+3 steps): even BEFORE new density bucket decodes,
                // zero-flicker fallback must keep SVG & Mermaid visible AND scaled larger!
                e.set_zoom(papyrus_theme::ViewZoom::new(3), cx);
                let zoomed_in = e.layout_surface(bounds, w, cx);
                let svg_h_172 = f32::from(
                    zoomed_in
                        .media
                        .iter()
                        .find(|m| m.source.start == svg_start)
                        .expect("svg fallback at 172%")
                        .bounds
                        .size
                        .height,
                );
                let math_h_172 = f32::from(
                    zoomed_in
                        .media
                        .iter()
                        .find(|m| m.source.start == math_start)
                        .expect("math at 172%")
                        .bounds
                        .size
                        .height,
                );
                let diag_h_172 = f32::from(
                    zoomed_in
                        .media
                        .iter()
                        .find(|m| m.source.start == mermaid_start)
                        .expect("mermaid fallback at 172%")
                        .bounds
                        .size
                        .height,
                );
                assert!(svg_h_172 > svg_h_100 * 1.5, "{svg_h_172} vs {svg_h_100}");
                assert!(
                    math_h_172 > math_h_100 * 1.4,
                    "{math_h_172} vs {math_h_100}"
                );
                assert!(
                    diag_h_172 > diag_h_100 * 1.3,
                    "{diag_h_172} vs {diag_h_100}"
                );

                // Zoom out to 57% (-3 steps): math, SVG, and Mermaid must all shrink cleanly.
                e.set_zoom(papyrus_theme::ViewZoom::new(-3), cx);
                let zoomed_out = e.layout_surface(bounds, w, cx);
                let svg_h_57 = f32::from(
                    zoomed_out
                        .media
                        .iter()
                        .find(|m| m.source.start == svg_start)
                        .expect("svg at 57%")
                        .bounds
                        .size
                        .height,
                );
                let math_h_57 = f32::from(
                    zoomed_out
                        .media
                        .iter()
                        .find(|m| m.source.start == math_start)
                        .expect("math at 57%")
                        .bounds
                        .size
                        .height,
                );
                let diag_h_57 = f32::from(
                    zoomed_out
                        .media
                        .iter()
                        .find(|m| m.source.start == mermaid_start)
                        .expect("mermaid at 57%")
                        .bounds
                        .size
                        .height,
                );
                assert!(svg_h_57 < svg_h_100 * 0.7, "{svg_h_57} vs {svg_h_100}");
                assert!(math_h_57 < math_h_100 * 0.75, "{math_h_57} vs {math_h_100}");
                assert!(diag_h_57 < diag_h_100 * 0.7, "{diag_h_57} vs {diag_h_100}");
            });
        });
    }
}
