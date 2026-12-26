use super::*;
use unicode_segmentation::UnicodeSegmentation;

struct BytesSource {
    bytes: Vec<u8>,
    changed: AtomicBool,
}

impl RangeSource for BytesSource {
    fn len(&self) -> u64 {
        self.bytes.len() as u64
    }
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<usize> {
        let data = &self.bytes[offset as usize..];
        let count = data.len().min(buffer.len()).min(4096);
        buffer[..count].copy_from_slice(&data[..count]);
        Ok(count)
    }
    fn validate(&self) -> io::Result<()> {
        if self.changed.load(Ordering::Acquire) {
            Err(io::Error::other("changed original"))
        } else {
            Ok(())
        }
    }
}

fn indexed_large(text: &str) -> (Document, Arc<BytesSource>) {
    let source = Arc::new(BytesSource {
        bytes: text.as_bytes().to_owned(),
        changed: AtomicBool::new(false),
    });
    let mut doc = Document::from_large(source.clone()).unwrap();
    let index = doc.index(&AtomicBool::new(false)).unwrap();
    doc.accept_index(&index).unwrap();
    (doc, source)
}

#[test]
fn snapshot_view_follows_a_single_immutable_generation() {
    let mut source = Document::new("中文 Markdown");
    let snapshot = source.snapshot();
    let mut preview = Document::read_only_view(snapshot.clone());
    assert_eq!(preview.content_id(), source.content_id());
    assert_eq!(preview.version(), source.version());
    assert!(preview.replace(0..0, "非法编辑").is_err());
    source.replace(0..6, "English").unwrap();
    assert_eq!(preview.read(0..preview.len()).unwrap(), "中文 Markdown");
    let latest = Document::read_only_view(source.snapshot());
    assert_eq!(latest.read(0..latest.len()).unwrap(), "English Markdown");
    assert!(!latest.is_dirty());
}

#[test]
fn utf16_graphemes_crlf_and_validation() {
    let text = "A中e\u{301}👩🏽‍💻🇺🇳🇨🇳\r\n末";
    for doc in [Document::new(text), indexed_large(text).0] {
        let boundaries: Vec<_> = text
            .grapheme_indices(true)
            .map(|(i, _)| i as u64)
            .chain(std::iter::once(text.len() as u64))
            .collect();
        for pair in boundaries.windows(2) {
            assert_eq!(doc.next_grapheme(pair[0]).unwrap(), pair[1]);
            assert_eq!(doc.previous_grapheme(pair[1]).unwrap(), pair[0]);
            let units = doc.byte_to_utf16(pair[0]).unwrap();
            assert_eq!(doc.utf16_to_byte(units).unwrap(), pair[0]);
        }
        assert_eq!(doc.previous_grapheme(0).unwrap(), 0);
        assert_eq!(doc.next_grapheme(doc.len()).unwrap(), doc.len());
        assert!(doc.byte_to_utf16(2).is_err());
        assert!(doc.byte_to_utf16(text.find('\n').unwrap() as u64).is_err());
        let emoji = text.find('👩').unwrap() as u64;
        assert!(
            doc.utf16_to_byte(doc.byte_to_utf16(emoji).unwrap() + 1)
                .is_err()
        );
    }
}

