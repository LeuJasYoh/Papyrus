use super::delimiters::{delimiter_path, large_delimiter};
use super::{Draw, Media, shape};
use crate::*;
use papyrus_media::diagram;
use papyrus_media::math as rich_math;
use papyrus_typeset::math::{self, MathDraw};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const MAX_MATH_CACHE_ENTRIES: usize = 1024;
const MAX_MATH_PAINT_CACHE_ENTRIES: usize = 512;
const MAX_MATH_ENGINE_BUCKETS: usize = 8;
const MAX_GLYPH_CACHE_ENTRIES: usize = 4096;
type MathLayoutMap = HashMap<rich_math::MathGeometryKey, Arc<math::MathLayout>>;

pub(crate) fn theme_rgba(color: papyrus_theme::Color) -> Rgba {
    Rgba {
        r: f32::from(color.r) / 255.0,
        g: f32::from(color.g) / 255.0,
        b: f32::from(color.b) / 255.0,
        a: f32::from(color.a) / 255.0,
    }
}

fn rgba_to_u8(color: Rgba) -> [u8; 4] {
    [
        (color.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (color.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (color.b.clamp(0.0, 1.0) * 255.0).round() as u8,
        (color.a.clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

/// Deterministic fingerprint of document-scoped LaTeX macro declarations so
/// math geometry caches distinguish identical formula bodies under different
/// macro environments.
pub(crate) fn macro_env_hash(parsed: Option<&papyrus_markdown::ParsedDocument>) -> u64 {
    let Some(parsed) = parsed else {
        return 0;
    };
    let mut hash = 0xcbf29ce484222325u64;
    let mut saw_macro = false;
    for ev in &parsed.events {
        let (pulldown_cmark::Event::DisplayMath(src) | pulldown_cmark::Event::InlineMath(src)) =
            &ev.event
        else {
            continue;
        };
        if src.contains(r"\newcommand")
            || src.contains(r"\renewcommand")
            || src.contains(r"\providecommand")
            || src.contains(r"\def")
            || src.contains(r"\DeclareMathOperator")
        {
            saw_macro = true;
            for b in src.as_bytes() {
                hash = (hash ^ u64::from(*b)).wrapping_mul(0x100000001b3);
            }
            hash = (hash ^ 0xff).wrapping_mul(0x100000001b3);
        }
    }
    if saw_macro { hash } else { 0 }
}

/// Font-metric identity for math fallback glyphs (`\text{...}`, CJK, symbols).
/// Windows sharing a font family and generation safely share color-independent
/// RaTeX geometry, while windows with different fonts or generations stay isolated.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct MathFontKey {
    pub(crate) text_font_family: String,
    pub(crate) font_generation: u64,
}

impl MathFontKey {
    pub(crate) fn resolve(
        theme: &papyrus_theme::DocumentTheme,
        snapshot: &papyrus_theme::ResolvedTheme,
    ) -> Self {
        let primary_math_text = snapshot
            .roles
            .math_text
            .faces
            .first()
            .and_then(|id| papyrus_theme::family(id));
        let text_font_family = if primary_math_text == Some("LXGW WenKai") {
            if theme.body_font_family == "LXGW WenKai" {
                "LXGW WenKai".to_owned()
            } else {
                "Microsoft YaHei".to_owned()
            }
        } else if snapshot.font_generation > 0
            && snapshot
                .roles
                .body
                .faces
                .first()
                .is_some_and(|id| id.starts_with("user."))
        {
            theme.body_font_family.clone()
        } else {
            "Microsoft YaHei".to_owned()
        };
        Self {
            text_font_family,
            font_generation: snapshot.font_generation,
        }
    }
}

/// Context passed into math layout/rendering. Carries the window text system,
/// resolved theme snapshot (for `paint_key`, `font_generation`, `ink.math`,
/// and `paper.background`), and active macro environment hash.
#[derive(Clone, Copy)]
pub(crate) struct MathContext<'a> {
    pub(crate) window: &'a Window,
    pub(crate) theme: &'a papyrus_theme::DocumentTheme,
    pub(crate) snapshot: &'a papyrus_theme::ResolvedTheme,
    pub(crate) target_bg: papyrus_theme::Color,
    pub(crate) macro_env_hash: u64,
}

impl<'a> MathContext<'a> {
    pub(crate) fn new(
        window: &'a Window,
        theme: &'a papyrus_theme::DocumentTheme,
        snapshot: &'a papyrus_theme::ResolvedTheme,
        macro_env_hash: u64,
    ) -> Self {
        Self {
            window,
            theme,
            snapshot,
            target_bg: snapshot.paper.background,
            macro_env_hash,
        }
    }

    pub(crate) fn with_target_bg(mut self, target_bg: papyrus_theme::Color) -> Self {
        self.target_bg = target_bg;
        self
    }

    pub(crate) fn font_key(&self) -> MathFontKey {
        MathFontKey::resolve(self.theme, self.snapshot)
    }

    pub(crate) fn geometry_key(
        &self,
        source: &str,
        display: bool,
        effective_size_px: f32,
    ) -> rich_math::MathGeometryKey {
        let font_key = self.font_key();
        let size_tenths = if effective_size_px.is_finite() && effective_size_px > 0.0 {
            (effective_size_px * 10.0).round() as u32
        } else {
            0
        };
        rich_math::MathGeometryKey {
            source: source.to_owned(),
            macro_env_hash: self.macro_env_hash,
            style: if display {
                rich_math::Style::Display
            } else {
                rich_math::Style::Text
            },
            metrics_version: rich_math::MATH_METRICS_VERSION,
            font_generation: font_key.font_generation,
            text_font_family: font_key.text_font_family,
            effective_size_tenths: size_tenths,
        }
    }

    pub(crate) fn paint_key(
        &self,
        geometry: rich_math::MathGeometryKey,
        default_ink: Rgba,
    ) -> rich_math::MathPaintKey {
        let scale_pct = (self.window.scale_factor().max(1.0) * 100.0).round() as u32;
        rich_math::MathPaintKey {
            geometry,
            paint_hash: self.snapshot.paint_key,
            default_ink_rgba: rgba_to_u8(default_ink),
            target_bg_rgba: [
                self.target_bg.r,
                self.target_bg.g,
                self.target_bg.b,
                self.target_bg.a,
            ],
            color_space: rich_math::MathColorSpace::Srgb,
            pixel_scale_pct: scale_pct,
        }
    }
}

type MathEngineBucketKey = (String, u64, u32);
type MathEnginePool = Mutex<HashMap<MathEngineBucketKey, Arc<Mutex<rich_math::Engine>>>>;

fn native_math_engine(font_key: &MathFontKey) -> Arc<Mutex<rich_math::Engine>> {
    static POOL: OnceLock<MathEnginePool> = OnceLock::new();
    let pool = POOL.get_or_init(|| Mutex::new(HashMap::new()));
    let bucket_key = (
        font_key.text_font_family.clone(),
        font_key.font_generation,
        rich_math::MATH_METRICS_VERSION,
    );
    let mut guard = pool.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(engine) = guard.get(&bucket_key) {
        return Arc::clone(engine);
    }
    if guard.len() >= MAX_MATH_ENGINE_BUCKETS {
        guard.clear();
    }
    let engine = Arc::new(Mutex::new(rich_math::Engine::default()));
    guard.insert(bucket_key, Arc::clone(&engine));
    engine
}

fn is_wide_fallback_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x1100..=0x115F
            | 0x2E80..=0x303E
            | 0x3041..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x2FFFD
    )
}

fn fallback_font_for(name: &str) -> gpui::Font {
    let mut font = gpui::font("Microsoft YaHei");
    font.fallbacks = Some(FontFallbacks::from_fonts(vec![
        "Source Han Serif SC".into(),
        "Segoe UI Symbol".into(),
        "Segoe UI Emoji".into(),
        "Cambria Math".into(),
        "Times New Roman".into(),
    ]));
    if name.contains("Bold") {
        font.weight = FontWeight::BOLD;
    }
    if name.contains("Italic") {
        font.style = FontStyle::Italic;
    }
    font
}

fn math_text_font(name: &str, text_font_family: &str) -> gpui::Font {
    if name.contains("Emoji") {
        let mut font = gpui::font("Segoe UI Emoji");
        font.fallbacks = Some(FontFallbacks::from_fonts(vec![
            "Segoe UI Symbol".into(),
            "Microsoft YaHei".into(),
        ]));
        return font;
    }
    if text_font_family == "LXGW WenKai" {
        let mut font = gpui::font("LXGW WenKai");
        font.fallbacks = Some(FontFallbacks::from_fonts(vec![
            "Microsoft YaHei".into(),
            "SimSun".into(),
            "Segoe UI Symbol".into(),
            "Cambria Math".into(),
            "Segoe UI Emoji".into(),
        ]));
        // Vellum ships LXGW WenKai Regular only; never pick a different system Bold/Italic face.
        return font;
    }
    if !text_font_family.is_empty() && text_font_family != "Microsoft YaHei" {
        let mut font = gpui::font(SharedString::from(text_font_family.to_owned()));
        font.fallbacks = Some(FontFallbacks::from_fonts(vec![
            "Microsoft YaHei".into(),
            "Source Han Serif SC".into(),
            "Segoe UI Symbol".into(),
            "Segoe UI Emoji".into(),
            "Cambria Math".into(),
            "Times New Roman".into(),
        ]));
        return font;
    }
    fallback_font_for(name)
}

fn katex_font_for(name: &str) -> gpui::Font {
    let (family, style) = name.split_once('-').unwrap_or((name, "Regular"));
    let mut font = match family {
        "CJK" | "Emoji" => fallback_font_for(name),
        _ => gpui::font(SharedString::from(format!("KaTeX_{family}"))),
    };
    if style.contains("Bold") {
        font.weight = FontWeight::BOLD;
    }
    if style.contains("Italic") {
        font.style = FontStyle::Italic;
    }
    font
}

/// Measure a non-KaTeX glyph (CJK, emoji, extended Unicode) in `em` units using
/// GPUI's live DirectWrite text system, falling back to `papyrus-media`'s real
/// system font metrics (for headless/test text systems) and safe width bounds.
///
/// The `gpui::black()` color in `TextRun` is measurement-only: `shaped` is never
/// painted, and only advance width / ascent / descent are extracted.
fn measure_fallback_glyph_em(
    w: &Window,
    ch: char,
    text_font_family: &str,
) -> rich_math::GlyphMetrics {
    const SAMPLE_PX: f32 = 64.0;
    let mut buf = [0u8; 4];
    let s = ch.encode_utf8(&mut buf);
    let text: SharedString = s.to_owned().into();
    let run = TextRun {
        len: text.len(),
        font: math_text_font("CJK-Regular", text_font_family),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped = w
        .text_system()
        .shape_line(text, px(SAMPLE_PX), &[run], None);
    let width_px = f32::from(shaped.width);
    let ascent_px = f32::from(shaped.ascent);
    let descent_px = f32::from(shaped.descent);
    let total_v = ascent_px + descent_px;
    if width_px.is_finite()
        && width_px > 0.0
        && total_v.is_finite()
        && (24.0..=140.0).contains(&total_v)
    {
        return rich_math::GlyphMetrics {
            width: f64::from(width_px / SAMPLE_PX),
            height: f64::from((ascent_px / SAMPLE_PX).max(0.0)),
            depth: f64::from((descent_px / SAMPLE_PX).max(0.0)),
        };
    }
    if let Some(m) = diagram::measure_fallback_glyph_em(ch) {
        return m;
    }
    if is_wide_fallback_char(ch) {
        rich_math::GlyphMetrics {
            width: 1.0,
            height: 0.85,
            depth: 0.15,
        }
    } else {
        rich_math::GlyphMetrics {
            width: 0.6,
            height: 0.75,
            depth: 0.2,
        }
    }
}

/// Lay out a LaTeX formula with real CJK and non-KaTeX fallback glyph metrics.
/// Returned `Scene` is color-independent geometry (carrying `foreground: bool`
/// color provenance per item) and is shared across Light/Dark themes with the
/// same [`MathFontKey`].
pub(crate) fn layout_math_scene(
    source: &str,
    display: bool,
    w: &Window,
    font_key: &MathFontKey,
    macro_env_hash: u64,
) -> Option<Arc<rich_math::Scene>> {
    let style = if display {
        rich_math::Style::Display
    } else {
        rich_math::Style::Text
    };
    let engine_arc = native_math_engine(font_key);
    let initial = {
        let mut engine = engine_arc.lock().unwrap_or_else(|e| e.into_inner());
        engine
            .render_with_macro_env(source, macro_env_hash, style)
            .ok()?
    };
    if initial.missing_metrics.is_empty() {
        return Some(initial);
    }
    let measured: Vec<(char, rich_math::GlyphMetrics)> = initial
        .missing_metrics
        .iter()
        .filter_map(|&cp| {
            let ch = char::from_u32(cp)?;
            Some((
                ch,
                measure_fallback_glyph_em(w, ch, &font_key.text_font_family),
            ))
        })
        .collect();
    if measured.is_empty() {
        return Some(initial);
    }
    let mut engine = engine_arc.lock().unwrap_or_else(|e| e.into_inner());
    let _ = engine.set_metrics(measured);
    engine
        .render_with_macro_env(source, macro_env_hash, style)
        .ok()
}

#[derive(Clone)]
enum ResolvedGlyph {
    Atlas(gpui::FontId, gpui::GlyphId),
    Outline(Arc<Vec<mathglyph::PathCommand>>),
}

type MathGlyphCache = Mutex<HashMap<(String, u32, bool, String, u64), Option<ResolvedGlyph>>>;

fn resolve_math_glyph(
    font: &str,
    codepoint: u32,
    fallback: bool,
    font_key: &MathFontKey,
    window: &Window,
) -> Option<ResolvedGlyph> {
    static CACHE: OnceLock<MathGlyphCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (
        font.to_owned(),
        codepoint,
        fallback,
        font_key.text_font_family.clone(),
        font_key.font_generation,
    );
    if let Some(hit) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
    {
        return hit;
    }
    let ch = char::from_u32(codepoint);
    let resolved = ch.and_then(|ch| {
        if !fallback
            && mathglyph::font_bytes(&format!("KaTeX_{font}.ttf")).is_some()
            && !mathglyph::katex_has_m_glyph(font)
        {
            return mathglyph::katex_glyph_outline(font, codepoint).map(ResolvedGlyph::Outline);
        }
        // `gpui::black()` is strictly a lookup placeholder: `line` is never painted;
        // only `(font_id, glyph.id)` are extracted and tinted at paint time.
        let text: SharedString = ch.to_string().into();
        let run = TextRun {
            len: text.len(),
            font: if fallback {
                math_text_font(font, &font_key.text_font_family)
            } else {
                katex_font_for(font)
            },
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window.text_system().shape_line(text, px(16.), &[run], None);
        let run = line.runs.first()?;
        let glyph = run.glyphs.first()?;
        Some(ResolvedGlyph::Atlas(run.font_id, glyph.id))
    });
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= MAX_GLYPH_CACHE_ENTRIES && !guard.contains_key(&key) {
        guard.clear();
    }
    guard.insert(key, resolved.clone());
    resolved
}

pub(crate) fn scene_color(c: &rich_math::Color, ink: Rgba) -> Hsla {
    let [r, g, b, a] = rich_math::resolve_math_color(c, [ink.r, ink.g, ink.b, ink.a]);
    Rgba { r, g, b, a }.into()
}

fn paint_outline_commands(
    commands: &[mathglyph::PathCommand],
    map: impl Fn(f64, f64) -> Point<Pixels>,
    color: Hsla,
    window: &mut Window,
) {
    let mut builder = PathBuilder::fill();
    for cmd in commands {
        match *cmd {
            mathglyph::PathCommand::MoveTo { x, y } => builder.move_to(map(x, y)),
            mathglyph::PathCommand::LineTo { x, y } => builder.line_to(map(x, y)),
            mathglyph::PathCommand::QuadTo { x1, y1, x, y } => {
                builder.curve_to(map(x, y), map(x1, y1))
            }
            mathglyph::PathCommand::CubicTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => builder.cubic_bezier_to(map(x, y), map(x1, y1), map(x2, y2)),
            mathglyph::PathCommand::Close => builder.close(),
        }
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn paint_scene_commands(
    commands: &[rich_math::Command],
    fill: bool,
    stroke_px: f32,
    map: impl Fn(f64, f64) -> Point<Pixels>,
    color: Hsla,
    window: &mut Window,
) {
    let mut builder = if fill {
        PathBuilder::fill()
    } else {
        PathBuilder::stroke(px(stroke_px.max(0.75)))
    };
    for cmd in commands {
        match *cmd {
            rich_math::Command::MoveTo { x, y } => builder.move_to(map(x, y)),
            rich_math::Command::LineTo { x, y } => builder.line_to(map(x, y)),
            rich_math::Command::QuadTo { x1, y1, x, y } => builder.curve_to(map(x, y), map(x1, y1)),
            rich_math::Command::CubicTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => builder.cubic_bezier_to(map(x, y), map(x1, y1), map(x2, y2)),
            rich_math::Command::Close => builder.close(),
        }
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

pub(super) fn paint_math_scene(
    scene: &rich_math::Scene,
    origin: Point<Pixels>,
    font_size: Pixels,
    ink: Rgba,
    font_key: &MathFontKey,
    window: &mut Window,
) {
    let fs = f32::from(font_size);
    let at = |x: f64, y: f64| point(origin.x + px(x as f32 * fs), origin.y + px(y as f32 * fs));
    let min_px = 1.0 / window.scale_factor().max(1.0);
    for item in &scene.items {
        match item {
            rich_math::Item::Glyph {
                x,
                y,
                scale,
                font,
                codepoint,
                fallback,
                color,
            } => {
                let tint = scene_color(color, ink);
                match resolve_math_glyph(font, *codepoint, *fallback, font_key, window) {
                    Some(ResolvedGlyph::Atlas(font_id, glyph_id)) => {
                        let _ = window.paint_glyph(
                            at(*x, *y),
                            font_id,
                            glyph_id,
                            px(fs * *scale as f32),
                            tint,
                        );
                    }
                    Some(ResolvedGlyph::Outline(cmds)) => {
                        let (gx, gy, k) = (*x, *y, *scale);
                        paint_outline_commands(
                            &cmds,
                            |px_, py_| at(gx + px_ * k, gy + py_ * k),
                            tint,
                            window,
                        );
                    }
                    None => {}
                }
            }
            rich_math::Item::Line {
                x,
                y,
                width,
                thickness,
                dashed,
                color,
            } => {
                let tint = scene_color(color, ink);
                let h = (*thickness as f32 * fs).max(min_px);
                let w_px = (*width as f32 * fs).max(0.0);
                let top_y = origin.y + px(*y as f32 * fs - h * 0.5);
                let start_x = origin.x + px(*x as f32 * fs);
                if *dashed {
                    let dash = (h * 3.0).max(3.0);
                    let gap = (h * 2.0).max(2.0);
                    let mut cursor = 0.0f32;
                    while cursor < w_px {
                        let seg = dash.min(w_px - cursor);
                        window.paint_quad(fill(
                            Bounds::new(point(start_x + px(cursor), top_y), size(px(seg), px(h))),
                            tint,
                        ));
                        cursor += dash + gap;
                    }
                } else {
                    window.paint_quad(fill(
                        Bounds::new(point(start_x, top_y), size(px(w_px), px(h))),
                        tint,
                    ));
                }
            }
            rich_math::Item::Rect {
                x,
                y,
                width,
                height,
                color,
            } => {
                let tint = scene_color(color, ink);
                window.paint_quad(fill(
                    Bounds::new(
                        at(*x, *y),
                        size(px(*width as f32 * fs), px(*height as f32 * fs)),
                    ),
                    tint,
                ));
            }
            rich_math::Item::Path {
                x,
                y,
                commands,
                fill: is_fill,
                color,
            } => {
                let tint = scene_color(color, ink);
                paint_scene_commands(
                    commands,
                    *is_fill,
                    (fs * 0.055).max(0.85),
                    |px_, py_| at(x + px_, y + py_),
                    tint,
                    window,
                );
            }
        }
    }
}

fn cached_math_layout(
    key: rich_math::MathGeometryKey,
    font_size: f32,
    measure: impl Fn(&str, f32) -> f32,
) -> Option<Arc<math::MathLayout>> {
    static CACHE: OnceLock<Mutex<MathLayoutMap>> = OnceLock::new();
    let mutex = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = mutex.lock()
        && let Some(hit) = guard.get(&key)
    {
        return Some(hit.clone());
    }
    let computed = Arc::new(math::layout(&key.source, font_size, measure)?);
    if let Ok(mut guard) = mutex.lock() {
        if guard.len() >= MAX_MATH_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(key, computed.clone());
    }
    Some(computed)
}

#[derive(Clone)]
enum PrecoloredFallbackItem {
    Text {
        shaped: Arc<ShapedLine>,
        dx: f32,
        dy: f32,
        line_h: f32,
    },
    Delimiter {
        glyph: super::delimiters::DelimiterGlyph,
        dx: f32,
        dy: f32,
        width: Pixels,
        height: Pixels,
        stroke: Pixels,
        color: Rgba,
        fallback_shaped: Arc<ShapedLine>,
        fallback_line_h: f32,
    },
    Rule {
        dx: f32,
        dy: f32,
        width: f32,
        height: f32,
        color: Rgba,
    },
}

struct PreparedFallbackMath {
    width: f32,
    height: f32,
    items: Vec<PrecoloredFallbackItem>,
}

type FallbackPaintMap = HashMap<(rich_math::MathPaintKey, u32), Arc<PreparedFallbackMath>>;

fn cached_fallback_paint(
    paint_key: rich_math::MathPaintKey,
    layout: &math::MathLayout,
    max_width: f32,
    font_size: f32,
    color: Rgba,
    w: &Window,
) -> Arc<PreparedFallbackMath> {
    static CACHE: OnceLock<Mutex<FallbackPaintMap>> = OnceLock::new();
    let width_tenths = if max_width.is_finite() && max_width > 0.0 {
        (max_width * 10.0).round() as u32
    } else {
        0
    };
    let cache_key = (paint_key, width_tenths);
    let mutex = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = mutex.lock()
        && let Some(hit) = guard.get(&cache_key)
    {
        return Arc::clone(hit);
    }
    let factor = (max_width / layout.width).min(1.);
    let mut items = Vec::with_capacity(layout.draws.len());
    for draw in &layout.draws {
        match draw {
            MathDraw::Text { text, x, y, size } => {
                let shaped = Arc::new(shape(w, text, *size * factor, true, color));
                let dx = *x * factor;
                let dy = *y * factor;
                let line_h = *size * factor * 1.2;
                if let Some(glyph) = large_delimiter(text, *size, font_size) {
                    let stroke = px((*size * factor * 0.075).max(1.0));
                    items.push(PrecoloredFallbackItem::Delimiter {
                        glyph,
                        dx,
                        dy,
                        width: shaped.width,
                        height: px(*size * factor),
                        stroke,
                        color,
                        fallback_shaped: shaped,
                        fallback_line_h: line_h,
                    });
                } else {
                    items.push(PrecoloredFallbackItem::Text {
                        shaped,
                        dx,
                        dy,
                        line_h,
                    });
                }
            }
            MathDraw::Rule {
                x,
                y,
                width,
                height,
            } => {
                items.push(PrecoloredFallbackItem::Rule {
                    dx: *x * factor,
                    dy: *y * factor,
                    width: *width * factor,
                    height: (*height * factor).max(1.),
                    color,
                });
            }
        }
    }
    let prepared = Arc::new(PreparedFallbackMath {
        width: layout.width * factor,
        height: layout.height * factor,
        items,
    });
    if let Ok(mut guard) = mutex.lock() {
        if guard.len() >= MAX_MATH_PAINT_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(cache_key, Arc::clone(&prepared));
    }
    prepared
}

/// Diagnose a single LaTeX formula using `papyrus_media::math::diagnose_syntax`
/// and map any local byte span back to exact document UTF-8 byte coordinates.
pub(crate) fn diagnose_formula_span(
    source: &str,
    body_start: u64,
    span: Range<u64>,
) -> Option<MathDiagnosticEntry> {
    let diag = rich_math::diagnose_syntax(source)?;
    let mapped = match diag.range {
        Some(local) if local.start <= source.len() => {
            let start = (body_start + local.start as u64).clamp(span.start, span.end);
            let raw_end = (body_start + local.end.min(source.len()) as u64).clamp(start, span.end);
            let end = if raw_end == start && start < span.end {
                let tail = &source[local.start..];
                let ch_len = tail.chars().next().map_or(1, char::len_utf8) as u64;
                (start + ch_len).min(span.end)
            } else {
                raw_end
            };
            start..end
        }
        _ => span,
    };
    Some(MathDiagnosticEntry {
        source: mapped,
        message: diag.message,
    })
}

/// Quiet paper-styled indicator for a display math block that only defines
/// document-scoped LaTeX macros (e.g. `\newcommand`, `\DeclareMathOperator`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn macro_definition_badge(
    names: &[String],
    span: Range<u64>,
    origin: Point<Pixels>,
    width: f32,
    font_size: f32,
    theme: &papyrus_theme::DocumentTheme,
    w: &Window,
) -> Media {
    let label = format!("文档数学宏：{}", names.join("  "));
    let fs = (font_size * 0.80).max(9.0);
    let pad_x = (fs * 0.95).max(8.0);
    let pad_y = (fs * 0.42).max(4.0);
    let ink = rgb(theme.text_muted.to_u32_rgb());
    let bg = rgb(theme.surface_bg.to_u32_rgb());
    let border = rgb(theme.border_color.to_u32_rgb());
    let shaped = shape(w, &label, fs, false, ink);
    let min_w = (110.0 * (font_size / 16.0)).clamp(90.0, width.max(90.0));
    let card_w = (f32::from(shaped.width) + pad_x * 2.0).clamp(min_w, width.max(min_w));
    let card_h = (fs * 1.4 + pad_y * 2.0).max(18.0);
    let x = origin.x + px(((width - card_w) * 0.5).max(0.0));
    let y = origin.y + px(pad_y * 0.8);
    let card_bounds = Bounds::new(point(x, y), size(px(card_w), px(card_h)));
    let text_origin = point(x + px(pad_x), y + px(pad_y));
    Media {
        bounds: card_bounds,
        source: span.clone(),
        hits: vec![(card_bounds, span.start)],
        shapes: vec![
            Draw::Rect(card_bounds, border),
            Draw::Rect(card_bounds.inset(px(1.0)), bg),
            Draw::Text(Box::new(shaped), text_origin, px(fs * 1.35)),
        ],
    }
}

/// Floating diagnostic banner displayed below an active formula or broken math
/// reference. Clicking the banner jumps directly to the offending source offset.
#[allow(clippy::too_many_arguments)]
pub(crate) fn diagnostic_card(
    prefix: &str,
    message: &str,
    target: u64,
    span: Range<u64>,
    origin: Point<Pixels>,
    width: f32,
    font_size: f32,
    theme: &papyrus_theme::DocumentTheme,
    w: &Window,
) -> Media {
    let text = format!("{prefix}{message}");
    let fs = (font_size * 0.84).max(9.0);
    let pad_x = (fs * 1.05).max(8.0);
    let pad_y = (fs * 0.45).max(4.0);
    let accent = rgb(theme.alert_caution.to_u32_rgb());
    let ink = rgb(theme.text_primary.to_u32_rgb());
    let bg = rgb(theme.popover_bg.to_u32_rgb());
    let border = rgb(theme.border_color.to_u32_rgb());
    let shaped = shape(w, &text, fs, false, ink);
    let min_w = (120.0 * (font_size / 16.0)).clamp(100.0, width.max(100.0));
    let card_w = (f32::from(shaped.width) + pad_x * 2.0).clamp(min_w, width.max(min_w));
    let card_h = (fs * 1.45 + pad_y * 2.0).max(20.0);
    let card_bounds = Bounds::new(origin, size(px(card_w), px(card_h)));
    let accent_bar = Bounds::new(
        point(origin.x + px(1.0), origin.y + px(1.0)),
        size(
            px((3.0 * (font_size / 16.0)).max(2.0)),
            px((card_h - 2.0).max(1.0)),
        ),
    );
    let text_origin = point(origin.x + px(pad_x), origin.y + px(pad_y));
    Media {
        bounds: card_bounds,
        source: span,
        hits: vec![(card_bounds, target)],
        shapes: vec![
            Draw::Rect(card_bounds, border),
            Draw::Rect(card_bounds.inset(px(1.0)), bg),
            Draw::Rect(accent_bar, accent),
            Draw::Text(Box::new(shaped), text_origin, px(fs * 1.4)),
        ],
    }
}

#[allow(clippy::too_many_arguments)]
fn native_formula(
    source: &str,
    span: Range<u64>,
    mut origin: Point<Pixels>,
    width: f32,
    font_size: f32,
    color: Rgba,
    display: bool,
    context: MathContext<'_>,
) -> Option<Media> {
    let font_key = context.font_key();
    let scene = layout_math_scene(
        source,
        display,
        context.window,
        &font_key,
        context.macro_env_hash,
    )?;
    let scene_w = scene.width as f32;
    let scene_h = (scene.height + scene.depth) as f32;
    if !(scene_w > 0. && scene_h > 0. && scene_w.is_finite() && scene_h.is_finite())
        || scene.items.len() > 4096
    {
        return None;
    }
    let fs = font_size.min(width / scene_w);
    let dims = size(px(scene_w * fs), px(scene_h * fs));
    if display {
        origin += point((px(width) - dims.width) * 0.5, px(10.));
    }
    Some(Media {
        bounds: Bounds::new(origin, dims),
        source: span,
        hits: Vec::new(),
        shapes: vec![Draw::MathScene(scene, origin, px(fs), color, font_key)],
    })
}

pub(crate) fn formula(
    source: &str,
    span: Range<u64>,
    origin: Point<Pixels>,
    width: f32,
    font_size: f32,
    color: Rgba,
    context: MathContext<'_>,
) -> Option<Media> {
    if source.trim().is_empty() {
        return None;
    }
    if let Some(media) = native_formula(
        source,
        span.clone(),
        origin,
        width,
        font_size,
        color,
        true,
        context,
    ) {
        return Some(media);
    }
    let w = context.window;
    let geom_key = context.geometry_key(source, true, font_size);
    // Measurement-only placeholder black; geometry is strictly color-independent.
    let layout = cached_math_layout(geom_key, font_size, |t, s| {
        f32::from(shape(w, t, s, true, gpui::black().into()).width)
    })?;
    if !(layout.width > 0.
        && layout.height > 0.
        && layout.width.is_finite()
        && layout.height.is_finite())
    {
        return None;
    }
    let factor = (width / layout.width).min(1.);
    let rendered_w = layout.width * factor;
    let center_x = ((width - rendered_w) * 0.5).max(0.);
    formula_fallback_with_layout(
        source,
        span,
        point(origin.x + px(center_x), origin.y + px(10.)),
        width,
        font_size,
        color,
        true,
        context,
        &layout,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn formula_preview_card(
    source: &str,
    span: Range<u64>,
    origin: Point<Pixels>,
    width: f32,
    font_size: f32,
    ink: Rgba,
    context: MathContext<'_>,
) -> Option<Media> {
    if source.trim().is_empty() {
        return None;
    }
    let theme = context.theme;
    let bg = theme_rgba(theme.popover_bg);
    let border = theme_rgba(theme.border_color);
    let card_ctx = context.with_target_bg(theme.popover_bg);
    let pad_x = (font_size * 0.85).max(8.);
    let pad_y = (font_size * 0.6).max(6.);
    let inner_max_w = (width - pad_x * 2.).max(64.);
    let inner = formula_at(
        source,
        span.clone(),
        point(origin.x + px(pad_x), origin.y + px(pad_y)),
        inner_max_w,
        font_size,
        ink,
        card_ctx,
    )?;
    let min_w = (100. * (font_size / 16.)).clamp(80., width.max(80.));
    let card_w = (f32::from(inner.bounds.size.width) + pad_x * 2.).clamp(min_w, width.max(min_w));
    let card_h = f32::from(inner.bounds.size.height) + pad_y * 2.;
    let card_x = origin.x + px(((width - card_w) * 0.5).max(0.));
    let card_bounds = Bounds::new(point(card_x, origin.y), size(px(card_w), px(card_h)));
    let math_x = card_x + px((card_w - f32::from(inner.bounds.size.width)) * 0.5);
    let centered = formula_at(
        source,
        span.clone(),
        point(math_x, origin.y + px(pad_y)),
        inner_max_w,
        font_size,
        ink,
        card_ctx,
    )?;
    let mut shapes = vec![
        Draw::Rect(card_bounds, border),
        Draw::Rect(card_bounds.inset(px(1.)), bg),
    ];
    shapes.extend(centered.shapes);
    Some(Media {
        bounds: card_bounds,
        source: span,
        hits: Vec::new(),
        shapes,
    })
}

pub(crate) fn formula_at(
    source: &str,
    span: Range<u64>,
    origin: Point<Pixels>,
    width: f32,
    font_size: f32,
    color: Rgba,
    context: MathContext<'_>,
) -> Option<Media> {
    if source.trim().is_empty() {
        return None;
    }
    if let Some(media) = native_formula(
        source,
        span.clone(),
        origin,
        width,
        font_size,
        color,
        false,
        context,
    ) {
        return Some(media);
    }
    let w = context.window;
    let geom_key = context.geometry_key(source, false, font_size);
    // Measurement-only placeholder black; geometry is strictly color-independent.
    let layout = cached_math_layout(geom_key, font_size, |t, s| {
        f32::from(shape(w, t, s, true, gpui::black().into()).width)
    })?;
    if !(layout.width > 0.
        && layout.height > 0.
        && layout.width.is_finite()
        && layout.height.is_finite())
    {
        return None;
    }
    formula_fallback_with_layout(
        source, span, origin, width, font_size, color, false, context, &layout,
    )
}

#[allow(clippy::too_many_arguments)]
fn formula_fallback_with_layout(
    source: &str,
    span: Range<u64>,
    origin: Point<Pixels>,
    width: f32,
    font_size: f32,
    color: Rgba,
    display: bool,
    context: MathContext<'_>,
    layout: &math::MathLayout,
) -> Option<Media> {
    let geom_key = context.geometry_key(source, display, font_size);
    let paint_key = context.paint_key(geom_key, color);
    let prepared =
        cached_fallback_paint(paint_key, layout, width, font_size, color, context.window);
    let bounds = Bounds::new(origin, size(px(prepared.width), px(prepared.height)));
    let mut shapes = Vec::with_capacity(prepared.items.len());
    for item in &prepared.items {
        match item {
            PrecoloredFallbackItem::Text {
                shaped,
                dx,
                dy,
                line_h,
            } => {
                shapes.push(Draw::SharedText(
                    Arc::clone(shaped),
                    origin + point(px(*dx), px(*dy)),
                    px(*line_h),
                ));
            }
            PrecoloredFallbackItem::Delimiter {
                glyph,
                dx,
                dy,
                width: w_px,
                height: h_px,
                stroke,
                color,
                fallback_shaped,
                fallback_line_h,
            } => {
                let at = origin + point(px(*dx), px(*dy));
                if let Some(path) = delimiter_path(*glyph, at, *w_px, *h_px, *stroke) {
                    shapes.push(Draw::Path(path, *color));
                } else {
                    shapes.push(Draw::SharedText(
                        Arc::clone(fallback_shaped),
                        at,
                        px(*fallback_line_h),
                    ));
                }
            }
            PrecoloredFallbackItem::Rule {
                dx,
                dy,
                width: w_px,
                height: h_px,
                color,
            } => {
                shapes.push(Draw::Rect(
                    Bounds::new(origin + point(px(*dx), px(*dy)), size(px(*w_px), px(*h_px))),
                    *color,
                ));
            }
        }
    }
    Some(Media {
        bounds,
        source: span,
        hits: Vec::new(),
        shapes,
    })
}

#[cfg(test)]
mod tests {
    use papyrus_core::Document;
    use std::sync::Arc;

    #[gpui::test]
    fn live_math_preview_measures_cjk_and_non_katex_fallback_glyphs(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|w, _| {
            let yahei = super::MathFontKey {
                text_font_family: "Microsoft YaHei".to_owned(),
                font_generation: 0,
            };
            let wenkai = super::MathFontKey {
                text_font_family: "LXGW WenKai".to_owned(),
                font_generation: 0,
            };
            assert!(!Arc::ptr_eq(
                &super::native_math_engine(&yahei),
                &super::native_math_engine(&wenkai)
            ));
            let body = super::math_text_font("CJK-Regular", "LXGW WenKai");
            assert_eq!(body.family.as_ref(), "LXGW WenKai");
            assert_ne!(
                super::math_text_font("Emoji", "LXGW WenKai").family,
                body.family
            );
            let short = super::layout_math_scene(r"\text{一}", true, w, &yahei, 0).expect("short cjk");
            let long =
                super::layout_math_scene(r"\text{一二三四五}", true, w, &yahei, 0).expect("long cjk");
            assert!(
                short.missing_metrics.is_empty(),
                "fallback metrics must be registered for short CJK: {:?}",
                short.missing_metrics
            );
            assert!(
                long.missing_metrics.is_empty(),
                "fallback metrics must be registered for long CJK: {:?}",
                long.missing_metrics
            );
            assert!(
                long.width > short.width * 3.0,
                "CJK fallback advance width must scale with glyph count: {} vs {}",
                long.width,
                short.width
            );
            let mixed = super::layout_math_scene(
                r"\frac{\text{位移}}{\text{时间}} = \text{速度} \cdot \textcolor{red}{v}",
                true,
                w,
                &wenkai,
                0,
            )
            .expect("mixed cjk formula");
            assert!(mixed.missing_metrics.is_empty());
            assert!(mixed.items.iter().any(|item| matches!(
                item,
                papyrus_media::math::Item::Glyph {
                    fallback: true,
                    codepoint,
                    ..
                } if *codepoint == '位' as u32
            )));
            assert!(mixed.items.iter().any(|item| matches!(
                item,
                papyrus_media::math::Item::Glyph { color, .. } if !color.foreground && color.rgba[0] > 0.5
            )));
        });
    }

    #[gpui::test]
    fn math_diagnostics_and_syntax_errors_surface_in_editor_ui(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext, Bounds, point, px, size};
        let md = concat!(
            "前文\n\n",
            "$$\\frac{1}$$\n\n",
            "$$a = 1 \\label{dup}$$\n\n",
            "$$b = 2 \\label{dup}$$\n\n",
            "引用 $\\eqref{missing}$ 结束。\n",
        );
        let broken_start = md.find(r"$$\frac{1}$$").unwrap() as u64;
        let cx = cx.add_empty_window();
        cx.update(|w, cx| {
            let editor = cx.new(|cx| crate::Editor::new(Document::new(md), cx));
            editor.update(cx, |e, cx| {
                e.request_parse(w, cx);
                let diags = e.math_diagnostics();
                assert!(
                    diags.len() >= 3,
                    "expected syntax + duplicate label + unresolved ref diagnostics, got: {diags:?}"
                );
                assert!(
                    diags.iter().any(|d| d.source.start >= broken_start
                        && d.source.end <= broken_start + r"$$\frac{1}$$".len() as u64),
                    "missing syntax diagnostic for \\frac{{1}}: {diags:?}"
                );
                assert!(
                    diags.iter().any(|d| d.message.contains("dup")),
                    "missing duplicate label diagnostic: {diags:?}"
                );
                assert!(
                    diags.iter().any(|d| d.message.contains("missing")),
                    "missing unresolved reference diagnostic: {diags:?}"
                );

                // The fast status-bar lookup must agree with the full diagnostics
                // list at every UTF-8 edit boundary, including formula delimiters.
                for at in md
                    .char_indices()
                    .map(|(i, _)| i as u64)
                    .chain(std::iter::once(md.len() as u64))
                {
                    e.caret = at;
                    let expected = diags
                        .iter()
                        .find(|d| d.source.start <= at && at <= d.source.end);
                    let actual = e.math_diagnostic_at_caret();
                    assert_eq!(
                        actual.as_ref().map(|d| (&d.source, &d.message)),
                        expected.map(|d| (&d.source, &d.message)),
                        "caret byte {at}"
                    );
                }
                e.caret = 0;
                // Jump to the first diagnostic (broken syntax formula) and lay out surface.
                assert!(e.jump_to_next_math_diagnostic(w, cx));
                assert!(e.math_diagnostic_at_caret().is_some());
                let bounds = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.)));
                let state = e.layout_surface(bounds, w, cx);
                assert!(
                    state.decorations.iter().any(|d| matches!(
                        d,
                        crate::layout::Decoration::DiagnosticUnderline { .. }
                    )),
                    "expected DiagnosticUnderline decoration on broken formula"
                );
                assert!(
                    !state.floating_media.is_empty(),
                    "expected floating diagnostic banner card while caret is on broken formula"
                );
                assert!(
                    !state.floating_media[0].hits.is_empty(),
                    "diagnostic banner card must carry a click jump target"
                );
            });
        });
    }

    #[gpui::test]
    fn valid_macros_and_numbered_align_emit_zero_diagnostics(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext;
        let md = concat!(
            "$$\\text{总能量 } E=mc^2\\label{energy}$$\n\n",
            "$$\\newcommand{\\R}{\\mathbb{R}}\\DeclareMathOperator{\\argmin}{arg\\,min}$$\n\n",
            "引用 $\\eqref{energy}$ 与 $\\eqref{align2}$。\n\n",
            "$$\\begin{align}\n",
            "x &\\in \\R^n \\label{align1} \\\\\n",
            "x^* &= \\argmin_x f(x) \\label{align2}\n",
            "\\end{align}$$\n",
        );
        let cx = cx.add_empty_window();
        cx.update(|w, cx| {
            let editor = cx.new(|cx| crate::Editor::new(Document::new(md), cx));
            editor.update(cx, |e, cx| {
                e.request_parse(w, cx);
                let diags = e.math_diagnostics();
                assert!(
                    diags.is_empty(),
                    "expected zero diagnostics, got: {diags:?}"
                );
            });
        });
    }

    fn vellum_snapshot(dark: bool) -> Arc<papyrus_theme::ResolvedTheme> {
        let catalog = papyrus_theme::Catalog::scan(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes"),
            None,
            |p| std::fs::File::open(p),
        )
        .unwrap();
        catalog.choose(
            "Vellum",
            papyrus_theme::Preference {
                dark,
                ..Default::default()
            },
        )
    }

    #[gpui::test]
    fn math_roles_use_ink_math_for_display_and_text_role_for_inline(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext, Bounds, point, px, size};
        let md = concat!(
            "# 标题公式 $x^2$\n\n",
            "正文公式 $a + \\textcolor{red}{b} + c$ 与 [链接公式 $y^2$](https://example.com)。\n\n",
            "$$\n",
            "\\begin{pmatrix}\n",
            "\\frac{a_{i^2}}{\\sqrt{1+\\frac{x}{y}}} & \\int_0^1 x^2\\,dx \\\\\n",
            "\\left(\\sum_{k=1}^n k\\right) & \\textcolor{black}{z}\n",
            "\\end{pmatrix}\n",
            "$$\n\n",
            "化学式 $\\ce{CO2}$ 与中文 $\\text{中文说明}+z$。\n",
        );
        let cx = cx.add_empty_window();
        cx.update(|w, cx| {
            let editor = cx.new(|cx| crate::Editor::new(Document::new(md), cx));
            // Create a Vellum Light snapshot with a distinct `ink.math` color so we prove
            // display formulas read `snapshot.ink.math` rather than `text_primary`.
            let mut custom = (*vellum_snapshot(false)).clone();
            let distinct_math = papyrus_theme::Color::rgb(0x12, 0x66, 0x4F);
            custom.ink.math = distinct_math;
            let custom = Arc::new(custom);
            let faces = crate::DocumentFonts {
                body: true,
                code: true,
                italic: true,
                bold: true,
                coverage: Arc::new(Vec::new()),
            };
            editor.update(cx, |e, cx| {
                e.install_snapshot(custom.clone(), faces.clone(), cx);
                // Put caret at EOF so every formula renders in preview mode.
                let end = e.document.len();
                e.move_to(end, false, w, cx);
                e.request_parse(w, cx);
                let bounds = Bounds::new(point(px(0.), px(0.)), size(px(900.), px(1200.)));
                let state = e.layout_surface(bounds, w, cx);
                let math_scenes: Vec<_> = state
                    .media
                    .iter()
                    .filter_map(|m| {
                        m.shapes.iter().find_map(|d| match d {
                            crate::rich_media::Draw::MathScene(scene, _, _, ink, font_key) => {
                                Some((m.source.clone(), Arc::clone(scene), *ink, font_key.clone()))
                            }
                            _ => None,
                        })
                    })
                    .collect();
                assert!(
                    math_scenes.len() >= 6,
                    "expected heading, body, link, display matrix, mhchem, and CJK math scenes, got {}",
                    math_scenes.len()
                );

                let heading_offset = md.find("$x^2$").unwrap() as u64;
                let body_offset = md.find("$a +").unwrap() as u64;
                let link_offset = md.find("$y^2$").unwrap() as u64;
                let display_offset = md.find("$$\n\\begin{pmatrix}").unwrap() as u64;

                let ink_of = |offset: u64| {
                    math_scenes
                        .iter()
                        .find(|(span, _, _, _)| span.start == offset)
                        .map(|(_, _, ink, _)| *ink)
                        .unwrap_or_else(|| panic!("missing math scene at offset {offset}"))
                };

                let close = |a: gpui::Rgba, b: gpui::Rgba| {
                    (a.r - b.r).abs() < 0.02
                        && (a.g - b.g).abs() < 0.02
                        && (a.b - b.b).abs() < 0.02
                };
                assert!(
                    close(ink_of(heading_offset), super::theme_rgba(custom.ink.heading)),
                    "inline math in heading must follow heading ink role"
                );
                assert!(
                    close(ink_of(body_offset), super::theme_rgba(custom.ink.body)),
                    "inline math in paragraph must follow body ink role"
                );
                assert!(
                    close(ink_of(link_offset), super::theme_rgba(custom.ink.link)),
                    "inline math in link must follow link ink role"
                );
                assert!(
                    close(ink_of(display_offset), super::theme_rgba(distinct_math)),
                    "display block formula must follow snapshot.ink.math"
                );

                // Verify explicit black inside the display matrix stays black even under dark ink.
                let (_, matrix_scene, _, _) = math_scenes
                    .iter()
                    .find(|(span, _, _, _)| span.start == display_offset)
                    .unwrap();
                let dark_ink = super::theme_rgba(vellum_snapshot(true).ink.math);
                assert!(matrix_scene.items.iter().any(|item| matches!(
                    item,
                    papyrus_media::math::Item::Glyph { codepoint, color, .. }
                        if *codepoint == 'z' as u32
                            && !color.foreground
                            && gpui::Rgba::from(super::scene_color(color, dark_ink)).r < 0.01
                            && gpui::Rgba::from(super::scene_color(color, dark_ink)).g < 0.01
                            && gpui::Rgba::from(super::scene_color(color, dark_ink)).b < 0.01
                )));
            });
        });
    }

    #[gpui::test]
    fn math_light_dark_light_toggle_reuses_geometry_and_isolates_concurrent_windows(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{Bounds, point, px, size};
        let md = concat!(
            "行内 $a + \\textcolor{red}{b} + \\textcolor{#0000ff80}{c}$ 与 $\\text{中文说明}+z$。\n\n",
            "$$\\sqrt{1+\\frac{x}{y}} + \\textcolor{black}{z} + \\ce{H2O}$$\n\n",
            "尾段正文。\n",
        );
        let light_snap = vellum_snapshot(false);
        let dark_snap = vellum_snapshot(true);
        let github_snap = crate::test_theme(papyrus_theme::ThemeId::Github);
        let wenkai_faces = crate::DocumentFonts {
            body: true,
            code: true,
            italic: true,
            bold: true,
            coverage: Arc::new(Vec::new()),
        };

        let win_size = size(px(860.), px(700.));
        let win_a = cx.open_window(win_size, |w, cx| {
            let mut e = crate::Editor::new(Document::new(md), cx);
            e.install_snapshot(light_snap.clone(), wenkai_faces.clone(), cx);
            let end = e.document.len();
            e.move_to(end, false, w, cx);
            e.request_parse(w, cx);
            e
        });
        let win_b = cx.open_window(win_size, |w, cx| {
            let mut e = crate::Editor::new(Document::new(md), cx);
            e.install_snapshot(dark_snap.clone(), wenkai_faces.clone(), cx);
            let end = e.document.len();
            e.move_to(end, false, w, cx);
            e.request_parse(w, cx);
            e
        });
        let win_c = cx.open_window(win_size, |w, cx| {
            let mut e = crate::Editor::new(Document::new(md), cx);
            e.install_snapshot(github_snap.clone(), crate::DocumentFonts::default(), cx);
            let end = e.document.len();
            e.move_to(end, false, w, cx);
            e.request_parse(w, cx);
            e
        });

        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(860.), px(700.)));
        let extract_display = |state: &crate::SurfacePaint| {
            let display_offset = md.find("$$\\sqrt").unwrap() as u64;
            state
                .media
                .iter()
                .find(|m| m.source.start == display_offset)
                .and_then(|m| {
                    m.shapes.iter().find_map(|d| match d {
                        crate::rich_media::Draw::MathScene(scene, _, _, ink, font_key) => {
                            Some((Arc::clone(scene), *ink, font_key.clone()))
                        }
                        _ => None,
                    })
                })
                .expect("display math scene")
        };

        // Render Window A (Vellum Light), Window B (Vellum Dark), Window C (GitHub Light) concurrently.
        let (scene_a_light, ink_a_light, fk_a) = win_a
            .update(cx, |e, w, cx| {
                extract_display(&e.layout_surface(bounds, w, cx))
            })
            .unwrap();
        let (scene_b_dark, ink_b_dark, fk_b) = win_b
            .update(cx, |e, w, cx| {
                extract_display(&e.layout_surface(bounds, w, cx))
            })
            .unwrap();
        let (scene_c_gh, ink_c_gh, fk_c) = win_c
            .update(cx, |e, w, cx| {
                extract_display(&e.layout_surface(bounds, w, cx))
            })
            .unwrap();

        // Vellum Light & Dark share identical color-independent Scene geometry,
        // while painting with their own theme's `ink.math`.
        assert!(Arc::ptr_eq(&scene_a_light, &scene_b_dark));
        assert_eq!(fk_a, fk_b);
        assert_eq!(fk_a.text_font_family, "LXGW WenKai");
        assert_ne!(fk_a.text_font_family, fk_c.text_font_family);
        assert!(!Arc::ptr_eq(&scene_a_light, &scene_c_gh));

        assert_eq!(ink_a_light, super::theme_rgba(light_snap.ink.math));
        assert_eq!(ink_b_dark, super::theme_rgba(dark_snap.ink.math));
        assert_eq!(ink_c_gh, super::theme_rgba(github_snap.ink.math));
        assert_ne!(ink_a_light, ink_b_dark);

        // Toggle Window A: Light -> Dark -> Light and confirm exact color roundtrip + geometry reuse,
        // while Window B remains strictly Dark.
        let (scene_a_dark, ink_a_dark, _) = win_a
            .update(cx, |e, w, cx| {
                e.install_snapshot(dark_snap.clone(), wenkai_faces.clone(), cx);
                extract_display(&e.layout_surface(bounds, w, cx))
            })
            .unwrap();
        assert!(Arc::ptr_eq(&scene_a_light, &scene_a_dark));
        assert_eq!(ink_a_dark, super::theme_rgba(dark_snap.ink.math));

        let (scene_a_light2, ink_a_light2, _) = win_a
            .update(cx, |e, w, cx| {
                e.install_snapshot(light_snap.clone(), wenkai_faces.clone(), cx);
                extract_display(&e.layout_surface(bounds, w, cx))
            })
            .unwrap();
        assert!(Arc::ptr_eq(&scene_a_light, &scene_a_light2));
        assert_eq!(ink_a_light2, ink_a_light);

        let (_, ink_b_still_dark, _) = win_b
            .update(cx, |e, w, cx| {
                extract_display(&e.layout_surface(bounds, w, cx))
            })
            .unwrap();
        assert_eq!(ink_b_still_dark, super::theme_rgba(dark_snap.ink.math));
    }

    #[gpui::test]
    fn multiline_matrix_with_standalone_equals_renders_and_expands_on_caret_enter(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{AppContext, Bounds, point, px, size};
        let formula = concat!(
            "$$\n",
            "\\begin{pmatrix}\n",
            "\\cos\\theta & -\\sin\\theta \\\\\n",
            "\\sin\\theta & \\cos\\theta\n",
            "\\end{pmatrix}\n",
            "\\begin{pmatrix}x\\\\y\\end{pmatrix}\n",
            "=\n",
            "\\begin{pmatrix}x'\\\\y'\\end{pmatrix}\n",
            "$$\n",
        );
        let md = format!("普通 Setext 标题\n===\n\n{formula}\n后文段落。\n");
        let formula_start = md.find("$$").unwrap() as u64;
        let formula_end = formula_start + formula.len() as u64;
        let eq_offset = md.find("\n=\n").unwrap() as u64 + 1;
        let faces = crate::DocumentFonts {
            body: true,
            code: true,
            italic: true,
            bold: true,
            coverage: Arc::new(Vec::new()),
        };

        let cx = cx.add_empty_window();
        cx.update(|w, cx| {
            let editor = cx.new(|cx| crate::Editor::new(Document::new(&md), cx));
            editor.update(cx, |e, cx| {
                for dark in [false, true, false] {
                    e.install_snapshot(vellum_snapshot(dark), faces.clone(), cx);
                    // 1. Move caret OUTSIDE the formula (to EOF) -> must fold and render as MathScene!
                    let eof = e.document.len();
                    e.move_to(eof, false, w, cx);
                    e.request_parse(w, cx);
                    assert!(
                        e.math_diagnostics().is_empty(),
                        "dark={dark}: valid matrix formula must emit zero diagnostics"
                    );
                    let bounds = Bounds::new(point(px(0.), px(0.)), size(px(900.), px(1200.)));
                    let state = e.layout_surface(bounds, w, cx);
                    let folded_math = state.media.iter().find(|m| {
                        m.source == (formula_start..formula_end)
                            && m.shapes
                                .iter()
                                .any(|d| matches!(d, crate::rich_media::Draw::MathScene(..)))
                    });
                    assert!(
                        folded_math.is_some(),
                        "dark={dark}: caret outside formula must render folded MathScene covering {formula_start}..{formula_end}, got media={:?}",
                        state.media.iter().map(|m| &m.source).collect::<Vec<_>>()
                    );
                }

                // 2. Move caret INSIDE the formula onto the standalone `=` line ->
                //    must expand raw multiline source and show live floating math preview!
                e.move_to(eq_offset, false, w, cx);
                let bounds = Bounds::new(point(px(0.), px(0.)), size(px(900.), px(1200.)));
                let expanded = e.layout_surface(bounds, w, cx);
                assert!(
                    !expanded
                        .media
                        .iter()
                        .any(|m| m.source == (formula_start..formula_end)),
                    "caret inside formula must expand raw source rather than folding block media"
                );
                assert_eq!(
                    expanded.floating_media.len(),
                    1,
                    "caret inside multiline formula must show exactly one live floating math preview card"
                );

                // 3. Move caret back OUTSIDE -> folds right back and original bytes are intact.
                let eof = e.document.len();
                e.move_to(eof, false, w, cx);
                let refolded = e.layout_surface(bounds, w, cx);
                assert!(
                    refolded
                        .media
                        .iter()
                        .any(|m| m.source == (formula_start..formula_end)),
                    "caret moved back outside must re-fold the multiline matrix formula"
                );
                assert_eq!(e.document.read(0..e.document.len()).unwrap(), md);
            });
        });
    }

    #[gpui::test]
    fn math_geometry_and_paint_cache_keys_separate_themes_and_preserve_reuse(
        cx: &mut gpui::TestAppContext,
    ) {
        let light_snap = vellum_snapshot(false);
        let dark_snap = vellum_snapshot(true);
        let mut gen2_snap = (*light_snap).clone();
        gen2_snap.font_generation = 2;
        let gen2_snap = Arc::new(gen2_snap);
        let mut light_doc = light_snap.document.clone();
        let mut dark_doc = dark_snap.document.clone();
        let faces = crate::DocumentFonts {
            body: true,
            code: true,
            italic: true,
            bold: true,
            coverage: Arc::new(Vec::new()),
        };
        faces.apply(&mut light_doc);
        faces.apply(&mut dark_doc);

        let win = cx.add_empty_window();
        win.update(|w, _| {
            let ctx_light = super::MathContext::new(w, &light_doc, &light_snap, 0);
            let ctx_dark = super::MathContext::new(w, &dark_doc, &dark_snap, 0);
            let ctx_macro = super::MathContext::new(w, &light_doc, &light_snap, 0x1234_5678);
            let ctx_gen2 = super::MathContext::new(w, &light_doc, &gen2_snap, 0);

            let g_light = ctx_light.geometry_key("x^2", true, 17.0);
            let g_dark = ctx_dark.geometry_key("x^2", true, 17.0);
            let g_inline = ctx_light.geometry_key("x^2", false, 17.0);
            let g_size = ctx_light.geometry_key("x^2", true, 21.25);
            let g_macro = ctx_macro.geometry_key("x^2", true, 17.0);
            let g_gen2 = ctx_gen2.geometry_key("x^2", true, 17.0);

            // Geometry key is identical across Light/Dark with matching fonts & metrics.
            assert_eq!(g_light, g_dark);
            // Geometry key changes with inline/display, size, macro env, or font generation.
            assert_ne!(g_light, g_inline);
            assert_ne!(g_light, g_size);
            assert_ne!(g_light, g_macro);
            assert_ne!(g_light, g_gen2);

            // Paint key separates Light vs Dark, distinct ink roles, and distinct target backgrounds.
            let p_light =
                ctx_light.paint_key(g_light.clone(), super::theme_rgba(light_snap.ink.math));
            let p_dark = ctx_dark.paint_key(g_dark.clone(), super::theme_rgba(dark_snap.ink.math));
            let p_heading =
                ctx_light.paint_key(g_light.clone(), super::theme_rgba(light_snap.ink.heading));
            let p_popover = ctx_light
                .with_target_bg(light_doc.popover_bg)
                .paint_key(g_light.clone(), super::theme_rgba(light_snap.ink.math));
            assert_ne!(p_light, p_dark);
            assert_ne!(p_light, p_heading);
            assert_ne!(p_light, p_popover);

            // Fallback layout shares geometry across Light/Dark while isolating pre-colored draws.
            let fallback_layout_light =
                super::cached_math_layout(g_light, 17.0, |t, s| t.len() as f32 * s * 0.5)
                    .expect("fallback layout");
            let fallback_layout_dark =
                super::cached_math_layout(g_dark, 17.0, |t, s| t.len() as f32 * s * 0.5)
                    .expect("fallback layout");
            assert!(Arc::ptr_eq(&fallback_layout_light, &fallback_layout_dark));

            let paint_light = super::cached_fallback_paint(
                p_light,
                &fallback_layout_light,
                400.0,
                17.0,
                super::theme_rgba(light_snap.ink.math),
                w,
            );
            let paint_dark = super::cached_fallback_paint(
                p_dark,
                &fallback_layout_dark,
                400.0,
                17.0,
                super::theme_rgba(dark_snap.ink.math),
                w,
            );
            assert!(!Arc::ptr_eq(&paint_light, &paint_dark));
        });
    }
}
