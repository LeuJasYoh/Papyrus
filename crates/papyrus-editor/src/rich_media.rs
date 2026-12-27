use super::*;
use papyrus_media::diagram::{self, Marker, Primitive};
use papyrus_typeset::math::{self, MathDraw};
use pulldown_cmark::{CodeBlockKind, Event, Tag, TagEnd};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const MAX_MATH_CACHE_ENTRIES: usize = 1024;
const MAX_DIAGRAM_CACHE_ENTRIES: usize = 256;
type MathLayoutMap = HashMap<(String, u32), Arc<math::MathLayout>>;
type DiagramLayoutMap = HashMap<(String, bool), Arc<diagram::LaidOutDiagram>>;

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
    shapes: Vec<Draw>,
}
enum Draw {
    Formula(Arc<mathglyph::MathLayout>, Point<Pixels>, Pixels, Rgba),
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
                Draw::Formula(layout, origin, fs, ink) => {
                    mathglyph::paint(layout, *origin, *fs, (*ink).into(), w)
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
fn shape(w: &Window, text: &str, size: f32, math: bool, color: Rgba) -> ShapedLine {
    let mut font = w.text_style().font();
    if math {
        font.family = "Cambria Math".into();
        font.fallbacks = Some(FontFallbacks::from_fonts(vec![
            "Times New Roman".into(),
            "Source Han Serif SC".into(),
            "Microsoft YaHei".into(),
        ]));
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
fn point_at(origin: Point<Pixels>, factor: f32, x: f32, y: f32) -> Point<Pixels> {
    origin + point(px(x * factor), px(y * factor))
}
pub(super) fn diagram_bitmap(
    span: Range<u64>,
    origin: Point<Pixels>,
    width: f32,
    img: Arc<RenderImage>,
    dims: Size<Pixels>,
    zoom: f32,
) -> Media {
    let k = (zoom * 0.5).min(width / f32::from(dims.width));
    let bounds = Bounds::new(
        origin + point(px((width - f32::from(dims.width) * k) * 0.5), px(10.)),
        size(dims.width * k, dims.height * k),
    );
    Media {
        bounds,
        source: span,
        shapes: vec![Draw::Diagram(bounds, img)],
    }
}

fn native_formula(
    source: &str,
    span: Range<u64>,
    mut origin: Point<Pixels>,
    width: f32,
    font_size: f32,
    color: Rgba,
    display: bool,
) -> Option<Media> {
    if source.len() > 8192 || source.matches('{').count() > 256 {
        return None;
    }
    papyrus_media::math::check_nesting_depth(source).ok()?;
    let layout = mathglyph::layout(source, display).ok()?;
    if layout.width <= 0. || layout.total_height() <= 0. || layout.items().len() > 4096 {
        return None;
    }
    let fs = font_size.min(width / layout.width);
    let dims = size(px(layout.width * fs), px(layout.total_height() * fs));
    if display {
        origin += point((px(width) - dims.width) * 0.5, px(10.));
    }
    Some(Media {
        bounds: Bounds::new(origin, dims),
        source: span,
        shapes: vec![Draw::Formula(layout, origin, px(fs), color)],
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
    if let Some(media) = native_formula(source, span.clone(), origin, width, font_size, color, true)
    {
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
    let inner_max_w = (width - 28.).max(80.);
    let inner = formula_at(
        source,
        span.clone(),
        point(origin.x + px(14.), origin.y + px(10.)),
        inner_max_w,
        font_size,
        ink,
        w,
    )?;
    let card_w = (f32::from(inner.bounds.size.width) + 28.).clamp(120., width.max(120.));
    let card_h = f32::from(inner.bounds.size.height) + 20.;
    let card_x = origin.x + px(((width - card_w) * 0.5).max(0.));
    let card_bounds = Bounds::new(point(card_x, origin.y), size(px(card_w), px(card_h)));
    let math_x = card_x + px((card_w - f32::from(inner.bounds.size.width)) * 0.5);
    let centered = formula_at(
        source,
        span.clone(),
        point(math_x, origin.y + px(10.)),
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
    if let Some(media) =
        native_formula(source, span.clone(), origin, width, font_size, color, false)
    {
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

pub(super) fn mermaid(
    source: &str,
    span: Range<u64>,
    origin: Point<Pixels>,
    width: f32,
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
    let factor = (width / diagram.width).min(1.);
    let bounds = Bounds::new(
        origin,
        size(px(diagram.width * factor), px(diagram.height * factor)),
    );
    let mut shapes = vec![];
    let p = |x: f32, y: f32| point_at(origin, factor, x, y);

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
                    let line = shape(
                        w,
                        &span.text,
                        font_size,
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
    Some(Media {
        bounds,
        source: span,
        shapes,
    })
}
#[derive(Debug, PartialEq, Eq)]
pub(super) enum BlockMedia {
    Math(String),
    Mermaid(String),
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
    let block = parsed
        .blocks
        .get(parsed.blocks.partition_point(|b| b.source.end <= at))?;
    if block.source.start > at {
        return None;
    }
    let events = parsed.events.get(block.events.clone())?;
    if let Some(Event::DisplayMath(math)) = events.first().map(|e| &e.event) {
        return Some((block.source.clone(), BlockMedia::Math(math.to_string())));
    }
    if let Some(Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(lang)))) =
        events.first().map(|e| &e.event)
        && let Some(kind) = papyrus_media::rich::fenced(lang, dialect)
    {
        let mut source = String::new();
        for e in events {
            if let Event::Text(text) = &e.event {
                source.push_str(text)
            }
        }
        return Some((
            block.source.clone(),
            if kind == papyrus_media::rich::Kind::Mermaid {
                BlockMedia::Mermaid(source)
            } else {
                BlockMedia::Math(source)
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
        && let Event::DisplayMath(math) = &math.event
        && matches!(&end.event, Event::End(TagEnd::Paragraph))
    {
        return Some((block.source.clone(), BlockMedia::Math(math.to_string())));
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
}
