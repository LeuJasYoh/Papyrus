//! Native 22-type Mermaid diagram facade backed by [`papyrus_diagram`].
//!
//! Replaces the earlier 8-type subset renderer while preserving a simple
//! renderer-agnostic entry point ([`layout`]) and adding SVG generation
//! ([`render_svg`]) with process-wide cached system font metrics.

use std::sync::{Mutex, OnceLock};

pub use papyrus_diagram::{
    Color, DeterministicMetrics, Diagram, DiagramError, FontMetrics, HitRegion, LayoutError,
    LayoutOptions, Marker, Primitive, Rect, Scene, SystemFonts, Theme,
};

/// Maximum accepted Mermaid source size in bytes (64 KiB).
const MAX_SOURCE_BYTES: usize = 65_536;
/// Default canvas width (in CSS pixels) used for inline diagram layout.
pub const DEFAULT_WIDTH: f64 = 700.0;
/// Minimum adaptive canvas width (in CSS pixels) for compact containerless flowcharts.
/// Chosen above `272px` so `visible_width = width - outer_margin * 2 >= 240px` (never triggers narrow mode).
pub const MIN_FLOWCHART_WIDTH: f64 = 280.0;
/// Maximum adaptive canvas width (in CSS pixels) for wide multi-branch flowcharts.
pub const MAX_AUTO_WIDTH: f64 = 1800.0;

/// Laid-out Mermaid diagram with canvas dimensions and vector primitives.
#[derive(Debug, Clone, PartialEq)]
pub struct LaidOutDiagram {
    pub width: f32,
    pub height: f32,
    pub items: Vec<Primitive>,
    pub scene: Scene,
}

fn shared_fonts() -> &'static Mutex<Option<SystemFonts>> {
    static FONTS: OnceLock<Mutex<Option<SystemFonts>>> = OnceLock::new();
    FONTS.get_or_init(|| Mutex::new(SystemFonts::new().ok()))
}

/// Parse and lay out `source` with the given canvas width and color theme.
pub fn layout_scene(source: &str, width: f64, theme: Theme) -> Option<Scene> {
    let trimmed = source.trim().trim_start_matches('\u{feff}').trim_start();
    if trimmed.is_empty() || trimmed.len() > MAX_SOURCE_BYTES {
        return None;
    }
    let parsed = papyrus_diagram::parse_diagram(trimmed).ok()?;
    let options = LayoutOptions {
        width,
        theme,
        ..Default::default()
    };
    if let Ok(mut guard) = shared_fonts().lock()
        && let Some(fonts) = guard.as_mut()
    {
        return papyrus_diagram::layout_diagram(&parsed, &options, fonts).ok();
    }
    let mut fallback = DeterministicMetrics;
    papyrus_diagram::layout_diagram(&parsed, &options, &mut fallback).ok()
}

/// Parse and lay out `source` at an adaptive canvas width so compact flowcharts avoid
/// excessive dead margins and wide DAG flowcharts spread naturally instead of collapsing.
pub fn layout_scene_auto(source: &str, theme: Theme) -> Option<Scene> {
    let trimmed = source.trim().trim_start_matches('\u{feff}').trim_start();
    if trimmed.is_empty() || trimmed.len() > MAX_SOURCE_BYTES {
        return None;
    }
    let parsed = papyrus_diagram::parse_diagram(trimmed).ok()?;
    let min_width = match &parsed {
        Diagram::Graph(graph) if graph.containers.is_empty() => MIN_FLOWCHART_WIDTH,
        _ => DEFAULT_WIDTH,
    };
    if let Ok(mut guard) = shared_fonts().lock()
        && let Some(fonts) = guard.as_mut()
    {
        let width = papyrus_diagram::natural_width(&parsed, min_width, MAX_AUTO_WIDTH, fonts);
        let options = LayoutOptions {
            width,
            theme,
            ..Default::default()
        };
        return papyrus_diagram::layout_diagram(&parsed, &options, fonts).ok();
    }
    let mut fallback = DeterministicMetrics;
    let width = papyrus_diagram::natural_width(&parsed, min_width, MAX_AUTO_WIDTH, &mut fallback);
    let options = LayoutOptions {
        width,
        theme,
        ..Default::default()
    };
    papyrus_diagram::layout_diagram(&parsed, &options, &mut fallback).ok()
}

