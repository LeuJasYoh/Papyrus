//! Unified application-layer controller for [`papyrus_workspace::knowledge::FolderIndex`].
//!
//! Owns the workspace index lifecycle (folder open/switch, batched background
//! incremental scanning, OS directory watch reconciliation, live unsaved buffer
//! synchronization, and cancellable `Ctrl+Shift+F` full-text search).

use super::*;
use papyrus_platform::directory_watch::DirectoryWatch;
use papyrus_workspace::index::{FullTextResult, TextMatch};
use papyrus_workspace::knowledge::{FolderIndex, WorkspaceIndexStats};
use papyrus_workspace::scanner::{
    WorkspaceScanOptions, classify_extension, scan_incremental_batched,
};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::{Duration, Instant};

const SCAN_BATCH_SIZE: usize = 250;
const FULL_TEXT_MAX_MATCHES_PER_NOTE: usize = 8;
const FULL_TEXT_MAX_NOTES: usize = 120;

pub(crate) struct WorkspaceIndexState {
    pub index: Arc<RwLock<FolderIndex>>,
    pub root: Option<PathBuf>,
    pub generation: u64,
    pub scanning: bool,
    pub scan_cancel: Option<Arc<AtomicBool>>,
    pub scan_queued: bool,
    pub discovered: usize,
    pub stats: WorkspaceIndexStats,
    pub watch: Option<DirectoryWatch>,
    pub last_scan: Option<Instant>,
    pub live_revision: u64,
    pub synced_active_sig: Option<(Option<PathBuf>, u64, u64)>,

    // Ctrl+Shift+F workspace full-text search
    pub search_input: Entity<Editor>,
    pub search_results: Vec<FullTextResult>,
    pub search_running: bool,
    pub search_gen: u64,
    pub search_cancel: Option<Arc<AtomicBool>>,
    pub search_message: String,
    pub last_query: String,
}

impl WorkspaceIndexState {
    pub fn new(w: &mut Window, cx: &mut Context<Papyrus>) -> Self {
        let search_input = cx.new(|cx| {
            let mut e = Editor::new(Document::new(""), cx);
            e.set_preview(false, cx);
            e.single_line = true;
            e
        });
        cx.subscribe_in(
            &search_input,
            w,
            |this, _, _: &papyrus_editor::Submit, w, cx| {
                this.run_workspace_search(w, cx);
            },
        )
        .detach();
        cx.observe(&search_input, |this, _, cx| {
            if this.sidebar.visible && this.sidebar.tab == SidebarTab::Search {
                this.schedule_workspace_search(cx);
            }
        })
        .detach();
        Self {
            index: Arc::new(RwLock::new(FolderIndex::new())),
            root: None,
            generation: 0,
            scanning: false,
            scan_cancel: None,
            scan_queued: false,
            discovered: 0,
            stats: WorkspaceIndexStats::default(),
            watch: None,
            last_scan: None,
            live_revision: 0,
            synced_active_sig: None,
            search_input,
            search_results: Vec::new(),
            search_running: false,
            search_gen: 0,
            search_cancel: None,
            search_message: String::new(),
            last_query: String::new(),
        }
    }

    pub fn cancel_scan(&mut self) {
        self.scan_queued = false;
        self.scanning = false;
        if let Some(token) = self.scan_cancel.take() {
            token.store(true, Ordering::Release);
        }
    }

    pub fn cancel_search(&mut self) {
        self.search_running = false;
        if let Some(token) = self.search_cancel.take() {
            token.store(true, Ordering::Release);
        }
    }

    fn watch_due(&mut self) -> bool {
        if self.scanning || self.root.is_none() {
            return false;
        }
        let Some(watch) = self.watch.as_mut() else {
            return self
                .last_scan
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(5));
        };
        match watch.changed() {
            Ok(true) => true,
            Ok(false) => self
                .last_scan
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(30)),
            Err(_) => {
                self.watch = None;
                true
            }
        }
    }
}

