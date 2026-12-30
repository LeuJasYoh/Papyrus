pub mod encoding;

pub use encoding::{
    CandidateScore, DetectionConfidence, DetectionOutcome, LegacyCandidate, detect_and_decode,
};

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use encoding_rs::GBK;
use papyrus_core::{Document, RangeSource, Snapshot};
use papyrus_platform::{FileStamp, atomic_write, file_stamp, open_regular, open_stable};

pub const LARGE_THRESHOLD: u64 = 32 * 1024 * 1024;
const PREVIEW_LIMIT: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16LeBom,
    Utf16Be,
    Utf16BeBom,
    Gbk,
}

pub struct LoadedDocument {
    pub document: Document,
    pub file: FileSession,
    pub warning: Option<String>,
}

const DISK_CACHE_BLOCK: usize = 256 * 1024;
const DISK_CACHE_SLOTS: usize = 4;

struct CachedBlock {
    start: u64,
    data: Vec<u8>,
}

struct DiskState {
    file: File,
    cache: Vec<CachedBlock>,
    next_slot: usize,
}

struct DiskSource {
    state: Mutex<DiskState>,
    stamp: FileStamp,
    offset: u64,
}

fn conflict() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "file changed externally")
}

fn unchanged(a: &FileStamp, b: &FileStamp) -> bool {
    a.identity == b.identity && a.len == b.len && a.modified == b.modified
}

impl DiskSource {
    fn new(file: File, stamp: FileStamp, offset: u64) -> Self {
        Self {
            state: Mutex::new(DiskState {
                file,
                cache: Vec::with_capacity(DISK_CACHE_SLOTS),
                next_slot: 0,
            }),
            stamp,
            offset,
        }
    }

    fn read_raw(&self, offset: u64, bytes: &mut [u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        let mut state = self
            .state
            .lock()
            .map_err(|_| io::Error::other("disk source lock poisoned"))?;
        if !unchanged(&file_stamp(&state.file)?, &self.stamp) {
            return Err(conflict());
        }
        // Serve small/medium reads from the 4 x 256 KiB block cache when hit.
        if bytes.len() <= DISK_CACHE_BLOCK {
            for block in &state.cache {
                let end = block.start + block.data.len() as u64;
                if offset >= block.start && offset < end {
                    let rel = (offset - block.start) as usize;
                    let avail = block.data.len() - rel;
                    let n = bytes.len().min(avail);
                    bytes[..n].copy_from_slice(&block.data[rel..rel + n]);
                    return Ok(n);
                }
            }
            // Populate a 256 KiB aligned block on cache miss.
            let block_start = (offset / DISK_CACHE_BLOCK as u64) * DISK_CACHE_BLOCK as u64;
            let max_len = self
                .stamp
                .len
                .saturating_sub(block_start)
                .min(DISK_CACHE_BLOCK as u64) as usize;
            if max_len > 0 {
                let mut buf = vec![0u8; max_len];
                state.file.seek(SeekFrom::Start(block_start))?;
                let mut filled = 0usize;
                while filled < max_len {
                    let n = state.file.read(&mut buf[filled..])?;
                    if n == 0 {
                        break;
                    }
                    filled += n;
                }
                buf.truncate(filled);
                if !unchanged(&file_stamp(&state.file)?, &self.stamp) {
                    return Err(conflict());
                }
                if offset >= block_start && offset < block_start + buf.len() as u64 {
                    let rel = (offset - block_start) as usize;
                    let n = bytes.len().min(buf.len() - rel);
                    bytes[..n].copy_from_slice(&buf[rel..rel + n]);
                    let entry = CachedBlock {
                        start: block_start,
                        data: buf,
                    };
                    if state.cache.len() < DISK_CACHE_SLOTS {
                        state.cache.push(entry);
                    } else {
                        let slot = state.next_slot % DISK_CACHE_SLOTS;
                        state.cache[slot] = entry;
                        state.next_slot = state.next_slot.wrapping_add(1);
                    }
                    return Ok(n);
                }
            }
        }
        state.file.seek(SeekFrom::Start(offset))?;
        let read = state.file.read(bytes)?;
        if !unchanged(&file_stamp(&state.file)?, &self.stamp) {
            return Err(conflict());
        }
        Ok(read)
    }

    fn fingerprint(&self, cancel: &AtomicBool) -> io::Result<blake3::Hash> {
        let mut hasher = blake3::Hasher::new();
        let mut buffer = vec![0; 1024 * 1024];
        let mut offset = 0;
        while offset < self.stamp.len {
            if cancel.load(Ordering::Relaxed) {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "fingerprint canceled",
                ));
            }
            let count = self.read_raw(offset, &mut buffer)?;
            if count == 0 {
                return Err(conflict());
            }
            hasher.update(&buffer[..count]);
            offset += count as u64;
        }
        self.validate()?;
        Ok(hasher.finalize())
    }
}

