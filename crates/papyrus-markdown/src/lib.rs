//! Source-ranged Markdown parsing for immutable document snapshots.
//!
//! The parser is a pure, full-document pass over a frozen [`Snapshot`]. It
//! keeps pulldown-cmark's raw byte offsets so every event, block and reference
//! definition can be mapped back to the original source. Large snapshots are
//! rejected instead of being read in full.

use papyrus_core::{LARGE_THRESHOLD, Snapshot};
use pulldown_cmark::{Event, Options, Parser, RefDefs, TagEnd};
use std::io;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static NEXT_BLOCK_ID: AtomicU64 = AtomicU64::new(1);

/// Stable identity for a top-level Markdown block, preserved across unchanged
/// blocks during incremental reparsing to key layout and media caches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockId(pub u64);

pub(crate) fn next_block_id() -> BlockId {
    BlockId(NEXT_BLOCK_ID.fetch_add(1, Ordering::Relaxed))
}

pub mod dialect_scan;
pub mod equations;
pub mod html_block;
pub mod incremental;
pub mod math_input;
pub mod projection;
pub mod table;

pub use equations::{MathDiagnostic, MathDiagnosticKind, macro_only_names};

pub use projection::{
    InlineSpan, LinkSpan, ProjectedBlock, Projection, Segment, SegmentKind, Style, StyleRun,
    project,
};

/// A parser event together with its exact range in the original source.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceEvent {
    pub source: Range<u64>,
    pub event: Event<'static>,
}

/// The syntactic role of a top-level source block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    /// A top-level container delimited by matching Start/End events.
    Container(TagEnd),
    /// A top-level horizontal rule.
    Rule,
    /// A top-level display math event (only when math parsing is enabled).
    DisplayMath,
    /// Any other top-level leaf event.
    Other,
    /// Original bytes not covered by any event (whitespace, definitions, ...).
    SourceGap,
}

/// A top-level block or gap in the original source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub source: Range<u64>,
    pub events: Range<usize>,
    pub kind: BlockKind,
}

/// A link reference definition with its raw source span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceDefinition {
    pub label: String,
    pub destination: String,
    pub title: Option<String>,
    pub source: Range<u64>,
}

/// Result of a full Markdown parse bound to one immutable snapshot.
#[derive(Debug, Clone)]
pub struct ParsedDocument {
    pub version: u64,
    pub content_id: u64,
    pub source_len: u64,
    pub options_fingerprint: u64,
    pub events: Vec<SourceEvent>,
    pub blocks: Vec<Block>,
    pub block_ids: Vec<BlockId>,
    pub references: Vec<ReferenceDefinition>,
    pub math_diagnostics: Vec<MathDiagnostic>,
    pub(crate) has_footnotes: bool,
    pub(crate) has_doc_macros: bool,
    pub(crate) has_eq_labels: bool,
}

impl PartialEq for ParsedDocument {
    fn eq(&self, other: &Self) -> bool {
        self.version == other.version
            && self.content_id == other.content_id
            && self.source_len == other.source_len
            && self.options_fingerprint == other.options_fingerprint
            && self.events == other.events
            && self.blocks == other.blocks
            && self.references == other.references
    }
}

impl ParsedDocument {
    /// Whether this parse result still describes the given snapshot.
    pub fn matches(&self, snapshot: &Snapshot) -> bool {
        self.version == snapshot.version()
            && self.content_id == snapshot.content_id()
            && self.source_len == snapshot.len()
    }

    pub fn block_id(&self, index: usize) -> Option<BlockId> {
        self.block_ids.get(index).copied()
    }
}

struct OpenBlock {
    source_start: u64,
    source_end: u64,
    events_start: usize,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn malformed(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn check_cancel(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "markdown parse canceled",
        ));
    }
    Ok(())
}

fn parser_options(enable_math: bool) -> Options {
    let mut options = Options::empty();
    options.insert(
        Options::ENABLE_TABLES
            | Options::ENABLE_FOOTNOTES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_GFM
            | Options::ENABLE_HEADING_ATTRIBUTES
            | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
            | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS,
    );
    if enable_math {
        options.insert(Options::ENABLE_MATH);
    }
    options
}

