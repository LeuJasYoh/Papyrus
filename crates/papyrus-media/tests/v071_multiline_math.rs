// Copyright (c) 2026 LeuJasYoh and Papyrus contributors
// SPDX-License-Identifier: MIT

//! End-to-end HTML & PDF export regressions (plus acceptance artifact generator)
//! for Papyrus v0.7.1 multiline display-math parsing with standalone `=` lines.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use papyrus_config::{DialectOptions, ExportSettings};
use papyrus_media::diagram::DiagramPalette;
use papyrus_media::export::export_html_to_path;
use papyrus_media::font_assets::Catalog;
use papyrus_media::pdf::export_with_context_report_cancellable;
use papyrus_media::render_snapshot::{
    ExportColor, ExportContext, ExportContextParams, ExportFormat, ExportOverrides,
    ExportPaperPattern, ExportPresentation, ExportStyleMode, ExportThemeSnapshot, FrozenFontBundle,
    HtmlDelivery, diagram_font_spec_from_frozen,
};
use papyrus_media::render_style::{RenderStyle, color_from_rgb_u8};

const USER_REPRO_MULTILINE: &str = concat!(
    "$$\n",
    "\\begin{pmatrix}\n",
    "\\cos\\theta & -\\sin\\theta \\\\\n",
    "\\sin\\theta & \\cos\\theta\n",
    "\\end{pmatrix}\n",
    "\\begin{pmatrix}x\\\\y\\end{pmatrix}\n",
    "=\n",
    "\\begin{pmatrix}x'\\\\y'\\end{pmatrix}\n",
    "$$\n",
);

const USER_REPRO_SINGLE_LINE: &str = "$$\\begin{pmatrix}\\cos\\theta & -\\sin\\theta \\\\ \\sin\\theta & \\cos\\theta\\end{pmatrix}\\begin{pmatrix}x\\\\y\\end{pmatrix} = \\begin{pmatrix}x'\\\\y'\\end{pmatrix}$$\n";

fn sample_document() -> String {
    format!(
        concat!(
            "普通 Setext 一级标题\n",
            "===\n\n",
            "以下为旋转矩阵的多行块级公式（含独立 `=` 行），应正常渲染为数学公式而非蓝色大字标题：\n\n",
            "{}\n",
            "单行等价形式对比：\n\n",
            "{}\n",
            "二级 Setext 标题\n",
            "---\n\n",
            "正文含行内公式 $R(\\theta)^T R(\\theta) = I$，以及带中文说明的公式：\n\n",
            "$$\n",
            "\\text{{旋转变换}}\n",
            "=\n",
            "\\begin{{pmatrix}}x'\\\\y'\\end{{pmatrix}}\n",
            "$$\n",
        ),
        USER_REPRO_MULTILINE, USER_REPRO_SINGLE_LINE
    )
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crate parent")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn load_vellum_fonts() -> Arc<FrozenFontBundle> {
    let root = repo_root();
    let catalog = Catalog::default();
    let required = vec![
        "wenkai.regular".to_owned(),
        "jb.regular".to_owned(),
        "jb.italic".to_owned(),
        "jb.bold".to_owned(),
    ];
    let bundle = FrozenFontBundle::from_catalog(&root, &catalog, &required, 1, false);
    assert!(
        bundle.missing_asset_ids.is_empty(),
        "missing bundled fonts: {:?}",
        bundle.missing_asset_ids
    );
    Arc::new(bundle)
}