impl RangeSource for DiskSource {
    fn len(&self) -> u64 {
        self.stamp.len - self.offset
    }

    fn read_at(&self, offset: u64, bytes: &mut [u8]) -> io::Result<usize> {
        if offset >= self.len() {
            return Ok(0);
        }
        let limit = bytes.len().min((self.len() - offset) as usize);
        self.read_raw(offset + self.offset, &mut bytes[..limit])
    }

    fn validate(&self) -> io::Result<()> {
        let state = self
            .state
            .lock()
            .map_err(|_| io::Error::other("disk source lock poisoned"))?;
        if !unchanged(&file_stamp(&state.file)?, &self.stamp) {
            return Err(conflict());
        }
        Ok(())
    }
}

struct Baseline {
    stamp: FileStamp,
    hash: Option<blake3::Hash>,
    pending: Option<JoinHandle<io::Result<blake3::Hash>>>,
    cancel: Arc<AtomicBool>,
}

impl Baseline {
    fn known(stamp: FileStamp, hash: blake3::Hash) -> Self {
        Self {
            stamp,
            hash: Some(hash),
            pending: None,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    fn scanning(source: Arc<DiskSource>) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let task_cancel = cancel.clone();
        let stamp = source.stamp.clone();
        let pending = std::thread::spawn(move || source.fingerprint(&task_cancel));
        Self {
            stamp,
            hash: None,
            pending: Some(pending),
            cancel,
        }
    }

    fn hash(&mut self) -> io::Result<blake3::Hash> {
        if let Some(task) = self.pending.take() {
            self.hash = Some(
                task.join()
                    .map_err(|_| io::Error::other("fingerprint thread panicked"))??,
            );
        }
        self.hash.ok_or_else(conflict)
    }
}

impl Drop for Baseline {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub struct FileSession {
    path: Option<PathBuf>,
    encoding: Encoding,
    detected_legacy: Option<LegacyCandidate>,
    confidence: DetectionConfidence,
    newline: &'static str,
    readonly: bool,
    baseline: Option<Baseline>,
}

impl Default for FileSession {
    fn default() -> Self {
        Self::new()
    }
}

impl FileSession {
    pub fn new() -> Self {
        Self {
            path: None,
            encoding: Encoding::Utf8,
            detected_legacy: None,
            confidence: DetectionConfidence::Definitive,
            newline: "\r\n",
            readonly: false,
            baseline: None,
        }
    }

    /// Move the baseline to a worker while leaving path and display metadata
    /// available to the tab. Restore the returned session even on failure.
    pub fn take_for_save(&mut self) -> Self {
        Self {
            path: self.path.clone(),
            encoding: self.encoding,
            detected_legacy: self.detected_legacy,
            confidence: self.confidence,
            newline: self.newline,
            readonly: self.readonly,
            baseline: self.baseline.take(),
        }
    }

