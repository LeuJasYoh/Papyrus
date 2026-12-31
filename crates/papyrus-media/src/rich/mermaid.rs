//! Dual-track static Mermaid SVG renderer:
//! - Standard 22 diagram types use our native [`papyrus_diagram`] engine first,
//!   consuming the unified [`RenderStyle`] palette and font role.
//! - Diagrams embedding `$$` math, explicit Mermaid theme presets (including
//!   explicit `default`), and unsupported diagram types (such as `zenuml`) route
//!   cleanly to `merman` with explicit precedence and diagnostics.

use crate::diagram::{DEFAULT_WIDTH, DiagramTheme};
use crate::render_style::{DiagramDiagnostic, DiagramPipeline, DiagramRenderOutput, RenderStyle};
use std::sync::atomic::{AtomicUsize, Ordering};

static MERMAN_MEASURE_CALLS: AtomicUsize = AtomicUsize::new(0);

/// Number of host OpenType line-measurement calls performed by Merman layouts.
pub(crate) fn merman_measure_calls() -> usize {
    MERMAN_MEASURE_CALLS.load(Ordering::Relaxed)
}

/// Host text measurer bridging Merman layout to Papyrus's cached OpenType
/// `SystemFonts` role so measurement matches SVG/bitmap font selection.
struct PapyrusLineMeasurer {
    font: crate::render_style::DiagramFontSpec,
}

impl merman::svg::LineTextMeasurer for PapyrusLineMeasurer {
    fn measure_line(
        &self,
        text: &str,
        style: &merman::svg::TextStyle,
    ) -> Option<merman::svg::LineTextMetrics> {
        MERMAN_MEASURE_CALLS.fetch_add(1, Ordering::Relaxed);
        let size = style.font_size;
        if !(size.is_finite() && size > 0.0) {
            return None;
        }
        let weight = style
            .font_weight
            .as_deref()
            .and_then(|w| match w.trim() {
                "bold" | "bolder" => Some(700u16),
                "normal" | "lighter" => Some(self.font.weight.max(400)),
                other => other.parse::<u16>().ok(),
            })
            .unwrap_or(self.font.weight.max(400));
        let measured = crate::diagram::measure_line_with_spec(&self.font, text, size, weight);
        if !(measured.width.is_finite()
            && measured.width >= 0.0
            && measured.ascent.is_finite()
            && measured.ascent >= 0.0
            && measured.descent.is_finite()
            && measured.descent >= 0.0)
        {
            return None;
        }
        let line_height = (size * f64::from(self.font.line_height.max(1.1)))
            .max(measured.ascent + measured.descent);
        Some(
            merman::svg::LineTextMetrics::new(measured.width, measured.ascent, measured.descent)
                .with_line_height(line_height),
        )
    }
}

#[cfg(test)]
pub(super) fn svg(source: &str, dark: bool) -> Option<String> {
    let style = RenderStyle::fallback(dark);
    render_with_style(source, &style).map(|out| out.svg)
}

