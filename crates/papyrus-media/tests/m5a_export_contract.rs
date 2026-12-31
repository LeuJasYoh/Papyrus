use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use papyrus_config::{DialectOptions, ExportSettings, ExportStyleSetting, HtmlDeliveryMode};
use papyrus_media::diagram::DiagramPalette;
use papyrus_media::font_assets::Catalog;
use papyrus_media::pdf::PdfThemeId;
use papyrus_media::render_snapshot::{
    ExportColor, ExportContext, ExportContextParams, ExportFormat, ExportOverrides,
    ExportPaperPattern, ExportPresentation, ExportStyleMode, ExportThemeSnapshot, FrozenFontBundle,
    HtmlDelivery, OffscreenContext, OffscreenSvgDelivery, diagram_font_spec_from_frozen,
};
use papyrus_media::render_style::{RenderStyle, color_from_rgb_u8};
use papyrus_media::{export, pdf, rich, vector};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn vellum_theme_snapshot(dark: bool, fonts: &FrozenFontBundle) -> Arc<ExportThemeSnapshot> {
    let mut base = ExportThemeSnapshot::fallback(dark);
    base.id = "Vellum".to_owned();
    base.name = "Vellum".to_owned();
    base.is_legacy_preset = false;
    base.body_role.face_ids = vec!["wenkai.regular".to_owned()];
    base.body_role.families = vec!["LXGW WenKai".to_owned(), "Microsoft YaHei".to_owned()];
    base.code_role.face_ids = vec![
        "jb.regular".to_owned(),
        "jb.italic".to_owned(),
        "jb.bold".to_owned(),
    ];
    base.code_role.families = vec!["JetBrains Mono".to_owned(), "Consolas".to_owned()];
    base.diagram_role.face_ids = vec!["wenkai.regular".to_owned()];
    base.diagram_role.families = vec!["LXGW WenKai".to_owned(), "Microsoft YaHei".to_owned()];
    base.paper.pattern = ExportPaperPattern::Plain;

    let palette = if dark {
        DiagramPalette {
            dark: true,
            paper: color_from_rgb_u8(0x1E, 0x20, 0x1E, 0xFF),
            surface: color_from_rgb_u8(0x25, 0x28, 0x25, 0xFF),
            canvas_border: color_from_rgb_u8(0x3E, 0x43, 0x3D, 0xFF),
            diagram_fill: color_from_rgb_u8(0x2A, 0x2E, 0x2A, 0xFF),
            diagram_line: color_from_rgb_u8(0x88, 0x92, 0x84, 0xFF),
            diagram_text: color_from_rgb_u8(0xDE, 0xDF, 0xD5, 0xFF),
            text_secondary: color_from_rgb_u8(0xA4, 0xA8, 0x9C, 0xFF),
            text_muted: color_from_rgb_u8(0x8C, 0x91, 0x85, 0xFF),
            accent: color_from_rgb_u8(0x8E, 0xB8, 0xD8, 0xFF),
            annotation: color_from_rgb_u8(0xD8, 0x9E, 0x7A, 0xFF),
            stroke_version: 1,
        }
    } else {
        DiagramPalette {
            dark: false,
            paper: color_from_rgb_u8(0xFA, 0xF8, 0xF3, 0xFF),
            surface: color_from_rgb_u8(0xF3, 0xEF, 0xE6, 0xFF),
            canvas_border: color_from_rgb_u8(0xD8, 0xD2, 0xC6, 0xFF),
            diagram_fill: color_from_rgb_u8(0xF5, 0xF1, 0xE8, 0xFF),
            diagram_line: color_from_rgb_u8(0x6D, 0x67, 0x5D, 0xFF),
            diagram_text: color_from_rgb_u8(0x2A, 0x27, 0x23, 0xFF),
            text_secondary: color_from_rgb_u8(0x6B, 0x65, 0x5B, 0xFF),
            text_muted: color_from_rgb_u8(0x7D, 0x76, 0x6B, 0xFF),
            accent: color_from_rgb_u8(0x2D, 0x5F, 0x7E, 0xFF),
            annotation: color_from_rgb_u8(0x9E, 0x4A, 0x36, 0xFF),
            stroke_version: 1,
        }
    };
    let font_spec = diagram_font_spec_from_frozen(&base.diagram_role, fonts);
    base.diagram_style = RenderStyle::new(dark, "Vellum", palette, font_spec);
    base.math_default_ink = if dark {
        ExportColor::rgb(0xDE, 0xDF, 0xD5).to_rgba_f32()
    } else {
        ExportColor::rgb(0x2A, 0x27, 0x23).to_rgba_f32()
    };
    base.inline_math_default_ink = base.math_default_ink;
    base.font_generation = fonts.generation;
    Arc::new(base)
}

