//! Byte-preserving adaptation of optional math delimiters and multiline display
//! math blocks.
//!
//! `pulldown-cmark 0.13.6` parses `$$ ... $$` only during the inline pass after
//! block partitioning (`firstpass.rs`). As a result, a valid multiline LaTeX
//! display block containing a line such as `=`, `---`, `- x`, `> 0`, or `# 1`
//! would be prematurely split into a Setext heading, list item, blockquote, or
//! ATX heading before the inline math pass ever runs.
//!
//! To preserve CommonMark block boundaries while prioritizing valid multiline
//! `$$ ... $$` (and optional legacy `\[ ... \]`) syntax:
//! 1. [`prepare_input`] performs a CommonMark-aware line scan (respecting
//!    frontmatter, fenced/indented code blocks, HTML blocks, GFM tables,
//!    inline code spans, backslash escapes, blockquotes, and lists). Only when
//!    a multiline display-math opener has a matching closer within the same
//!    paragraph/container (before any blank line or container exit) are its
//!    interior payload bytes replaced 1-for-1 with ASCII `'x'`, leaving line
//!    endings and container prefixes untouched so `norm.len() == src.len()`.
//!    A verification pass ensures every masked candidate actually parses as an
//!    atomic `Event::DisplayMath` covering its exact delimiter range; any
//!    candidate falling inside another construct (link titles, HTML blocks or
//!    comments, tables, code blocks, inline math) is unmasked verbatim so zero
//!    mask bytes can ever leak.
//! 2. [`adapt_event`] restores the exact verbatim LaTeX payload from `src`
//!    using the original byte span while preserving any container prefixes
//!    stripped by `pulldown-cmark`.
//!
//! Original source text and all byte offsets stay 100% unchanged.

use papyrus_config::DialectOptions;
use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd};
use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;

/// Prepare `src` for `pulldown-cmark` parsing with optional dialect extensions.
///
/// Always preserves exact byte length (`out.len() == src.len()`) and UTF-8
/// character boundaries for every token outside masked display-math interiors.
pub fn prepare_input<'a>(src: &'a str, opts: Options, d: Option<&DialectOptions>) -> Cow<'a, str> {
    if !opts.contains(Options::ENABLE_MATH) {
        return Cow::Borrowed(src);
    }
    let legacy = d.is_some_and(|d| d.enable_legacy_math_delimiters);
    let has_dollars = src.contains("$$");
    let has_legacy = legacy && (src.contains(r"\[") || src.contains(r"\("));
    if !has_dollars && !has_legacy {
        return Cow::Borrowed(src);
    }

    let mut out = protect_multiline_display_math(src, opts, legacy);

    if let Some(dialect) = d
        && dialect.enable_legacy_math_delimiters
        && (out.contains(r"\[") || out.contains(r"\("))
    {
        apply_inline_legacy_delimiters(&mut out, opts, dialect);
    }

    out
}

/// Dialect-aware entry point retained for existing callers (`papyrus-media`,
/// `equations`, tests).
pub fn input<'a>(src: &'a str, opts: Options, d: &DialectOptions) -> Cow<'a, str> {
    prepare_input(src, opts, Some(d))
}

/// Adapt a parsed `pulldown-cmark` event back to the original source semantics,
/// restoring verbatim multiline display-math bodies masked by [`prepare_input`]
/// and applying optional dialect rules when `d` is `Some`.
pub fn adapt_event<'a>(
    src: &'a str,
    d: Option<&DialectOptions>,
    ev: Event<'a>,
    r: Range<usize>,
) -> Event<'a> {
    match ev {
        Event::DisplayMath(body) if src.get(r.clone()).is_some_and(|s| s.starts_with(r"\(")) => {
            Event::InlineMath(body)
        }
        Event::DisplayMath(body) => restore_display_math(src, r, body),
        Event::InlineMath(_) if d.is_some_and(|d| !d.enable_inline_math) => {
            Event::Text((&src[r]).into())
        }
        Event::InlineMath(body)
            if d.is_some_and(|d| d.enable_gitlab_math)
                && body.starts_with('`')
                && body.ends_with('`')
                && body.len() >= 2 =>
        {
            Event::InlineMath(body[1..body.len() - 1].to_owned().into())
        }
        other => other,
    }
}

/// Dialect-aware event adapter retained for existing callers.
pub fn adapt<'a>(src: &'a str, d: &DialectOptions, ev: Event<'a>, r: Range<usize>) -> Event<'a> {
    adapt_event(src, Some(d), ev, r)
}

/// pulldown can split an unmatched delimiter off ordinary prose (e.g. x^3^).
/// Coalesce only contiguous verbatim slices, never decoded entities or escapes.
/// Keep the secondary scanner's byte budget and avoid allocating joined text.
pub(crate) fn literal_runs<'a>(
    src: &'a str,
    iter: impl Iterator<Item = (Event<'a>, Range<usize>)>,
    enabled: bool,
) -> impl Iterator<Item = (Event<'a>, Range<usize>)> {
    let mut iter = iter.peekable();
    std::iter::from_fn(move || {
        let (event, mut range) = iter.next()?;
        if !enabled
            || !matches!(&event, Event::Text(t) if src.get(range.clone()) == Some(t.as_ref()))
            || src[..range.start].ends_with('\\')
        {
            return Some((event, range));
        }
        let original_end = range.end;
        while let Some((Event::Text(next), r)) = iter.peek() {
            if r.start != range.end
                || r.end - range.start > 32 * 1024
                || src.get(r.clone()) != Some(next.as_ref())
            {
                break;
            }
            range.end = r.end;
            iter.next();
        }
        let event = if original_end != range.end {
            Event::Text(src[range.clone()].into())
        } else {
            event
        };
        Some((event, range))
    })
}

pub fn events<'a>(
    src: &'a str,
    normalized: &'a str,
    opts: Options,
    d: &'a DialectOptions,
) -> impl Iterator<Item = Event<'a>> + 'a {
    events_with_offsets(src, normalized, opts, d).map(|(event, _)| event)
}

