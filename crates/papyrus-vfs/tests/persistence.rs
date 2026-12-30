use papyrus_core::Document;
use papyrus_vfs::{Encoding, FileSession, load};
use std::fs;

#[test]
fn exact_encoding_and_mixed_line_ending_round_trips() {
    let directory = tempfile::tempdir().unwrap();
    let text = "中文\r\nABC\n末尾\r";
    let utf16 = |little: bool| -> Vec<u8> {
        text.encode_utf16()
            .flat_map(|n| {
                if little {
                    n.to_le_bytes()
                } else {
                    n.to_be_bytes()
                }
            })
            .collect()
    };
    let (gbk, _, errors) = encoding_rs::GBK.encode(text);
    assert!(!errors);
    let samples = [
        (Encoding::Utf8, text.as_bytes().to_vec()),
        (
            Encoding::Utf8Bom,
            [vec![0xef, 0xbb, 0xbf], text.as_bytes().to_vec()].concat(),
        ),
        (
            Encoding::Utf16LeBom,
            [vec![0xff, 0xfe], utf16(true)].concat(),
        ),
        (
            Encoding::Utf16BeBom,
            [vec![0xfe, 0xff], utf16(false)].concat(),
        ),
        (Encoding::Utf16Le, utf16(true)),
        (Encoding::Utf16Be, utf16(false)),
        (Encoding::Gbk, gbk.into_owned()),
    ];
    for (i, (encoding, bytes)) in samples.into_iter().enumerate() {
        let path = directory.path().join(format!("{i}.md"));
        fs::write(&path, &bytes).unwrap();
        let mut loaded = load(&path).unwrap();
        assert_eq!(loaded.file.encoding(), encoding);
        assert!(!loaded.file.is_read_only(), "{:?}", loaded.warning);
        assert_eq!(
            loaded
                .document
                .snapshot()
                .read(0..text.len() as u64)
                .unwrap(),
            text
        );
        loaded
            .file
            .save_snapshot(&loaded.document.snapshot())
            .unwrap();
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}

#[test]
fn external_rewrite_preserved() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("document.md");
    fs::write(&path, "original").unwrap();
    let mut loaded = load(&path).unwrap();
    fs::write(&path, "external").unwrap();
    assert!(
        loaded
            .file
            .save_snapshot(&loaded.document.snapshot())
            .is_err()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "external");
}

#[test]
fn save_as_has_no_clobber_and_updates_baseline() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("document.md");
    let mut session = FileSession::new();
    let snapshot = Document::new("中文🙂").snapshot();
    fs::write(&path, "original").unwrap();
    assert!(session.save_as(&snapshot, &path).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "original");
    fs::remove_file(&path).unwrap();
    session.save_as(&snapshot, &path).unwrap();
    session
        .save_snapshot(&Document::new("new").snapshot())
        .unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "new");
}

#[test]
fn conversion_failures_preserve_original() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gbk.md");
    let bytes = encoding_rs::GBK.encode("中文测试").0.into_owned();
    fs::write(&path, &bytes).unwrap();
    let mut loaded = load(&path).unwrap();
    assert_eq!(loaded.file.encoding(), Encoding::Gbk);
    assert!(
        loaded
            .file
            .save_snapshot(&Document::new("🙂").snapshot())
            .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
    // Inserting an unencodable emoji into the loaded text must fail the same way.
    let end = loaded.document.len();
    loaded.document.replace(end..end, "🙂").unwrap();
    assert!(
        loaded
            .file
            .save_snapshot(&loaded.document.snapshot())
            .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(loaded.file.encoding(), Encoding::Gbk);
}

#[test]
fn save_as_utf8_migrates_gbk_to_new_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gbk.md");
    let text = "中文\r\n第二行\n末尾\r";
    let bytes = encoding_rs::GBK.encode(text).0.into_owned();
    fs::write(&path, &bytes).unwrap();
    let mut loaded = load(&path).unwrap();
    assert_eq!(loaded.file.encoding(), Encoding::Gbk);
    assert!(!loaded.file.is_read_only());
    let original_path = loaded.file.path().unwrap().to_path_buf();
    let original = loaded.document.snapshot();
    let end = loaded.document.len();
    loaded.document.replace(end..end, "🙂").unwrap();
    let snapshot = loaded.document.snapshot();
    assert!(loaded.file.save_snapshot(&snapshot).is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);

    // Neither the current path nor any existing file may be clobbered.
    assert!(loaded.file.save_as_utf8(&snapshot, &path).is_err());
    let other = dir.path().join("other.md");
    fs::write(&other, "occupied").unwrap();
    assert!(loaded.file.save_as_utf8(&snapshot, &other).is_err());
    assert_eq!(fs::read_to_string(&other).unwrap(), "occupied");
    assert_eq!(fs::read(&path).unwrap(), bytes);
    // Failed attempts leave encoding, path and baseline untouched.
    assert_eq!(loaded.file.encoding(), Encoding::Gbk);
    assert_eq!(loaded.file.path(), Some(original_path.as_path()));
    loaded.file.save_snapshot(&original).unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);

    // Migrating to a fresh path writes exact UTF-8 without BOM, mixed newlines kept.
    let utf8_path = dir.path().join("utf8.md");
    loaded.file.save_as_utf8(&snapshot, &utf8_path).unwrap();
    let migrated = format!("{text}🙂");
    assert_eq!(fs::read(&utf8_path).unwrap(), migrated.as_bytes().to_vec());
    assert_eq!(loaded.file.encoding(), Encoding::Utf8);
    assert_eq!(
        loaded.file.path(),
        Some(fs::canonicalize(&utf8_path).unwrap().as_path())
    );
    // The original file keeps its GBK bytes.
    assert_eq!(fs::read(&path).unwrap(), bytes);
    // Later normal saves follow the session to the new UTF-8 file.
    let end = loaded.document.len();
    loaded.document.replace(end..end, "🚀").unwrap();
    loaded
        .file
        .save_snapshot(&loaded.document.snapshot())
        .unwrap();
    assert_eq!(
        fs::read(&utf8_path).unwrap(),
        format!("{migrated}🚀").as_bytes().to_vec()
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn save_as_utf8_rejects_current_path_even_when_missing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gbk.md");
    let bytes = encoding_rs::GBK.encode("中文测试").0.into_owned();
    fs::write(&path, &bytes).unwrap();
    let mut loaded = load(&path).unwrap();
    let original_path = loaded.file.path().unwrap().to_path_buf();
    fs::remove_file(&path).unwrap();
    // Even with the original gone, the current pathname is not a valid target.
    assert!(
        loaded
            .file
            .save_as_utf8(&loaded.document.snapshot(), &original_path)
            .is_err()
    );
    assert!(!path.exists());
    assert_eq!(loaded.file.encoding(), Encoding::Gbk);
    assert_eq!(loaded.file.path(), Some(original_path.as_path()));
}

