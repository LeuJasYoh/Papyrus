//! Native PDF 1.4 vector graphics model, converters for RaTeX math scenes and
//! `papyrus-diagram` scenes, PDF content-stream emitter, and reusable paper
//! pattern Form XObject builder.
//!
//! All coordinates in [`PdfVectorGraphic`] are top-down local coordinates
//! `(0..width, 0..height)` in PDF points (or CSS pixels scaled by the caller
//! via [`emit_vector_graphic`]). Every emitted graphics-state change (`gs`,
//! color, stroke width, line cap/join, dash pattern) is wrapped in strictly
//! paired `q ... Q` operators.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io;
use std::sync::{Arc, Mutex, OnceLock};

use papyrus_diagram::{Color as DiagramColor, EdgeLine, Marker, Point as DiagramPoint, Primitive};
use ratex_svg::{SvgColorSyntax, SvgOptions, render_to_svg_with_color_syntax};
use ratex_types::color::Color as RaColor;
use ratex_types::display_item::{DisplayItem, DisplayList};
use resvg::usvg::fontdb;

use super::fonts::FontRegistry;
use super::shaping::{emit_text_run, measure_text_width};
use super::writer::rgb_f32;
use crate::pdf::text::FontSpec;
use crate::render_snapshot::ExportPaperPattern;
use crate::render_style::RenderStyle;

/// Standard cubic Bezier control-point factor for a quarter-circle arc:
/// `4 * (sqrt(2) - 1) / 3`.
const KAPPA: f32 = 0.552_284_8;

/// Padding around native RaTeX math vector graphics, in PDF points.
const MATH_PADDING_PT: f32 = 1.5;

/// Upper bound on cached KaTeX 1-em glyph outlines.
const MAX_GLYPH_OUTLINE_CACHE_ENTRIES: usize = 4096;

/// Upper bound on emitted paper-pattern dots to guard against pathological inputs.
const MAX_PATTERN_DOTS: usize = 20_000;

#[derive(Clone, Debug)]
pub(in crate::pdf) enum PdfPathCmd {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    QuadTo(f32, f32, f32, f32),
    CubicTo(f32, f32, f32, f32, f32, f32),
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(in crate::pdf) enum VectorTextAlign {
    Start,
    Middle,
    End,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub(in crate::pdf) enum PdfVectorOp {
    FillPath {
        commands: Vec<PdfPathCmd>,
        rgb: [u8; 3],
        alpha: f32,
        even_odd: bool,
    },
    StrokePath {
        commands: Vec<PdfPathCmd>,
        rgb: [u8; 3],
        alpha: f32,
        width: f32,
        dash: Vec<f32>,
        line_cap: u8,
        line_join: u8,
    },
    FillRect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rgb: [u8; 3],
        alpha: f32,
    },
    StrokeRect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rgb: [u8; 3],
        alpha: f32,
        width: f32,
        dash: Vec<f32>,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        rgb: [u8; 3],
        alpha: f32,
        width: f32,
        dash: Vec<f32>,
    },
    Text {
        x: f32,
        baseline_y: f32,
        size: f32,
        bold: bool,
        italic: bool,
        mono: bool,
        align: VectorTextAlign,
        rgb: [u8; 3],
        alpha: f32,
        text: String,
    },
}

#[derive(Clone, Debug)]
pub(in crate::pdf) struct PdfVectorGraphic {
    pub(in crate::pdf) width: f32,
    pub(in crate::pdf) height: f32,
    /// Distance in local coordinates from top to the typographic baseline (set for math).
    pub(in crate::pdf) baseline_offset: Option<f32>,
    pub(in crate::pdf) ops: Vec<PdfVectorOp>,
}

// ---------------------------------------------------------------------------
// Color & geometry helpers
// ---------------------------------------------------------------------------

fn rgba_f32_to_rgb_alpha(rgba: [f32; 4]) -> ([u8; 3], f32) {
    let ch = |v: f32| -> u8 {
        if v.is_finite() {
            (v.clamp(0.0, 1.0) * 255.0).round() as u8
        } else {
            0
        }
    };
    let alpha = if rgba[3].is_finite() {
        rgba[3].clamp(0.0, 1.0)
    } else {
        1.0
    };
    ([ch(rgba[0]), ch(rgba[1]), ch(rgba[2])], alpha)
}

fn diagram_color_to_rgb_alpha(c: DiagramColor) -> ([u8; 3], f32) {
    rgba_f32_to_rgb_alpha([c.r as f32, c.g as f32, c.b as f32, c.a as f32])
}