/// Keep original byte spans for consumers that need verbatim embedded content.
pub fn events_with_offsets<'a>(
    src: &'a str,
    normalized: &'a str,
    opts: Options,
    d: &'a DialectOptions,
) -> impl Iterator<Item = (Event<'a>, Range<usize>)> + 'a {
    let mut equations = crate::equations::Equations::default();
    let coalesce = d.enable_subscript || d.enable_superscript;
    if crate::equations::document_needs_pass(src) {
        for (idx, (ev, r)) in literal_runs(
            src,
            Parser::new_ext(normalized, opts).into_offset_iter(),
            coalesce,
        )
        .enumerate()
        {
            let adapted = adapt(src, d, ev, r.clone());
            equations.observe_at(idx, &adapted, r.start as u64..r.end as u64);
        }
    }
    let mut idx = 0usize;
    literal_runs(
        src,
        Parser::new_ext(normalized, opts).into_offset_iter(),
        coalesce,
    )
    .map(move |(ev, r)| {
        let cur_idx = idx;
        idx += 1;
        let mut event = adapt(src, d, ev, r.clone());
        if matches!(event, Event::DisplayMath(_) | Event::InlineMath(_)) {
            equations.apply_at(cur_idx, &mut event, &(r.start as u64..r.end as u64));
        }
        (event, r)
    })
}

// ---------------------------------------------------------------------------
// Phase 1: CommonMark-aware multiline display-math protection
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct LineSpan {
    start: usize,
    content_end: usize,
}

impl LineSpan {
    fn bytes(self, src: &str) -> &[u8] {
        &src.as_bytes()[self.start..self.content_end]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ContainerStep {
    Quote,
    Indent(usize),
}

#[derive(Clone, Debug)]
struct FenceState {
    containers: Vec<ContainerStep>,
    ch: u8,
    len: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HtmlBlockKind {
    Type1,
    Comment,
    ProcessingInstruction,
    Declaration,
    Cdata,
    UntilBlank,
}

#[derive(Clone, Debug)]
struct HtmlBlockState {
    containers: Vec<ContainerStep>,
    kind: HtmlBlockKind,
}

#[derive(Clone, Debug)]
struct ProtectedBlock {
    open_line: usize,
    /// Byte index in `src` of the opening 2-byte delimiter (`$$` or `\[`).
    open_byte: usize,
    close_line: usize,
    /// Byte index in `src` of the closing 2-byte delimiter (`$$` or `\]`).
    close_byte: usize,
    containers: Vec<ContainerStep>,
    is_legacy: bool,
}

/// Split `src` on CommonMark line endings (`\r\n`, `\n`, and bare `\r`).
fn split_lines(src: &str) -> Vec<LineSpan> {
    let bytes = src.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            let content_end = if i > start && bytes[i - 1] == b'\r' {
                i - 1
            } else {
                i
            };
            lines.push(LineSpan { start, content_end });
            start = i + 1;
        } else if bytes[i] == b'\r' && bytes.get(i + 1) != Some(&b'\n') {
            lines.push(LineSpan {
                start,
                content_end: i,
            });
            start = i + 1;
        }
        i += 1;
    }
    if start < bytes.len() {
        lines.push(LineSpan {
            start,
            content_end: bytes.len(),
        });
    }
    lines
}

fn trim_right_spaces(bytes: &[u8]) -> &[u8] {
    let mut end = bytes.len();
    while end > 0 && matches!(bytes[end - 1], b' ' | b'\t') {
        end -= 1;
    }
    &bytes[..end]
}

fn skip_frontmatter(src: &str, lines: &[LineSpan], opts: Options) -> usize {
    if lines.len() < 3 {
        return 0;
    }
    let head = trim_right_spaces(lines[0].bytes(src));
    if opts.contains(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS) && head == b"---" {
        let first_body = lines[1].bytes(src);
        let first_trimmed = trim_right_spaces(first_body);
        // Matches pulldown-cmark: first metadata line cannot be blank or closing delimiter.
        if is_blank_from(first_body, 0) || first_trimmed == b"---" || first_trimmed == b"..." {
            return 0;
        }
        for (idx, line) in lines.iter().enumerate().skip(2) {
            let trimmed = trim_right_spaces(line.bytes(src));
            if trimmed == b"---" || trimmed == b"..." {
                return idx + 1;
            }
        }
    }
    if opts.contains(Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS) && head == b"+++" {
        let first_body = lines[1].bytes(src);
        let first_trimmed = trim_right_spaces(first_body);
        if is_blank_from(first_body, 0) || first_trimmed == b"+++" {
            return 0;
        }
        for (idx, line) in lines.iter().enumerate().skip(2) {
            let trimmed = trim_right_spaces(line.bytes(src));
            if trimmed == b"+++" {
                return idx + 1;
            }
        }
    }
    0
}

/// Parse all leading blockquote `>` markers on `line`.
/// Returns `(quote_depth, byte_pos_after_quotes, virtual_spaces_from_tab)`.
fn parse_quote_prefix(line: &[u8]) -> (usize, usize, usize) {
    let mut depth = 0usize;
    let mut pos = 0usize;
    let mut virtual_spaces = 0usize;
    loop {
        let mut p = pos;
        let mut spaces = virtual_spaces;
        while p < line.len() && line[p] == b' ' && spaces < 3 {
            p += 1;
            spaces += 1;
        }
        if p < line.len() && line[p] == b'>' {
            depth += 1;
            p += 1;
            virtual_spaces = 0;
            if p < line.len() {
                if line[p] == b' ' {
                    p += 1;
                } else if line[p] == b'\t' {
                    // Tab after `>` expands to 4 spaces; 1 is consumed by `>`, leaving 3.
                    p += 1;
                    virtual_spaces = 3;
                }
            }
            pos = p;
        } else {
            break;
        }
    }
    (depth, pos, virtual_spaces)
}

/// Consume **exact** `target_quotes` leading `>` markers. Returns `None` if
/// fewer than `target_quotes` blockquote markers exist at line start.
fn consume_exact_quotes(line: &[u8], target_quotes: usize) -> Option<(usize, usize)> {
    if target_quotes == 0 {
        return Some((0, 0));
    }
    let mut pos = 0usize;
    let mut virtual_spaces = 0usize;
    for _ in 0..target_quotes {
        let mut p = pos;
        let mut spaces = virtual_spaces;
        while p < line.len() && line[p] == b' ' && spaces < 3 {
            p += 1;
            spaces += 1;
        }
        if p >= line.len() || line[p] != b'>' {
            return None;
        }
        p += 1;
        virtual_spaces = 0;
        if p < line.len() {
            if line[p] == b' ' {
                p += 1;
            } else if line[p] == b'\t' {
                p += 1;
                virtual_spaces = 3;
            }
        }
        pos = p;
    }
    Some((pos, virtual_spaces))
}

/// Scan leading spaces/tabs from `(start, virtual_spaces)` and return
/// `(first_non_ws_byte_index, total_columns)`.
fn scan_leading_indent(line: &[u8], start: usize, virtual_spaces: usize) -> (usize, usize) {
    let mut pos = start;
    let mut col = virtual_spaces;
    while pos < line.len() {
        match line[pos] {
            b' ' => {
                col += 1;
                pos += 1;
            }
            b'\t' => {
                col = (col / 4 + 1) * 4;
                pos += 1;
            }
            _ => break,
        }
    }
    (pos, col)
}

/// Advance across leading spaces/tabs up to `target_col` columns, matching
/// `pulldown-cmark`'s `LineStart::scan_space_inner`: a tab that starts while
/// `col < target_col` is consumed (leaving any excess columns as virtual
/// spaces), so `\t` stays unmasked in the container prefix.
fn consume_list_indent(
    line: &[u8],
    start: usize,
    virtual_spaces: usize,
    target_col: usize,
) -> (usize, usize) {
    let mut pos = start;
    let mut col = virtual_spaces;
    if col >= target_col {
        return (pos, col - target_col);
    }
    let mut rem_vs = 0usize;
    while pos < line.len() && col < target_col {
        match line[pos] {
            b' ' => {
                col += 1;
                pos += 1;
            }
            b'\t' => {
                let next_col = (col / 4 + 1) * 4;
                pos += 1;
                if next_col >= target_col {
                    rem_vs = next_col - target_col;
                    col = target_col;
                } else {
                    col = next_col;
                }
            }
            _ => break,
        }
    }
    (pos, rem_vs)
}

/// Apply a sequence of container prefixes (arbitrary nesting of blockquotes
/// and list-item indents) to `line`.
///
/// Returns `None` if a required blockquote marker is missing; otherwise returns
/// `(payload_byte_start, trailing_list_col, trailing_leading_cols, first_non_ws_after_last_quote, virtual_spaces_after_prefix)`.
fn consume_containers(
    line: &[u8],
    steps: &[ContainerStep],
) -> Option<(usize, usize, usize, usize, usize)> {
    let mut pos = 0usize;
    let mut vs = 0usize;
    let mut last_list_col = 0usize;
    let mut last_quote_end = 0usize;
    let mut last_quote_vs = 0usize;

    for &step in steps {
        match step {
            ContainerStep::Quote => {
                let mut p = pos;
                let mut spaces = vs;
                while p < line.len() && line[p] == b' ' && spaces < 3 {
                    p += 1;
                    spaces += 1;
                }
                if p >= line.len() || line[p] != b'>' {
                    return None;
                }
                p += 1;
                vs = 0;
                if p < line.len() {
                    if line[p] == b' ' {
                        p += 1;
                    } else if line[p] == b'\t' {
                        p += 1;
                        vs = 3;
                    }
                }
                pos = p;
                last_quote_end = pos;
                last_quote_vs = vs;
                last_list_col = 0;
            }
            ContainerStep::Indent(target_col) => {
                let (next_pos, rem_vs) = consume_list_indent(line, pos, vs, target_col);
                pos = next_pos;
                vs = rem_vs;
                last_list_col = target_col;
            }
        }
    }
    let (non_ws, leading_cols) = scan_leading_indent(line, last_quote_end, last_quote_vs);
    Some((pos, last_list_col, leading_cols, non_ws, vs))
}

fn build_container_steps(
    quote_depth: usize,
    list_col: usize,
    inner_quotes: usize,
) -> Vec<ContainerStep> {
    if quote_depth == 0 && list_col == 0 && inner_quotes == 0 {
        return Vec::new();
    }
    let mut steps = Vec::with_capacity(quote_depth + usize::from(list_col > 0) + inner_quotes);
    for _ in 0..quote_depth {
        steps.push(ContainerStep::Quote);
    }
    if list_col > 0 {
        steps.push(ContainerStep::Indent(list_col));
    }
    for _ in 0..inner_quotes {
        steps.push(ContainerStep::Quote);
    }
    steps
}

fn is_blank_from(line: &[u8], start: usize) -> bool {
    line[start..].iter().all(|b| matches!(b, b' ' | b'\t'))
}

fn is_thematic_break(rest: &[u8]) -> bool {
    let Some(&first) = rest.first() else {
        return false;
    };
    if !matches!(first, b'-' | b'*' | b'_') {
        return false;
    }
    let mut count = 0usize;
    for &b in rest {
        if b == first {
            count += 1;
        } else if !matches!(b, b' ' | b'\t') {
            return false;
        }
    }
    count >= 3
}

fn is_atx_heading(rest: &[u8]) -> bool {
    let hashes = rest.iter().take_while(|&&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return false;
    }
    matches!(rest.get(hashes), None | Some(b' ' | b'\t'))
}

fn is_setext_underline(rest: &[u8]) -> bool {
    let trimmed = trim_right_spaces(rest);
    let Some(&ch) = trimmed.first() else {
        return false;
    };
    matches!(ch, b'=' | b'-') && trimmed.iter().all(|&b| b == ch)
}

fn detect_fence_open(rest: &[u8]) -> Option<(u8, usize)> {
    let &ch = rest.first()?;
    if !matches!(ch, b'`' | b'~') {
        return None;
    }
    let len = rest.iter().take_while(|&&b| b == ch).count();
    if len < 3 {
        return None;
    }
    if ch == b'`' && rest[len..].contains(&b'`') {
        return None;
    }
    Some((ch, len))
}

fn is_fence_close(rest: &[u8], fence_char: u8, fence_len: usize) -> bool {
    let count = rest.iter().take_while(|&&b| b == fence_char).count();
    count >= fence_len && rest[count..].iter().all(|&b| matches!(b, b' ' | b'\t'))
}

/// Parse an unordered (`-`, `*`, `+`) or ordered (`1.`, `1)`) list marker at
/// `rest` (whose column is `start_col`).
/// Returns `(consumed_bytes, remaining_virtual_spaces, content_col)`.
fn parse_list_marker(rest: &[u8], start_col: usize) -> Option<(usize, usize, usize)> {
    if is_thematic_break(rest) {
        return None;
    }
    let marker_len = match *rest.first()? {
        b'-' | b'*' | b'+' => 1,
        b'0'..=b'9' => {
            let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
            if digits > 9 || !matches!(rest.get(digits), Some(b'.' | b')')) {
                return None;
            }
            digits + 1
        }
        _ => return None,
    };
    let after = &rest[marker_len..];
    if after.is_empty() {
        return Some((marker_len, 0, start_col + marker_len + 1));
    }
    if !matches!(after[0], b' ' | b'\t') {
        return None;
    }
    let marker_end_col = start_col + marker_len;
    let mut ws_bytes = 0usize;
    let mut col = marker_end_col;
    while ws_bytes < after.len() {
        match after[ws_bytes] {
            b' ' => {
                col += 1;
                ws_bytes += 1;
            }
            b'\t' => {
                col = (col / 4 + 1) * 4;
                ws_bytes += 1;
            }
            _ => break,
        }
    }
    if ws_bytes == after.len() {
        return Some((marker_len + ws_bytes, 0, marker_end_col + 1));
    }
    let extra_cols = col - marker_end_col;
    if extra_cols >= 5 {
        // CommonMark indented-code-in-list rule: only 1 column belongs to list marker;
        // preserve any remaining virtual spaces from a leading tab.
        let rem_vs = if after[0] == b'\t' {
            let tab_width = 4 - (marker_end_col % 4);
            tab_width.saturating_sub(1)
        } else {
            0
        };
        return Some((marker_len + 1, rem_vs, marker_end_col + 1));
    }
    Some((marker_len + ws_bytes, 0, col))
}

fn starts_with_ascii_ci(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && haystack[..needle.len()].eq_ignore_ascii_case(needle)
}

fn contains_ascii_ci(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

fn is_type6_html_tag(tag: &[u8]) -> bool {
    const TAGS: &[&[u8]] = &[
        b"address",
        b"article",
        b"aside",
        b"base",
        b"basefont",
        b"blockquote",
        b"body",
        b"caption",
        b"center",
        b"col",
        b"colgroup",
        b"dd",
        b"details",
        b"dialog",
        b"dir",
        b"div",
        b"dl",
        b"dt",
        b"fieldset",
        b"figcaption",
        b"figure",
        b"footer",
        b"form",
        b"frame",
        b"frameset",
        b"h1",
        b"h2",
        b"h3",
        b"h4",
        b"h5",
        b"h6",
        b"head",
        b"header",
        b"hr",
        b"html",
        b"iframe",
        b"legend",
        b"li",
        b"link",
        b"main",
        b"menu",
        b"menuitem",
        b"nav",
        b"noframes",
        b"ol",
        b"optgroup",
        b"option",
        b"p",
        b"param",
        b"search",
        b"section",
        b"summary",
        b"table",
        b"tbody",
        b"td",
        b"tfoot",
        b"th",
        b"thead",
        b"title",
        b"tr",
        b"track",
        b"ul",
    ];
    TAGS.iter().any(|t| tag.eq_ignore_ascii_case(t))
}

/// Detect a CommonMark HTML Type 7 line: a complete single opening or closing
/// HTML tag followed only by optional whitespace.
fn is_type7_html_line(rest: &[u8]) -> bool {
    let trimmed = trim_right_spaces(rest);
    if trimmed.len() < 3 || trimmed[0] != b'<' || *trimmed.last().unwrap() != b'>' {
        return false;
    }
    let closing = trimmed[1] == b'/';
    let mut i = if closing { 2 } else { 1 };
    if i >= trimmed.len() || !trimmed[i].is_ascii_alphabetic() {
        return false;
    }
    while i < trimmed.len() && (trimmed[i].is_ascii_alphanumeric() || trimmed[i] == b'-') {
        i += 1;
    }
    if closing {
        while i < trimmed.len() - 1 && matches!(trimmed[i], b' ' | b'\t') {
            i += 1;
        }
        return i == trimmed.len() - 1;
    }
    // Opening tag: ensure no unquoted `<` or `>` before the final `>`.
    let mut quote: Option<u8> = None;
    for &b in &trimmed[i..trimmed.len() - 1] {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if matches!(b, b'"' | b'\'') => quote = Some(b),
            None if matches!(b, b'<' | b'>') => return false,
            None => {}
        }
    }
    quote.is_none()
}

fn detect_html_block_start(rest: &[u8], in_paragraph: bool) -> Option<HtmlBlockKind> {
    if rest.first() != Some(&b'<') {
        return None;
    }
    for kw in [b"<pre".as_slice(), b"<script", b"<style", b"<textarea"] {
        if starts_with_ascii_ci(rest, kw)
            && matches!(rest.get(kw.len()), None | Some(b' ' | b'\t' | b'>'))
        {
            return Some(HtmlBlockKind::Type1);
        }
    }
    if rest.starts_with(b"<!--") {
        return Some(HtmlBlockKind::Comment);
    }
    if rest.starts_with(b"<?") {
        return Some(HtmlBlockKind::ProcessingInstruction);
    }
    if rest.starts_with(b"<![CDATA[") {
        return Some(HtmlBlockKind::Cdata);
    }
    if rest.len() >= 3 && rest[1] == b'!' && rest[2].is_ascii_alphabetic() {
        return Some(HtmlBlockKind::Declaration);
    }
    if !in_paragraph {
        let after_lt = if rest.get(1) == Some(&b'/') {
            &rest[2..]
        } else {
            &rest[1..]
        };
        let tag_len = after_lt
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric())
            .count();
        if tag_len > 0 && is_type6_html_tag(&after_lt[..tag_len]) {
            let tail = &after_lt[tag_len..];
            if tail.is_empty() || matches!(tail[0], b' ' | b'\t' | b'>') || tail.starts_with(b"/>")
            {
                return Some(HtmlBlockKind::UntilBlank);
            }
        }
        if is_type7_html_line(rest) {
            return Some(HtmlBlockKind::UntilBlank);
        }
    }
    None
}

fn html_block_closes_on_line(kind: HtmlBlockKind, line: &[u8]) -> bool {
    match kind {
        HtmlBlockKind::Type1 => {
            contains_ascii_ci(line, b"</pre>")
                || contains_ascii_ci(line, b"</script>")
                || contains_ascii_ci(line, b"</style>")
                || contains_ascii_ci(line, b"</textarea>")
        }
        HtmlBlockKind::Comment => line.windows(3).any(|w| w == b"-->"),
        HtmlBlockKind::ProcessingInstruction => line.windows(2).any(|w| w == b"?>"),
        HtmlBlockKind::Declaration => line.contains(&b'>'),
        HtmlBlockKind::Cdata => line.windows(3).any(|w| w == b"]]>"),
        HtmlBlockKind::UntilBlank => false,
    }
}

fn is_table_delimiter_row(rest: &[u8]) -> bool {
    if !rest.contains(&b'-')
        || !rest
            .iter()
            .all(|&b| matches!(b, b'|' | b'-' | b':' | b' ' | b'\t'))
    {
        return false;
    }
    let trimmed = trim_right_spaces(rest);
    let inner = trimmed.strip_prefix(b"|").unwrap_or(trimmed);
    let inner = inner.strip_suffix(b"|").unwrap_or(inner);
    if inner.is_empty() {
        return false;
    }
    inner.split(|&b| b == b'|').all(|cell| {
        let mut s = cell;
        while let Some(&b) = s.first() {
            if matches!(b, b' ' | b'\t') {
                s = &s[1..];
            } else {
                break;
            }
        }
        s = trim_right_spaces(s);
        let s = s.strip_prefix(b":").unwrap_or(s);
        let s = s.strip_suffix(b":").unwrap_or(s);
        !s.is_empty() && s.iter().all(|&b| b == b'-')
    })
}

fn preceding_backslashes(bytes: &[u8], pos: usize) -> usize {
    let mut count = 0usize;
    let mut i = pos;
    while i > 0 && bytes[i - 1] == b'\\' {
        count += 1;
        i -= 1;
    }
    count
}

fn find_closer_on_line(line: &[u8], from: usize, is_legacy: bool) -> Option<usize> {
    let mut i = from;
    if is_legacy {
        while i + 1 < line.len() {
            if line[i] == b'\\'
                && line[i + 1] == b']'
                && preceding_backslashes(line, i).is_multiple_of(2)
            {
                return Some(i);
            }
            i += 1;
        }
        return None;
    }
    while i < line.len() {
        if line[i] == b'$' {
            if !preceding_backslashes(line, i).is_multiple_of(2) {
                // Only this single `$` is backslash-escaped (e.g. `\$$$` -> `\$` + `$$`).
                i += 1;
                continue;
            }
            let run_start = i;
            while i < line.len() && line[i] == b'$' {
                i += 1;
            }
            if i - run_start == 2 {
                return Some(run_start);
            }
        } else {
            i += 1;
        }
    }
    None
}

fn has_unescaped_dollar(bytes: &[u8]) -> bool {
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'$' && preceding_backslashes(bytes, i).is_multiple_of(2) {
            return true;
        }
        i += 1;
    }
    false
}

