//! Tab activation, reordering, cross-window session migration, dirty state,
//! eviction of inactive editor caches, and native tab bar rendering.
use super::tab_drag::{TabBarLayout, TabDragController};
use super::*;

impl Papyrus {
    pub(crate) fn tab_count(&self) -> usize {
        if self.vacated_for_drag {
            0
        } else {
            self.tabs.len() + 1
        }
    }

    pub(crate) fn owns_editor(&self, id: gpui::EntityId) -> bool {
        self.editor.entity_id() == id || self.tabs.iter().any(|t| t.editor.entity_id() == id)
    }

    pub(crate) fn editor_by_id(&self, id: gpui::EntityId) -> Option<&Entity<Editor>> {
        if self.editor.entity_id() == id {
            Some(&self.editor)
        } else {
            self.tabs
                .iter()
                .find(|t| t.editor.entity_id() == id)
                .map(|t| &t.editor)
        }
    }

    pub(crate) fn index_of_tab_id(&self, id: TabId) -> Option<usize> {
        if self.vacated_for_drag {
            return None;
        }
        if self.active_tab_id == id {
            return Some(self.active_slot);
        }
        self.tabs.iter().position(|t| t.id == id).map(|pos| {
            if pos >= self.active_slot {
                pos + 1
            } else {
                pos
            }
        })
    }

    pub(crate) fn path_of_tab_id(&self, id: TabId) -> Option<PathBuf> {
        if self.vacated_for_drag {
            return None;
        }
        if self.active_tab_id == id {
            return self.file.path().map(PathBuf::from);
        }
        self.tabs
            .iter()
            .find(|t| t.id == id)
            .and_then(|t| t.file.path().map(PathBuf::from))
    }

