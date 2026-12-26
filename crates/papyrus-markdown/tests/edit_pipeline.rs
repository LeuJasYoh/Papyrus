use papyrus_config::DialectOptions;
use papyrus_core::Document;
use papyrus_markdown::{
    incremental::prepare_preview, parse_with_dialect, projection::project_with_dialect,
};
use std::sync::atomic::AtomicBool;

#[test]
fn edits_match_full_parse_and_projection() {
    let d = DialectOptions::default();
    let cancel = AtomicBool::new(false);
    for (text, insert) in [
        ("plain text\n\nend", "中"),
        ("# title\r\n\r\nend", "**bold**"),
        ("abc\n\n[x]: /link", "[x]"),
        ("a | b\n---|---\n1|2", "表"),
        ("$$x$$\n", "😀"),
    ] {
        let mut doc = Document::new(text);
        let before = doc.snapshot();
        let (old, prior, _) = prepare_preview(None, &before, &d, &cancel).unwrap();
        doc.replace(0..0, insert).unwrap();
        let after = doc.snapshot();
        let (parsed, projection, _) =
            prepare_preview(Some((&before, &old, &prior)), &after, &d, &cancel).unwrap();
        let full = parse_with_dialect(&after, &d, &cancel).unwrap();
        assert_eq!(parsed, full);
        let expected =
            project_with_dialect(&full, &format!("{insert}{text}"), &d, &cancel).unwrap();
        assert_eq!(projection, expected);
    }
}

#[test]
fn cancellation_and_stale_results_are_distinct() {
    let d = DialectOptions::default();
    let cancel = AtomicBool::new(false);
    let before = Document::new("before").snapshot();
    let after = Document::new("after").snapshot();
    let (old, prior, _) = prepare_preview(None, &before, &d, &cancel).unwrap();
    let (actual, _, text) =
        prepare_preview(Some((&after, &old, &prior)), &after, &d, &cancel).unwrap();
    assert_eq!(text, "after");
    assert_eq!(actual, parse_with_dialect(&after, &d, &cancel).unwrap());
    let err = prepare_preview(
        Some((&before, &old, &prior)),
        &after,
        &d,
        &AtomicBool::new(true),
    )
    .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::Interrupted);
}

#[test]
fn compatible_outlines_have_identical_events() {
    let cancel = AtomicBool::new(false);
    let d = DialectOptions {
        enable_superscript: true,
        enable_subscript: true,
        enable_legacy_math_delimiters: true,
        enable_alert: false,
        ..Default::default()
    };
    for source in ["# $x$", r"# \(x\)", "# x^2^", "# a~b~", "> # quoted"] {
        assert!(!papyrus_markdown::outline_compatible(source, &d));
    }
    for source in [
        "# 中文 **标题**\n\n## [链接](a)",
        "- # nested\n\ntext",
        "---\ntitle: test\n---\n# a",
    ] {
        assert!(papyrus_markdown::outline_compatible(source, &d));
        let snap = Document::new(source).snapshot();
        let preview = parse_with_dialect(&snap, &d, &cancel).unwrap();
        let base = papyrus_markdown::parse(&snap, &cancel).unwrap();
        assert_eq!(preview.events, base.events);
    }
}

#[test]
fn shares_untouched_blocks_and_rebases_nested_spans() {
    let d = DialectOptions::default();
    let flag = AtomicBool::new(false);
    let mut doc = Document::new(
        "# 固定\n\nBODY\n\n**粗体 [链接](a)** 和 <u>文字</u> ![图](b)\n\n[ref][id]\n\n[id]: /one\n",
    );
    for (needle, replacement) in [
        ("BODY", "正文😀"),
        ("正文😀", "x"),
        ("/one", "/two"),
        ("x", "a\n\nb"),
        ("a\n\nb", "x"),
    ] {
        let before = doc.snapshot();
        let (old, prior, text) = prepare_preview(None, &before, &d, &flag).unwrap();
        let start = text.find(needle).unwrap() as u64;
        doc.replace(start..start + needle.len() as u64, replacement)
            .unwrap();
        let after = doc.snapshot();
        let (parsed, projected, _) =
            prepare_preview(Some((&before, &old, &prior)), &after, &d, &flag).unwrap();
        let (full, expected, _) = prepare_preview(None, &after, &d, &flag).unwrap();
        assert_eq!(parsed, full);
        assert_eq!(projected, expected);
        assert!(std::sync::Arc::ptr_eq(
            &prior.blocks[0],
            &projected.blocks[0]
        ));
    }
}

#[test]
fn randomized_cached_preview_matches_cold_projection() {
    let d = DialectOptions::default();
    let flag = AtomicBool::new(false);
    let mut doc = Document::new(&"段落 text\n\n*body* [link](abc)\n\n".repeat(30));
    let mut snap = doc.snapshot();
    let (mut old, mut prior, mut source) = prepare_preview(None, &snap, &d, &flag).unwrap();
    let mut seed = 123456789usize;
    for n in 0..150 {
        seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
        let start = source.floor_char_boundary(seed % source.len());
        let end = source.ceil_char_boundary((start + n % 4).min(source.len()));
        doc.replace(
            start as u64..end as u64,
            ["中", "**", "\n\n", "", "😀", "~", "[x]", "\\"][n % 8],
        )
        .unwrap();
        let next = doc.snapshot();
        (old, prior, source) =
            prepare_preview(Some((&snap, &old, &prior)), &next, &d, &flag).unwrap();
        let (full, expected, _) = prepare_preview(None, &next, &d, &flag).unwrap();
        assert_eq!(old, full, "edit {n}");
        assert_eq!(prior, expected, "edit {n}");
        snap = next;
    }
}
