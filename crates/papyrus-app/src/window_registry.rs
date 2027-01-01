//! Process-wide registry of live Papyrus windows for default window reuse,
//! cross-window duplicate-file prevention, and single-instance launch routing.

use crate::{Papyrus, paths_equal};
use gpui::{
    App, AppContext, Bounds, Global, Window, WindowBounds, WindowHandle, WindowId, WindowOptions,
    px, size,
};
use papyrus_platform::single_instance::LaunchRequest;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub(crate) struct WindowEntry {
    pub handle: WindowHandle<Papyrus>,
    pub last_active_seq: u64,
    pub safe_mode: bool,
    pub hwnd: Option<isize>,
}

#[derive(Default)]
pub(crate) struct WindowRegistry {
    entries: HashMap<WindowId, WindowEntry>,
    order: Vec<WindowId>,
    clock: u64,
}

impl Global for WindowRegistry {}

impl WindowRegistry {
    pub fn register(cx: &mut App, handle: WindowHandle<Papyrus>, window: &Window, safe_mode: bool) {
        let id = handle.window_id();
        let hwnd = native_hwnd(window);
        let reg = cx.default_global::<Self>();
        reg.clock = reg.clock.wrapping_add(1);
        let seq = reg.clock;
        reg.entries.insert(
            id,
            WindowEntry {
                handle,
                last_active_seq: seq,
                safe_mode,
                hwnd,
            },
        );
        if !reg.order.contains(&id) {
            reg.order.push(id);
        }
    }

    pub fn mark_active(cx: &mut App, window_id: WindowId, window: &Window) {
        let hwnd = native_hwnd(window);
        let reg = cx.default_global::<Self>();
        reg.clock = reg.clock.wrapping_add(1);
        let seq = reg.clock;
        if let Some(entry) = reg.entries.get_mut(&window_id) {
            entry.last_active_seq = seq;
            if hwnd.is_some() {
                entry.hwnd = hwnd;
            }
        }
    }

    pub fn unregister(cx: &mut App, window_id: WindowId) {
        let reg = cx.default_global::<Self>();
        reg.entries.remove(&window_id);
        reg.order.retain(|id| *id != window_id);
    }

    /// Return all registered windows ordered from most-recently-active to oldest.
    pub fn mru_handles(cx: &App) -> Vec<(WindowId, WindowHandle<Papyrus>, Option<isize>, bool)> {
        let Some(reg) = cx.try_global::<Self>() else {
            return Vec::new();
        };
        let mut items: Vec<_> = reg
            .entries
            .iter()
            .map(|(id, e)| (*id, e.handle, e.hwnd, e.safe_mode, e.last_active_seq))
            .collect();
        items.sort_by_key(|item| std::cmp::Reverse(item.4));
        items
            .into_iter()
            .map(|(id, handle, hwnd, safe, _)| (id, handle, hwnd, safe))
            .collect()
    }

    pub fn handle_for(cx: &App, window_id: WindowId) -> Option<WindowHandle<Papyrus>> {
        cx.try_global::<Self>()?
            .entries
            .get(&window_id)
            .map(|e| e.handle)
    }

    pub fn hwnd_for(cx: &App, window_id: WindowId) -> Option<isize> {
        cx.try_global::<Self>()?
            .entries
            .get(&window_id)
            .and_then(|e| e.hwnd)
    }

    pub fn all_windows_with_hwnd(cx: &App) -> Vec<(WindowId, WindowHandle<Papyrus>, isize)> {
        Self::mru_handles(cx)
            .into_iter()
            .filter_map(|(id, handle, hwnd, _)| hwnd.map(|h| (id, handle, h)))
            .collect()
    }

    /// Reconcile an asynchronous auto-save completion for an editor that may have
    /// been moved to a different window while the background save was in flight.
    pub fn deliver_autosave_file(
        cx: &mut App,
        editor_id: gpui::EntityId,
        mut file: papyrus_vfs::FileSession,
        saved_ok: bool,
        status_note: Option<String>,
        transient_retry_content_id: Option<u64>,
    ) {
        for (_, handle, _, _) in Self::mru_handles(cx) {
            let owned = handle
                .read_with(cx, |app, _| app.owns_editor(editor_id))
                .unwrap_or(false);
            if !owned {
                continue;
            }
            let _ = handle.update(cx, |app, _, cx| {
                app.saving.remove(&editor_id);
                if let Some(content_id) = transient_retry_content_id {
                    app.last_auto_attempt.insert(
                        editor_id,
                        crate::AutoSaveAttempt {
                            content_id,
                            retry_after: Some(
                                std::time::Instant::now() + std::time::Duration::from_secs(4),
                            ),
                        },
                    );
                }
                if saved_ok {
                    let is_dirty = app
                        .editor_by_id(editor_id)
                        .is_some_and(|e| e.read(cx).document.is_dirty());
                    if !is_dirty {
                        app.recovery.forget(editor_id);
                    }
                }
                if app.editor.entity_id() == editor_id {
                    app.file = std::mem::take(&mut file);
                    if let Some(msg) = status_note.clone() {
                        app.status = msg;
                    }
                    if saved_ok {
                        app.workspace.synced_active_sig = None;
                        app.sync_active_buffer_to_index(cx);
                    }
                } else if let Some(tab) = app
                    .tabs
                    .iter_mut()
                    .find(|t| t.editor.entity_id() == editor_id)
                {
                    let tab_ed = tab.editor.clone();
                    let saved_path = file.path().map(PathBuf::from);
                    tab.file = std::mem::take(&mut file);
                    if let Some(msg) = status_note.clone() {
                        tab.status = msg;
                    }
                    if saved_ok && let Some(path) = saved_path {
                        app.sync_editor_to_index(Some(&path), &tab_ed, cx);
                    }
                }
                cx.notify();
            });
            return;
        }
    }

