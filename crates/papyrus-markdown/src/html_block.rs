//! Safe, pure-Rust HTML block and inline HTML style projector.
//!
//! Converts whitelisted HTML blocks (`<div>`, `<center>`, `<details>/<summary>`,
//! `<table>/<tr>/<th>/<td>`, `<h1>`-`<h6>`, `<blockquote>`, `<ul>/<ol>/<li>`,
//! `<img>`, `<p>`, `<figure>`, `<hr>`, `<br>`) and inline HTML tags with `style`
//! / `color` / `href` attributes into Papyrus [`ProjectedBlock`] segments and
//! [`StyleRun`]s while preserving exact source byte ranges for editing.
//!
//! Dangerous tags (`<script>`, `<style>`, `<iframe>`, `<object>`, `<embed>`)
//! have their bodies hidden in preview (never executed) and remain editable in
//! raw source mode.

use std::ops::Range;

use pulldown_cmark::{Alignment, HeadingLevel, LinkType};

use crate::Block;
use crate::projection::{LinkSpan, ProjectedBlock, Segment, SegmentKind, Style, StyleRun};

/// Parsed attributes and derived visual styles of an opening HTML tag.
#[derive(Debug, Clone)]
pub struct ParsedOpenTag {
    pub name: String,
    pub styles: Vec<Style>,
    pub href: Option<String>,
    pub src: Option<String>,
    pub alt: Option<String>,
    pub colspan: Option<u16>,
    pub rowspan: Option<u16>,
    pub self_closing: bool,
}

/// A parsed cell from a static HTML `<table>`.
#[derive(Debug, Clone, PartialEq)]
pub struct HtmlTableCell {
    pub text: String,
    pub is_header: bool,
    pub colspan: usize,
    pub rowspan: usize,
    pub align: Alignment,
}

/// A parsed static HTML `<table>` with `colspan`/`rowspan` metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct HtmlTable {
    pub rows: Vec<Vec<HtmlTableCell>>,
}

/// Parses an opening HTML tag like `<span style="color: #e11d48; font-weight: bold">`.
pub fn parse_open_tag(raw_tag: &str) -> Option<ParsedOpenTag> {
    let trimmed = raw_tag.trim();
    if !trimmed.starts_with('<') || !trimmed.ends_with('>') {
        return None;
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    if inner.starts_with('/') || inner.starts_with('!') || inner.starts_with('?') {
        return None;
    }
    let self_closing = inner.trim_end().ends_with('/');
    let inner = inner.trim_end().trim_end_matches('/').trim();
    let name_end = inner
        .find(|c: char| c.is_whitespace())
        .unwrap_or(inner.len());
    let name = inner[..name_end].to_ascii_lowercase();
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return None;
    }
    let attrs = parse_attributes(&inner[name_end..]);
    let mut styles = Vec::new();
    match name.as_str() {
        "b" | "strong" | "th" | "summary" | "dt" => styles.push(Style::Strong),
        "i" | "em" | "cite" | "var" | "figcaption" | "dfn" | "address" => {
            styles.push(Style::Emphasis)
        }
        "u" | "ins" => styles.push(Style::Underline),
        "del" | "s" | "strike" => styles.push(Style::Strikethrough),
        "mark" => styles.push(Style::Highlight),
        "sup" | "rt" => styles.push(Style::Superscript),
        "sub" => styles.push(Style::Subscript),
        "code" | "kbd" | "samp" | "tt" | "pre" => styles.push(Style::Code),
        "a" => styles.push(Style::Link),
        "blockquote" => styles.push(Style::Quote),
        "center" => styles.push(Style::AlignCenter),
        "h1" => styles.push(Style::Heading(HeadingLevel::H1)),
        "h2" => styles.push(Style::Heading(HeadingLevel::H2)),
        "h3" => styles.push(Style::Heading(HeadingLevel::H3)),
        "h4" => styles.push(Style::Heading(HeadingLevel::H4)),
        "h5" => styles.push(Style::Heading(HeadingLevel::H5)),
        "h6" => styles.push(Style::Heading(HeadingLevel::H6)),
        _ => {}
    }

    let mut href = None;
    let mut src = None;
    let mut alt = None;
    let mut colspan = None;
    let mut rowspan = None;
    for (k, v) in attrs {
        match k.as_str() {
            "href" if is_safe_url(&v) => href = Some(v),
            "src" if is_safe_url(&v) => src = Some(v),
            "alt" => alt = Some(v),
            "colspan" => {
                if let Ok(n) = v.trim().parse::<u16>()
                    && (1..=64).contains(&n)
                {
                    colspan = Some(n);
                }
            }
            "rowspan" => {
                if let Ok(n) = v.trim().parse::<u16>()
                    && (1..=64).contains(&n)
                {
                    rowspan = Some(n);
                }
            }
            "align" => match v.trim().to_ascii_lowercase().as_str() {
                "center" => styles.push(Style::AlignCenter),
                "right" => styles.push(Style::AlignRight),
                _ => {}
            },
            "color" => {
                if let Some(rgb) = parse_css_color(&v) {
                    styles.push(Style::ForegroundColor(rgb));
                }
            }
            "bgcolor" => {
                if let Some(rgb) = parse_css_color(&v) {
                    styles.push(Style::BackgroundColor(rgb));
                }
            }
            "style" => parse_inline_css(&v, &mut styles),
            _ => {}
        }
    }

    Some(ParsedOpenTag {
        name,
        styles,
        href,
        src,
        alt,
        colspan,
        rowspan,
        self_closing,
    })
}