/// Parse and project a bounded viewport slice `window_range` of a large
/// document (including documents `>= LARGE_THRESHOLD`), shifting all global
/// source byte ranges by `+ window_range.start`.
///
/// The slice length is bounded to 512 KiB so memory and parse latency stay
/// strictly O(window) regardless of total file size (e.g. 100 MiB – 1 GiB+).
pub fn parse_and_project_window(
    snapshot: &Snapshot,
    window_range: Range<u64>,
    dialect: &papyrus_config::DialectOptions,
    cancel: &AtomicBool,
) -> io::Result<(ParsedDocument, projection::Projection, String)> {
    const MAX_WINDOW_BYTES: u64 = 512 * 1024;
    if window_range.start > window_range.end || window_range.end > snapshot.len() {
        return Err(invalid("window range out of bounds"));
    }
    if window_range.end - window_range.start > MAX_WINDOW_BYTES {
        return Err(invalid("window range exceeds 512 KiB bound"));
    }
    check_cancel(cancel)?;
    let slice_text = snapshot.read(window_range.clone())?;
    let local_doc = papyrus_core::Document::new(&slice_text);
    let local_snap = local_doc.snapshot();
    // A viewport cannot know the numbering or uniqueness of off-screen labels.
    let mut parsed = parse_with_options_raw(
        &local_snap,
        &slice_text,
        options_from_dialect(dialect),
        dialect.options_fingerprint(),
        Some(dialect),
        cancel,
    )?;
    let mut proj = projection::project_with_dialect(&parsed, &slice_text, dialect, cancel)?;

    let base = window_range.start;
    shift_parsed(&mut parsed, base, snapshot);
    shift_projection(&mut proj, base, snapshot);
    Ok((parsed, proj, slice_text))
}

fn shift_parsed(parsed: &mut ParsedDocument, base: u64, snapshot: &Snapshot) {
    parsed.version = snapshot.version();
    parsed.content_id = snapshot.content_id();
    parsed.source_len = snapshot.len();
    if base == 0 {
        return;
    }
    for ev in &mut parsed.events {
        ev.source.start += base;
        ev.source.end += base;
    }
    for block in &mut parsed.blocks {
        block.source.start += base;
        block.source.end += base;
    }
    for reference in &mut parsed.references {
        reference.source.start += base;
        reference.source.end += base;
    }
}

fn shift_projection(proj: &mut projection::Projection, base: u64, snapshot: &Snapshot) {
    proj.version = snapshot.version();
    proj.content_id = snapshot.content_id();
    proj.source_len = snapshot.len();
    if base == 0 {
        return;
    }
    for block in &mut proj.blocks {
        std::sync::Arc::make_mut(block).shift_source(base as i64);
    }
}

/// Constructs `pulldown-cmark` options strictly from unified [`DialectOptions`].
/// Never enables `ENABLE_DEFINITION_LIST` or `ENABLE_WIKILINKS`.
pub fn options_from_dialect(dialect: &papyrus_config::DialectOptions) -> Options {
    let mut options = Options::empty();
    options.insert(
        Options::ENABLE_TABLES
            | Options::ENABLE_FOOTNOTES
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_HEADING_ATTRIBUTES
            | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
            | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS,
    );
    if dialect.enable_alert {
        options.insert(Options::ENABLE_GFM);
    }
    options.insert(Options::ENABLE_MATH);
    if dialect.enable_superscript {
        options.insert(Options::ENABLE_SUPERSCRIPT);
    }
    // The parser distinguishes single and double tildes when both are enabled.
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.set(Options::ENABLE_SUBSCRIPT, dialect.enable_subscript);
    options
}

/// Preview and default heading events agree when differing parser extensions
/// cannot occur. Reject ambiguous source even inside code or escaped text.
pub fn outline_compatible(text: &str, d: &papyrus_config::DialectOptions) -> bool {
    !text.bytes().any(|b| match b {
        b'$' => true,
        b'\\' => d.enable_legacy_math_delimiters,
        b'^' => d.enable_superscript,
        b'~' => d.enable_subscript,
        b'>' => !d.enable_alert,
        _ => false,
    })
}

/// Parses a snapshot using the unified [`DialectOptions`] and records its
/// `options_fingerprint` on the returned [`ParsedDocument`].
pub fn parse_with_dialect(
    snapshot: &Snapshot,
    dialect: &papyrus_config::DialectOptions,
    cancel: &AtomicBool,
) -> io::Result<ParsedDocument> {
    parse_dialect_text(snapshot, &read_source(snapshot, cancel)?, dialect, cancel)
}

fn parse_dialect_text(
    snapshot: &Snapshot,
    text: &str,
    dialect: &papyrus_config::DialectOptions,
    cancel: &AtomicBool,
) -> io::Result<ParsedDocument> {
    let mut parsed = parse_with_options_raw(
        snapshot,
        text,
        options_from_dialect(dialect),
        dialect.options_fingerprint(),
        Some(dialect),
        cancel,
    )?;
    if equations::document_needs_pass(text) {
        parsed.has_doc_macros = equations::doc_has_macros(text);
        parsed.has_eq_labels = equations::doc_has_eq_labels(text);
        let mut equations = equations::Equations::default();
        for (idx, e) in parsed.events.iter().enumerate() {
            check_cancel(cancel)?;
            equations.observe_at(idx, &e.event, e.source.clone());
        }
        for (idx, e) in parsed.events.iter_mut().enumerate() {
            check_cancel(cancel)?;
            equations.apply_at(idx, &mut e.event, &e.source);
        }
        parsed.math_diagnostics = equations.into_diagnostics();
    }
    Ok(parsed)
}

