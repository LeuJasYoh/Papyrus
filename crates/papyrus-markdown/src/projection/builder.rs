//! Per-block event walker that builds a [`ProjectedBlock`] from parsed events.

use super::{
    InlineSpan, LinkSpan, ProjectedBlock, Segment, SegmentKind, Style, StyleRun, invalid,
    malformed, raw, raw_block,
};
use crate::{Block, BlockKind, SourceEvent};
use pulldown_cmark::{Event, HeadingLevel, LinkType, Tag, TagEnd};
use std::io;
use std::ops::Range;

/// Whether a tag can be handled by the transforming walk. Anything else makes
/// the whole block fall back to a verbatim source projection.
fn supported_tag(tag: &Tag<'_>) -> bool {
    matches!(
        tag,
        Tag::Paragraph
            | Tag::Heading { .. }
            | Tag::BlockQuote(_)
            | Tag::CodeBlock(_)
            | Tag::List(_)
            | Tag::Item
            | Tag::FootnoteDefinition(_)
            | Tag::Emphasis
            | Tag::Strong
            | Tag::Strikethrough
            | Tag::Superscript
            | Tag::Subscript
            | Tag::Link { .. }
            | Tag::Image { .. }
    )
}

pub(super) fn project_block(
    block: &Block,
    events: &[SourceEvent],
    source: &str,
    dialect: &papyrus_config::DialectOptions,
) -> io::Result<ProjectedBlock> {
    if block.kind == BlockKind::Container(TagEnd::HtmlBlock) {
        if crate::html_block::is_svg_html_block(raw(source, &block.source)) {
            return Ok(raw_block(block, source));
        }
        return Ok(crate::html_block::project_html_block(block, source));
    }
    if block.kind == BlockKind::Container(TagEnd::Paragraph)
        && crate::html_block::is_standalone_svg_block(raw(source, &block.source))
    {
        return Ok(raw_block(block, source));
    }
    let walkable = matches!(
        block.kind,
        BlockKind::Container(TagEnd::Heading(_))
            | BlockKind::Container(TagEnd::Paragraph)
            | BlockKind::Container(TagEnd::BlockQuote(_))
            | BlockKind::Container(TagEnd::List(_))
            | BlockKind::Container(TagEnd::CodeBlock)
            | BlockKind::Container(TagEnd::FootnoteDefinition)
    ) && events.iter().all(|event| match &event.event {
        Event::Start(tag) => supported_tag(tag),
        _ => true,
    });

    if !walkable {
        return Ok(raw_block(block, source));
    }

    let mut builder = BlockBuilder::new(block, source, dialect);
    builder.walk(events)?;
    builder.finish()
}

type MatchedInlineHtml = (Vec<Option<(Vec<Style>, Option<String>)>>, Vec<bool>);

