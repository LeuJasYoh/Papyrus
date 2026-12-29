//! Papyrus KaTeX command extensions layered cleanly on top of RaTeX:
//! - `\mapsfrom`: reversed `\mapsto` arrow (`↤`) using KaTeX `\leftarrow` + vertical tail rule
//! - `\reflectbox{...}`: horizontally mirrored text-mode box
//! - `\mathreflectbox{...}`: horizontally mirrored math-mode box
//!
//! Shared identically by GPUI live preview (`math::Scene`) and SVG/HTML/PDF/Pandoc
//! export (`rich::math_svg`) with zero new runtime dependencies.

use std::collections::HashMap;
use std::sync::Arc;

use ratex_layout::{
    FallbackGlyphMetrics, LayoutOptions, layout_with_fallback_metrics, to_display_list,
    validate_layout,
};
use ratex_svg::{SvgColorSyntax, SvgOptions, render_to_svg_with_color_syntax};
use ratex_types::{
    color::Color as RaColor,
    display_item::{DisplayItem, DisplayList},
};
use resvg::usvg::{self, tiny_skia_path::PathSegment};

use super::{Color, Command, Error, Item, MAX_ITEMS};

/// Maximum number of `\reflectbox` / `\mathreflectbox` instances per formula.
const MAX_REFLECT_BOXES: usize = 32;

/// Prepared formula source with `\mapsfrom` normalized and `\reflectbox` /
/// `\mathreflectbox` replaced by zero-width sentinel anchors + `\phantom{...}`.
pub(crate) struct PreparedFormula {
    pub(crate) source: String,
    pub(crate) reflect_boxes: Vec<ReflectSpec>,
}

#[derive(Clone)]
pub(crate) struct ReflectSpec {
    /// Sentinel blue channel (`1..=32`) paired with `(r=1, g=254)`.
    pub(crate) id: u8,
    /// Inner LaTeX source to layout and mirror horizontally.
    pub(crate) inner_latex: String,
}

/// Anchor recovered from a sentinel rect inside the outer `DisplayList`.
pub(crate) struct ReflectAnchor {
    pub(crate) id: u8,
    pub(crate) x: f64,
    /// Baseline y-coordinate in RaTeX display-list space (`rect.y + rect.height`).
    pub(crate) baseline_y: f64,
    /// Local math scale factor recovered from the 1em-tall sentinel rule.
    pub(crate) scale: f64,
}

const MAPSFROM_EXPANSION: &str = r"\mathrel{\leftarrow\mkern-3.5mu\rule[0.05em]{0.045em}{0.42em}}";

/// Preprocess `\mapsfrom`, `\reflectbox{...}`, and `\mathreflectbox{...}` outside
/// `%` comments while respecting balanced `{...}` groups.
pub(crate) fn preprocess(source: &str) -> Result<PreparedFormula, Error> {
    if !source.contains(r"\mapsfrom")
        && !source.contains(r"\reflectbox")
        && !source.contains(r"\mathreflectbox")
    {
        return Ok(PreparedFormula {
            source: source.to_owned(),
            reflect_boxes: Vec::new(),
        });
    }

    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len() + 64);
    let mut boxes: Vec<ReflectSpec> = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'%' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            out.push_str(&source[start..i]);
            continue;
        }
        if bytes[i] == b'\\' {
            let cmd_start = i + 1;
            let mut cmd_end = cmd_start;
            while cmd_end < bytes.len() && bytes[cmd_end].is_ascii_alphabetic() {
                cmd_end += 1;
            }
            if cmd_end > cmd_start {
                let cmd = &source[cmd_start..cmd_end];
                if cmd == "mapsfrom" {
                    out.push_str(MAPSFROM_EXPANSION);
                    i = cmd_end;
                    continue;
                }
                if cmd == "reflectbox" || cmd == "mathreflectbox" {
                    if boxes.len() >= MAX_REFLECT_BOXES {
                        return Err(Error::ResourceLimit(
                            "Too many reflect boxes in a single formula".into(),
                        ));
                    }
                    let (arg, next_i) = parse_single_arg(source, cmd_end)
                        .ok_or_else(|| Error::Parse(format!("\\{cmd} requires an argument")))?;
                    let normalized_arg = replace_mapsfrom_only(arg);
                    let inner_latex = if cmd == "reflectbox" {
                        format!(r"\text{{{normalized_arg}}}")
                    } else {
                        normalized_arg
                    };
                    let id = (boxes.len() + 1) as u8;
                    boxes.push(ReflectSpec {
                        id,
                        inner_latex: inner_latex.clone(),
                    });
                    // Sentinel rule of width 0.001em and height 0.5em records exact (x, baseline, scale)
                    // without inflating formula ascent, while `\phantom{...}` reserves exact box metrics.
                    out.push_str(&format!(
                        r"\rlap{{\textcolor{{#01fe{id:02x}}}{{\rule{{0.001em}}{{0.5em}}}}}}\phantom{{{inner_latex}}}"
                    ));
                    i = next_i;
                    continue;
                }
                out.push_str(&source[i..cmd_end]);
                i = cmd_end;
                continue;
            }
            // Escaped non-alpha char (e.g. `\%`, `\\`, `\{`).
            let next = (i + 1) + source[i + 1..].chars().next().map_or(0, char::len_utf8);
            out.push_str(&source[i..next]);
            i = next;
            continue;
        }
        let ch = source[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    Ok(PreparedFormula {
        source: out,
        reflect_boxes: boxes,
    })
}