    pub(crate) fn any_dirty(&self, cx: &App) -> bool {
        if self.vacated_for_drag {
            return false;
        }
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

    fn empty_editor(
        &self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<Editor>, Vec<gpui::Subscription>) {
        let e = cx.new(|cx| {
            let mut e = Editor::new(Document::new(""), cx);
            e.preferred_newline = default_newline(&self.settings).into();
            e
        });
        let subs = Self::attach_editor_subscriptions(&e, w, cx);
        (e, subs)
    }

    fn swap_active(&mut self, tab: Tab) -> Tab {
        self.tab_clock = self.tab_clock.wrapping_add(1);
        Tab {
            id: std::mem::replace(&mut self.active_tab_id, tab.id),
            editor: std::mem::replace(&mut self.editor, tab.editor),
            file: std::mem::replace(&mut self.file, tab.file),
            status: std::mem::replace(&mut self.status, tab.status),
            last_active: self.tab_clock,
            subscriptions: std::mem::replace(&mut self.active_editor_subs, tab.subscriptions),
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
        self.zoom = self.editor.read(cx).zoom;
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
        if !self.safe_mode
            && (self.file.path().is_some() || self.sidebar.visible || self.workspace.root.is_some())
        {
            self.start_watcher(w, cx);
        }
        if !TabDragController::is_dragging(cx) {
            self.tab_scroll_handle.scroll_to_item(self.active_slot);
        }
        cx.notify();
    }

    pub(crate) fn new_tab(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.auto_save(true, w, cx);
        self.leave_tab(w, cx);
        let (editor, subscriptions) = self.empty_editor(w, cx);
        self.sync_editor_settings(&editor, cx);
        let fresh = Tab {
            id: next_tab_id(),
            editor,
            file: FileSession::new(),
            status: String::new(),
            last_active: self.tab_clock,
            subscriptions,
        };
        let old = self.swap_active(fresh);
        self.tabs.insert(self.active_slot, old);
        self.active_slot = self.tabs.len();
        self.evict_cold_tabs(w, cx);
        self.activate_tab(w, cx);
    }

    pub(crate) fn can_reuse_active_blank_tab(&self, cx: &App) -> bool {
        if self.vacated_for_drag {
            return false;
        }
        let editor = self.editor.read(cx);
        self.file.path().is_none()
            && editor.document.is_empty()
            && !editor.document.is_dirty()
            && !editor.is_composing()
            && !editor.read_only
            && !self.saving.contains_key(&self.editor.entity_id())
    }

    pub(crate) fn has_open_path(&self, path: &Path) -> bool {
        if self.vacated_for_drag {
            return false;
        }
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
        if self.vacated_for_drag {
            return false;
        }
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

    pub(crate) fn select_tab_by_index(
        &mut self,
        index: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_tab(index, w, cx);
    }

    fn select_tab(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        if self.vacated_for_drag
            || index == self.active_slot
            || index > self.tabs.len()
            || self.busy
        {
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

    /// Reorder a tab within the same window without disturbing active focus,
    /// triggering auto-save, or resetting editor caches.
    pub(crate) fn reorder_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) -> bool {
        let total = self.tab_count();
        if total <= 1 || from >= total || to >= total || from == to {
            return false;
        }
        if from == self.active_slot {
            // Active tab is not stored in `self.tabs`; moving it simply shifts
            // `active_slot`, which implicitly slides the intervening inactive tabs.
            self.active_slot = to;
        } else {
            let vec_from = if from > self.active_slot {
                from - 1
            } else {
                from
            };
            let item = self.tabs.remove(vec_from);
            if from < self.active_slot {
                self.active_slot -= 1;
            }
            if to <= self.active_slot {
                self.tabs.insert(to, item);
                self.active_slot += 1;
            } else {
                let vec_to = (to - 1).min(self.tabs.len());
                self.tabs.insert(vec_to, item);
            }
        }
        cx.notify();
        true
    }

    pub(crate) fn editor_id_of_tab_id(&self, id: TabId) -> Option<gpui::EntityId> {
        if self.vacated_for_drag {
            return None;
        }
        if self.active_tab_id == id {
            return Some(self.editor.entity_id());
        }
        self.tabs
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.editor.entity_id())
    }

    pub(crate) fn is_tab_saving(&self, id: TabId) -> bool {
        self.editor_id_of_tab_id(id)
            .is_some_and(|ed_id| self.saving.contains_key(&ed_id))
    }

    /// Extract a tab (with its complete editing session, draft lease, and zoom)
    /// for atomic migration into another window.
    pub(crate) fn extract_tab_for_migration(
        &mut self,
        id: TabId,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<DetachedTab> {
        if self.busy || self.vacated_for_drag || self.is_tab_saving(id) {
            return None;
        }
        let target_idx = self.index_of_tab_id(id)?;

        // Pull out `(TabId, Entity<Editor>, FileSession, String, u64)` and drop old window subs.
        let extracted = if target_idx == self.active_slot {
            self.dismiss_wikilink_completion(cx);
            self.cancel_index();
            self.external_reload = None;
            self.sidebar.cancel();
            self.sidebar.matches.clear();
            self.sidebar.results_id = None;
            self.sidebar.headings.clear();
            self.sidebar.stop_outline();

            if self.tabs.is_empty() {
                // Sole tab leaving this window: place an inert clean placeholder and
                // mark `vacated_for_drag = true` until commit/rollback finishes.
                let placeholder = cx.new(|cx| Editor::new(Document::new(""), cx));
                let old_id = std::mem::replace(&mut self.active_tab_id, next_tab_id());
                let old_editor = std::mem::replace(&mut self.editor, placeholder);
                let old_file = std::mem::replace(&mut self.file, FileSession::new());
                let old_status = std::mem::take(&mut self.status);
                self.active_editor_subs.clear();
                self.active_slot = 0;
                self.vacated_for_drag = true;
                (old_id, old_editor, old_file, old_status, self.tab_clock)
            } else {
                let next_slot = self.active_slot.min(self.tabs.len() - 1);
                let next_tab = self.tabs.remove(next_slot);
                self.active_slot = next_slot;
                let old = self.swap_active(next_tab);
                drop(old.subscriptions);
                self.activate_tab(w, cx);
                (old.id, old.editor, old.file, old.status, old.last_active)
            }
        } else {
            let vec_idx = if target_idx > self.active_slot {
                target_idx - 1
            } else {
                target_idx
            };
            let removed = self.tabs.remove(vec_idx);
            if target_idx < self.active_slot {
                self.active_slot -= 1;
            }
            drop(removed.subscriptions);
            (
                removed.id,
                removed.editor,
                removed.file,
                removed.status,
                removed.last_active,
            )
        };

        let (tab_id, editor, file, status, last_active) = extracted;
        let editor_id = editor.entity_id();
        let zoom = editor.read(cx).zoom;

        // Detach old window GPU textures and window-scoped focus/activation subscriptions.
        editor.update(cx, |e, c| e.detach_from_window(w, c));

        // Transfer draft lease & auto-save attempt state WITHOUT deleting the draft on disk.
        let live_draft = self.recovery.take_live_draft(editor_id);
        let last_auto_attempt = self.last_auto_attempt.remove(&editor_id);

        if let Some(path) = file.path().map(PathBuf::from) {
            self.release_closed_tab_overlay(editor_id, path, cx);
        }

        cx.notify();
        Some(DetachedTab {
            id: tab_id,
            editor,
            file,
            status,
            last_active,
            last_auto_attempt,
            live_draft,
            zoom,
        })
    }

    /// Insert a migrated [`DetachedTab`] at `insert_index` in this window,
    /// re-attaching window subscriptions, draft leases, settings, and workspace overlays.
    pub(crate) fn insert_migrated_tab(
        &mut self,
        payload: DetachedTab,
        insert_index: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let DetachedTab {
            id,
            editor,
            file,
            status,
            last_active,
            last_auto_attempt,
            live_draft,
            zoom,
        } = payload;
        let editor_id = editor.entity_id();
        let subscriptions = Self::attach_editor_subscriptions(&editor, w, cx);
        self.sync_editor_settings_with_zoom(&editor, true, cx);
        editor.update(cx, |e, c| {
            e.zoom = zoom;
            e.install_snapshot(
                self.active_theme.clone(),
                self.font_request.faces.clone(),
                c,
            );
        });
        if let Some(draft) = live_draft {
            self.recovery.install_live_draft(editor_id, draft);
        }
        if let Some(attempt) = last_auto_attempt {
            self.last_auto_attempt.insert(editor_id, attempt);
        }

        if self.vacated_for_drag {
            self.vacated_for_drag = false;
            self.active_tab_id = id;
            self.editor = editor;
            self.file = file;
            self.status = status;
            self.active_editor_subs = subscriptions;
            self.active_slot = 0;
        } else {
            self.leave_tab(w, cx);
            let incoming = Tab {
                id,
                editor,
                file,
                status,
                last_active,
                subscriptions,
            };
            let old_active = self.swap_active(incoming);
            self.tabs.insert(self.active_slot, old_active);
            self.active_slot = insert_index.min(self.tabs.len());
            self.evict_cold_tabs(w, cx);
        }

        if self.file.path().is_some() {
            self.attach_implicit_parent(w, cx);
        }
        self.activate_tab(w, cx);
    }

    pub(crate) fn next_tab(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.vacated_for_drag {
            return;
        }
        self.select_tab((self.active_slot + 1) % (self.tabs.len() + 1), w, cx);
    }

    pub(crate) fn close_tab(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.leave_tab(w, cx);
        let next = if self.tabs.is_empty() {
            self.active_slot = 0;
            let (editor, subscriptions) = self.empty_editor(w, cx);
            self.sync_editor_settings(&editor, cx);
            Tab {
                id: next_tab_id(),
                editor,
                file: FileSession::new(),
                status: String::new(),
                last_active: self.tab_clock,
                subscriptions,
            }
        } else {
            self.active_slot = self.active_slot.min(self.tabs.len() - 1);
            self.tabs.remove(self.active_slot)
        };
        let closed = self.swap_active(next);
        drop(closed.subscriptions);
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

    pub(crate) fn tab_bar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let window_id = window.window_handle().window_id();
        let drag_visual = TabDragController::visual_for_window(cx, window_id);
        let layout_rc = self.tab_bar_layout.clone();
        // Snapshot prior-frame slot geometry before clearing so a floating dragged
        // tab can render above ALL siblings with exact width and zero occlusion.
        let prev_layout = layout_rc.borrow().clone();
        layout_rc.borrow_mut().clear();

        let theme = self.active_theme.clone();
        let strip_bg = rgb(theme.surface_bg.to_u32_rgb());
        let active_bg = rgb(theme.page_bg.to_u32_rgb());
        let hover_bg = rgb(theme.active_item_bg.to_u32_rgb());
        let hover_fg = rgb(theme.active_item_fg.to_u32_rgb());
        let accent = rgb(theme.caret_color.to_u32_rgb());
        let border = rgb(theme.border_color.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let muted = rgb(theme.text_muted.to_u32_rgb());

        let total = self.tab_count();
        let items: Vec<(usize, TabId, String, bool)> = (0..total)
            .map(|i| {
                let (id, file, e) = if i == self.active_slot {
                    (self.active_tab_id, &self.file, &self.editor)
                } else {
                    let tab = &self.tabs[if i > self.active_slot { i - 1 } else { i }];
                    (tab.id, &tab.file, &tab.editor)
                };
                (
                    i,
                    id,
                    name(file, self.new_extension()),
                    e.read(cx).document.is_dirty(),
                )
            })
            .collect();

        // Determine if we can render the dragged tab as a top-layer floating overlay
        // inside `tab-bar-root` (above all sibling tabs so dragging right NEVER hides
        // the dragged tab behind later flex children). Uses the live cursor-locked
        // `float_left_client` coordinate so slot swaps & edge auto-scroll never jump.
        let floating_drag: Option<(String, bool, f32, f32)> = drag_visual.and_then(|v| {
            let (_, _, label, dirty) = items.iter().find(|(_, id, _, _)| *id == v.dragged_tab)?;
            let bar_left = prev_layout.bar_bounds.map_or(0.0, |b| f32::from(b.left()));
            let strip_right = prev_layout
                .scroll_bounds
                .or(prev_layout.bar_bounds)
                .map_or(f32::from(window.viewport_size().width) - 34.0, |b| {
                    f32::from(b.right())
                });
            let slot_w = prev_layout
                .rect_of(v.dragged_tab)
                .map_or(v.tab_width, |r| f32::from(r.size.width))
                .clamp(88.0, 220.0);
            let max_left = (strip_right - bar_left - slot_w).max(0.0);
            let float_left = (v.float_left_client - bar_left).clamp(0.0, max_left);
            Some((label.clone(), *dirty, float_left, slot_w))
        });

        let is_cross_target = drag_visual.is_some_and(|v| v.is_cross_window_target);
        let bar_layout_capture = layout_rc.clone();
        let scroll_layout_capture = layout_rc.clone();

        let strip_children = items.into_iter().map(|(i, tab_id, label, dirty)| {
            let is_active = i == self.active_slot;
            let is_dragged = drag_visual.is_some_and(|v| v.dragged_tab == tab_id);
            let is_floating_placeholder = is_dragged && floating_drag.is_some();
            let show_insert_before = drag_visual
                .is_some_and(|v| !is_dragged && v.is_cross_window_target && v.insert_slot == i);
            let tab_layout_capture = layout_rc.clone();

            div()
                .id(("tab", tab_id.0))
                .relative()
                .h_full()
                .min_w(px(88.))
                .max_w(px(220.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(6.))
                .pl(px(12.))
                .pr(px(8.))
                .bg(if is_floating_placeholder {
                    strip_bg
                } else if is_active || is_dragged {
                    active_bg
                } else {
                    strip_bg
                })
                .text_color(if is_active || is_dragged { fg } else { muted })
                .when(!is_floating_placeholder, |d| {
                    d.border_r_1().border_color(border)
                })
                .when(is_dragged && !is_floating_placeholder, |d| {
                    d.border_1().border_color(accent).shadow_sm()
                })
                .when(!is_active && !is_dragged, |d| {
                    d.hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                })
                .cursor_pointer()
                .text_sm()
                .when(is_active && !is_dragged, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(2.))
                            .bg(accent),
                    )
                })
                .child(
                    gpui::canvas(
                        move |bounds, _, _| {
                            // Slot is never horizontally shifted, so `bounds` always records
                            // the exact unshifted slot geometry cleanly.
                            record_tab_bounds(&tab_layout_capture, tab_id, bounds);
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .when(show_insert_before, |d| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(-1.))
                            .top(px(4.))
                            .bottom(px(4.))
                            .w(px(2.))
                            .rounded_full()
                            .bg(accent),
                    )
                })
                .when(is_floating_placeholder, |d| {
                    // Invisible sizing content keeps the flex slot width identical to
                    // the floating dragged tab so neighbors make room with zero jump.
                    d.opacity(0.)
                        .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                        .when(dirty, |d| {
                            d.child(div().flex_shrink_0().w(px(6.)).h(px(6.)))
                        })
                        .child(div().flex_shrink_0().w(px(18.)).h(px(18.)))
                })
                .when(!is_floating_placeholder, |d| {
                    d.child(div().flex_1().min_w_0().truncate().child(label))
                        .when(dirty, |d| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .w(px(6.))
                                    .h(px(6.))
                                    .rounded_full()
                                    .bg(accent),
                            )
                        })
                        .child(
                            div()
                                .id(("close-tab", tab_id.0))
                                .flex_shrink_0()
                                .w(px(18.))
                                .h(px(18.))
                                .rounded_sm()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .line_height(px(12.))
                                .pb(px(1.))
                                .text_color(muted)
                                .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, w, c| {
                                    c.stop_propagation();
                                    if let Some(idx) = this.index_of_tab_id(tab_id) {
                                        if idx != this.active_slot {
                                            this.select_tab(idx, w, c);
                                        }
                                        this.navigate(Navigation::Close, w, c);
                                    }
                                }))
                                .child("×"),
                        )
                })
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, w, c| {
                        let tab_saving = this.is_tab_saving(tab_id);
                        let active_saving = this.saving.contains_key(&this.editor.entity_id());
                        let busy =
                            this.busy || tab_saving || (i != this.active_slot && active_saving);
                        let tab_count = this.tab_count();
                        let tab_rect = this.tab_bar_layout.borrow().rect_of(tab_id);
                        TabDragController::begin_press(
                            w.window_handle().window_id(),
                            tab_id,
                            i,
                            event.position,
                            busy,
                            tab_count,
                            tab_rect,
                            w,
                            c,
                        );
                    }),
                )
                .on_click(cx.listener(move |this, _, w, c| {
                    if !TabDragController::is_dragging(c)
                        && let Some(idx) = this.index_of_tab_id(tab_id)
                    {
                        this.select_tab(idx, w, c);
                    }
                }))
        });

        div()
            .id("tab-bar-root")
            .relative()
            .flex()
            .items_center()
            .h(px(33.))
            .w_full()
            .bg(strip_bg)
            .text_color(fg)
            .border_b_1()
            .border_color(if is_cross_target { accent } else { border })
            .child(
                gpui::canvas(
                    move |bounds, _, _| {
                        bar_layout_capture.borrow_mut().bar_bounds = Some(bounds);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(
                // Non-scrolling viewport wrapper captures exact visible strip bounds
                // (`scroll_bounds`) immune to `tab_scroll_handle`'s negative scroll offset.
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(
                        gpui::canvas(
                            move |bounds, _, _| {
                                scroll_layout_capture.borrow_mut().scroll_bounds = Some(bounds);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .child(
                        div()
                            .id("tabs")
                            .relative()
                            .size_full()
                            .flex()
                            .items_center()
                            .overflow_x_scroll()
                            .track_scroll(&self.tab_scroll_handle)
                            .children(strip_children),
                    ),
            )
            .when_some(floating_drag, |d, (label, dirty, float_left, slot_w)| {
                // Top-layer floating dragged tab rendered after the tab strip so it
                // always floats smoothly above all sibling tabs in both directions,
                // while remaining underneath the fixed right-side '+' button area.
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px(float_left))
                        .w(px(slot_w))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .pl(px(12.))
                        .pr(px(8.))
                        .bg(active_bg)
                        .text_color(fg)
                        .text_sm()
                        .border_1()
                        .border_color(accent)
                        .shadow_md()
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .h(px(2.))
                                .bg(accent),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .when(dirty, |d| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .w(px(6.))
                                    .h(px(6.))
                                    .rounded_full()
                                    .bg(accent),
                            )
                        })
                        .child(
                            div()
                                .flex_shrink_0()
                                .w(px(18.))
                                .h(px(18.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .line_height(px(12.))
                                .pb(px(1.))
                                .text_color(muted)
                                .child("×"),
                        ),
                )
            })
            .child(
                // Fixed right-side '+' button area: strictly centered horizontally & vertically
                // inside the 33px tab strip and always reachable even when many tabs scroll.
                div()
                    .relative()
                    .flex_shrink_0()
                    .h_full()
                    .px(px(4.))
                    .bg(strip_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_l_1()
                    .border_color(border)
                    .child(
                        div()
                            .id("add-tab")
                            .role(gpui::Role::Button)
                            .aria_label("新建标签")
                            .w(px(24.))
                            .h(px(24.))
                            .rounded_sm()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(muted)
                            .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                            .on_click(
                                cx.listener(|this, _, w, c| this.navigate(Navigation::New, w, c)),
                            )
                            .child(
                                // Crisp optically centered geometric plus icon avoids font
                                // baseline drift inside a fixed 24x24 hit target.
                                div()
                                    .relative()
                                    .w(px(10.))
                                    .h(px(10.))
                                    .child(
                                        div()
                                            .absolute()
                                            .left(px(0.))
                                            .right(px(0.))
                                            .top(px(4.25))
                                            .h(px(1.5))
                                            .rounded_full()
                                            .bg(fg),
                                    )
                                    .child(
                                        div()
                                            .absolute()
                                            .top(px(0.))
                                            .bottom(px(0.))
                                            .left(px(4.25))
                                            .w(px(1.5))
                                            .rounded_full()
                                            .bg(fg),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }
}

fn record_tab_bounds(
    layout: &std::rc::Rc<std::cell::RefCell<TabBarLayout>>,
    id: TabId,
    bounds: Bounds<gpui::Pixels>,
) {
    let mut guard = layout.borrow_mut();
    if let Some(existing) = guard.tabs.iter_mut().find(|(tid, _)| *tid == id) {
        existing.1 = bounds;
    } else {
        guard.tabs.push((id, bounds));
    }
}