fn match_inline_html_tags(events: &[SourceEvent]) -> MatchedInlineHtml {
    // Only HTML needs per-event matching state. Unpaired tags stay literal.
    let html_len = if events
        .iter()
        .any(|e| matches!(e.event, Event::InlineHtml(_)))
    {
        events.len()
    } else {
        0
    };
    let mut matched_open: Vec<Option<(Vec<Style>, Option<String>)>> = vec![None; html_len];
    let mut matched_close: Vec<bool> = vec![false; html_len];
    let mut tag_stacks: Vec<(String, usize)> = Vec::new();
    for (idx, event) in events[..html_len].iter().enumerate() {
        if let Event::InlineHtml(tag) = &event.event {
            if let Some(open) = crate::html_block::parse_open_tag(tag) {
                if !open.self_closing && crate::html_block::is_supported_inline_tag(&open.name) {
                    tag_stacks.push((open.name, idx));
                    matched_open[idx] = Some((open.styles, open.href));
                }
            } else if let Some(close_name) = crate::html_block::parse_close_tag(tag)
                && let Some(pos) = tag_stacks.iter().rposition(|(n, _)| *n == close_name)
            {
                let (_, open_idx) = tag_stacks.remove(pos);
                if matched_open[open_idx].is_some() {
                    matched_close[idx] = true;
                }
            }
        }
    }
    // Clear unmatched open tags so they stay literal source.
    for (_, open_idx) in tag_stacks {
        matched_open[open_idx] = None;
    }
    (matched_open, matched_close)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InlineKind {
    Emphasis,
    Strong,
    Strikethrough,
    Superscript,
    Subscript,
    Link,
    Image,
}

impl InlineKind {
    fn style(self) -> Style {
        match self {
            InlineKind::Emphasis => Style::Emphasis,
            InlineKind::Strong => Style::Strong,
            InlineKind::Strikethrough => Style::Strikethrough,
            InlineKind::Superscript => Style::Superscript,
            InlineKind::Subscript => Style::Subscript,
            InlineKind::Link => Style::Link,
            InlineKind::Image => Style::Image,
        }
    }
}

struct LinkMeta {
    link_type: LinkType,
    destination: String,
    title: String,
    reference: String,
    is_image: bool,
}

struct InlineFrame {
    kind: InlineKind,
    source_start: u64,
    display_start: u32,
    depth: usize,
    first_content: Option<u64>,
    last_content_end: Option<u64>,
    link: Option<LinkMeta>,
}

enum Frame {
    Heading {
        level: HeadingLevel,
        display_start: u32,
    },
    Quote {
        display_start: u32,
        alert: Option<pulldown_cmark::BlockQuoteKind>,
    },
    CodeBlock {
        display_start: u32,
    },
    Paragraph,
    List {
        ordered: bool,
        next: u64,
    },
    Item,
    Inline(InlineFrame),
}

struct BlockBuilder<'a> {
    block: &'a Block,
    source: &'a str,
    dialect: &'a papyrus_config::DialectOptions,
    src: u64,
    display: String,
    segments: Vec<Segment>,
    styles: Vec<StyleRun>,
    links: Vec<LinkSpan>,
    inlines: Vec<InlineSpan>,
    stack: Vec<Frame>,
}

impl<'a> BlockBuilder<'a> {
    fn new(block: &'a Block, source: &'a str, dialect: &'a papyrus_config::DialectOptions) -> Self {
        Self {
            block,
            source,
            dialect,
            src: block.source.start,
            display: String::with_capacity(
                (block.source.end - block.source.start).min(1024) as usize
            ),
            segments: Vec::with_capacity(block.events.len().min(32)),
            styles: Vec::new(),
            links: Vec::new(),
            inlines: Vec::new(),
            stack: Vec::new(),
        }
    }

    fn disp(&self) -> u32 {
        self.display.len() as u32
    }

    fn inline_depth(&self) -> usize {
        self.stack
            .iter()
            .filter(|frame| matches!(frame, Frame::Inline(_)))
            .count()
    }

    /// Emit a hidden segment for the source gap up to `target`.
    fn hidden_to(&mut self, target: u64) {
        if self.src < target {
            let d = self.disp();
            self.segments.push(Segment {
                kind: SegmentKind::Hidden,
                source: self.src..target,
                display: d..d,
            });
            self.src = target;
        }
    }

    /// Record visible content for every open inline frame (delimiter bounds).
    fn note_content(&mut self, start: u64, end: u64) {
        for frame in &mut self.stack {
            if let Frame::Inline(inline) = frame {
                if inline.first_content.is_none() {
                    inline.first_content = Some(start);
                }
                inline.last_content_end = Some(end);
            }
        }
    }

    /// Append visible content mapped from a source range, hiding any gap before
    /// it. `kind` is `Text` when the display equals the raw source, else the
    /// caller-supplied replacement/image kind.
    fn emit_content(&mut self, content: &str, source: Range<u64>, kind: SegmentKind) {
        self.hidden_to(source.start);
        let dstart = self.disp();
        self.display.push_str(content);
        let dend = self.disp();
        self.segments.push(Segment {
            kind,
            source: source.clone(),
            display: dstart..dend,
        });
        self.src = source.end;
        self.note_content(source.start, source.end);
    }

    /// Append generated display text (bullets, checkboxes, separators) with an
    /// empty source range at the current source cursor.
    fn emit_generated(&mut self, content: &str) {
        let at = self.src;
        let dstart = self.disp();
        self.display.push_str(content);
        let dend = self.disp();
        self.segments.push(Segment {
            kind: SegmentKind::Generated,
            source: at..at,
            display: dstart..dend,
        });
    }

    fn inside_code_block(&self) -> bool {
        self.stack
            .iter()
            .any(|f| matches!(f, Frame::CodeBlock { .. }))
    }