#[test]
fn save_as_utf8_refuses_lossy_readonly_document() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("invalid.md");
    let bytes = [0xef, 0xbb, 0xbf, 0xff];
    fs::write(&path, bytes).unwrap();
    let mut loaded = load(&path).unwrap();
    assert!(loaded.file.is_read_only());
    let target = dir.path().join("converted.md");
    assert!(
        loaded
            .file
            .save_as_utf8(&loaded.document.snapshot(), &target)
            .is_err()
    );
    assert!(!target.exists());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(loaded.file.encoding(), Encoding::Utf8Bom);
}

#[test]
fn damaged_bom_is_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("invalid.md");
    let bytes = [0xef, 0xbb, 0xbf, 0xff];
    fs::write(&path, bytes).unwrap();
    let mut loaded = load(&path).unwrap();
    assert!(loaded.file.is_read_only());
    assert!(
        loaded
            .file
            .save_snapshot(&loaded.document.snapshot())
            .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn hardlinked_destination_is_not_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.md");
    let link = dir.path().join("link.md");
    fs::write(&path, "original").unwrap();
    fs::hard_link(&path, &link).unwrap();
    let mut loaded = load(&path).unwrap();
    assert!(loaded.file.is_read_only());
    assert!(
        loaded
            .file
            .save_snapshot(&Document::new("changed").snapshot())
            .is_err()
    );
    assert_eq!(fs::read_to_string(&link).unwrap(), "original");
}

#[test]
fn frozen_savepoint_does_not_mark_later_edits_saved() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("snapshot.md");
    let mut session = FileSession::new();
    let mut document = Document::new("initial");
    document.replace(7..7, " one").unwrap();
    let snapshot = document.snapshot();
    document.replace(11..11, " two").unwrap();
    session.save_as(&snapshot, &path).unwrap();
    document.mark_saved(snapshot.content_id());
    assert!(document.is_dirty());
    assert_eq!(fs::read_to_string(&path).unwrap(), "initial one");
    session.save_snapshot(&document.snapshot()).unwrap();
    document.mark_saved(document.content_id());
    assert!(!document.is_dirty());
    assert_eq!(fs::read_to_string(&path).unwrap(), "initial one two");
}

#[test]
fn damaged_original_can_be_copied_without_reencoding() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("invalid.md");
    let copy = dir.path().join("copy.md");
    let bytes = [0xef, 0xbb, 0xbf, 0xff];
    fs::write(&path, bytes).unwrap();
    let mut loaded = load(&path).unwrap();
    assert!(loaded.file.is_read_only());
    loaded.file.save_original_copy(&copy).unwrap();
    assert_eq!(fs::read(&copy).unwrap(), bytes);
    assert!(loaded.file.save_original_copy(&copy).is_err());
}

#[test]
fn large_file_save_preserves_old_generation_for_further_edits_and_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large.md");
    let line = "Markdown 中文🙂\r\n".repeat(32768);
    let mut output = fs::File::create(&path).unwrap();
    let mut n = 0;
    while n < papyrus_vfs::LARGE_THRESHOLD {
        use std::io::Write;
        output.write_all(line.as_bytes()).unwrap();
        n += line.len() as u64;
    }
    drop(output);
    let mut loaded = load(&path).unwrap();
    assert!(loaded.document.is_large());
    let index = loaded
        .document
        .index(&std::sync::atomic::AtomicBool::new(false))
        .unwrap();
    loaded.document.accept_index(&index).unwrap();
    let original = loaded.document.snapshot();
    loaded.document.replace(0..8, "Papyrus").unwrap();
    let first = loaded.document.snapshot();
    loaded.file.save_snapshot(&first).unwrap();
    assert_eq!(original.read(0..8).unwrap(), "Markdown");
    assert_eq!(loaded.document.read(0..7).unwrap(), "Papyrus");
    loaded.document.replace(0..7, "Another").unwrap();
    loaded
        .file
        .save_snapshot(&loaded.document.snapshot())
        .unwrap();
    assert_eq!(first.read(0..7).unwrap(), "Papyrus");
    assert_eq!(&fs::read(&path).unwrap()[..7], b"Another");
    loaded.document.undo().unwrap();
    assert_eq!(loaded.document.read(0..7).unwrap(), "Papyrus");

    let replacement = dir.path().join("replacement.md");
    fs::write(&replacement, "external").unwrap();
    papyrus_platform::atomic_write(
        &path,
        true,
        |destination| {
            use std::io::Write;
            destination.write_all(b"external")
        },
        || Ok(()),
    )
    .unwrap();
    assert!(
        loaded
            .file
            .save_snapshot(&loaded.document.snapshot())
            .is_err()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "external");
    assert_eq!(original.read(0..8).unwrap(), "Markdown");
}

#[test]
fn save_as_overwrite_atomically_replaces_existing_destination() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("source.md");
    let dst = dir.path().join("existing.md");
    fs::write(&src, "source content").unwrap();
    fs::write(&dst, "old destination content").unwrap();

    let mut loaded = load(&src).unwrap();
    loaded.document.replace(0..6, "updated").unwrap();
    let snap = loaded.document.snapshot();

    // Strict save_as still refuses to clobber an existing different path.
    assert_eq!(
        loaded.file.save_as(&snap, &dst).unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read_to_string(&dst).unwrap(), "old destination content");

    // User-confirmed save_as_overwrite atomically replaces destination and updates baseline.
    loaded.file.save_as_overwrite(&snap, &dst).unwrap();
    assert_eq!(fs::read_to_string(&dst).unwrap(), "updated content");
    assert_eq!(
        loaded.file.path(),
        Some(fs::canonicalize(&dst).unwrap().as_path())
    );
    assert!(!loaded.file.disk_changed().unwrap());
}

#[cfg(windows)]
#[test]
fn extra_data_stream_protects_original() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("with-stream.md");
    fs::write(&path, "original").unwrap();
    let stream = format!("{}:metadata", path.display());
    fs::write(&stream, "additional data").unwrap();
    let mut loaded = load(&path).unwrap();
    assert!(
        loaded
            .file
            .save_snapshot(&Document::new("changed").snapshot())
            .is_err()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "original");
    assert_eq!(fs::read_to_string(&stream).unwrap(), "additional data");
}