    pub fn disk_changed(&self) -> io::Result<bool> {
        let Some(path) = self.path() else {
            return Ok(false);
        };
        let Some(base) = &self.baseline else {
            return Ok(false);
        };
        Ok(!unchanged(&base.stamp, &file_stamp(&open_regular(path)?)?))
    }
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
    pub fn encoding(&self) -> Encoding {
        self.encoding
    }
    /// Human-readable name of the detected encoding, including read-only legacy
    /// encodings (e.g. `"Shift_JIS"`, `"Big5"`, `"GB18030"`, `"Windows-1252"`).
    pub fn detected_encoding_name(&self) -> &'static str {
        self.detected_legacy
            .map_or_else(|| encoding::encoding_label(self.encoding), |c| c.label())
    }
    pub fn detected_legacy(&self) -> Option<LegacyCandidate> {
        self.detected_legacy
    }
    pub fn detection_confidence(&self) -> DetectionConfidence {
        self.confidence
    }
    pub fn is_read_only(&self) -> bool {
        self.readonly
    }
    pub fn preferred_newline(&self) -> &str {
        self.newline
    }

    /// Reopen the file on disk using an explicit user-selected [`Encoding`].
    /// On any failure (including strict decode or round-trip error), the current
    /// session and original disk file remain untouched.
    pub fn reload_with_encoding(&self, encoding: Encoding) -> io::Result<LoadedDocument> {
        let path = self.path.as_ref().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "document has no original file")
        })?;
        open_with_encoding(path, encoding)
    }

    pub fn save_snapshot(&mut self, snapshot: &Snapshot) -> io::Result<()> {
        let path = self
            .path
            .clone()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "save as required"))?;
        self.save_to(snapshot, &path, true, self.encoding)
    }

    pub fn save_as(&mut self, snapshot: &Snapshot, path: impl AsRef<Path>) -> io::Result<()> {
        let path = absolute_destination(path.as_ref())?;
        let same = self.path.as_ref() == Some(&path);
        self.save_to(snapshot, &path, same, self.encoding)
    }

    /// Save to a user-confirmed destination path (e.g. from a native Save As
    /// dialog where the user explicitly confirmed overwriting an existing file).
    /// Atomically replaces an existing regular destination without clobbering on
    /// failure, rejecting symlinks, read-only files, and hard links.
    pub fn save_as_overwrite(
        &mut self,
        snapshot: &Snapshot,
        path: impl AsRef<Path>,
    ) -> io::Result<()> {
        self.save_confirmed(snapshot, path.as_ref(), self.encoding)
    }

    /// Normal desktop Save As creates UTF-8 files. Selecting the source
    /// itself is an in-place save and retains its original byte encoding.
    pub fn save_as_default(
        &mut self,
        snapshot: &Snapshot,
        path: impl AsRef<Path>,
    ) -> io::Result<()> {
        self.save_confirmed(snapshot, path.as_ref(), Encoding::Utf8)
    }

    fn save_confirmed(
        &mut self,
        snapshot: &Snapshot,
        path: &Path,
        encoding: Encoding,
    ) -> io::Result<()> {
        let path = absolute_destination(path)?;
        if self.path.as_ref() == Some(&path) {
            return self.save_to(snapshot, &path, true, self.encoding);
        }
        if fs::symlink_metadata(&path).is_err() {
            return self.save_new_destination(snapshot, &path, false, encoding);
        }
        // Destination is a different existing file confirmed for overwrite.
        let existing = open_regular(&path)?;
        let stamp = file_stamp(&existing)?;
        if stamp.readonly || stamp.links != 1 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "read-only or hard-linked destination",
            ));
        }
        let source = DiskSource::new(existing, stamp.clone(), 0);
        let expected_hash = source.fingerprint(&AtomicBool::new(false))?;
        let prev_baseline = self.baseline.replace(Baseline::known(stamp, expected_hash));
        let res = self.save_new_destination(snapshot, &path, true, encoding);
        if res.is_err() {
            self.baseline = prev_baseline;
        }
        res
    }

    /// Explicitly migrate the frozen snapshot to a brand-new UTF-8 (no BOM) file.
    /// The destination must differ from the current path and must not exist; the
    /// original file, encoding, path and baseline stay untouched on any failure.
    /// Read-only (including lossy-decoded) documents are refused by `save_to`.
    pub fn save_as_utf8(&mut self, snapshot: &Snapshot, path: impl AsRef<Path>) -> io::Result<()> {
        let path = absolute_destination(path.as_ref())?;
        if self.path.as_ref() == Some(&path) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "UTF-8 save-as requires a different destination",
            ));
        }
        self.save_new_destination(snapshot, &path, false, Encoding::Utf8)
    }

    fn save_new_destination(
        &mut self,
        snapshot: &Snapshot,
        path: &Path,
        replace: bool,
        encoding: Encoding,
    ) -> io::Result<()> {
        self.save_to(snapshot, path, replace, encoding)?;
        if encoding == Encoding::Utf8 {
            self.encoding = encoding;
            self.detected_legacy = None;
            self.confidence = DetectionConfidence::Definitive;
        }
        Ok(())
    }

    /// Copy the untouched source to an unused pathname, retaining even invalid encoding bytes.
    /// This does not change the active document or savepoint.
    pub fn save_original_copy(&mut self, path: impl AsRef<Path>) -> io::Result<()> {
        let path = absolute_destination(path.as_ref())?;
        let source_path = self.path.as_ref().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "document has no original file")
        })?;
        let baseline = self.baseline.as_mut().ok_or_else(conflict)?;
        let expected = baseline.hash()?;
        let stamp = baseline.stamp.clone();
        let mut source = open_regular(source_path)?;
        if !unchanged(&stamp, &file_stamp(&source)?) {
            return Err(conflict());
        }
        atomic_write(
            &path,
            false,
            |destination| {
                let mut digest = blake3::Hasher::new();
                let mut buffer = vec![0; 1024 * 1024];
                loop {
                    let size = source.read(&mut buffer)?;
                    if size == 0 {
                        break;
                    }
                    digest.update(&buffer[..size]);
                    destination.write_all(&buffer[..size])?;
                }
                if digest.finalize() != expected || !unchanged(&stamp, &file_stamp(&source)?) {
                    return Err(conflict());
                }
                Ok(())
            },
            || {
                if !unchanged(&stamp, &file_stamp(&open_regular(source_path)?)?) {
                    return Err(conflict());
                }
                Ok(())
            },
        )
    }
    fn save_to(
        &mut self,
        snapshot: &Snapshot,
        path: &Path,
        replace: bool,
        encoding: Encoding,
    ) -> io::Result<()> {
        if self.readonly {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "read-only document",
            ));
        }
        let old = if replace {
            let base = self.baseline.as_mut().ok_or_else(conflict)?;
            let hash = base.hash()?;
            Some((base.stamp.clone(), hash))
        } else {
            None
        };
        let check = || -> io::Result<()> {
            if let Some((expected, digest)) = &old {
                let actual = open_regular(path)?;
                let stamp = file_stamp(&actual)?;
                if !unchanged(expected, &stamp) {
                    return Err(conflict());
                }
                if stamp.readonly || stamp.links != 1 {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "read-only or hard-linked destination",
                    ));
                }
                let source = DiskSource::new(actual, stamp, 0);
                if source.fingerprint(&AtomicBool::new(false))? != *digest
                    || !unchanged(expected, &file_stamp(&open_regular(path)?)?)
                {
                    return Err(conflict());
                }
            } else if fs::symlink_metadata(path).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "destination already exists",
                ));
            }
            Ok(())
        };
        check()?;
        let mut digest = None;
        atomic_write(
            path,
            replace,
            |file| {
                let mut writer = EncodedWriter::new(file, encoding)?;
                snapshot.write_to(&mut writer)?;
                digest = Some(writer.finish()?);
                Ok(())
            },
            check,
        )?;
        let file = open_regular(path)?;
        let stamp = file_stamp(&file)?;
        // Verify the new pathname still names the complete written bytes.
        let source = DiskSource::new(file, stamp.clone(), 0);
        let hash = digest.ok_or_else(conflict)?;
        if source.fingerprint(&AtomicBool::new(false))? != hash
            || !unchanged(&stamp, &file_stamp(&open_regular(path)?)?)
        {
            return Err(conflict());
        }
        self.path = Some(path.to_path_buf());
        self.baseline = Some(Baseline::known(stamp, hash));
        Ok(())
    }
}