/// Parses a closing HTML tag like `</span>` and returns the lowercase tag name.
pub fn parse_close_tag(raw_tag: &str) -> Option<String> {
    let trimmed = raw_tag.trim();
    if !trimmed.starts_with("</") || !trimmed.ends_with('>') {
        return None;
    }
    let name = trimmed[2..trimmed.len() - 1].trim().to_ascii_lowercase();
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return None;
    }
    Some(name)
}

/// Returns whether a tag name is supported for inline HTML pairing in Markdown paragraphs.
pub fn is_supported_inline_tag(name: &str) -> bool {
    matches!(
        name,
        "b" | "strong"
            | "i"
            | "em"
            | "u"
            | "ins"
            | "del"
            | "s"
            | "strike"
            | "mark"
            | "sup"
            | "sub"
            | "code"
            | "kbd"
            | "samp"
            | "tt"
            | "span"
            | "font"
            | "a"
            | "cite"
            | "var"
            | "small"
            | "big"
            | "abbr"
            | "dfn"
            | "q"
            | "time"
            | "bdi"
            | "ruby"
            | "rt"
            | "rp"
    )
}

/// Semantic boundaries shared by native projection and attribute-free HTML export.
pub fn is_static_block_tag(name: &str) -> bool {
    matches!(
        name,
        "article"
            | "section"
            | "main"
            | "header"
            | "footer"
            | "nav"
            | "aside"
            | "address"
            | "div"
            | "p"
            | "blockquote"
            | "pre"
            | "figure"
            | "figcaption"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "ul"
            | "ol"
            | "li"
            | "dl"
            | "dt"
            | "dd"
            | "details"
            | "summary"
            | "table"
            | "caption"
            | "center"
            | "tr"
    )
}

/// Returns whether `raw` starts with an `<svg>` opening tag (case-insensitive).
pub fn is_svg_html_block(raw: &str) -> bool {
    let bytes = raw.trim_start().as_bytes();
    bytes
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"<svg"))
        && bytes
            .get(4)
            .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/'))
}

/// Returns whether `raw` is a complete standalone `<svg ...>...</svg>` block
/// (case-insensitive, without imposing a size cap).
pub fn is_standalone_svg_block(raw: &str) -> bool {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    is_svg_html_block(trimmed)
        && bytes.len() >= 10
        && bytes
            .get(bytes.len() - 6..)
            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(b"</svg>"))
}

