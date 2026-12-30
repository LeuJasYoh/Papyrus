use super::delimiters::{delimiter_path, large_delimiter};
use super::{Draw, Media, point_at, shape};
use crate::*;
use papyrus_media::diagram;
use papyrus_media::math as rich_math;
use papyrus_typeset::math::{self, MathDraw};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const MAX_MATH_CACHE_ENTRIES: usize = 1024;
const MAX_GLYPH_CACHE_ENTRIES: usize = 4096;
type MathLayoutMap = HashMap<(String, u32, bool), Arc<math::MathLayout>>;

/// Wide fallback metrics live in the engine, so windows with different
/// document faces must never share a mutable set of advances.
#[derive(Clone, Copy)]
pub(crate) struct MathContext<'a> {
    window: &'a Window,
    wenkai: bool,
}

impl<'a> MathContext<'a> {
    pub(crate) fn new(window: &'a Window, theme: &papyrus_theme::DocumentTheme) -> Self {
        Self {
            window,
            wenkai: theme.body_font_family == "LXGW WenKai",
        }
    }
}

fn native_math_engine(wenkai: bool) -> &'static Mutex<rich_math::Engine> {
    static ENGINE: OnceLock<Mutex<rich_math::Engine>> = OnceLock::new();
    static WENKAI: OnceLock<Mutex<rich_math::Engine>> = OnceLock::new();
    let engine = if wenkai { &WENKAI } else { &ENGINE };
    engine.get_or_init(|| Mutex::new(rich_math::Engine::default()))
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

