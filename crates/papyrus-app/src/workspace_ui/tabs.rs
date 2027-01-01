//! Tab activation, dirty state and eviction of inactive editor caches.
use super::*;

impl Papyrus {
    pub(crate) fn any_dirty(&self, cx: &App) -> bool {
        self.editor.read(cx).document.is_dirty()
            || self
                .tabs
                .iter()
                .any(|t| t.editor.read(cx).document.is_dirty())
    }
    pub(crate) fn generations(&self, cx: &App) -> Vec<(u64, u64)> {
        std::iter::once(&self.editor)
            .chain(self.tabs.iter().map(|tab| &tab.editor))
            .map(|e| {
                let d = &e.read(cx).document;
                (d.version(), d.content_id())
            })
            .collect()
    }
    fn empty_editor(&self, w: &mut Window, cx: &mut Context<Self>) -> Entity<Editor> {
        let e = cx.new(|cx| {
            let mut e = Editor::new(Document::new(""), cx);
            e.preferred_newline = default_newline(&self.settings).into();
            e
        });
        Self::attach_editor_subscriptions(&e, w, cx);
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
        self.dismiss_wikilink_completion(cx);
        self.sync_active_buffer_to_index(cx);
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
        self.editor.update(cx, |e, c| {
            e.install_snapshot(
                self.active_theme.clone(),
                self.font_request.faces.clone(),
                c,
            )
        });
        self.editor.read(cx).focus_handle(cx).focus(w, cx);
        if self.editor.read(cx).document.is_large()
            && self.editor.read(cx).read_only
            && !self.file.is_read_only()
        {
            self.start_index(w, cx);
        }
        self.workspace.synced_active_sig = None;
        self.sync_active_buffer_to_index(cx);
        self.refresh_outline(w, cx);
        if self.file.path().is_some() || self.sidebar.visible || self.workspace.root.is_some() {
            self.start_watcher(w, cx);
        }
        cx.notify();
    }
    pub(crate) fn new_tab(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.auto_save(true, w, cx);
        self.leave_tab(w, cx);
        let editor = self.empty_editor(w, cx);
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
    pub(crate) fn can_reuse_active_blank_tab(&self, cx: &App) -> bool {
        let editor = self.editor.read(cx);
        self.file.path().is_none()
            && editor.document.is_empty()
            && !editor.document.is_dirty()
            && !editor.is_composing()
            && !editor.read_only
            && !self.saving.contains_key(&self.editor.entity_id())
    }

    pub(crate) fn has_open_path(&self, path: &Path) -> bool {
        self.file.path().is_some_and(|p| paths_equal(p, path))
            || self
                .tabs
                .iter()
                .any(|t| t.file.path().is_some_and(|p| paths_equal(p, path)))
    }

    pub(crate) fn open_loaded(
        &mut self,
        loaded: LoadedDocument,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_reuse_active_blank_tab(cx) {
            self.status.clear();
            self.new_tab(w, cx);
        }
        self.install(loaded, w, cx);
    }
    pub(crate) fn select_path(
        &mut self,
        path: &Path,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.file.path().is_some_and(|p| paths_equal(p, path)) {
            return true;
        }
        if let Some(index) = self
            .tabs
            .iter()
            .position(|t| t.file.path().is_some_and(|p| paths_equal(p, path)))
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
    pub(crate) fn focus_unsaved_tab(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.editor.read(cx).document.is_dirty()
            && let Some(index) = self
                .tabs
                .iter()
                .position(|tab| tab.editor.read(cx).document.is_dirty())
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
        }
    }
    fn select_tab(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        if index == self.active_slot || index > self.tabs.len() || self.busy {
            return;
        }
        self.auto_save(true, w, cx);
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
    pub(crate) fn next_tab(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.select_tab((self.active_slot + 1) % (self.tabs.len() + 1), w, cx);
    }
    pub(crate) fn close_tab(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.leave_tab(w, cx);
        let next = if self.tabs.is_empty() {
            self.active_slot = 0;
            let editor = self.empty_editor(w, cx);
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
        let closed_id = closed.editor.entity_id();
        self.recovery.forget(closed_id);
        self.last_auto_attempt.remove(&closed_id);
        let closed_was_dirty = closed.editor.read(cx).document.is_dirty();
        if closed_was_dirty && let Some(closed_path) = closed.file.path().map(PathBuf::from) {
            self.release_closed_tab_overlay(closed_id, closed_path, cx);
        }
        closed.editor.update(cx, |e, _| e.evict_caches(w));
        self.activate_tab(w, cx);
    }
    pub(crate) fn evict_all_tab_caches(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |e, _| e.evict_caches(w));
        for tab in &self.tabs {
            tab.editor.update(cx, |e, _| e.evict_caches(w));
        }
    }
    pub(crate) fn tab_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.active_theme.clone();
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
                (
                    i,
                    name(file, self.new_extension()),
                    e.read(cx).document.is_dirty(),
                )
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
}
