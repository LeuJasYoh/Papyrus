pub(crate) mod index;
pub(crate) mod knowledge_ui;
pub(crate) mod registry;
pub(crate) mod tab_drag;
mod tabs;
mod tree;
mod watcher;
use super::*;
use gpui::{AnyElement, PathBuilder, Rgba, point};
pub(crate) use index::WorkspaceIndexState;
pub(crate) use knowledge_ui::KnowledgeUiState;
use papyrus_workspace::{Entry, Heading};
pub(crate) use registry::{WorkspaceMode, WorkspaceRegistry, WorkspaceScanScope};
use std::{ops::Range, path::Path, time::Duration};

/// Keep at most 2 background inactive tabs warm with full parsed/projected/media
/// caches; older inactive tabs have their derived caches evicted via LRU.
const MAX_WARM_INACTIVE_TABS: usize = 2;

/// Process-unique stable identifier for an editing tab across reordering and
/// cross-window migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct TabId(pub u64);

pub(crate) fn next_tab_id() -> TabId {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    TabId(NEXT.fetch_add(1, Ordering::Relaxed))
}

pub(super) struct Tab {
    pub id: TabId,
    pub editor: Entity<Editor>,
    pub file: FileSession,
    pub status: String,
    pub last_active: u64,
    pub subscriptions: Vec<gpui::Subscription>,
}