impl Drop for WorkspaceIndexState {
    fn drop(&mut self) {
        self.cancel_scan();
        self.cancel_search();
    }
}

impl Papyrus {
    /// Resolve a full disk path to its canonical workspace-relative `/` key.
    pub(crate) fn workspace_rel_path(&self, full_path: &Path) -> Option<String> {
        let root = self.workspace.root.as_deref()?;
        FolderIndex::normalize_under_root(root, full_path).or_else(|| {
            let canon_root = std::fs::canonicalize(root).ok()?;
            let canon_full = std::fs::canonicalize(full_path).ok()?;
            FolderIndex::normalize_under_root(&canon_root, &canon_full)
        })
    }

    /// Resolve a workspace-relative `/` key back to a full path on disk.
    pub(crate) fn workspace_abs_path(&self, rel_path: &str) -> Option<PathBuf> {
        let root = self.workspace.root.as_deref()?;
        let normalized = FolderIndex::normalize_rel_path(rel_path)?;
        let mut full = root.to_path_buf();
        for seg in normalized.split('/') {
            full.push(seg);
        }
        Some(full)
    }

    /// Set or switch the active workspace root, resetting `FolderIndex` cleanly
    /// and launching a batched background incremental scan.
    pub(crate) fn set_workspace_root(
        &mut self,
        folder: PathBuf,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let canonical = std::fs::canonicalize(&folder).unwrap_or(folder);
        if self.workspace.root.as_ref() == Some(&canonical) {
            if self.workspace.last_scan.is_none() && !self.workspace.scanning {
                self.trigger_workspace_scan(cx);
            }
            return;
        }
        self.workspace.cancel_scan();
        self.workspace.cancel_search();
        self.workspace.generation = self.workspace.generation.wrapping_add(1);
        self.workspace.root = Some(canonical.clone());
        self.session_state
            .borrow_mut()
            .record_folder(canonical.clone(), self.record_history.get());
        self.persist_history();
        self.workspace.watch = None;
        self.workspace.last_scan = None;
        self.workspace.discovered = 0;
        self.workspace.synced_active_sig = None;
        self.workspace.search_results.clear();
        self.workspace.search_message.clear();
        if let Ok(mut guard) = self.workspace.index.write() {
            guard.clear();
            self.workspace.stats = guard.stats();
        }
        self.sync_all_open_tabs_to_index(cx);
        self.trigger_workspace_scan(cx);
        self.start_watcher(w, cx);
    }

    /// Ensure all currently open tabs (including unsaved dirty edits) are
    /// reflected in `FolderIndex` immediately.
    pub(crate) fn sync_all_open_tabs_to_index(&mut self, cx: &App) {
        let active_path = self.file.path().map(PathBuf::from);
        let active_editor = self.editor.clone();
        self.sync_editor_to_index(active_path.as_deref(), &active_editor, cx);
        let bg_tabs: Vec<(Option<PathBuf>, Entity<Editor>)> = self
            .tabs
            .iter()
            .map(|t| (t.file.path().map(PathBuf::from), t.editor.clone()))
            .collect();
        for (path, editor) in bg_tabs {
            self.sync_editor_to_index(path.as_deref(), &editor, cx);
        }
    }

    pub(crate) fn sync_editor_to_index(
        &mut self,
        path: Option<&Path>,
        editor: &Entity<Editor>,
        cx: &App,
    ) {
        let Some(path) = path else {
            return;
        };
        let Some(rel_path) = self.workspace_rel_path(path) else {
            return;
        };
        let is_markdown = classify_extension(path).unwrap_or(true);
        let ed = editor.read(cx);
        let doc = &ed.document;
        if doc.len() > WorkspaceScanOptions::default().max_file_bytes as u64 {
            return;
        }
        let Ok(text) = doc.read(0..doc.len()) else {
            return;
        };
        let is_dirty = doc.is_dirty();
        self.workspace.live_revision = self.workspace.live_revision.wrapping_add(1);
        let rev = self.workspace.live_revision;
        if let Ok(mut guard) = self.workspace.index.write() {
            guard.upsert_live_buffer(&rel_path, &text, is_markdown, is_dirty, rev);
            self.workspace.stats = guard.stats();
        }
    }

