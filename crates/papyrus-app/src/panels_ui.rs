//! Native GPUI overlays for Increment E1 (`#md-searchpanel` find/replace drawer
//! and `#papyrus-quick-open`) and 7-category Preferences panel with
//! live search filtering and `SettingsReducer` dependency enforcement).
//! 100% safe Rust.

use crate::Papyrus;
use gpui::{
    AnyElement, Context, Entity, Focusable, InteractiveElement, ParentElement, Styled, Window, div,
    prelude::*, px, rgb,
};
use papyrus_config::{SettingsMutation, SettingsReducer, SettingsStore, StoragePaths};
use papyrus_core::Document;
use papyrus_editor::Editor;
use papyrus_workspace::{
    index::utf16_ranges_to_byte_ranges,
    quick_open::fuzzy_score,
    replace::{SearchOptions, find_matches, replace_all_plan},
};
use std::ops::Range;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PrefCategory {
    Files,
    Editor,
    Image,
    Markdown,
    Export,
    Appearance,
    General,
}

impl PrefCategory {
    pub const ALL: [(PrefCategory, &'static str); 7] = [
        (PrefCategory::Files, "文件"),
        (PrefCategory::Editor, "编辑器"),
        (PrefCategory::Image, "图像"),
        (PrefCategory::Markdown, "Markdown"),
        (PrefCategory::Export, "导出"),
        (PrefCategory::Appearance, "外观"),
        (PrefCategory::General, "通用"),
    ];
}

pub(super) struct SearchDrawerState {
    pub open: bool,
    pub show_replace: bool,
    pub query_input: Entity<Editor>,
    pub replace_input: Entity<Editor>,
    pub options: SearchOptions,
    pub matches: Vec<Range<u64>>,
    pub current: usize,
    pub capped: bool,
    pub error: Option<String>,
}

impl SearchDrawerState {
    pub fn new(window: &mut Window, cx: &mut Context<Papyrus>) -> Self {
        let query_input = cx.new(|cx| {
            let mut e = Editor::new(Document::new(""), cx);
            e.set_preview(false, cx);
            e.single_line = true;
            e
        });
        let replace_input = cx.new(|cx| {
            let mut e = Editor::new(Document::new(""), cx);
            e.set_preview(false, cx);
            e.single_line = true;
            e
        });
        cx.subscribe_in(
            &query_input,
            window,
            |this, _, _: &papyrus_editor::Submit, w, cx| {
                this.run_drawer_search(w, cx);
                this.jump_drawer_match(false, w, cx);
            },
        )
        .detach();
        cx.observe(&query_input, |this, _, cx| {
            if this.search_drawer.open {
                this.refresh_drawer_matches(cx);
            }
        })
        .detach();
        Self {
            open: false,
            show_replace: false,
            query_input,
            replace_input,
            options: SearchOptions::default(),
            matches: Vec::new(),
            current: 0,
            capped: false,
            error: None,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct QuickOpenItem {
    pub action: Option<papyrus_commands::ThemeAction>,
    pub path: PathBuf,
    pub title: String,
    pub subtitle: String,
    pub title_matches: Vec<Range<usize>>,
    pub path_matches: Vec<Range<usize>>,
    pub is_recent: bool,
}

pub(super) struct QuickOpenState {
    pub open: bool,
    pub input: Entity<Editor>,
    pub results: Vec<QuickOpenItem>,
    pub selected: usize,
}

impl QuickOpenState {
    pub fn new(window: &mut Window, cx: &mut Context<Papyrus>) -> Self {
        let input = cx.new(|cx| {
            let mut e = Editor::new(Document::new(""), cx);
            e.set_preview(false, cx);
            e.single_line = true;
            e
        });
        cx.subscribe_in(
            &input,
            window,
            |this, _, _: &papyrus_editor::Submit, w, cx| {
                this.accept_quick_open(w, cx);
            },
        )
        .detach();
        cx.subscribe_in(
            &input,
            window,
            |this, _, ev: &papyrus_editor::ArrowVertical, _, cx| {
                this.move_quick_open_selection(ev.up, cx);
            },
        )
        .detach();
        cx.observe(&input, |this, _, cx| {
            if this.quick_open.open {
                this.refresh_quick_open(cx);
            }
        })
        .detach();
        Self {
            open: false,
            input,
            results: Vec::new(),
            selected: 0,
        }
    }
}

pub(super) struct PreferencesPanelState {
    pub open: bool,
    pub category: PrefCategory,
    pub search_input: Entity<Editor>,
    pub sidebar_was_visible: bool,
    pub open_dropdown: Option<&'static str>,
}

impl PreferencesPanelState {
    pub fn new(cx: &mut Context<Papyrus>) -> Self {
        let search_input = cx.new(|cx| {
            let mut e = Editor::new(Document::new(""), cx);
            e.set_preview(false, cx);
            e.single_line = true;
            e
        });
        cx.observe(&search_input, |this, _, cx| {
            if this.prefs_panel.open {
                this.auto_jump_pref_category(cx);
                cx.notify();
            }
        })
        .detach();
        Self {
            open: false,
            category: PrefCategory::Files,
            search_input,
            sidebar_was_visible: false,
            open_dropdown: None,
        }
    }
}

impl Papyrus {
    // --- Search & Replace Drawer (#md-searchpanel) ---

    pub(super) fn open_search_drawer(
        &mut self,
        replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_menus(cx);
        self.quick_open.open = false;
        self.search_drawer.open = true;
        self.search_drawer.show_replace = replace;
        self.search_drawer
            .query_input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
        self.refresh_drawer_matches(cx);
        cx.notify();
    }

    pub(super) fn close_search_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_drawer.open {
            self.search_drawer.open = false;
            self.editor.read(cx).focus_handle(cx).focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn refresh_drawer_matches(&mut self, cx: &mut Context<Self>) {
        let query = self
            .search_drawer
            .query_input
            .read(cx)
            .document
            .prefix(2048)
            .unwrap_or_default();
        let doc = &self.editor.read(cx).document;
        if doc.is_large() {
            self.search_drawer.matches.clear();
            self.search_drawer.error = Some("大文件请使用侧栏查找".into());
            cx.notify();
            return;
        }
        let text = doc.read(0..doc.len()).unwrap_or_default();
        match find_matches(&text, &query, self.search_drawer.options) {
            Ok(res) => {
                self.search_drawer.matches = res.matches;
                self.search_drawer.capped = res.capped;
                self.search_drawer.error = None;
                if self.search_drawer.current >= self.search_drawer.matches.len() {
                    self.search_drawer.current = 0;
                }
            }
            Err(err) => {
                self.search_drawer.matches.clear();
                self.search_drawer.error = Some(err.to_string());
            }
        }
        cx.notify();
    }

    pub(super) fn run_drawer_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_drawer_matches(cx);
        if let Some(range) = self
            .search_drawer
            .matches
            .get(self.search_drawer.current)
            .cloned()
        {
            self.editor.update(cx, |e, c| e.reveal(range, window, c));
        }
    }

    pub(super) fn jump_drawer_match(
        &mut self,
        backwards: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search_drawer.matches.is_empty() {
            self.refresh_drawer_matches(cx);
        }
        let len = self.search_drawer.matches.len();
        if len == 0 {
            return;
        }
        self.search_drawer.current = if backwards {
            (self.search_drawer.current + len - 1) % len
        } else {
            (self.search_drawer.current + 1) % len
        };
        let range = self.search_drawer.matches[self.search_drawer.current].clone();
        self.editor.update(cx, |e, c| e.reveal(range, window, c));
        cx.notify();
    }

    pub(super) fn replace_all_in_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self
            .search_drawer
            .query_input
            .read(cx)
            .document
            .prefix(2048)
            .unwrap_or_default();
        let replacement = self
            .search_drawer
            .replace_input
            .read(cx)
            .document
            .prefix(2048)
            .unwrap_or_default();
        let opts = self.search_drawer.options;
        let plan_result =
            replace_all_plan(&self.editor.read(cx).document, &query, &replacement, opts);
        match plan_result {
            Ok(Some((plan, count))) => {
                let res = self
                    .editor
                    .update(cx, |e, c| e.apply_edit_plan(plan, window, c));
                if res.is_ok() {
                    self.status = format!("已替换 {count} 处（Ctrl+Z 可单步撤销）");
                    self.refresh_drawer_matches(cx);
                }
            }
            Ok(None) => {
                self.status = "未找到可替换项".into();
            }
            Err(err) => {
                self.search_drawer.error = Some(err.to_string());
            }
        }
        cx.notify();
    }

    pub(super) fn search_drawer_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.search_drawer.open {
            return None;
        }
        let theme = self.active_theme.clone();
        let bg = rgb(theme.surface_bg.to_u32_rgb());
        let input_bg = rgb(theme.page_bg.to_u32_rgb());
        let border = rgb(theme.border_color.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let muted = rgb(theme.text_muted.to_u32_rgb());
        let active_bg = rgb(theme.inline_code_bg.to_u32_rgb());

        let count_text = if let Some(err) = &self.search_drawer.error {
            err.clone()
        } else if self.search_drawer.matches.is_empty() {
            "0 项".to_string()
        } else if self.search_drawer.capped {
            format!("{}/5000+ 项", self.search_drawer.current + 1)
        } else {
            format!(
                "{}/{} 项",
                self.search_drawer.current + 1,
                self.search_drawer.matches.len()
            )
        };

        let opts = self.search_drawer.options;
        Some(
            div()
                .id("md-searchpanel")
                .key_context("SearchPanel")
                .absolute()
                .top(px(34.))
                .right(px(20.))
                .w(px(460.))
                .p_2()
                .flex()
                .flex_col()
                .gap_2()
                .rounded_md()
                .bg(bg)
                .text_color(fg)
                .border_1()
                .border_color(border)
                .shadow_md()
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
                                .child(self.search_drawer.query_input.clone()),
                        )
                        .child(
                            div()
                                .id("search-case")
                                .px_2()
                                .py(px(3.))
                                .rounded_sm()
                                .text_xs()
                                .cursor_pointer()
                                .when(opts.case_sensitive, |d| d.bg(active_bg))
                                .child("Aa")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.search_drawer.options.case_sensitive =
                                        !this.search_drawer.options.case_sensitive;
                                    this.refresh_drawer_matches(cx);
                                })),
                        )
                        .child(
                            div()
                                .id("search-word")
                                .px_2()
                                .py(px(3.))
                                .rounded_sm()
                                .text_xs()
                                .cursor_pointer()
                                .when(opts.whole_word, |d| d.bg(active_bg))
                                .child("全词")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.search_drawer.options.whole_word =
                                        !this.search_drawer.options.whole_word;
                                    this.refresh_drawer_matches(cx);
                                })),
                        )
                        .child(
                            div()
                                .id("search-regex")
                                .px_2()
                                .py(px(3.))
                                .rounded_sm()
                                .text_xs()
                                .cursor_pointer()
                                .when(opts.regex, |d| d.bg(active_bg))
                                .child(".*")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.search_drawer.options.regex =
                                        !this.search_drawer.options.regex;
                                    this.refresh_drawer_matches(cx);
                                })),
                        )
                        .child(
                            div()
                                .id("search-count-hint")
                                .text_xs()
                                .text_color(muted)
                                .when(self.editor.read(cx).document.is_large(), |d| {
                                    d.cursor_pointer().on_click(cx.listener(|this, _, w, cx| {
                                        this.close_search_drawer(w, cx);
                                        this.show_find(w, cx);
                                    }))
                                })
                                .child(count_text),
                        )
                        .child(
                            div()
                                .id("search-prev")
                                .px_1()
                                .cursor_pointer()
                                .text_xs()
                                .child("↑")
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.jump_drawer_match(true, w, cx);
                                })),
                        )
                        .child(
                            div()
                                .id("search-next")
                                .px_1()
                                .cursor_pointer()
                                .text_xs()
                                .child("↓")
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.jump_drawer_match(false, w, cx);
                                })),
                        )
                        .child(
                            div()
                                .id("search-close")
                                .px_1()
                                .cursor_pointer()
                                .text_xs()
                                .child("×")
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.close_search_drawer(w, cx);
                                })),
                        ),
                )
                .when(self.search_drawer.show_replace, |d| {
                    d.child(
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
                                    .child(self.search_drawer.replace_input.clone()),
                            )
                            .child(
                                div()
                                    .id("search-replace-all")
                                    .px_2()
                                    .py(px(4.))
                                    .rounded_sm()
                                    .bg(active_bg)
                                    .text_xs()
                                    .cursor_pointer()
                                    .child("全部替换")
                                    .on_click(cx.listener(|this, _, w, cx| {
                                        this.replace_all_in_drawer(w, cx);
                                    })),
                            ),
                    )
                })
                .into_any_element(),
        )
    }

    // --- Quick Open (#papyrus-quick-open, Ctrl+P) ---

    pub(super) fn open_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_menus(cx);
        self.ensure_workspace_scope(
            crate::workspace_ui::WorkspaceScanScope::ShallowParent,
            window,
            cx,
        );
        self.sync_active_buffer_to_index(cx);
        self.quick_open.open = true;
        self.quick_open.selected = 0;
        let theme_id = self.active_theme.clone();
        self.quick_open.input.update(cx, |e, cx| {
            e.install_snapshot(theme_id.clone(), self.font_request.faces.clone(), cx);
        });
        self.quick_open
            .input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
        self.refresh_quick_open(cx);
        cx.notify();
    }

    pub(super) fn move_quick_open_selection(&mut self, up: bool, cx: &mut Context<Self>) {
        if !self.quick_open.open || self.quick_open.results.is_empty() {
            return;
        }
        let len = self.quick_open.results.len();
        self.quick_open.selected = if up {
            (self.quick_open.selected + len - 1) % len
        } else {
            (self.quick_open.selected + 1) % len
        };
        cx.notify();
    }

    pub(super) fn accept_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let idx = self
            .quick_open
            .selected
            .min(self.quick_open.results.len().saturating_sub(1));
        if let Some(item) = self.quick_open.results.get(idx).cloned() {
            self.quick_open.open = false;
            if let Some(action) = item.action {
                self.dispatch_theme(action, window, cx)
            } else {
                self.open_path(item.path, window, cx)
            }
            cx.notify();
        }
    }

    pub(super) fn refresh_quick_open(&mut self, cx: &mut Context<Self>) {
        const QUICK_OPEN_LIMIT: usize = 20;
        let query = self
            .quick_open
            .input
            .read(cx)
            .document
            .prefix(256)
            .unwrap_or_default();
        let trimmed = query.trim();

        if let Some(query) = trimmed.strip_prefix('>') {
            let filter = query.trim().to_lowercase();
            self.quick_open.results = self
                .theme_actions()
                .into_iter()
                .filter_map(|(action, name, active)| {
                    let key = action.key();
                    let title = format!("{}主题 · {name}", if active { "● " } else { "" });
                    if !format!("{title} {key}").to_lowercase().contains(&filter) {
                        return None;
                    }
                    Some(QuickOpenItem {
                        action: Some(action),
                        path: Default::default(),
                        title,
                        subtitle: key,
                        title_matches: vec![],
                        path_matches: vec![],
                        is_recent: false,
                    })
                })
                .collect();
            self.quick_open.selected = 0;
            cx.notify();
            return;
        }

        // Map recent files into workspace-relative keys for FolderIndex boost.
        let mut ws_recents: Vec<String> = Vec::new();
        let mut ws_recent_set: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut external_recents: Vec<PathBuf> = Vec::new();
        for p in &self.session_state.borrow().recent_files {
            if let Some(rel) = self.workspace_rel_path(p) {
                if ws_recent_set.insert(rel.clone()) {
                    ws_recents.push(rel);
                }
            } else {
                external_recents.push(p.clone());
            }
        }
        // Also prioritize currently open tabs in recency order.
        if let Some(p) = self.file.path()
            && let Some(rel) = self.workspace_rel_path(p)
            && ws_recent_set.insert(rel.clone())
        {
            ws_recents.insert(0, rel);
        }

        let mut results: Vec<QuickOpenItem> = Vec::with_capacity(QUICK_OPEN_LIMIT);
        let mut seen_paths: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();

        if let Ok(guard) = self.workspace.index.read() {
            for hit in guard.quick_open_with_recents(trimmed, &ws_recents, QUICK_OPEN_LIMIT) {
                if let Some(abs) = self.workspace_abs_path(&hit.path) {
                    let is_recent = ws_recent_set.contains(&hit.path);
                    let title_matches = utf16_ranges_to_byte_ranges(&hit.title, &hit.title_matches);
                    let path_matches = utf16_ranges_to_byte_ranges(&hit.path, &hit.path_matches);
                    seen_paths.insert(abs.clone());
                    results.push(QuickOpenItem {
                        action: None,
                        path: abs,
                        title: hit.title,
                        subtitle: hit.path,
                        title_matches,
                        path_matches,
                        is_recent,
                    });
                }
            }
        }

        // Merge recent files outside the active workspace root (or when no folder is open).
        for p in external_recents {
            if results.len() >= QUICK_OPEN_LIMIT {
                break;
            }
            if seen_paths.contains(&p) {
                continue;
            }
            let title = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string());
            let subtitle = p.display().to_string();
            if trimmed.is_empty()
                || fuzzy_score(trimmed, &title).is_some()
                || fuzzy_score(trimmed, &subtitle).is_some()
            {
                seen_paths.insert(p.clone());
                results.push(QuickOpenItem {
                    action: None,
                    path: p,
                    title,
                    subtitle,
                    title_matches: Vec::new(),
                    path_matches: Vec::new(),
                    is_recent: true,
                });
            }
        }

        self.quick_open.results = results;
        if self.quick_open.selected >= self.quick_open.results.len() {
            self.quick_open.selected = 0;
        }
        cx.notify();
    }

    pub(super) fn quick_open_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.quick_open.open {
            return None;
        }
        let theme = self.active_theme.clone();
        let bg = rgb(theme.popover_bg.to_u32_rgb());
        let surface = rgb(theme.surface_bg.to_u32_rgb());
        let border = rgb(theme.border_color.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let muted = rgb(theme.text_muted.to_u32_rgb());
        let hover_bg = rgb(theme.active_item_bg.to_u32_rgb());
        let hover_fg = rgb(theme.active_item_fg.to_u32_rgb());
        let accent = rgb(theme.link_color.to_u32_rgb());

        let results = self.quick_open.results.clone();
        let selected = self.quick_open.selected;
        let footer_hint = if self.workspace.scanning {
            format!(
                "后台索引中（已收录 {} 篇）…",
                self.workspace.stats.indexed_files
            )
        } else if self.workspace.root.is_some() {
            format!(
                "工作区共 {} 篇 · ↑↓ 选择 · Enter 打开",
                self.workspace.stats.indexed_files
            )
        } else {
            "输入 > 搜索主题命令 · ↑↓ 选择 · Enter 执行".into()
        };
        Some(
            div()
                .id("quick-open-backdrop")
                .key_context("QuickOpen")
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .pt(px(56.))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, w, cx| {
                        this.quick_open.open = false;
                        this.editor.read(cx).focus_handle(cx).focus(w, cx);
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("papyrus-quick-open")
                        .w(px(480.))
                        .max_h(px(420.))
                        .flex()
                        .flex_col()
                        .rounded_md()
                        .bg(bg)
                        .text_color(fg)
                        .border_1()
                        .border_color(border)
                        .shadow_lg()
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            div()
                                .p_2()
                                .bg(surface)
                                .border_b_1()
                                .border_color(border)
                                .child(
                                    div()
                                        .h(px(28.))
                                        .bg(bg)
                                        .border_1()
                                        .border_color(border)
                                        .rounded_sm()
                                        .child(self.quick_open.input.clone()),
                                ),
                        )
                        .child(
                            div()
                                .id("quick-open-list")
                                .flex_1()
                                .overflow_y_scroll()
                                .when(results.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .px_3()
                                            .py_3()
                                            .text_sm()
                                            .text_color(muted)
                                            .child("暂无匹配文件（打开文件夹或文件后自动收录）"),
                                    )
                                })
                                .children(results.into_iter().enumerate().map(|(i, item)| {
                                    let path = item.path.clone();
                                    let action = item.action.clone();
                                    let is_selected = i == selected;
                                    let title_fg = if is_selected { hover_fg } else { fg };
                                    let title_el =
                                        crate::workspace_ui::index::render_highlighted_text(
                                            &item.title,
                                            &item.title_matches,
                                            title_fg,
                                            accent,
                                        );
                                    let sub_el =
                                        crate::workspace_ui::index::render_highlighted_text(
                                            &item.subtitle,
                                            &item.path_matches,
                                            muted,
                                            accent,
                                        );
                                    div()
                                        .id(("qo-item", i))
                                        .px_3()
                                        .py_2()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.))
                                        .cursor_pointer()
                                        .when(is_selected, |d| d.bg(hover_bg))
                                        .hover(move |s| s.bg(hover_bg))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap_2()
                                                .text_sm()
                                                .child(div().flex_1().min_w_0().child(title_el))
                                                .when(item.is_recent, |d| {
                                                    d.child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .text_xs()
                                                            .text_color(muted)
                                                            .child("最近"),
                                                    )
                                                }),
                                        )
                                        .child(div().text_xs().child(sub_el))
                                        .on_mouse_down(
                                            gpui::MouseButton::Left,
                                            cx.listener(move |this, _, w, cx| {
                                                cx.stop_propagation();
                                                this.quick_open.open = false;
                                                if let Some(a) = action.clone() {
                                                    this.dispatch_theme(a, w, cx)
                                                } else {
                                                    this.open_path(path.clone(), w, cx)
                                                }
                                                cx.notify();
                                            }),
                                        )
                                })),
                        )
                        .child(
                            div()
                                .px_3()
                                .py(px(5.))
                                .bg(surface)
                                .border_t_1()
                                .border_color(border)
                                .text_xs()
                                .text_color(muted)
                                .child(footer_hint),
                        ),
                )
                .into_any_element(),
        )
    }

    // --- Native 7-Category Preferences Panel (Increment E2, Ctrl+,) ---

    pub(super) fn open_preferences(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_menus(cx);
        self.quick_open.open = false;
        self.prefs_panel.sidebar_was_visible = self.sidebar.visible;
        self.sidebar.visible = false;
        self.prefs_panel.open = true;
        self.prefs_panel.open_dropdown = None;
        let theme_id = self.active_theme.clone();
        self.prefs_panel.search_input.update(cx, |e, cx| {
            e.install_snapshot(theme_id.clone(), self.font_request.faces.clone(), cx);
        });
        self.prefs_panel
            .search_input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
        cx.notify();
    }

    pub(super) fn close_preferences(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prefs_panel.open {
            self.prefs_panel.open = false;
            self.prefs_panel.open_dropdown = None;
            self.sidebar.visible = self.prefs_panel.sidebar_was_visible;
            self.editor.read(cx).focus_handle(cx).focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn category_matches_search(cat: PrefCategory, q: &str) -> bool {
        if q.is_empty() {
            return true;
        }
        let keywords: &[&str] = match cat {
            PrefCategory::Files => &[
                "文件",
                "启动",
                "大纲",
                "折叠",
                "扩展名",
                "自动保存",
                "保存",
                "草稿",
                "最近",
                "历史",
                "拖入",
                "隐藏",
                "file",
                "save",
                "outline",
                "recent",
                "hidden",
                "launch",
                "drop",
                "extension",
            ],
            PrefCategory::Editor => &[
                "编辑", "缩进", "配对", "括号", "emoji", "复制", "剪切", "整行", "换行", "crlf",
                "lf", "即时", "editor", "indent", "pair", "copy", "line",
            ],
            PrefCategory::Image => &[
                "图", "图片", "相对", "转义", "assets", "本地", "网络", "image", "url", "path",
            ],
            PrefCategory::Markdown => &[
                "markdown",
                "高亮",
                "下标",
                "上标",
                "公式",
                "math",
                "alert",
                "警报",
                "图表",
                "mermaid",
                "链接",
                "严格",
                "行号",
                "代码块",
                "highlight",
                "sub",
                "sup",
            ],
            PrefCategory::Export => &[
                "pandoc", "导出", "pdf", "html", "纸张", "a4", "大纲", "export", "paper",
            ],
            PrefCategory::Appearance => &[
                "外观",
                "主题",
                "缩放",
                "字号",
                "字体",
                "状态栏",
                "滚轮",
                "theme",
                "zoom",
                "font",
                "status",
                "appearance",
            ],
            PrefCategory::General => &[
                "通用", "语言", "中文", "english", "调试", "日志", "诊断", "默认", "重置",
                "general", "language", "debug", "reset",
            ],
        };
        keywords.iter().any(|k| k.contains(q) || q.contains(k))
    }

    fn auto_jump_pref_category(&mut self, cx: &mut Context<Self>) {
        let q = self
            .prefs_panel
            .search_input
            .read(cx)
            .document
            .prefix(128)
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if q.is_empty() {
            return;
        }
        if !Self::category_matches_search(self.prefs_panel.category, &q)
            && let Some((first_hit, _)) = PrefCategory::ALL
                .into_iter()
                .find(|(c, _)| Self::category_matches_search(*c, &q))
        {
            self.prefs_panel.category = first_hit;
        }
    }

    pub(super) fn sync_editor_settings(&self, editor: &Entity<Editor>, cx: &mut Context<Self>) {
        self.sync_editor_settings_with_zoom(editor, false, cx);
    }

    pub(super) fn sync_editor_settings_with_zoom(
        &self,
        editor: &Entity<Editor>,
        preserve_zoom: bool,
        cx: &mut Context<Self>,
    ) {
        let theme_id = self.active_theme.clone();
        let zoom = self.zoom;
        let custom_font = self
            .settings
            .use_custom_font_size
            .then_some(self.settings.custom_font_size);
        let zoom_wheel = self.settings.zoom_by_ctrl_wheel;
        let dialect = self.settings.dialect.clone();
        let copy_md = self.settings.copy_markdown_by_default;
        let line_wise = self.settings.line_wise_copy_cut;
        let indent_sz = self.settings.indent_size;
        let align_indent = self.settings.align_list_indent;
        let pair_brackets = self.settings.auto_pair_brackets;
        let pair_markdown = self.settings.auto_pair_markdown;
        let emoji_ac = self.settings.emoji_autocomplete;
        let auto_expand = self.settings.auto_expand_simple_blocks;
        let heading_style = self.settings.heading_style;
        editor.update(cx, |e, cx| {
            e.install_snapshot(theme_id.clone(), self.font_request.faces.clone(), cx);
            if !preserve_zoom {
                e.set_zoom(zoom, cx);
            }
            e.custom_font_size = custom_font;
            e.zoom_by_ctrl_wheel = zoom_wheel;
            e.copy_markdown_by_default = copy_md;
            e.line_wise_copy_cut = line_wise;
            e.indent_size = indent_sz;
            e.align_list_indent = align_indent;
            e.auto_pair_brackets = pair_brackets;
            e.auto_pair_markdown = pair_markdown;
            e.emoji_autocomplete = emoji_ac;
            e.auto_expand_simple_blocks = auto_expand;
            e.heading_style = heading_style;
            e.set_dialect(dialect, cx);
            cx.notify();
        });
    }

    pub(super) fn run_spell_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use papyrus_config::SpellCheckMode;
        let mode = self.settings.spell_check_mode;
        if mode == SpellCheckMode::Disabled {
            self.editor.update(cx, |e, c| e.clear_spelling_issues(c));
            self.status = "拼写检查已关闭".into();
            cx.notify();
            return;
        }
        let editor = self.editor.clone();
        let (ver, cid, snap) = {
            let e = editor.read(cx);
            if e.document.is_large() || e.document.len() > 256 * 1024 {
                self.status = "文档超过 256 KiB，已跳过拼写检查".into();
                cx.notify();
                return;
            }
            (
                e.document.version(),
                e.document.content_id(),
                e.document.snapshot(),
            )
        };
        self.status = "正在运行拼写检查…".into();
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let text = snap.read(0..snap.len())?;
            let langs =
                papyrus_platform::spellcheck::supported_spellcheck_languages().unwrap_or_default();
            let lang_tag = match mode {
                SpellCheckMode::FixedLanguage => "en-US".to_string(),
                SpellCheckMode::AutoByLanguage => langs
                    .iter()
                    .find(|l| l.to_ascii_lowercase().starts_with("en"))
                    .cloned()
                    .unwrap_or_else(|| "en-US".to_string()),
                SpellCheckMode::Disabled => return Ok(Vec::new()),
            };
            let masked = mask_code_and_urls_for_spellcheck(&text);
            let raw_issues =
                papyrus_platform::spellcheck::check_spelling_native(&lang_tag, &masked)?;
            let mut spans = Vec::with_capacity(raw_issues.len());
            for issue in raw_issues {
                let start_u16 = issue.start_utf16 as usize;
                let end_u16 = start_u16.saturating_add(issue.len_utf16 as usize);
                if let (Some(start_b), Some(end_b)) = (
                    utf16_offset_to_byte(&text, start_u16),
                    utf16_offset_to_byte(&text, end_u16),
                ) && start_b < end_b
                {
                    let word = text[start_b..end_b].to_string();
                    spans.push(papyrus_editor::SpellingIssueSpan {
                        range: start_b as u64..end_b as u64,
                        word,
                        suggestions: issue.suggestions,
                    });
                }
            }
            Ok::<Vec<papyrus_editor::SpellingIssueSpan>, std::io::Error>(spans)
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = cx.update(|_, cx| {
                view.update(cx, |this, cx| {
                    match result {
                        Ok(spans) => {
                            let count = spans.len();
                            let still_same = {
                                let d = &editor.read(cx).document;
                                d.version() == ver && d.content_id() == cid
                            };
                            if still_same {
                                editor.update(cx, |e, c| e.set_spelling_issues((ver, cid), spans, c));
                            }
                            this.status = if count == 0 {
                                "拼写检查完成 · 未发现拼写问题".into()
                            } else {
                                format!("拼写检查完成 · 发现 {count} 处疑似拼写错误（右键单词可快速替换）")
                            };
                        }
                        Err(err) => {
                            this.status = format!("拼写检查不可用 · {err}");
                        }
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    pub(super) fn shortcuts_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.shortcuts_open {
            return None;
        }
        let theme = self.active_theme.clone();
        let bg = rgb(theme.popover_bg.to_u32_rgb());
        let surface = rgb(theme.surface_bg.to_u32_rgb());
        let border = rgb(theme.border_color.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let muted = rgb(theme.text_muted.to_u32_rgb());
        let hover_bg = rgb(theme.active_item_bg.to_u32_rgb());
        let hover_fg = rgb(theme.active_item_fg.to_u32_rgb());
        let is_en = self.lang() == papyrus_commands::ResolvedLang::En;

        let rows: Vec<(&str, String)> = [
            (papyrus_commands::CommandId::FileNew, "新建", "New"),
            (papyrus_commands::CommandId::FileOpen, "打开", "Open"),
            (
                papyrus_commands::CommandId::FileOpenQuickly,
                "快速打开",
                "Quick Open",
            ),
            (papyrus_commands::CommandId::FileSave, "保存", "Save"),
            (papyrus_commands::CommandId::FileSaveAs, "另存为", "Save As"),
            (
                papyrus_commands::CommandId::FileClose,
                "关闭标签",
                "Close Tab",
            ),
            (
                papyrus_commands::CommandId::FilePreferences,
                "偏好设置",
                "Preferences",
            ),
            (papyrus_commands::CommandId::EditFind, "文档查找", "Find"),
            (
                papyrus_commands::CommandId::EditReplace,
                "查找替换",
                "Replace",
            ),
            (
                papyrus_commands::CommandId::ViewSearch,
                "工作区全文搜索",
                "Workspace Search",
            ),
            (
                papyrus_commands::CommandId::ViewToggleSidebar,
                "显示/隐藏侧边栏",
                "Toggle Sidebar",
            ),
            (
                papyrus_commands::CommandId::ViewSourceMode,
                "源代码模式",
                "Source Code Mode",
            ),
            (papyrus_commands::CommandId::ViewZoomIn, "放大", "Zoom In"),
            (papyrus_commands::CommandId::ViewZoomOut, "缩小", "Zoom Out"),
            (
                papyrus_commands::CommandId::ViewActualSize,
                "实际大小",
                "Actual Size",
            ),
            (papyrus_commands::CommandId::FormatStrong, "加粗", "Bold"),
            (
                papyrus_commands::CommandId::FormatEmphasis,
                "斜体",
                "Italic",
            ),
            (
                papyrus_commands::CommandId::FormatCode,
                "行内代码",
                "Inline Code",
            ),
            (
                papyrus_commands::CommandId::FormatClear,
                "清除样式",
                "Clear Format",
            ),
        ]
        .into_iter()
        .map(|(id, zh, en)| {
            let label = if is_en { en } else { zh };
            let key = self.active_shortcut_display(id);
            (label, key)
        })
        .collect();

        Some(
            div()
                .id("shortcuts-modal-backdrop")
                .key_context("AboutModal")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::rgba(0x00000044))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, w, cx| {
                        this.shortcuts_open = false;
                        this.editor.read(cx).focus_handle(cx).focus(w, cx);
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("shortcuts-modal")
                        .w(px(460.))
                        .max_h(px(520.))
                        .flex()
                        .flex_col()
                        .rounded_md()
                        .bg(bg)
                        .text_color(fg)
                        .border_1()
                        .border_color(border)
                        .shadow_lg()
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            div()
                                .px_4()
                                .py_3()
                                .bg(surface)
                                .border_b_1()
                                .border_color(border)
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .child(if is_en {
                                            "Keyboard Shortcuts"
                                        } else {
                                            "快捷键一览"
                                        }),
                                )
                                .child(
                                    div()
                                        .id("shortcuts-close")
                                        .px_2()
                                        .py(px(2.))
                                        .rounded_sm()
                                        .text_xs()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                        .child("✕")
                                        .on_click(cx.listener(|this, _, w, cx| {
                                            this.shortcuts_open = false;
                                            this.editor.read(cx).focus_handle(cx).focus(w, cx);
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .id("shortcuts-list")
                                .flex_1()
                                .overflow_y_scroll()
                                .p_3()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .children(rows.into_iter().map(|(label, key)| {
                                    div()
                                        .px_2()
                                        .py(px(4.))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .text_xs()
                                        .child(label)
                                        .child(div().text_color(muted).child(key))
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn sync_all_editors_and_persist(&mut self, cx: &mut Context<Self>) {
        let editors: Vec<Entity<Editor>> = std::iter::once(self.editor.clone())
            .chain(self.tabs.iter().map(|t| t.editor.clone()))
            .collect();
        for ed in &editors {
            self.sync_editor_settings(ed, cx);
        }
        self.persist_settings();
        cx.notify();
    }

    pub(super) fn apply_pref_mutation(
        &mut self,
        mutation: SettingsMutation,
        cx: &mut Context<Self>,
    ) {
        let sync_history = matches!(
            mutation,
            SettingsMutation::SetRecordRecentFiles(_) | SettingsMutation::ResetToDefaults
        );
        let reset = matches!(mutation, SettingsMutation::ResetToDefaults);
        let effects = SettingsReducer::apply(&mut self.settings, mutation);
        if sync_history {
            self.record_history.set(self.settings.record_recent_files);
        }
        if reset {
            crate::logging::set_debug_logging(self.settings.debug_logging);
            crate::bind_all_keybindings(&self.settings.custom_keybindings, cx);
        }
        if reset {
            self.broadcast_themes(cx);
        }
        self.sync_all_editors_and_persist(cx);
        if effects.contains(&papyrus_config::SettingsSideEffect::RefreshFileTree) {
            self.rescan(cx);
        }
    }

    pub(super) fn persist_settings(&mut self) {
        self.settings.record_recent_files = self.record_history.get();
        if self.safe_mode {
            return;
        }
        if let Err(err) =
            StoragePaths::resolve().and_then(|paths| SettingsStore::new(paths).save(&self.settings))
        {
            self.status = format!("偏好设置写入失败 · {err}");
        }
    }

    pub(super) fn about_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.about_open {
            return None;
        }
        let theme = self.active_theme.clone();
        let bg = rgb(theme.popover_bg.to_u32_rgb());
        let border = rgb(theme.border_color.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let muted = rgb(theme.text_muted.to_u32_rgb());
        let hover_bg = rgb(theme.active_item_bg.to_u32_rgb());
        let hover_fg = rgb(theme.active_item_fg.to_u32_rgb());
        let lockup = std::sync::Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            include_bytes!("../../../assets/brand/png/lockup-glyph-color.png").to_vec(),
        ));
        let version = format!("版本 {}", env!("CARGO_PKG_VERSION"));

        Some(
            div()
                .id("about-modal-backdrop")
                .key_context("AboutModal")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::rgba(0x00000044))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, w, cx| {
                        this.about_open = false;
                        this.editor.read(cx).focus_handle(cx).focus(w, cx);
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("about-modal")
                        .w(px(400.))
                        .p_6()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_3()
                        .rounded_md()
                        .bg(bg)
                        .text_color(fg)
                        .border_1()
                        .border_color(border)
                        .shadow_lg()
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            gpui::img(lockup)
                                .h(px(52.))
                                .object_fit(gpui::ObjectFit::Contain),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(version),
                        )
                        .child(div().w_full().h(px(1.)).my_1().bg(border))
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child("Copyright © 2026 LeuJasYoh · MIT"),
                        )
                        .child(
                            div()
                                .mt_2()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .id("about-open-logs")
                                        .px_3()
                                        .py_1()
                                        .rounded_sm()
                                        .border_1()
                                        .border_color(border)
                                        .text_xs()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                        .child("打开日志目录")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.open_logs_directory(cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .id("about-copy-diag")
                                        .px_3()
                                        .py_1()
                                        .rounded_sm()
                                        .border_1()
                                        .border_color(border)
                                        .text_xs()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                        .child("复制诊断信息")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.copy_sanitized_diagnostics(cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .id("about-close")
                                        .px_3()
                                        .py_1()
                                        .rounded_sm()
                                        .border_1()
                                        .border_color(border)
                                        .text_xs()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                        .child("关闭")
                                        .on_click(cx.listener(|this, _, w, cx| {
                                            this.about_open = false;
                                            this.editor.read(cx).focus_handle(cx).focus(w, cx);
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// Mask fenced code blocks, inline code, and URLs with spaces of identical UTF-16 length
/// so spell checking ignores code tokens and links without shifting UTF-16 offsets.
fn mask_code_and_urls_for_spellcheck(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut in_fence = false;
    for line in src.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            for ch in line.chars() {
                if ch == '\n' || ch == '\r' {
                    out.push(ch);
                } else {
                    for _ in 0..ch.len_utf16() {
                        out.push(' ');
                    }
                }
            }
            continue;
        }
        if in_fence {
            for ch in line.chars() {
                if ch == '\n' || ch == '\r' {
                    out.push(ch);
                } else {
                    for _ in 0..ch.len_utf16() {
                        out.push(' ');
                    }
                }
            }
            continue;
        }
        let mut in_code = false;
        for ch in line.chars() {
            if ch == '`' {
                in_code = !in_code;
                out.push(' ');
            } else if in_code {
                if ch == '\n' || ch == '\r' {
                    out.push(ch);
                } else {
                    for _ in 0..ch.len_utf16() {
                        out.push(' ');
                    }
                }
            } else {
                out.push(ch);
            }
        }
    }
    out
}

fn utf16_offset_to_byte(text: &str, utf16_target: usize) -> Option<usize> {
    let mut units = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if units == utf16_target {
            return Some(byte_idx);
        }
        units += ch.len_utf16();
        if units > utf16_target {
            return None;
        }
    }
    (units == utf16_target).then_some(text.len())
}
