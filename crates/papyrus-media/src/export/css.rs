// Copyright (c) 2026 LeuJasYoh and Papyrus contributors
// SPDX-License-Identifier: MIT

//! Dynamic CSS stylesheet generator for styled HTML exports (M5b).
//!
//! Consumes a frozen [`ExportContext`] and validated [`CssFontFace`] list to
//! emit self-contained, offline-safe CSS with zero external network references
//! and strict sanitization against CSS breakout.

use std::collections::HashSet;
use std::fmt::Write as _;

use crate::render_snapshot::{ExportColor, ExportContext, ExportPaperPattern, ExportStyleMode};

/// Controlled `@font-face` family alias for embedded body fonts.
pub const BODY_FONT_ALIAS: &str = "Papyrus Vellum Body";
/// Controlled `@font-face` family alias for embedded monospace code fonts.
pub const CODE_FONT_ALIAS: &str = "Papyrus Vellum Code";

/// Validated font face entry ready to be emitted as an `@font-face` rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CssFontFace {
    pub family_alias: String,
    pub src_url: String,
    pub weight: u16,
    pub style: &'static str,
}

/// Build the final stylesheet for an HTML export.
///
/// - When `ctx.presentation.style` is [`ExportStyleMode::ExistingPreset`],
///   returns `legacy_css` verbatim to preserve historical preset output 100%.
/// - For [`ExportStyleMode::FollowDocument`] and [`ExportStyleMode::PrintLight`],
///   generates a complete offline stylesheet from the frozen theme snapshot and
///   provided `@font-face` entries.
pub fn build_stylesheet(ctx: &ExportContext, faces: &[CssFontFace], legacy_css: &str) -> String {
    if matches!(
        ctx.presentation.style,
        ExportStyleMode::ExistingPreset { .. }
    ) {
        return legacy_css.to_owned();
    }

    let theme = &ctx.theme;
    let mut css = String::with_capacity(8192);

    // 1. Emit @font-face rules only for validated, offline-safe entries in `faces`.
    let mut has_body_face = false;
    let mut has_code_face = false;
    for face in faces {
        let Some(alias) = sanitize_font_family(&face.family_alias) else {
            continue;
        };
        let Some(url) = sanitize_font_url(&face.src_url) else {
            continue;
        };
        if alias == BODY_FONT_ALIAS {
            has_body_face = true;
        }
        if alias == CODE_FONT_ALIAS {
            has_code_face = true;
        }
        let weight = if face.weight == 0 {
            400
        } else {
            face.weight.clamp(1, 1000)
        };
        let style = sanitize_font_style(face.style);
        let _ = writeln!(
            css,
            "@font-face {{\n  font-family: \"{alias}\";\n  src: url(\"{url}\") format(\"truetype\");\n  font-weight: {weight};\n  font-style: {style};\n  font-display: swap;\n}}"
        );
    }

    // 2. Build controlled, deduplicated font stacks.
    let body_stack = build_font_stack(
        has_body_face.then_some(BODY_FONT_ALIAS),
        &theme.body_role.families,
        &["LXGW WenKai", "Microsoft YaHei", "SimSun"],
        "serif",
    );
    let code_stack = build_font_stack(
        has_code_face.then_some(CODE_FONT_ALIAS),
        &theme.code_role.families,
        &["JetBrains Mono", "Consolas"],
        "monospace",
    );

    // 3. Clamp typography metrics to safe ranges.
    let body_size = clamp_f32(theme.body_role.size_px, 10.0, 32.0, 17.0);
    let body_lh = clamp_f32(theme.body_role.line_height, 1.1, 2.8, 1.8);
    let code_size = clamp_f32(theme.code_role.size_px, 10.0, 28.0, 15.0);
    let code_lh = clamp_f32(theme.code_role.line_height, 1.1, 2.5, 1.6);
    let column_width = clamp_f32(theme.typography.column_width_px, 480.0, 1400.0, 760.0);
    let para_gap = clamp_f32(theme.typography.paragraph_gap_em, 0.2, 3.0, 0.85);
    let code_radius = clamp_f32(theme.typography.code_block_radius_px, 0.0, 24.0, 4.0);

    let color_scheme = if theme.is_dark { "dark" } else { "light" };
    let highlight_bg = format_rgba(theme.ink.highlight, theme.ink.highlight_opacity);
    let highlight_fg = if theme.typography.highlight_uses_body {
        theme.ink.body.to_hex()
    } else {
        theme.ink.heading.to_hex()
    };

    // 4. Emit :root design tokens.
    let _ = writeln!(
        css,
        ":root {{\n\
  color-scheme: {color_scheme};\n\
  --paper-bg: {paper_bg};\n\
  --paper-surface: {paper_surface};\n\
  --paper-code: {paper_code};\n\
  --ink-body: {ink_body};\n\
  --ink-heading: {ink_heading};\n\
  --ink-secondary: {ink_secondary};\n\
  --ink-link: {ink_link};\n\
  --ink-rule: {ink_rule};\n\
  --ink-highlight-bg: {highlight_bg};\n\
  --ink-highlight-fg: {highlight_fg};\n\
  --ink-selection: {ink_selection};\n\
  --ink-selection-fg: {ink_selection_fg};\n\
  --ink-annotation: {ink_annotation};\n\
  --ink-math: {ink_math};\n\
  --syntax-comment: {syntax_comment};\n\
  --syntax-keyword: {syntax_keyword};\n\
  --syntax-string: {syntax_string};\n\
  --font-body: {body_stack};\n\
  --font-code: {code_stack};\n\
  --body-size: {body_size_s}px;\n\
  --body-lh: {body_lh_s};\n\
  --code-size: {code_size_s}px;\n\
  --code-lh: {code_lh_s};\n\
  --column-width: {col_w_s}px;\n\
  --para-gap: {para_gap_s}em;\n\
  --code-radius: {code_radius_s}px;\n\
}}",
        paper_bg = theme.paper.background.to_hex(),
        paper_surface = theme.paper.surface.to_hex(),
        paper_code = theme.paper.code.to_hex(),
        ink_body = theme.ink.body.to_hex(),
        ink_heading = theme.ink.heading.to_hex(),
        ink_secondary = theme.ink.secondary.to_hex(),
        ink_link = theme.ink.link.to_hex(),
        ink_rule = theme.ink.rule.to_hex(),
        ink_selection = theme.ink.selection.to_hex(),
        ink_selection_fg = theme.ink.selection_text.to_hex(),
        ink_annotation = theme.ink.annotation.to_hex(),
        ink_math = theme.ink.math.to_hex(),
        syntax_comment = theme.ink.syntax_comment.to_hex(),
        syntax_keyword = theme.ink.syntax_keyword.to_hex(),
        syntax_string = theme.ink.syntax_string.to_hex(),
        body_size_s = format_num(body_size),
        body_lh_s = format_num(body_lh),
        code_size_s = format_num(code_size),
        code_lh_s = format_num(code_lh),
        col_w_s = format_num(column_width),
        para_gap_s = format_num(para_gap),
        code_radius_s = format_num(code_radius),
    );

    // 5. Base layout & typography rules.
    css.push_str(
        "* { box-sizing: border-box; }\n\
body {\n\
  margin: 0;\n\
  background-color: var(--paper-bg);\n\
  color: var(--ink-body);\n\
  font-family: var(--font-body);\n\
  font-size: var(--body-size);\n\
  line-height: var(--body-lh);\n\
  overflow-x: clip;\n\
  -webkit-font-smoothing: antialiased;\n\
}\n\
::selection {\n\
  background: var(--ink-selection);\n\
  color: var(--ink-selection-fg);\n\
}\n\
main.markdown-body {\n\
  max-width: var(--column-width);\n\
  width: 100%;\n\
  min-width: 0;\n\
  margin: 0 auto;\n\
  padding: 40px 28px 72px;\n\
  overflow-wrap: anywhere;\n\
}\n",
    );

    if let Some(frame_border) = theme.typography.page_frame_border {
        let _ = writeln!(
            css,
            "main.markdown-body {{ border: 1px solid {}; margin: 24px auto; }}",
            frame_border.to_hex()
        );
    }

    // 6. Headings (h1..h6) with theme scales, centering, and h1/h2 underline.
    css.push_str(
        "h1, h2, h3, h4, h5, h6 {\n\
  color: var(--ink-heading);\n\
  line-height: 1.35;\n\
  margin: 1.6em 0 0.7em;\n\
  font-weight: 600;\n\
}\n",
    );
    let default_scales = [2.0_f32, 1.5, 1.25, 1.12, 1.0, 0.95];
    for (idx, (&scale, &fallback)) in theme
        .typography
        .heading_scales
        .iter()
        .zip(default_scales.iter())
        .enumerate()
    {
        let level = idx + 1;
        let s = clamp_f32(scale, 0.75, 4.0, fallback);
        let _ = writeln!(css, "h{level} {{ font-size: {}em; }}", format_num(s));
    }
    if theme.typography.h1_centered {
        css.push_str("h1 { text-align: center; }\n");
    }
    if theme.typography.heading_underline_h1_h2 {
        css.push_str(
            "h1, h2 { border-bottom: 1px solid var(--ink-rule); padding-bottom: 0.3em; }\n",
        );
    }

    // 7. Prose, links, highlight mark, images, lists.
    let mark_color = if theme.typography.highlight_uses_body {
        "var(--ink-body)"
    } else {
        "var(--ink-highlight-fg)"
    };
    let _ = writeln!(
        css,
        "p {{ margin: var(--para-gap) 0; }}\n\
a {{ color: var(--ink-link); text-decoration: none; }}\n\
a:hover {{ text-decoration: underline; }}\n\
mark {{ background: var(--ink-highlight-bg); color: {mark_color}; padding: 0.08em 0.25em; border-radius: 3px; }}\n\
img {{ max-width: 100%; height: auto; }}\n\
ul, ol {{ padding-left: 2em; margin: var(--para-gap) 0; }}\n\
li {{ margin: 0.25em 0; }}\n\
li > input[type=\"checkbox\"] {{ margin-right: 0.4em; vertical-align: middle; }}"
    );

    // 8. Blockquotes & GFM alerts.
    let (alert_note, alert_tip, alert_important, alert_warning, alert_caution) = if theme.is_dark {
        ("#6cb6ff", "#57ab5a", "#b083f0", "#c69026", "#f47067")
    } else {
        ("#0969da", "#1a7f37", "#8250df", "#9a6700", "#cf222e")
    };
    let _ = writeln!(
        css,
        "blockquote {{\n\
  margin: 1.1em 0;\n\
  padding: 0.45em 1.1em;\n\
  border-left: 3px solid var(--ink-rule);\n\
  background: var(--paper-surface);\n\
  color: var(--ink-secondary);\n\
  border-radius: 0 4px 4px 0;\n\
}}\n\
blockquote > :first-child {{ margin-top: 0; }}\n\
blockquote > :last-child {{ margin-bottom: 0; }}\n\
blockquote.markdown-alert-note {{ border-left-color: {alert_note}; }}\n\
blockquote.markdown-alert-tip {{ border-left-color: {alert_tip}; }}\n\
blockquote.markdown-alert-important {{ border-left-color: {alert_important}; }}\n\
blockquote.markdown-alert-warning {{ border-left-color: {alert_warning}; }}\n\
blockquote.markdown-alert-caution {{ border-left-color: {alert_caution}; }}\n\
.markdown-alert-title {{ font-weight: 600; margin: 0.2em 0 0.3em; font-size: 0.92em; letter-spacing: 0.02em; }}\n\
blockquote.markdown-alert-note .markdown-alert-title {{ color: {alert_note}; }}\n\
blockquote.markdown-alert-tip .markdown-alert-title {{ color: {alert_tip}; }}\n\
blockquote.markdown-alert-important .markdown-alert-title {{ color: {alert_important}; }}\n\
blockquote.markdown-alert-warning .markdown-alert-title {{ color: {alert_warning}; }}\n\
blockquote.markdown-alert-caution .markdown-alert-title {{ color: {alert_caution}; }}"
    );

    // 9. Keyboard, details, code blocks, syntax highlighting.
    css.push_str(
        "kbd {\n\
  display: inline-block;\n\
  padding: 0.1em 0.45em;\n\
  font-size: 0.85em;\n\
  font-family: var(--font-code);\n\
  line-height: 1.25;\n\
  color: var(--ink-body);\n\
  background: var(--paper-surface);\n\
  border: 1px solid var(--ink-rule);\n\
  border-radius: 4px;\n\
  box-shadow: inset 0 -1px 0 var(--ink-rule);\n\
}\n\
details {\n\
  margin: 0.9em 0;\n\
  padding: 0.6em 1em;\n\
  border: 1px solid var(--ink-rule);\n\
  border-radius: 6px;\n\
  background: var(--paper-surface);\n\
}\n\
details > summary {\n\
  cursor: pointer;\n\
  font-weight: 600;\n\
  color: var(--ink-heading);\n\
}\n\
code {\n\
  font-family: var(--font-code);\n\
  font-size: var(--code-size);\n\
  background: var(--paper-code);\n\
  padding: 0.14em 0.36em;\n\
  border-radius: var(--code-radius);\n\
}\n\
pre {\n\
  background: var(--paper-code);\n\
  padding: 14px 18px;\n\
  border-radius: var(--code-radius);\n\
  overflow-x: auto;\n\
  line-height: var(--code-lh);\n\
  margin: 1.1em 0;\n\
  border: 1px solid var(--ink-rule);\n\
}\n\
pre code {\n\
  background: none;\n\
  padding: 0;\n\
  border-radius: 0;\n\
  font-size: var(--code-size);\n\
  line-height: var(--code-lh);\n\
}\n\
.hl-kw { color: var(--syntax-keyword); font-weight: 700; }\n\
.hl-ty { color: var(--ink-annotation); }\n\
.hl-str { color: var(--syntax-string); }\n\
.hl-num { color: var(--ink-link); }\n\
.hl-cmt { color: var(--syntax-comment); font-style: italic; }\n\
.hl-fn { color: var(--ink-heading); font-weight: 600; }\n\
.hl-attr { color: var(--ink-annotation); }\n\
.hl-op { color: var(--syntax-keyword); }\n\
.hl-punc { color: var(--ink-secondary); }\n\
.hl-const { color: var(--ink-link); }\n\
.hl-tag { color: var(--syntax-keyword); }\n\
.hl-var { color: var(--ink-body); }\n",
    );

    // 10. Tables: three-line academic style vs clean bordered grid.
    if theme.typography.table_three_line {
        css.push_str(
            "table {\n\
  border-collapse: collapse;\n\
  margin: 1.2em 0;\n\
  max-width: 100%;\n\
  display: block;\n\
  overflow-x: auto;\n\
  border-top: 2px solid var(--ink-heading);\n\
  border-bottom: 2px solid var(--ink-heading);\n\
}\n\
th, td {\n\
  border: none;\n\
  padding: 7px 12px;\n\
  vertical-align: middle;\n\
}\n\
thead th {\n\
  border-bottom: 1px solid var(--ink-rule);\n\
  font-weight: 600;\n\
  color: var(--ink-heading);\n\
  background: transparent;\n\
}\n",
        );
    } else {
        css.push_str(
            "table {\n\
  border-collapse: collapse;\n\
  margin: 1.2em 0;\n\
  max-width: 100%;\n\
  display: block;\n\
  overflow-x: auto;\n\
}\n\
th, td {\n\
  border: 1px solid var(--ink-rule);\n\
  padding: 6px 12px;\n\
  vertical-align: middle;\n\
}\n\
th {\n\
  background: var(--paper-surface);\n\
  color: var(--ink-heading);\n\
  font-weight: 600;\n\
}\n\
table:not(:has([rowspan])) tbody tr:nth-child(2n) td {\n\
  background: var(--paper-surface);\n\
}\n",
        );
    }

    // 11. Horizontal rules, strikethrough, footnotes, frontmatter, TOC, math & diagrams.
    css.push_str(
        "hr { border: none; border-top: 1px solid var(--ink-rule); margin: 2em 0; }\n\
del { color: var(--ink-secondary); }\n\
.footnote-definition {\n\
  font-size: 0.9em;\n\
  color: var(--ink-secondary);\n\
  margin: 0.5em 0;\n\
  padding-top: 0.4em;\n\
  border-top: 1px solid var(--ink-rule);\n\
}\n\
.footnote-definition p { display: inline; margin: 0; }\n\
.footnote-definition-label { font-weight: 600; color: var(--ink-link); margin-right: 0.4em; }\n\
.footnote-backref { margin-left: 0.35em; font-size: 0.85em; text-decoration: none; color: var(--ink-link); }\n\
sup.footnote-reference a { text-decoration: none; padding: 0 0.12em; color: var(--ink-link); }\n\
aside.papyrus-frontmatter {\n\
  display: flex;\n\
  flex-wrap: wrap;\n\
  gap: 6px 16px;\n\
  font-size: 0.86em;\n\
  color: var(--ink-secondary);\n\
  padding: 8px 12px;\n\
  margin: 0 0 1.4em;\n\
  background: var(--paper-surface);\n\
  border-left: 3px solid var(--ink-rule);\n\
  border-radius: 4px;\n\
}\n\
.papyrus-meta-item strong { color: var(--ink-heading); font-weight: 600; }\n\
.papyrus-layout {\n\
  display: flex;\n\
  align-items: flex-start;\n\
  max-width: calc(var(--column-width) + 280px);\n\
  margin: 0 auto;\n\
}\n\
aside.papyrus-toc {\n\
  width: 240px;\n\
  flex: 0 0 240px;\n\
  position: sticky;\n\
  top: 0;\n\
  max-height: 100vh;\n\
  overflow-y: auto;\n\
  padding: 28px 16px;\n\
  border-right: 1px solid var(--ink-rule);\n\
  font-size: 0.88em;\n\
  line-height: 1.5;\n\
}\n\
aside.papyrus-toc .papyrus-toc-title {\n\
  font-weight: 600;\n\
  margin-bottom: 10px;\n\
  color: var(--ink-secondary);\n\
}\n\
aside.papyrus-toc ul { list-style: none; padding-left: 0; margin: 0; }\n\
aside.papyrus-toc li { margin: 4px 0; }\n\
aside.papyrus-toc a { color: var(--ink-secondary); }\n\
aside.papyrus-toc a:hover { color: var(--ink-link); }\n\
.papyrus-math {\n\
  color: var(--ink-math);\n\
  overflow-x: auto;\n\
  max-width: 100%;\n\
}\n\
.papyrus-diagram {\n\
  margin: 1.2em 0;\n\
  overflow-x: auto;\n\
  text-align: center;\n\
}\n\
.papyrus-diagram svg, .papyrus-math svg {\n\
  max-width: 100%;\n\
  height: auto;\n\
}\n",
    );

    // 12. Paper patterns (honoring PrintLight suppression unless paper_pattern is explicitly enabled).
    let allow_pattern = !matches!(ctx.presentation.style, ExportStyleMode::PrintLight)
        || ctx.presentation.paper_pattern;
    if allow_pattern {
        match theme.paper.pattern {
            ExportPaperPattern::Plain => {}
            ExportPaperPattern::Dots => {
                let spacing = clamp_f32(theme.paper.spacing_px, 8.0, 96.0, 24.0);
                let radius = clamp_f32(theme.paper.dot_radius_px, 0.5, 4.0, 1.0);
                let dot_color = format_rgba(theme.paper.pattern_color, theme.paper.pattern_opacity);
                let _ = writeln!(
                    css,
                    "body {{\n\
  background-image: radial-gradient(circle, {dot_color} {r}px, transparent {r}px);\n\
  background-size: {s}px {s}px;\n\
}}",
                    r = format_num(radius),
                    s = format_num(spacing),
                );
            }
            ExportPaperPattern::Ruled => {
                let spacing = clamp_f32(theme.paper.spacing_px, 12.0, 96.0, 28.0);
                let rule_w = clamp_f32(theme.paper.rule_width_px, 0.5, 3.0, 0.75);
                let rule_color =
                    format_rgba(theme.paper.pattern_color, theme.paper.pattern_opacity);
                let _ = writeln!(
                    css,
                    "main.markdown-body > p {{\n\
  background-image: repeating-linear-gradient(to bottom, transparent 0, transparent calc({s}px - {w}px), {rule_color} calc({s}px - {w}px), {rule_color} {s}px);\n\
  background-size: 100% {s}px;\n\
}}\n\
main.markdown-body pre,\n\
main.markdown-body table,\n\
main.markdown-body blockquote,\n\
main.markdown-body ul,\n\
main.markdown-body ol,\n\
main.markdown-body details,\n\
main.markdown-body figure,\n\
main.markdown-body .papyrus-diagram,\n\
main.markdown-body .papyrus-math {{\n\
  background-image: none;\n\
}}",
                    s = format_num(spacing),
                    w = format_num(rule_w),
                );
            }
        }
    }

    // 13. Responsive layout & print media rules.
    css.push_str(
        "@media (max-width: 900px) {\n\
  .papyrus-layout { display: block; }\n\
  aside.papyrus-toc {\n\
    width: auto;\n\
    position: static;\n\
    max-height: none;\n\
    border-right: none;\n\
    border-bottom: 1px solid var(--ink-rule);\n\
  }\n\
}\n\
@media (max-width: 640px) {\n\
  main.markdown-body { padding: 20px 14px 48px; max-width: 100%; }\n\
  img { max-width: 100% !important; height: auto !important; }\n\
  pre { padding: 10px 12px; max-width: 100%; }\n\
  th, td { padding: 5px 8px; }\n\
}\n\
@media print {\n\
  body, main.markdown-body, main.markdown-body > p { background-image: none !important; }\n\
  aside.papyrus-toc { display: none !important; }\n\
  body { background: #ffffff; color: #000000; }\n\
  main.markdown-body { max-width: none; padding: 0; border: none; margin: 0; }\n\
  a { color: #000000; text-decoration: underline; }\n\
  pre, blockquote, table, figure, .papyrus-diagram { break-inside: avoid; }\n\
}\n",
    );

    css
}

