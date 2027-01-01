//! Compose the main window from editor and workspace panels.
use super::*;

impl Render for Papyrus {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = self.editor.read(cx);
        let name = self
            .file
            .path()
            .and_then(|p| p.file_name())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("未命名.{}", self.new_extension()));
        let dirty = editor.document.is_dirty();
        let size = editor.document.len();
        let title = format!("{}{} — Papyrus", name, if dirty { " •" } else { "" });
        if self.rendered_title != title {
            window.set_window_title(&title);
            self.rendered_title = title;
        }
        let english = self.lang() == papyrus_commands::ResolvedLang::En;
        let session_status = if english
            && matches!(
                self.status.as_str(),
                "文件编码存在歧义，已进入只读预览" | "文件编码可疑，已进入只读预览"
            ) {
            "Uncertain encoding · read-only preview"
        } else if english && self.status == "只读编码预览" {
            "Read-only encoding preview"
        } else if dirty
            && (self.status.is_empty()
                || matches!(
                    self.status.as_str(),
                    "已保存" | "已自动保存" | "已另存 UTF-8 副本"
                ))
        {
            "有未保存的修改"
        } else if editor.document.is_large()
            && editor.document.line_index().is_none()
            && self.status == "大文件索引已完成"
        {
            "大文件源码 · 全局行索引待更新"
        } else {
            self.status.as_str()
        };
        let math_diag_hint = editor
            .math_diagnostic_at_caret()
            .map(|d| format!("公式诊断：{}", d.message));
        let status = match (
            session_status.is_empty(),
            editor.status.is_empty(),
            math_diag_hint.as_deref(),
        ) {
            (_, true, Some(diag)) if session_status.is_empty() => diag.to_owned(),
            (_, true, Some(diag)) => format!("{session_status}  {diag}"),
            (_, true, None) => session_status.to_owned(),
            (true, false, _) => editor.status.clone(),
            (false, false, _) => format!("{}  {}", session_status, editor.status),
        };
        let mode = if editor.read_only {
            if english { "Read-only" } else { "只读" }
        } else if editor.is_preview() {
            "即时预览"
        } else {
            "源码"
        };
        let theme = self.active_theme.clone();
        let page_bg = rgb(theme.page_bg.to_u32_rgb());
        let bar_bg = rgb(theme.surface_bg.to_u32_rgb());
        let popover_bg = rgb(theme.popover_bg.to_u32_rgb());
        let border = rgb(theme.border_color.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let muted = rgb(theme.text_muted.to_u32_rgb());
        let hover_bg = rgb(theme.active_item_bg.to_u32_rgb());
        let hover_fg = rgb(theme.active_item_fg.to_u32_rgb());
        let vp_w = f32::from(window.viewport_size().width);
        let footer_transparent = if self.sidebar.visible {
            vp_w >= 1270.
        } else {
            vp_w >= 1000.
        };
        let is_source_mode = !editor.is_preview();
        let preview_available = editor.preview_available();
        let word_info = if !is_source_mode && size <= 256 * 1024 {
            let entity_id = self.editor.entity_id();
            let content_id = editor.document.content_id();
            if !self
                .word_stats_cache
                .as_ref()
                .is_some_and(|(entity, content, _)| *entity == entity_id && *content == content_id)
            {
                self.word_stats_cache = editor
                    .document
                    .prefix(size)
                    .ok()
                    .map(|text| (entity_id, content_id, papyrus_app::count_words_cjk(&text)));
            }
            self.word_stats_cache.as_ref().map(|(_, _, stats)| {
                let rt =
                    papyrus_app::reading_time_label(stats.words, self.settings.words_per_minute);
                format!("{} 词 · {}", stats.words, rt)
            })
        } else {
            self.word_stats_cache = None;
            None
        };
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(page_bg)
            .text_color(fg)
            .on_drop::<gpui::ExternalPaths>(cx.listener(|this, paths, w, c| {
                this.handle_external_drop(paths, w, c);
            }))
            .on_mouse_move(|_, _, c| {
                workspace_ui::tab_drag::TabDragController::schedule_mouse_move(c);
            })
            .on_mouse_up(gpui::MouseButton::Left, |_, _, c| {
                workspace_ui::tab_drag::TabDragController::schedule_mouse_up(c);
            })
            .on_action(cx.listener(|this, _: &DismissOverlay, w, cx| {
                this.dismiss_active_overlay(w, cx);
            }))
            .on_action(cx.listener(|this, _: &papyrus_editor::Cancel, w, cx| {
                this.dismiss_active_overlay(w, cx);
            }))
            .on_action(cx.listener(|this, _: &NewWindow, _, c| this.open_new_window(c)))
            .on_action(cx.listener(|this, _: &OpenQuickly, w, c| this.open_quick_open(w, c)))
            .on_action(
                cx.listener(|this, _: &QuickOpenUp, _, c| this.move_quick_open_selection(true, c)),
            )
            .on_action(
                cx.listener(|this, _: &QuickOpenDown, _, c| {
                    this.move_quick_open_selection(false, c)
                }),
            )
            .on_action(cx.listener(|this, _: &ReopenClosed, w, c| this.reopen_closed_file(w, c)))
            .on_action(cx.listener(|this, _: &OpenPreferences, w, c| this.open_preferences(w, c)))
            .on_action(cx.listener(|this, _: &OpenFolder, w, c| this.choose_folder_dialog(w, c)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, w, c| this.toggle_sidebar(w, c)))
            .on_action(cx.listener(|this, _: &ShowOutline, w, c| {
                this.show_sidebar_mode(SidebarTab::Outline, false, w, c)
            }))
            .on_action(cx.listener(|this, _: &ShowArticles, w, c| {
                this.show_sidebar_mode(SidebarTab::Files, true, w, c)
            }))
            .on_action(cx.listener(|this, _: &ShowFileTree, w, c| {
                this.show_sidebar_mode(SidebarTab::Files, false, w, c)
            }))
            .on_action(cx.listener(|this, _: &ShowSearch, w, c| this.open_workspace_search(w, c)))
            .on_action(cx.listener(|this, _: &SourceMode, w, c| this.toggle_source_mode(w, c)))
            .on_action(cx.listener(|this, _: &ToggleStatusBar, _, c| {
                this.settings.show_status_bar = !this.settings.show_status_bar;
                this.persist_settings();
                c.notify();
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, w, c| {
                this.apply_zoom(this.zoom.zoom_in(), w, c);
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, w, c| {
                this.apply_zoom(this.zoom.zoom_out(), w, c);
            }))
            .on_action(cx.listener(|this, _: &ActualSize, w, c| {
                this.apply_zoom(ViewZoom::reset(), w, c);
            }))
            .on_action(cx.listener(|this, _: &ExportHtml, _, c| {
                this.open_export_dialog(export_ui::Format::Html, c);
            }))
            .on_action(cx.listener(|this, _: &ExportHtmlPlain, w, c| {
                this.last_export = Some(export_ui::LastExport::plain(export_ui::Format::PlainHtml));
                this.export_to(export_ui::Format::PlainHtml, w, c);
            }))
            .on_action(cx.listener(|this, _: &ExportPdf, _, c| {
                this.open_export_dialog(export_ui::Format::Pdf, c);
            }))
            .on_action(cx.listener(|this, _: &ExportDocx, w, c| {
                this.last_export = Some(export_ui::LastExport::plain(export_ui::Format::Pandoc));
                this.export_to(export_ui::Format::Pandoc, w, c)
            }))
            .on_action(cx.listener(|this, _: &ExportWithPrevious, w, c| {
                if let Some(last) = this.last_export.clone() {
                    this.export_to_with_overrides(last.format, last.options, w, c);
                } else {
                    this.status = "尚无上一次导出记录".into();
                    c.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &Find, w, c| this.open_search_drawer(false, w, c)))
            .on_action(cx.listener(|this, _: &Replace, w, c| this.open_search_drawer(true, w, c)))
            .on_action(cx.listener(|this, _: &FindNext, w, c| this.jump_drawer_match(false, w, c)))
            .on_action(cx.listener(|this, _: &FindPrev, w, c| this.jump_drawer_match(true, w, c)))
            .on_action(cx.listener(|this, _: &ClearFormat, w, c| {
                this.editor.update(c, |e, c| e.clear_format(w, c));
            }))
            .on_action(cx.listener(|this, _: &FmtStrong, w, c| {
                this.editor
                    .update(c, |e, c| e.toggle_inline_style("**", "**", w, c));
            }))
            .on_action(cx.listener(|this, _: &FmtEmphasis, w, c| {
                this.editor
                    .update(c, |e, c| e.toggle_inline_style("*", "*", w, c));
            }))
            .on_action(cx.listener(|this, _: &FmtUnderline, w, c| {
                this.editor
                    .update(c, |e, c| e.toggle_inline_style("<u>", "</u>", w, c));
            }))
            .on_action(cx.listener(|this, _: &FmtCode, w, c| {
                this.editor
                    .update(c, |e, c| e.toggle_inline_style("`", "`", w, c));
            }))
            .on_action(cx.listener(|this, _: &FmtStrike, w, c| {
                this.editor
                    .update(c, |e, c| e.toggle_inline_style("~~", "~~", w, c));
            }))
            .on_action(cx.listener(|this, _: &FmtLink, w, c| {
                this.editor.update(c, |e, c| e.insert_link(false, w, c));
            }))
            .on_action(cx.listener(|this, _: &FmtImage, w, c| {
                this.editor.update(c, |e, c| e.insert_link(true, w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaH1, w, c| {
                this.editor.update(c, |e, c| e.set_heading(1, w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaH2, w, c| {
                this.editor.update(c, |e, c| e.set_heading(2, w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaH3, w, c| {
                this.editor.update(c, |e, c| e.set_heading(3, w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaH4, w, c| {
                this.editor.update(c, |e, c| e.set_heading(4, w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaH5, w, c| {
                this.editor.update(c, |e, c| e.set_heading(5, w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaH6, w, c| {
                this.editor.update(c, |e, c| e.set_heading(6, w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaBody, w, c| {
                this.editor.update(c, |e, c| e.set_heading(0, w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaHeadingUp, w, c| {
                this.editor.update(c, |e, c| e.adjust_heading(true, w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaHeadingDown, w, c| {
                this.editor.update(c, |e, c| e.adjust_heading(false, w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaTable, w, c| {
                this.editor.update(c, |e, c| e.insert_default_table(w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaOrderedList, w, c| {
                let prefix = this.ol_prefix();
                this.editor
                    .update(c, |e, c| e.toggle_line_prefix(prefix, w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaUnorderedList, w, c| {
                let prefix = this.ul_prefix();
                this.editor
                    .update(c, |e, c| e.toggle_line_prefix(prefix, w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaTaskList, w, c| {
                let prefix = this.task_prefix();
                this.editor
                    .update(c, |e, c| e.toggle_line_prefix(prefix, w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaQuote, w, c| {
                this.editor
                    .update(c, |e, c| e.toggle_line_prefix("> ", w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaCodeFence, w, c| {
                this.editor.update(c, |e, c| e.insert_fenced("```", w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaMathBlock, w, c| {
                this.editor.update(c, |e, c| e.insert_fenced("$$", w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaIndent, w, c| {
                this.editor.update(c, |e, c| e.indent_list(false, w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaOutdent, w, c| {
                this.editor.update(c, |e, c| e.indent_list(true, w, c));
            }))
            .on_action(cx.listener(|this, _: &EditCopyMd, _, c| {
                this.editor.update(c, |e, c| e.copy_as_markdown(c));
            }))
            .on_action(cx.listener(|this, _: &EditPastePlain, w, c| {
                this.editor.update(c, |e, c| e.paste_as_plain_text(w, c));
            }))
            .on_action(cx.listener(|this, _: &EditSelectLine, w, c| {
                this.editor.update(c, |e, c| e.select_current_line(w, c));
            }))
            .on_action(cx.listener(|this, _: &EditMoveUp, w, c| {
                this.editor
                    .update(c, |e, c| e.move_current_line(true, w, c));
            }))
            .on_action(cx.listener(|this, _: &EditMoveDown, w, c| {
                this.editor
                    .update(c, |e, c| e.move_current_line(false, w, c));
            }))
            .on_action(cx.listener(|this, _: &NextTab, w, c| this.next_tab(w, c)))
            .on_action(cx.listener(|this, _: &NewFile, window, cx| {
                this.navigate(Navigation::New, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenFile, window, cx| {
                this.navigate(Navigation::Open, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SaveFile, window, cx| {
                this.save(SaveMode::Current, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &SaveAs, window, cx| this.save(SaveMode::As, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SaveAsUtf8, window, cx| {
                    this.save(SaveMode::Utf8, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &CloseFile, window, cx| {
                this.navigate(Navigation::Close, window, cx)
            }))
            .child(self.menu_bar(cx))
            .child(self.tab_bar(window, cx))
            .child(self.workspace_body(window, cx))
            .when(self.settings.show_status_bar, |d| {
                let is_en = self.lang() == papyrus_commands::ResolvedLang::En;
                d.child(
                    div()
                        .h(px(30.))
                        .flex()
                        .items_center()
                        .gap_3()
                        .px_3()
                        .text_xs()
                        .bg(if footer_transparent { page_bg } else { bar_bg })
                        .when(!footer_transparent, |d| d.border_t_1().border_color(border))
                        .child(
                            themed_button(
                                "status-sidebar",
                                if is_en { "Sidebar" } else { "侧栏" },
                                hover_bg,
                                hover_fg,
                            )
                            .on_click(cx.listener(|this, _, w, c| this.toggle_sidebar(w, c))),
                        )
                        .when(preview_available, |d| {
                            d.child(
                                themed_button(
                                    "status-source-mode",
                                    if is_source_mode {
                                        if is_en {
                                            "Exit Source Mode"
                                        } else {
                                            "退出源代码模式"
                                        }
                                    } else if is_en {
                                        "Source"
                                    } else {
                                        "源代码"
                                    },
                                    hover_bg,
                                    hover_fg,
                                )
                                .on_click(
                                    cx.listener(|this, _, w, c| this.toggle_source_mode(w, c)),
                                ),
                            )
                        })
                        .child(div().text_color(muted).child(mode))
                        .child(div().flex_1().truncate().text_color(muted).child(status))
                        .when_some(word_info, |d, info| {
                            d.child(div().text_color(muted).child(info))
                        })
                        .when(is_source_mode, |d| {
                            d.child(div().text_color(muted).child(format!("{size} B")))
                        })
                        .child(
                            themed_button(
                                "reopen-encoding",
                                self.file.detected_encoding_name(),
                                hover_bg,
                                hover_fg,
                            )
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_encoding(window, cx)),
                            ),
                        )
                        .when(self.export_cancel.is_some(), |d| {
                            d.child(
                                themed_button("cancel-export", "取消导出", hover_bg, hover_fg)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_export();
                                        this.status = "正在取消导出…".into();
                                        cx.notify();
                                    })),
                            )
                        })
                        .when(self.indexing.is_some(), |d| {
                            d.child(
                                themed_button("cancel-index", "取消索引", hover_bg, hover_fg)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_index();
                                        this.status = "索引已取消 · 保持只读".into();
                                        cx.notify();
                                    })),
                            )
                        }),
                )
            })
            .when(self.zoom_hint_visible, |d| {
                let reset_label = if self.lang() == papyrus_commands::ResolvedLang::En {
                    "Reset"
                } else {
                    "重置"
                };
                d.child(
                    div()
                        .id("zoom-hint")
                        .absolute()
                        .top(px(40.))
                        .right(px(18.))
                        .px_2()
                        .py_1()
                        .flex()
                        .items_center()
                        .gap_1()
                        .rounded_md()
                        .bg(popover_bg)
                        .border_1()
                        .border_color(border)
                        .text_xs()
                        .text_color(fg)
                        .shadow_md()
                        .child(
                            div()
                                .id("zoom-hint-out")
                                .px_2()
                                .py(px(2.))
                                .rounded_sm()
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                .child("−")
                                .on_click(cx.listener(|this, _, w, c| {
                                    this.apply_zoom(this.zoom.zoom_out(), w, c);
                                })),
                        )
                        .child(
                            div()
                                .px_2()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(format!("{}%", self.zoom.percent())),
                        )
                        .child(
                            div()
                                .id("zoom-hint-in")
                                .px_2()
                                .py(px(2.))
                                .rounded_sm()
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                .child("+")
                                .on_click(cx.listener(|this, _, w, c| {
                                    this.apply_zoom(this.zoom.zoom_in(), w, c);
                                })),
                        )
                        .child(
                            div()
                                .id("zoom-hint-reset")
                                .px_2()
                                .py(px(2.))
                                .rounded_sm()
                                .text_color(muted)
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                .child(reset_label)
                                .on_click(cx.listener(|this, _, w, c| {
                                    this.apply_zoom(ViewZoom::reset(), w, c);
                                })),
                        ),
                )
            })
            .when_some(
                self.wikilink_completion_overlay(window, cx),
                |d, overlay| d.child(overlay),
            )
            .when_some(self.link_picker_overlay(cx), |d, overlay| d.child(overlay))
            .when_some(self.rename_modal_overlay(cx), |d, overlay| d.child(overlay))
            .when_some(self.search_drawer_overlay(cx), |d, overlay| {
                d.child(overlay)
            })
            .when_some(self.quick_open_overlay(cx), |d, overlay| d.child(overlay))
            .when_some(self.preferences_overlay(window, cx), |d, overlay| {
                d.child(overlay)
            })
            .when_some(self.shortcuts_overlay(cx), |d, overlay| d.child(overlay))
            .when_some(self.about_overlay(cx), |d, overlay| d.child(overlay))
            .when_some(self.export_dialog_overlay(cx), |d, overlay| {
                d.child(overlay)
            })
            .when_some(self.menu_dropdown_overlay(window, cx), |d, overlay| {
                d.child(overlay)
            })
            .when_some(self.context_menu_overlay(window, cx), |d, overlay| {
                d.child(overlay)
            })
    }
}
