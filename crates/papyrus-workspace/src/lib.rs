//! Workspace services: document search, outline and
//! single-level directory listing.
//!
//! All entry points are pure with respect to the document model: they read a
//! frozen [`Snapshot`] and never edit it. Cancellation follows the core
//! convention — a set [`AtomicBool`] produces [`io::ErrorKind::Interrupted`].
//!
//! Search limits (explicit, see the constants below):
//! - Small documents (`len < LARGE_THRESHOLD`) are scanned as one full text.
//! - Large documents use bounded, character-aligned windows with enough
//!   overlap to catch literal matches crossing window boundaries; no match is
//!   missed or reported twice.
//! - Regex search needs a full-text scan and is therefore limited to documents
//!   of at most [`REGEX_SCAN_LIMIT`] bytes; larger documents get an explicit
//!   [`io::ErrorKind::InvalidInput`] error instead of an unbounded scan.
//! - Regex compilation is bounded by [`REGEX_COMPILE_LIMIT`] (compiled size)
//!   and [`REGEX_NEST_LIMIT`] (nesting depth); invalid or oversized patterns
//!   are [`io::ErrorKind::InvalidInput`].
//! - At most [`MAX_SEARCH_RESULTS`] ranges are returned, in ascending order;
//!   scanning stops once the cap is reached.
//! - Empty queries are rejected; zero-width regex matches are safe because
//!   `regex::Regex::find_iter` always advances past an empty match.
//!
//! The outline uses parser events, including headings inside verbatim blocks.
//! [`io::ErrorKind::Interrupted`]: std::io::ErrorKind::Interrupted
//! [`io::ErrorKind::InvalidInput`]: std::io::ErrorKind::InvalidInput

pub mod knowledge;
pub mod quick_open;
pub mod refactor;
pub mod replace;
pub mod scanner;

pub use papyrus_links as links;
pub use papyrus_search as index;

use papyrus_core::{LARGE_THRESHOLD, Snapshot};
use papyrus_markdown::parse_with_math;
use pulldown_cmark::{Event, Tag, TagEnd};
use regex::RegexBuilder;
use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Bounded window size for literal scans of large documents.
pub const SEARCH_CHUNK: u64 = 256 * 1024;

/// Maximum number of ranges returned by [`search`]; scanning stops at the cap.
pub const MAX_SEARCH_RESULTS: usize = 10_000;

/// Regex search requires a full-text scan and refuses documents larger than
/// this (the core large-file threshold). The error is explicit, not a silent
/// truncation.
pub const REGEX_SCAN_LIMIT: u64 = LARGE_THRESHOLD;

/// Compiled-size budget for one regex, enforced at compile time.
pub const REGEX_COMPILE_LIMIT: usize = 1024 * 1024;

/// Nesting-depth budget for one regex, enforced at compile time.
pub const REGEX_NEST_LIMIT: u32 = 250;

/// File extensions treated as Markdown by [`directory`] (case-insensitive).
pub const MARKDOWN_EXTENSIONS: &[&str] = &["md", "markdown", "mdown", "mkd", "mdx"];

/// File extensions treated as plain text by [`directory`] (case-insensitive).
pub const TEXT_EXTENSIONS: &[&str] = &[
    "txt",
    "text",
    "rst",
    "org",
    "log",
    "csv",
    "tsv",
    "json",
    "yaml",
    "yml",
    "toml",
    "xml",
    "html",
    "htm",
    "ini",
    "cfg",
    "conf",
    "properties",
    "svg",
];

/// One outline heading. `pos` is a UTF-8 byte offset in the original source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    /// Heading level, 1..=6.
    pub level: u8,
    /// Visible heading text (markers hidden, breaks become spaces, trimmed).
    pub title: String,
    /// Source start of a standalone heading block. For a heading nested inside
    /// a larger container (list, quote, ...), the first visible heading
    /// character, because the container's own start is not the heading.
    pub pos: u64,
}

/// One entry of a single-level directory listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub directory: bool,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn check_cancel(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "workspace task canceled",
        ));
    }
    Ok(())
}

