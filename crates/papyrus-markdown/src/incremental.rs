//! Conservative incremental re-parsing for immutable document snapshots.
//!
//! [`reparse`] updates a [`ParsedDocument`] from an old frozen snapshot to a
//! new one. It reads both texts, locates the changed byte span by a
//! common-prefix/suffix diff, and selects a bounded re-parse window around the
//! touched top-level blocks. The window is re-parsed with the exact same
//! full-document parser and spliced into the old result: prefix events keep
//! their ranges, suffix events and blocks shift by the length delta, and
//! block/event indices are rebased. When local safety cannot be proven the
//! caller runs a full parse on its chosen thread ([`ReparseStrategy::Full`]).
//!
//! # Safety rules
//!
//! The first incremental path deliberately accepts a single isolated paragraph
//! or ATX heading with simple textual content. Its source and replacement must
//! each remain a nonempty physical line with the same Markdown prefix and line
//! ending, separated from neighbours by complete blank lines. Formatting,
//! structural edits, references, footnotes and math fall back to a full parse.
//! This keeps the local window independent of neighbouring parser state.
//!
//! # Contract
//!
//! * `old` must describe `old_snapshot` ([`ParsedDocument::matches`]) and be
//!   structurally sound; it is re-validated strictly before use. Both
//!   snapshots must be non-large and below [`LARGE_THRESHOLD`].
//! * The math mode must match the one used to produce `old`: use
//!   [`reparse_with_math`] exactly when `old` came from [`crate::parse_with_math`].
//! * The returned document always carries the identity of `new_snapshot`;
//!   callers discard stale results with [`ParsedDocument::matches`].
//! * Works for any transition (edit, undo, redo, multi-edit transactions):
//!   the changed span is derived from the actual texts, not from caller
//!   supplied edit ranges.
//!
//! Errors: `InvalidInput` for stale/oversized inputs or a math-mode mismatch,
//! `InvalidData` for a corrupt old parse or an internal inconsistency,
//! `Interrupted` when `cancel` is set. Read errors propagate unchanged.
//! Cancellation is checked before work, around reads, during the diff,
//! validation, window parsing and splicing.

use crate::{Block, BlockKind, ParsedDocument, ReferenceDefinition, SourceEvent};
use papyrus_core::{Document, LARGE_THRESHOLD, Snapshot};
use pulldown_cmark::{Event, TagEnd};
use std::io;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

/// Upper bound (in bytes of new text) for a local re-parse window. Windows
/// that would exceed it fall back to a full parse.
pub const MAX_REPARSE_WINDOW: u64 = 64 * 1024;

/// Which path produced a re-parse result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReparseStrategy {
    /// The texts are byte-identical; only the document identity was refreshed.
    Unchanged,
    /// A bounded window was re-parsed and spliced into the old parse.
    /// `source` is the window range in **new** snapshot coordinates.
    Window { source: Range<u64> },
    /// Local safety could not be proven; the whole document was re-parsed.
    Full,
}

/// A re-parse result together with the path that produced it.
#[derive(Debug, Clone, PartialEq)]
pub struct ReparseOutcome {
    pub document: ParsedDocument,
    pub strategy: ReparseStrategy,
}

#[derive(Clone, Copy)]
enum ParseMode<'a> {
    Math(bool),
    Dialect(&'a papyrus_config::DialectOptions),
}

impl ParseMode<'_> {
    fn enable_math(self) -> bool {
        match self {
            Self::Math(b) => b,
            Self::Dialect(_) => true,
        }
    }

    fn parse_text(
        self,
        snapshot: &Snapshot,
        text: &str,
        cancel: &AtomicBool,
    ) -> io::Result<ParsedDocument> {
        match self {
            Self::Math(enabled) => crate::parse_with_options_raw(
                snapshot,
                text,
                crate::parser_options(enabled),
                u64::from(enabled),
                None,
                cancel,
            ),
            Self::Dialect(d) => crate::parse_dialect_text(snapshot, text, d, cancel),
        }
    }
}

/// Conservatively update `old` (which must match `old_snapshot`) to
/// `new_snapshot`. Math syntax stays ordinary source text, matching
/// [`crate::parse`]. See the module documentation for the safety rules.
pub fn reparse(
    old: &ParsedDocument,
    old_snapshot: &Snapshot,
    new_snapshot: &Snapshot,
    cancel: &AtomicBool,
) -> io::Result<ReparseOutcome> {
    reparse_document(
        old,
        old_snapshot,
        new_snapshot,
        &crate::read_source(new_snapshot, cancel)?,
        cancel,
        ParseMode::Math(false),
    )
}

/// Like [`reparse`], but with `ENABLE_MATH`, matching
/// [`crate::parse_with_math`]. `old` must have been produced with math
/// enabled as well.
pub fn reparse_with_math(
    old: &ParsedDocument,
    old_snapshot: &Snapshot,
    new_snapshot: &Snapshot,
    cancel: &AtomicBool,
) -> io::Result<ReparseOutcome> {
    reparse_document(
        old,
        old_snapshot,
        new_snapshot,
        &crate::read_source(new_snapshot, cancel)?,
        cancel,
        ParseMode::Math(true),
    )
}

/// Incremental re-parse parameterized by unified [`papyrus_config::DialectOptions`].
/// Falls back cleanly to a full dialect parse if `options_fingerprint` changed.
pub fn reparse_with_dialect(
    old: &ParsedDocument,
    old_snapshot: &Snapshot,
    new_snapshot: &Snapshot,
    dialect: &papyrus_config::DialectOptions,
    cancel: &AtomicBool,
) -> io::Result<ReparseOutcome> {
    let text = crate::read_source(new_snapshot, cancel)?;
    reparse_dialect_text(old, old_snapshot, new_snapshot, &text, dialect, cancel)
}

fn reparse_dialect_text(
    old: &ParsedDocument,
    old_snapshot: &Snapshot,
    new_snapshot: &Snapshot,
    text: &str,
    dialect: &papyrus_config::DialectOptions,
    cancel: &AtomicBool,
) -> io::Result<ReparseOutcome> {
    let mode = ParseMode::Dialect(dialect);
    if old.options_fingerprint != dialect.options_fingerprint() {
        return full_fallback(new_snapshot, text, cancel, mode);
    }
    reparse_document(old, old_snapshot, new_snapshot, text, cancel, mode)
}

