use encoding_rs::{EUC_JP, GBK, SHIFT_JIS};
use papyrus_vfs::{Encoding, load};

#[test]
fn overlapping_japanese_bytes_do_not_grant_write_access() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.md");
    for (codec, text) in [
        (SHIFT_JIS, "ﾌｧｲﾙ"),
        (SHIFT_JIS, "ｺﾒﾝﾄ"),
        (EUC_JP, "日本語入力"),
    ] {
        let (bytes, _, errors) = codec.encode(text);
        assert!(!errors);
        std::fs::write(&path, &bytes).unwrap();
        let loaded = load(&path).unwrap();
        assert!(loaded.file.is_read_only(), "{text}");
        let candidate = if codec == SHIFT_JIS {
            papyrus_vfs::LegacyCandidate::ShiftJis
        } else {
            papyrus_vfs::LegacyCandidate::EucJp
        };
        let mut preview = papyrus_vfs::preview_legacy(&path, candidate).unwrap();
        assert_eq!(preview.file.detected_encoding_name(), candidate.label());
        assert!(preview.file.is_read_only());
        assert!(
            preview
                .file
                .save_snapshot(&preview.document.snapshot())
                .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes.as_ref());
    }
}

#[test]
fn ascii_headers_do_not_hide_gbk_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.md");
    for prefix in [0, 65535, 65536, 90000] {
        let text = "a".repeat(prefix) + "你好，世界！";
        let bytes = GBK.encode(&text).0;
        std::fs::write(&path, &bytes).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.file.encoding(), Encoding::Gbk);
        assert!(!loaded.file.is_read_only());
    }
}

#[test]
fn desktop_save_as_defaults_to_utf8_and_keeps_the_source_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.md");
    let original = GBK.encode("中文测试").0;
    std::fs::write(&source, &original).unwrap();
    for exists in [false, true] {
        let mut loaded = load(&source).unwrap();
        loaded
            .file
            .save_as_default(&loaded.document.snapshot(), &source)
            .unwrap();
        assert_eq!(loaded.file.encoding(), Encoding::Gbk);
        let dest = dir.path().join(format!("copy-{exists}.md"));
        if exists {
            std::fs::write(&dest, "old").unwrap();
        }
        let text = "中文测试📝\r\ne\u{301}\n";
        let snapshot = papyrus_core::Document::new(text).snapshot();
        loaded.file.save_as_default(&snapshot, &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), text.as_bytes());
        assert_eq!(std::fs::read(&source).unwrap(), original.as_ref());
        assert_eq!(loaded.file.encoding(), Encoding::Utf8);
        assert_eq!(loaded.file.detected_legacy(), None);
        assert_eq!(load(&dest).unwrap().file.encoding(), Encoding::Utf8);
    }
}
