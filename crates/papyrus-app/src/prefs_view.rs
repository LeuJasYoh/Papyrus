//! Native GPUI 7-category Preferences overlay with a clean two-column layout
//! top-bar + borderless sidebar + two-column airy form + live search filter.
//! 100% safe Rust.

use crate::Papyrus;
use crate::panels_ui::PrefCategory;
use gpui::{
    AnyElement, Context, Focusable, InteractiveElement, ParentElement, SharedString, Styled,
    Window, div, prelude::*, px, rgb,
};
use papyrus_config::{
    DefaultLineEnding, DropAction, ImageInsertAction, SettingsMutation, StartupAction, UiLanguage,
};
use papyrus_core::Document;
use papyrus_theme::{ThemeId, ViewZoom};

impl Papyrus {
    pub(super) fn preferences_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.prefs_panel.open {
            return None;
        }
        let theme = papyrus_theme::preset(self.active_theme);
        let is_dark = theme.is_dark;

        // Derive all Preferences surface tokens from the active Papyrus theme
        // so all 5 themes remain visually unified and quiet.
        let header_bg = rgb(theme.page_bg.to_u32_rgb());
        let canvas_bg = rgb(theme.surface_bg.to_u32_rgb());
        let input_bg = rgb(theme.popover_bg.to_u32_rgb());
        let btn_bg = rgb(theme.page_bg.to_u32_rgb());
        let border = rgb(theme.border_color.to_u32_rgb());
        let header_border = rgb(theme.border_color.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let muted = rgb(theme.text_muted.to_u32_rgb());
        let hover_bg = rgb(theme.active_item_bg.to_u32_rgb());
        let nav_active_bg = rgb(theme.active_item_bg.to_u32_rgb());
        let nav_active_fg = rgb(theme.active_item_fg.to_u32_rgb());
        let check_blue = rgb(theme.link_color.to_u32_rgb());
        let check_fg = rgb(if is_dark {
            theme.page_bg.to_u32_rgb()
        } else {
            theme.popover_bg.to_u32_rgb()
        });
        let search_border = rgb(theme.link_color.to_u32_rgb());

        let cat = self.prefs_panel.category;
        let open_dd = self.prefs_panel.open_dropdown;
        let search_q = self
            .prefs_panel
            .search_input
            .read(cx)
            .document
            .prefix(128)
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();

        type ClickCb = Box<dyn Fn(&mut Papyrus, &mut Window, &mut Context<Papyrus>)>;

        // Crisp Windows-blue checkbox row.
        let check_row = |id: &'static str,
                         label: &'static str,
                         checked: bool,
                         disabled: bool,
                         on_click: ClickCb|
         -> AnyElement {
            div()
                .id(id)
                .py(px(3.))
                .flex()
                .items_center()
                .gap_2()
                .text_sm()
                .text_color(if disabled { muted } else { fg })
                .when(!disabled, |d| {
                    d.cursor_pointer()
                        .on_click(cx.listener(move |this, _, w, c| {
                            this.prefs_panel.open_dropdown = None;
                            on_click(this, w, c);
                        }))
                })
                .child(
                    div()
                        .w(px(15.))
                        .h(px(15.))
                        .rounded(px(3.))
                        .border_1()
                        .border_color(if checked && !disabled {
                            check_blue
                        } else {
                            border
                        })
                        .bg(if checked && !disabled {
                            check_blue
                        } else if disabled && checked {
                            hover_bg
                        } else {
                            input_bg
                        })
                        .text_color(if disabled { muted } else { check_fg })
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .child(if checked { "✓" } else { "" }),
                )
                .child(SharedString::from(label))
                .into_any_element()
        };

        // Clean rectangular outline button (matching "恢复未保存的草稿" / "清除历史文件记录").
        let action_btn = |id: &'static str, label: &'static str, on_click: ClickCb| -> AnyElement {
            div()
                .id(id)
                .px_3()
                .py(px(5.))
                .bg(btn_bg)
                .border_1()
                .border_color(border)
                .rounded(px(2.))
                .text_xs()
                .text_color(fg)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .child(SharedString::from(label))
                .on_click(cx.listener(move |this, _, w, c| {
                    this.prefs_panel.open_dropdown = None;
                    on_click(this, w, c);
                }))
                .into_any_element()
        };

        // Native-feeling dropdown select control with inline expandable option list.
        let select_box = |dd_id: &'static str,
                          current_label: &'static str,
                          options: Vec<(&'static str, bool, ClickCb)>|
         -> AnyElement {
            let is_open = open_dd == Some(dd_id);
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .id(dd_id)
                        .h(px(28.))
                        .w_full()
                        .px_2()
                        .bg(input_bg)
                        .border_1()
                        .border_color(if is_open { search_border } else { border })
                        .rounded(px(2.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .text_color(fg)
                        .cursor_pointer()
                        .hover(move |s| s.border_color(search_border))
                        .on_click(cx.listener(move |this, _, _, c| {
                            this.prefs_panel.open_dropdown =
                                if this.prefs_panel.open_dropdown == Some(dd_id) {
                                    None
                                } else {
                                    Some(dd_id)
                                };
                            c.notify();
                        }))
                        .child(SharedString::from(current_label))
                        .child(
                            div()
                                .text_color(muted)
                                .child(if is_open { "⌃" } else { "⌄" }),
                        ),
                )
                .when(is_open, |d| {
                    d.child(
                        div()
                            .mt(px(2.))
                            .w_full()
                            .bg(input_bg)
                            .border_1()
                            .border_color(border)
                            .rounded(px(2.))
                            .shadow_sm()
                            .py_1()
                            .children(options.into_iter().enumerate().map(
                                |(idx, (opt_label, is_sel, cb))| {
                                    div()
                                        .id((dd_id, idx + 1))
                                        .px_2()
                                        .py(px(5.))
                                        .text_xs()
                                        .cursor_pointer()
                                        .text_color(if is_sel { check_fg } else { fg })
                                        .when(is_sel, |d| d.bg(check_blue))
                                        .when(!is_sel, |d| d.hover(move |s| s.bg(hover_bg)))
                                        .child(SharedString::from(opt_label))
                                        .on_click(cx.listener(move |this, _, w, c| {
                                            this.prefs_panel.open_dropdown = None;
                                            cb(this, w, c);
                                        }))
                                },
                            )),
                    )
                })
                .into_any_element()
        };

        // Helper for two-column drop-action sub-row ("当拖入文件夹时  [在 Papyrus 中打开 ⌄]").
        let labeled_select = |row_label: &'static str, select_el: AnyElement| -> AnyElement {
            div()
                .flex()
                .items_start()
                .gap_3()
                .child(
                    div()
                        .w(px(164.))
                        .flex_none()
                        .pt(px(5.))
                        .text_xs()
                        .text_color(fg)
                        .child(SharedString::from(row_label)),
                )
                .child(div().flex_1().child(select_el))
                .into_any_element()
        };

        // Clean two-column section (no heavy horizontal border lines; live search filter).
        let make_section = |title: &'static str,
                            keywords: &'static str,
                            hint: Option<&'static str>,
                            controls: Vec<AnyElement>|
         -> Option<AnyElement> {
            let matched = search_q.is_empty()
                || title.to_ascii_lowercase().contains(&search_q)
                || keywords.to_ascii_lowercase().contains(&search_q)
                || hint.is_some_and(|h| h.to_ascii_lowercase().contains(&search_q));
            if !matched {
                return None;
            }
            let highlight = !search_q.is_empty();
            Some(
                div()
                    .mb_7()
                    .flex()
                    .items_start()
                    .gap_6()
                    .when(highlight, |d| {
                        d.pl_2().border_l_2().border_color(check_blue)
                    })
                    .child(
                        div()
                            .w(px(196.))
                            .flex_none()
                            .pt(px(3.))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(fg)
                                    .child(SharedString::from(title)),
                            )
                            .when_some(hint, |d, h| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(SharedString::from(h)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .max_w(px(480.))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .children(controls),
                    )
                    .into_any_element(),
            )
        };

        let drop_label = |a: DropAction| match a {
            DropAction::OpenInCurrentWindow => "在 Papyrus 中打开",
            DropAction::OpenInNewWindow => "在新窗口中打开",
            DropAction::InsertLink => "插入文件 / 文件夹链接",
        };

        let cat_title = PrefCategory::ALL
            .into_iter()
            .find(|(c, _)| *c == cat)
            .map_or("偏好设置", |(_, label)| label);

        let sections: Vec<AnyElement> = match cat {
            PrefCategory::Files => {
                let launch_label = match self.settings.startup_action {
                    StartupAction::OpenNewBlank => "打开新文件",
                    StartupAction::RestoreLastClosed => "重新打开上次使用的文件和目录",
                    StartupAction::OpenLastFile => "打开上次关闭的文件",
                    StartupAction::OpenCustomFolder => "打开指定目录",
                };
                let ext_label = match self.settings.default_file_extension.as_str() {
                    "markdown" => "Markdown (.markdown)",
                    "txt" => "纯文本 (.txt)",
                    _ => "Markdown (.md)",
                };
                [
                    make_section(
                        "启动选项",
                        "launch startup 打开新文件 恢复上次 指定目录",
                        None,
                        vec![select_box(
                            "dd-launch",
                            launch_label,
                            vec![
                                (
                                    "打开新文件",
                                    self.settings.startup_action == StartupAction::OpenNewBlank,
                                    Box::new(|this, _, c| {
                                        this.settings.startup_action = StartupAction::OpenNewBlank;
                                        this.persist_settings();
                                        c.notify();
                                    }),
                                ),
                                (
                                    "重新打开上次使用的文件和目录",
                                    self.settings.startup_action
                                        == StartupAction::RestoreLastClosed,
                                    Box::new(|this, _, c| {
                                        this.settings.startup_action =
                                            StartupAction::RestoreLastClosed;
                                        this.persist_settings();
                                        c.notify();
                                    }),
                                ),
                                (
                                    "打开上次关闭的文件",
                                    self.settings.startup_action == StartupAction::OpenLastFile,
                                    Box::new(|this, _, c| {
                                        this.settings.startup_action = StartupAction::OpenLastFile;
                                        this.persist_settings();
                                        c.notify();
                                    }),
                                ),
                                (
                                    "打开指定目录",
                                    self.settings.startup_action == StartupAction::OpenCustomFolder,
                                    Box::new(|this, _, c| {
                                        this.settings.startup_action =
                                            StartupAction::OpenCustomFolder;
                                        this.persist_settings();
                                        c.notify();
                                    }),
                                ),
                            ],
                        )]
                        .into_iter()
                        .chain(self.settings.is_startup_folder_visible().then(|| {
                            let label = self
                                .settings
                                .startup_folder
                                .as_deref()
                                .filter(|s| !s.is_empty())
                                .unwrap_or("尚未选择目录")
                                .to_string();
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .text_xs()
                                        .text_color(muted)
                                        .truncate()
                                        .child(label),
                                )
                                .child(action_btn(
                                    "pref-pick-startup-folder",
                                    "选择目录…",
                                    Box::new(|this, w, c| this.choose_startup_folder_dialog(w, c)),
                                ))
                                .into_any_element()
                        }))
                        .collect(),
                    ),
                    make_section(
                        "大纲",
                        "outline 折叠 展开 侧边栏 大纲视图",
                        None,
                        vec![check_row(
                            "pref-outline-collapse",
                            "允许折叠和展开侧边栏的大纲视图",
                            self.settings.outline_collapsible,
                            false,
                            Box::new(|this, _, c| {
                                this.settings.outline_collapsible =
                                    !this.settings.outline_collapsible;
                                this.persist_settings();
                                c.notify();
                            }),
                        )],
                    ),
                    make_section(
                        "默认文件类型 / 扩展名",
                        "extension md markdown txt 扩展名 文件类型",
                        None,
                        vec![select_box(
                            "dd-ext",
                            ext_label,
                            vec![
                                (
                                    "Markdown (.md)",
                                    self.settings.default_file_extension == "md",
                                    Box::new(|this, _, c| {
                                        this.settings.default_file_extension = "md".into();
                                        this.persist_settings();
                                        c.notify();
                                    }),
                                ),
                                (
                                    "Markdown (.markdown)",
                                    self.settings.default_file_extension == "markdown",
                                    Box::new(|this, _, c| {
                                        this.settings.default_file_extension = "markdown".into();
                                        this.persist_settings();
                                        c.notify();
                                    }),
                                ),
                                (
                                    "纯文本 (.txt)",
                                    self.settings.default_file_extension == "txt",
                                    Box::new(|this, _, c| {
                                        this.settings.default_file_extension = "txt".into();
                                        this.persist_settings();
                                        c.notify();
                                    }),
                                ),
                            ],
                        )],
                    ),
                    make_section(
                        "保存 & 恢复",
                        "save auto recover 自动保存 切换文件 草稿",
                        None,
                        vec![
                            check_row(
                                "pref-auto-save",
                                "自动保存",
                                self.settings.auto_save_enabled,
                                false,
                                Box::new(|this, _, c| {
                                    let next = !this.settings.auto_save_enabled;
                                    this.apply_pref_mutation(
                                        SettingsMutation::SetAutoSave(next),
                                        c,
                                    );
                                }),
                            ),
                            check_row(
                                "pref-save-on-switch",
                                "切换文件时自动保存对上个文件的更改",
                                self.settings.save_on_switch,
                                self.settings.is_save_on_switch_disabled(),
                                Box::new(|this, _, c| {
                                    let next = !this.settings.save_on_switch;
                                    this.apply_pref_mutation(
                                        SettingsMutation::SetSaveOnSwitch(next),
                                        c,
                                    );
                                }),
                            ),
                            div()
                                .pt_1()
                                .flex()
                                .child(action_btn(
                                    "pref-recover-drafts",
                                    "恢复未保存的草稿",
                                    Box::new(|this, w, c| {
 this.close_preferences(w,c);
 this.recover_drafts(w,c);
                                    }),
                                ))
                                .into_any_element(),
                        ],
                    ),
                    make_section(
                        "最近使用的目录",
                        "recent history 历史文件 清除历史",
                        None,
                        vec![
                            check_row(
                                "pref-recent-files",
                                "记录历史文件和文件夹",
                                self.record_history.get(),
                                false,
                                Box::new(|this, _, c| {
                                    let next = !this.record_history.get();
 this.record_history.set(next);
                                    this.apply_pref_mutation(
                                        SettingsMutation::SetRecordRecentFiles(next),
                                        c,
                                    );
                                    if !next {
                                        this.clear_history();
                                    }
                                }),
                            ),
                            div()
                                .pt_1()
                                .flex()
                                .child(action_btn(
                                    "pref-clear-recent",
                                    "清除历史文件记录",
                                    Box::new(|this, _, c| {
                                        this.clear_history();
                                        c.notify();
                                    }),
                                ))
                                .into_any_element(),
                        ],
                    ),
                    make_section(
                        "当拖入文件/文件夹至窗口时",
                        "drop 拖入 文件夹 markdown 导入",
                        None,
                        vec![
                            labeled_select(
                                "当拖入文件夹时",
                                select_box(
                                    "dd-drop-folder",
                                    drop_label(self.settings.drop_folder_action),
                                    vec![
                                        (
                                            "在新窗口中打开",
                                            self.settings.drop_folder_action
                                                == DropAction::OpenInNewWindow,
                                            Box::new(|this, _, c| {
                                                this.settings.drop_folder_action =
                                                    DropAction::OpenInNewWindow;
                                                this.persist_settings();
                                                c.notify();
                                            }),
                                        ),
                                        (
                                            "在 Papyrus 中打开",
                                            self.settings.drop_folder_action
                                                == DropAction::OpenInCurrentWindow,
                                            Box::new(|this, _, c| {
                                                this.settings.drop_folder_action =
                                                    DropAction::OpenInCurrentWindow;
                                                this.persist_settings();
                                                c.notify();
                                            }),
                                        ),
                                        (
                                            "插入文件 / 文件夹链接",
                                            self.settings.drop_folder_action
                                                == DropAction::InsertLink,
                                            Box::new(|this, _, c| {
                                                this.settings.drop_folder_action =
                                                    DropAction::InsertLink;
                                                this.persist_settings();
                                                c.notify();
                                            }),
                                        ),
                                    ],
                                ),
                            ),
                            labeled_select(
                                "当拖入 Markdown 文件时",
                                select_box(
                                    "dd-drop-md",
                                    drop_label(self.settings.drop_file_action),
                                    vec![
                                        (
                                            "在 Papyrus 中打开",
                                            self.settings.drop_file_action
                                                == DropAction::OpenInCurrentWindow,
                                            Box::new(|this, _, c| {
                                                this.settings.drop_file_action =
                                                    DropAction::OpenInCurrentWindow;
                                                this.persist_settings();
                                                c.notify();
                                            }),
                                        ),
                                        (
                                            "在新窗口中打开",
                                            self.settings.drop_file_action
                                                == DropAction::OpenInNewWindow,
                                            Box::new(|this, _, c| {
                                                this.settings.drop_file_action =
                                                    DropAction::OpenInNewWindow;
                                                this.persist_settings();
                                                c.notify();
                                            }),
                                        ),
                                        (
                                            "插入文件 / 文件夹链接",
                                            self.settings.drop_file_action
                                                == DropAction::InsertLink,
                                            Box::new(|this, _, c| {
                                                this.settings.drop_file_action =
                                                    DropAction::InsertLink;
                                                this.persist_settings();
                                                c.notify();
                                            }),
                                        ),
                                    ],
                                ),
                            ),
                        ],
                    ),
                    make_section(
                        "文件树 / 文件库",
                        "hidden 隐藏文件 文件树 文件库",
                        None,
                        vec![check_row(
                            "pref-hidden-files",
                            "显示隐藏的文件夹 / 文件",
                            self.settings.show_hidden_files,
                            false,
                            Box::new(|this, _, c| {
                                let next = !this.settings.show_hidden_files;
                                this.apply_pref_mutation(
                                    SettingsMutation::SetShowHiddenFiles(next),
                                    c,
                                );
                            }),
                        )],
                    ),
                ]
                .into_iter()
                .flatten()
                .collect()
            }
            PrefCategory::Editor => {
                let indent_label = if self.settings.indent_size == 4 {
                    "4 个空格"
                } else {
                    "2 个空格"
                };
                let eol_label = match self.settings.default_line_ending {
                    DefaultLineEnding::Crlf => "CRLF (Windows 风格)",
                    DefaultLineEnding::Lf => "LF (Unix 风格)",
                };
                [
                    make_section(
                        "默认缩进",
                        "indent 缩进 空格 列表缩进",
                        Some("应用于菜单栏或快捷键生成的引用和列表"),
                        vec![
                            select_box(
                                "dd-indent",
                                indent_label,
                                vec![
                                    (
                                        "2 个空格",
                                        self.settings.indent_size == 2,
                                        Box::new(|this, _, c| {
                                            this.settings.indent_size = 2;
                                            this.sync_all_editors_and_persist(c);
                                        }),
                                    ),
                                    (
                                        "4 个空格",
                                        self.settings.indent_size == 4,
                                        Box::new(|this, _, c| {
                                            this.settings.indent_size = 4;
                                            this.sync_all_editors_and_persist(c);
                                        }),
                                    ),
                                ],
                            ),
                            check_row(
                                "pref-align-indent",
                                "对齐缩进",
                                self.settings.align_list_indent,
                                false,
                                Box::new(|this, _, c| {
                                    this.settings.align_list_indent =
                                        !this.settings.align_list_indent;
                                    this.persist_settings();
                                    c.notify();
                                }),
                            ),
                        ],
                    ),
                    make_section(
                        "使用成对的符号",
                        "pair bracket quote emoji 括号 引号 配对 自动补全",
                        None,
                        vec![
                            check_row(
                                "pref-auto-pair",
                                "匹配括号和引号",
                                self.settings.auto_pair_brackets,
                                false,
                                Box::new(|this, _, c| {
                                    this.settings.auto_pair_brackets =
                                        !this.settings.auto_pair_brackets;
                                    this.sync_all_editors_and_persist(c);
                                }),
                            ),
                            check_row(
                                "pref-auto-pair-md",
                                "匹配 Markdown 字符",
                                self.settings.auto_pair_markdown,
                                false,
                                Box::new(|this, _, c| {
                                    this.settings.auto_pair_markdown =
                                        !this.settings.auto_pair_markdown;
                                    this.sync_all_editors_and_persist(c);
                                }),
                            ),
                            check_row(
                                "pref-emoji-ac",
                                "开启 Emoji 自动补全（例：:smile:）",
                                self.settings.emoji_autocomplete,
                                false,
                                Box::new(|this, _, c| {
                                    this.settings.emoji_autocomplete =
                                        !this.settings.emoji_autocomplete;
                                    this.persist_settings();
                                    c.notify();
                                }),
                            ),
                        ],
                    ),
                    make_section(
                        "即时渲染",
                        "live rendering 源码 块元素 聚焦",
                        None,
                        vec![check_row(
                            "pref-expand-simple",
                            "显示当前块元素的 Markdown 源码（支持标题等块元素）",
                            self.settings.auto_expand_simple_blocks,
                            false,
                            Box::new(|this, _, c| {
                                this.settings.auto_expand_simple_blocks =
                                    !this.settings.auto_expand_simple_blocks;
                                this.persist_settings();
                                c.notify();
                            }),
                        )],
                    ),
                    make_section(
                        "默认复制行为",
                        "copy cut 复制 剪切 整行 markdown",
                        Some("(Ctrl+C)"),
                        vec![
                            check_row(
                                "pref-copy-md",
                                "当复制纯文本时复制 Markdown 源码",
                                self.settings.copy_markdown_by_default,
                                false,
                                Box::new(|this, _, c| {
                                    this.settings.copy_markdown_by_default =
                                        !this.settings.copy_markdown_by_default;
                                    this.sync_all_editors_and_persist(c);
                                }),
                            ),
                            check_row(
                                "pref-line-wise",
                                "复制或剪切时，若无选中文字则复制或剪切光标所在整行",
                                self.settings.line_wise_copy_cut,
                                false,
                                Box::new(|this, _, c| {
                                    this.settings.line_wise_copy_cut =
                                        !this.settings.line_wise_copy_cut;
                                    this.sync_all_editors_and_persist(c);
                                }),
                            ),
                        ],
                    ),
                    make_section(
                        "默认换行符",
                        "line ending crlf lf 换行符",
                        Some("新文件的默认换行符"),
                        vec![select_box(
                            "dd-eol",
                            eol_label,
                            vec![
                                (
                                    "CRLF (Windows 风格)",
                                    self.settings.default_line_ending == DefaultLineEnding::Crlf,
                                    Box::new(|this, _, c| {
                                        this.settings.default_line_ending = DefaultLineEnding::Crlf;
                                        this.persist_settings();
                                        c.notify();
                                    }),
                                ),
                                (
                                    "LF (Unix 风格)",
                                    self.settings.default_line_ending == DefaultLineEnding::Lf,
                                    Box::new(|this, _, c| {
                                        this.settings.default_line_ending = DefaultLineEnding::Lf;
                                        this.persist_settings();
                                        c.notify();
                                    }),
                                ),
                            ],
                        )],
                    ),
                ]
                .into_iter()
                .flatten()
                .collect()
            }
            PrefCategory::Image => {
                let img_action_label = match self.settings.image_insert_action {
                    ImageInsertAction::KeepOriginal => "无特殊操作",
                    ImageInsertAction::CopyToSameDir => "复制图片到当前文件夹 (./)",
                    ImageInsertAction::CopyToAssetsDir => "复制图片到 ./assets 文件夹",
                    ImageInsertAction::CopyToPerFileAssetsDir => {
                        "复制图片到 ./${filename}.assets 文件夹"
                    }
                    ImageInsertAction::CopyToCustomFolder
                    | ImageInsertAction::MoveToCustomFolder => "复制到指定路径",
                };
                [
                    make_section(
                        "插入图片时",
                        "image insert assets 复制 本地 网络 图片",
                        None,
                        vec![
                            select_box(
                                "dd-img-action",
                                img_action_label,
                                vec![
                                    (
                                        "无特殊操作",
                                        self.settings.image_insert_action
                                            == ImageInsertAction::KeepOriginal,
                                        Box::new(|this, _, c| {
                                            this.settings.image_insert_action =
                                                ImageInsertAction::KeepOriginal;
                                            this.persist_settings();
                                            c.notify();
                                        }),
                                    ),
                                    (
                                        "复制图片到当前文件夹 (./)",
                                        self.settings.image_insert_action
                                            == ImageInsertAction::CopyToSameDir,
                                        Box::new(|this, _, c| {
                                            this.settings.image_insert_action =
                                                ImageInsertAction::CopyToSameDir;
                                            this.persist_settings();
                                            c.notify();
                                        }),
                                    ),
                                    (
                                        "复制图片到 ./assets 文件夹",
                                        self.settings.image_insert_action
                                            == ImageInsertAction::CopyToAssetsDir,
                                        Box::new(|this, _, c| {
                                            this.settings.image_insert_action =
                                                ImageInsertAction::CopyToAssetsDir;
                                            this.persist_settings();
                                            c.notify();
                                        }),
                                    ),
                                    (
                                        "复制图片到 ./${filename}.assets 文件夹",
                                        self.settings.image_insert_action
                                            == ImageInsertAction::CopyToPerFileAssetsDir,
                                        Box::new(|this, _, c| {
                                            this.settings.image_insert_action =
                                                ImageInsertAction::CopyToPerFileAssetsDir;
                                            this.persist_settings();
                                            c.notify();
                                        }),
                                    ),
                                ],
                            ),
                            check_row(
                                "pref-img-local",
                                "对本地位置的图片应用上述规则",
                                self.settings.apply_image_rule_to_local,
                                false,
                                Box::new(|this, _, c| {
                                    this.settings.apply_image_rule_to_local =
                                        !this.settings.apply_image_rule_to_local;
                                    this.persist_settings();
                                    c.notify();
                                }),
                            ),
                            check_row(
                                "pref-img-web",
                                "对网络位置的图片应用上述规则",
                                self.settings.apply_image_rule_to_web,
                                false,
                                Box::new(|this, _, c| {
                                    this.settings.apply_image_rule_to_web =
                                        !this.settings.apply_image_rule_to_web;
                                    this.persist_settings();
                                    c.notify();
                                }),
                            ),
                        ],
                    ),
                    make_section(
                        "图片语法偏好",
                        "relative url escape 相对路径 转义",
                        None,
                        vec![
                            check_row(
                                "pref-rel-img",
                                "优先使用相对路径",
                                self.settings.prefer_relative_image_path,
                                false,
                                Box::new(|this, _, c| {
                                    this.settings.prefer_relative_image_path =
                                        !this.settings.prefer_relative_image_path;
                                    this.persist_settings();
                                    c.notify();
                                }),
                            ),
                            check_row(
                                "pref-rel-dot",
                                "为相对路径添加 ./",
                                self.settings.relative_path_with_dot,
                                false,
                                Box::new(|this, _, c| {
                                    this.settings.relative_path_with_dot =
                                        !this.settings.relative_path_with_dot;
                                    this.persist_settings();
                                    c.notify();
                                }),
                            ),
                            check_row(
                                "pref-escape-img",
                                "插入时自动转义图片 URL",
                                self.settings.auto_escape_image_url,
                                false,
                                Box::new(|this, _, c| {
                                    this.settings.auto_escape_image_url =
                                        !this.settings.auto_escape_image_url;
                                    this.persist_settings();
                                    c.notify();
                                }),
                            ),
                        ],
                    ),
                ]
                .into_iter()
                .flatten()
                .collect()
            }
            PrefCategory::Markdown => [
                make_section(
                    "Markdown 扩展语法",
                    "math latex highlight sub sup alert diagram mermaid 链接 公式 高亮 上标 下标 警报 图表",
                    Some("更改后即时生效并重新渲染当前文档"),
                    vec![
                        check_row(
                            "pref-md-autolink",
                            "自动识别链接（例：https://example.com）",
                            self.settings.dialect.enable_auto_link,
                            false,
                            Box::new(|this, _, c| {
                                let mut d = this.settings.dialect.clone();
                                d.enable_auto_link = !d.enable_auto_link;
                                this.apply_pref_mutation(SettingsMutation::SetDialect(d), c);
                            }),
                        ),
                        check_row(
                            "pref-md-math",
                            "内联公式（例：$LaTeX$）",
                            self.settings.dialect.enable_inline_math,
                            false,
                            Box::new(|this, _, c| {
                                let mut d = this.settings.dialect.clone();
                                d.enable_inline_math = !d.enable_inline_math;
                                this.apply_pref_mutation(SettingsMutation::SetDialect(d), c);
                            }),
                        ),
                        check_row(
                            "pref-md-sub",
                            "下标（例：H~2~O）",
                            self.settings.dialect.enable_subscript,
                            false,
                            Box::new(|this, _, c| {
                                let mut d = this.settings.dialect.clone();
                                d.enable_subscript = !d.enable_subscript;
                                this.apply_pref_mutation(SettingsMutation::SetDialect(d), c);
                            }),
                        ),
                        check_row(
                            "pref-md-sup",
                            "上标（例：X^2^）",
                            self.settings.dialect.enable_superscript,
                            false,
                            Box::new(|this, _, c| {
                                let mut d = this.settings.dialect.clone();
                                d.enable_superscript = !d.enable_superscript;
                                this.apply_pref_mutation(SettingsMutation::SetDialect(d), c);
                            }),
                        ),
                        check_row(
                            "pref-md-highlight",
                            "高亮（例：==文本==）",
                            self.settings.dialect.enable_highlight,
                            false,
                            Box::new(|this, _, c| {
                                let mut d = this.settings.dialect.clone();
                                d.enable_highlight = !d.enable_highlight;
                                this.apply_pref_mutation(SettingsMutation::SetDialect(d), c);
                            }),
                        ),
                        check_row(
                            "pref-md-alert",
                            "GitHub 风格警报框（[!NOTE] 等 5 类）",
                            self.settings.dialect.enable_alert,
                            false,
                            Box::new(|this, _, c| {
                                let mut d = this.settings.dialect.clone();
                                d.enable_alert = !d.enable_alert;
                                this.apply_pref_mutation(SettingsMutation::SetDialect(d), c);
                            }),
                        ),
                        check_row(
                            "pref-md-diagram",
                            "图表（内置 8 类 Mermaid 矢量图）",
                            self.settings.dialect.enable_diagram,
                            false,
                            Box::new(|this, _, c| {
                                let mut d = this.settings.dialect.clone();
                                d.enable_diagram = !d.enable_diagram;
                                this.apply_pref_mutation(SettingsMutation::SetDialect(d), c);
                            }),
                        ),
                    ],
                ),
                make_section(
                    "代码块与语法偏好",
                    "code fence strict 行号 自动换行 严格模式 代码块",
                    None,
                    vec![
                        check_row(
                            "pref-md-strict",
                            "严格模式（更严格地遵循 GFM 规范）",
                            self.settings.dialect.strict_mode,
                            false,
                            Box::new(|this, _, c| {
                                let mut d = this.settings.dialect.clone();
                                d.strict_mode = !d.strict_mode;
                                this.apply_pref_mutation(SettingsMutation::SetDialect(d), c);
                            }),
                        ),
                        check_row(
                            "pref-code-linenum",
                            "显示行号",
                            self.settings.dialect.show_code_line_numbers,
                            false,
                            Box::new(|this, _, c| {
                                let mut d = this.settings.dialect.clone();
                                d.show_code_line_numbers = !d.show_code_line_numbers;
                                this.apply_pref_mutation(SettingsMutation::SetDialect(d), c);
                            }),
                        ),
                        check_row(
                            "pref-code-wrap",
                            "代码块自动换行",
                            self.settings.dialect.code_fence_line_wrap,
                            false,
                            Box::new(|this, _, c| {
                                let mut d = this.settings.dialect.clone();
                                d.code_fence_line_wrap = !d.code_fence_line_wrap;
                                this.apply_pref_mutation(SettingsMutation::SetDialect(d), c);
                            }),
                        ),
                    ],
                ),
            ]
            .into_iter()
            .flatten()
            .collect(),
            PrefCategory::Export => {
                let paper_label = if self.settings.export.pdf_paper.eq_ignore_ascii_case("Letter") {
                    "US Letter"
                } else {
                    "A4"
                };
                [
                    make_section(
                        "导出格式",
                        "export pandoc pdf html docx epub 导出",
                        None,
                        vec![
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child("原生内置 HTML、HTML (无样式) 与 PDF 导出；本机安装 Pandoc (≥ 2.0) 后支持 DOCX / EPUB / LaTeX / ODT / RTF 等更多格式。")
                                .into_any_element(),
                        ],
                    ),
                    make_section(
                        "PDF 页面大小",
                        "pdf paper a4 letter 纸张 页面大小",
                        None,
                        vec![select_box(
                            "dd-pdf-paper",
                            paper_label,
                            vec![
                                (
                                    "A4",
                                    self.settings.export.pdf_paper.eq_ignore_ascii_case("A4"),
                                    Box::new(|this, _, c| {
                                        this.settings.export.pdf_paper = "A4".into();
                                        this.persist_settings();
                                        c.notify();
                                    }),
                                ),
                                (
                                    "US Letter",
                                    self.settings.export.pdf_paper.eq_ignore_ascii_case("Letter"),
                                    Box::new(|this, _, c| {
                                        this.settings.export.pdf_paper = "Letter".into();
                                        this.persist_settings();
                                        c.notify();
                                    }),
                                ),
                            ],
                        )],
                    ),
                    make_section(
                        "导出后",
                        "export html sidebar folder 大纲 目录",
                        None,
                        vec![
                            check_row(
                                "pref-export-html-toc",
                                "导出 HTML 时保留大纲侧边栏",
                                self.settings.export.html_include_sidebar,
                                false,
                                Box::new(|this, _, c| {
                                    this.settings.export.html_include_sidebar =
                                        !this.settings.export.html_include_sidebar;
                                    this.persist_settings();
                                    c.notify();
                                }),
                            ),
                            check_row(
                                "pref-export-open-loc",
                                "导出完成后打开导出文件所在目录",
                                self.settings.export.open_export_location,
                                false,
                                Box::new(|this, _, c| {
                                    this.settings.export.open_export_location =
                                        !this.settings.export.open_export_location;
                                    this.persist_settings();
                                    c.notify();
                                }),
                            ),
                        ],
                    ),
                ]
                .into_iter()
                .flatten()
                .collect()
            }
            PrefCategory::Appearance => [
                make_section(
                    "主题",
                    "theme github papyrus tex 主题 浅色 深色",
                    None,
                    vec![
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .children(ThemeId::ALL.into_iter().enumerate().map(|(i, id)| {
                                let active = self.active_theme == id;
                                div()
                                    .id(("pref-theme", i))
                                    .px_3()
                                    .py(px(5.))
                                    .rounded(px(2.))
                                    .border_1()
                                    .border_color(if active { check_blue } else { border })
                                    .bg(if active { check_blue } else { btn_bg })
                                    .text_xs()
                                    .text_color(if active { check_fg } else { fg })
                                    .cursor_pointer()
                                    .when(!active, |d| d.hover(move |s| s.bg(hover_bg)))
                                    .child(SharedString::from(id.display_name_zh()))
                                    .on_click(cx.listener(move |this, _, _, c| {
                                        this.select_theme(id, c);
                                        this.prefs_panel
                                            .search_input
                                            .update(c, |e, cx| e.set_theme(id, cx));
                                    }))
                            }))
                            .into_any_element(),
                    ],
                ),
                make_section(
                    "字体大小",
                    "font size 字号 字体 大小 自定义",
                    None,
                    vec![
                        check_row(
                            "pref-fs-custom-toggle",
                            "使用自定义字体大小",
                            self.settings.use_custom_font_size,
                            false,
                            Box::new(|this, _, c| {
                                this.settings.use_custom_font_size =
                                    !this.settings.use_custom_font_size;
                                this.sync_all_editors_and_persist(c);
                            }),
                        ),
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(self.settings.use_custom_font_size, |d| {
                                d.child(action_btn(
                                    "pref-fs-dec",
                                    "−",
                                    Box::new(|this, _, c| {
                                        this.settings.custom_font_size =
                                            this.settings.custom_font_size.saturating_sub(1).max(9);
                                        this.sync_all_editors_and_persist(c);
                                    }),
                                ))
                                .child(
                                    div()
                                        .px_2()
                                        .text_xs()
                                        .text_color(fg)
                                        .child(format!("{} px", self.settings.custom_font_size)),
                                )
                                .child(action_btn(
                                    "pref-fs-inc",
                                    "+",
                                    Box::new(|this, _, c| {
                                        this.settings.custom_font_size =
                                            (this.settings.custom_font_size + 1).min(24);
                                        this.sync_all_editors_and_persist(c);
                                    }),
                                ))
                            })
                            .into_any_element(),
                    ],
                ),
                make_section(
                    "状态栏 & 缩放",
                    "status bar zoom wheel 状态栏 缩放 滚轮",
                    None,
                    vec![
                        check_row(
                            "pref-status-bar",
                            "显示状态栏",
                            self.settings.show_status_bar,
                            false,
                            Box::new(|this, _, c| {
                                this.settings.show_status_bar = !this.settings.show_status_bar;
                                this.persist_settings();
                                c.notify();
                            }),
                        ),
                        check_row(
                            "pref-zoom-wheel",
                            "按住 Ctrl 时使用鼠标滚轮缩放",
                            self.settings.zoom_by_ctrl_wheel,
                            false,
                            Box::new(|this, _, c| {
                                this.settings.zoom_by_ctrl_wheel =
                                    !this.settings.zoom_by_ctrl_wheel;
                                this.sync_all_editors_and_persist(c);
                            }),
                        ),
                        div()
                            .pt_1()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(action_btn(
                                "pref-zoom-out",
                                "缩小",
                                Box::new(|this, w, c| {
                                    let z = this.zoom.zoom_out();
                                    this.apply_zoom(z, w, c);
                                }),
                            ))
                            .child(
                                div()
                                    .px_2()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(format!("{}%", self.zoom.percent())),
                            )
                            .child(action_btn(
                                "pref-zoom-in",
                                "放大",
                                Box::new(|this, w, c| {
                                    let z = this.zoom.zoom_in();
                                    this.apply_zoom(z, w, c);
                                }),
                            ))
                            .child(action_btn(
                                "pref-zoom-reset",
                                "实际大小",
                                Box::new(|this, w, c| {
                                    this.apply_zoom(ViewZoom::reset(), w, c);
                                }),
                            ))
                            .into_any_element(),
                    ],
                ),
            ]
            .into_iter()
            .flatten()
            .collect(),
            PrefCategory::General => {
                let lang_label = match self.settings.ui_language {
                    UiLanguage::System => "系统语言",
                    UiLanguage::ZhHans => "简体中文",
                    UiLanguage::En => "English",
                };
                [
                    make_section(
                        "语言",
                        "language zh en 中文 english 语言",
                        Some("（重启后生效）"),
                        vec![select_box(
                            "dd-lang",
                            lang_label,
                            vec![
                                (
                                    "系统语言",
                                    self.settings.ui_language == UiLanguage::System,
                                    Box::new(|this, _, c| {
                                        this.apply_pref_mutation(
                                            SettingsMutation::SetUiLanguage(UiLanguage::System),
                                            c,
                                        );
                                    }),
                                ),
                                (
                                    "简体中文",
                                    self.settings.ui_language == UiLanguage::ZhHans,
                                    Box::new(|this, _, c| {
                                        this.apply_pref_mutation(
                                            SettingsMutation::SetUiLanguage(UiLanguage::ZhHans),
                                            c,
                                        );
                                    }),
                                ),
                                (
                                    "English",
                                    self.settings.ui_language == UiLanguage::En,
                                    Box::new(|this, _, c| {
                                        this.apply_pref_mutation(
                                            SettingsMutation::SetUiLanguage(UiLanguage::En),
                                            c,
                                        );
                                    }),
                                ),
                            ],
                        )],
                    ),
                    make_section(
                        "高级设置",
                        "debug log diagnostics reset 调试 日志 诊断 重置 默认",
                        Some("本地运行 · 零遥测"),
                        vec![
                            check_row(
                                "pref-debug-log",
                                "开启调试模式",
                                self.settings.debug_logging,
                                false,
                                Box::new(|this, _, c| {
                                    this.settings.debug_logging = !this.settings.debug_logging;
                                    crate::logging::set_debug_logging(this.settings.debug_logging);
                                    this.persist_settings();
                                    c.notify();
                                }),
                            ),
                            div()
                                .pt_1()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .child(action_btn(
                                    "pref-open-logs",
                                    "打开日志目录",
                                    Box::new(|this, _, c| this.open_logs_directory(c)),
                                ))
                                .child(action_btn(
                                    "pref-copy-diag",
                                    "复制脱敏诊断摘要",
                                    Box::new(|this, _, c| this.copy_sanitized_diagnostics(c)),
                                ))
                                .child(action_btn(
                                    "pref-reset-defaults",
                                    "重置高级设置",
                                    Box::new(|this, w, c| {
                                        this.apply_pref_mutation(
                                            SettingsMutation::ResetToDefaults,
                                            c,
                                        );
                                        this.select_theme(ThemeId::PapyrusTexFl, c);
                                        this.apply_zoom(ViewZoom::reset(), w, c);
                                    }),
                                ))
                                .into_any_element(),
                        ],
                    ),
                ]
                .into_iter()
                .flatten()
                .collect()
            }
        };

        let no_hits = sections.is_empty() && !search_q.is_empty();

        Some(
            div()
                .id("preferences-modal")
                .key_context("Preferences")
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .bg(canvas_bg)
                .text_color(fg)
                // Full-width top header bar ("偏好设置" ... | ×)
                .child(
                    div()
                        .h(px(44.))
                        .w_full()
                        .flex_none()
                        .bg(header_bg)
                        .border_b_1()
                        .border_color(header_border)
                        .pl_6()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_base().text_color(fg).child("偏好设置"))
                        .child(
                            div()
                                .h_full()
                                .flex()
                                .items_center()
                                .child(div().w(px(1.)).h(px(18.)).bg(header_border))
                                .child(
                                    div()
                                        .id("prefs-close")
                                        .w(px(46.))
                                        .h_full()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_base()
                                        .text_color(fg)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg))
                                        .child("✕")
                                        .on_click(cx.listener(|this, _, w, c| {
                                            this.close_preferences(w, c);
                                        })),
                                ),
                        ),
                )
                // Unified borderless body below header
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .bg(canvas_bg)
                        // Left navigation column (no vertical divider line)
                        .child(
                            div()
                                .w(px(236.))
                                .flex_none()
                                .h_full()
                                .pl_8()
                                .pt_8()
                                .pr_4()
                                .flex()
                                .flex_col()
                                .child(
                                    // Crisp search input with "查找…" placeholder + clear ×
                                    div()
                                        .relative()
                                        .w(px(176.))
                                        .h(px(28.))
                                        .mb_5()
                                        .bg(input_bg)
                                        .border_1()
                                        .border_color(search_border)
                                        .rounded(px(2.))
                                        .overflow_hidden()
                                        .child(self.prefs_panel.search_input.clone())
                                        .when(search_q.is_empty(), |d| {
                                            d.child(
                                                div()
                                                    .id("prefs-search-placeholder")
                                                    .absolute()
                                                    .inset_0()
                                                    .px_2()
                                                    .flex()
                                                    .items_center()
                                                    .text_xs()
                                                    .text_color(muted)
                                                    .cursor_text()
                                                    .child("查找…")
                                                    .on_mouse_down(
                                                        gpui::MouseButton::Left,
                                                        cx.listener(|this, _, w, c| {
                                                            this.prefs_panel
                                                                .search_input
                                                                .read(c)
                                                                .focus_handle(c)
                                                                .focus(w, c);
                                                        }),
                                                    ),
                                            )
                                        })
                                        .when(!search_q.is_empty(), |d| {
                                            d.child(
                                                div()
                                                    .id("prefs-search-clear")
                                                    .absolute()
                                                    .right_0()
                                                    .top_0()
                                                    .bottom_0()
                                                    .w(px(24.))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .text_xs()
                                                    .text_color(muted)
                                                    .cursor_pointer()
                                                    .hover(move |s| s.text_color(fg))
                                                    .child("×")
                                                    .on_click(cx.listener(|this, _, w, c| {
                                                        this.prefs_panel.search_input.update(
                                                            c,
                                                            |e, cx| {
                                                                e.replace_document(
                                                                    Document::new(""),
                                                                    w,
                                                                    cx,
                                                                );
                                                                e.set_preview(false, cx);
                                                                e.single_line = true;
                                                            },
                                                        );
                                                        c.notify();
                                                    })),
                                            )
                                        }),
                                )
                                .child(div().w(px(176.)).flex().flex_col().gap(px(2.)).children(
                                    PrefCategory::ALL.into_iter().enumerate().map(
                                        |(i, (c_id, label))| {
                                            let selected = cat == c_id;
                                            let hits =
                                                Self::category_matches_search(c_id, &search_q);
                                            div()
                                                .id(("pref-nav", i))
                                                .px_3()
                                                .py(px(7.))
                                                .rounded(px(2.))
                                                .text_sm()
                                                .cursor_pointer()
                                                .text_color(if selected {
                                                    nav_active_fg
                                                } else if !hits {
                                                    muted
                                                } else {
                                                    fg
                                                })
                                                .when(selected, |d| d.bg(nav_active_bg))
                                                .when(!selected, |d| {
                                                    d.hover(move |s| s.bg(hover_bg))
                                                })
                                                .child(SharedString::from(label))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.prefs_panel.category = c_id;
                                                    this.prefs_panel.open_dropdown = None;
                                                    cx.notify();
                                                }))
                                        },
                                    ),
                                )),
                        )
                        // Right scrollable content pane
                        .child(
                            div()
                                .id("prefs-scroll")
                                .flex_1()
                                .h_full()
                                .overflow_y_scroll()
                                .pl_10()
                                .pr_10()
                                .pt_8()
                                .pb_12()
                                .child(
                                    div()
                                        .w_full()
                                        .max_w(px(720.))
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .mb_7()
                                                .text_2xl()
                                                .text_color(fg)
                                                .child(SharedString::from(cat_title)),
                                        )
                                        .when(no_hits, |d| {
                                            d.child(
                                                div()
                                                    .py_6()
                                                    .text_sm()
                                                    .text_color(muted)
                                                    .child("当前分类下未找到匹配的设置项"),
                                            )
                                        })
                                        .children(sections),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}