/// Materialize the current snapshot once for parsing, projection and table layout.
/// A stale or invalid previous result can be discarded. Cancellation must propagate.
pub fn prepare_preview(
    previous: Option<(&Snapshot, &ParsedDocument, &crate::Projection)>,
    snapshot: &Snapshot,
    dialect: &papyrus_config::DialectOptions,
    cancel: &AtomicBool,
) -> io::Result<(ParsedDocument, crate::projection::Projection, String)> {
    let source = crate::read_source(snapshot, cancel)?;
    let full = || crate::parse_dialect_text(snapshot, &source, dialect, cancel);
    let previous = previous.filter(|(before, old, proj)| {
        !before.is_large()
            && before.len() < LARGE_THRESHOLD
            && old.matches(before)
            && old.options_fingerprint == dialect.options_fingerprint()
            && proj.options_fingerprint == old.options_fingerprint
            && proj.version == old.version
            && proj.content_id == old.content_id
            && proj.source_len == old.source_len
            && proj.blocks.len() == old.blocks.len()
    });
    if let Some((before, old, projection)) = previous {
        match try_fast_preview_reparse(before, old, projection, snapshot, &source, dialect, cancel)
        {
            Ok(Some((parsed, proj))) => return Ok((parsed, proj, source)),
            Ok(None) => {
                // Full-parse fallback still reuses unchanged projected blocks when safe.
                let parsed = full()?;
                let old_text = crate::read_source(before, cancel)?;
                let proj = crate::projection::project_reusing(
                    &parsed,
                    &source,
                    dialect,
                    cancel,
                    Some((old, projection, &old_text)),
                )?;
                return Ok((parsed, proj, source));
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(e),
            Err(_) => {}
        }
    }
    let parsed = full()?;
    let projection = crate::projection::project_with_dialect(&parsed, &source, dialect, cancel)?;
    Ok((parsed, projection, source))
}

/// Fast incremental path for `prepare_preview` that diffs `before` directly
/// against `new_text` without allocating a full copy of the old snapshot, and
/// splices both `ParsedDocument` and `Projection` in one coordinated pass.
fn try_fast_preview_reparse(
    before: &Snapshot,
    old: &ParsedDocument,
    prior: &crate::Projection,
    new_snapshot: &Snapshot,
    new_text: &str,
    dialect: &papyrus_config::DialectOptions,
    cancel: &AtomicBool,
) -> io::Result<Option<(ParsedDocument, crate::Projection)>> {
    check_cancel(cancel)?;
    if before.len() != old.source_len || new_text.len() as u64 != new_snapshot.len() {
        return Ok(None);
    }
    let Some((changed_start, old_changed_end, new_changed_end)) =
        before.diff_with_str(new_text, cancel)?
    else {
        return Ok(None);
    };
    if changed_start == old_changed_end && changed_start == new_changed_end {
        let mut document = old.clone();
        document.version = new_snapshot.version();
        document.content_id = new_snapshot.content_id();
        let mut proj = prior.clone();
        proj.version = new_snapshot.version();
        proj.content_id = new_snapshot.content_id();
        return Ok(Some((document, proj)));
    }
    if !old.references.is_empty() || old.has_footnotes {
        return Ok(None);
    }

    let delta = new_text.len() as i64 - old.source_len as i64;
    let Some(plan) = select_window_from_snapshot(
        old,
        before,
        new_text,
        changed_start,
        old_changed_end,
        delta,
        cancel,
    )?
    else {
        return Ok(None);
    };
    let new_window_end = (plan.we as i64 + delta) as u64;
    let window_text = &new_text[plan.ws as usize..new_window_end as usize];
    let old_window_text = before.read(plan.ws..plan.we)?;
    let touches_display_math = old.blocks[plan.first].kind == BlockKind::DisplayMath
        || old_window_text.contains("$$")
        || window_text.contains("$$")
        || old_window_text.contains("\\[")
        || window_text.contains("\\[")
        || old_window_text.contains("\\]")
        || window_text.contains("\\]");
    if touches_display_math
        || crate::equations::window_requires_full_reparse(
            &old_window_text,
            window_text,
            old.has_doc_macros,
            old.has_eq_labels,
        )
    {
        return Ok(None);
    }

    let mode = ParseMode::Dialect(dialect);
    let window_document = Document::new(window_text);
    let window_parsed = mode.parse_text(&window_document.snapshot(), window_text, cancel)?;
    check_cancel(cancel)?;
    if !window_parsed.references.is_empty()
        || window_parsed.has_footnotes
        || window_parsed.blocks.len() != 1
        || window_parsed.blocks[0].kind != old.blocks[plan.first].kind
        || window_parsed.blocks[0].source != (0..window_text.len() as u64)
    {
        return Ok(None);
    }

    let replaced_count = window_parsed.blocks.len();
    let parsed = splice(old, &window_parsed, &plan, delta, new_snapshot, cancel)?;
    let projection = crate::projection::project_window_splice(
        &parsed,
        new_text,
        dialect,
        prior,
        crate::projection::WindowSplice {
            first: plan.first,
            last_exclusive: plan.last_exclusive,
            replaced_count,
            delta,
        },
        cancel,
    )?;
    Ok(Some((parsed, projection)))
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
            "markdown incremental reparse canceled",
        ));
    }
    Ok(())
}

fn full_fallback(
    new_snapshot: &Snapshot,
    new_text: &str,
    cancel: &AtomicBool,
    mode: ParseMode<'_>,
) -> io::Result<ReparseOutcome> {
    let document = mode.parse_text(new_snapshot, new_text, cancel)?;
    Ok(ReparseOutcome {
        document,
        strategy: ReparseStrategy::Full,
    })
}

fn reparse_document(
    old: &ParsedDocument,
    old_snapshot: &Snapshot,
    new_snapshot: &Snapshot,
    new_text: &str,
    cancel: &AtomicBool,
    mode: ParseMode<'_>,
) -> io::Result<ReparseOutcome> {
    check_cancel(cancel)?;
    if old_snapshot.is_large()
        || old_snapshot.len() >= LARGE_THRESHOLD
        || new_snapshot.is_large()
        || new_snapshot.len() >= LARGE_THRESHOLD
    {
        return Err(invalid(
            "incremental reparse requires both snapshots below the full-parse size limit",
        ));
    }
    if !old.matches(old_snapshot) {
        return Err(invalid(
            "old parse does not match the old snapshot identity or length",
        ));
    }

    let old_text = old_snapshot.read(0..old_snapshot.len())?;
    reparse_text(old, &old_text, new_snapshot, new_text, cancel, mode)
}

fn reparse_text(
    old: &ParsedDocument,
    old_text: &str,
    new_snapshot: &Snapshot,
    new_text: &str,
    cancel: &AtomicBool,
    mode: ParseMode<'_>,
) -> io::Result<ReparseOutcome> {
    let enable_math = mode.enable_math();
    check_cancel(cancel)?;
    if old_text.len() as u64 != old.source_len || new_text.len() as u64 != new_snapshot.len() {
        return Err(malformed(
            "snapshot length does not match the text read from it",
        ));
    }

    let flags = validate_old(old, old_text, enable_math, cancel)?;
    let (changed_start, old_changed_end, new_changed_end) = diff_span(old_text, new_text, cancel)?;
    if changed_start == old_changed_end && changed_start == new_changed_end {
        let mut document = old.clone();
        document.version = new_snapshot.version();
        document.content_id = new_snapshot.content_id();
        return Ok(ReparseOutcome {
            document,
            strategy: ReparseStrategy::Unchanged,
        });
    }
    // Global definitions can change events anywhere in the document.
    if flags.has_references || flags.has_footnotes {
        return full_fallback(new_snapshot, new_text, cancel, mode);
    }

    let delta = new_text.len() as i64 - old_text.len() as i64;
    let Some(plan) = select_window(
        old,
        old_text,
        new_text,
        changed_start,
        old_changed_end,
        delta,
        cancel,
    )?
    else {
        return full_fallback(new_snapshot, new_text, cancel, mode);
    };
    let new_window_end = (plan.we as i64 + delta) as u64;
    let window_text = &new_text[plan.ws as usize..new_window_end as usize];
    if enable_math {
        let old_window_text = &old_text[plan.ws as usize..plan.we as usize];
        let touches_display_math = old.blocks[plan.first].kind == BlockKind::DisplayMath
            || old_window_text.contains("$$")
            || window_text.contains("$$")
            || old_window_text.contains("\\[")
            || window_text.contains("\\[")
            || old_window_text.contains("\\]")
            || window_text.contains("\\]");
        // All edited displays already take the full path. References, labels,
        // numbered environments, or document-level macros also require full scope.
        let needs_doc_math = matches!(mode, ParseMode::Dialect(_))
            && crate::equations::window_requires_full_reparse(
                old_window_text,
                window_text,
                old.has_doc_macros,
                old.has_eq_labels,
            );
        if touches_display_math || needs_doc_math {
            return full_fallback(new_snapshot, new_text, cancel, mode);
        }
    }

    // Re-parse the window with the exact full-document parser so event
    // semantics cannot drift between the two paths.
    let window_document = Document::new(window_text);
    let window_parsed = mode.parse_text(&window_document.snapshot(), window_text, cancel)?;
    check_cancel(cancel)?;

    // The isolated parse must have the same single block kind and cover
    // the entire selected window. Any unexpected structure takes the full path.
    if !window_parsed.references.is_empty()
        || window_parsed.has_footnotes
        || window_parsed.blocks.len() != 1
        || window_parsed.blocks[0].kind != old.blocks[plan.first].kind
        || window_parsed.blocks[0].source != (0..window_text.len() as u64)
    {
        return full_fallback(new_snapshot, new_text, cancel, mode);
    }

    let document = splice(old, &window_parsed, &plan, delta, new_snapshot, cancel)?;
    Ok(ReparseOutcome {
        document,
        strategy: ReparseStrategy::Window {
            source: plan.ws..new_window_end,
        },
    })
}