#[test]
fn transaction_mapping_undo_and_save_identity() {
    for mut doc in [Document::new("0123456789"), indexed_large("0123456789").0] {
        let changes = vec![
            Edit {
                range: 1..3,
                text: "a".into(),
            },
            Edit {
                range: 6..6,
                text: "XY".into(),
            },
        ];
        let change = doc.transact(0, changes).unwrap();
        assert_eq!(doc.prefix(100).unwrap(), "0a345XY6789");
        assert_eq!(change.map.map(2, Affinity::Left), 1);
        assert_eq!(change.map.map(2, Affinity::Right), 2);
        assert_eq!(change.map.map(6, Affinity::Left), 5);
        assert_eq!(change.map.map(6, Affinity::Right), 7);
        assert!(doc.transact(0, vec![]).is_err());
        let frozen = doc.snapshot();
        doc.replace(0..1, "Z").unwrap();
        doc.mark_saved(frozen.content_id());
        assert!(doc.is_dirty());
        doc.undo().unwrap();
        assert!(!doc.is_dirty());
        assert_eq!(doc.version(), 3);
        doc.redo().unwrap();
        assert!(doc.is_dirty());
        assert_eq!(doc.version(), 4);
        let mut bytes = Vec::new();
        frozen.write_to(&mut bytes).unwrap();
        assert_eq!(bytes, b"0a345XY6789");
        assert!(
            doc.transact(
                4,
                vec![
                    Edit {
                        range: 0..2,
                        text: "".into()
                    },
                    Edit {
                        range: 1..2,
                        text: "".into()
                    },
                ]
            )
            .is_err()
        );
        assert_eq!(doc.version(), 4);
    }
}

#[test]
fn large_index_cancel_external_change_and_split_character() {
    let mut text = "x".repeat(BLOCK as usize - 1);
    text.push_str("中\r\nlast\rfinish\n");
    let source = Arc::new(BytesSource {
        bytes: text.as_bytes().to_vec(),
        changed: AtomicBool::new(false),
    });
    let mut doc = Document::from_large(source.clone()).unwrap();
    assert_eq!(doc.prefix(BLOCK).unwrap().len(), BLOCK as usize - 1);
    assert!(doc.replace(0..0, "a").is_err());
    assert_eq!(
        doc.index(&AtomicBool::new(true)).unwrap_err().kind(),
        io::ErrorKind::Interrupted
    );
    let index = doc.index(&AtomicBool::new(false)).unwrap();
    assert_eq!(index.line_count(), 4);
    let starts = [0, BLOCK + 4, BLOCK + 9, doc.len()];
    for (i, start) in starts.iter().enumerate() {
        assert_eq!(index.line_start(&doc.snapshot(), i as u64).unwrap(), *start);
    }
    doc.accept_index(&index).unwrap();
    doc.replace(BLOCK - 1..BLOCK + 2, "猫").unwrap();
    assert_eq!(doc.read(BLOCK - 1..BLOCK + 2).unwrap(), "猫");
    assert!(index.line_start(&doc.snapshot(), 0).is_err());
    source.changed.store(true, Ordering::Release);
    assert!(doc.read(0..10).is_err());
    assert!(doc.replace(0..0, "b").is_err());
    assert!(doc.undo().is_err());
}

#[test]
fn long_cluster_across_chunk_boundaries() {
    let mut text = "a".repeat(BLOCK as usize - 4);
    let start = text.len() as u64;
    text.push('e');
    for _ in 0..(BLOCK / 2 + 20) {
        text.push('\u{301}');
    }
    let end = text.len() as u64;
    text.push('x');
    let (doc, _) = indexed_large(&text);
    assert_eq!(doc.next_grapheme(start).unwrap(), end);
    assert_eq!(doc.previous_grapheme(end).unwrap(), start);
}

#[test]
fn damaged_utf8_cannot_enable_writes() {
    let source = Arc::new(BytesSource {
        bytes: vec![b'a', 0xff],
        changed: AtomicBool::new(false),
    });
    let doc = Document::from_large(source).unwrap();
    assert!(doc.index(&AtomicBool::new(false)).is_err());
    assert!(!doc.is_writable());
}