/// Build a closed rounded-rectangle path in top-down coordinates using exact
/// 4-corner cubic Bezier arcs (`KAPPA = 0.55228475`).
fn rounded_rect_commands(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Vec<PdfPathCmd> {
    let r = radius.clamp(0.0, (w * 0.5).min(h * 0.5));
    let k = r * KAPPA;
    let x1 = x + w;
    let y1 = y + h;
    vec![
        PdfPathCmd::MoveTo(x + r, y),
        PdfPathCmd::LineTo(x1 - r, y),
        PdfPathCmd::CubicTo(x1 - r + k, y, x1, y + r - k, x1, y + r),
        PdfPathCmd::LineTo(x1, y1 - r),
        PdfPathCmd::CubicTo(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1),
        PdfPathCmd::LineTo(x + r, y1),
        PdfPathCmd::CubicTo(x + r - k, y1, x, y1 - r + k, x, y1 - r),
        PdfPathCmd::LineTo(x, y + r),
        PdfPathCmd::CubicTo(x, y + r - k, x + r - k, y, x + r, y),
        PdfPathCmd::Close,
    ]
}

/// Build a closed circle path in top-down coordinates using 4 cubic Bezier segments.
fn circle_commands(cx: f32, cy: f32, r: f32) -> Vec<PdfPathCmd> {
    ellipse_commands(cx, cy, r, r)
}

/// Build a closed ellipse path in top-down coordinates using 4 cubic Bezier segments.
fn ellipse_commands(cx: f32, cy: f32, rx: f32, ry: f32) -> Vec<PdfPathCmd> {
    let kx = rx * KAPPA;
    let ky = ry * KAPPA;
    vec![
        PdfPathCmd::MoveTo(cx + rx, cy),
        PdfPathCmd::CubicTo(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry),
        PdfPathCmd::CubicTo(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy),
        PdfPathCmd::CubicTo(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry),
        PdfPathCmd::CubicTo(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy),
        PdfPathCmd::Close,
    ]
}

// ---------------------------------------------------------------------------
// Converter 1 — Native RaTeX Vector Math
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum CachedGlyphOutline {
    Empty,
    RasterEmoji,
    Outline(Arc<Vec<PdfPathCmd>>),
}

type GlyphOutlineCache = Mutex<HashMap<(String, u32), CachedGlyphOutline>>;

/// Parse a simple SVG `d` path string containing absolute `M`, `L`, `Q`, `C`, `Z`
/// commands (as emitted by `ratex_svg::standalone::outline_to_d`), dividing all
/// coordinates by `scale_divisor` to normalize to 1-em units.
fn parse_ratex_svg_path_d(d: &str, scale_divisor: f32) -> Option<Vec<PdfPathCmd>> {
    let tokens: Vec<&str> = d.split_whitespace().collect();
    if tokens.is_empty() {
        return Some(Vec::new());
    }
    let mut cmds = Vec::with_capacity(tokens.len() / 2);
    let mut i = 0usize;
    let inv = 1.0 / scale_divisor;

    let parse_f32 = |tok: &str| -> Option<f32> {
        let v = tok.parse::<f32>().ok()?;
        v.is_finite().then_some(v * inv)
    };

    while i < tokens.len() {
        let tok = tokens[i];
        let (cmd, first_arg) = if let Some(rest) = tok.strip_prefix('M') {
            ('M', (!rest.is_empty()).then_some(rest))
        } else if let Some(rest) = tok.strip_prefix('L') {
            ('L', (!rest.is_empty()).then_some(rest))
        } else if let Some(rest) = tok.strip_prefix('Q') {
            ('Q', (!rest.is_empty()).then_some(rest))
        } else if let Some(rest) = tok.strip_prefix('C') {
            ('C', (!rest.is_empty()).then_some(rest))
        } else if tok == "Z" || tok == "z" {
            cmds.push(PdfPathCmd::Close);
            i += 1;
            continue;
        } else {
            return None;
        };

        let next_num = |first: &mut Option<&str>, idx: &mut usize| -> Option<f32> {
            if let Some(s) = first.take() {
                parse_f32(s)
            } else {
                *idx += 1;
                let s = *tokens.get(*idx)?;
                parse_f32(s)
            }
        };

        let mut pending = first_arg;
        match cmd {
            'M' => {
                let x = next_num(&mut pending, &mut i)?;
                let y = next_num(&mut pending, &mut i)?;
                cmds.push(PdfPathCmd::MoveTo(x, y));
            }
            'L' => {
                let x = next_num(&mut pending, &mut i)?;
                let y = next_num(&mut pending, &mut i)?;
                cmds.push(PdfPathCmd::LineTo(x, y));
            }
            'Q' => {
                let cx = next_num(&mut pending, &mut i)?;
                let cy = next_num(&mut pending, &mut i)?;
                let x = next_num(&mut pending, &mut i)?;
                let y = next_num(&mut pending, &mut i)?;
                cmds.push(PdfPathCmd::QuadTo(cx, cy, x, y));
            }
            'C' => {
                let x1 = next_num(&mut pending, &mut i)?;
                let y1 = next_num(&mut pending, &mut i)?;
                let x2 = next_num(&mut pending, &mut i)?;
                let y2 = next_num(&mut pending, &mut i)?;
                let x = next_num(&mut pending, &mut i)?;
                let y = next_num(&mut pending, &mut i)?;
                cmds.push(PdfPathCmd::CubicTo(x1, y1, x2, y2, x, y));
            }
            _ => return None,
        }
        i += 1;
    }
    Some(cmds)
}

/// Extract and cache the normalized 1-em vector outline of a bundled KaTeX glyph
/// `(font, codepoint)` using `ratex_svg`'s embedded KaTeX TTFs.
fn cached_katex_glyph_outline(font: &str, codepoint: u32) -> CachedGlyphOutline {
    static CACHE: OnceLock<GlyphOutlineCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (font.to_owned(), codepoint);
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(&key)
    {
        return hit.clone();
    }

    const SAMPLE_EM: f64 = 1000.0;
    let list = DisplayList {
        items: vec![DisplayItem::GlyphPath {
            x: 0.0,
            y: 0.0,
            scale: 1.0,
            font: font.to_owned(),
            char_code: codepoint,
            color: RaColor::BLACK,
        }],
        width: 1.0,
        height: 1.0,
        depth: 0.0,
    };
    let opts = SvgOptions {
        font_size: SAMPLE_EM,
        padding: 0.0,
        stroke_width: 1.0,
        embed_glyphs: true,
        font_dir: String::new(),
    };
    let svg = render_to_svg_with_color_syntax(&list, &opts, SvgColorSyntax::Rgb);

    let resolved = if svg.contains("<image ") {
        CachedGlyphOutline::RasterEmoji
    } else if let Ok(doc) = roxmltree::Document::parse(&svg) {
        let mut combined = Vec::new();
        let mut parse_failed = false;
        for node in doc.descendants() {
            if node.tag_name().name() == "path"
                && let Some(d) = node.attribute("d")
            {
                if let Some(cmds) = parse_ratex_svg_path_d(d, SAMPLE_EM as f32) {
                    combined.extend(cmds);
                } else {
                    parse_failed = true;
                    break;
                }
            }
        }
        if parse_failed || combined.is_empty() {
            CachedGlyphOutline::Empty
        } else {
            CachedGlyphOutline::Outline(Arc::new(combined))
        }
    } else {
        CachedGlyphOutline::Empty
    };

    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= MAX_GLYPH_OUTLINE_CACHE_ENTRIES && !guard.contains_key(&key) {
            guard.clear();
        }
        guard.insert(key, resolved.clone());
    }
    resolved
}

fn transform_glyph_outline(
    outline: &[PdfPathCmd],
    origin_x_em: f64,
    origin_y_em: f64,
    scale: f64,
    font_size_pt: f32,
    pad: f32,
) -> Vec<PdfPathCmd> {
    let map = |cx: f32, cy: f32| -> (f32, f32) {
        (
            (origin_x_em as f32 + cx * scale as f32) * font_size_pt + pad,
            (origin_y_em as f32 + cy * scale as f32) * font_size_pt + pad,
        )
    };
    let mut out = Vec::with_capacity(outline.len());
    for cmd in outline {
        match *cmd {
            PdfPathCmd::MoveTo(x, y) => {
                let (mx, my) = map(x, y);
                out.push(PdfPathCmd::MoveTo(mx, my));
            }
            PdfPathCmd::LineTo(x, y) => {
                let (lx, ly) = map(x, y);
                out.push(PdfPathCmd::LineTo(lx, ly));
            }
            PdfPathCmd::QuadTo(cx, cy, x, y) => {
                let (mcx, mcy) = map(cx, cy);
                let (mx, my) = map(x, y);
                out.push(PdfPathCmd::QuadTo(mcx, mcy, mx, my));
            }
            PdfPathCmd::CubicTo(x1, y1, x2, y2, x, y) => {
                let (mx1, my1) = map(x1, y1);
                let (mx2, my2) = map(x2, y2);
                let (mx, my) = map(x, y);
                out.push(PdfPathCmd::CubicTo(mx1, my1, mx2, my2, mx, my));
            }
            PdfPathCmd::Close => out.push(PdfPathCmd::Close),
        }
    }
    out
}