/// Find every match of `query` in `snapshot`, as ascending UTF-8 byte ranges.
///
/// `regex == false` searches the literal text (empty queries are rejected);
/// `regex == true` compiles `query` with bounded size and nesting. See the
/// module docs for the scan, result and cancellation limits.
pub fn search(
    snapshot: &Snapshot,
    query: &str,
    regex: bool,
    cancel: &AtomicBool,
) -> io::Result<Vec<Range<u64>>> {
    check_cancel(cancel)?;
    if query.is_empty() {
        return Err(invalid("search query must not be empty"));
    }
    let mut results = Vec::new();
    if regex {
        if snapshot.len() > REGEX_SCAN_LIMIT {
            return Err(invalid(format!(
                "regex search is limited to documents of at most {REGEX_SCAN_LIMIT} bytes; \
                 this document has {} bytes — use a literal search for large files",
                snapshot.len()
            )));
        }
        let compiled = RegexBuilder::new(query)
            .crlf(true)
            .size_limit(REGEX_COMPILE_LIMIT)
            .nest_limit(REGEX_NEST_LIMIT)
            .build()
            .map_err(|error| invalid(format!("invalid or too large regex: {error}")))?;
        let text = snapshot.read(0..snapshot.len())?;
        check_cancel(cancel)?;
        let bytes = text.as_bytes();
        let is_crlf_interior = |pos: usize| {
            pos > 0 && bytes.get(pos - 1) == Some(&b'\r') && bytes.get(pos) == Some(&b'\n')
        };
        // `find_iter` advances past zero-width matches (skipping an empty
        // match right after a non-empty one at the same position), so the
        // loop always terminates. Skip matches that start or end inside `\r\n`
        // so returned ranges are always valid editor/core edit boundaries.
        for found in compiled.find_iter(&text) {
            if is_crlf_interior(found.start()) || is_crlf_interior(found.end()) {
                continue;
            }
            results.push(found.start() as u64..found.end() as u64);
            if results.len() >= MAX_SEARCH_RESULTS {
                break;
            }
            check_cancel(cancel)?;
        }
    } else if snapshot.len() < LARGE_THRESHOLD {
        let text = snapshot.read(0..snapshot.len())?;
        check_cancel(cancel)?;
        let mut since_check = 0usize;
        for (index, _) in text.match_indices(query) {
            results.push(index as u64..(index + query.len()) as u64);
            if results.len() >= MAX_SEARCH_RESULTS {
                break;
            }
            since_check += 1;
            if since_check == 1024 {
                check_cancel(cancel)?;
                since_check = 0;
            }
        }
    } else {
        search_literal_chunked(snapshot, query, cancel, SEARCH_CHUNK, &mut results)?;
    }
    check_cancel(cancel)?;
    Ok(results)
}

/// Literal scan over bounded, character-aligned windows.
///
/// Each window reports matches starting before `window_end - (query_len - 1)`;
/// later starts are deferred to the next window, which begins exactly there
/// (trimmed forward to a character boundary, which can never skip a match
/// start because matches begin at character boundaries). The window size is
/// grown to at least `2 * query_len + 6` so that every deferred match fits
/// entirely into the next window even after edge trimming, and so the scan
/// always advances. At the document end all remaining matches are reported.
fn search_literal_chunked(
    snapshot: &Snapshot,
    query: &str,
    cancel: &AtomicBool,
    chunk: u64,
    results: &mut Vec<Range<u64>>,
) -> io::Result<()> {
    let len = snapshot.len();
    let query_len = query.len() as u64;
    if query.is_empty() || query_len > len {
        return Ok(());
    }
    let overlap = query_len - 1;
    let chunk = chunk.max(query_len.saturating_mul(2).saturating_add(6));
    let mut start = 0u64;
    while start < len {
        check_cancel(cancel)?;
        if results.len() >= MAX_SEARCH_RESULTS {
            return Ok(());
        }
        let raw_end = (start + chunk).min(len);
        let (window, text) = snapshot.read_window(start..raw_end)?;
        if window.end <= start {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "search window made no progress over the document",
            ));
        }
        let report_limit = if window.end == len {
            text.len()
        } else {
            text.len().saturating_sub(overlap as usize)
        };
        for (index, _) in text.match_indices(query) {
            if index >= report_limit {
                break;
            }
            let at = window.start + index as u64;
            results.push(at..at + query_len);
            if results.len() >= MAX_SEARCH_RESULTS {
                return Ok(());
            }
        }
        if window.end == len {
            break;
        }
        let next = (window.end - overlap).max(results.last().map_or(0, |last| last.end));
        if next <= start {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "search window made no progress over the document",
            ));
        }
        start = next;
    }
    Ok(())
}

