//! Dual-track static Mermaid SVG renderer:
//! - Standard 22 diagram types use our native [`papyrus_diagram`] engine first.
//! - Diagrams embedding `$$` math (and diagram types unsupported by `papyrus-diagram`,
//!   such as `zenuml`) route cleanly to `merman`.

use crate::diagram::{DEFAULT_WIDTH, Theme};

pub(super) fn svg(source: &str, dark: bool) -> Option<String> {
    if source.lines().count() > 1024
        || source.matches("->").count() > 512
        || (source.contains("$$")
            && (source.matches("$$").count() > 128 || source.matches('{').count() > 256))
    {
        return None;
    }
    let parsed = parse_static_source(source)?;
    let effective_theme = match parsed.theme {
        Some(theme) => theme,
        None if dark => "dark",
        None => "default",
    };

    // Track 1: Diagrams without embedded LaTeX math and using standard light/dark
    // themes use our native `papyrus-diagram` engine first. Explicit Mermaid theme
    // presets (`forest`, `neutral`, `base`) route to `merman` so each preset keeps
    // its distinct official palette.
    let native_theme = if effective_theme == "dark" {
        Theme::Dark
    } else {
        Theme::Light
    };
    // The native parser reads the title and maintains source offsets. Never
    // forward the user's frontmatter to the fallback renderer.
    let native_source = if source.starts_with("---") {
        source
    } else {
        parsed.body
    };
    if !parsed.body.contains("$$")
        && matches!(effective_theme, "default" | "dark")
        && let Some(svg) = crate::diagram::render_svg(native_source, DEFAULT_WIDTH, native_theme)
    {
        return Some(svg);
    }

    // Track 2: Math-in-Mermaid (`$$...$$`), explicit Mermaid palette presets
    // (`forest`/`neutral`/`base`), and unsupported diagram types (e.g. `zenuml`)
    // try `merman` first; if `merman` cannot render math on a diagram family
    // (such as `stateDiagram-v2`, `classDiagram`, `mindmap`, or chemical arrows),
    // fall back to `papyrus-diagram` with native RaTeX SVG embedding.
    if let Some(svg) =
        render_with_merman(parsed.body, effective_theme, parsed.theme.is_some() || dark)
    {
        return Some(svg);
    }
    if parsed.body.contains("$$") {
        return crate::diagram::render_svg_with_math(parsed.body, DEFAULT_WIDTH, native_theme);
    }
    None
}

fn render_with_merman(body: &str, theme: &str, include_header: bool) -> Option<String> {
    let source = if include_header {
        format!("---\nconfig:\n  theme: {theme}\n---\n{body}")
    } else {
        body.to_owned()
    };
    // Auto can route math to HTML labels, which resvg cannot draw.
    let renderer = if source.contains("$$") || matches!(theme, "default" | "dark") {
        let mut config = merman::MermaidConfig::default();
        config.set_value("htmlLabels", false.into());
        config.set_value("flowchart.curve", "linear".into());
        config.set_value("look", "classic".into());
        config.set_value("theme", theme.into());
        config.set_value("flowchart.htmlLabels", false.into());
        if matches!(theme, "default" | "dark") {
            let palette = papyrus_diagram::DiagramTheme::new(if theme == "dark" {
                Theme::Dark
            } else {
                Theme::Light
            });
            for (name, color) in [
                ("background", palette.canvas_bg),
                ("primaryColor", palette.card_fill),
                ("mainBkg", palette.card_fill),
                ("nodeBkg", palette.card_fill),
                ("primaryBorderColor", palette.card_stroke),
                ("nodeBorder", palette.card_stroke),
                ("primaryTextColor", palette.text),
                ("textColor", palette.text),
                ("nodeTextColor", palette.text),
                ("lineColor", palette.edge),
                ("defaultLinkColor", palette.edge),
                ("edgeLabelBackground", palette.edge_label_bg),
                ("clusterBkg", palette.container_fill),
                ("clusterBorder", palette.container_stroke),
                ("actorBkg", palette.card_fill),
                ("actorBorder", palette.card_stroke),
                ("actorTextColor", palette.text),
                ("signalColor", palette.edge),
                ("signalTextColor", palette.text),
                ("noteBkgColor", palette.note_fill),
                ("noteTextColor", palette.note_text),
                ("noteBorderColor", palette.note_stroke),
            ] {
                config.set_value(&format!("themeVariables.{name}"), color.svg().into());
            }
        }
        merman::Renderer::builder()
            .with_site_config(config)
            .with_output_profile(merman::svg::SvgOutputProfile::NativeCompact)
            .build()
            .ok()?
    } else {
        merman::Renderer::new()
    };
    let rendered = renderer.render_svg(&source).ok()?;
    let svg = rendered.svg();
    if matches!(theme, "default" | "dark") {
        let palette = papyrus_diagram::DiagramTheme::new(if theme == "dark" {
            Theme::Dark
        } else {
            Theme::Light
        });
        return Some(apply_papyrus_merman_frame(svg, palette));
    }
    Some(svg.to_owned())
}

