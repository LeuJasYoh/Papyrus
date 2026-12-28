//! Unified in-memory workspace index combining [`papyrus_links::KnowledgeIndex`]
//! (WikiLinks, embeds, backlinks, tags, broken links, orphans, rename rewrites)
//! with [`papyrus_search::SearchIndex`] (incremental full-text search and quick-open).
//!
//! All workspace-relative paths accept either `/` or Windows `\` separators and
//! are normalized to `/`. Supports incremental disk sync alongside live unsaved
//! document overlays so stale disk scans never overwrite newer in-memory edits.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use papyrus_links::{
    Backlink, BrokenLink, FolderRenamePlan, KnowledgeIndex, LinkCompletion, LinkResolution,
    LinkRewrite, ResolvedLink, TagSummary, normalize_note_path,
};
use papyrus_search::{FullTextResult, QuickOpenResult, SearchIndex};

use crate::scanner::{FileFingerprint, ScanDelta, ScannedContent};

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
}

/// Combined link graph and full-text search index for an open folder.
#[derive(Default)]
pub struct FolderIndex {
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
    /// - When `is_dirty` is `true`, pins the path in `dirty_overlays` so
    ///   subsequent background disk rescans never clobber unsaved edits.
    /// - When `is_dirty` is `false` (e.g. just saved), clears the dirty pin
    ///   while keeping the fresh text immediately searchable.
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
        if is_markdown {
            self.graph.upsert(&key, text);
            self.search.upsert(&key, text);
        } else {
            self.graph.remove(&key);
            self.search.upsert_plain_text(&key, text);
        }
        if is_dirty {
            self.dirty_overlays.insert(key.clone(), revision);
        } else {
            self.dirty_overlays.remove(&key);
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

    /// Apply an incremental disk scan delta while protecting all live dirty
    /// overlays from being overwritten by stale disk contents.
    pub fn apply_disk_delta(&mut self, delta: ScanDelta) {
        if delta.is_final {
            self.skipped_files = delta.skipped_files;
            self.error_files = delta.error_files;
        } else {
            self.skipped_files = self.skipped_files.saturating_add(delta.skipped_files);
            self.error_files = self.error_files.saturating_add(delta.error_files);
        }
        let mut changed = false;
        for file in delta.upserted {
            self.fingerprints
                .insert(file.rel_path.clone(), file.fingerprint);
            if self.dirty_overlays.contains_key(&file.rel_path) {
                continue;
            }
            changed = true;
            match file.content {
                ScannedContent::Markdown(text) => {
                    self.graph.upsert(&file.rel_path, &text);
                    self.search.upsert(&file.rel_path, &text);
                }
                ScannedContent::PlainText(text) => {
                    self.graph.remove(&file.rel_path);
                    self.search.upsert_plain_text(&file.rel_path, &text);
                }
                ScannedContent::PathOnly => {
                    self.graph.remove(&file.rel_path);
                    self.search.upsert_path_only(&file.rel_path);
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

    pub fn full_text_search(
        &self,
        query: &str,
        max_matches_per_note: usize,
        max_notes: usize,
        cancelled: &AtomicBool,
    ) -> Option<Vec<FullTextResult>> {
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
}
