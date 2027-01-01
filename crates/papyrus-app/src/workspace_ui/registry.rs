//! Process-wide shared workspace index registry.
//!
//! Multiple windows pointing at the same canonical directory share a single
//! `FolderIndex`, background scan lifecycle, and `DirectoryWatch`, preventing
//! duplicate scanning and N× RAM consumption while strictly isolating distinct
//! workspaces and tracking dirty-buffer ownership per editor entity.

use gpui::{App, EntityId, Global, WindowId};
use papyrus_platform::directory_watch::DirectoryWatch;
use papyrus_workspace::knowledge::{FolderIndex, WorkspaceIndexStats};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

/// How deeply a shared workspace has been indexed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub(crate) enum WorkspaceScanScope {
    /// No disk scan started yet.
    #[default]
    None,
    /// Single-level path/metadata listing of an implicitly inferred parent folder
    /// (zero recursion, zero file-body reads).
    ShallowParent,
    /// Bounded Markdown-only knowledge scan inside an implicit parent folder
    /// (triggered on demand by WikiLinks / Knowledge panel / Rename).
    ImplicitKnowledge,
    /// Explicit user-opened folder workspace: full recursive metadata + Markdown
    /// link/title indexing (zero retained disk bodies).
    ExplicitFull,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum WorkspaceMode {
    #[default]
    None,
    /// Automatically inferred from a standalone file's parent directory.
    ImplicitParent,
    /// Explicitly opened folder workspace (`Open Folder` / startup folder / drag folder).
    Explicit,
}

pub(crate) struct EditorBufferUpdate<'a> {
    pub editor_id: EntityId,
    pub rel_path: &'a str,
    pub text: &'a str,
    pub is_markdown: bool,
    pub is_dirty: bool,
    pub revision: u64,
}

pub(crate) struct DirtyOwnerRecord {
    pub revision: u64,
    pub is_markdown: bool,
    pub text: Arc<str>,
}

pub(crate) struct SharedWorkspace {
    pub root: PathBuf,
    pub index: Arc<RwLock<FolderIndex>>,
    pub target_scope: WorkspaceScanScope,
    pub completed_scope: WorkspaceScanScope,
    pub scanning: bool,
    pub scan_cancel: Option<Arc<AtomicBool>>,
    pub scan_queued: bool,
    pub discovered: usize,
    pub stats: WorkspaceIndexStats,
    pub watch: Option<DirectoryWatch>,
    pub last_scan: Option<Instant>,
    pub members: HashSet<WindowId>,
    /// Tracks dirty overlays by `rel_path -> (editor_entity_id -> record)` so
    /// closing a tab in one window never wipes another window's unsaved overlay.
    pub dirty_owners: HashMap<String, HashMap<EntityId, DirtyOwnerRecord>>,
}

impl SharedWorkspace {
    fn new(root: PathBuf) -> Self {
        Self {
            root,
            index: Arc::new(RwLock::new(FolderIndex::new())),
            target_scope: WorkspaceScanScope::None,
            completed_scope: WorkspaceScanScope::None,
            scanning: false,
            scan_cancel: None,
            scan_queued: false,
            discovered: 0,
            stats: WorkspaceIndexStats::default(),
            watch: None,
            last_scan: None,
            members: HashSet::new(),
            dirty_owners: HashMap::new(),
        }
    }

    pub fn cancel_scan(&mut self) {
        self.scan_queued = false;
        self.scanning = false;
        if let Some(token) = self.scan_cancel.take() {
            token.store(true, Ordering::Release);
        }
    }

    pub fn watch_due(&mut self) -> bool {
        if self.scanning || self.target_scope == WorkspaceScanScope::None {
            return false;
        }
        // Implicit parent folders do not auto-rescan on a timer unless upgraded
        // or the OS watch specifically fires on direct changes.
        let Some(watch) = self.watch.as_mut() else {
            if self.target_scope < WorkspaceScanScope::ExplicitFull {
                return false;
            }
            return self
                .last_scan
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(10));
        };
        match watch.changed() {
            Ok(true) => true,
            Ok(false) => {
                if self.target_scope < WorkspaceScanScope::ExplicitFull {
                    false
                } else {
                    self.last_scan
                        .is_none_or(|at| at.elapsed() >= Duration::from_secs(45))
                }
            }
            Err(_) => {
                self.watch = None;
                self.target_scope >= WorkspaceScanScope::ExplicitFull
            }
        }
    }
}

impl Drop for SharedWorkspace {
    fn drop(&mut self) {
        self.cancel_scan();
    }
}

#[derive(Default)]
pub(crate) struct WorkspaceRegistry {
    workspaces: HashMap<String, SharedWorkspace>,
}

impl Global for WorkspaceRegistry {}

impl WorkspaceRegistry {
    pub fn canonical_key(root: &Path) -> (String, PathBuf) {
        let canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let key = normalize_root_key(&canonical);
        (key, canonical)
    }

    pub fn attach(
        cx: &mut App,
        window_id: WindowId,
        root: &Path,
        desired_scope: WorkspaceScanScope,
    ) -> (
        String,
        PathBuf,
        Arc<RwLock<FolderIndex>>,
        WorkspaceIndexStats,
    ) {
        let (key, canonical) = Self::canonical_key(root);
        let reg = cx.default_global::<Self>();
        let entry = reg
            .workspaces
            .entry(key.clone())
            .or_insert_with(|| SharedWorkspace::new(canonical.clone()));
        entry.members.insert(window_id);
        if desired_scope > entry.target_scope {
            entry.target_scope = desired_scope;
        }
        (
            key,
            entry.root.clone(),
            Arc::clone(&entry.index),
            entry.stats,
        )
    }

