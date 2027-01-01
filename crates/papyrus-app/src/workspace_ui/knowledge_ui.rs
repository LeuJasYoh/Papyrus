//! Knowledge management UI: `[[WikiLink]]` completion & jump, Backlinks /
//! Hierarchical Tags / Health (broken links & orphans) sidebar tab, and
//! cross-file Rename/Move modal with diff preview, conflict detection, and
//! atomic rollback.
//!
//! Styled strictly with Papyrus's 5 built-in themes to preserve a quiet,
//! paper-typeset writing atmosphere without IDE chrome or stacked panels.

use super::*;
use gpui::{AnyElement, MouseButton, Pixels, Point};
use papyrus_editor::{CompletionAction, CompletionKey, LinkFollowRequested};
use papyrus_workspace::knowledge::{FolderIndex, TagTreeNode};
use papyrus_workspace::links::{
    Backlink, BrokenLink, BrokenReason, LinkCompletion, LinkResolution, WikiLinkTrigger,
    detect_wikilink_completion, is_mmd_path, link_at_offset,
};
use papyrus_workspace::refactor::{RenamePlanPreview, build_rename_preview, execute_rename_plan};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum KnowledgeSubTab {
    Backlinks,
    Tags,
    Health,
}

#[derive(Clone, Debug)]
pub(crate) enum LinkPickerKind {
    Ambiguous {
        raw_target: String,
        heading: Option<String>,
        candidates: Vec<String>,
    },
    Broken {
        raw_target: String,
        suggested_rel: Option<String>,
    },
}

#[derive(Default)]
pub(crate) struct WikiCompletionState {
    pub open: bool,
    pub trigger: Option<WikiLinkTrigger>,
    pub items: Vec<LinkCompletion>,
    pub selected: usize,
    pub anchor: Option<Point<Pixels>>,
}

pub(crate) struct RenameModalState {
    pub open: bool,
    pub old_rel_path: String,
    pub input: Entity<Editor>,
    pub update_links: bool,
    pub preview: Option<RenamePlanPreview>,
    pub error: Option<String>,
}

