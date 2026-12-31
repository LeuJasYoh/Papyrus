use papyrus_media::font_assets::{MANIFEST, inventory, load};
use std::{fs, path::Path};

fn repo() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
}

#[test]
fn original_faces_and_licenses() {
    let mut ids = std::collections::HashSet::new();
    for entry in inventory() {
        let Some(id) = &entry.id else { continue };
        assert!(ids.insert(id));
        assert!(
            inventory()
                .iter()
                .any(|e| Some(&e.path) == entry.license_path.as_ref() && e.id.is_none())
        );
        let asset = load(repo(), id).unwrap();
        let face = ttf_parser::Face::parse(&asset.data, 0).unwrap();
        let mut codes = std::collections::HashSet::new();
        for table in face
            .tables()
            .cmap
            .unwrap()
            .subtables
            .into_iter()
            .filter(|t| t.is_unicode())
        {
            table.codepoints(|cp| {
                if table.glyph_index(cp).is_some() {
                    codes.insert(cp);
                }
            });
        }
        println!(
            "{id} glyphs={} cmap={}",
            face.number_of_glyphs(),
            codes.len()
        );
        if id == "wenkai.regular" {
            assert_eq!(face.number_of_glyphs(), 47368);
            assert_eq!(codes.len(), 46948);
            if let Some(list) = std::env::var_os("PAPYRUS_8105") {
                let chars = fs::read_to_string(list).unwrap();
                let chars = chars
                    .trim_start_matches('\u{feff}')
                    .split_whitespace()
                    .collect::<String>();
                assert_eq!(chars.chars().count(), 8105);
                assert!(chars.chars().all(|c| face.glyph_index(c).is_some()));
                println!("8105/8105");
            }
        }
    }
    assert_eq!(ids.len(), 4);
}

#[test]
fn installation_is_pinned_and_never_searches_the_working_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("中文 便携");
    let dir = root.join("assets/fonts");
    fs::create_dir_all(dir.join("jetbrains-mono")).unwrap();
    let manifest = dir.join("manifest.json");
    fs::write(&manifest, MANIFEST).unwrap();
    let id = "jb.regular";
    assert!(load(&root, id).is_err());
    assert!(load(&root, "../unknown").is_err());
    let rel = "jetbrains-mono/JetBrainsMono-Regular.ttf";
    let file = dir.join(rel);
    let mut bytes = fs::read(repo().join("assets/fonts").join(rel)).unwrap();
    fs::write(&file, &bytes[..100]).unwrap();
    assert!(load(&root, id).is_err());
    bytes[80] ^= 1;
    fs::write(&file, &bytes).unwrap();
    assert!(load(&root, id).is_err());
    bytes[80] ^= 1;
    fs::write(&file, &bytes).unwrap();
    fs::write(dir.join("extra.ttf"), b"ignored").unwrap();
    assert!(load(&root, id).is_ok());
    let mut bad: serde_json::Value = serde_json::from_slice(MANIFEST).unwrap();
    bad["files"][0]["id"] = id.into();
    fs::write(manifest, bad.to_string()).unwrap();
    assert!(load(&root, id).is_err());
}

