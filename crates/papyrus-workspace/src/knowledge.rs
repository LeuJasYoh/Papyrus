//! Unified in-memory workspace index combining [`papyrus_links::KnowledgeIndex`]
//! (WikiLinks, embeds, backlinks, tags, broken links, orphans, rename rewrites)
//! with [`papyrus_search::SearchIndex`] (incremental full-text search and quick-open).
//!
//! All workspace-relative paths accept either `/` or Windows `\` separators and
//! are normalized to `/`. Supports incremental disk sync alongside live unsaved
//! document overlays so stale disk scans never overwrite newer in-memory edits.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use papyrus_links::{
    Backlink, BrokenLink, FolderRenamePlan, KnowledgeIndex, LinkCompletion, LinkResolution,
    LinkRewrite, ResolvedLink, TagSummary, normalize_note_path,
};
use papyrus_search::{
    CompiledQuery, FullTextResult, QuickOpenResult, SearchIndex, extract_markdown_title,
};

use crate::scanner::{
    FileFingerprint, ScanDelta, ScannedContent, WorkspaceScanOptions, is_structured_data_extension,
    read_indexable_text_into,
};

/// Flattened hierarchical tag node for tree rendering in the tag browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagTreeNode {
    /// Canonical lowercase hierarchical tag key (e.g. `"写作/排版"`).
    pub full_tag: String,
    /// Display segment for this level (e.g. `"排版"`).
    pub segment: String,
    /// Nesting depth (0 for top-level tags).
    pub depth: usize,
    /// Notes tagged directly with this exact tag.
    pub direct_count: usize,
    /// Total notes matching this tag or any descendant tag.
    pub total_count: usize,
}

/// Summary counters for the currently indexed workspace.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WorkspaceIndexStats {
    pub indexed_files: usize,
    pub markdown_files: usize,
    pub dirty_overlays: usize,
    pub skipped_files: usize,
    pub error_files: usize,
    /// Total UTF-8 bytes of in-memory document bodies currently retained
    /// (typically only unsaved dirty overlays, zero for scanned disk files).
    pub in_memory_body_bytes: usize,
    /// Rough heap estimate for path/title/fold metadata in `SearchIndex`.
    pub estimated_meta_bytes: usize,
    /// Rough heap estimate for `KnowledgeIndex` (links/tags/aliases without body text).
    pub estimated_graph_bytes: usize,
}

/// Configuration for on-demand streaming workspace full-text search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamingSearchOptions {
    /// Maximum single-file size to read from disk during streaming search.
    pub max_file_bytes: usize,
    /// Total byte budget for reading non-Markdown structured/data files (`.json`,
    /// `.csv`, `.log`, `.html`, `.xml`, `.svg`) during a single streaming search.
    /// Markdown notes and live unsaved overlays are always searched first and never
    /// starved by this budget.
    pub max_structured_data_bytes: usize,
    /// Total byte budget for reading companion plain-text files (`.txt`, `.rst`,
    /// `.yaml`, etc.) during a single streaming search.
    pub max_plain_text_bytes: usize,
}

impl Default for StreamingSearchOptions {
    fn default() -> Self {
        Self {
            max_file_bytes: WorkspaceScanOptions::default().max_file_bytes,
            max_structured_data_bytes: 32 * 1024 * 1024,
            max_plain_text_bytes: 64 * 1024 * 1024,
        }
    }
}

/// One candidate entry captured in a lightweight [`StreamingSearchSnapshot`].
#[derive(Clone, Debug)]
pub struct StreamingSearchEntry {
    pub rel_path: Arc<str>,
    pub title: String,
    pub is_markdown: bool,
    pub is_structured_data: bool,
    /// Non-`None` only when an unsaved dirty overlay (or explicit in-memory note)
    /// must take precedence over disk contents.
    pub in_memory_text: Option<Arc<str>>,
    pub len_hint: u64,
}

/// Lock-free snapshot for background streaming full-text search.
#[derive(Clone, Debug, Default)]
pub struct StreamingSearchSnapshot {
    pub entries: Vec<StreamingSearchEntry>,
}

