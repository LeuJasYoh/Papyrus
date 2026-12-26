#![windows_subsystem = "windows"]

use gpui::Focusable;
mod export_ui;
mod logging;
mod menu_ui;
mod panels_ui;
mod prefs_view;
mod workspace_ui;
use panels_ui::{PreferencesPanelState, QuickOpenState, SearchDrawerState};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use workspace_ui::{Sidebar, SidebarTab, Tab};

use gpui::{
    Action, App, Bounds, Context, Entity, KeyBinding, PathPromptOptions, PromptLevel, SharedString,
    Window, WindowBounds, WindowOptions, actions, div, prelude::*, px, rgb, size,
};
use papyrus_commands::{MenuGroup, OverlayManager};
use papyrus_config::{AppSettings, SessionState, SessionStore, SettingsStore, StoragePaths};
use papyrus_core::Document;
use papyrus_editor::Editor;
use papyrus_theme::{ThemeId, ViewZoom};
use papyrus_vfs::{Encoding, FileSession, LoadedDocument};

actions!(
    papyrus,
    [
        NewFile,
        NewWindow,
        OpenFile,
        OpenFolder,
        OpenQuickly,
        ReopenClosed,
        OpenPreferences,
        SaveFile,
        SaveAs,
        SaveAsUtf8,
        CloseFile,
        Find,
        FindNext,
        FindPrev,
        Replace,
        ClearFormat,
        NextTab,
        ToggleSidebar,
        ShowOutline,
        ShowArticles,
        ShowFileTree,
        ShowSearch,
        SourceMode,
        ToggleStatusBar,
        ZoomIn,
        ZoomOut,
        ActualSize,
        DismissOverlay,
        ExportHtml,
        ExportHtmlPlain,
        ExportPdf,
        ExportDocx,
        ExportWithPrevious,
        // Increment C editing shortcuts
        FmtStrong,
        FmtEmphasis,
        FmtUnderline,
        FmtCode,
        FmtStrike,
        FmtLink,
        FmtImage,
        ParaH1,
        ParaH2,
        ParaH3,
        ParaH4,
        ParaH5,
        ParaH6,
        ParaBody,
        ParaHeadingUp,
        ParaHeadingDown,
        ParaTable,
        ParaOrderedList,
        ParaUnorderedList,
        ParaTaskList,
        ParaQuote,
        ParaCodeFence,
        ParaMathBlock,
        ParaIndent,
        ParaOutdent,
        EditCopyMd,
        EditPastePlain,
        EditSelectLine,
        EditMoveUp,
        EditMoveDown
    ]
);