/// Strict structural validation of the old parse against the old text.
struct OldFlags {
    has_references: bool,
    has_footnotes: bool,
}

fn validate_old(
    old: &ParsedDocument,
    text: &str,
    enable_math: bool,
    cancel: &AtomicBool,
) -> io::Result<OldFlags> {
    if old.source_len != text.len() as u64 {
        return Err(malformed(
            "old parse length does not match the old snapshot text",
        ));
    }
    let mut flags = OldFlags {
        has_references: !old.references.is_empty(),
        has_footnotes: false,
    };
    let mut source_cursor = 0u64;
    let mut event_cursor = 0usize;
    for (block_idx, block) in old.blocks.iter().enumerate() {
        if block_idx.is_multiple_of(4096) {
            check_cancel(cancel)?;
        }
        if block.source.start != source_cursor
            || block.source.start > block.source.end
            || block.source.end > old.source_len
        {
            return Err(malformed(
                "old parse blocks do not tile the source without gaps or overlaps",
            ));
        }
        if block.events.start > block.events.end || block.events.end > old.events.len() {
            return Err(malformed("old parse block event range is invalid"));
        }
        if block.kind == BlockKind::SourceGap {
            if block.events.start != block.events.end || block.events.start != event_cursor {
                return Err(malformed("old parse source gap carries events"));
            }
        } else {
            if block.events.start != event_cursor || block.events.end == block.events.start {
                return Err(malformed(
                    "old parse block event ranges are not contiguous or empty",
                ));
            }
            let first = &old.events[block.events.start];
            let last = &old.events[block.events.end - 1];
            match block.kind {
                BlockKind::Container(end) => {
                    if block.events.end - block.events.start < 2 {
                        return Err(malformed("old parse container block is too short"));
                    }
                    match &first.event {
                        Event::Start(tag) if tag.to_end() == end => {}
                        _ => {
                            return Err(malformed(
                                "old parse container block does not start with its Start tag",
                            ));
                        }
                    }
                    match &last.event {
                        Event::End(tag_end) if *tag_end == end => {}
                        _ => {
                            return Err(malformed(
                                "old parse container block does not end with its End tag",
                            ));
                        }
                    }
                    if end == TagEnd::FootnoteDefinition {
                        flags.has_footnotes = true;
                    }
                }
                BlockKind::Rule => {
                    if block.events.end - block.events.start != 1
                        || !matches!(first.event, Event::Rule)
                    {
                        return Err(malformed("old parse rule block is not a single Rule event"));
                    }
                }
                BlockKind::DisplayMath => {
                    if block.events.end - block.events.start != 1
                        || !matches!(first.event, Event::DisplayMath(_))
                    {
                        return Err(malformed(
                            "old parse display math block is not a single DisplayMath event",
                        ));
                    }
                }
                BlockKind::Other => {
                    if block.events.end - block.events.start != 1
                        || matches!(first.event, Event::Start(_) | Event::End(_))
                    {
                        return Err(malformed("old parse leaf block is not a single leaf event"));
                    }
                }
                BlockKind::SourceGap => unreachable!(),
            }
            event_cursor = block.events.end;
        }
        for event in &old.events[block.events.start..block.events.end] {
            if event.source.start > event.source.end
                || event.source.start < block.source.start
                || event.source.end > block.source.end
            {
                return Err(malformed("old parse event range escapes its block"));
            }
            if !text.is_char_boundary(event.source.start as usize)
                || !text.is_char_boundary(event.source.end as usize)
            {
                return Err(malformed("old parse event range splits a UTF-8 character"));
            }
            match &event.event {
                Event::FootnoteReference(_) => flags.has_footnotes = true,
                Event::InlineMath(_) | Event::DisplayMath(_) if !enable_math => {
                    return Err(invalid(
                        "old parse was produced with math enabled but this reparse disables math",
                    ));
                }
                _ => {}
            }
        }
        source_cursor = block.source.end;
    }
    if source_cursor != old.source_len || event_cursor != old.events.len() {
        return Err(malformed("old parse does not cover the whole source"));
    }

    let mut previous: Option<&ReferenceDefinition> = None;
    for reference in &old.references {
        check_cancel(cancel)?;
        if reference.source.start > reference.source.end
            || reference.source.end > old.source_len
            || !text.is_char_boundary(reference.source.start as usize)
            || !text.is_char_boundary(reference.source.end as usize)
        {
            return Err(malformed("old parse reference range is invalid"));
        }
        if let Some(previous) = previous {
            let left = (
                previous.source.start,
                previous.source.end,
                previous.label.as_str(),
            );
            let right = (
                reference.source.start,
                reference.source.end,
                reference.label.as_str(),
            );
            if left > right {
                return Err(malformed("old parse references are not sorted"));
            }
        }
        previous = Some(reference);
    }
    Ok(flags)
}

/// Longest common prefix/suffix diff. Returns `(changed_start, old_end,
/// new_end)`; the changed span starts at the same position in both texts.
fn diff_span(old: &str, new: &str, cancel: &AtomicBool) -> io::Result<(u64, u64, u64)> {
    let a = old.as_bytes();
    let b = new.as_bytes();
    let limit = a.len().min(b.len());
    // Slice equality uses the platform's optimized byte comparison. Only
    // inspect individual bytes inside the first differing chunk on each side.
    const CHUNK: usize = 65536;
    let mut prefix = 0;
    while prefix < limit {
        check_cancel(cancel)?;
        let end = (prefix + CHUNK).min(limit);
        let (left, right) = (&a[prefix..end], &b[prefix..end]);
        if left != right {
            prefix += left.iter().zip(right).take_while(|(x, y)| x == y).count();
            break;
        }
        prefix = end;
    }
    let mut suffix = 0;
    while suffix < limit - prefix {
        check_cancel(cancel)?;
        let end = (suffix + CHUNK).min(limit - prefix);
        let (left, right) = (
            &a[a.len() - end..a.len() - suffix],
            &b[b.len() - end..b.len() - suffix],
        );
        if left != right {
            suffix += left
                .iter()
                .zip(right)
                .rev()
                .take_while(|(x, y)| x == y)
                .count();
            break;
        }
        suffix = end;
    }
    check_cancel(cancel)?;
    Ok((
        prefix as u64,
        (a.len() - suffix) as u64,
        (b.len() - suffix) as u64,
    ))
}