/// Find the matching closing backtick run of exact length `tick_len` within the
/// current paragraph (starting on `start_line` at `after_open_pos`).
/// Stops immediately if a continuation line opens a block-interrupting construct
/// (blank line, fenced code block, ATX heading, thematic break, HTML block,
/// Setext underline, or list marker).
fn find_matching_code_span_end(
    src: &str,
    lines: &[LineSpan],
    start_line: usize,
    after_open_pos: usize,
    tick_len: usize,
    containers: &[ContainerStep],
) -> Option<(usize, usize)> {
    for (offset, line_span) in lines[start_line..].iter().enumerate() {
        let line_idx = start_line + offset;
        let line = line_span.bytes(src);
        let mut i = if offset == 0 {
            after_open_pos
        } else {
            let (payload_start, list_col, leading_cols, first_non_ws, _) =
                consume_containers(line, containers)?;
            if is_blank_from(line, payload_start) {
                return None;
            }
            let rest = &line[first_non_ws..];
            let rel_indent = leading_cols.saturating_sub(list_col);
            if rel_indent < 4
                && (detect_fence_open(rest).is_some()
                    || is_atx_heading(rest)
                    || is_thematic_break(rest)
                    || is_setext_underline(rest)
                    || detect_html_block_start(rest, true).is_some()
                    || parse_list_marker(rest, leading_cols).is_some())
            {
                return None;
            }
            payload_start
        };
        while i < line.len() {
            if line[i] == b'`' {
                let run_start = i;
                while i < line.len() && line[i] == b'`' {
                    i += 1;
                }
                if i - run_start == tick_len {
                    return Some((line_idx, i));
                }
            } else {
                i += 1;
            }
        }
    }
    None
}