fn vellum_theme_snapshot(dark: bool, fonts: &FrozenFontBundle) -> Arc<ExportThemeSnapshot> {
    let mut base = ExportThemeSnapshot::fallback(dark);
    base.id = "Vellum".to_owned();
    base.name = "Vellum".to_owned();
    base.is_dark = dark;
    base.is_legacy_preset = false;
    if dark {
        base.paper.background = ExportColor::rgb(0x1E, 0x20, 0x1E);
        base.paper.surface = ExportColor::rgb(0x28, 0x30, 0x2F);
        base.paper.code = ExportColor::rgb(0x30, 0x38, 0x37);
        base.ink.body = ExportColor::rgb(0xDE, 0xDF, 0xD5);
        base.ink.heading = ExportColor::rgb(0x94, 0xC9, 0xE3);
        base.ink.math = ExportColor::rgb(0xDE, 0xDF, 0xD5);
    } else {
        base.paper.background = ExportColor::rgb(0xFA, 0xF8, 0xF3);
        base.paper.surface = ExportColor::rgb(0xF2, 0xF0, 0xE9);
        base.paper.code = ExportColor::rgb(0xEF, 0xED, 0xE6);
        base.ink.body = ExportColor::rgb(0x30, 0x36, 0x32);
        base.ink.heading = ExportColor::rgb(0x28, 0x57, 0x75);
        base.ink.math = ExportColor::rgb(0x30, 0x36, 0x32);
    }
    base.paper.pattern = ExportPaperPattern::Plain;
    base.body_role.face_ids = vec!["wenkai.regular".to_owned()];
    base.body_role.families = vec!["LXGW WenKai".to_owned(), "Microsoft YaHei".to_owned()];
    base.body_role.size_px = 17.0;
    base.body_role.line_height = 1.8;
    base.code_role.face_ids = vec![
        "jb.regular".to_owned(),
        "jb.italic".to_owned(),
        "jb.bold".to_owned(),
    ];
    base.code_role.families = vec!["JetBrains Mono".to_owned(), "Consolas".to_owned()];
    base.code_role.size_px = 15.0;
    base.diagram_role.face_ids = vec!["wenkai.regular".to_owned()];
    base.diagram_role.families = vec!["LXGW WenKai".to_owned(), "Microsoft YaHei".to_owned()];
    base.diagram_role.size_px = 16.0;

    let palette = if dark {
        DiagramPalette {
            dark: true,
            paper: color_from_rgb_u8(0x1E, 0x20, 0x1E, 0xFF),
            surface: color_from_rgb_u8(0x28, 0x30, 0x2F, 0xFF),
            canvas_border: color_from_rgb_u8(0xA8, 0xBB, 0xB4, 0xFF),
            diagram_fill: color_from_rgb_u8(0x30, 0x38, 0x37, 0xFF),
            diagram_line: color_from_rgb_u8(0x94, 0xC9, 0xE3, 0xFF),
            diagram_text: color_from_rgb_u8(0xDE, 0xDF, 0xD5, 0xFF),
            text_secondary: color_from_rgb_u8(0xAB, 0xB4, 0xAC, 0xFF),
            text_muted: color_from_rgb_u8(0x8C, 0x91, 0x85, 0xFF),
            accent: color_from_rgb_u8(0x94, 0xC9, 0xE3, 0xFF),
            annotation: color_from_rgb_u8(0xEC, 0xA7, 0x8B, 0xFF),
            stroke_version: 1,
        }
    } else {
        DiagramPalette {
            dark: false,
            paper: color_from_rgb_u8(0xFA, 0xF8, 0xF3, 0xFF),
            surface: color_from_rgb_u8(0xF2, 0xF0, 0xE9, 0xFF),
            canvas_border: color_from_rgb_u8(0x52, 0x64, 0x5E, 0xFF),
            diagram_fill: color_from_rgb_u8(0xEF, 0xED, 0xE6, 0xFF),
            diagram_line: color_from_rgb_u8(0x28, 0x57, 0x75, 0xFF),
            diagram_text: color_from_rgb_u8(0x30, 0x36, 0x32, 0xFF),
            text_secondary: color_from_rgb_u8(0x60, 0x64, 0x5F, 0xFF),
            text_muted: color_from_rgb_u8(0x7D, 0x76, 0x6B, 0xFF),
            accent: color_from_rgb_u8(0x28, 0x57, 0x75, 0xFF),
            annotation: color_from_rgb_u8(0x98, 0x4B, 0x36, 0xFF),
            stroke_version: 1,
        }
    };
    let font_spec = diagram_font_spec_from_frozen(&base.diagram_role, fonts);
    base.diagram_style = RenderStyle::new(dark, "Vellum", palette, font_spec);
    base.math_default_ink = base.ink.math.to_rgba_f32();
    base.inline_math_default_ink = base.ink.body.to_rgba_f32();
    base.font_generation = fonts.generation;
    Arc::new(base)
}

fn build_context(
    source: &str,
    format: ExportFormat,
    dark: bool,
    fonts: Arc<FrozenFontBundle>,
) -> ExportContext {
    let theme = vellum_theme_snapshot(dark, &fonts);
    let style_mode = if dark {
        ExportStyleMode::FollowDocument
    } else if format == ExportFormat::Pdf {
        ExportStyleMode::PrintLight
    } else {
        ExportStyleMode::FollowDocument
    };
    let settings = ExportSettings::default();
    let presentation = ExportPresentation::resolve(
        format,
        &ExportOverrides {
            style: Some(style_mode),
            html_delivery: (format == ExportFormat::Html).then_some(HtmlDelivery::SingleFile),
            paper_pattern: Some(false),
            ..Default::default()
        },
        &settings,
        &theme.id,
    );
    ExportContext::new(ExportContextParams {
        document_version: 1,
        content_id: 1,
        source: Arc::from(source),
        document_path: None,
        dialect: DialectOptions::default(),
        format,
        presentation,
        export_settings: settings,
        theme,
        fonts,
        extra_diagnostics: Vec::new(),
    })
}