/// Complete, window-independent editing session bundle used for lossless
/// cross-window tab migration and rollback.
pub(crate) struct DetachedTab {
    pub id: TabId,
    pub editor: Entity<Editor>,
    pub file: FileSession,
    pub status: String,
    pub last_active: u64,
    pub last_auto_attempt: Option<AutoSaveAttempt>,
    pub live_draft: Option<recovery::LiveDraft>,
    pub zoom: ViewZoom,
}
struct SearchRequest {
    snapshot: papyrus_core::Snapshot,
    query: String,
    regex: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SidebarTab {
    Files,
    Outline,
    Search,
    Knowledge,
}

pub(super) struct Sidebar {
    worker_running: bool,
    queued: Option<SearchRequest>,
    pub(super) visible: bool,
    pub(super) tab: SidebarTab,
    pub(super) list_mode: bool,
    folder: Option<PathBuf>,
    tree: tree::TreeState,
    pub(super) entries: Vec<(usize, Entry)>,
    headings: Vec<Heading>,
    collapsed_headings: std::collections::HashSet<u64>,
    outline_id: Option<u64>,
    outline_cancel: Option<Arc<AtomicBool>>,
    outline_error: bool,
    pub(super) query: Entity<Editor>,
    searching: bool,
    regex: bool,
    matches: Vec<Range<u64>>,
    results_id: Option<u64>,
    position: usize,
    cancel: Option<Arc<AtomicBool>>,
    message: String,
}
impl Sidebar {
    pub fn new(w: &mut Window, cx: &mut Context<Papyrus>) -> Self {
        let query = cx.new(|cx| {
            let mut e = Editor::new(Document::new(""), cx);
            e.set_preview(false, cx);
            e.single_line = true;
            e
        });
        cx.subscribe_in(&query, w, |this, _, _: &papyrus_editor::Submit, w, cx| {
            this.find(w, cx)
        })
        .detach();
        Self {
            visible: false,
            tab: SidebarTab::Files,
            list_mode: false,
            worker_running: false,
            queued: None,
            folder: None,
            tree: Default::default(),
            entries: vec![],
            headings: vec![],
            collapsed_headings: std::collections::HashSet::new(),
            outline_id: None,
            outline_cancel: None,
            outline_error: false,
            query,
            searching: false,
            regex: false,
            matches: vec![],
            results_id: None,
            position: 0,
            cancel: None,
            message: String::new(),
        }
    }
    fn stop_outline(&mut self) {
        if let Some(token) = self.outline_cancel.take() {
            token.store(true, Ordering::Release);
        }
        self.outline_id = None;
    }
    fn cancel(&mut self) {
        self.queued = None;
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Release)
        }
    }
}
impl Drop for Sidebar {
    fn drop(&mut self) {
        self.stop_outline();
        self.cancel()
    }
}
fn name(file: &FileSession, extension: &str) -> String {
    file.path()
        .and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("未命名.{extension}"))
}
/// A theme-colored open chevron, independent of font metrics and DPI.
fn disclosure_slot(expanded: Option<bool>, color: Rgba) -> gpui::Div {
    div()
        .w(px(16.))
        .h(px(16.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .when_some(expanded, |d, expanded| {
            d.child(
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let center = bounds.center();
                        let mut path = PathBuilder::stroke(px(1.35));
                        let points = if expanded {
                            [(-3.5, -1.75), (0., 1.75), (3.5, -1.75)]
                        } else {
                            [(-1.75, -3.5), (1.75, 0.), (-1.75, 3.5)]
                        };
                        path.move_to(center + point(px(points[0].0), px(points[0].1)));
                        for (x, y) in points.into_iter().skip(1) {
                            path.line_to(center + point(px(x), px(y)));
                        }
                        if let Ok(path) = path.build() {
                            window.paint_path(path, color);
                        }
                    },
                )
                .w(px(12.))
                .h(px(12.)),
            )
        })
}
impl Papyrus {
    pub(super) fn refresh_outline(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.sidebar.visible || self.sidebar.tab != SidebarTab::Outline {
            self.sidebar.stop_outline();
            return;
        }
        let snap = self.editor.read(cx).document.snapshot();
        let id = snap.content_id();
        if self.sidebar.outline_id == Some(id) {
            return;
        }
        self.sidebar.stop_outline();
        let token = Arc::new(AtomicBool::new(false));
        self.sidebar.outline_cancel = Some(token.clone());
        let flag = token.clone();
        self.sidebar.outline_error = false;
        self.sidebar.outline_id = Some(id);
        self.sidebar.headings.clear();
        let cached = self.editor.read(cx).outline_parse();
        let task = cx.background_executor().spawn(async move {
            match cached {
                Some(parsed) => papyrus_workspace::outline_from_parse(&parsed, &flag),
                None => papyrus_workspace::outline(&snap, &flag),
            }
        });
        cx.spawn_in(w, async move |view, cx| {
            let result = task.await;
            let _ = cx.update(|_, cx| {
                view.update(cx, |this, cx| {
                    if this.editor.read(cx).document.content_id() == id
                        && !token.load(Ordering::Acquire)
                    {
                        this.sidebar.outline_error = result.is_err();
                        this.sidebar.headings = result.unwrap_or_default();
                        cx.notify();
                    }
                })
            });
        })
        .detach();
    }
    /// Attach the active file's parent directory as a lightweight implicit
    /// parent (file tree + shallow single-level metadata only, zero recursive
    /// body reads). Never overrides an explicit user-opened folder workspace.
    pub(super) fn attach_implicit_parent(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.mode == WorkspaceMode::Explicit {
            return;
        }
        if self.sidebar.folder.is_none()
            && let Some(parent) = self.file.path().and_then(|p| p.parent()).map(PathBuf::from)
        {
            self.sidebar.folder = Some(parent.clone());
            self.set_workspace_root_with_mode(
                parent,
                WorkspaceMode::ImplicitParent,
                WorkspaceScanScope::ShallowParent,
                w,
                cx,
            );
        } else if self.workspace.root.is_none()
            && let Some(folder) = self.sidebar.folder.clone()
        {
            self.set_workspace_root_with_mode(
                folder,
                WorkspaceMode::ImplicitParent,
                WorkspaceScanScope::ShallowParent,
                w,
                cx,
            );
        }
    }