fn search_multiline_closer(
    src: &str,
    lines: &[LineSpan],
    open_line: usize,
    open_byte: usize,
    containers: &[ContainerStep],
    is_legacy: bool,
) -> Option<ProtectedBlock> {
    if is_legacy {
        let open_span = lines[open_line];
        let after_open = open_byte + 2 - open_span.start;
        if has_unescaped_dollar(&open_span.bytes(src)[after_open..]) {
            return None;
        }
    }
    for (k, line_span) in lines.iter().enumerate().skip(open_line + 1) {
        let line = line_span.bytes(src);
        let (payload_start, list_col, leading_cols, first_non_ws, _) =
            consume_containers(line, containers)?;
        if is_blank_from(line, payload_start) {
            return None;
        }
        let rest = &line[first_non_ws..];

        // If opened inside a list item, a dedented line starting a new block
        // aborts an unclosed math delimiter instead of swallowing later items.
        if list_col > 0
            && leading_cols < list_col
            && (parse_list_marker(rest, leading_cols).is_some()
                || is_thematic_break(rest)
                || is_atx_heading(rest)
                || detect_fence_open(rest).is_some())
        {
            return None;
        }
        // Backtick code fences cannot legitimately occur inside LaTeX math.
        if leading_cols.saturating_sub(list_col) < 4
            && matches!(detect_fence_open(rest), Some((b'`', _)))
        {
            return None;
        }

        if let Some(close_rel) = find_closer_on_line(line, payload_start, is_legacy) {
            if is_legacy && has_unescaped_dollar(&line[payload_start..close_rel]) {
                return None;
            }
            return Some(ProtectedBlock {
                open_line,
                open_byte,
                close_line: k,
                close_byte: line_span.start + close_rel,
                containers: containers.to_vec(),
                is_legacy,
            });
        }
        if is_legacy && has_unescaped_dollar(&line[payload_start..]) {
            return None;
        }
    }
    None
}