/// A selected window: old block indices `[first, last_exclusive)` are
/// replaced, `ws..we` is the window in old coordinates.
struct WindowPlan {
    first: usize,
    last_exclusive: usize,
    ws: u64,
    we: u64,
}

fn select_window(
    old: &ParsedDocument,
    old_text: &str,
    new_text: &str,
    changed_start: u64,
    changed_end: u64,
    delta: i64,
    cancel: &AtomicBool,
) -> io::Result<Option<WindowPlan>> {
    check_cancel(cancel)?;
    let start_idx = old.blocks.partition_point(|b| b.source.end < changed_start);
    for (offset, block) in old.blocks[start_idx..].iter().enumerate() {
        if block.source.start > changed_start {
            break;
        }
        if block.source.end < changed_end {
            continue;
        }
        if !matches!(
            block.kind,
            BlockKind::Container(TagEnd::Paragraph | TagEnd::Heading(_))
        ) {
            continue;
        }

        let ws = block.source.start;
        let we = block.source.end;
        let new_we = (we as i64 + delta) as u64;
        if new_we < ws
            || new_we > new_text.len() as u64
            || we - ws > MAX_REPARSE_WINDOW
            || new_we - ws > MAX_REPARSE_WINDOW
        {
            continue;
        }
        let Some(before) = old_text.get(ws as usize..we as usize) else {
            continue;
        };
        let Some(after) = new_text.get(ws as usize..new_we as usize) else {
            continue;
        };
        let prefix = &old_text[..ws as usize];
        let suffix = &old_text[we as usize..];
        if !isolated_block_eligible(before, after, ws, we, old.source_len, prefix, suffix) {
            continue;
        }
        let index = start_idx + offset;
        return Ok(Some(WindowPlan {
            first: index,
            last_exclusive: index + 1,
            ws,
            we,
        }));
    }
    Ok(None)
}

/// Binary-search variant of [`select_window`] that reads only the touched
/// block from `old_snapshot` and uses `new_text` for the identical prefix and
/// suffix boundaries.
fn select_window_from_snapshot(
    old: &ParsedDocument,
    old_snapshot: &Snapshot,
    new_text: &str,
    changed_start: u64,
    changed_end: u64,
    delta: i64,
    cancel: &AtomicBool,
) -> io::Result<Option<WindowPlan>> {
    check_cancel(cancel)?;
    let start_idx = old.blocks.partition_point(|b| b.source.end < changed_start);
    for (offset, block) in old.blocks[start_idx..].iter().enumerate() {
        if block.source.start > changed_start {
            break;
        }
        if block.source.end < changed_end {
            continue;
        }
        if !matches!(
            block.kind,
            BlockKind::Container(TagEnd::Paragraph | TagEnd::Heading(_))
        ) {
            continue;
        }

        let ws = block.source.start;
        let we = block.source.end;
        let new_we = (we as i64 + delta) as u64;
        if new_we < ws
            || new_we > new_text.len() as u64
            || we - ws > MAX_REPARSE_WINDOW
            || new_we - ws > MAX_REPARSE_WINDOW
        {
            continue;
        }
        let Some(after) = new_text.get(ws as usize..new_we as usize) else {
            continue;
        };
        let Ok(before) = old_snapshot.read(ws..we) else {
            continue;
        };
        // `ws <= changed_start` and `we >= changed_end`, so `new_text[..ws]`
        // and `new_text[new_we..]` are byte-identical to `old_text[..ws]` and
        // `old_text[we..]`.
        let prefix = &new_text[..ws as usize];
        let suffix = &new_text[new_we as usize..];
        if !isolated_block_eligible(&before, after, ws, we, old.source_len, prefix, suffix) {
            continue;
        }
        let index = start_idx + offset;
        return Ok(Some(WindowPlan {
            first: index,
            last_exclusive: index + 1,
            ws,
            we,
        }));
    }
    Ok(None)
}

/// Checks whether an edited top-level paragraph or heading remains strictly
/// isolated from neighbouring blocks so an isolated full-parser pass produces
/// byte-for-byte identical events to a whole-document parse.
fn isolated_block_eligible(
    before: &str,
    after: &str,
    ws: u64,
    we: u64,
    old_source_len: u64,
    prefix: &str,
    suffix: &str,
) -> bool {
    fn split_ending(text: &str) -> (&str, &'static str) {
        if let Some(body) = text.strip_suffix("\r\n") {
            (body, "\r\n")
        } else if let Some(body) = text.strip_suffix('\n') {
            (body, "\n")
        } else {
            (text, "")
        }
    }
    let (_, before_end) = split_ending(before);
    let (after_body, after_end) = split_ending(after);

    if after_body.is_empty() {
        return false;
    }
    // Complete blank line isolation before the block.
    if ws != 0 && !(prefix.ends_with("\n\n") || prefix.ends_with("\r\n\r\n")) {
        return false;
    }
    // Complete blank line isolation after the block (preserving the separator).
    if we != old_source_len
        && (before_end.is_empty()
            || after_end != before_end
            || !(suffix.starts_with('\n') || suffix.starts_with("\r\n")))
    {
        return false;
    }
    // Leading space/tab could be absorbed into a preceding loose list across
    // a blank line or become an indented code block.
    if matches!(after_body.as_bytes().first(), Some(b' ' | b'\t')) {
        return false;
    }
    // Reject YAML/TOML front-matter openers at byte offset 0.
    if ws == 0 && (after_body.starts_with("---") || after_body.starts_with("+++")) {
        return false;
    }
    // Footnote syntax requires whole-document definition resolution.
    if after_body.contains("[^") {
        return false;
    }
    // Any internal blank or whitespace-only line splits or alters block structure.
    if after_body.split('\n').any(|line| line.trim().is_empty()) {
        return false;
    }
    true
}

fn shift_pos(position: u64, delta: i64) -> io::Result<u64> {
    let shifted = position as i64 + delta;
    if shifted < 0 {
        return Err(malformed(
            "incremental reparse shifted a source range below zero",
        ));
    }
    Ok(shifted as u64)
}

fn shift_index(index: usize, delta: i64) -> io::Result<usize> {
    let shifted = index as i64 + delta;
    if usize::try_from(shifted).is_err() {
        return Err(malformed(
            "incremental reparse shifted an event index out of bounds",
        ));
    }
    Ok(shifted as usize)
}

