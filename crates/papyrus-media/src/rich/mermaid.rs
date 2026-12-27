use std::borrow::Cow;

pub(super) fn svg(source: &str, dark: bool) -> Option<String> {
    if source.lines().count() > 1024
        || source.matches("->").count() > 512
        || (source.contains("$$")
            && (source.matches("$$").count() > 128 || source.matches('{').count() > 256))
    {
        return None;
    }
    let source = static_source(source)?;
    let source = if dark && !source.starts_with("---") {
        Cow::Owned(format!("---\nconfig:\n  theme: dark\n---\n{source}"))
    } else {
        source
    };
    // Auto can route math to HTML labels, which resvg cannot draw.
    let renderer = if source.contains("$$") {
        let mut config = merman::MermaidConfig::default();
        config.set_value("htmlLabels", false.into());
        config.set_value("flowchart.curve", "linear".into());
        config.set_value("look", "classic".into());
        config.set_value("theme", "default".into());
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

// Rebuild the header from a finite set of values. Never forward raw YAML,
// CSS, security options, callbacks or an additional initialization directive.
fn static_source(source: &str) -> Option<Cow<'_, str>> {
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
        (theme, lines.next()?)
    } else if first.starts_with("%%{") {
        let config = first.strip_prefix("%%{init:")?.strip_suffix("}%%")?.trim();
        let pair = config.strip_prefix('{')?.strip_suffix('}')?.trim();
        let (key, value) = pair.split_once(':')?;
        if !matches!(key.trim(), "\"theme\"" | "'theme'") {
            return None;
        }
        (value.trim(), source.split_once('\n')?.1)
    } else {
        return (!source.starts_with("---") && !source.contains("%%{")).then_some(source.into());
    };
    let theme = theme
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| theme.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(theme);
    if !matches!(theme, "default" | "dark" | "forest" | "neutral" | "base") {
        return None;
    }
    if body.trim().is_empty() || body.trim_start().starts_with("---") || body.contains("%%{") {
        return None;
    }
    Some(format!("---\nconfig:\n  theme: {theme}\n---\n{body}").into())
}