/// Build the heading outline from parse events of a frozen snapshot.
///
pub fn outline(snapshot: &Snapshot, cancel: &AtomicBool) -> io::Result<Vec<Heading>> {
    check_cancel(cancel)?;
    let parsed = parse_with_math(snapshot, cancel)?;
    outline_from_parse(&parsed, cancel)
}

/// Extract headings from a complete parse with compatible dialect semantics.
pub fn outline_from_parse(
    parsed: &papyrus_markdown::ParsedDocument,
    cancel: &AtomicBool,
) -> io::Result<Vec<Heading>> {
    check_cancel(cancel)?;
    let mut headings = Vec::new();
    let mut current: Option<Heading> = None;
    let mut depth = 0usize;
    for item in &parsed.events {
        check_cancel(cancel)?;
        match &item.event {
            Event::Start(Tag::Heading { level, .. }) => {
                current = Some(Heading {
                    level: *level as u8,
                    title: String::new(),
                    pos: item.source.start,
                });
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some(mut heading) = current.take() {
                    heading.title = heading.title.trim().to_owned();
                    headings.push(heading);
                }
            }
            Event::Start(_) => depth += 1,
            Event::End(_) => depth = depth.saturating_sub(1),
            Event::Text(t) | Event::Code(t) | Event::InlineMath(t) | Event::DisplayMath(t) => {
                if let Some(h) = current.as_mut() {
                    if depth > 0 && h.title.is_empty() {
                        h.pos = item.source.start;
                    }
                    h.title.push_str(t);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some(h) = current.as_mut() {
                    h.title.push(' ')
                }
            }
            _ => {}
        }
    }
    Ok(headings)
}

/// List one directory level: subdirectories plus Markdown/text files, sorted
/// by path. Symlinks (and junctions) are ignored without following them, and
/// entries that are neither regular files nor directories are skipped.
///
/// Only the extension decides the text filter, case-insensitively; see
/// [`MARKDOWN_EXTENSIONS`] and [`TEXT_EXTENSIONS`]. Errors reading the
/// directory itself are propagated.
pub fn directory(path: &Path) -> io::Result<Vec<Entry>> {
    directory_with_options(path, true)
}

pub fn directory_with_options(path: &Path, show_hidden: bool) -> io::Result<Vec<Entry>> {
    directory_with_filter(path, show_hidden, false, &[])
}

/// List one directory level with configurable hidden-file visibility and file filtering:
/// - `include_all = true`: include all regular non-symlink files (excluding `.papyrus-*` temps).
/// - `custom_patterns` non-empty (when `include_all = false`): include files matching any
///   extension (e.g. `"rs"`, `".md"`) or glob-like substring/suffix pattern (case-insensitive).
/// - otherwise: default Markdown + text extensions.
pub fn directory_with_filter(
    path: &Path,
    show_hidden: bool,
    include_all: bool,
    custom_patterns: &[String],
) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        // DirEntry::file_type does not follow symlinks.
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        if let Some(name_str) = name.to_str() {
            // Never surface Papyrus internal save/export/probe temp files in the file tree.
            if name_str.starts_with(".papyrus-") {
                continue;
            }
            if !show_hidden && name_str.starts_with('.') {
                continue;
            }
        }
        let path = entry.path();
        if !show_hidden && is_os_hidden(&path) {
            continue;
        }
        if file_type.is_dir() {
            entries.push(Entry {
                path,
                directory: true,
            });
        } else if file_type.is_file()
            && (include_all
                || if !custom_patterns.is_empty() {
                    matches_custom_patterns(&path, custom_patterns)
                } else {
                    is_markdown_or_text(&path)
                })
        {
            entries.push(Entry {
                path,
                directory: false,
            });
        }
    }
    entries.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(entries)
}