/// Projects a top-level `TagEnd::HtmlBlock` into styled segments while keeping
/// exact source byte ranges for caret mapping and raw-source editing.
pub fn project_html_block(block: &Block, source: &str) -> ProjectedBlock {
    let raw_slice = &source[block.source.start as usize..block.source.end as usize];
    let base = block.source.start;

    // Preserve SVG source verbatim on every line so live editing, selection,
    // and render fallback never hide XML tags.
    if is_svg_html_block(raw_slice) {
        let segments = if raw_slice.is_empty() {
            Vec::new()
        } else {
            vec![Segment {
                kind: SegmentKind::Text,
                source: block.source.clone(),
                display: 0..(raw_slice.len() as u32),
            }]
        };
        return ProjectedBlock::new(
            block.kind,
            block.source.clone(),
            raw_slice.to_owned(),
            segments,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
    }

    let mut display = String::with_capacity(raw_slice.len());
    let mut segments: Vec<Segment> = Vec::new();
    let mut styles: Vec<StyleRun> = Vec::new();
    let mut links: Vec<LinkSpan> = Vec::new();

    struct OpenFrame {
        name: String,
        styles: Vec<Style>,
        href: Option<String>,
        disp_start: u32,
        src_start: u64,
        item_count: usize,
    }

    let mut stack: Vec<OpenFrame> = Vec::new();
    let mut hidden_depth: Option<String> = None;
    let mut in_table_row_cells = 0usize;

    let push_hidden = |segments: &mut Vec<Segment>, disp_pos: u32, range: Range<u64>| {
        if range.is_empty() {
            return;
        }
        if let Some(last) = segments.last_mut()
            && last.kind == SegmentKind::Hidden
            && last.source.end == range.start
            && last.display.end == disp_pos
        {
            last.source.end = range.end;
            return;
        }
        segments.push(Segment {
            kind: SegmentKind::Hidden,
            source: range,
            display: disp_pos..disp_pos,
        });
    };

    let push_text = |display: &mut String,
                     segments: &mut Vec<Segment>,
                     text: &str,
                     range: Range<u64>,
                     kind: SegmentKind| {
        if text.is_empty() {
            return;
        }
        let d0 = display.len() as u32;
        display.push_str(text);
        let d1 = display.len() as u32;
        segments.push(Segment {
            kind,
            source: range,
            display: d0..d1,
        });
    };

    let bytes = raw_slice.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        // HTML comment `<!-- ... -->`
        if raw_slice[i..].starts_with("<!--") {
            let start = i;
            let end = raw_slice[i + 4..]
                .find("-->")
                .map_or(bytes.len(), |rel| i + 4 + rel + 3);
            push_hidden(
                &mut segments,
                display.len() as u32,
                (base + start as u64)..(base + end as u64),
            );
            i = end;
            continue;
        }

        if bytes[i] == b'<'
            && let Some(rel_end) = find_tag_end(&raw_slice[i..])
        {
            let tag_start = i;
            let tag_end = i + rel_end + 1;
            let tag_str = &raw_slice[tag_start..tag_end];
            let src_range = (base + tag_start as u64)..(base + tag_end as u64);
            i = tag_end;

            // Inside `<script>` / `<style>` / `<iframe>`? Skip until matching close tag.
            if let Some(ref skip_name) = hidden_depth {
                push_hidden(&mut segments, display.len() as u32, src_range);
                if parse_close_tag(tag_str).as_deref() == Some(skip_name.as_str()) {
                    hidden_depth = None;
                }
                continue;
            }

            if let Some(close_name) = parse_close_tag(tag_str) {
                if is_static_block_tag(&close_name)
                    && !display.is_empty()
                    && !display.ends_with('\n')
                    && i < raw_slice.len()
                    && !raw_slice[i..].starts_with(['\r', '\n'])
                {
                    push_text(
                        &mut display,
                        &mut segments,
                        "\n",
                        src_range.clone(),
                        SegmentKind::Replaced,
                    );
                } else {
                    push_hidden(&mut segments, display.len() as u32, src_range.clone());
                }
                if close_name == "tr" {
                    in_table_row_cells = 0;
                }
                if let Some(pos) = stack.iter().rposition(|f| f.name == close_name) {
                    let frame = stack.remove(pos);
                    let d1 = display.len() as u32;
                    if d1 > frame.disp_start {
                        for st in frame.styles {
                            styles.push(StyleRun {
                                style: st,
                                display: frame.disp_start..d1,
                            });
                        }
                        if let Some(href) = frame.href {
                            links.push(LinkSpan {
                                link_type: LinkType::Inline,
                                destination: href,
                                title: String::new(),
                                reference: String::new(),
                                is_image: false,
                                source: frame.src_start..src_range.end,
                                text_source: frame.src_start..src_range.end,
                                display: frame.disp_start..d1,
                            });
                        }
                    }
                }
                continue;
            }

            if let Some(open) = parse_open_tag(tag_str) {
                if matches!(
                    open.name.as_str(),
                    "script" | "style" | "iframe" | "object" | "embed" | "noscript"
                ) {
                    push_hidden(&mut segments, display.len() as u32, src_range);
                    if !open.self_closing {
                        hidden_depth = Some(open.name);
                    }
                    continue;
                }

                match open.name.as_str() {
                    "br" => {
                        push_text(
                            &mut display,
                            &mut segments,
                            "\n",
                            src_range,
                            SegmentKind::Replaced,
                        );
                        continue;
                    }
                    "hr" => {
                        push_text(
                            &mut display,
                            &mut segments,
                            "────────────────",
                            src_range,
                            SegmentKind::Replaced,
                        );
                        continue;
                    }
                    "img" => {
                        if let Some(src) = open.src {
                            let label = open.alt.unwrap_or_else(|| src.clone());
                            let d0 = display.len() as u32;
                            push_text(
                                &mut display,
                                &mut segments,
                                &label,
                                src_range.clone(),
                                SegmentKind::Replaced,
                            );
                            let d1 = display.len() as u32;
                            if d1 > d0 {
                                styles.push(StyleRun {
                                    style: Style::Image,
                                    display: d0..d1,
                                });
                                for st in &open.styles {
                                    styles.push(StyleRun {
                                        style: *st,
                                        display: d0..d1,
                                    });
                                }
                            }
                            links.push(LinkSpan {
                                link_type: LinkType::Inline,
                                destination: src,
                                title: label,
                                reference: String::new(),
                                is_image: true,
                                source: src_range.clone(),
                                text_source: src_range,
                                display: d0..d1,
                            });
                        } else {
                            push_hidden(&mut segments, display.len() as u32, src_range);
                        }
                        continue;
                    }
                    "summary" => {
                        push_text(
                            &mut display,
                            &mut segments,
                            "▸ ",
                            src_range.clone(),
                            SegmentKind::Replaced,
                        );
                    }
                    "li" => {
                        let marker = match stack
                            .iter_mut()
                            .rev()
                            .find(|frame| matches!(frame.name.as_str(), "ol" | "ul"))
                        {
                            Some(list) if list.name == "ol" => {
                                list.item_count += 1;
                                format!("{}. ", list.item_count)
                            }
                            _ => "• ".to_owned(),
                        };
                        push_text(
                            &mut display,
                            &mut segments,
                            &marker,
                            src_range.clone(),
                            SegmentKind::Replaced,
                        );
                    }
                    "td" | "th" => {
                        if in_table_row_cells > 0 {
                            push_text(
                                &mut display,
                                &mut segments,
                                "  │  ",
                                src_range.clone(),
                                SegmentKind::Replaced,
                            );
                        } else {
                            push_hidden(&mut segments, display.len() as u32, src_range.clone());
                        }
                        in_table_row_cells += open.colspan.unwrap_or(1) as usize;
                    }
                    "tr" => {
                        in_table_row_cells = 0;
                        push_hidden(&mut segments, display.len() as u32, src_range.clone());
                    }
                    name if is_static_block_tag(name)
                        && !display.is_empty()
                        && !display.ends_with('\n')
                        && !stack.last().is_some_and(|frame| {
                            frame.name == "li" && frame.disp_start == display.len() as u32
                        }) =>
                    {
                        push_text(
                            &mut display,
                            &mut segments,
                            "\n",
                            src_range.clone(),
                            SegmentKind::Replaced,
                        );
                    }
                    _ => {
                        push_hidden(&mut segments, display.len() as u32, src_range.clone());
                    }
                }

                if !open.self_closing && !is_void_html_element(&open.name) {
                    stack.push(OpenFrame {
                        name: open.name,
                        styles: open.styles,
                        href: open.href,
                        disp_start: display.len() as u32,
                        src_start: src_range.start,
                        item_count: 0,
                    });
                }
                continue;
            }
        }

        // Plain text run up to next `<`
        let text_start = i;
        i += utf8_char_len(bytes[i]);
        while i < bytes.len() && bytes[i] != b'<' {
            i += utf8_char_len(bytes[i]);
        }
        let text_slice = &raw_slice[text_start..i];
        let src_range = (base + text_start as u64)..(base + i as u64);
        if hidden_depth.is_some() {
            push_hidden(&mut segments, display.len() as u32, src_range);
            continue;
        }
        if text_slice.contains('&') {
            let decoded = decode_basic_entities(text_slice);
            let kind = if decoded == text_slice {
                SegmentKind::Text
            } else {
                SegmentKind::Replaced
            };
            push_text(&mut display, &mut segments, &decoded, src_range, kind);
        } else {
            push_text(
                &mut display,
                &mut segments,
                text_slice,
                src_range,
                SegmentKind::Text,
            );
        }
    }

    // Close any unclosed tags at end of block.
    let d1 = display.len() as u32;
    while let Some(frame) = stack.pop() {
        if d1 > frame.disp_start {
            for st in frame.styles {
                styles.push(StyleRun {
                    style: st,
                    display: frame.disp_start..d1,
                });
            }
        }
    }

    ProjectedBlock::new(
        block.kind,
        block.source.clone(),
        display,
        segments,
        styles,
        links,
        Vec::new(),
    )
}

