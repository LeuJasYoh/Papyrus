use super::*;
use gpui::AnyElement;
use papyrus_workspace::{Entry, Heading};
use std::{ops::Range, path::Path, time::Duration};

/// Keep at most 2 background inactive tabs warm with full parsed/projected/media
/// caches; older inactive tabs have their derived caches evicted via LRU.
const MAX_WARM_INACTIVE_TABS: usize = 2;

pub(super) struct Tab {
    pub editor: Entity<Editor>,
    pub file: FileSession,
    pub status: String,
    pub last_active: u64,
}
struct SearchRequest {
    snapshot: papyrus_core::Snapshot,
    query: String,
    regex: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SidebarTab {
    Files,
    Outline,
}

pub(super) struct Sidebar {
    worker_running: bool,
    queued: Option<SearchRequest>,
    pub(super) visible: bool,
    pub(super) tab: SidebarTab,
    pub(super) list_mode: bool,
    folder: Option<PathBuf>,
    pub(super) entries: Vec<(usize, Entry)>,
    headings: Vec<Heading>,
    outline_id: Option<u64>,
    outline_cancel: Option<Arc<AtomicBool>>,
    outline_error: bool,
    query: Entity<Editor>,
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
            entries: vec![],
            headings: vec![],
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
fn name(file: &FileSession) -> String {
    file.path()
        .and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "未命名.md".into())
}
impl Papyrus {
    pub(super) fn any_dirty(&self, cx: &App) -> bool {
        self.editor.read(cx).document.is_dirty()
            || self
                .tabs
                .iter()
                .any(|t| t.editor.read(cx).document.is_dirty())
    }
    pub(super) fn generations(&self, cx: &App) -> Vec<(u64, u64)> {
        std::iter::once(&self.editor)
            .chain(self.tabs.iter().map(|tab| &tab.editor))
            .map(|e| {
                let d = &e.read(cx).document;
                (d.version(), d.content_id())
            })
            .collect()
    }
    fn empty_editor(cx: &mut Context<Self>) -> Entity<Editor> {
        let e = cx.new(|cx| {
            let mut e = Editor::new(Document::new(""), cx);
            e.preferred_newline = "\r\n".into();
            e
        });
        cx.observe(&e, |_, _, cx| cx.notify()).detach();
        e
    }
    fn swap_active(&mut self, tab: Tab) -> Tab {
        self.tab_clock = self.tab_clock.wrapping_add(1);
        Tab {
            editor: std::mem::replace(&mut self.editor, tab.editor),
            file: std::mem::replace(&mut self.file, tab.file),
            status: std::mem::replace(&mut self.status, tab.status),
            last_active: self.tab_clock,
        }
    }
    fn evict_cold_tabs(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() <= MAX_WARM_INACTIVE_TABS {
            return;
        }
        let mut order: Vec<(usize, u64)> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| (i, tab.last_active))
            .collect();
        order.sort_by_key(|&(_, tick)| std::cmp::Reverse(tick));
        for &(idx, _) in order.iter().skip(MAX_WARM_INACTIVE_TABS) {
            let editor = self.tabs[idx].editor.clone();
            if editor.read(cx).has_warm_caches() {
                editor.update(cx, |e, _| e.evict_caches(w));
            }
        }
    }
    fn leave_tab(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.cancel_index();
        self.editor.update(cx, |e, c| e.suspend(w, c));
        self.external_reload = None;
        self.sidebar.cancel();
        self.sidebar.matches.clear();
        self.sidebar.results_id = None;
        self.sidebar.headings.clear();
        self.sidebar.stop_outline();
    }
    fn activate_tab(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.editor.read(cx).focus_handle(cx).focus(w, cx);
        if self.editor.read(cx).document.is_large()
            && self.editor.read(cx).read_only
            && !self.file.is_read_only()
        {
            self.start_index(w, cx);
        }
        self.refresh_outline(w, cx);
        if self.file.path().is_some() || self.sidebar.visible {
            self.start_watcher(w, cx);
        }
        cx.notify();
    }
    pub(super) fn new_tab(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.leave_tab(w, cx);
        let editor = Self::empty_editor(cx);
        self.sync_editor_settings(&editor, cx);
        let fresh = Tab {
            editor,
            file: FileSession::new(),
            status: String::new(),
            last_active: self.tab_clock,
        };
        let old = self.swap_active(fresh);
        self.tabs.insert(self.active_slot, old);
        self.active_slot = self.tabs.len();
        self.evict_cold_tabs(w, cx);
        self.activate_tab(w, cx);
    }
    pub(super) fn open_loaded(
        &mut self,
        loaded: LoadedDocument,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.file.path().is_some()
            || !self.editor.read(cx).document.is_empty()
            || self.editor.read(cx).document.is_dirty()
        {
            self.status.clear();
            self.new_tab(w, cx);
        }
        self.install(loaded, w, cx);
    }
    pub(super) fn select_path(
        &mut self,
        path: &Path,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.file.path().is_some_and(|p| p == path) {
            return true;
        }
        if let Some(index) = self
            .tabs
            .iter()
            .position(|t| t.file.path().is_some_and(|p| p == path))
        {
            self.select_tab(
                if index >= self.active_slot {
                    index + 1
                } else {
                    index
                },
                w,
                cx,
            );
            return true;
        }
        false
    }
    fn select_tab(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        if index == self.active_slot || index > self.tabs.len() || self.busy {
            return;
        }
        self.leave_tab(w, cx);
        let old_index = self.active_slot;
        let target = self
            .tabs
            .remove(if index > old_index { index - 1 } else { index });
        let old = self.swap_active(target);
        self.tabs.insert(
            if index < old_index {
                old_index - 1
            } else {
                old_index
            },
            old,
        );
        self.active_slot = index;
        self.evict_cold_tabs(w, cx);
        self.activate_tab(w, cx);
    }
    pub(super) fn next_tab(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.select_tab((self.active_slot + 1) % (self.tabs.len() + 1), w, cx);
    }
    pub(super) fn close_tab(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.leave_tab(w, cx);
        let next = if self.tabs.is_empty() {
            self.active_slot = 0;
            let editor = Self::empty_editor(cx);
            self.sync_editor_settings(&editor, cx);
            Tab {
                editor,
                file: FileSession::new(),
                status: String::new(),
                last_active: self.tab_clock,
            }
        } else {
            self.active_slot = self.active_slot.min(self.tabs.len() - 1);
            self.tabs.remove(self.active_slot)
        };
        let closed = self.swap_active(next);
        closed.editor.update(cx, |e, _| e.evict_caches(w));
        self.activate_tab(w, cx);
    }
    pub(super) fn tab_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = papyrus_theme::preset(self.active_theme);
        let strip_bg = rgb(theme.surface_bg.to_u32_rgb());
        let active_bg = rgb(theme.page_bg.to_u32_rgb());
        let border = rgb(theme.border_color.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let muted = rgb(theme.text_muted.to_u32_rgb());
        let names = (0..=self.tabs.len())
            .map(|i| {
                let (file, e) = if i == self.active_slot {
                    (&self.file, &self.editor)
                } else {
                    let tab = &self.tabs[if i > self.active_slot { i - 1 } else { i }];
                    (&tab.file, &tab.editor)
                };
                (i, name(file), e.read(cx).document.is_dirty())
            })
            .collect::<Vec<_>>();
        div()
            .flex()
            .h(px(33.))
            .gap_1()
            .bg(strip_bg)
            .text_color(fg)
            .border_b_1()
            .border_color(border)
            .id("tabs")
            .overflow_x_scroll()
            .children(names.into_iter().map(|(i, label, dirty)| {
                let is_active = i == self.active_slot;
                div()
                    .id(("tab", i))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .bg(if is_active { active_bg } else { strip_bg })
                    .text_color(if is_active { fg } else { muted })
                    .cursor_pointer()
                    .text_sm()
                    .child(format!("{}{}", label, if dirty { " •" } else { "" }))
                    .on_click(cx.listener(move |this, _, w, c| this.select_tab(i, w, c)))
                    .when(is_active, |d| {
                        d.child(
                            div()
                                .id("close-tab")
                                .px_1()
                                .child("×")
                                .on_click(cx.listener(|this, _, w, c| {
                                    c.stop_propagation();
                                    this.navigate(Navigation::Close, w, c)
                                })),
                        )
                    })
            }))
            .child(
                button("add-tab", "+")
                    .on_click(cx.listener(|this, _, w, c| this.navigate(Navigation::New, w, c))),
            )
            .into_any_element()
    }
    pub(super) fn refresh_outline(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.sidebar.visible {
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
        let task = cx
            .background_executor()
            .spawn(async move { papyrus_workspace::outline(&snap, &flag) });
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
    pub(super) fn open_workspace_parent(&mut self) {
        if self.sidebar.folder.is_none() {
            self.sidebar.folder = self.file.path().and_then(|p| p.parent()).map(PathBuf::from);
            if self.sidebar.visible {
                self.rescan();
            }
        }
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
            let _ = cx.update(|_, cx| {
                view.update(cx, |this, cx| {
                    if let Ok(Ok(Some(paths))) = result
                        && let Some(path) = paths.into_iter().next()
                    {
                        this.sidebar.folder = Some(path);
                        this.rescan();
                    }
                    cx.notify();
                })
            });
        })
        .detach();
        cx.notify();
    }
    fn rescan(&mut self) -> bool {
        let Some(folder) = &self.sidebar.folder else {
            return false;
        };
        let expanded = self
            .sidebar
            .entries
            .windows(2)
            .filter(|p| p[1].0 > p[0].0)
            .map(|p| p[0].1.path.clone())
            .collect::<Vec<_>>();
        fn scan(path: &Path, depth: usize, expanded: &[PathBuf], out: &mut Vec<(usize, Entry)>) {
            if depth > 8 || out.len() >= 1500 {
                return;
            }
            if let Ok(entries) = papyrus_workspace::directory(path) {
                for e in entries {
                    let descend = e.directory && expanded.contains(&e.path);
                    let path = e.path.clone();
                    out.push((depth, e));
                    if descend {
                        scan(&path, depth + 1, expanded, out)
                    }
                    if out.len() >= 1500 {
                        break;
                    }
                }
            }
        }
        let mut entries = vec![];
        scan(folder, 0, &expanded, &mut entries);
        if self.sidebar.entries == entries {
            return false;
        }
        self.sidebar.entries = entries;
        true
    }
    fn tree_click(&mut self, path: PathBuf, folder: bool, w: &mut Window, cx: &mut Context<Self>) {
        if !folder {
            self.open_path(path, w, cx);
            return;
        }
        let Some(i) = self
            .sidebar
            .entries
            .iter()
            .position(|(_, e)| e.path == path)
        else {
            return;
        };
        let depth = self.sidebar.entries[i].0;
        if depth >= 8 {
            self.status = "已达到目录深度上限".into();
            cx.notify();
            return;
        }
        let end = i
            + 1
            + self.sidebar.entries[i + 1..]
                .iter()
                .take_while(|(d, _)| *d > depth)
                .count();
        if end > i + 1 {
            self.sidebar.entries.drain(i + 1..end);
        } else if let Ok(entries) = papyrus_workspace::directory(&path) {
            self.sidebar.entries.splice(
                i + 1..i + 1,
                entries
                    .into_iter()
                    .take(1500usize.saturating_sub(self.sidebar.entries.len()))
                    .map(|e| (depth + 1, e)),
            );
        }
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
        self.rescan();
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
            self.open_workspace_parent();
            self.rescan();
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
        let theme = papyrus_theme::preset(self.active_theme);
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
        let entries = self
            .sidebar
            .entries
            .iter()
            .filter(|(_, e)| !list_mode || !e.directory)
            .map(|(depth, e)| {
                (
                    if list_mode { 0 } else { *depth },
                    e.path.clone(),
                    e.directory,
                )
            })
            .collect::<Vec<_>>();
        let headings = self
            .sidebar
            .headings
            .iter()
            .map(|h| (h.level, h.title.clone(), h.pos))
            .collect::<Vec<_>>();
        let active_tab = self.sidebar.tab;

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
                            .child("文件")
                            .on_click(cx.listener(|this, _, w, c| {
                                this.sidebar.tab = SidebarTab::Files;
                                this.rescan();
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
                            .child("大纲")
                            .on_click(cx.listener(|this, _, w, c| {
                                this.sidebar.tab = SidebarTab::Outline;
                                this.refresh_outline(w, c);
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
                                this.rescan();
                                this.sidebar.outline_id = None;
                                this.refresh_outline(w, c);
                                c.notify()
                            },
                        ))),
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
                            |(i, (depth, path, dir))| {
                                let label = format!(
                                    "{}{}",
                                    if dir { "▸ " } else { "" },
                                    path.file_name()
                                        .map(|p| p.to_string_lossy())
                                        .unwrap_or_default()
                                );
                                let is_current = active_path.as_deref() == Some(path.as_path());
                                div()
                                    .id(("file", i))
                                    .pl(px(10. + depth as f32 * 14.))
                                    .pr_2()
                                    .py_1()
                                    .text_sm()
                                    .cursor_pointer()
                                    .when(is_current, |d| {
                                        d.bg(hover_bg)
                                            .text_color(hover_fg)
                                            .border_l(px(4.))
                                            .border_color(fg)
                                    })
                                    .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                    .child(label)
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
                        .children(headings.into_iter().enumerate().map(
                            |(i, (level, title, pos))| {
                                div()
                                    .id(("heading", i))
                                    .pl(px(8. + level as f32 * 12.))
                                    .py_1()
                                    .text_sm()
                                    .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                    .cursor_pointer()
                                    .child(title)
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
            .into_any_element()
    }
    pub(super) fn start_watcher(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.watching || (self.file.path().is_none() && !self.sidebar.visible) {
            return;
        }
        self.watching = true;
        cx.spawn_in(w, async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(850))
                    .await;
                let keep_watching = cx
                    .update(|w, cx| {
                        view.update(cx, |this, cx| {
                            if this.file.path().is_none() && !this.sidebar.visible {
                                this.watching = false;
                                return false;
                            }
                            this.refresh_outline(w, cx);
                            let tree_changed = if this.sidebar.visible {
                                this.rescan()
                            } else {
                                false
                            };
                            this.check_external(w, cx);
                            if tree_changed {
                                cx.notify();
                            }
                            true
                        })
                    })
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or(false);
                if !keep_watching {
                    break;
                }
            }
        })
        .detach();
    }
    fn check_external(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.external_reload.is_some() {
            return;
        }
        let Some(path) = self.file.path().map(PathBuf::from) else {
            return;
        };
        match self.file.disk_changed() {
            Ok(false) => return,
            Err(err) => {
                let status = format!("无法确认磁盘文件 · {err}");
                if self.status != status {
                    self.status = status;
                    cx.notify()
                }
                return;
            }
            Ok(true) => {}
        }
        let editor = self.editor.read(cx);
        if editor.document.is_dirty() || editor.document.is_large() || editor.read_only {
            let status = "磁盘文件已变化 · 保留内存内容，请另存或重新打开";
            if self.status != status {
                self.status = status.into();
                cx.notify()
            }
            return;
        }
        let version = editor.document.version();
        let id = editor.document.content_id();
        self.external_reload = Some((path.clone(), version, id));
        let worker_path = path.clone();
        let task = cx
            .background_executor()
            .spawn(async move { smoothed_load(worker_path) });
        cx.spawn_in(w, async move |view, cx| {
            let result = task.await;
            let _ = cx.update(|w, cx| {
                view.update(cx, |this, cx| {
                    if this.external_reload.as_ref() != Some(&(path.clone(), version, id)) {
                        return;
                    }
                    this.external_reload = None;
                    let current = this.editor.read(cx);
                    if this.busy
                        || current.document.is_dirty()
                        || current.document.version() != version
                        || current.document.content_id() != id
                        || this.file.path() != Some(path.as_path())
                    {
                        return;
                    }
                    match result {
                        Ok(loaded)
                            if !loaded.document.is_large() && !loaded.file.is_read_only() =>
                        {
                            if let Ok(text) = loaded.document.read(0..loaded.document.len()) {
                                let same = current
                                    .document
                                    .read(0..current.document.len())
                                    .ok()
                                    .as_deref()
                                    == Some(text.as_str());
                                // Own the line ending before `loaded.file` is moved
                                // into `this.file` below.
                                let newline = loaded.file.preferred_newline().to_owned();
                                if same
                                    || this
                                        .editor
                                        .update(cx, |e, c| e.reload_clean(&text, w, c))
                                        .is_ok()
                                {
                                    this.file = loaded.file;
                                    this.editor.update(cx, |e, c| {
                                        e.preferred_newline = newline;
                                        c.notify()
                                    });
                                    this.status = "已检测磁盘变化并重载 · Ctrl+Z 可恢复".into();
                                }
                            }
                        }
                        Ok(_) => this.status = "磁盘文件已变化 · 请重新打开检查编码或大小".into(),
                        Err(err) => this.status = format!("磁盘重载等待 · {err}"),
                    }
                    cx.notify();
                })
            });
        })
        .detach();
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