#[test]
fn presentation_precedence_explicit_over_saved_over_theme_default() {
    let default_saved = ExportSettings::default();

    // 1. Vellum defaults: HTML -> FollowDocument; PDF -> PrintLight + paper_pattern=false.
    let vellum_html = ExportPresentation::resolve(
        ExportFormat::Html,
        &ExportOverrides::default(),
        &default_saved,
        "Vellum",
    );
    assert_eq!(vellum_html.style, ExportStyleMode::FollowDocument);
    assert_eq!(vellum_html.html_delivery, HtmlDelivery::SingleFile);
    assert!(!vellum_html.embed_full_cjk);
    assert!(!vellum_html.strict_fonts);

    let vellum_pdf = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides::default(),
        &default_saved,
        "Vellum",
    );
    assert_eq!(vellum_pdf.style, ExportStyleMode::PrintLight);
    assert!(!vellum_pdf.paper_pattern);

    // 2. Saved preference overrides theme default.
    let saved_override = ExportSettings {
        html_style: ExportStyleSetting::PrintLight,
        pdf_style: ExportStyleSetting::FollowDocument,
        html_delivery: HtmlDeliveryMode::Directory,
        html_embed_full_cjk: true,
        pdf_paper_pattern: true,
        strict_fonts: true,
        ..Default::default()
    };
    let html_from_saved = ExportPresentation::resolve(
        ExportFormat::Html,
        &ExportOverrides::default(),
        &saved_override,
        "Vellum",
    );
    assert_eq!(html_from_saved.style, ExportStyleMode::PrintLight);
    assert_eq!(html_from_saved.html_delivery, HtmlDelivery::Directory);
    assert!(html_from_saved.embed_full_cjk);
    assert!(html_from_saved.strict_fonts);

    let pdf_from_saved = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides::default(),
        &saved_override,
        "Vellum",
    );
    assert_eq!(pdf_from_saved.style, ExportStyleMode::FollowDocument);
    assert!(pdf_from_saved.paper_pattern);
    assert!(pdf_from_saved.strict_fonts);

    // 3. Explicit per-export override beats saved preference.
    let explicit = ExportOverrides {
        style: Some(ExportStyleMode::ExistingPreset {
            preset: "classic".into(),
        }),
        html_delivery: Some(HtmlDelivery::SingleFile),
        embed_full_cjk: Some(false),
        paper_pattern: Some(false),
        strict_fonts: Some(false),
    };
    let pdf_from_explicit =
        ExportPresentation::resolve(ExportFormat::Pdf, &explicit, &saved_override, "Vellum");
    assert_eq!(
        pdf_from_explicit.style,
        ExportStyleMode::ExistingPreset {
            preset: "classic".into()
        }
    );
    assert!(!pdf_from_explicit.paper_pattern);
    assert!(!pdf_from_explicit.strict_fonts);

    // 4. Legacy built-in themes keep legacy presets by default.
    for legacy in [
        "github",
        "papyrus-tex-fl",
        "papyrus-tex-nl",
        "papyrus-tex-fd",
        "papyrus-tex-nd",
    ] {
        let legacy_html = ExportPresentation::resolve(
            ExportFormat::Html,
            &ExportOverrides::default(),
            &default_saved,
            legacy,
        );
        assert_eq!(
            legacy_html.style,
            ExportStyleMode::ExistingPreset {
                preset: "papyrus-html".into()
            }
        );
        let legacy_pdf = ExportPresentation::resolve(
            ExportFormat::Pdf,
            &ExportOverrides::default(),
            &default_saved,
            legacy,
        );
        assert_eq!(
            legacy_pdf.style,
            ExportStyleMode::ExistingPreset {
                preset: "technical".into()
            }
        );
    }

    // 5. PlainHtml and Pandoc preserve their existing unstyled / external semantics.
    let plain = ExportPresentation::resolve(
        ExportFormat::PlainHtml,
        &explicit,
        &saved_override,
        "Vellum",
    );
    assert_eq!(
        plain.style,
        ExportStyleMode::ExistingPreset {
            preset: "plain-html".into()
        }
    );
    assert_eq!(plain.html_delivery, HtmlDelivery::SingleFile);
    assert!(!plain.paper_pattern);

    let pandoc =
        ExportPresentation::resolve(ExportFormat::Pandoc, &explicit, &saved_override, "Vellum");
    assert_eq!(
        pandoc.style,
        ExportStyleMode::ExistingPreset {
            preset: "pandoc".into()
        }
    );
    assert!(!pandoc.strict_fonts);
}

