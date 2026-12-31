//! Viewport-local paper coordinates. Only the vertical anchor is document-sized.
use super::*;
use papyrus_theme::{Pattern, ResolvedTheme};

#[derive(Default)]
pub(crate) struct ScrollOrigin {
    source: u64,
    height: f64,
}

impl ScrollOrigin {
    pub(crate) fn at(&mut self, source: u64, base: f32) -> f64 {
        if self.source != source {
            // An explicit seek can bypass any number of unmeasured blocks.
            // Start a new local coordinate system, without walking the prefix.
            self.source = source;
            self.height = source as f64 * f64::from(base);
        }
        self.height
    }
    pub(crate) fn advance(&mut self, source: u64, delta: f32) {
        self.source = source;
        self.height = if source == 0 {
            0.
        } else {
            self.height + f64::from(delta)
        };
    }
}

#[derive(Clone, Copy)]
pub(crate) struct View {
    pub clip: Bounds<Pixels>,
    pub scroll: f64,
    pub scale: f32,
    pub dpi: f32,
}
impl View {
    #[cfg(feature = "native-smoke")]
    pub(crate) fn dots(self, step: f64) -> impl Iterator<Item = (f32, f32)> {
        let width = f64::from(f32::from(self.clip.size.width));
        let height = f64::from(f32::from(self.clip.size.height));
        axis(0., height, self.scroll, step)
            .flat_map(move |y| axis(0., width, 0., step).map(move |x| (x, y)))
    }

    pub(crate) fn new(
        bounds: Bounds<Pixels>,
        origin: Point<Pixels>,
        width: f32,
        scroll: f64,
        scale: f32,
        dpi: f32,
    ) -> Self {
        let left = origin.x.max(bounds.left());
        let right = (origin.x + px(width)).min(bounds.right() - px(12.));
        let top = if scroll <= 0. {
            origin.y.max(bounds.top())
        } else {
            bounds.top().max(origin.y - px(scroll as f32))
        };
        let scroll = scroll + f64::from(f32::from(top - origin.y));
        Self {
            clip: Bounds::new(
                point(left, top),
                size(
                    (right - left).max(px(0.)),
                    (bounds.bottom() - top).max(px(0.)),
                ),
            ),
            scroll,
            scale,
            dpi,
        }
    }
}

#[cfg(any(test, feature = "native-smoke"))]
fn axis(start: f64, end: f64, offset: f64, step: f64) -> impl Iterator<Item = f32> {
    let phase = offset.rem_euclid(step);
    let first = ((start + phase) / step).ceil() as i64;
    let last = ((end + phase) / step).floor() as i64;
    (first..=last).map(move |i| (i as f64 * step - phase) as f32)
}

/// The center grid and the half-cell-padded tile have different origins.
fn dot_phases(scroll: f64, spacing: f64) -> (f64, f64) {
    (
        scroll.rem_euclid(spacing),
        (scroll + 0.5 * spacing).rem_euclid(spacing),
    )
}

pub(super) fn tint(color: papyrus_theme::Color, alpha: f32) -> Rgba {
    let mut ink = rgb(color.to_u32_rgb());
    ink.a = alpha * f32::from(color.a) / 255.;
    ink
}

#[derive(PartialEq, Clone, Copy)]
struct TileKey {
    spacing: f32,
    diameter: f32,
    scale: f32,
    dpi: f32,
    ink: u32,
    opacity: f32,
}

