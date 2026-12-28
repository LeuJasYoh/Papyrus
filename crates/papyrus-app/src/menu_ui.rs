use crate::{
    ActualSize, ClearFormat, CloseFile, ExportDocx, ExportHtml, ExportHtmlPlain, ExportPdf,
    ExportWithPrevious, Find, NewFile, NewWindow, NextTab, OpenFile, OpenFolder, OpenPreferences,
    OpenQuickly, Papyrus, ReopenClosed, Replace, SaveAs, SaveAsUtf8, SaveFile, SaveMode,
    SidebarTab, SourceMode, ToggleSidebar, ToggleStatusBar, ZoomIn, ZoomOut,
};
use gpui::{
    AnyElement, App, Context, InteractiveElement, ParentElement, SharedString, Styled, Window, div,
    prelude::*, px, rgb,
};
use papyrus_commands::{
    CommandCatalog, CommandContext, CommandId, MenuGroup, OverlayAnchor, OverlayEntry,
    OverlayGroup, OverlayId, evaluate_command,
};
use papyrus_theme::ThemeId;

#[derive(Clone, Copy)]
enum MenuRow {
    Item {
        id: CommandId,
        label: &'static str,
        implemented: bool,
    },
    Separator,
}

pub(super) const TOP_MENUS: [(MenuGroup, &str); 7] = [
    (MenuGroup::File, "文件"),
    (MenuGroup::Edit, "编辑"),
    (MenuGroup::Paragraph, "段落"),
    (MenuGroup::Format, "格式"),
    (MenuGroup::View, "视图"),
    (MenuGroup::Themes, "主题"),
    (MenuGroup::Help, "帮助"),
];