fn absolute_destination(path: &Path) -> io::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing filename"))?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(parent.canonicalize()?.join(name))
}

fn newline_style(text: &str) -> &'static str {
    match text.find(['\r', '\n']) {
        Some(index) if text[index..].starts_with("\r\n") => "\r\n",
        Some(index) if text[index..].starts_with('\r') => "\r",
        Some(_) => "\n",
        None => "\r\n",
    }
}

pub fn load_large_slice(path: impl AsRef<Path>, offset: u64) -> io::Result<Document> {
    let path = absolute_destination(path.as_ref())?;
    let file = open_stable(&path)?;
    let stamp = file_stamp(&file)?;
    if offset > stamp.len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "slice offset exceeds file length",
        ));
    }
    let source = Arc::new(DiskSource::new(file, stamp, offset));
    Document::from_large(source)
}

pub fn load(path: impl AsRef<Path>) -> io::Result<LoadedDocument> {
    let path = absolute_destination(path.as_ref())?;
    let mut file = open_regular(&path)?;
    let stamp = file_stamp(&file)?;
    if stamp.len >= LARGE_THRESHOLD {
        file = open_stable(&path)?;
        if !unchanged(&stamp, &file_stamp(&file)?) {
            return Err(conflict());
        }
        let mut prefix = vec![0; stamp.len.min(PREVIEW_LIMIT as u64) as usize];
        file.read_exact(&mut prefix)?;
        let bom = prefix.starts_with(&[0xef, 0xbb, 0xbf]);
        let offset = if bom { 3 } else { 0 };
        let utf8_prefix = match std::str::from_utf8(&prefix[offset..]) {
            Ok(s) => Some(s),
            Err(error) if error.error_len().is_none() => {
                std::str::from_utf8(&prefix[offset..offset + error.valid_up_to()]).ok()
            }
            Err(_) => None,
        };
        if let Some(text) = utf8_prefix.filter(|text| !text.contains('\0')) {
            let newline = newline_style(text);
            let source = Arc::new(DiskSource::new(file, stamp, offset as u64));
            let document = Document::from_large(source.clone())?;
            let readonly = source.stamp.readonly || source.stamp.links != 1;
            let baseline = Baseline::scanning(source);
            return Ok(LoadedDocument {
                document,
                file: FileSession {
                    path: Some(path),
                    encoding: if bom {
                        Encoding::Utf8Bom
                    } else {
                        Encoding::Utf8
                    },
                    detected_legacy: None,
                    confidence: DetectionConfidence::Definitive,
                    newline,
                    readonly,
                    baseline: Some(baseline),
                },
                warning: readonly.then(|| "只读或硬链接文件".to_owned()),
            });
        }
        let outcome = encoding::detect_and_decode(&prefix);
        let source = Arc::new(DiskSource::new(file, stamp, 0));
        let baseline = Baseline::scanning(source);
        return Ok(LoadedDocument {
            document: Document::new(&outcome.text),
            file: FileSession {
                path: Some(path),
                encoding: outcome.encoding,
                detected_legacy: outcome.detected_legacy,
                confidence: outcome.confidence,
                newline: newline_style(&outcome.text),
                readonly: true,
                baseline: Some(baseline),
            },
            warning: Some("大文件编码无法确认，目前仅显示只读首段".into()),
        });
    }
    let mut bytes = Vec::with_capacity(stamp.len as usize);
    file.read_to_end(&mut bytes)?;
    if !unchanged(&stamp, &file_stamp(&file)?) {
        return Err(conflict());
    }
    let outcome = encoding::detect_and_decode(&bytes);
    let os_readonly = stamp.readonly || stamp.links != 1;
    let readonly = outcome.read_only || os_readonly;
    let warning = if let Some(w) = outcome.warning {
        Some(w)
    } else if os_readonly {
        Some("只读或硬链接文件".into())
    } else {
        None
    };
    let baseline = Baseline::known(stamp, blake3::hash(&bytes));
    Ok(LoadedDocument {
        document: Document::new(&outcome.text),
        file: FileSession {
            path: Some(path),
            encoding: outcome.encoding,
            detected_legacy: outcome.detected_legacy,
            confidence: outcome.confidence,
            newline: newline_style(&outcome.text),
            readonly,
            baseline: Some(baseline),
        },
        warning,
    })
}

