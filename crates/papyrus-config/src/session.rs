//! Persistent window session, recent files, and recently closed stack
//! (`%LOCALAPPDATA%\Papyrus\state\session.json`). 100% safe Rust.

use crate::store::StoragePaths;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

const MAX_RECENT_FILES: usize = 20;
const MAX_CLOSED_FILES: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionState {
    pub open_files: Vec<PathBuf>,
    pub active_index: usize,
    pub recent_files: Vec<PathBuf>,
    pub closed_files: Vec<PathBuf>,
    pub last_folder: Option<PathBuf>,
}

impl SessionState {
    pub fn record_folder(&mut self, path: PathBuf, record_enabled: bool) {
        if !record_enabled {
            return;
        }
        self.last_folder = Some(path);
    }

    pub fn record_recent(&mut self, path: PathBuf, record_enabled: bool) {
        if !record_enabled {
            return;
        }
        self.recent_files.retain(|p| p != &path);
        self.recent_files.insert(0, path);
        self.recent_files.truncate(MAX_RECENT_FILES);
    }

    pub fn push_closed(&mut self, path: PathBuf, record_enabled: bool) {
        if !record_enabled {
            return;
        }
        self.closed_files.retain(|p| p != &path);
        self.closed_files.insert(0, path);
        self.closed_files.truncate(MAX_CLOSED_FILES);
    }

    pub fn pop_closed(&mut self) -> Option<PathBuf> {
        if self.closed_files.is_empty() {
            None
        } else {
            Some(self.closed_files.remove(0))
        }
    }

    pub fn clear_recent(&mut self) {
        self.recent_files.clear();
        self.closed_files.clear();
        self.last_folder = None;
    }
}

pub struct SessionStore {
    file: PathBuf,
}

impl SessionStore {
    pub fn from_paths(paths: &StoragePaths) -> Self {
        Self {
            file: paths.state_dir().join("session.json"),
        }
    }

    pub fn load(&self) -> SessionState {
        let Ok(raw) = fs::read_to_string(&self.file) else {
            return SessionState::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self, state: &SessionState) -> io::Result<()> {
        if let Some(parent) = self.file.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(state)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        papyrus_platform::atomic_write(
            &self.file,
            self.file.exists(),
            |f| f.write_all(&bytes),
            || Ok(()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn recent_and_closed_stack_roundtrip() {
        let dir = tempdir().unwrap();
        let paths = StoragePaths::from_roots(dir.path().join("r"), dir.path().join("l"));
        let store = SessionStore::from_paths(&paths);
        let mut s = SessionState::default();
        s.record_recent(PathBuf::from("a.md"), true);
        s.record_recent(PathBuf::from("b.md"), true);
        s.push_closed(PathBuf::from("c.md"), true);
        store.save(&s).unwrap();

        let mut loaded = store.load();
        assert_eq!(
            loaded.recent_files,
            vec![PathBuf::from("b.md"), PathBuf::from("a.md")]
        );
        assert_eq!(loaded.pop_closed(), Some(PathBuf::from("c.md")));
        assert_eq!(loaded.pop_closed(), None);
    }
}