#[test]
fn storage_mode_switches_at_disk_threshold() {
    use std::io::Write;

    let dir = tempfile::tempdir().unwrap();
    let block = vec![b'a'; 1024 * 1024];
    for (name, size, is_large) in [
        ("below.md", papyrus_vfs::LARGE_THRESHOLD - 1, false),
        ("at.md", papyrus_vfs::LARGE_THRESHOLD, true),
    ] {
        let path = dir.path().join(name);
        let mut file = fs::File::create(&path).unwrap();
        let mut remaining = size;
        while remaining > 0 {
            let n = remaining.min(block.len() as u64) as usize;
            file.write_all(&block[..n]).unwrap();
            remaining -= n as u64;
        }
        file.sync_all().unwrap();
        drop(file);
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.document.is_large(), is_large);
        assert_eq!(loaded.document.len(), size);
        assert_eq!(loaded.document.prefix(64).unwrap(), "a".repeat(64));
        assert_eq!(loaded.document.is_writable(), !is_large);
    }
}

#[test]
fn background_save_keeps_path_and_rechecks_external_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("原件.md");
    fs::write(&path, "原文\r\n").unwrap();
    let mut loaded = load(&path).unwrap();
    loaded.document.replace(0..0, "修改").unwrap();
    let mut worker = loaded.file.take_for_save();
    assert_eq!(worker.path(), loaded.file.path());
    let snap = loaded.document.snapshot();
    loaded.document.replace(0..0, "继续输入").unwrap();
    worker.save_snapshot(&snap).unwrap();
    loaded.document.mark_saved(snap.content_id());
    assert!(loaded.document.is_dirty());
    assert_eq!(fs::read_to_string(&path).unwrap(), "修改原文\r\n");
    loaded.file = worker;
    let mut worker = loaded.file.take_for_save();
    fs::write(&path, "外部修改").unwrap();
    assert!(worker.save_snapshot(&loaded.document.snapshot()).is_err());
    assert!(loaded.document.is_dirty());
    assert_eq!(fs::read_to_string(&path).unwrap(), "外部修改");
}

#[test]
fn load_large_slice_recovers_disk_backed_draft_without_modifying_original() {
    let dir = tempfile::tempdir().unwrap();
    let draft_path = dir.path().join("big.recovery");
    let header = b"{\"draft_id\":\"big\"}\n";
    let body = "第一行中文\r\n第二行测试\r\n";
    let mut raw = Vec::with_capacity(header.len() + body.len());
    raw.extend_from_slice(header);
    raw.extend_from_slice(body.as_bytes());
    fs::write(&draft_path, &raw).unwrap();

    let mut doc = papyrus_vfs::load_large_slice(&draft_path, header.len() as u64).unwrap();
    assert!(doc.is_large());
    assert_eq!(doc.len(), body.len() as u64);
    assert_eq!(doc.read(0..doc.len()).unwrap(), body);
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let idx = doc.snapshot().index(&cancel).unwrap();
    doc.accept_index(&idx).unwrap();
    doc.replace(0..0, "恢复后继续编辑").unwrap();
    assert!(doc.is_dirty());
    assert!(
        doc.read(0..doc.len())
            .unwrap()
            .starts_with("恢复后继续编辑第一行中文")
    );
    // Original draft file bytes stay untouched until explicitly re-saved.
    assert_eq!(fs::read(&draft_path).unwrap(), raw);
}

#[test]
fn large_recovered_draft_survives_rebackup_save_unlink_and_undo_redo() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let original_path = dir.path().join("original.md");
    fs::write(&original_path, "磁盘原件不可被覆盖").unwrap();

    // Create a 32 MiB+ recovery file with a JSON header like DraftStore writes.
    let draft_path = dir.path().join("large-draft.recovery");
    let header = b"{\"draft_id\":\"large-draft\"}\n";
    let unit = "大文件恢复测试段落0123456789\r\n".repeat(2048);
    let mut written = 0u64;
    {
        let mut f = fs::File::create(&draft_path).unwrap();
        f.write_all(header).unwrap();
        while written < papyrus_vfs::LARGE_THRESHOLD {
            f.write_all(unit.as_bytes()).unwrap();
            written += unit.len() as u64;
        }
        f.sync_all().unwrap();
    }

    // 1. Recover as disk-backed Piece Table without reading entire payload into RAM.
    let mut doc = papyrus_vfs::load_large_slice(&draft_path, header.len() as u64).unwrap();
    assert!(doc.is_large());
    assert_eq!(doc.len(), written);
    let idx = doc
        .snapshot()
        .index(&std::sync::atomic::AtomicBool::new(false))
        .unwrap();
    doc.accept_index(&idx).unwrap();

    // 2. Edit recovered large file.
    doc.replace(0..0, "第一处编辑\r\n").unwrap();
    assert!(doc.is_dirty());

    // 3. Re-backup atomically over the same draft path (simulating background draft refresh).
    let snap1 = doc.snapshot();
    papyrus_platform::atomic_write(
        &draft_path,
        true,
        |f| {
            f.write_all(header)?;
            snap1.write_to(f)
        },
        || Ok(()),
    )
    .unwrap();

    // 4. Save recovered copy to a brand-new file (protecting disk original).
    let saved_copy = dir.path().join("recovered-copy.md");
    let mut session = FileSession::new();
    session.save_as(&doc.snapshot(), &saved_copy).unwrap();
    doc.mark_saved(doc.content_id());
    assert!(!doc.is_dirty());
    assert_eq!(
        fs::read_to_string(&original_path).unwrap(),
        "磁盘原件不可被覆盖"
    );

    // 5. Unlink the recovery draft while the Piece Table handle is still open.
    fs::remove_file(&draft_path).unwrap();

    // 6. Continue editing, saving again, and undoing/redoing after draft removal!
    doc.replace(0..0, "第二处编辑\r\n").unwrap();
    assert!(
        doc.prefix(64)
            .unwrap()
            .starts_with("第二处编辑\r\n第一处编辑")
    );
    session.save_snapshot(&doc.snapshot()).unwrap();
    doc.undo().unwrap();
    assert!(
        doc.prefix(64)
            .unwrap()
            .starts_with("第一处编辑\r\n大文件恢复")
    );
    doc.redo().unwrap();
    assert!(
        doc.prefix(64)
            .unwrap()
            .starts_with("第二处编辑\r\n第一处编辑")
    );
    assert_eq!(
        fs::read_to_string(&original_path).unwrap(),
        "磁盘原件不可被覆盖"
    );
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
            "{context}: exact scalar mismatch at index {diff_idx}: actual={actual_cp} vs expected={expected_cp} (actual={} chars/{} bytes, expected={} chars/{} bytes)",
            actual_chars.len(),
            actual.len(),
            expected_chars.len(),
            expected.len(),
        );
    }
}