/// Lay out a LaTeX formula with RaTeX and convert the resulting [`crate::math::Scene`]
/// directly into a native [`PdfVectorGraphic`] (vector paths for KaTeX glyphs,
/// rules, rectangles, and `\sqrt`/delimiter paths, plus selectable PDF text for
/// CJK/non-KaTeX fallback glyphs).
///
/// Returns `None` when the formula contains `\tag{` / `\tag*{`, fails layout,
/// contains raster-only color emoji, or has invalid dimensions so the caller can
/// fall back cleanly.
pub(in crate::pdf) fn math_scene_to_vector_graphic(
    source: &str,
    display: bool,
    font_size_pt: f32,
    default_ink: [f32; 4],
    fontdb: Arc<fontdb::Database>,
    families: &[String],
    weight: u16,
) -> Option<PdfVectorGraphic> {
    if source.trim().is_empty()
        || !font_size_pt.is_finite()
        || font_size_pt <= 0.0
        || source.contains(r"\tag{")
        || source.contains(r"\tag*{")
    {
        return None;
    }

    let mut metrics: HashMap<char, crate::math::GlyphMetrics> = HashMap::new();
    if !source.is_ascii() {
        for ch in source.chars() {
            if ch.is_ascii() || metrics.contains_key(&ch) {
                continue;
            }
            if matches!(ch, '\u{200d}' | '\u{fe0e}' | '\u{fe0f}') {
                metrics.insert(
                    ch,
                    crate::math::GlyphMetrics {
                        width: 0.0,
                        height: 0.0,
                        depth: 0.0,
                    },
                );
                continue;
            }
            if let Some(m) =
                crate::diagram::measure_fallback_glyph_em_with_fontdb(ch, &fontdb, families, weight)
            {
                metrics.insert(ch, m);
            }
        }
    }

    let style = if display {
        crate::math::Style::Display
    } else {
        crate::math::Style::Text
    };
    let scene = crate::math::layout_with_fontdb(source, style, &metrics, fontdb).ok()?;

    let total_h_em = scene.height + scene.depth;
    if !scene.width.is_finite()
        || !total_h_em.is_finite()
        || scene.width <= 0.0
        || total_h_em <= 0.0
    {
        return None;
    }

    let fs = font_size_pt;
    let pad = MATH_PADDING_PT;
    let width = scene.width as f32 * fs + pad * 2.0;
    let height = total_h_em as f32 * fs + pad * 2.0;
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return None;
    }

    let mut ops = Vec::with_capacity(scene.items.len());
    for item in &scene.items {
        match item {
            crate::math::Item::Glyph {
                x,
                y,
                scale,
                font,
                codepoint,
                fallback,
                color,
            } => {
                let resolved_rgba = crate::math::resolve_math_color(color, default_ink);
                let (rgb, alpha) = rgba_f32_to_rgb_alpha(resolved_rgba);
                if alpha <= 0.001 {
                    continue;
                }
                if *fallback {
                    let Some(ch) = char::from_u32(*codepoint) else {
                        continue;
                    };
                    if ch.is_control() {
                        continue;
                    }
                    ops.push(PdfVectorOp::Text {
                        x: *x as f32 * fs + pad,
                        baseline_y: *y as f32 * fs + pad,
                        size: (*scale as f32 * fs).max(0.5),
                        bold: font.contains("Bold"),
                        italic: font.contains("Italic"),
                        mono: font.contains("Typewriter"),
                        align: VectorTextAlign::Start,
                        rgb,
                        alpha,
                        text: ch.to_string(),
                    });
                } else {
                    match cached_katex_glyph_outline(font, *codepoint) {
                        CachedGlyphOutline::Outline(outline) => {
                            let commands =
                                transform_glyph_outline(&outline, *x, *y, *scale, fs, pad);
                            if !commands.is_empty() {
                                ops.push(PdfVectorOp::FillPath {
                                    commands,
                                    rgb,
                                    alpha,
                                    even_odd: false,
                                });
                            }
                        }
                        CachedGlyphOutline::RasterEmoji => {
                            // Fall back to raster path so color emoji strikes render intact.
                            return None;
                        }
                        CachedGlyphOutline::Empty => {
                            // Whitespace glyphs (e.g. U+0020) legitimately have no outline.
                            if let Some(ch) = char::from_u32(*codepoint)
                                && !ch.is_whitespace()
                                && !ch.is_control()
                            {
                                ops.push(PdfVectorOp::Text {
                                    x: *x as f32 * fs + pad,
                                    baseline_y: *y as f32 * fs + pad,
                                    size: (*scale as f32 * fs).max(0.5),
                                    bold: font.contains("Bold"),
                                    italic: font.contains("Italic"),
                                    mono: font.contains("Typewriter"),
                                    align: VectorTextAlign::Start,
                                    rgb,
                                    alpha,
                                    text: ch.to_string(),
                                });
                            }
                        }
                    }
                }
            }
            crate::math::Item::Rect {
                x,
                y,
                width: rw,
                height: rh,
                color,
            } => {
                let resolved_rgba = crate::math::resolve_math_color(color, default_ink);
                let (rgb, alpha) = rgba_f32_to_rgb_alpha(resolved_rgba);
                if alpha <= 0.001 || *rw <= 0.0 || *rh <= 0.0 {
                    continue;
                }
                ops.push(PdfVectorOp::FillRect {
                    x: *x as f32 * fs + pad,
                    y: *y as f32 * fs + pad,
                    w: *rw as f32 * fs,
                    h: *rh as f32 * fs,
                    rgb,
                    alpha,
                });
            }
            crate::math::Item::Line {
                x,
                y,
                width: lw,
                thickness,
                dashed,
                color,
            } => {
                let resolved_rgba = crate::math::resolve_math_color(color, default_ink);
                let (rgb, alpha) = rgba_f32_to_rgb_alpha(resolved_rgba);
                if alpha <= 0.001 || *lw <= 0.0 {
                    continue;
                }
                let h = (*thickness as f32 * fs).max(0.35);
                let w_pt = *lw as f32 * fs;
                let start_x = *x as f32 * fs + pad;
                let center_y = *y as f32 * fs + pad;
                if *dashed {
                    let dash_len = (h * 3.0).max(2.25);
                    let gap_len = (h * 2.0).max(1.5);
                    ops.push(PdfVectorOp::Line {
                        x1: start_x,
                        y1: center_y,
                        x2: start_x + w_pt,
                        y2: center_y,
                        rgb,
                        alpha,
                        width: h,
                        dash: vec![dash_len, gap_len],
                    });
                } else {
                    // Centered vertically on `y` with `thickness`, matching `papyrus-editor`.
                    ops.push(PdfVectorOp::FillRect {
                        x: start_x,
                        y: center_y - h * 0.5,
                        w: w_pt,
                        h,
                        rgb,
                        alpha,
                    });
                }
            }
            crate::math::Item::Path {
                x,
                y,
                commands,
                fill,
                color,
            } => {
                let resolved_rgba = crate::math::resolve_math_color(color, default_ink);
                let (rgb, alpha) = rgba_f32_to_rgb_alpha(resolved_rgba);
                if alpha <= 0.001 || commands.is_empty() {
                    continue;
                }
                // `math::Item::Path` commands are relative to `(x, y)` in em units (y downward),
                // matching `papyrus-editor/src/rich_media/math.rs::paint_math_scene`.
                let map = |px: f64, py: f64| -> (f32, f32) {
                    ((*x + px) as f32 * fs + pad, (*y + py) as f32 * fs + pad)
                };
                let mut pdf_cmds = Vec::with_capacity(commands.len());
                for cmd in commands {
                    match *cmd {
                        crate::math::Command::MoveTo { x: px, y: py } => {
                            let (mx, my) = map(px, py);
                            pdf_cmds.push(PdfPathCmd::MoveTo(mx, my));
                        }
                        crate::math::Command::LineTo { x: px, y: py } => {
                            let (lx, ly) = map(px, py);
                            pdf_cmds.push(PdfPathCmd::LineTo(lx, ly));
                        }
                        crate::math::Command::QuadTo {
                            x1,
                            y1,
                            x: px,
                            y: py,
                        } => {
                            let (cx, cy) = map(x1, y1);
                            let (mx, my) = map(px, py);
                            pdf_cmds.push(PdfPathCmd::QuadTo(cx, cy, mx, my));
                        }
                        crate::math::Command::CubicTo {
                            x1,
                            y1,
                            x2,
                            y2,
                            x: px,
                            y: py,
                        } => {
                            let (c1x, c1y) = map(x1, y1);
                            let (c2x, c2y) = map(x2, y2);
                            let (mx, my) = map(px, py);
                            pdf_cmds.push(PdfPathCmd::CubicTo(c1x, c1y, c2x, c2y, mx, my));
                        }
                        crate::math::Command::Close => pdf_cmds.push(PdfPathCmd::Close),
                    }
                }
                if *fill {
                    ops.push(PdfVectorOp::FillPath {
                        commands: pdf_cmds,
                        rgb,
                        alpha,
                        even_odd: false,
                    });
                } else {
                    ops.push(PdfVectorOp::StrokePath {
                        commands: pdf_cmds,
                        rgb,
                        alpha,
                        width: (fs * 0.055).max(0.6),
                        dash: Vec::new(),
                        line_cap: 1,
                        line_join: 1,
                    });
                }
            }
        }
    }

    if ops.is_empty() {
        return None;
    }

    Some(PdfVectorGraphic {
        width,
        height,
        baseline_offset: Some(scene.height as f32 * fs + pad),
        ops,
    })
}