/// Harmonize default/dark `merman` SVG output with Papyrus's native diagram canvas:
/// - Expand the viewBox with comfortable paper margins and draw the rounded canvas frame.
/// - Round sharp flowchart node rectangles (`basic label-container`) so math flowcharts
///   match native rounded cards instead of hard square boxes on transparent backgrounds.
fn apply_papyrus_merman_frame(svg: &str, palette: papyrus_diagram::DiagramTheme) -> String {
    let rounded = round_merman_node_rects(svg, &palette.card_fill.svg());
    let Some(open_end) = rounded.find('>') else {
        return rounded;
    };
    let open_tag = &rounded[..=open_end];
    let Some((vx, vy, vw, vh)) = extract_svg_viewbox(open_tag) else {
        return rounded;
    };
    if !(vw.is_finite() && vh.is_finite() && vw > 0.0 && vh > 0.0) {
        return rounded;
    }

    let pad = 18.0;
    let nx = vx - pad;
    let ny = vy - pad;
    let nw = vw + pad * 2.0;
    let nh = vh + pad * 2.0;

    let mut updated_open = replace_attr(
        open_tag,
        "viewBox",
        &format!("{nx:.3} {ny:.3} {nw:.3} {nh:.3}"),
    );
    updated_open = replace_or_insert_attr(&updated_open, "width", &format!("{nw:.3}"));
    updated_open = replace_or_insert_attr(&updated_open, "height", &format!("{nh:.3}"));

    let r_outer = papyrus_diagram::theme::CANVAS_RADIUS
        .min(nw / 2.0)
        .min(nh / 2.0);
    let inset = papyrus_diagram::theme::CANVAS_BORDER_WIDTH;
    let r_inner = (r_outer - inset).max(0.0);
    let frame = format!(
        "<rect x=\"{nx:.3}\" y=\"{ny:.3}\" width=\"{nw:.3}\" height=\"{nh:.3}\" rx=\"{r_outer:.3}\" fill=\"{}\"/>\
         <rect x=\"{:.3}\" y=\"{:.3}\" width=\"{:.3}\" height=\"{:.3}\" rx=\"{r_inner:.3}\" fill=\"{}\"/>",
        palette.canvas_border.svg(),
        nx + inset,
        ny + inset,
        (nw - inset * 2.0).max(0.0),
        (nh - inset * 2.0).max(0.0),
        palette.canvas_bg.svg(),
    );

    let rest = &rounded[open_end + 1..];
    // Keep `<style>` / `<defs>` ahead of the background frame if present.
    let insert_at = find_frame_insert_offset(rest);
    let mut out = String::with_capacity(rounded.len() + frame.len() + 64);
    out.push_str(&updated_open);
    out.push_str(&rest[..insert_at]);
    out.push_str(&frame);
    out.push_str(&rest[insert_at..]);
    out
}

fn find_frame_insert_offset(body: &str) -> usize {
    let mut pos = 0usize;
    loop {
        let trimmed = body[pos..].trim_start();
        let ws = body[pos..].len() - trimmed.len();
        if trimmed.starts_with("<style")
            && let Some(end) = trimmed.find("</style>")
        {
            pos += ws + end + "</style>".len();
            continue;
        }
        if trimmed.starts_with("<defs") {
            if let Some(end) = trimmed.find("</defs>") {
                pos += ws + end + "</defs>".len();
                continue;
            }
            if let Some(end) = trimmed.find("/>") {
                pos += ws + end + 2;
                continue;
            }
        }
        break;
    }
    pos
}

fn extract_svg_viewbox(open_tag: &str) -> Option<(f64, f64, f64, f64)> {
    let marker = "viewBox=\"";
    let start = open_tag.find(marker)? + marker.len();
    let end = open_tag[start..].find('"')? + start;
    let nums: Vec<f64> = open_tag[start..end]
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<f64>().ok())
        .collect::<Option<Vec<_>>>()?;
    if nums.len() != 4 {
        return None;
    }
    Some((nums[0], nums[1], nums[2], nums[3]))
}

fn replace_attr(tag: &str, name: &str, value: &str) -> String {
    let pattern = format!("{name}=\"");
    if let Some(pos) = tag.find(&pattern) {
        let val_start = pos + pattern.len();
        if let Some(rel_end) = tag[val_start..].find('"') {
            let val_end = val_start + rel_end;
            let mut out = String::with_capacity(tag.len() + value.len());
            out.push_str(&tag[..val_start]);
            out.push_str(value);
            out.push_str(&tag[val_end..]);
            return out;
        }
    }
    tag.to_owned()
}

fn replace_or_insert_attr(tag: &str, name: &str, value: &str) -> String {
    let pattern = format!(" {name}=\"");
    if tag.contains(&pattern) {
        return replace_attr(tag, name, value);
    }
    if let Some(end) = tag.rfind('>') {
        let mut out = String::with_capacity(tag.len() + name.len() + value.len() + 4);
        out.push_str(&tag[..end]);
        out.push_str(&format!(" {name}=\"{value}\""));
        out.push('>');
        return out;
    }
    tag.to_owned()
}