/// Parses a top-level static HTML `<table>...</table>` block into structured
/// rows and cells with `colspan` / `rowspan` preserved. Dangerous elements
/// (`<script>`, `<style>`, `<iframe>`, etc.) are stripped.
pub fn parse_static_html_table(raw: &str) -> Option<HtmlTable> {
    let trimmed = raw.trim();
    if trimmed.len() > 256 * 1024 {
        return None;
    }
    let bytes = trimmed.as_bytes();
    if !bytes
        .get(..6)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"<table"))
        || !bytes
            .get(6)
            .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'>'))
    {
        return None;
    }

    let mut rows: Vec<Vec<HtmlTableCell>> = Vec::new();
    let mut current_row: Option<Vec<HtmlTableCell>> = None;
    let mut current_cell: Option<HtmlTableCell> = None;
    let mut hidden_tag: Option<String> = None;
    let mut i = 0usize;

    while i < bytes.len() {
        if trimmed[i..].starts_with("<!--") {
            i = trimmed[i + 4..]
                .find("-->")
                .map_or(bytes.len(), |rel| i + 4 + rel + 3);
            continue;
        }
        if bytes[i] == b'<'
            && let Some(rel_end) = find_tag_end(&trimmed[i..])
        {
            let tag_str = &trimmed[i..=i + rel_end];
            i += rel_end + 1;

            if let Some(ref skip) = hidden_tag {
                if parse_close_tag(tag_str).as_deref() == Some(skip.as_str()) {
                    hidden_tag = None;
                }
                continue;
            }

            if let Some(close) = parse_close_tag(tag_str) {
                match close.as_str() {
                    "td" | "th" => {
                        if let Some(mut cell) = current_cell.take() {
                            cell.text = cell.text.trim().to_owned();
                            if let Some(row) = current_row.as_mut() {
                                row.push(cell);
                            }
                        }
                    }
                    "tr" => {
                        if let Some(mut cell) = current_cell.take() {
                            cell.text = cell.text.trim().to_owned();
                            if let Some(row) = current_row.as_mut() {
                                row.push(cell);
                            }
                        }
                        if let Some(row) = current_row.take()
                            && !row.is_empty()
                        {
                            rows.push(row);
                            if rows.len() > 2000 {
                                return None;
                            }
                        }
                    }
                    "table" => break,
                    _ => {}
                }
                continue;
            }

            if let Some(open) = parse_open_tag(tag_str) {
                if matches!(
                    open.name.as_str(),
                    "script" | "style" | "iframe" | "object" | "embed" | "noscript"
                ) {
                    if !open.self_closing {
                        hidden_tag = Some(open.name);
                    }
                    continue;
                }
                match open.name.as_str() {
                    "tr" => {
                        if let Some(mut cell) = current_cell.take() {
                            cell.text = cell.text.trim().to_owned();
                            if let Some(row) = current_row.as_mut() {
                                row.push(cell);
                            }
                        }
                        if let Some(row) = current_row.take()
                            && !row.is_empty()
                        {
                            rows.push(row);
                        }
                        current_row = Some(Vec::new());
                    }
                    "td" | "th" => {
                        if let Some(mut cell) = current_cell.take() {
                            cell.text = cell.text.trim().to_owned();
                            if let Some(row) = current_row.as_mut() {
                                row.push(cell);
                            }
                        }
                        if current_row.is_none() {
                            current_row = Some(Vec::new());
                        }
                        let align = if open.styles.contains(&Style::AlignCenter) {
                            Alignment::Center
                        } else if open.styles.contains(&Style::AlignRight) {
                            Alignment::Right
                        } else {
                            Alignment::None
                        };
                        current_cell = Some(HtmlTableCell {
                            text: String::new(),
                            is_header: open.name == "th",
                            colspan: open.colspan.unwrap_or(1) as usize,
                            rowspan: open.rowspan.unwrap_or(1) as usize,
                            align,
                        });
                    }
                    "br" => {
                        if let Some(cell) = current_cell.as_mut() {
                            cell.text.push('\n');
                        }
                    }
                    _ => {}
                }
                continue;
            }
        }

        let start = i;
        i += utf8_char_len(bytes[i]);
        while i < bytes.len() && bytes[i] != b'<' {
            i += utf8_char_len(bytes[i]);
        }
        if hidden_tag.is_some() {
            continue;
        }
        if let Some(cell) = current_cell.as_mut() {
            let chunk = decode_basic_entities(&trimmed[start..i]);
            let collapsed = chunk.split_whitespace().collect::<Vec<_>>().join(" ");
            if !collapsed.is_empty() {
                if !cell.text.is_empty() && !cell.text.ends_with('\n') {
                    cell.text.push(' ');
                }
                cell.text.push_str(&collapsed);
            }
        }
    }

    if let Some(mut cell) = current_cell.take() {
        cell.text = cell.text.trim().to_owned();
        if let Some(row) = current_row.as_mut() {
            row.push(cell);
        }
    }
    if let Some(row) = current_row.take()
        && !row.is_empty()
    {
        rows.push(row);
    }

    (!rows.is_empty()).then_some(HtmlTable { rows })
}