fn protect_multiline_display_math<'a>(src: &'a str, opts: Options, legacy: bool) -> Cow<'a, str> {
    let lines = split_lines(src);
    if lines.len() < 2 {
        return Cow::Borrowed(src);
    }

    let mut protected: Vec<ProtectedBlock> = Vec::new();
    let mut fence: Option<FenceState> = None;
    let mut html_block: Option<HtmlBlockState> = None;
    let mut list_stack: Vec<(usize, usize)> = Vec::new();
    let mut prev_quote_depth = 0usize;
    let mut in_paragraph = false;
    let mut in_table = false;
    let tables_enabled = opts.contains(Options::ENABLE_TABLES);

    let mut line_idx = skip_frontmatter(src, &lines, opts);
    let mut resume_pos_on_line: Option<(usize, Vec<ContainerStep>)> = None;

    while line_idx < lines.len() {
        let line_span = lines[line_idx];
        let line = line_span.bytes(src);

        // Resuming mid-line after closing a multiline display math block or
        // multiline inline code span on this same line.
        if let Some((start_rel, resume_containers)) = resume_pos_on_line.take() {
            let outcome = scan_line_for_math(
                src,
                &lines,
                line_idx,
                start_rel,
                &resume_containers,
                legacy,
                &mut protected,
            );
            match outcome {
                LineScanOutcome::FinishedLine => {
                    line_idx += 1;
                }
                LineScanOutcome::JumpedTo(next_line, next_rel, next_containers) => {
                    line_idx = next_line;
                    resume_pos_on_line = Some((next_rel, next_containers));
                }
            }
            continue;
        }

        // 1. Active fenced code block (supports arbitrary quote/list container nesting)
        if let Some(ref f) = fence {
            match consume_containers(line, &f.containers) {
                None => {
                    fence = None;
                    in_paragraph = false;
                    in_table = false;
                    continue;
                }
                Some((payload_start, list_col, leading_cols, first_non_ws, rem_vs)) => {
                    let blank = is_blank_from(line, payload_start);
                    if !blank && list_col > 0 && leading_cols < list_col {
                        // Dedented out of the enclosing list item -> fence closed implicitly.
                        fence = None;
                        in_paragraph = false;
                        in_table = false;
                        continue;
                    }
                    if !blank {
                        let (close_ws, close_cols) =
                            scan_leading_indent(line, payload_start, rem_vs);
                        let _ = first_non_ws;
                        if close_cols < 4 && is_fence_close(&line[close_ws..], f.ch, f.len) {
                            fence = None;
                        }
                    }
                    line_idx += 1;
                    continue;
                }
            }
        }

        // 2. Active HTML block (supports arbitrary quote/list container nesting)
        if let Some(ref hb) = html_block {
            match consume_containers(line, &hb.containers) {
                None => {
                    html_block = None;
                    in_paragraph = false;
                    in_table = false;
                    continue;
                }
                Some((payload_start, list_col, leading_cols, _, _)) => {
                    let blank = is_blank_from(line, payload_start);
                    if blank {
                        if hb.kind == HtmlBlockKind::UntilBlank {
                            html_block = None;
                            in_paragraph = false;
                            in_table = false;
                        }
                        line_idx += 1;
                        continue;
                    }
                    if list_col > 0 && leading_cols < list_col {
                        html_block = None;
                        in_paragraph = false;
                        in_table = false;
                        continue;
                    }
                    if html_block_closes_on_line(hb.kind, &line[payload_start..]) {
                        html_block = None;
                    }
                    line_idx += 1;
                    continue;
                }
            }
        }

        let (quote_depth, after_q, vs) = parse_quote_prefix(line);
        if quote_depth != prev_quote_depth {
            in_paragraph = false;
            in_table = false;
            prev_quote_depth = quote_depth;
        }

        // 3. Blank line resets paragraph / table state
        if is_blank_from(line, after_q) {
            in_paragraph = false;
            in_table = false;
            line_idx += 1;
            continue;
        }

        let (mut non_ws, mut cols) = scan_leading_indent(line, after_q, vs);

        // Pop list items left behind by quote depth reduction or dedent.
        while let Some(&(lqd, lcol)) = list_stack.last() {
            if lqd > quote_depth || (lqd == quote_depth && cols < lcol) {
                list_stack.pop();
            } else {
                break;
            }
        }
        let mut base_col = list_stack
            .iter()
            .rev()
            .find(|(qd, _)| *qd == quote_depth)
            .map_or(0, |(_, c)| *c);

        // 4. Indented code block (>= 4 columns beyond container when not continuing a paragraph)
        if !in_paragraph && cols.saturating_sub(base_col) >= 4 {
            in_table = false;
            line_idx += 1;
            continue;
        }

        // 5. Strip nested list item markers (e.g. `- $$`, `1. $$`, `- - $$`)
        let mut started_list_item = false;
        while cols.saturating_sub(base_col) < 4 {
            let rest = &line[non_ws..];
            if let Some((consumed, rem_vs, content_col)) = parse_list_marker(rest, cols) {
                list_stack.push((quote_depth, content_col));
                base_col = content_col;
                non_ws += consumed;
                let (next_non_ws, next_cols) = scan_leading_indent(line, non_ws, rem_vs);
                non_ws = next_non_ws;
                cols = content_col + next_cols;
                in_paragraph = false;
                in_table = false;
                started_list_item = true;
                if non_ws >= line.len() {
                    break;
                }
            } else {
                break;
            }
        }

        if non_ws >= line.len() {
            line_idx += 1;
            continue;
        }

        // 5b. Check for blockquote nested inside a list item (e.g. `- > $$`, `- > ``` `)
        let mut inner_quotes = 0usize;
        if base_col > 0 && cols.saturating_sub(base_col) < 4 {
            let (iq, iq_pos, iq_vs) = parse_quote_prefix(&line[non_ws..]);
            if iq > 0 {
                inner_quotes = iq;
                let abs_after_iq = non_ws + iq_pos;
                if is_blank_from(line, abs_after_iq) {
                    in_paragraph = false;
                    in_table = false;
                    line_idx += 1;
                    continue;
                }
                let (next_non_ws, next_cols) = scan_leading_indent(line, abs_after_iq, iq_vs);
                non_ws = next_non_ws;
                cols = base_col + next_cols;
                in_paragraph = false;
                in_table = false;
            }
        }

        let rest = &line[non_ws..];
        let rel_indent = cols.saturating_sub(base_col);
        let containers = build_container_steps(quote_depth, base_col, inner_quotes);

        // 6. Indented code inside a newly opened list item / nested quote (e.g. `-     $$`, `-\t   $$`)
        if (started_list_item || inner_quotes > 0) && rel_indent >= 4 {
            in_table = false;
            line_idx += 1;
            continue;
        }

        // 7. Fenced code block opener
        if rel_indent < 4
            && let Some((fch, flen)) = detect_fence_open(rest)
        {
            fence = Some(FenceState {
                containers,
                ch: fch,
                len: flen,
            });
            in_paragraph = false;
            in_table = false;
            line_idx += 1;
            continue;
        }

        // 8. HTML block opener (Types 1–7)
        if rel_indent < 4
            && let Some(hkind) = detect_html_block_start(rest, in_paragraph)
        {
            if !html_block_closes_on_line(hkind, rest) {
                html_block = Some(HtmlBlockState {
                    containers,
                    kind: hkind,
                });
            }
            in_paragraph = false;
            in_table = false;
            line_idx += 1;
            continue;
        }

        // 9. ATX heading or thematic break cannot open a multiline display math span
        if rel_indent < 4 && (is_atx_heading(rest) || is_thematic_break(rest)) {
            in_paragraph = false;
            in_table = false;
            line_idx += 1;
            continue;
        }

        // 10. GFM table header/body rows are single-line and continue until blank or block interrupt
        if tables_enabled {
            if in_table {
                line_idx += 1;
                continue;
            }
            if rest.contains(&b'|')
                && let Some(next_line) = lines.get(line_idx + 1)
            {
                let next_bytes = next_line.bytes(src);
                if let Some((nq_end, nvs)) = consume_exact_quotes(next_bytes, quote_depth) {
                    let (n_non_ws, n_cols) = scan_leading_indent(next_bytes, nq_end, nvs);
                    if n_cols.saturating_sub(base_col) < 4
                        && is_table_delimiter_row(&next_bytes[n_non_ws..])
                    {
                        in_table = true;
                        in_paragraph = false;
                        line_idx += 2;
                        continue;
                    }
                }
            }
        }

        // 11. Setext underline outside display math ends the preceding paragraph
        if in_paragraph && rel_indent < 4 && is_setext_underline(rest) {
            in_paragraph = false;
            line_idx += 1;
            continue;
        }

        // 12. Scan paragraph content line for inline code spans and multiline display math
        in_paragraph = true;
        let outcome = scan_line_for_math(
            src,
            &lines,
            line_idx,
            non_ws,
            &containers,
            legacy,
            &mut protected,
        );
        match outcome {
            LineScanOutcome::FinishedLine => {
                line_idx += 1;
            }
            LineScanOutcome::JumpedTo(next_line, next_rel, next_containers) => {
                line_idx = next_line;
                resume_pos_on_line = Some((next_rel, next_containers));
            }
        }
    }

    verify_and_mask_blocks(src, &lines, opts, protected)
}