fn round_merman_node_rects(svg: &str, card_fill_hex: &str) -> String {
    let mut out = String::with_capacity(svg.len() + 128);
    let mut rest = svg;
    let fill_lower = format!("fill=\"{}\"", card_fill_hex.to_ascii_lowercase());
    let fill_upper = format!("fill=\"{}\"", card_fill_hex.to_ascii_uppercase());
    while let Some(pos) = rest.find("<rect ") {
        let before = &rest[..pos];
        out.push_str(before);
        let after = &rest[pos..];
        let Some(end) = after.find('>') else {
            out.push_str(after);
            return out;
        };
        let tag = &after[..=end];
        let in_node_group = before.trim_end().ends_with("<g data-scene-role=\"node\">");
        let is_node_rect = tag.contains("label-container")
            || (tag.contains("stroke=")
                && (in_node_group || tag.contains(&fill_lower) || tag.contains(&fill_upper)));
        if is_node_rect && !tag.contains(" rx=") && !tag.contains(" rx=\"") {
            let insert_at = if tag.ends_with("/>") {
                tag.len() - 2
            } else {
                tag.len() - 1
            };
            out.push_str(&tag[..insert_at]);
            out.push_str(" rx=\"8\" ry=\"8\"");
            out.push_str(&tag[insert_at..]);
        } else {
            out.push_str(tag);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

struct ParsedSource<'a> {
    theme: Option<&'a str>,
    body: &'a str,
}

// Validate and strip the optional theme header from a finite whitelist.
// Never forward raw YAML, CSS, security options, callbacks or extra init directives.
fn parse_static_source(source: &str) -> Option<ParsedSource<'_>> {
    let source = source.trim_start_matches('\u{feff}').trim_start();
    let first = source.lines().next()?.trim_end();
    let (theme, body) = if first == "---" {
        let mut rest = source.split_once('\n')?.1;
        let mut title = false;
        let mut theme = None;
        loop {
            let (line, tail) = rest.split_once('\n')?;
            rest = tail;
            match line.trim_end() {
                "---" if title || theme.is_some() => break,
                "config:" if theme.is_none() => {
                    let (setting, tail) = rest.split_once('\n')?;
                    theme = Some(setting.strip_prefix("  theme:")?.trim());
                    rest = tail;
                }
                line if !title
                    && line
                        .strip_prefix("title:")
                        .is_some_and(|s| !s.trim().is_empty()) =>
                {
                    title = true;
                }
                _ => return None,
            }
        }
        (theme, rest)
    } else if first.starts_with("%%{") {
        let config = first.strip_prefix("%%{init:")?.strip_suffix("}%%")?.trim();
        let pair = config.strip_prefix('{')?.strip_suffix('}')?.trim();
        let (key, value) = pair.split_once(':')?;
        if !matches!(key.trim(), "\"theme\"" | "'theme'") {
            return None;
        }
        (Some(value.trim()), source.split_once('\n')?.1)
    } else {
        if source.starts_with("---") || source.contains("%%{") {
            return None;
        }
        return Some(ParsedSource {
            theme: None,
            body: source,
        });
    };

    let theme = theme.map(|raw| {
        raw.strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
            .unwrap_or(raw)
    });
    if let Some(t) = theme
        && !matches!(t, "default" | "dark" | "forest" | "neutral" | "base")
    {
        return None;
    }
    if body.trim().is_empty() || body.trim_start().starts_with("---") || body.contains("%%{") {
        return None;
    }
    Some(ParsedSource { theme, body })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merman_math_flowchart_uses_papyrus_frame_and_rounded_nodes() {
        let out = svg("flowchart LR\nA[\"$$x^2$$\"] --> B", false).expect("svg");
        let palette = papyrus_diagram::DiagramTheme::new(Theme::Light);
        let lower = out.to_ascii_lowercase();
        assert!(
            lower.contains(&palette.canvas_bg.svg().to_ascii_lowercase()),
            "missing canvas_bg"
        );
        assert!(
            lower.contains(&palette.canvas_border.svg().to_ascii_lowercase()),
            "missing canvas_border"
        );
        assert!(
            out.contains("rx=\"8\"") || out.contains("rx=\"6\""),
            "expected rounded node rect in merman SVG: {}",
            &out[..out.len().min(1200)]
        );
    }

    #[test]
    fn merman_sequence_actor_matches_native_participant_palette() {
        let out = svg(
            "sequenceDiagram\nparticipant A as 用户\nA->>B: $$E=mc^2$$",
            false,
        )
        .expect("svg");
        let palette = papyrus_diagram::DiagramTheme::new(Theme::Light);
        let lower = out.to_ascii_lowercase();
        assert!(
            lower.contains(&palette.card_fill.svg().to_ascii_lowercase()),
            "expected participant card_fill in merman sequence SVG"
        );
        assert!(
            !lower.contains(&palette.actor_fill.svg().to_ascii_lowercase()),
            "plain participant must not use actor_fill turquoise"
        );
    }
}