    fn inside_link(&self) -> bool {
        self.stack.iter().any(|f| {
            matches!(
                f,
                Frame::Inline(InlineFrame {
                    kind: InlineKind::Link | InlineKind::Image,
                    ..
                })
            )
        })
    }

    fn emit_text_event(&mut self, content: &str, source: Range<u64>) {
        if content == raw(self.source, &source) && !self.inside_code_block() {
            let exts = crate::dialect_scan::scan_text_extensions(
                content,
                self.dialect,
                self.inside_link(),
            );
            if !exts.is_empty() {
                let mut cursor = 0usize;
                let base_src = source.start;
                let depth = self.inline_depth() + 1;
                for m in exts {
                    if m.full.start > cursor {
                        let piece = &content[cursor..m.full.start];
                        let r = base_src + cursor as u64..base_src + m.full.start as u64;
                        self.emit_content(piece, r, SegmentKind::Text);
                    }
                    let full_src = base_src + m.full.start as u64..base_src + m.full.end as u64;
                    let inner_src = base_src + m.inner.start as u64..base_src + m.inner.end as u64;
                    match m.kind {
                        crate::dialect_scan::InlineExtKind::Strikethrough
                        | crate::dialect_scan::InlineExtKind::Subscript
                        | crate::dialect_scan::InlineExtKind::Superscript
                        | crate::dialect_scan::InlineExtKind::Highlight => {
                            let style = match m.kind {
                                crate::dialect_scan::InlineExtKind::Strikethrough => {
                                    Style::Strikethrough
                                }
                                crate::dialect_scan::InlineExtKind::Subscript => Style::Subscript,
                                crate::dialect_scan::InlineExtKind::Superscript => {
                                    Style::Superscript
                                }
                                _ => Style::Highlight,
                            };
                            self.emit_content(
                                "",
                                full_src.start..inner_src.start,
                                SegmentKind::Hidden,
                            );
                            let dstart = self.disp();
                            self.emit_content(
                                &content[m.inner.clone()],
                                inner_src.clone(),
                                SegmentKind::Text,
                            );
                            let dend = self.disp();
                            self.emit_content("", inner_src.end..full_src.end, SegmentKind::Hidden);
                            if dend > dstart {
                                self.styles.push(StyleRun {
                                    style,
                                    display: dstart..dend,
                                });
                            }
                            self.inlines.push(InlineSpan {
                                style,
                                source: full_src.clone(),
                                display: dstart..dend,
                                open_delimiter: full_src.start..inner_src.start,
                                close_delimiter: inner_src.end..full_src.end,
                                depth,
                            });
                        }
                        crate::dialect_scan::InlineExtKind::AutoLink => {
                            let dstart = self.disp();
                            let url = &content[m.full.clone()];
                            self.emit_content(url, full_src.clone(), SegmentKind::Text);
                            let dend = self.disp();
                            self.styles.push(StyleRun {
                                style: Style::Link,
                                display: dstart..dend,
                            });
                            self.links.push(LinkSpan {
                                link_type: LinkType::Autolink,
                                destination: url.to_string(),
                                title: String::new(),
                                reference: String::new(),
                                source: full_src.clone(),
                                text_source: full_src,
                                display: dstart..dend,
                                is_image: false,
                            });
                        }
                        crate::dialect_scan::InlineExtKind::Emoji(glyph) => {
                            self.emit_content(glyph, full_src, SegmentKind::Replaced);
                        }
                    }
                    cursor = m.full.end;
                }
                if cursor < content.len() {
                    let piece = &content[cursor..];
                    let r = base_src + cursor as u64..source.end;
                    self.emit_content(piece, r, SegmentKind::Text);
                }
                return;
            }
        }
        let kind = if content == raw(self.source, &source) {
            SegmentKind::Text
        } else {
            SegmentKind::Replaced
        };
        self.emit_content(content, source, kind);
    }