// ---------------------------------------------------------------------------
// Converter 2 — Native `papyrus-diagram` Vector Diagrams
// ---------------------------------------------------------------------------

/// Return `true` when `source` should stay on the Merman fallback pipeline
/// instead of native `papyrus-diagram` vector conversion.
fn diagram_requires_merman(source: &str) -> bool {
    if source.contains("$$") {
        return true;
    }
    let trimmed = source.trim_start_matches('\u{feff}').trim_start();
    if trimmed.is_empty() {
        return true;
    }

    // Check `%%{init: ... theme ...}%%` directive anywhere at header.
    if let Some(dir_start) = trimmed.find("%%{")
        && let Some(rel_end) = trimmed[dir_start..].find("}%%")
    {
        let directive = &trimmed[dir_start..dir_start + rel_end + 3];
        if directive.to_ascii_lowercase().contains("theme") {
            return true;
        }
    }

    // Check YAML frontmatter `--- ... ---` for a non-empty `theme:` key and
    // locate the diagram body for the `zenuml` check.
    let body = if let Some(after_open) = trimmed
        .strip_prefix("---\r\n")
        .or_else(|| trimmed.strip_prefix("---\n"))
    {
        if let Some((frontmatter, rest)) = after_open
            .split_once("\r\n---\r\n")
            .or_else(|| after_open.split_once("\n---\n"))
            .or_else(|| after_open.split_once("\r\n---"))
            .or_else(|| after_open.split_once("\n---"))
        {
            for line in frontmatter.lines() {
                let t = line.trim();
                if let Some(val) = t.strip_prefix("theme:")
                    && !val.trim().trim_matches(['"', '\'']).is_empty()
                {
                    return true;
                }
            }
            rest
        } else {
            trimmed
        }
    } else {
        trimmed
    };

    body.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("%%"))
        .and_then(|line| line.split_whitespace().next())
        .is_some_and(|word| word.eq_ignore_ascii_case("zenuml"))
}

fn marker_pullback(marker: Marker) -> f64 {
    match marker {
        Marker::None => 0.0,
        Marker::Arrow => 5.5,
        Marker::Circle => 4.25,
        Marker::Cross => 5.0,
    }
}

fn trim_diagram_path_endpoints(
    points: &[DiagramPoint],
    start: Marker,
    end: Marker,
) -> Cow<'_, [DiagramPoint]> {
    let start_pull = marker_pullback(start);
    let end_pull = marker_pullback(end);
    if points.len() < 2 || (start_pull == 0.0 && end_pull == 0.0) {
        return Cow::Borrowed(points);
    }
    let mut trimmed = points.to_vec();
    if points.len() == 2 {
        let dx = trimmed[1].x - trimmed[0].x;
        let dy = trimmed[1].y - trimmed[0].y;
        let len = dx.hypot(dy);
        if len > start_pull + end_pull + 1.0 {
            let ux = dx / len;
            let uy = dy / len;
            if start_pull > 0.0 {
                trimmed[0].x += ux * start_pull;
                trimmed[0].y += uy * start_pull;
            }
            if end_pull > 0.0 {
                trimmed[1].x -= ux * end_pull;
                trimmed[1].y -= uy * end_pull;
            }
        }
        return Cow::Owned(trimmed);
    }
    if start_pull > 0.0 {
        let dx = trimmed[1].x - trimmed[0].x;
        let dy = trimmed[1].y - trimmed[0].y;
        let len = dx.hypot(dy);
        let pull = start_pull.min(len * 0.45);
        if len > 0.001 && pull > 0.0 {
            trimmed[0].x += dx / len * pull;
            trimmed[0].y += dy / len * pull;
        }
    }
    if end_pull > 0.0 {
        let n = trimmed.len();
        let dx = trimmed[n - 1].x - trimmed[n - 2].x;
        let dy = trimmed[n - 1].y - trimmed[n - 2].y;
        let len = dx.hypot(dy);
        let pull = end_pull.min(len * 0.45);
        if len > 0.001 && pull > 0.0 {
            trimmed[n - 1].x -= dx / len * pull;
            trimmed[n - 1].y -= dy / len * pull;
        }
    }
    Cow::Owned(trimmed)
}

fn push_diagram_marker(
    ops: &mut Vec<PdfVectorOp>,
    marker: Marker,
    points: &[DiagramPoint],
    at_start: bool,
    rgb: [u8; 3],
    alpha: f32,
) {
    if marker == Marker::None || alpha <= 0.001 {
        return;
    }
    let (Some(point), Some(next)) = (if at_start {
        (points.first(), points.get(1))
    } else {
        (points.last(), points.get(points.len().saturating_sub(2)))
    }) else {
        return;
    };
    let dx = point.x - next.x;
    let dy = point.y - next.y;
    let length = dx.hypot(dy).max(0.001);
    let ux = dx / length;
    let uy = dy / length;

    match marker {
        Marker::None => {}
        Marker::Arrow => {
            let bx = point.x - ux * 9.0;
            let by = point.y - uy * 9.0;
            let nx = point.x - ux * 7.2;
            let ny = point.y - uy * 7.2;
            let px = -uy * 4.0;
            let py = ux * 4.0;
            ops.push(PdfVectorOp::FillPath {
                commands: vec![
                    PdfPathCmd::MoveTo(point.x as f32, point.y as f32),
                    PdfPathCmd::LineTo((bx + px) as f32, (by + py) as f32),
                    PdfPathCmd::LineTo(nx as f32, ny as f32),
                    PdfPathCmd::LineTo((bx - px) as f32, (by - py) as f32),
                    PdfPathCmd::Close,
                ],
                rgb,
                alpha,
                even_odd: false,
            });
        }
        Marker::Circle => {
            let cx = (point.x - ux * 4.25) as f32;
            let cy = (point.y - uy * 4.25) as f32;
            let cmds = circle_commands(cx, cy, 3.5);
            ops.push(PdfVectorOp::FillPath {
                commands: cmds.clone(),
                rgb,
                alpha,
                even_odd: false,
            });
            ops.push(PdfVectorOp::StrokePath {
                commands: cmds,
                rgb,
                alpha,
                width: 1.5,
                dash: Vec::new(),
                line_cap: 1,
                line_join: 1,
            });
        }
        Marker::Cross => {
            let cx = point.x - ux * 5.0;
            let cy = point.y - uy * 5.0;
            for sign in [-1.0_f64, 1.0_f64] {
                let x1 = (cx - ux * 3.0 - uy * 3.0 * sign) as f32;
                let y1 = (cy - uy * 3.0 + ux * 3.0 * sign) as f32;
                let x2 = (cx + ux * 3.0 + uy * 3.0 * sign) as f32;
                let y2 = (cy + uy * 3.0 - ux * 3.0 * sign) as f32;
                ops.push(PdfVectorOp::StrokePath {
                    commands: vec![PdfPathCmd::MoveTo(x1, y1), PdfPathCmd::LineTo(x2, y2)],
                    rgb,
                    alpha,
                    width: 1.5,
                    dash: Vec::new(),
                    line_cap: 1,
                    line_join: 1,
                });
            }
        }
    }
}