fn replace_mapsfrom_only(source: &str) -> String {
    if !source.contains(r"\mapsfrom") {
        return source.to_owned();
    }
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len() + 32);
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            let cmd_start = i + 1;
            let mut cmd_end = cmd_start;
            while cmd_end < bytes.len() && bytes[cmd_end].is_ascii_alphabetic() {
                cmd_end += 1;
            }
            if cmd_end > cmd_start && &source[cmd_start..cmd_end] == "mapsfrom" {
                out.push_str(MAPSFROM_EXPANSION);
                i = cmd_end;
                continue;
            }
            if cmd_end > cmd_start {
                out.push_str(&source[i..cmd_end]);
                i = cmd_end;
                continue;
            }
        }
        let ch = source[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Parse one LaTeX argument (`{...}` or a single token/control sequence) starting at `pos`.
fn parse_single_arg(source: &str, mut pos: usize) -> Option<(&str, usize)> {
    let bytes = source.as_bytes();
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    if pos >= bytes.len() {
        return None;
    }
    if bytes[pos] == b'{' {
        let content_start = pos + 1;
        let mut depth = 1usize;
        pos += 1;
        while pos < bytes.len() && depth > 0 {
            if bytes[pos] == b'\\' && pos + 1 < bytes.len() {
                pos += 2;
                continue;
            }
            if bytes[pos] == b'{' {
                depth += 1;
            } else if bytes[pos] == b'}' {
                depth -= 1;
            }
            pos += 1;
        }
        if depth != 0 {
            return None;
        }
        return Some((&source[content_start..pos - 1], pos));
    }
    if bytes[pos] == b'\\' {
        let start = pos;
        pos += 1;
        while pos < bytes.len() && bytes[pos].is_ascii_alphabetic() {
            pos += 1;
        }
        if pos == start + 1 && pos < bytes.len() {
            pos += source[pos..].chars().next()?.len_utf8();
        }
        return Some((&source[start..pos], pos));
    }
    let ch = source[pos..].chars().next()?;
    Some((&source[pos..pos + ch.len_utf8()], pos + ch.len_utf8()))
}

fn match_sentinel_color(c: RaColor, max_id: usize) -> Option<u8> {
    let r = (c.r * 255.0).round() as i32;
    let g = (c.g * 255.0).round() as i32;
    let b = (c.b * 255.0).round() as i32;
    if r == 1 && g == 254 && b >= 1 && (b as usize) <= max_id {
        Some(b as u8)
    } else {
        None
    }
}

/// Remove sentinel rules (`DisplayItem::Line` or `DisplayItem::Rect`) from `list`
/// and return their recovered anchors.
pub(crate) fn extract_anchors(list: &mut DisplayList, max_id: usize) -> Vec<ReflectAnchor> {
    if max_id == 0 {
        return Vec::new();
    }
    let mut anchors = Vec::new();
    list.items.retain(|item| match *item {
        DisplayItem::Line {
            x,
            y,
            thickness,
            color,
            ..
        } if match_sentinel_color(color, max_id).is_some() => {
            let id = match_sentinel_color(color, max_id).unwrap();
            let scale = if thickness.is_finite() && thickness > 0.02 {
                thickness * 2.0
            } else {
                1.0
            };
            anchors.push(ReflectAnchor {
                id,
                x,
                baseline_y: y + thickness * 0.5,
                scale,
            });
            false
        }
        DisplayItem::Rect {
            x,
            y,
            height,
            color,
            ..
        } if match_sentinel_color(color, max_id).is_some() => {
            let id = match_sentinel_color(color, max_id).unwrap();
            let scale = if height.is_finite() && height > 0.02 {
                height * 2.0
            } else {
                1.0
            };
            anchors.push(ReflectAnchor {
                id,
                x,
                baseline_y: y + height,
                scale,
            });
            false
        }
        _ => true,
    });
    anchors
}

/// Convert reflected sub-expressions into mirrored `Item::Path` outlines for GPUI `Scene`.
pub(crate) fn build_reflected_scene_items(
    specs: &[ReflectSpec],
    anchors: &[ReflectAnchor],
    base_options: &LayoutOptions,
    fallback: &Arc<HashMap<char, FallbackGlyphMetrics>>,
) -> Result<Vec<Item>, Error> {
    if specs.is_empty() || anchors.is_empty() {
        return Ok(Vec::new());
    }
    let usvg_opts = usvg::Options {
        fontdb: crate::shared_fontdb(),
        ..usvg::Options::default()
    };
    let mut out_items = Vec::new();
    for anchor in anchors {
        let Some(spec) = specs.iter().find(|s| s.id == anchor.id) else {
            continue;
        };
        let ast =
            ratex_parser::parse(&spec.inner_latex).map_err(|e| Error::Parse(e.to_string()))?;
        let tree = layout_with_fallback_metrics(&ast, base_options, Arc::clone(fallback));
        validate_layout(&tree).map_err(|e| Error::InvalidLayout(e.to_string()))?;
        let sub_list = to_display_list(&tree);
        if sub_list.items.is_empty() || sub_list.items.len() > MAX_ITEMS {
            continue;
        }
        let font_px = 48.0f64;
        let svg_opts = SvgOptions {
            embed_glyphs: true,
            font_size: font_px,
            padding: 0.0,
            ..Default::default()
        };
        let sub_svg = render_to_svg_with_color_syntax(&sub_list, &svg_opts, SvgColorSyntax::Rgb);
        let parsed = usvg::Tree::from_str(&sub_svg, &usvg_opts)
            .map_err(|e| Error::InvalidLayout(format!("reflect svg parse: {e}")))?;

        let sub_w_em = sub_list.width.max(0.0);
        let sub_h_em = sub_list.height.max(0.0);
        // `ratex_svg` maps 1em -> `font_px` pt, and `usvg` parses `pt` at 96/72 px/pt.
        let pt_to_px = 96.0 / 72.0;
        let px_per_em = font_px * pt_to_px;
        let scale_to_outer = anchor.scale / px_per_em;
        let sub_w_px = sub_w_em * px_per_em;
        // Origin of sub-SVG top-left in outer RaTeX display-list coordinates:
        let origin_x = anchor.x;
        let origin_y = anchor.baseline_y - sub_h_em * anchor.scale;

        collect_mirrored_group_paths(
            parsed.root(),
            usvg::Transform::identity(),
            sub_w_px,
            scale_to_outer,
            origin_x,
            origin_y,
            &mut out_items,
        );
    }
    Ok(out_items)
}

fn collect_mirrored_group_paths(
    group: &usvg::Group,
    parent_tx: usvg::Transform,
    sub_w_px: f64,
    scale_to_outer: f64,
    origin_x: f64,
    origin_y: f64,
    out: &mut Vec<Item>,
) {
    let tx = parent_tx.pre_concat(group.transform());
    for node in group.children() {
        match node {
            usvg::Node::Group(g) => {
                collect_mirrored_group_paths(
                    g,
                    tx,
                    sub_w_px,
                    scale_to_outer,
                    origin_x,
                    origin_y,
                    out,
                );
            }
            usvg::Node::Path(path) => {
                let Some(transformed) = path.data().clone().transform(tx) else {
                    continue;
                };
                let (rgba, foreground) = path_fill_color(path);
                let mut commands = Vec::new();
                let map_pt = |pt: usvg::tiny_skia_path::Point| -> (f64, f64) {
                    let mx = (sub_w_px - f64::from(pt.x)) * scale_to_outer;
                    let my = f64::from(pt.y) * scale_to_outer;
                    (mx, my)
                };
                for seg in transformed.segments() {
                    match seg {
                        PathSegment::MoveTo(p) => {
                            let (x, y) = map_pt(p);
                            commands.push(Command::MoveTo { x, y });
                        }
                        PathSegment::LineTo(p) => {
                            let (x, y) = map_pt(p);
                            commands.push(Command::LineTo { x, y });
                        }
                        PathSegment::QuadTo(p1, p2) => {
                            let (x1, y1) = map_pt(p1);
                            let (x2, y2) = map_pt(p2);
                            commands.push(Command::QuadTo {
                                x1,
                                y1,
                                x: x2,
                                y: y2,
                            });
                        }
                        PathSegment::CubicTo(p1, p2, p3) => {
                            let (x1, y1) = map_pt(p1);
                            let (x2, y2) = map_pt(p2);
                            let (x3, y3) = map_pt(p3);
                            commands.push(Command::CubicTo {
                                x1,
                                y1,
                                x2,
                                y2,
                                x: x3,
                                y: y3,
                            });
                        }
                        PathSegment::Close => commands.push(Command::Close),
                    }
                }
                if !commands.is_empty() {
                    out.push(Item::Path {
                        x: origin_x,
                        y: origin_y,
                        commands,
                        fill: path.fill().is_some(),
                        color: Color { foreground, rgba },
                    });
                }
            }
            _ => {}
        }
    }
}

fn path_fill_color(path: &usvg::Path) -> ([f32; 4], bool) {
    let paint_and_opacity = path
        .fill()
        .map(|f| (f.paint(), f.opacity().get()))
        .or_else(|| path.stroke().map(|s| (s.paint(), s.opacity().get())));
    if let Some((usvg::Paint::Color(c), opacity)) = paint_and_opacity {
        let rgba = [
            f32::from(c.red) / 255.0,
            f32::from(c.green) / 255.0,
            f32::from(c.blue) / 255.0,
            opacity,
        ];
        // Default black ink stays foreground-adaptive; explicit colors stay fixed.
        let is_default_black = c.red == 0 && c.green == 0 && c.blue == 0;
        (rgba, is_default_black)
    } else {
        ([0.0, 0.0, 0.0, 1.0], true)
    }
}

/// Splice horizontally mirrored SVG `<g>` fragments for `\reflectbox` / `\mathreflectbox`
/// directly into the outer `ratex_svg` document before `</svg>`.
pub(crate) fn splice_reflected_svgs(
    outer_svg: String,
    specs: &[ReflectSpec],
    anchors: &[ReflectAnchor],
    base_options: &LayoutOptions,
    fallback: Option<&Arc<HashMap<char, FallbackGlyphMetrics>>>,
    font_size_pt: f64,
    padding_pt: f64,
) -> Option<String> {
    if specs.is_empty() || anchors.is_empty() {
        return Some(outer_svg);
    }
    let close_idx = outer_svg.rfind("</svg>")?;
    let mut spliced = String::with_capacity(outer_svg.len() + 2048);
    spliced.push_str(&outer_svg[..close_idx]);

    for anchor in anchors {
        let Some(spec) = specs.iter().find(|s| s.id == anchor.id) else {
            continue;
        };
        let nodes = ratex_parser::parse(&spec.inner_latex).ok()?;
        let root = if let Some(fb) = fallback {
            layout_with_fallback_metrics(&nodes, base_options, Arc::clone(fb))
        } else {
            ratex_layout::layout(&nodes, base_options)
        };
        validate_layout(&root).ok()?;
        let sub_list = to_display_list(&root);
        if sub_list.items.is_empty() || sub_list.items.len() > MAX_ITEMS {
            continue;
        }
        let sub_opts = SvgOptions {
            embed_glyphs: true,
            font_size: font_size_pt * anchor.scale,
            padding: 0.0,
            ..Default::default()
        };
        let sub_svg = render_to_svg_with_color_syntax(&sub_list, &sub_opts, SvgColorSyntax::Rgb);
        let raw_body = extract_svg_inner_body(&sub_svg)?;
        // Namespace any `<defs>` glyph IDs inside `raw_body` so they never collide with `outer_svg`.
        let pfx = format!("rf{}_", anchor.id);
        let body = raw_body
            .replace("id=\"", &format!("id=\"{pfx}"))
            .replace("href=\"#", &format!("href=\"#{pfx}"));
        // Outer SVG coordinates: origin (0,0) is top-left of `(width, height + depth)` plus `padding_pt`.
        let sub_w_pt = sub_list.width * font_size_pt * anchor.scale;
        let sub_h_pt = sub_list.height * font_size_pt * anchor.scale;
        let outer_x_pt = padding_pt + anchor.x * font_size_pt;
        let outer_top_y_pt = padding_pt + anchor.baseline_y * font_size_pt - sub_h_pt;
        let tx = outer_x_pt + sub_w_pt;
        spliced.push_str(&format!(
            "<g transform=\"translate({tx:.3},{outer_top_y_pt:.3}) scale(-1,1)\">{body}</g>"
        ));
    }

    spliced.push_str(&outer_svg[close_idx..]);
    Some(spliced)
}

fn extract_svg_inner_body(svg: &str) -> Option<&str> {
    let open_end = svg.find('>')? + 1;
    let close_start = svg.rfind("</svg>")?;
    (open_end <= close_start).then_some(&svg[open_end..close_start])
}