    /// Ensure the active workspace (or implicit parent folder) has at least the
    /// requested scan scope (e.g. `ShallowParent` for Quick Open,
    /// `ImplicitKnowledge` for WikiLinks/Backlinks/Rename/Search).
    pub(super) fn ensure_workspace_scope(
        &mut self,
        scope: WorkspaceScanScope,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.attach_implicit_parent(w, cx);
        if self.workspace.root.is_some() {
            self.upgrade_workspace_scope(scope, cx);
        }
    }

    pub(super) fn open_folder_workspace(
        &mut self,
        dir: PathBuf,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sidebar.folder.as_ref() != Some(&dir) {
            self.sidebar.tree.reset();
            self.sidebar.entries.clear();
            self.sidebar.folder = Some(dir.clone());
        }
        self.sidebar.visible = true;
        self.sidebar.tab = SidebarTab::Files;
        self.check_orphaned_save_temps(dir.clone(), w, cx);
        self.set_workspace_root_with_mode(
            dir,
            WorkspaceMode::Explicit,
            WorkspaceScanScope::ExplicitFull,
            w,
            cx,
        );
        self.rescan(cx);
        self.start_watcher(w, cx);
        cx.notify();
    }

    pub(super) fn choose_folder(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.sidebar.visible = true;
        self.refresh_outline(w, cx);
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择工作区目录".into()),
        });
        cx.spawn_in(w, async move |view, cx| {
            let result = pick.await;
            let _ = cx.update(|w, cx| {
                view.update(cx, |this, cx| {
                    if let Ok(Ok(Some(paths))) = result
                        && let Some(path) = paths.into_iter().next()
                    {
                        if this.sidebar.folder.as_ref() != Some(&path) {
                            this.sidebar.tree.reset();
                            this.sidebar.entries.clear();
                            this.sidebar.folder = Some(path.clone());
                        }
                        this.set_workspace_root_with_mode(
                            path,
                            WorkspaceMode::Explicit,
                            WorkspaceScanScope::ExplicitFull,
                            w,
                            cx,
                        );
                        this.rescan(cx);
                        this.start_watcher(w, cx);
                    }
                    cx.notify();
                })
            });
        })
        .detach();
        cx.notify();
    }
    pub(super) fn show_find(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.sidebar.visible = true;
        self.sidebar.searching = true;
        self.sidebar.query.read(cx).focus_handle(cx).focus(w, cx);
        self.refresh_outline(w, cx);
        cx.notify();
    }
    fn find(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.sidebar.cancel();
        let query_doc = &self.sidebar.query.read(cx).document;
        if query_doc.len() > 8192 {
            self.sidebar.message = "查找表达式超过 8192 B".into();
            cx.notify();
            return;
        }
        let query = query_doc.prefix(8192).unwrap_or_default();
        if query.is_empty() {
            self.sidebar.matches.clear();
            self.sidebar.message = "请输入查找内容".into();
            cx.notify();
            return;
        }
        self.sidebar.message = "正在查找…".into();
        self.sidebar.matches.clear();
        self.sidebar.results_id = None;
        self.sidebar.queued = Some(SearchRequest {
            snapshot: self.editor.read(cx).document.snapshot(),
            query,
            regex: self.sidebar.regex,
        });
        self.start_search(w, cx);
        cx.notify();
    }

    // At most one worker plus the latest submitted query. A cancelled regex
    // may still be inside find(), so don't start another until it returns.
    fn start_search(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar.worker_running {
            return;
        }
        let Some(SearchRequest {
            snapshot,
            query,
            regex,
        }) = self.sidebar.queued.take()
        else {
            return;
        };
        let id = snapshot.content_id();
        self.sidebar.worker_running = true;
        let cancel = Arc::new(AtomicBool::new(false));
        self.sidebar.cancel = Some(cancel.clone());
        let flag = cancel.clone();
        let task = cx
            .background_executor()
            .spawn(async move { papyrus_workspace::search(&snapshot, &query, regex, &flag) });
        cx.spawn_in(w, async move |view, cx| {
            let result = task.await;
            let _ = cx.update(|w, cx| {
                view.update(cx, |this, cx| {
                    this.sidebar.worker_running = false;
                    if cancel.load(Ordering::Acquire) {
                        this.start_search(w, cx);
                        return;
                    }
                    this.sidebar.cancel = None;
                    if this.editor.read(cx).document.content_id() != id {
                        this.sidebar.message = "文档已变化，请重新查找".into();
                    } else {
                        match result {
                            Ok(matches) => {
                                this.sidebar.results_id = Some(id);
                                this.sidebar.position = 0;
                                this.sidebar.message = format!("{} 个匹配", matches.len());
                                this.sidebar.matches = matches;
                                this.reveal_match(w, cx);
                            }
                            Err(err) => this.sidebar.message = err.to_string(),
                        }
                    }
                    cx.notify();
                })
            });
        })
        .detach();
        cx.notify();
    }
    fn reveal_match(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar.results_id != Some(self.editor.read(cx).document.content_id()) {
            self.sidebar.message = "文档已变化，请重新查找".into();
            return;
        }
        if let Some(range) = self.sidebar.matches.get(self.sidebar.position).cloned() {
            self.sidebar.message = format!(
                "{} / {}",
                self.sidebar.position + 1,
                self.sidebar.matches.len()
            );
            if self.sidebar.matches.len() == papyrus_workspace::MAX_SEARCH_RESULTS {
                self.sidebar.message.push_str("（已达上限）");
            }
            self.editor.update(cx, |e, c| e.reveal(range, w, c));
        }
        cx.notify();
    }
    fn next_match(&mut self, back: bool, w: &mut Window, cx: &mut Context<Self>) {
        let n = self.sidebar.matches.len();
        if n == 0 {
            return;
        }
        self.sidebar.position = (self.sidebar.position + if back { n - 1 } else { 1 }) % n;
        self.reveal_match(w, cx);
    }
    pub(super) fn show_sidebar_mode(
        &mut self,
        tab: SidebarTab,
        list_mode: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.visible = true;
        self.sidebar.tab = tab;
        self.sidebar.list_mode = list_mode;
        self.sidebar.searching = false;
        if self.sidebar.tab == SidebarTab::Files {
            self.rescan(cx);
        }
        self.refresh_outline(w, cx);
        self.start_watcher(w, cx);
        cx.notify();
    }

    pub(super) fn toggle_sidebar(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar.visible {
            self.sidebar.visible = false;
            self.sidebar.stop_outline();
            self.sidebar.cancel();
        } else {
            self.sidebar.visible = true;
            self.attach_implicit_parent(w, cx);
            if self.sidebar.tab == SidebarTab::Files {
                self.rescan(cx);
            }
            self.refresh_outline(w, cx);
            self.start_watcher(w, cx);
        }
        cx.notify();
    }

    pub(super) fn choose_folder_dialog(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.sidebar.visible = true;
        self.sidebar.tab = SidebarTab::Files;
        self.choose_folder(w, cx);
    }

    pub(super) fn workspace_body(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .w_full()
            .when(self.sidebar.visible, |d| {
                d.child(self.sidebar_panel(window, cx))
            })
            .child(div().flex_1().min_w_0().h_full().child(self.editor.clone()))
            .into_any_element()
    }
    fn sidebar_panel(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.active_theme.clone();
        let sidebar_bg = rgb(theme.surface_bg.to_u32_rgb());
        let border = rgb(theme.border_color.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let muted = rgb(theme.text_muted.to_u32_rgb());
        let hover_bg = rgb(theme.active_item_bg.to_u32_rgb());
        let hover_fg = rgb(theme.active_item_fg.to_u32_rgb());
        let active_path = self.file.path().map(PathBuf::from);
        let width = if f32::from(window.viewport_size().width) <= 1000. {
            px(240.)
        } else {
            px(270.)
        };
        let heading_id = self.sidebar.outline_id;
        let list_mode = self.sidebar.list_mode;
        let active_tab = self.sidebar.tab;
        let (files, outline) = match active_tab {
            SidebarTab::Files => (self.sidebar.entries.as_slice(), &[][..]),
            SidebarTab::Outline => (&[][..], self.sidebar.headings.as_slice()),
            SidebarTab::Search | SidebarTab::Knowledge => (&[][..], &[][..]),
        };
        let entries = files
            .iter()
            .enumerate()
            .filter(|(_, (_, e))| !list_mode || !e.directory)
            .map(|(i, (depth, e))| {
                let expanded = e.directory && files.get(i + 1).is_some_and(|next| next.0 > *depth);
                (
                    if list_mode { 0 } else { *depth },
                    e.path.clone(),
                    e.directory,
                    expanded,
                )
            })
            .collect::<Vec<_>>();
        let headings = outline
            .iter()
            .map(|h| (h.level, h.title.clone(), h.pos))
            .collect::<Vec<_>>();
        let collapsible = self.settings.outline_collapsible;
        let is_en = self.lang() == papyrus_commands::ResolvedLang::En;
        let visible_headings: Vec<(usize, u8, String, u64, bool, bool)> = {
            let mut out = Vec::with_capacity(headings.len());
            let mut hidden_below_level: Option<u8> = None;
            for (i, (level, title, pos)) in headings.iter().enumerate() {
                if let Some(min_lvl) = hidden_below_level {
                    if *level > min_lvl {
                        continue;
                    }
                    hidden_below_level = None;
                }
                let has_children = headings.get(i + 1).is_some_and(|next| next.0 > *level);
                let is_collapsed =
                    collapsible && has_children && self.sidebar.collapsed_headings.contains(pos);
                if is_collapsed {
                    hidden_below_level = Some(*level);
                }
                out.push((i, *level, title.clone(), *pos, has_children, is_collapsed));
            }
            out
        };
        div()
            .w(width)
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(sidebar_bg)
            .text_color(fg)
            .border_r_1()
            .border_color(border)
            .child(
                div()
                    .h(px(34.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .id("sidebar-tab-files")
                            .h_full()
                            .px_2()
                            .flex()
                            .items_center()
                            .text_sm()
                            .cursor_pointer()
                            .when(active_tab == SidebarTab::Files, |d| {
                                d.border_b(px(3.))
                                    .border_color(fg)
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                            })
                            .when(active_tab != SidebarTab::Files, |d| d.text_color(muted))
                            .child(if is_en { "Files" } else { "文件" })
                            .on_click(cx.listener(|this, _, w, c| {
                                this.sidebar.tab = SidebarTab::Files;
                                this.rescan(c);
                                this.refresh_outline(w, c);
                                c.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("sidebar-tab-outline")
                            .h_full()
                            .px_2()
                            .flex()
                            .items_center()
                            .text_sm()
                            .cursor_pointer()
                            .when(active_tab == SidebarTab::Outline, |d| {
                                d.border_b(px(3.))
                                    .border_color(fg)
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                            })
                            .when(active_tab != SidebarTab::Outline, |d| d.text_color(muted))
                            .child(if is_en { "Outline" } else { "大纲" })
                            .on_click(cx.listener(|this, _, w, c| {
                                this.sidebar.tab = SidebarTab::Outline;
                                this.refresh_outline(w, c);
                                c.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("sidebar-tab-search")
                            .h_full()
                            .px_2()
                            .flex()
                            .items_center()
                            .text_sm()
                            .cursor_pointer()
                            .when(active_tab == SidebarTab::Search, |d| {
                                d.border_b(px(3.))
                                    .border_color(fg)
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                            })
                            .when(active_tab != SidebarTab::Search, |d| d.text_color(muted))
                            .child(if is_en { "Search" } else { "搜索" })
                            .on_click(cx.listener(|this, _, w, c| {
                                this.open_workspace_search(w, c);
                            })),
                    )
                    .child(
                        div()
                            .id("sidebar-tab-knowledge")
                            .h_full()
                            .px_2()
                            .flex()
                            .items_center()
                            .text_sm()
                            .cursor_pointer()
                            .when(active_tab == SidebarTab::Knowledge, |d| {
                                d.border_b(px(3.))
                                    .border_color(fg)
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                            })
                            .when(active_tab != SidebarTab::Knowledge, |d| d.text_color(muted))
                            .child(if is_en { "Graph" } else { "知识" })
                            .on_click(cx.listener(|this, _, w, c| {
                                this.sidebar.tab = SidebarTab::Knowledge;
                                this.ensure_workspace_scope(
                                    WorkspaceScanScope::ImplicitKnowledge,
                                    w,
                                    c,
                                );
                                this.sync_active_buffer_to_index(c);
                                c.notify();
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        button("hide-sidebar", "×").on_click(cx.listener(|this, _, _, c| {
                            this.sidebar.visible = false;
                            this.sidebar.stop_outline();
                            this.sidebar.cancel();
                            c.notify()
                        })),
                    ),
            )
            .when(self.sidebar.searching, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .border_b_1()
                        .border_color(border)
                        .child(
                            div()
                                .h(px(34.))
                                .border_1()
                                .border_color(border)
                                .child(self.sidebar.query.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .child(
                                    button("run-search", "查找")
                                        .on_click(cx.listener(|this, _, w, c| this.find(w, c))),
                                )
                                .child(
                                    button(
                                        "regex",
                                        if self.sidebar.regex {
                                            "正则 ✓"
                                        } else {
                                            "正则"
                                        },
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, c| {
                                            this.sidebar.regex = !this.sidebar.regex;
                                            c.notify()
                                        },
                                    )),
                                )
                                .child(button("cancel-search", "取消").on_click(cx.listener(
                                    |this, _, _, c| {
                                        this.sidebar.cancel();
                                        this.sidebar.message = "已取消".into();
                                        c.notify()
                                    },
                                ))),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .child(button("prev-match", "上一个").on_click(
                                    cx.listener(|this, _, w, c| this.next_match(true, w, c)),
                                ))
                                .child(button("next-match", "下一个").on_click(
                                    cx.listener(|this, _, w, c| this.next_match(false, w, c)),
                                )),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(self.sidebar.message.clone()),
                        ),
                )
            })
            .when(active_tab == SidebarTab::Files, |d| {
                d.child(
                    div()
                        .px_2()
                        .py_1()
                        .flex()
                        .items_center()
                        .gap_1()
                        .border_b_1()
                        .border_color(border)
                        .child(
                            button("folder", "目录")
                                .on_click(cx.listener(|this, _, w, c| this.choose_folder(w, c))),
                        )
                        .child(
                            button(
                                "toggle-list-mode",
                                if list_mode { "列表" } else { "文件树" },
                            )
                            .on_click(cx.listener(|this, _, _, c| {
                                this.sidebar.list_mode = !this.sidebar.list_mode;
                                c.notify();
                            })),
                        )
                        .child(button("refresh-tree", "刷新").on_click(cx.listener(
                            |this, _, w, c| {
                                this.rescan(c);
                                this.trigger_workspace_scan(c);
                                this.sidebar.outline_id = None;
                                this.refresh_outline(w, c);
                                c.notify()
                            },
                        )))
                        .when(self.file.path().is_some(), |d| {
                            d.child(button("rename-active-file", "重命名").on_click(cx.listener(
                                |this, _, w, c| {
                                    this.open_rename_modal_for_active(w, c);
                                },
                            )))
                        }),
                )
                .child(
                    div().px_3().py_1().text_xs().text_color(muted).child(
                        self.sidebar
                            .folder
                            .as_ref()
                            .and_then(|p| p.file_name())
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "未打开文件夹".into())
                            + if self.sidebar.entries.len() >= 1500 {
                                " · 仅前 1500 项"
                            } else {
                                ""
                            },
                    ),
                )
                .child(
                    div()
                        .id("file-tree")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .children(entries.into_iter().enumerate().map(
                            |(i, (depth, path, dir, expanded))| {
                                let label = path
                                    .file_name()
                                    .map(|p| p.to_string_lossy().into_owned())
                                    .unwrap_or_default();
                                let is_current = active_path.as_deref() == Some(path.as_path());
                                div()
                                    .id(("file", i))
                                    .relative()
                                    .pl(px(8. + depth as f32 * 14.))
                                    .pr_2()
                                    .py_1()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_sm()
                                    .cursor_pointer()
                                    .when(is_current, |d| {
                                        d.bg(hover_bg).text_color(hover_fg).child(
                                            div()
                                                .absolute()
                                                .left_0()
                                                .top_0()
                                                .bottom_0()
                                                .w(px(3.))
                                                .bg(fg),
                                        )
                                    })
                                    .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                    .when(!list_mode, |d| {
                                        d.child(disclosure_slot(dir.then_some(expanded), fg))
                                    })
                                    .child(div().flex_1().min_w_0().child(label))
                                    .on_click(cx.listener(move |this, _, w, c| {
                                        this.tree_click(path.clone(), dir, w, c)
                                    }))
                            },
                        )),
                )
            })
            .when(active_tab == SidebarTab::Outline, |d| {
                d.child(div().px_3().py_1().text_xs().text_color(muted).child(
                    if self.sidebar.outline_error {
                        "大纲不可用 · 文件过大或解析失败"
                    } else if headings.is_empty() {
                        "当前文档暂无标题"
                    } else {
                        "文档大纲"
                    },
                ))
                .child(
                    div()
                        .id("outline")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .children(visible_headings.into_iter().map(
                            |(i, level, title, pos, has_children, is_collapsed)| {
                                div()
                                    .id(("heading", i))
                                    .pl(px(8. + level as f32 * 12.))
                                    .pr_2()
                                    .py_1()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_sm()
                                    .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                    .cursor_pointer()
                                    .when(collapsible && !has_children, |d| {
                                        d.child(disclosure_slot(None, muted))
                                    })
                                    .when(collapsible && has_children, |d| {
                                        d.child(
                                            disclosure_slot(Some(!is_collapsed), muted)
                                                .id(("heading-toggle", i))
                                                .on_mouse_down(
                                                    gpui::MouseButton::Left,
                                                    cx.listener(move |this, _, _, c| {
                                                        c.stop_propagation();
                                                        if !this
                                                            .sidebar
                                                            .collapsed_headings
                                                            .remove(&pos)
                                                        {
                                                            this.sidebar
                                                                .collapsed_headings
                                                                .insert(pos);
                                                        }
                                                        c.notify();
                                                    }),
                                                ),
                                        )
                                    })
                                    .child(div().flex_1().truncate().child(title))
                                    .on_click(cx.listener(move |this, _, w, c| {
                                        if heading_id
                                            == Some(this.editor.read(c).document.content_id())
                                        {
                                            this.editor.update(c, |e, c| e.reveal(pos..pos, w, c))
                                        }
                                    }))
                            },
                        )),
                )
            })
            .when(active_tab == SidebarTab::Search, |d| {
                d.child(self.workspace_search_panel(cx))
            })
            .when(active_tab == SidebarTab::Knowledge, |d| {
                d.child(self.knowledge_sidebar_panel(cx))
            })
            .into_any_element()
    }
}
pub(super) fn smoothed_load(path: PathBuf) -> std::io::Result<LoadedDocument> {
    let first = std::fs::metadata(&path)?;
    std::thread::sleep(Duration::from_millis(220));
    let second = std::fs::metadata(&path)?;
    if first.len() != second.len() || first.modified()? != second.modified()? {
        return Err(std::io::Error::other("文件仍在写入"));
    }
    papyrus_vfs::load(path)
}