/// Apply candidate masks and verify via `pulldown-cmark` that EVERY masked
/// candidate actually parses as an atomic `Event::DisplayMath` covering its
/// exact delimiter byte span. Any candidate that falls inside another construct
/// (link reference definition title, inline link title, HTML comment/block,
/// inline math, table, code block) is dropped and left verbatim so zero `'x'`
/// mask bytes can ever leak into output.
fn verify_and_mask_blocks<'a>(
    src: &'a str,
    lines: &[LineSpan],
    opts: Options,
    mut candidates: Vec<ProtectedBlock>,
) -> Cow<'a, str> {
    for _ in 0..4 {
        if candidates.is_empty() {
            return Cow::Borrowed(src);
        }
        let mut buf = src.as_bytes().to_vec();
        for block in &candidates {
            apply_mask(&mut buf, src, lines, block);
        }
        let owned = String::from_utf8(buf).expect("masked markdown buffer must remain valid UTF-8");
        debug_assert_eq!(owned.len(), src.len());

        let mut emitted_display: HashSet<(usize, usize)> = HashSet::new();
        for (ev, r) in Parser::new_ext(&owned, opts).into_offset_iter() {
            if matches!(ev, Event::DisplayMath(_)) {
                emitted_display.insert((r.start, r.end));
            }
        }
        let before_len = candidates.len();
        candidates.retain(|b| emitted_display.contains(&(b.open_byte, b.close_byte + 2)));
        if candidates.len() == before_len {
            return Cow::Owned(owned);
        }
    }
    Cow::Borrowed(src)
}