fn validate_range(range: &Range<usize>, text: &str) -> io::Result<()> {
    if range.start > range.end
        || range.end > text.len()
        || !text.is_char_boundary(range.start)
        || !text.is_char_boundary(range.end)
    {
        return Err(malformed(
            "markdown parser produced a source range outside the document or inside a UTF-8 character",
        ));
    }
    Ok(())
}

fn extend_open(open: &mut Option<OpenBlock>, start: u64, end: u64) -> io::Result<()> {
    let open = open
        .as_mut()
        .ok_or_else(|| malformed("markdown parser produced an event outside of any block"))?;
    open.source_start = open.source_start.min(start);
    open.source_end = open.source_end.max(end);
    Ok(())
}

fn assemble_blocks(
    blocks: Vec<Block>,
    event_count: usize,
    source_len: u64,
) -> io::Result<Vec<Block>> {
    let mut result = Vec::with_capacity(blocks.len() + 2);
    let mut source_cursor = 0u64;
    let mut event_cursor = 0usize;
    for block in blocks {
        if block.events.start != event_cursor
            || block.events.end < block.events.start
            || block.events.end > event_count
        {
            return Err(malformed(
                "markdown parser produced non-contiguous block event ranges",
            ));
        }
        event_cursor = block.events.end;
        if block.source.start < source_cursor
            || block.source.start > block.source.end
            || block.source.end > source_len
        {
            return Err(malformed(
                "markdown parser produced overlapping or out-of-order block source ranges",
            ));
        }
        if block.source.start > source_cursor {
            let at = block.events.start;
            result.push(Block {
                source: source_cursor..block.source.start,
                events: at..at,
                kind: BlockKind::SourceGap,
            });
        }
        source_cursor = block.source.end;
        result.push(block);
    }
    if event_cursor != event_count {
        return Err(malformed(
            "markdown parser left events outside of its top-level blocks",
        ));
    }
    if source_cursor < source_len {
        result.push(Block {
            source: source_cursor..source_len,
            events: event_count..event_count,
            kind: BlockKind::SourceGap,
        });
    }
    Ok(result)
}

fn collect_references(
    definitions: &RefDefs<'_>,
    text: &str,
) -> io::Result<Vec<ReferenceDefinition>> {
    let mut references = Vec::new();
    for (label, definition) in definitions.iter() {
        validate_range(&definition.span, text)?;
        references.push(ReferenceDefinition {
            label: label.to_owned(),
            destination: definition.dest.to_string(),
            title: definition.title.as_ref().map(|title| title.to_string()),
            source: definition.span.start as u64..definition.span.end as u64,
        });
    }
    references.sort_by(|a, b| {
        (a.source.start, a.source.end, a.label.as_str()).cmp(&(
            b.source.start,
            b.source.end,
            b.label.as_str(),
        ))
    });
    Ok(references)
}

/// Fully parse a frozen snapshot into source-ranged events, blocks and
/// reference definitions.
///
/// Math syntax is left as ordinary source text; use [`parse_with_math`] to
/// enable `ENABLE_MATH` events while still keeping their original spans.
pub fn parse(snapshot: &Snapshot, cancel: &AtomicBool) -> io::Result<ParsedDocument> {
    parse_document(snapshot, cancel, false)
}

/// Like [`parse`], but enables `ENABLE_MATH`. Math events retain their raw
/// source spans; no formula rendering is performed.
pub fn parse_with_math(snapshot: &Snapshot, cancel: &AtomicBool) -> io::Result<ParsedDocument> {
    parse_document(snapshot, cancel, true)
}

fn parse_document(
    snapshot: &Snapshot,
    cancel: &AtomicBool,
    enable_math: bool,
) -> io::Result<ParsedDocument> {
    parse_with_options_raw(
        snapshot,
        &read_source(snapshot, cancel)?,
        parser_options(enable_math),
        u64::from(enable_math),
        None,
        cancel,
    )
}

fn read_source(snapshot: &Snapshot, cancel: &AtomicBool) -> io::Result<String> {
    let source_len = snapshot.len();
    if snapshot.is_large() || source_len >= LARGE_THRESHOLD {
        return Err(invalid(
            "document is backed by a large source or reaches the size limit for a full Markdown parse",
        ));
    }
    check_cancel(cancel)?;
    let text = snapshot.read(0..source_len)?;
    check_cancel(cancel)?;
    Ok(text)
}

