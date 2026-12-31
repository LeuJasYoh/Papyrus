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

use super::{
    ALT_PROBE_COLOR, Color, Command, Error, Item, MAX_ITEMS, item_color,
    resolve_display_list_colors, resolve_math_color,
};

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
    /// Local math scale factor recovered from the 0.5em-tall sentinel rule.
    pub(crate) scale: f64,
    /// Active enclosing color captured by the adjacent uncolored carrier rule.
    pub(crate) inherited_color: RaColor,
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
                    // Sentinel rule (0.001em x 0.5em) records exact (x, baseline, scale),
                    // followed by an uncolored carrier rule (0.001em x 0.001em) that captures
                    // the active enclosing `\color` / `\textcolor` scope without guessing RGB.
                    // `\phantom{...}` reserves exact outer box metrics.
                    out.push_str(&format!(
                        r"\rlap{{\textcolor{{#01fe{id:02x}}}{{\rule{{0.001em}}{{0.5em}}}}\rule{{0.001em}}{{0.001em}}}}\phantom{{{inner_latex}}}"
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

fn is_carrier_rule(item: &DisplayItem) -> bool {
    match *item {
        DisplayItem::Line {
            width, thickness, ..
        } => width <= 0.005 && thickness <= 0.005,
        DisplayItem::Rect { width, height, .. } => width <= 0.005 && height <= 0.005,
        _ => false,
    }
}

/// Remove sentinel rules (`DisplayItem::Line` or `DisplayItem::Rect`) and their
/// adjacent color-carrier rules from `list` and return their recovered anchors.
pub(crate) fn extract_anchors(list: &mut DisplayList, max_id: usize) -> Vec<ReflectAnchor> {
    if max_id == 0 {
        return Vec::new();
    }
    let items = std::mem::take(&mut list.items);
    let mut kept = Vec::with_capacity(items.len());
    let mut anchors = Vec::new();
    let mut i = 0usize;
    while i < items.len() {
        let sentinel = match items[i] {
            DisplayItem::Line {
                x,
                y,
                thickness,
                color,
                ..
            } => match_sentinel_color(color, max_id).map(|id| {
                let scale = if thickness.is_finite() && thickness > 0.02 {
                    thickness * 2.0
                } else {
                    1.0
                };
                (id, x, y + thickness * 0.5, scale)
            }),
            DisplayItem::Rect {
                x,
                y,
                height,
                color,
                ..
            } => match_sentinel_color(color, max_id).map(|id| {
                let scale = if height.is_finite() && height > 0.02 {
                    height * 2.0
                } else {
                    1.0
                };
                (id, x, y + height, scale)
            }),
            _ => None,
        };
        if let Some((id, x, baseline_y, scale)) = sentinel {
            let inherited_color = if i + 1 < items.len() && is_carrier_rule(&items[i + 1]) {
                let c = item_color(&items[i + 1]);
                i += 2;
                c
            } else {
                i += 1;
                RaColor::BLACK
            };
            anchors.push(ReflectAnchor {
                id,
                x,
                baseline_y,
                scale,
                inherited_color,
            });
        } else {
            kept.push(items[i].clone());
            i += 1;
        }
    }
    list.items = kept;
    anchors
}

/// Render a RaTeX `DisplayList` to SVG using embedded KaTeX outlines for math
/// glyphs, while emitting non-KaTeX fallback glyphs (such as CJK annotations)
/// as `<text>` elements bound to `fallback_font_family` so `resvg` resolves them
/// exclusively through the caller's frozen `fontdb` instead of `ratex-svg`'s
/// internal `SystemFontResolver`.
pub(crate) fn render_display_list_svg_with_fallback_font(
    list: &DisplayList,
    opts: &SvgOptions,
    fallback_font_family: &str,
    fallback_font_weight: u16,
) -> String {
    let has_fallback = list.items.iter().any(|item| match item {
        DisplayItem::GlyphPath {
            font, char_code, ..
        } => super::is_fallback_glyph(font, *char_code),
        _ => false,
    });
    if !has_fallback {
        return render_to_svg_with_color_syntax(list, opts, SvgColorSyntax::Rgb);
    }

    let mut katex_items = Vec::with_capacity(list.items.len());
    let mut fallback_items = Vec::new();
    for item in &list.items {
        if let DisplayItem::GlyphPath {
            font, char_code, ..
        } = item
            && super::is_fallback_glyph(font, *char_code)
        {
            fallback_items.push(item);
        } else {
            katex_items.push(item.clone());
        }
    }

    let filtered = DisplayList {
        items: katex_items,
        width: list.width,
        height: list.height,
        depth: list.depth,
    };
    let base_svg = render_to_svg_with_color_syntax(&filtered, opts, SvgColorSyntax::Rgb);
    let Some(close_idx) = base_svg.rfind("</svg>") else {
        return base_svg;
    };

    let escaped_family = escape_xml_attr(if fallback_font_family.trim().is_empty() {
        "sans-serif"
    } else {
        fallback_font_family
    });
    let weight = if fallback_font_weight >= 100 {
        fallback_font_weight
    } else {
        400
    };

    let mut out = String::with_capacity(base_svg.len() + fallback_items.len() * 140);
    out.push_str(&base_svg[..close_idx]);
    for item in fallback_items {
        if let DisplayItem::GlyphPath {
            x,
            y,
            scale,
            char_code,
            color,
            ..
        } = item
        {
            if matches!(*char_code, 0x200d | 0xfe0e | 0xfe0f) {
                continue;
            }
            let ch = char::from_u32(*char_code).unwrap_or('\u{fffd}');
            let px = *x * opts.font_size + opts.padding;
            let py = *y * opts.font_size + opts.padding;
            let fs = *scale * opts.font_size;
            let r = (color.r.clamp(0.0, 1.0) * 255.0).round() as u8;
            let g = (color.g.clamp(0.0, 1.0) * 255.0).round() as u8;
            let b = (color.b.clamp(0.0, 1.0) * 255.0).round() as u8;
            let alpha = if color.a.is_finite() {
                color.a.clamp(0.0, 1.0)
            } else {
                1.0
            };
            use std::fmt::Write;
            let _ = write!(
                out,
                "<text x=\"{px:.6}\" y=\"{py:.6}\" font-family=\"{escaped_family}\" font-size=\"{fs:.6}\" font-weight=\"{weight}\" font-style=\"normal\" fill=\"rgb({r},{g},{b})\""
            );
            if alpha < 1.0 {
                let _ = write!(out, " fill-opacity=\"{alpha:.6}\"");
            }
            out.push_str(" dominant-baseline=\"alphabetic\">");
            match ch {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                _ => out.push(ch),
            }
            out.push_str("</text>");
        }
    }
    out.push_str(&base_svg[close_idx..]);
    out
}

fn escape_xml_attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Convert reflected sub-expressions into mirrored `Item::Path` outlines for GPUI `Scene`,
/// tracking color origin across enclosing and nested `\color` scopes without RGB guessing.
pub(crate) fn build_reflected_scene_items(
    specs: &[ReflectSpec],
    anchors: &[ReflectAnchor],
    alt_anchors: &[ReflectAnchor],
    base_options: &LayoutOptions,
    fallback: &Arc<HashMap<char, FallbackGlyphMetrics>>,
    fontdb: Arc<usvg::fontdb::Database>,
) -> Result<Vec<Item>, Error> {
    if specs.is_empty() || anchors.is_empty() {
        return Ok(Vec::new());
    }
    let uses_shared = Arc::ptr_eq(&fontdb, &crate::shared_fontdb());
    let mut db_families: Vec<String> = Vec::new();
    if !uses_shared {
        for face in fontdb.faces() {
            if let Some((name, _)) = face.families.first()
                && !name.is_empty()
                && !db_families.iter().any(|f| f == name)
            {
                db_families.push(name.clone());
                if db_families.len() >= 8 {
                    break;
                }
            }
        }
    }
    let default_family = if uses_shared {
        "Microsoft YaHei".to_owned()
    } else {
        db_families
            .first()
            .cloned()
            .unwrap_or_else(|| "sans-serif".to_owned())
    };
    let fallback_family_stack = if uses_shared {
        "'Microsoft YaHei', sans-serif".to_owned()
    } else if db_families.is_empty() {
        "sans-serif".to_owned()
    } else {
        let mut stack = db_families
            .iter()
            .map(|f| format!("'{}'", f.replace('\'', "")))
            .collect::<Vec<_>>()
            .join(", ");
        stack.push_str(", sans-serif");
        stack
    };
    let usvg_opts = usvg::Options {
        fontdb,
        font_family: default_family,
        ..usvg::Options::default()
    };
    let mut out_items = Vec::new();
    for (anchor, alt_anchor) in anchors.iter().zip(alt_anchors.iter()) {
        let Some(spec) = specs.iter().find(|s| s.id == anchor.id) else {
            continue;
        };
        let ast =
            ratex_parser::parse(&spec.inner_latex).map_err(|e| Error::Parse(e.to_string()))?;
        let enclosing_foreground = anchor.inherited_color != alt_anchor.inherited_color;
        let primary_opts = if enclosing_foreground {
            base_options.clone()
        } else {
            base_options.with_color(anchor.inherited_color)
        };
        let tree = layout_with_fallback_metrics(&ast, &primary_opts, Arc::clone(fallback));
        validate_layout(&tree).map_err(|e| Error::InvalidLayout(e.to_string()))?;
        let sub_list = to_display_list(&tree);
        if sub_list.items.is_empty() || sub_list.items.len() > MAX_ITEMS {
            continue;
        }
        let item_flags: Vec<bool> = if enclosing_foreground {
            let alt_tree = layout_with_fallback_metrics(
                &ast,
                &base_options.with_color(ALT_PROBE_COLOR),
                Arc::clone(fallback),
            );
            validate_layout(&alt_tree).map_err(|e| Error::InvalidLayout(e.to_string()))?;
            let alt_list = to_display_list(&alt_tree);
            if alt_list.items.len() != sub_list.items.len() {
                return Err(Error::InvalidLayout(
                    "Color changed reflected formula geometry".into(),
                ));
            }
            sub_list
                .items
                .iter()
                .zip(&alt_list.items)
                .map(|(a, b)| item_color(a) != item_color(b))
                .collect()
        } else {
            vec![false; sub_list.items.len()]
        };

        let font_px = 48.0f64;
        let svg_opts = SvgOptions {
            embed_glyphs: true,
            font_size: font_px,
            padding: 0.0,
            ..Default::default()
        };
        let sub_w_em = sub_list.width.max(0.0);
        let sub_h_em = sub_list.height.max(0.0);
        // `ratex_svg` maps 1em -> `font_px` pt, and `usvg` parses `pt` at 96/72 px/pt.
        let pt_to_px = 96.0 / 72.0;
        let px_per_em = font_px * pt_to_px;
        let scale_to_outer = anchor.scale / px_per_em;
        let sub_w_px = sub_w_em * px_per_em;
        let origin_x = anchor.x;
        let origin_y = anchor.baseline_y - sub_h_em * anchor.scale;

        // Group contiguous items by their exact `foreground` provenance so
        // `usvg` paths preserve z-order and never guess foreground from RGB.
        let mut idx = 0usize;
        while idx < sub_list.items.len() {
            let is_fg = item_flags[idx];
            let start = idx;
            while idx < sub_list.items.len() && item_flags[idx] == is_fg {
                idx += 1;
            }
            let slice_list = DisplayList {
                items: sub_list.items[start..idx].to_vec(),
                width: sub_list.width,
                height: sub_list.height,
                depth: sub_list.depth,
            };
            let sub_svg = render_display_list_svg_with_fallback_font(
                &slice_list,
                &svg_opts,
                &fallback_family_stack,
                400,
            );
            let parsed = usvg::Tree::from_str(&sub_svg, &usvg_opts)
                .map_err(|e| Error::InvalidLayout(format!("reflect svg parse: {e}")))?;
            collect_mirrored_group_paths(
                parsed.root(),
                usvg::Transform::identity(),
                sub_w_px,
                scale_to_outer,
                origin_x,
                origin_y,
                is_fg,
                &mut out_items,
            );
        }
    }
    Ok(out_items)
}

#[allow(clippy::too_many_arguments)]
fn collect_mirrored_group_paths(
    group: &usvg::Group,
    parent_tx: usvg::Transform,
    sub_w_px: f64,
    scale_to_outer: f64,
    origin_x: f64,
    origin_y: f64,
    foreground: bool,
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
                    foreground,
                    out,
                );
            }
            usvg::Node::Text(text) => {
                collect_mirrored_group_paths(
                    text.flattened(),
                    tx,
                    sub_w_px,
                    scale_to_outer,
                    origin_x,
                    origin_y,
                    foreground,
                    out,
                );
            }
            usvg::Node::Path(path) => {
                let Some(transformed) = path.data().clone().transform(tx) else {
                    continue;
                };
                let rgba = path_paint_rgba(path);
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

fn path_paint_rgba(path: &usvg::Path) -> [f32; 4] {
    let paint_and_opacity = path
        .fill()
        .map(|f| (f.paint(), f.opacity().get()))
        .or_else(|| path.stroke().map(|s| (s.paint(), s.opacity().get())));
    if let Some((usvg::Paint::Color(c), opacity)) = paint_and_opacity {
        [
            f32::from(c.red) / 255.0,
            f32::from(c.green) / 255.0,
            f32::from(c.blue) / 255.0,
            opacity,
        ]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

/// Splice horizontally mirrored SVG `<g>` fragments for `\reflectbox` / `\mathreflectbox`
/// directly into the outer `ratex_svg` document before `</svg>`, resolving each nested
/// item through `resolve_math_color` against the active enclosing or default ink.
#[allow(clippy::too_many_arguments)]
pub(crate) fn splice_reflected_svgs(
    outer_svg: String,
    specs: &[ReflectSpec],
    anchors: &[ReflectAnchor],
    alt_anchors: &[ReflectAnchor],
    base_options: &LayoutOptions,
    default_ink: [f32; 4],
    fallback: Option<&Arc<HashMap<char, FallbackGlyphMetrics>>>,
    font_size_pt: f64,
    padding_pt: f64,
) -> Option<String> {
    splice_reflected_svgs_with_fallback_font(
        outer_svg,
        specs,
        anchors,
        alt_anchors,
        base_options,
        default_ink,
        fallback,
        font_size_pt,
        padding_pt,
        None,
    )
}

/// Like [`splice_reflected_svgs`], optionally binding non-KaTeX fallback glyphs
/// inside reflected sub-expressions to an explicit `(font_family_stack, weight)`
/// so `resvg` renders them exclusively from the caller's frozen `fontdb`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn splice_reflected_svgs_with_fallback_font(
    outer_svg: String,
    specs: &[ReflectSpec],
    anchors: &[ReflectAnchor],
    alt_anchors: &[ReflectAnchor],
    base_options: &LayoutOptions,
    default_ink: [f32; 4],
    fallback: Option<&Arc<HashMap<char, FallbackGlyphMetrics>>>,
    font_size_pt: f64,
    padding_pt: f64,
    fallback_font: Option<(&str, u16)>,
) -> Option<String> {
    if specs.is_empty() || anchors.is_empty() {
        return Some(outer_svg);
    }
    if anchors.len() != alt_anchors.len() {
        return None;
    }
    let close_idx = outer_svg.rfind("</svg>")?;
    let mut spliced = String::with_capacity(outer_svg.len() + 2048);
    spliced.push_str(&outer_svg[..close_idx]);

    for (anchor, alt_anchor) in anchors.iter().zip(alt_anchors.iter()) {
        let Some(spec) = specs.iter().find(|s| s.id == anchor.id) else {
            continue;
        };
        let enclosing = Color {
            foreground: anchor.inherited_color != alt_anchor.inherited_color,
            rgba: [
                anchor.inherited_color.r,
                anchor.inherited_color.g,
                anchor.inherited_color.b,
                anchor.inherited_color.a,
            ],
        };
        let resolved_enclosing = resolve_math_color(&enclosing, default_ink);

        let nodes = ratex_parser::parse(&spec.inner_latex).ok()?;
        let primary_opts = base_options.with_color(RaColor::BLACK);
        let alt_opts = base_options.with_color(ALT_PROBE_COLOR);
        let root = if let Some(fb) = fallback {
            layout_with_fallback_metrics(&nodes, &primary_opts, Arc::clone(fb))
        } else {
            ratex_layout::layout(&nodes, &primary_opts)
        };
        validate_layout(&root).ok()?;
        let mut sub_list = to_display_list(&root);
        if sub_list.items.is_empty() || sub_list.items.len() > MAX_ITEMS {
            continue;
        }
        let alt_root = if let Some(fb) = fallback {
            layout_with_fallback_metrics(&nodes, &alt_opts, Arc::clone(fb))
        } else {
            ratex_layout::layout(&nodes, &alt_opts)
        };
        validate_layout(&alt_root).ok()?;
        let alt_list = to_display_list(&alt_root);
        resolve_display_list_colors(&mut sub_list, &alt_list, resolved_enclosing).ok()?;

        let sub_opts = SvgOptions {
            embed_glyphs: true,
            font_size: font_size_pt * anchor.scale,
            padding: 0.0,
            ..Default::default()
        };
        let sub_svg = if let Some((family, weight)) = fallback_font {
            render_display_list_svg_with_fallback_font(&sub_list, &sub_opts, family, weight)
        } else {
            render_to_svg_with_color_syntax(&sub_list, &sub_opts, SvgColorSyntax::Rgb)
        };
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