/// Lay out `source` at an adaptive width in light theme.
pub fn layout(source: &str) -> Option<LaidOutDiagram> {
    layout_with_theme(source, Theme::Light)
}

/// Lay out `source` at an adaptive width using the requested color [`Theme`].
pub fn layout_with_theme(source: &str, theme: Theme) -> Option<LaidOutDiagram> {
    let scene = layout_scene_auto(source, theme)?;
    if scene.primitives.is_empty() {
        return None;
    }
    Some(LaidOutDiagram {
        width: scene.width as f32,
        height: scene.height as f32,
        items: scene.primitives.clone(),
        scene,
    })
}

/// Measure a single non-KaTeX character (e.g. CJK) in `em` units using the shared
/// system font metrics database, for RaTeX fallback glyph layout.
pub fn measure_fallback_glyph_em(ch: char) -> Option<crate::math::GlyphMetrics> {
    let mut buf = [0u8; 4];
    let text = ch.encode_utf8(&mut buf);
    let mut guard = shared_fonts().lock().ok()?;
    let fonts = guard.as_mut()?;
    let m = fonts.measure(text, 1.0, 400);
    if !m.width.is_finite() || !m.ascent.is_finite() || !m.descent.is_finite() || m.width <= 0.0 {
        return None;
    }
    Some(crate::math::GlyphMetrics {
        width: m.width,
        height: m.ascent.max(0.0),
        depth: m.descent.max(0.0),
    })
}

/// Parse, lay out at adaptive natural width, and render `source` to static SVG.
pub fn render_svg_auto(source: &str, theme: Theme) -> Option<String> {
    let scene = layout_scene_auto(source, theme)?;
    if !scene.width.is_finite()
        || !scene.height.is_finite()
        || scene.width <= 0.0
        || scene.height <= 0.0
        || scene.width > 4096.0
        || scene.height > 4096.0
    {
        return None;
    }
    Some(scene.to_svg())
}

/// Parse, lay out, and render `source` directly to static SVG using `papyrus-diagram`.
pub fn render_svg(source: &str, width: f64, theme: Theme) -> Option<String> {
    let scene = layout_scene(source, width, theme)?;
    if !scene.width.is_finite()
        || !scene.height.is_finite()
        || scene.width <= 0.0
        || scene.height <= 0.0
        || scene.width > 4096.0
        || scene.height > 4096.0
    {
        return None;
    }
    Some(scene.to_svg())
}

struct EmbeddedMath {
    token: String,
    expr: String,
    width_em: f64,
    height_em: f64,
    depth_em: f64,
}