fn is_void_html_element(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn find_tag_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 1usize;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn parse_attributes(input: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        // A stray slash cannot start an attribute. Always advance on malformed input.
        if bytes[i] == b'/' {
            i += 1;
            continue;
        }
        let k_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let key = input[k_start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            if !key.is_empty() {
                out.push((key, String::new()));
            }
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let val = if matches!(bytes.get(i), Some(b'"' | b'\'')) {
            let q = bytes[i];
            i += 1;
            let v_start = i;
            while i < bytes.len() && bytes[i] != q {
                i += 1;
            }
            let v = input[v_start..i].to_string();
            if i < bytes.len() {
                i += 1;
            }
            v
        } else {
            let v_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            input[v_start..i].to_string()
        };
        if !key.is_empty() {
            out.push((key, val));
        }
    }
    out
}

fn parse_inline_css(css: &str, styles: &mut Vec<Style>) {
    for decl in css.split(';') {
        let Some((raw_prop, raw_val)) = decl.split_once(':') else {
            continue;
        };
        let prop = raw_prop.trim().to_ascii_lowercase();
        let val = raw_val.trim().trim_end_matches("!important").trim();
        match prop.as_str() {
            "color" => {
                if let Some(rgb) = parse_css_color(val) {
                    styles.push(Style::ForegroundColor(rgb));
                }
            }
            "background-color" | "background" => {
                if let Some(rgb) = parse_css_color(val) {
                    styles.push(Style::BackgroundColor(rgb));
                }
            }
            "text-align" => match val.to_ascii_lowercase().as_str() {
                "center" => styles.push(Style::AlignCenter),
                "right" | "end" => styles.push(Style::AlignRight),
                _ => {}
            },
            "font-weight" => {
                let lower = val.to_ascii_lowercase();
                if lower == "bold"
                    || lower == "bolder"
                    || lower.parse::<u16>().is_ok_and(|w| w >= 600)
                {
                    styles.push(Style::Strong);
                }
            }
            "font-style" => {
                if matches!(val.to_ascii_lowercase().as_str(), "italic" | "oblique") {
                    styles.push(Style::Emphasis);
                }
            }
            "text-decoration" | "text-decoration-line" => {
                let lower = val.to_ascii_lowercase();
                if lower.contains("underline") {
                    styles.push(Style::Underline);
                }
                if lower.contains("line-through") {
                    styles.push(Style::Strikethrough);
                }
            }
            _ => {}
        }
    }
}

pub fn parse_css_color(raw: &str) -> Option<u32> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix('#') {
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                return Some((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b));
            }
            6 | 8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                return Some((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b));
            }
            _ => return None,
        }
    }
    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgb(")
        .or_else(|| lower.strip_prefix("rgba("))
        .and_then(|t| t.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').collect();
        if parts.len() >= 3 {
            let r = parts[0].trim().parse::<u8>().ok()?;
            let g = parts[1].trim().parse::<u8>().ok()?;
            let b = parts[2].trim().parse::<u8>().ok()?;
            return Some((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b));
        }
    }
    Some(match lower.as_str() {
        "black" => 0x000000,
        "white" => 0xFFFFFF,
        "red" => 0xDC2626,
        "crimson" => 0xDC143C,
        "darkred" => 0x8B0000,
        "tomato" => 0xFF6347,
        "coral" => 0xFF7F50,
        "orange" => 0xEA580C,
        "darkorange" => 0xFF8C00,
        "gold" => 0xEAB308,
        "yellow" => 0xFACC15,
        "green" => 0x16A34A,
        "darkgreen" => 0x006400,
        "forestgreen" => 0x228B22,
        "lime" => 0x65A30D,
        "teal" => 0x0D9488,
        "cyan" | "aqua" => 0x06B6D4,
        "blue" => 0x2563EB,
        "royalblue" => 0x4169E1,
        "steelblue" => 0x4682B4,
        "navy" => 0x1E3A8A,
        "indigo" => 0x4F46E5,
        "purple" => 0x9333EA,
        "violet" => 0x8B5CF6,
        "magenta" | "fuchsia" => 0xD946EF,
        "pink" => 0xEC4899,
        "brown" => 0x92400E,
        "gray" | "grey" => 0x6B7280,
        "darkgray" | "darkgrey" => 0x4B5563,
        "lightgray" | "lightgrey" => 0xD1D5DB,
        "silver" => 0xC0C0C0,
        _ => return None,
    })
}