pub(super) fn render_with_style(source: &str, style: &RenderStyle) -> Option<DiagramRenderOutput> {
    if source.lines().count() > 1024
        || source.matches("->").count() > 512
        || (source.contains("$$")
            && (source.matches("$$").count() > 128 || exceeds_brace_nesting(source, 128)))
    {
        return None;
    }
    let parsed = parse_static_source(source)?;
    let explicit_theme = parsed.theme.map(str::to_owned);
    let mut diagnostics = collect_author_style_diagnostics(parsed.body, style);

    // The native parser reads the title and maintains source offsets. Never
    // forward the user's frontmatter to the fallback renderer.
    let trimmed_source = source.trim_start_matches('\u{feff}').trim_start();
    let native_source = if trimmed_source.starts_with("---") {
        trimmed_source
    } else {
        parsed.body
    };
    let is_zenuml = is_zenuml_body(parsed.body);

    // Strict priority:
    //   1. Author explicit node `style` / `classDef`
    //   2. Explicit diagram theme header (distinguishing `None`, explicit `default`, `dark`, `forest`, etc.)
    //   3. Current document `RenderStyle` (when `parsed.theme.is_none()`)
    //   4. Engine fallback
    if parsed.theme.is_none()
        && !parsed.body.contains("$$")
        && !is_zenuml
        && let Some(svg) = crate::diagram::render_svg_auto_with_style(native_source, style)
    {
        return Some(DiagramRenderOutput {
            svg,
            pipeline: DiagramPipeline::Native,
            explicit_theme,
            diagnostics,
        });
    }

    // Explicit `theme: dark` preserves a dark Papyrus native palette (with frontmatter
    // `title:` support) instead of adopting a light document theme or losing titles in Merman.
    if parsed.theme == Some("dark") && !parsed.body.contains("$$") && !is_zenuml {
        let explicit_dark = RenderStyle::fallback(true);
        diagnostics.push(DiagramDiagnostic {
            code: "explicit_theme_preserved",
            message: if !style.dark {
                "图表显式声明主题 'dark'，与当前浅色纸面冲突；已保留深色主题配色".to_owned()
            } else {
                "图表显式声明主题 'dark'，已按作者指定保留深色主题配色".to_owned()
            },
        });
        if let Some(svg) = crate::diagram::render_svg_auto_with_style(native_source, &explicit_dark)
        {
            return Some(DiagramRenderOutput {
                svg,
                pipeline: DiagramPipeline::Native,
                explicit_theme,
                diagnostics,
            });
        }
    }

    let palette = DiagramTheme::from_palette(style.palette);
    let merman_theme = parsed
        .theme
        .unwrap_or(if style.dark { "dark" } else { "default" });
    let follow_document = parsed.theme.is_none() && !is_zenuml;

    if is_zenuml {
        diagnostics.push(DiagramDiagnostic {
            code: "merman_fixed_palette",
            message: "ZenUML 渲染器使用固定单色色板；深色纸面上已自动提供独立浅色底衬".to_owned(),
        });
    } else if let Some(preset) = parsed.theme {
        let preset_is_dark = preset == "dark";
        let conflict = preset_is_dark != style.dark;
        diagnostics.push(DiagramDiagnostic {
            code: "explicit_theme_preserved",
            message: if conflict {
                format!(
                    "图表显式声明主题 '{preset}'，与当前{}色纸面冲突；已保留原主题并提供独立底衬",
                    if style.dark { "深" } else { "浅" }
                )
            } else {
                format!("图表显式声明主题 '{preset}'，已按作者指定保留原主题配色")
            },
        });
    }

    // Track 2: Math-in-Mermaid (`$$...$$`), explicit Mermaid presets (including
    // explicit `default`), and unsupported types (e.g. `zenuml`) go through `merman`.
    if let Some(svg) = render_with_merman(
        parsed.body,
        merman_theme,
        parsed.theme.is_some() || style.dark,
        parsed.title,
        follow_document,
        is_zenuml,
        style,
        palette,
    ) {
        return Some(DiagramRenderOutput {
            svg,
            pipeline: DiagramPipeline::Merman,
            explicit_theme,
            diagnostics,
        });
    }

    if parsed.body.contains("$$")
        && let Some(svg) =
            crate::diagram::render_svg_with_math_and_style(native_source, DEFAULT_WIDTH, style)
    {
        return Some(DiagramRenderOutput {
            svg,
            pipeline: DiagramPipeline::NativeMathFallback,
            explicit_theme,
            diagnostics,
        });
    }
    None
}

fn is_zenuml_body(body: &str) -> bool {
    body.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("%%"))
        .and_then(|line| line.split_whitespace().next())
        .is_some_and(|word| word.eq_ignore_ascii_case("zenuml"))
}