    fn emit_code_span(&mut self, content: &str, source: Range<u64>) {
        let text = raw(self.source, &source);
        let open = text.len() - text.trim_start_matches('`').len();
        let close = text.len() - text.trim_end_matches('`').len();
        let open_end = source.start + open as u64;
        let close_start = source.end - close as u64;
        let depth = self.inline_depth() + 1;
        let dstart = self.disp();
        // Opening backticks are hidden.
        self.emit_content("", source.start..open_end, SegmentKind::Hidden);
        // Inner content (may be trimmed/normalized relative to the raw source).
        let inner_kind = if content == raw(self.source, &(open_end..close_start)) {
            SegmentKind::Text
        } else {
            SegmentKind::Replaced
        };
        self.emit_content(content, open_end..close_start, inner_kind);
        let dend = self.disp();
        // Closing backticks are hidden.
        self.emit_content("", close_start..source.end, SegmentKind::Hidden);
        self.styles.push(StyleRun {
            style: Style::Code,
            display: dstart..dend,
        });
        self.inlines.push(InlineSpan {
            style: Style::Code,
            source: source.clone(),
            display: dstart..dend,
            open_delimiter: source.start..open_end,
            close_delimiter: close_start..source.end,
            depth,
        });
    }

    fn emit_break(&mut self, source: Range<u64>) {
        // Both soft and hard breaks render as a single line break in the
        // preview; the original line ending (LF or CRLF, plus any hard-break
        // marker) stays recorded in the source range.
        self.emit_content("\n", source, SegmentKind::Replaced);
    }

    fn emit_task_marker(&mut self, checked: bool, source: Range<u64>) {
        self.hidden_to(source.start);
        let glyph = if checked { "☑ " } else { "☐ " };
        let dstart = self.disp();
        self.display.push_str(glyph);
        let dend = self.disp();
        self.segments.push(Segment {
            kind: SegmentKind::Generated,
            source: source.clone(),
            display: dstart..dend,
        });
        self.src = source.end;
    }

    fn start_item(&mut self) {
        if self.disp() > 0 {
            self.emit_generated("\n");
        }
        let (ordered, next) = self
            .stack
            .iter_mut()
            .rev()
            .find_map(|frame| match frame {
                Frame::List { ordered, next } => Some((*ordered, next)),
                _ => None,
            })
            .map(|(ordered, next)| {
                let value = *next;
                *next += 1;
                (ordered, value)
            })
            .unwrap_or((false, 1));
        let bullet = if ordered {
            format!("{next}. ")
        } else {
            "• ".to_owned()
        };
        self.emit_generated(&bullet);
        self.stack.push(Frame::Item);
    }

    fn push_inline(&mut self, kind: InlineKind, source_start: u64, link: Option<LinkMeta>) {
        let depth = self.inline_depth() + 1;
        self.stack.push(Frame::Inline(InlineFrame {
            kind,
            source_start,
            display_start: self.disp(),
            depth,
            first_content: None,
            last_content_end: None,
            link,
        }));
    }