#[test]
fn unicode_groups_bom_and_crlf_lf_roundtrip_all_unicode_encodings() {
    let dir = tempfile::tempdir().unwrap();
    let payload_crlf = concat!(
        "ASCII padding for BOM-less UTF-16 heuristic detection: 0123456789abcdef0123456789abcdef\r\n",
        "姓名 𠮷野 🥰 | 𠀀𪚥\r\n",
        "é|e\u{301}|a\u{308}\u{301}\r\n",
        "👨‍👩‍👧‍👦 👍🏽 🇨🇳 ✈︎ ✈️ 1️⃣\r\n",
        "中文 Ελληνικά Кириллица العربية 123 (ABC) עברית 42 किताब ภาษาไทย\r\n",
        "nbsp:\u{00A0}zwsp:\u{200B}tab:\ttrailing   \r\n",
    );
    let payload_lf = payload_crlf.replace("\r\n", "\n");

    let utf16_bytes = |text: &str, little: bool| -> Vec<u8> {
        text.encode_utf16()
            .flat_map(|unit| {
                if little {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                }
            })
            .collect()
    };

    for (nl_name, payload, expected_nl) in [
        ("crlf", payload_crlf, "\r\n"),
        ("lf", payload_lf.as_str(), "\n"),
    ] {
        let cases = [
            ("utf8", Encoding::Utf8, payload.as_bytes().to_vec()),
            (
                "utf8_bom",
                Encoding::Utf8Bom,
                [vec![0xef, 0xbb, 0xbf], payload.as_bytes().to_vec()].concat(),
            ),
            (
                "utf16le_bom",
                Encoding::Utf16LeBom,
                [vec![0xff, 0xfe], utf16_bytes(payload, true)].concat(),
            ),
            (
                "utf16be_bom",
                Encoding::Utf16BeBom,
                [vec![0xfe, 0xff], utf16_bytes(payload, false)].concat(),
            ),
            ("utf16le", Encoding::Utf16Le, utf16_bytes(payload, true)),
            ("utf16be", Encoding::Utf16Be, utf16_bytes(payload, false)),
        ];

        for (enc_name, encoding, original_bytes) in cases {
            let tag = format!("{nl_name}/{enc_name}");
            let path = dir.path().join(format!("{nl_name}_{enc_name}.md"));
            fs::write(&path, &original_bytes).unwrap();

            let mut loaded = load(&path).unwrap();
            assert_eq!(loaded.file.encoding(), encoding, "{tag}: encoding");
            assert!(
                !loaded.file.is_read_only(),
                "{tag}: should be writable, warning={:?}",
                loaded.warning
            );
            assert_eq!(
                loaded.file.preferred_newline(),
                expected_nl,
                "{tag}: newline"
            );
            let read_back = loaded.document.read(0..loaded.document.len()).unwrap();
            assert_exact_scalars(&read_back, payload, &format!("{tag}:initial_load"));

            // Edit: insert exact NFC/NFD + supplementary + emoji + RTL, save, reopen.
            let insert = "𠮷|e\u{301}|👨‍👩‍👧‍👦|العربية";
            let end = loaded.document.len();
            loaded.document.replace(end..end, insert).unwrap();
            assert!(loaded.document.is_dirty());
            let snap = loaded.document.snapshot();
            loaded.file.save_snapshot(&snap).unwrap();
            loaded.document.mark_saved(snap.content_id());
            assert!(!loaded.document.is_dirty());

            let expected_after = format!("{payload}{insert}");
            let reopened = load(&path).unwrap();
            assert_eq!(
                reopened.file.encoding(),
                encoding,
                "{tag}: reopened encoding"
            );
            assert_eq!(
                reopened.file.preferred_newline(),
                expected_nl,
                "{tag}: reopened newline"
            );
            assert_exact_scalars(
                &reopened.document.read(0..reopened.document.len()).unwrap(),
                &expected_after,
                &format!("{tag}:reopened_after_edit"),
            );

            // Undo back to original, save, verify exact original disk bytes (including BOM!).
            loaded.document.undo().unwrap();
            assert!(loaded.document.is_dirty());
            let restored = loaded.document.snapshot();
            loaded.file.save_snapshot(&restored).unwrap();
            loaded.document.mark_saved(restored.content_id());
            assert!(!loaded.document.is_dirty());
            assert_eq!(
                fs::read(&path).unwrap(),
                original_bytes,
                "{tag}: exact disk bytes after undo+save"
            );
        }
    }
}

#[test]
fn gbk_refuses_all_unrepresentable_unicode_and_preserves_state_and_disk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy_gbk.md");
    let original_text = "中文文档标题\r\n第二行内容 ABC 123\r\n";
    let (gbk_cow, _, errors) = encoding_rs::GBK.encode(original_text);
    assert!(!errors);
    let original_bytes = gbk_cow.into_owned();
    fs::write(&path, &original_bytes).unwrap();

    let other_existing = dir.path().join("existing_other.md");
    fs::write(&other_existing, b"keep-me-intact").unwrap();
    let fresh_target = dir.path().join("fresh_target.md");

    let mut loaded = load(&path).unwrap();
    assert_eq!(loaded.file.encoding(), Encoding::Gbk);
    assert!(!loaded.file.is_read_only());
    assert_eq!(loaded.file.preferred_newline(), "\r\n");
    assert!(!loaded.document.is_dirty());
    let expected_path = loaded.file.path().unwrap().to_path_buf();

    let unrepresentable = [
        ("supplementary_kanji", "𠮷"),
        ("supplementary_emoji", "🥰"),
        ("cjk_ext_b", "𠀀𪚥"),
        ("combining_nfd", "e\u{301}"),
        ("combining_multi", "a\u{308}\u{301}"),
        ("zwj_family", "👨‍👩‍👧‍👦"),
        ("skin_tone", "👍🏽"),
        ("flag_ri", "🇨🇳"),
        ("vs15_plane", "✈︎"),
        ("vs16_plane", "✈️"),
        ("keycap", "1️⃣"),
        ("arabic", "العربية"),
        ("hebrew", "עברית"),
        ("indic", "किताब"),
        ("thai", "ภาษาไทย"),
        ("nbsp", "\u{00A0}"),
        ("zwsp", "\u{200B}"),
    ];

    for (label, sample) in unrepresentable {
        let end = loaded.document.len();
        loaded.document.replace(end..end, sample).unwrap();
        assert!(loaded.document.is_dirty(), "{label}: must be dirty");
        let snap = loaded.document.snapshot();

        // 1. save_snapshot must refuse lossy write-back.
        let err = loaded.file.save_snapshot(&snap).unwrap_err();
        assert_eq!(
            err.kind(),
            std::io::ErrorKind::InvalidData,
            "{label}: save_snapshot must fail with InvalidData"
        );
        // 2. save_as to fresh path must refuse without creating target.
        let err2 = loaded.file.save_as(&snap, &fresh_target).unwrap_err();
        assert_eq!(
            err2.kind(),
            std::io::ErrorKind::InvalidData,
            "{label}: save_as must fail with InvalidData"
        );
        assert!(
            !fresh_target.exists(),
            "{label}: failed save_as must not create target"
        );
        // 3. save_as_overwrite must refuse without touching existing target.
        let err3 = loaded
            .file
            .save_as_overwrite(&snap, &other_existing)
            .unwrap_err();
        assert_eq!(
            err3.kind(),
            std::io::ErrorKind::InvalidData,
            "{label}: save_as_overwrite must fail with InvalidData"
        );
        assert_eq!(
            fs::read(&other_existing).unwrap(),
            b"keep-me-intact",
            "{label}: failed save_as_overwrite must not touch existing target"
        );

        // Original disk bytes, session path, encoding, readonly, and dirty state untouched.
        assert_eq!(
            fs::read(&path).unwrap(),
            original_bytes,
            "{label}: original disk bytes must stay untouched"
        );
        assert_eq!(
            loaded.file.path(),
            Some(expected_path.as_path()),
            "{label}: session path must stay untouched"
        );
        assert_eq!(
            loaded.file.encoding(),
            Encoding::Gbk,
            "{label}: session encoding must stay GBK"
        );
        assert!(!loaded.file.is_read_only());
        assert!(
            loaded.document.is_dirty(),
            "{label}: document must remain dirty"
        );

        // Undo returns to clean original state.
        loaded.document.undo().unwrap();
        assert!(
            !loaded.document.is_dirty(),
            "{label}: undo must return to clean savepoint"
        );
    }

    // Original GBK document still saves cleanly after all refused attempts.
    loaded
        .file
        .save_snapshot(&loaded.document.snapshot())
        .unwrap();
    assert_eq!(fs::read(&path).unwrap(), original_bytes);
}