fn collect_author_style_diagnostics(body: &str, style: &RenderStyle) -> Vec<DiagramDiagnostic> {
    let mut diagnostics = Vec::new();
    let default_fill = style.palette.diagram_fill;
    for line in body.lines() {
        let trimmed = line.trim();
        let props = if let Some(rest) = trimmed.strip_prefix("style ") {
            rest.split_once(char::is_whitespace).map(|(_, p)| p)
        } else if let Some(rest) = trimmed.strip_prefix("classDef ") {
            rest.split_once(char::is_whitespace).map(|(_, p)| p)
        } else {
            None
        };
        let Some(props) = props else { continue };
        let mut fill = None;
        let mut color = None;
        for part in props.split(',') {
            let Some((k, v)) = part.split_once(':') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            match key {
                "fill" => fill = papyrus_diagram::Color::parse_css(val),
                "color" => color = papyrus_diagram::Color::parse_css(val),
                _ => {}
            }
        }
        if let Some(fg) = color {
            let bg = fill.unwrap_or(default_fill);
            let ratio = fg.contrast_ratio(bg);
            if bg.a >= 0.15 && fg.a >= 0.15 && ratio < 4.5 {
                diagnostics.push(DiagramDiagnostic {
                    code: "author_color_low_contrast",
                    message: format!(
                        "作者显式图表文字色 {} 在背景 {} 上的对比度为 {ratio:.2}:1（低于 4.5:1），已保留作者指定颜色",
                        fg.svg(),
                        bg.svg()
                    ),
                });
            }
        } else if let Some(bg) = fill
            && bg.a >= 0.15
            && style.palette.diagram_text.contrast_ratio(bg) < 4.5
        {
            diagnostics.push(DiagramDiagnostic {
                code: "author_color_low_contrast",
                message: format!(
                    "作者显式节点填充色 {} 与当前主题默认文字色对比度低于 4.5:1，将按节点底色选择可读前景",
                    bg.svg()
                ),
            });
        }
    }
    diagnostics
}

#[allow(clippy::too_many_arguments)]
fn render_with_merman(
    body: &str,
    theme: &str,
    include_header: bool,
    title: Option<&str>,
    follow_document: bool,
    is_zenuml: bool,
    style: &RenderStyle,
    palette: DiagramTheme,
) -> Option<String> {
    let source = if include_header || title.is_some() {
        let mut header = String::from("---\n");
        if let Some(t) = title {
            let safe = t.replace(['\r', '\n'], " ");
            header.push_str("title: ");
            header.push_str(&safe);
            header.push('\n');
        }
        if include_header {
            header.push_str("config:\n  theme: ");
            header.push_str(theme);
            header.push('\n');
        }
        header.push_str("---\n");
        header.push_str(body);
        header
    } else {
        body.to_owned()
    };

    // Always force pure SVG labels (`htmlLabels = false`) for `default`/`dark`/math
    // so `resvg` can rasterize them; only inject document `themeVariables` when the
    // author did NOT declare an explicit chart theme.
    let renderer = if follow_document
        || source.contains("$$")
        || matches!(theme, "default" | "dark")
    {
        let mut config = merman::MermaidConfig::default();
        config.set_value("htmlLabels", false.into());
        config.set_value("flowchart.curve", "linear".into());
        config.set_value("look", "classic".into());
        config.set_value("theme", theme.into());
        config.set_value("flowchart.htmlLabels", false.into());
        if follow_document {
            if style.dark {
                config.set_value("themeVariables.darkMode", true.into());
            }
            config.set_value(
                "themeVariables.fontFamily",
                style.font.css_font_family().into(),
            );
            config.set_value(
                "themeVariables.fontSize",
                format!("{}px", style.font.size_px.round().clamp(10.0, 48.0) as u32).into(),
            );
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
                ("pie1", palette.chart_series_color(0)),
                ("pie2", palette.chart_series_color(1)),
                ("pie3", palette.chart_series_color(2)),
                ("pie4", palette.chart_series_color(3)),
                ("pie5", palette.chart_series_color(4)),
                ("pie6", palette.chart_series_color(5)),
            ] {
                config.set_value(&format!("themeVariables.{name}"), color.svg().into());
            }
        }
        let environment =
            merman::SvgEnvironment::deterministic().with_line_text_measurer(PapyrusLineMeasurer {
                font: style.font.clone(),
            });
        merman::Renderer::builder()
            .with_site_config(config)
            .with_svg_environment(environment)
            .with_output_profile(merman::svg::SvgOutputProfile::NativeCompact)
            .build()
            .ok()?
    } else {
        let environment =
            merman::SvgEnvironment::deterministic().with_line_text_measurer(PapyrusLineMeasurer {
                font: style.font.clone(),
            });
        merman::Renderer::builder()
            .with_svg_environment(environment)
            .build()
            .ok()?
    };
    let rendered = renderer.render_svg(&source).ok()?;
    let svg = rendered.svg();

    if follow_document {
        return Some(apply_papyrus_merman_frame(svg, palette, false));
    }
    // For ZenUML (fixed monochrome palette) or explicit light presets on dark paper,
    // wrap in an independent light paper card so dark strokes/labels remain legible
    // WITHOUT rewriting the author's explicit diagram colors.
    let preset_is_light = theme != "dark";
    if (is_zenuml || preset_is_light) && style.dark {
        let light_frame = DiagramTheme::new(papyrus_diagram::Theme::Light);
        return Some(apply_papyrus_merman_frame(svg, light_frame, true));
    }
    Some(svg.to_owned())
}