impl RenameModalState {
    pub fn new(w: &mut Window, cx: &mut Context<Papyrus>) -> Self {
        let input = cx.new(|cx| {
            let mut e = Editor::new(Document::new(""), cx);
            e.set_preview(false, cx);
            e.single_line = true;
            e
        });
        cx.subscribe_in(&input, w, |this, _, _: &papyrus_editor::Submit, w, cx| {
            this.apply_rename_modal(w, cx);
        })
        .detach();
        cx.observe(&input, |this, _, cx| {
            if this.knowledge.rename.open {
                this.refresh_rename_preview(cx);
            }
        })
        .detach();
        Self {
            open: false,
            old_rel_path: String::new(),
            input,
            update_links: true,
            preview: None,
            error: None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct KnowledgeCacheKey {
    generation: u64,
    revision: u64,
    active_rel: Option<String>,
    sub_tab: KnowledgeSubTab,
    selected_tag: Option<String>,
}

#[derive(Clone)]
struct KnowledgeSidebarCache {
    key: KnowledgeCacheKey,
    backlinks: Vec<Backlink>,
    tag_tree: Vec<TagTreeNode>,
    tag_notes: Vec<String>,
    broken: Vec<BrokenLink>,
    orphans: Vec<String>,
}

pub(crate) struct KnowledgeUiState {
    pub sub_tab: KnowledgeSubTab,
    pub selected_tag: Option<String>,
    pub completion: WikiCompletionState,
    pub link_picker: Option<LinkPickerKind>,
    pub rename: RenameModalState,
    pub pending_heading: Option<(PathBuf, String)>,
    sidebar_cache: std::cell::RefCell<Option<KnowledgeSidebarCache>>,
}

impl KnowledgeUiState {
    pub fn new(w: &mut Window, cx: &mut Context<Papyrus>) -> Self {
        Self {
            sub_tab: KnowledgeSubTab::Backlinks,
            selected_tag: None,
            completion: WikiCompletionState::default(),
            link_picker: None,
            rename: RenameModalState::new(w, cx),
            pending_heading: None,
            sidebar_cache: std::cell::RefCell::new(None),
        }
    }
}

impl Papyrus {
    /// Attach shared editor subscriptions (zoom, context menu, WikiLink
    /// completion & follow, and live completion refresh on edit).
    ///
    /// Returned subscriptions are owned per-tab so moving or closing a tab
    /// cleanly unsubscribes the old window before re-attaching in a new window.
    pub(crate) fn attach_editor_subscriptions(
        editor: &Entity<Editor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::Subscription> {
        vec![
            cx.observe(editor, |this, ed, cx| {
                if this.editor == ed {
                    this.refresh_wikilink_completion(cx);
                }
                cx.notify();
            }),
            cx.subscribe_in(
                editor,
                window,
                |this, ed, event: &papyrus_editor::ZoomChanged, w, cx| {
                    if this.editor == *ed {
                        this.apply_zoom(event.0, w, cx);
                    }
                },
            ),
            cx.subscribe_in(
                editor,
                window,
                |this, ed, event: &papyrus_editor::ContextMenuRequested, _, cx| {
                    if this.editor == *ed {
                        this.open_context_menu(event.0, cx);
                    }
                },
            ),
            cx.subscribe_in(editor, window, |this, ed, event: &CompletionKey, w, cx| {
                if this.editor == *ed {
                    this.handle_wikilink_completion_key(event.0, w, cx);
                }
            }),
            cx.subscribe_in(
                editor,
                window,
                |this, ed, event: &LinkFollowRequested, w, cx| {
                    if this.editor == *ed {
                        this.follow_wikilink_at_offset(event.offset, w, cx);
                    }
                },
            ),
        ]
    }

    pub(crate) fn dismiss_wikilink_completion(&mut self, cx: &mut Context<Self>) {
        if self.knowledge.completion.open {
            self.knowledge.completion.open = false;
            self.knowledge.completion.trigger = None;
            self.knowledge.completion.items.clear();
            self.knowledge.completion.selected = 0;
            self.editor.update(cx, |e, _| e.completion_active = false);
            cx.notify();
        }
    }

    pub(crate) fn refresh_wikilink_completion(&mut self, cx: &mut Context<Self>) {
        if self.workspace.root.is_none()
            || self.quick_open.open
            || self.prefs_panel.open
            || self.knowledge.rename.open
        {
            self.dismiss_wikilink_completion(cx);
            return;
        }
        let (caret, len, read_only, anchor, line_info) = {
            let ed = self.editor.read(cx);
            if ed.read_only || ed.document.is_large() {
                (0, 0, true, None, None)
            } else {
                let caret = ed.caret_offset();
                let len = ed.document.len();
                let window_start = caret.saturating_sub(256);
                let window_end = (caret + 4).min(len);
                let slice = ed
                    .document
                    .read_window(window_start..window_end)
                    .ok()
                    .map(|(actual, s)| (actual.start, s));
                let anchor = ed
                    .caret_window_bounds()
                    .map(|b| gpui::point(b.origin.x, b.bottom() + px(4.)));
                (caret, len, false, anchor, slice)
            }
        };
        let _ = len;
        if read_only {
            self.dismiss_wikilink_completion(cx);
            return;
        }
        let Some((window_start, snippet)) = line_info else {
            self.dismiss_wikilink_completion(cx);
            return;
        };
        let rel_caret = (caret - window_start) as usize;
        let Some(mut trigger) = detect_wikilink_completion(&snippet, rel_caret) else {
            self.dismiss_wikilink_completion(cx);
            return;
        };
        trigger.open_start += window_start as usize;
        trigger.target_start += window_start as usize;
        trigger.replace_end += window_start as usize;

        let items = self
            .workspace
            .index
            .read()
            .map(|g| g.completions(&trigger.query, 8))
            .unwrap_or_default();
        if items.is_empty() {
            self.dismiss_wikilink_completion(cx);
            return;
        }
        self.knowledge.completion.open = true;
        self.knowledge.completion.trigger = Some(trigger);
        self.knowledge.completion.items = items;
        if self.knowledge.completion.selected >= self.knowledge.completion.items.len() {
            self.knowledge.completion.selected = 0;
        }
        self.knowledge.completion.anchor = anchor;
        self.editor.update(cx, |e, _| e.completion_active = true);
    }

    pub(crate) fn handle_wikilink_completion_key(
        &mut self,
        action: CompletionAction,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.knowledge.completion.open || self.knowledge.completion.items.is_empty() {
            self.dismiss_wikilink_completion(cx);
            return;
        }
        match action {
            CompletionAction::Up => {
                let n = self.knowledge.completion.items.len();
                self.knowledge.completion.selected =
                    (self.knowledge.completion.selected + n - 1) % n;
                cx.notify();
            }
            CompletionAction::Down => {
                let n = self.knowledge.completion.items.len();
                self.knowledge.completion.selected = (self.knowledge.completion.selected + 1) % n;
                cx.notify();
            }
            CompletionAction::Dismiss => {
                self.dismiss_wikilink_completion(cx);
            }
            CompletionAction::Accept => {
                let idx = self
                    .knowledge
                    .completion
                    .selected
                    .min(self.knowledge.completion.items.len().saturating_sub(1));
                self.accept_wikilink_completion(idx, w, cx);
            }
        }
    }

    pub(crate) fn accept_wikilink_completion(
        &mut self,
        idx: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(trigger) = self.knowledge.completion.trigger.clone() else {
            self.dismiss_wikilink_completion(cx);
            return;
        };
        let Some(hit) = self.knowledge.completion.items.get(idx).cloned() else {
            self.dismiss_wikilink_completion(cx);
            return;
        };
        self.dismiss_wikilink_completion(cx);
        let replacement = if trigger.has_closing_brackets {
            hit.insert_target.clone()
        } else {
            format!("{}]]", hit.insert_target)
        };
        let start = trigger.target_start as u64;
        let end = trigger.replace_end as u64;
        let next_caret =
            start + replacement.len() as u64 + if trigger.has_closing_brackets { 2 } else { 0 };
        let res = self.editor.update(cx, |e, c| {
            e.replace_range_undoable(start..end, &replacement, next_caret, w, c)
        });
        if res.is_ok() {
            self.sync_active_buffer_to_index(cx);
        }
        cx.notify();
    }

    /// Follow a `[[WikiLink]]` at `offset` in the active editor.
    pub(crate) fn follow_wikilink_at_offset(
        &mut self,
        offset: u64,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_workspace_scope(WorkspaceScanScope::ImplicitKnowledge, w, cx);
        self.sync_active_buffer_to_index(cx);
        let text = {
            let doc = &self.editor.read(cx).document;
            if doc.is_large() {
                self.status = "大文件暂不支持双链跳转".into();
                cx.notify();
                return;
            }
            doc.read(0..doc.len()).unwrap_or_default()
        };
        let current_rel = self
            .file
            .path()
            .and_then(|p| self.workspace_rel_path(p))
            .unwrap_or_default();
        let Some(link) = link_at_offset(&text, offset as usize, is_mmd_path(&current_rel)) else {
            return;
        };
        self.dismiss_wikilink_completion(cx);
        self.follow_wikilink_target(&current_rel, &link.raw_target, link.heading, w, cx);
    }

    pub(crate) fn follow_wikilink_target(
        &mut self,
        source_rel: &str,
        raw_target: &str,
        heading: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let resolution = self
            .workspace
            .index
            .read()
            .map(|g| g.resolve_link(source_rel, raw_target))
            .unwrap_or(LinkResolution::Broken);

        match resolution {
            LinkResolution::Note(target_rel) => {
                self.open_note_rel(&target_rel, heading, w, cx);
            }
            LinkResolution::Ambiguous(candidates) => {
                self.knowledge.link_picker = Some(LinkPickerKind::Ambiguous {
                    raw_target: raw_target.to_owned(),
                    heading,
                    candidates,
                });
                cx.notify();
            }
            LinkResolution::Broken => {
                let suggested_rel = suggest_new_note_rel(source_rel, raw_target);
                self.knowledge.link_picker = Some(LinkPickerKind::Broken {
                    raw_target: raw_target.to_owned(),
                    suggested_rel,
                });
                self.status = format!("未找到双链目标：[[{raw_target}]]");
                cx.notify();
            }
            LinkResolution::Attachment => {
                if let Some(abs) = self.resolve_attachment_path(source_rel, raw_target)
                    && abs.exists()
                {
                    let _ = papyrus_platform::trash::reveal_in_file_manager(&abs);
                    self.status = format!("已在文件管理器中定位附件：{}", abs.display());
                } else {
                    self.status = format!("未找到附件：{raw_target}");
                }
                cx.notify();
            }
        }
    }

    fn resolve_attachment_path(&self, source_rel: &str, raw_target: &str) -> Option<PathBuf> {
        if let Some(rel) =
            papyrus_workspace::links::resolve_relative_note_path(source_rel, raw_target)
            && let Some(abs) = self.workspace_abs_path(&rel)
            && abs.exists()
        {
            return Some(abs);
        }
        let rel = FolderIndex::normalize_rel_path(raw_target)?;
        self.workspace_abs_path(&rel)
    }

    pub(crate) fn open_note_rel(
        &mut self,
        rel_path: &str,
        heading: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(abs) = self.workspace_abs_path(rel_path) else {
            return;
        };
        let canonical = std::fs::canonicalize(&abs).unwrap_or(abs);
        if self.select_path(&canonical, w, cx) {
            if let Some(h) = heading {
                self.jump_to_heading_in_active_editor(&h, w, cx);
            }
            cx.notify();
            return;
        }
        if let Some(h) = heading {
            self.knowledge.pending_heading = Some((canonical.clone(), h));
        }
        self.open_path(canonical, w, cx);
    }

    pub(crate) fn jump_to_heading_in_active_editor(
        &mut self,
        heading_query: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snap = self.editor.read(cx).document.snapshot();
        let cancel = AtomicBool::new(false);
        let Ok(headings) = papyrus_workspace::outline(&snap, &cancel) else {
            return;
        };
        let needle = heading_query.trim().to_lowercase();
        if let Some(found) = headings
            .iter()
            .find(|h| h.title.trim().to_lowercase() == needle)
            .or_else(|| {
                headings
                    .iter()
                    .find(|h| h.title.trim().to_lowercase().contains(&needle))
            })
        {
            let pos = found.pos;
            self.editor.update(cx, |e, c| e.reveal(pos..pos, w, c));
        }
    }

    pub(crate) fn apply_pending_heading(
        &mut self,
        opened_path: &Path,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((pending_path, heading)) = self.knowledge.pending_heading.take() {
            let canon_open =
                std::fs::canonicalize(opened_path).unwrap_or_else(|_| opened_path.to_path_buf());
            let canon_pending = std::fs::canonicalize(&pending_path).unwrap_or(pending_path);
            if canon_open == canon_pending {
                self.jump_to_heading_in_active_editor(&heading, w, cx);
            }
        }
    }

    fn create_and_open_missing_note(
        &mut self,
        rel_path: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(abs) = self.workspace_abs_path(&rel_path) else {
            return;
        };
        if !abs.exists() {
            if let Some(parent) = abs.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let title = abs
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "新笔记".into());
            let initial = format!("# {title}\n\n");
            let write_res = papyrus_platform::atomic_write(
                &abs,
                false,
                |f| f.write_all(initial.as_bytes()),
                || Ok(()),
            );
            if let Err(err) = write_res {
                self.status = format!("创建笔记失败 · {err}");
                cx.notify();
                return;
            }
            if let Ok(mut guard) = self.workspace.index.write() {
                guard.upsert_markdown(&rel_path, &initial);
                self.workspace.stats = guard.stats();
            }
            self.rescan(cx);
        }
        self.knowledge.link_picker = None;
        self.open_path(abs, w, cx);
    }

    // --- Rename / Move with Diff Preview & Rollback ---

    pub(crate) fn open_rename_modal_for_active(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.close_menus(cx);
        self.ensure_workspace_scope(WorkspaceScanScope::ImplicitKnowledge, w, cx);
        self.sync_active_buffer_to_index(cx);
        let Some(path) = self.file.path().map(PathBuf::from) else {
            self.status = "请先保存当前文件后再重命名或移动".into();
            cx.notify();
            return;
        };
        let Some(rel) = self.workspace_rel_path(&path) else {
            self.status = "当前文件不在已打开的工作区内".into();
            cx.notify();
            return;
        };
        self.open_rename_modal_for_rel(rel, w, cx);
    }

    pub(crate) fn open_rename_modal_for_rel(
        &mut self,
        rel_path: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_wikilink_completion(cx);
        self.knowledge.rename.open = true;
        self.knowledge.rename.old_rel_path = rel_path.clone();
        self.knowledge.rename.update_links = true;
        self.knowledge.rename.error = None;
        let theme_id = self.active_theme.clone();
        self.knowledge.rename.input.update(cx, |e, c| {
            e.install_snapshot(theme_id.clone(), self.font_request.faces.clone(), c);
            e.replace_document(Document::new(&rel_path), w, c);
            e.set_preview(false, c);
            e.single_line = true;
            let end = e.document.len();
            e.reveal(end..end, w, c);
        });
        self.knowledge
            .rename
            .input
            .read(cx)
            .focus_handle(cx)
            .focus(w, cx);
        self.refresh_rename_preview(cx);
        cx.notify();
    }

    pub(crate) fn close_rename_modal(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.knowledge.rename.open {
            self.knowledge.rename.open = false;
            self.knowledge.rename.preview = None;
            self.knowledge.rename.error = None;
            self.editor.read(cx).focus_handle(cx).focus(w, cx);
            cx.notify();
        }
    }

    fn collect_dirty_workspace_buffers(&self, cx: &App) -> HashMap<String, String> {
        let mut map = HashMap::new();
        let active_doc = &self.editor.read(cx).document;
        if active_doc.is_dirty()
            && !active_doc.is_large()
            && let Some(path) = self.file.path()
            && let Some(rel) = self.workspace_rel_path(path)
            && let Ok(text) = active_doc.read(0..active_doc.len())
        {
            map.insert(rel, text);
        }
        for tab in &self.tabs {
            let doc = &tab.editor.read(cx).document;
            if doc.is_dirty()
                && !doc.is_large()
                && let Some(path) = tab.file.path()
                && let Some(rel) = self.workspace_rel_path(path)
                && let Ok(text) = doc.read(0..doc.len())
            {
                map.insert(rel, text);
            }
        }
        map
    }

    pub(crate) fn refresh_rename_preview(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.workspace.root.clone() else {
            return;
        };
        self.sync_all_open_tabs_to_index(cx);
        let new_rel = self
            .knowledge
            .rename
            .input
            .read(cx)
            .document
            .prefix(512)
            .unwrap_or_default()
            .trim()
            .to_owned();
        let dirty = self.collect_dirty_workspace_buffers(cx);
        let old_rel = self.knowledge.rename.old_rel_path.clone();
        let update_links = self.knowledge.rename.update_links;
        let preview = self.workspace.index.read().ok().map(|guard| {
            build_rename_preview(&root, &guard, &old_rel, &new_rel, update_links, &dirty)
        });
        self.knowledge.rename.preview = preview;
        self.knowledge.rename.error = None;
        cx.notify();
    }

    pub(crate) fn apply_rename_modal(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.saving.is_empty() {
            self.status = "正在保存，请稍后重试".into();
            cx.notify();
            return;
        }
        let Some(root) = self.workspace.root.clone() else {
            return;
        };
        let Some(plan) = self.knowledge.rename.preview.clone() else {
            return;
        };
        if !plan.can_apply() {
            self.knowledge.rename.error = Some(plan.conflicts.join("；"));
            cx.notify();
            return;
        }
        let current_dirty = self.collect_dirty_workspace_buffers(cx);
        let result = execute_rename_plan(
            &root,
            &plan,
            &current_dirty,
            papyrus_platform::move_exclusive,
            write_reference,
        );
        match result {
            Ok(outcome) => {
                // 1. Repoint any open tab that was moved/renamed.
                let old_abs = self.workspace_abs_path(&outcome.old_rel_path);
                let new_abs = self.workspace_abs_path(&outcome.new_rel_path);
                if let (Some(old_abs), Some(new_abs)) = (old_abs, new_abs) {
                    self.repoint_open_tabs_after_rename(&old_abs, &new_abs, plan.is_dir, w, cx);
                }
                // 2. Apply in-memory link rewrites to open dirty tabs as single-step undoable edits.
                for (target_rel, new_text) in &outcome.updated_memory_tabs {
                    if let Some(abs) = self.workspace_abs_path(target_rel) {
                        self.apply_refactor_text_to_open_tab(&abs, new_text, w, cx);
                    }
                }
                // 3. Reload clean open tabs whose disk files were rewritten.
                for diff in &plan.file_diffs {
                    if !diff.is_dirty_in_memory {
                        let final_rel = if !plan.is_dir && diff.rel_path == plan.old_rel_path {
                            plan.new_rel_path.clone()
                        } else if plan.is_dir
                            && let Some(rest) = diff.rel_path.strip_prefix(&plan.old_rel_path)
                            && rest.starts_with('/')
                        {
                            format!("{}{}", plan.new_rel_path, rest)
                        } else {
                            diff.rel_path.clone()
                        };
                        if let Some(abs) = self.workspace_abs_path(&final_rel)
                            && let Ok(loaded) = papyrus_vfs::load(&abs)
                        {
                            self.refresh_clean_open_tab_after_disk_rewrite(&abs, loaded, w, cx);
                        }
                    }
                }
                self.close_rename_modal(w, cx);
                self.sync_all_open_tabs_to_index(cx);
                self.trigger_workspace_scan(cx);
                self.rescan(cx);
                self.status = format!(
                    "已重命名为 {}（同步更新 {} 处双链引用）",
                    outcome.new_rel_path, outcome.total_rewrites
                );
                cx.notify();
            }
            Err(err) => {
                if matches!(
                    err,
                    papyrus_workspace::refactor::RefactorError::IoPartialRollbackFailed { .. }
                ) {
                    self.trigger_workspace_scan(cx);
                    self.rescan(cx);
                }
                self.refresh_rename_preview(cx);
                self.knowledge.rename.error = Some(err.to_string());
                cx.notify();
            }
        }
    }

    fn repoint_open_tabs_after_rename(
        &mut self,
        old_abs: &Path,
        new_abs: &Path,
        is_dir: bool,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let canon_new = std::fs::canonicalize(new_abs).unwrap_or_else(|_| new_abs.to_path_buf());
        let remap =
            |p: &Path| -> Option<PathBuf> { remap_renamed_path(p, old_abs, &canon_new, is_dir) };
        if let Some(cur) = self.file.path().map(PathBuf::from)
            && let Some(next_path) = remap(&cur)
            && let Ok(loaded) = papyrus_vfs::load(&next_path)
        {
            self.file = loaded.file;
            self.editor.update(cx, |e, c| {
                e.path = Some(next_path.clone());
                c.notify();
            });
            self.workspace.synced_active_sig = None;
        }
        for tab in &mut self.tabs {
            if let Some(cur) = tab.file.path().map(PathBuf::from)
                && let Some(next_path) = remap(&cur)
                && let Ok(loaded) = papyrus_vfs::load(&next_path)
            {
                tab.file = loaded.file;
                tab.editor.update(cx, |e, c| {
                    e.path = Some(next_path.clone());
                    c.notify();
                });
            }
        }
    }

    fn apply_refactor_text_to_open_tab(
        &mut self,
        target_abs: &Path,
        new_text: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let canon = std::fs::canonicalize(target_abs).unwrap_or_else(|_| target_abs.to_path_buf());
        let matches_path = |p: &Path| {
            p == target_abs || std::fs::canonicalize(p).ok().as_deref() == Some(canon.as_path())
        };
        if self.file.path().is_some_and(matches_path) {
            let len = self.editor.read(cx).document.len();
            let raw_caret = self
                .editor
                .read(cx)
                .caret_offset()
                .min(new_text.len() as u64) as usize;
            let caret = new_text.floor_char_boundary(raw_caret) as u64;
            let _ = self.editor.update(cx, |e, c| {
                e.replace_range_undoable(0..len, new_text, caret, w, c)
            });
            self.workspace.synced_active_sig = None;
            return;
        }
        for tab in &self.tabs {
            if tab.file.path().is_some_and(matches_path) {
                let len = tab.editor.read(cx).document.len();
                let raw_caret = tab
                    .editor
                    .read(cx)
                    .caret_offset()
                    .min(new_text.len() as u64) as usize;
                let caret = new_text.floor_char_boundary(raw_caret) as u64;
                let _ = tab.editor.update(cx, |e, c| {
                    e.replace_range_undoable(0..len, new_text, caret, w, c)
                });
                return;
            }
        }
    }

    fn refresh_clean_open_tab_after_disk_rewrite(
        &mut self,
        target_abs: &Path,
        loaded: LoadedDocument,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let canon = std::fs::canonicalize(target_abs).unwrap_or_else(|_| target_abs.to_path_buf());
        let matches_path = |p: &Path| {
            p == target_abs || std::fs::canonicalize(p).ok().as_deref() == Some(canon.as_path())
        };
        let Ok(text) = loaded.document.read(0..loaded.document.len()) else {
            return;
        };
        if self.file.path().is_some_and(matches_path) && !self.editor.read(cx).document.is_dirty() {
            if self
                .editor
                .update(cx, |e, c| e.reload_clean(&text, w, c))
                .is_ok()
            {
                self.file = loaded.file;
                self.workspace.synced_active_sig = None;
            }
            return;
        }
        for tab in &mut self.tabs {
            if tab.file.path().is_some_and(matches_path)
                && !tab.editor.read(cx).document.is_dirty()
                && tab
                    .editor
                    .update(cx, |e, c| e.reload_clean(&text, w, c))
                    .is_ok()
            {
                tab.file = loaded.file;
                return;
            }
        }
    }

    // --- Quiet Paper-Styled Sidebar Knowledge Panel ---

    pub(super) fn knowledge_sidebar_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.active_theme.clone();
        let border = rgb(theme.border_color.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let muted = rgb(theme.text_muted.to_u32_rgb());
        let hover_bg = rgb(theme.active_item_bg.to_u32_rgb());
        let hover_fg = rgb(theme.active_item_fg.to_u32_rgb());
        let accent = rgb(theme.link_color.to_u32_rgb());
        let caution = rgb(theme.alert_caution.to_u32_rgb());

        let sub = self.knowledge.sub_tab;
        let active_rel = self.file.path().and_then(|p| self.workspace_rel_path(p));

        let (backlinks, tag_tree, tag_notes, broken, orphans) = match self.workspace.index.read() {
            Ok(guard) => {
                let key = KnowledgeCacheKey {
                    generation: self.workspace.generation,
                    revision: guard.revision(),
                    active_rel: active_rel.clone(),
                    sub_tab: sub,
                    selected_tag: self.knowledge.selected_tag.clone(),
                };
                if let Some(cached) = self.knowledge.sidebar_cache.borrow().as_ref()
                    && cached.key == key
                {
                    (
                        cached.backlinks.clone(),
                        cached.tag_tree.clone(),
                        cached.tag_notes.clone(),
                        cached.broken.clone(),
                        cached.orphans.clone(),
                    )
                } else {
                    let bl: Vec<Backlink> = active_rel
                        .as_deref()
                        .map(|rel| guard.backlinks(rel))
                        .unwrap_or_default();
                    let tt: Vec<TagTreeNode> = if sub == KnowledgeSubTab::Tags {
                        guard.tag_tree()
                    } else {
                        Vec::new()
                    };
                    let tn: Vec<String> = if sub == KnowledgeSubTab::Tags {
                        self.knowledge
                            .selected_tag
                            .as_deref()
                            .map(|t| guard.notes_with_tag(t))
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    let (br, orp): (Vec<BrokenLink>, Vec<String>) =
                        if sub == KnowledgeSubTab::Health {
                            (guard.broken_links(), guard.orphans())
                        } else {
                            (Vec::new(), Vec::new())
                        };
                    *self.knowledge.sidebar_cache.borrow_mut() = Some(KnowledgeSidebarCache {
                        key,
                        backlinks: bl.clone(),
                        tag_tree: tt.clone(),
                        tag_notes: tn.clone(),
                        broken: br.clone(),
                        orphans: orp.clone(),
                    });
                    (bl, tt, tn, br, orp)
                }
            }
            Err(_) => (vec![], vec![], vec![], vec![], vec![]),
        };

        let seg_btn = |id: &'static str, label: &'static str, target: KnowledgeSubTab| {
            let active = sub == target;
            div()
                .id(id)
                .px_2()
                .py(px(4.))
                .text_xs()
                .cursor_pointer()
                .when(active, |d| {
                    d.text_color(fg)
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .border_b_2()
                        .border_color(fg)
                })
                .when(!active, |d| d.text_color(muted))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.sync_active_buffer_to_index(cx);
                    this.knowledge.sub_tab = target;
                    cx.notify();
                }))
        };

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(border)
                    .child(seg_btn(
                        "kn-sub-backlinks",
                        "反链",
                        KnowledgeSubTab::Backlinks,
                    ))
                    .child(seg_btn("kn-sub-tags", "标签", KnowledgeSubTab::Tags))
                    .child(seg_btn("kn-sub-health", "检查", KnowledgeSubTab::Health))
                    .child(div().flex_1()),
            )
            .when(self.workspace.root.is_none(), |d| {
                d.child(
                    div()
                        .px_3()
                        .py_3()
                        .text_xs()
                        .text_color(muted)
                        .child("打开文件夹后自动建立双链与标签索引"),
                )
            })
            .when(
                self.workspace.root.is_some() && sub == KnowledgeSubTab::Backlinks,
                |d| {
                    let header = match &active_rel {
                        Some(_) => format!("反向链接 · {} 处", backlinks.len()),
                        None => "当前未命名文档尚无工作区路径".into(),
                    };
                    d.child(
                        div()
                            .px_3()
                            .py_2()
                            .text_xs()
                            .text_color(muted)
                            .child(header),
                    )
                    .child(
                        div()
                            .id("kn-backlinks-list")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .when(backlinks.is_empty(), |d| {
                                d.child(
                                    div()
                                        .px_3()
                                        .py_2()
                                        .text_xs()
                                        .text_color(muted)
                                        .child("暂无其他笔记引用当前文档"),
                                )
                            })
                            .children(backlinks.into_iter().enumerate().map(|(i, bl)| {
                                let src = bl.source.clone();
                                let range = bl.start as u64..bl.end as u64;
                                let meta = format!("{} · L{}", bl.source, bl.line);
                                div()
                                    .id(("kn-bl", i))
                                    .px_3()
                                    .py(px(6.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .border_b_1()
                                    .border_color(border)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        if let Some(abs) = this.workspace_abs_path(&src) {
                                            this.open_path_at_range(abs, range.clone(), w, cx);
                                        }
                                    }))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .truncate()
                                            .child(meta),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .truncate()
                                            .child(bl.context),
                                    )
                            })),
                    )
                },
            )
            .when(
                self.workspace.root.is_some() && sub == KnowledgeSubTab::Tags,
                |d| {
                    let selected_tag = self.knowledge.selected_tag.clone();
                    d.child(
                        div()
                            .px_3()
                            .py_2()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .text_color(muted)
                            .child(if let Some(ref tag) = selected_tag {
                                format!("#{tag} · {} 篇", tag_notes.len())
                            } else {
                                format!("全部标签 · {} 项", tag_tree.len())
                            })
                            .when(selected_tag.is_some(), |d| {
                                d.child(
                                    div()
                                        .id("kn-clear-tag")
                                        .cursor_pointer()
                                        .text_color(accent)
                                        .child("清除筛选")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.knowledge.selected_tag = None;
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id("kn-tags-list")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .when(tag_tree.is_empty(), |d| {
                                d.child(
                                    div()
                                        .px_3()
                                        .py_2()
                                        .text_xs()
                                        .text_color(muted)
                                        .child("工作区暂无标签（支持 #标签 与 #层级/子标签）"),
                                )
                            })
                            .children(tag_tree.into_iter().enumerate().map(|(i, node)| {
                                let is_sel =
                                    selected_tag.as_deref() == Some(node.full_tag.as_str());
                                let full_tag = node.full_tag.clone();
                                let indent = 12. + node.depth as f32 * 14.;
                                let label = if node.depth == 0 {
                                    format!("#{}", node.segment)
                                } else {
                                    node.segment.clone()
                                };
                                div()
                                    .id(("kn-tag", i))
                                    .pl(px(indent))
                                    .pr_3()
                                    .py(px(4.))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_xs()
                                    .cursor_pointer()
                                    .when(is_sel, |d| {
                                        d.bg(hover_bg)
                                            .text_color(hover_fg)
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                    })
                                    .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.knowledge.selected_tag.as_deref()
                                            == Some(full_tag.as_str())
                                        {
                                            this.knowledge.selected_tag = None;
                                        } else {
                                            this.knowledge.selected_tag = Some(full_tag.clone());
                                        }
                                        cx.notify();
                                    }))
                                    .child(div().truncate().child(label))
                                    .child(
                                        div().text_color(muted).child(node.total_count.to_string()),
                                    )
                            }))
                            .when(!tag_notes.is_empty(), |d| {
                                d.child(
                                    div()
                                        .mt_2()
                                        .px_3()
                                        .py_1()
                                        .border_t_1()
                                        .border_color(border)
                                        .text_xs()
                                        .text_color(muted)
                                        .child("匹配文档"),
                                )
                                .children(
                                    tag_notes.into_iter().enumerate().map(|(i, rel)| {
                                        let target = rel.clone();
                                        div()
                                            .id(("kn-tag-note", i))
                                            .px_3()
                                            .py(px(5.))
                                            .text_xs()
                                            .truncate()
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                            .on_click(cx.listener(move |this, _, w, cx| {
                                                this.open_note_rel(&target, None, w, cx);
                                            }))
                                            .child(rel)
                                    }),
                                )
                            }),
                    )
                },
            )
            .when(
                self.workspace.root.is_some() && sub == KnowledgeSubTab::Health,
                |d| {
                    let summary = format!("断链 {} · 孤立文档 {}", broken.len(), orphans.len());
                    d.child(
                        div()
                            .px_3()
                            .py_2()
                            .text_xs()
                            .text_color(muted)
                            .child(summary),
                    )
                    .child(
                        div()
                            .id("kn-health-list")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(
                                div()
                                    .px_3()
                                    .py_1()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(muted)
                                    .child("断链与歧义引用"),
                            )
                            .when(broken.is_empty(), |d| {
                                d.child(
                                    div()
                                        .px_3()
                                        .py_2()
                                        .text_xs()
                                        .text_color(muted)
                                        .child("未发现断链或歧义链接"),
                                )
                            })
                            .children(broken.into_iter().enumerate().map(|(i, item)| {
                                let src = item.source.clone();
                                let range = item.start as u64..item.end as u64;
                                let reason = match item.reason {
                                    BrokenReason::Broken => "目标不存在".to_string(),
                                    BrokenReason::Ambiguous => {
                                        format!("同名歧义（{} 候选）", item.candidates.len())
                                    }
                                };
                                div()
                                    .id(("kn-broken", i))
                                    .px_3()
                                    .py(px(5.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .border_b_1()
                                    .border_color(border)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        if let Some(abs) = this.workspace_abs_path(&src) {
                                            this.open_path_at_range(abs, range.clone(), w, cx);
                                        }
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_1()
                                            .text_xs()
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_color(caution)
                                                    .child(format!("[[{}]]", item.target)),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_color(muted)
                                                    .child(reason),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .truncate()
                                            .child(format!("{} · L{}", item.source, item.line)),
                                    )
                            }))
                            .child(
                                div()
                                    .mt_2()
                                    .px_3()
                                    .py_1()
                                    .border_t_1()
                                    .border_color(border)
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(muted)
                                    .child("孤立文档"),
                            )
                            .when(orphans.is_empty(), |d| {
                                d.child(
                                    div()
                                        .px_3()
                                        .py_2()
                                        .text_xs()
                                        .text_color(muted)
                                        .child("全部文档均已建立引用关联"),
                                )
                            })
                            .children(orphans.into_iter().enumerate().map(|(i, rel)| {
                                let target = rel.clone();
                                div()
                                    .id(("kn-orphan", i))
                                    .px_3()
                                    .py(px(4.))
                                    .text_xs()
                                    .truncate()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        this.open_note_rel(&target, None, w, cx);
                                    }))
                                    .child(rel)
                            })),
                    )
                },
            )
            .into_any_element()
    }

    // --- Floating Overlays (Completion, Link Picker, Rename Modal) ---

    pub(crate) fn wikilink_completion_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.knowledge.completion.open || self.knowledge.completion.items.is_empty() {
            return None;
        }
        let theme = self.active_theme.clone();
        let bg = rgb(theme.popover_bg.to_u32_rgb());
        let border = rgb(theme.border_color.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let muted = rgb(theme.text_muted.to_u32_rgb());
        let hover_bg = rgb(theme.active_item_bg.to_u32_rgb());
        let hover_fg = rgb(theme.active_item_fg.to_u32_rgb());

        let vp = window.viewport_size();
        let pop_w = 340.0f32;
        let pop_h = (self.knowledge.completion.items.len() as f32 * 40. + 8.).min(280.);
        let raw = self
            .knowledge
            .completion
            .anchor
            .unwrap_or_else(|| gpui::point(px(120.), px(120.)));
        let left = f32::from(raw.x).clamp(16., (f32::from(vp.width) - pop_w - 16.).max(16.));
        let mut top = f32::from(raw.y);
        if top + pop_h > f32::from(vp.height) - 36. {
            top = (top - pop_h - 28.).max(36.);
        }

        let selected = self.knowledge.completion.selected;
        let items = self.knowledge.completion.items.clone();
        Some(
            div()
                .id("wikilink-completion")
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(pop_w))
                .max_h(px(280.))
                .py_1()
                .flex()
                .flex_col()
                .rounded_md()
                .bg(bg)
                .text_color(fg)
                .border_1()
                .border_color(border)
                .shadow_md()
                .children(items.into_iter().enumerate().map(|(i, item)| {
                    let is_sel = i == selected;
                    let sub = match item.matched_alias {
                        Some(alias) => format!("{} · 别名：{alias}", item.path),
                        None => item.path,
                    };
                    div()
                        .id(("wl-comp", i))
                        .px_3()
                        .py(px(5.))
                        .flex()
                        .flex_col()
                        .cursor_pointer()
                        .when(is_sel, |d| d.bg(hover_bg).text_color(hover_fg))
                        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .truncate()
                                .child(item.title),
                        )
                        .child(div().text_xs().text_color(muted).truncate().child(sub))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, w, cx| {
                                cx.stop_propagation();
                                this.accept_wikilink_completion(i, w, cx);
                            }),
                        )
                }))
                .into_any_element(),
        )
    }

    pub(crate) fn link_picker_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let picker = self.knowledge.link_picker.clone()?;
        let theme = self.active_theme.clone();
        let bg = rgb(theme.popover_bg.to_u32_rgb());
        let border = rgb(theme.border_color.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let muted = rgb(theme.text_muted.to_u32_rgb());
        let hover_bg = rgb(theme.active_item_bg.to_u32_rgb());
        let hover_fg = rgb(theme.active_item_fg.to_u32_rgb());

        let body: AnyElement = match picker {
            LinkPickerKind::Ambiguous {
                raw_target,
                heading,
                candidates,
            } => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(format!("同名链接选择：[[{raw_target}]]")),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child("存在多个同名文档，请选择目标："),
                )
                .children(candidates.into_iter().enumerate().map(|(i, rel)| {
                    let h = heading.clone();
                    let target = rel.clone();
                    div()
                        .id(("lp-cand", i))
                        .px_2()
                        .py(px(6.))
                        .rounded_sm()
                        .text_xs()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                        .child(rel)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, w, cx| {
                                cx.stop_propagation();
                                this.knowledge.link_picker = None;
                                this.open_note_rel(&target, h.clone(), w, cx);
                            }),
                        )
                }))
                .into_any_element(),
            LinkPickerKind::Broken {
                raw_target,
                suggested_rel,
            } => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(format!("未找到双链目标：[[{raw_target}]]")),
                )
                .when_some(suggested_rel, |d, rel| {
                    let create_rel = rel.clone();
                    d.child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(format!("是否在工作区创建 {rel}？")),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .mt_1()
                            .child(
                                themed_button("lp-cancel", "取消", hover_bg, hover_fg).on_click(
                                    cx.listener(|this, _, w, cx| {
                                        this.knowledge.link_picker = None;
                                        this.editor.read(cx).focus_handle(cx).focus(w, cx);
                                        cx.notify();
                                    }),
                                ),
                            )
                            .child(
                                div()
                                    .id("lp-create")
                                    .px_3()
                                    .py(px(4.))
                                    .rounded_sm()
                                    .bg(hover_bg)
                                    .text_color(hover_fg)
                                    .text_xs()
                                    .cursor_pointer()
                                    .child("创建并打开")
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        this.create_and_open_missing_note(
                                            create_rel.clone(),
                                            w,
                                            cx,
                                        );
                                    })),
                            ),
                    )
                })
                .into_any_element(),
        };

        Some(
            div()
                .id("link-picker-backdrop")
                .key_context("QuickOpen")
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .pt(px(84.))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, w, cx| {
                        this.knowledge.link_picker = None;
                        this.editor.read(cx).focus_handle(cx).focus(w, cx);
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("link-picker-card")
                        .w(px(420.))
                        .p_4()
                        .rounded_md()
                        .bg(bg)
                        .text_color(fg)
                        .border_1()
                        .border_color(border)
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(body),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn rename_modal_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.knowledge.rename.open {
            return None;
        }
        let theme = self.active_theme.clone();
        let bg = rgb(theme.popover_bg.to_u32_rgb());
        let surface = rgb(theme.surface_bg.to_u32_rgb());
        let page_bg = rgb(theme.page_bg.to_u32_rgb());
        let border = rgb(theme.border_color.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let muted = rgb(theme.text_muted.to_u32_rgb());
        let hover_bg = rgb(theme.active_item_bg.to_u32_rgb());
        let hover_fg = rgb(theme.active_item_fg.to_u32_rgb());
        let accent = rgb(theme.link_color.to_u32_rgb());
        let caution = rgb(theme.alert_caution.to_u32_rgb());

        let preview = self.knowledge.rename.preview.clone();
        let can_apply = preview.as_ref().is_some_and(RenamePlanPreview::can_apply);
        let error_text = self.knowledge.rename.error.clone().or_else(|| {
            preview
                .as_ref()
                .filter(|p| !p.conflicts.is_empty())
                .map(|p| p.conflicts.join("；"))
        });

        Some(
            div()
                .id("rename-modal-backdrop")
                .key_context("QuickOpen")
                .absolute()
                .inset_0()
                .bg(gpui::rgba(0x00000033))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, w, cx| this.close_rename_modal(w, cx)),
                )
                .child(
                    div()
                        .id("rename-modal-card")
                        .w(px(540.))
                        .max_h(px(520.))
                        .flex()
                        .flex_col()
                        .rounded_md()
                        .bg(bg)
                        .text_color(fg)
                        .border_1()
                        .border_color(border)
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .px_4()
                                .py_3()
                                .border_b_1()
                                .border_color(border)
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .child("重命名 / 移动文件"),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .truncate()
                                        .child(self.knowledge.rename.old_rel_path.clone()),
                                ),
                        )
                        .child(
                            div()
                                .px_4()
                                .py_3()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .border_b_1()
                                .border_color(border)
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .child("新相对路径（支持中文文件名与子目录，如 归档/笔记.md）"),
                                )
                                .child(
                                    div()
                                        .h(px(30.))
                                        .bg(page_bg)
                                        .border_1()
                                        .border_color(border)
                                        .rounded_sm()
                                        .child(self.knowledge.rename.input.clone()),
                                )
                                .child(
                                    div()
                                        .id("rename-toggle-links")
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .text_xs()
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.knowledge.rename.update_links =
                                                !this.knowledge.rename.update_links;
                                            this.refresh_rename_preview(cx);
                                        }))
                                        .child(if self.knowledge.rename.update_links {
                                            "☑"
                                        } else {
                                            "☐"
                                        })
                                        .child("同步更新工作区中的双链引用（含冲突检测与失败自动回滚）"),
                                )
                                .when_some(error_text, |d, err| {
                                    d.child(div().text_xs().text_color(caution).child(err))
                                }),
                        )
                        .child(
                            div()
                                .id("rename-diff-preview")
                                .flex_1()
                                .min_h(px(120.))
                                .max_h(px(260.))
                                .overflow_y_scroll()
                                .px_4()
                                .py_2()
                                .bg(surface)
                                .when_some(preview, |d, p| {
                                    let summary = if p.file_diffs.is_empty() {
                                        "无受影响的双链引用，仅移动或重命名目标文件".to_string()
                                    } else {
                                        format!(
                                            "差异预览：将更新 {} 篇文档中的 {} 处引用",
                                            p.file_diffs.len(),
                                            p.total_rewrites
                                        )
                                    };
                                    d.child(
                                        div()
                                            .pb_2()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(summary),
                                    )
                                    .children(
                                        p.file_diffs.into_iter().enumerate().map(|(fi, fd)| {
                                            let header = if fd.is_dirty_in_memory {
                                                format!("{}（未保存 · 仅更新内存）", fd.rel_path)
                                            } else {
                                                fd.rel_path
                                            };
                                            div()
                                                .id(("rn-file", fi))
                                                .mb_2()
                                                .flex()
                                                .flex_col()
                                                .gap(px(2.))
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_weight(gpui::FontWeight::MEDIUM)
                                                        .child(header),
                                                )
                                                .children(fd.edits.into_iter().map(|rw| {
                                                    div()
                                                        .pl_2()
                                                        .flex()
                                                        .items_center()
                                                        .gap_1()
                                                        .text_xs()
                                                        .child(
                                                            div()
                                                                .text_color(muted)
                                                                .child(format!("L{}", rw.line)),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_color(muted)
                                                                .line_through()
                                                                .child(rw.before),
                                                        )
                                                        .child(div().text_color(muted).child("→"))
                                                        .child(
                                                            div().text_color(accent).child(rw.after),
                                                        )
                                                }))
                                        }),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .px_4()
                                .py_3()
                                .border_t_1()
                                .border_color(border)
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    themed_button("rename-cancel", "取消", hover_bg, hover_fg)
                                        .on_click(cx.listener(|this, _, w, cx| {
                                            this.close_rename_modal(w, cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .id("rename-apply")
                                        .px_3()
                                        .py(px(4.))
                                        .rounded_sm()
                                        .text_xs()
                                        .when(can_apply, |d| {
                                            d.bg(hover_bg)
                                                .text_color(hover_fg)
                                                .cursor_pointer()
                                                .on_click(cx.listener(|this, _, w, cx| {
                                                    this.apply_rename_modal(w, cx);
                                                }))
                                        })
                                        .when(!can_apply, |d| d.text_color(muted))
                                        .child("确认应用"),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}

fn suggest_new_note_rel(source_rel: &str, raw_target: &str) -> Option<String> {
    let trimmed = raw_target.trim();
    if trimmed.is_empty() {
        return None;
    }
    let resolved = if papyrus_workspace::links::is_explicit_relative_target(trimmed) {
        papyrus_workspace::links::resolve_relative_note_path(source_rel, trimmed)?
    } else {
        FolderIndex::normalize_rel_path(trimmed)?
    };
    if Path::new(&resolved).extension().is_some() {
        Some(resolved)
    } else {
        Some(format!("{resolved}.md"))
    }
}

fn normalize_compare_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let trimmed = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let unified = trimmed.replace('\\', "/");
    let unified = unified.trim_end_matches('/');
    #[cfg(windows)]
    {
        unified.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        unified.to_owned()
    }
}

fn remap_renamed_path(
    open_path: &Path,
    old_abs: &Path,
    new_abs: &Path,
    is_dir: bool,
) -> Option<PathBuf> {
    let norm_open = normalize_compare_path(open_path);
    let norm_old = normalize_compare_path(old_abs);
    if !is_dir {
        (norm_open == norm_old).then(|| new_abs.to_path_buf())
    } else {
        let prefix = format!("{norm_old}/");
        if !norm_open.starts_with(&prefix) {
            return None;
        }
        let open_raw = open_path.to_string_lossy();
        let open_clean = open_raw
            .strip_prefix(r"\\?\")
            .unwrap_or(&open_raw)
            .replace('\\', "/");
        let rel = open_clean.get(prefix.len()..)?;
        let mut out = new_abs.to_path_buf();
        for seg in rel.split('/').filter(|s| !s.is_empty()) {
            out.push(seg);
        }
        Some(out)
    }
}

// The same check protects both publication and compensation. On rollback
// the expected bytes are exactly the version this operation published.
fn write_reference(path: &Path, expected: &[u8], replacement: &[u8]) -> std::io::Result<()> {
    use std::io::{self, Read};
    papyrus_platform::atomic_write(
        path,
        true,
        |f| f.write_all(replacement),
        || {
            let mut file = papyrus_platform::open_stable(path)?;
            let stamp = papyrus_platform::file_stamp(&file)?;
            if stamp.links != 1 || stamp.readonly || stamp.len != expected.len() as u64 {
                return Err(io::Error::other("文件已变化、只读或存在硬链接"));
            }
            let mut buffer = [0u8; 16384];
            for chunk in expected.chunks(buffer.len()) {
                file.read_exact(&mut buffer[..chunk.len()])?;
                if &buffer[..chunk.len()] != chunk {
                    return Err(io::Error::other("文件已被外部修改"));
                }
            }
            if papyrus_platform::file_stamp(&papyrus_platform::open_regular(path)?)? != stamp {
                return Err(io::Error::other("文件在校验期间发生变化"));
            }
            Ok(())
        },
    )
}

#[cfg(test)]
mod refactor_io_tests {
    use super::*;
    #[test]
    fn protect_external_edits_during_rewrite_and_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("引用.md");
        let old = dir.path().join("旧.md");
        std::fs::write(&path, b"[[a]]").unwrap();
        write_reference(&path, b"[[a]]", b"[[b]]").unwrap();
        std::fs::write(&path, b"[[x]]").unwrap();
        assert!(write_reference(&path, b"[[b]]", b"[[a]]").is_err());
        assert!(write_reference(&path, b"[[a]]", b"[[b]]").is_err());
        std::fs::write(&old, b"external").unwrap();
        assert!(papyrus_platform::move_exclusive(&path, &old).is_err());
        assert_eq!(std::fs::read(old).unwrap(), b"external");
        assert_eq!(std::fs::read(path).unwrap(), b"[[x]]");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn remap_renamed_path_handles_windows_verbatim_prefix_and_moved_dir() {
        let open_file = Path::new(r"\\?\D:\Notes\sub\旧名.md");
        let old_abs = Path::new(r"D:\Notes\sub/旧名.md");
        let new_abs = Path::new(r"\\?\D:\Notes\sub\新名.md");
        assert_eq!(
            remap_renamed_path(open_file, old_abs, new_abs, false),
            Some(PathBuf::from(r"\\?\D:\Notes\sub\新名.md"))
        );

        let old_dir = Path::new(r"D:\Notes\sub");
        let new_dir = Path::new(r"\\?\D:\Notes\archive");
        let remapped = remap_renamed_path(open_file, old_dir, new_dir, true).unwrap();
        assert_eq!(
            remapped,
            PathBuf::from(r"\\?\D:\Notes\archive").join("旧名.md")
        );
    }
}