/// Extract `$$...$$` spans from a Mermaid diagram, lay out the diagram via
/// `papyrus-diagram` using width-matched ASCII tokens, and splice pure vector
/// RaTeX SVG paths directly into the emitted SVG (zero `<foreignObject>`).
pub fn render_svg_with_math(source: &str, width: f64, theme: Theme) -> Option<String> {
    if !source.contains("$$") {
        return render_svg(source, width, theme);
    }
    let mut substituted = String::with_capacity(source.len());
    let mut embeds: Vec<EmbeddedMath> = Vec::new();
    let mut rest = source;
    while let Some(open) = rest.find("$$") {
        substituted.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("$$") else {
            substituted.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let expr = after_open[..close].trim();
        if embeds.len() < 64
            && !expr.is_empty()
            && let Some((w_em, h_em, d_em)) = measure_ratex_em(expr)
        {
            let idx = embeds.len();
            // Reserve horizontal box width matching RaTeX's em advance (approx 0.56 em/ASCII char).
            let target_chars = ((w_em / 0.56).ceil() as usize).clamp(4, 48);
            let prefix = format!("PMATH{idx}Q");
            let mut token = prefix.clone();
            while token.len() < target_chars {
                token.push('x');
            }
            substituted.push_str(&token);
            embeds.push(EmbeddedMath {
                token,
                expr: expr.to_owned(),
                width_em: w_em,
                height_em: h_em,
                depth_em: d_em,
            });
        } else {
            substituted.push_str(&rest[open..open + 2 + close + 2]);
        }
        rest = &after_open[close + 2..];
    }
    substituted.push_str(rest);

    if embeds.is_empty() {
        return render_svg(source, width, theme);
    }
    let scene = layout_scene(&substituted, width, theme)?;
    if !scene.width.is_finite()
        || !scene.height.is_finite()
        || scene.width <= 0.0
        || scene.height <= 0.0
        || scene.width > 4096.0
        || scene.height > 4096.0
    {
        return None;
    }

    let raw_svg = scene.to_svg();
    let text_spans: Vec<&papyrus_diagram::TextSpan> = scene
        .primitives
        .iter()
        .filter_map(|p| match p {
            Primitive::Text(span) if span.width > 0.0 => Some(span),
            _ => None,
        })
        .collect();

    let mut out = String::with_capacity(raw_svg.len() + embeds.len() * 1024);
    let mut span_idx = 0usize;
    for line in raw_svg.lines() {
        if line.starts_with("<text ") && line.ends_with("</text>") {
            let span = text_spans.get(span_idx).copied();
            span_idx += 1;
            if let Some(span) = span
                && let Some(replaced) = replace_math_tokens_in_text_line(span, &embeds)
            {
                out.push_str(&replaced);
                out.push('\n');
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    Some(out)
}

fn measure_ratex_em(expr: &str) -> Option<(f64, f64, f64)> {
    crate::math::check_source(expr).ok()?;
    let prepared = crate::math::katex_ext::preprocess(expr).ok()?;
    let nodes = ratex_parser::parse(&prepared.source).ok()?;
    let options = ratex_layout::LayoutOptions {
        style: ratex_types::MathStyle::Text,
        ..Default::default()
    };
    let root = ratex_layout::layout(&nodes, &options);
    ratex_layout::validate_layout(&root).ok()?;
    let mut list = ratex_layout::to_display_list(&root);
    let _ = crate::math::katex_ext::extract_anchors(&mut list, prepared.reflect_boxes.len());
    if (list.items.is_empty() && prepared.reflect_boxes.is_empty())
        || list.items.len() > 8192
        || !list.width.is_finite()
        || !list.height.is_finite()
        || !list.depth.is_finite()
        || list.width <= 0.0
        || (list.height + list.depth) <= 0.0
    {
        return None;
    }
    Some((list.width, list.height, list.depth))
}

fn ratex_inline_svg_body(expr: &str, color: Color) -> Option<(f64, f64, String)> {
    let default_ink = [
        color.r.clamp(0.0, 1.0) as f32,
        color.g.clamp(0.0, 1.0) as f32,
        color.b.clamp(0.0, 1.0) as f32,
        color.a.clamp(0.0, 1.0) as f32,
    ];
    let svg = crate::rich::math_svg_inline_rgba(expr, default_ink)?;
    let start_body = svg.find('>')? + 1;
    let end_body = svg.rfind("</svg>")?;
    let vb_marker = "viewBox=\"0 0 ";
    let vb_start = svg.find(vb_marker)? + vb_marker.len();
    let vb_end = svg[vb_start..].find('"')? + vb_start;
    let mut dims = svg[vb_start..vb_end].split_whitespace();
    let vb_w: f64 = dims.next()?.parse().ok()?;
    let vb_h: f64 = dims.next()?.parse().ok()?;
    if !(vb_w > 0.0 && vb_h > 0.0 && vb_w.is_finite() && vb_h.is_finite()) {
        return None;
    }
    Some((vb_w, vb_h, svg[start_body..end_body].to_owned()))
}

fn escape_svg_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn replace_math_tokens_in_text_line(
    span: &papyrus_diagram::TextSpan,
    embeds: &[EmbeddedMath],
) -> Option<String> {
    // Check whether this span contains any placeholder token.
    let mut matches: Vec<(usize, usize, &EmbeddedMath)> = Vec::new();
    for embed in embeds {
        let mut offset = 0usize;
        while let Some(rel) = span.text[offset..].find(&embed.token) {
            let start = offset + rel;
            let end = start + embed.token.len();
            matches.push((start, end, embed));
            offset = end;
        }
    }
    if matches.is_empty() {
        return None;
    }
    matches.sort_by_key(|m| m.0);

    let total_chars = span.text.chars().count().max(1) as f64;
    let fill = format!(
        "#{:02x}{:02x}{:02x}",
        (span.color.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (span.color.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (span.color.b.clamp(0.0, 1.0) * 255.0).round() as u8,
    );
    let mut out = String::new();
    let mut cursor = 0usize;

    for (start, end, embed) in matches {
        if start < cursor {
            continue;
        }
        if start > cursor {
            let prefix = &span.text[cursor..start];
            let frac_x = span.text[..cursor].chars().count() as f64 / total_chars;
            let px = span.baseline.x + span.width * frac_x;
            out.push_str(&format!(
                "<text x=\"{px:.3}\" y=\"{:.3}\" font-family=\"{}\" font-size=\"{:.3}\" font-weight=\"{}\" fill=\"{fill}\" xml:space=\"preserve\">{}</text>",
                span.baseline.y,
                escape_svg_text(&span.font_family),
                span.font_size,
                span.font_weight,
                escape_svg_text(prefix)
            ));
        }
        if let Some((vb_w, vb_h, body)) = ratex_inline_svg_body(&embed.expr, span.color) {
            let frac_start = span.text[..start].chars().count() as f64 / total_chars;
            let frac_len = span.text[start..end].chars().count() as f64 / total_chars;
            let slot_x = span.baseline.x + span.width * frac_start;
            let slot_w = (span.width * frac_len).max(span.font_size);
            let target_h = (embed.height_em + embed.depth_em) * span.font_size;
            let target_w = embed.width_em * span.font_size;
            let scale = (target_h / vb_h)
                .min(slot_w / vb_w)
                .min((span.font_size * 1.9) / vb_h)
                .max(0.05);
            let draw_w = vb_w * scale;
            let draw_h = vb_h * scale;
            let draw_x = slot_x + ((slot_w - draw_w) * 0.5).max(0.0);
            let center_y = span.baseline.y - span.font_size * 0.34;
            let draw_y = center_y - draw_h * 0.5;
            let _ = target_w;
            out.push_str(&format!(
                "<g transform=\"translate({draw_x:.3} {draw_y:.3}) scale({scale:.6})\">{body}</g>"
            ));
        }
        cursor = end;
    }

    if cursor < span.text.len() {
        let suffix = &span.text[cursor..];
        let frac_x = span.text[..cursor].chars().count() as f64 / total_chars;
        let px = span.baseline.x + span.width * frac_x;
        out.push_str(&format!(
            "<text x=\"{px:.3}\" y=\"{:.3}\" font-family=\"{}\" font-size=\"{:.3}\" font-weight=\"{}\" fill=\"{fill}\" xml:space=\"preserve\">{}</text>",
            span.baseline.y,
            escape_svg_text(&span.font_family),
            span.font_size,
            span.font_weight,
            escape_svg_text(suffix)
        ));
    }

    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_all_core_and_extended_mermaid_types() {
        for sample in [
            "flowchart TB\nA[输入] --> B[输出]",
            "sequenceDiagram\nA->>B: ping\nB-->>A: pong",
            "classDiagram\nAnimal <|-- Dog",
            "stateDiagram-v2\n[*] --> Ready\nReady --> [*]",
            "erDiagram\nUSER ||--o{ ORDER : places",
            "pie showData\n\"A\" : 3\n\"B\" : 7",
            "mindmap\n  root((Papyrus))\n    Edit\n    Export",
            "timeline\n2025 : Alpha\n2026 : Release",
            "kanban\n  todo[Todo]\n    t1[Write]",
            "packet-beta\n0-7: \"Type\"\n8-31: \"Payload\"",
        ] {
            let laid_out = layout(sample).unwrap_or_else(|| panic!("layout failed: {sample}"));
            assert!(laid_out.width > 0.0 && laid_out.height > 0.0);
            assert!(!laid_out.items.is_empty());
            let svg = render_svg(sample, DEFAULT_WIDTH, Theme::Light)
                .unwrap_or_else(|| panic!("svg failed: {sample}"));
            assert!(svg.contains("<svg"));
        }
    }

    #[test]
    fn rejects_empty_oversized_and_unsupported() {
        assert!(layout("").is_none());
        assert!(layout(&"A\n".repeat(40_000)).is_none());
        assert!(layout("zenuml\nA->B.call()").is_none());
    }
}