enum LineScanOutcome {
    FinishedLine,
    JumpedTo(usize, usize, Vec<ContainerStep>),
}

#[allow(clippy::too_many_arguments)]
fn scan_line_for_math(
    src: &str,
    lines: &[LineSpan],
    line_idx: usize,
    start_rel: usize,
    containers: &[ContainerStep],
    legacy: bool,
    protected: &mut Vec<ProtectedBlock>,
) -> LineScanOutcome {
    let line_span = lines[line_idx];
    let line = line_span.bytes(src);
    let mut i = start_rel;

    while i < line.len() {
        match line[i] {
            b'`' => {
                if !preceding_backslashes(line, i).is_multiple_of(2) {
                    i += 1;
                    continue;
                }
                let run_start = i;
                while i < line.len() && line[i] == b'`' {
                    i += 1;
                }
                let tick_len = i - run_start;
                if let Some((end_line, end_rel)) =
                    find_matching_code_span_end(src, lines, line_idx, i, tick_len, containers)
                {
                    if end_line == line_idx {
                        i = end_rel;
                    } else {
                        return LineScanOutcome::JumpedTo(end_line, end_rel, containers.to_vec());
                    }
                }
            }
            b'$' => {
                if !preceding_backslashes(line, i).is_multiple_of(2) {
                    // Only this single `$` is backslash-escaped (e.g. `\$$$` -> `\$` + `$$`).
                    i += 1;
                    continue;
                }
                let run_start = i;
                while i < line.len() && line[i] == b'$' {
                    i += 1;
                }
                if i - run_start == 2 {
                    if let Some(close_rel) = find_closer_on_line(line, i, false) {
                        i = close_rel + 2;
                    } else if let Some(block) = search_multiline_closer(
                        src,
                        lines,
                        line_idx,
                        line_span.start + run_start,
                        containers,
                        false,
                    ) {
                        let next_line = block.close_line;
                        let next_rel = block.close_byte + 2 - lines[next_line].start;
                        protected.push(block);
                        return LineScanOutcome::JumpedTo(next_line, next_rel, containers.to_vec());
                    }
                }
            }
            b'\\'
                if legacy
                    && line.get(i + 1) == Some(&b'[')
                    && preceding_backslashes(line, i).is_multiple_of(2) =>
            {
                if let Some(close_rel) = find_closer_on_line(line, i + 2, true) {
                    // Single-line `\[ ... \]` is delegated to Phase 2.
                    i = close_rel + 2;
                } else if let Some(block) = search_multiline_closer(
                    src,
                    lines,
                    line_idx,
                    line_span.start + i,
                    containers,
                    true,
                ) {
                    let next_line = block.close_line;
                    let next_rel = block.close_byte + 2 - lines[next_line].start;
                    protected.push(block);
                    return LineScanOutcome::JumpedTo(next_line, next_rel, containers.to_vec());
                } else {
                    i += 2;
                }
            }
            _ => {
                i += 1;
            }
        }
    }

    LineScanOutcome::FinishedLine
}

fn apply_mask(buf: &mut [u8], src: &str, lines: &[LineSpan], block: &ProtectedBlock) {
    if block.is_legacy {
        buf[block.open_byte] = b'$';
        buf[block.open_byte + 1] = b'$';
        buf[block.close_byte] = b'$';
        buf[block.close_byte + 1] = b'$';
    }

    // Opening line: mask everything after opening 2-byte delimiter up to content_end.
    let open_span = lines[block.open_line];
    for b in &mut buf[block.open_byte + 2..open_span.content_end] {
        *b = b'x';
    }

    // Interior lines: preserve container prefixes (`> ` and list indent), mask payload.
    for line_span in &lines[block.open_line + 1..block.close_line] {
        let line = line_span.bytes(src);
        let payload_rel = consume_containers(line, &block.containers).map_or(0, |r| r.0);
        let mask_start = line_span.start + payload_rel;
        for b in &mut buf[mask_start..line_span.content_end] {
            *b = b'x';
        }
    }

    // Closing line: preserve container prefixes, mask everything before closing delimiter.
    let close_span = lines[block.close_line];
    let close_line = close_span.bytes(src);
    let payload_rel = consume_containers(close_line, &block.containers).map_or(0, |r| r.0);
    let close_mask_start = (close_span.start + payload_rel).min(block.close_byte);
    for b in &mut buf[close_mask_start..block.close_byte] {
        *b = b'x';
    }
}

