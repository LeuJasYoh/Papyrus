//! Static rich content shared by live preview and the built-in exporters.
//! Only pixels leave this module. Generated SVG never reaches an HTML sink.
use image::RgbaImage;
use ratex_svg::{SvgColorSyntax, SvgOptions, render_to_svg_with_color_syntax};
use ratex_types::{Color, MathStyle};

mod mermaid;

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
pub enum Kind {
    Inline,
    Display,
    Mermaid,
}

pub fn fenced(info: &str, dialect: &papyrus_config::DialectOptions) -> Option<Kind> {
    match info.split_whitespace().next()? {
        "math" if dialect.enable_gitlab_math => Some(Kind::Display),
        "mermaid" if dialect.enable_diagram => Some(Kind::Mermaid),
        _ => None,
    }
}

fn math_svg(source: &str, display: bool, rgb: [u8; 3]) -> Option<String> {
    if source.len() > 8192 || source.matches('{').count() > 256 {
        return None;
    }
    let nodes = ratex_parser::parse(source).ok()?;
    let [r, g, b] = rgb.map(|v| f32::from(v) / 255.);
    let options = ratex_layout::LayoutOptions {
        style: if display {
            MathStyle::Display
        } else {
            MathStyle::Text
        },
        color: Color { r, g, b, a: 1. },
        ..Default::default()
    };
    let root = ratex_layout::layout(&nodes, &options);
    ratex_layout::validate_layout(&root).ok()?;
    let list = ratex_layout::to_display_list(&root);
    if list.items.is_empty() || list.items.len() > 4096 {
        return None;
    }
    let opts = SvgOptions {
        embed_glyphs: true,
        font_size: 48.,
        padding: 3.,
        ..Default::default()
    };
    Some(render_to_svg_with_color_syntax(
        &list,
        &opts,
        SvgColorSyntax::Rgb,
    ))
}

/// Preview follows the paper colour unless the author selected a theme.
pub fn diagram_preview(source: &str, dark: bool) -> Option<RgbaImage> {
    let source = source.trim().trim_start_matches('\u{feff}').trim_start();
    if source.is_empty() || source.len() > 65536 {
        return None;
    }
    let svg = mermaid::svg(source, dark)?;
    crate::vector::generated_pixels(&svg, 2.)
}

/// RGBA at 48 pixels per em for math or twice natural size for diagrams.
pub fn render(kind: Kind, source: &str, ink: [u8; 3]) -> Option<RgbaImage> {
    let source = source.trim();
    if source.is_empty() || source.len() > 65536 {
        return None;
    }
    let svg = match kind {
        Kind::Mermaid => return diagram_preview(source, false),
        _ => math_svg(source, kind == Kind::Display, ink)?,
    };
    // RaTeX emits SVG width and height in points. Undo usvg's conversion
    // from 72 pt/in to 96 px/in so the exporters really get 48 px/em.
    let density = 72. / 96.;
    crate::vector::generated_pixels(&svg, density)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extended_grammar_produces_real_pixels() {
        for src in [
            "flowchart RL\nA --> B",
            "flowchart BT\nsubgraph S\n A --> B\nend",
            "stateDiagram-v2\n[*] --> Ready\nReady --> [*]",
            "sequenceDiagram\nloop retry\nA->>B: ping\nend",
            "sequenceDiagram\nalt valid\nA->>B: ok\nelse bad\nB->>A: retry\nend",
        ] {
            let img = render(Kind::Mermaid, src, [0; 3]).unwrap_or_else(|| panic!("{src}"));
            assert!(img.pixels().any(|p| p[3] > 0), "{src}");
        }
    }
    #[test]
    fn layout_respects_math_semantics() {
        let math = |s| render(Kind::Display, s, [0; 3]).unwrap();
        assert!(
            math(r"\textcolor{red}{x}")
                .pixels()
                .any(|p| p[0] > 180 && p[1] < 60 && p[3] > 128)
        );
        for (a, b) in [
            (r"\sum\limits_{i=1}^n", r"\sum\nolimits_{i=1}^n"),
            (r"\mathbf{x}", r"\mathrm{x}"),
            (
                r"\begin{array}{lr}a&b\\aaa&bbb\end{array}",
                r"\begin{array}{rl}a&b\\aaa&bbb\end{array}",
            ),
        ] {
            assert!(math(a) != math(b), "{a}");
        }
    }
}