#[test]
fn multiline_matrix_formula_exports_cleanly_to_html_and_pdf() {
    let md = sample_document();
    let fonts = load_vellum_fonts();
    let cancel = AtomicBool::new(false);

    let tmp = std::env::temp_dir().join(format!("papyrus-v071-math-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    // 1. HTML export (Light & Dark)
    for (label, dark) in [("light", false), ("dark", true)] {
        let html_path = tmp.join(format!("matrix-{label}.html"));
        let ctx = build_context(&md, ExportFormat::Html, dark, Arc::clone(&fonts));
        let report = export_html_to_path(&ctx, &html_path, &cancel).expect("html export");
        assert!(report.html_bytes > 0);
        let html = fs::read_to_string(&html_path).expect("read exported html");

        // Must have exactly 1 <h1> ("普通 Setext 一级标题") and 1 <h2> ("二级 Setext 标题"),
        // NEVER a bogus <h1> containing `$$` or `\begin{pmatrix}`!
        assert_eq!(
            html.matches("<h1").count(),
            1,
            "{label}: expected exactly 1 <h1>, got {}",
            html.matches("<h1").count()
        );
        assert_eq!(html.matches("<h2").count(), 1, "{label}: expected 1 <h2>");
        assert!(html.contains("普通 Setext 一级标题"));
        assert!(html.contains("二级 Setext 标题"));
        assert!(
            !html.contains("$$"),
            "{label}: raw `$$` delimiter leaked into exported HTML!"
        );
        // Must contain all 4 rendered math images (3 display math blocks + 1 inline math),
        // with zero raw LaTeX text outside `<img ... alt="...">` attributes.
        assert_eq!(
            html.matches("class=\"papyrus-math\"").count(),
            4,
            "{label}: expected 4 rendered papyrus-math images"
        );
        let mut outside_tags = String::with_capacity(html.len());
        let mut in_tag = false;
        for ch in html.chars() {
            match ch {
                '<' => in_tag = true,
                '>' => in_tag = false,
                _ if !in_tag => outside_tags.push(ch),
                _ => {}
            }
        }
        assert!(
            !outside_tags.contains("\\begin{pmatrix}"),
            "{label}: raw LaTeX `\\begin{{pmatrix}}` leaked into visible HTML text!"
        );
        assert!(
            !outside_tags.contains("\\cos\\theta"),
            "{label}: raw LaTeX `\\cos\\theta` leaked into visible HTML text!"
        );
    }

    // 2. PDF export (Light & Dark)
    for (label, dark) in [("light", false), ("dark", true)] {
        let pdf_path = tmp.join(format!("matrix-{label}.pdf"));
        let ctx = build_context(&md, ExportFormat::Pdf, dark, Arc::clone(&fonts));
        let report = export_with_context_report_cancellable(&ctx, &pdf_path, &cancel, |_, _| {})
            .expect("pdf export");
        assert!(report.page_count >= 1);
        let pdf_bytes = fs::read(&pdf_path).expect("read exported pdf");
        assert!(pdf_bytes.starts_with(b"%PDF-1.4"));
        assert!(pdf_bytes.len() > 4096, "{label}: PDF unexpectedly small");
    }

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
#[ignore = "acceptance artifact generator for target/v071-math-acceptance/exports"]
fn generate_v071_math_acceptance_exports() {
    let md = sample_document();
    let fonts = load_vellum_fonts();
    let cancel = AtomicBool::new(false);
    let out_dir = repo_root().join("target/v071-math-acceptance/exports");
    let _ = fs::remove_dir_all(&out_dir);
    fs::create_dir_all(&out_dir).unwrap();
    fs::write(out_dir.join("repro.md"), &md).unwrap();

    for (label, dark) in [("vellum-light", false), ("vellum-dark", true)] {
        let html_path = out_dir.join(format!("matrix-{label}.html"));
        let ctx_html = build_context(&md, ExportFormat::Html, dark, Arc::clone(&fonts));
        export_html_to_path(&ctx_html, &html_path, &cancel).expect("html acceptance export");

        let pdf_path = out_dir.join(format!("matrix-{label}.pdf"));
        let ctx_pdf = build_context(&md, ExportFormat::Pdf, dark, Arc::clone(&fonts));
        let report =
            export_with_context_report_cancellable(&ctx_pdf, &pdf_path, &cancel, |_, _| {})
                .expect("pdf acceptance export");
        eprintln!(
            "GENERATED {label}: html={} pdf={} pages={}",
            html_path.display(),
            pdf_path.display(),
            report.page_count
        );
    }
}