/// Sanitize a font family name so it cannot break out of a quoted CSS string or
/// inject additional families/declarations.
fn sanitize_font_family(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|&c| {
            !c.is_control()
                && !matches!(
                    c,
                    '"' | '\'' | '(' | ')' | ';' | '\\' | '<' | '>' | '{' | '}' | ','
                )
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Sanitize a font `src: url("...")` target and reject external network or
/// active schemes (`http:`, `https:`, `//`, `ftp:`, `file:`, `javascript:`, `vbscript:`).
fn sanitize_font_url(raw: &str) -> Option<String> {
    let raw_trimmed = raw.trim();
    if let Some(payload) = raw_trimmed.strip_prefix("data:font/ttf;base64,") {
        if !payload.is_empty()
            && payload
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
        {
            return Some(raw_trimmed.to_owned());
        }
        return None;
    }

    let cleaned: String = raw
        .chars()
        .filter(|&c| {
            !c.is_control()
                && !matches!(
                    c,
                    '"' | '\'' | '(' | ')' | ';' | '\\' | '<' | '>' | '{' | '}'
                )
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Check scheme on a whitespace-free lowercase view to block obfuscated schemes.
    let compact: String = trimmed
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if compact.starts_with("http:")
        || compact.starts_with("https:")
        || compact.starts_with("//")
        || compact.starts_with("ftp:")
        || compact.starts_with("file:")
        || compact.starts_with("javascript:")
        || compact.starts_with("vbscript:")
    {
        return None;
    }

    Some(trimmed.to_owned())
}

fn sanitize_font_style(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "italic" => "italic",
        "oblique" => "oblique",
        _ => "normal",
    }
}

fn is_generic_family(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "serif"
            | "sans-serif"
            | "monospace"
            | "cursive"
            | "fantasy"
            | "system-ui"
            | "ui-serif"
            | "ui-sans-serif"
            | "ui-monospace"
            | "emoji"
            | "math"
            | "fangsong"
    )
}

fn build_font_stack(
    lead_alias: Option<&str>,
    theme_families: &[String],
    fallbacks: &[&str],
    generic: &str,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut push_quoted = |raw: &str| {
        let Some(clean) = sanitize_font_family(raw) else {
            return;
        };
        if is_generic_family(&clean) {
            return;
        }
        let key = clean.to_ascii_lowercase();
        if seen.insert(key) {
            parts.push(format!("\"{clean}\""));
        }
    };

    if let Some(alias) = lead_alias {
        push_quoted(alias);
    }
    for fam in theme_families {
        push_quoted(fam);
    }
    for fb in fallbacks {
        push_quoted(fb);
    }
    parts.push(generic.to_owned());
    parts.join(", ")
}

fn clamp_f32(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

fn format_rgba(color: ExportColor, opacity: f32) -> String {
    let op = clamp_f32(opacity, 0.0, 1.0, 0.0);
    let alpha = (f32::from(color.a) / 255.0) * op;
    format!(
        "rgba({}, {}, {}, {})",
        color.r,
        color.g,
        color.b,
        format_num(alpha)
    )
}

fn format_num(value: f32) -> String {
    let formatted = format!("{value:.3}");
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-0" {
        "0".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use papyrus_config::{DialectOptions, ExportSettings};

    use super::*;
    use crate::render_snapshot::{
        ExportContextParams, ExportFormat, ExportPresentation, ExportThemeSnapshot,
        FrozenFontBundle, HtmlDelivery,
    };

    fn make_ctx(
        style: ExportStyleMode,
        paper_pattern: bool,
        theme: ExportThemeSnapshot,
    ) -> ExportContext {
        ExportContext::new(ExportContextParams {
            document_version: 1,
            content_id: 1,
            source: Arc::from("# Hello"),
            document_path: None,
            dialect: DialectOptions::default(),
            format: ExportFormat::Html,
            presentation: ExportPresentation {
                style,
                html_delivery: HtmlDelivery::SingleFile,
                embed_full_cjk: false,
                paper_pattern,
                strict_fonts: false,
            },
            export_settings: ExportSettings::default(),
            theme: Arc::new(theme),
            fonts: Arc::new(FrozenFontBundle::system_only(0)),
            extra_diagnostics: Vec::new(),
        })
    }

    #[test]
    fn existing_preset_returns_legacy_css_verbatim() {
        let legacy = "/* legacy-exact-marker */ body { color: #123456; }";
        let ctx = make_ctx(
            ExportStyleMode::ExistingPreset {
                preset: "papyrus-html".to_owned(),
            },
            false,
            ExportThemeSnapshot::fallback(false),
        );
        let faces = vec![CssFontFace {
            family_alias: BODY_FONT_ALIAS.to_owned(),
            src_url: "data:font/ttf;base64,AAAA".to_owned(),
            weight: 400,
            style: "normal",
        }];
        let out = build_stylesheet(&ctx, &faces, legacy);
        assert_eq!(out, legacy);
    }

    #[test]
    fn follow_document_emits_tokens_and_clamps_typography() {
        let mut theme = ExportThemeSnapshot::fallback(false);
        theme.body_role.size_px = 17.0;
        theme.body_role.line_height = 1.8;
        theme.code_role.size_px = 15.0;
        theme.code_role.line_height = 1.6;
        theme.typography.column_width_px = 820.0;
        theme.typography.paragraph_gap_em = 0.9;
        theme.typography.code_block_radius_px = 6.0;

        let ctx = make_ctx(ExportStyleMode::FollowDocument, false, theme);
        let out = build_stylesheet(&ctx, &[], "/* legacy */");

        assert!(!out.contains("/* legacy */"));
        assert!(!out.contains("@font-face"));
        assert!(out.contains("color-scheme: light;"));
        assert!(out.contains("--body-size: 17px;"));
        assert!(out.contains("--body-lh: 1.8;"));
        assert!(out.contains("--code-size: 15px;"));
        assert!(out.contains("--code-lh: 1.6;"));
        assert!(out.contains("--column-width: 820px;"));
        assert!(out.contains("--para-gap: 0.9em;"));
        assert!(out.contains("--code-radius: 6px;"));
        assert!(out.contains("--paper-bg: #FAF8F3;"));
        assert!(out.contains("--ink-body: #2A2723;"));
        assert!(out.contains("pre code {"));
        assert!(out.contains("font-size: var(--code-size);"));

        // Verify extreme / NaN values are safely clamped.
        let mut extreme = ExportThemeSnapshot::fallback(false);
        extreme.body_role.size_px = 999.0;
        extreme.body_role.line_height = f32::NAN;
        extreme.code_role.size_px = 2.0;
        extreme.code_role.line_height = 9.0;
        extreme.typography.column_width_px = 100.0;
        let ctx_ext = make_ctx(ExportStyleMode::FollowDocument, false, extreme);
        let out_ext = build_stylesheet(&ctx_ext, &[], "");
        assert!(out_ext.contains("--body-size: 32px;"));
        assert!(out_ext.contains("--body-lh: 1.8;"));
        assert!(out_ext.contains("--code-size: 10px;"));
        assert!(out_ext.contains("--code-lh: 2.5;"));
        assert!(out_ext.contains("--column-width: 480px;"));
    }

    #[test]
    fn font_faces_emitted_and_deduplicated_in_stacks() {
        let mut theme = ExportThemeSnapshot::fallback(false);
        theme.body_role.families = vec![
            "LXGW WenKai".to_owned(),
            "Microsoft YaHei".to_owned(),
            "serif".to_owned(),
        ];
        theme.code_role.families = vec!["JetBrains Mono".to_owned(), "Consolas".to_owned()];

        let ctx = make_ctx(ExportStyleMode::FollowDocument, false, theme);
        let faces = vec![
            CssFontFace {
                family_alias: BODY_FONT_ALIAS.to_owned(),
                src_url: "doc.assets/lxgw-wenkai.ttf".to_owned(),
                weight: 400,
                style: "normal",
            },
            CssFontFace {
                family_alias: CODE_FONT_ALIAS.to_owned(),
                src_url: "data:font/ttf;base64,AAAA".to_owned(),
                weight: 400,
                style: "italic",
            },
        ];

        let out = build_stylesheet(&ctx, &faces, "");
        assert!(out.contains("font-family: \"Papyrus Vellum Body\";"));
        assert!(out.contains("src: url(\"doc.assets/lxgw-wenkai.ttf\") format(\"truetype\");"));
        assert!(out.contains("font-family: \"Papyrus Vellum Code\";"));
        assert!(out.contains("src: url(\"data:font/ttf;base64,AAAA\") format(\"truetype\");"));
        assert!(out.contains("font-style: italic;"));
        assert!(out.contains("font-display: swap;"));
        assert!(out.contains(
            "--font-body: \"Papyrus Vellum Body\", \"LXGW WenKai\", \"Microsoft YaHei\", \"SimSun\", serif;"
        ));
        assert!(out.contains(
            "--font-code: \"Papyrus Vellum Code\", \"JetBrains Mono\", \"Consolas\", monospace;"
        ));
    }

    #[test]
    fn sanitizes_css_breakout_and_blocks_external_urls() {
        let mut theme = ExportThemeSnapshot::fallback(false);
        theme.body_role.families = vec!["Evil\"; } body { display: none; } /*".to_owned()];
        let ctx = make_ctx(ExportStyleMode::FollowDocument, false, theme);

        let faces = vec![
            CssFontFace {
                family_alias: BODY_FONT_ALIAS.to_owned(),
                src_url: "https://evil.example/font.ttf".to_owned(),
                weight: 400,
                style: "normal",
            },
            CssFontFace {
                family_alias: BODY_FONT_ALIAS.to_owned(),
                src_url: "ht\ntp://evil.example/font.ttf".to_owned(),
                weight: 400,
                style: "normal",
            },
            CssFontFace {
                family_alias: CODE_FONT_ALIAS.to_owned(),
                src_url: "//cdn.example/font.ttf".to_owned(),
                weight: 400,
                style: "normal",
            },
            CssFontFace {
                family_alias: "Custom\"; } </style><script>alert(1)</script>".to_owned(),
                src_url: "assets/font.ttf\") ; body { color: red; } <".to_owned(),
                weight: 700,
                style: "italic; color: red",
            },
        ];

        let out = build_stylesheet(&ctx, &faces, "");
        assert!(!out.contains("https://"));
        assert!(!out.contains("http://"));
        assert!(!out.contains("cdn.example"));
        assert!(!out.contains("</style>"));
        assert!(!out.contains("<script>"));
        assert!(!out.contains("body { display: none"));
        // External BODY/CODE faces were rejected, so aliases must not lead the stacks.
        assert!(!out.contains("\"Papyrus Vellum Body\""));
        assert!(!out.contains("\"Papyrus Vellum Code\""));
        // The local custom face had breakout chars stripped and invalid style defaulted to normal.
        assert!(out.contains("font-style: normal;"));
        assert!(out.contains("font-weight: 700;"));
    }

    #[test]
    fn headings_highlight_and_table_modes() {
        let mut theme = ExportThemeSnapshot::fallback(false);
        theme.typography.h1_centered = true;
        theme.typography.heading_underline_h1_h2 = true;
        theme.typography.highlight_uses_body = true;
        theme.typography.table_three_line = true;

        let ctx = make_ctx(ExportStyleMode::FollowDocument, false, theme);
        let out = build_stylesheet(&ctx, &[], "");
        assert!(out.contains("h1 { text-align: center; }"));
        assert!(out.contains("h1, h2 { border-bottom: 1px solid var(--ink-rule);"));
        assert!(
            out.contains("mark { background: var(--ink-highlight-bg); color: var(--ink-body);")
        );
        assert!(out.contains("border-top: 2px solid var(--ink-heading);"));
        assert!(out.contains("border-bottom: 2px solid var(--ink-heading);"));

        let mut grid_theme = ExportThemeSnapshot::fallback(false);
        grid_theme.typography.table_three_line = false;
        let ctx_grid = make_ctx(ExportStyleMode::FollowDocument, false, grid_theme);
        let out_grid = build_stylesheet(&ctx_grid, &[], "");
        assert!(out_grid.contains("border: 1px solid var(--ink-rule);"));
        assert!(!out_grid.contains("border-top: 2px solid var(--ink-heading);"));
    }

    #[test]
    fn paper_patterns_and_print_override() {
        // Dots pattern on FollowDocument.
        let mut dots_theme = ExportThemeSnapshot::fallback(false);
        dots_theme.paper.pattern = ExportPaperPattern::Dots;
        dots_theme.paper.pattern_opacity = 0.25;
        dots_theme.paper.spacing_px = 20.0;
        dots_theme.paper.dot_radius_px = 1.25;
        let ctx_dots = make_ctx(ExportStyleMode::FollowDocument, false, dots_theme.clone());
        let out_dots = build_stylesheet(&ctx_dots, &[], "");
        assert!(out_dots.contains("radial-gradient(circle,"));
        assert!(out_dots.contains("background-size: 20px 20px;"));
        assert!(out_dots.contains(
            "body, main.markdown-body, main.markdown-body > p { background-image: none !important; }"
        ));
        assert!(out_dots.contains("aside.papyrus-toc { display: none !important; }"));

        // PrintLight suppresses pattern when paper_pattern = false, allows when true.
        let ctx_print_no_pat = make_ctx(ExportStyleMode::PrintLight, false, dots_theme.clone());
        let out_print_no_pat = build_stylesheet(&ctx_print_no_pat, &[], "");
        assert!(!out_print_no_pat.contains("radial-gradient("));

        let ctx_print_with_pat = make_ctx(ExportStyleMode::PrintLight, true, dots_theme);
        let out_print_with_pat = build_stylesheet(&ctx_print_with_pat, &[], "");
        assert!(out_print_with_pat.contains("radial-gradient(circle,"));

        // Ruled pattern applies only to simple prose paragraphs, not pre/table/blockquote/etc.
        let mut ruled_theme = ExportThemeSnapshot::fallback(false);
        ruled_theme.paper.pattern = ExportPaperPattern::Ruled;
        ruled_theme.paper.pattern_opacity = 0.2;
        ruled_theme.paper.spacing_px = 30.0;
        let ctx_ruled = make_ctx(ExportStyleMode::FollowDocument, false, ruled_theme);
        let out_ruled = build_stylesheet(&ctx_ruled, &[], "");
        assert!(out_ruled.contains("main.markdown-body > p {"));
        assert!(out_ruled.contains("repeating-linear-gradient(to bottom,"));
        assert!(out_ruled.contains("main.markdown-body pre,"));
        assert!(out_ruled.contains("main.markdown-body table,"));
        assert!(out_ruled.contains("main.markdown-body blockquote,"));
        assert!(out_ruled.contains("main.markdown-body ul,"));
        assert!(out_ruled.contains("main.markdown-body ol,"));
        assert!(out_ruled.contains("main.markdown-body details,"));
        assert!(out_ruled.contains("main.markdown-body figure,"));
        assert!(out_ruled.contains("background-image: none;"));
    }

    #[test]
    fn dark_theme_and_all_required_classes_present() {
        let ctx = make_ctx(
            ExportStyleMode::FollowDocument,
            false,
            ExportThemeSnapshot::fallback(true),
        );
        let out = build_stylesheet(&ctx, &[], "");
        assert!(out.contains("color-scheme: dark;"));
        for selector in [
            ".markdown-alert-note",
            ".markdown-alert-tip",
            ".markdown-alert-important",
            ".markdown-alert-warning",
            ".markdown-alert-caution",
            ".markdown-alert-title",
            ".hl-kw",
            ".hl-ty",
            ".hl-str",
            ".hl-num",
            ".hl-cmt",
            ".hl-fn",
            ".hl-attr",
            ".hl-op",
            ".hl-punc",
            ".hl-const",
            ".hl-tag",
            ".hl-var",
            ".footnote-definition",
            ".footnote-definition-label",
            ".footnote-backref",
            "aside.papyrus-frontmatter",
            ".papyrus-meta-item",
            ".papyrus-layout",
            "aside.papyrus-toc",
            ".papyrus-math",
            ".papyrus-diagram",
            "::selection",
            "kbd",
            "details",
        ] {
            assert!(out.contains(selector), "missing selector: {selector}");
        }
    }
}