/// Lay out a Mermaid diagram with `papyrus-diagram` and convert every
/// [`papyrus_diagram::Primitive`] into a native [`PdfVectorGraphic`] in CSS
/// pixel coordinates (the caller scales by `0.75` or fits to column width via
/// [`emit_vector_graphic`]).
///
/// Returns `None` for sources that belong on Merman (`$$` math, explicit
/// Mermaid `theme:` directives, `zenuml`) or fail native layout.
pub(in crate::pdf) fn diagram_scene_to_vector_graphic(
    source: &str,
    style: &RenderStyle,
) -> Option<PdfVectorGraphic> {
    if diagram_requires_merman(source) {
        return None;
    }

    let laid_out = crate::diagram::layout_with_style(source, style)?;
    if !laid_out.width.is_finite()
        || !laid_out.height.is_finite()
        || laid_out.width <= 0.0
        || laid_out.height <= 0.0
        || laid_out.items.is_empty()
    {
        return None;
    }

    let mut ops = Vec::with_capacity(laid_out.items.len() * 2);
    for primitive in &laid_out.items {
        match primitive {
            Primitive::RoundedRect {
                rect,
                radius,
                color,
            } => {
                let (rgb, alpha) = diagram_color_to_rgb_alpha(*color);
                if alpha <= 0.001 || rect.width <= 0.0 || rect.height <= 0.0 {
                    continue;
                }
                let x = rect.x as f32;
                let y = rect.y as f32;
                let w = rect.width as f32;
                let h = rect.height as f32;
                let r = (*radius as f32).max(0.0);
                if r <= 0.05 {
                    ops.push(PdfVectorOp::FillRect {
                        x,
                        y,
                        w,
                        h,
                        rgb,
                        alpha,
                    });
                } else {
                    ops.push(PdfVectorOp::FillPath {
                        commands: rounded_rect_commands(x, y, w, h, r),
                        rgb,
                        alpha,
                        even_odd: false,
                    });
                }
            }
            Primitive::LabelBackground { rect, color, .. } => {
                let (rgb, alpha) = diagram_color_to_rgb_alpha(*color);
                if alpha <= 0.001 || rect.width <= 0.0 || rect.height <= 0.0 {
                    continue;
                }
                ops.push(PdfVectorOp::FillPath {
                    commands: rounded_rect_commands(
                        rect.x as f32,
                        rect.y as f32,
                        rect.width as f32,
                        rect.height as f32,
                        3.0,
                    ),
                    rgb,
                    alpha,
                    even_odd: false,
                });
            }
            Primitive::Line {
                from,
                to,
                width,
                color,
            } => {
                let (rgb, alpha) = diagram_color_to_rgb_alpha(*color);
                if alpha <= 0.001 || *width <= 0.0 {
                    continue;
                }
                ops.push(PdfVectorOp::Line {
                    x1: from.x as f32,
                    y1: from.y as f32,
                    x2: to.x as f32,
                    y2: to.y as f32,
                    rgb,
                    alpha,
                    width: *width as f32,
                    dash: Vec::new(),
                });
            }
            Primitive::GraphPath {
                corner_radius,
                points,
                line,
                start,
                end,
                color,
                width,
                ..
            } => {
                let (rgb, alpha) = diagram_color_to_rgb_alpha(*color);
                if alpha <= 0.001 || points.len() < 2 {
                    continue;
                }
                let dash = if *line == EdgeLine::Dotted {
                    vec![4.0, 4.0]
                } else {
                    Vec::new()
                };
                let draw_points = trim_diagram_path_endpoints(points, *start, *end);
                if let Some(first) = draw_points.first() {
                    let mut cmds = Vec::with_capacity(draw_points.len() * 2);
                    cmds.push(PdfPathCmd::MoveTo(first.x as f32, first.y as f32));
                    for triple in draw_points.windows(3) {
                        let (a, b, c) = (triple[0], triple[1], triple[2]);
                        let incoming = (b.x - a.x).hypot(b.y - a.y);
                        let outgoing = (c.x - b.x).hypot(c.y - b.y);
                        let radius = corner_radius.min(incoming / 2.0).min(outgoing / 2.0);
                        if radius > 0.001 && incoming > 0.001 && outgoing > 0.001 {
                            let before_x = b.x + (a.x - b.x) * radius / incoming;
                            let before_y = b.y + (a.y - b.y) * radius / incoming;
                            let after_x = b.x + (c.x - b.x) * radius / outgoing;
                            let after_y = b.y + (c.y - b.y) * radius / outgoing;
                            cmds.push(PdfPathCmd::LineTo(before_x as f32, before_y as f32));
                            cmds.push(PdfPathCmd::QuadTo(
                                b.x as f32,
                                b.y as f32,
                                after_x as f32,
                                after_y as f32,
                            ));
                        } else {
                            cmds.push(PdfPathCmd::LineTo(b.x as f32, b.y as f32));
                        }
                    }
                    if let Some(last) = draw_points.last() {
                        cmds.push(PdfPathCmd::LineTo(last.x as f32, last.y as f32));
                    }
                    if *width > 0.0 {
                        ops.push(PdfVectorOp::StrokePath {
                            commands: cmds,
                            rgb,
                            alpha,
                            width: *width as f32,
                            dash,
                            line_cap: 1,
                            line_join: 1,
                        });
                    }
                }
                push_diagram_marker(&mut ops, *start, points, true, rgb, alpha);
                push_diagram_marker(&mut ops, *end, points, false, rgb, alpha);
            }
            Primitive::GraphShape {
                outline,
                details,
                fill,
                stroke,
                stroke_width,
                ..
            } => {
                if outline.len() >= 2 {
                    let mut cmds = Vec::with_capacity(outline.len() + 1);
                    for (idx, p) in outline.iter().enumerate() {
                        if idx == 0 {
                            cmds.push(PdfPathCmd::MoveTo(p.x as f32, p.y as f32));
                        } else {
                            cmds.push(PdfPathCmd::LineTo(p.x as f32, p.y as f32));
                        }
                    }
                    cmds.push(PdfPathCmd::Close);

                    let (fill_rgb, fill_alpha) = diagram_color_to_rgb_alpha(*fill);
                    if fill_alpha > 0.001 {
                        ops.push(PdfVectorOp::FillPath {
                            commands: cmds.clone(),
                            rgb: fill_rgb,
                            alpha: fill_alpha,
                            even_odd: false,
                        });
                    }

                    let (stroke_rgb, stroke_alpha) = diagram_color_to_rgb_alpha(*stroke);
                    if stroke_alpha > 0.001 && *stroke_width > 0.0 {
                        ops.push(PdfVectorOp::StrokePath {
                            commands: cmds,
                            rgb: stroke_rgb,
                            alpha: stroke_alpha,
                            width: *stroke_width as f32,
                            dash: Vec::new(),
                            line_cap: 0,
                            line_join: 1,
                        });
                    }
                }

                let (stroke_rgb, stroke_alpha) = diagram_color_to_rgb_alpha(*stroke);
                if stroke_alpha > 0.001 && *stroke_width > 0.0 {
                    for detail in details {
                        if detail.len() < 2 {
                            continue;
                        }
                        let mut cmds = Vec::with_capacity(detail.len());
                        for (idx, p) in detail.iter().enumerate() {
                            if idx == 0 {
                                cmds.push(PdfPathCmd::MoveTo(p.x as f32, p.y as f32));
                            } else {
                                cmds.push(PdfPathCmd::LineTo(p.x as f32, p.y as f32));
                            }
                        }
                        ops.push(PdfVectorOp::StrokePath {
                            commands: cmds,
                            rgb: stroke_rgb,
                            alpha: stroke_alpha,
                            width: *stroke_width as f32,
                            dash: Vec::new(),
                            line_cap: 1,
                            line_join: 1,
                        });
                    }
                }
            }
            Primitive::Text(span) => {
                if span.width <= 0.0 || span.text.is_empty() || span.font_size <= 0.0 {
                    continue;
                }
                let (rgb, alpha) = diagram_color_to_rgb_alpha(span.color);
                if alpha <= 0.001 {
                    continue;
                }
                let family_lower = span.font_family.to_ascii_lowercase();
                let mono = family_lower.contains("mono")
                    || family_lower.contains("consolas")
                    || family_lower.contains("courier")
                    || family_lower.contains("code");
                ops.push(PdfVectorOp::Text {
                    x: span.baseline.x as f32,
                    baseline_y: span.baseline.y as f32,
                    size: span.font_size as f32,
                    bold: span.font_weight >= 600,
                    italic: false,
                    mono,
                    align: VectorTextAlign::Start,
                    rgb,
                    alpha,
                    text: span.text.clone(),
                });
            }
        }
    }

    if ops.is_empty() {
        return None;
    }

    Some(PdfVectorGraphic {
        width: laid_out.width,
        height: laid_out.height,
        baseline_offset: None,
        ops,
    })
}