#[test]
fn concurrent_consumers_and_frozen_library() {
    use papyrus_media::font_assets::{Catalog, FontLibrary};
    use std::sync::{Arc, atomic::Ordering::Relaxed};
    let catalog = Catalog::default();
    assert_eq!(catalog.opens.load(Relaxed), 0);
    let assets = std::thread::scope(|scope| {
        let jobs: Vec<_> = (0..10)
            .map(|_| scope.spawn(|| catalog.acquire(repo(), "jb.regular").unwrap()))
            .collect();
        jobs.into_iter()
            .map(|job| job.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(catalog.opens.load(Relaxed), 1);
    assert!(assets.iter().all(|a| Arc::ptr_eq(a, &assets[0])));
    let first = FontLibrary::with_base(&Default::default(), &assets).unwrap();
    assert_eq!(first.ids.len(), 1);
    let bold = catalog.acquire(repo(), "jb.bold").unwrap();
    let second = FontLibrary::with_base(&first.database, &[bold]).unwrap();
    assert_ne!(first.fingerprint, second.fingerprint);
    assert_eq!(first.database.faces().count(), 1);
    assert_eq!(second.database.faces().count(), 2);
    let conflict = FontLibrary::with_base(&first.database, &assets).unwrap();
    assert_ne!(first.ids, conflict.ids);
    drop(assets);
    assert_eq!(
        first
            .database
            .face(first.ids["jb.regular"])
            .unwrap()
            .post_script_name,
        "JetBrainsMono-Regular"
    );
}

#[test]
fn jetbrains_mono_three_faces_have_distinct_hashes_metrics_and_operator_cmap() {
    use sha2::{Digest, Sha256};

    // Note: JetBrains Mono v2.305 static Bold TTF declares OS/2 usWeightClass = 558
    // in its binary header, which `assets/fonts/manifest.json` pins verbatim.
    let expected = [
        (
            "jb.regular",
            "JetBrains Mono",
            "JetBrainsMono-Regular",
            400u16,
            false,
        ),
        (
            "jb.italic",
            "JetBrains Mono",
            "JetBrainsMono-Italic",
            400u16,
            true,
        ),
        (
            "jb.bold",
            "JetBrains Mono",
            "JetBrainsMono-Bold",
            558u16,
            false,
        ),
    ];
    let required_chars = ['0', 'O', '1', 'l', 'I', '-', '>', '=', '!', '<', ':'];
    let mut seen_hashes = std::collections::HashSet::new();

    for (id, family, postscript, expected_weight, expected_italic) in expected {
        let asset = load(repo(), id).unwrap_or_else(|e| panic!("failed to load {id}: {e}"));
        let actual_sha = format!("{:x}", Sha256::digest(asset.data.as_slice()));
        assert_eq!(actual_sha, asset.entry.sha256, "{id} sha256 mismatch");
        assert!(
            seen_hashes.insert(actual_sha),
            "{id} must have a distinct SHA-256 hash"
        );

        let face = ttf_parser::Face::parse(&asset.data, asset.entry.face_index.unwrap_or(0))
            .unwrap_or_else(|e| panic!("failed to parse {id}: {e}"));
        let has_name = |name_id: u16, target: &str| {
            face.names()
                .into_iter()
                .any(|n| n.name_id == name_id && n.to_string().as_deref() == Some(target))
        };
        assert!(has_name(1, family), "{id} missing family name `{family}`");
        assert!(
            has_name(6, postscript),
            "{id} missing PostScript name `{postscript}`"
        );
        assert_eq!(
            face.weight().to_number(),
            expected_weight,
            "{id} weight mismatch (manifest={:?})",
            asset.entry.weight
        );
        assert_eq!(Some(face.weight().to_number()), asset.entry.weight);
        assert_eq!(
            face.is_italic(),
            expected_italic,
            "{id} italic flag mismatch"
        );
        assert_eq!(Some(face.is_italic()), asset.entry.italic);

        for ch in required_chars {
            assert!(
                face.glyph_index(ch).is_some(),
                "{id} missing required ASCII/operator cmap glyph for `{ch}` (U+{:04X})",
                ch as u32
            );
        }
    }
    assert_eq!(seen_hashes.len(), 3);
}

#[test]
fn missing_one_jetbrains_mono_face_degrades_gracefully_and_strict_mode_aborts_before_write() {
    use papyrus_config::{DialectOptions, ExportSettings};
    use papyrus_media::export::export_html_to_path;
    use papyrus_media::font_assets::Catalog;
    use papyrus_media::pdf::export_with_context_report_cancellable;
    use papyrus_media::render_snapshot::{
        ExportContext, ExportContextParams, ExportFormat, ExportPresentation, ExportStyleMode,
        ExportThemeSnapshot, FrozenFontBundle, HtmlDelivery,
    };
    use std::io;
    use std::sync::{Arc, atomic::AtomicBool};

    // Stage a temp installation root with manifest.json + wenkai.regular + jb.regular + jb.bold,
    // intentionally omitting jb.italic (JetBrainsMono-Italic.ttf).
    let temp = tempfile::tempdir().unwrap();
    let staged_root = temp.path().join("staged-missing-italic");
    let staged_fonts = staged_root.join("assets/fonts");
    fs::create_dir_all(staged_fonts.join("lxgw-wenkai")).unwrap();
    fs::create_dir_all(staged_fonts.join("jetbrains-mono")).unwrap();
    fs::write(staged_fonts.join("manifest.json"), MANIFEST).unwrap();

    for rel in [
        "lxgw-wenkai/LXGWWenKai-Regular.ttf",
        "lxgw-wenkai/OFL.txt",
        "jetbrains-mono/JetBrainsMono-Regular.ttf",
        "jetbrains-mono/JetBrainsMono-Bold.ttf",
        "jetbrains-mono/OFL.txt",
    ] {
        fs::copy(
            repo().join("assets/fonts").join(rel),
            staged_fonts.join(rel),
        )
        .unwrap();
    }

    let catalog = Catalog::default();
    let required_ids = vec![
        "wenkai.regular".to_owned(),
        "jb.regular".to_owned(),
        "jb.italic".to_owned(),
        "jb.bold".to_owned(),
    ];
    let bundle = Arc::new(FrozenFontBundle::from_catalog(
        &staged_root,
        &catalog,
        &required_ids,
        1,
        true,
    ));

    // Remaining 3 faces load cleanly; jb.italic is recorded as missing with diagnostics.
    let loaded_ids: std::collections::BTreeSet<&str> =
        bundle.assets.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(
        loaded_ids,
        std::collections::BTreeSet::from(["jb.bold", "jb.regular", "wenkai.regular"])
    );
    assert_eq!(bundle.missing_asset_ids, vec!["jb.italic".to_owned()]);
    assert!(
        bundle
            .diagnostics
            .iter()
            .any(|d| d.code == "missing_font_asset" && d.message.contains("jb.italic")),
        "expected missing_font_asset diagnostic for jb.italic, got: {:?}",
        bundle.diagnostics
    );

    let mut theme = ExportThemeSnapshot::fallback(false);
    theme.id = "Vellum".to_owned();
    theme.name = "Vellum".to_owned();
    theme.is_legacy_preset = false;
    theme.body_role.face_ids = vec!["wenkai.regular".to_owned()];
    theme.body_role.families = vec!["LXGW WenKai".to_owned(), "Microsoft YaHei".to_owned()];
    theme.code_role.face_ids = vec![
        "jb.regular".to_owned(),
        "jb.italic".to_owned(),
        "jb.bold".to_owned(),
    ];
    theme.code_role.families = vec!["JetBrains Mono".to_owned(), "Consolas".to_owned()];
    let theme = Arc::new(theme);

    let source: Arc<str> = Arc::from(
        "# 缺失斜体回退测试\n\n行内代码 `regular_fn`、*`italic_fn`*、**`bold_fn`**。\n\n```rust\n// 注释\nlet x = 1;\n```\n",
    );
    let cancel = AtomicBool::new(false);

    // 1. Non-strict HTML and PDF exports succeed with fallback diagnostics.
    let non_strict_html_path = temp.path().join("non_strict.html");
    let non_strict_html_ctx = ExportContext::new(ExportContextParams {
        document_version: 1,
        content_id: 1,
        source: source.clone(),
        document_path: None,
        dialect: DialectOptions::default(),
        format: ExportFormat::Html,
        presentation: ExportPresentation {
            style: ExportStyleMode::FollowDocument,
            html_delivery: HtmlDelivery::SingleFile,
            embed_full_cjk: false,
            paper_pattern: false,
            strict_fonts: false,
        },
        export_settings: ExportSettings::default(),
        theme: theme.clone(),
        fonts: bundle.clone(),
        extra_diagnostics: Vec::new(),
    });
    let html_report = export_html_to_path(&non_strict_html_ctx, &non_strict_html_path, &cancel)
        .expect("non-strict HTML export must succeed when jb.italic is missing");
    assert!(non_strict_html_path.is_file());
    assert!(
        html_report
            .diagnostics
            .iter()
            .any(|d| d.code == "missing_font_asset"),
        "non-strict HTML report must carry missing_font_asset diagnostic: {:?}",
        html_report.diagnostics
    );

    let non_strict_pdf_path = temp.path().join("non_strict.pdf");
    let non_strict_pdf_ctx = ExportContext::new(ExportContextParams {
        document_version: 1,
        content_id: 1,
        source: source.clone(),
        document_path: None,
        dialect: DialectOptions::default(),
        format: ExportFormat::Pdf,
        presentation: ExportPresentation {
            style: ExportStyleMode::PrintLight,
            html_delivery: HtmlDelivery::SingleFile,
            embed_full_cjk: false,
            paper_pattern: false,
            strict_fonts: false,
        },
        export_settings: ExportSettings::default(),
        theme: theme.clone(),
        fonts: bundle.clone(),
        extra_diagnostics: Vec::new(),
    });
    let pdf_report = export_with_context_report_cancellable(
        &non_strict_pdf_ctx,
        &non_strict_pdf_path,
        &cancel,
        |_, _| {},
    )
    .expect("non-strict PDF export must succeed when jb.italic is missing");
    assert!(non_strict_pdf_path.is_file());
    assert!(
        pdf_report
            .diagnostics
            .iter()
            .any(|d| d.code == "missing_font_asset"),
        "non-strict PDF report must carry missing_font_asset diagnostic: {:?}",
        pdf_report.diagnostics
    );

    // 2. Strict-font HTML and PDF exports fail BEFORE writing target files.
    let strict_html_path = temp.path().join("strict_must_not_exist.html");
    let strict_html_ctx = ExportContext::new(ExportContextParams {
        document_version: 1,
        content_id: 1,
        source: source.clone(),
        document_path: None,
        dialect: DialectOptions::default(),
        format: ExportFormat::Html,
        presentation: ExportPresentation {
            style: ExportStyleMode::FollowDocument,
            html_delivery: HtmlDelivery::SingleFile,
            embed_full_cjk: false,
            paper_pattern: false,
            strict_fonts: true,
        },
        export_settings: ExportSettings::default(),
        theme: theme.clone(),
        fonts: bundle.clone(),
        extra_diagnostics: Vec::new(),
    });
    let strict_html_err = export_html_to_path(&strict_html_ctx, &strict_html_path, &cancel)
        .expect_err("strict HTML export must fail when jb.italic is missing");
    assert_eq!(strict_html_err.kind(), io::ErrorKind::NotFound);
    assert!(
        !strict_html_path.exists(),
        "strict HTML failure must not create target file"
    );

    let strict_pdf_path = temp.path().join("strict_must_not_exist.pdf");
    let strict_pdf_ctx = ExportContext::new(ExportContextParams {
        document_version: 1,
        content_id: 1,
        source,
        document_path: None,
        dialect: DialectOptions::default(),
        format: ExportFormat::Pdf,
        presentation: ExportPresentation {
            style: ExportStyleMode::PrintLight,
            html_delivery: HtmlDelivery::SingleFile,
            embed_full_cjk: false,
            paper_pattern: false,
            strict_fonts: true,
        },
        export_settings: ExportSettings::default(),
        theme,
        fonts: bundle,
        extra_diagnostics: Vec::new(),
    });
    let strict_pdf_err = export_with_context_report_cancellable(
        &strict_pdf_ctx,
        &strict_pdf_path,
        &cancel,
        |_, _| {},
    )
    .expect_err("strict PDF export must fail when jb.italic is missing");
    assert_eq!(strict_pdf_err.kind(), io::ErrorKind::NotFound);
    assert!(
        !strict_pdf_path.exists(),
        "strict PDF failure must not create target file"
    );
}
