//! Local crash-recovery draft storage and auto-save eligibility predicate.
//! One atomic file per draft: JSON header, newline, then UTF-8 source.

use crate::store::StoragePaths;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Inputs controlling whether an active session is eligible for automatic saving.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoSaveCheck {
    pub auto_save_enabled: bool,
    pub has_disk_path: bool,
    pub is_dirty: bool,
    pub is_readonly: bool,
    pub is_large_unindexed: bool,
    pub disk_changed_conflict: bool,
    pub ime_composing: bool,
}

/// Strictly skips auto-save when the session has no path, is clean, read-only,
/// an unindexed large file, has an external disk conflict, or is mid-IME composition.
pub fn can_auto_save(c: AutoSaveCheck) -> bool {
    c.auto_save_enabled
        && c.has_disk_path
        && c.is_dirty
        && !c.is_readonly
        && !c.is_large_unindexed
        && !c.disk_changed_conflict
        && !c.ime_composing
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftSidecar {
    pub draft_id: String,
    pub original_path: Option<PathBuf>,
    pub baseline_len: u64,
    pub content_blake3: String,
    pub saved_at_unix_ms: u128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredDraft {
    pub sidecar: DraftSidecar,
    pub content: String,
}

pub struct DraftStore {
    dir: PathBuf,
}

impl DraftStore {
    pub fn from_paths(paths: &StoragePaths) -> Self {
        Self {
            dir: paths.drafts_dir(),
        }
    }

    pub fn save_draft(
        &self,
        draft_id: &str,
        original_path: Option<PathBuf>,
        baseline_len: u64,
        content: &str,
    ) -> io::Result<DraftSidecar> {
        fs::create_dir_all(&self.dir)?;
        let hash = blake3::hash(content.as_bytes()).to_hex().to_string();
        let saved_at_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let sidecar = DraftSidecar {
            draft_id: draft_id.to_string(),
            original_path,
            baseline_len,
            content_blake3: hash,
            saved_at_unix_ms,
        };
        let path = self.path(draft_id)?;
        let header = serde_json::to_vec(&sidecar)?;
        papyrus_platform::atomic_write(
            &path,
            path.try_exists()?,
            |f| {
                f.write_all(&header)?;
                f.write_all(b"\n")?;
                f.write_all(content.as_bytes())
            },
            || Ok(()),
        )?;
        Ok(sidecar)
    }

    fn path(&self, id: &str) -> io::Result<PathBuf> {
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid draft id",
            ));
        }
        Ok(self.dir.join(format!("{id}.recovery")))
    }

    pub fn ids(&self) -> io::Result<Vec<String>> {
        if !self.dir.try_exists()? {
            return Ok(vec![]);
        }
        let mut ids = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_file()
                && matches!(
                    path.extension().and_then(|e| e.to_str()),
                    Some("recovery" | "draft")
                )
                && let Some(id) = path.file_stem().and_then(|s| s.to_str())
                && self.path(id).is_ok()
            {
                ids.push(id.to_owned());
            }
        }
        ids.sort();
        ids.dedup();
        Ok(ids)
    }

    /// Hold across writes and prompts so other windows and processes skip live drafts.
    pub fn claim(&self, id: &str) -> io::Result<Option<fs::File>> {
        let path = self.path(id)?.with_extension("lock");
        fs::create_dir_all(&self.dir)?;
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(e),
        }
    }

    pub fn load_draft(&self, id: &str) -> io::Result<Option<RecoveredDraft>> {
        let path = self.path(id)?;
        let (header, content) = if path.try_exists()? {
            let mut raw = fs::read_to_string(path)?;
            let end = raw.find('\n').ok_or(io::ErrorKind::InvalidData)?;
            let content = raw.split_off(end + 1);
            (raw, content)
        } else {
            let blob = path.with_extension("draft");
            if !blob.try_exists()? {
                return Ok(None);
            }
            (
                fs::read_to_string(path.with_extension("json"))?,
                fs::read_to_string(blob)?,
            )
        };
        let sidecar: DraftSidecar = serde_json::from_str(&header)?;
        if sidecar.draft_id != id
            || blake3::hash(content.as_bytes()).to_hex().as_str() != sidecar.content_blake3
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "draft integrity mismatch",
            ));
        }
        Ok(Some(RecoveredDraft { sidecar, content }))
    }

    pub fn remove_draft(&self, id: &str) -> io::Result<()> {
        self.remove_draft_with_lock(id, None)
    }

    /// Delete draft payload while still holding `lock`, then release the lock
    /// handle before unlinking `.lock` so Windows does not leave delete-pending locks.
    pub fn remove_draft_with_lock(&self, id: &str, lock: Option<fs::File>) -> io::Result<()> {
        let path = self.path(id)?;
        let legacy = path.with_extension("draft").try_exists()?;
        for ext in ["draft", "json", "recovery"] {
            if !legacy && matches!(ext, "draft" | "json") {
                continue;
            }
            if let Err(e) = fs::remove_file(path.with_extension(ext))
                && e.kind() != io::ErrorKind::NotFound
            {
                return Err(e);
            }
        }
        drop(lock);
        if let Err(e) = fs::remove_file(path.with_extension("lock"))
            && !matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
            )
        {
            return Err(e);
        }
        Ok(())
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn auto_save_strictly_skips_unsafe_sessions() {
        let base = AutoSaveCheck {
            auto_save_enabled: true,
            has_disk_path: true,
            is_dirty: true,
            is_readonly: false,
            is_large_unindexed: false,
            disk_changed_conflict: false,
            ime_composing: false,
        };
        assert!(can_auto_save(base));
        assert!(!can_auto_save(AutoSaveCheck {
            has_disk_path: false,
            ..base
        }));
        assert!(!can_auto_save(AutoSaveCheck {
            is_readonly: true,
            ..base
        }));
        assert!(!can_auto_save(AutoSaveCheck {
            is_large_unindexed: true,
            ..base
        }));
        assert!(!can_auto_save(AutoSaveCheck {
            disk_changed_conflict: true,
            ..base
        }));
        assert!(!can_auto_save(AutoSaveCheck {
            ime_composing: true,
            ..base
        }));
    }

    #[test]
    fn draft_store_roundtrips_and_verifies_blake3_integrity() {
        let dir = tempdir().unwrap();
        let paths = StoragePaths::from_roots(dir.path().join("r"), dir.path().join("l"));
        let store = DraftStore::from_paths(&paths);
        store
            .save_draft(
                "doc-1",
                Some(PathBuf::from("notes.md")),
                10,
                "恢复的草稿内容",
            )
            .unwrap();
        let rec = store.load_draft("doc-1").unwrap().expect("draft exists");
        assert_eq!(rec.content, "恢复的草稿内容");
        assert_eq!(rec.sidecar.original_path, Some(PathBuf::from("notes.md")));

        // Tampering with the blob triggers an integrity error.
        let lock = store.claim("doc-1").unwrap().unwrap();
        assert!(store.claim("doc-1").unwrap().is_none());
        drop(lock);
        assert!(store.claim("doc-1").unwrap().is_some());
        assert!(store.remove_draft("../outside").is_err());
        store.save_draft("doc-2", None, 0, "").unwrap();
        assert_eq!(store.ids().unwrap(), ["doc-1", "doc-2"]);
        fs::OpenOptions::new()
            .append(true)
            .open(store.path("doc-1").unwrap())
            .unwrap()
            .write_all(b"tampered")
            .unwrap();
        assert_eq!(store.load_draft("doc-2").unwrap().unwrap().content, "");
        store.remove_draft("doc-2").unwrap();
        assert_eq!(store.ids().unwrap(), ["doc-1"]);
        assert!(store.load_draft("doc-1").is_err());

        // Removing a claimed draft releases the lock handle cleanly and leaves no files behind.
        store.save_draft("doc-3", None, 0, "locked").unwrap();
        let lock = store.claim("doc-3").unwrap().unwrap();
        store.remove_draft_with_lock("doc-3", Some(lock)).unwrap();
        assert!(!store.path("doc-3").unwrap().exists());
        assert!(!store.path("doc-3").unwrap().with_extension("lock").exists());
    }
}
