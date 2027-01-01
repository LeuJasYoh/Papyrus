//! Incremental, cancellable workspace filesystem scanner for [`crate::knowledge::FolderIndex`].
//!
//! Pure Rust, zero GPUI dependency. Walks directories iteratively, skips
//! symlinks/junctions and ignored build/VCS folders, compares `(size, mtime)`
//! fingerprints to skip unchanged files, and gracefully handles abnormal files
//! (oversized, binary, unreadable, invalid UTF-8) without failing the scan.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

use crate::{MARKDOWN_EXTENSIONS, TEXT_EXTENSIONS};
use papyrus_links::normalize_note_path;

/// Lightweight metadata fingerprint used to detect unchanged files during
/// incremental rescans without opening or reading file bodies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileFingerprint {
    pub len: u64,
    pub modified_secs: u64,
    pub modified_nanos: u32,
    pub is_markdown: bool,
}

/// Configuration for [`scan_incremental`] and [`scan_incremental_batched`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkspaceScanOptions {
    /// Files larger than this byte cap are indexed by path/title only (skipped body).
    pub max_file_bytes: usize,
    /// Maximum directory recursion depth relative to workspace root.
    pub max_depth: usize,
    /// Upper bound on total indexed files to prevent runaway memory usage.
    pub max_files: usize,
    /// Skip dot-prefixed directories (e.g. `.git`, `.papyrus`).
    pub skip_hidden_dirs: bool,
    /// When `true`, only enumerate paths and metadata fingerprints without reading
    /// any file contents from disk.
    pub metadata_only: bool,
    /// When `false` (default), non-Markdown companion text files (e.g. `.json`,
    /// `.csv`, `.log`, `.html`) are registered by path only during workspace scans
    /// and read on demand during full-text search.
    pub read_plain_text_bodies: bool,
}

impl Default for WorkspaceScanOptions {
    fn default() -> Self {
        Self {
            max_file_bytes: 2 * 1024 * 1024,
            max_depth: 16,
            max_files: 50_000,
            skip_hidden_dirs: true,
            metadata_only: false,
            read_plain_text_bodies: false,
        }
    }
}

impl WorkspaceScanOptions {
    /// Lightweight single-level metadata scan for an implicitly inferred parent
    /// folder of a standalone file (no recursion, zero file-body reads).
    pub fn shallow_parent() -> Self {
        Self {
            max_depth: 0,
            max_files: 2_000,
            metadata_only: true,
            read_plain_text_bodies: false,
            ..Self::default()
        }
    }

    /// Bounded Markdown-only knowledge scan for on-demand WikiLinks / Backlinks /
    /// Tags inside an implicitly inferred parent folder.
    pub fn implicit_knowledge() -> Self {
        Self {
            max_depth: 3,
            max_files: 4_000,
            metadata_only: false,
            read_plain_text_bodies: false,
            ..Self::default()
        }
    }

    /// Full recursive metadata-only scan (path discovery for Quick Open /
    /// on-demand streaming search without reading file contents).
    pub fn metadata_recursive() -> Self {
        Self {
            metadata_only: true,
            read_plain_text_bodies: false,
            ..Self::default()
        }
    }
}

/// Classification of an indexed file produced by the scanner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScannedContent {
    Markdown(String),
    PlainText(String),
    /// Oversized or binary-skipped file registered by path only so Quick Open still finds it.
    PathOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedFile {
    pub rel_path: String,
    pub fingerprint: FileFingerprint,
    pub content: ScannedContent,
}

/// Incremental change batch between the filesystem and `known` fingerprints.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ScanDelta {
    /// Root directory that produced this delta, used by [`crate::knowledge::FolderIndex`]
    /// to resolve on-demand streaming full-text reads without retaining disk bodies in RAM.
    pub root: Option<PathBuf>,
    pub upserted: Vec<ScannedFile>,
    pub removed: Vec<String>,
    pub skipped_files: usize,
    pub error_files: usize,
    pub total_discovered: usize,
    /// True only on the final batch (or single-shot scan) when removals are finalized.
    pub is_final: bool,
}

/// Directory names skipped unconditionally during workspace indexing.
const IGNORED_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    ".venv",
    "__pycache__",
];

/// Classifies a file extension as Markdown or companion plain text.
pub fn classify_extension(path: &Path) -> Option<bool> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if MARKDOWN_EXTENSIONS.contains(&ext.as_str()) || ext == "mmd" {
        Some(true)
    } else if TEXT_EXTENSIONS.contains(&ext.as_str()) {
        Some(false)
    } else {
        None
    }
}

/// Returns `true` for high-volume structured/data companion extensions
/// (e.g. `.json`, `.csv`, `.log`, `.html`, `.xml`, `.svg`) that should be
/// deprioritized and budget-capped behind Markdown/plain notes during streaming search.
pub fn is_structured_data_extension(path: &str) -> bool {
    let Some(ext) = Path::new(path).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "json" | "csv" | "tsv" | "log" | "xml" | "html" | "htm" | "svg"
    )
}

