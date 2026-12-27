//! Unified in-memory workspace index combining [`papyrus_links::KnowledgeIndex`]
//! (WikiLinks, embeds, backlinks, tags, broken links, orphans, rename rewrites)
//! with [`papyrus_search::SearchIndex`] (incremental full-text search and quick-open).
//!
//! All workspace-relative paths accept either `/` or Windows `\` separators and
//! are normalized to `/`.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use papyrus_links::{
    Backlink, BrokenLink, FolderRenamePlan, KnowledgeIndex, LinkCompletion, LinkResolution,
    LinkRewrite, ResolvedLink, TagSummary, normalize_note_path,
};
use papyrus_search::{FullTextResult, QuickOpenResult, SearchIndex};

/// Combined link graph and full-text search index for an open folder.
#[derive(Default)]
pub struct FolderIndex {
    graph: KnowledgeIndex,
    search: SearchIndex,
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

    /// Insert or update a Markdown note in both the link graph and search index.
    pub fn upsert_markdown(&mut self, rel_path: &str, text: &str) -> Option<String> {
        let key = normalize_note_path(rel_path)?;
        self.graph.upsert(&key, text);
        self.search.upsert(&key, text);
        Some(key)
    }

    /// Insert or update a companion plain-text file (indexed for search only).
    pub fn upsert_plain_text(&mut self, rel_path: &str, text: &str) -> Option<String> {
        let key = normalize_note_path(rel_path)?;
        self.search.upsert_plain_text(&key, text);
        Some(key)
    }

    /// Remove a path from both indexes.
    pub fn remove(&mut self, rel_path: &str) {
        if let Some(key) = normalize_note_path(rel_path) {
            self.graph.remove(&key);
            self.search.remove(&key);
        }
    }

    /// Clear all indexed files.
    pub fn clear(&mut self) {
        self.graph = KnowledgeIndex::new();
        self.search.clear();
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

        let quick = idx.quick_open("指南", 10);
        assert_eq!(quick.len(), 1);
        assert_eq!(quick[0].path, "docs/guide.md");

        // Parent traversal using Windows separators must be rejected.
        assert_eq!(FolderIndex::normalize_rel_path(r"..\outside.md"), None);
    }
}