// ---------------------------------------------------------------------------
// PDF 1.4 Content-Stream Emitter
// ---------------------------------------------------------------------------

fn emit_path_commands(
    stream: &mut String,
    commands: &[PdfPathCmd],
    origin_x: f32,
    origin_top_y: f32,
    sx: f32,
    sy: f32,
    page_h: f32,
) {
    let map_x = |lx: f32| origin_x + lx * sx;
    let map_y = |ly: f32| page_h - (origin_top_y + ly * sy);

    let mut cur_x = 0.0_f32;
    let mut cur_y = 0.0_f32;
    let mut start_x = 0.0_f32;
    let mut start_y = 0.0_f32;

    for cmd in commands {
        match *cmd {
            PdfPathCmd::MoveTo(x, y) => {
                let _ = writeln!(stream, "{:.3} {:.3} m", map_x(x), map_y(y));
                cur_x = x;
                cur_y = y;
                start_x = x;
                start_y = y;
            }
            PdfPathCmd::LineTo(x, y) => {
                let _ = writeln!(stream, "{:.3} {:.3} l", map_x(x), map_y(y));
                cur_x = x;
                cur_y = y;
            }
            PdfPathCmd::QuadTo(cx, cy, x2, y2) => {
                // Exact degree elevation from quadratic Bezier (p0, c, p2) to
                // cubic Bezier (p0, p0 + 2/3*(c - p0), p2 + 2/3*(c - p2), p2).
                let cp1x = cur_x + (2.0 / 3.0) * (cx - cur_x);
                let cp1y = cur_y + (2.0 / 3.0) * (cy - cur_y);
                let cp2x = x2 + (2.0 / 3.0) * (cx - x2);
                let cp2y = y2 + (2.0 / 3.0) * (cy - y2);
                let _ = writeln!(
                    stream,
                    "{:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c",
                    map_x(cp1x),
                    map_y(cp1y),
                    map_x(cp2x),
                    map_y(cp2y),
                    map_x(x2),
                    map_y(y2)
                );
                cur_x = x2;
                cur_y = y2;
            }
            PdfPathCmd::CubicTo(x1, y1, x2, y2, x3, y3) => {
                let _ = writeln!(
                    stream,
                    "{:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c",
                    map_x(x1),
                    map_y(y1),
                    map_x(x2),
                    map_y(y2),
                    map_x(x3),
                    map_y(y3)
                );
                cur_x = x3;
                cur_y = y3;
            }
            PdfPathCmd::Close => {
                stream.push_str("h\n");
                cur_x = start_x;
                cur_y = start_y;
            }
        }
    }
}

fn emit_dash_operator(stream: &mut String, dash: &[f32], scale: f32) {
    if dash.is_empty() {
        return;
    }
    stream.push('[');
    for (idx, d) in dash.iter().enumerate() {
        if idx > 0 {
            stream.push(' ');
        }
        let val = (*d * scale).max(0.1);
        let _ = write!(stream, "{val:.3}");
    }
    stream.push_str("] 0 d\n");
}