fn menu_items(group: MenuGroup) -> &'static [MenuRow] {
    match group {
        MenuGroup::File => &[
            MenuRow::Item {
                id: CommandId::FileNew,
                label: "新建",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FileNewWindow,
                label: "新建窗口",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FileOpen,
                label: "打开…",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FileOpenFolder,
                label: "打开文件夹…",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FileOpenQuickly,
                label: "快速打开…",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FileReopenClosed,
                label: "重新打开关闭的文件",
                implemented: true,
            },
            MenuRow::Separator,
            MenuRow::Item {
                id: CommandId::FileSave,
                label: "保存",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FileSaveAs,
                label: "另存为…",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FileSaveAsUtf8,
                label: "另存为 UTF-8…",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FileMoveTo,
                label: "重命名 / 移动…",
                implemented: true,
            },
            MenuRow::Separator,
            MenuRow::Item {
                id: CommandId::FileOpenLocation,
                label: "打开文件位置…",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FileDelete,
                label: "移入回收站…",
                implemented: true,
            },
            MenuRow::Separator,
            MenuRow::Item {
                id: CommandId::FileExportHtml,
                label: "导出为 HTML…",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FileExportHtmlPlain,
                label: "导出为 HTML (无样式)…",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FileExportPdf,
                label: "导出为 PDF…",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FileExport,
                label: "导出为 DOCX (Pandoc)…",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FileExportWithPrevious,
                label: "使用上一次设置导出",
                implemented: true,
            },
            MenuRow::Separator,
            MenuRow::Item {
                id: CommandId::FilePreferences,
                label: "偏好设置…",
                implemented: true,
            },
            MenuRow::Separator,
            MenuRow::Item {
                id: CommandId::FileClose,
                label: "关闭",
                implemented: true,
            },
        ],
        MenuGroup::Edit => &[
            MenuRow::Item {
                id: CommandId::EditUndo,
                label: "撤消",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::EditRedo,
                label: "重做",
                implemented: true,
            },
            MenuRow::Separator,
            MenuRow::Item {
                id: CommandId::EditCut,
                label: "剪切",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::EditCopy,
                label: "复制",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::EditPaste,
                label: "粘贴",
                implemented: true,
            },
            MenuRow::Separator,
            MenuRow::Item {
                id: CommandId::EditCopyAsPlainText,
                label: "复制为纯文本",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::EditCopyAsMarkdown,
                label: "复制为 Markdown",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::EditCopyAsHtml,
                label: "复制为 HTML 代码",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::EditPasteAsPlain,
                label: "粘贴为纯文本",
                implemented: true,
            },
            MenuRow::Separator,
            MenuRow::Item {
                id: CommandId::EditSelectAll,
                label: "全选",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::EditSelectLine,
                label: "选中当前行或句",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::EditMoveRowUp,
                label: "上移该行",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::EditMoveRowDown,
                label: "下移该行",
                implemented: true,
            },
            MenuRow::Separator,
            MenuRow::Item {
                id: CommandId::EditFind,
                label: "查找…",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::EditReplace,
                label: "查找和替换…",
                implemented: true,
            },
        ],
        MenuGroup::Paragraph => &[
            MenuRow::Item {
                id: CommandId::ParagraphH1,
                label: "一级标题",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ParagraphH2,
                label: "二级标题",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ParagraphH3,
                label: "三级标题",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ParagraphH4,
                label: "四级标题",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ParagraphH5,
                label: "五级标题",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ParagraphH6,
                label: "六级标题",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ParagraphBody,
                label: "段落",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ParagraphHeadingUp,
                label: "提升标题级别",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ParagraphHeadingDown,
                label: "降低标题级别",
                implemented: true,
            },
            MenuRow::Separator,
            MenuRow::Item {
                id: CommandId::ParagraphTableInsert,
                label: "表格",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ParagraphOrderedList,
                label: "有序列表",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ParagraphUnorderedList,
                label: "无序列表",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ParagraphTaskList,
                label: "任务列表",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ParagraphTaskToggle,
                label: "切换任务状态",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ParagraphListIndent,
                label: "增加缩进",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ParagraphListOutdent,
                label: "减少缩进",
                implemented: true,
            },
            MenuRow::Separator,
            MenuRow::Item {
                id: CommandId::ParagraphQuote,
                label: "引用",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ParagraphCodeFences,
                label: "代码块",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ParagraphMathBlock,
                label: "公式块",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ParagraphHr,
                label: "水平分割线",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ParagraphAlert,
                label: "警告框",
                implemented: true,
            },
        ],
        MenuGroup::Format => &[
            MenuRow::Item {
                id: CommandId::FormatStrong,
                label: "加粗",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FormatEmphasis,
                label: "斜体",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FormatUnderline,
                label: "下划线",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FormatCode,
                label: "代码",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FormatInlineMath,
                label: "内联公式",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FormatStrike,
                label: "删除线",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FormatHighlight,
                label: "高亮",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FormatSuperscript,
                label: "上标",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FormatSubscript,
                label: "下标",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FormatComment,
                label: "注释",
                implemented: true,
            },
            MenuRow::Separator,
            MenuRow::Item {
                id: CommandId::FormatHyperlink,
                label: "超链接",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::FormatImageInsert,
                label: "图像",
                implemented: true,
            },
            MenuRow::Separator,
            MenuRow::Item {
                id: CommandId::FormatClear,
                label: "清除样式",
                implemented: true,
            },
        ],
        MenuGroup::View => &[
            MenuRow::Item {
                id: CommandId::ViewToggleSidebar,
                label: "显示／隐藏侧边栏",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ViewOutline,
                label: "大纲",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ViewArticles,
                label: "文档列表",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ViewFileTree,
                label: "文件树",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ViewSearch,
                label: "搜索",
                implemented: true,
            },
            MenuRow::Separator,
            MenuRow::Item {
                id: CommandId::ViewSourceMode,
                label: "源代码模式",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ViewStatusBar,
                label: "状态栏",
                implemented: true,
            },
            MenuRow::Separator,
            MenuRow::Item {
                id: CommandId::ViewActualSize,
                label: "实际大小",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ViewZoomIn,
                label: "放大",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::ViewZoomOut,
                label: "缩小",
                implemented: true,
            },
            MenuRow::Separator,
            MenuRow::Item {
                id: CommandId::ViewSwitchDocuments,
                label: "应用内窗口切换",
                implemented: true,
            },
        ],
        MenuGroup::Themes => {
            const THEME_ITEMS: &[MenuRow] = &[
                MenuRow::Item {
                    id: CommandId::ThemeSelectGithub,
                    label: ThemeId::Github.display_name_zh(),
                    implemented: true,
                },
                MenuRow::Separator,
                MenuRow::Item {
                    id: CommandId::ThemeSelectFl,
                    label: ThemeId::PapyrusTexFl.display_name_zh(),
                    implemented: true,
                },
                MenuRow::Item {
                    id: CommandId::ThemeSelectNl,
                    label: ThemeId::PapyrusTexNl.display_name_zh(),
                    implemented: true,
                },
                MenuRow::Item {
                    id: CommandId::ThemeSelectFd,
                    label: ThemeId::PapyrusTexFd.display_name_zh(),
                    implemented: true,
                },
                MenuRow::Item {
                    id: CommandId::ThemeSelectNd,
                    label: ThemeId::PapyrusTexNd.display_name_zh(),
                    implemented: true,
                },
            ];
            THEME_ITEMS
        }
        MenuGroup::Help => &[
            MenuRow::Item {
                id: CommandId::HelpShortcuts,
                label: "快捷键一览",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::HelpOpenLogs,
                label: "打开日志目录",
                implemented: true,
            },
            MenuRow::Item {
                id: CommandId::HelpCopyDiagnostics,
                label: "复制脱敏诊断摘要",
                implemented: true,
            },
            MenuRow::Separator,
            MenuRow::Item {
                id: CommandId::HelpAbout,
                label: "关于 Papyrus",
                implemented: true,
            },
        ],
    }
}

