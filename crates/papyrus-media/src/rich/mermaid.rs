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
    if !parsed.body.contains("$$")
        && matches!(effective_theme, "default" | "dark")
        && let Some(svg) = crate::diagram::render_svg(parsed.body, DEFAULT_WIDTH, native_theme)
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
    let renderer = if source.contains("$$") {
        let mut config = merman::MermaidConfig::default();
        config.set_value("htmlLabels", false.into());
        config.set_value("flowchart.curve", "linear".into());
        config.set_value("look", "classic".into());
        config.set_value("theme", theme.into());
        config.set_value("flowchart.htmlLabels", false.into());
        merman::Renderer::builder()
            .with_site_config(config)
            .with_output_profile(merman::svg::SvgOutputProfile::NativeCompact)
            .build()
            .ok()?
    } else {
        merman::Renderer::new()
    };
    let rendered = renderer.render_svg(&source).ok()?;
    Some(rendered.svg().to_owned())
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
        let mut lines = source.splitn(5, '\n').skip(1);
        if lines.next()?.trim_end() != "config:" {
            return None;
        }
        let theme = lines.next()?.strip_prefix("  theme:")?.trim();
        if lines.next()?.trim_end() != "---" {
            return None;
        }
        (Some(theme), lines.next()?)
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
