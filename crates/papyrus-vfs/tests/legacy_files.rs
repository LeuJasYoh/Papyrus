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