    /// Reconcile an asynchronous crash-recovery draft write completion across windows
    /// so migrating a dirty tab mid-backup never wedges or drops its draft metadata.
    pub fn deliver_draft_write_result(
        cx: &mut App,
        editor_id: gpui::EntityId,
        lease: &std::sync::Arc<crate::recovery::Lease>,
        version: u64,
        cooldown: std::time::Duration,
        error: Option<String>,
    ) {
        for (_, handle, _, _) in Self::mru_handles(cx) {
            let owned = handle
                .read_with(cx, |app, _| app.owns_editor(editor_id))
                .unwrap_or(false);
            if !owned {
                continue;
            }
            let _ = handle.update(cx, |app, _, cx| {
                if app.recovery.apply_draft_write_result(
                    editor_id,
                    lease,
                    version,
                    cooldown,
                    error.clone(),
                    &mut app.status,
                ) && error.is_some()
                {
                    cx.notify();
                }
            });
            return;
        }
    }

    /// Return the preferred regular (non-safe-mode) window handle, or any live window.
    pub fn preferred_target(cx: &App) -> Option<(WindowId, WindowHandle<Papyrus>, Option<isize>)> {
        let list = Self::mru_handles(cx);
        list.iter()
            .find(|item| !item.3)
            .or_else(|| list.first())
            .map(|(id, h, hwnd, _)| (*id, *h, *hwnd))
    }

    /// Check whether `path` is already open in any window OTHER than `exclude_window`.
    pub fn is_open_in_other_window(cx: &App, path: &Path, exclude_window: WindowId) -> bool {
        let canonical = normalize_for_dedup(path);
        for (id, handle, _, _) in Self::mru_handles(cx) {
            if id == exclude_window {
                continue;
            }
            let found = handle
                .read_with(cx, |app, _| app.has_open_path(&canonical))
                .unwrap_or(false);
            if found {
                return true;
            }
        }
        false
    }

    /// If `path` is already open in another window, activate that window, focus its
    /// matching tab (and optional byte range), and return `true`.
    pub fn focus_open_path_in_other_window(
        cx: &mut App,
        path: &Path,
        reveal: Option<Range<u64>>,
        exclude_window: Option<WindowId>,
    ) -> bool {
        let canonical = normalize_for_dedup(path);
        for (id, handle, hwnd, _) in Self::mru_handles(cx) {
            if Some(id) == exclude_window {
                continue;
            }
            let has = handle
                .read_with(cx, |app, _| app.has_open_path(&canonical))
                .unwrap_or(false);
            if !has {
                continue;
            }
            let selected = handle
                .update(cx, |app, window, cx| {
                    if app.select_path(&canonical, window, cx) {
                        if let Some(range) = reveal.clone() {
                            let len = app.editor.read(cx).document.len();
                            let end = range.end.min(len);
                            let start = range.start.min(end);
                            app.editor
                                .update(cx, |e, c| e.reveal(start..end, window, c));
                        }
                        bring_window_to_front(window, hwnd);
                        cx.notify();
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if selected {
                cx.activate(true);
                return true;
            }
        }
        false
    }

    /// Route an incoming single-instance launch request (`paths`, `new_window`)
    /// into existing or newly created Papyrus windows.
    pub fn route_launch_request(req: LaunchRequest, cx: &mut App) {
        let normalized_paths: Vec<PathBuf> = req
            .paths
            .into_iter()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| normalize_for_dedup(&p))
            .collect();

        if normalized_paths.is_empty() {
            if req.new_window {
                open_standalone_window(Vec::new(), None, false, cx);
            } else if let Some((_, handle, hwnd)) = Self::preferred_target(cx) {
                let _ = handle.update(cx, |_, window, _| {
                    bring_window_to_front(window, hwnd);
                });
                cx.activate(true);
            } else {
                open_standalone_window(Vec::new(), None, false, cx);
            }
            return;
        }

        let mut dirs: Vec<PathBuf> = Vec::new();
        let mut files: Vec<PathBuf> = Vec::new();
        for p in normalized_paths {
            if std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
                continue;
            }
            if p.is_dir() {
                dirs.push(p);
            } else {
                files.push(p);
            }
        }

        // Deduplicate already-open files across ALL windows first so we never create
        // a duplicate editing session for the same file, even with --new-window.
        let mut remaining_files = Vec::new();
        let mut activated_any = false;
        for file in files {
            if Self::focus_open_path_in_other_window(cx, &file, None, None) {
                activated_any = true;
            } else if !remaining_files
                .iter()
                .any(|existing: &PathBuf| paths_equal(existing, &file))
            {
                remaining_files.push(file);
            }
        }

        if req.new_window {
            let folder = dirs.into_iter().next();
            if !remaining_files.is_empty() || folder.is_some() || !activated_any {
                open_standalone_window(remaining_files, folder, false, cx);
            }
            return;
        }

        // Default reuse mode: route remaining files/folders into the MRU window.
        if remaining_files.is_empty() && dirs.is_empty() {
            return;
        }

        if let Some((_, handle, hwnd)) = Self::preferred_target(cx) {
            let _ = handle.update(cx, |app, window, cx| {
                for dir in dirs {
                    app.open_folder_workspace(dir, window, cx);
                }
                app.enqueue_open_paths(remaining_files, window, cx);
                bring_window_to_front(window, hwnd);
                cx.notify();
            });
            cx.activate(true);
        } else {
            let folder = dirs.into_iter().next();
            open_standalone_window(remaining_files, folder, false, cx);
        }
    }
}

pub(crate) fn normalize_for_dedup(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        }
    })
}