fn is_safe_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    !lower.starts_with("javascript:")
        && !lower.starts_with("vbscript:")
        && !lower.starts_with("data:text/html")
}

/// Decode one layer of the named entities shared by preview and export.
pub fn decode_basic_entities(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
        .replace("&mdash;", "—")
        .replace("&ndash;", "–")
        .replace("&copy;", "©")
        .replace("&times;", "×")
        .replace("&rarr;", "→")
        .replace("&larr;", "←")
        .replace("&amp;", "&")
}

#[inline]
fn utf8_char_len(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first < 0xE0 {
        2
    } else if first < 0xF0 {
        3
    } else {
        4
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BlockKind, parse};
    use papyrus_core::Document;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn malformed_slashes_do_not_stall_attribute_scanning() {
        let tag = parse_open_tag(r#"<img / / alt="中文" // src="art.png">"#).unwrap();
        assert_eq!(tag.alt.as_deref(), Some("中文"));
        assert_eq!(tag.src.as_deref(), Some("art.png"));
    }

    #[test]
    fn semantic_blocks_preserve_numbering_styles_and_source_offsets() {
        let md = "<article><h2>标题</h2><blockquote>引文<br>续行</blockquote><ol><li>甲<ul><li>子</li></ul></li><li><p>乙</p></li></ol><dl><dt>术语</dt><dd>释义</dd></dl></article>";
        let doc = Document::new(md);
        let parsed = parse(&doc.snapshot(), &AtomicBool::new(false)).unwrap();
        let block = project_html_block(&parsed.blocks[0], md);
        assert_eq!(
            block.display().trim_end(),
            "标题\n引文\n续行\n1. 甲\n• 子\n2. 乙\n术语\n释义"
        );
        for (style, value) in [(Style::Quote, "引文\n续行"), (Style::Strong, "术语")] {
            assert!(block.styles().iter().any(|run| {
                run.style == style
                    && block.display()[run.display.start as usize..run.display.end as usize]
                        .trim_end()
                        == value
            }));
        }
        let mut offset = 0;
        for segment in block.segments() {
            assert_eq!(segment.source.start, offset);
            offset = segment.source.end;
        }
        assert_eq!(offset, md.len() as u64);
    }

    #[test]
    fn invalid_multibyte_color_is_ignored() {
        assert_eq!(parse_css_color("#中"), None);
        assert_eq!(parse_css_color("#a中bb"), None);
    }

    #[test]
    fn inline_css_and_color_parsing() {
        let tag = parse_open_tag(r#"<span style="color: #e11d48; background-color: rgb(255, 240, 200); font-weight: bold; text-align: center">"#).unwrap();
        assert_eq!(tag.name, "span");
        assert!(tag.styles.contains(&Style::ForegroundColor(0xE11D48)));
        assert!(tag.styles.contains(&Style::BackgroundColor(0xFFF0C8)));
        assert!(tag.styles.contains(&Style::Strong));
        assert!(tag.styles.contains(&Style::AlignCenter));
    }

    #[test]
    fn summary_separates_following_text_and_preserves_source() {
        let md = "<details><summary>记录</summary>测量完成</details>";
        let doc = Document::new(md);
        let parsed = parse(&doc.snapshot(), &AtomicBool::new(false)).unwrap();
        let block = project_html_block(&parsed.blocks[0], md);
        assert!(block.display().contains("记录\n测量完成"));
        let split = block
            .segments()
            .find(|seg| &md[seg.source.start as usize..seg.source.end as usize] == "</summary>")
            .unwrap();
        assert_eq!(
            &block.display()[split.display.start as usize..split.display.end as usize],
            "\n"
        );
    }

    #[test]
    fn html_block_projects_details_table_img_and_hides_scripts() {
        let md = "<details><summary>标题</summary>\n正文 <span style=\"color: red\">重点</span>\n</details>\n\n<script>alert(1)</script>\n\n<div align=\"center\"><img src=\"a.png\" alt=\"图\" width=\"200\"></div>\n";
        let doc = Document::new(md);
        let snap = doc.snapshot();
        let parsed = parse(&snap, &AtomicBool::new(false)).unwrap();
        let html_blocks: Vec<_> = parsed
            .blocks
            .iter()
            .filter(|b| b.kind == BlockKind::Container(pulldown_cmark::TagEnd::HtmlBlock))
            .collect();
        assert_eq!(html_blocks.len(), 3);

        let p0 = project_html_block(html_blocks[0], md);
        assert!(p0.display().contains("▸ 标题"));
        assert!(p0.display().contains("重点"));
        assert!(
            p0.styles()
                .iter()
                .any(|s| s.style == Style::ForegroundColor(0xDC2626))
        );

        let p1 = project_html_block(html_blocks[1], md);
        assert!(p1.display().trim().is_empty());

        let p2 = project_html_block(html_blocks[2], md);
        let p2_links: Vec<_> = p2.links().collect();
        assert_eq!(p2_links.len(), 1);
        assert!(p2_links[0].is_image);
        assert_eq!(p2_links[0].destination, "a.png");
    }
}