#[test]
fn unsupported_legacy_and_broken_encodings_open_readonly_and_protect_disk() {
    let dir = tempfile::tempdir().unwrap();
    let cases: [(&str, Vec<u8>); 4] = [
        // Windows-1252 "café résumé" (invalid UTF-8, invalid GBK)
        ("windows_1252", b"caf\xe9 r\xe9sum\xe9\r\n".to_vec()),
        // Shift_JIS "日本語テスト" (invalid UTF-8, fails GBK roundtrip/heuristic)
        (
            "shift_jis",
            vec![
                0x93, 0xFA, 0x96, 0x7B, 0x8C, 0xEA, 0x83, 0x65, 0x83, 0x58, 0x83, 0x67,
            ],
        ),
        // GB18030 4-byte sequence for 𠮷 (U+20BB7 -> 0x95 0x32 0x82 0x36) + CJK
        (
            "gb18030_4byte",
            [
                encoding_rs::GBK.encode("中文测试").0.as_ref(),
                &[0x95, 0x32, 0x82, 0x36],
            ]
            .concat(),
        ),
        // UTF-16LE BOM with an unpaired high surrogate 0xD800
        ("utf16le_unpaired_surrogate", vec![0xff, 0xfe, 0x00, 0xd8]),
    ];

    for (name, bytes) in cases {
        let path = dir.path().join(format!("{name}.md"));
        let target = dir.path().join(format!("{name}_out.md"));
        fs::write(&path, &bytes).unwrap();
        let mut loaded = load(&path).unwrap();
        assert!(
            loaded.file.is_read_only(),
            "{name}: must open read-only to prevent lossy rewrite"
        );
        assert!(
            loaded
                .file
                .save_snapshot(&loaded.document.snapshot())
                .is_err(),
            "{name}: save_snapshot must be refused"
        );
        assert!(
            loaded
                .file
                .save_as(&loaded.document.snapshot(), &target)
                .is_err(),
            "{name}: save_as must be refused"
        );
        assert!(
            loaded
                .file
                .save_as_utf8(&loaded.document.snapshot(), &target)
                .is_err(),
            "{name}: save_as_utf8 must be refused"
        );
        assert!(!target.exists(), "{name}: no output file may be created");
        assert_eq!(
            fs::read(&path).unwrap(),
            bytes,
            "{name}: disk original must stay byte-identical"
        );
    }
}

#[test]
fn large_utf8_bom_file_preserves_bom_and_unicode_across_preview_and_cache_blocks() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large_bom_unicode.md");

    // Place 4-byte 𠮷 right across the 64 KiB PREVIEW_LIMIT (accounting for 3-byte BOM)
    // and complex Unicode across the 256 KiB DISK_CACHE_BLOCK boundary.
    let bom = [0xefu8, 0xbb, 0xbf];
    let prefix_to_preview = "a".repeat(64 * 1024 - 5); // 3 (BOM) + (64K - 5) = 64K - 2 -> 𠮷 splits 64K!
    let marker = "𠮷野 🥰|é|e\u{301}|👨‍👩‍👧‍👦|العربية\r\n";
    let filler_unit = "中文测试 𠮷 🥰 é e\u{301} 🇨🇳\r\n".repeat(4096);

    {
        let mut f = fs::File::create(&path).unwrap();
        f.write_all(&bom).unwrap();
        f.write_all(prefix_to_preview.as_bytes()).unwrap();
        f.write_all(marker.as_bytes()).unwrap();
        let mut written = (bom.len() + prefix_to_preview.len() + marker.len()) as u64;
        while written < papyrus_vfs::LARGE_THRESHOLD {
            f.write_all(filler_unit.as_bytes()).unwrap();
            written += filler_unit.len() as u64;
        }
        f.sync_all().unwrap();
    }

    let mut loaded = load(&path).unwrap();
    assert!(loaded.document.is_large());
    assert_eq!(loaded.file.encoding(), Encoding::Utf8Bom);
    assert_eq!(loaded.file.preferred_newline(), "\r\n");
    assert!(!loaded.file.is_read_only());

    let idx = loaded
        .document
        .index(&std::sync::atomic::AtomicBool::new(false))
        .unwrap();
    loaded.document.accept_index(&idx).unwrap();

    let marker_start = prefix_to_preview.len() as u64;
    let marker_end = marker_start + marker.len() as u64;
    assert_exact_scalars(
        &loaded.document.read(marker_start..marker_end).unwrap(),
        marker,
        "large_bom_marker_before_edit",
    );

    // Edit across the 64 KiB boundary, save, and verify BOM + exact bytes on disk.
    let edit_text = "𠀀𪚥|a\u{308}\u{301}|1️⃣";
    loaded
        .document
        .replace(marker_start..marker_start + "𠮷".len() as u64, edit_text)
        .unwrap();
    loaded
        .file
        .save_snapshot(&loaded.document.snapshot())
        .unwrap();

    let saved_head = {
        use std::io::Read;
        let mut f = fs::File::open(&path).unwrap();
        let mut buf =
            vec![0u8; bom.len() + prefix_to_preview.len() + edit_text.len() + marker.len()];
        f.read_exact(&mut buf).unwrap();
        buf
    };
    assert_eq!(
        &saved_head[..3],
        &bom,
        "UTF-8 BOM must be preserved on large save"
    );
    let expected_slice = format!("{edit_text}{}", &marker["𠮷".len()..]);
    let actual_slice = std::str::from_utf8(
        &saved_head
            [3 + prefix_to_preview.len()..3 + prefix_to_preview.len() + expected_slice.len()],
    )
    .unwrap();
    assert_exact_scalars(actual_slice, &expected_slice, "large_bom_saved_slice");
}