#[cfg(windows)]
pub(crate) fn native_hwnd(window: &Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(native) => Some(native.hwnd.get()),
        _ => None,
    }
}

#[cfg(not(windows))]
pub(crate) fn native_hwnd(_window: &Window) -> Option<isize> {
    None
}

pub(crate) fn bring_window_to_front(window: &Window, cached_hwnd: Option<isize>) {
    if let Some(hwnd) = native_hwnd(window).or(cached_hwnd) {
        papyrus_platform::single_instance::activate_hwnd(hwnd);
    }
    window.activate_window();
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn open_detached_tab_window(
    payload: crate::workspace_ui::DetachedTab,
    logical_bounds: Bounds<gpui::Pixels>,
    safe_mode: bool,
    settings: papyrus_config::AppSettings,
    history: std::rc::Rc<std::cell::RefCell<papyrus_config::SessionState>>,
    recording: std::rc::Rc<std::cell::Cell<bool>>,
    focus: bool,
    cx: &mut App,
) -> Result<(WindowId, WindowHandle<Papyrus>, Option<isize>), Box<crate::workspace_ui::DetachedTab>>
{
    let slot = std::rc::Rc::new(std::cell::RefCell::new(Some(payload)));
    let slot_for_open = slot.clone();
    let opened = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(logical_bounds)),
            focus,
            show: true,
            ..Default::default()
        },
        move |window, cx| {
            let payload = slot_for_open
                .borrow_mut()
                .take()
                .expect("detached tab payload consumed once");
            cx.new(|cx| {
                Papyrus::new_detached_host(
                    window, cx, payload, safe_mode, settings, history, recording,
                )
            })
        },
    );
    let Ok(handle) = opened else {
        let returned = slot
            .borrow_mut()
            .take()
            .expect("unconsumed payload returned for rollback");
        return Err(Box::new(returned));
    };
    let mut out_hwnd = None;
    let _ = handle.update(cx, |_, window, cx| {
        out_hwnd = native_hwnd(window);
        WindowRegistry::register(cx, handle, window, safe_mode);
    });
    Ok((handle.window_id(), handle, out_hwnd))
}

pub(crate) fn open_standalone_window(
    mut paths: Vec<PathBuf>,
    folder: Option<PathBuf>,
    safe_mode: bool,
    cx: &mut App,
) -> Option<WindowHandle<Papyrus>> {
    let first = if paths.is_empty() {
        None
    } else {
        Some(paths.remove(0))
    };
    let bounds = Bounds::centered(None, size(px(1024.), px(720.)), cx);
    let handle = cx
        .open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    let mut app = Papyrus::new(window, cx, first, safe_mode);
                    if let Some(dir) = folder {
                        app.open_folder_workspace(dir, window, cx);
                    }
                    if !paths.is_empty() {
                        app.enqueue_open_paths(paths, window, cx);
                    }
                    app
                })
            },
        )
        .ok()?;
    let _ = handle.update(cx, |_, window, cx| {
        WindowRegistry::register(cx, handle, window, safe_mode);
        window.activate_window();
    });
    cx.activate(true);
    Some(handle)
}
