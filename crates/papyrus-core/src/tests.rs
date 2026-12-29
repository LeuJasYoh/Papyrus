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

fn format_scalars_window(scalars: &[char], center: usize) -> String {
    let lo = center.saturating_sub(6);
    let hi = (center + 7).min(scalars.len());
    let mut out = String::new();
    if lo > 0 {
        out.push_str("... ");
    }
    for (idx, ch) in scalars[lo..hi].iter().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        out.push_str(&format!("U+{:04X}", *ch as u32));
    }
    if hi < scalars.len() {
        out.push_str(" ...");
    }
    out
}

fn assert_exact_scalars(actual: &str, expected: &str, context: &str) {
    let actual_chars: Vec<char> = actual.chars().collect();
    let expected_chars: Vec<char> = expected.chars().collect();
    if actual_chars != expected_chars || actual.as_bytes() != expected.as_bytes() {
        let diff_idx = actual_chars
            .iter()
            .zip(expected_chars.iter())
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| actual_chars.len().min(expected_chars.len()));
        let actual_cp = actual_chars
            .get(diff_idx)
            .map(|c| format!("U+{:04X}", *c as u32))
            .unwrap_or_else(|| "<EOF>".to_string());
        let expected_cp = expected_chars
            .get(diff_idx)
            .map(|c| format!("U+{:04X}", *c as u32))
            .unwrap_or_else(|| "<EOF>".to_string());
        panic!(
            "{context}: exact scalar mismatch at scalar index {diff_idx}: actual={actual_cp} vs expected={expected_cp} (lens: actual={} scalars/{} bytes, expected={} scalars/{} bytes)\n  actual window:   [{}]\n  expected window: [{}]",
            actual_chars.len(),
            actual.len(),
            expected_chars.len(),
            expected.len(),
            format_scalars_window(&actual_chars, diff_idx),
            format_scalars_window(&expected_chars, diff_idx),
        );
    }
}

const UNICODE_GROUPS: &[(&str, &str)] = &[
    ("supplementary", "姓名 𠮷野 🥰|𠀀𪚥"),
    ("combining_nfc_nfd", "é|e\u{301}|a\u{308}\u{301}"),
    ("complex_emoji", "👨‍👩‍👧‍👦 👍🏽 🇨🇳 ✈︎ ✈️ 1️⃣"),
    (
        "multilingual_rtl_indic_thai",
        "中文 Ελληνικά Кириллица العربية 123 (ABC) עברית 42 किताब ภาษาไทย",
    ),
    ("whitespace_controls", "a\r\nb\u{00A0}c\u{200B}d\te   \r\n"),
];

fn is_reference_edit_boundary(text: &str, pos: usize) -> bool {
    if pos > text.len() || !text.is_char_boundary(pos) {
        return false;
    }
    if pos > 0 && pos < text.len() {
        let bytes = text.as_bytes();
        if bytes[pos - 1] == b'\r' && bytes[pos] == b'\n' {
            return false;
        }
    }
    true
}