#[test]
fn grouped_typing_and_deletion_respect_save_boundaries() {
    let mut doc = Document::new("a");
    doc.replace_grouped(1..1, "中", EditGroup::Typing).unwrap();
    doc.replace_grouped(4..4, "文", EditGroup::Typing).unwrap();
    assert_eq!(doc.prefix(100).unwrap(), "a中文");
    doc.mark_saved(doc.content_id());
    doc.replace_grouped(7..7, "!", EditGroup::Typing).unwrap();
    doc.undo().unwrap();
    assert!(!doc.is_dirty());
    doc.undo().unwrap();
    assert_eq!(doc.prefix(100).unwrap(), "a");
    doc.redo().unwrap();
    assert_eq!(doc.prefix(100).unwrap(), "a中文");
    doc.replace_grouped(4..7, "", EditGroup::Backspace).unwrap();
    doc.replace_grouped(1..4, "", EditGroup::Backspace).unwrap();
    assert_eq!(doc.prefix(100).unwrap(), "a");
    doc.undo().unwrap();
    assert_eq!(doc.prefix(100).unwrap(), "a中文");
    doc.replace_grouped(1..4, "", EditGroup::Delete).unwrap();
    doc.replace_grouped(1..4, "", EditGroup::Delete).unwrap();
    doc.undo().unwrap();
    assert_eq!(doc.prefix(100).unwrap(), "a中文");
}

#[test]
fn sparse_index_lookup_and_budget() {
    let text = "line\r\n".repeat(2_100_000);
    let (doc, _) = indexed_large(&text);
    let index = doc.index(&AtomicBool::new(false)).unwrap();
    assert_eq!(index.line_count(), 2_100_001);
    assert!(index.memory_bytes() <= INDEX_BUDGET);
    let snapshot = doc.snapshot();
    for line in [0, 1, 2, 101, 2_097_151, 2_097_152, 2_100_000] {
        assert_eq!(index.line_start(&snapshot, line).unwrap(), line * 6);
    }
}

#[test]
#[ignore = "manual physical 1 GiB file and index performance probe"]
fn physical_gib_probe() {
    use std::fs::{File, OpenOptions};
    use std::io::{Read, Seek, SeekFrom};
    use std::sync::Mutex;

    struct TempFile(std::path::PathBuf);
    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    struct Disk {
        file: Mutex<File>,
        len: u64,
        modified: std::time::SystemTime,
    }
    impl RangeSource for Disk {
        fn len(&self) -> u64 {
            self.len
        }
        fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<usize> {
            let mut file = self.file.lock().unwrap();
            file.seek(SeekFrom::Start(offset))?;
            file.read(buffer)
        }
        fn validate(&self) -> io::Result<()> {
            let meta = self.file.lock().unwrap().metadata()?;
            if meta.len() != self.len || meta.modified()? != self.modified {
                return Err(io::Error::other("original changed"));
            }
            Ok(())
        }
    }
    let path = std::env::temp_dir().join(format!("papyrus-core-probe-{}.tmp", std::process::id()));
    let file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .read(true)
        .open(&path)
        .unwrap();
    let _cleanup = TempFile(path);
    let size = 1024 * 1024 * 1024u64;
    file.set_len(size).unwrap();
    file.sync_all().unwrap();
    let modified = file.metadata().unwrap().modified().unwrap();
    let source = Arc::new(Disk {
        file: Mutex::new(file),
        len: size,
        modified,
    });
    let start = Instant::now();
    let doc = Document::from_large(source).unwrap();
    let prefix = doc.prefix(64 * 1024).unwrap();
    let first = start.elapsed();
    assert_eq!(prefix.len(), 64 * 1024);
    let start = Instant::now();
    let index = doc.index(&AtomicBool::new(false)).unwrap();
    let indexed = start.elapsed();
    assert_eq!(index.indexed_bytes(), size);
    assert_eq!(index.line_count(), 1);
    println!(
        "physical 1 GiB (zero-filled long line), 64 KiB prefix: {first:?}; index: {indexed:?}; index capacity: {} bytes; pid {}",
        index.memory_bytes(),
        std::process::id()
    );
    #[cfg(windows)]
    {
        let command = format!(
            "(Get-Process -Id {}) | Select-Object WorkingSet64,PeakWorkingSet64 | ConvertTo-Json -Compress",
            std::process::id()
        );
        let report = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", &command])
            .output()
            .unwrap();
        println!(
            "process memory: {}",
            String::from_utf8_lossy(&report.stdout)
        );
    }
}

