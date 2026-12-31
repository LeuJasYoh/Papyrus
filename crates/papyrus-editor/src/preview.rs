use super::*;
use papyrus_markdown::BlockKind;
use papyrus_markdown::projection::{Projection, SegmentKind, Style};
use papyrus_markdown::table::ColumnAlign;
use pulldown_cmark::{BlockQuoteKind, HeadingLevel, TagEnd};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RowDecor {
    None,
    HeadingUnderline,
    CodeFence { first: bool, last: bool },
    Quote { depth: u8 },
    Alert { kind: BlockQuoteKind },
    HorizontalRule,
}

pub(super) struct HtmlImgSpec {
    pub src: String,
    pub sizing: pictures::ImageSizing,
}

pub(super) fn is_html_hr_line(source: &str) -> bool {
    matches!(
        source.trim().to_ascii_lowercase().as_str(),
        "<hr>" | "<hr/>" | "<hr />"
    )
}

fn extract_html_attr(tag: &str, attr_name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let needle = attr_name.as_bytes();
    let mut i = 4usize; // after `<img`
    while i + needle.len() < bytes.len() {
        if bytes[i - 1].is_ascii_whitespace() && &bytes[i..i + needle.len()] == needle {
            let mut j = i + needle.len();
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'=' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                    let quote = bytes[j];
                    let val_start = j + 1;
                    let rel_end = tag[val_start..].find(quote as char)?;
                    return Some(tag[val_start..val_start + rel_end].trim().to_string());
                }
            }
        }
        i += 1;
    }
    None
}

