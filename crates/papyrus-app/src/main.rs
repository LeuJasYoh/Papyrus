#![windows_subsystem = "windows"]

mod file_ops;
mod font_loader;
mod placement;
mod recovery;
mod save;
mod shell;
mod theme_catalog;
use gpui::Focusable;
mod export_ui;
mod logging;
mod menu_ui;
mod panels_ui;
mod prefs_view;
mod theme_menu;
mod window_registry;
mod workspace_ui;
use panels_ui::{PreferencesPanelState, QuickOpenState, SearchDrawerState};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use workspace_ui::{KnowledgeUiState, Sidebar, SidebarTab, Tab, WorkspaceIndexState};

use gpui::{
    Action, App, Bounds, Context, Entity, KeyBinding, PathPromptOptions, PromptLevel, SharedString,
    Window, WindowBounds, WindowOptions, actions, div, prelude::*, px, rgb, size,
};
use papyrus_commands::{MenuGroup, OverlayManager};
use papyrus_config::{AppSettings, SessionState, SessionStore, SettingsStore, StoragePaths};
use papyrus_core::Document;
use papyrus_editor::Editor;
use papyrus_theme::{ResolvedTheme, ViewZoom};
use papyrus_vfs::{Encoding, FileSession, LoadedDocument};

actions!(
    papyrus,
    [
        NewFile,
        NewWindow,
        OpenFile,
        OpenFolder,
        OpenQuickly,
        QuickOpenUp,
        QuickOpenDown,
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

#[derive(Clone, Copy)]
struct AutoSaveAttempt {
    content_id: u64,
    retry_after: Option<std::time::Instant>,
}

struct Papyrus {
    saving: std::collections::HashMap<gpui::EntityId, Option<papyrus_core::Snapshot>>,
    last_auto_attempt: std::collections::HashMap<gpui::EntityId, AutoSaveAttempt>,
    recovery: recovery::Recovery,
    active_tab_id: workspace_ui::TabId,
    active_editor_subs: Vec<gpui::Subscription>,
    rendered_title: String,
    word_stats_cache: Option<(gpui::EntityId, u64, papyrus_app::WordStats)>,
    editor: Entity<Editor>,
    file: FileSession,
    busy: bool,
    status: String,
    indexing: Option<Arc<AtomicBool>>,
    export_cancel: Option<Arc<AtomicBool>>,
    tabs: Vec<Tab>,
    active_slot: usize,
    tab_clock: u64,
    tab_scroll_handle: gpui::ScrollHandle,
    tab_bar_layout: std::rc::Rc<std::cell::RefCell<workspace_ui::tab_drag::TabBarLayout>>,
    vacated_for_drag: bool,
    sidebar: Sidebar,
    workspace: WorkspaceIndexState,
    knowledge: KnowledgeUiState,
    pending_opens: std::collections::VecDeque<(PathBuf, Option<std::ops::Range<u64>>)>,
    pending_reveal: Option<(PathBuf, std::ops::Range<u64>)>,
    watching: bool,
    external_reload: Option<(PathBuf, u64, u64)>,
    settings: AppSettings,
    record_history: std::rc::Rc<std::cell::Cell<bool>>,
    session_state: std::rc::Rc<std::cell::RefCell<SessionState>>,
    font_request: font_loader::Request,
    active_theme: Arc<ResolvedTheme>,
    themes: Arc<papyrus_theme::Catalog>,
    dark_window: bool,
    zoom: ViewZoom,
    zoom_hint_rev: u64,
    zoom_hint_visible: bool,
    open_menu: Option<MenuGroup>,
    theme_menu: theme_menu::Navigation,
    file_submenu: Option<menu_ui::FileSubmenu>,
    menu_scroll: gpui::ScrollHandle,
    context_menu_pos: Option<gpui::Point<gpui::Pixels>>,
    overlays: OverlayManager,
    search_drawer: SearchDrawerState,
    quick_open: QuickOpenState,
    prefs_panel: PreferencesPanelState,
    about_open: bool,
    shortcuts_open: bool,
    export_dialog: Option<export_ui::ExportDialogState>,
    safe_mode: bool,
    last_export: Option<export_ui::LastExport>,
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
        theme_catalog::initialize(safe_mode, cx);
        let editor = cx.new(|cx| Editor::new(Document::new(""), cx));
        editor.read(cx).focus_handle(cx).focus(window, cx);
        let active_editor_subs = Self::attach_editor_subscriptions(&editor, window, cx);
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            // GPUI owns the HWND. Letting DefWindowProc handle WM_CLOSE would
            // destroy it before GPUI reads placement and revokes drag-and-drop.
            let _ = weak.update(cx, |this, cx| {
                this.navigate(Navigation::CloseWindow, window, cx);
            });
            false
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
        if !safe_mode {
            logging::set_debug_logging(settings.debug_logging);
        }
        let is_dark_window = matches!(
            window.appearance(),
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
        );
        let mut settings = settings;
        let service = cx.global::<theme_catalog::Themes>();
        service.prefs.apply(&mut settings);
        let themes = service.index.clone();
        let active_theme = service.resolve(&settings, is_dark_window);
        let initial_issue =
            theme_catalog::diagnostic(&themes, &settings, is_dark_window, &active_theme);
        let zoom = ViewZoom::new(settings.default_zoom_level);
        let custom_font = settings
            .use_custom_font_size
            .then_some(settings.custom_font_size);
        let zoom_wheel = settings.zoom_by_ctrl_wheel;
        let dialect = settings.dialect.clone();
        let copy_md = settings.copy_markdown_by_default;
        let line_wise = settings.line_wise_copy_cut;
        let indent_sz = settings.indent_size;
        let align_indent = settings.align_list_indent;
        let pair_brackets = settings.auto_pair_brackets;
        let pair_markdown = settings.auto_pair_markdown;
        let emoji_ac = settings.emoji_autocomplete;
        let auto_expand = settings.auto_expand_simple_blocks;
        let heading_style = settings.heading_style;
        editor.update(cx, |e, cx| {
            e.preferred_newline = default_newline(&settings).into();
            e.install_snapshot(active_theme.clone(), Default::default(), cx);
            e.zoom = zoom;
            e.custom_font_size = custom_font;
            e.zoom_by_ctrl_wheel = zoom_wheel;
            e.dialect = dialect;
            e.copy_markdown_by_default = copy_md;
            e.line_wise_copy_cut = line_wise;
            e.indent_size = indent_sz;
            e.align_list_indent = align_indent;
            e.auto_pair_brackets = pair_brackets;
            e.auto_pair_markdown = pair_markdown;
            e.emoji_autocomplete = emoji_ac;
            e.auto_expand_simple_blocks = auto_expand;
            e.heading_style = heading_style;
            cx.notify();
        });
        let session_state = if safe_mode || !settings.record_recent_files {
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
        let workspace = WorkspaceIndexState::new(window, cx);
        let knowledge = KnowledgeUiState::new(window, cx);
        let mut this = Self {
            saving: Default::default(),
            last_auto_attempt: Default::default(),
            recovery: Default::default(),
            active_tab_id: workspace_ui::next_tab_id(),
            active_editor_subs,
            rendered_title: String::new(),
            word_stats_cache: None,
            editor,
            file: FileSession::new(),
            busy: false,
            status: if safe_mode {
                "安全模式 · 已跳过会话恢复与外部监听".into()
            } else {
                String::new()
            },
            indexing: None,
            export_cancel: None,
            tabs: vec![],
            active_slot: 0,
            tab_clock: 0,
            tab_scroll_handle: gpui::ScrollHandle::new(),
            tab_bar_layout: std::rc::Rc::new(std::cell::RefCell::new(
                workspace_ui::tab_drag::TabBarLayout::default(),
            )),
            vacated_for_drag: false,
            sidebar: Sidebar::new(window, cx),
            workspace,
            knowledge,
            pending_opens: std::collections::VecDeque::new(),
            pending_reveal: None,
            watching: false,
            external_reload: None,
            record_history: std::rc::Rc::new(std::cell::Cell::new(settings.record_recent_files)),
            settings,
            session_state: std::rc::Rc::new(std::cell::RefCell::new(session_state)),
            font_request: Default::default(),
            active_theme,
            themes,
            dark_window: is_dark_window,
            zoom,
            zoom_hint_rev: 0,
            zoom_hint_visible: false,
            open_menu: None,
            theme_menu: Default::default(),
            file_submenu: None,
            menu_scroll: gpui::ScrollHandle::new(),
            context_menu_pos: None,
            overlays: OverlayManager::new(),
            search_drawer,
            quick_open,
            prefs_panel,
            about_open: false,
            shortcuts_open: false,
            export_dialog: None,
            safe_mode,
            last_export: None,
            sidebar_before_source: None,
            pending_close_after_save: None,
        };
        this.sync_auxiliary_editor_themes(cx);
        cx.observe_global_in::<theme_catalog::Themes>(window, |app, w, c| {
            app.dark_window = theme_catalog::dark(w);
            app.sync_snapshot(c);
        })
        .detach();
        cx.observe_window_appearance(window, |app, w, c| {
            app.dark_window = theme_catalog::dark(w);
            app.sync_snapshot(c);
        })
        .detach();
        cx.observe_window_activation(window, |_, w, cx| {
            if w.is_window_active() {
                window_registry::WindowRegistry::mark_active(cx, w.window_handle().window_id(), w);
            }
        })
        .detach();
        let init_dark = this.active_theme.is_dark;
        cx.on_next_frame(window, move |_, _, _| {
            papyrus_platform::sync_window_dark_titlebar(init_dark);
        });
        if !safe_mode {
            this.start_watcher(window, cx);
            this.start_recovery(window, cx);
        }
        if let Some(path) = path {
            this.open_path(path, window, cx);
        } else if !safe_mode {
            this.apply_startup_action(window, cx);
        }
        if let Some(message) = initial_issue {
            this.status = message;
        }
        if !this.active_theme.roles.embedded().is_empty() {
            this.request_fonts(true, cx);
        }
        this
    }

    /// Construct a new standalone Papyrus window that directly hosts a migrated
    /// [`workspace_ui::DetachedTab`] without creating a throwaway blank document
    /// or re-reading the file from disk.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_detached_host(
        window: &mut Window,
        cx: &mut Context<Self>,
        payload: workspace_ui::DetachedTab,
        safe_mode: bool,
        mut settings: AppSettings,
        session_state: std::rc::Rc<std::cell::RefCell<SessionState>>,
        record_history: std::rc::Rc<std::cell::Cell<bool>>,
    ) -> Self {
        theme_catalog::initialize(safe_mode, cx);
        let workspace_ui::DetachedTab {
            id: active_tab_id,
            editor,
            file,
            status,
            last_active,
            last_auto_attempt,
            live_draft,
            zoom,
        } = payload;
        let editor_id = editor.entity_id();
        let active_editor_subs = Self::attach_editor_subscriptions(&editor, window, cx);
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.navigate(Navigation::CloseWindow, window, cx);
            });
            false
        });
        let is_dark_window = matches!(
            window.appearance(),
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
        );
        let service = cx.global::<theme_catalog::Themes>();
        service.prefs.apply(&mut settings);
        let themes = service.index.clone();
        let active_theme = service.resolve(&settings, is_dark_window);
        let search_drawer = SearchDrawerState::new(window, cx);
        let quick_open = QuickOpenState::new(window, cx);
        let prefs_panel = PreferencesPanelState::new(cx);
        let workspace = WorkspaceIndexState::new(window, cx);
        let knowledge = KnowledgeUiState::new(window, cx);
        let mut recovery = recovery::Recovery::default();
        if let Some(draft) = live_draft {
            recovery.install_live_draft(editor_id, draft);
        }
        let mut auto_attempts = std::collections::HashMap::new();
        if let Some(attempt) = last_auto_attempt {
            auto_attempts.insert(editor_id, attempt);
        }
        let mut this = Self {
            saving: Default::default(),
            last_auto_attempt: auto_attempts,
            recovery,
            active_tab_id,
            active_editor_subs,
            rendered_title: String::new(),
            word_stats_cache: None,
            editor,
            file,
            busy: false,
            status,
            indexing: None,
            export_cancel: None,
            tabs: vec![],
            active_slot: 0,
            tab_clock: last_active,
            tab_scroll_handle: gpui::ScrollHandle::new(),
            tab_bar_layout: std::rc::Rc::new(std::cell::RefCell::new(
                workspace_ui::tab_drag::TabBarLayout::default(),
            )),
            vacated_for_drag: false,
            sidebar: Sidebar::new(window, cx),
            workspace,
            knowledge,
            pending_opens: std::collections::VecDeque::new(),
            pending_reveal: None,
            watching: false,
            external_reload: None,
            record_history,
            settings,
            session_state,
            font_request: Default::default(),
            active_theme,
            themes,
            dark_window: is_dark_window,
            zoom,
            zoom_hint_rev: 0,
            zoom_hint_visible: false,
            open_menu: None,
            theme_menu: Default::default(),
            file_submenu: None,
            menu_scroll: gpui::ScrollHandle::new(),
            context_menu_pos: None,
            overlays: OverlayManager::new(),
            search_drawer,
            quick_open,
            prefs_panel,
            about_open: false,
            shortcuts_open: false,
            export_dialog: None,
            safe_mode,
            last_export: None,
            sidebar_before_source: None,
            pending_close_after_save: None,
        };
        let ed = this.editor.clone();
        this.sync_editor_settings_with_zoom(&ed, true, cx);
        this.editor.update(cx, |e, c| {
            e.zoom = zoom;
            e.install_snapshot(
                this.active_theme.clone(),
                this.font_request.faces.clone(),
                c,
            );
        });
        this.sync_auxiliary_editor_themes(cx);
        cx.observe_global_in::<theme_catalog::Themes>(window, |app, w, c| {
            app.dark_window = theme_catalog::dark(w);
            app.sync_snapshot(c);
        })
        .detach();
        cx.observe_window_appearance(window, |app, w, c| {
            app.dark_window = theme_catalog::dark(w);
            app.sync_snapshot(c);
        })
        .detach();
        cx.observe_window_activation(window, |_, w, cx| {
            if w.is_window_active() {
                window_registry::WindowRegistry::mark_active(cx, w.window_handle().window_id(), w);
            }
        })
        .detach();
        let init_dark = this.active_theme.is_dark;
        cx.on_next_frame(window, move |_, _, _| {
            papyrus_platform::sync_window_dark_titlebar(init_dark);
        });
        if this.file.path().is_some() {
            this.attach_implicit_parent(window, cx);
        }
        this.sync_active_buffer_to_index(cx);
        if !safe_mode {
            this.start_watcher(window, cx);
            this.start_recovery(window, cx);
        }
        if this.editor.read(cx).document.is_large()
            && this.editor.read(cx).read_only
            && !this.file.is_read_only()
        {
            this.start_index(window, cx);
        }
        if !this.active_theme.roles.embedded().is_empty() {
            this.request_fonts(true, cx);
        }
        this
    }

    fn cancel_index(&mut self) {
        if let Some(cancel) = self.indexing.take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    fn navigate(&mut self, navigation: Navigation, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy
            || (matches!(navigation, Navigation::CloseWindow) && !self.saving.is_empty())
            || (matches!(navigation, Navigation::Close)
                && self.saving.contains_key(&self.editor.entity_id()))
        {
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
        if matches!(navigation, Navigation::CloseWindow) {
            self.focus_unsaved_tab(window, cx);
        }
        let generations = self.generations(cx);
        self.busy = true;
        let buttons = papyrus_app::unsaved_prompt::buttons();
        let answer = window.prompt(
            PromptLevel::Warning,
            "有未保存的修改",
            Some(if matches!(navigation, Navigation::CloseWindow) {
                "是否保存当前标签的修改？丢弃仅关闭当前标签，其他未保存的标签会逐一询问。"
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
                            if matches!(navigation, Navigation::CloseWindow)
                                && this
                                    .tabs
                                    .iter()
                                    .any(|t| t.editor.read(cx).document.is_dirty())
                            {
                                this.navigate_confirmed(Navigation::Close, window, cx);
                                this.navigate(Navigation::CloseWindow, window, cx);
                            } else {
                                this.navigate_confirmed(navigation, window, cx);
                            }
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
        self.open_new_window_with(None, None, cx);
    }

    fn open_new_window_with(
        &mut self,
        path: Option<PathBuf>,
        folder: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let safe_mode = self.safe_mode;
        let history = self.session_state.clone();
        let recording = self.record_history.clone();
        let bounds = Bounds::centered(None, size(px(1024.), px(720.)), cx);
        if let Ok(handle) = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    let mut app = Papyrus::new(window, cx, path, safe_mode);
                    app.session_state = history;
                    app.record_history = recording;
                    if let Some(dir) = folder {
                        app.open_folder_workspace(dir, window, cx);
                    }
                    app
                })
            },
        ) {
            let _ = handle.update(cx, |_, window, cx| {
                window_registry::WindowRegistry::register(cx, handle, window, safe_mode);
            });
        }
    }

    fn apply_startup_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use papyrus_config::StartupAction;
        match self.settings.startup_action {
            StartupAction::OpenNewBlank => {}
            StartupAction::OpenLastFile => {
                let candidate = {
                    let state = self.session_state.borrow();
                    state
                        .recent_files
                        .iter()
                        .chain(state.closed_files.iter())
                        .find(|p| p.is_file())
                        .cloned()
                };
                if let Some(file) = candidate {
                    self.open_path(file, window, cx);
                }
            }
            StartupAction::RestoreLastClosed => {
                let (folder, file) = {
                    let state = self.session_state.borrow();
                    let folder = state.last_folder.clone().filter(|p| p.is_dir());
                    let file = state
                        .recent_files
                        .iter()
                        .chain(state.closed_files.iter())
                        .find(|p| p.is_file())
                        .cloned();
                    (folder, file)
                };
                if let Some(dir) = folder {
                    self.open_folder_workspace(dir, window, cx);
                }
                if let Some(file) = file {
                    self.open_path(file, window, cx);
                }
            }
            StartupAction::OpenCustomFolder => {
                if let Some(dir) = self
                    .settings
                    .startup_folder
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(PathBuf::from)
                    .filter(|p| p.is_dir())
                {
                    self.open_folder_workspace(dir, window, cx);
                }
            }
        }
    }

    fn choose_startup_folder_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择启动目录".into()),
        });
        self.busy = true;
        cx.spawn_in(window, async move |view, cx| {
            let chosen = paths.await;
            let _ = cx.update(|_, cx| {
                view.update(cx, |this, cx| {
                    this.busy = false;
                    if let Ok(Ok(Some(list))) = chosen
                        && let Some(dir) = list.into_iter().next()
                    {
                        this.settings.startup_folder = Some(dir.to_string_lossy().into_owned());
                        this.persist_settings();
                        this.status = format!("已设置启动目录 · {}", dir.display());
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    fn ul_prefix(&self) -> &'static str {
        match self.settings.ul_style {
            papyrus_config::UnorderedListStyle::Dash => "- ",
            papyrus_config::UnorderedListStyle::Asterisk => "* ",
            papyrus_config::UnorderedListStyle::Plus => "+ ",
        }
    }

    fn ol_prefix(&self) -> &'static str {
        match self.settings.ol_style {
            papyrus_config::OrderedListStyle::Dot => "1. ",
            papyrus_config::OrderedListStyle::Paren => "1) ",
        }
    }

    fn task_prefix(&self) -> &'static str {
        match self.settings.ul_style {
            papyrus_config::UnorderedListStyle::Dash => "- [ ] ",
            papyrus_config::UnorderedListStyle::Asterisk => "* [ ] ",
            papyrus_config::UnorderedListStyle::Plus => "+ [ ] ",
        }
    }

    fn handle_external_drop(
        &mut self,
        paths: &gpui::ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use papyrus_config::DropAction;
        for raw in paths.paths() {
            let Ok(meta) = std::fs::symlink_metadata(raw) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                self.status = "不支持拖入符号链接".into();
                cx.notify();
                continue;
            }
            if meta.is_dir() {
                match self.settings.drop_folder_action {
                    DropAction::OpenInNewWindow => {
                        self.open_new_window_with(None, Some(raw.clone()), cx);
                    }
                    DropAction::OpenInCurrentWindow => {
                        self.open_folder_workspace(raw.clone(), window, cx);
                    }
                    DropAction::InsertLink => {
                        let label = raw
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| raw.display().to_string());
                        let href = format_link_target(
                            raw,
                            self.file.path(),
                            self.settings.prefer_relative_image_path,
                            self.settings.relative_path_with_dot,
                            self.settings.auto_escape_image_url,
                        );
                        let md = format!("[{label}]({href})");
                        self.insert_dropped_markdown(&md, window, cx);
                    }
                }
            } else if meta.is_file() {
                if is_image_path(raw) {
                    match self.prepare_dropped_image(raw) {
                        Ok(md) => self.insert_dropped_markdown(&md, window, cx),
                        Err(err) => {
                            self.status = format!("插入图片失败 · {err}");
                            cx.notify();
                        }
                    }
                } else {
                    match self.settings.drop_file_action {
                        DropAction::OpenInNewWindow => {
                            self.open_new_window_with(Some(raw.clone()), None, cx);
                        }
                        DropAction::OpenInCurrentWindow => {
                            self.open_path(raw.clone(), window, cx);
                        }
                        DropAction::InsertLink => {
                            let label = raw
                                .file_stem()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| raw.display().to_string());
                            let href = format_link_target(
                                raw,
                                self.file.path(),
                                self.settings.prefer_relative_image_path,
                                self.settings.relative_path_with_dot,
                                self.settings.auto_escape_image_url,
                            );
                            let md = format!("[{label}]({href})");
                            self.insert_dropped_markdown(&md, window, cx);
                        }
                    }
                }
            }
        }
    }

    fn insert_dropped_markdown(&mut self, md: &str, window: &mut Window, cx: &mut Context<Self>) {
        let caret = self.editor.read(cx).caret_offset();
        let next = caret + md.len() as u64;
        let _ = self.editor.update(cx, |e, c| {
            e.replace_range_undoable(caret..caret, md, next, window, c)
        });
        cx.notify();
    }

    fn prepare_dropped_image(&self, source: &std::path::Path) -> std::io::Result<String> {
        use papyrus_config::ImageInsertAction;
        let alt = source
            .file_stem()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "image".into());
        let doc_path = self.file.path();
        let target_path = match self.settings.image_insert_action {
            ImageInsertAction::KeepOriginal => source.to_path_buf(),
            action if self.settings.apply_image_rule_to_local => {
                if let Some(doc) = doc_path
                    && let Some(parent) = doc.parent()
                {
                    let dest_dir = match action {
                        ImageInsertAction::CopyToSameDir => parent.to_path_buf(),
                        ImageInsertAction::CopyToAssetsDir => parent.join("assets"),
                        ImageInsertAction::CopyToPerFileAssetsDir => {
                            let stem = doc
                                .file_stem()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "Untitled".into());
                            parent.join(format!("{stem}.assets"))
                        }
                        ImageInsertAction::CopyToCustomFolder
                        | ImageInsertAction::MoveToCustomFolder => {
                            let stem = doc
                                .file_stem()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "Untitled".into());
                            let raw = self
                                .settings
                                .custom_image_folder
                                .replace("${filename}", &stem);
                            let candidate = PathBuf::from(&raw);
                            if candidate.is_absolute() {
                                candidate
                            } else {
                                parent.join(candidate)
                            }
                        }
                        ImageInsertAction::KeepOriginal => parent.to_path_buf(),
                    };
                    std::fs::create_dir_all(&dest_dir)?;
                    let file_name = source
                        .file_name()
                        .ok_or_else(|| std::io::Error::other("missing image filename"))?;
                    let dest = unique_child_path(&dest_dir, file_name);
                    let bytes = std::fs::read(source)?;
                    papyrus_platform::atomic_write(
                        &dest,
                        false,
                        |f| {
                            use std::io::Write;
                            f.write_all(&bytes)
                        },
                        || Ok(()),
                    )?;
                    if action == ImageInsertAction::MoveToCustomFolder
                        && dest != source
                        && std::fs::metadata(&dest).is_ok_and(|m| m.len() == bytes.len() as u64)
                    {
                        let _ = std::fs::remove_file(source);
                    }
                    dest
                } else {
                    source.to_path_buf()
                }
            }
            _ => source.to_path_buf(),
        };
        let href = format_link_target(
            &target_path,
            doc_path,
            self.settings.prefer_relative_image_path,
            self.settings.relative_path_with_dot,
            self.settings.auto_escape_image_url,
        );
        Ok(format!("![{alt}]({href})"))
    }

    fn persist_history(&mut self) {
        if self.safe_mode {
            return;
        }
        if let Err(err) = StoragePaths::resolve()
            .and_then(|paths| SessionStore::from_paths(&paths).save(&self.session_state.borrow()))
        {
            self.status = format!("历史记录写入失败 · {err}");
        }
    }

    fn clear_history(&mut self) {
        self.session_state.borrow_mut().clear_recent();
        self.status = "已清除历史文件记录".into();
        self.persist_history();
    }

    fn new_extension(&self) -> &str {
        match self.settings.default_file_extension.as_str() {
            "markdown" => "markdown",
            "txt" => "txt",
            _ => "md",
        }
    }

    fn reopen_closed_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let path = self.session_state.borrow_mut().pop_closed();
        if let Some(path) = path {
            self.persist_history();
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
        if self.busy
            || self.saving.contains_key(&self.editor.entity_id())
            || self.editor.read(cx).document.is_dirty()
            || self.editor.read(cx).is_composing()
        {
            self.status = "请先完成编辑并保存，再移入回收站".into();
            cx.notify();
            return;
        }
        match papyrus_platform::trash::move_to_recycle_bin(&path) {
            Ok(()) => {
                self.close_tab(window, cx);
                self.trigger_workspace_scan(cx);
                self.rescan(cx);
                self.status = "已移入 Windows 回收站".into();
                cx.notify();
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
            self.active_theme.id,
            self.zoom.percent(),
            langs,
        );
        let _ = papyrus_platform::clipboard::write_clipboard_text_and_html(&summary, None);
        self.status = "已复制脱敏诊断摘要（不含任何文档内容或用户名路径）".into();
        cx.notify();
    }

    fn lang(&self) -> papyrus_commands::ResolvedLang {
        papyrus_commands::ResolvedLang::from_setting(
            self.settings.ui_language,
            &system_locale_tag(),
        )
    }

    fn choose_custom_image_folder_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择自定义图片存储目录".into()),
        });
        self.busy = true;
        cx.spawn_in(window, async move |view, cx| {
            let chosen = paths.await;
            let _ = cx.update(|_, cx| {
                view.update(cx, |this, cx| {
                    this.busy = false;
                    if let Ok(Ok(Some(list))) = chosen
                        && let Some(dir) = list.into_iter().next()
                    {
                        this.settings.custom_image_folder = dir.to_string_lossy().into_owned();
                        this.persist_settings();
                        this.status = format!("已设置图片目录 · {}", dir.display());
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    fn choose_pandoc_path_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择 Pandoc 可执行文件".into()),
        });
        self.busy = true;
        cx.spawn_in(window, async move |view, cx| {
            let chosen = paths.await;
            let _ = cx.update(|_, cx| {
                view.update(cx, |this, cx| {
                    this.busy = false;
                    if let Ok(Ok(Some(list))) = chosen
                        && let Some(exe) = list.into_iter().next()
                    {
                        this.settings.export.pandoc_path = exe.to_string_lossy().into_owned();
                        this.persist_settings();
                        this.status = format!("已设置 Pandoc 路径 · {}", exe.display());
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    fn save_all_dirty_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let mut saved_count = 0usize;
        let mut skipped_unnamed = 0usize;
        let mut failed = Vec::new();
        // Save named dirty background tabs synchronously via their own FileSession snapshots,
        // then save active tab via the standard async save path.
        for tab in &mut self.tabs {
            let dirty = tab.editor.read(cx).document.is_dirty();
            let ro = tab.editor.read(cx).read_only || tab.file.is_read_only();
            if !dirty || ro {
                continue;
            }
            if tab.file.path().is_none() {
                skipped_unnamed += 1;
                continue;
            }
            let snap = tab.editor.read(cx).document.snapshot();
            let cid = snap.content_id();
            match tab.file.save_snapshot(&snap) {
                Ok(()) => {
                    tab.editor.update(cx, |e, c| {
                        e.document.mark_saved(cid);
                        c.notify();
                    });
                    if !tab.editor.read(cx).document.is_dirty() {
                        let id = tab.editor.entity_id();
                        self.recovery.forget(id);
                        self.last_auto_attempt.remove(&id);
                    }
                    saved_count += 1;
                }
                Err(err) => failed.push(format!("{err}")),
            }
        }
        let active_dirty = self.editor.read(cx).document.is_dirty();
        if active_dirty {
            if self.file.path().is_some() {
                self.save(SaveMode::Current, window, cx);
                return;
            } else {
                skipped_unnamed += 1;
            }
        }
        self.status = if !failed.is_empty() {
            format!("保存全部部分失败 · {}", failed[0])
        } else if skipped_unnamed > 0 {
            format!("已保存 {saved_count} 篇，{skipped_unnamed} 篇未命名标签需另存为")
        } else if saved_count > 0 {
            format!("已保存全部 {saved_count} 篇修改")
        } else {
            "所有已命名标签均无未保存修改".into()
        };
        cx.notify();
    }

    fn dismiss_active_overlay(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if workspace_ui::tab_drag::TabDragController::is_dragging(cx) {
            cx.defer(|cx| {
                workspace_ui::tab_drag::TabDragController::cancel_active(cx);
            });
            cx.notify();
        } else if self.open_menu.is_some() || self.context_menu_pos.is_some() {
            self.close_menus(cx);
        } else if self.knowledge.rename.open {
            self.close_rename_modal(w, cx);
        } else if self.knowledge.link_picker.is_some() {
            self.knowledge.link_picker = None;
            self.editor.read(cx).focus_handle(cx).focus(w, cx);
            cx.notify();
        } else if self.knowledge.completion.open {
            self.dismiss_wikilink_completion(cx);
        } else if self.export_dialog.is_some() {
            self.close_export_dialog(w, cx);
        } else if self.shortcuts_open {
            self.shortcuts_open = false;
            self.editor.read(cx).focus_handle(cx).focus(w, cx);
            cx.notify();
        } else if self.about_open {
            self.about_open = false;
            self.editor.read(cx).focus_handle(cx).focus(w, cx);
            cx.notify();
        } else if self.quick_open.open {
            self.quick_open.open = false;
            self.editor.read(cx).focus_handle(cx).focus(w, cx);
            cx.notify();
        } else if self.search_drawer.open {
            self.close_search_drawer(w, cx);
        } else if self.prefs_panel.open {
            self.close_preferences(w, cx);
        }
    }

    fn sync_auxiliary_editor_themes(&self, cx: &mut Context<Self>) {
        for input in [
            &self.search_drawer.query_input,
            &self.search_drawer.replace_input,
            &self.quick_open.input,
            &self.prefs_panel.search_input,
            &self.workspace.search_input,
            &self.knowledge.rename.input,
            &self.sidebar.query,
        ] {
            input.update(cx, |e, c| {
                e.install_snapshot(
                    self.active_theme.clone(),
                    self.font_request.faces.clone(),
                    c,
                )
            });
        }
    }

    fn apply_zoom(&mut self, zoom: ViewZoom, window: &mut Window, cx: &mut Context<Self>) {
        self.zoom = zoom;
        self.settings.default_zoom_level = zoom.level();
        self.editor.update(cx, |e, c| e.set_zoom(zoom, c));
        for tab in &self.tabs {
            tab.editor.update(cx, |e, c| e.set_zoom(zoom, c));
        }
        self.zoom_hint_rev = self.zoom_hint_rev.wrapping_add(1);
        let rev = self.zoom_hint_rev;
        self.zoom_hint_visible = true;
        cx.spawn_in(window, async move |view, cx| {
            // Debounce disk persistence so rapid Ctrl+Wheel ticks stay silky-smooth.
            cx.background_executor()
                .timer(std::time::Duration::from_millis(350))
                .await;
            let _ = cx.update(|_, cx| {
                let _ = view.update(cx, |this, _| {
                    if this.zoom_hint_rev == rev {
                        this.persist_settings();
                    }
                });
            });
            cx.background_executor()
                .timer(std::time::Duration::from_millis(2650))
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
}

fn paths_equal(a: &std::path::Path, b: &std::path::Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(windows)]
    {
        let norm = |p: &std::path::Path| {
            p.to_string_lossy()
                .strip_prefix(r"\\?\")
                .unwrap_or(&p.to_string_lossy())
                .replace('/', "\\")
                .to_ascii_lowercase()
        };
        norm(a) == norm(b)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn is_image_path(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp"
            )
        })
}

fn unique_child_path(dir: &std::path::Path, file_name: &std::ffi::OsStr) -> PathBuf {
    let candidate = dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }
    let path = std::path::Path::new(file_name);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "image".into());
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    for idx in 1..10000u32 {
        let alt = dir.join(format!("{stem}-{idx}{ext}"));
        if !alt.exists() {
            return alt;
        }
    }
    candidate
}

fn format_link_target(
    target: &std::path::Path,
    document: Option<&std::path::Path>,
    prefer_relative: bool,
    with_dot: bool,
    escape_url: bool,
) -> String {
    let raw = if prefer_relative
        && let Some(doc_dir) = document.and_then(|p| p.parent())
        && let Some(rel) = relative_path(doc_dir, target)
    {
        if with_dot && !rel.starts_with('.') {
            format!("./{rel}")
        } else {
            rel
        }
    } else {
        target
            .to_string_lossy()
            .strip_prefix(r"\\?\")
            .unwrap_or(&target.to_string_lossy())
            .replace('\\', "/")
    };
    if escape_url {
        raw.replace(' ', "%20")
            .replace('(', "%28")
            .replace(')', "%29")
    } else {
        raw
    }
}

fn relative_path(base: &std::path::Path, target: &std::path::Path) -> Option<String> {
    let base_c = std::fs::canonicalize(base).unwrap_or_else(|_| base.to_path_buf());
    let target_c = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    let base_parts: Vec<_> = base_c.components().collect();
    let target_parts: Vec<_> = target_c.components().collect();
    if base_parts.first() != target_parts.first() {
        return None;
    }
    let common = base_parts
        .iter()
        .zip(target_parts.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let mut out = Vec::new();
    for _ in common..base_parts.len() {
        out.push("..".to_string());
    }
    for comp in &target_parts[common..] {
        out.push(comp.as_os_str().to_string_lossy().into_owned());
    }
    Some(out.join("/"))
}

fn default_newline(settings: &AppSettings) -> &'static str {
    match settings.default_line_ending {
        papyrus_config::DefaultLineEnding::Lf => "\n",
        papyrus_config::DefaultLineEnding::Crlf => "\r\n",
    }
}

fn default_save_directory() -> PathBuf {
    StoragePaths::resolve()
        .ok()
        .and_then(|paths| paths.ensure_documents_dir().ok())
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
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

fn system_locale_tag() -> String {
    papyrus_platform::system_locale_tag()
}

fn action_for_canonical_id(canonical: &str) -> Option<(Box<dyn Action>, Option<&'static str>)> {
    Some(match canonical {
        "file.new" => (NewFile.boxed_clone(), None),
        "file.new_window" => (NewWindow.boxed_clone(), None),
        "file.open" => (OpenFile.boxed_clone(), None),
        "file.open_quickly" => (OpenQuickly.boxed_clone(), None),
        "file.reopen_closed" => (ReopenClosed.boxed_clone(), None),
        "file.save" => (SaveFile.boxed_clone(), None),
        "file.save_as" => (SaveAs.boxed_clone(), None),
        "file.save_as_utf8" => (SaveAsUtf8.boxed_clone(), None),
        "file.export.with_previous" => (ExportWithPrevious.boxed_clone(), None),
        "file.preferences" => (OpenPreferences.boxed_clone(), None),
        "file.close" => (CloseFile.boxed_clone(), None),
        "edit.find_replace.find" => (Find.boxed_clone(), None),
        "edit.find_replace.replace" => (Replace.boxed_clone(), None),
        "edit.find_replace.find_next" => (FindNext.boxed_clone(), None),
        "edit.find_replace.find_previous" => (FindPrev.boxed_clone(), None),
        "view.toggle_sidebar" => (ToggleSidebar.boxed_clone(), None),
        "view.outline" => (ShowOutline.boxed_clone(), None),
        "view.articles" => (ShowArticles.boxed_clone(), None),
        "view.file_tree" => (ShowFileTree.boxed_clone(), None),
        "view.search" => (ShowSearch.boxed_clone(), None),
        "view.source_mode" => (SourceMode.boxed_clone(), None),
        "view.zoom_in" => (ZoomIn.boxed_clone(), None),
        "view.zoom_out" => (ZoomOut.boxed_clone(), None),
        "view.actual_size" => (ActualSize.boxed_clone(), None),
        "view.switch_documents" => (NextTab.boxed_clone(), None),
        "format.strong" => (FmtStrong.boxed_clone(), Some("PapyrusEditor")),
        "format.emphasis" => (FmtEmphasis.boxed_clone(), Some("PapyrusEditor")),
        "format.underline" => (FmtUnderline.boxed_clone(), Some("PapyrusEditor")),
        "format.code" => (FmtCode.boxed_clone(), Some("PapyrusEditor")),
        "format.strike" => (FmtStrike.boxed_clone(), Some("PapyrusEditor")),
        "format.hyperlink" => (FmtLink.boxed_clone(), Some("PapyrusEditor")),
        "format.image.insert_image" => (FmtImage.boxed_clone(), Some("PapyrusEditor")),
        "format.clear" => (ClearFormat.boxed_clone(), Some("PapyrusEditor")),
        _ => return None,
    })
}

pub(crate) fn bind_all_keybindings(
    custom: &std::collections::BTreeMap<String, String>,
    cx: &mut App,
) {
    cx.clear_key_bindings();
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
        KeyBinding::new("ctrl-alt-f", ShowSearch, None),
        KeyBinding::new("escape", DismissOverlay, Some("PapyrusMenuOpen")),
        KeyBinding::new("escape", DismissOverlay, Some("SearchPanel")),
        KeyBinding::new("escape", DismissOverlay, Some("QuickOpen")),
        KeyBinding::new("up", QuickOpenUp, Some("QuickOpen")),
        KeyBinding::new("down", QuickOpenDown, Some("QuickOpen")),
        KeyBinding::new("escape", DismissOverlay, Some("Preferences")),
        KeyBinding::new("escape", DismissOverlay, Some("AboutModal")),
        KeyBinding::new("escape", DismissOverlay, Some("ExportModal")),
    ]);
    let mut extra_bindings: Vec<KeyBinding> = [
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

    for (canonical, raw_key) in custom {
        let trimmed = raw_key.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((action, ctx)) = action_for_canonical_id(canonical) else {
            continue;
        };
        let pred = ctx.and_then(|c| {
            gpui::KeyBindingContextPredicate::parse(c)
                .ok()
                .map(std::rc::Rc::new)
        });
        if let Ok(binding) =
            KeyBinding::load(trimmed, action.boxed_clone(), pred.clone(), true, None, cx)
        {
            extra_bindings.push(binding);
        }
        let win_norm = papyrus_commands::normalize_windows_shift_shortcut(trimmed);
        if win_norm != trimmed
            && let Ok(binding) = KeyBinding::load(&win_norm, action, pred, true, None, cx)
        {
            extra_bindings.push(binding);
        }
    }
    cx.bind_keys(extra_bindings);
}

#[derive(Debug, Default, PartialEq, Eq)]
struct CliArgs {
    safe_mode: bool,
    show_version: bool,
    native_smoke: bool,
    new_window: bool,
    paths: Vec<PathBuf>,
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
                "--new-window" | "-n" => {
                    parsed.new_window = true;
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
        if !os.is_empty() {
            parsed.paths.push(PathBuf::from(os));
        }
    }
    parsed
}

fn absolutize_cli_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let cwd = std::env::current_dir().ok();
    paths
        .iter()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| {
            let candidate = if p.is_absolute() {
                p.clone()
            } else if let Some(cwd) = &cwd {
                cwd.join(p)
            } else {
                p.clone()
            };
            std::fs::canonicalize(&candidate).unwrap_or(candidate)
        })
        .collect()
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
        "Papyrus starting (version {}, safe_mode={}, new_window={}, paths={})",
        env!("CARGO_PKG_VERSION"),
        cli.safe_mode,
        cli.new_window,
        cli.paths.len()
    );
    let initial_paths = absolutize_cli_paths(&cli.paths);

    // Coordinate per-user, per-installation/config single-instance launch routing.
    // Safe mode and native smoke tests intentionally bypass coordination so they
    // never interfere with or hijack regular user instances.
    let mut ipc_server: Option<papyrus_platform::single_instance::SingleInstanceServer> = None;
    let mut ipc_rx: Option<
        std::sync::mpsc::Receiver<papyrus_platform::single_instance::LaunchRequest>,
    > = None;
    if !cli.safe_mode
        && !cli.native_smoke
        && let Ok(storage_paths) = StoragePaths::resolve()
    {
        let scope_id = storage_paths.instance_scope_id();
        let request = papyrus_platform::single_instance::LaunchRequest {
            new_window: cli.new_window,
            paths: initial_paths.clone(),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        match papyrus_platform::single_instance::acquire_or_forward(
            &scope_id,
            &request,
            move |req| {
                let _ = tx.send(req);
            },
        ) {
            papyrus_platform::single_instance::SingleInstanceOutcome::Primary(server) => {
                log::info!("Single-instance primary acquired (scope={scope_id})");
                ipc_server = Some(server);
                ipc_rx = Some(rx);
            }
            papyrus_platform::single_instance::SingleInstanceOutcome::ForwardedToPrimary => {
                log::info!(
                    "Forwarded launch request to running primary instance (scope={scope_id})"
                );
                return;
            }
            papyrus_platform::single_instance::SingleInstanceOutcome::FallbackStandalone(
                reason,
            ) => {
                log::warn!(
                    "Single-instance coordination fell back to standalone mode (scope={scope_id}): {reason}"
                );
            }
        }
    }

    let catalog = match theme_catalog::discover(cli.safe_mode) {
        Ok(catalog) => catalog,
        Err(error) => {
            log::error!("{error}");
            eprintln!("{error}");
            if !cli.native_smoke {
                papyrus_platform::diagnostics::show_error_dialog("Papyrus", &error);
            }
            std::process::exit(2)
        }
    };
    #[cfg(feature = "native-smoke")]
    if cli.native_smoke {
        return native_smoke::run(catalog, cli.safe_mode);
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
    struct SingleInstanceGuard(
        #[allow(dead_code)] Option<papyrus_platform::single_instance::SingleInstanceServer>,
    );
    impl gpui::Global for SingleInstanceGuard {}

    let safe_mode = cli.safe_mode;
    gpui_platform::application().run(move |cx: &mut App| {
        // Store the single-instance IPC server as an App global so it stays alive
        // for the full lifetime of the GPUI event loop (the run closure returns
        // immediately after opening the initial window).
        cx.set_global(SingleInstanceGuard(ipc_server));
        let startup_settings = if safe_mode {
            Default::default()
        } else {
            StoragePaths::resolve()
                .ok()
                .and_then(|paths| SettingsStore::new(paths).load().ok())
                .map(|o| o.settings)
                .unwrap_or_default()
        };
        theme_catalog::install(catalog, &startup_settings, cx);
        bind_all_keybindings(&startup_settings.custom_keybindings, cx);
        cx.on_window_closed(|cx, id| {
            workspace_ui::tab_drag::TabDragController::on_window_closed(id, cx);
            window_registry::WindowRegistry::unregister(cx, id);
            log::info!("Closed {id:?}, {} windows remaining", cx.windows().len());
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = placement::startup(startup_settings.remember_window, cx);
        let mut boot_paths = initial_paths;
        let first_path = if boot_paths.is_empty() {
            None
        } else {
            Some(boot_paths.remove(0))
        };
        let window_handle = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(bounds),
                    ..Default::default()
                },
                move |window, cx| {
                    cx.new(|cx| {
                        let mut app = Papyrus::new(window, cx, first_path, safe_mode);
                        if !boot_paths.is_empty() {
                            app.enqueue_open_paths(boot_paths, window, cx);
                        }
                        app
                    })
                },
            )
            .expect("open Papyrus window");
        let _ = window_handle.update(cx, |_, window, cx| {
            window_registry::WindowRegistry::register(cx, window_handle, window, safe_mode);
            log::info!("Main window created in {:?}", launch_started.elapsed());
            window.on_next_frame(move |_, _| {
                logging::mark_first_frame_presented();
                log::info!("First frame presented in {:?}", launch_started.elapsed());
            });
        });
        if let Some(rx) = ipc_rx {
            let rx = Arc::new(std::sync::Mutex::new(rx));
            cx.spawn(async move |cx| {
                loop {
                    let rx_bg = Arc::clone(&rx);
                    let next = cx
                        .background_executor()
                        .spawn(async move {
                            let guard = rx_bg.lock().ok()?;
                            guard.recv().ok()
                        })
                        .await;
                    let Some(req) = next else {
                        break;
                    };
                    cx.update(|cx| {
                        window_registry::WindowRegistry::route_launch_request(req, cx);
                    });
                }
            })
            .detach();
        }
        cx.activate(true);
    });
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    #[gpui::test]
    fn document_defaults_only_apply_to_new_tabs(cx: &mut gpui::TestAppContext) {
        let (app, cx) = cx.add_window_view(|w, cx| Papyrus::new(w, cx, None, true));
        cx.update(|w, cx| {
            app.update(cx, |app, cx| {
                assert_eq!(app.editor.read(cx).preferred_newline, "\r\n");
                app.settings.default_line_ending = papyrus_config::DefaultLineEnding::Lf;
                app.settings.default_file_extension = "txt".into();
                app.new_tab(w, cx);
                assert_eq!(app.editor.read(cx).preferred_newline, "\n");
                assert_eq!(app.tabs[0].editor.read(cx).preferred_newline, "\r\n");
                assert_eq!(app.new_extension(), "txt");
                app.settings.default_file_extension = "../outside".into();
                assert_eq!(app.new_extension(), "md");
            })
        });
    }

    #[gpui::test]
    fn reopening_with_encoding_protects_preedit_and_dirty_text(cx: &mut gpui::TestAppContext) {
        use gpui::EntityInputHandler;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("encoding.md");
        std::fs::write(&file, "原文").unwrap();
        let (app, cx) = cx.add_window_view(|w, cx| Papyrus::new(w, cx, None, true));
        cx.update(|w, cx| {
            app.update(cx, |app, cx| {
                app.install(papyrus_vfs::load(&file).unwrap(), w, cx);
                app.editor.update(cx, |editor, cx| {
                    editor.set_preview(false, cx);
                    editor.select_all(w, cx);
                    editor.replace_and_mark_text_in_range(None, "ni", Some(2..2), w, cx);
                });
                app.choose_encoding(w, cx);
                assert!(!app.busy);
                assert!(app.editor.read(cx).is_composing());
                app.editor.update(cx, |editor, cx| {
                    editor.replace_text_in_range(None, "你", w, cx);
                });
                app.choose_encoding(w, cx);
                assert!(!app.busy);
                let doc = &app.editor.read(cx).document;
                assert!(doc.is_dirty());
                assert_eq!(doc.read(0..doc.len()).unwrap(), "你");
                assert_eq!(std::fs::read_to_string(&file).unwrap(), "原文");
            })
        });
        assert!(!cx.has_pending_prompt());
    }

    #[gpui::test]
    fn closing_from_clean_tab_prompts_for_each_unsaved_document(cx: &mut gpui::TestAppContext) {
        let (app, cx) = cx.add_window_view(|w, cx| Papyrus::new(w, cx, None, true));
        cx.update(|w, cx| {
            app.update(cx, |app, cx| {
                for text in ["甲", "乙"] {
                    app.editor.update(cx, |e, _| {
                        e.document.replace(0..0, text).unwrap();
                    });
                    app.new_tab(w, cx);
                }
                app.navigate(Navigation::CloseWindow, w, cx);
                assert_eq!(app.editor.read(cx).document.prefix(8).unwrap(), "甲");
            })
        });
        cx.simulate_prompt_answer(papyrus_app::unsaved_prompt::LABEL_DISCARD);
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer(papyrus_app::unsaved_prompt::LABEL_CANCEL);
        cx.run_until_parked();
        cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                assert!(!app.busy);
                assert_eq!(app.tabs.len(), 1);
                assert_eq!(app.editor.read(cx).document.prefix(8).unwrap(), "乙");
                assert!(app.editor.read(cx).document.is_dirty());
            })
        });
    }

    #[gpui::test]
    fn reset_to_defaults_restores_history_recording_flag(cx: &mut gpui::TestAppContext) {
        let (app, cx) = cx.add_window_view(|w, cx| Papyrus::new(w, cx, None, true));
        cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                app.record_history.set(false);
                app.apply_pref_mutation(
                    papyrus_config::SettingsMutation::SetRecordRecentFiles(false),
                    cx,
                );
                assert!(!app.record_history.get());
                assert!(!app.settings.record_recent_files);

                app.apply_pref_mutation(papyrus_config::SettingsMutation::ResetToDefaults, cx);
                assert!(app.record_history.get());
                assert!(app.settings.record_recent_files);
            })
        });
    }

    #[gpui::test]
    fn preferences_wiring_for_auto_pair_lists_startup_and_image_drop(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::EntityInputHandler;
        let dir = tempfile::tempdir().unwrap();
        let note = dir.path().join("doc.md");
        let img = dir.path().join("my photo.png");
        std::fs::write(&note, "hello").unwrap();
        std::fs::write(&img, b"PNGDATA").unwrap();

        let (app, cx) = cx.add_window_view(|w, cx| Papyrus::new(w, cx, None, true));
        cx.update(|w, cx| {
            app.update(cx, |app, cx| {
                // 1. Auto-pair brackets and Markdown delimiters + skip-over closer.
                app.settings.auto_pair_brackets = true;
                app.settings.auto_pair_markdown = true;
                app.sync_all_editors_and_persist(cx);
                app.editor.update(cx, |e, c| {
                    e.replace_text_in_range(None, "(", w, c);
                    assert_eq!(e.document.prefix(16).unwrap(), "()");
                    assert_eq!(e.caret_offset(), 1);
                    e.replace_text_in_range(None, "x", w, c);
                    e.replace_text_in_range(None, ")", w, c);
                    assert_eq!(e.document.prefix(16).unwrap(), "(x)");
                    assert_eq!(e.caret_offset(), 3);
                    e.replace_text_in_range(None, "`", w, c);
                    assert_eq!(e.document.prefix(16).unwrap(), "(x)``");
                });

                // 2. List marker preferences.
                app.settings.ul_style = papyrus_config::UnorderedListStyle::Asterisk;
                app.settings.ol_style = papyrus_config::OrderedListStyle::Paren;
                assert_eq!(app.ul_prefix(), "* ");
                assert_eq!(app.ol_prefix(), "1) ");
                assert_eq!(app.task_prefix(), "* [ ] ");

                // 3. Image drop copy + relative path + ./ prefix + URL escaping.
                let loaded = papyrus_vfs::load(&note).unwrap();
                app.file = loaded.file;
                app.settings.image_insert_action =
                    papyrus_config::ImageInsertAction::CopyToAssetsDir;
                app.settings.apply_image_rule_to_local = true;
                app.settings.prefer_relative_image_path = true;
                app.settings.relative_path_with_dot = true;
                app.settings.auto_escape_image_url = true;
                let md = app.prepare_dropped_image(&img).unwrap();
                assert_eq!(md, "![my photo](./assets/my%20photo.png)");
                assert_eq!(
                    std::fs::read(dir.path().join("assets").join("my photo.png")).unwrap(),
                    b"PNGDATA"
                );
                // Second drop never clobbers existing image copy.
                let md2 = app.prepare_dropped_image(&img).unwrap();
                assert_eq!(md2, "![my photo](./assets/my%20photo-1.png)");

                // 4. Startup custom folder wiring.
                app.settings.startup_action = papyrus_config::StartupAction::OpenCustomFolder;
                app.settings.startup_folder = Some(dir.path().to_string_lossy().into_owned());
                app.apply_startup_action(w, cx);
                assert!(app.sidebar.visible);
                assert_eq!(app.sidebar.tab, SidebarTab::Files);
                assert!(app.workspace.root.is_some());
            })
        });
    }

    #[gpui::test]
    fn toggle_preview_preserves_caret_and_viewport_anchor(cx: &mut gpui::TestAppContext) {
        let (app, cx) = cx.add_window_view(|w, cx| Papyrus::new(w, cx, None, true));
        cx.update(|w, cx| {
            app.update(cx, |app, cx| {
                let sample = "# 标题\n\n".repeat(40);
                app.editor.update(cx, |e, c| {
                    e.replace_document(Document::new(&sample), w, c);
                    e.reveal(120..128, w, c);
                    e.align_viewport(96.0, c);
                    assert!(e.is_preview());
                    e.toggle_preview(w, c);
                    assert!(!e.is_preview());
                    assert_eq!(e.caret_offset(), 128);
                    assert_eq!(e.viewport_anchor(), 96.0);
                    e.toggle_preview(w, c);
                    assert!(e.is_preview());
                    assert_eq!(e.caret_offset(), 128);
                    assert_eq!(e.viewport_anchor(), 96.0);
                });
            })
        });
    }

    #[test]
    fn parses_safe_mode_and_file_path_in_any_order() {
        let a = parse_cli_args(["papyrus.exe", "--safe-mode", r"D:\笔记\测试 文档.md"]);
        assert!(a.safe_mode);
        assert!(!a.new_window);
        assert_eq!(a.paths, vec![PathBuf::from(r"D:\笔记\测试 文档.md")]);

        let b = parse_cli_args(["papyrus.exe", "notes.md", "--safe-mode"]);
        assert!(b.safe_mode);
        assert_eq!(b.paths, vec![PathBuf::from("notes.md")]);

        let c = parse_cli_args([
            "papyrus.exe",
            "--new-window",
            r"D:\笔记\第一篇.md",
            r"D:\笔记\第二 篇.md",
        ]);
        assert!(c.new_window);
        assert_eq!(
            c.paths,
            vec![
                PathBuf::from(r"D:\笔记\第一篇.md"),
                PathBuf::from(r"D:\笔记\第二 篇.md"),
            ]
        );
    }

    #[test]
    fn double_dash_treats_following_argument_as_file_path() {
        let parsed = parse_cli_args(["papyrus.exe", "--", "--safe-mode.md"]);
        assert!(!parsed.safe_mode);
        assert_eq!(parsed.paths, vec![PathBuf::from("--safe-mode.md")]);
    }

    #[gpui::test]
    fn save_and_tab_switch_during_ime_preedit_and_case_variant_save_as(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::EntityInputHandler;
        let dir = tempfile::tempdir().unwrap();
        let file_a = dir.path().join("Alpha.md");
        std::fs::write(&file_a, "原始中文").unwrap();

        let (app, cx) = cx.add_window_view(|w, cx| Papyrus::new(w, cx, None, true));
        cx.update(|w, cx| {
            app.update(cx, |app, cx| {
                let loaded = papyrus_vfs::load(&file_a).unwrap();
                app.install(loaded, w, cx);
                // Start IME preedit without committing.
                app.editor.update(cx, |e, c| {
                    e.replace_and_mark_text_in_range(None, "weiwancheng", Some(11..11), w, c);
                    assert!(e.is_composing());
                });
                // Saving during IME preedit must never write uncommitted pinyin to disk.
                app.save(SaveMode::Current, w, cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(&file_a).unwrap(), "原始中文");

        cx.update(|w, cx| {
            app.update(cx, |app, cx| {
                // Switching tab suspends editor and clears preedit without polluting document.
                app.new_tab(w, cx);
                assert!(!app.tabs[0].editor.read(cx).is_composing());
                assert_eq!(
                    app.tabs[0].editor.read(cx).document.prefix(64).unwrap(),
                    "原始中文"
                );
                // On Windows, Save As to a case-variant of an already-open tab is blocked.
                #[cfg(windows)]
                {
                    let case_variant = dir.path().join("alpha.md");
                    app.save_snapshot(Some(case_variant), SaveMode::As, w, cx);
                    assert_eq!(app.status, "目标文件已在其他标签打开");
                }
            })
        });
    }

    #[gpui::test]
    fn ime_cancel_over_selection_never_dirties_autosaves_or_creates_drafts(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::EntityInputHandler;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ImeCancel.md");
        std::fs::write(&file, "已有原文𠮷").unwrap();

        let (app, cx) = cx.add_window_view(|w, cx| Papyrus::new(w, cx, None, true));
        cx.update(|w, cx| {
            app.update(cx, |app, cx| {
                let loaded = papyrus_vfs::load(&file).unwrap();
                app.install(loaded, w, cx);
                app.editor.update(cx, |e, c| {
                    e.set_preview(false, c);
                    e.select_all(w, c);
                    let ver = e.document.version();
                    e.replace_and_mark_text_in_range(None, "ni", Some(2..2), w, c);
                    assert!(e.is_composing());
                    // Windows WM_IME_COMPOSITION(lparam == 0) cancel path:
                    e.replace_text_in_range(None, "", w, c);
                    assert!(!e.is_composing());
                    assert_eq!(e.document.version(), ver);
                    assert!(!e.document.is_dirty());
                    assert!(!e.document.can_undo());
                    assert_eq!(e.document.read(0..e.document.len()).unwrap(), "已有原文𠮷");
                });
                // Auto-save must remain a no-op even when enabled, and no draft may be created.
                app.settings.auto_save_enabled = true;
                app.auto_save(false, w, cx);
                assert!(!app.editor.read(cx).document.is_dirty());
                assert_eq!(app.recovery.live_count(), 0);
            });
        });
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "已有原文𠮷");
    }

    #[gpui::test]
    fn all_top_menu_commands_and_preferences_work_end_to_end(cx: &mut gpui::TestAppContext) {
        use gpui::EntityInputHandler;
        use papyrus_commands::{CommandId, evaluate_command};

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("note.md"), "# 标题\n\n正文").unwrap();
        std::fs::write(dir.path().join("code.rs"), "fn main() {}").unwrap();
        let img = dir.path().join("pic.png");
        std::fs::write(&img, b"IMGDATA").unwrap();

        let (app, cx) = cx.add_window_view(|w, cx| Papyrus::new(w, cx, None, true));
        cx.update(|w, cx| {
            app.update(cx, |app, cx| {
                // 1. Clean untitled doc: Undo/Redo, SaveAll, ReopenClosed, FileDelete, TaskToggle, ListIndent disabled.
                let ctx0 = app.command_context(cx);
                assert!(!evaluate_command(CommandId::EditUndo, &ctx0).enabled);
                assert!(!evaluate_command(CommandId::EditRedo, &ctx0).enabled);
                assert!(!evaluate_command(CommandId::FileSaveAll, &ctx0).enabled);
                assert!(!evaluate_command(CommandId::FileReopenClosed, &ctx0).enabled);
                assert!(!evaluate_command(CommandId::FileDelete, &ctx0).enabled);
                assert!(!evaluate_command(CommandId::ParagraphTaskToggle, &ctx0).enabled);
                assert!(!evaluate_command(CommandId::ParagraphListIndent, &ctx0).enabled);

                // 2. Execute paragraph & format menu commands cleanly.
                app.editor.update(cx, |e, c| {
                    e.replace_text_in_range(None, "示例文本", w, c);
                });
                let ctx1 = app.command_context(cx);
                assert!(evaluate_command(CommandId::EditUndo, &ctx1).enabled);
                assert!(evaluate_command(CommandId::FileSaveAll, &ctx1).enabled);

                app.execute_menu_command(CommandId::ParagraphH2, w, cx);
                assert_eq!(
                    app.editor.read(cx).document.prefix(64).unwrap(),
                    "## 示例文本"
                );
                app.execute_menu_command(CommandId::ParagraphHeadingUp, w, cx);
                assert_eq!(
                    app.editor.read(cx).document.prefix(64).unwrap(),
                    "# 示例文本"
                );
                app.execute_menu_command(CommandId::ParagraphBody, w, cx);
                assert_eq!(app.editor.read(cx).document.prefix(64).unwrap(), "示例文本");

                // Setext heading style preference
                app.settings.heading_style = papyrus_config::HeadingStyle::Setext;
                app.sync_all_editors_and_persist(cx);
                app.execute_menu_command(CommandId::ParagraphH1, w, cx);
                assert!(
                    app.editor
                        .read(cx)
                        .document
                        .prefix(64)
                        .unwrap()
                        .contains("===")
                );
                app.execute_menu_command(CommandId::ParagraphBody, w, cx);
                assert_eq!(app.editor.read(cx).document.prefix(64).unwrap(), "示例文本");
                app.settings.heading_style = papyrus_config::HeadingStyle::Atx;
                app.sync_all_editors_and_persist(cx);

                // Task list with `*` marker + task toggle + aligned list indent
                app.settings.ul_style = papyrus_config::UnorderedListStyle::Asterisk;
                app.settings.align_list_indent = true;
                app.sync_all_editors_and_persist(cx);
                app.execute_menu_command(CommandId::ParagraphTaskList, w, cx);
                assert_eq!(
                    app.editor.read(cx).document.prefix(64).unwrap(),
                    "* [ ] 示例文本"
                );
                assert!(app.command_context(cx).in_task_list);
                assert!(app.command_context(cx).in_list);
                app.execute_menu_command(CommandId::ParagraphTaskToggle, w, cx);
                assert_eq!(
                    app.editor.read(cx).document.prefix(64).unwrap(),
                    "* [x] 示例文本"
                );
                app.execute_menu_command(CommandId::ParagraphListIndent, w, cx);
                assert_eq!(
                    app.editor.read(cx).document.prefix(64).unwrap(),
                    "  * [x] 示例文本"
                );
                app.execute_menu_command(CommandId::ParagraphListOutdent, w, cx);
                assert_eq!(
                    app.editor.read(cx).document.prefix(64).unwrap(),
                    "* [x] 示例文本"
                );

                // Format inline styles & Clear Format
                app.editor.update(cx, |e, c| {
                    e.replace_document(Document::new("重点文字"), w, c);
                    e.reveal(0..e.document.len(), w, c);
                });
                app.execute_menu_command(CommandId::FormatStrong, w, cx);
                assert_eq!(
                    app.editor.read(cx).document.prefix(64).unwrap(),
                    "**重点文字**"
                );
                app.execute_menu_command(CommandId::EditSelectAll, w, cx);
                app.execute_menu_command(CommandId::FormatClear, w, cx);
                assert_eq!(app.editor.read(cx).document.prefix(64).unwrap(), "重点文字");

                // Emoji autocomplete preference
                app.settings.emoji_autocomplete = true;
                app.sync_all_editors_and_persist(cx);
                app.editor.update(cx, |e, c| {
                    e.replace_document(Document::new(""), w, c);
                    e.replace_text_in_range(None, ":smile", w, c);
                    e.replace_text_in_range(None, ":", w, c);
                    assert_eq!(e.document.prefix(32).unwrap(), "😄");
                });

                // Line-wise cut deletes the full line when selection is empty
                app.settings.line_wise_copy_cut = true;
                app.sync_all_editors_and_persist(cx);
                app.editor.update(cx, |e, c| {
                    e.replace_document(Document::new("第一行\n第二行"), w, c);
                    e.reveal(0..0, w, c);
                });
                w.dispatch_action(Box::new(papyrus_editor::Cut), cx);
                app.editor.update(cx, |e, _c| {
                    let range = e.document.read(0..e.document.len()).unwrap();
                    assert!(!range.is_empty());
                });

                // UI language live switch
                app.apply_pref_mutation(
                    papyrus_config::SettingsMutation::SetUiLanguage(papyrus_config::UiLanguage::En),
                    cx,
                );
                assert_eq!(app.lang(), papyrus_commands::ResolvedLang::En);
                app.apply_pref_mutation(
                    papyrus_config::SettingsMutation::SetUiLanguage(
                        papyrus_config::UiLanguage::ZhHans,
                    ),
                    cx,
                );
                assert_eq!(app.lang(), papyrus_commands::ResolvedLang::ZhHans);

                // Custom keybindings display + live rebind + reset
                app.settings
                    .custom_keybindings
                    .insert("view.source_mode".into(), "f2".into());
                bind_all_keybindings(&app.settings.custom_keybindings, cx);
                assert_eq!(app.active_shortcut_display(CommandId::ViewSourceMode), "f2");

                // Help -> Shortcuts modal opens and closes
                app.execute_menu_command(CommandId::HelpShortcuts, w, cx);
                assert!(app.shortcuts_open);
                app.shortcuts_open = false;

                // Theme selection persists in the active appearance slot even when picking dark theme on light window
                app.dispatch_theme(
                    papyrus_commands::ThemeAction::SelectTheme("papyrus-tex-fd".into()),
                    w,
                    cx,
                );
                assert_eq!(app.active_theme.id, "papyrus-tex-fd");
                assert_eq!(app.settings.light_theme_id, "papyrus-tex-fd");

                // File tree filter mode (Supported vs All vs Custom)
                let sup = papyrus_workspace::directory_with_filter(dir.path(), false, false, &[])
                    .unwrap();
                assert!(sup.iter().any(|e| e.path.ends_with("note.md")));
                assert!(!sup.iter().any(|e| e.path.ends_with("code.rs")));
                let all =
                    papyrus_workspace::directory_with_filter(dir.path(), false, true, &[]).unwrap();
                assert!(all.iter().any(|e| e.path.ends_with("code.rs")));

                // MoveToCustomFolder moves image without overwriting existing target
                let loaded = papyrus_vfs::load(dir.path().join("note.md")).unwrap();
                app.file = loaded.file;
                app.settings.image_insert_action =
                    papyrus_config::ImageInsertAction::MoveToCustomFolder;
                app.settings.custom_image_folder = "media".into();
                app.settings.apply_image_rule_to_local = true;
                let md = app.prepare_dropped_image(&img).unwrap();
                assert!(md.contains("media/pic.png"));
                assert!(
                    !img.exists(),
                    "MoveToCustomFolder should remove original after verified copy"
                );
                assert_eq!(
                    std::fs::read(dir.path().join("media").join("pic.png")).unwrap(),
                    b"IMGDATA"
                );
            })
        });
    }

    #[test]
    fn parses_version_flag() {
        let parsed = parse_cli_args(["papyrus.exe", "--version"]);
        assert!(parsed.show_version);
        assert!(parsed.paths.is_empty());
    }

    #[gpui::test]
    fn default_launch_routing_reuses_window_dedups_across_windows_and_protects_dirty_tabs(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let file_a = dir.path().join("中文 文档 A.md");
        let file_b = dir.path().join("Doc_B.md");
        std::fs::write(&file_a, "# 文档 A").unwrap();
        std::fs::write(&file_b, "# 文档 B").unwrap();

        let win1 = cx.open_window(size(px(1024.), px(720.)), |w, cx| {
            Papyrus::new(w, cx, None, false)
        });
        win1.update(cx, |_, w, cx| {
            window_registry::WindowRegistry::register(cx, win1, w, false);
        })
        .unwrap();

        // 1. Routing file_a into a clean blank window reuses the blank tab (total 1 tab).
        cx.update(|cx| {
            window_registry::WindowRegistry::route_launch_request(
                papyrus_platform::single_instance::LaunchRequest {
                    new_window: false,
                    paths: vec![file_a.clone()],
                },
                cx,
            );
        });
        cx.run_until_parked();
        win1.update(cx, |app, _, cx| {
            assert_eq!(app.tabs.len(), 0, "clean blank tab should be reused");
            assert!(app.file.path().is_some_and(|p| paths_equal(p, &file_a)));
            assert_eq!(app.editor.read(cx).document.prefix(32).unwrap(), "# 文档 A");
        })
        .unwrap();

        // 2. Routing file_b + case-variant of file_a into the same window opens file_b as a
        //    new tab and never duplicates file_a.
        #[cfg(windows)]
        let file_a_variant = PathBuf::from(file_a.to_string_lossy().to_ascii_uppercase());
        #[cfg(not(windows))]
        let file_a_variant = file_a.clone();
        cx.update(|cx| {
            window_registry::WindowRegistry::route_launch_request(
                papyrus_platform::single_instance::LaunchRequest {
                    new_window: false,
                    paths: vec![file_b.clone(), file_a_variant],
                },
                cx,
            );
        });
        cx.run_until_parked();
        win1.update(cx, |app, _, _| {
            assert_eq!(
                app.tabs.len(),
                1,
                "should have exactly 2 tabs total (A and B)"
            );
            assert!(app.has_open_path(&file_a));
            assert!(app.has_open_path(&file_b));
        })
        .unwrap();

        // 3. A dirty unnamed tab is NEVER overwritten when routing a new file.
        let file_c = dir.path().join("doc_c.md");
        std::fs::write(&file_c, "# 文档 C").unwrap();
        win1.update(cx, |app, w, cx| {
            app.new_tab(w, cx);
            app.editor.update(cx, |e, _| {
                e.document.replace(0..0, "未保存草稿").unwrap();
            });
            assert!(!app.can_reuse_active_blank_tab(cx));
        })
        .unwrap();
        cx.update(|cx| {
            window_registry::WindowRegistry::route_launch_request(
                papyrus_platform::single_instance::LaunchRequest {
                    new_window: false,
                    paths: vec![file_c.clone()],
                },
                cx,
            );
        });
        cx.run_until_parked();
        win1.update(cx, |app, _, cx| {
            // Dirty unnamed tab must still exist untouched alongside A, B, and C.
            assert_eq!(app.tabs.len(), 3);
            let preserved = std::iter::once(&app.editor)
                .chain(app.tabs.iter().map(|t| &t.editor))
                .any(|e| {
                    e.read(cx).document.is_dirty()
                        && e.read(cx).document.prefix(32).unwrap() == "未保存草稿"
                });
            assert!(preserved, "dirty unnamed tab must never be overwritten");
        })
        .unwrap();

        // 4. Opening file_a from a second window deduplicates across windows instead of opening a duplicate session.
        let win2 = cx.open_window(size(px(1024.), px(720.)), |w, cx| {
            Papyrus::new(w, cx, None, false)
        });
        win2.update(cx, |_, w, cx| {
            window_registry::WindowRegistry::register(cx, win2, w, false);
        })
        .unwrap();
        win2.update(cx, |app, w, cx| {
            app.open_path(file_a.clone(), w, cx);
        })
        .unwrap();
        cx.run_until_parked();
        win2.update(cx, |app, _, _| {
            assert!(
                !app.has_open_path(&file_a),
                "second window must not create duplicate editing session for file already open in win1"
            );
        })
        .unwrap();
        win1.update(cx, |app, _, _| {
            assert!(
                app.file.path().is_some_and(|p| paths_equal(p, &file_a)),
                "win1 should have switched focus to file_a tab"
            );
        })
        .unwrap();
    }

    #[gpui::test]
    fn implicit_parent_is_shallow_and_multi_window_shares_workspace_safely(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let top_note = dir.path().join("poem.md");
        let sibling_note = dir.path().join("sibling.md");
        let nested_dir = dir.path().join("nested");
        std::fs::create_dir_all(&nested_dir).unwrap();
        std::fs::write(&top_note, "# 诗经\n\n关关雎鸠，参见 [[sibling]]\n").unwrap();
        std::fs::write(&sibling_note, "# 同级笔记\n\n同级内容\n").unwrap();
        std::fs::write(
            nested_dir.join("huge.json"),
            format!("{{\"blob\":\"{}\"}}", "x".repeat(65_536)),
        )
        .unwrap();

        let win1 = cx.open_window(size(px(1024.), px(720.)), |w, cx| {
            Papyrus::new(w, cx, None, true)
        });
        win1.update(cx, |app, w, cx| {
            let loaded = papyrus_vfs::load(&top_note).unwrap();
            app.install(loaded, w, cx);
            assert_eq!(
                app.workspace.mode,
                workspace_ui::WorkspaceMode::ImplicitParent
            );
        })
        .unwrap();
        cx.run_until_parked();

        // Implicit parent scan is shallow (no nested huge.json) and retains zero disk bodies.
        win1.update(cx, |app, _, _| {
            let guard = app.workspace.index.read().unwrap();
            let stats = guard.stats();
            assert_eq!(stats.in_memory_body_bytes, 0);
            assert!(
                guard.quick_open("huge.json", 10).is_empty(),
                "implicit parent must not recursively index nested JSON"
            );
            assert!(!guard.quick_open("sibling", 10).is_empty());
        })
        .unwrap();

        // Second window opening the same explicit folder shares the exact same FolderIndex Arc.
        let win2 = cx.open_window(size(px(1024.), px(720.)), |w, cx| {
            Papyrus::new(w, cx, None, true)
        });
        win2.update(cx, |app, w, cx| {
            app.open_folder_workspace(dir.path().to_path_buf(), w, cx);
            assert_eq!(app.workspace.mode, workspace_ui::WorkspaceMode::Explicit);
        })
        .unwrap();
        cx.run_until_parked();

        let idx1 = win1
            .update(cx, |app, _, _| app.workspace.index.clone())
            .unwrap();
        let idx2 = win2
            .update(cx, |app, _, _| app.workspace.index.clone())
            .unwrap();
        cx.update(|cx| {
            assert_eq!(workspace_ui::WorkspaceRegistry::workspace_count(cx), 1);
        });
        {
            let guard = idx2.read().unwrap();
            assert_eq!(guard.stats().in_memory_body_bytes, 0);
            assert!(
                !guard.backlinks("sibling.md").is_empty(),
                "explicit folder index must preserve backlinks without retaining bodies"
            );
        }
        assert!(Arc::ptr_eq(&idx1, &idx2));

        // Detaching window 1 preserves window 2; detaching window 2 releases the registry entry.
        win1.update(cx, |app, _, cx| app.detach_workspace(cx))
            .unwrap();
        cx.update(|cx| {
            assert_eq!(workspace_ui::WorkspaceRegistry::workspace_count(cx), 1);
        });
        win2.update(cx, |app, _, cx| app.detach_workspace(cx))
            .unwrap();
        cx.update(|cx| {
            assert_eq!(workspace_ui::WorkspaceRegistry::workspace_count(cx), 0);
        });
    }

    #[gpui::test]
    fn shared_scan_survives_origin_close_and_discard_restores_disk_links(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::EntityInputHandler;
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.md");
        std::fs::write(&a, "# Original\n\n[[b]] #original\n").unwrap();
        std::fs::write(dir.path().join("b.md"), "# B\n").unwrap();
        let first = cx.open_window(size(px(1024.), px(720.)), |w, cx| {
            Papyrus::new(w, cx, None, true)
        });
        let second = cx.open_window(size(px(1024.), px(720.)), |w, cx| {
            Papyrus::new(w, cx, None, true)
        });
        first
            .update(cx, |app, w, cx| {
                app.install(papyrus_vfs::load(&a).unwrap(), w, cx);
                app.open_folder_workspace(dir.path().to_path_buf(), w, cx);
            })
            .unwrap();
        second
            .update(cx, |app, w, cx| {
                app.open_folder_workspace(dir.path().to_path_buf(), w, cx)
            })
            .unwrap();
        // Close the initiating window before the background completion runs.
        first
            .update(cx, |app, w, cx| {
                app.detach_workspace(cx);
                w.remove_window();
            })
            .unwrap();
        cx.run_until_parked();
        second
            .update(cx, |app, _, cx| {
                let key = app.workspace.registry_key.as_ref().unwrap();
                let registry = cx.global::<workspace_ui::WorkspaceRegistry>();
                let entry = registry.get(key).unwrap();
                assert!(
                    !entry.scanning,
                    "shared scan must finish without its origin window"
                );
                assert!(!entry.index.read().unwrap().backlinks("b.md").is_empty());
            })
            .unwrap();
        let third = cx.open_window(size(px(1024.), px(720.)), |w, cx| {
            Papyrus::new(w, cx, None, true)
        });
        third
            .update(cx, |app, w, cx| {
                app.install(papyrus_vfs::load(&a).unwrap(), w, cx);
                app.editor.update(cx, |e, cx| {
                    e.select_all(w, cx);
                    e.replace_text_in_range(None, "# Changed\n\nNo links", w, cx);
                });
                app.sync_all_open_tabs_to_index(cx);
            })
            .unwrap();
        cx.run_until_parked();
        second
            .update(cx, |app, _, _| {
                assert!(
                    app.workspace
                        .index
                        .read()
                        .unwrap()
                        .backlinks("b.md")
                        .is_empty()
                );
            })
            .unwrap();
        third
            .update(cx, |app, w, cx| {
                app.detach_workspace(cx);
                w.remove_window();
            })
            .unwrap();
        cx.run_until_parked();
        second
            .update(cx, |app, _, _| {
                assert!(
                    !app.workspace
                        .index
                        .read()
                        .unwrap()
                        .backlinks("b.md")
                        .is_empty(),
                    "discard must restore disk links in surviving window"
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn tab_reorder_and_cross_window_migration_preserves_full_editing_session(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::EntityInputHandler;
        let dir = tempfile::tempdir().unwrap();
        let file_a = dir.path().join("alpha.md");
        let file_b = dir.path().join("beta.md");
        let disk_body_a =
            "# Alpha 标题\r\n\r\n第一段磁盘原文。\r\n\r\n第二段用于验证滚动与选区。\r\n";
        std::fs::write(&file_a, disk_body_a).unwrap();
        std::fs::write(&file_b, "# Beta\n\nSecond document.\n").unwrap();

        let win1 = cx.open_window(size(px(1024.), px(720.)), |w, cx| {
            Papyrus::new(w, cx, None, true)
        });
        let win2 = cx.open_window(size(px(1024.), px(720.)), |w, cx| {
            Papyrus::new(w, cx, None, true)
        });
        win1.update(cx, |app, w, cx| {
            window_registry::WindowRegistry::register(cx, win1, w, true);
            app.open_folder_workspace(dir.path().to_path_buf(), w, cx);
            let loaded_a = papyrus_vfs::load(&file_a).unwrap();
            app.install(loaded_a, w, cx);
            app.new_tab(w, cx);
            let loaded_b = papyrus_vfs::load(&file_b).unwrap();
            app.install(loaded_b, w, cx);
            app.select_tab_by_index(0, w, cx);
        })
        .unwrap();
        win2.update(cx, |app, w, cx| {
            window_registry::WindowRegistry::register(cx, win2, w, true);
            app.open_folder_workspace(dir.path().to_path_buf(), w, cx);
        })
        .unwrap();
        cx.run_until_parked();

        // Mutate Alpha in win1: unsaved edits (with undo history), custom zoom (different from win2),
        // non-empty selection, scroll offset, and live dirty overlay in shared FolderIndex.
        let tab_a_id = win1
            .update(cx, |app, w, cx| {
                let id = app.active_tab_id;
                app.apply_zoom(ViewZoom::reset().zoom_in().zoom_in(), w, cx);
                app.editor.update(cx, |e, c| {
                    let end = e.document.len();
                    e.reveal(end..end, w, c);
                    e.replace_text_in_range(None, "\r\n未保存段落A", w, c);
                    // Force a separate undo group via another edit at a new position.
                    e.reveal(0..0, w, c);
                    e.replace_text_in_range(None, "PREFIX ", w, c);
                    // Establish a non-empty selection and non-zero scroll anchor.
                    e.reveal(10..26, w, c);
                    e.align_viewport(48.0, c);
                });
                app.workspace.synced_active_sig = None;
                app.sync_active_buffer_to_index(cx);

                // Reorder Alpha from slot 0 -> slot 1 -> slot 0 cleanly inside win1.
                assert!(app.reorder_tab(0, 1, cx));
                assert_eq!(app.index_of_tab_id(id), Some(1));
                assert!(app.reorder_tab(1, 0, cx));
                assert_eq!(app.index_of_tab_id(id), Some(0));
                id
            })
            .unwrap();
        // Flush a frame in win1 so `align_viewport` resolves into a concrete non-zero scroll anchor.
        cx.run_until_parked();

        let (
            expected_ver,
            expected_cid,
            expected_sel,
            expected_scroll,
            expected_zoom,
            expected_text,
        ) = win1
            .update(cx, |app, _, cx| {
                let e = app.editor.read(cx);
                let text = e.document.read(0..e.document.len()).unwrap();
                assert!(e.document.is_dirty());
                assert!(e.document.can_undo());
                assert_eq!(e.preferred_newline, "\r\n");
                assert_ne!(
                    e.scroll_anchor(),
                    (0, 0.0),
                    "pre-migration scroll anchor must be non-zero"
                );
                (
                    e.document.version(),
                    e.document.content_id(),
                    e.selection_offsets(),
                    e.scroll_anchor(),
                    e.zoom,
                    text,
                )
            })
            .unwrap();

        // Confirm win2 has a different baseline zoom (100%) before migration.
        win2.update(cx, |app, _, _| {
            assert_eq!(app.zoom, ViewZoom::reset());
            assert_ne!(app.zoom, expected_zoom);
        })
        .unwrap();

        // Migrate Alpha from win1 -> win2 at slot 0.
        cx.update(|cx| {
            workspace_ui::tab_drag::transfer_tab_between_windows(
                win1.window_id(),
                win2.window_id(),
                tab_a_id,
                0,
                cx,
            )
            .expect("cross-window tab transfer must succeed");
        });
        // Drain async tasks (including win1's `release_closed_tab_overlay` background check)
        // to prove stale on-disk text NEVER overwrites win2's live dirty overlay.
        cx.run_until_parked();

        // Verify win1 no longer owns Alpha and keeps Beta intact.
        win1.update(cx, |app, _, _| {
            assert_eq!(app.tab_count(), 1);
            assert!(app.index_of_tab_id(tab_a_id).is_none());
            assert!(!app.has_open_path(&file_a));
            assert!(app.has_open_path(&file_b));
        })
        .unwrap();

        // Verify win2 received the exact live editing session without state loss.
        win2.update(cx, |app, w, cx| {
            assert_eq!(app.index_of_tab_id(tab_a_id), Some(0));
            assert!(app.has_open_path(&file_a));
            assert_eq!(app.zoom, expected_zoom);
            let e = app.editor.read(cx);
            assert_eq!(e.document.read(0..e.document.len()).unwrap(), expected_text);
            assert!(e.document.is_dirty());
            assert_eq!(e.document.version(), expected_ver);
            assert_eq!(e.document.content_id(), expected_cid);
            assert_eq!(e.selection_offsets(), expected_sel);
            assert_eq!(e.scroll_anchor(), expected_scroll);
            assert_eq!(e.zoom, expected_zoom);
            assert_eq!(e.preferred_newline, "\r\n");
            assert!(e.document.can_undo());

            // Shared workspace FolderIndex must still serve the unsaved dirty overlay text.
            {
                let cancel = AtomicBool::new(false);
                let guard = app.workspace.index.read().unwrap();
                let hits = guard
                    .full_text_search("未保存段落A", 10, 5, &cancel)
                    .unwrap_or_default();
                assert!(
                    !hits.is_empty(),
                    "dirty overlay must remain intact in shared FolderIndex after cross-window migration"
                );
            }

            // Dispatch Undo in the destination window; GPUI delivers actions after update flush.
            w.dispatch_action(Box::new(papyrus_editor::Undo), cx);
        })
        .unwrap();
        cx.run_until_parked();

        win2.update(cx, |app, w, cx| {
            let after_undo = app
                .editor
                .read(cx)
                .document
                .read(0..app.editor.read(cx).document.len())
                .unwrap();
            assert_ne!(after_undo, expected_text);
            assert!(!after_undo.starts_with("PREFIX "));
            w.dispatch_action(Box::new(papyrus_editor::Redo), cx);
        })
        .unwrap();
        cx.run_until_parked();

        win2.update(cx, |app, _, cx| {
            let after_redo = app
                .editor
                .read(cx)
                .document
                .read(0..app.editor.read(cx).document.len())
                .unwrap();
            assert_eq!(after_redo, expected_text);
        })
        .unwrap();

        // Duplicate transfer / duplicate file open prevention.
        win1.update(cx, |app, w, cx| {
            app.open_path(file_a.clone(), w, cx);
        })
        .unwrap();
        cx.run_until_parked();
        win1.update(cx, |app, _, _| {
            assert!(
                !app.has_open_path(&file_a),
                "opening migrated file in win1 must route to win2 instead of duplicating"
            );
        })
        .unwrap();

        win1.update(cx, |app, _, cx| app.detach_workspace(cx))
            .unwrap();
        win2.update(cx, |app, _, cx| app.detach_workspace(cx))
            .unwrap();
        cx.update(|cx| {
            window_registry::WindowRegistry::unregister(cx, win1.window_id());
            window_registry::WindowRegistry::unregister(cx, win2.window_id());
        });
    }

    #[gpui::test]
    fn tab_migration_guards_busy_saving_and_preserves_vacated_rollback(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::EntityInputHandler;
        let win_a = cx.open_window(size(px(900.), px(640.)), |w, cx| {
            Papyrus::new(w, cx, None, true)
        });
        let win_b = cx.open_window(size(px(900.), px(640.)), |w, cx| {
            Papyrus::new(w, cx, None, true)
        });
        let tab_a_id = win_a
            .update(cx, |app, w, cx| {
                window_registry::WindowRegistry::register(cx, win_a, w, true);
                app.editor.update(cx, |e, c| {
                    e.replace_text_in_range(None, "单标签未保存重要内容", w, c);
                });
                app.active_tab_id
            })
            .unwrap();
        win_b
            .update(cx, |app, w, cx| {
                window_registry::WindowRegistry::register(cx, win_b, w, true);
                app.editor.update(cx, |e, c| {
                    e.replace_text_in_range(None, "目标窗口原有内容", w, c);
                });
            })
            .unwrap();

        // 1. Busy destination window must reject transfer with zero source mutation.
        win_b.update(cx, |app, _, _| app.busy = true).unwrap();
        cx.update(|cx| {
            assert!(
                workspace_ui::tab_drag::transfer_tab_between_windows(
                    win_a.window_id(),
                    win_b.window_id(),
                    tab_a_id,
                    0,
                    cx,
                )
                .is_err()
            );
        });
        win_a
            .update(cx, |app, _, cx| {
                assert!(!app.vacated_for_drag);
                assert_eq!(app.index_of_tab_id(tab_a_id), Some(0));
                assert_eq!(
                    app.editor
                        .read(cx)
                        .document
                        .read(0..app.editor.read(cx).document.len())
                        .unwrap(),
                    "单标签未保存重要内容"
                );
            })
            .unwrap();
        win_b.update(cx, |app, _, _| app.busy = false).unwrap();

        // 2. Active in-flight auto-save on source tab must block migration safely.
        let ed_a_id = win_a
            .update(cx, |app, _, _| {
                let id = app.editor.entity_id();
                app.saving.insert(id, None);
                id
            })
            .unwrap();
        cx.update(|cx| {
            assert!(
                workspace_ui::tab_drag::transfer_tab_between_windows(
                    win_a.window_id(),
                    win_b.window_id(),
                    tab_a_id,
                    0,
                    cx,
                )
                .is_err()
            );
        });
        win_a
            .update(cx, |app, _, _| {
                app.saving.remove(&ed_a_id);
                assert!(!app.vacated_for_drag);
            })
            .unwrap();

        // 3. Single-tab migration marks source `vacated_for_drag` without losing data,
        // and migrating back (Esc rollback) restores source intact.
        cx.update(|cx| {
            workspace_ui::tab_drag::transfer_tab_between_windows(
                win_a.window_id(),
                win_b.window_id(),
                tab_a_id,
                1,
                cx,
            )
            .expect("single-tab transfer into win_b");
        });
        win_a
            .update(cx, |app, _, _| {
                assert!(app.vacated_for_drag);
                assert_eq!(app.tab_count(), 0);
            })
            .unwrap();
        win_b
            .update(cx, |app, _, cx| {
                assert_eq!(app.tab_count(), 2);
                assert_eq!(app.index_of_tab_id(tab_a_id), Some(1));
                assert_eq!(
                    app.editor
                        .read(cx)
                        .document
                        .read(0..app.editor.read(cx).document.len())
                        .unwrap(),
                    "单标签未保存重要内容"
                );
            })
            .unwrap();

        // Rollback back into vacated single-tab win_a.
        cx.update(|cx| {
            workspace_ui::tab_drag::transfer_tab_between_windows(
                win_b.window_id(),
                win_a.window_id(),
                tab_a_id,
                0,
                cx,
            )
            .expect("rollback into vacated win_a");
        });
        win_a
            .update(cx, |app, _, cx| {
                assert!(!app.vacated_for_drag);
                assert_eq!(app.tab_count(), 1);
                assert_eq!(app.index_of_tab_id(tab_a_id), Some(0));
                assert_eq!(
                    app.editor
                        .read(cx)
                        .document
                        .read(0..app.editor.read(cx).document.len())
                        .unwrap(),
                    "单标签未保存重要内容"
                );
            })
            .unwrap();
        win_b
            .update(cx, |app, _, cx| {
                assert_eq!(app.tab_count(), 1);
                assert_eq!(
                    app.editor
                        .read(cx)
                        .document
                        .read(0..app.editor.read(cx).document.len())
                        .unwrap(),
                    "目标窗口原有内容"
                );
            })
            .unwrap();

        cx.update(|cx| {
            window_registry::WindowRegistry::unregister(cx, win_a.window_id());
            window_registry::WindowRegistry::unregister(cx, win_b.window_id());
        });
    }
}
