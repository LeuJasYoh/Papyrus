//! Local crash-recovery draft storage and auto-save eligibility predicate.
//! 100% safe Rust. Drafts live in `%LOCALAPPDATA%\Papyrus\drafts\` (plaintext
//! local recovery blobs + JSON sidecar metadata with BLAKE3 integrity hash).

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
        let blob_path = self.dir.join(format!("{draft_id}.draft"));
        let meta_path = self.dir.join(format!("{draft_id}.json"));
        papyrus_platform::atomic_write(
            &blob_path,
            blob_path.exists(),
            |f| f.write_all(content.as_bytes()),
            || Ok(()),
        )?;
        let meta_bytes = serde_json::to_vec_pretty(&sidecar)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        papyrus_platform::atomic_write(
            &meta_path,
            meta_path.exists(),
            |f| f.write_all(&meta_bytes),
            || Ok(()),
        )?;
        Ok(sidecar)
    }

    /// Loads and integrity-checks a stored draft via BLAKE3.
    pub fn load_draft(&self, draft_id: &str) -> io::Result<Option<RecoveredDraft>> {
        let blob_path = self.dir.join(format!("{draft_id}.draft"));
        let meta_path = self.dir.join(format!("{draft_id}.json"));
        if !blob_path.exists() || !meta_path.exists() {
            return Ok(None);
        }
        let meta_raw = fs::read_to_string(&meta_path)?;
        let sidecar: DraftSidecar = serde_json::from_str(&meta_raw)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let content = fs::read_to_string(&blob_path)?;
        let actual_hash = blake3::hash(content.as_bytes()).to_hex().to_string();
        if actual_hash != sidecar.content_blake3 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "draft integrity hash mismatch",
            ));
        }
        Ok(Some(RecoveredDraft { sidecar, content }))
    }

    pub fn remove_draft(&self, draft_id: &str) {
        let _ = fs::remove_file(self.dir.join(format!("{draft_id}.draft")));
        let _ = fs::remove_file(self.dir.join(format!("{draft_id}.json")));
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
        fs::write(store.dir().join("doc-1.draft"), "tampered").unwrap();
        assert!(store.load_draft("doc-1").is_err());
    }
}