struct CountingSource {
    bytes: Vec<u8>,
    reads: AtomicU64,
}

impl CountingSource {
    fn new(text: &str) -> Arc<Self> {
        Arc::new(Self {
            bytes: text.as_bytes().to_owned(),
            reads: AtomicU64::new(0),
        })
    }
    fn reset(&self) {
        self.reads.store(0, Ordering::Release);
    }
    fn read_bytes(&self) -> u64 {
        self.reads.load(Ordering::Acquire)
    }
}

impl RangeSource for CountingSource {
    fn len(&self) -> u64 {
        self.bytes.len() as u64
    }
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<usize> {
        let data = &self.bytes[offset as usize..];
        let count = data.len().min(buffer.len()).min(4096);
        buffer[..count].copy_from_slice(&data[..count]);
        self.reads.fetch_add(count as u64, Ordering::Relaxed);
        Ok(count)
    }
}

fn counting_indexed(text: &str) -> (Document, Arc<CountingSource>) {
    let source = CountingSource::new(text);
    let mut doc = Document::from_large(source.clone()).unwrap();
    let index = doc.index(&AtomicBool::new(false)).unwrap();
    doc.accept_index(&index).unwrap();
    (doc, source)
}

fn ref_units(text: &str, byte: u64) -> u64 {
    text[..byte as usize].encode_utf16().count() as u64
}

fn char_boundary_near(text: &str, target: u64) -> u64 {
    let mut byte = target.min(text.len() as u64);
    while !text.is_char_boundary(byte as usize) {
        byte -= 1;
    }
    byte
}

const READ_BOUND: u64 = 2 * 1024 * 1024;

fn check_deep(snap: &Snapshot, reference: &str, source: &CountingSource) {
    let byte = char_boundary_near(reference, reference.len() as u64 * 9 / 10);
    let units = ref_units(reference, byte);
    source.reset();
    assert_eq!(snap.byte_to_utf16(byte).unwrap(), units);
    assert_eq!(snap.utf16_to_byte(units).unwrap(), byte);
    let reads = source.read_bytes();
    assert!(
        reads < READ_BOUND,
        "deep query read {reads} bytes (bound {READ_BOUND})"
    );
}

#[test]
fn utf16_checkpoints_mixed_crlf_deep_and_cross_block() {
    // "x中😀\r\n" = 10 bytes, 6 UTF-16 units per repetition.
    let unit = "x中😀\r\n";
    let reps = 60_000usize; // 600_000 bytes, spans multiple 256 KiB blocks
    let text = unit.repeat(reps);
    let (doc, _source) = counting_indexed(&text);
    let len = text.len() as u64;
    assert_eq!(doc.len(), len);
    for rep in [0usize, 1, 2, 25_000, 26_214, 26_215, 59_999] {
        let base = rep as u64 * 10;
        let ubase = rep as u64 * 6;
        assert_eq!(doc.byte_to_utf16(base).unwrap(), ubase);
        assert_eq!(doc.utf16_to_byte(ubase).unwrap(), base);
        assert_eq!(doc.byte_to_utf16(base + 1).unwrap(), ubase + 1); // 中
        assert_eq!(doc.utf16_to_byte(ubase + 1).unwrap(), base + 1);
        assert_eq!(doc.byte_to_utf16(base + 4).unwrap(), ubase + 2); // 😀
        assert_eq!(doc.utf16_to_byte(ubase + 2).unwrap(), base + 4);
        assert_eq!(doc.byte_to_utf16(base + 8).unwrap(), ubase + 4); // \r
        assert_eq!(doc.utf16_to_byte(ubase + 4).unwrap(), base + 8);
        // \n start splits CRLF; both directions must fail.
        assert!(doc.byte_to_utf16(base + 9).is_err());
        assert!(doc.utf16_to_byte(ubase + 5).is_err());
        // Half of the 😀 surrogate pair must fail.
        assert!(doc.utf16_to_byte(ubase + 3).is_err());
        assert_eq!(doc.byte_to_utf16(base).unwrap(), ref_units(&text, base));
    }
    assert_eq!(doc.byte_to_utf16(len).unwrap(), reps as u64 * 6);
    assert_eq!(doc.utf16_to_byte(reps as u64 * 6).unwrap(), len);
    assert!(doc.utf16_to_byte(reps as u64 * 6 + 1).is_err());
    assert!(doc.byte_to_utf16(len + 1).is_err());
}

