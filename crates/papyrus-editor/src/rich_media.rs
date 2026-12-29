use super::*;
use papyrus_media::diagram::{self, Marker, Primitive};
use papyrus_media::math as rich_math;
use papyrus_typeset::math::{self, MathDraw};
use pulldown_cmark::{CodeBlockKind, Event, Tag, TagEnd};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const MAX_MATH_CACHE_ENTRIES: usize = 1024;
const MAX_DIAGRAM_CACHE_ENTRIES: usize = 256;
const MAX_GLYPH_CACHE_ENTRIES: usize = 4096;
type MathLayoutMap = HashMap<(String, u32), Arc<math::MathLayout>>;
type DiagramLayoutMap = HashMap<(String, bool), Arc<diagram::LaidOutDiagram>>;

fn native_math_engine() -> &'static Mutex<rich_math::Engine> {
    static ENGINE: OnceLock<Mutex<rich_math::Engine>> = OnceLock::new();
    ENGINE.get_or_init(|| Mutex::new(rich_math::Engine::default()))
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
fn measure_fallback_glyph_em(w: &Window, ch: char) -> rich_math::GlyphMetrics {
    const SAMPLE_PX: f32 = 64.0;
    let mut buf = [0u8; 4];
    let s = ch.encode_utf8(&mut buf);
    let text: SharedString = s.to_owned().into();
    let run = TextRun {
        len: text.len(),
        font: fallback_font_for("CJK-Regular"),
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
pub(super) fn layout_math_scene(
    source: &str,
    display: bool,
    w: &Window,
) -> Option<Arc<rich_math::Scene>> {
    let style = if display {
        rich_math::Style::Display
    } else {
        rich_math::Style::Text
    };
    let initial = {
        let mut engine = native_math_engine()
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
            Some((ch, measure_fallback_glyph_em(w, ch)))
        })
        .collect();
    if measured.is_empty() {
        return Some(initial);
    }
    let mut engine = native_math_engine()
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

type MathGlyphCache = Mutex<HashMap<(String, u32, bool), Option<ResolvedGlyph>>>;

fn resolve_math_glyph(
    font: &str,
    codepoint: u32,
    fallback: bool,
    window: &Window,
) -> Option<ResolvedGlyph> {
    static CACHE: OnceLock<MathGlyphCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (font.to_owned(), codepoint, fallback);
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
                fallback_font_for(font)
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

fn paint_math_scene(
    scene: &rich_math::Scene,
    origin: Point<Pixels>,
    font_size: Pixels,
    ink: Rgba,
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
                match resolve_math_glyph(font, *codepoint, *fallback, window) {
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
    measure: impl Fn(&str, f32) -> f32,
) -> Option<Arc<math::MathLayout>> {
    static CACHE: OnceLock<Mutex<MathLayoutMap>> = OnceLock::new();
    let size_key = (font_size * 10.0).round() as u32;
    let key = (source.to_string(), size_key);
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

fn cached_diagram_layout(source: &str, dark: bool) -> Option<Arc<diagram::LaidOutDiagram>> {
    static CACHE: OnceLock<Mutex<DiagramLayoutMap>> = OnceLock::new();
    let mutex = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (source.to_string(), dark);
    if let Ok(guard) = mutex.lock()
        && let Some(hit) = guard.get(&key)
    {
        return Some(hit.clone());
    }
    let theme = if dark {
        diagram::Theme::Dark
    } else {
        diagram::Theme::Light
    };
    let computed = Arc::new(diagram::layout_with_theme(source, theme)?);
    if let Ok(mut guard) = mutex.lock() {
        if guard.len() >= MAX_DIAGRAM_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(key, computed.clone());
    }
    Some(computed)
}

pub(super) struct Media {
    pub bounds: Bounds<Pixels>,
    pub source: Range<u64>,
    pub hits: Vec<(Bounds<Pixels>, u64)>,
    shapes: Vec<Draw>,
}
enum Draw {
    MathScene(Arc<rich_math::Scene>, Point<Pixels>, Pixels, Rgba),
    Diagram(Bounds<Pixels>, Arc<RenderImage>),
    Text(Box<ShapedLine>, Point<Pixels>, Pixels),
    Rect(Bounds<Pixels>, Rgba),
    Path(gpui::Path, Rgba),
}

/// Scalable delimiter shape. Normal-sized text still uses font shaping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DelimiterGlyph {
    ParenLeft,
    ParenRight,
    BracketLeft,
    BracketRight,
    BraceLeft,
    BraceRight,
    Bar,
    DoubleBar,
    AngleLeft,
    AngleRight,
    FloorLeft,
    FloorRight,
    CeilLeft,
    CeilRight,
}

/// Minimum scale factor for replacing a delimiter glyph with a vector path.
const LARGE_DELIMITER_SCALE: f32 = 1.01;

fn delimiter_glyph(text: &str) -> Option<DelimiterGlyph> {
    Some(match text {
        "(" => DelimiterGlyph::ParenLeft,
        ")" => DelimiterGlyph::ParenRight,
        "[" => DelimiterGlyph::BracketLeft,
        "]" => DelimiterGlyph::BracketRight,
        "{" => DelimiterGlyph::BraceLeft,
        "}" => DelimiterGlyph::BraceRight,
        "|" => DelimiterGlyph::Bar,
        "‖" => DelimiterGlyph::DoubleBar,
        "⟨" => DelimiterGlyph::AngleLeft,
        "⟩" => DelimiterGlyph::AngleRight,
        "⌊" => DelimiterGlyph::FloorLeft,
        "⌋" => DelimiterGlyph::FloorRight,
        "⌈" => DelimiterGlyph::CeilLeft,
        "⌉" => DelimiterGlyph::CeilRight,
        _ => return None,
    })
}

fn large_delimiter(text: &str, size: f32, base_size: f32) -> Option<DelimiterGlyph> {
    if !(size.is_finite()
        && base_size.is_finite()
        && size > 0.0
        && base_size > 0.0
        && size > base_size * LARGE_DELIMITER_SCALE)
    {
        return None;
    }
    delimiter_glyph(text)
}

fn mirrored(points: &[(f32, f32)]) -> Vec<(f32, f32)> {
    points.iter().map(|&(x, y)| (1.0 - x, y)).collect()
}

fn cubic_segment(
    from: (f32, f32),
    c1: (f32, f32),
    c2: (f32, f32),
    to: (f32, f32),
) -> Vec<(f32, f32)> {
    const STEPS: usize = 8;
    (1..=STEPS)
        .map(|i| {
            let t = i as f32 / STEPS as f32;
            let u = 1.0 - t;
            (
                u * u * u * from.0
                    + 3.0 * u * u * t * c1.0
                    + 3.0 * u * t * t * c2.0
                    + t * t * t * to.0,
                u * u * u * from.1
                    + 3.0 * u * u * t * c1.1
                    + 3.0 * u * t * t * c2.1
                    + t * t * t * to.1,
            )
        })
        .collect()
}

fn paren_left_polyline() -> Vec<(f32, f32)> {
    const STEPS: usize = 16;
    (0..=STEPS)
        .map(|i| {
            let t = i as f32 / STEPS as f32;
            let x = 0.78 - 0.58 * (std::f32::consts::PI * t).sin();
            (x, 0.02 + 0.96 * t)
        })
        .collect()
}

fn brace_left_polyline() -> Vec<(f32, f32)> {
    let mut points = vec![(0.78, 0.02)];
    let segments = [
        ((0.78, 0.02), (0.55, 0.02), (0.50, 0.10), (0.50, 0.22)),
        ((0.50, 0.22), (0.50, 0.34), (0.46, 0.44), (0.22, 0.50)),
        ((0.22, 0.50), (0.46, 0.56), (0.50, 0.66), (0.50, 0.78)),
        ((0.50, 0.78), (0.50, 0.90), (0.55, 0.98), (0.78, 0.98)),
    ];
    for (from, c1, c2, to) in segments {
        points.extend(cubic_segment(from, c1, c2, to));
    }
    points
}

/// Polyline in a unit em box mapped to the final screen bounds.
fn delimiter_polylines(glyph: DelimiterGlyph) -> Vec<Vec<(f32, f32)>> {
    match glyph {
        DelimiterGlyph::ParenLeft => vec![paren_left_polyline()],
        DelimiterGlyph::ParenRight => vec![mirrored(&paren_left_polyline())],
        DelimiterGlyph::BracketLeft => {
            vec![vec![(0.72, 0.03), (0.28, 0.03), (0.28, 0.97), (0.72, 0.97)]]
        }
        DelimiterGlyph::BracketRight => vec![mirrored(&[
            (0.72, 0.03),
            (0.28, 0.03),
            (0.28, 0.97),
            (0.72, 0.97),
        ])],
        DelimiterGlyph::BraceLeft => vec![brace_left_polyline()],
        DelimiterGlyph::BraceRight => vec![mirrored(&brace_left_polyline())],
        DelimiterGlyph::Bar => vec![vec![(0.5, 0.02), (0.5, 0.98)]],
        DelimiterGlyph::DoubleBar => vec![
            vec![(0.38, 0.02), (0.38, 0.98)],
            vec![(0.62, 0.02), (0.62, 0.98)],
        ],
        DelimiterGlyph::AngleLeft => vec![vec![(0.78, 0.02), (0.22, 0.50), (0.78, 0.98)]],
        DelimiterGlyph::AngleRight => vec![mirrored(&[(0.78, 0.02), (0.22, 0.50), (0.78, 0.98)])],
        DelimiterGlyph::FloorLeft => vec![vec![(0.32, 0.02), (0.32, 0.98), (0.78, 0.98)]],
        DelimiterGlyph::FloorRight => {
            vec![mirrored(&[(0.32, 0.02), (0.32, 0.98), (0.78, 0.98)])]
        }
        DelimiterGlyph::CeilLeft => vec![vec![(0.32, 0.98), (0.32, 0.02), (0.78, 0.02)]],
        DelimiterGlyph::CeilRight => {
            vec![mirrored(&[(0.32, 0.98), (0.32, 0.02), (0.78, 0.02)])]
        }
    }
}

fn delimiter_path(
    glyph: DelimiterGlyph,
    origin: Point<Pixels>,
    width: Pixels,
    height: Pixels,
    stroke: Pixels,
) -> Option<gpui::Path> {
    let width = f32::from(width);
    let height = f32::from(height);
    if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0) {
        return None;
    }
    let mut path = PathBuilder::stroke(stroke);
    for polyline in delimiter_polylines(glyph) {
        let mut points = polyline.into_iter();
        let start = points.next()?;
        path.move_to(origin + point(px(start.0 * width), px(start.1 * height)));
        for (u, v) in points {
            path.line_to(origin + point(px(u * width), px(v * height)));
        }
    }
    path.build().ok()
}

impl Media {
    pub fn paint(&self, w: &mut Window, cx: &mut App) {
        for item in &self.shapes {
            match item {
                Draw::MathScene(scene, origin, fs, ink) => {
                    paint_math_scene(scene, *origin, *fs, *ink, w)
                }
                Draw::Diagram(bounds, image) => {
                    let _ = w.paint_image(
                        *bounds,
                        *bounds,
                        Default::default(),
                        image.clone(),
                        0,
                        false,
                    );
                }
                Draw::Text(line, origin, h) => {
                    let _ = line.paint(*origin, *h, TextAlign::Left, None, w, cx);
                }
                Draw::Rect(bounds, color) => w.paint_quad(fill(*bounds, *color)),
                Draw::Path(path, color) => w.paint_path(path.clone(), *color),
            }
        }
    }
}
fn shape_weighted(
    w: &Window,
    text: &str,
    size: f32,
    math: bool,
    bold: bool,
    color: Rgba,
) -> ShapedLine {
    let mut font = w.text_style().font();
    if math {
        font.family = "Cambria Math".into();
        font.fallbacks = Some(FontFallbacks::from_fonts(vec![
            "Times New Roman".into(),
            "Source Han Serif SC".into(),
            "Microsoft YaHei".into(),
        ]));
    }
    if bold {
        font.weight = FontWeight::SEMIBOLD;
    }
    w.text_system().shape_line(
        text.to_owned().into(),
        px(size),
        &[TextRun {
            len: text.len(),
            font,
            color: color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }],
        None,
    )
}
fn shape(w: &Window, text: &str, size: f32, math: bool, color: Rgba) -> ShapedLine {
    shape_weighted(w, text, size, math, false, color)
}
fn point_at(origin: Point<Pixels>, factor: f32, x: f32, y: f32) -> Point<Pixels> {
    origin + point(px(x * factor), px(y * factor))
}
/// Map `papyrus-diagram::HitRegion` rectangles from diagram canvas coordinates
/// into screen `Bounds<Pixels>` and exact document byte offsets inside the
/// fenced Mermaid block.
fn diagram_hit_regions(
    source: &str,
    span: &Range<u64>,
    body_start: u64,
    canvas_origin: Point<Pixels>,
    canvas_size: Size<Pixels>,
    dark: bool,
) -> Vec<(Bounds<Pixels>, u64)> {
    let Some(diagram) = cached_diagram_layout(source, dark) else {
        return Vec::new();
    };
    if !(diagram.width > 0.0
        && diagram.height > 0.0
        && diagram.width.is_finite()
        && diagram.height.is_finite())
    {
        return Vec::new();
    }
    let scale_x = f32::from(canvas_size.width) / diagram.width;
    let scale_y = f32::from(canvas_size.height) / diagram.height;
    let trimmed = source
        .trim_start()
        .trim_start_matches('\u{feff}')
        .trim_start();
    let trim_lead = source.len().saturating_sub(trimmed.len()) as u64;
    let max_offset = span.end.saturating_sub(1).max(span.start);
    let mut hits = Vec::with_capacity(diagram.scene.hit_regions.len());
    for hit in &diagram.scene.hit_regions {
        if hit.source_range.is_empty()
            || !hit.rect.x.is_finite()
            || !hit.rect.y.is_finite()
            || !hit.rect.width.is_finite()
            || !hit.rect.height.is_finite()
            || hit.rect.width <= 0.0
            || hit.rect.height <= 0.0
        {
            continue;
        }
        let target =
            (body_start + trim_lead + hit.source_range.start as u64).clamp(span.start, max_offset);
        let bounds = Bounds::new(
            canvas_origin
                + point(
                    px(hit.rect.x as f32 * scale_x),
                    px(hit.rect.y as f32 * scale_y),
                ),
            size(
                px((hit.rect.width as f32 * scale_x).max(2.0)),
                px((hit.rect.height as f32 * scale_y).max(2.0)),
            ),
        );
        hits.push((bounds, target));
    }
    hits
}

#[allow(clippy::too_many_arguments)]
pub(super) fn diagram_bitmap(
    source: &str,
    span: Range<u64>,
    body_start: u64,
    origin: Point<Pixels>,
    width: f32,
    img: Arc<RenderImage>,
    dims: Size<Pixels>,
    zoom: f32,
    dark: bool,
) -> Media {
    // `dims` holds the diagram's natural logical CSS size regardless of raster density.
    let mut media = block_bitmap(span, origin, width, img, dims, zoom);
    media.hits = diagram_hit_regions(
        source,
        &media.source,
        body_start,
        media.bounds.origin,
        media.bounds.size,
        dark,
    );
    media
}

pub(super) fn inline_bitmap(
    span: Range<u64>,
    bounds: Bounds<Pixels>,
    img: Arc<RenderImage>,
) -> Media {
    Media {
        bounds,
        source: span,
        hits: Vec::new(),
        shapes: vec![Draw::Diagram(bounds, img)],
    }
}

pub(super) fn block_bitmap(
    span: Range<u64>,
    origin: Point<Pixels>,
    width: f32,
    img: Arc<RenderImage>,
    dims: Size<Pixels>,
    zoom: f32,
) -> Media {
    let z = zoom.clamp(0.25, 4.0);
    let k = z.min(width / f32::from(dims.width).max(1.));
    let bounds = Bounds::new(
        origin + point(px((width - f32::from(dims.width) * k) * 0.5), px(10. * z)),
        size(dims.width * k, dims.height * k),
    );
    Media {
        bounds,
        source: span,
        hits: Vec::new(),
        shapes: vec![Draw::Diagram(bounds, img)],
    }
}

/// Diagnose a single LaTeX formula using `papyrus_media::math::diagnose_syntax`
/// and map any local byte span back to exact document UTF-8 byte coordinates.
pub(super) fn diagnose_formula_span(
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
pub(super) fn macro_definition_badge(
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
pub(super) fn diagnostic_card(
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
    w: &Window,
) -> Option<Media> {
    let scene = layout_math_scene(source, display, w)?;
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
        shapes: vec![Draw::MathScene(scene, origin, px(fs), color)],
    })
}
pub(super) fn formula(
    source: &str,
    span: Range<u64>,
    origin: Point<Pixels>,
    width: f32,
    font_size: f32,
    color: Rgba,
    w: &Window,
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
        w,
    ) {
        return Some(media);
    }
    let layout = cached_math_layout(source, font_size, |t, s| {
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
        w,
    )
}
pub(super) fn formula_preview_card(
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
        w,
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
        w,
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
pub(super) fn formula_at(
    source: &str,
    span: Range<u64>,
    origin: Point<Pixels>,
    width: f32,
    font_size: f32,
    color: Rgba,
    w: &Window,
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
        w,
    ) {
        return Some(media);
    }
    let layout = cached_math_layout(source, font_size, |t, s| {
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
fn diagram_rgba(color: diagram::Color) -> Rgba {
    Rgba {
        r: color.r.clamp(0.0, 1.0) as f32,
        g: color.g.clamp(0.0, 1.0) as f32,
        b: color.b.clamp(0.0, 1.0) as f32,
        a: color.a.clamp(0.0, 1.0) as f32,
    }
}

fn push_arrowhead(
    path: &mut PathBuilder,
    from: (f32, f32),
    to: (f32, f32),
    p: &impl Fn(f32, f32) -> Point<Pixels>,
) {
    let dx = to.0 - from.0;
    let dy = to.1 - from.1;
    let length = (dx * dx + dy * dy).sqrt();
    if length > 1e-3 {
        let ux = dx / length;
        let uy = dy / length;
        let tip = p(to.0, to.1);
        path.move_to(p(to.0 - 8. * ux + 3.5 * uy, to.1 - 8. * uy - 3.5 * ux));
        path.line_to(tip);
        path.line_to(p(to.0 - 8. * ux - 3.5 * uy, to.1 - 8. * uy + 3.5 * ux));
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn mermaid(
    source: &str,
    span: Range<u64>,
    body_start: u64,
    origin: Point<Pixels>,
    width: f32,
    zoom: f32,
    dark: bool,
    w: &Window,
) -> Option<Media> {
    let diagram = cached_diagram_layout(source, dark)?;
    if !(diagram.width > 0.
        && diagram.height > 0.
        && diagram.width.is_finite()
        && diagram.height.is_finite())
    {
        return None;
    }
    let z = zoom.clamp(0.25, 4.0);
    let factor = z.min(width / diagram.width);
    let draw_w = diagram.width * factor;
    let draw_h = diagram.height * factor;
    let canvas_origin = origin + point(px(((width - draw_w) * 0.5).max(0.)), px(10. * z));
    let bounds = Bounds::new(canvas_origin, size(px(draw_w), px(draw_h)));
    let mut shapes = vec![];
    let p = |x: f32, y: f32| point_at(canvas_origin, factor, x, y);

    for primitive in &diagram.items {
        match primitive {
            Primitive::RoundedRect { rect, color, .. }
            | Primitive::LabelBackground { rect, color, .. } => {
                if color.a > 0.001 {
                    let b = Bounds::new(
                        p(rect.x as f32, rect.y as f32),
                        size(
                            px((rect.width as f32 * factor).max(1.)),
                            px((rect.height as f32 * factor).max(1.)),
                        ),
                    );
                    shapes.push(Draw::Rect(b, diagram_rgba(*color)));
                }
            }
            Primitive::GraphShape {
                rect,
                outline,
                details,
                fill,
                stroke,
                stroke_width,
                ..
            } => {
                if fill.a > 0.001 {
                    if outline.len() >= 3 {
                        let mut fill_path = PathBuilder::fill();
                        fill_path.move_to(p(outline[0].x as f32, outline[0].y as f32));
                        for pt in &outline[1..] {
                            fill_path.line_to(p(pt.x as f32, pt.y as f32));
                        }
                        fill_path.close();
                        if let Ok(built) = fill_path.build() {
                            shapes.push(Draw::Path(built, diagram_rgba(*fill)));
                        }
                    } else {
                        let b = Bounds::new(
                            p(rect.x as f32, rect.y as f32),
                            size(
                                px((rect.width as f32 * factor).max(1.)),
                                px((rect.height as f32 * factor).max(1.)),
                            ),
                        );
                        shapes.push(Draw::Rect(b, diagram_rgba(*fill)));
                    }
                }
                if stroke.a > 0.001 && *stroke_width > 0.0 {
                    let sw = ((*stroke_width as f32) * factor).max(0.75);
                    if outline.len() >= 2 {
                        let mut stroke_path = PathBuilder::stroke(px(sw));
                        stroke_path.move_to(p(outline[0].x as f32, outline[0].y as f32));
                        for pt in &outline[1..] {
                            stroke_path.line_to(p(pt.x as f32, pt.y as f32));
                        }
                        stroke_path.close();
                        if let Ok(built) = stroke_path.build() {
                            shapes.push(Draw::Path(built, diagram_rgba(*stroke)));
                        }
                    }
                    for segment in details {
                        if segment.len() >= 2 {
                            let mut detail_path = PathBuilder::stroke(px(sw));
                            detail_path.move_to(p(segment[0].x as f32, segment[0].y as f32));
                            for pt in &segment[1..] {
                                detail_path.line_to(p(pt.x as f32, pt.y as f32));
                            }
                            if let Ok(built) = detail_path.build() {
                                shapes.push(Draw::Path(built, diagram_rgba(*stroke)));
                            }
                        }
                    }
                }
            }
            Primitive::Line {
                from,
                to,
                width: stroke_width,
                color,
            } => {
                if color.a > 0.001 {
                    let sw = ((*stroke_width as f32) * factor).max(0.75);
                    let mut path = PathBuilder::stroke(px(sw));
                    path.move_to(p(from.x as f32, from.y as f32));
                    path.line_to(p(to.x as f32, to.y as f32));
                    if let Ok(built) = path.build() {
                        shapes.push(Draw::Path(built, diagram_rgba(*color)));
                    }
                }
            }
            Primitive::GraphPath {
                points,
                start,
                end,
                color,
                width: stroke_width,
                ..
            } => {
                if color.a > 0.001 && points.len() >= 2 {
                    let sw = ((*stroke_width as f32) * factor).max(0.75);
                    let mut path = PathBuilder::stroke(px(sw));
                    path.move_to(p(points[0].x as f32, points[0].y as f32));
                    for pt in &points[1..] {
                        path.line_to(p(pt.x as f32, pt.y as f32));
                    }
                    if *end != Marker::None {
                        let prev = points[points.len() - 2];
                        let last = points[points.len() - 1];
                        push_arrowhead(
                            &mut path,
                            (prev.x as f32, prev.y as f32),
                            (last.x as f32, last.y as f32),
                            &p,
                        );
                    }
                    if *start != Marker::None {
                        let next = points[1];
                        let first = points[0];
                        push_arrowhead(
                            &mut path,
                            (next.x as f32, next.y as f32),
                            (first.x as f32, first.y as f32),
                            &p,
                        );
                    }
                    if let Ok(built) = path.build() {
                        shapes.push(Draw::Path(built, diagram_rgba(*color)));
                    }
                }
            }
            Primitive::Text(span) => {
                if span.color.a > 0.001 && !span.text.is_empty() {
                    let font_size = ((span.font_size as f32) * factor).max(5.);
                    let line = shape_weighted(
                        w,
                        &span.text,
                        font_size,
                        false,
                        span.font_weight >= 600,
                        diagram_rgba(span.color),
                    );
                    let top_y = span.baseline.y as f32 - span.font_size as f32 * 0.85;
                    shapes.push(Draw::Text(
                        Box::new(line),
                        p(span.baseline.x as f32, top_y),
                        px(font_size * 1.25),
                    ));
                }
            }
        }
    }
    let hits = diagram_hit_regions(source, &span, body_start, bounds.origin, bounds.size, dark);
    Some(Media {
        bounds,
        source: span,
        hits,
        shapes,
    })
}
#[derive(Debug, PartialEq, Eq)]
pub(super) enum BlockMedia {
    Math(String),
    Mermaid(String),
    Svg(String),
}

/// Read the original XML so Markdown entity decoding and emphasis never
/// change text inside SVG. Only consider a complete top-level source block.
pub(super) fn raw_svg_block(
    parsed: &ParsedDocument,
    at: u64,
    read: impl FnOnce(Range<u64>) -> Option<String>,
) -> Option<(Range<u64>, u64, BlockMedia)> {
    let block = parsed
        .blocks
        .get(parsed.blocks.partition_point(|b| b.source.end <= at))?;
    if block.source.start != at
        || block.source.end - block.source.start > 65_536
        || !matches!(
            block.kind,
            papyrus_markdown::BlockKind::Container(TagEnd::HtmlBlock | TagEnd::Paragraph)
        )
    {
        return None;
    }
    let events = parsed.events.get(block.events.clone())?;
    if !matches!(events.get(1).map(|event| &event.event),
        Some(Event::Html(tag) | Event::InlineHtml(tag)) if tag.trim_start().starts_with("<svg"))
    {
        return None;
    }
    let raw = read(block.source.clone())?;
    papyrus_media::rich::is_standalone_svg(&raw)
        .then(|| (block.source.clone(), at, BlockMedia::Svg(raw)))
}
#[cfg(test)]
pub(super) fn block_media(parsed: &ParsedDocument, at: u64) -> Option<(Range<u64>, BlockMedia)> {
    block_media_with_options(parsed, at, &Default::default())
}
pub(super) fn block_media_with_options(
    parsed: &ParsedDocument,
    at: u64,
    dialect: &papyrus_config::DialectOptions,
) -> Option<(Range<u64>, BlockMedia)> {
    block_media_with_body(parsed, at, dialect).map(|(span, _, media)| (span, media))
}
pub(super) fn block_media_with_body(
    parsed: &ParsedDocument,
    at: u64,
    dialect: &papyrus_config::DialectOptions,
) -> Option<(Range<u64>, u64, BlockMedia)> {
    let block = parsed
        .blocks
        .get(parsed.blocks.partition_point(|b| b.source.end <= at))?;
    if block.source.start > at {
        return None;
    }
    let events = parsed.events.get(block.events.clone())?;
    if let Some(first) = events.first()
        && let Event::DisplayMath(math) = &first.event
    {
        let body_start = (first.source.start + 2).min(first.source.end);
        return Some((
            block.source.clone(),
            body_start,
            BlockMedia::Math(math.to_string()),
        ));
    }
    if let Some(Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(lang)))) =
        events.first().map(|e| &e.event)
        && let Some(kind) = papyrus_media::rich::fenced(lang, dialect)
    {
        if kind == papyrus_media::rich::Kind::Svg && block.source.end - block.source.start > 65_536
        {
            return None;
        }
        let mut source = String::new();
        let mut body_start = None;
        for e in events {
            if let Event::Text(text) = &e.event {
                if body_start.is_none() {
                    body_start = Some(e.source.start);
                }
                source.push_str(text);
            }
        }
        let body_start = body_start.unwrap_or(block.source.start);
        return Some((
            block.source.clone(),
            body_start,
            match kind {
                papyrus_media::rich::Kind::Mermaid => BlockMedia::Mermaid(source),
                papyrus_media::rich::Kind::Svg => {
                    if !papyrus_media::rich::is_standalone_svg(&source) {
                        return None;
                    }
                    BlockMedia::Svg(source)
                }
                _ => BlockMedia::Math(source),
            },
        ));
    }
    // pulldown-cmark emits display math inside a Paragraph, so a paragraph
    // that consists of exactly one formula arrives as
    // [Start(Paragraph), DisplayMath, End(Paragraph)]. Only that exact shape
    // is promoted to a block formula; mixed content and nested containers stay
    // on the projection path.
    if block.kind == papyrus_markdown::BlockKind::Container(TagEnd::Paragraph)
        && let [start, math, end] = events
        && matches!(&start.event, Event::Start(Tag::Paragraph))
        && let Event::DisplayMath(body) = &math.event
        && matches!(&end.event, Event::End(TagEnd::Paragraph))
    {
        let body_start = (math.source.start + 2).min(math.source.end);
        return Some((
            block.source.clone(),
            body_start,
            BlockMedia::Math(body.to_string()),
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{
        BlockMedia, DelimiterGlyph, block_media, delimiter_glyph, delimiter_polylines,
        large_delimiter,
    };
    use papyrus_core::Document;
    use papyrus_markdown::{BlockKind, ParsedDocument};
    use papyrus_media::diagram::{self, Primitive};
    use papyrus_typeset::math::{self, MathDraw};
    use pulldown_cmark::{Event, TagEnd};
    use std::sync::atomic::AtomicBool;

    fn with_math(text: &str) -> ParsedDocument {
        let snapshot = Document::new(text).snapshot();
        papyrus_markdown::parse_with_math(&snapshot, &AtomicBool::new(false)).unwrap()
    }

    fn without_math(text: &str) -> ParsedDocument {
        let snapshot = Document::new(text).snapshot();
        papyrus_markdown::parse(&snapshot, &AtomicBool::new(false)).unwrap()
    }

    fn has_display_math(parsed: &ParsedDocument) -> bool {
        parsed
            .events
            .iter()
            .any(|e| matches!(&e.event, Event::DisplayMath(_)))
    }

    #[test]
    fn single_line_display_math_paragraph_is_rendered_as_math() {
        let text = "前文\n\n$$x^2 + y^2 = z^2$$\n\n后文\n";
        let parsed = with_math(text);
        let start = text.find("$$").unwrap() as u64;
        let end = start + "$$x^2 + y^2 = z^2$$\n".len() as u64;
        let span = start..end;
        let block = parsed
            .blocks
            .iter()
            .find(|b| b.source.start == start)
            .unwrap();
        assert_eq!(block.kind, BlockKind::Container(TagEnd::Paragraph));
        assert_eq!(
            block.source, span,
            "the span must cover the whole paragraph"
        );
        let expected = Some((span.clone(), BlockMedia::Math("x^2 + y^2 = z^2".into())));
        for at in [start, start + 1, start + 4, end - 1] {
            assert_eq!(block_media(&parsed, at), expected, "at {at}");
        }
        assert_eq!(
            block_media(&parsed, end),
            None,
            "the next block is not the formula"
        );
        let after = text.find("后文").unwrap() as u64;
        assert_eq!(block_media(&parsed, after), None);
        let crlf = "$$a+b$$\r\n";
        assert_eq!(
            block_media(&with_math(crlf), 0),
            Some((0..crlf.len() as u64, BlockMedia::Math("a+b".into())))
        );
    }

    #[test]
    fn multi_line_display_math_paragraph_is_rendered_as_math() {
        let formula = "$$\n\\frac{1}{2}\n$$\n";
        let text = format!("前文\n\n{formula}\n后文\n");
        let parsed = with_math(&text);
        let start = text.find("$$").unwrap() as u64;
        let span = start..start + formula.len() as u64;
        let block = parsed
            .blocks
            .iter()
            .find(|b| b.source.start == start)
            .unwrap();
        assert_eq!(block.kind, BlockKind::Container(TagEnd::Paragraph));
        assert_eq!(block.source, span);
        let expected = Some((span.clone(), BlockMedia::Math("\n\\frac{1}{2}\n".into())));
        for at in [start, start + 1, start + 3, span.end - 1] {
            assert_eq!(block_media(&parsed, at), expected, "at {at}");
        }
        assert_eq!(block_media(&parsed, span.end), None);
    }

    #[test]
    fn paragraph_with_inline_math_is_not_a_block_formula() {
        let text = "普通段落，含行内 $x^2$ 与中文。\n";
        let parsed = with_math(text);
        assert!(
            parsed
                .events
                .iter()
                .any(|e| matches!(&e.event, Event::InlineMath(_)))
        );
        assert!(!has_display_math(&parsed));
        for at in 0..text.len() as u64 {
            assert_eq!(block_media(&parsed, at), None, "at {at}");
        }
    }

    #[test]
    fn paragraph_mixing_text_and_display_math_is_not_a_block_formula() {
        let text = "文字 $$x$$ 文字\n";
        let parsed = with_math(text);
        assert!(
            has_display_math(&parsed),
            "DisplayMath is emitted inside the mixed paragraph"
        );
        assert_eq!(
            parsed.blocks[0].kind,
            BlockKind::Container(TagEnd::Paragraph)
        );
        assert_eq!(parsed.blocks[0].source, 0..text.len() as u64);
        assert!(parsed.blocks[0].events.len() > 3);
        for at in 0..text.len() as u64 {
            assert_eq!(block_media(&parsed, at), None, "at {at}");
        }
        let two = with_math("$$a$$ $$b$$\n");
        assert!(has_display_math(&two));
        for at in 0.."$$a$$ $$b$$\n".len() as u64 {
            assert_eq!(block_media(&two, at), None, "two formulas at {at}");
        }
    }

    #[test]
    fn display_math_in_quotes_or_lists_is_not_a_block_formula() {
        for text in [
            "> $$x$$\n",
            "> 引用\n>\n> $$x$$\n",
            "- $$x$$\n",
            "1. $$x$$\n",
        ] {
            let parsed = with_math(text);
            assert!(has_display_math(&parsed), "{text:?}");
            for at in 0..text.len() as u64 {
                let media = block_media(&parsed, at);
                assert!(
                    !matches!(media, Some((_, BlockMedia::Math(_)))),
                    "{text:?} at {at}: {media:?}"
                );
            }
        }
    }

    #[test]
    fn mermaid_fenced_block_is_still_a_diagram() {
        let text = "```mermaid\nflowchart TD\n  A --> B\n```\n\n后文\n";
        let parsed = with_math(text);
        let span = 0..text.find("\n\n后文").unwrap() as u64;
        let expected = Some((
            span.clone(),
            BlockMedia::Mermaid("flowchart TD\n  A --> B\n".into()),
        ));
        assert_eq!(block_media(&parsed, 0), expected);
        assert_eq!(block_media(&parsed, span.end - 1), expected);
        let after = text.find("后文").unwrap() as u64;
        assert_eq!(block_media(&parsed, after), None);
    }

    #[test]
    fn display_math_delimiters_without_enabled_math_are_plain_text() {
        for text in ["$$x^2$$\n", "$$\n\\frac{1}{2}\n$$\n"] {
            let parsed = without_math(text);
            assert!(
                !parsed
                    .events
                    .iter()
                    .any(|e| matches!(&e.event, Event::DisplayMath(_) | Event::InlineMath(_))),
                "{text:?} must not produce math events when math is disabled"
            );
            assert!(
                parsed
                    .events
                    .iter()
                    .any(|e| matches!(&e.event, Event::Text(t) if t.contains("$$"))),
                "{text:?} must remain plain text"
            );
            for at in 0..text.len() as u64 {
                assert_eq!(block_media(&parsed, at), None, "{text:?} at {at}");
            }
        }
    }

    #[test]
    fn native_diagram_scene_covers_class_er_and_extended_kinds() {
        let cases = [
            (
                "classDiagram\nclass Animal {\n+int age\n+bark()\n}\n",
                &["Animal", "age", "bark"][..],
            ),
            (
                "erDiagram\nCUSTOMER {\nstring name PK\nstring email\n}\n",
                &["CUSTOMER", "name", "email"][..],
            ),
            (
                "flowchart TD\n  A[Rectangle] --> B{Diamond}\n  B --> C((Circle))\n",
                &["Rectangle", "Diamond", "Circle"][..],
            ),
            (
                "mindmap\nroot((Root))\n  Child A\n    Leaf\n  Child B\n",
                &["Root", "Child A", "Leaf", "Child B"][..],
            ),
            (
                "sequenceDiagram\nparticipant A as Alice\nactor B\nA->>B: hello\nB-->>A: reply",
                &["Alice", "hello", "reply"][..],
            ),
            (
                "gantt\ntitle Plan\ndateFormat YYYY-MM-DD\nsection Build\nTask A :a1, 2024-01-01, 2024-01-10",
                &["Plan", "Task A"][..],
            ),
            (
                "pie title Pets\n\"Dogs\" : 60\n\"Cats\" : 40",
                &["Pets", "Dogs", "Cats"][..],
            ),
            (
                "timeline\n2025 : Alpha\n2026 : Release",
                &["2025", "Alpha", "2026"][..],
            ),
        ];
        for (source, expected_texts) in cases {
            let laid_out =
                diagram::layout(source).unwrap_or_else(|| panic!("layout failed: {source}"));
            assert!(laid_out.width > 0.0 && laid_out.height > 0.0);
            assert!(!laid_out.items.is_empty());
            let rendered_text: String = laid_out
                .items
                .iter()
                .filter_map(|p| match p {
                    Primitive::Text(span) => Some(span.text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            for needle in expected_texts {
                assert!(
                    rendered_text.contains(needle),
                    "missing {needle:?} in rendered scene for {source:?}: {rendered_text:?}"
                );
            }
        }
    }

    fn measure_math(text: &str, size: f32) -> f32 {
        text.chars().count() as f32 * size * 0.5
    }

    fn large_delimiters_in(source: &str, base_size: f32) -> Vec<DelimiterGlyph> {
        let layout = math::layout(source, base_size, measure_math).expect("formula must lay out");
        layout
            .draws
            .iter()
            .filter_map(|draw| match draw {
                MathDraw::Text { text, size, .. } => large_delimiter(text, *size, base_size),
                MathDraw::Rule { .. } => None,
            })
            .collect()
    }

    #[test]
    fn matrix_delimiters_use_vector_path_classification() {
        let cases = [
            (
                r"\begin{pmatrix}a&b\\c&d\end{pmatrix}",
                vec![DelimiterGlyph::ParenLeft, DelimiterGlyph::ParenRight],
            ),
            (
                r"\begin{bmatrix}a\\b\end{bmatrix}",
                vec![DelimiterGlyph::BracketLeft, DelimiterGlyph::BracketRight],
            ),
            (
                r"\begin{vmatrix}a\\b\end{vmatrix}",
                vec![DelimiterGlyph::Bar, DelimiterGlyph::Bar],
            ),
            (
                r"\begin{Bmatrix}a\\b\end{Bmatrix}",
                vec![DelimiterGlyph::BraceLeft, DelimiterGlyph::BraceRight],
            ),
            (
                r"\begin{Vmatrix}a\\b\end{Vmatrix}",
                vec![DelimiterGlyph::DoubleBar, DelimiterGlyph::DoubleBar],
            ),
        ];
        for (source, expected) in cases {
            assert_eq!(
                large_delimiters_in(source, 20.0),
                expected,
                "matrix delimiters for {source}"
            );
        }
        let layout = math::layout(r"\begin{pmatrix}a&b\\c&d\end{pmatrix}", 20.0, measure_math)
            .expect("matrix must lay out");
        for cell in ["a", "b", "c", "d"] {
            assert!(
                layout
                    .draws
                    .iter()
                    .any(|draw| matches!(draw, MathDraw::Text { text, .. } if text == cell)),
                "cell {cell} must remain text"
            );
        }
    }

    #[test]
    fn left_right_delimiters_use_vector_path_classification() {
        let cases = [
            (
                r"\left[\frac{a}{b}\right]",
                vec![DelimiterGlyph::BracketLeft, DelimiterGlyph::BracketRight],
            ),
            (
                r"\left\langle\frac{a}{b}\right\rangle",
                vec![DelimiterGlyph::AngleLeft, DelimiterGlyph::AngleRight],
            ),
            (
                r"\left\lfloor\frac{a}{b}\right\rceil",
                vec![DelimiterGlyph::FloorLeft, DelimiterGlyph::CeilRight],
            ),
            (r"\left.\frac{a}{b}\right|", vec![DelimiterGlyph::Bar]),
        ];
        for (source, expected) in cases {
            assert_eq!(
                large_delimiters_in(source, 20.0),
                expected,
                "\\left/\\right delimiters for {source}"
            );
        }
        let plain = math::layout("(a+b)", 20.0, measure_math).expect("plain formula must lay out");
        assert!(plain.draws.iter().all(|draw| match draw {
            MathDraw::Text { text, size, .. } => large_delimiter(text, *size, 20.0).is_none(),
            MathDraw::Rule { .. } => true,
        }));
    }

    #[test]
    fn delimiter_polylines_stay_in_unit_box_and_span_height() {
        let glyphs = [
            "(", ")", "[", "]", "{", "}", "|", "‖", "⟨", "⟩", "⌊", "⌋", "⌈", "⌉",
        ];
        for text in glyphs {
            let glyph = delimiter_glyph(text).unwrap_or_else(|| panic!("missing {text}"));
            let polylines = delimiter_polylines(glyph);
            assert!(!polylines.is_empty(), "{text}");
            let mut min_y = f32::INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            for polyline in &polylines {
                assert!(polyline.len() >= 2, "{text} polyline too short");
                for &(x, y) in polyline {
                    assert!((0.0..=1.0).contains(&x), "{text} x={x}");
                    assert!((0.0..=1.0).contains(&y), "{text} y={y}");
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
            assert!(
                min_y <= 0.05 && max_y >= 0.95,
                "{text} must span delimiter height: {min_y}..{max_y}"
            );
        }
        assert!(delimiter_glyph("x").is_none());
        assert!(delimiter_glyph("()").is_none());
        assert!(large_delimiter("(", 20.0, 20.0).is_none());
        assert!(large_delimiter("(", 20.5, 20.0).is_some());
    }

    #[gpui::test]
    fn live_math_preview_measures_cjk_and_non_katex_fallback_glyphs(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|w, _| {
            let short = super::layout_math_scene(r"\text{一}", true, w).expect("short cjk");
            let long = super::layout_math_scene(r"\text{一二三四五}", true, w).expect("long cjk");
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
    fn mermaid_hit_region_click_jumps_to_node_source_range(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext, Bounds, point, px, size};
        let md = "前文段落\n\n```mermaid\nflowchart TD\n  Start[开始节点] --> End[结束节点]\n```\n\n后文\n";
        let end_node_offset = md.find("End[结束节点]").unwrap() as u64;
        let fence_start = md.find("```mermaid").unwrap() as u64;
        let cx = cx.add_empty_window();
        cx.update(|w, cx| {
            let editor = cx.new(|cx| super::Editor::new(Document::new(md), cx));
            editor.update(cx, |e, cx| {
                // Keep caret at byte 0 (outside the Mermaid block) so the diagram renders.
                e.request_parse(w, cx);
                let bounds = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.)));
                let state = e.layout_surface(bounds, w, cx);
                let diagram_media = state
                    .media
                    .iter()
                    .find(|m| m.source.start == fence_start)
                    .expect("mermaid media should be laid out");
                assert!(
                    !diagram_media.hits.is_empty(),
                    "mermaid diagram must expose HitRegion click targets"
                );
                // Verify at least one HitRegion targets the second node strictly inside the body
                // (not merely fence_start).
                let target_hit = diagram_media
                    .hits
                    .iter()
                    .find(|(_, offset)| *offset >= end_node_offset)
                    .expect("End node HitRegion must map to its source offset");
                assert!(
                    target_hit.1 > fence_start && target_hit.1 < diagram_media.source.end,
                    "node hit offset {} should lie inside Mermaid block body {:?}",
                    target_hit.1,
                    diagram_media.source
                );
                // Verify Editor::hit resolves a click inside that HitRegion to the node offset.
                e.image_hits = state
                    .media
                    .iter()
                    .flat_map(|m| m.hits.iter().copied())
                    .chain(state.media.iter().map(|m| (m.bounds, m.source.start)))
                    .collect();
                e.rows = state.rows;
                e.rows_version = Some((e.document.version(), e.document.content_id()));
                let center = point(
                    target_hit.0.origin.x + target_hit.0.size.width * 0.5,
                    target_hit.0.origin.y + target_hit.0.size.height * 0.5,
                );
                assert_eq!(e.hit(center), Some(target_hit.1));
            });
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
            let editor = cx.new(|cx| super::Editor::new(Document::new(md), cx));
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
                        super::layout::Decoration::DiagnosticUnderline { .. }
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
            let editor = cx.new(|cx| super::Editor::new(Document::new(md), cx));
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