fn should_skip_dir(name: &str, skip_hidden: bool) -> bool {
    if IGNORED_DIRS.iter().any(|d| d.eq_ignore_ascii_case(name)) {
        return true;
    }
    skip_hidden && name.starts_with('.')
}

fn check_cancel(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Acquire) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "workspace index scan canceled",
        ))
    } else {
        Ok(())
    }
}

fn fingerprint_from_metadata(meta: &fs::Metadata, is_markdown: bool) -> FileFingerprint {
    let (modified_secs, modified_nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));
    FileFingerprint {
        len: meta.len(),
        modified_secs,
        modified_nanos,
        is_markdown,
    }
}

/// Read a single UTF-8/lossy text file into a reusable byte buffer, rejecting
/// oversized or binary files (`Ok(None)`). Reusing `scratch` prevents heap
/// churn during streaming full-text search across thousands of files.
pub fn read_indexable_text_into(
    path: &Path,
    max_file_bytes: usize,
    scratch: &mut Vec<u8>,
) -> io::Result<Option<String>> {
    use std::io::Read;
    let meta = fs::metadata(path)?;
    if !meta.is_file() || meta.len() > max_file_bytes as u64 {
        return Ok(None);
    }
    scratch.clear();
    let mut file = fs::File::open(path)?;
    let limit = (max_file_bytes as u64).saturating_add(1);
    file.by_ref().take(limit).read_to_end(scratch)?;
    if scratch.len() > max_file_bytes {
        return Ok(None);
    }
    Ok(decode_text_bytes(scratch))
}