#[test]
fn strict_fonts_fails_before_writing_while_nonstrict_records_fallback() {
    let temp = tempfile::tempdir().unwrap();
    let empty_root = temp.path().join("missing-install-root");
    fs::create_dir_all(&empty_root).unwrap();

    let catalog = Catalog::default();
    let missing_bundle = Arc::new(FrozenFontBundle::from_catalog(
        &empty_root,
        &catalog,
        &["wenkai.regular".to_owned(), "jb.regular".to_owned()],
        1,
        true,
    ));
    assert_eq!(missing_bundle.missing_asset_ids.len(), 2);
    assert_eq!(missing_bundle.diagnostics.len(), 2);
    assert!(
        missing_bundle
            .diagnostics
            .iter()
            .all(|d| d.code == "missing_font_asset")
    );

    let theme = vellum_theme_snapshot(false, &missing_bundle);
    let source = Arc::<str>::from("# 字体缺失校验\n\n测试严格字体与安全回退。");

    // Strict mode: HTML & PDF both fail cleanly with NotFound, and PDF does NOT create target.
    let strict_pdf_path = temp.path().join("strict-should-not-exist.pdf");
    let strict_ctx = ExportContext::new(ExportContextParams {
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
            strict_fonts: true,
        },
        export_settings: ExportSettings::default(),
        theme: theme.clone(),
        fonts: missing_bundle.clone(),
        extra_diagnostics: Vec::new(),
    });
    let err = export::html_with_context(&strict_ctx).expect_err("strict html must fail");
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    assert!(err.to_string().contains("wenkai.regular"));

    let cancel = AtomicBool::new(false);
    let pdf_err =
        pdf::export_with_context_cancellable(&strict_ctx, &strict_pdf_path, &cancel, |_, _| {})
            .expect_err("strict pdf must fail");
    assert_eq!(pdf_err.kind(), io::ErrorKind::NotFound);
    assert!(
        !strict_pdf_path.exists(),
        "strict failure must not touch target file"
    );

    // Non-strict mode: both succeed and carry structured fallback diagnostics.
    let fallback_pdf_path = temp.path().join("fallback.pdf");
    let fallback_ctx = ExportContext::new(ExportContextParams {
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
            strict_fonts: false,
        },
        export_settings: ExportSettings::default(),
        theme,
        fonts: missing_bundle,
        extra_diagnostics: Vec::new(),
    });
    assert!(!fallback_ctx.diagnostics.is_empty());
    let html_out = export::html_with_context(&fallback_ctx).expect("fallback html succeeds");
    assert!(html_out.contains("字体缺失校验"));
    pdf::export_with_context_cancellable(&fallback_ctx, &fallback_pdf_path, &cancel, |_, _| {})
        .expect("fallback pdf succeeds");
    let pdf_bytes = fs::read(&fallback_pdf_path).unwrap();
    assert!(pdf_bytes.starts_with(b"%PDF-1.4"));
}