#[derive(Clone, Copy)]
enum Navigation {
    New,
    Open,
    Close,
    CloseWindow,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SaveMode {
    Current,
    As,
    Utf8,
}

struct Papyrus {
    editor: Entity<Editor>,
    file: FileSession,
    busy: bool,
    status: String,
    indexing: Option<Arc<AtomicBool>>,
    tabs: Vec<Tab>,
    active_slot: usize,
    tab_clock: u64,
    sidebar: Sidebar,
    watching: bool,
    external_reload: Option<(PathBuf, u64, u64)>,
    settings: AppSettings,
    session_state: SessionState,
    active_theme: ThemeId,
    zoom: ViewZoom,
    zoom_hint_rev: u64,
    zoom_hint_visible: bool,
    open_menu: Option<MenuGroup>,
    context_menu_pos: Option<gpui::Point<gpui::Pixels>>,
    overlays: OverlayManager,
    search_drawer: SearchDrawerState,
    quick_open: QuickOpenState,
    prefs_panel: PreferencesPanelState,
    about_open: bool,
    safe_mode: bool,
    last_export: Option<export_ui::Format>,
    sidebar_before_source: Option<bool>,
    pending_close_after_save: Option<Navigation>,
}

impl Papyrus {
    fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        path: Option<PathBuf>,
        safe_mode: bool,
    ) -> Self {
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(Document::new(""), cx);
            editor.preferred_newline = "\r\n".into();
            editor
        });
        editor.read(cx).focus_handle(cx).focus(window, cx);
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| {
                if this.busy || this.any_dirty(cx) {
                    this.navigate(Navigation::CloseWindow, window, cx);
                    false
                } else {
                    true
                }
            })
            .unwrap_or(true)
        });
        let settings = if safe_mode {
            AppSettings::default()
        } else {
            StoragePaths::resolve()
                .ok()
                .and_then(|paths| SettingsStore::new(paths).load().ok())
                .map(|outcome| outcome.settings)
                .unwrap_or_default()
        };
        let active_theme = ThemeId::from_id(&settings.light_theme_id).unwrap_or_default();
        let zoom = ViewZoom::new(settings.default_zoom_level);
        let custom_font = settings
            .use_custom_font_size
            .then_some(settings.custom_font_size);
        let zoom_wheel = settings.zoom_by_ctrl_wheel;
        let dialect = settings.dialect.clone();
        let copy_md = settings.copy_markdown_by_default;
        let line_wise = settings.line_wise_copy_cut;
        let indent_sz = settings.indent_size;
        editor.update(cx, |e, cx| {
            e.theme_id = active_theme;
            e.zoom = zoom;
            e.custom_font_size = custom_font;
            e.zoom_by_ctrl_wheel = zoom_wheel;
            e.dialect = dialect;
            e.copy_markdown_by_default = copy_md;
            e.line_wise_copy_cut = line_wise;
            e.indent_size = indent_sz;
            cx.notify();
        });
        cx.subscribe_in(
            &editor,
            window,
            |this, _, event: &papyrus_editor::ZoomChanged, w, cx| {
                this.apply_zoom(event.0, w, cx);
            },
        )
        .detach();
        cx.subscribe_in(
            &editor,
            window,
            |this, _, event: &papyrus_editor::ContextMenuRequested, _, cx| {
                this.open_context_menu(event.0, cx);
            },
        )
        .detach();
        let session_state = if safe_mode {
            SessionState::default()
        } else {
            StoragePaths::resolve()
                .ok()
                .map(|paths| SessionStore::from_paths(&paths).load())
                .unwrap_or_default()
        };
        let search_drawer = SearchDrawerState::new(window, cx);
        let quick_open = QuickOpenState::new(window, cx);
        let prefs_panel = PreferencesPanelState::new(cx);
        let mut this = Self {
            editor,
            file: FileSession::new(),
            busy: false,
            status: if safe_mode {
                "安全模式 · 已跳过会话恢复与外部监听".into()
            } else {
                String::new()
            },
            indexing: None,
            tabs: vec![],
            active_slot: 0,
            tab_clock: 0,
            sidebar: Sidebar::new(window, cx),
            watching: false,
            external_reload: None,
            settings,
            session_state,
            active_theme,
            zoom,
            zoom_hint_rev: 0,
            zoom_hint_visible: false,
            open_menu: None,
            context_menu_pos: None,
            overlays: OverlayManager::new(),
            search_drawer,
            quick_open,
            prefs_panel,
            about_open: false,
            safe_mode,
            last_export: None,
            sidebar_before_source: None,
            pending_close_after_save: None,
        };
        if !safe_mode {
            this.start_watcher(window, cx);
        }
        if let Some(path) = path {
            this.open_path(path, window, cx);
        }
        this
    }

    fn cancel_index(&mut self) {
        if let Some(cancel) = self.indexing.take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    fn navigate(&mut self, navigation: Navigation, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            self.status = "正在处理文件，请稍候。".into();
            cx.notify();
            return;
        }
        let dirty = match navigation {
            Navigation::New | Navigation::Open => false,
            Navigation::Close => self.editor.read(cx).document.is_dirty(),
            Navigation::CloseWindow => self.any_dirty(cx),
        };
        if !dirty {
            self.navigate_confirmed(navigation, window, cx);
            return;
        }
        let generations = self.generations(cx);
        self.busy = true;
        let buttons = papyrus_app::unsaved_prompt::buttons();
        let answer = window.prompt(
            PromptLevel::Warning,
            "有未保存的修改",
            Some(if matches!(navigation, Navigation::CloseWindow) {
                "关闭窗口前是否保存未保存的修改？"
            } else {
                "关闭标签前是否保存本标签未保存的修改？"
            }),
            &buttons,
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let choice = answer.await;
            let _ = cx.update(|window, cx| {
                view.update(cx, |this, cx| {
                    this.busy = false;
                    if this.generations(cx) != generations {
                        cx.notify();
                        return;
                    }
                    match choice {
                        Ok(papyrus_app::unsaved_prompt::SAVE) => {
                            this.pending_close_after_save = Some(navigation);
                            this.save(SaveMode::Current, window, cx);
                        }
                        Ok(papyrus_app::unsaved_prompt::DISCARD) => {
                            this.navigate_confirmed(navigation, window, cx);
                        }
                        _ => {
                            // Cancel button or Esc: keep dirty tab safely open.
                        }
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    fn toggle_source_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_preview = self.editor.read(cx).is_preview();
        if !self.editor.read(cx).preview_available() {
            return;
        }
        self.editor
            .update(cx, |editor, cx| editor.toggle_preview(window, cx));
        if was_preview {
            // Entering source mode: remember sidebar state and temporarily hide it.
            self.sidebar_before_source = Some(self.sidebar.visible);
            if self.sidebar.visible {
                self.sidebar.visible = false;
            }
        } else if let Some(prev) = self.sidebar_before_source.take() {
            // Exiting source mode: restore previous sidebar visibility.
            self.sidebar.visible = prev;
            if prev {
                self.refresh_outline(window, cx);
            }
        }
        cx.notify();
    }

    fn open_new_window(&mut self, cx: &mut Context<Self>) {
        let safe_mode = self.safe_mode;
        let bounds = Bounds::centered(None, size(px(1024.), px(720.)), cx);
        let _ = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| Papyrus::new(window, cx, None, safe_mode)),
        );
    }

    fn reopen_closed_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.session_state.pop_closed() {
            if let Ok(paths) = StoragePaths::resolve() {
                let _ = SessionStore::from_paths(&paths).save(&self.session_state);
            }
            self.open_path(path, window, cx);
        } else {
            self.status = "暂无最近关闭的文件".into();
            cx.notify();
        }
    }

    fn delete_active_to_recycle_bin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.file.path().map(PathBuf::from) else {
            return;
        };
        match papyrus_platform::trash::move_to_recycle_bin(&path) {
            Ok(()) => {
                self.status = "已移入 Windows 回收站".into();
                self.close_tab(window, cx);
            }
            Err(err) => {
                self.status = format!("移入回收站失败 · {err}");
                cx.notify();
            }
        }
    }

    fn open_active_file_location(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.file.path() else {
            return;
        };
        if let Err(err) = papyrus_platform::trash::reveal_in_file_manager(path) {
            self.status = format!("打开位置失败 · {err}");
            cx.notify();
        }
    }

    fn open_logs_directory(&mut self, cx: &mut Context<Self>) {
        if let Ok(paths) = StoragePaths::resolve() {
            let _ = paths.ensure_dirs();
            let _ = papyrus_platform::trash::reveal_in_file_manager(&paths.logs_dir());
            self.status = "已打开本地日志目录".into();
            cx.notify();
        }
    }

    fn copy_sanitized_diagnostics(&mut self, cx: &mut Context<Self>) {
        let langs =
            papyrus_platform::spellcheck::supported_spellcheck_languages().unwrap_or_default();
        let summary = format!(
            "Papyrus {}\nOS: {}\nTheme: {}\nZoom: {}%\nSpellcheck packs: {:?}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            self.active_theme.id(),
            self.zoom.percent(),
            langs,
        );
        let _ = papyrus_platform::clipboard::write_clipboard_text_and_html(&summary, None);
        self.status = "已复制脱敏诊断摘要（不含任何文档内容或用户名路径）".into();
        cx.notify();
    }

    fn export_html_plain(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let doc = &self.editor.read(cx).document;
        if doc.is_large() {
            self.status = "大文件暂不支持无样式 HTML 导出".into();
            cx.notify();
            return;
        }
        let Ok(source) = doc.read(0..doc.len()) else {
            return;
        };
        let path = self.file.path().map(PathBuf::from);
        let dialect = self.settings.dialect.clone();
        let Ok(html) =
            papyrus_media::export::html_without_styles(&source, path.as_deref(), &dialect)
        else {
            return;
        };
        let dir = path
            .as_deref()
            .and_then(|p| p.parent())
            .map(PathBuf::from)
            .unwrap_or_else(default_save_directory);
        let pick = cx.prompt_for_new_path(&dir, Some("export-plain.html"));
        cx.spawn_in(window, async move |view, cx| {
            if let Ok(Ok(Some(target))) = pick.await {
                let res = papyrus_platform::atomic_write(
                    &target,
                    target.exists(),
                    |f| {
                        use std::io::Write;
                        f.write_all(html.as_bytes())
                    },
                    || Ok(()),
                );
                let _ = cx.update(|_, cx| {
                    let _ = view.update(cx, |this, cx| {
                        this.status = match res {
                            Ok(()) => "已导出无样式 HTML".into(),
                            Err(e) => format!("导出失败 · {e}"),
                        };
                        cx.notify();
                    });
                });
            }
        })
        .detach();
    }

    fn select_theme(&mut self, theme: ThemeId, cx: &mut Context<Self>) {
        self.active_theme = theme;
        self.editor.update(cx, |e, c| e.set_theme(theme, c));
        for tab in &self.tabs {
            tab.editor.update(cx, |e, c| e.set_theme(theme, c));
        }
        if theme.is_dark() {
            self.settings.dark_theme_id = theme.id().to_string();
        } else {
            self.settings.light_theme_id = theme.id().to_string();
        }
        if let Ok(paths) = StoragePaths::resolve() {
            let _ = SettingsStore::new(paths).save(&self.settings);
        }
        cx.notify();
    }

    fn apply_zoom(&mut self, zoom: ViewZoom, window: &mut Window, cx: &mut Context<Self>) {
        self.zoom = zoom;
        self.settings.default_zoom_level = zoom.level();
        self.editor.update(cx, |e, c| e.set_zoom(zoom, c));
        for tab in &self.tabs {
            tab.editor.update(cx, |e, c| e.set_zoom(zoom, c));
        }
        if let Ok(paths) = StoragePaths::resolve() {
            let _ = SettingsStore::new(paths).save(&self.settings);
        }
        self.zoom_hint_rev = self.zoom_hint_rev.wrapping_add(1);
        let rev = self.zoom_hint_rev;
        self.zoom_hint_visible = true;
        cx.spawn_in(window, async move |view, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(3000))
                .await;
            let _ = cx.update(|_, cx| {
                let _ = view.update(cx, |this, cx| {
                    if this.zoom_hint_rev == rev {
                        this.zoom_hint_visible = false;
                        cx.notify();
                    }
                });
            });
        })
        .detach();
        cx.notify();
    }

    fn navigate_confirmed(
        &mut self,
        navigation: Navigation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match navigation {
            Navigation::CloseWindow => {
                self.cancel_index();
                window.remove_window();
            }
            Navigation::Close => {
                if let Some(path) = self.file.path().map(PathBuf::from) {
                    self.session_state
                        .push_closed(path, self.settings.record_recent_files);
                    if let Ok(paths) = StoragePaths::resolve() {
                        let _ = SessionStore::from_paths(&paths).save(&self.session_state);
                    }
                }
                self.close_tab(window, cx);
            }
            Navigation::New => self.new_tab(window, cx),
            Navigation::Open => {
                self.busy = true;
                let version = self.editor.read(cx).document.version();
                let paths = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some("打开 Markdown 文件".into()),
                });
                cx.spawn_in(window, async move |view, cx| {
                    let chosen = paths.await;
                    let _ = cx.update(|window, cx| {
                        view.update(cx, |this, cx| {
                            this.busy = false;
                            if this.editor.read(cx).document.version() != version {
                                this.status = "文档在打开期间发生修改，请重新打开。".into();
                            } else {
                                match chosen {
                                    Ok(Ok(Some(paths))) => {
                                        if let Some(path) = paths.into_iter().next() {
                                            this.open_path(path, window, cx);
                                        }
                                    }
                                    Ok(Err(error)) => {
                                        this.status = format!("打开对话框失败 · {error}")
                                    }
                                    Err(error) => this.status = format!("打开对话框中断 · {error}"),
                                    Ok(Ok(None)) => {}
                                }
                            }
                            cx.notify();
                        })
                    });
                })
                .detach();
            }
        }
    }

    fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
            self.status = "不支持符号链接文件".into();
            cx.notify();
            return;
        }
        let path = std::fs::canonicalize(&path).unwrap_or(path);
        if self.select_path(&path, window, cx) {
            return;
        }
        self.busy = true;
        let version = self.editor.read(cx).document.version();
        self.status = format!("正在打开 {}…", path.display());
        let started = std::time::Instant::now();
        let task = cx
            .background_executor()
            .spawn(async move { papyrus_vfs::load(path) });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                view.update(cx, |this, cx| {
                    this.busy = false;
                    if this.editor.read(cx).document.version() != version {
                        this.status = "当前文件已修改，保留当前内容。请重试打开。".into();
                    } else {
                        match result {
                            Ok(loaded) => {
                                let bytes = loaded.document.len();
                                log::info!(
                                    "Loaded {bytes} logical bytes in {:?}",
                                    started.elapsed()
                                );
                                this.open_loaded(loaded, window, cx);
                                window.on_next_frame(move |window, _| {
                                    log::info!(
                                        "Document frame callback after {:?}, DPI scale {:.2}",
                                        started.elapsed(),
                                        window.scale_factor()
                                    );
                                });
                            }
                            Err(error) => this.status = format!("打开失败 · {error}"),
                        }
                    }
                    cx.notify();
                })
            });
        })
        .detach();
        cx.notify();
    }

    fn install(&mut self, loaded: LoadedDocument, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_index();
        self.external_reload = None;
        let large = loaded.document.is_large();
        let read_only = loaded.file.is_read_only();
        self.file = loaded.file;
        self.status = loaded.warning.unwrap_or_default();
        self.editor.update(cx, |editor, cx| {
            editor.replace_document(loaded.document, window, cx);
            editor.path = self.file.path().map(PathBuf::from);
            editor.read_only = read_only || large;
            editor.preferred_newline = self.file.preferred_newline().into();
        });
        self.open_workspace_parent();
        self.refresh_outline(window, cx);
        self.start_watcher(window, cx);
        if large && !read_only {
            self.start_index(window, cx);
        }
    }

    fn start_index(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let snapshot = self.editor.read(cx).document.snapshot();
        let cancel = Arc::new(AtomicBool::new(false));
        self.indexing = Some(cancel.clone());
        self.status = "正在建立大文件索引…".into();
        let worker_cancel = cancel.clone();
        let indexed = Arc::new(AtomicU64::new(0));
        let worker_progress = indexed.clone();
        let progress_cancel = cancel.clone();
        let total = snapshot.len();
        let index_started = std::time::Instant::now();
        cx.spawn_in(window, async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(200))
                    .await;
                let active = cx
                    .update(|_, cx| {
                        view.update(cx, |this, cx| {
                            if !this
                                .indexing
                                .as_ref()
                                .is_some_and(|current| Arc::ptr_eq(current, &progress_cancel))
                            {
                                return false;
                            }
                            let bytes = indexed.load(Ordering::Relaxed);
                            this.status = format!("正在建立大文件索引 · {bytes} / {total} B");
                            cx.notify();
                            true
                        })
                    })
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or(false);
                if !active {
                    break;
                }
            }
        })
        .detach();
        let task = cx
            .background_executor()
            .spawn(async move { snapshot.index_with_progress(&worker_cancel, &worker_progress) });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = cx.update(|_, cx| {
                view.update(cx, |this, cx| {
                    if !this
                        .indexing
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &cancel))
                    {
                        return;
                    }
                    this.indexing = None;
                    match result {
                        Ok(index) => {
                            log::info!("Index completed in {:?}: {} bytes, {} lines, {} bytes index capacity", index_started.elapsed(), index.indexed_bytes(), index.line_count(), index.memory_bytes());
                            let accepted = this.editor.update(cx, |editor, cx| {
                                editor.document.accept_index(&index)?;
                                editor.read_only = false;
                                cx.notify();
                                Ok::<(), std::io::Error>(())
                            });
                            this.status = match accepted {
                                Ok(()) => "大文件索引已完成".into(),
                                Err(error) => format!("索引校验失败 · {error}"),
                            };
                        }
                        Err(error) => this.status = format!("索引未完成 · {error}"),
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    fn save(&mut self, mode: SaveMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.editor.read(cx).read_only && mode != SaveMode::As {
            self.status = "当前文档只读，无法保存。".into();
            cx.notify();
            return;
        }
        if mode != SaveMode::Current || self.file.path().is_none() {
            let directory = self
                .file
                .path()
                .and_then(|p| p.parent())
                .map(|p| p.to_path_buf())
                .unwrap_or_else(default_save_directory);
            let suggestion = self
                .file
                .path()
                .and_then(|p| p.file_name())
                .and_then(|p| p.to_str())
                .unwrap_or("Untitled.md");
            let converted_name = (mode == SaveMode::Utf8).then(|| {
                let stem = self
                    .file
                    .path()
                    .and_then(|p| p.file_stem())
                    .and_then(|s| s.to_str())
                    .unwrap_or("Untitled");
                format!("{stem}.utf8.md")
            });
            let path = cx.prompt_for_new_path(
                &directory,
                Some(converted_name.as_deref().unwrap_or(suggestion)),
            );
            self.busy = true;
            cx.spawn_in(window, async move |view, cx| {
                let path = path.await;
                let _ = cx.update(|window, cx| {
                    view.update(cx, |this, cx| {
                        this.busy = false;
                        match path {
                            Ok(Ok(Some(path))) => this.save_snapshot(Some(path), mode, window, cx),
                            Ok(Err(error)) => {
                                this.pending_close_after_save = None;
                                this.status = format!("保存对话框失败 · {error}");
                            }
                            Err(error) => {
                                this.pending_close_after_save = None;
                                this.status = format!("保存对话框中断 · {error}");
                            }
                            Ok(Ok(None)) => {
                                this.pending_close_after_save = None;
                            }
                        }
                        cx.notify();
                    })
                });
            })
            .detach();
        } else {
            self.save_snapshot(None, mode, window, cx);
        }
    }

    fn save_snapshot(
        &mut self,
        path: Option<PathBuf>,
        mode: SaveMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self.editor.read(cx).document.snapshot();
        let content_id = self.editor.read(cx).document.content_id();
        if let Some(target) = &path {
            let target = target
                .file_name()
                .and_then(|name| {
                    target
                        .parent()
                        .and_then(|parent| parent.canonicalize().ok().map(|p| p.join(name)))
                })
                .unwrap_or_else(|| target.clone());
            if self
                .tabs
                .iter()
                .any(|tab| tab.file.path().is_some_and(|path| path == target))
            {
                self.status = "目标文件已在其他标签打开".into();
                cx.notify();
                return;
            }
        }
        let raw_copy = self.editor.read(cx).read_only;
        let mut file = std::mem::replace(&mut self.file, FileSession::new());
        self.busy = true;
        self.status = "正在保存…".into();
        let task = cx.background_executor().spawn(async move {
            let result = match path {
                Some(path) if raw_copy => file.save_original_copy(path),
                Some(path) if mode == SaveMode::Utf8 => file.save_as_utf8(&snapshot, path),
                Some(path) => file.save_as_overwrite(&snapshot, path),
                None => file.save_snapshot(&snapshot),
            };
            (file, result)
        });
        cx.spawn_in(window, async move |view, cx| {
            let (file, result) = task.await;
            let _ = cx.update(|window, cx| {
                view.update(cx, |this, cx| {
                    this.file = file;
                    this.busy = false;
                    let pending_nav = this.pending_close_after_save.take();
                    match result {
                        Ok(()) => {
                            if !raw_copy {
                                this.editor.update(cx, |editor, cx| {
                                    editor.path = this.file.path().map(PathBuf::from);
                                    editor.document.mark_saved(content_id);
                                    cx.notify();
                                });
                            }
                            this.status = if raw_copy {
                                "已另存原始字节副本"
                            } else if mode == SaveMode::Utf8 {
                                "已另存 UTF-8 副本"
                            } else {
                                "已保存"
                            }
                            .into();
                            if let Some(nav) = pending_nav {
                                let still_dirty = match nav {
                                    Navigation::Close => this.editor.read(cx).document.is_dirty(),
                                    Navigation::CloseWindow => this.any_dirty(cx),
                                    _ => false,
                                };
                                if !still_dirty {
                                    this.navigate_confirmed(nav, window, cx);
                                }
                            }
                        }
                        Err(error) => this.status = format!("保存失败 · {error}"),
                    }
                    cx.notify();
                })
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for Papyrus {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = self.editor.read(cx);
        let name = self
            .file
            .path()
            .and_then(|p| p.file_name())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "未命名.md".into());
        let dirty = editor.document.is_dirty();
        let size = editor.document.len();
        let title = format!("{}{} — Papyrus", name, if dirty { " •" } else { "" });
        window.set_window_title(&title);
        let session_status = if dirty
            && (self.status.is_empty()
                || matches!(self.status.as_str(), "已保存" | "已另存 UTF-8 副本"))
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
        let status = if editor.status.is_empty() {
            session_status.to_owned()
        } else {
            format!("{}  {}", session_status, editor.status)
        };
        let mode = if editor.read_only {
            "只读"
        } else if editor.is_preview() {
            "即时预览"
        } else {
            "源码"
        };
        let theme = papyrus_theme::preset(self.active_theme);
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
            editor.document.prefix(size).ok().map(|s| {
                let stats = papyrus_app::count_words_cjk(&s);
                let rt =
                    papyrus_app::reading_time_label(stats.words, self.settings.words_per_minute);
                format!("{} 词 · {}", stats.words, rt)
            })
        } else {
            None
        };
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(page_bg)
            .text_color(fg)
            .on_action(cx.listener(|this, _: &DismissOverlay, w, cx| {
                if this.open_menu.is_some() || this.context_menu_pos.is_some() {
                    this.close_menus(cx);
                } else if this.about_open {
                    this.about_open = false;
                    this.editor.read(cx).focus_handle(cx).focus(w, cx);
                    cx.notify();
                } else if this.quick_open.open {
                    this.quick_open.open = false;
                    this.editor.read(cx).focus_handle(cx).focus(w, cx);
                    cx.notify();
                } else if this.search_drawer.open {
                    this.close_search_drawer(w, cx);
                } else if this.prefs_panel.open {
                    this.close_preferences(w, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NewWindow, _, c| this.open_new_window(c)))
            .on_action(cx.listener(|this, _: &OpenQuickly, w, c| this.open_quick_open(w, c)))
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
            .on_action(cx.listener(|this, _: &ShowSearch, w, c| this.show_find(w, c)))
            .on_action(cx.listener(|this, _: &SourceMode, w, c| this.toggle_source_mode(w, c)))
            .on_action(cx.listener(|this, _: &ToggleStatusBar, _, c| {
                this.settings.show_status_bar = !this.settings.show_status_bar;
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
            .on_action(cx.listener(|this, _: &ExportHtml, w, c| {
                this.last_export = Some(export_ui::Format::Html);
                this.export_to(export_ui::Format::Html, w, c)
            }))
            .on_action(cx.listener(|this, _: &ExportHtmlPlain, w, c| {
                this.export_html_plain(w, c);
            }))
            .on_action(cx.listener(|this, _: &ExportPdf, w, c| {
                this.last_export = Some(export_ui::Format::Pdf);
                this.export_to(export_ui::Format::Pdf, w, c)
            }))
            .on_action(cx.listener(|this, _: &ExportDocx, w, c| {
                this.last_export = Some(export_ui::Format::Pandoc);
                this.export_to(export_ui::Format::Pandoc, w, c)
            }))
            .on_action(cx.listener(|this, _: &ExportWithPrevious, w, c| {
                if let Some(fmt) = this.last_export {
                    this.export_to(fmt, w, c);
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
                this.editor
                    .update(c, |e, c| e.toggle_line_prefix("1. ", w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaUnorderedList, w, c| {
                this.editor
                    .update(c, |e, c| e.toggle_line_prefix("- ", w, c));
            }))
            .on_action(cx.listener(|this, _: &ParaTaskList, w, c| {
                this.editor
                    .update(c, |e, c| e.toggle_line_prefix("- [ ] ", w, c));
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
            .when(!self.tabs.is_empty(), |d| d.child(self.tab_bar(cx)))
            .child(self.workspace_body(window, cx))
            .when(self.settings.show_status_bar, |d| {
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
                            themed_button("status-sidebar", "侧栏", hover_bg, hover_fg)
                                .on_click(cx.listener(|this, _, w, c| this.toggle_sidebar(w, c))),
                        )
                        .when(preview_available, |d| {
                            d.child(
                                themed_button(
                                    "status-source-mode",
                                    if is_source_mode {
                                        "退出源代码模式"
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
                            div()
                                .text_color(muted)
                                .child(encoding_label(self.file.encoding())),
                        )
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
                                .child("重置")
                                .on_click(cx.listener(|this, _, w, c| {
                                    this.apply_zoom(ViewZoom::reset(), w, c);
                                })),
                        ),
                )
            })
            .when_some(self.search_drawer_overlay(cx), |d, overlay| {
                d.child(overlay)
            })
            .when_some(self.quick_open_overlay(cx), |d, overlay| d.child(overlay))
            .when_some(self.preferences_overlay(cx), |d, overlay| d.child(overlay))
            .when_some(self.about_overlay(cx), |d, overlay| d.child(overlay))
            .when_some(self.menu_dropdown_overlay(cx), |d, overlay| {
                d.child(overlay)
            })
            .when_some(self.context_menu_overlay(window, cx), |d, overlay| {
                d.child(overlay)
            })
    }
}

fn default_save_directory() -> PathBuf {
    StoragePaths::resolve()
        .ok()
        .and_then(|paths| paths.ensure_documents_dir().ok())
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
}

fn encoding_label(encoding: Encoding) -> &'static str {
    match encoding {
        Encoding::Utf8 => "UTF-8",
        Encoding::Utf8Bom => "UTF-8 BOM",
        Encoding::Utf16Le => "UTF-16 LE",
        Encoding::Utf16LeBom => "UTF-16 LE BOM",
        Encoding::Utf16Be => "UTF-16 BE",
        Encoding::Utf16BeBom => "UTF-16 BE BOM",
        Encoding::Gbk => "GBK",
    }
}

fn themed_button(
    id: &'static str,
    label: &'static str,
    hover_bg: gpui::Rgba,
    hover_fg: gpui::Rgba,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .px_2()
        .py(px(2.))
        .rounded_sm()
        .text_xs()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
        .child(SharedString::from(label))
}

fn button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .px_2()
        .py(px(2.))
        .rounded_sm()
        .text_xs()
        .cursor_pointer()
        .hover(|s| s.opacity(0.75))
        .child(SharedString::from(label))
}

#[cfg(feature = "native-smoke")]
mod native_smoke;

#[derive(Debug, Default, PartialEq, Eq)]
struct CliArgs {
    safe_mode: bool,
    show_version: bool,
    native_smoke: bool,
    file_path: Option<PathBuf>,
}

fn parse_cli_args<I, S>(args: I) -> CliArgs
where
    I: IntoIterator<Item = S>,
    S: Into<std::ffi::OsString>,
{
    let mut parsed = CliArgs::default();
    let mut positional_only = false;
    for raw in args.into_iter().skip(1) {
        let os: std::ffi::OsString = raw.into();
        if !positional_only && let Some(flag) = os.to_str() {
            match flag {
                "--" => {
                    positional_only = true;
                    continue;
                }
                "--safe-mode" => {
                    parsed.safe_mode = true;
                    continue;
                }
                "--version" | "-V" => {
                    parsed.show_version = true;
                    continue;
                }
                "--native-smoke" => {
                    parsed.native_smoke = true;
                    continue;
                }
                _ if flag.starts_with("--") => {
                    continue;
                }
                _ => {}
            }
        }
        if parsed.file_path.is_none() && !os.is_empty() {
            parsed.file_path = Some(PathBuf::from(os));
        }
    }
    parsed
}

fn main() {
    let launch_started = std::time::Instant::now();
    let cli = parse_cli_args(std::env::args_os());
    if cli.show_version {
        let info = format!(
            "Papyrus {}\n原生 Windows Markdown 编辑器 (MIT 许可)\n零遥测 · 不上传任何文档",
            env!("CARGO_PKG_VERSION")
        );
        papyrus_platform::diagnostics::show_info_dialog("Papyrus 版本信息", &info);
        return;
    }
    logging::init();
    logging::install_panic_hook();
    log::info!(
        "Papyrus starting (version {}, safe_mode={})",
        env!("CARGO_PKG_VERSION"),
        cli.safe_mode
    );
    #[cfg(feature = "native-smoke")]
    if cli.native_smoke {
        return native_smoke::run();
    }
    match papyrus_platform::diagnostics::preflight_graphics() {
        papyrus_platform::diagnostics::GraphicsPreflight::Hardware => {}
        papyrus_platform::diagnostics::GraphicsPreflight::WarpFallback => {
            log::warn!(
                "Direct3D 11 hardware adapter unavailable; attempting WARP software fallback"
            );
        }
        papyrus_platform::diagnostics::GraphicsPreflight::Unavailable(reason) => {
            log::error!("Graphics preflight failed: {reason}");
            let log_hint = logging::log_file_path()
                .map(|p| format!("\n日志位置：{}", p.display()))
                .unwrap_or_default();
            let msg = format!(
                "无法初始化 Direct3D 图形环境，Papyrus 无法启动。\n\n\
                 原因：{reason}\n\
                 建议：更新显卡驱动，或在支持的桌面环境中运行，也可尝试通过“安全模式”（--safe-mode）排查。{log_hint}"
            );
            papyrus_platform::diagnostics::show_error_dialog("Papyrus 图形初始化失败", &msg);
            return;
        }
    }
    let path = cli.file_path;
    let safe_mode = cli.safe_mode;
    gpui_platform::application().run(move |cx: &mut App| {
        papyrus_editor::bind_keys(cx);
        cx.bind_keys([
            KeyBinding::new("ctrl-n", NewFile, None),
            KeyBinding::new("ctrl-shift-n", NewWindow, None),
            KeyBinding::new("ctrl-o", OpenFile, None),
            KeyBinding::new("ctrl-p", OpenQuickly, None),
            KeyBinding::new("ctrl-shift-t", ReopenClosed, None),
            KeyBinding::new("ctrl-,", OpenPreferences, None),
            KeyBinding::new("ctrl-s", SaveFile, None),
            KeyBinding::new("ctrl-shift-s", SaveAs, None),
            KeyBinding::new("ctrl-alt-s", SaveAsUtf8, None),
            KeyBinding::new("ctrl-shift-e", ExportWithPrevious, None),
            KeyBinding::new("ctrl-w", CloseFile, None),
            KeyBinding::new("ctrl-f", Find, None),
            KeyBinding::new("ctrl-h", Replace, None),
            KeyBinding::new("f3", FindNext, None),
            KeyBinding::new("shift-f3", FindPrev, None),
            KeyBinding::new("ctrl-tab", NextTab, None),
            KeyBinding::new("ctrl-/", SourceMode, None),
            KeyBinding::new("ctrl-shift-l", ToggleSidebar, None),
            KeyBinding::new("ctrl-shift-f", ShowSearch, None),
            KeyBinding::new("escape", DismissOverlay, Some("PapyrusMenuOpen")),
            KeyBinding::new("escape", DismissOverlay, Some("SearchPanel")),
            KeyBinding::new("escape", DismissOverlay, Some("QuickOpen")),
            KeyBinding::new("escape", DismissOverlay, Some("Preferences")),
            KeyBinding::new("escape", DismissOverlay, Some("AboutModal")),
        ]);
        let extra_bindings: Vec<KeyBinding> = [
            ("ctrl-\\", ClearFormat.boxed_clone(), Some("PapyrusEditor")),
            ("ctrl-shift-1", ShowOutline.boxed_clone(), None),
            ("ctrl-!", ShowOutline.boxed_clone(), None),
            ("ctrl-shift-2", ShowArticles.boxed_clone(), None),
            ("ctrl-@", ShowArticles.boxed_clone(), None),
            ("ctrl-shift-3", ShowFileTree.boxed_clone(), None),
            ("ctrl-#", ShowFileTree.boxed_clone(), None),
            ("ctrl-shift-=", ZoomIn.boxed_clone(), None),
            ("ctrl-+", ZoomIn.boxed_clone(), None),
            ("ctrl-shift--", ZoomOut.boxed_clone(), None),
            ("ctrl-_", ZoomOut.boxed_clone(), None),
            ("ctrl-shift-0", ActualSize.boxed_clone(), None),
            ("ctrl-)", ActualSize.boxed_clone(), None),
            // Increment C editing shortcuts (with Windows Shift normalization)
            ("ctrl-b", FmtStrong.boxed_clone(), Some("PapyrusEditor")),
            ("ctrl-i", FmtEmphasis.boxed_clone(), Some("PapyrusEditor")),
            ("ctrl-u", FmtUnderline.boxed_clone(), Some("PapyrusEditor")),
            ("ctrl-shift-`", FmtCode.boxed_clone(), Some("PapyrusEditor")),
            ("ctrl-~", FmtCode.boxed_clone(), Some("PapyrusEditor")),
            (
                "alt-shift-5",
                FmtStrike.boxed_clone(),
                Some("PapyrusEditor"),
            ),
            ("alt-%", FmtStrike.boxed_clone(), Some("PapyrusEditor")),
            ("ctrl-k", FmtLink.boxed_clone(), Some("PapyrusEditor")),
            (
                "ctrl-shift-i",
                FmtImage.boxed_clone(),
                Some("PapyrusEditor"),
            ),
            ("ctrl-1", ParaH1.boxed_clone(), Some("PapyrusEditor")),
            ("ctrl-2", ParaH2.boxed_clone(), Some("PapyrusEditor")),
            ("ctrl-3", ParaH3.boxed_clone(), Some("PapyrusEditor")),
            ("ctrl-4", ParaH4.boxed_clone(), Some("PapyrusEditor")),
            ("ctrl-5", ParaH5.boxed_clone(), Some("PapyrusEditor")),
            ("ctrl-6", ParaH6.boxed_clone(), Some("PapyrusEditor")),
            ("ctrl-0", ParaBody.boxed_clone(), Some("PapyrusEditor")),
            ("ctrl-=", ParaHeadingUp.boxed_clone(), Some("PapyrusEditor")),
            (
                "ctrl--",
                ParaHeadingDown.boxed_clone(),
                Some("PapyrusEditor"),
            ),
            ("ctrl-t", ParaTable.boxed_clone(), Some("PapyrusEditor")),
            (
                "ctrl-shift-[",
                ParaOrderedList.boxed_clone(),
                Some("PapyrusEditor"),
            ),
            (
                "ctrl-{",
                ParaOrderedList.boxed_clone(),
                Some("PapyrusEditor"),
            ),
            (
                "ctrl-shift-]",
                ParaUnorderedList.boxed_clone(),
                Some("PapyrusEditor"),
            ),
            (
                "ctrl-}",
                ParaUnorderedList.boxed_clone(),
                Some("PapyrusEditor"),
            ),
            (
                "ctrl-shift-x",
                ParaTaskList.boxed_clone(),
                Some("PapyrusEditor"),
            ),
            (
                "ctrl-shift-q",
                ParaQuote.boxed_clone(),
                Some("PapyrusEditor"),
            ),
            (
                "ctrl-shift-k",
                ParaCodeFence.boxed_clone(),
                Some("PapyrusEditor"),
            ),
            (
                "ctrl-shift-m",
                ParaMathBlock.boxed_clone(),
                Some("PapyrusEditor"),
            ),
            ("ctrl-]", ParaIndent.boxed_clone(), Some("PapyrusEditor")),
            ("ctrl-[", ParaOutdent.boxed_clone(), Some("PapyrusEditor")),
            (
                "ctrl-shift-c",
                EditCopyMd.boxed_clone(),
                Some("PapyrusEditor"),
            ),
            (
                "ctrl-shift-v",
                EditPastePlain.boxed_clone(),
                Some("PapyrusEditor"),
            ),
            (
                "ctrl-l",
                EditSelectLine.boxed_clone(),
                Some("PapyrusEditor"),
            ),
            ("alt-up", EditMoveUp.boxed_clone(), Some("PapyrusEditor")),
            (
                "alt-down",
                EditMoveDown.boxed_clone(),
                Some("PapyrusEditor"),
            ),
        ]
        .into_iter()
        .filter_map(|(k, a, ctx)| {
            let pred = ctx.and_then(|c| {
                gpui::KeyBindingContextPredicate::parse(c)
                    .ok()
                    .map(std::rc::Rc::new)
            });
            KeyBinding::load(k, a, pred, true, None, cx).ok()
        })
        .collect();
        cx.bind_keys(extra_bindings);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1024.), px(720.)), cx);
        let window_handle = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                move |window, cx| cx.new(|cx| Papyrus::new(window, cx, path, safe_mode)),
            )
            .expect("open Papyrus window");
        let _ = window_handle.update(cx, |_, window, _| {
            log::info!("Main window created in {:?}", launch_started.elapsed());
            window.on_next_frame(move |_, _| {
                logging::mark_first_frame_presented();
                log::info!("First frame presented in {:?}", launch_started.elapsed());
            });
        });
        cx.activate(true);
    });
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    #[test]
    fn parses_safe_mode_and_file_path_in_any_order() {
        let a = parse_cli_args(["papyrus.exe", "--safe-mode", r"D:\笔记\测试 文档.md"]);
        assert!(a.safe_mode);
        assert_eq!(a.file_path, Some(PathBuf::from(r"D:\笔记\测试 文档.md")));

        let b = parse_cli_args(["papyrus.exe", "notes.md", "--safe-mode"]);
        assert!(b.safe_mode);
        assert_eq!(b.file_path, Some(PathBuf::from("notes.md")));
    }

    #[test]
    fn double_dash_treats_following_argument_as_file_path() {
        let parsed = parse_cli_args(["papyrus.exe", "--", "--safe-mode.md"]);
        assert!(!parsed.safe_mode);
        assert_eq!(parsed.file_path, Some(PathBuf::from("--safe-mode.md")));
    }

    #[test]
    fn parses_version_flag() {
        let parsed = parse_cli_args(["papyrus.exe", "--version"]);
        assert!(parsed.show_version);
        assert!(parsed.file_path.is_none());
    }
}