fn math_text_font(name: &str, wenkai: bool) -> gpui::Font {
    if wenkai && !name.contains("Emoji") {
        let mut font = gpui::font("LXGW WenKai");
        font.fallbacks = Some(FontFallbacks::from_fonts(vec![
            "Microsoft YaHei".into(),
            "Segoe UI Symbol".into(),
            "Cambria Math".into(),
            "Segoe UI Emoji".into(),
        ]));
        font
    } else {
        fallback_font_for(name)
    }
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
fn measure_fallback_glyph_em(w: &Window, ch: char, wenkai: bool) -> rich_math::GlyphMetrics {
    const SAMPLE_PX: f32 = 64.0;
    let mut buf = [0u8; 4];
    let s = ch.encode_utf8(&mut buf);
    let text: SharedString = s.to_owned().into();
    let run = TextRun {
        len: text.len(),
        font: math_text_font("CJK-Regular", wenkai),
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
pub(crate) fn layout_math_scene(
    source: &str,
    display: bool,
    w: &Window,
    wenkai: bool,
) -> Option<Arc<rich_math::Scene>> {
    let style = if display {
        rich_math::Style::Display
    } else {
        rich_math::Style::Text
    };
    let initial = {
        let mut engine = native_math_engine(wenkai)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        engine.render(source, style).ok()?
    };
    if initial.missing_metrics.is_empty() {
        return Some(initial);
    }
    let measured: Vec<(char, rich_math::GlyphMetrics)> = initial
        .missing_metrics
        .iter()
        .filter_map(|&cp| {
            let ch = char::from_u32(cp)?;
            Some((ch, measure_fallback_glyph_em(w, ch, wenkai)))
        })
        .collect();
    if measured.is_empty() {
        return Some(initial);
    }
    let mut engine = native_math_engine(wenkai)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _ = engine.set_metrics(measured);
    engine.render(source, style).ok()
}

#[derive(Clone)]
enum ResolvedGlyph {
    Atlas(gpui::FontId, gpui::GlyphId),
    Outline(Arc<Vec<mathglyph::PathCommand>>),
}

type MathGlyphCache = Mutex<HashMap<(String, u32, bool, bool), Option<ResolvedGlyph>>>;

fn resolve_math_glyph(
    font: &str,
    codepoint: u32,
    fallback: bool,
    wenkai: bool,
    window: &Window,
) -> Option<ResolvedGlyph> {
    static CACHE: OnceLock<MathGlyphCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (font.to_owned(), codepoint, fallback, wenkai);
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
        let text: SharedString = ch.to_string().into();
        let run = TextRun {
            len: text.len(),
            font: if fallback {
                math_text_font(font, wenkai)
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

fn scene_color(c: &rich_math::Color, ink: Rgba) -> Hsla {
    if c.foreground {
        let base: Hsla = ink.into();
        Hsla {
            a: base.a * c.rgba[3],
            ..base
        }
    } else {
        Rgba {
            r: c.rgba[0],
            g: c.rgba[1],
            b: c.rgba[2],
            a: c.rgba[3],
        }
        .into()
    }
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
    wenkai: bool,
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
                match resolve_math_glyph(font, *codepoint, *fallback, wenkai, window) {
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
    source: &str,
    font_size: f32,
    wenkai: bool,
    measure: impl Fn(&str, f32) -> f32,
) -> Option<Arc<math::MathLayout>> {
    static CACHE: OnceLock<Mutex<MathLayoutMap>> = OnceLock::new();
    let size_key = (font_size * 10.0).round() as u32;
    let key = (source.to_string(), size_key, wenkai);
    let mutex = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = mutex.lock()
        && let Some(hit) = guard.get(&key)
    {
        return Some(hit.clone());
    }
    let computed = Arc::new(math::layout(source, font_size, measure)?);
    if let Ok(mut guard) = mutex.lock() {
        if guard.len() >= MAX_MATH_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(key, computed.clone());
    }
    Some(computed)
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
    let scene = layout_math_scene(source, display, context.window, context.wenkai)?;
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
        shapes: vec![Draw::MathScene(
            scene,
            origin,
            px(fs),
            color,
            context.wenkai,
        )],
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
    let layout = cached_math_layout(source, font_size, context.wenkai, |t, s| {
        f32::from(shape(w, t, s, true, color).width)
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
    formula_at(
        source,
        span,
        point(origin.x + px(center_x), origin.y + px(10.)),
        width,
        font_size,
        color,
        context,
    )
}

pub(crate) fn formula_preview_card(
    source: &str,
    span: Range<u64>,
    origin: Point<Pixels>,
    width: f32,
    font_size: f32,
    theme: &papyrus_theme::DocumentTheme,
    w: &Window,
) -> Option<Media> {
    if source.trim().is_empty() {
        return None;
    }
    let ink = rgb(theme.text_primary.to_u32_rgb());
    let bg = rgb(theme.popover_bg.to_u32_rgb());
    let border = rgb(theme.border_color.to_u32_rgb());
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
        MathContext::new(w, theme),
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
        MathContext::new(w, theme),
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
    let layout = cached_math_layout(source, font_size, context.wenkai, |t, s| {
        f32::from(shape(w, t, s, true, color).width)
    })?;
    if !(layout.width > 0.
        && layout.height > 0.
        && layout.width.is_finite()
        && layout.height.is_finite())
    {
        return None;
    }
    let factor = (width / layout.width).min(1.);
    let bounds = Bounds::new(
        origin,
        size(px(layout.width * factor), px(layout.height * factor)),
    );
    let mut shapes = vec![];
    for draw in &layout.draws {
        match draw {
            MathDraw::Text { text, x, y, size } => {
                let x = *x;
                let y = *y;
                let size = *size;
                let at = point_at(origin, factor, x, y);
                if let Some(glyph) = large_delimiter(text, size, font_size) {
                    let shaped = shape(w, text, size * factor, true, color);
                    let stroke = px((size * factor * 0.075).max(1.0));
                    let path = delimiter_path(glyph, at, shaped.width, px(size * factor), stroke);
                    if let Some(path) = path {
                        shapes.push(Draw::Path(path, color));
                    } else {
                        shapes.push(Draw::Text(Box::new(shaped), at, px(size * factor * 1.2)));
                    }
                } else {
                    shapes.push(Draw::Text(
                        Box::new(shape(w, text, size * factor, true, color)),
                        at,
                        px(size * factor * 1.2),
                    ));
                }
            }
            MathDraw::Rule {
                x,
                y,
                width,
                height,
            } => shapes.push(Draw::Rect(
                Bounds::new(
                    point_at(origin, factor, *x, *y),
                    size(px(*width * factor), px((*height * factor).max(1.))),
                ),
                color,
            )),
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

    #[gpui::test]
    fn live_math_preview_measures_cjk_and_non_katex_fallback_glyphs(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|w, _| {
            assert!(!std::ptr::eq(super::native_math_engine(false),super::native_math_engine(true)));
            let body=super::math_text_font("CJK-Regular",true);
            assert_eq!(body.family.as_ref(),"LXGW WenKai");
            assert_ne!(super::math_text_font("Emoji",true).family,body.family);
            let short = super::layout_math_scene(r"\text{一}", true, w,false).expect("short cjk");
            let long = super::layout_math_scene(r"\text{一二三四五}", true, w,false).expect("long cjk");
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
                w,true,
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
}
