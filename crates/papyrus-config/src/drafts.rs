//! Local crash-recovery draft storage and auto-save eligibility predicate.
//! One atomic file per draft: JSON header, newline, then UTF-8 source.

use crate::store::StoragePaths;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const STREAM_BUF_BYTES: usize = 256 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftSummary {
    pub sidecar: DraftSidecar,
    pub path: PathBuf,
    pub content_offset: u64,
    pub content_len: u64,
    pub preview: String,
    pub has_crlf: bool,
}

struct HashingWriter<'a, W: Write> {
    inner: &'a mut W,
    hasher: blake3::Hasher,
}

impl<'a, W: Write> HashingWriter<'a, W> {
    fn new(inner: &'a mut W) -> Self {
        Self {
            inner,
            hasher: blake3::Hasher::new(),
        }
    }

    fn finish(self) -> blake3::Hash {
        self.hasher.finalize()
    }
}

impl<W: Write> Write for HashingWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buf)?;
        self.hasher.update(&buf[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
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
        self.save_draft_stream(draft_id, original_path, baseline_len, |w| {
            w.write_all(content.as_bytes())
        })
    }

    /// Stream UTF-8 draft content in bounded memory, computing BLAKE3 on the fly
    /// and atomically replacing the recovery file only after full flush + sync.
    pub fn save_draft_stream<F>(
        &self,
        draft_id: &str,
        original_path: Option<PathBuf>,
        baseline_len: u64,
        write_content: F,
    ) -> io::Result<DraftSidecar>
    where
        F: FnOnce(&mut dyn Write) -> io::Result<()>,
    {
        fs::create_dir_all(&self.dir)?;
        let saved_at_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let mut sidecar = DraftSidecar {
            draft_id: draft_id.to_string(),
            original_path,
            baseline_len,
            content_blake3: "0".repeat(64),
            saved_at_unix_ms,
        };
        let path = self.path(draft_id)?;
        let placeholder_header = serde_json::to_vec(&sidecar)?;
        let mut final_sidecar = None;
        papyrus_platform::atomic_write(
            &path,
            path.try_exists()?,
            |file| {
                file.write_all(&placeholder_header)?;
                file.write_all(b"\n")?;
                let hash = {
                    let mut buf = BufWriter::with_capacity(STREAM_BUF_BYTES, &*file);
                    let mut hashing = HashingWriter::new(&mut buf);
                    write_content(&mut hashing)?;
                    let hash = hashing.finish();
                    buf.flush()?;
                    hash
                };
                sidecar.content_blake3 = hash.to_hex().to_string();
                let final_header = serde_json::to_vec(&sidecar)?;
                if final_header.len() != placeholder_header.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "draft header length changed",
                    ));
                }
                file.seek(SeekFrom::Start(0))?;
                file.write_all(&final_header)?;
                file.flush()?;
                final_sidecar = Some(sidecar.clone());
                Ok(())
            },
            || Ok(()),
        )?;
        final_sidecar.ok_or_else(|| io::Error::other("draft write did not finalize"))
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

    /// Stream-verify a stored draft's UTF-8 and BLAKE3 integrity in O(1) memory,
    /// returning metadata, byte offset of the payload, and a bounded text preview.
    pub fn inspect_draft(
        &self,
        id: &str,
        max_preview_chars: usize,
    ) -> io::Result<Option<DraftSummary>> {
        let path = self.path(id)?;
        let (content_path, sidecar, content_offset) = if path.try_exists()? {
            let file = fs::File::open(&path)?;
            let mut reader = BufReader::with_capacity(8192, file);
            let mut header_bytes = Vec::new();
            let mut total = 0usize;
            loop {
                let available = reader.fill_buf()?;
                if available.is_empty() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "missing draft header newline",
                    ));
                }
                if let Some(pos) = available.iter().position(|&b| b == b'\n') {
                    total += pos + 1;
                    if total > MAX_HEADER_BYTES {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "draft header too large",
                        ));
                    }
                    header_bytes.extend_from_slice(&available[..pos]);
                    reader.consume(pos + 1);
                    break;
                }
                total += available.len();
                if total > MAX_HEADER_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "draft header too large",
                    ));
                }
                header_bytes.extend_from_slice(available);
                let len = available.len();
                reader.consume(len);
            }
            let sidecar: DraftSidecar = serde_json::from_slice(&header_bytes)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            (path, sidecar, total as u64)
        } else {
            let blob = path.with_extension("draft");
            if !blob.try_exists()? {
                return Ok(None);
            }
            let meta_raw = fs::read(path.with_extension("json"))?;
            if meta_raw.len() > MAX_HEADER_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "draft metadata too large",
                ));
            }
            let sidecar: DraftSidecar = serde_json::from_slice(&meta_raw)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            (blob, sidecar, 0)
        };

        if sidecar.draft_id != id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "draft id mismatch",
            ));
        }

        let mut file = fs::File::open(&content_path)?;
        if content_offset > 0 {
            file.seek(SeekFrom::Start(content_offset))?;
        }
        let mut hasher = blake3::Hasher::new();
        let mut buf = vec![0u8; STREAM_BUF_BYTES];
        let mut utf8_tail: Vec<u8> = Vec::with_capacity(4);
        let mut content_len = 0u64;
        let mut preview = String::new();
        let mut preview_count = 0usize;
        let mut has_crlf = false;
        let mut prev_cr = false;

        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            let chunk = &buf[..n];
            hasher.update(chunk);
            content_len += n as u64;

            if !has_crlf {
                if (prev_cr && chunk[0] == b'\n') || chunk.windows(2).any(|w| w == b"\r\n") {
                    has_crlf = true;
                }
                prev_cr = *chunk.last().unwrap_or(&0) == b'\r';
            }

            let slice: &[u8] = if utf8_tail.is_empty() {
                chunk
            } else {
                utf8_tail.extend_from_slice(chunk);
                &utf8_tail
            };
            let valid_str = match std::str::from_utf8(slice) {
                Ok(s) => {
                    let taken = if preview_count < max_preview_chars {
                        for ch in s.chars() {
                            if preview_count >= max_preview_chars {
                                break;
                            }
                            preview.push(ch);
                            preview_count += 1;
                        }
                        true
                    } else {
                        false
                    };
                    let _ = taken;
                    None
                }
                Err(err) if err.error_len().is_none() => {
                    let valid = err.valid_up_to();
                    if preview_count < max_preview_chars
                        && let Ok(s) = std::str::from_utf8(&slice[..valid])
                    {
                        for ch in s.chars() {
                            if preview_count >= max_preview_chars {
                                break;
                            }
                            preview.push(ch);
                            preview_count += 1;
                        }
                    }
                    Some(slice[valid..].to_vec())
                }
                Err(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "draft payload is not valid UTF-8",
                    ));
                }
            };
            utf8_tail.clear();
            if let Some(tail) = valid_str {
                utf8_tail = tail;
            }
        }
        if !utf8_tail.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "draft payload ended mid-UTF-8 character",
            ));
        }
        if hasher.finalize().to_hex().as_str() != sidecar.content_blake3 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "draft integrity mismatch",
            ));
        }

        Ok(Some(DraftSummary {
            sidecar,
            path: content_path,
            content_offset,
            content_len,
            preview,
            has_crlf,
        }))
    }

    /// Read full UTF-8 content from an already-verified small draft summary.
    pub fn read_draft_text(&self, summary: &DraftSummary) -> io::Result<String> {
        let mut file = fs::File::open(&summary.path)?;
        if summary.content_offset > 0 {
            file.seek(SeekFrom::Start(summary.content_offset))?;
        }
        let mut text = String::with_capacity(summary.content_len as usize);
        file.read_to_string(&mut text)?;
        if blake3::hash(text.as_bytes()).to_hex().as_str() != summary.sidecar.content_blake3 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "draft integrity mismatch",
            ));
        }
        Ok(text)
    }

    pub fn load_draft(&self, id: &str) -> io::Result<Option<RecoveredDraft>> {
        let Some(summary) = self.inspect_draft(id, 0)? else {
            return Ok(None);
        };
        let content = self.read_draft_text(&summary)?;
        Ok(Some(RecoveredDraft {
            sidecar: summary.sidecar,
            content,
        }))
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

    #[test]
    fn failed_stream_backup_preserves_previous_valid_draft_and_inspect_streams_multibyte() {
        let dir = tempdir().unwrap();
        let paths = StoragePaths::from_roots(dir.path().join("r"), dir.path().join("l"));
        let store = DraftStore::from_paths(&paths);
        // Span > STREAM_BUF_BYTES with multi-byte Chinese chars crossing the 256 KiB boundary.
        let chunk = "中文流式草稿测试数据\r\n";
        let repeat = (STREAM_BUF_BYTES / chunk.len()) + 50;
        let expected_len = (chunk.len() * repeat) as u64;
        store
            .save_draft_stream("big-1", Some(PathBuf::from("big.md")), 123, |w| {
                for _ in 0..repeat {
                    w.write_all(chunk.as_bytes())?;
                }
                Ok(())
            })
            .unwrap();

        let summary = store.inspect_draft("big-1", 12).unwrap().unwrap();
        assert_eq!(summary.content_len, expected_len);
        assert!(summary.has_crlf);
        assert_eq!(summary.preview.chars().count(), 12);
        assert!(summary.preview.starts_with("中文流式草稿测试数据"));

        // Simulated mid-write disk full must NOT corrupt the existing valid draft.
        let err = store
            .save_draft_stream("big-1", Some(PathBuf::from("big.md")), 123, |w| {
                w.write_all(b"partial")?;
                Err(io::Error::new(io::ErrorKind::StorageFull, "disk full"))
            })
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::StorageFull);

        let still_ok = store.inspect_draft("big-1", 10).unwrap().unwrap();
        assert_eq!(still_ok.content_len, expected_len);
        assert_eq!(
            still_ok.sidecar.content_blake3,
            summary.sidecar.content_blake3
        );
    }

    #[test]
    #[ignore = "perf measurement for 10 MiB / 100 MiB / 1 GiB streaming draft backup and inspect"]
    fn bench_large_streaming_drafts() {
        let dir = tempdir().unwrap();
        let paths = StoragePaths::from_roots(dir.path().join("r"), dir.path().join("l"));
        let store = DraftStore::from_paths(&paths);
        let block = "中文长文档流式草稿性能实测段落，包含标点、数字0123456789与ASCII文本。\r\n"
            .repeat(2048);
        let block_bytes = block.as_bytes();
        for (label, target_mb) in [
            ("10MiB", 10usize),
            ("100MiB", 100usize),
            ("1GiB", 1024usize),
        ] {
            let target_bytes = target_mb * 1024 * 1024;
            let id = format!("bench-{label}");
            let t0 = std::time::Instant::now();
            let sidecar = store
                .save_draft_stream(
                    &id,
                    Some(PathBuf::from("large.md")),
                    target_bytes as u64,
                    |w| {
                        let mut written = 0usize;
                        while written < target_bytes {
                            let take = (target_bytes - written).min(block_bytes.len());
                            // Align to UTF-8 char boundary if truncated at the end.
                            let mut end = take;
                            while end > 0 && (block_bytes[end - 1] & 0xC0) == 0x80 {
                                end -= 1;
                            }
                            if end == 0 {
                                break;
                            }
                            let chunk = std::str::from_utf8(&block_bytes[..end])
                                .unwrap_or(&block[..block.floor_char_boundary(end)]);
                            w.write_all(chunk.as_bytes())?;
                            written += chunk.len();
                            if chunk.len() < take {
                                break;
                            }
                        }
                        Ok(())
                    },
                )
                .unwrap();
            let write_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let t1 = std::time::Instant::now();
            let summary = store.inspect_draft(&id, 160).unwrap().unwrap();
            let inspect_ms = t1.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(summary.sidecar.content_blake3, sidecar.content_blake3);
            eprintln!(
                "draft_stream {label}: bytes={} write_ms={write_ms:.1} inspect_ms={inspect_ms:.1}",
                summary.content_len
            );
            store.remove_draft(&id).unwrap();
            assert!(!store.path(&id).unwrap().exists());
        }
    }
}