#[test]
fn deep_queries_read_bounded_across_edits_undo_redo_and_freeze() {
    // "x中😀" = 8 bytes, 4 UTF-16 units, no CRLF: every char boundary is an edit boundary.
    let text = "x中😀".repeat(700_000); // 5_600_000 bytes (~5.3 MiB)
    let (mut doc, source) = counting_indexed(&text);
    let stage0 = text.clone();
    check_deep(&doc.snapshot(), &stage0, &source);

    let frozen = doc.snapshot();
    check_deep(&frozen, &stage0, &source);

    // First edit: insert deep.
    let pos = char_boundary_near(&stage0, stage0.len() as u64 * 3 / 4);
    let stage1 = format!(
        "{}插入😀{}",
        &stage0[..pos as usize],
        &stage0[pos as usize..]
    );
    doc.replace(pos..pos, "插入😀").unwrap();
    assert_eq!(doc.len(), stage1.len() as u64);
    check_deep(&doc.snapshot(), &stage1, &source);

    // Subsequent edit: delete a deep range.
    let dstart = char_boundary_near(&stage1, stage1.len() as u64 * 4 / 5);
    let dend = char_boundary_near(&stage1, dstart + 8);
    let stage2 = format!("{}{}", &stage1[..dstart as usize], &stage1[dend as usize..]);
    doc.replace(dstart..dend, "").unwrap();
    assert_eq!(doc.len(), stage2.len() as u64);
    check_deep(&doc.snapshot(), &stage2, &source);

    // Undo -> stage1, then stage0.
    doc.undo().unwrap();
    check_deep(&doc.snapshot(), &stage1, &source);
    doc.undo().unwrap();
    check_deep(&doc.snapshot(), &stage0, &source);
    // Redo -> stage1, then stage2.
    doc.redo().unwrap();
    check_deep(&doc.snapshot(), &stage1, &source);
    doc.redo().unwrap();
    check_deep(&doc.snapshot(), &stage2, &source);

    // The frozen pre-edit snapshot still answers correctly and bounded.
    check_deep(&frozen, &stage0, &source);
}

#[test]
fn reindex_preserves_original_checkpoints() {
    let text = "x中😀".repeat(300_000); // 2_400_000 bytes
    let (mut doc, source) = counting_indexed(&text);
    let deep = char_boundary_near(&text, text.len() as u64 * 4 / 5);
    let units = ref_units(&text, deep);

    doc.replace(deep..deep, "猫").unwrap();
    let edited = format!("{}猫{}", &text[..deep as usize], &text[deep as usize..]);
    let index = doc.index(&AtomicBool::new(false)).unwrap();
    doc.accept_index(&index).unwrap();
    let epos = deep + "猫".len() as u64;
    let eunits = ref_units(&edited, epos);
    source.reset();
    assert_eq!(doc.byte_to_utf16(epos).unwrap(), eunits);
    assert_eq!(doc.utf16_to_byte(eunits).unwrap(), epos);
    assert!(source.read_bytes() < READ_BOUND);

    // Undo to the pristine original and re-index: original checkpoints survive.
    doc.undo().unwrap();
    let index2 = doc.index(&AtomicBool::new(false)).unwrap();
    doc.accept_index(&index2).unwrap();
    source.reset();
    assert_eq!(doc.byte_to_utf16(deep).unwrap(), units);
    assert_eq!(doc.utf16_to_byte(units).unwrap(), deep);
    assert!(source.read_bytes() < READ_BOUND);
}