/// One repeatable tile per editor, never a document-sized texture.
/// The half-step on each side keeps filtering away from neighboring tiles.
#[derive(Default)]
pub(crate) struct TileCache {
    active: Option<(TileKey, Arc<RenderImage>, f32)>,
    pub hits: u64,
    pub misses: u64,
}
impl TileCache {
    pub(crate) fn discard(&mut self, w: &mut Window) {
        if let Some((_, image, _)) = self.active.take() {
            let _ = w.drop_image(image);
        }
    }
    fn prepare(&mut self, key: TileKey, w: &mut Window) -> (Arc<RenderImage>, f32) {
        if let Some((old, image, period)) = &self.active
            && *old == key
        {
            self.hits += 1;
            return (image.clone(), *period);
        }
        self.misses += 1;
        self.discard(w);
        let (tile, period) = raster(key);
        let img = Arc::new(RenderImage::new(vec![image::Frame::new(tile)]));
        self.active = Some((key, img.clone(), period));
        (img, period)
    }
}
fn raster(key: TileKey) -> (image::RgbaImage, f32) {
    let spacing = key.spacing * key.scale;
    // At 125% DPI and 125% zoom the pitch is 37.5 device pixels.
    // A tile with an odd repeat count would lose half a pixel on every seam.
    let upper = (512. / (spacing * key.dpi)).floor().clamp(1., 16.) as u32;
    let repeats = (1..=upper)
        .rev()
        .min_by_key(|&n| {
            let extent = spacing * key.dpi * n as f32;
            ((extent - extent.round()).abs() / n as f32).to_bits()
        })
        .unwrap_or(1);
    let period = spacing * repeats as f32;
    let side = (period * key.dpi).round().clamp(1., 768.) as u32;
    let pitch = side as f32 / repeats as f32;
    let radius = key.diameter * 0.5 * key.scale * side as f32 / period;
    let mut tile = image::RgbaImage::new(side, side);
    let [red, green, blue, alpha] = key.ink.to_be_bytes();
    let extent = (radius + 0.5).ceil() as i32;
    for j in 0..repeats {
        let y = (j as f32 + 0.5) * pitch;
        for i in 0..repeats {
            let x = (i as f32 + 0.5) * pitch;
            for py in (y as i32 - extent).max(0)..=(y as i32 + extent).min(side as i32 - 1) {
                for col in (x as i32 - extent).max(0)..=(x as i32 + extent).min(side as i32 - 1) {
                    let d = (col as f32 + 0.5 - x).hypot(py as f32 + 0.5 - y);
                    let a = ((radius + 0.5 - d).clamp(0., 1.) * key.opacity * f32::from(alpha))
                        .round() as u8;
                    if a > 0 {
                        tile.put_pixel(col as u32, py as u32, image::Rgba([blue, green, red, a]));
                    }
                }
            }
        }
    }
    (tile, period)
}

pub(super) fn texture(
    theme: &ResolvedTheme,
    state: &SurfacePaint,
    window: &mut Window,
    cache: &mut TileCache,
) {
    let Some(view) = state.paper else { return };
    let clip = view.clip;
    if theme.paper.pattern == Pattern::Plain
        || clip.size.width <= px(0.)
        || clip.size.height <= px(0.)
    {
        return;
    }
    #[cfg(feature = "native-smoke")]
    let mut count = 0usize;
    #[cfg(feature = "native-smoke")]
    let timer = std::time::Instant::now();
    window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
        match theme.paper.pattern {
            Pattern::Plain => {}
            Pattern::Dots => {
                let dots = theme.paper.dots;
                let spacing = f64::from(dots.spacing_px * view.scale);
                #[cfg(feature = "native-smoke")]
                {
                    count = view.dots(spacing).count();
                }
                let c = theme.ink.body;
                let key = TileKey {
                    spacing: dots.spacing_px,
                    diameter: dots.diameter_px,
                    scale: view.scale,
                    dpi: view.dpi,
                    ink: u32::from_be_bytes([c.r, c.g, c.b, c.a]),
                    opacity: dots.opacity,
                };
                let (tile, period) = cache.prepare(key, window);
                let pad = spacing * 0.5;
                let (_, phase) = dot_phases(view.scroll, spacing);
                let side = px(period);
                let mut top = clip.top() - px(phase as f32);
                while top < clip.bottom() {
                    let mut left = clip.left() - px(pad as f32);
                    while left < clip.right() {
                        let rect = Bounds::new(point(left, top), size(side, side));
                        let _ = window.paint_image(
                            clip,
                            rect,
                            Default::default(),
                            tile.clone(),
                            0,
                            false,
                        );
                        left += side;
                    }
                    top += side;
                }
            }
            Pattern::Ruled => {
                let ruled = theme.paper.ruled;
                let color = tint(theme.ink.body, ruled.opacity);
                let thickness = px(1. / view.dpi);
                for row in &state.rows {
                    if !row.rule
                        || row.cell.is_some()
                        || row.origin.y >= clip.bottom()
                        || row.origin.y + row.height <= clip.top()
                    {
                        continue;
                    }
                    let baseline = row.origin.y
                        + (row.height - row.shape.ascent - row.shape.descent) * 0.5
                        + row.shape.ascent;
                    let bottom = baseline + row.shape.descent;
                    let y =
                        (baseline + row.font_size * ruled.offset_em).max(bottom + thickness * 0.5);
                    if y + thickness <= row.origin.y + row.height {
                        #[cfg(feature = "native-smoke")]
                        {
                            count += 1;
                        }
                        window.paint_quad(fill(
                            Bounds::new(point(clip.left(), y), size(clip.size.width, thickness)),
                            color,
                        ));
                    }
                }
            }
        }
    });
    #[cfg(feature = "native-smoke")]
    if std::env::var("PAPYRUS_THEME_CASE").as_deref() == Ok("paper") {
        let phase = if theme.paper.pattern == Pattern::Dots {
            let spacing = f64::from(theme.paper.dots.spacing_px * view.scale);
            let (scroll, tile) = dot_phases(view.scroll, spacing);
            format!("spacing={spacing:.3} scroll_phase={scroll:.3} tile_phase={tile:.3}")
        } else {
            "scroll_phase=na tile_phase=na".into()
        };
        eprintln!(
            "texture kind={:?} count={count} clip={:?} scale={} dpi={} {phase} texture_scratch_bytes=0 tile_hits={} tile_misses={} submit_us={}",
            theme.paper.pattern,
            view.clip,
            view.scale,
            view.dpi,
            cache.hits,
            cache.misses,
            timer.elapsed().as_micros()
        );
    }
}