fn format_shortcut_display(raw: &str) -> String {
    raw.split('-')
        .map(|part| match part {
            "ctrl" => "Ctrl",
            "shift" => "Shift",
            "alt" => "Alt",
            "tab" => "Tab",
            "enter" => "Enter",
            "backspace" => "Backspace",
            "home" => "Home",
            "end" => "End",
            "up" => "Up",
            "down" => "Down",
            "left" => "Left",
            "right" => "Right",
            other if other.len() == 1 => {
                // Single ASCII char: uppercase letters, keep punctuation as-is.
                other
            }
            other => other,
        })
        .map(|p| {
            if p.len() == 1 && p.as_bytes()[0].is_ascii_lowercase() {
                p.to_ascii_uppercase()
            } else {
                p.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

impl Papyrus {
    pub(super) fn command_context(&self, cx: &App) -> CommandContext {
        let editor = self.editor.read(cx);
        CommandContext {
            has_active_doc: true,
            has_disk_path: self.file.path().is_some(),
            is_readonly: editor.read_only,
            is_dirty: editor.document.is_dirty(),
            any_dirty: self.any_dirty(cx),
            source_mode: !editor.is_preview(),
            ime_composing: false,
            in_list: true,
            in_task_list: true,
            has_selection: editor.has_selection(),
            has_last_export: self.last_export.is_some(),
            has_recent_files: !self.session_state.borrow().recent_files.is_empty(),
            can_undo: true,
            can_redo: true,
            show_status_bar: self.settings.show_status_bar,
            show_toolbar: self.settings.show_editor_toolbar,
            active_theme_id: self.active_theme.id().to_string(),
            dialect: self.settings.dialect.clone(),
            ..Default::default()
        }
    }

    pub(super) fn open_context_menu(
        &mut self,
        pos: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.open_menu = None;
        self.context_menu_pos = Some(pos);
        self.overlays.open(OverlayEntry {
            id: OverlayId::ContextMenu,
            group: OverlayGroup::Menu,
            anchor: OverlayAnchor::DocumentAnchored,
            dismiss_on_outside_click: true,
            blocks_background_editing: false,
        });
        cx.notify();
    }

    pub(super) fn toggle_menu(&mut self, group: MenuGroup, cx: &mut Context<Self>) {
        if self.open_menu == Some(group) {
            self.close_menus(cx);
        } else {
            self.context_menu_pos = None;
            self.open_menu = Some(group);
            self.overlays.open(OverlayEntry {
                id: OverlayId::TopMenu,
                group: OverlayGroup::Menu,
                anchor: OverlayAnchor::Viewport,
                dismiss_on_outside_click: true,
                blocks_background_editing: false,
            });
            cx.notify();
        }
    }

    pub(super) fn close_menus(&mut self, cx: &mut Context<Self>) {
        self.open_menu = None;
        self.context_menu_pos = None;
        self.overlays.close(OverlayId::TopMenu);
        self.overlays.close(OverlayId::ContextMenu);
        cx.notify();
    }

    pub(super) fn execute_menu_command(
        &mut self,
        id: CommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = evaluate_command(id, &self.command_context(cx));
        if !state.visible || !state.enabled {
            return;
        }
        self.close_menus(cx);
        match id {
            CommandId::FileNew => window.dispatch_action(Box::new(NewFile), cx),
            CommandId::FileNewWindow => window.dispatch_action(Box::new(NewWindow), cx),
            CommandId::FileOpen => window.dispatch_action(Box::new(OpenFile), cx),
            CommandId::FileOpenFolder => window.dispatch_action(Box::new(OpenFolder), cx),
            CommandId::FileOpenQuickly => window.dispatch_action(Box::new(OpenQuickly), cx),
            CommandId::FileReopenClosed => window.dispatch_action(Box::new(ReopenClosed), cx),
            CommandId::FileSave => window.dispatch_action(Box::new(SaveFile), cx),
            CommandId::FileSaveAs => window.dispatch_action(Box::new(SaveAs), cx),
            CommandId::FileSaveAsUtf8 => window.dispatch_action(Box::new(SaveAsUtf8), cx),
            CommandId::FileMoveTo => self.open_rename_modal_for_active(window, cx),
            CommandId::FileOpenLocation => self.open_active_file_location(cx),
            CommandId::FileDelete => self.delete_active_to_recycle_bin(window, cx),
            CommandId::FileExportHtml => window.dispatch_action(Box::new(ExportHtml), cx),
            CommandId::FileExportHtmlPlain => window.dispatch_action(Box::new(ExportHtmlPlain), cx),
            CommandId::FileExportPdf => window.dispatch_action(Box::new(ExportPdf), cx),
            CommandId::FileExport => window.dispatch_action(Box::new(ExportDocx), cx),
            CommandId::FileExportWithPrevious => {
                window.dispatch_action(Box::new(ExportWithPrevious), cx)
            }
            CommandId::FilePreferences => window.dispatch_action(Box::new(OpenPreferences), cx),
            CommandId::FileClose => window.dispatch_action(Box::new(CloseFile), cx),
            CommandId::EditUndo => {
                self.editor.update(cx, |e, c| e.undo(window, c));
            }
            CommandId::EditRedo => {
                self.editor.update(cx, |e, c| e.redo(window, c));
            }
            CommandId::EditCut => {
                window.dispatch_action(Box::new(papyrus_editor::Cut), cx);
            }
            CommandId::EditCopy => {
                window.dispatch_action(Box::new(papyrus_editor::Copy), cx);
            }
            CommandId::EditPaste => {
                window.dispatch_action(Box::new(papyrus_editor::Paste), cx);
            }
            CommandId::EditCopyAsPlainText => {
                self.editor.update(cx, |e, c| e.copy_as_plain_text(c));
            }
            CommandId::EditCopyAsMarkdown => {
                self.editor.update(cx, |e, c| e.copy_as_markdown(c));
            }
            CommandId::EditCopyAsHtml => {
                self.editor.update(cx, |e, c| e.copy_as_html(c));
            }
            CommandId::EditPasteAsPlain => {
                self.editor
                    .update(cx, |e, c| e.paste_as_plain_text(window, c));
            }
            CommandId::EditSelectAll => {
                window.dispatch_action(Box::new(papyrus_editor::SelectAll), cx);
            }
            CommandId::EditSelectLine => {
                self.editor
                    .update(cx, |e, c| e.select_current_line(window, c));
            }
            CommandId::EditMoveRowUp => {
                self.editor
                    .update(cx, |e, c| e.move_current_line(true, window, c));
            }
            CommandId::EditMoveRowDown => {
                self.editor
                    .update(cx, |e, c| e.move_current_line(false, window, c));
            }
            CommandId::EditFind => window.dispatch_action(Box::new(Find), cx),
            CommandId::EditReplace => window.dispatch_action(Box::new(Replace), cx),
            CommandId::ParagraphH1 => self.editor.update(cx, |e, c| e.set_heading(1, window, c)),
            CommandId::ParagraphH2 => self.editor.update(cx, |e, c| e.set_heading(2, window, c)),
            CommandId::ParagraphH3 => self.editor.update(cx, |e, c| e.set_heading(3, window, c)),
            CommandId::ParagraphH4 => self.editor.update(cx, |e, c| e.set_heading(4, window, c)),
            CommandId::ParagraphH5 => self.editor.update(cx, |e, c| e.set_heading(5, window, c)),
            CommandId::ParagraphH6 => self.editor.update(cx, |e, c| e.set_heading(6, window, c)),
            CommandId::ParagraphBody => self.editor.update(cx, |e, c| e.set_heading(0, window, c)),
            CommandId::ParagraphHeadingUp => {
                self.editor
                    .update(cx, |e, c| e.adjust_heading(true, window, c));
            }
            CommandId::ParagraphHeadingDown => {
                self.editor
                    .update(cx, |e, c| e.adjust_heading(false, window, c));
            }
            CommandId::ParagraphTableInsert => {
                self.editor
                    .update(cx, |e, c| e.insert_default_table(window, c));
            }
            CommandId::ParagraphOrderedList => {
                let prefix = self.ol_prefix();
                self.editor
                    .update(cx, |e, c| e.toggle_line_prefix(prefix, window, c));
            }
            CommandId::ParagraphUnorderedList => {
                let prefix = self.ul_prefix();
                self.editor
                    .update(cx, |e, c| e.toggle_line_prefix(prefix, window, c));
            }
            CommandId::ParagraphTaskList => {
                let prefix = self.task_prefix();
                self.editor
                    .update(cx, |e, c| e.toggle_line_prefix(prefix, window, c));
            }
            CommandId::ParagraphTaskToggle => {
                self.editor
                    .update(cx, |e, c| e.toggle_task_status(window, c));
            }
            CommandId::ParagraphListIndent => {
                self.editor
                    .update(cx, |e, c| e.indent_list(false, window, c));
            }
            CommandId::ParagraphListOutdent => {
                self.editor
                    .update(cx, |e, c| e.indent_list(true, window, c));
            }
            CommandId::ParagraphQuote => {
                self.editor
                    .update(cx, |e, c| e.toggle_line_prefix("> ", window, c));
            }
            CommandId::ParagraphCodeFences => {
                self.editor
                    .update(cx, |e, c| e.insert_fenced("```", window, c));
            }
            CommandId::ParagraphMathBlock => {
                self.editor
                    .update(cx, |e, c| e.insert_fenced("$$", window, c));
            }
            CommandId::ParagraphHr => {
                self.editor.update(cx, |e, c| e.insert_hr(window, c));
            }
            CommandId::ParagraphAlert => {
                self.editor.update(cx, |e, c| e.insert_alert(window, c));
            }
            CommandId::FormatStrong => {
                self.editor
                    .update(cx, |e, c| e.toggle_inline_style("**", "**", window, c));
            }
            CommandId::FormatEmphasis => {
                self.editor
                    .update(cx, |e, c| e.toggle_inline_style("*", "*", window, c));
            }
            CommandId::FormatUnderline => {
                self.editor
                    .update(cx, |e, c| e.toggle_inline_style("<u>", "</u>", window, c));
            }
            CommandId::FormatCode => {
                self.editor
                    .update(cx, |e, c| e.toggle_inline_style("`", "`", window, c));
            }
            CommandId::FormatInlineMath => {
                self.editor
                    .update(cx, |e, c| e.toggle_inline_style("$", "$", window, c));
            }
            CommandId::FormatStrike => {
                self.editor
                    .update(cx, |e, c| e.toggle_inline_style("~~", "~~", window, c));
            }
            CommandId::FormatHighlight => {
                self.editor
                    .update(cx, |e, c| e.toggle_inline_style("==", "==", window, c));
            }
            CommandId::FormatSuperscript => {
                self.editor
                    .update(cx, |e, c| e.toggle_inline_style("^", "^", window, c));
            }
            CommandId::FormatSubscript => {
                self.editor
                    .update(cx, |e, c| e.toggle_inline_style("~", "~", window, c));
            }
            CommandId::FormatComment => {
                self.editor
                    .update(cx, |e, c| e.toggle_inline_style("<!-- ", " -->", window, c));
            }
            CommandId::FormatHyperlink => {
                self.editor
                    .update(cx, |e, c| e.insert_link(false, window, c));
            }
            CommandId::FormatImageInsert => {
                self.editor
                    .update(cx, |e, c| e.insert_link(true, window, c));
            }
            CommandId::FormatClear => window.dispatch_action(Box::new(ClearFormat), cx),
            CommandId::ViewToggleSidebar => window.dispatch_action(Box::new(ToggleSidebar), cx),
            CommandId::ViewOutline => {
                self.show_sidebar_mode(SidebarTab::Outline, false, window, cx)
            }
            CommandId::ViewArticles => self.show_sidebar_mode(SidebarTab::Files, true, window, cx),
            CommandId::ViewFileTree => self.show_sidebar_mode(SidebarTab::Files, false, window, cx),
            CommandId::ViewSearch => self.open_workspace_search(window, cx),
            CommandId::ViewSourceMode => window.dispatch_action(Box::new(SourceMode), cx),
            CommandId::ViewStatusBar => window.dispatch_action(Box::new(ToggleStatusBar), cx),
            CommandId::ViewActualSize => window.dispatch_action(Box::new(ActualSize), cx),
            CommandId::ViewZoomIn => window.dispatch_action(Box::new(ZoomIn), cx),
            CommandId::ViewZoomOut => window.dispatch_action(Box::new(ZoomOut), cx),
            CommandId::ViewSwitchDocuments => window.dispatch_action(Box::new(NextTab), cx),
            CommandId::ThemeSelectGithub => self.select_theme(ThemeId::Github, cx),
            CommandId::ThemeSelectFl => self.select_theme(ThemeId::PapyrusTexFl, cx),
            CommandId::ThemeSelectNl => self.select_theme(ThemeId::PapyrusTexNl, cx),
            CommandId::ThemeSelectFd => self.select_theme(ThemeId::PapyrusTexFd, cx),
            CommandId::ThemeSelectNd => self.select_theme(ThemeId::PapyrusTexNd, cx),
            CommandId::HelpShortcuts => {
                self.status = "快捷键：Ctrl+N 新建 · Ctrl+O 打开 · Ctrl+S 保存 · Ctrl+/ 源码 · Ctrl+\\ 清除样式 · Ctrl+Shift+L 侧栏".into();
                cx.notify();
            }
            CommandId::HelpOpenLogs => self.open_logs_directory(cx),
            CommandId::HelpCopyDiagnostics => self.copy_sanitized_diagnostics(cx),
            CommandId::HelpAbout => {
                self.about_open = true;
                cx.notify();
            }
            _ => {
                let _ = SaveMode::Current;
            }
        }
    }

    pub(super) fn menu_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = papyrus_theme::preset(self.active_theme);
        let bar_bg = rgb(theme.surface_bg.to_u32_rgb());
        let border = rgb(theme.border_color.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let hover_bg = rgb(theme.active_item_bg.to_u32_rgb());
        let hover_fg = rgb(theme.active_item_fg.to_u32_rgb());
        let open_group = self.open_menu;

        div()
            .h(px(30.))
            .w_full()
            .flex()
            .items_center()
            .px_2()
            .gap_1()
            .bg(bar_bg)
            .text_color(fg)
            .border_b_1()
            .border_color(border)
            .children(
                TOP_MENUS
                    .into_iter()
                    .enumerate()
                    .map(|(idx, (group, label))| {
                        let is_open = open_group == Some(group);
                        div()
                            .id(("top-menu", idx))
                            .px_2()
                            .py(px(3.))
                            .rounded_sm()
                            .text_sm()
                            .cursor_pointer()
                            .when(is_open, |d| d.bg(hover_bg).text_color(hover_fg))
                            .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_menu(group, cx);
                                }),
                            )
                            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                                if this.open_menu.is_some() && this.open_menu != Some(group) {
                                    this.open_menu = Some(group);
                                    cx.notify();
                                }
                            }))
                            .child(SharedString::from(label))
                    }),
            )
            .into_any_element()
    }

    pub(super) fn menu_dropdown_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let group = self.open_menu?;
        let group_idx = TOP_MENUS.iter().position(|(g, _)| *g == group).unwrap_or(0);
        let ctx = self.command_context(cx);
        let theme = papyrus_theme::preset(self.active_theme);
        let panel_bg = rgb(theme.popover_bg.to_u32_rgb());
        let border = rgb(theme.border_color.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let muted = rgb(theme.text_muted.to_u32_rgb());
        let hover_bg = rgb(theme.active_item_bg.to_u32_rgb());
        let hover_fg = rgb(theme.active_item_fg.to_u32_rgb());

        // Filter hidden items and collapse consecutive/leading/trailing separators.
        let mut rows: Vec<MenuRow> = Vec::new();
        for &row in menu_items(group) {
            match row {
                MenuRow::Separator => {
                    if !rows.is_empty() && !matches!(rows.last(), Some(MenuRow::Separator)) {
                        rows.push(MenuRow::Separator);
                    }
                }
                MenuRow::Item { id, .. } => {
                    if evaluate_command(id, &ctx).visible {
                        rows.push(row);
                    }
                }
            }
        }
        if matches!(rows.last(), Some(MenuRow::Separator)) {
            rows.pop();
        }

        let left_offset = px(8. + group_idx as f32 * 48.);
        let dropdown = div()
            .absolute()
            .top(px(30.))
            .left(left_offset)
            .w(px(260.))
            .py_1()
            .rounded_md()
            .bg(panel_bg)
            .border_1()
            .border_color(border)
            .shadow_md()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .children(rows.into_iter().enumerate().map(|(i, row)| match row {
                MenuRow::Separator => div().h(px(1.)).my_1().mx_2().bg(border).into_any_element(),
                MenuRow::Item {
                    id,
                    label,
                    implemented,
                } => {
                    let state = evaluate_command(id, &ctx);
                    let active = implemented && state.enabled;
                    let shortcut = CommandCatalog::spec(id)
                        .and_then(|s| s.default_shortcut)
                        .map(format_shortcut_display)
                        .unwrap_or_default();
                    let is_radio = CommandCatalog::spec(id)
                        .and_then(|s| s.radio_group)
                        .is_some();
                    let mark = if state.checked {
                        if is_radio { "●" } else { "✓" }
                    } else {
                        ""
                    };
                    div()
                        .id(("menu-item", i))
                        .px_3()
                        .py(px(5.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_sm()
                        .text_color(if active { fg } else { muted })
                        .when(active, |d| {
                            d.cursor_pointer()
                                .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                .on_mouse_down(
                                    gpui::MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.execute_menu_command(id, window, cx);
                                    }),
                                )
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().w(px(12.)).text_xs().child(mark))
                                .child(SharedString::from(label)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(SharedString::from(shortcut)),
                        )
                        .into_any_element()
                }
            }));

        Some(
            div()
                .id("menu-backdrop")
                .key_context("PapyrusMenuOpen")
                .absolute()
                .inset_0()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_menus(cx);
                    }),
                )
                .child(dropdown)
                .into_any_element(),
        )
    }

    /// Dynamic `#context-menu` overlay (Route B: preserves editor focus & IME preedit).
    /// Source mode shows a compact clipboard list; preview mode uses a compact horizontal strip
    /// horizontal quick-action strips (clipboard, inline styles, block wrappers) plus rows.
    pub(super) fn context_menu_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let pos = self.context_menu_pos?;
        let ctx = self.command_context(cx);
        let theme = papyrus_theme::preset(self.active_theme);
        let panel_bg = rgb(theme.popover_bg.to_u32_rgb());
        let border = rgb(theme.border_color.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let muted = rgb(theme.text_muted.to_u32_rgb());
        let hover_bg = rgb(theme.active_item_bg.to_u32_rgb());
        let hover_fg = rgb(theme.active_item_fg.to_u32_rgb());

        let render_row = |idx: usize, id: CommandId, label: &'static str| -> AnyElement {
            let state = evaluate_command(id, &ctx);
            let shortcut = CommandCatalog::spec(id)
                .and_then(|s| s.default_shortcut)
                .map(format_shortcut_display)
                .unwrap_or_default();
            div()
                .id(("ctx-item", idx))
                .px_3()
                .py(px(5.))
                .flex()
                .items_center()
                .justify_between()
                .text_sm()
                .text_color(if state.enabled { fg } else { muted })
                .when(state.enabled, |d| {
                    d.cursor_pointer()
                        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.execute_menu_command(id, window, cx);
                            }),
                        )
                })
                .child(SharedString::from(label))
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(SharedString::from(shortcut)),
                )
                .into_any_element()
        };

        let render_strip =
            |strip_id: &'static str, buttons: &[(CommandId, &'static str)]| -> AnyElement {
                div()
                    .px_2()
                    .py_1()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(buttons.iter().copied().enumerate().map(|(i, (id, label))| {
                        let state = evaluate_command(id, &ctx);
                        div()
                            .id((strip_id, i))
                            .flex_1()
                            .py(px(4.))
                            .rounded_sm()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .text_color(if state.enabled { fg } else { muted })
                            .when(state.enabled, |d| {
                                d.cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                    .on_mouse_down(
                                        gpui::MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.execute_menu_command(id, window, cx);
                                        }),
                                    )
                            })
                            .child(SharedString::from(label))
                    }))
                    .into_any_element()
            };

        let sep = || div().h(px(1.)).my_1().mx_2().bg(border).into_any_element();

        let children: Vec<AnyElement> = if ctx.source_mode {
            vec![
                render_row(0, CommandId::EditCut, "剪切"),
                render_row(1, CommandId::EditCopy, "复制"),
                render_row(2, CommandId::EditPaste, "粘贴"),
                sep(),
                render_row(3, CommandId::EditSelectAll, "全选"),
            ]
        } else {
            vec![
                render_strip(
                    "ctx-clip",
                    &[
                        (CommandId::EditCut, "剪切"),
                        (CommandId::EditCopy, "复制"),
                        (CommandId::EditPaste, "粘贴"),
                    ],
                ),
                sep(),
                render_row(10, CommandId::EditCopyAsMarkdown, "复制为 Markdown"),
                render_row(11, CommandId::EditCopyAsPlainText, "复制为纯文本"),
                render_row(12, CommandId::EditCopyAsHtml, "复制为 HTML 代码"),
                render_row(13, CommandId::EditPasteAsPlain, "粘贴为纯文本"),
                sep(),
                render_strip(
                    "ctx-inline",
                    &[
                        (CommandId::FormatStrong, "加粗"),
                        (CommandId::FormatEmphasis, "斜体"),
                        (CommandId::FormatUnderline, "下划线"),
                        (CommandId::FormatCode, "代码"),
                    ],
                ),
                render_strip(
                    "ctx-block",
                    &[
                        (CommandId::ParagraphQuote, "引用"),
                        (CommandId::ParagraphOrderedList, "有序"),
                        (CommandId::ParagraphUnorderedList, "无序"),
                        (CommandId::ParagraphTaskList, "任务"),
                    ],
                ),
                sep(),
                render_row(20, CommandId::ParagraphTableInsert, "表格"),
                render_row(21, CommandId::ParagraphCodeFences, "代码块"),
                render_row(22, CommandId::ParagraphMathBlock, "公式块"),
                render_row(23, CommandId::FormatClear, "清除样式"),
            ]
        };

        let est_height = if ctx.source_mode { 160. } else { 340. };
        let vp = window.viewport_size();
        let left = f32::from(pos.x)
            .min((f32::from(vp.width) - 252.).max(8.))
            .max(8.);
        let top = f32::from(pos.y)
            .min((f32::from(vp.height) - est_height).max(32.))
            .max(32.);

        let panel = div()
            .id("context-menu")
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(244.))
            .py_1()
            .rounded_md()
            .bg(panel_bg)
            .border_1()
            .border_color(border)
            .shadow_md()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .children(children);

        Some(
            div()
                .id("context-menu-backdrop")
                .key_context("PapyrusMenuOpen")
                .absolute()
                .inset_0()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_menus(cx);
                    }),
                )
                .on_mouse_down(
                    gpui::MouseButton::Right,
                    cx.listener(|this, _, _, cx| {
                        this.close_menus(cx);
                    }),
                )
                .child(panel)
                .into_any_element(),
        )
    }
}