/// Splice the re-parsed window into the old parse, shifting suffix ranges
/// and rebasing event indices. Both sides are guaranteed to carry no
/// reference definitions; window references (only possible when the window
/// is the whole document) are shifted along.
fn splice(
    old: &ParsedDocument,
    window: &ParsedDocument,
    plan: &WindowPlan,
    delta: i64,
    new_snapshot: &Snapshot,
    cancel: &AtomicBool,
) -> io::Result<ParsedDocument> {
    check_cancel(cancel)?;
    let prefix_events = old
        .blocks
        .get(plan.first)
        .map(|block| block.events.start)
        .unwrap_or(old.events.len());
    let suffix_events = if plan.last_exclusive == 0 {
        prefix_events
    } else {
        old.blocks[plan.last_exclusive - 1].events.end
    };
    let event_delta = window.events.len() as i64 - (suffix_events - prefix_events) as i64;
    let new_len = shift_pos(old.source_len, delta)?;

    let mut events = Vec::with_capacity(
        old.events.len() - (suffix_events - prefix_events) + window.events.len(),
    );
    events.extend_from_slice(&old.events[..prefix_events]);
    for (index, event) in window.events.iter().enumerate() {
        if index.is_multiple_of(4096) {
            check_cancel(cancel)?;
        }
        events.push(SourceEvent {
            source: event.source.start + plan.ws..event.source.end + plan.ws,
            event: event.event.clone(),
        });
    }
    for (index, event) in old.events[suffix_events..].iter().enumerate() {
        if index.is_multiple_of(4096) {
            check_cancel(cancel)?;
        }
        events.push(SourceEvent {
            source: shift_pos(event.source.start, delta)?..shift_pos(event.source.end, delta)?,
            event: event.event.clone(),
        });
    }

    let mut blocks = Vec::with_capacity(old.blocks.len() + window.blocks.len());
    let mut raw_ids = Vec::with_capacity(old.blocks.len() + window.blocks.len());
    blocks.extend_from_slice(&old.blocks[..plan.first]);
    raw_ids.extend_from_slice(&old.block_ids[..plan.first]);
    for block in &window.blocks {
        blocks.push(Block {
            source: block.source.start + plan.ws..block.source.end + plan.ws,
            events: shift_index(block.events.start, prefix_events as i64)?
                ..shift_index(block.events.end, prefix_events as i64)?,
            kind: block.kind,
        });
        raw_ids.push(crate::next_block_id());
    }
    for (offset, block) in old.blocks[plan.last_exclusive..].iter().enumerate() {
        blocks.push(Block {
            source: shift_pos(block.source.start, delta)?..shift_pos(block.source.end, delta)?,
            events: shift_index(block.events.start, event_delta)?
                ..shift_index(block.events.end, event_delta)?,
            kind: block.kind,
        });
        let id = old
            .block_ids
            .get(plan.last_exclusive + offset)
            .copied()
            .unwrap_or_else(crate::next_block_id);
        raw_ids.push(id);
    }
    let (blocks, block_ids) = merge_gaps_with_ids(blocks, raw_ids, events.len(), new_len, cancel)?;

    let references = window
        .references
        .iter()
        .map(|reference| ReferenceDefinition {
            label: reference.label.clone(),
            destination: reference.destination.clone(),
            title: reference.title.clone(),
            source: reference.source.start + plan.ws..reference.source.end + plan.ws,
        })
        .collect();

    Ok(ParsedDocument {
        version: new_snapshot.version(),
        content_id: new_snapshot.content_id(),
        source_len: new_len,
        options_fingerprint: old.options_fingerprint,
        events,
        blocks,
        block_ids,
        references,
        math_diagnostics: old.math_diagnostics.clone(),
        has_footnotes: old.has_footnotes || window.has_footnotes,
        has_doc_macros: old.has_doc_macros,
        has_eq_labels: old.has_eq_labels,
    })
}

/// Merge adjacent source gaps created at the splice seams while preserving stable
/// `BlockId`s for every untouched block.
fn merge_gaps_with_ids(
    blocks: Vec<Block>,
    ids: Vec<crate::BlockId>,
    event_count: usize,
    source_len: u64,
    cancel: &AtomicBool,
) -> io::Result<(Vec<Block>, Vec<crate::BlockId>)> {
    let mut kept_ids = Vec::with_capacity(ids.len());
    let mut prev_gap = false;
    for (block, id) in blocks.iter().zip(ids) {
        if block.kind == BlockKind::SourceGap {
            if !prev_gap {
                kept_ids.push(id);
            }
            prev_gap = true;
        } else {
            kept_ids.push(id);
            prev_gap = false;
        }
    }
    let merged = merge_gaps(blocks, event_count, source_len, cancel)?;
    if kept_ids.len() != merged.len() {
        kept_ids.resize_with(merged.len(), crate::next_block_id);
    }
    Ok((merged, kept_ids))
}