fn matches_custom_patterns(path: &Path, patterns: &[String]) -> bool {
    let name_lower = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let ext_lower = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    for raw in patterns {
        let pat = raw.trim().to_ascii_lowercase();
        if pat.is_empty() {
            continue;
        }
        if pat == "*" || pat == "*.*" {
            return true;
        }
        if let Some(suffix) = pat.strip_prefix("*.") {
            if ext_lower.as_deref() == Some(suffix) {
                return true;
            }
        } else if let Some(suffix) = pat.strip_prefix('.') {
            if ext_lower.as_deref() == Some(suffix) {
                return true;
            }
        } else if ext_lower.as_deref() == Some(pat.as_str()) || name_lower.contains(&pat) {
            return true;
        }
    }
    false
}

#[cfg(windows)]
fn is_os_hidden(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    fs::symlink_metadata(path)
        .map(|m| m.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0)
        .unwrap_or(false)
}

#[cfg(not(windows))]
fn is_os_hidden(_: &Path) -> bool {
    false
}

fn is_markdown_or_text(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
        return false;
    };
    let extension = extension.to_ascii_lowercase();
    MARKDOWN_EXTENSIONS.contains(&extension.as_str())
        || TEXT_EXTENSIONS.contains(&extension.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use papyrus_core::{Document, RangeSource};
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    fn snapshot(text: &str) -> Snapshot {
        Document::new(text).snapshot()
    }

    fn running() -> AtomicBool {
        AtomicBool::new(false)
    }

    fn slice<'a>(text: &'a str, range: &Range<u64>) -> &'a str {
        &text[range.start as usize..range.end as usize]
    }

    /// Independent byte-wise oracle for literal matches (char-boundary safe).
    fn oracle(text: &str, query: &str) -> Vec<Range<u64>> {
        let mut expected = Vec::new();
        let bytes = text.as_bytes();
        let needle = query.as_bytes();
        if needle.is_empty() || needle.len() > bytes.len() {
            return expected;
        }
        for index in 0..=bytes.len() - needle.len() {
            if text.is_char_boundary(index) && &bytes[index..index + needle.len()] == needle {
                expected.push(index as u64..(index + needle.len()) as u64);
            }
        }
        expected
    }

    struct MemorySource {
        bytes: Vec<u8>,
        cancel_on_read: Option<Arc<AtomicBool>>,
        reads: Arc<AtomicUsize>,
    }

    impl MemorySource {
        fn new(bytes: Vec<u8>) -> Self {
            Self {
                bytes,
                cancel_on_read: None,
                reads: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    impl RangeSource for MemorySource {
        fn len(&self) -> u64 {
            self.bytes.len() as u64
        }
        fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<usize> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            if let Some(cancel) = &self.cancel_on_read {
                cancel.store(true, Ordering::Release);
            }
            let start = offset as usize;
            let count = buffer.len().min(self.bytes.len() - start);
            buffer[..count].copy_from_slice(&self.bytes[start..start + count]);
            Ok(count)
        }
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
    fn literal_full_text_unicode_and_crlf() {
        let text = "中文abc你好abc\r\n😀abc";
        let snap = snapshot(text);
        let found = search(&snap, "abc", false, &running()).unwrap();
        assert_eq!(found, vec![6..9, 15..18, 24..27]);
        for range in &found {
            assert_eq!(slice(text, range), "abc");
        }
        assert_eq!(
            search(&snap, "中文", false, &running()).unwrap(),
            vec![0..6]
        );
        assert_eq!(
            search(&snap, "😀", false, &running()).unwrap(),
            vec![20..24]
        );
        assert_eq!(
            search(&snap, "\r\n", false, &running()).unwrap(),
            vec![18..20]
        );
        assert!(
            search(&snap, "missing", false, &running())
                .unwrap()
                .is_empty()
        );
        assert!(
            search(&snapshot(""), "abc", false, &running())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn literal_chunked_crosses_windows_and_char_boundaries() {
        let mut text = String::new();
        for _ in 0..40 {
            text.push_str("中文abc😀");
        }
        let snap = snapshot(&text);
        for query in ["abc", "文abc", "😀", "a", "中文abc😀"] {
            for chunk in [1u64, 3, 8, 64] {
                let mut results = Vec::new();
                search_literal_chunked(&snap, query, &running(), chunk, &mut results).unwrap();
                assert_eq!(
                    results,
                    oracle(&text, query),
                    "query {query:?} chunk {chunk}"
                );
                for pair in results.windows(2) {
                    assert!(pair[0].end <= pair[1].start, "duplicates or overlap");
                }
                for range in &results {
                    assert_eq!(slice(&text, range), query);
                }
            }
        }
        // A query longer than the document can never match.
        let mut results = Vec::new();
        search_literal_chunked(&snap, &text.repeat(2), &running(), 8, &mut results).unwrap();
        assert!(results.is_empty());
    }

    #[test]
    fn repeated_matches_do_not_overlap_at_chunk_boundaries() {
        let text = "a".repeat(500);
        let snap = snapshot(&text);
        for query in ["aaa", "aaaaaaa"] {
            let mut results = Vec::new();
            search_literal_chunked(&snap, query, &running(), 16, &mut results).unwrap();
            let expected: Vec<_> = text
                .match_indices(query)
                .map(|(index, _)| index as u64..(index + query.len()) as u64)
                .collect();
            assert_eq!(results, expected);
        }
    }

    #[test]
    fn large_literal_crosses_real_chunk_boundaries() {
        let mut bytes = vec![b'a'; LARGE_THRESHOLD as usize];
        let needle = b"needle";
        let emoji = "😀".as_bytes();
        let first = SEARCH_CHUNK - 3;
        let second = 2 * SEARCH_CHUNK - 2;
        let inside = SEARCH_CHUNK + 100;
        let last = bytes.len() as u64 - needle.len() as u64;
        bytes[first as usize..first as usize + needle.len()].copy_from_slice(needle);
        bytes[second as usize..second as usize + emoji.len()].copy_from_slice(emoji);
        bytes[inside as usize..inside as usize + needle.len()].copy_from_slice(needle);
        bytes[last as usize..].copy_from_slice(needle);
        let document = Document::from_large(Arc::new(MemorySource::new(bytes))).unwrap();
        let snap = document.snapshot();
        assert!(snap.is_large());

        let found = search(&snap, "needle", false, &running()).unwrap();
        assert_eq!(
            found,
            vec![first..first + 6, inside..inside + 6, last..last + 6]
        );
        let emoji_found = search(&snap, "😀", false, &running()).unwrap();
        assert_eq!(emoji_found, vec![second..second + 4]);
    }

    #[test]
    fn regex_unicode_zero_width_and_multiline() {
        let text = "ab中文cd漢字";
        let snap = snapshot(text);
        let found = search(&snap, r"\p{Han}+", true, &running()).unwrap();
        assert_eq!(found, vec![2..8, 10..16]);

        // Zero-width matches terminate; find_iter skips an empty match that
        // immediately follows a non-empty match ending at the same position.
        let found = search(&snapshot("aaa"), "a*", true, &running()).unwrap();
        assert_eq!(found, vec![0..3]);
        let found = search(&snapshot("a\nb\n"), "(?m)^", true, &running()).unwrap();
        assert_eq!(found, vec![0..0, 2..2, 4..4]);
        let found = search(&snapshot(""), "a*", true, &running()).unwrap();
        assert_eq!(found, vec![0..0]);
    }

    #[test]
    fn regex_search_respects_crlf_line_ends_and_never_splits_crlf() {
        let text = "第一行𠮷\r\n第二行🥰\r\n第三行";
        let snap = snapshot(text);
        let ends = search(&snap, "(?m)$", true, &running()).unwrap();
        let bytes = text.as_bytes();
        assert_eq!(ends.len(), 3);
        for r in &ends {
            let s = r.start as usize;
            let e = r.end as usize;
            assert!(
                !(s > 0 && bytes.get(s - 1) == Some(&b'\r') && bytes.get(s) == Some(&b'\n')),
                "regex $ split CRLF at {r:?}"
            );
            assert!(
                !(e > 0 && bytes.get(e - 1) == Some(&b'\r') && bytes.get(e) == Some(&b'\n')),
                "regex $ split CRLF at {r:?}"
            );
        }
        assert_eq!(ends[0], "第一行𠮷".len() as u64.."第一行𠮷".len() as u64);

        let zw = search(&snap, "z*", true, &running()).unwrap();
        for r in &zw {
            let s = r.start as usize;
            assert!(
                !(s > 0 && bytes.get(s - 1) == Some(&b'\r') && bytes.get(s) == Some(&b'\n')),
                "zero-width regex split CRLF at {r:?}"
            );
        }
    }

    #[test]
    fn regex_invalid_pattern_and_compile_limits() {
        let snap = snapshot("abc");
        for pattern in ["(", "["] {
            let error = search(&snap, pattern, true, &running()).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }
        // Expanded repetition exceeds the 1 MiB compiled-size budget but not
        // the regex crate's own default, so this exercises our limit.
        let error = search(&snap, "a{100000}", true, &running()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains("regex"));
        // Nesting beyond the depth budget.
        let deep = format!("{}a{}", "(".repeat(300), ")".repeat(300));
        let error = search(&snap, &deep, true, &running()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        // A moderate repetition still compiles.
        assert_eq!(
            search(&snapshot("aaaa"), "a{2,4}", true, &running()).unwrap(),
            vec![0..4]
        );
    }

    #[test]
    fn regex_large_document_is_an_explicit_error_without_reading() {
        let reads = Arc::new(AtomicUsize::new(0));
        let source = Arc::new(Untouchable {
            len: REGEX_SCAN_LIMIT + 1,
            reads: reads.clone(),
        });
        let document = Document::from_large(source).unwrap();
        let error = search(&document.snapshot(), "a", true, &running()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains("regex search is limited"));
        assert_eq!(reads.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn empty_query_is_rejected_in_both_modes() {
        let snap = snapshot("abc");
        for regex in [false, true] {
            assert_eq!(
                search(&snap, "", regex, &running()).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
    }

    #[test]
    fn cancel_before_start_returns_interrupted() {
        let cancel = AtomicBool::new(true);
        let snap = snapshot("abc");
        for regex in [false, true] {
            assert_eq!(
                search(&snap, "abc", regex, &cancel).unwrap_err().kind(),
                io::ErrorKind::Interrupted
            );
        }
        assert_eq!(
            search(&snapshot(""), "abc", false, &cancel)
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
        assert_eq!(
            outline(&snap, &cancel).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
    }

    #[test]
    fn cancel_during_chunked_and_full_text_scans() {
        // Chunked path: the first window read flips the flag, the next
        // iteration must stop.
        let cancel = Arc::new(AtomicBool::new(false));
        let mut source = MemorySource::new(vec![b'a'; LARGE_THRESHOLD as usize]);
        source.cancel_on_read = Some(cancel.clone());
        let document = Document::from_large(Arc::new(source)).unwrap();
        // A non-matching query keeps the scan alive past the first window, so
        // the cancellation is observed between windows rather than at the cap.
        let error = search(&document.snapshot(), "needle", false, &cancel).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);

        // Full-text paths: the single read flips the flag before scanning.
        for regex in [false, true] {
            let cancel = Arc::new(AtomicBool::new(false));
            let mut source = MemorySource::new(vec![b'a'; 1024]);
            source.cancel_on_read = Some(cancel.clone());
            let document = Document::from_large(Arc::new(source)).unwrap();
            let error = search(&document.snapshot(), "a", regex, &cancel).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        }
    }

    #[test]
    fn results_are_capped() {
        let text = "a".repeat(MAX_SEARCH_RESULTS + 50);
        let snap = snapshot(&text);
        let found = search(&snap, "a", false, &running()).unwrap();
        assert_eq!(found.len(), MAX_SEARCH_RESULTS);
        assert_eq!(
            found.last().unwrap(),
            &(MAX_SEARCH_RESULTS as u64 - 1..MAX_SEARCH_RESULTS as u64)
        );
        let found = search(&snap, "a", true, &running()).unwrap();
        assert_eq!(found.len(), MAX_SEARCH_RESULTS);

        let mut results = Vec::new();
        search_literal_chunked(&snap, "a", &running(), 64, &mut results).unwrap();
        assert_eq!(results.len(), MAX_SEARCH_RESULTS);
        assert_eq!(results.last().unwrap().end, MAX_SEARCH_RESULTS as u64);
    }

    #[test]
    fn outline_levels_titles_and_positions() {
        let text = concat!(
            "# 标题 one\n",
            "\n",
            "正文 paragraph\n",
            "\n",
            "## 二 **粗** `码`\n",
            "\n",
            "```text\n",
            "# fake heading\n",
            "```\n",
            "\n",
            "Setext 标题\n",
            "===\n",
            "\n",
            "#### 四 {#custom}\n",
            "\n",
            "- 项目\n",
            "\n",
            "  # 嵌套标题\n",
            "\n",
            "###### 六\n",
        );
        let snap = snapshot(text);
        let headings = outline(&snap, &running()).unwrap();
        let at = |needle: &str| text.find(needle).unwrap() as u64;
        assert_eq!(
            headings,
            vec![
                Heading {
                    level: 1,
                    title: "标题 one".into(),
                    pos: 0
                },
                Heading {
                    level: 2,
                    title: "二 粗 码".into(),
                    pos: at("## 二")
                },
                Heading {
                    level: 1,
                    title: "Setext 标题".into(),
                    pos: at("Setext 标题")
                },
                Heading {
                    level: 4,
                    title: "四".into(),
                    pos: at("#### 四")
                },
                // Nested in a list item: pos is the first visible character.
                Heading {
                    level: 1,
                    title: "嵌套标题".into(),
                    pos: at("# 嵌套标题") + 2
                },
                Heading {
                    level: 6,
                    title: "六".into(),
                    pos: at("###### 六")
                },
            ]
        );
        for heading in &headings {
            assert!((1..=6).contains(&heading.level));
        }
    }

    #[test]
    fn outline_survives_verbatim_container() {
        let doc = snapshot("> ## 标题\n>\n> | a | b |\n> |---|---|\n> | 1 | 2 |\n");
        assert_eq!(outline(&doc, &running()).unwrap()[0].title, "标题");
    }

    #[test]
    fn outline_ignores_standalone_equals_inside_multiline_display_math() {
        let text = concat!(
            "# 章节标题\n\n",
            "$$\n",
            "\\begin{pmatrix}\n",
            "\\cos\\theta & -\\sin\\theta \\\\\n",
            "\\sin\\theta & \\cos\\theta\n",
            "\\end{pmatrix}\n",
            "\\begin{pmatrix}x\\\\y\\end{pmatrix}\n",
            "=\n",
            "\\begin{pmatrix}x'\\\\y'\\end{pmatrix}\n",
            "$$\n\n",
            "Setext 正常标题\n",
            "===\n",
        );
        let headings = outline(&snapshot(text), &running()).unwrap();
        let titles: Vec<_> = headings
            .iter()
            .map(|h| (h.level, h.title.as_str()))
            .collect();
        assert_eq!(titles, vec![(1, "章节标题"), (1, "Setext 正常标题")]);
    }
    #[test]
    fn outline_empty_large_and_cancel() {
        assert!(outline(&snapshot(""), &running()).unwrap().is_empty());
        assert!(
            outline(&snapshot("no headings here\n"), &running())
                .unwrap()
                .is_empty()
        );
        let reads = Arc::new(AtomicUsize::new(0));
        let source = Arc::new(Untouchable {
            len: 5,
            reads: reads.clone(),
        });
        let document = Document::from_large(source).unwrap();
        let error = outline(&document.snapshot(), &running()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(reads.load(Ordering::SeqCst), 0);
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> io::Result<Self> {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "papyrus-workspace-{}-{}-{}",
                tag,
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path)?;
            Ok(Self(path))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn directory_filters_sorts_and_ignores_symlinks() {
        let dir = TempDir::new("dir").unwrap();
        let root = dir.0.clone();
        for name in ["b.md", "a.txt", "d.markdown", "e.MD", ".hidden.md"] {
            fs::write(root.join(name), "x").unwrap();
        }
        for name in ["c.png", "f.bin", "noext"] {
            fs::write(root.join(name), "x").unwrap();
        }
        for name in ["z_dir", "a_dir"] {
            fs::create_dir(root.join(name)).unwrap();
        }

        // Symlink creation may require privileges (Windows); skip that part
        // gracefully when unavailable, but never follow or list a link.
        #[cfg(windows)]
        let file_link = std::os::windows::fs::symlink_file("a.txt", root.join("link.txt"));
        #[cfg(unix)]
        let file_link = std::os::unix::fs::symlink("a.txt", root.join("link.txt"));
        #[cfg(windows)]
        let dir_link = std::os::windows::fs::symlink_dir("a_dir", root.join("link_dir"));
        #[cfg(unix)]
        let dir_link = std::os::unix::fs::symlink("a_dir", root.join("link_dir"));

        let entries = directory(&root).unwrap();
        let listed: Vec<(String, bool)> = entries
            .iter()
            .map(|entry| {
                (
                    entry
                        .path
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                    entry.directory,
                )
            })
            .collect();
        let expected = vec![
            (".hidden.md".to_owned(), false),
            ("a.txt".to_owned(), false),
            ("a_dir".to_owned(), true),
            ("b.md".to_owned(), false),
            ("d.markdown".to_owned(), false),
            ("e.MD".to_owned(), false),
            ("z_dir".to_owned(), true),
        ];
        assert_eq!(listed, expected);
        for entry in &entries {
            assert!(entry.path.starts_with(&root));
        }
        // Created links must be ignored; failed creation leaves no entry.
        if file_link.is_ok() {
            assert!(!entries.iter().any(|entry| entry.path.ends_with("link.txt")));
        }
        if dir_link.is_ok() {
            assert!(!entries.iter().any(|entry| entry.path.ends_with("link_dir")));
        }
    }

    #[test]
    fn directory_empty_missing_and_file() {
        let dir = TempDir::new("empty").unwrap();
        assert!(directory(&dir.0).unwrap().is_empty());
        let error = directory(&dir.0.join("missing")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        let file = dir.0.join("file.md");
        fs::write(&file, "x").unwrap();
        assert!(directory(&file).is_err());
    }

    #[test]
    fn directory_with_options_respects_hidden_flag_and_skips_papyrus_temps() {
        let dir = TempDir::new("hidden-filter").unwrap();
        fs::write(dir.0.join("visible.md"), "ok").unwrap();
        fs::write(dir.0.join(".hidden.md"), "secret").unwrap();
        fs::write(dir.0.join(".papyrus-tmp123"), "temp").unwrap();

        let default_names: Vec<String> = directory_with_options(&dir.0, false)
            .unwrap()
            .into_iter()
            .map(|e| e.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(default_names, vec!["visible.md"]);

        let hidden_names: Vec<String> = directory_with_options(&dir.0, true)
            .unwrap()
            .into_iter()
            .map(|e| e.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(hidden_names, vec![".hidden.md", "visible.md"]);
    }
}