#[test]
fn offscreen_svg_renders_bundled_font_in_empty_system_fontdb_and_enforces_limits() {
    let catalog = Catalog::default();
    // Isolated fontdb with ZERO system fonts: only bundled LXGW WenKai from assets/fonts.
    let isolated_fonts = Arc::new(FrozenFontBundle::from_catalog(
        &repo_root(),
        &catalog,
        &["wenkai.regular".to_owned()],
        2,
        false,
    ));
    assert!(
        isolated_fonts.missing_asset_ids.is_empty(),
        "repo assets/fonts should contain wenkai.regular: {:?}",
        isolated_fonts.diagnostics
    );
    let theme = vellum_theme_snapshot(false, &isolated_fonts);
    let ctx = OffscreenContext::from_theme_and_fonts(&theme, &isolated_fonts, 2.0, None, false);

    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="80">
        <title>文楷离屏验证</title>
        <desc>空系统字体库下仅依赖包内 OFL 字体渲染中文</desc>
        <text x="16" y="54" font-family="LXGW WenKai" font-size="36" fill="#2A2723">霞墨微藏</text>
    </svg>"##;

    let rendered = vector::rasterize_with_context(svg.as_bytes(), 640, 160, &ctx)
        .expect("isolated bundled font SVG must render");
    let ink_pixels = rendered.pixels().filter(|p| p[3] > 128).count();
    assert!(
        ink_pixels > 500,
        "expected visible Chinese glyphs from bundled LXGW WenKai in empty system fontdb, got {ink_pixels}"
    );

    // Control check: completely empty fontdb (no system fonts, no bundled fonts) renders zero text ink.
    let empty_fonts = Arc::new(FrozenFontBundle::from_assets(
        Vec::new(),
        Vec::new(),
        Vec::new(),
        2,
        false,
    ));
    let empty_ctx = OffscreenContext::from_theme_and_fonts(&theme, &empty_fonts, 2.0, None, false);
    let blank = vector::rasterize_with_context(svg.as_bytes(), 640, 160, &empty_ctx).unwrap();
    let empty_ink = blank.pixels().filter(|p| p[3] > 128).count();
    assert_eq!(
        empty_ink, 0,
        "empty fontdb control must render 0 glyph pixels"
    );

    // preview_with_context on a file also renders bundled text through resvg rather than dropping fontdb.
    let temp = tempfile::tempdir().unwrap();
    let svg_file = temp.path().join("wenkai.svg");
    fs::write(&svg_file, svg).unwrap();
    let preview = vector::preview_with_context(&svg_file, 640, 160, &ctx).unwrap();
    match preview {
        vector::Preview::Bitmap(bmp) => {
            assert!(bmp.pixels().filter(|p| p[3] > 128).count() > 500);
        }
        vector::Preview::Native(_) => {
            panic!("custom fontdb SVG with <text> must rasterize with injected fontdb")
        }
    }

    // Standalone SVG delivery preserves <title>/<desc> and documents OutlinePaths selection trade-off.
    let mut outline_ctx = ctx.clone();
    outline_ctx.svg_delivery = OffscreenSvgDelivery::OutlinePaths;
    let (delivered, diags) = vector::deliver_standalone_svg(svg.as_bytes(), &outline_ctx).unwrap();
    assert!(delivered.contains("<title>文楷离屏验证</title>"));
    assert!(delivered.contains("<desc>"));
    assert!(
        diags
            .iter()
            .any(|d| d.code == "svg_outline_paths_selection")
    );

    // Safety limits: 16,384 side max, 40,000,000 total pixel max, and overflow rejection.
    let tiny = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="1"><rect width="16" height="1" fill="#ff0000"/></svg>"##;
    assert_eq!(
        vector::rasterize_with_context(tiny, vector::MAX_RENDER_SIDE + 1, 1, &ctx)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(
        vector::rasterize_with_context(tiny, 8_000, 8_000, &ctx)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(
        vector::rasterize_with_context(tiny, u32::MAX, u32::MAX, &ctx)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    // Boundary acceptance: 16,384 x 1 is 16,384 pixels (within both caps).
    let edge = vector::rasterize_with_context(tiny, vector::MAX_RENDER_SIDE, 1, &ctx).unwrap();
    assert_eq!(edge.dimensions(), (16, 1));

    // Security rules stay intact under context rasterization.
    let evil = br#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><script>alert(1)</script></svg>"#;
    assert_eq!(
        vector::rasterize_with_context(evil, 20, 20, &ctx)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
}

#[test]
fn offscreen_cache_key_isolates_font_generation_scale_background_theme_and_layout() {
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="60">
        <rect x="6" y="6" width="48" height="48" fill="#1F6FEB" fill-opacity="0.5"/>
    </svg>"##;

    let ctx_a = OffscreenContext::fallback(false);
    let stats_0 = vector::offscreen_cache_stats();
    let img_a1 = vector::rasterize_with_context(svg, 60, 60, &ctx_a).unwrap();
    let stats_1 = vector::offscreen_cache_stats();
    let img_a2 = vector::rasterize_with_context(svg, 60, 60, &ctx_a).unwrap();
    let stats_2 = vector::offscreen_cache_stats();
    assert_eq!(img_a1.as_raw(), img_a2.as_raw());
    assert!(
        stats_2.hits > stats_1.hits,
        "identical context must hit cache"
    );
    assert!(stats_1.misses > stats_0.misses);

    // Alpha preserved on transparent background: corner pixel alpha == 0, center alpha ~128.
    assert_eq!(img_a1.get_pixel(0, 0)[3], 0);
    assert!((120..=136).contains(&img_a1.get_pixel(30, 30)[3]));

    // Changing target_background produces opaque composited background and misses cache.
    let mut ctx_bg = ctx_a.clone();
    ctx_bg.target_background = Some([0xFA, 0xF8, 0xF3, 0xFF]);
    assert_ne!(
        ctx_a.cache_key([1; 32], 60, 60),
        ctx_bg.cache_key([1; 32], 60, 60)
    );
    let img_bg = vector::rasterize_with_context(svg, 60, 60, &ctx_bg).unwrap();
    assert_eq!(img_bg.get_pixel(0, 0)[3], 255);
    // BGRA byte order: R=0xFA, G=0xF8, B=0xF3 -> [0xF3, 0xF8, 0xFA, 0xFF].
    assert_eq!(img_bg.get_pixel(0, 0).0, [0xF3, 0xF8, 0xFA, 0xFF]);

    // Every required cache key axis changes the key deterministically.
    let base_key = ctx_a.cache_key([7; 32], 60, 60);
    let mut ctx_gen = ctx_a.clone();
    ctx_gen.font_generation += 1;
    assert_ne!(base_key, ctx_gen.cache_key([7; 32], 60, 60));

    let mut ctx_lang = ctx_a.clone();
    ctx_lang.language_fallbacks.push("Yu Gothic UI".to_owned());
    assert_ne!(base_key, ctx_lang.cache_key([7; 32], 60, 60));

    let mut ctx_scale = ctx_a.clone();
    ctx_scale.scale = 3.0;
    assert_ne!(base_key, ctx_scale.cache_key([7; 32], 60, 60));

    let mut ctx_layout = ctx_a.clone();
    ctx_layout.layout_version += 1;
    assert_ne!(base_key, ctx_layout.cache_key([7; 32], 60, 60));

    let ctx_dark = OffscreenContext::fallback(true);
    assert_ne!(base_key, ctx_dark.cache_key([7; 32], 60, 60));
}

#[test]
fn offscreen_mermaid_and_math_reuse_m1_fontdb_and_m4_colors() {
    let catalog = Catalog::default();
    let isolated_fonts = Arc::new(FrozenFontBundle::from_catalog(
        &repo_root(),
        &catalog,
        &["wenkai.regular".to_owned()],
        5,
        false,
    ));
    let light_theme = vellum_theme_snapshot(false, &isolated_fonts);
    let dark_theme = vellum_theme_snapshot(true, &isolated_fonts);

    let light_ctx = OffscreenContext::from_theme_and_fonts(
        &light_theme,
        &isolated_fonts,
        2.0,
        Some([0xFA, 0xF8, 0xF3, 0xFF]),
        false,
    );
    let dark_ctx = OffscreenContext::from_theme_and_fonts(
        &dark_theme,
        &isolated_fonts,
        2.0,
        Some([0x1E, 0x20, 0x1E, 0xFF]),
        false,
    );

    let mermaid_src =
        "flowchart LR\nA[\"开始 $$x^2 + \\textcolor{red}{y}$$\"] --> B[编辑]\nB --> C[保存]";
    let (light_diag, light_sz) =
        rich::diagram_preview_with_context(mermaid_src, &light_ctx).expect("light mermaid");
    let (dark_diag, dark_sz) =
        rich::diagram_preview_with_context(mermaid_src, &dark_ctx).expect("dark mermaid");
    assert!(light_sz.0 > 40.0 && dark_sz.0 > 40.0);
    assert_ne!(
        light_diag.get_pixel(0, 0).0,
        dark_diag.get_pixel(0, 0).0,
        "light and dark offscreen diagram renders must not cross-contaminate"
    );
    // Explicit red in embedded math survives in both light and dark offscreen renders.
    let has_red = |img: &image::RgbaImage| {
        img.pixels()
            .any(|p| p[0] > 180 && p[1] < 80 && p[2] < 80 && p[3] > 128)
    };
    assert!(has_red(&light_diag), "light diagram lost explicit red math");
    assert!(has_red(&dark_diag), "dark diagram lost explicit red math");

    let math_img = rich::math_preview_with_context(
        r"E = mc^2 + \textcolor{red}{\alpha} + \textcolor{black}{\beta}",
        true,
        &dark_ctx,
    )
    .expect("dark offscreen math");
    assert!(has_red(&math_img), "dark offscreen math lost explicit red");
    // Default foreground ink in dark Vellum is bright (#DEDFD5).
    assert!(
        math_img
            .pixels()
            .any(|p| p[0] > 190 && p[1] > 190 && p[2] > 180 && p[3] > 128),
        "dark offscreen math missing default light ink"
    );
}

#[test]
fn svg_outline_paths_produces_real_vector_paths_and_renders_with_empty_fontdb() {
    let catalog = Catalog::default();
    let isolated_fonts = Arc::new(FrozenFontBundle::from_catalog(
        &repo_root(),
        &catalog,
        &["wenkai.regular".to_owned(), "jb.regular".to_owned()],
        1,
        false,
    ));
    let theme = vellum_theme_snapshot(false, &isolated_fonts);
    let mut outline_ctx =
        OffscreenContext::from_theme_and_fonts(&theme, &isolated_fonts, 2.0, None, false);
    outline_ctx.svg_delivery = OffscreenSvgDelivery::OutlinePaths;

    let src_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="460" height="110" viewBox="0 0 460 110">
        <title>路径化真实验证</title>
        <desc>中文文楷与等宽字形转路径后无字体依赖</desc>
        <rect x="6" y="6" width="448" height="98" rx="8" fill="#F3EFE6" fill-opacity="0.92" stroke="#6D675D" stroke-width="1.5"/>
        <text x="20" y="50" font-family="LXGW WenKai" font-size="28" fill="#2A2723">霞墨微藏</text>
        <text x="20" y="84" font-family="JetBrains Mono" font-size="18" fill="#2D5F7E" fill-opacity="0.85">OutlinePaths 100%</text>
    </svg>"##;

    let (outlined, diags) = vector::deliver_standalone_svg(src_svg.as_bytes(), &outline_ctx)
        .expect("outline delivery succeeds");
    assert!(
        !outlined.contains("<text"),
        "outlined SVG must contain zero <text> elements: {outlined}"
    );
    assert!(outlined.contains("<path "));
    assert!(outlined.contains("<title>路径化真实验证</title>"));
    assert!(outlined.contains("<desc>中文文楷与等宽字形转路径后无字体依赖</desc>"));
    assert!(outlined.contains("viewBox=\"0 0 460 110\""));
    assert!(
        diags
            .iter()
            .any(|d| d.code == "svg_outline_paths_selection")
    );

    // Re-rasterize the outlined SVG inside a COMPLETELY EMPTY fontdb: glyphs must still draw!
    let empty_fonts = Arc::new(FrozenFontBundle::from_assets(
        Vec::new(),
        Vec::new(),
        Vec::new(),
        9,
        false,
    ));
    let empty_ctx = OffscreenContext::from_theme_and_fonts(&theme, &empty_fonts, 2.0, None, false);
    let rendered = vector::rasterize_rgba_with_context(outlined.as_bytes(), 920, 220, &empty_ctx)
        .expect("outlined SVG renders in empty fontdb");
    let dark_glyph_pixels = rendered
        .pixels()
        .filter(|p| p[3] > 180 && p[0] < 90 && p[1] < 90 && p[2] < 90)
        .count();
    assert!(
        dark_glyph_pixels > 500,
        "outlined SVG must render real dark glyph pixels even with empty fontdb, got {dark_glyph_pixels}"
    );
}

#[test]
fn frozen_math_measurement_and_reflectbox_respect_fontdb_and_generation_cache() {
    let catalog = Catalog::default();
    let isolated_fonts = Arc::new(FrozenFontBundle::from_catalog(
        &repo_root(),
        &catalog,
        &["wenkai.regular".to_owned()],
        10,
        false,
    ));
    let theme = vellum_theme_snapshot(false, &isolated_fonts);
    let ctx_gen10 = OffscreenContext::from_theme_and_fonts(
        &theme,
        &isolated_fonts,
        2.0,
        Some([0xFA, 0xF8, 0xF3, 0xFF]),
        false,
    );
    let formula = r"\text{霞墨说明}\; x^2 + \textcolor{red}{y} + \reflectbox{\text{倒影}}";

    let (hits0, misses0) = rich::math_fallback_cache_stats();
    let img_wenkai = rich::math_preview_with_context(formula, true, &ctx_gen10)
        .expect("mixed Chinese-English-reflectbox math renders with bundled wenkai");
    let (_hits1, misses1) = rich::math_fallback_cache_stats();
    assert!(
        misses1 > misses0,
        "first render under gen10 must measure fallback CJK chars"
    );

    // Repeating with the same generation hits the keyed fallback cache.
    let _ = rich::math_preview_with_context(formula, true, &ctx_gen10).unwrap();
    let (hits2, misses2) = rich::math_fallback_cache_stats();
    assert!(hits2 > hits0, "same font_hash + generation must hit cache");
    assert_eq!(misses2, misses1);

    // Bumping font_generation MUST miss cache rather than reusing stale metrics.
    let mut ctx_gen11 = ctx_gen10.clone();
    ctx_gen11.font_generation = 11;
    let _ = rich::math_preview_with_context(formula, true, &ctx_gen11).unwrap();
    let (_hits3, misses3) = rich::math_fallback_cache_stats();
    assert!(
        misses3 > misses2,
        "font_generation change must invalidate fallback metrics cache"
    );

    // Isolated bundled fontdb renders significantly more dark ink than an empty fontdb control
    // (because Chinese \text{...} and \reflectbox{\text{...}} come from bundled wenkai, not OS).
    let empty_fonts = Arc::new(FrozenFontBundle::from_assets(
        Vec::new(),
        Vec::new(),
        Vec::new(),
        10,
        false,
    ));
    let empty_ctx = OffscreenContext::from_theme_and_fonts(
        &theme,
        &empty_fonts,
        2.0,
        Some([0xFA, 0xF8, 0xF3, 0xFF]),
        false,
    );
    let img_empty = rich::math_preview_with_context(formula, true, &empty_ctx)
        .expect("math still produces KaTeX glyphs with empty fontdb");
    let dark_ink = |img: &image::RgbaImage| {
        img.pixels()
            .filter(|p| p[3] > 180 && p[0] < 100 && p[1] < 100 && p[2] < 100)
            .count()
    };
    assert!(
        dark_ink(&img_wenkai) > dark_ink(&img_empty) + 200,
        "bundled wenkai must draw CJK math & reflectbox glyphs without system font leak: wenkai={} empty={}",
        dark_ink(&img_wenkai),
        dark_ink(&img_empty)
    );
}

#[test]
fn strict_fonts_rejects_font_library_build_fallback_even_with_nonempty_assets() {
    let catalog = Catalog::default();
    let mut bundle = FrozenFontBundle::from_catalog(
        &repo_root(),
        &catalog,
        &["wenkai.regular".to_owned()],
        1,
        false,
    );
    assert!(!bundle.assets.is_empty());
    assert!(bundle.missing_asset_ids.is_empty());
    assert!(bundle.validate(true).is_ok());

    // Simulate a library-build failure fallback while raw assets remain non-empty.
    bundle.library_fallback_error = Some("simulated face mismatch".to_owned());
    let err = bundle
        .validate(true)
        .expect_err("strict mode must fail when font library fell back");
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("simulated face mismatch"));
    assert!(
        bundle.validate(false).is_ok(),
        "non-strict mode allows fallback"
    );
}

#[test]
#[ignore]
fn export_m5a_supplement_evidence() {
    let out_dir = repo_root()
        .join("target")
        .join("m5a-acceptance")
        .join("supplement");
    fs::create_dir_all(&out_dir).unwrap();

    let catalog = Catalog::default();
    let isolated_fonts = Arc::new(FrozenFontBundle::from_catalog(
        &repo_root(),
        &catalog,
        &["wenkai.regular".to_owned(), "jb.regular".to_owned()],
        1,
        false,
    ));
    let theme = vellum_theme_snapshot(false, &isolated_fonts);
    let mut outline_ctx = OffscreenContext::from_theme_and_fonts(
        &theme,
        &isolated_fonts,
        2.0,
        Some([0xFA, 0xF8, 0xF3, 0xFF]),
        false,
    );
    outline_ctx.svg_delivery = OffscreenSvgDelivery::OutlinePaths;

    let src_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="540" height="120" viewBox="0 0 540 120">
        <title>M5a 补充收尾 · 字形路径化对比</title>
        <desc>路径化前后 SVG 与空系统字体库渲染对比</desc>
        <rect x="8" y="8" width="524" height="104" rx="8" fill="#F3EFE6" stroke="#6D675D" stroke-width="1.5"/>
        <text x="24" y="54" font-family="LXGW WenKai" font-size="28" fill="#2A2723">霞墨微藏 · 矢量字形路径化</text>
        <text x="24" y="92" font-family="JetBrains Mono" font-size="18" fill="#2D5F7E" fill-opacity="0.88">OutlinePaths -> zero &lt;text&gt; nodes</text>
    </svg>"##;
    let (outlined_svg, _) =
        vector::deliver_standalone_svg(src_svg.as_bytes(), &outline_ctx).unwrap();

    fs::write(out_dir.join("before_text.svg"), src_svg.as_bytes()).unwrap();
    fs::write(out_dir.join("after_outlined.svg"), outlined_svg.as_bytes()).unwrap();

    let empty_fonts = Arc::new(FrozenFontBundle::from_assets(
        Vec::new(),
        Vec::new(),
        Vec::new(),
        1,
        false,
    ));
    let empty_ctx = OffscreenContext::from_theme_and_fonts(
        &theme,
        &empty_fonts,
        2.0,
        Some([0xFA, 0xF8, 0xF3, 0xFF]),
        false,
    );
    vector::rasterize_rgba_with_context(src_svg.as_bytes(), 1080, 240, &outline_ctx)
        .unwrap()
        .save(out_dir.join("before_rendered_with_wenkai.png"))
        .unwrap();
    vector::rasterize_rgba_with_context(outlined_svg.as_bytes(), 1080, 240, &empty_ctx)
        .unwrap()
        .save(out_dir.join("after_outlined_empty_fontdb.png"))
        .unwrap();

    let math_mixed = rich::math_preview_with_context(
        r"\text{霞墨公式：}\; E = mc^2 + \textcolor{red}{\alpha} + \reflectbox{\text{倒影}}",
        true,
        &outline_ctx,
    )
    .unwrap();
    math_mixed
        .save(out_dir.join("math_cjk_reflectbox_isolated_wenkai.png"))
        .unwrap();
}

#[test]
#[ignore]
fn export_m5a_acceptance_bundle() {
    let out_dir = repo_root()
        .join("target")
        .join("m5a-acceptance")
        .join("artifacts");
    fs::create_dir_all(&out_dir).unwrap();

    let catalog = Catalog::default();
    let isolated_fonts = Arc::new(FrozenFontBundle::from_catalog(
        &repo_root(),
        &catalog,
        &[
            "wenkai.regular".to_owned(),
            "jb.regular".to_owned(),
            "jb.italic".to_owned(),
            "jb.bold".to_owned(),
        ],
        1,
        false,
    ));
    let full_fonts = Arc::new(FrozenFontBundle::from_catalog(
        &repo_root(),
        &catalog,
        &[
            "wenkai.regular".to_owned(),
            "jb.regular".to_owned(),
            "jb.italic".to_owned(),
            "jb.bold".to_owned(),
        ],
        1,
        true,
    ));

    let light_theme = vellum_theme_snapshot(false, &isolated_fonts);
    let dark_theme = vellum_theme_snapshot(true, &isolated_fonts);

    let iso_ctx = OffscreenContext::from_theme_and_fonts(
        &light_theme,
        &isolated_fonts,
        2.0,
        Some([0xFA, 0xF8, 0xF3, 0xFF]),
        false,
    );
    let svg_text = r##"<svg xmlns="http://www.w3.org/2000/svg" width="560" height="120">
        <title>M5a 离线字体验证</title>
        <rect x="8" y="8" width="544" height="104" rx="8" fill="#F3EFE6" stroke="#D8D2C6" stroke-width="1.5"/>
        <text x="24" y="54" font-family="LXGW WenKai" font-size="28" fill="#2A2723">霞墨微藏 · 离线字库离屏渲染</text>
        <text x="24" y="92" font-family="JetBrains Mono" font-size="18" fill="#2D5F7E">strict_fonts = false / empty system fontdb</text>
    </svg>"##;
    let svg_img =
        vector::rasterize_rgba_with_context(svg_text.as_bytes(), 1120, 240, &iso_ctx).unwrap();
    svg_img
        .save(out_dir.join("svg_isolated_wenkai.png"))
        .unwrap();

    let alpha_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="240" height="120">
        <rect x="16" y="16" width="120" height="88" rx="10" fill="#1F6FEB" fill-opacity="0.55"/>
        <circle cx="150" cy="60" r="42" fill="#D1242F" fill-opacity="0.6"/>
    </svg>"##;
    let transparent_ctx =
        OffscreenContext::from_theme_and_fonts(&light_theme, &isolated_fonts, 2.0, None, false);
    vector::rasterize_rgba_with_context(alpha_svg.as_bytes(), 480, 240, &transparent_ctx)
        .unwrap()
        .save(out_dir.join("svg_alpha_transparent.png"))
        .unwrap();
    vector::rasterize_rgba_with_context(alpha_svg.as_bytes(), 480, 240, &iso_ctx)
        .unwrap()
        .save(out_dir.join("svg_alpha_on_vellum_bg.png"))
        .unwrap();

    let mermaid_src = "flowchart LR\nA[\"需求冻结 $$E = \\textcolor{red}{m}c^2$$\"] --> B[字体校验]\nB --> C[离屏渲染]\nC --> D[导出交付]";
    let light_diag_ctx = OffscreenContext::from_theme_and_fonts(
        &light_theme,
        &isolated_fonts,
        2.0,
        Some([0xFA, 0xF8, 0xF3, 0xFF]),
        false,
    );
    let dark_diag_ctx = OffscreenContext::from_theme_and_fonts(
        &dark_theme,
        &isolated_fonts,
        2.0,
        Some([0x1E, 0x20, 0x1E, 0xFF]),
        false,
    );
    let (light_m, _) = rich::diagram_preview_with_context(mermaid_src, &light_diag_ctx).unwrap();
    light_m
        .save(out_dir.join("mermaid_vellum_light.png"))
        .unwrap();
    let (dark_m, _) = rich::diagram_preview_with_context(mermaid_src, &dark_diag_ctx).unwrap();
    dark_m
        .save(out_dir.join("mermaid_vellum_dark.png"))
        .unwrap();

    let math_dark = rich::math_preview_with_context(
        r"\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2} + \textcolor{red}{\delta} + \textcolor{black}{0}",
        true,
        &dark_diag_ctx,
    )
    .unwrap();
    math_dark
        .save(out_dir.join("math_vellum_dark.png"))
        .unwrap();

    // Generate real HTML, PlainHTML, and PDF artifacts via the frozen M5a ExportContext entry points.
    let doc = "# Papyrus M5a 冻结导出契约验证\n\n\
        本样本验证 `ExportPresentation`、`ExportContext` 与离屏渲染复用。\n\n\
        行内公式：$a^2 + \\textcolor{red}{b}^2 = c^2$。\n\n\
        ```mermaid\nflowchart LR\nA[冻结快照] --> B[字体库校验]\nB --> C[安全导出]\n```\n";

    let settings = ExportSettings::default();
    let html_ctx = ExportContext::new(ExportContextParams {
        document_version: 1,
        content_id: 101,
        source: Arc::<str>::from(doc),
        document_path: None,
        dialect: DialectOptions::default(),
        format: ExportFormat::Html,
        presentation: ExportPresentation::resolve(
            ExportFormat::Html,
            &ExportOverrides::default(),
            &settings,
            "Vellum",
        ),
        export_settings: settings.clone(),
        theme: vellum_theme_snapshot(false, &full_fonts),
        fonts: full_fonts.clone(),
        extra_diagnostics: Vec::new(),
    });
    let html = export::html_with_context(&html_ctx).unwrap();
    fs::write(out_dir.join("export_vellum_html.html"), html.as_bytes()).unwrap();

    let plain_ctx = ExportContext::new(ExportContextParams {
        document_version: 1,
        content_id: 102,
        source: Arc::<str>::from(doc),
        document_path: None,
        dialect: DialectOptions::default(),
        format: ExportFormat::PlainHtml,
        presentation: ExportPresentation::resolve(
            ExportFormat::PlainHtml,
            &ExportOverrides::default(),
            &settings,
            "Vellum",
        ),
        export_settings: settings.clone(),
        theme: vellum_theme_snapshot(false, &full_fonts),
        fonts: full_fonts.clone(),
        extra_diagnostics: Vec::new(),
    });
    let plain = export::html_with_context(&plain_ctx).unwrap();
    fs::write(out_dir.join("export_plain.html"), plain.as_bytes()).unwrap();

    let cancel = AtomicBool::new(false);
    let pdf_path = out_dir.join("export_vellum_pdf.pdf");
    let _ = fs::remove_file(&pdf_path);
    let pdf_ctx = ExportContext::new(ExportContextParams {
        document_version: 1,
        content_id: 103,
        source: Arc::<str>::from(doc),
        document_path: None,
        dialect: DialectOptions::default(),
        format: ExportFormat::Pdf,
        presentation: ExportPresentation::resolve(
            ExportFormat::Pdf,
            &ExportOverrides::default(),
            &settings,
            "Vellum",
        ),
        export_settings: settings.clone(),
        theme: vellum_theme_snapshot(false, &full_fonts),
        fonts: full_fonts.clone(),
        extra_diagnostics: Vec::new(),
    });
    pdf::export_with_context_cancellable(&pdf_ctx, &pdf_path, &cancel, |_, _| {}).unwrap();

    let classic_pdf_path = out_dir.join("export_legacy_classic_pdf.pdf");
    let _ = fs::remove_file(&classic_pdf_path);
    let mut classic_settings = settings;
    classic_settings.pdf_theme = "classic".to_owned();
    classic_settings.pdf_style = ExportStyleSetting::ExistingPreset {
        preset: "classic".to_owned(),
    };
    let classic_ctx = ExportContext::new(ExportContextParams {
        document_version: 1,
        content_id: 104,
        source: Arc::<str>::from(doc),
        document_path: None,
        dialect: DialectOptions::default(),
        format: ExportFormat::Pdf,
        presentation: ExportPresentation::resolve(
            ExportFormat::Pdf,
            &ExportOverrides::default(),
            &classic_settings,
            "github",
        ),
        export_settings: classic_settings,
        theme: Arc::new(ExportThemeSnapshot::fallback(false)),
        fonts: Arc::new(FrozenFontBundle::system_only(0)),
        extra_diagnostics: Vec::new(),
    });
    assert_eq!(
        classic_ctx.effective_pdf_options().theme,
        PdfThemeId::Classic
    );
    pdf::export_with_context_cancellable(&classic_ctx, &classic_pdf_path, &cancel, |_, _| {})
        .unwrap();
}