fn verify_snapshot_unicode_window(
    snap: &Snapshot,
    reference: &str,
    window: Range<usize>,
    label: &str,
) {
    assert_eq!(snap.len(), reference.len() as u64, "{label}: length");
    let got_window = snap.read(window.start as u64..window.end as u64).unwrap();
    assert_exact_scalars(&got_window, &reference[window.clone()], label);

    let full_graphemes: Vec<usize> = reference
        .grapheme_indices(true)
        .map(|(i, _)| i)
        .chain(std::iter::once(reference.len()))
        .collect();

    // Check every byte offset in the window: continuation bytes, CRLF interiors,
    // valid scalar boundaries (representable coordinates), surrogate interiors,
    // and enclosing grapheme boundaries.
    for byte_pos in window.start..=window.end {
        let pos = byte_pos as u64;
        if !reference.is_char_boundary(byte_pos) {
            assert_eq!(
                snap.byte_to_utf16(pos).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{label}: byte_to_utf16 must reject UTF-8 continuation byte {byte_pos}"
            );
            assert_eq!(
                snap.next_grapheme(pos).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{label}: next_grapheme must reject UTF-8 continuation byte {byte_pos}"
            );
            assert_eq!(
                snap.previous_grapheme(pos).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{label}: previous_grapheme must reject UTF-8 continuation byte {byte_pos}"
            );
            assert_eq!(
                snap.read(pos..pos).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{label}: read must reject UTF-8 continuation byte {byte_pos}"
            );
            let (clamped, slice) = snap.read_window(pos..pos).unwrap();
            assert_eq!(clamped.start, clamped.end);
            assert!(reference.is_char_boundary(clamped.start as usize));
            assert_eq!(slice, "");
            continue;
        }

        if !is_reference_edit_boundary(reference, byte_pos) {
            // CRLF interior (\r|\n)
            assert_eq!(
                snap.byte_to_utf16(pos).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{label}: byte_to_utf16 must reject CRLF interior {byte_pos}"
            );
            assert_eq!(
                snap.next_grapheme(pos).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{label}: next_grapheme must reject CRLF interior {byte_pos}"
            );
            assert_eq!(
                snap.previous_grapheme(pos).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{label}: previous_grapheme must reject CRLF interior {byte_pos}"
            );
            let crlf_units = ref_units(reference, pos);
            assert_eq!(
                snap.utf16_to_byte(crlf_units).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{label}: utf16_to_byte must reject CRLF interior units={crlf_units}"
            );
            continue;
        }

        // Valid edit_boundary (representable UTF-8 & UTF-16 coordinate).
        let expected_u16 = ref_units(reference, pos);
        let actual_u16 = snap.byte_to_utf16(pos).unwrap();
        assert_eq!(
            actual_u16, expected_u16,
            "{label}: byte_to_utf16 mismatch at byte {byte_pos}"
        );
        assert_eq!(
            snap.utf16_to_byte(actual_u16).unwrap(),
            pos,
            "{label}: utf16_to_byte roundtrip failed at byte {byte_pos} (u16={actual_u16})"
        );

        // If this scalar encodes to a UTF-16 surrogate pair, its interior unit must fail.
        if let Some(ch) = reference[byte_pos..].chars().next()
            && ch.len_utf16() == 2
        {
            assert_eq!(
                snap.utf16_to_byte(actual_u16 + 1).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{label}: utf16_to_byte must reject surrogate interior of U+{:04X} at u16={}",
                ch as u32,
                actual_u16 + 1
            );
        }

        // Verify grapheme stepping for both grapheme boundaries AND interior
        // scalar coordinates inside multi-scalar grapheme clusters.
        match full_graphemes.binary_search(&byte_pos) {
            Ok(g_idx) => {
                let expected_next = if g_idx + 1 < full_graphemes.len() {
                    full_graphemes[g_idx + 1] as u64
                } else {
                    reference.len() as u64
                };
                let expected_prev = if g_idx > 0 {
                    full_graphemes[g_idx - 1] as u64
                } else {
                    0
                };
                assert_eq!(
                    snap.next_grapheme(pos).unwrap(),
                    expected_next,
                    "{label}: next_grapheme at grapheme boundary {byte_pos}"
                );
                assert_eq!(
                    snap.previous_grapheme(pos).unwrap(),
                    expected_prev,
                    "{label}: previous_grapheme at grapheme boundary {byte_pos}"
                );
            }
            Err(insert_idx) => {
                // Interior scalar boundary of a multi-scalar grapheme cluster:
                // representable for UTF-16 coordinates, snaps to enclosing grapheme edges.
                let expected_prev = full_graphemes[insert_idx - 1] as u64;
                let expected_next = full_graphemes[insert_idx] as u64;
                assert_eq!(
                    snap.next_grapheme(pos).unwrap(),
                    expected_next,
                    "{label}: next_grapheme at interior scalar {byte_pos}"
                );
                assert_eq!(
                    snap.previous_grapheme(pos).unwrap(),
                    expected_prev,
                    "{label}: previous_grapheme at interior scalar {byte_pos}"
                );
            }
        }
    }

    // Out-of-bounds checks: zero panics, clean InvalidInput errors.
    let total_u16 = ref_units(reference, reference.len() as u64);
    for oob_byte in [reference.len() as u64 + 1, u64::MAX] {
        assert_eq!(
            snap.byte_to_utf16(oob_byte).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            snap.next_grapheme(oob_byte).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            snap.previous_grapheme(oob_byte).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
    for oob_u16 in [total_u16 + 1, u64::MAX] {
        assert_eq!(
            snap.utf16_to_byte(oob_u16).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
}

#[test]
fn unicode_groups_cross_chunk_boundaries_on_both_backends() {
    // Test across Rope chunk boundaries (1 KiB), BytesSource read boundaries (4 KiB),
    // Utf16Index checkpoint stride (8 KiB), and LargeText BLOCK boundary (256 KiB).
    let combined_payload: String = UNICODE_GROUPS
        .iter()
        .map(|(_, s)| *s)
        .collect::<Vec<_>>()
        .join(" | ");

    for &(boundary_name, target_boundary) in &[
        ("rope_chunk_1k", 1024usize),
        ("read_chunk_4k", 4096usize),
        ("utf16_stride_8k", UTF16_CHECKPOINT_STRIDE),
        ("large_block_256k", BLOCK as usize),
    ] {
        for &(group_name, group) in UNICODE_GROUPS {
            // Place the group so different interior bytes land right on `target_boundary`.
            for shift in [0usize, 1, 2, 3, group.len() / 2] {
                let prefix_len = target_boundary.saturating_sub(shift);
                let mut text = String::with_capacity(prefix_len + group.len() + 64);
                text.push_str(&"a".repeat(prefix_len));
                let start = text.len();
                text.push_str(group);
                let end = text.len();
                text.push_str("Z\r\n");

                let window = start.saturating_sub(4)..(end + 3).min(text.len());
                let label = format!("{boundary_name}/{group_name}/shift={shift}");

                // 1. Rope backend
                let rope_doc = Document::new(&text);
                verify_snapshot_unicode_window(
                    &rope_doc.snapshot(),
                    &text,
                    window.clone(),
                    &format!("rope:{label}"),
                );

                // 2. LargeText unindexed (slow path)
                let unindexed = Document::from_large(Arc::new(BytesSource {
                    bytes: text.as_bytes().to_owned(),
                    changed: AtomicBool::new(false),
                }))
                .unwrap();
                verify_snapshot_unicode_window(
                    &unindexed.snapshot(),
                    &text,
                    window.clone(),
                    &format!("large_unindexed:{label}"),
                );

                // 3. LargeText indexed pristine (checkpoint path, utf16_offset == None)
                let (mut large_doc, _) = indexed_large(&text);
                verify_snapshot_unicode_window(
                    &large_doc.snapshot(),
                    &text,
                    window.clone(),
                    &format!("large_indexed:{label}"),
                );

                // 4. LargeText indexed + edited at start (populates utf16_offset on all pieces)
                let insert = "𠮷";
                large_doc.replace(0..0, insert).unwrap();
                let mut edited = String::with_capacity(insert.len() + text.len());
                edited.push_str(insert);
                edited.push_str(&text);
                let shifted_window = (window.start + insert.len())..(window.end + insert.len());
                verify_snapshot_unicode_window(
                    &large_doc.snapshot(),
                    &edited,
                    shifted_window,
                    &format!("large_edited:{label}"),
                );
            }
        }
    }

    // Also verify all groups placed consecutively right across BLOCK (256 KiB).
    let mut big = "b".repeat(BLOCK as usize - 10);
    let win_start = big.len();
    big.push_str(&combined_payload);
    let win_end = big.len();
    big.push_str(&"c".repeat(64));
    for (name, doc) in [
        ("rope_combined", Document::new(&big)),
        ("large_combined", indexed_large(&big).0),
    ] {
        verify_snapshot_unicode_window(&doc.snapshot(), &big, win_start..win_end, name);
        let mut streamed = Vec::new();
        doc.snapshot().write_to(&mut streamed).unwrap();
        let streamed_str = std::str::from_utf8(&streamed).unwrap();
        assert_exact_scalars(streamed_str, &big, &format!("{name}:write_to"));
    }
}

#[test]
fn unicode_invalid_edits_and_cross_chunk_mutations_undo_redo_savepoint() {
    let mut base = "x".repeat(BLOCK as usize - 6);
    let pivot = base.len() as u64;
    // Place 4-byte char, combining NFD, ZWJ emoji, RTL, and CRLF right across BLOCK.
    let mid = "𠮷é|e\u{301}|a\u{308}\u{301}👨‍👩‍👧‍👦👍🏽🇨🇳✈︎✈️1️⃣العربية\r\nकिताबภาษาไทย\u{00A0}\u{200B}\t ";
    base.push_str(mid);
    base.push_str(&"y".repeat(64));

    for (backend, mut doc) in [
        ("rope", Document::new(&base)),
        ("large", indexed_large(&base).0),
    ] {
        let initial_id = doc.content_id();
        let initial_version = doc.version();

        // 1. Reject UTF-8 continuation bytes inside 𠮷 (pivot..pivot+4) without mutating.
        for interior in [pivot + 1, pivot + 2, pivot + 3] {
            assert_eq!(
                doc.replace(interior..interior, "Z").unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{backend}: insert at UTF-8 continuation byte {interior} must fail"
            );
            assert_eq!(
                doc.replace(pivot..interior, "").unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{backend}: delete ending at UTF-8 continuation byte {interior} must fail"
            );
            assert_eq!(
                doc.replace(interior..pivot + 4, "").unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{backend}: delete starting at UTF-8 continuation byte {interior} must fail"
            );
        }

        // 2. Reject CRLF interior edits without accidentally deleting \r or \n.
        let crlf_pos = base.find("\r\n").unwrap() as u64;
        let crlf_mid = crlf_pos + 1;
        assert_eq!(
            doc.replace(crlf_mid..crlf_mid, "Z").unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            doc.replace(crlf_pos..crlf_mid, "").unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            doc.replace(crlf_mid..crlf_pos + 2, "").unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );

        // Confirm zero mutation after all rejected edits.
        assert_eq!(doc.version(), initial_version);
        assert_eq!(doc.content_id(), initial_id);
        assert!(!doc.is_dirty());
        assert_exact_scalars(
            &doc.read(0..doc.len()).unwrap(),
            &base,
            &format!("{backend}:after_rejected_edits"),
        );

        // 3. Cross-chunk replace spanning BLOCK boundary: replace `𠮷é|e\u{301}` with `𠀀𪚥 🥰|e\u{301}`.
        let del_end = pivot + "𠮷é|e\u{301}".len() as u64;
        let replacement = "𠀀𪚥 🥰|e\u{301}";
        let c1 = doc.replace(pivot..del_end, replacement).unwrap();
        let mut stage1 = base.clone();
        stage1.replace_range(pivot as usize..del_end as usize, replacement);
        assert_exact_scalars(
            &doc.read(0..doc.len()).unwrap(),
            &stage1,
            &format!("{backend}:stage1"),
        );
        assert!(doc.is_dirty());
        assert_eq!(c1.map.map(pivot, Affinity::Left), pivot);
        assert_eq!(
            c1.map.map(pivot, Affinity::Right),
            pivot + replacement.len() as u64
        );
        assert_eq!(
            c1.map.map(del_end, Affinity::Left),
            pivot + replacement.len() as u64
        );

        // Mark stage1 as saved savepoint.
        let saved_snap = doc.snapshot();
        doc.mark_saved(saved_snap.content_id());
        assert!(!doc.is_dirty());

        // 4. Multi-edit transaction: insert > MAX_MERGED_ADDED_BYTES + RTL/emoji + delete CRLF cleanly.
        let big_insert = format!("{}עברית 42 🇨🇳", "𠮷".repeat(1200)); // > 4096 bytes
        let stage1_crlf = stage1.find("\r\n").unwrap() as u64;
        let c2 = doc
            .transact(
                doc.version(),
                vec![
                    Edit {
                        range: pivot..pivot,
                        text: big_insert.clone(),
                    },
                    Edit {
                        range: stage1_crlf..stage1_crlf + 2,
                        text: "\n".into(),
                    },
                ],
            )
            .unwrap();
        let mut stage2 = stage1.clone();
        stage2.replace_range(stage1_crlf as usize..stage1_crlf as usize + 2, "\n");
        stage2.insert_str(pivot as usize, &big_insert);
        assert_exact_scalars(
            &doc.read(0..doc.len()).unwrap(),
            &stage2,
            &format!("{backend}:stage2"),
        );
        assert!(doc.is_dirty());
        assert_eq!(c2.map.map(pivot, Affinity::Left), pivot);
        assert_eq!(
            c2.map.map(pivot, Affinity::Right),
            pivot + big_insert.len() as u64
        );

        // Verify UTF-16 roundtrips across piece boundaries after edits.
        let probe_start = pivot as usize;
        let probe_end = (pivot as usize + big_insert.len() + 64).min(stage2.len());
        let probe_end = char_boundary_near(&stage2, probe_end as u64) as usize;
        verify_snapshot_unicode_window(
            &doc.snapshot(),
            &stage2,
            probe_start..probe_end,
            &format!("{backend}:stage2_window"),
        );

        // 5. Undo -> stage1 (clean savepoint), undo -> base (dirty), redo -> stage1 (clean), redo -> stage2 (dirty).
        let u1 = doc.undo().unwrap().unwrap();
        assert_exact_scalars(
            &doc.read(0..doc.len()).unwrap(),
            &stage1,
            &format!("{backend}:undo_to_stage1"),
        );
        assert!(!doc.is_dirty());
        assert_eq!(
            u1.map.map(pivot + big_insert.len() as u64, Affinity::Left),
            pivot
        );

        doc.undo().unwrap().unwrap();
        assert_exact_scalars(
            &doc.read(0..doc.len()).unwrap(),
            &base,
            &format!("{backend}:undo_to_base"),
        );
        assert!(doc.is_dirty());

        doc.redo().unwrap().unwrap();
        assert_exact_scalars(
            &doc.read(0..doc.len()).unwrap(),
            &stage1,
            &format!("{backend}:redo_to_stage1"),
        );
        assert!(!doc.is_dirty());

        doc.redo().unwrap().unwrap();
        assert_exact_scalars(
            &doc.read(0..doc.len()).unwrap(),
            &stage2,
            &format!("{backend}:redo_to_stage2"),
        );
        assert!(doc.is_dirty());

        // Streamed write_to matches exact UTF-8 bytes without normalization.
        let mut bytes = Vec::new();
        doc.snapshot().write_to(&mut bytes).unwrap();
        assert_exact_scalars(
            std::str::from_utf8(&bytes).unwrap(),
            &stage2,
            &format!("{backend}:stage2_write_to"),
        );
        let mut saved_bytes = Vec::new();
        saved_snap.write_to(&mut saved_bytes).unwrap();
        assert_exact_scalars(
            std::str::from_utf8(&saved_bytes).unwrap(),
            &stage1,
            &format!("{backend}:saved_snap_write_to"),
        );
    }
}

#[test]
fn line_index_handles_crlf_and_standalone_cr_across_block_boundary() {
    // Place \r at BLOCK - 1 and \n at BLOCK so CRLF splits across BLOCK.
    let mut text = "a".repeat(BLOCK as usize - 1);
    text.push_str("\r\n𠮷\r");
    // Also place standalone \r at 2*BLOCK - 1 followed by 4-byte char at 2*BLOCK.
    let pad = (2 * BLOCK as usize - 1) - text.len();
    text.push_str(&"b".repeat(pad));
    text.push_str("\r🥰\n末\r");

    for (name, doc) in [
        ("rope", Document::new(&text)),
        ("large", indexed_large(&text).0),
    ] {
        let index = doc.index(&AtomicBool::new(false)).unwrap();
        let snap = doc.snapshot();
        assert_eq!(index.line_count(), 6, "{name}: line_count");
        let expected_starts = [
            0u64,
            BLOCK + 1,
            BLOCK + 1 + "𠮷\r".len() as u64,
            2 * BLOCK,
            2 * BLOCK + "🥰\n".len() as u64,
            text.len() as u64,
        ];
        for (line, expected) in expected_starts.iter().enumerate() {
            assert_eq!(
                index.line_start(&snap, line as u64).unwrap(),
                *expected,
                "{name}: line {line}"
            );
        }
    }
}

#[test]
fn diff_with_str_aligns_multibyte_boundaries() {
    let cases = [
        ("supplementary_shared_prefix", "𠮷", "𠀀"),
        ("emoji_shared_prefix_and_suffix", "😀", "🚀"),
        ("cjk_shared_prefix", "中", "串"),
        ("latin_nfc_shared_prefix", "é", "è"),
        ("combining_mark_shared_prefix", "a\u{301}", "a\u{302}"),
        ("zwj_emoji_change", "prefix 👨‍👩‍👧‍👦 suffix", "prefix 👩‍👩‍👧‍👦 suffix"),
        (
            "across_rope_chunk",
            &format!("{}𠮷{}", "a".repeat(2048), "b".repeat(2048)),
            &format!("{}𠀀{}", "a".repeat(2048), "b".repeat(2048)),
        ),
    ];
    let cancel = AtomicBool::new(false);
    for (name, before, after) in cases {
        let doc = Document::new(before);
        let snap = doc.snapshot();
        let (start, before_end, after_end) = snap.diff_with_str(after, &cancel).unwrap().unwrap();
        assert!(
            before.is_char_boundary(start as usize),
            "{name}: start={start} is not a char boundary in before"
        );
        assert!(
            before.is_char_boundary(before_end as usize),
            "{name}: before_end={before_end} is not a char boundary in before"
        );
        assert!(
            after.is_char_boundary(start as usize),
            "{name}: start={start} is not a char boundary in after"
        );
        assert!(
            after.is_char_boundary(after_end as usize),
            "{name}: after_end={after_end} is not a char boundary in after"
        );
        // Slicing both texts with the returned ranges must succeed without error/panic
        // and reconstruct the exact diff.
        let _ = snap.read(start..before_end).unwrap();
        let reconstructed = format!(
            "{}{}{}",
            &before[..start as usize],
            &after[start as usize..after_end as usize],
            &before[before_end as usize..],
        );
        assert_exact_scalars(&reconstructed, after, name);
    }
}

#[test]
fn apply_plan_clamps_selection_to_valid_edit_boundary() {
    let text = "𠮷\r\n中";
    // Byte layout: 𠮷 = 0..4, \r = 4, \n = 5, 中 = 6..9
    for (backend, mut doc) in [
        ("rope", Document::new(text)),
        ("large", indexed_large(text).0),
    ] {
        // Selection landing inside 4-byte 𠮷 (byte 2) and inside \r\n (byte 5).
        let plan = EditPlan {
            base_version: doc.version(),
            edits: vec![],
            selection_after: Some((BytePos(2), BytePos(5))),
        };
        let (_, sel) = doc.apply_plan(plan).unwrap();
        let (a, b) = sel.unwrap();
        assert_eq!(
            a,
            BytePos(0),
            "{backend}: mid-char must clamp to char start"
        );
        assert_eq!(b, BytePos(4), "{backend}: CRLF interior must clamp to CR");
        assert!(doc.byte_to_utf16(a.0).is_ok());
        assert!(doc.byte_to_utf16(b.0).is_ok());

        // Selection landing inside 3-byte 中 (byte 7) and past EOF (byte 999).
        let plan2 = EditPlan {
            base_version: doc.version(),
            edits: vec![],
            selection_after: Some((BytePos(7), BytePos(999))),
        };
        let (_, sel2) = doc.apply_plan(plan2).unwrap();
        let (a2, b2) = sel2.unwrap();
        assert_eq!(
            a2,
            BytePos(6),
            "{backend}: mid-CJK must clamp to char start"
        );
        assert_eq!(b2, BytePos(9), "{backend}: past EOF must clamp to len");
        assert!(doc.byte_to_utf16(a2.0).is_ok());
        assert!(doc.byte_to_utf16(b2.0).is_ok());
    }
}