    fn start_tag(&mut self, tag: &Tag<'_>, source_start: u64) {
        match tag {
            Tag::Heading { level, .. } => self.stack.push(Frame::Heading {
                level: *level,
                display_start: self.disp(),
            }),
            Tag::Paragraph => self.stack.push(Frame::Paragraph),
            Tag::BlockQuote(kind) => self.stack.push(Frame::Quote {
                display_start: self.disp(),
                alert: *kind,
            }),
            Tag::CodeBlock(_) => self.stack.push(Frame::CodeBlock {
                display_start: self.disp(),
            }),
            Tag::List(number) => self.stack.push(Frame::List {
                ordered: number.is_some(),
                next: number.unwrap_or(1),
            }),
            Tag::Item => {
                self.hidden_to(source_start);
                self.start_item();
            }
            Tag::FootnoteDefinition(_) => {
                self.hidden_to(source_start);
                let tail = &self.source[source_start as usize..self.block.source.end as usize];
                if let Some(close_idx) = tail.find("]:")
                    && !tail[..close_idx].contains(['\r', '\n'])
                {
                    let mut prefix_len = close_idx + 2;
                    if tail.as_bytes().get(prefix_len) == Some(&b' ') {
                        prefix_len += 1;
                    }
                    let dstart = self.disp();
                    self.emit_content(
                        &tail[..prefix_len],
                        source_start..source_start + prefix_len as u64,
                        SegmentKind::Text,
                    );
                    let dend = self.disp();
                    if dend > dstart {
                        self.styles.push(StyleRun {
                            style: Style::Superscript,
                            display: dstart..dend,
                        });
                    }
                }
                self.stack.push(Frame::Paragraph);
            }
            Tag::Emphasis => self.push_inline(InlineKind::Emphasis, source_start, None),
            Tag::Strong => self.push_inline(InlineKind::Strong, source_start, None),
            Tag::Strikethrough => self.push_inline(InlineKind::Strikethrough, source_start, None),
            Tag::Superscript => self.push_inline(InlineKind::Superscript, source_start, None),
            Tag::Subscript => self.push_inline(InlineKind::Subscript, source_start, None),
            Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            } => self.push_inline(
                InlineKind::Link,
                source_start,
                Some(LinkMeta {
                    link_type: *link_type,
                    destination: dest_url.to_string(),
                    title: title.to_string(),
                    reference: id.to_string(),
                    is_image: false,
                }),
            ),
            Tag::Image {
                link_type,
                dest_url,
                title,
                id,
            } => self.push_inline(
                InlineKind::Image,
                source_start,
                Some(LinkMeta {
                    link_type: *link_type,
                    destination: dest_url.to_string(),
                    title: title.to_string(),
                    reference: id.to_string(),
                    is_image: true,
                }),
            ),
            // Unsupported tags never reach the walk (pre-scanned); keep source.
            _ => self.stack.push(Frame::Paragraph),
        }
    }

    fn end_inline(&mut self, frame: InlineFrame, mut source_end: u64) {
        if frame
            .link
            .as_ref()
            .is_some_and(|meta| meta.link_type == LinkType::Collapsed)
            && source_end + 2 <= self.block.source.end
            && self
                .source
                .get(source_end as usize..source_end as usize + 2)
                == Some("[]")
        {
            source_end += 2;
        }
        let display_end = self.disp();
        let display = frame.display_start..display_end;
        let open_delimiter = frame.source_start..frame.first_content.unwrap_or(frame.source_start);
        let close_delimiter = frame.last_content_end.unwrap_or(source_end)..source_end;
        let style = frame.kind.style();
        self.styles.push(StyleRun {
            style,
            display: display.clone(),
        });
        self.inlines.push(InlineSpan {
            style,
            source: frame.source_start..source_end,
            display: display.clone(),
            open_delimiter,
            close_delimiter,
            depth: frame.depth,
        });
        if let Some(meta) = frame.link {
            let text_source = frame.first_content.unwrap_or(frame.source_start)
                ..frame.last_content_end.unwrap_or(frame.source_start);
            self.links.push(LinkSpan {
                link_type: meta.link_type,
                destination: meta.destination,
                title: meta.title,
                reference: meta.reference,
                source: frame.source_start..source_end,
                text_source,
                display,
                is_image: meta.is_image,
            });
        }
    }

    fn end_tag(&mut self, _tag_end: &TagEnd, source_end: u64) {
        let frame = match self.stack.pop() {
            Some(frame) => frame,
            None => return,
        };
        let display_end = self.disp();
        match frame {
            Frame::Heading {
                level,
                display_start,
            } => self.styles.push(StyleRun {
                style: Style::Heading(level),
                display: display_start..display_end,
            }),
            Frame::Quote {
                display_start,
                alert,
            } => self.styles.push(StyleRun {
                style: match alert {
                    Some(kind) => Style::Alert(kind),
                    None => Style::Quote,
                },
                display: display_start..display_end,
            }),
            Frame::CodeBlock { display_start } => self.styles.push(StyleRun {
                style: Style::CodeBlock,
                display: display_start..display_end,
            }),
            Frame::Inline(inline) => self.end_inline(inline, source_end),
            Frame::Paragraph | Frame::List { .. } | Frame::Item => {}
        }
    }

    fn walk(&mut self, events: &[SourceEvent]) -> io::Result<()> {
        let (mut matched_open, matched_close) = match_inline_html_tags(events);
        type ActiveHtmlEntry = (Vec<Style>, Option<String>, Range<u64>, u32);
        let mut active_html: Vec<ActiveHtmlEntry> = Vec::new();

        // Pre-pair cross-event `==...==` highlights (e.g. spanning bold or inline math)
        // within the same inline container so opening/closing delimiters hide cleanly
        // and every nested visual run receives `Style::Highlight`.
        let cross_hl_markers = if self.dialect.enable_highlight {
            let mut texts: Vec<Option<&str>> = Vec::with_capacity(events.len());
            let mut breaks: Vec<bool> = Vec::with_capacity(events.len());
            let mut in_code = 0usize;
            for ev in events {
                match &ev.event {
                    Event::Start(Tag::CodeBlock(_)) => {
                        in_code += 1;
                        texts.push(None);
                        breaks.push(true);
                    }
                    Event::End(TagEnd::CodeBlock) => {
                        in_code = in_code.saturating_sub(1);
                        texts.push(None);
                        breaks.push(true);
                    }
                    Event::Text(content)
                        if in_code == 0 && content.as_ref() == raw(self.source, &ev.source) =>
                    {
                        texts.push(Some(content.as_ref()));
                        breaks.push(false);
                    }
                    Event::Start(
                        Tag::Paragraph
                        | Tag::Heading { .. }
                        | Tag::BlockQuote(_)
                        | Tag::List(_)
                        | Tag::Item
                        | Tag::Table(_)
                        | Tag::TableHead
                        | Tag::TableRow
                        | Tag::TableCell
                        | Tag::FootnoteDefinition(_)
                        | Tag::HtmlBlock
                        | Tag::MetadataBlock(_),
                    )
                    | Event::End(
                        TagEnd::Paragraph
                        | TagEnd::Heading(_)
                        | TagEnd::BlockQuote(_)
                        | TagEnd::List(_)
                        | TagEnd::Item
                        | TagEnd::Table
                        | TagEnd::TableHead
                        | TagEnd::TableRow
                        | TagEnd::TableCell
                        | TagEnd::FootnoteDefinition
                        | TagEnd::HtmlBlock
                        | TagEnd::MetadataBlock(_),
                    )
                    | Event::Rule => {
                        texts.push(None);
                        breaks.push(true);
                    }
                    _ => {
                        texts.push(None);
                        breaks.push(false);
                    }
                }
            }
            let pairs = crate::dialect_scan::find_cross_event_highlight_pairs(&texts, &breaks);
            let mut map: std::collections::BTreeMap<usize, Vec<(usize, bool)>> =
                std::collections::BTreeMap::new();
            for (oi, ob, ci, cb) in pairs {
                map.entry(oi).or_default().push((ob, true));
                map.entry(ci).or_default().push((cb, false));
            }
            for list in map.values_mut() {
                list.sort_by_key(|(pos, _)| *pos);
            }
            map
        } else {
            std::collections::BTreeMap::new()
        };
        let mut active_cross_hl: Option<(u64, u32, usize)> = None;

        for (idx, event) in events.iter().enumerate() {
            let range = &event.source;
            if range.start > range.end
                || range.end > self.source.len() as u64
                || !self.source.is_char_boundary(range.start as usize)
                || !self.source.is_char_boundary(range.end as usize)
            {
                return Err(malformed(
                    "projection event source range is outside the document or inside a UTF-8 character",
                ));
            }
            match &event.event {
                Event::Start(tag) => self.start_tag(tag, range.start),
                Event::End(tag_end) => self.end_tag(tag_end, range.end),
                Event::Text(content) => {
                    if let Some(ev_markers) = cross_hl_markers.get(&idx) {
                        let mut cursor = 0usize;
                        for &(pos, is_open) in ev_markers {
                            if pos > cursor {
                                self.emit_text_event(
                                    &content[cursor..pos],
                                    range.start + cursor as u64..range.start + pos as u64,
                                );
                            }
                            let delim_src = range.start + pos as u64..range.start + pos as u64 + 2;
                            self.emit_content("", delim_src.clone(), SegmentKind::Hidden);
                            if is_open {
                                active_cross_hl =
                                    Some((delim_src.start, self.disp(), self.inline_depth() + 1));
                            } else if let Some((open_src, dstart, depth)) = active_cross_hl.take() {
                                let dend = self.disp();
                                if dend > dstart {
                                    self.styles.push(StyleRun {
                                        style: Style::Highlight,
                                        display: dstart..dend,
                                    });
                                }
                                self.inlines.push(InlineSpan {
                                    style: Style::Highlight,
                                    source: open_src..delim_src.end,
                                    display: dstart..dend,
                                    open_delimiter: open_src..open_src + 2,
                                    close_delimiter: delim_src,
                                    depth,
                                });
                            }
                            cursor = pos + 2;
                        }
                        if cursor < content.len() {
                            self.emit_text_event(
                                &content[cursor..],
                                range.start + cursor as u64..range.end,
                            );
                        }
                    } else {
                        self.emit_text_event(content, range.clone());
                    }
                }
                Event::Code(content) => self.emit_code_span(content, range.clone()),
                Event::SoftBreak | Event::HardBreak => self.emit_break(range.clone()),
                Event::TaskListMarker(checked) => self.emit_task_marker(*checked, range.clone()),
                Event::InlineHtml(tag) => {
                    let lower = tag.trim().to_ascii_lowercase();
                    if let Some((styles_vec, href)) = matched_open[idx].take() {
                        self.hidden_to(range.end);
                        active_html.push((styles_vec, href, range.clone(), self.disp()));
                    } else if matched_close[idx]
                        && let Some((styles_vec, href, open_delim, disp_start)) = active_html.pop()
                    {
                        let disp_end = self.disp();
                        self.hidden_to(range.end);
                        if disp_end > disp_start {
                            for st in &styles_vec {
                                self.styles.push(StyleRun {
                                    style: *st,
                                    display: disp_start..disp_end,
                                });
                            }
                            if let Some(dest) = href {
                                self.links.push(LinkSpan {
                                    link_type: LinkType::Inline,
                                    destination: dest,
                                    title: String::new(),
                                    reference: String::new(),
                                    is_image: false,
                                    source: open_delim.start..range.end,
                                    text_source: open_delim.end..range.start,
                                    display: disp_start..disp_end,
                                });
                            }
                        }
                        if let Some(&primary) = styles_vec.first() {
                            self.inlines.push(InlineSpan {
                                style: primary,
                                source: open_delim.start..range.end,
                                display: disp_start..disp_end,
                                open_delimiter: open_delim,
                                close_delimiter: range.clone(),
                                depth: (active_html.len() + 1) as _,
                            });
                        }
                    } else if lower == "<br>" || lower == "<br/>" || lower == "<br />" {
                        self.emit_content(" ", range.clone(), SegmentKind::Replaced);
                    } else if let Some(open) = crate::html_block::parse_open_tag(tag)
                        && open.name == "img"
                        && let Some(src) = open.src
                    {
                        let label = open.alt.unwrap_or_else(|| src.clone());
                        let d0 = self.disp();
                        self.emit_content(&label, range.clone(), SegmentKind::Replaced);
                        let d1 = self.disp();
                        if d1 > d0 {
                            self.styles.push(StyleRun {
                                style: Style::Image,
                                display: d0..d1,
                            });
                        }
                        self.links.push(LinkSpan {
                            link_type: LinkType::Inline,
                            destination: src,
                            title: label,
                            reference: String::new(),
                            is_image: true,
                            source: range.clone(),
                            text_source: range.clone(),
                            display: d0..d1,
                        });
                    } else {
                        let text = raw(self.source, range);
                        self.emit_content(text, range.clone(), SegmentKind::Text);
                    }
                }
                // Inline math is preserved as literal source; footnote refs get superscript accent.
                Event::InlineMath(_) => {
                    let text = raw(self.source, range);
                    self.emit_content(text, range.clone(), SegmentKind::Text);
                }
                Event::FootnoteReference(_) => {
                    let dstart = self.disp();
                    let text = raw(self.source, range);
                    self.emit_content(text, range.clone(), SegmentKind::Text);
                    let dend = self.disp();
                    if dend > dstart {
                        self.styles.push(StyleRun {
                            style: Style::Superscript,
                            display: dstart..dend,
                        });
                    }
                }
                Event::Html(_) => {
                    let text = raw(self.source, range);
                    self.emit_content(text, range.clone(), SegmentKind::Text);
                }
                Event::DisplayMath(_) => {
                    let text = raw(self.source, range);
                    self.emit_content(text, range.clone(), SegmentKind::Text);
                }
                Event::Rule => {
                    let text = raw(self.source, range);
                    self.emit_content(text, range.clone(), SegmentKind::Text);
                }
            }
        }
        Ok(())
    }

    fn finish(mut self) -> io::Result<ProjectedBlock> {
        self.hidden_to(self.block.source.end);
        if self.display.len() > u32::MAX as usize {
            return Err(invalid(
                "projected block display exceeds the u32 local-offset limit",
            ));
        }
        Ok(ProjectedBlock::new(
            self.block.kind,
            self.block.source.clone(),
            self.display,
            self.segments,
            self.styles,
            self.links,
            self.inlines,
        ))
    }
}