/// Open a file using an explicit caller-selected [`Encoding`].
///
/// Fails with [`io::ErrorKind::InvalidData`] if the on-disk bytes cannot
/// strictly decode and round-trip under `encoding`, leaving disk bytes untouched.
pub fn open_with_encoding(
    path: impl AsRef<Path>,
    encoding: Encoding,
) -> io::Result<LoadedDocument> {
    reopen(path.as_ref(), encoding, None)
}

pub fn preview_legacy(
    path: impl AsRef<Path>,
    candidate: LegacyCandidate,
) -> io::Result<LoadedDocument> {
    reopen(path.as_ref(), Encoding::Utf8, Some(candidate))
}

fn reopen(
    path: &Path,
    encoding: Encoding,
    preview: Option<LegacyCandidate>,
) -> io::Result<LoadedDocument> {
    let path = absolute_destination(path)?;
    let mut file = open_regular(&path)?;
    let stamp = file_stamp(&file)?;
    if stamp.len >= LARGE_THRESHOLD {
        if preview.is_some() || !matches!(encoding, Encoding::Utf8 | Encoding::Utf8Bom) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "超大文件仅支持 UTF-8 / UTF-8 BOM 编码打开",
            ));
        }
        file = open_stable(&path)?;
        if !unchanged(&stamp, &file_stamp(&file)?) {
            return Err(conflict());
        }
        let mut prefix = vec![0; stamp.len.min(PREVIEW_LIMIT as u64) as usize];
        file.read_exact(&mut prefix)?;
        let offset = match encoding {
            Encoding::Utf8Bom => {
                if !prefix.starts_with(&[0xef, 0xbb, 0xbf]) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "文件缺少 UTF-8 BOM 头",
                    ));
                }
                3
            }
            Encoding::Utf8 => 0,
            _ => unreachable!(),
        };
        let utf8_prefix = match std::str::from_utf8(&prefix[offset..]) {
            Ok(s) => Some(s),
            Err(error) if error.error_len().is_none() => {
                std::str::from_utf8(&prefix[offset..offset + error.valid_up_to()]).ok()
            }
            Err(_) => None,
        };
        let Some(text) = utf8_prefix.filter(|text| !text.contains('\0')) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "大文件首段不是有效的 UTF-8 编码",
            ));
        };
        let newline = newline_style(text);
        let source = Arc::new(DiskSource::new(file, stamp, offset as u64));
        let document = Document::from_large(source.clone())?;
        let readonly = source.stamp.readonly || source.stamp.links != 1;
        let baseline = Baseline::scanning(source);
        return Ok(LoadedDocument {
            document,
            file: FileSession {
                path: Some(path),
                encoding,
                detected_legacy: None,
                confidence: DetectionConfidence::Definitive,
                newline,
                readonly,
                baseline: Some(baseline),
            },
            warning: readonly.then(|| "只读或硬链接文件".to_owned()),
        });
    }

    let mut bytes = Vec::with_capacity(stamp.len as usize);
    file.read_to_end(&mut bytes)?;
    if !unchanged(&stamp, &file_stamp(&file)?) {
        return Err(conflict());
    }
    let text = if let Some(candidate) = preview {
        let codec = candidate.encoding_rs();
        let text = codec
            .decode_without_bom_handling_and_without_replacement(&bytes)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
        let (encoded, _, errors) = codec.encode(&text);
        if errors || encoded != bytes || text.contains('\0') {
            return Err(io::ErrorKind::InvalidData.into());
        }
        text.into_owned()
    } else {
        encoding::decode_strict(&bytes, encoding)?
    };
    let readonly = preview.is_some() || stamp.readonly || stamp.links != 1;
    let baseline = Baseline::known(stamp, blake3::hash(&bytes));
    Ok(LoadedDocument {
        document: Document::new(&text),
        file: FileSession {
            path: Some(path),
            encoding,
            detected_legacy: preview
                .or((encoding == Encoding::Gbk).then_some(LegacyCandidate::Gbk)),
            confidence: DetectionConfidence::Definitive,
            newline: newline_style(&text),
            readonly,
            baseline: Some(baseline),
        },
        warning: readonly.then(|| {
            if preview.is_some() {
                "只读编码预览"
            } else {
                "只读或硬链接文件"
            }
            .to_owned()
        }),
    })
}