#[test]
fn codex_repro_cases_gbk_traditional_simplified_and_shift_jis_halfwidth_katakana() {
    let dir = tempfile::tempdir().unwrap();

    // 1–3: GBK Simplified and GBK Traditional (no BOM) MUST open as writable GBK and round-trip losslessly.
    for (name, text) in [
        ("gbk_simplified", "中文测试"),
        ("gbk_traditional_1", "繁體測試"),
        ("gbk_traditional_2", "測試檔案"),
    ] {
        let (encoded, _, had_errors) = encoding_rs::GBK.encode(text);
        assert!(!had_errors, "{name}: GBK encode failed");
        let original_bytes = encoded.into_owned();
        let path = dir.path().join(format!("{name}.md"));
        fs::write(&path, &original_bytes).unwrap();

        let mut loaded = load(&path).unwrap();
        assert_eq!(
            loaded.file.encoding(),
            Encoding::Gbk,
            "{name}: expected Encoding::Gbk, warning={:?}, detected={}",
            loaded.warning,
            loaded.file.detected_encoding_name()
        );
        assert!(
            !loaded.file.is_read_only(),
            "{name}: expected writable GBK, warning={:?}",
            loaded.warning
        );
        assert_eq!(
            loaded.file.detection_confidence(),
            papyrus_vfs::DetectionConfidence::High
        );
        assert_eq!(
            loaded.document.read(0..loaded.document.len()).unwrap(),
            text,
            "{name}: decoded text mismatch"
        );

        // Save back unchanged -> exact original GBK bytes.
        loaded
            .file
            .save_snapshot(&loaded.document.snapshot())
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), original_bytes);

        // Append GBK-encodable Traditional + Simplified text, save, reopen, undo back to original bytes.
        let end = loaded.document.len();
        loaded.document.replace(end..end, "檔案更新").unwrap();
        loaded
            .file
            .save_snapshot(&loaded.document.snapshot())
            .unwrap();
        let reopened = load(&path).unwrap();
        assert_eq!(reopened.file.encoding(), Encoding::Gbk);
        assert!(!reopened.file.is_read_only());
        assert_eq!(
            reopened.document.read(0..reopened.document.len()).unwrap(),
            format!("{text}檔案更新")
        );

        loaded.document.undo().unwrap();
        loaded
            .file
            .save_snapshot(&loaded.document.snapshot())
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), original_bytes);
    }

    // 4: Shift_JIS halfwidth katakana "ﾆﾎﾝｺﾞﾃｽﾄ" (no BOM) MUST NOT be misclassified as writable GBK!
    let sjis_text = "ﾆﾎﾝｺﾞﾃｽﾄ";
    let (sjis_encoded, _, sjis_err) = encoding_rs::SHIFT_JIS.encode(sjis_text);
    assert!(!sjis_err);
    let sjis_bytes = sjis_encoded.into_owned();
    assert_eq!(
        sjis_bytes,
        vec![0xC6, 0xCE, 0xDD, 0xBA, 0xDE, 0xC3, 0xBD, 0xC4]
    );
    let sjis_path = dir.path().join("sjis_hwk.md");
    fs::write(&sjis_path, &sjis_bytes).unwrap();

    let mut loaded = load(&sjis_path).unwrap();
    assert_ne!(
        loaded.file.encoding(),
        Encoding::Gbk,
        "Shift_JIS halfwidth katakana must NEVER be misdetected as writable GBK"
    );
    assert!(
        loaded.file.is_read_only(),
        "Shift_JIS halfwidth katakana must open read-only"
    );
    assert_eq!(
        loaded.file.detected_legacy(),
        Some(papyrus_vfs::LegacyCandidate::ShiftJis)
    );
    assert_eq!(loaded.file.detected_encoding_name(), "Shift_JIS");
    assert_eq!(
        loaded.document.read(0..loaded.document.len()).unwrap(),
        sjis_text
    );
    assert!(
        loaded
            .file
            .save_snapshot(&loaded.document.snapshot())
            .is_err()
    );
    assert_eq!(fs::read(&sjis_path).unwrap(), sjis_bytes);
}