fn decode_text_bytes(bytes: &[u8]) -> Option<String> {
    // Detect binary files by NUL byte in the first 8 KiB.
    let probe = &bytes[..bytes.len().min(8192)];
    if probe.contains(&0) {
        return None;
    }
    let text = match std::str::from_utf8(bytes) {
        Ok(s) => s.strip_prefix('\u{feff}').unwrap_or(s).to_owned(),
        Err(_) => {
            // Reject high-control-byte binary payloads masquerading as text.
            let bad_controls = probe
                .iter()
                .filter(|&&b| b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r' | 0x0C))
                .count();
            if !probe.is_empty() && bad_controls * 10 > probe.len() {
                return None;
            }
            let lossy = String::from_utf8_lossy(bytes);
            lossy.strip_prefix('\u{feff}').unwrap_or(&lossy).to_owned()
        }
    };
    Some(text)
}

fn read_indexable_text(
    path: &Path,
    len: u64,
    is_markdown: bool,
    max_file_bytes: usize,
    scratch: &mut Vec<u8>,
) -> Result<(ScannedContent, bool), io::Error> {
    if len > max_file_bytes as u64 {
        return Ok((ScannedContent::PathOnly, true));
    }
    let Some(text) = read_indexable_text_into(path, max_file_bytes, scratch)? else {
        return Ok((ScannedContent::PathOnly, true));
    };
    let content = if is_markdown {
        ScannedContent::Markdown(text)
    } else {
        ScannedContent::PlainText(text)
    };
    Ok((content, false))
}

/// Perform a single-shot incremental scan of `root` against `known`.
pub fn scan_incremental(
    root: &Path,
    known: &HashMap<String, FileFingerprint>,
    options: &WorkspaceScanOptions,
    cancel: &AtomicBool,
) -> io::Result<ScanDelta> {
    let mut merged = ScanDelta {
        root: Some(root.to_path_buf()),
        is_final: true,
        ..Default::default()
    };
    scan_incremental_batched(root, known, options, usize::MAX, cancel, |batch| {
        merged.upserted.extend(batch.upserted);
        merged.removed.extend(batch.removed);
        if batch.is_final {
            merged.skipped_files = batch.skipped_files;
            merged.error_files = batch.error_files;
        }
        merged.total_discovered = batch.total_discovered;
    })?;
    Ok(merged)
}

/// Perform a streaming incremental scan of `root`, invoking `on_batch` every
/// `batch_size` changed files so huge workspaces (10k+ files) become usable
/// progressively without blocking search or UI.
pub fn scan_incremental_batched(
    root: &Path,
    known: &HashMap<String, FileFingerprint>,
    options: &WorkspaceScanOptions,
    batch_size: usize,
    cancel: &AtomicBool,
    mut on_batch: impl FnMut(ScanDelta),
) -> io::Result<()> {
    check_cancel(cancel)?;
    let batch_size = batch_size.max(1);
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    let mut seen: HashSet<String> = HashSet::with_capacity(known.len().max(64));
    let mut batch = ScanDelta::default();
    let mut total_discovered = 0usize;
    let mut total_skipped = 0usize;
    let mut total_errors = 0usize;
    let mut read_scratch: Vec<u8> = Vec::new();

    while let Some((dir, depth)) = stack.pop() {
        check_cancel(cancel)?;
        if depth > options.max_depth {
            continue;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(_) => {
                total_errors += 1;
                batch.error_files += 1;
                continue;
            }
        };
        let mut subdirs = Vec::new();
        for item in entries {
            check_cancel(cancel)?;
            if total_discovered >= options.max_files {
                break;
            }
            let Ok(entry) = item else {
                total_errors += 1;
                batch.error_files += 1;
                continue;
            };
            let Ok(ft) = entry.file_type() else {
                total_errors += 1;
                batch.error_files += 1;
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if depth < options.max_depth
                    && !should_skip_dir(&name_str, options.skip_hidden_dirs)
                {
                    subdirs.push((path, depth + 1));
                }
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let Some(is_markdown) = classify_extension(&path) else {
                continue;
            };
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let Some(rel_key) = normalize_note_path(&rel.to_string_lossy()) else {
                continue;
            };
            total_discovered += 1;
            seen.insert(rel_key.clone());

            let Ok(meta) = entry.metadata() else {
                total_errors += 1;
                batch.error_files += 1;
                continue;
            };
            let fp = fingerprint_from_metadata(&meta, is_markdown);
            if known.get(&rel_key) == Some(&fp) {
                continue;
            }

            if options.metadata_only || (!is_markdown && !options.read_plain_text_bodies) {
                batch.upserted.push(ScannedFile {
                    rel_path: rel_key,
                    fingerprint: fp,
                    content: ScannedContent::PathOnly,
                });
            } else {
                match read_indexable_text(
                    &path,
                    fp.len,
                    is_markdown,
                    options.max_file_bytes,
                    &mut read_scratch,
                ) {
                    Ok((content, skipped)) => {
                        if skipped {
                            total_skipped += 1;
                            batch.skipped_files += 1;
                        }
                        batch.upserted.push(ScannedFile {
                            rel_path: rel_key,
                            fingerprint: fp,
                            content,
                        });
                    }
                    Err(_) => {
                        total_errors += 1;
                        batch.error_files += 1;
                    }
                }
            }

            if batch.upserted.len() >= batch_size {
                batch.root = Some(root.to_path_buf());
                batch.total_discovered = total_discovered;
                on_batch(std::mem::take(&mut batch));
            }
        }
        // Push in reverse sorted order for deterministic DFS traversal.
        subdirs.sort_by(|a, b| b.0.cmp(&a.0));
        stack.extend(subdirs);
    }

    check_cancel(cancel)?;
    let mut removed: Vec<String> = known
        .keys()
        .filter(|key| !seen.contains(*key))
        .cloned()
        .collect();
    removed.sort();
    batch.root = Some(root.to_path_buf());
    batch.removed = removed;
    batch.total_discovered = total_discovered;
    batch.skipped_files = total_skipped;
    batch.error_files = total_errors;
    batch.is_final = true;
    on_batch(batch);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> io::Result<Self> {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "papyrus-scanner-{}-{}-{}",
                tag,
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path)?;
            Ok(Self(path))
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn incremental_scan_skips_unchanged_and_handles_abnormal_files() {
        let dir = TempDir::new("incremental").unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("笔记")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join("笔记/中文.md"), "# 中文标题\n\n正文内容").unwrap();
        fs::write(root.join(".git/ignored.md"), "# Ignored").unwrap();
        // Binary file with .md extension containing NUL bytes
        fs::write(root.join("binary.md"), b"\x00\x01\x02binary payload").unwrap();
        // Oversized file beyond tiny test cap
        fs::write(root.join("huge.md"), "a".repeat(2048)).unwrap();
        // Non-UTF8 text file (GBK-like bytes without NUL)
        fs::write(root.join("legacy.txt"), b"hello \xD6\xD0\xCE\xC4 world").unwrap();

        let opts = WorkspaceScanOptions {
            max_file_bytes: 1024,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let delta = scan_incremental(root, &HashMap::new(), &opts, &cancel).unwrap();
        assert_eq!(delta.total_discovered, 4);
        assert_eq!(delta.skipped_files, 2); // binary.md + huge.md
        assert_eq!(delta.error_files, 0);
        assert!(!delta.upserted.iter().any(|f| f.rel_path.contains(".git")));

        let known: HashMap<String, FileFingerprint> = delta
            .upserted
            .iter()
            .map(|f| (f.rel_path.clone(), f.fingerprint))
            .collect();

        // Second scan with nothing changed must read 0 files!
        let delta2 = scan_incremental(root, &known, &opts, &cancel).unwrap();
        assert!(delta2.upserted.is_empty());
        assert!(delta2.removed.is_empty());

        // Delete one file and verify removal
        fs::remove_file(root.join("legacy.txt")).unwrap();
        let delta3 = scan_incremental(root, &known, &opts, &cancel).unwrap();
        assert_eq!(delta3.removed, vec!["legacy.txt".to_string()]);
    }

    #[test]
    fn incremental_scan_respects_cancellation() {
        let dir = TempDir::new("cancel").unwrap();
        fs::write(dir.path().join("a.md"), "# A").unwrap();
        let cancel = AtomicBool::new(true);
        let err = scan_incremental(
            dir.path(),
            &HashMap::new(),
            &WorkspaceScanOptions::default(),
            &cancel,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    }
}