/// Emit a [`PdfVectorGraphic`] into a PDF 1.4 page content stream at
/// `(origin_x, origin_top_y)` with size `(draw_w, draw_h)` in top-down PDF
/// points. Every graphics-state change is strictly scoped inside `q ... Q`.
#[allow(clippy::too_many_arguments)]
pub(in crate::pdf) fn emit_vector_graphic(
    stream: &mut String,
    fonts: &mut FontRegistry<'_>,
    page_fonts: &mut Vec<usize>,
    graphic: &PdfVectorGraphic,
    origin_x: f32,
    origin_top_y: f32,
    draw_w: f32,
    draw_h: f32,
    page_h: f32,
    alloc_alpha_gs: &mut impl FnMut(f32) -> String,
) -> io::Result<()> {
    if !graphic.width.is_finite()
        || !graphic.height.is_finite()
        || graphic.width <= 0.0
        || graphic.height <= 0.0
        || !draw_w.is_finite()
        || !draw_h.is_finite()
        || draw_w <= 0.0
        || draw_h <= 0.0
    {
        return Ok(());
    }

    let sx = draw_w / graphic.width;
    let sy = draw_h / graphic.height;
    let stroke_scale = (sx + sy) * 0.5;
    let map_x = |lx: f32| origin_x + lx * sx;
    let map_y = |ly: f32| page_h - (origin_top_y + ly * sy);

    for op in &graphic.ops {
        match op {
            PdfVectorOp::FillPath {
                commands,
                rgb,
                alpha,
                even_odd,
            } => {
                if commands.is_empty() || !alpha.is_finite() || *alpha <= 0.001 {
                    continue;
                }
                stream.push_str("q\n");
                if *alpha < 0.995 {
                    let gs = alloc_alpha_gs(alpha.clamp(0.0, 1.0));
                    let _ = writeln!(stream, "/{gs} gs");
                }
                let (r, g, b) = rgb_f32(*rgb);
                let _ = writeln!(stream, "{r:.4} {g:.4} {b:.4} rg");
                emit_path_commands(stream, commands, origin_x, origin_top_y, sx, sy, page_h);
                stream.push_str(if *even_odd { "f*\nQ\n" } else { "f\nQ\n" });
            }
            PdfVectorOp::StrokePath {
                commands,
                rgb,
                alpha,
                width,
                dash,
                line_cap,
                line_join,
            } => {
                if commands.is_empty()
                    || !alpha.is_finite()
                    || *alpha <= 0.001
                    || !width.is_finite()
                    || *width <= 0.0
                {
                    continue;
                }
                stream.push_str("q\n");
                if *alpha < 0.995 {
                    let gs = alloc_alpha_gs(alpha.clamp(0.0, 1.0));
                    let _ = writeln!(stream, "/{gs} gs");
                }
                let (r, g, b) = rgb_f32(*rgb);
                let lw = (*width * stroke_scale).max(0.1);
                let cap = (*line_cap).min(2);
                let join = (*line_join).min(2);
                let _ = writeln!(stream, "{r:.4} {g:.4} {b:.4} RG");
                let _ = writeln!(stream, "{lw:.3} w {cap} J {join} j");
                emit_dash_operator(stream, dash, stroke_scale);
                emit_path_commands(stream, commands, origin_x, origin_top_y, sx, sy, page_h);
                stream.push_str("S\nQ\n");
            }
            PdfVectorOp::FillRect {
                x,
                y,
                w,
                h,
                rgb,
                alpha,
            } => {
                if !alpha.is_finite()
                    || *alpha <= 0.001
                    || !w.is_finite()
                    || !h.is_finite()
                    || *w <= 0.0
                    || *h <= 0.0
                {
                    continue;
                }
                stream.push_str("q\n");
                if *alpha < 0.995 {
                    let gs = alloc_alpha_gs(alpha.clamp(0.0, 1.0));
                    let _ = writeln!(stream, "/{gs} gs");
                }
                let (r, g, b) = rgb_f32(*rgb);
                let rx = map_x(*x);
                let ry = map_y(*y + *h);
                let rw = *w * sx;
                let rh = *h * sy;
                let _ = writeln!(stream, "{r:.4} {g:.4} {b:.4} rg");
                let _ = writeln!(stream, "{rx:.3} {ry:.3} {rw:.3} {rh:.3} re f");
                stream.push_str("Q\n");
            }
            PdfVectorOp::StrokeRect {
                x,
                y,
                w,
                h,
                rgb,
                alpha,
                width,
                dash,
            } => {
                if !alpha.is_finite()
                    || *alpha <= 0.001
                    || !w.is_finite()
                    || !h.is_finite()
                    || !width.is_finite()
                    || *w <= 0.0
                    || *h <= 0.0
                    || *width <= 0.0
                {
                    continue;
                }
                stream.push_str("q\n");
                if *alpha < 0.995 {
                    let gs = alloc_alpha_gs(alpha.clamp(0.0, 1.0));
                    let _ = writeln!(stream, "/{gs} gs");
                }
                let (r, g, b) = rgb_f32(*rgb);
                let lw = (*width * stroke_scale).max(0.1);
                let rx = map_x(*x);
                let ry = map_y(*y + *h);
                let rw = *w * sx;
                let rh = *h * sy;
                let _ = writeln!(stream, "{r:.4} {g:.4} {b:.4} RG");
                let _ = writeln!(stream, "{lw:.3} w");
                emit_dash_operator(stream, dash, stroke_scale);
                let _ = writeln!(stream, "{rx:.3} {ry:.3} {rw:.3} {rh:.3} re S");
                stream.push_str("Q\n");
            }
            PdfVectorOp::Line {
                x1,
                y1,
                x2,
                y2,
                rgb,
                alpha,
                width,
                dash,
            } => {
                if !alpha.is_finite() || *alpha <= 0.001 || !width.is_finite() || *width <= 0.0 {
                    continue;
                }
                stream.push_str("q\n");
                if *alpha < 0.995 {
                    let gs = alloc_alpha_gs(alpha.clamp(0.0, 1.0));
                    let _ = writeln!(stream, "/{gs} gs");
                }
                let (r, g, b) = rgb_f32(*rgb);
                let lw = (*width * stroke_scale).max(0.1);
                let _ = writeln!(stream, "{r:.4} {g:.4} {b:.4} RG");
                let _ = writeln!(stream, "{lw:.3} w");
                emit_dash_operator(stream, dash, stroke_scale);
                let _ = writeln!(
                    stream,
                    "{:.3} {:.3} m {:.3} {:.3} l S",
                    map_x(*x1),
                    map_y(*y1),
                    map_x(*x2),
                    map_y(*y2)
                );
                stream.push_str("Q\n");
            }
            PdfVectorOp::Text {
                x,
                baseline_y,
                size,
                bold,
                italic,
                mono,
                align,
                rgb,
                alpha,
                text,
            } => {
                if text.is_empty() || !alpha.is_finite() || *alpha <= 0.001 || *size <= 0.0 {
                    continue;
                }
                let eff_size = (*size * sy).max(1.0);
                let spec = FontSpec {
                    size: eff_size,
                    bold: *bold,
                    italic: *italic,
                    mono: *mono,
                    serif: false,
                };
                let start_x = match align {
                    VectorTextAlign::Start => map_x(*x),
                    VectorTextAlign::Middle => {
                        map_x(*x) - measure_text_width(fonts, text, spec) * 0.5
                    }
                    VectorTextAlign::End => map_x(*x) - measure_text_width(fonts, text, spec),
                };
                let pdf_baseline_y = map_y(*baseline_y);

                stream.push_str("q\n");
                if *alpha < 0.995 {
                    let gs = alloc_alpha_gs(alpha.clamp(0.0, 1.0));
                    let _ = writeln!(stream, "/{gs} gs");
                }
                emit_text_run(
                    stream,
                    fonts,
                    page_fonts,
                    text,
                    start_x,
                    pdf_baseline_y,
                    spec,
                    *rgb,
                )?;
                stream.push_str("Q\n");
            }
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Reusable Paper Pattern Form XObject Stream Builder
// ---------------------------------------------------------------------------

/// Build the PDF content stream for a reusable Form XObject representing the
/// document's paper pattern (`Dots` or `Ruled`) across a page of size
/// `(page_w, page_h)` in PDF points.
///
/// Returns `None` for [`ExportPaperPattern::Plain`], zero opacity, or invalid
/// geometry.
#[allow(clippy::too_many_arguments)]
pub(in crate::pdf) fn build_paper_pattern_form_stream(
    page_w: f32,
    page_h: f32,
    margin_x: f32,
    margin_top: f32,
    margin_bottom: f32,
    pattern: ExportPaperPattern,
    color: [u8; 3],
    opacity: f32,
    spacing_pt: f32,
    dot_radius_pt: f32,
    rule_width_pt: f32,
    alloc_alpha_gs: &mut impl FnMut(f32) -> String,
) -> Option<String> {
    if matches!(pattern, ExportPaperPattern::Plain)
        || !opacity.is_finite()
        || opacity <= 0.001
        || !page_w.is_finite()
        || !page_h.is_finite()
        || page_w <= 0.0
        || page_h <= 0.0
        || !spacing_pt.is_finite()
        || spacing_pt <= 1.0
    {
        return None;
    }

    let alpha = opacity.clamp(0.0, 1.0);
    let step = spacing_pt.max(4.0);
    let (r, g, b) = rgb_f32(color);

    match pattern {
        ExportPaperPattern::Plain => None,
        ExportPaperPattern::Dots => {
            let rad = if dot_radius_pt.is_finite() && dot_radius_pt > 0.0 {
                dot_radius_pt.clamp(0.2, step * 0.45)
            } else {
                0.75
            };
            let k = rad * KAPPA;
            let gs = alloc_alpha_gs(alpha);
            let mut out = String::with_capacity(4096);
            let _ = writeln!(out, "q\n/{gs} gs\n{r:.4} {g:.4} {b:.4} rg");

            let mut count = 0usize;
            let mut y = step * 0.5;
            while y <= page_h - rad && count < MAX_PATTERN_DOTS {
                let py = page_h - y;
                let mut x = step * 0.5;
                while x <= page_w - rad && count < MAX_PATTERN_DOTS {
                    let _ = writeln!(
                        out,
                        "{:.3} {:.3} m {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c h f",
                        x + rad,
                        py,
                        x + rad,
                        py + k,
                        x + k,
                        py + rad,
                        x,
                        py + rad,
                        x - k,
                        py + rad,
                        x - rad,
                        py + k,
                        x - rad,
                        py,
                        x - rad,
                        py - k,
                        x - k,
                        py - rad,
                        x,
                        py - rad,
                        x + k,
                        py - rad,
                        x + rad,
                        py - k,
                        x + rad,
                        py,
                    );
                    count += 1;
                    x += step;
                }
                y += step;
            }
            if count == 0 {
                return None;
            }
            out.push_str("Q\n");
            Some(out)
        }
        ExportPaperPattern::Ruled => {
            let lw = if rule_width_pt.is_finite() && rule_width_pt > 0.0 {
                rule_width_pt.clamp(0.15, 4.0)
            } else {
                0.5
            };
            let x1 = margin_x.clamp(0.0, page_w);
            let x2 = (page_w - margin_x).clamp(x1, page_w);
            if x2 - x1 <= 0.5 {
                return None;
            }
            let max_top_y = (page_h - margin_bottom).clamp(0.0, page_h);
            let mut top_y = margin_top.max(0.0) + step;
            if top_y > max_top_y + 0.01 {
                return None;
            }

            let gs = alloc_alpha_gs(alpha);
            let mut out = String::with_capacity(1024);
            let _ = writeln!(out, "q\n/{gs} gs\n{lw:.3} w\n{r:.4} {g:.4} {b:.4} RG");

            let mut lines = 0usize;
            while top_y <= max_top_y + 0.01 && lines < 2048 {
                let py = page_h - top_y;
                let _ = writeln!(out, "{x1:.3} {py:.3} m {x2:.3} {py:.3} l");
                lines += 1;
                top_y += step;
            }
            if lines == 0 {
                return None;
            }
            out.push_str("S\nQ\n");
            Some(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn math_vector_preserves_default_ink_explicit_color_and_fallback_text() {
        let fontdb = crate::shared_fontdb();
        let families = vec!["Microsoft YaHei".to_owned()];
        let default_ink = [0.9, 0.85, 0.8, 1.0];
        let graphic = math_scene_to_vector_graphic(
            r"\frac{\textcolor{red}{a} + \textcolor{black}{b}}{\text{中文}}",
            true,
            12.0,
            default_ink,
            fontdb,
            &families,
            400,
        )
        .expect("math vector graphic");

        assert!(graphic.width > 10.0);
        assert!(graphic.height > 10.0);
        assert!(
            graphic
                .ops
                .iter()
                .any(|op| matches!(op, PdfVectorOp::FillPath { .. })),
            "expected KaTeX glyph vector paths"
        );
        assert!(
            graphic
                .ops
                .iter()
                .any(|op| matches!(op, PdfVectorOp::FillRect { .. })),
            "expected fraction bar FillRect"
        );
        assert!(
            graphic.ops.iter().any(|op| matches!(
                op,
                PdfVectorOp::Text { text, .. } if text == "中" || text == "文"
            )),
            "expected selectable CJK fallback text"
        );
        // Verify explicit red and black were preserved alongside default_ink.
        let has_red = graphic.ops.iter().any(
            |op| matches!(op, PdfVectorOp::FillPath { rgb, .. } if rgb[0] > 200 && rgb[1] < 50),
        );
        let has_black = graphic
            .ops
            .iter()
            .any(|op| matches!(op, PdfVectorOp::FillPath { rgb, .. } if *rgb == [0, 0, 0]));
        assert!(has_red, "expected explicit red math glyph");
        assert!(has_black, "expected explicit black math glyph");
    }

    #[test]
    fn math_vector_returns_none_for_tagged_equations() {
        let fontdb = crate::shared_fontdb();
        assert!(
            math_scene_to_vector_graphic(
                r"E = mc^2 \tag{1}",
                true,
                12.0,
                [0.0, 0.0, 0.0, 1.0],
                fontdb,
                &[],
                400,
            )
            .is_none()
        );
    }

    #[test]
    fn diagram_vector_converts_flowchart_and_defers_merman_cases() {
        let style = RenderStyle::fallback(false);
        let graphic =
            diagram_scene_to_vector_graphic("flowchart LR\n  A[Start] --> B[End]", &style)
                .expect("native diagram vector graphic");
        assert!(graphic.width > 50.0);
        assert!(graphic.height > 20.0);
        assert!(
            graphic
                .ops
                .iter()
                .any(|op| matches!(op, PdfVectorOp::Text { text, .. } if text.contains("Start"))),
            "expected selectable diagram node text"
        );
        assert!(
            graphic
                .ops
                .iter()
                .any(|op| matches!(op, PdfVectorOp::StrokePath { .. })),
            "expected edge/shape stroke path"
        );

        assert!(
            diagram_scene_to_vector_graphic("flowchart LR\n  A[\"$$x^2$$\"] --> B", &style)
                .is_none()
        );
        assert!(
            diagram_scene_to_vector_graphic(
                "%%{init: {'theme': 'forest'}}%%\nflowchart LR\n  A --> B",
                &style,
            )
            .is_none()
        );
        assert!(
            diagram_scene_to_vector_graphic(
                "---\nconfig:\n  theme: dark\n---\nflowchart LR\n  A --> B",
                &style,
            )
            .is_none()
        );
        assert!(diagram_scene_to_vector_graphic("zenuml\n  A->B: hi", &style).is_none());
    }

    #[test]
    fn paper_pattern_form_stream_builds_paired_dots_and_ruled_streams() {
        let mut alloc = |a: f32| format!("GS_A{}", (a * 100.0).round() as u32);
        assert!(
            build_paper_pattern_form_stream(
                595.0,
                842.0,
                56.0,
                56.0,
                56.0,
                ExportPaperPattern::Plain,
                [180, 180, 180],
                0.4,
                20.0,
                0.75,
                0.5,
                &mut alloc,
            )
            .is_none()
        );
        assert!(
            build_paper_pattern_form_stream(
                595.0,
                842.0,
                56.0,
                56.0,
                56.0,
                ExportPaperPattern::Dots,
                [180, 180, 180],
                0.0,
                20.0,
                0.75,
                0.5,
                &mut alloc,
            )
            .is_none()
        );

        let dots = build_paper_pattern_form_stream(
            200.0,
            200.0,
            20.0,
            20.0,
            20.0,
            ExportPaperPattern::Dots,
            [180, 180, 180],
            0.35,
            20.0,
            0.8,
            0.5,
            &mut alloc,
        )
        .expect("dots stream");
        assert!(dots.starts_with("q\n/GS_A35 gs\n"));
        assert!(dots.ends_with("Q\n"));
        assert!(dots.contains(" c "));
        assert!(dots.contains(" h f"));

        let ruled = build_paper_pattern_form_stream(
            200.0,
            200.0,
            20.0,
            20.0,
            20.0,
            ExportPaperPattern::Ruled,
            [180, 180, 180],
            0.5,
            24.0,
            0.8,
            0.6,
            &mut alloc,
        )
        .expect("ruled stream");
        assert!(ruled.starts_with("q\n/GS_A50 gs\n"));
        assert!(ruled.ends_with("S\nQ\n"));
        assert!(ruled.contains(" m "));
        assert!(ruled.contains(" l\n"));
    }
}