#[test]
fn principled_legacy_detection_matrix_gbk_big5_shift_jis_euc_win1252_and_ambiguous() {
    let dir = tempfile::tempdir().unwrap();

    // Longer & shorter GBK Traditional and Simplified prose -> writable GBK.
    let gbk_cases = [
        ("gbk_trad_short_1", "繁體中文"),
        ("gbk_trad_short_2", "檔案系統"),
        ("gbk_trad_short_3", "電腦網路"),
        ("gbk_trad_short_4", "軟體開發"),
        (
            "gbk_trad_prose",
            "臺灣繁體中文測試文件\r\n這是一份包含標點符號、英語 Markdown 與常見繁體字詞的檔案。\r\n",
        ),
        (
            "gbk_simp_prose",
            "# 项目说明\n\n这是一篇简体中文 Markdown 文档，包含标点符号、英文 API 与数字 2026。\n",
        ),
    ];
    for (name, text) in gbk_cases {
        let (bytes, _, err) = encoding_rs::GBK.encode(text);
        assert!(!err, "{name}");
        let path = dir.path().join(format!("{name}.md"));
        fs::write(&path, bytes.as_ref()).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(
            loaded.file.encoding(),
            Encoding::Gbk,
            "{name}: detected={} warning={:?}",
            loaded.file.detected_encoding_name(),
            loaded.warning
        );
        assert!(!loaded.file.is_read_only(), "{name}");
        assert_eq!(
            loaded.document.read(0..loaded.document.len()).unwrap(),
            text,
            "{name}"
        );
    }

    // Big5 Traditional MUST open read-only (never misclassified as writable GBK).
    let big5_cases = [
        ("big5_1", "繁體測試", false),
        ("big5_2", "測試檔案", true),
        (
            "big5_prose",
            "臺灣繁體中文測試文件\r\n這是一份 Big5 編碼的檔案，不應被誤判為可寫 GBK。\r\n",
            true,
        ),
    ];
    for (name, text, require_high) in big5_cases {
        let (bytes, _, err) = encoding_rs::BIG5.encode(text);
        assert!(!err, "{name}");
        let path = dir.path().join(format!("{name}.md"));
        fs::write(&path, bytes.as_ref()).unwrap();
        let mut loaded = load(&path).unwrap();
        assert!(
            loaded.file.is_read_only(),
            "{name}: Big5 must open read-only, got encoding={:?}",
            loaded.file.encoding()
        );
        assert_ne!(loaded.file.encoding(), Encoding::Gbk, "{name}");
        assert_eq!(
            loaded.file.detected_legacy(),
            Some(papyrus_vfs::LegacyCandidate::Big5),
            "{name}: expected Big5"
        );
        if require_high {
            assert_eq!(
                loaded.file.detection_confidence(),
                papyrus_vfs::DetectionConfidence::High,
                "{name}"
            );
        }
        assert_eq!(
            loaded.document.read(0..loaded.document.len()).unwrap(),
            text,
            "{name}: read-only preview should decode cleanly"
        );
        assert!(
            loaded
                .file
                .save_snapshot(&loaded.document.snapshot())
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), bytes.as_ref());
    }

    // Short Big5 "中文測試" (0xA4A4 0xA4E5 0xB4FA 0xB8D5) is simultaneously valid
    // Big5 ("中文測試") and valid EUC-JP Hiragana+Kanji ("いめ堪言"): must open
    // read-only as Ambiguous and NEVER be misclassified as writable GBK.
    {
        let (bytes, _, err) = encoding_rs::BIG5.encode("中文測試");
        assert!(!err);
        let path = dir.path().join("big5_short_ambiguous.md");
        fs::write(&path, bytes.as_ref()).unwrap();
        let mut loaded = load(&path).unwrap();
        assert!(loaded.file.is_read_only());
        assert_ne!(loaded.file.encoding(), Encoding::Gbk);
        assert_eq!(
            loaded.file.detection_confidence(),
            papyrus_vfs::DetectionConfidence::Ambiguous
        );
        let outcome = papyrus_vfs::detect_and_decode(bytes.as_ref());
        assert!(
            outcome
                .candidates
                .iter()
                .any(|c| c.candidate == papyrus_vfs::LegacyCandidate::Big5)
        );
        assert!(
            loaded
                .file
                .save_snapshot(&loaded.document.snapshot())
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), bytes.as_ref());
    }

    // Shift_JIS (Hiragana/Katakana/Kanji/Halfwidth), EUC-JP, EUC-KR, Windows-1252, GB18030 4-byte -> read-only!
    let readonly_legacy: [(
        &str,
        &'static encoding_rs::Encoding,
        &str,
        Option<papyrus_vfs::LegacyCandidate>,
    ); 6] = [
        (
            "sjis_mixed",
            encoding_rs::SHIFT_JIS,
            "こんにちは世界\n日本語テスト\nマークダウン文書",
            Some(papyrus_vfs::LegacyCandidate::ShiftJis),
        ),
        (
            "sjis_hwk_voiced",
            encoding_rs::SHIFT_JIS,
            "ｶﾀｶﾅ ﾃﾞｰﾀ ﾊﾟｿｺﾝ",
            Some(papyrus_vfs::LegacyCandidate::ShiftJis),
        ),
        (
            "euc_jp",
            encoding_rs::EUC_JP,
            "こんにちは世界\n日本語テスト",
            Some(papyrus_vfs::LegacyCandidate::EucJp),
        ),
        (
            "euc_kr",
            encoding_rs::EUC_KR,
            "한국어 문서 테스트입니다.\n안녕하세요.",
            None, // High-confidence EUC-KR or Ambiguous (either way strictly read-only, never GBK!)
        ),
        (
            "win1252",
            encoding_rs::WINDOWS_1252,
            "café résumé naïve façade — “hello” 100€\r\n",
            Some(papyrus_vfs::LegacyCandidate::Windows1252),
        ),
        (
            "gb18030_ext",
            encoding_rs::GB18030,
            "中文测试𠮷野",
            Some(papyrus_vfs::LegacyCandidate::Gb18030),
        ),
    ];
    for (name, enc, text, expected_legacy) in readonly_legacy {
        let (bytes, _, err) = enc.encode(text);
        assert!(!err, "{name}");
        let path = dir.path().join(format!("{name}.md"));
        fs::write(&path, bytes.as_ref()).unwrap();
        let mut loaded = load(&path).unwrap();
        assert!(
            loaded.file.is_read_only(),
            "{name}: must open read-only, got encoding={:?}",
            loaded.file.encoding()
        );
        assert_ne!(loaded.file.encoding(), Encoding::Gbk, "{name}");
        if let Some(expected) = expected_legacy {
            assert_eq!(loaded.file.detected_legacy(), Some(expected), "{name}");
            assert_eq!(
                loaded.document.read(0..loaded.document.len()).unwrap(),
                text,
                "{name}: clean read-only preview"
            );
        }
        assert!(
            loaded
                .file
                .save_snapshot(&loaded.document.snapshot())
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), bytes.as_ref());
    }

    // Ambiguous short non-ASCII sequences and binary/corrupt payloads MUST open read-only!
    let ambiguous_or_corrupt: [(&str, Vec<u8>); 5] = [
        // 2-byte sequence valid in GBK ("啊"), EUC-KR ("가"), EUC-JP ("亜"), Big5
        ("short_2byte", vec![0xB0, 0xA1]),
        // 8-byte pure overlap: Shift_JIS "ﾃｽﾄｱｲｳｴｵ" vs GBK "媒谋膊吹" (no dakuten/ext signals)
        (
            "short_sjis_gbk_tie",
            vec![0xC3, 0xBD, 0xC4, 0xB1, 0xB2, 0xB3, 0xB4, 0xB5],
        ),
        // Binary control bytes that look like UTF-16LE odd zeros (`0x01 0x00 0x02 0x00 ...`)
        ("binary_controls", vec![0x01, 0x00, 0x02, 0x00, 0x03, 0x00]),
        // UTF-32LE BOM + 'A' (contains NULs after FF FE)
        (
            "utf32le_bom",
            vec![0xFF, 0xFE, 0x00, 0x00, 0x41, 0x00, 0x00, 0x00],
        ),
        // Arbitrary corrupt non-UTF-8 bytes with C1 control bytes
        ("corrupt_c1", vec![0x80, 0x81, 0x8D, 0x8F, 0x90, 0x9D, 0xFF]),
    ];
    for (name, bytes) in ambiguous_or_corrupt {
        let path = dir.path().join(format!("{name}.bin.md"));
        fs::write(&path, &bytes).unwrap();
        let mut loaded = load(&path).unwrap();
        assert!(
            loaded.file.is_read_only(),
            "{name}: must open read-only, encoding={:?} confidence={:?}",
            loaded.file.encoding(),
            loaded.file.detection_confidence()
        );
        assert!(
            loaded
                .file
                .save_snapshot(&loaded.document.snapshot())
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn open_and_reload_with_explicit_encoding_and_protect_on_failure() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("short_gbk.md");
    // Ambiguous 2-byte GBK "啊" (0xB0 0xA1): auto-detect protects disk via read-only.
    let gbk_bytes = vec![0xB0, 0xA1];
    fs::write(&path, &gbk_bytes).unwrap();

    let loaded = load(&path).unwrap();
    assert!(loaded.file.is_read_only());
    assert_eq!(
        loaded.file.detection_confidence(),
        papyrus_vfs::DetectionConfidence::Ambiguous
    );

    // Wrong explicit encoding fails cleanly with InvalidData without touching disk or session.
    let err = loaded
        .file
        .reload_with_encoding(Encoding::Utf8)
        .err()
        .unwrap();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(fs::read(&path).unwrap(), gbk_bytes);
    assert!(loaded.file.is_read_only());

    // Explicit GBK reopen succeeds, becomes writable, and round-trips losslessly.
    let mut reopened = loaded.file.reload_with_encoding(Encoding::Gbk).unwrap();
    assert_eq!(reopened.file.encoding(), Encoding::Gbk);
    assert!(!reopened.file.is_read_only());
    assert_eq!(
        reopened.document.read(0..reopened.document.len()).unwrap(),
        "啊"
    );
    reopened.document.replace(3..3, "你好").unwrap();
    reopened
        .file
        .save_snapshot(&reopened.document.snapshot())
        .unwrap();
    let expected = encoding_rs::GBK.encode("啊你好").0.into_owned();
    assert_eq!(fs::read(&path).unwrap(), expected);

    // Direct open_with_encoding rejects UTF-8 BOM on BOM-less file and GBK on 4-byte GB18030.
    let utf8_path = dir.path().join("plain_utf8.md");
    fs::write(&utf8_path, "hello").unwrap();
    assert_eq!(
        papyrus_vfs::open_with_encoding(&utf8_path, Encoding::Utf8Bom)
            .err()
            .unwrap()
            .kind(),
        std::io::ErrorKind::InvalidData
    );
    let gb18030_path = dir.path().join("gb18030.md");
    let gb18030_bytes = encoding_rs::GB18030.encode("中文𠮷").0.into_owned();
    fs::write(&gb18030_path, &gb18030_bytes).unwrap();
    assert_eq!(
        papyrus_vfs::open_with_encoding(&gb18030_path, Encoding::Gbk)
            .err()
            .unwrap()
            .kind(),
        std::io::ErrorKind::InvalidData
    );
    assert_eq!(fs::read(&gb18030_path).unwrap(), gb18030_bytes);
}

#[test]
fn gbk_save_across_chunk_boundary_with_ef_bb_bf_sequence_never_false_bom_sniffs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gbk_chunk_bom_bytes.md");

    // In GBK, `锘` = [0xEF, 0xBB] and `开` = [0xBF, 0xAA], so `锘开` encodes to
    // [0xEF, 0xBB, 0xBF, 0xAA] — which starts with the UTF-8 BOM byte sequence!
    // Place `锘开` right at the 256 KiB Snapshot::write_to chunk boundary (`BLOCK`).
    let mut text = String::from("中文测试");
    while text.len() < 256 * 1024 {
        text.push('a');
    }
    text.push_str("锘开结尾");
    let (gbk_bytes, _, err) = encoding_rs::GBK.encode(&text);
    assert!(!err);
    let gbk_bytes = gbk_bytes.into_owned();
    fs::write(&path, &gbk_bytes).unwrap();

    let mut loaded = load(&path).unwrap();
    assert_eq!(loaded.file.encoding(), Encoding::Gbk);
    assert!(!loaded.file.is_read_only());
    loaded
        .file
        .save_snapshot(&loaded.document.snapshot())
        .unwrap();
    assert_eq!(fs::read(&path).unwrap(), gbk_bytes);
}