/// Grapheme coverage in visual order, retaining gaps between bidi runs.
pub(crate) fn bands(
    marks: &[Range<usize>],
    fragment: &Range<usize>,
    map: &layout::Stops,
) -> Vec<Range<Pixels>> {
    if marks.is_empty() {
        return vec![];
    }
    let mut spans = Vec::<Range<Pixels>>::new();
    let start = marks.partition_point(|m| m.end <= fragment.start);
    for mark in &marks[start..] {
        if mark.start >= fragment.end {
            break;
        }
        let a = mark.start.max(fragment.start) - fragment.start;
        let b = mark.end.min(fragment.end) - fragment.start;
        spans.extend(map.intervals(a..b));
    }
    // Each marker is encountered in display-byte order, not visual order.
    // A late interval may bridge more than one earlier band.
    spans.sort_unstable_by_key(|r| r.start);
    let mut written = 0;
    for read in 0..spans.len() {
        if written > 0 && spans[read].start <= spans[written - 1].end {
            spans[written - 1].end = spans[written - 1].end.max(spans[read].end);
        } else {
            spans.swap(written, read);
            written += 1;
        }
    }
    spans.truncate(written);
    spans
}

pub(super) fn highlight(theme: &ResolvedTheme, row: &Row, window: &mut Window) {
    let brush = theme.strokes.highlight;
    let scale = f32::from(row.font_size) / theme.roles.body.size_px;
    let band_h = (row.font_size * brush.height_em).min(row.height);
    let y = row.origin.y + (row.height - band_h) * 0.68;
    let over = px((brush.overhang_px * scale).min(1.5));
    let color = tint(theme.ink.highlight, brush.opacity);
    let mut last = -over;
    for (i, r) in row.highlights.iter().enumerate() {
        let left = (r.start - over).max(last);
        let right = (r.end + over).min(
            row.highlights
                .get(i + 1)
                .map_or(row.shape.width + over, |next| (r.end + next.start) * 0.5),
        );
        last = right;
        if right > left {
            let rect = Bounds::new(point(row.origin.x + left, y), size(right - left, band_h));
            window.paint_quad(
                fill(rect, color).corner_radii((band_h * 0.12).min((right - left) * 0.5)),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ScrollOrigin, View, axis};
    use gpui::{Bounds, point, px, size};

    #[test]
    fn phase_uses_resolved_pitch_and_tile_padding() {
        let pitch = 30.5 * 1.25;
        assert_eq!(super::dot_phases(8., pitch), (8., 27.0625));
        assert_eq!(super::dot_phases(-8., pitch), (30.125, 11.0625));
        assert_eq!(
            super::dot_phases(pitch * 1_000_000. + 8., pitch),
            (8., 27.0625)
        );
    }

    #[test]
    fn phase_roundtrip_and_dpi_grid_use_clipped_logical_coordinates() {
        for dpi in [1., 1.25, 1.5, 2.] {
            for scale in [1., 1.25, 1.5, 2.] {
                let step = 24. * scale;
                let clip = Bounds::new(point(px(50.), px(30.)), size(px(920.), px(612.)));
                let actual =
                    View::new(clip, point(px(102.), px(82.)), 700., 97., scale as f32, dpi);
                assert_eq!(actual.clip.left(), px(102.));
                assert_eq!(actual.clip.right(), px(802.));
                assert_eq!(actual.clip.top(), clip.top());
                assert_eq!(actual.scroll, 45.);
                let ys: Vec<_> = axis(0., 612., actual.scroll, step).collect();
                assert!(ys.len() <= 1 + (612. / step).floor() as usize);
                for y in ys.windows(2) {
                    assert_eq!(y[1] - y[0], step as f32);
                    assert!(((y[0] * dpi).round() - (y[0] * dpi)).abs() <= 0.51);
                }
                let mut local = ScrollOrigin::default();
                let start = local.at(10000000001, 30.625);
                let rows = |y| axis(0., 612., y, step).collect::<Vec<_>>();
                assert_eq!(rows(start), rows(start + step * 12000.));
                local.advance(10000001003, 438.125);
                local.advance(10000000001, -438.125);
                assert_eq!(rows(local.at(10000000001, 30.625)), rows(start));
                assert_ne!(rows(start), rows(start + 3.));
            }
        }
    }

    #[test]
    fn repeated_tiles_have_an_empty_seam_and_device_correct_ink() {
        use super::{TileKey, raster};
        for dpi in [1., 1.25, 1.5, 2.] {
            for scale in [1., 1.25, 1.5, 2.] {
                let key = TileKey {
                    spacing: 24.,
                    diameter: 1.2,
                    scale,
                    dpi,
                    ink: 0x123456ff,
                    opacity: 0.08,
                };
                let (tile, period) = raster(key);
                assert_eq!(tile.width(), tile.height());
                assert!((period * dpi - tile.width() as f32).abs() <= 0.5);
                let q = 24. * dpi * scale;
                assert_eq!(tile.width() as f32 % q, 0.);
                assert_eq!(tile.height() as f32 % q, 0.);
                let mut centers = vec![];
                let mut energy = 0.;
                for (x, y, pixel) in tile.enumerate_pixels() {
                    if pixel[3] > 0 {
                        assert_eq!(&pixel.0[..3], &[0x56, 0x34, 0x12]);
                        assert!(pixel[3] <= 21);
                        let dx = (x as f32 + 0.5).rem_euclid(q) - q * 0.5;
                        let dy = (y as f32 + 0.5).rem_euclid(q) - q * 0.5;
                        assert!(dx.hypot(dy) <= 0.6 * scale * dpi + 0.51);
                        energy += f32::from(pixel[3]);
                        centers.push(x);
                    }
                }
                assert!(energy > 0. && centers.iter().all(|x| *x > 0 && *x < tile.width() - 1));
                assert!(tile.as_raw().len() <= 768 * 768 * 4);
            }
        }
    }

    #[test]
    fn viewport_work_depends_on_clip_not_document_bytes() {
        for lines in [20usize, 200] {
            let mut reference = None;
            for source in [0u64, 1_000_000, 9_000_000_000, 1_000_000_000_000] {
                let n = axis(0., 800., 0., 24.).count()
                    * axis(0., lines as f64 * 30.6, source as f64, 24.).count();
                assert!(n <= 34 * (1 + (lines as f64 * 30.6 / 24.).ceil() as usize));
                let first = *reference.get_or_insert(n);
                assert!(n.abs_diff(first) <= 34);
            }
        }
    }
}