fn parse_with_options_raw(
    snapshot: &Snapshot,
    text: &str,
    options: Options,
    options_fingerprint: u64,
    dialect: Option<&papyrus_config::DialectOptions>,
    cancel: &AtomicBool,
) -> io::Result<ParsedDocument> {
    let source_len = snapshot.len();
    check_cancel(cancel)?;
    if text.len() as u64 != source_len {
        return Err(malformed(
            "snapshot length does not match the text read from it",
        ));
    }

    let input = dialect
        .map(|d| math_input::input(text, options, d))
        .unwrap_or(std::borrow::Cow::Borrowed(text));
    let mut parser = Parser::new_ext(&input, options).into_offset_iter();
    let mut events = Vec::new();
    let mut blocks = Vec::new();
    let mut open: Option<OpenBlock> = None;
    let mut stack: Vec<TagEnd> = Vec::new();
    let mut has_footnotes = false;

    let join = dialect.is_some_and(|d| d.enable_subscript || d.enable_superscript);
    for (event, range) in math_input::literal_runs(text, parser.by_ref(), join) {
        if events.len().is_multiple_of(4096) {
            check_cancel(cancel)?;
        }
        validate_range(&range, text)?;
        let event = if let Some(d) = dialect {
            math_input::adapt(text, d, event, range.clone())
        } else {
            event
        };
        if matches!(
            &event,
            Event::Start(pulldown_cmark::Tag::FootnoteDefinition(_)) | Event::FootnoteReference(_)
        ) {
            has_footnotes = true;
        }
        let start = range.start as u64;
        let end = range.end as u64;
        let index = events.len();
        let depth = stack.len();
        match &event {
            Event::Start(tag) => {
                if depth == 0 {
                    if open.is_some() {
                        return Err(malformed(
                            "markdown parser opened a top-level block inside another block",
                        ));
                    }
                    open = Some(OpenBlock {
                        source_start: start,
                        source_end: end,
                        events_start: index,
                    });
                } else {
                    extend_open(&mut open, start, end)?;
                }
                stack.push(tag.to_end());
            }
            Event::End(tag_end) => {
                if depth == 0 {
                    return Err(malformed(
                        "markdown parser produced an unmatched End event at top level",
                    ));
                }
                let expected = stack
                    .pop()
                    .ok_or_else(|| malformed("markdown parser event stack underflow"))?;
                if expected != *tag_end {
                    return Err(malformed(
                        "markdown parser produced mismatched Start and End tags",
                    ));
                }
                extend_open(&mut open, start, end)?;
                if stack.is_empty() {
                    let block = open.take().ok_or_else(|| {
                        malformed("markdown parser closed a block that was not open")
                    })?;
                    blocks.push(Block {
                        source: block.source_start..block.source_end,
                        events: block.events_start..index + 1,
                        kind: BlockKind::Container(*tag_end),
                    });
                }
            }
            _ => {
                if depth == 0 {
                    if open.is_some() {
                        return Err(malformed(
                            "markdown parser produced a top-level leaf inside an open block",
                        ));
                    }
                    let kind = match &event {
                        Event::Rule => BlockKind::Rule,
                        Event::DisplayMath(_) => BlockKind::DisplayMath,
                        _ => BlockKind::Other,
                    };
                    blocks.push(Block {
                        source: start..end,
                        events: index..index + 1,
                        kind,
                    });
                } else {
                    extend_open(&mut open, start, end)?;
                }
            }
        }
        events.push(SourceEvent {
            source: start..end,
            event: event.into_static(),
        });
    }
    check_cancel(cancel)?;
    if !stack.is_empty() || open.is_some() {
        return Err(malformed(
            "markdown parser finished with unclosed Start tags",
        ));
    }

    let references = collect_references(parser.reference_definitions(), text)?;
    let blocks = assemble_blocks(blocks, events.len(), source_len)?;
    let block_ids = (0..blocks.len()).map(|_| next_block_id()).collect();
    Ok(ParsedDocument {
        version: snapshot.version(),
        content_id: snapshot.content_id(),
        source_len,
        options_fingerprint,
        events,
        blocks,
        block_ids,
        references,
        math_diagnostics: Vec::new(),
        has_footnotes,
        has_doc_macros: false,
        has_eq_labels: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use papyrus_core::{Document, RangeSource};
    use pulldown_cmark::{
        Alignment, BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, LinkType, MetadataBlockKind,
        Tag, TagEnd,
    };
    use std::io;
    use std::ops::Range;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn slice<'a>(text: &'a str, range: &Range<u64>) -> &'a str {
        &text[range.start as usize..range.end as usize]
    }

    fn assert_invariants(text: &str, parsed: &ParsedDocument) {
        assert_eq!(parsed.source_len, text.len() as u64);
        for event in &parsed.events {
            let start = event.source.start as usize;
            let end = event.source.end as usize;
            assert!(start <= end && end <= text.len());
            assert!(text.is_char_boundary(start));
            assert!(text.is_char_boundary(end));
        }
        for pair in parsed.references.windows(2) {
            let left = (pair[0].source.start, pair[0].source.end, &pair[0].label);
            let right = (pair[1].source.start, pair[1].source.end, &pair[1].label);
            assert!(left <= right);
        }
        for reference in &parsed.references {
            let start = reference.source.start as usize;
            let end = reference.source.end as usize;
            assert!(start <= end && end <= text.len());
            assert!(text.is_char_boundary(start));
            assert!(text.is_char_boundary(end));
        }

        let mut cursor = 0u64;
        let mut next_event = 0usize;
        for block in &parsed.blocks {
            assert!(block.source.start <= block.source.end);
            assert_eq!(
                block.source.start, cursor,
                "blocks must tile the source without gaps or overlaps"
            );
            assert!(block.events.start <= block.events.end);
            assert!(block.events.end <= parsed.events.len());
            if block.kind == BlockKind::SourceGap {
                assert_eq!(
                    block.events.start, block.events.end,
                    "source gaps carry no events"
                );
            } else {
                assert_eq!(
                    block.events.start, next_event,
                    "non-gap blocks must cover events in order"
                );
                next_event = block.events.end;
            }
            cursor = block.source.end;
        }
        assert_eq!(cursor, parsed.source_len);
        assert_eq!(next_event, parsed.events.len());
    }

    fn parse_text(text: &str) -> ParsedDocument {
        let document = Document::new(text);
        let parsed = parse(&document.snapshot(), &AtomicBool::new(false)).expect("parse");
        assert_invariants(text, &parsed);
        parsed
    }

    #[test]
    fn empty_whitespace_and_source_gap() {
        let empty = parse_text("");
        assert!(empty.events.is_empty());
        assert!(empty.blocks.is_empty());
        assert!(empty.references.is_empty());
        assert_eq!(empty.source_len, 0);

        let whitespace = " \r\n\t\n";
        let parsed = parse_text(whitespace);
        assert!(parsed.events.is_empty());
        assert_eq!(parsed.blocks.len(), 1);
        assert_eq!(parsed.blocks[0].kind, BlockKind::SourceGap);
        assert_eq!(parsed.blocks[0].source, 0..whitespace.len() as u64);
        assert_eq!(parsed.blocks[0].events, 0..0);
    }

    #[test]
    fn crlf_and_unicode_ranges_are_raw_source() {
        let text = "# 标题 😀\r\n\r\n第一行中文\r\n第二行 🚀\r\n\r\n";
        let parsed = parse_text(text);
        assert_eq!(
            parsed.blocks[0].kind,
            BlockKind::Container(TagEnd::Heading(HeadingLevel::H1))
        );
        let heading = parsed
            .events
            .iter()
            .find(|e| matches!(&e.event, Event::Text(t) if &**t == "标题 😀"))
            .expect("heading text");
        assert_eq!(slice(text, &heading.source), "标题 😀");
        let first = parsed
            .events
            .iter()
            .find(|e| matches!(&e.event, Event::Text(t) if &**t == "第一行中文"))
            .expect("first line");
        assert_eq!(slice(text, &first.source), "第一行中文");
        let second = parsed
            .events
            .iter()
            .find(|e| matches!(&e.event, Event::Text(t) if &**t == "第二行 🚀"))
            .expect("second line");
        assert_eq!(slice(text, &second.source), "第二行 🚀");
        let soft = parsed
            .events
            .iter()
            .find(|e| matches!(&e.event, Event::SoftBreak))
            .expect("soft break");
        assert_eq!(slice(text, &soft.source), "\r\n");
    }

    #[test]
    fn nested_inline_formatting_and_code_spans_keep_raw_ranges() {
        let text =
            "正文 ***粗斜体*** 和 ~~删除~~ 以及 `code & <x>` 与 [链接](https://example.com)。\n";
        let parsed = parse_text(text);
        assert!(
            parsed
                .blocks
                .iter()
                .any(|b| b.kind == BlockKind::Container(TagEnd::Paragraph))
        );
        let mut emphasis = 0;
        let mut strong = 0;
        let mut strike = 0;
        let mut link = None;
        for source_event in &parsed.events {
            match &source_event.event {
                Event::Start(Tag::Emphasis) => emphasis += 1,
                Event::Start(Tag::Strong) => strong += 1,
                Event::Start(Tag::Strikethrough) => strike += 1,
                Event::Start(Tag::Link {
                    dest_url, title, ..
                }) => {
                    link = Some((
                        dest_url.to_string(),
                        title.to_string(),
                        slice(text, &source_event.source).to_owned(),
                    ));
                }
                _ => {}
            }
        }
        assert_eq!(emphasis, 1);
        assert_eq!(strong, 1);
        assert_eq!(strike, 1);
        let (destination, title, raw) = link.expect("link");
        assert_eq!(destination, "https://example.com");
        assert_eq!(title, "");
        assert!(raw.contains("链接"));
        let code = parsed
            .events
            .iter()
            .find(|e| matches!(&e.event, Event::Code(c) if &**c == "code & <x>"))
            .expect("code span");
        assert!(slice(text, &code.source).contains("`code & <x>`"));
        let nested = parsed
            .events
            .iter()
            .find(|e| matches!(&e.event, Event::Text(t) if &**t == "粗斜体"))
            .expect("nested text");
        assert_eq!(slice(text, &nested.source), "粗斜体");
    }

    #[test]
    fn reference_links_and_definitions_are_sorted_with_source_spans() {
        let text = "参见 [文档][ref] 和 [另一个][second]。\n\n[second]: https://two.example \"Two\"\n[ref]: https://one.example 'One'\n";
        let parsed = parse_text(text);
        assert_eq!(parsed.references.len(), 2);
        let first = &parsed.references[0];
        assert_eq!(first.label, "second");
        assert_eq!(first.destination, "https://two.example");
        assert_eq!(first.title.as_deref(), Some("Two"));
        assert!(slice(text, &first.source).starts_with("[second]:"));
        assert!(slice(text, &first.source).contains("https://two.example"));
        let second = &parsed.references[1];
        assert_eq!(second.label, "ref");
        assert_eq!(second.destination, "https://one.example");
        assert_eq!(second.title.as_deref(), Some("One"));
        assert!(slice(text, &second.source).starts_with("[ref]:"));
        assert!(first.source.start < second.source.start);

        let mut resolved = Vec::new();
        for source_event in &parsed.events {
            if let Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                ..
            }) = &source_event.event
            {
                resolved.push((*link_type, dest_url.to_string(), title.to_string()));
            }
        }
        assert_eq!(resolved.len(), 2);
        assert!(resolved.iter().any(|(link_type, dest, title)| {
            *link_type == LinkType::Reference && dest == "https://one.example" && title == "One"
        }));
        assert!(resolved.iter().any(|(link_type, dest, title)| {
            *link_type == LinkType::Reference && dest == "https://two.example" && title == "Two"
        }));
        let definitions_in_gap = parsed
            .blocks
            .iter()
            .filter(|b| b.kind == BlockKind::SourceGap)
            .any(|b| {
                let raw = slice(text, &b.source);
                raw.contains("[second]:") && raw.contains("[ref]:")
            });
        assert!(
            definitions_in_gap,
            "reference definitions should be covered by a source gap"
        );
    }

    #[test]
    fn containers_leaves_and_source_gaps_partition_the_document() {
        let text = concat!(
            "```rust\n",
            "fn main() { println!(\"你好\"); }\n",
            "```\n",
            "\n",
            "- [x] 完成 🎉\n",
            "- [ ] 待办\n",
            "\n",
            "见脚注[^1]。\n",
            "\n",
            "[^1]: 脚注内容\n",
            "\n",
            "| 名称 | 值 |\n",
            "| :--- | ---: |\n",
            "| 甲 | 42 |\n",
            "\n",
            "<div>HTML 块</div>\n",
        );
        let parsed = parse_text(text);
        let mut code_fence = false;
        let mut task_states = Vec::new();
        let mut footnote_ref = false;
        let mut footnote_def = false;
        let mut table = false;
        let mut html_block = false;
        for source_event in &parsed.events {
            match &source_event.event {
                Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(lang))) if &**lang == "rust" => {
                    code_fence = true;
                }
                Event::TaskListMarker(checked) => task_states.push(*checked),
                Event::FootnoteReference(label) if &**label == "1" => footnote_ref = true,
                Event::Start(Tag::FootnoteDefinition(label)) if &**label == "1" => {
                    footnote_def = true;
                }
                Event::Start(Tag::Table(alignments)) => {
                    assert_eq!(
                        alignments.as_slice(),
                        &[Alignment::Left, Alignment::Right][..]
                    );
                    table = true;
                }
                Event::Start(Tag::HtmlBlock) => html_block = true,
                _ => {}
            }
        }
        assert!(code_fence);
        assert_eq!(task_states, vec![true, false]);
        assert!(footnote_ref && footnote_def);
        assert!(table);
        assert!(html_block);

        let kinds: Vec<BlockKind> = parsed.blocks.iter().map(|b| b.kind).collect();
        for expected in [
            BlockKind::Container(TagEnd::CodeBlock),
            BlockKind::Container(TagEnd::List(false)),
            BlockKind::Container(TagEnd::Paragraph),
            BlockKind::Container(TagEnd::FootnoteDefinition),
            BlockKind::Container(TagEnd::Table),
            BlockKind::Container(TagEnd::HtmlBlock),
        ] {
            assert!(kinds.contains(&expected), "missing block {expected:?}");
        }
        assert!(kinds.contains(&BlockKind::SourceGap));
        for block in &parsed.blocks {
            if let BlockKind::Container(_) = block.kind {
                assert!(matches!(
                    &parsed.events[block.events.start].event,
                    Event::Start(_)
                ));
                assert!(matches!(
                    &parsed.events[block.events.end - 1].event,
                    Event::End(_)
                ));
            }
        }
        let code_text = parsed
            .events
            .iter()
            .find(|e| matches!(&e.event, Event::Text(t) if t.contains("println!")))
            .expect("code text");
        let raw = slice(text, &code_text.source);
        assert!(raw.contains("println!") && raw.contains("你好"));
        let html = parsed
            .events
            .iter()
            .find(|e| matches!(&e.event, Event::Html(h) if h.contains("HTML 块")))
            .expect("html");
        assert!(slice(text, &html.source).contains("HTML 块"));
        assert!(
            parsed
                .events
                .iter()
                .any(|e| matches!(&e.event, Event::Text(t) if &**t == "甲"))
        );
    }

    #[test]
    fn metadata_heading_attributes_and_gfm_are_enabled() {
        let text = concat!(
            "---\n",
            "title: 测试\n",
            "author: 作者\n",
            "---\n",
            "\n",
            "# 标题 {#intro .lead key=value}\n",
            "\n",
            "> [!NOTE]\n",
            "> 提示\n",
            "\n",
            "正文 & <span>行内</span>\n",
        );
        let parsed = parse_text(text);
        let mut metadata_yaml = false;
        let mut heading = false;
        let mut gfm_quote = false;
        let mut inline_html = None;
        for source_event in &parsed.events {
            match &source_event.event {
                Event::Start(Tag::MetadataBlock(MetadataBlockKind::YamlStyle)) => {
                    metadata_yaml = true;
                }
                Event::Start(Tag::Heading {
                    level,
                    id,
                    classes,
                    attrs,
                }) if *level == HeadingLevel::H1 => {
                    assert_eq!(id.as_ref().map(|s| &**s), Some("intro"));
                    assert_eq!(
                        classes.iter().map(|c| &**c).collect::<Vec<_>>(),
                        vec!["lead"]
                    );
                    assert_eq!(attrs.len(), 1);
                    assert_eq!(&*attrs[0].0, "key");
                    assert_eq!(attrs[0].1.as_deref(), Some("value"));
                    heading = true;
                }
                Event::Start(Tag::BlockQuote(Some(BlockQuoteKind::Note))) => {
                    gfm_quote = true;
                }
                Event::InlineHtml(html) if html.contains("<span>") => {
                    inline_html = Some(slice(text, &source_event.source).to_owned());
                }
                _ => {}
            }
        }
        assert!(metadata_yaml && heading && gfm_quote);
        assert_eq!(inline_html.as_deref(), Some("<span>"));
        let kinds: Vec<BlockKind> = parsed.blocks.iter().map(|b| b.kind).collect();
        assert!(kinds.contains(&BlockKind::Container(TagEnd::MetadataBlock(
            MetadataBlockKind::YamlStyle
        ))));
        assert!(kinds.contains(&BlockKind::Container(TagEnd::Heading(HeadingLevel::H1))));
        assert!(
            kinds.contains(&BlockKind::Container(TagEnd::BlockQuote(Some(
                BlockQuoteKind::Note
            ))))
        );
        let yaml_block = parsed
            .blocks
            .iter()
            .find(|b| {
                b.kind == BlockKind::Container(TagEnd::MetadataBlock(MetadataBlockKind::YamlStyle))
            })
            .expect("yaml metadata block");
        let yaml_raw = slice(text, &yaml_block.source);
        assert!(yaml_raw.starts_with("---") && yaml_raw.contains("title: 测试"));

        let pluses = "+++\nkey = \"值\"\n+++\n\n正文\n";
        let parsed_pluses = parse_text(pluses);
        assert!(parsed_pluses.events.iter().any(|e| matches!(
            &e.event,
            Event::Start(Tag::MetadataBlock(MetadataBlockKind::PlusesStyle))
        )));
        assert!(parsed_pluses.blocks.iter().any(|b| {
            b.kind == BlockKind::Container(TagEnd::MetadataBlock(MetadataBlockKind::PlusesStyle))
        }));
    }

    #[test]
    fn math_is_source_by_default_and_optional_events_keep_raw_spans() {
        let text = "前 $x^2$ 后\n\n$$\n\\frac{1}{2}\n$$\n";
        let source_only = parse_text(text);
        assert!(
            source_only
                .events
                .iter()
                .all(|e| !matches!(&e.event, Event::InlineMath(_) | Event::DisplayMath(_)))
        );

        let document = Document::new(text);
        let parsed = parse_with_math(&document.snapshot(), &AtomicBool::new(false)).expect("math");
        assert_invariants(text, &parsed);
        let inline = parsed
            .events
            .iter()
            .find(|e| matches!(&e.event, Event::InlineMath(s) if &**s == "x^2"))
            .expect("inline math");
        assert_eq!(slice(text, &inline.source), "$x^2$");
        let display = parsed
            .events
            .iter()
            .find(|e| matches!(&e.event, Event::DisplayMath(s) if s.contains("\\frac{1}{2}")))
            .expect("display math");
        let raw = slice(text, &display.source);
        assert!(raw.starts_with("$$") && raw.ends_with("$$") && raw.contains("\\frac{1}{2}"));
    }

    #[test]
    fn matches_rejects_stale_version_or_content_identity() {
        let mut document = Document::new("# 标题\n\n正文\n");
        let snapshot = document.snapshot();
        let parsed = parse(&snapshot, &AtomicBool::new(false)).unwrap();
        assert!(parsed.matches(&snapshot));
        assert!(parsed.matches(&document.snapshot()));
        assert_eq!(parsed.version, snapshot.version());
        assert_eq!(parsed.content_id, snapshot.content_id());
        assert_eq!(parsed.source_len, snapshot.len());

        document.replace(2..5, "新题").unwrap();
        let next = document.snapshot();
        assert!(!parsed.matches(&next));
        let reparsed = parse(&next, &AtomicBool::new(false)).unwrap();
        assert!(reparsed.matches(&next));
        assert_eq!(reparsed.version, next.version());
        assert_eq!(reparsed.content_id, next.content_id());

        document.undo().unwrap();
        let undone = document.snapshot();
        assert_eq!(undone.content_id(), snapshot.content_id());
        assert_ne!(undone.version(), snapshot.version());
        assert!(
            !parsed.matches(&undone),
            "a newer version must not match an old parse even with the same content"
        );
    }

    #[test]
    fn canceled_parse_returns_interrupted() {
        let document = Document::new("# 标题\n\n正文\n");
        let snapshot = document.snapshot();
        let cancel = AtomicBool::new(true);
        assert_eq!(
            parse(&snapshot, &cancel).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        assert_eq!(
            parse_with_math(&snapshot, &cancel).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        let empty = Document::new("").snapshot();
        assert_eq!(
            parse(&empty, &cancel).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
    }

    struct Untouchable {
        len: u64,
        reads: Arc<AtomicUsize>,
    }

    impl RangeSource for Untouchable {
        fn len(&self) -> u64 {
            self.len
        }
        fn read_at(&self, _offset: u64, _buffer: &mut [u8]) -> io::Result<usize> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Err(io::Error::other("large source must not be read"))
        }
    }

    #[test]
    fn large_snapshots_are_rejected_without_reading() {
        let reads = Arc::new(AtomicUsize::new(0));
        let source = Arc::new(Untouchable {
            len: 5,
            reads: reads.clone(),
        });
        let document = Document::from_large(source).unwrap();
        let snapshot = document.snapshot();
        assert!(snapshot.is_large());
        let error = parse(&snapshot, &AtomicBool::new(false)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(reads.load(Ordering::SeqCst), 0);

        let at_limit = "a".repeat(LARGE_THRESHOLD as usize);
        let document = Document::new(&at_limit);
        let snapshot = document.snapshot();
        assert!(!snapshot.is_large());
        assert_eq!(snapshot.len(), LARGE_THRESHOLD);
        let error = parse(&snapshot, &AtomicBool::new(false)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn malformed_structure_errors_are_explicit() {
        let overlapping = vec![
            Block {
                source: 0..5,
                events: 0..1,
                kind: BlockKind::Other,
            },
            Block {
                source: 4..8,
                events: 1..2,
                kind: BlockKind::Other,
            },
        ];
        assert_eq!(
            assemble_blocks(overlapping, 2, 8).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        let non_contiguous = vec![
            Block {
                source: 0..4,
                events: 0..1,
                kind: BlockKind::Other,
            },
            Block {
                source: 4..8,
                events: 2..3,
                kind: BlockKind::Other,
            },
        ];
        assert_eq!(
            assemble_blocks(non_contiguous, 3, 8).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        let assembled = assemble_blocks(
            vec![Block {
                source: 2..4,
                events: 0..1,
                kind: BlockKind::Other,
            }],
            1,
            6,
        )
        .unwrap();
        assert_eq!(
            assembled[0],
            Block {
                source: 0..2,
                events: 0..0,
                kind: BlockKind::SourceGap,
            }
        );
        assert_eq!(assembled[1].source, 2..4);
        assert_eq!(
            assembled[2],
            Block {
                source: 4..6,
                events: 1..1,
                kind: BlockKind::SourceGap,
            }
        );

        assert!(validate_range(&(0..4), "中").is_err());
        assert!(validate_range(&(1..3), "中").is_err());
        assert!(validate_range(&(0..3), "中").is_ok());
    }
}