#[test]
fn utf8_bom_strips_only_file_bom_and_preserves_body_feff() {
    let dir = tempfile::tempdir().unwrap();

    // UTF-8 BOM file whose body ALSO contains literal U+FEFF at start and middle.
    let body = "\u{feff}第一段\u{feff}第二段\r\n";
    let with_bom = [vec![0xef, 0xbb, 0xbf], body.as_bytes().to_vec()].concat();
    let bom_path = dir.path().join("bom_plus_body_feff.md");
    fs::write(&bom_path, &with_bom).unwrap();
    let mut loaded = load(&bom_path).unwrap();
    assert_eq!(loaded.file.encoding(), Encoding::Utf8Bom);
    assert!(!loaded.file.is_read_only());
    assert_exact_scalars(
        &loaded.document.read(0..loaded.document.len()).unwrap(),
        body,
        "utf8_bom_body_feff",
    );
    loaded
        .file
        .save_snapshot(&loaded.document.snapshot())
        .unwrap();
    assert_eq!(fs::read(&bom_path).unwrap(), with_bom);

    // BOM-less UTF-8 with literal U+FEFF in the middle of the body.
    let mid_body = "前文\u{feff}后文\n";
    let mid_path = dir.path().join("mid_feff.md");
    fs::write(&mid_path, mid_body.as_bytes()).unwrap();
    let mut loaded2 = load(&mid_path).unwrap();
    assert_eq!(loaded2.file.encoding(), Encoding::Utf8);
    assert_exact_scalars(
        &loaded2.document.read(0..loaded2.document.len()).unwrap(),
        mid_body,
        "utf8_mid_feff",
    );
    loaded2
        .file
        .save_snapshot(&loaded2.document.snapshot())
        .unwrap();
    assert_eq!(fs::read(&mid_path).unwrap(), mid_body.as_bytes());
}