/// Harmonize `merman` SVG output with an outer rounded canvas frame.
/// When `frame_only` is true (explicit chart theme or fixed-palette ZenUML),
/// inner SVG colors are NEVER modified.
fn apply_papyrus_merman_frame(
    svg: &str,
    palette: papyrus_diagram::DiagramTheme,
    frame_only: bool,
) -> String {
    let rounded = if frame_only {
        svg.to_owned()
    } else {
        round_merman_node_rects(svg, &palette.card_fill.svg())
    };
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
            out.push_str(" rx=\"7\" ry=\"7\"");
            out.push_str(&tag[insert_at..]);
        } else {
            out.push_str(tag);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn exceeds_brace_nesting(source: &str, max_depth: usize) -> bool {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i += 2;
                continue;
            }
            b'{' => {
                depth += 1;
                if depth > max_depth {
                    return true;
                }
            }
            b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    false
}

struct ParsedSource<'a> {
    theme: Option<&'a str>,
    title: Option<&'a str>,
    body: &'a str,
}

// Validate and strip the optional theme header from a finite whitelist.
// Never forward raw YAML, CSS, security options, callbacks or extra init directives.
fn parse_static_source(source: &str) -> Option<ParsedSource<'_>> {
    let source = source.trim_start_matches('\u{feff}').trim_start();
    let first = source.lines().next()?.trim_end();
    let (theme, title, body) = if first == "---" {
        let mut rest = source.split_once('\n')?.1;
        let mut title: Option<&str> = None;
        let mut theme: Option<&str> = None;
        let mut saw_key = false;
        let mut in_config = false;
        loop {
            let (line, tail) = rest.split_once('\n')?;
            rest = tail;
            let trimmed_end = line.trim_end();
            let trimmed = trimmed_end.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if trimmed_end == "---" {
                if !saw_key {
                    return None;
                }
                break;
            }
            let indented = line.starts_with([' ', '\t']);
            if indented {
                if !in_config {
                    return None;
                }
                if let Some(setting) = trimmed.strip_prefix("theme:")
                    && theme.is_none()
                {
                    theme = Some(setting.trim());
                    saw_key = true;
                } else {
                    let val = trimmed.strip_prefix("displayMode:")?.trim();
                    if !matches!(val, "compact" | "default" | "\"compact\"" | "'compact'") {
                        return None;
                    }
                    saw_key = true;
                }
                continue;
            }
            in_config = false;
            match trimmed_end {
                "config:" if theme.is_none() => {
                    in_config = true;
                }
                line if title.is_none()
                    && line
                        .strip_prefix("title:")
                        .is_some_and(|s| !s.trim().is_empty()) =>
                {
                    title = line.strip_prefix("title:").map(str::trim);
                    saw_key = true;
                }
                line if line.starts_with("displayMode:") => {
                    let val = line.strip_prefix("displayMode:").unwrap_or("").trim();
                    if !matches!(val, "compact" | "default" | "\"compact\"" | "'compact'") {
                        return None;
                    }
                    saw_key = true;
                }
                _ => return None,
            }
        }
        (theme, title, rest)
    } else if first.starts_with("%%{") {
        let end_dir = source.find("}%%")?;
        let directive = source[..end_dir + 3].trim();
        let after = source[end_dir + 3..].trim_start_matches([' ', '\t', '\r']);
        let body = after.strip_prefix('\n')?;
        let inner = directive.strip_prefix("%%{")?.strip_suffix("}%%")?.trim();
        let config = inner.strip_prefix("init:")?.trim();
        let pair = config.strip_prefix('{')?.strip_suffix('}')?.trim();
        let (key, value) = pair.split_once(':')?;
        if !matches!(key.trim(), "\"theme\"" | "'theme'") {
            return None;
        }
        (Some(value.trim()), None, body)
    } else {
        if source.starts_with("---") || source.contains("%%{") {
            return None;
        }
        return Some(ParsedSource {
            theme: None,
            title: None,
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
    Some(ParsedSource { theme, title, body })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagram::Theme;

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
            out.contains("rx=\"7\"") || out.contains("rx=\"6\""),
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