/// Result of a completed (non-cancelled) streaming full-text search.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StreamingSearchOutcome {
    pub results: Vec<FullTextResult>,
    pub scanned_files: usize,
    pub disk_bytes_read: usize,
    pub skipped_budget_files: usize,
}

/// Combined link graph and full-text search index for an open folder.
#[derive(Default)]
pub struct FolderIndex {
    root: Option<PathBuf>,
    graph: KnowledgeIndex,
    search: SearchIndex,
    fingerprints: HashMap<String, FileFingerprint>,
    /// Live unsaved buffers keyed by normalized relative path -> monotonic revision.
    dirty_overlays: HashMap<String, u64>,
    skipped_files: usize,
    error_files: usize,
    revision: u64,
}

impl FolderIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Normalize a relative path (accepting `/` or Windows `\`) into a canonical key.
    pub fn normalize_rel_path(path: &str) -> Option<String> {
        normalize_note_path(path)
    }

    /// Normalize a path relative to `root` into a canonical `/` key.
    pub fn normalize_under_root(root: &Path, full_path: &Path) -> Option<String> {
        let rel = full_path.strip_prefix(root).ok()?;
        normalize_note_path(&rel.to_string_lossy())
    }

    pub fn len(&self) -> usize {
        self.search.len()
    }

    pub fn is_empty(&self) -> bool {
        self.search.is_empty()
    }

    /// Monotonic counter incremented on every graph/search mutation.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn stats(&self) -> WorkspaceIndexStats {
        WorkspaceIndexStats {
            indexed_files: self.search.len(),
            markdown_files: self.graph.len(),
            dirty_overlays: self.dirty_overlays.len(),
            skipped_files: self.skipped_files,
            error_files: self.error_files,
            in_memory_body_bytes: self.search.body_bytes(),
            estimated_meta_bytes: self.search.estimated_meta_bytes(),
            estimated_graph_bytes: self.graph.estimated_bytes(),
        }
    }

    pub fn fingerprints_snapshot(&self) -> HashMap<String, FileFingerprint> {
        self.fingerprints.clone()
    }

    pub fn is_dirty_overlay(&self, rel_path: &str) -> bool {
        normalize_note_path(rel_path).is_some_and(|key| self.dirty_overlays.contains_key(&key))
    }

    /// Insert or update a Markdown note in both the link graph and search index.
    pub fn upsert_markdown(&mut self, rel_path: &str, text: &str) -> Option<String> {
        let key = normalize_note_path(rel_path)?;
        self.graph.upsert(&key, text);
        self.search.upsert(&key, text);
        self.revision = self.revision.wrapping_add(1);
        Some(key)
    }

    /// Insert or update a companion plain-text file (indexed for search only).
    pub fn upsert_plain_text(&mut self, rel_path: &str, text: &str) -> Option<String> {
        let key = normalize_note_path(rel_path)?;
        self.graph.remove(&key);
        self.search.upsert_plain_text(&key, text);
        self.revision = self.revision.wrapping_add(1);
        Some(key)
    }

    /// Synchronize an open editor buffer into the index.
    ///
    /// - Rejects stale updates whose `revision` is older than a previously
    ///   recorded dirty overlay for the same path.
    /// - When `is_dirty` is `true`, pins the path in `dirty_overlays` and keeps
    ///   the unsaved text in memory so searches always see live unsaved edits
    ///   ahead of disk and background rescans never clobber them.
    /// - When `is_dirty` is `false` (clean or freshly saved), clears the dirty pin,
    ///   updates the link graph and title metadata, and drops the retained body
    ///   text so clean documents do not consume duplicate RAM.
    pub fn upsert_live_buffer(
        &mut self,
        rel_path: &str,
        text: &str,
        is_markdown: bool,
        is_dirty: bool,
        revision: u64,
    ) -> Option<String> {
        let key = normalize_note_path(rel_path)?;
        if let Some(&prev_rev) = self.dirty_overlays.get(&key)
            && revision < prev_rev
        {
            return Some(key);
        }
        if is_dirty {
            if is_markdown {
                self.graph.upsert(&key, text);
                self.search.upsert(&key, text);
            } else {
                self.graph.remove(&key);
                self.search.upsert_plain_text(&key, text);
            }
            self.dirty_overlays.insert(key.clone(), revision);
        } else {
            self.dirty_overlays.remove(&key);
            if is_markdown {
                self.graph.upsert(&key, text);
                let title = extract_markdown_title(text, &key);
                self.search.upsert_metadata(&key, title);
            } else {
                self.graph.remove(&key);
                self.search.upsert_path_only(&key);
            }
        }
        self.revision = self.revision.wrapping_add(1);
        Some(key)
    }

    /// Release an in-memory dirty overlay (for example when closing a dirty tab
    /// without saving) and restore the disk version if provided, or remove the
    /// entry if the file no longer exists on disk.
    pub fn release_live_buffer(&mut self, rel_path: &str, disk_fallback: Option<(&str, bool)>) {
        let Some(key) = normalize_note_path(rel_path) else {
            return;
        };
        self.dirty_overlays.remove(&key);
        match disk_fallback {
            Some((text, true)) => {
                self.graph.upsert(&key, text);
                self.search.upsert(&key, text);
            }
            Some((text, false)) => {
                self.graph.remove(&key);
                self.search.upsert_plain_text(&key, text);
            }
            None => {
                self.graph.remove(&key);
                self.search.remove(&key);
                self.fingerprints.remove(&key);
            }
        }
        self.revision = self.revision.wrapping_add(1);
    }

    /// Release an in-memory dirty overlay while retaining only lightweight graph
    /// and title metadata from disk (zero retained body text).
    pub fn release_live_buffer_metadata_only(
        &mut self,
        rel_path: &str,
        disk_fallback: Option<(&str, bool)>,
    ) {
        let Some(key) = normalize_note_path(rel_path) else {
            return;
        };
        self.dirty_overlays.remove(&key);
        match disk_fallback {
            Some((text, true)) => {
                self.graph.upsert(&key, text);
                let title = extract_markdown_title(text, &key);
                self.search.upsert_metadata(&key, title);
            }
            Some((_, false)) => {
                self.graph.remove(&key);
                self.search.upsert_path_only(&key);
            }
            None => {
                self.graph.remove(&key);
                self.search.remove(&key);
                self.fingerprints.remove(&key);
            }
        }
        self.revision = self.revision.wrapping_add(1);
    }

    /// Apply an incremental disk scan delta while protecting all live dirty
    /// overlays from being overwritten by stale disk contents.
    ///
    /// Scanned disk files never retain full body text inside `SearchIndex`;
    /// Markdown files extract links/tags/title and immediately drop the body,
    /// while non-Markdown files register path metadata only.
    pub fn apply_disk_delta(&mut self, delta: ScanDelta) {
        if let Some(root) = delta.root {
            self.root = Some(root);
        }
        if delta.is_final {
            self.skipped_files = delta.skipped_files;
            self.error_files = delta.error_files;
        } else {
            self.skipped_files = self.skipped_files.saturating_add(delta.skipped_files);
            self.error_files = self.error_files.saturating_add(delta.error_files);
        }
        let mut changed = false;
        for file in delta.upserted {
            let is_md = file.fingerprint.is_markdown;
            self.fingerprints
                .insert(file.rel_path.clone(), file.fingerprint);
            if self.dirty_overlays.contains_key(&file.rel_path) {
                continue;
            }
            changed = true;
            match file.content {
                ScannedContent::Markdown(text) => {
                    self.graph.upsert(&file.rel_path, &text);
                    let title = extract_markdown_title(&text, &file.rel_path);
                    self.search.upsert_metadata(&file.rel_path, title);
                }
                ScannedContent::PlainText(_) => {
                    self.graph.remove(&file.rel_path);
                    self.search.upsert_path_only(&file.rel_path);
                }
                ScannedContent::PathOnly => {
                    if !is_md {
                        self.graph.remove(&file.rel_path);
                        self.search.upsert_path_only(&file.rel_path);
                    } else if self.graph.note(&file.rel_path).is_none() {
                        // Preserve any existing parsed title/graph when a shallow
                        // metadata-only scan revisits an already-parsed Markdown note.
                        self.search.upsert_path_only(&file.rel_path);
                    }
                }
            }
        }
        for removed in delta.removed {
            self.fingerprints.remove(&removed);
            if self.dirty_overlays.contains_key(&removed) {
                continue;
            }
            changed = true;
            self.graph.remove(&removed);
            self.search.remove(&removed);
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Remove a path from both indexes and clear any dirty pin / fingerprint.
    pub fn remove(&mut self, rel_path: &str) {
        if let Some(key) = normalize_note_path(rel_path) {
            self.graph.remove(&key);
            self.search.remove(&key);
            self.fingerprints.remove(&key);
            self.dirty_overlays.remove(&key);
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Clear all indexed files, fingerprints, and dirty overlays.
    pub fn clear(&mut self) {
        self.root = None;
        self.graph = KnowledgeIndex::new();
        self.search.clear();
        self.fingerprints.clear();
        self.dirty_overlays.clear();
        self.skipped_files = 0;
        self.error_files = 0;
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn graph(&self) -> &KnowledgeIndex {
        &self.graph
    }

    pub fn search_index(&self) -> &SearchIndex {
        &self.search
    }

    pub fn quick_open(&self, query: &str, limit: usize) -> Vec<QuickOpenResult> {
        self.search.quick_open(query, limit)
    }

    pub fn quick_open_with_recents(
        &self,
        query: &str,
        recent_paths: &[String],
        limit: usize,
    ) -> Vec<QuickOpenResult> {
        self.search
            .quick_open_with_recents(query, recent_paths, limit)
    }

    pub fn search_snapshot(&self) -> papyrus_search::SearchSnapshot {
        self.search.snapshot()
    }

    /// Capture a lightweight streaming search plan containing all indexed paths,
    /// titles, and in-memory dirty overlays (zero disk bodies copied).
    ///
    /// Entries are prioritized so live overlays and Markdown notes are searched
    /// first, followed by companion plain-text files, and finally structured data
    /// files (`.json`, `.csv`, `.log`, etc.).
    pub fn streaming_search_snapshot(&self) -> StreamingSearchSnapshot {
        let mut entries: Vec<StreamingSearchEntry> = self
            .search
            .metadata_entries()
            .into_iter()
            .map(|(rel_path, title, in_memory_text)| {
                let fp = self.fingerprints.get(rel_path.as_ref());
                let is_markdown = fp.map_or_else(
                    || {
                        crate::scanner::classify_extension(Path::new(rel_path.as_ref()))
                            .unwrap_or(true)
                    },
                    |f| f.is_markdown,
                );
                let is_structured_data =
                    !is_markdown && is_structured_data_extension(rel_path.as_ref());
                let len_hint = fp.map_or(0, |f| f.len);
                StreamingSearchEntry {
                    rel_path,
                    title,
                    is_markdown,
                    is_structured_data,
                    in_memory_text,
                    len_hint,
                }
            })
            .collect();
        entries.sort_by(|a, b| {
            let tier = |e: &StreamingSearchEntry| -> u8 {
                if e.in_memory_text.is_some() {
                    0
                } else if e.is_markdown {
                    1
                } else if !e.is_structured_data {
                    2
                } else {
                    3
                }
            };
            tier(a)
                .cmp(&tier(b))
                .then_with(|| a.rel_path.as_ref().cmp(b.rel_path.as_ref()))
        });
        StreamingSearchSnapshot { entries }
    }

    pub fn full_text_search(
        &self,
        query: &str,
        max_matches_per_note: usize,
        max_notes: usize,
        cancelled: &AtomicBool,
    ) -> Option<Vec<FullTextResult>> {
        if let Some(root) = self.root.as_deref() {
            let snapshot = self.streaming_search_snapshot();
            return streaming_full_text_search(
                root,
                &snapshot,
                query,
                max_matches_per_note,
                max_notes,
                &StreamingSearchOptions::default(),
                cancelled,
            )
            .map(|outcome| outcome.results);
        }
        self.search.search_cancelled_limit(
            query,
            max_matches_per_note,
            Some(max_notes),
            Some(cancelled),
        )
    }

    pub fn resolve_link(&self, source_rel_path: &str, raw_target: &str) -> LinkResolution {
        let source = normalize_note_path(source_rel_path).unwrap_or_default();
        self.graph.resolve(&source, raw_target)
    }

    pub fn completions(&self, query: &str, limit: usize) -> Vec<LinkCompletion> {
        self.graph.completions(query, limit)
    }

    pub fn links_in(&self, rel_path: &str) -> Vec<ResolvedLink> {
        let Some(key) = normalize_note_path(rel_path) else {
            return Vec::new();
        };
        self.graph.links(&key).unwrap_or_default()
    }

    pub fn backlinks(&self, rel_path: &str) -> Vec<Backlink> {
        let Some(key) = normalize_note_path(rel_path) else {
            return Vec::new();
        };
        self.graph.backlinks(&key).unwrap_or_default()
    }

    pub fn tags(&self) -> Vec<TagSummary> {
        self.graph.tags()
    }

    /// Build a deterministic hierarchical tag tree (including implicit parent
    /// prefixes like `写作` when only `写作/排版` exists) with direct and
    /// aggregate note counts.
    pub fn tag_tree(&self) -> Vec<TagTreeNode> {
        use std::collections::{BTreeMap, BTreeSet};
        let summaries = self.graph.tags();
        // Map lowercase key -> (display_segment, direct_notes, all_notes)
        let mut nodes: BTreeMap<String, (String, BTreeSet<String>, BTreeSet<String>)> =
            BTreeMap::new();
        for item in summaries {
            let raw_parts: Vec<&str> = item.raw.split('/').filter(|s| !s.is_empty()).collect();
            let key_parts: Vec<&str> = item.tag.split('/').filter(|s| !s.is_empty()).collect();
            let mut prefix_key = String::new();
            for (idx, key_seg) in key_parts.iter().enumerate() {
                if !prefix_key.is_empty() {
                    prefix_key.push('/');
                }
                prefix_key.push_str(key_seg);
                let disp_seg = raw_parts.get(idx).copied().unwrap_or(key_seg).to_owned();
                let entry = nodes
                    .entry(prefix_key.clone())
                    .or_insert_with(|| (disp_seg, BTreeSet::new(), BTreeSet::new()));
                for note in &item.notes {
                    entry.2.insert(note.clone());
                    if idx + 1 == key_parts.len() {
                        entry.1.insert(note.clone());
                    }
                }
            }
        }
        nodes
            .into_iter()
            .map(|(full_tag, (segment, direct, total))| {
                let depth = full_tag.matches('/').count();
                TagTreeNode {
                    full_tag,
                    segment,
                    depth,
                    direct_count: direct.len(),
                    total_count: total.len(),
                }
            })
            .collect()
    }

    pub fn notes_with_tag(&self, tag: &str) -> Vec<String> {
        self.graph.notes_with_tag(tag)
    }

    pub fn broken_links(&self) -> Vec<BrokenLink> {
        self.graph.broken_links()
    }

    pub fn orphans(&self) -> Vec<String> {
        self.graph.orphans()
    }

    pub fn plan_rename_links(&self, old_rel_path: &str, new_rel_path: &str) -> Vec<LinkRewrite> {
        self.graph.plan_rename_links(old_rel_path, new_rel_path)
    }

    pub fn plan_folder_rename_links(&self, old_dir: &str, new_dir: &str) -> FolderRenamePlan {
        self.graph.plan_folder_rename_links(old_dir, new_dir)
    }
}

/// Execute an on-demand, cancellable, memory-bounded streaming full-text search.
///
/// - Live in-memory overlays (`entry.in_memory_text`) are searched directly and
///   always take precedence over disk copies.
/// - Clean disk files are read one by one into a single reusable byte buffer
///   that is immediately dropped when the search completes or cancels.
/// - Markdown notes are always searched before companion plain text and
///   structured data files (`.json`, `.csv`, `.log`, etc.), which are bounded
///   by explicit byte budgets so giant data directories never stall or OOM.
pub fn streaming_full_text_search(
    root: &Path,
    snapshot: &StreamingSearchSnapshot,
    query: &str,
    max_matches_per_note: usize,
    max_notes: usize,
    options: &StreamingSearchOptions,
    cancelled: &AtomicBool,
) -> Option<StreamingSearchOutcome> {
    if cancelled.load(Ordering::Acquire) {
        return None;
    }
    if max_notes == 0 {
        return Some(StreamingSearchOutcome::default());
    }
    let Some(compiled) = CompiledQuery::new(query) else {
        return Some(StreamingSearchOutcome::default());
    };

    let mut outcome = StreamingSearchOutcome::default();
    let mut scratch: Vec<u8> = Vec::new();
    let mut plain_bytes_read = 0usize;
    let mut structured_bytes_read = 0usize;

    for entry in &snapshot.entries {
        if cancelled.load(Ordering::Acquire) {
            return None;
        }
        if outcome.results.len() >= max_notes {
            break;
        }

        if let Some(in_memory) = entry.in_memory_text.as_deref() {
            outcome.scanned_files += 1;
            if let Some(hit) = compiled.search_text(
                entry.rel_path.as_ref(),
                &entry.title,
                in_memory,
                max_matches_per_note,
                Some(cancelled),
            )? {
                outcome.results.push(hit);
            }
            continue;
        }

        if entry.len_hint > options.max_file_bytes as u64 {
            continue;
        }
        if !entry.is_markdown {
            if entry.is_structured_data {
                if structured_bytes_read >= options.max_structured_data_bytes {
                    outcome.skipped_budget_files += 1;
                    continue;
                }
            } else if plain_bytes_read >= options.max_plain_text_bytes {
                outcome.skipped_budget_files += 1;
                continue;
            }
        }

        let mut abs = root.to_path_buf();
        for seg in entry.rel_path.split('/') {
            abs.push(seg);
        }
        let text = match read_indexable_text_into(&abs, options.max_file_bytes, &mut scratch) {
            Ok(Some(text)) => text,
            Ok(None) | Err(_) => continue,
        };
        let read_len = scratch.len();
        outcome.scanned_files += 1;
        outcome.disk_bytes_read = outcome.disk_bytes_read.saturating_add(read_len);
        if !entry.is_markdown {
            if entry.is_structured_data {
                structured_bytes_read = structured_bytes_read.saturating_add(read_len);
            } else {
                plain_bytes_read = plain_bytes_read.saturating_add(read_len);
            }
        }

        if let Some(hit) = compiled.search_text(
            entry.rel_path.as_ref(),
            &entry.title,
            &text,
            max_matches_per_note,
            Some(cancelled),
        )? {
            outcome.results.push(hit);
        }
    }

    if cancelled.load(Ordering::Acquire) {
        return None;
    }
    Some(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::ScannedFile;

    #[test]
    fn windows_backslash_paths_normalize_across_graph_and_search() {
        let mut idx = FolderIndex::new();
        assert_eq!(
            idx.upsert_markdown(
                r"docs\guide.md",
                "# 中文指南\n\n参见 [[notes\\plan]] #文档/架构"
            ),
            Some("docs/guide.md".to_string())
        );
        assert_eq!(
            idx.upsert_markdown(r"notes\plan.md", "# 计划\n\n核心内容与 [[guide]]"),
            Some("notes/plan.md".to_string())
        );

        let backlinks = idx.backlinks(r"notes\plan.md");
        assert_eq!(backlinks.len(), 1);
        assert_eq!(backlinks[0].source, "docs/guide.md");

        let tag_notes = idx.notes_with_tag("文档");
        assert_eq!(tag_notes, vec!["docs/guide.md".to_string()]);

        let cancel = AtomicBool::new(false);
        let hits = idx.full_text_search("核心内容", 5, 10, &cancel).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "notes/plan.md");
        assert_eq!(hits[0].matches[0].line, 3);

        let quick = idx.quick_open("指南", 10);
        assert_eq!(quick.len(), 1);
        assert_eq!(quick[0].path, "docs/guide.md");

        // Parent traversal using Windows separators must be rejected.
        assert_eq!(FolderIndex::normalize_rel_path(r"..\outside.md"), None);
    }

    #[test]
    fn dirty_overlay_blocks_stale_disk_overwrite_and_stale_revisions() {
        let mut idx = FolderIndex::new();
        idx.upsert_live_buffer("notes/a.md", "# 最新未保存内容\n[[目标]]", true, true, 10);
        assert!(idx.is_dirty_overlay("notes/a.md"));

        // Older live revision must be ignored
        idx.upsert_live_buffer("notes/a.md", "# 过期版本", true, true, 5);
        assert_eq!(
            idx.search_index().text("notes/a.md"),
            Some("# 最新未保存内容\n[[目标]]")
        );

        // Stale background disk delta must NOT overwrite dirty in-memory buffer
        idx.apply_disk_delta(ScanDelta {
            root: None,
            upserted: vec![ScannedFile {
                rel_path: "notes/a.md".into(),
                fingerprint: FileFingerprint {
                    len: 12,
                    modified_secs: 100,
                    modified_nanos: 0,
                    is_markdown: true,
                },
                content: ScannedContent::Markdown("# 磁盘旧内容".into()),
            }],
            removed: vec![],
            skipped_files: 0,
            error_files: 0,
            total_discovered: 1,
            is_final: true,
        });
        let cancel = AtomicBool::new(false);
        assert_eq!(
            idx.full_text_search("最新未保存内容", 5, 10, &cancel)
                .unwrap()
                .len(),
            1
        );
        assert!(
            idx.full_text_search("磁盘旧内容", 5, 10, &cancel)
                .unwrap()
                .is_empty()
        );

        // Releasing dirty buffer restores disk content cleanly
        idx.release_live_buffer("notes/a.md", Some(("# 磁盘旧内容", true)));
        assert!(!idx.is_dirty_overlay("notes/a.md"));
        assert_eq!(
            idx.full_text_search("磁盘旧内容", 5, 10, &cancel)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn quick_open_with_recents_orders_recent_and_matches_cjk() {
        let mut idx = FolderIndex::new();
        idx.upsert_markdown("a.md", "# Alpha");
        idx.upsert_markdown("中文/项目笔记.md", "# 项目笔记");
        idx.upsert_markdown("z.md", "# Zeta");

        let recents = vec!["z.md".to_string(), "中文/项目笔记.md".to_string()];
        let empty = idx.quick_open_with_recents("", &recents, 10);
        assert_eq!(empty[0].path, "z.md");
        assert_eq!(empty[1].path, "中文/项目笔记.md");
        assert_eq!(empty[2].path, "a.md");

        let cjk = idx.quick_open_with_recents("项目", &recents, 10);
        assert_eq!(cjk.len(), 1);
        assert_eq!(cjk[0].path, "中文/项目笔记.md");
    }

    #[test]
    fn revision_advances_on_every_index_mutation() {
        let mut idx = FolderIndex::new();
        let r0 = idx.revision();
        idx.upsert_markdown("a.md", "# A #tag1");
        let r1 = idx.revision();
        assert!(r1 > r0);
        idx.upsert_live_buffer("a.md", "# A #tag2", true, true, 1);
        let r2 = idx.revision();
        assert!(r2 > r1);
        idx.remove("a.md");
        let r3 = idx.revision();
        assert!(r3 > r2);
        idx.clear();
        assert!(idx.revision() > r3);
    }

    #[test]
    fn disk_scan_keeps_zero_body_ram_while_streaming_search_and_dirty_overlays_work() {
        use crate::scanner::{WorkspaceScanOptions, scan_incremental};
        use std::sync::atomic::AtomicUsize;

        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "papyrus-stream-search-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("note.md"),
            "# 诗经笔记\n\n关关雎鸠，参见 [[other]] #文学/诗经\n",
        )
        .unwrap();
        std::fs::write(root.join("other.md"), "# 另一篇\n\n磁盘原始段落\n").unwrap();
        // Large JSON companion file that should NOT be loaded into RAM on scan.
        let json_payload = format!(
            "{{\"records\":[{{\"tag\":\"JSON_TARGET_TOKEN\",\"pad\":\"{}\"}}]}}",
            "x".repeat(40_000)
        );
        std::fs::write(root.join("big.json"), &json_payload).unwrap();

        let cancel = AtomicBool::new(false);
        let delta = scan_incremental(
            &root,
            &HashMap::new(),
            &WorkspaceScanOptions::default(),
            &cancel,
        )
        .unwrap();

        let mut idx = FolderIndex::new();
        idx.apply_disk_delta(delta);

        // Zero disk bodies retained in memory!
        let stats = idx.stats();
        assert_eq!(stats.indexed_files, 3);
        assert_eq!(stats.markdown_files, 2);
        assert_eq!(stats.in_memory_body_bytes, 0);

        // Knowledge graph and Quick Open remain completely accurate.
        assert_eq!(idx.backlinks("other.md").len(), 1);
        assert_eq!(idx.notes_with_tag("文学"), vec!["note.md".to_string()]);
        let qo = idx.quick_open("诗经", 10);
        assert_eq!(qo.len(), 1);
        assert_eq!(qo[0].path, "note.md");
        assert_eq!(qo[0].title, "诗经笔记");
        assert!(!idx.quick_open("big.json", 10).is_empty());

        // Add unsaved dirty overlay for other.md -> takes precedence over disk!
        idx.upsert_live_buffer("other.md", "# 另一篇\n\n未保存最新内容\n", true, true, 1);
        assert!(idx.stats().in_memory_body_bytes > 0);

        let snap = idx.streaming_search_snapshot();
        let out_dirty = streaming_full_text_search(
            &root,
            &snap,
            "未保存最新内容",
            8,
            50,
            &StreamingSearchOptions::default(),
            &cancel,
        )
        .unwrap();
        assert_eq!(out_dirty.results.len(), 1);
        assert_eq!(out_dirty.results[0].path, "other.md");

        // Stale on-disk text of dirty file must NOT match while dirty overlay is active.
        let out_stale = streaming_full_text_search(
            &root,
            &snap,
            "磁盘原始段落",
            8,
            50,
            &StreamingSearchOptions::default(),
            &cancel,
        )
        .unwrap();
        assert!(out_stale.results.is_empty());

        // On-demand streaming search finds both clean Markdown and JSON on disk.
        let out_md = streaming_full_text_search(
            &root,
            &snap,
            "关关雎鸠",
            8,
            50,
            &StreamingSearchOptions::default(),
            &cancel,
        )
        .unwrap();
        assert_eq!(out_md.results.len(), 1);
        assert_eq!(out_md.results[0].path, "note.md");

        let out_json = streaming_full_text_search(
            &root,
            &snap,
            "JSON_TARGET_TOKEN",
            8,
            50,
            &StreamingSearchOptions::default(),
            &cancel,
        )
        .unwrap();
        assert_eq!(out_json.results.len(), 1);
        assert_eq!(out_json.results[0].path, "big.json");

        // Structured data byte budget caps excessive JSON scans without harming Markdown.
        let tight = StreamingSearchOptions {
            max_structured_data_bytes: 1,
            ..Default::default()
        };
        let out_budget =
            streaming_full_text_search(&root, &snap, "关关雎鸠", 8, 50, &tight, &cancel).unwrap();
        assert_eq!(out_budget.results.len(), 1);

        // Saving/releasing dirty overlay drops retained body bytes back to 0.
        idx.release_live_buffer_metadata_only(
            "other.md",
            Some(("# 另一篇\n\n磁盘原始段落\n", true)),
        );
        assert_eq!(idx.stats().in_memory_body_bytes, 0);

        // Cancellation returns None immediately.
        cancel.store(true, Ordering::Release);
        assert!(
            streaming_full_text_search(
                &root,
                &snap,
                "关关雎鸠",
                8,
                50,
                &StreamingSearchOptions::default(),
                &cancel,
            )
            .is_none()
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