#[test]
fn utf16_checkpoint_budget_and_endpoints() {
    let text = "x中😀".repeat(300_000);
    let (doc, _) = counting_indexed(&text);
    let snap = doc.snapshot();
    let Content::Large(large) = &snap.content else {
        panic!("expected large content");
    };
    let index = large.original_index.get().expect("checkpoints installed");
    assert_eq!(index.bytes, text.len() as u64);
    assert_eq!(index.units, ref_units(&text, text.len() as u64));
    assert_eq!(index.points.first(), Some(&(0, 0)));
    assert_eq!(index.points.last(), Some(&(index.bytes, index.units)));
    assert!(index.points.capacity() * size_of::<(u64, u64)>() <= UTF16_INDEX_BUDGET);
    for pair in index.points.windows(2) {
        assert!(pair[0].0 < pair[1].0);
        assert!(pair[0].1 < pair[1].1);
        assert!(text.is_char_boundary(pair[1].0 as usize));
    }
}

#[test]
fn unindexed_large_keeps_slow_path_correct() {
    let text = "x中😀\r\n".repeat(30_000); // 300_000 bytes
    let source = CountingSource::new(&text);
    let doc = Document::from_large(source.clone()).unwrap();
    let snap = doc.snapshot();
    let Content::Large(large) = &snap.content else {
        panic!("expected large content");
    };
    assert!(large.original_index.get().is_none());
    let deep = 25_000u64 * 10; // rep start, an edit boundary
    let units = ref_units(&text, deep);
    assert_eq!(doc.byte_to_utf16(deep).unwrap(), units);
    assert_eq!(doc.utf16_to_byte(units).unwrap(), deep);
    assert!(large.original_index.get().is_none());
}

#[test]
fn edit_plan_is_isolated_single_undo_step_and_reports_changed_ranges() {
    let mut doc = Document::new("hello ");
    let c1 = doc
        .replace_grouped(6..6, "world", EditGroup::Typing)
        .unwrap();
    assert_eq!(c1.changed_ranges(), Some((6..6, 6..11)));

    let plan = EditPlan {
        base_version: doc.version(),
        edits: vec![Edit {
            range: 6..11,
            text: "**world**".into(),
        }],
        selection_after: Some((BytePos(6), BytePos(15))),
    };
    let (c2, sel) = doc.apply_plan(plan).unwrap();
    assert_eq!(c2.changed_ranges(), Some((6..11, 6..15)));
    assert_eq!(sel, Some((BytePos(6), BytePos(15))));
    assert_eq!(doc.read(0..doc.len()).unwrap(), "hello **world**");

    // Single undo reverts only the EditPlan, not the prior typing group.
    doc.undo().unwrap();
    assert_eq!(doc.read(0..doc.len()).unwrap(), "hello world");
    doc.undo().unwrap();
    assert_eq!(doc.read(0..doc.len()).unwrap(), "hello ");
}

#[test]
fn over_budget_transaction_remains_undoable() {
    let mut doc = Document::new("seed");
    // Directly construct a >64 MiB replacement only if cheap? Instead test
    // the exact boundary with a 65 MiB string in a single transaction.
    let big = "a".repeat((HISTORY_BUDGET + 1024) as usize);
    let _ = doc.replace(0..4, &big).unwrap();
    assert_eq!(doc.len(), big.len() as u64);
    assert!(doc.undo().unwrap().is_some());
    assert_eq!(doc.read(0..doc.len()).unwrap(), "seed");
}