    /// Cheap signature-checked sync of the active editor into `FolderIndex`.
    /// Called on watcher ticks and before running searches or knowledge queries.
    pub(crate) fn sync_active_buffer_to_index(&mut self, cx: &App) -> bool {
        let path = self.file.path().map(PathBuf::from);
        let (ver, cid) = {
            let doc = &self.editor.read(cx).document;
            (doc.version(), doc.content_id())
        };
        let sig = (path.clone(), ver, cid);
        if self.workspace.synced_active_sig.as_ref() == Some(&sig) {
            return false;
        }
        self.workspace.synced_active_sig = Some(sig);
        let editor = self.editor.clone();
        self.sync_editor_to_index(path.as_deref(), &editor, cx);
        true
    }

    /// Release an unsaved overlay when a dirty tab is closed without saving,
    /// restoring the on-disk copy (or removing it if deleted on disk).
    pub(crate) fn release_closed_tab_overlay(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(rel_path) = self.workspace_rel_path(&path) else {
            return;
        };
        let index = Arc::clone(&self.workspace.index);
        let generation = self.workspace.generation;
        let is_md = classify_extension(&path).unwrap_or(true);
        let task = cx.background_executor().spawn(async move {
            let max_bytes = WorkspaceScanOptions::default().max_file_bytes;
            let disk = std::fs::metadata(&path)
                .ok()
                .filter(|m| m.is_file() && m.len() <= max_bytes as u64)
                .and_then(|_| std::fs::read_to_string(&path).ok());
            if let Ok(mut guard) = index.write() {
                let fallback = disk.as_deref().map(|t| (t, is_md));
                guard.release_live_buffer(&rel_path, fallback);
                Some(guard.stats())
            } else {
                None
            }
        });
        cx.spawn(async move |view, cx| {
            let stats = task.await;
            let _ = view.update(cx, |this, cx| {
                if this.workspace.generation == generation
                    && let Some(stats) = stats
                {
                    this.workspace.stats = stats;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Start or queue an incremental background filesystem scan of the workspace.
    pub(crate) fn trigger_workspace_scan(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.workspace.root.clone() else {
            return;
        };
        if self.workspace.scanning {
            self.workspace.scan_queued = true;
            return;
        }
        self.workspace.scanning = true;
        let generation = self.workspace.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        self.workspace.scan_cancel = Some(cancel.clone());
        let index = Arc::clone(&self.workspace.index);
        let worker_cancel = cancel.clone();

        let worker = cx.background_executor().spawn(async move {
            let known = index
                .read()
                .map(|g| g.fingerprints_snapshot())
                .unwrap_or_default();
            // Arm the directory watch BEFORE walking the filesystem so any
            // changes occurring mid-scan trigger a follow-up incremental pass.
            let watch = DirectoryWatch::open(&root).ok();
            let opts = WorkspaceScanOptions::default();
            let mut total_discovered = 0usize;
            let res = scan_incremental_batched(
                &root,
                &known,
                &opts,
                SCAN_BATCH_SIZE,
                &worker_cancel,
                |batch| {
                    total_discovered = batch.total_discovered;
                    if let Ok(mut guard) = index.write() {
                        guard.apply_disk_delta(batch);
                    }
                },
            );
            let stats = index.read().map(|g| g.stats()).unwrap_or_default();
            (res.is_ok(), watch, total_discovered, stats)
        });

        cx.spawn(async move |view, cx| {
            let (ok, watch, discovered, stats) = worker.await;
            let _ = view.update(cx, |this, cx| {
                if this.workspace.generation != generation {
                    return;
                }
                this.workspace.scanning = false;
                this.workspace.scan_cancel = None;
                if ok {
                    this.workspace.watch = watch;
                    this.workspace.last_scan = Some(Instant::now());
                    this.workspace.discovered = discovered;
                    this.workspace.stats = stats;
                }
                if std::mem::take(&mut this.workspace.scan_queued) {
                    this.trigger_workspace_scan(cx);
                    return;
                }
                if this.quick_open.open {
                    this.refresh_quick_open(cx);
                }
                if this.sidebar.visible
                    && this.sidebar.tab == SidebarTab::Search
                    && !this.workspace.last_query.is_empty()
                {
                    this.schedule_workspace_search(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Called periodically by the workspace watcher heartbeat.
    pub(crate) fn poll_workspace_index(&mut self, cx: &mut Context<Self>) {
        self.sync_active_buffer_to_index(cx);
        if self.workspace.watch_due() {
            self.trigger_workspace_scan(cx);
        }
    }

    /// Open `Ctrl+Shift+F` Workspace Full-Text Search in the sidebar.
    pub(crate) fn open_workspace_search(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.close_menus(cx);
        self.sidebar.visible = true;
        self.sidebar.tab = SidebarTab::Search;
        self.sidebar.searching = false;
        self.open_workspace_parent(w, cx);
        let theme_id = self.active_theme.clone();
        self.workspace.search_input.update(cx, |e, cx| {
            e.install_snapshot(theme_id.clone(), self.font_request.faces.clone(), cx);
        });
        self.workspace
            .search_input
            .read(cx)
            .focus_handle(cx)
            .focus(w, cx);
        self.start_watcher(w, cx);
        self.schedule_workspace_search(cx);
        cx.notify();
    }

    pub(crate) fn run_workspace_search(&mut self, _w: &mut Window, cx: &mut Context<Self>) {
        self.schedule_workspace_search(cx);
    }

    pub(crate) fn schedule_workspace_search(&mut self, cx: &mut Context<Self>) {
        self.workspace.cancel_search();
        self.sync_active_buffer_to_index(cx);
        let query = self
            .workspace
            .search_input
            .read(cx)
            .document
            .prefix(512)
            .unwrap_or_default();
        let trimmed = query.trim().to_owned();
        self.workspace.last_query = trimmed.clone();
        if trimmed.is_empty() {
            self.workspace.search_results.clear();
            self.workspace.search_message = if self.workspace.root.is_some() {
                format!(
                    "已索引 {} 篇文档 · 输入关键词全文搜索",
                    self.workspace.stats.indexed_files
                )
            } else {
                "请先打开文件夹以进行工作区全文搜索".into()
            };
            cx.notify();
            return;
        }
        self.workspace.search_gen = self.workspace.search_gen.wrapping_add(1);
        let search_gen = self.workspace.search_gen;
        let cancel = Arc::new(AtomicBool::new(false));
        self.workspace.search_cancel = Some(cancel.clone());
        self.workspace.search_running = true;
        self.workspace.search_message = "正在搜索工作区…".into();
        let index = Arc::clone(&self.workspace.index);
        let worker_cancel = cancel.clone();

        let task = cx.background_executor().spawn(async move {
            if worker_cancel.load(Ordering::Acquire) {
                return None;
            }
            // End the read guard before scanning so live edits can update the index.
            let snapshot = index.read().ok()?.search_snapshot();
            snapshot.search(
                &trimmed,
                FULL_TEXT_MAX_MATCHES_PER_NOTE,
                FULL_TEXT_MAX_NOTES,
                &worker_cancel,
            )
        });

        cx.spawn(async move |view, cx| {
            let found = task.await;
            let _ = view.update(cx, |this, cx| {
                if this.workspace.search_gen != search_gen || cancel.load(Ordering::Acquire) {
                    return;
                }
                this.workspace.search_running = false;
                this.workspace.search_cancel = None;
                match found {
                    Some(results) => {
                        let total_hits: u32 = results.iter().map(|r| r.count).sum();
                        let file_count = results.len();
                        this.workspace.search_message = if file_count == 0 {
                            if this.workspace.scanning {
                                "暂未匹配（工作区后台索引中…）".into()
                            } else {
                                "未找到匹配项".into()
                            }
                        } else if file_count >= FULL_TEXT_MAX_NOTES {
                            format!("前 {file_count} 篇文档共 {total_hits}+ 处匹配")
                        } else {
                            format!("在 {file_count} 篇文档中找到 {total_hits} 处匹配")
                        };
                        this.workspace.search_results = results;
                    }
                    None => {
                        this.workspace.search_message = "搜索已取消".into();
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn cancel_workspace_search(&mut self, cx: &mut Context<Self>) {
        self.workspace.cancel_search();
        self.workspace.search_message = "搜索已取消".into();
        cx.notify();
    }

    /// Render the `SidebarTab::Search` full-text search pane inside the sidebar.
    pub(super) fn workspace_search_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.active_theme.clone();
        let input_bg = rgb(theme.page_bg.to_u32_rgb());
        let border = rgb(theme.border_color.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let muted = rgb(theme.text_muted.to_u32_rgb());
        let hover_bg = rgb(theme.active_item_bg.to_u32_rgb());
        let hover_fg = rgb(theme.active_item_fg.to_u32_rgb());
        let hl_bg = rgb(theme.highlight_bg.to_u32_rgb());
        let hl_fg = rgb(theme.highlight_fg.to_u32_rgb());

        let status_line = if self.workspace.scanning {
            format!(
                "后台索引中（已收录 {}）· {}",
                self.workspace.stats.indexed_files, self.workspace.search_message
            )
        } else if self.workspace.search_message.is_empty() {
            if self.workspace.root.is_some() {
                format!(
                    "已索引 {} 篇文档（Markdown {}）",
                    self.workspace.stats.indexed_files, self.workspace.stats.markdown_files
                )
            } else {
                "打开文件夹后即可全文检索".into()
            }
        } else {
            self.workspace.search_message.clone()
        };

        let results = self.workspace.search_results.clone();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_2()
                    .py_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .flex_1()
                                    .h(px(28.))
                                    .bg(input_bg)
                                    .border_1()
                                    .border_color(border)
                                    .rounded_sm()
                                    .child(self.workspace.search_input.clone()),
                            )
                            .when(self.workspace.search_running, |d| {
                                d.child(
                                    themed_button("ws-search-cancel", "取消", hover_bg, hover_fg)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_workspace_search(cx);
                                        })),
                                )
                            }),
                    )
                    .child(div().text_xs().text_color(muted).child(status_line)),
            )
            .child(
                div()
                    .id("ws-search-results")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(results.into_iter().enumerate().map(|(fi, file_hit)| {
                        let rel_path = file_hit.path.clone();
                        let header_rel = rel_path.clone();
                        let count_label = format!("{} 处", file_hit.count);
                        div()
                            .id(("ws-file-group", fi))
                            .flex()
                            .flex_col()
                            .border_b_1()
                            .border_color(border)
                            .child(
                                div()
                                    .id(("ws-file-head", fi))
                                    .px_2()
                                    .py(px(5.))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_1()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        if let Some(abs) = this.workspace_abs_path(&header_rel) {
                                            this.open_path(abs, w, cx);
                                        }
                                    }))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .truncate()
                                                    .child(file_hit.title),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(muted)
                                                    .truncate()
                                                    .child(rel_path.clone()),
                                            ),
                                    )
                                    .child(div().text_xs().text_color(muted).child(count_label)),
                            )
                            .children(file_hit.matches.into_iter().enumerate().map(|(mi, hit)| {
                                let target_rel = rel_path.clone();
                                let byte_range = hit.byte_start as u64
                                    ..(hit.byte_start.saturating_add(hit.byte_length)) as u64;
                                let snippet_el =
                                    render_match_snippet(&hit, fg, muted, hl_bg, hl_fg);
                                div()
                                    .id(("ws-hit", fi * 100 + mi))
                                    .pl_3()
                                    .pr_2()
                                    .py(px(4.))
                                    .text_xs()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        if let Some(abs) = this.workspace_abs_path(&target_rel) {
                                            this.open_path_at_range(abs, byte_range.clone(), w, cx);
                                        }
                                    }))
                                    .child(snippet_el)
                            }))
                    })),
            )
            .into_any_element()
    }
}

/// Render a full-text match snippet with line number and highlighted matched range.
fn render_match_snippet(
    hit: &TextMatch,
    fg: gpui::Rgba,
    muted: gpui::Rgba,
    hl_bg: gpui::Rgba,
    hl_fg: gpui::Rgba,
) -> AnyElement {
    let raw = hit.snippet.replace(['\r', '\n'], " ");
    let rel_start = hit.byte_start.saturating_sub(hit.snippet_byte_start) as usize;
    let rel_end = rel_start.saturating_add(hit.byte_length as usize);

    let (before, matched, after) = if rel_start <= rel_end
        && rel_end <= raw.len()
        && raw.is_char_boundary(rel_start)
        && raw.is_char_boundary(rel_end)
    {
        (&raw[..rel_start], &raw[rel_start..rel_end], &raw[rel_end..])
    } else {
        (raw.as_str(), "", "")
    };

    div()
        .flex()
        .items_baseline()
        .gap_1()
        .overflow_hidden()
        .child(
            div()
                .flex_shrink_0()
                .text_color(muted)
                .child(format!("L{}", hit.line)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_wrap()
                .text_color(fg)
                .when(!before.is_empty(), |d| d.child(before.to_owned()))
                .when(!matched.is_empty(), |d| {
                    d.child(
                        div()
                            .px(px(2.))
                            .rounded(px(2.))
                            .bg(hl_bg)
                            .text_color(hl_fg)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(matched.to_owned()),
                    )
                })
                .when(!after.is_empty(), |d| d.child(after.to_owned())),
        )
        .into_any_element()
}

/// Render a text string with highlighted byte ranges (used by `Ctrl+P` Quick Open).
pub(crate) fn render_highlighted_text(
    text: &str,
    ranges: &[Range<usize>],
    base_color: gpui::Rgba,
    accent_color: gpui::Rgba,
) -> AnyElement {
    if ranges.is_empty() {
        return div()
            .truncate()
            .text_color(base_color)
            .child(text.to_owned())
            .into_any_element();
    }
    let mut parts: Vec<AnyElement> = Vec::with_capacity(ranges.len() * 2 + 1);
    let mut cursor = 0usize;
    for r in ranges {
        let s = r.start.min(text.len());
        let e = r.end.min(text.len());
        if s > cursor && text.is_char_boundary(cursor) && text.is_char_boundary(s) {
            parts.push(
                div()
                    .text_color(base_color)
                    .child(text[cursor..s].to_owned())
                    .into_any_element(),
            );
        }
        if e > s && text.is_char_boundary(s) && text.is_char_boundary(e) {
            parts.push(
                div()
                    .text_color(accent_color)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(text[s..e].to_owned())
                    .into_any_element(),
            );
            cursor = e;
        }
    }
    if cursor < text.len() && text.is_char_boundary(cursor) {
        parts.push(
            div()
                .text_color(base_color)
                .child(text[cursor..].to_owned())
                .into_any_element(),
        );
    }
    div()
        .flex()
        .items_center()
        .overflow_hidden()
        .children(parts)
        .into_any_element()
}
