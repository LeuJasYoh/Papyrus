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