    pub fn upgrade_scope(cx: &mut App, key: &str, desired_scope: WorkspaceScanScope) -> bool {
        let reg = cx.default_global::<Self>();
        let Some(entry) = reg.workspaces.get_mut(key) else {
            return false;
        };
        if desired_scope > entry.target_scope {
            entry.target_scope = desired_scope;
            return true;
        }
        entry.completed_scope < desired_scope && !entry.scanning
    }

    pub fn detach(cx: &mut App, key: &str, window_id: WindowId) {
        let reg = cx.default_global::<Self>();
        let remove = if let Some(entry) = reg.workspaces.get_mut(key) {
            entry.members.remove(&window_id);
            entry.members.is_empty()
        } else {
            false
        };
        if remove && let Some(mut old) = reg.workspaces.remove(key) {
            old.cancel_scan();
            if let Ok(mut guard) = old.index.write() {
                guard.clear();
            }
        }
    }

    pub fn get(&self, key: &str) -> Option<&SharedWorkspace> {
        self.workspaces.get(key)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut SharedWorkspace> {
        self.workspaces.get_mut(key)
    }

    /// Record or update a live editor buffer in the shared workspace while
    /// preserving multi-window dirty overlay ownership.
    pub fn upsert_editor_buffer(
        cx: &mut App,
        key: &str,
        update: EditorBufferUpdate<'_>,
    ) -> Option<WorkspaceIndexStats> {
        let EditorBufferUpdate {
            editor_id,
            rel_path,
            text,
            is_markdown,
            is_dirty,
            revision,
        } = update;
        let reg = cx.default_global::<Self>();
        let entry = reg.workspaces.get_mut(key)?;
        if is_dirty {
            entry
                .dirty_owners
                .entry(rel_path.to_owned())
                .or_default()
                .insert(
                    editor_id,
                    DirtyOwnerRecord {
                        revision,
                        is_markdown,
                        text: Arc::from(text),
                    },
                );
            if let Ok(mut guard) = entry.index.write() {
                guard.upsert_live_buffer(rel_path, text, is_markdown, true, revision);
                entry.stats = guard.stats();
            }
        } else {
            let still_owned = if let Some(owners) = entry.dirty_owners.get_mut(rel_path) {
                owners.remove(&editor_id);
                if owners.is_empty() {
                    entry.dirty_owners.remove(rel_path);
                    None
                } else {
                    owners
                        .values()
                        .max_by_key(|r| r.revision)
                        .map(|r| (r.text.clone(), r.is_markdown, r.revision))
                }
            } else {
                None
            };
            if let Ok(mut guard) = entry.index.write() {
                if let Some((other_text, other_md, other_rev)) = still_owned {
                    guard.upsert_live_buffer(rel_path, &other_text, other_md, true, other_rev);
                } else {
                    guard.upsert_live_buffer(rel_path, text, is_markdown, false, revision);
                }
                entry.stats = guard.stats();
            }
        }
        Some(entry.stats)
    }

    /// Release one editor's dirty ownership of `rel_path`. Returns `true` if no
    /// other editor holds a dirty overlay for `rel_path` (caller should restore
    /// disk metadata), or `false` if another editor's overlay was re-applied.
    pub fn release_editor_dirty_owner(
        cx: &mut App,
        key: &str,
        editor_id: EntityId,
        rel_path: &str,
    ) -> (bool, Option<WorkspaceIndexStats>) {
        let reg = cx.default_global::<Self>();
        let Some(entry) = reg.workspaces.get_mut(key) else {
            return (true, None);
        };
        let fallback = if let Some(owners) = entry.dirty_owners.get_mut(rel_path) {
            owners.remove(&editor_id);
            if owners.is_empty() {
                entry.dirty_owners.remove(rel_path);
                None
            } else {
                owners
                    .values()
                    .max_by_key(|r| r.revision)
                    .map(|r| (r.text.clone(), r.is_markdown, r.revision))
            }
        } else {
            None
        };
        if let Some((other_text, other_md, other_rev)) = fallback {
            if let Ok(mut guard) = entry.index.write() {
                guard.upsert_live_buffer(rel_path, &other_text, other_md, true, other_rev);
                entry.stats = guard.stats();
            }
            (false, Some(entry.stats))
        } else {
            (true, Some(entry.stats))
        }
    }

    pub fn has_dirty_owners(cx: &App, key: &str, rel_path: &str) -> bool {
        cx.try_global::<Self>()
            .and_then(|r| r.workspaces.get(key))
            .and_then(|w| w.dirty_owners.get(rel_path))
            .is_some_and(|owners| !owners.is_empty())
    }

    #[cfg(test)]
    pub fn workspace_count(cx: &App) -> usize {
        cx.try_global::<Self>().map_or(0, |r| r.workspaces.len())
    }
}

fn normalize_root_key(path: &Path) -> String {
    #[cfg(windows)]
    {
        let raw = path.to_string_lossy();
        raw.strip_prefix(r"\\?\")
            .unwrap_or(&raw)
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        path.to_string_lossy().trim_end_matches('/').to_owned()
    }
}
