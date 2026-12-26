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
    quick_open::{QuickOpenCandidate, rank_candidates},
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

pub(super) struct QuickOpenState {
    pub open: bool,
    pub input: Entity<Editor>,
    pub results: Vec<QuickOpenCandidate>,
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
                if let Some(first) = this.quick_open.results.first().cloned() {
                    this.quick_open.open = false;
                    this.open_path(first.path, w, cx);
                    cx.notify();
                }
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
        let theme = papyrus_theme::preset(self.active_theme);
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
                        .child(div().text_xs().text_color(muted).child(count_text))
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
        self.quick_open.open = true;
        self.quick_open
            .input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
        self.refresh_quick_open(cx);
        cx.notify();
    }

    pub(super) fn refresh_quick_open(&mut self, cx: &mut Context<Self>) {
        let query = self
            .quick_open
            .input
            .read(cx)
            .document
            .prefix(256)
            .unwrap_or_default();
        let mut pool: Vec<(PathBuf, String)> = Vec::new();
        for p in &self.session_state.recent_files {
            let label = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string());
            pool.push((p.clone(), label));
        }
        for (_, entry) in &self.sidebar.entries {
            if !entry.directory && !pool.iter().any(|(p, _)| p == &entry.path) {
                let label = entry
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| entry.path.display().to_string());
                pool.push((entry.path.clone(), label));
            }
        }
        self.quick_open.results = rank_candidates(&query, &pool, 12);
        cx.notify();
    }

    pub(super) fn quick_open_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.quick_open.open {
            return None;
        }
        let theme = papyrus_theme::preset(self.active_theme);
        let bg = rgb(theme.page_bg.to_u32_rgb());
        let surface = rgb(theme.surface_bg.to_u32_rgb());
        let border = rgb(theme.border_color.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let muted = rgb(theme.text_muted.to_u32_rgb());
        let hover_bg = rgb(theme.inline_code_bg.to_u32_rgb());

        let results = self.quick_open.results.clone();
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
                        .w(px(420.))
                        .max_h(px(380.))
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
                                    let sub = item.path.display().to_string();
                                    div()
                                        .id(("qo-item", i))
                                        .px_3()
                                        .py_2()
                                        .flex()
                                        .flex_col()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg))
                                        .child(div().text_sm().child(item.display))
                                        .child(
                                            div().text_xs().text_color(muted).truncate().child(sub),
                                        )
                                        .on_mouse_down(
                                            gpui::MouseButton::Left,
                                            cx.listener(move |this, _, w, cx| {
                                                cx.stop_propagation();
                                                this.quick_open.open = false;
                                                this.open_path(path.clone(), w, cx);
                                                cx.notify();
                                            }),
                                        )
                                })),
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
        let theme_id = self.active_theme;
        self.prefs_panel.search_input.update(cx, |e, cx| {
            e.set_theme(theme_id, cx);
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
        let theme_id = self.active_theme;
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
        editor.update(cx, |e, cx| {
            e.set_theme(theme_id, cx);
            e.set_zoom(zoom, cx);
            e.custom_font_size = custom_font;
            e.zoom_by_ctrl_wheel = zoom_wheel;
            e.copy_markdown_by_default = copy_md;
            e.line_wise_copy_cut = line_wise;
            e.indent_size = indent_sz;
            e.set_dialect(dialect, cx);
            cx.notify();
        });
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
        let _effects = SettingsReducer::apply(&mut self.settings, mutation);
        self.sync_all_editors_and_persist(cx);
    }

    pub(super) fn persist_settings(&self) {
        if let Ok(paths) = StoragePaths::resolve() {
            let _ = SettingsStore::new(paths).save(&self.settings);
        }
    }

    pub(super) fn about_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.about_open {
            return None;
        }
        let theme = papyrus_theme::preset(self.active_theme);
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
                                .child("Copyright © 2026 LeuJasYoh"),
                        )
                        .child(div().text_xs().text_color(muted).child("MIT 许可协议"))
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .text_center()
                                .child("隐私说明：零遥测 · 不上传任何文档 · 配置与日志仅存本地"),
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