// ---------------------------------------------------------------------------
// Phase 2: Existing inline/single-line legacy `\(...\)` and `\[...\]` pass
// ---------------------------------------------------------------------------

fn apply_inline_legacy_delimiters(out: &mut Cow<'_, str>, opts: Options, d: &DialectOptions) {
    let pairs: Vec<(usize, usize)> = {
        let src = out.as_ref();
        let mut found = Vec::new();
        let mut opened = None;
        let mut literal = false;
        for (ev, r) in Parser::new_ext(src, opts).into_offset_iter() {
            match ev {
                Event::Start(Tag::CodeBlock(_) | Tag::MetadataBlock(_)) => literal = true,
                Event::End(TagEnd::CodeBlock | TagEnd::MetadataBlock(_)) => literal = false,
                Event::Text(_) if !literal => {
                    let i = r.start;
                    if i == 0 || src.as_bytes()[i - 1] != b'\\' {
                        continue;
                    }
                    let ch = src.as_bytes().get(i).copied();
                    match (opened, ch) {
                        (None, Some(b'(')) if d.enable_inline_math => opened = Some((i - 1, b')')),
                        (None, Some(b'[')) => opened = Some((i - 1, b']')),
                        (Some((a, end)), Some(c)) if c == end => {
                            opened = None;
                            if i > a + 3 && !src[a + 2..i - 1].contains('$') {
                                found.push((a, i - 1));
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
                Event::SoftBreak if matches!(opened, Some((_, b']'))) => continue,
                _ => {}
            }
            opened = None;
        }
        found
    };
    if !pairs.is_empty() {
        let buf = out.to_mut();
        for (open, close) in pairs {
            buf.replace_range(open..open + 2, "$$");
            buf.replace_range(close..close + 2, "$$");
        }
    }
}

// ---------------------------------------------------------------------------
// Verbatim restoration of masked multiline display-math events
// ---------------------------------------------------------------------------

/// Split `s` into `(line_content, line_ending)` pairs preserving `\r\n`, `\n`,
/// and bare `\r` endings identically. Always yields at least one segment.
fn split_lines_with_endings(s: &str) -> Vec<(&str, &str)> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            if bytes.get(i + 1) == Some(&b'\n') {
                out.push((&s[start..i], &s[i..i + 2]));
                i += 2;
                start = i;
            } else {
                out.push((&s[start..i], &s[i..i + 1]));
                i += 1;
                start = i;
            }
        } else if bytes[i] == b'\n' {
            out.push((&s[start..i], &s[i..i + 1]));
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    out.push((&s[start..], ""));
    out
}

fn restore_display_math<'a>(src: &'a str, r: Range<usize>, body: CowStr<'a>) -> Event<'a> {
    let Some(raw_span) = src.get(r) else {
        return Event::DisplayMath(body);
    };
    let valid_delims = raw_span.len() >= 4
        && ((raw_span.starts_with("$$") && raw_span.ends_with("$$"))
            || (raw_span.starts_with(r"\[") && raw_span.ends_with(r"\]")));
    if !valid_delims {
        return Event::DisplayMath(body);
    }

    let raw_inner = &raw_span[2..raw_span.len() - 2];
    if body.as_ref() == raw_inner {
        return Event::DisplayMath(body);
    }
    // Single-line display math is never masked in Phase 1; leave pulldown's
    // own output (e.g. table `\|` unescaping) untouched.
    if !raw_inner.contains('\n') && !raw_inner.contains('\r') {
        return Event::DisplayMath(body);
    }

    let raw_segs = split_lines_with_endings(raw_inner);
    let body_segs = split_lines_with_endings(body.as_ref());
    if raw_segs.len() != body_segs.len() {
        return Event::DisplayMath(body);
    }

    let mut prefixes: Vec<usize> = Vec::with_capacity(raw_segs.len());
    let mut any_prefix = false;

    for (seg_idx, ((raw_content, raw_end), (body_content, body_end))) in
        raw_segs.iter().zip(body_segs.iter()).enumerate()
    {
        if raw_end != body_end || body_content.len() > raw_content.len() {
            return Event::DisplayMath(body);
        }
        let prefix_len = raw_content.len() - body_content.len();
        if seg_idx == 0 && prefix_len != 0 {
            return Event::DisplayMath(body);
        }
        if !raw_content.is_char_boundary(prefix_len) {
            return Event::DisplayMath(body);
        }
        if !raw_content.as_bytes()[..prefix_len]
            .iter()
            .all(|&b| matches!(b, b' ' | b'\t' | b'>'))
        {
            return Event::DisplayMath(body);
        }
        let raw_tail = &raw_content[prefix_len..];
        if !is_expected_masked_or_verbatim(raw_tail.as_bytes(), body_content.as_bytes()) {
            return Event::DisplayMath(body);
        }
        if prefix_len > 0 {
            any_prefix = true;
        }
        prefixes.push(prefix_len);
    }

    if !any_prefix {
        return Event::DisplayMath(CowStr::Borrowed(raw_inner));
    }

    let mut restored = String::with_capacity(body.len());
    for ((raw_content, raw_end), prefix_len) in raw_segs.into_iter().zip(prefixes) {
        restored.push_str(&raw_content[prefix_len..]);
        restored.push_str(raw_end);
    }
    Event::DisplayMath(restored.into())
}

fn is_expected_masked_or_verbatim(raw_tail: &[u8], body_content: &[u8]) -> bool {
    if body_content == raw_tail {
        return true;
    }
    // Allow optional leading whitespace/tabs that straddled container indentation
    // (identical to `raw_tail`), followed solely by masked `'x'` bytes.
    let mut i = 0usize;
    while i < body_content.len()
        && matches!(body_content[i], b' ' | b'\t')
        && body_content[i] == raw_tail[i]
    {
        i += 1;
    }
    body_content[i..].iter().all(|&b| b == b'x')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delimiters_keep_offsets_and_code() {
        let s = r"中文 \(x^2\) and `\(raw\)`

\[
y
\]

```txt
\(code\)
```";
        let opts = Options::ENABLE_MATH;
        let d = DialectOptions::default();
        let norm = input(s, opts, &d);
        assert_eq!(s.len(), norm.len());
        assert!(norm.contains(r"`\(raw\)`") && norm.contains(r"\(code\)"));
        let e: Vec<_> = events(s, &norm, opts, &d).collect();
        assert!(
            e.iter()
                .any(|v| matches!(v, Event::InlineMath(x) if &**x == "x^2")),
            "{e:?}"
        );
        assert!(
            e.iter()
                .any(|v| matches!(v, Event::DisplayMath(x) if x.trim() == "y"))
        );
    }
}