/// Merge adjacent source gaps created at the splice seams and re-verify the
/// full tiling/event-contiguity invariants on the assembled result.
fn merge_gaps(
    blocks: Vec<Block>,
    event_count: usize,
    source_len: u64,
    cancel: &AtomicBool,
) -> io::Result<Vec<Block>> {
    let mut result: Vec<Block> = Vec::with_capacity(blocks.len());
    let mut source_cursor = 0u64;
    let mut event_cursor = 0usize;
    for (block_idx, block) in blocks.into_iter().enumerate() {
        let block_end = block.source.end;
        if block_idx.is_multiple_of(4096) {
            check_cancel(cancel)?;
        }
        if block.source.start != source_cursor
            || block.source.start > block.source.end
            || block.source.end > source_len
        {
            return Err(malformed(
                "incremental reparse produced overlapping or out-of-order blocks",
            ));
        }
        if block.kind == BlockKind::SourceGap {
            if block.events.start != block.events.end || block.events.start != event_cursor {
                return Err(malformed(
                    "incremental reparse produced a source gap with events",
                ));
            }
            if block.source.end > block.source.start {
                if let Some(previous) = result.last_mut()
                    && previous.kind == BlockKind::SourceGap
                    && previous.source.end == block.source.start
                {
                    previous.source.end = block.source.end;
                    source_cursor = block.source.end;
                    continue;
                }
                result.push(Block {
                    source: block.source,
                    events: event_cursor..event_cursor,
                    kind: BlockKind::SourceGap,
                });
            }
        } else {
            if block.events.start != event_cursor
                || block.events.end <= block.events.start
                || block.events.end > event_count
            {
                return Err(malformed(
                    "incremental reparse produced non-contiguous block event ranges",
                ));
            }
            event_cursor = block.events.end;
            result.push(block);
        }
        source_cursor = block_end;
    }
    if source_cursor != source_len || event_cursor != event_count {
        return Err(malformed(
            "incremental reparse did not cover the whole new source",
        ));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use papyrus_core::RangeSource;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    fn no_cancel() -> AtomicBool {
        AtomicBool::new(false)
    }

    fn full_parse(snapshot: &Snapshot, math: bool) -> ParsedDocument {
        if math {
            crate::parse_with_math(snapshot, &no_cancel()).expect("full math parse")
        } else {
            crate::parse(snapshot, &no_cancel()).expect("full parse")
        }
    }

    fn assert_invariants(text: &str, parsed: &ParsedDocument) {
        assert_eq!(parsed.source_len, text.len() as u64);
        let mut source_cursor = 0u64;
        let mut next_event = 0usize;
        for block in &parsed.blocks {
            assert_eq!(block.source.start, source_cursor);
            assert!(block.source.end <= parsed.source_len);
            assert_eq!(block.events.start, next_event);
            if block.kind == BlockKind::SourceGap {
                assert_eq!(block.events.start, block.events.end);
            } else {
                assert!(block.events.end > block.events.start);
                next_event = block.events.end;
            }
            source_cursor = block.source.end;
        }
        assert_eq!(source_cursor, parsed.source_len);
        assert_eq!(next_event, parsed.events.len());
        for event in &parsed.events {
            assert!(event.source.start <= event.source.end);
            assert!(event.source.end <= parsed.source_len);
            assert!(text.is_char_boundary(event.source.start as usize));
            assert!(text.is_char_boundary(event.source.end as usize));
        }
        for reference in &parsed.references {
            assert!(reference.source.start <= reference.source.end);
            assert!(reference.source.end <= parsed.source_len);
            assert!(text.is_char_boundary(reference.source.start as usize));
            assert!(text.is_char_boundary(reference.source.end as usize));
        }
    }

    /// Strict equality with a full parse of the same snapshot, plus the
    /// structural invariants and identity checks.
    fn assert_matches_full(outcome: &ReparseOutcome, new_snapshot: &Snapshot, math: bool) {
        let expected = full_parse(new_snapshot, math);
        assert_eq!(outcome.document, expected);
        assert!(outcome.document.matches(new_snapshot));
        let text = new_snapshot.read(0..new_snapshot.len()).unwrap();
        assert_invariants(&text, &outcome.document);
        if let ReparseStrategy::Window { source } = &outcome.strategy {
            assert!(source.start <= source.end);
            assert!(source.end <= new_snapshot.len());
        }
    }

    fn run_case(
        before: &str,
        range: Range<u64>,
        insert: &str,
        math: bool,
    ) -> (ReparseOutcome, Snapshot) {
        let mut document = Document::new(before);
        let old_snapshot = document.snapshot();
        let old = full_parse(&old_snapshot, math);
        document.replace(range, insert).expect("edit");
        let new_snapshot = document.snapshot();
        let outcome = if math {
            reparse_with_math(&old, &old_snapshot, &new_snapshot, &no_cancel()).expect("reparse")
        } else {
            reparse(&old, &old_snapshot, &new_snapshot, &no_cancel()).expect("reparse")
        };
        assert_matches_full(&outcome, &new_snapshot, math);
        (outcome, new_snapshot)
    }

    #[test]
    fn plain_paragraph_edit_hits_window() {
        let text = "alpha\n\nbeta\n\ngamma\n";
        let (outcome, _) = run_case(text, 7..8, "B", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Window { source: 7..12 });
    }

    #[test]
    fn rich_paragraph_and_multiline_edits_hit_window_and_match_full() {
        let text = concat!(
            "# 标题\n\n",
            "Writing **bold** and [link](file.md) with `code` and 中文。\n\n",
            "第二段 *斜体* 第一行\n第二段 ~~删除~~ 第二行\n\n",
            "尾段\n",
        );
        let at = text.find("Writing").unwrap() as u64 + 3;
        let (outcome, _) = run_case(text, at..at, "字", true);
        assert!(matches!(outcome.strategy, ReparseStrategy::Window { .. }));

        let at2 = text.find("斜体").unwrap() as u64;
        let (outcome2, _) = run_case(text, at2..at2 + 6, "强调", true);
        assert!(matches!(outcome2.strategy, ReparseStrategy::Window { .. }));
    }

    #[test]
    fn adversarial_block_boundary_edits_always_match_full() {
        // Indenting a paragraph after a list across a blank line can fold it into the list.
        let after_list = "- item\n\npara\n";
        let at = after_list.find("para").unwrap() as u64;
        let (outcome, _) = run_case(after_list, at..at, "  ", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);

        // Turning a paragraph into a Setext heading must fall back to Full.
        let setext = "hello\n\nworld\n";
        let (outcome, _) = run_case(setext, 5..5, "\n---", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);

        // Inserting an HTML block opener that spans blank lines must fall back to Full.
        let html_open = "first\n\nsecond\n\nthird\n";
        let at = html_open.find("second").unwrap() as u64;
        let (outcome, _) = run_case(html_open, at..at, "<!-- ", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);

        // Turning offset-0 paragraph into YAML front-matter must fall back to Full.
        let front = "intro\n\nbody\n---\n";
        let (outcome, _) = run_case(front, 0..5, "---", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);

        // Inserting a footnote reference into a paragraph must fall back to Full.
        let fn_ref = "para\n\nnext\n";
        let (outcome, _) = run_case(fn_ref, 4..4, "[^1]", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);
    }

    #[test]
    fn structural_edits_cover_merged_blocks() {
        // Inserting into the blank line merges the paragraphs; the window
        // must grow until its edges are safe again.
        let (outcome, _) = run_case("a\n\nb\n", 2..2, "x", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);
        let (outcome, _) = run_case("a\n\nb\n", 2..2, "c\n\n", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);
    }

    #[test]
    fn complex_blocks_fall_back_and_heading_hits_window() {
        let fence = "前文\n\n```rust\nfn main() {}\n```\n\n后文\n";
        let at = fence.find("fn main").unwrap() as u64;
        let (outcome, _) = run_case(fence, at..at + 2, "FN", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);

        let tilde = "~~~\ncode\n~~~\n\nend\n";
        let (outcome, _) = run_case(tilde, 4..5, "C", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);

        let list = "- 甲\n- 乙\n\n后文\n";
        let at = list.find('甲').unwrap() as u64;
        let (outcome, _) = run_case(list, at..at + 3, "子", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);

        let quote = "> 引用\n> 第二行\n\npara\n";
        let at = quote.find("引用").unwrap() as u64;
        let (outcome, _) = run_case(quote, at..at + 6, "内容", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);

        let table = "| a | b |\n| - | - |\n| 1 | 2 |\n\npara\n";
        let at = table.find("| 1 |").unwrap() as u64;
        let (outcome, _) = run_case(table, at + 2..at + 3, "9", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);

        let heading = "# 标题\n\npara\n";
        let at = heading.find('标').unwrap() as u64;
        let (outcome, _) = run_case(heading, at..at + 3, "新", false);
        assert!(matches!(outcome.strategy, ReparseStrategy::Window { .. }));
    }

    #[test]
    fn window_is_local_in_a_large_document() {
        let mut text = String::new();
        for i in 0..300 {
            text.push_str(&format!("Paragraph {i:03} with some plain text.\n\n"));
        }
        let at = text.find("Paragraph 150").unwrap() as u64 + 10;
        let (outcome, snapshot) = run_case(&text, at..at + 1, "X", false);
        let ReparseStrategy::Window { source } = &outcome.strategy else {
            panic!("expected a local window, got {:?}", outcome.strategy);
        };
        assert!(source.end - source.start < 200);
        assert!(source.end - source.start < snapshot.len() / 4);
    }

    #[test]
    fn reference_definitions_force_full() {
        let text = "see [ref]\n\n[ref]: https://example.com\n\npara\n";
        let at = text.find("para").unwrap() as u64;
        let (outcome, _) = run_case(text, at..at + 4, "body", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);
    }

    #[test]
    fn footnote_definitions_force_full() {
        let text = "见 [^1]\n\n[^1]: 注释\n\npara\n";
        let at = text.find("para").unwrap() as u64;
        let (outcome, _) = run_case(text, at..at + 4, "正文", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);
    }

    #[test]
    fn new_definitions_inside_window_force_full() {
        let text = "see [x]\n\npara\n";
        let at = text.find("para").unwrap() as u64;
        let (outcome, _) = run_case(text, at..at + 4, "[x]: https://e.example\n", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);

        let text = "see [^n]\n\npara\n";
        let at = text.find("para").unwrap() as u64;
        let (outcome, _) = run_case(text, at..at + 4, "[^n]: note\n", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);
    }

    #[test]
    fn unclosed_fence_created_by_edit_forces_full() {
        let text = "para\n\nnext\n";
        let at = text.find("next").unwrap() as u64;
        let (outcome, _) = run_case(text, at..at + 4, "```\ncode", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);
    }

    #[test]
    fn deleting_a_fence_closer_forces_full() {
        let text = "```\ncode\n```\n\npara\n";
        let closer = text.find("```\n\n").unwrap() as u64;
        let (outcome, _) = run_case(text, closer..closer + 4, "", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);
    }

    #[test]
    fn list_marker_across_blank_line_forces_full() {
        // Bullet list followed by an ordered list: editing the first list
        // leaves a list as the last window block with a marker suffix.
        let text = "- a\n\n1. b\n";
        let (outcome, _) = run_case(text, 2..3, "A", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);
    }

    #[test]
    fn html_and_metadata_windows_force_full() {
        let html = "<div>\n内容\n</div>\n\npara\n";
        let at = html.find("内容").unwrap() as u64;
        let (outcome, _) = run_case(html, at..at + 6, "文字", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);

        let meta = "---\nt: x\n---\n\npara\n";
        let at = meta.find("t: x").unwrap() as u64;
        let (outcome, _) = run_case(meta, at..at + 4, "t: y", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);
    }

    #[test]
    fn display_math_window_forces_full() {
        let text = "$$\nx\n$$\n\npara\n";
        let (outcome, _) = run_case(text, 3..4, "y", true);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);
    }

    #[test]
    fn math_paragraph_edit_hits_local_window() {
        let text = "前 $x^2$ 后\n\n$$\n\\frac{1}{2}\n$$\n\n段落 $y$ 尾\n";
        let at = text.find("段落").unwrap() as u64;
        let (outcome, _) = run_case(text, at..at + 6, "文字", true);
        assert!(matches!(outcome.strategy, ReparseStrategy::Window { .. }));
    }

    #[test]
    fn block_ids_preserved_across_incremental_edit() {
        let mut doc = Document::new("第一段\n\n第二段\n\n第三段\n");
        let old_snap = doc.snapshot();
        let old_parsed = crate::parse(&old_snap, &no_cancel()).unwrap();
        let first_id = old_parsed.block_id(0).unwrap();
        let last_id = old_parsed.block_id(old_parsed.blocks.len() - 1).unwrap();

        let at = "第一段\n\n".len() as u64;
        doc.replace(at..at + "第二段".len() as u64, "修改后")
            .unwrap();
        let new_snap = doc.snapshot();
        let outcome = reparse(&old_parsed, &old_snap, &new_snap, &no_cancel()).unwrap();
        assert!(matches!(outcome.strategy, ReparseStrategy::Window { .. }));
        assert_eq!(outcome.document.block_id(0), Some(first_id));
        assert_eq!(
            outcome.document.block_id(outcome.document.blocks.len() - 1),
            Some(last_id)
        );
    }

    #[test]
    fn oversized_window_forces_full_but_neighbours_stay_local() {
        let big = "a".repeat(70_000);
        let text = format!("{big}\n\nsmall\n");
        let (outcome, _) = run_case(&text, 35_000..35_001, "b", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);

        let at = text.find("small").unwrap() as u64;
        let (outcome, _) = run_case(&text, at..at + 5, "tiny", false);
        assert!(matches!(outcome.strategy, ReparseStrategy::Window { .. }));
    }

    #[test]
    fn crlf_and_unicode_edits_keep_raw_ranges() {
        let text = "a\r\n\r\nb\r\n";
        let (outcome, _) = run_case(text, 0..1, "A", false);
        assert!(matches!(outcome.strategy, ReparseStrategy::Window { .. }));

        let text = "# 标题 😀\r\n\r\n中文\r\n";
        let at = text.find("中文").unwrap() as u64;
        let (outcome, _) = run_case(text, at..at + 6, "🚀 新", false);
        assert!(matches!(outcome.strategy, ReparseStrategy::Window { .. }));
    }

    #[test]
    fn empty_document_growth_and_shrink() {
        let (outcome, _) = run_case("", 0..0, "你好\n", false);
        assert_eq!(outcome.strategy, ReparseStrategy::Full);
        let mut document = Document::new("你好\n");
        let old_snapshot = document.snapshot();
        let old = full_parse(&old_snapshot, false);
        document.replace(0..old_snapshot.len(), "").unwrap();
        let new_snapshot = document.snapshot();
        let outcome = reparse(&old, &old_snapshot, &new_snapshot, &no_cancel()).unwrap();
        assert_matches_full(&outcome, &new_snapshot, false);
        assert!(outcome.document.events.is_empty());
    }

    #[test]
    fn unchanged_text_refreshes_identity() {
        let mut document = Document::new("a\n");
        let first = document.snapshot();
        let old = full_parse(&first, false);
        document.replace(1..1, "b").unwrap();
        document.undo().unwrap();
        let undone = document.snapshot();
        assert_eq!(undone.content_id(), first.content_id());
        assert_ne!(undone.version(), first.version());
        let outcome = reparse(&old, &first, &undone, &no_cancel()).unwrap();
        assert_eq!(outcome.strategy, ReparseStrategy::Unchanged);
        assert_matches_full(&outcome, &undone, false);
    }

    #[test]
    fn undo_and_redo_chain_matches_full() {
        let mut document = Document::new("# 题\n\n正文\n\n- 项\n");
        let mut snapshot = document.snapshot();
        let mut current = full_parse(&snapshot, false);
        for (range, insert) in [(2..5, "新题"), (0..0, "前言\n\n"), (6..8, "")] {
            document.replace(range, insert).unwrap();
            let next = document.snapshot();
            let outcome = reparse(&current, &snapshot, &next, &no_cancel()).unwrap();
            assert_matches_full(&outcome, &next, false);
            current = outcome.document;
            snapshot = next;
        }
        for _ in 0..3 {
            if document.undo().unwrap().is_none() {
                break;
            }
            let next = document.snapshot();
            let outcome = reparse(&current, &snapshot, &next, &no_cancel()).unwrap();
            assert_matches_full(&outcome, &next, false);
            current = outcome.document;
            snapshot = next;
        }
        for _ in 0..3 {
            if document.redo().unwrap().is_none() {
                break;
            }
            let next = document.snapshot();
            let outcome = reparse(&current, &snapshot, &next, &no_cancel()).unwrap();
            assert_matches_full(&outcome, &next, false);
            current = outcome.document;
            snapshot = next;
        }
    }

    #[test]
    fn stale_old_parse_is_rejected() {
        let mut document = Document::new("para\n");
        let first = document.snapshot();
        let old = full_parse(&first, false);
        document.replace(0..4, "body").unwrap();
        let second = document.snapshot();
        let error = reparse(&old, &second, &second, &no_cancel()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn tampered_old_parse_is_rejected() {
        let document = Document::new("para\n\nnext\n");
        let snapshot = document.snapshot();
        let old = full_parse(&snapshot, false);

        let mut tampered = old.clone();
        tampered.version += 1;
        assert_eq!(
            reparse(&tampered, &snapshot, &snapshot, &no_cancel())
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );

        let mut tampered = old.clone();
        tampered.blocks[0].source.end += 1;
        assert_eq!(
            reparse(&tampered, &snapshot, &snapshot, &no_cancel())
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );

        let mut tampered = old.clone();
        tampered.events[0].source.end = snapshot.len() + 1;
        assert_eq!(
            reparse(&tampered, &snapshot, &snapshot, &no_cancel())
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );

        let refs = Document::new("[b]: https://b\n[a]: https://a\n");
        let refs_snapshot = refs.snapshot();
        let mut tampered = full_parse(&refs_snapshot, false);
        tampered.references.swap(0, 1);
        assert_eq!(
            reparse(&tampered, &refs_snapshot, &refs_snapshot, &no_cancel())
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn math_mode_mismatch_is_rejected() {
        let mut document = Document::new("$x$\n");
        let first = document.snapshot();
        let old = full_parse(&first, true);
        document.replace(0..0, "a").unwrap();
        let second = document.snapshot();
        let error = reparse(&old, &first, &second, &no_cancel()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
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
        let large = Document::from_large(source).unwrap().snapshot();
        let small = Document::new("a\n").snapshot();
        let old = full_parse(&small, false);
        assert_eq!(
            reparse(&old, &large, &small, &no_cancel())
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            reparse(&old, &small, &large, &no_cancel())
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(reads.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn canceled_reparse_returns_interrupted() {
        let mut document = Document::new("para\n\nnext\n");
        let first = document.snapshot();
        let old = full_parse(&first, false);
        document.replace(0..4, "body").unwrap();
        let second = document.snapshot();
        let cancel = AtomicBool::new(true);
        assert_eq!(
            reparse(&old, &first, &second, &cancel).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        assert_eq!(
            reparse_with_math(&old, &first, &second, &cancel)
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
        // Unchanged and full-fallback paths honor cancellation as well.
        assert_eq!(
            reparse(&old, &first, &first, &cancel).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        let refs = Document::new("[r]: https://e\n\npara\n");
        let refs_snapshot = refs.snapshot();
        let refs_old = full_parse(&refs_snapshot, false);
        assert_eq!(
            reparse(&refs_old, &refs_snapshot, &refs_snapshot, &cancel)
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
    }

    /// Deterministic xorshift64* generator so random tests are reproducible
    /// without extra dependencies.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }

        fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
            &items[self.below(items.len())]
        }
    }

    const INSERT_POOL: &[&str] = &[
        "x",
        "y z",
        "中文",
        "😀",
        "🚀",
        "\n",
        "\n\n",
        "\r\n",
        " ",
        "  ",
        "\t",
        "# ",
        "## h\n",
        "- item\n",
        "1. one\n",
        "> q\n",
        "```\n",
        "~~~\n",
        "===\n",
        "---\n",
        "***\n",
        "| a | b |\n",
        "<div>\n",
        "</div>\n",
        "$x$",
        "$$\n",
        "[^1]",
        "[^1]: n\n",
        "[r]: https://e.example\n",
        "[l](https://e.example)",
        "**b**",
        "`c`",
        "~~s~~",
        "<span>",
        "  cont\n",
        "    code\n",
        "",
    ];

    fn edit_boundaries(text: &str) -> Vec<usize> {
        let bytes = text.as_bytes();
        text.char_indices()
            .map(|(index, _)| index)
            .chain(std::iter::once(text.len()))
            .filter(|&index| {
                index == 0
                    || index == text.len()
                    || !(bytes[index - 1] == b'\r' && bytes[index] == b'\n')
            })
            .collect()
    }

    fn random_edit(rng: &mut Rng, text: &str, shrink: bool) -> (Range<u64>, String) {
        let boundaries = edit_boundaries(text);
        let start = *rng.pick(&boundaries);
        let end = if shrink || rng.below(3) == 0 {
            let candidates: Vec<usize> = boundaries
                .iter()
                .copied()
                .filter(|&end| end >= start && end <= start + if shrink { 400 } else { 40 })
                .collect();
            *rng.pick(&candidates)
        } else {
            start
        };
        let insert = if shrink {
            String::new()
        } else {
            (*rng.pick(INSERT_POOL)).to_owned()
        };
        (start as u64..end as u64, insert)
    }

    /// Chain random edits, feeding each incremental result back as the old
    /// parse. Every step must be strictly equal to a full parse of the same
    /// snapshot. Returns (window hits, other outcomes).
    fn random_chain(seed: u64, corpus: &str, math: bool, edits: usize) -> (usize, usize) {
        let mut document = Document::new(corpus);
        let mut snapshot = document.snapshot();
        let mut current = full_parse(&snapshot, math);
        let mut rng = Rng(seed);
        let mut windows = 0usize;
        let mut others = 0usize;
        for _ in 0..edits {
            let text = snapshot.read(0..snapshot.len()).unwrap();
            let shrink = text.len() > 12_000;
            let (range, insert) = random_edit(&mut rng, &text, shrink);
            document.replace(range, &insert).unwrap();
            let next = document.snapshot();
            let outcome = if math {
                reparse_with_math(&current, &snapshot, &next, &no_cancel()).unwrap()
            } else {
                reparse(&current, &snapshot, &next, &no_cancel()).unwrap()
            };
            assert_matches_full(&outcome, &next, math);
            match outcome.strategy {
                ReparseStrategy::Window { .. } => windows += 1,
                _ => others += 1,
            }
            current = outcome.document;
            snapshot = next;

            if rng.below(7) == 0 && document.undo().unwrap().is_some() {
                let next = document.snapshot();
                let outcome = if math {
                    reparse_with_math(&current, &snapshot, &next, &no_cancel()).unwrap()
                } else {
                    reparse(&current, &snapshot, &next, &no_cancel()).unwrap()
                };
                assert_matches_full(&outcome, &next, math);
                match outcome.strategy {
                    ReparseStrategy::Window { .. } => windows += 1,
                    _ => others += 1,
                }
                current = outcome.document;
                snapshot = next;
            }
            if rng.below(11) == 0 && document.redo().unwrap().is_some() {
                let next = document.snapshot();
                let outcome = if math {
                    reparse_with_math(&current, &snapshot, &next, &no_cancel()).unwrap()
                } else {
                    reparse(&current, &snapshot, &next, &no_cancel()).unwrap()
                };
                assert_matches_full(&outcome, &next, math);
                match outcome.strategy {
                    ReparseStrategy::Window { .. } => windows += 1,
                    _ => others += 1,
                }
                current = outcome.document;
                snapshot = next;
            }
        }
        (windows, others)
    }

    #[test]
    fn random_edits_on_plain_document_match_full_and_hit_window() {
        let corpus = concat!(
            "# Title\n\n",
            "Alpha paragraph one.\n\n",
            "Beta 段落二 😀。\n\n",
            "Gamma paragraph three.\n\n",
            "Delta paragraph four.\n\n",
            "Epsilon paragraph five.\n",
        );
        let (windows, others) = random_chain(0x5eed_1234, corpus, false, 300);
        assert!(windows > 0, "incremental path was never taken");
        assert!(others > 0, "structural fallback was never exercised");
    }

    #[test]
    fn random_edits_on_mixed_document_match_full() {
        let corpus = concat!(
            "---\nt: 测试\n---\n\n",
            "# 标题 {#intro}\n\n",
            "正文 ***粗斜体*** 与 [链接](https://example.com)。\n\n",
            "- [x] 完成 🎉\n- [ ] 待办\n\n",
            "> [!NOTE]\n> 提示\n\n",
            "```rust\nfn main() { println!(\"你好\"); }\n```\n\n",
            "| 名称 | 值 |\n| :--- | ---: |\n| 甲 | 42 |\n\n",
            "<div>HTML 块</div>\n\n",
            "结尾段落。\n",
        );
        let (_, others) = random_chain(0xabcd_9876, corpus, false, 300);
        assert!(others > 0);
    }

    #[test]
    fn random_edits_with_math_match_full() {
        let corpus = concat!(
            "前 $x^2$ 后\n\n",
            "$$\n\\frac{1}{2}\n$$\n\n",
            "段落 $y$ 尾\n\n",
            "更多 $z_1$ 文本\n",
        );
        let (windows, _) = random_chain(0x0a17_u64, corpus, true, 200);
        assert!(
            windows > 0,
            "expected local window hits in math-enabled document"
        );
    }

    #[test]
    fn random_edits_with_crlf_and_unicode_match_full() {
        let corpus =
            "# 题\r\n\r\n甲\r\n乙 😀\r\n\r\n- 一\r\n- 二\r\n\r\n```\r\ncode\r\n```\r\n\r\n尾\r\n";
        let (_, others) = random_chain(0xc41f_0001, corpus, false, 200);
        assert!(others > 0);
    }
}