struct EncodedWriter<'a> {
    file: &'a mut File,
    encoding: Encoding,
    hasher: blake3::Hasher,
    tail: Vec<u8>,
}

impl<'a> EncodedWriter<'a> {
    fn new(file: &'a mut File, encoding: Encoding) -> io::Result<Self> {
        let mut writer = Self {
            file,
            encoding,
            hasher: blake3::Hasher::new(),
            tail: Vec::new(),
        };
        let bom: &[u8] = match encoding {
            Encoding::Utf8Bom => &[0xef, 0xbb, 0xbf],
            Encoding::Utf16LeBom => &[0xff, 0xfe],
            Encoding::Utf16BeBom => &[0xfe, 0xff],
            _ => &[],
        };
        writer.raw(bom)?;
        Ok(writer)
    }

    fn raw(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.write_all(bytes)?;
        self.hasher.update(bytes);
        Ok(())
    }

    fn encode(&mut self, text: &str) -> io::Result<()> {
        match self.encoding {
            Encoding::Utf8 | Encoding::Utf8Bom => self.raw(text.as_bytes()),
            Encoding::Gbk => {
                let (encoded, _, errors) = GBK.encode(text);
                if errors {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "new character cannot be encoded in GBK",
                    ));
                }
                // Verify strict reversibility without BOM sniffing (so GBK sequences
                // starting with `0xEF 0xBB 0xBF` such as `锘开` at a chunk edge never
                // falsely trigger UTF-8 BOM detection).
                let (decoded, errors) = GBK.decode_without_bom_handling(&encoded);
                if errors || decoded != text {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "GBK conversion was not reversible",
                    ));
                }
                self.raw(&encoded)
            }
            encoding => {
                let little = matches!(encoding, Encoding::Utf16Le | Encoding::Utf16LeBom);
                let bytes: Vec<u8> = text
                    .encode_utf16()
                    .flat_map(|word| {
                        if little {
                            word.to_le_bytes()
                        } else {
                            word.to_be_bytes()
                        }
                    })
                    .collect();
                self.raw(&bytes)
            }
        }
    }

    fn finish(self) -> io::Result<blake3::Hash> {
        if !self.tail.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "incomplete UTF-8",
            ));
        }
        Ok(self.hasher.finalize())
    }
}

impl Write for EncodedWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut pending = std::mem::take(&mut self.tail);
        pending.extend_from_slice(bytes);
        match std::str::from_utf8(&pending) {
            Ok(text) => self.encode(text)?,
            Err(error) if error.error_len().is_none() => {
                let valid = error.valid_up_to();
                self.encode(std::str::from_utf8(&pending[..valid]).map_err(io::Error::other)?)?;
                self.tail.extend_from_slice(&pending[valid..]);
            }
            Err(error) => return Err(io::Error::new(io::ErrorKind::InvalidData, error)),
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}