fn parse_css_prop(style: &str, prop: &str) -> Option<String> {
    for decl in style.split(';') {
        if let Some((k, v)) = decl.split_once(':')
            && k.trim().eq_ignore_ascii_case(prop)
        {
            let val = v.trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn parse_width_value(val: &str) -> Option<pictures::ImageSizing> {
    let t = val.trim();
    if let Some(pct) = t.strip_suffix('%') {
        let p: f32 = pct.trim().parse().ok()?;
        if p > 0. && p.is_finite() {
            return Some(pictures::ImageSizing::WidthPercent(p));
        }
    }
    let num = t.strip_suffix("px").unwrap_or(t).trim();
    let w: f32 = num.parse().ok()?;
    (w > 0. && w.is_finite()).then_some(pictures::ImageSizing::WidthPx(w))
}

pub(super) fn parse_standalone_html_img(source: &str) -> Option<HtmlImgSpec> {
    let trimmed = source.trim();
    if trimmed.len() < 10 || !trimmed.ends_with('>') {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("<img") || !trimmed.as_bytes()[4].is_ascii_whitespace() {
        return None;
    }
    if trimmed[..trimmed.len() - 1].contains('>') {
        return None;
    }
    let src = extract_html_attr(trimmed, "src")?;
    if src.is_empty() {
        return None;
    }
    let mut sizing = pictures::ImageSizing::Auto;
    if let Some(style) = extract_html_attr(trimmed, "style") {
        if let Some(zoom_val) = parse_css_prop(&style, "zoom") {
            if let Some(pct) = zoom_val.strip_suffix('%') {
                if let Ok(p) = pct.trim().parse::<f32>()
                    && p > 0.
                    && p.is_finite()
                {
                    sizing = pictures::ImageSizing::Zoom(p / 100.0);
                }
            } else if let Ok(f) = zoom_val.parse::<f32>()
                && f > 0.
                && f.is_finite()
            {
                sizing = pictures::ImageSizing::Zoom(f);
            }
        } else if let Some(w_val) = parse_css_prop(&style, "width")
            && let Some(parsed) = parse_width_value(&w_val)
        {
            sizing = parsed;
        }
    }
    if sizing == pictures::ImageSizing::Auto
        && let Some(w_attr) = extract_html_attr(trimmed, "width")
        && let Some(parsed) = parse_width_value(&w_attr)
    {
        sizing = parsed;
    }
    Some(HtmlImgSpec { src, sizing })
}

fn is_reference_definition_line(source: &str) -> bool {
    let t = source.trim_start();
    if !t.starts_with('[') || t.starts_with("[^") {
        return false;
    }
    let Some(close) = t[1..].find("]:") else {
        return false;
    };
    close > 0
        && !t[1..1 + close].contains(['[', ']', '\r', '\n'])
        && !t[1 + close + 2..].trim().is_empty()
}

pub(super) struct PreviewRow {
    pub text: String,
    pub runs: Vec<TextRun>,
    pub boundaries: Vec<(usize, u64)>,
    pub font_size: Pixels,
    pub line_height: f32,
    pub margin_top: f32,
    pub margin_bottom: f32,
    pub align: ColumnAlign,
    pub indent_x: f32,
    pub right_inset_x: f32,
    pub gutter_label: Option<&'static str>,
    pub code_lang: Option<String>,
    pub collapsed: bool,
    pub decor: RowDecor,
    pub use_stroke: bool,
    pub note_definition: bool,
    pub heading: bool,
    pub marks: Vec<Range<usize>>,
    pub notes: Vec<Range<usize>>,
    pub alerts: Vec<Range<usize>>,
    pub anchor: u64,
}

impl PreviewRow {
    fn append_rich(&mut self, text: &str, source: Range<u64>, exact: bool, style: InlineInk) {
        let InlineInk {
            run,
            mark,
            note,
            alert,
        } = style;
        let start = self.text.len();
        self.append(text, source, exact, run);
        if mark {
            self.marks.push(start..self.text.len());
        }
        if alert {
            self.alerts.push(start..self.text.len());
        }
        // Only a projected superscript event may carry a footnote label.
        if note && text.starts_with("[^") && text.contains(']') {
            self.notes.push(start..self.text.len());
        }
    }
    fn append(&mut self, text: &str, source: Range<u64>, exact: bool, run: TextRun) {
        if text.is_empty() {
            return;
        }
        let start = self.text.len();
        // At a shared edge keep both source affinities for caret placement.
        self.boundaries
            .extend(text.char_indices().map(|(offset, _)| {
                (
                    start + offset,
                    if exact {
                        source.start + offset as u64
                    } else {
                        source.start
                    },
                )
            }));
        self.text.push_str(text);
        self.boundaries.push((self.text.len(), source.end));
        self.runs.push(TextRun {
            len: text.len(),
            ..run
        });
    }
}

struct InlineInk {
    run: TextRun,
    mark: bool,
    note: bool,
    alert: bool,
}

fn styled(
    base: &TextRun,
    theme: &papyrus_theme::DocumentTheme,
    styles: impl Iterator<Item = Style>,
) -> InlineInk {
    let mut alert = false;
    let mut semantic_fg = false;
    let mut mark = false;
    let mut note = false;
    let mut literal = false;
    let mut run = base.clone();
    let mut explicit_fg: Option<u32> = None;
    let mut explicit_bg: Option<u32> = None;
    for style in styles {
        semantic_fg |= matches!(style, Style::Link | Style::Heading(_) | Style::Strong);
        match style {
            Style::Heading(_) => {
                run.font.weight = FontWeight::BOLD;
                run.color = rgb(theme.heading_color.to_u32_rgb()).into();
            }
            Style::Strong => {
                run.font.weight = FontWeight::BOLD;
                run.color = rgb(theme.bold_color.to_u32_rgb()).into();
            }
            Style::Emphasis => run.font.style = FontStyle::Italic,
            Style::Underline => {
                run.underline = Some(UnderlineStyle {
                    color: None,
                    thickness: px(1.),
                    wavy: false,
                });
            }
            Style::Highlight => {
                mark = true;
                run.background_color = Some(rgb(theme.highlight_bg.to_u32_rgb()).into());
                run.color = rgb(theme.highlight_fg.to_u32_rgb()).into();
            }
            Style::Code => {
                literal = true;
                run.font.family = theme.mono_font_family.clone().into();
                run.font.fallbacks = Some(FontFallbacks::from_fonts(
                    theme
                        .mono_font_fallbacks
                        .iter()
                        .map(|s| s.to_string())
                        .collect(),
                ));
                run.color = rgb(theme.text_primary.to_u32_rgb()).into();
                run.background_color = Some(rgb(theme.inline_code_bg.to_u32_rgb()).into());
            }
            Style::CodeBlock => {
                run.font.family = theme.mono_font_family.clone().into();
                run.font.fallbacks = Some(FontFallbacks::from_fonts(
                    theme
                        .mono_font_fallbacks
                        .iter()
                        .map(|s| s.to_string())
                        .collect(),
                ));
                run.color = rgb(theme.text_primary.to_u32_rgb()).into();
            }
            Style::Link => {
                run.color = rgb(theme.link_color.to_u32_rgb()).into();
                run.underline = Some(UnderlineStyle {
                    color: None,
                    thickness: px(1.),
                    wavy: false,
                });
            }
            Style::Quote => run.color = rgb(theme.text_muted.to_u32_rgb()).into(),
            Style::Alert(kind) => {
                alert = true;
                let color = match kind {
                    BlockQuoteKind::Note => theme.alert_note,
                    BlockQuoteKind::Tip => theme.alert_tip,
                    BlockQuoteKind::Important => theme.alert_important,
                    BlockQuoteKind::Warning => theme.alert_warning,
                    BlockQuoteKind::Caution => theme.alert_caution,
                };
                run.color = rgb(color.to_u32_rgb()).into();
            }
            Style::ForegroundColor(c) => {
                explicit_fg = Some(c);
            }
            Style::BackgroundColor(c) => {
                explicit_bg = Some(c);
            }
            Style::AlignCenter | Style::AlignRight => {}
            Style::Strikethrough => {
                run.strikethrough = Some(StrikethroughStyle {
                    color: None,
                    thickness: px(1.),
                })
            }
            Style::Superscript | Style::Subscript => {
                note = style == Style::Superscript;
                run.color = rgb(theme.meta_color.to_u32_rgb()).into();
            }
            _ => {}
        }
    }
    if let Some(c) = explicit_fg {
        run.color = rgb(c).into();
    }
    if let Some(c) = explicit_bg {
        run.background_color = Some(rgb(c).into());
    }
    InlineInk {
        run,
        mark: mark && explicit_bg.is_none() && !literal,
        note: note && explicit_fg.is_none() && !literal,
        alert: alert && explicit_fg.is_none() && !literal && !semantic_fg && !mark,
    }
}

fn quote_depth(source: &str) -> u8 {
    let mut depth = 0u8;
    for ch in source.chars() {
        if ch == '>' {
            depth = depth.saturating_add(1);
        } else if ch != ' ' && ch != '\t' {
            break;
        }
    }
    depth.max(1)
}

fn is_fence_delimiter(source: &str) -> bool {
    let trimmed = source.trim_start();
    trimmed.starts_with("```") || trimmed.starts_with("~~~")
}

pub(super) fn row(
    projection: &Projection,
    source: &str,
    at: u64,
    caret: u64,
    base: &TextRun,
    theme: &papyrus_theme::DocumentTheme,
    base_font_size: f32,
) -> Option<PreviewRow> {
    row_with_editing(
        projection,
        source,
        at,
        caret,
        base,
        theme,
        base_font_size,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn row_with_editing(
    projection: &Projection,
    source: &str,
    at: u64,
    caret: u64,
    base: &TextRun,
    theme: &papyrus_theme::DocumentTheme,
    base_font_size: f32,
    active_editing_line: bool,
) -> Option<PreviewRow> {
    let end = at + source.len() as u64;
    let z = (base_font_size / theme.base_font_size_px.max(1.)).clamp(0.4, 3.5);
    let body_line_height = (base_font_size * theme.line_height).max(16. * z);
    let mut result = PreviewRow {
        text: String::new(),
        runs: Vec::new(),
        boundaries: Vec::new(),
        font_size: px(base_font_size),
        line_height: body_line_height,
        margin_top: 0.,
        margin_bottom: 0.,
        align: ColumnAlign::Left,
        indent_x: 0.,
        right_inset_x: 0.,
        gutter_label: None,
        code_lang: None,
        collapsed: false,
        marks: vec![],
        notes: vec![],
        alerts: vec![],
        anchor: at,
        note_definition: false,
        use_stroke: false,
        heading: false,
        decor: RowDecor::None,
    };
    let mut muted_syntax = base.clone();
    muted_syntax.color = rgb(theme.syntax_muted.to_u32_rgb()).into();
    let mut muted_block_meta = muted_syntax.clone();
    muted_block_meta.font.weight = FontWeight::BOLD;
    muted_block_meta.font.style = FontStyle::Italic;
    let first = projection
        .blocks
        .partition_point(|block| block.source.end <= at);
    let mut covered = at;
    for block in &projection.blocks[first..] {
        if block.source.start > end || (block.source.start == end && !source.is_empty()) {
            break;
        }
        let caret_on_row = at <= caret && caret <= end;
        let defer_commit = active_editing_line && caret_on_row;
        let is_block_first = at <= block.source.start;
        if block.kind == BlockKind::Container(TagEnd::FootnoteDefinition) && is_block_first {
            result.note_definition = true;
        }
        let is_block_last = end.saturating_add(2) >= block.source.end;

        // Fold single inter-block blank lines (`\n` / `\r\n`) into pure typographic margins.
        if block.kind == BlockKind::SourceGap
            && source.is_empty()
            && !caret_on_row
            && block.source.end.saturating_sub(block.source.start) <= 2
        {
            result.collapsed = true;
            result.boundaries.push((0, at));
            result.runs.push(TextRun {
                len: 0,
                ..base.clone()
            });
            return Some(result);
        }
        if block.source.start >= end {
            break;
        }

        if block.kind == BlockKind::SourceGap
            && !caret_on_row
            && !defer_commit
            && is_reference_definition_line(source)
        {
            let ref_fs = (base_font_size * 0.90).max(9.);
            result.font_size = px(ref_fs);
            result.line_height = (ref_fs * 1.45).max(14. * z);
            result.indent_x = 8. * z;
            result.append(source, at..end, true, muted_syntax);
            return Some(result);
        }

        if (block.kind == BlockKind::Rule || is_html_hr_line(source))
            && !caret_on_row
            && !defer_commit
        {
            result.decor = RowDecor::HorizontalRule;
            result.margin_top = 14. * z;
            result.margin_bottom = 14. * z;
            result.boundaries.push((0, at));
            result.boundaries.push((0, end));
            result.runs.push(TextRun {
                len: 0,
                ..base.clone()
            });
            return Some(result);
        }
        let row_segments: Vec<_> = block.segments_overlapping(at..end).collect();
        let row_disp_range = match (row_segments.first(), row_segments.last()) {
            (Some(first), Some(last)) => {
                first.display.start..last.display.end.max(first.display.start + 1)
            }
            _ => 0..0,
        };
        let row_styles = block.styles_overlapping(row_disp_range);
        let expanded = caret_on_row
            .then(|| block.innermost_expansion(caret))
            .flatten();
        let mut is_heading_block = false;
        let heading_level = match block.kind {
            BlockKind::Container(TagEnd::Heading(level)) => Some(level),
            _ => row_styles.iter().find_map(|run| match run.style {
                Style::Heading(level) => Some(level),
                _ => None,
            }),
        };
        if let Some(level) = heading_level {
            is_heading_block = true;
            result.heading = true;
            if !caret_on_row && !defer_commit && !is_block_first {
                let trimmed_setext = source.trim();
                if !trimmed_setext.is_empty()
                    && (trimmed_setext.bytes().all(|b| b == b'=')
                        || trimmed_setext.bytes().all(|b| b == b'-'))
                {
                    result.collapsed = true;
                    result.boundaries.push((0, at));
                    result.runs.push(TextRun {
                        len: 0,
                        ..base.clone()
                    });
                    return Some(result);
                }
            }
            let idx = match level {
                HeadingLevel::H1 => 0,
                HeadingLevel::H2 => 1,
                HeadingLevel::H3 => 2,
                HeadingLevel::H4 => 3,
                HeadingLevel::H5 => 4,
                HeadingLevel::H6 => 5,
            };
            let scaled = (base_font_size * theme.heading_scales[idx]).max(base_font_size);
            result.font_size = px(scaled);
            result.line_height = (scaled * 1.40).max(body_line_height);
            result.margin_top = if level == HeadingLevel::H1 { 18. } else { 14. } * z;
            result.margin_bottom = if level == HeadingLevel::H1 { 14. } else { 10. } * z;
            if level == HeadingLevel::H1 && theme.h1_centered && !defer_commit {
                result.align = ColumnAlign::Center;
            }
            if theme.heading_underline_h1_h2
                && !defer_commit
                && matches!(level, HeadingLevel::H1 | HeadingLevel::H2)
            {
                result.decor = RowDecor::HeadingUnderline;
            }
            if caret_on_row && !defer_commit {
                result.gutter_label = match level {
                    HeadingLevel::H3 => Some("h3"),
                    HeadingLevel::H4 => Some("h4"),
                    HeadingLevel::H5 => Some("h5"),
                    HeadingLevel::H6 => Some("h6"),
                    _ => None,
                };
            }
        } else if block.kind == BlockKind::Container(TagEnd::CodeBlock) {
            let has_code_content = !block.display().trim().is_empty();
            if has_code_content && !caret_on_row && !defer_commit && is_fence_delimiter(source) {
                result.collapsed = true;
                result.boundaries.push((0, at));
                result.runs.push(TextRun {
                    len: 0,
                    ..base.clone()
                });
                return Some(result);
            }
            let code_fs = (base_font_size * 0.95).max(9.);
            result.font_size = px(code_fs);
            result.line_height = (code_fs * 1.52).max(15. * z);
            result.indent_x = 12. * z;
            result.right_inset_x = 12. * z;
            let first_visible = block.first_visible_source();
            let last_visible = block.last_visible_source();
            let is_first = at <= first_visible;
            let is_last = end.saturating_add(2) >= last_visible;
            if is_first {
                result.margin_top = 10. * z;
            }
            if is_last {
                result.margin_bottom = 12. * z;
            }
            result.decor = RowDecor::CodeFence {
                first: is_first,
                last: is_last,
            };
        } else if let Some(kind) = row_styles.iter().find_map(|run| match run.style {
            Style::Alert(kind) => Some(kind),
            _ => None,
        }) {
            result.indent_x = 18. * z;
            result.right_inset_x = 10. * z;
            if is_block_first {
                result.margin_top = 8. * z;
            }
            if is_block_last {
                result.margin_bottom = 8. * z;
            }
            result.decor = RowDecor::Alert { kind };
        } else if row_styles
            .iter()
            .any(|run| matches!(run.style, Style::AlignCenter))
        {
            result.align = ColumnAlign::Center;
        } else if row_styles
            .iter()
            .any(|run| matches!(run.style, Style::AlignRight))
        {
            result.align = ColumnAlign::Right;
        } else if row_styles
            .iter()
            .any(|run| matches!(run.style, Style::Quote))
        {
            let depth = quote_depth(source);
            let quote_fs = (base_font_size * 0.95).max(9.);
            result.font_size = px(quote_fs);
            result.line_height = (quote_fs * theme.line_height).max(16. * z);
            if depth <= 1 && !theme.blockquote_always_bar {
                result.indent_x = 52. * z;
                result.right_inset_x = 52. * z;
            } else {
                result.indent_x = (18. + f32::from(depth.saturating_sub(1)) * 14.) * z;
                result.right_inset_x = 16. * z;
            }
            if is_block_first {
                result.margin_top = 8. * z;
            }
            if is_block_last {
                result.margin_bottom = 8. * z;
            }
            result.decor = RowDecor::Quote {
                depth: if theme.blockquote_always_bar {
                    depth.max(2)
                } else {
                    depth
                },
            };
        } else if block.kind == BlockKind::Container(TagEnd::List(true))
            || block.kind == BlockKind::Container(TagEnd::List(false))
        {
            result.indent_x = 16. * z;
            result.margin_top = 1.5 * z;
            result.margin_bottom = 1.5 * z;
        } else if block.kind == BlockKind::Container(TagEnd::Paragraph) {
            if is_block_first {
                result.margin_top = 4. * z;
            }
            if is_block_last {
                result.margin_bottom = 10. * z;
            }
        }
        for segment in row_segments {
            if segment.source.start >= end {
                break;
            }
            let a = segment.source.start.max(at);
            let b = segment.source.end.min(end);
            if segment.source.is_empty() {
                if segment.source.start < at || segment.source.start >= end {
                    continue;
                }
            } else if a >= b {
                continue;
            }
            if a > covered {
                result.append(
                    &source[(covered - at) as usize..(a - at) as usize],
                    covered..a,
                    true,
                    base.clone(),
                );
            }
            covered = covered.max(b);
            let source_piece = &source[(a - at) as usize..(b - at) as usize];
            match segment.kind {
                SegmentKind::Hidden => {
                    let mut reveal = Vec::new();
                    if defer_commit {
                        // While actively typing on this line, keep block & inline syntax
                        // markers visibly rendered in muted style until the user leaves the line.
                        if a < b {
                            reveal.push(a..b);
                        }
                    } else if let Some(ref span) = expanded {
                        for delim in [&span.open_delimiter, &span.close_delimiter] {
                            let start = a.max(delim.start);
                            let stop = b.min(delim.end);
                            if start < stop {
                                reveal.push(start..stop);
                            }
                        }
                    } else if a < caret && caret < b {
                        reveal.push(a..b);
                    }
                    let style_run = if is_heading_block && defer_commit {
                        &muted_block_meta
                    } else {
                        &muted_syntax
                    };
                    for r in reveal {
                        result.append(
                            &source[(r.start - at) as usize..(r.end - at) as usize],
                            r,
                            true,
                            style_run.clone(),
                        );
                    }
                }
                SegmentKind::Text => {
                    let start = segment.display.start + (a - segment.source.start) as u32;
                    let stop = start + (b - a) as u32;
                    let mut cuts = vec![start, stop];
                    for run in row_styles {
                        if run.display.start > start && run.display.start < stop {
                            cuts.push(run.display.start);
                        }
                        if run.display.end > start && run.display.end < stop {
                            cuts.push(run.display.end);
                        }
                    }
                    cuts.sort_unstable();
                    cuts.dedup();
                    for pair in cuts.windows(2) {
                        let text = block.display().get(pair[0] as usize..pair[1] as usize)?;
                        let src = a + (pair[0] - start) as u64..a + (pair[1] - start) as u64;
                        let run = styled(
                            base,
                            theme,
                            row_styles
                                .iter()
                                .filter(|r| r.display.start <= pair[0] && r.display.end >= pair[1])
                                .map(|r| r.style),
                        );
                        result.append_rich(text, src, true, run);
                    }
                }
                _ => {
                    let display = block
                        .display()
                        .get(segment.display.start as usize..segment.display.end as usize)?;
                    // Multiline or partially clipped replacements retain their source bytes.
                    let run = styled(
                        base,
                        theme,
                        row_styles
                            .iter()
                            .filter(|r| {
                                r.display.start < segment.display.end
                                    && segment.display.start < r.display.end
                            })
                            .map(|r| r.style),
                    );
                    let single_line_summary_sep =
                        display == "\n" && source_piece.eq_ignore_ascii_case("</summary>");
                    if single_line_summary_sep && !caret_on_row && !defer_commit {
                        result.append_rich("  ", a..b, false, run);
                    } else if a != segment.source.start
                        || b != segment.source.end
                        || display.contains(['\r', '\n'])
                        || (caret_on_row && display == "<br>")
                    {
                        result.append_rich(source_piece, a..b, true, run);
                    } else {
                        result.append_rich(display, a..b, false, run);
                    }
                }
            }
        }
    }
    if covered < end {
        result.append(
            &source[(covered - at) as usize..],
            covered..end,
            true,
            base.clone(),
        );
    }
    if result.runs.is_empty() {
        result.runs.push(TextRun {
            len: 0,
            ..base.clone()
        });
    }
    if result.boundaries.is_empty() {
        result.boundaries.push((0, at));
    }
    Some(result)
}
#[cfg(test)]
mod tests {
    use super::{Projection, row};
    use gpui::{TextRun, font, rgb};
    use papyrus_core::Document;
    use papyrus_markdown::{parse, project};
    use std::sync::atomic::AtomicBool;

    fn project_text(text: &str) -> Projection {
        let snapshot = Document::new(text).snapshot();
        let parsed = parse(&snapshot, &AtomicBool::new(false)).unwrap();
        project(&parsed, text).unwrap()
    }

    fn base() -> TextRun {
        TextRun {
            len: 0,
            font: font("Microsoft YaHei UI"),
            color: rgb(0x242a34).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }
    }

    #[test]
    fn note_and_mark_ink_requires_projected_semantics_and_respects_author_colors() {
        use papyrus_markdown::projection::Style;
        let mut theme = (*crate::test_theme(papyrus_theme::ThemeId::default())).clone();
        theme.strokes.highlight.overhang_px = 1.5;
        theme.strokes.annotation.show_marker = true;
        let text = "==第一段== 普通 CAUTION 批注 脚注 ==第二段==";
        let dialect = papyrus_config::DialectOptions {
            enable_highlight: true,
            ..Default::default()
        };
        let stop = AtomicBool::new(false);
        let parsed =
            papyrus_markdown::parse_with_dialect(&Document::new(text).snapshot(), &dialect, &stop)
                .unwrap();
        let projection =
            papyrus_markdown::projection::project_with_dialect(&parsed, text, &dialect, &stop)
                .unwrap();
        let mut line = row(&projection, text, 0, u64::MAX, &base(), &theme, 17.).unwrap();
        assert_eq!(line.marks.len(), 2);
        assert!(line.notes.is_empty() && line.alerts.is_empty());
        assert_eq!(&line.text[line.marks[0].clone()], "第一段");
        assert_eq!(&line.text[line.marks[1].clone()], "第二段");
        let original = line.boundaries.clone();
        line.apply_ink(&theme);
        assert_eq!(line.boundaries, original);
        assert!(line.runs.iter().all(|r| r.background_color.is_none()));
        let span = super::styled(
            &base(),
            &theme,
            [Style::Highlight, Style::BackgroundColor(0x123456)].into_iter(),
        );
        assert!(!span.mark);
        assert_eq!(span.run.background_color, Some(rgb(0x123456).into()));
        let span = super::styled(&base(), &theme, [Style::Code, Style::Highlight].into_iter());
        assert!(!span.mark);
    }

    #[test]
    fn alerts_keep_body_and_ordinary_words_distinct() {
        let theme = crate::test_theme(papyrus_theme::ThemeId::default());
        for input in [
            "CAUTION",
            "WARNING",
            "批注",
            "脚注",
            "[^字面]",
            "~~CAUTION~~",
        ] {
            let projected = project_text(input);
            let item = row(&projected, input, 0, u64::MAX, &base(), &theme, 17.).unwrap();
            assert!(item.alerts.is_empty() && item.notes.is_empty() && !item.note_definition);
        }
    }
    #[test]
    fn footnote_markers_map_to_labels_only_and_code_stays_literal() {
        let text = "正文[^1] 与 `[^1]`\n\n[^1]: 批注内容\n";
        let map = project_text(text);
        let theme = crate::test_theme(papyrus_theme::ThemeId::default());
        let first = row(
            &map,
            text.lines().next().unwrap(),
            0,
            u64::MAX,
            &base(),
            &theme,
            17.,
        )
        .unwrap();
        assert_eq!(first.notes.len(), 1);
        assert_eq!(&first.text[first.notes[0].clone()], "[^1]");
        let at = text.rfind("[^1]:").unwrap();
        let last = row(
            &map,
            text[at..].trim_end(),
            at as u64,
            u64::MAX,
            &base(),
            &theme,
            17.,
        )
        .unwrap();
        assert!(last.note_definition);
        assert_eq!(last.notes.len(), 1);
        assert_eq!(&last.text[last.notes[0].clone()], "[^1]: ");
    }

    #[test]
    fn projected_rows_keep_source_anchors_and_list_markers() {
        let text = "- 第一项\r\n- 第二项\r\n\r\n***嵌套***\r\n";
        let projection = project_text(text);
        let second = text.find("- 第二项").unwrap() as u64;
        let theme = crate::test_theme(papyrus_theme::ThemeId::default());
        let row = row(
            &projection,
            "- 第二项",
            second,
            text.len() as u64,
            &base(),
            &theme,
            16.,
        )
        .unwrap();
        assert_eq!(row.text, "• 第二项");
        assert!(
            row.boundaries
                .iter()
                .all(|(_, source)| text.is_char_boundary(*source as usize))
        );
        assert_eq!(
            row.boundaries.last().unwrap().1,
            second + "- 第二项".len() as u64
        );
        let start = text.find("***").unwrap() as u64;
        let theme = crate::test_theme(papyrus_theme::ThemeId::default());
        let collapsed =
            super::row(&projection, "***嵌套***", start, 0, &base(), &theme, 16.).unwrap();
        assert_eq!(collapsed.text, "嵌套");
        let active = super::row(
            &projection,
            "***嵌套***",
            start,
            start + 6,
            &base(),
            &theme,
            16.,
        )
        .unwrap();
        assert_eq!(active.text, "**嵌套**");
    }

    #[test]
    fn partial_link_selection_ends_before_hidden_destination() {
        let text = "[链接](https://example.com) 完";
        let projection = project_text(text);
        let theme = crate::test_theme(papyrus_theme::ThemeId::default());
        let row = row(
            &projection,
            text,
            0,
            text.len() as u64,
            &base(),
            &theme,
            16.,
        )
        .unwrap();
        assert_eq!(row.text, "链接 完");
        let first = row
            .boundaries
            .iter()
            .find(|(display, _)| *display == "链接".len())
            .unwrap();
        assert_eq!(first.1, "[链接".len() as u64);
    }

    #[test]
    fn headings_hr_code_and_dark_bold_match_theme_contract() {
        let text =
            "# 一级标题\n\n## 二级标题\n\n---\n\n```rust\nlet x = 1;\n```\n\n**亮白粗体** 正文\n";
        let projection = project_text(text);
        let fd = crate::test_theme(papyrus_theme::ThemeId::PapyrusTexFd);

        let h1 = row(
            &projection,
            "# 一级标题",
            0,
            text.len() as u64,
            &base(),
            &fd,
            16.1,
        )
        .unwrap();
        assert_eq!(h1.align, papyrus_markdown::table::ColumnAlign::Center);
        assert!((f32::from(h1.font_size) - 16.1 * 1.90).abs() < 0.05);
        assert!(h1.line_height > 30.);

        let h2_at = text.find("## 二级标题").unwrap() as u64;
        let h2 = row(
            &projection,
            "## 二级标题",
            h2_at,
            text.len() as u64,
            &base(),
            &fd,
            16.1,
        )
        .unwrap();
        assert_eq!(h2.align, papyrus_markdown::table::ColumnAlign::Left);
        assert!((f32::from(h2.font_size) - 16.1 * 1.50).abs() < 0.05);

        let hr_at = text.find("---").unwrap() as u64;
        let hr_hidden = row(&projection, "---", hr_at, 0, &base(), &fd, 16.1).unwrap();
        assert_eq!(hr_hidden.decor, super::RowDecor::HorizontalRule);
        assert!(hr_hidden.text.is_empty());
        let hr_editing = row(&projection, "---", hr_at, hr_at + 1, &base(), &fd, 16.1).unwrap();
        assert_eq!(hr_editing.decor, super::RowDecor::None);
        assert_eq!(hr_editing.text, "---");

        let code_at = text.find("let x = 1;").unwrap() as u64;
        let code_row = row(&projection, "let x = 1;", code_at, 0, &base(), &fd, 16.1).unwrap();
        assert!(matches!(code_row.decor, super::RowDecor::CodeFence { .. }));
        assert!(!code_row.collapsed);

        let fence_at = text.find("```rust").unwrap() as u64;
        let fence_row = row(&projection, "```rust", fence_at, 0, &base(), &fd, 16.1).unwrap();
        assert!(fence_row.collapsed);

        let gap_at = text.find("\n\n##").unwrap() as u64 + 1;
        let gap_row = row(&projection, "", gap_at, 0, &base(), &fd, 16.1).unwrap();
        assert!(gap_row.collapsed);

        let bold_at = text.find("**亮白粗体**").unwrap() as u64;
        let bold_row = row(
            &projection,
            "**亮白粗体** 正文",
            bold_at,
            0,
            &base(),
            &fd,
            16.1,
        )
        .unwrap();
        assert_eq!(bold_row.text, "亮白粗体 正文");
        assert_eq!(bold_row.runs[0].color, rgb(0xFFFFFF).into());

        // Deferred commit: while actively typing `# 一级标题`, keep `# ` visible and left-aligned.
        let h1_typing = super::row_with_editing(
            &projection,
            "# 一级标题",
            0,
            "# 一级标题".len() as u64,
            &base(),
            &fd,
            16.1,
            true,
        )
        .unwrap();
        assert_eq!(h1_typing.align, papyrus_markdown::table::ColumnAlign::Left);
        assert_eq!(h1_typing.text, "# 一级标题");

        // Deferred commit: while typing `**亮白粗体**`, delimiters stay visible on that line.
        let bold_typing = super::row_with_editing(
            &projection,
            "**亮白粗体** 正文",
            bold_at,
            bold_at + "**亮白粗体**".len() as u64,
            &base(),
            &fd,
            16.1,
            true,
        )
        .unwrap();
        assert_eq!(bold_typing.text, "**亮白粗体** 正文");

        // Github preset adds H1/H2 underline decoration and left-aligned headings.
        let gh = crate::test_theme(papyrus_theme::ThemeId::Github);
        let gh_h1 = row(
            &projection,
            "# 一级标题",
            0,
            text.len() as u64,
            &base(),
            &gh,
            16.,
        )
        .unwrap();
        assert_eq!(gh_h1.align, papyrus_markdown::table::ColumnAlign::Left);
        assert_eq!(gh_h1.decor, super::RowDecor::HeadingUnderline);

        // Setext heading underline collapses when not editing, and HTML <img>/<hr> parse cleanly.
        let setext_doc = "一级标题\n===\n\n<hr/>\n";
        let setext_proj = project_text(setext_doc);
        let eq_at = setext_doc.find("===").unwrap() as u64;
        let eq_row = row(&setext_proj, "===", eq_at, 0, &base(), &gh, 16.).unwrap();
        assert!(eq_row.collapsed);
        let html_hr_at = setext_doc.find("<hr/>").unwrap() as u64;
        let html_hr_row = row(&setext_proj, "<hr/>", html_hr_at, 0, &base(), &gh, 16.).unwrap();
        assert_eq!(html_hr_row.decor, super::RowDecor::HorizontalRule);

        let img_spec = super::parse_standalone_html_img(
            r#"<img src="https://example.com/a.png" style="zoom:50%;" />"#,
        )
        .unwrap();
        assert_eq!(img_spec.src, "https://example.com/a.png");
        assert_eq!(img_spec.sizing, super::pictures::ImageSizing::Zoom(0.5));
    }

    #[test]
    fn single_line_details_summary_never_leaks_closing_tag_in_preview() {
        let doc = "<details><summary>实验记录</summary>测量完成</details>\n";
        let proj = project_text(doc);
        let theme = crate::test_theme(papyrus_theme::ThemeId::PapyrusTexFl);
        let line = doc.trim_end();
        let preview_row = row(&proj, line, 0, doc.len() as u64, &base(), &theme, 16.1).unwrap();
        assert!(
            !preview_row.text.contains("</summary>"),
            "preview leaked closing summary tag: {:?}",
            preview_row.text
        );
        assert!(preview_row.text.contains("▸ 实验记录"));
        assert!(preview_row.text.contains("测量完成"));
    }
}
