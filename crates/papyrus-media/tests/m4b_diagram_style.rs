use papyrus_media::diagram::{
    self, DiagramPalette, DiagramTheme, Primitive, cache_stats, layout_scene_auto_with_style,
    render_svg_auto_with_style, render_svg_with_math_and_style,
};
use papyrus_media::render_style::{
    DiagramFontSpec, DiagramPipeline, RenderStyle, color_from_rgb_u8, contrast_ratio,
};
use papyrus_media::rich;

fn hex(rgb: u32) -> papyrus_media::diagram::Color {
    color_from_rgb_u8(
        ((rgb >> 16) & 0xff) as u8,
        ((rgb >> 8) & 0xff) as u8,
        (rgb & 0xff) as u8,
        255,
    )
}

fn vellum_light_style() -> RenderStyle {
    RenderStyle::new(
        false,
        "Vellum",
        DiagramPalette {
            dark: false,
            paper: hex(0xF8F6F0),
            surface: hex(0xF2F0E9),
            canvas_border: hex(0x52645E),
            diagram_fill: hex(0xEFEDE6),
            diagram_line: hex(0x285775),
            diagram_text: hex(0x303632),
            text_secondary: hex(0x60645F),
            text_muted: hex(0x60645F),
            accent: hex(0x285775),
            annotation: hex(0x984B36),
            stroke_version: 1,
        },
        DiagramFontSpec {
            primary_family: "Segoe UI".into(),
            fallbacks: vec!["Microsoft YaHei".into()],
            size_px: 16.0,
            weight: 400,
            line_height: 1.5,
            font_generation: 1,
            extra_fonts: Vec::new(),
        },
    )
}

fn vellum_dark_style() -> RenderStyle {
    RenderStyle::new(
        true,
        "Vellum",
        DiagramPalette {
            dark: true,
            paper: hex(0x202626),
            surface: hex(0x28302F),
            canvas_border: hex(0xA8BBB4),
            diagram_fill: hex(0x303837),
            diagram_line: hex(0x94C9E3),
            diagram_text: hex(0xDEDFD5),
            text_secondary: hex(0xABB4AC),
            text_muted: hex(0xABB4AC),
            accent: hex(0x94C9E3),
            annotation: hex(0xECA78B),
            stroke_version: 1,
        },
        DiagramFontSpec {
            primary_family: "Segoe UI".into(),
            fallbacks: vec!["Microsoft YaHei".into()],
            size_px: 16.0,
            weight: 400,
            line_height: 1.5,
            font_generation: 1,
            extra_fonts: Vec::new(),
        },
    )
}

fn github_light_style() -> RenderStyle {
    RenderStyle::new(
        false,
        "github",
        DiagramPalette {
            dark: false,
            paper: hex(0xFFFFFF),
            surface: hex(0xFAFAFA),
            canvas_border: hex(0xE7E7E7),
            diagram_fill: hex(0xF8F8F8),
            diagram_line: hex(0x4183C4),
            diagram_text: hex(0x333333),
            text_secondary: hex(0x777777),
            text_muted: hex(0x777777),
            accent: hex(0x4183C4),
            annotation: hex(0xCF222E),
            stroke_version: 1,
        },
        DiagramFontSpec {
            primary_family: "Segoe UI".into(),
            fallbacks: vec!["Microsoft YaHei".into()],
            size_px: 16.0,
            weight: 400,
            line_height: 1.6,
            font_generation: 1,
            extra_fonts: Vec::new(),
        },
    )
}

fn tex_dark_style() -> RenderStyle {
    RenderStyle::new(
        true,
        "papyrus-tex-nd",
        DiagramPalette {
            dark: true,
            paper: hex(0x282828),
            surface: hex(0x323232),
            canvas_border: hex(0xB4B4B4),
            diagram_fill: hex(0x323232),
            diagram_line: hex(0x808080),
            diagram_text: hex(0xB4B4B4),
            text_secondary: hex(0x808080),
            text_muted: hex(0x808080),
            accent: hex(0xC8C8C8),
            annotation: hex(0xF85149),
            stroke_version: 1,
        },
        DiagramFontSpec {
            primary_family: "Times New Roman".into(),
            fallbacks: vec!["Microsoft YaHei".into()],
            size_px: 16.1,
            weight: 400,
            line_height: 1.618,
            font_generation: 1,
            extra_fonts: Vec::new(),
        },
    )
}

#[test]
fn palette_roles_meet_contrast_floor_across_all_themes() {
    for style in [
        vellum_light_style(),
        vellum_dark_style(),
        github_light_style(),
        tex_dark_style(),
    ] {
        let theme = DiagramTheme::from_palette(style.palette);
        assert!(
            contrast_ratio(theme.text, theme.card_fill) >= 4.5,
            "{}: text on card_fill < 4.5",
            style.theme_id
        );
        assert!(
            contrast_ratio(theme.text, theme.canvas_bg) >= 4.5,
            "{}: text on canvas_bg < 4.5",
            style.theme_id
        );
        assert!(
            contrast_ratio(theme.edge_label_text, theme.edge_label_bg) >= 4.5,
            "{}: edge_label_text < 4.5",
            style.theme_id
        );
        assert_eq!(theme.canvas_bg.svg(), style.palette.paper.svg());
    }

    // Even a deliberately low-contrast dark palette auto-corrects default label ink to >= 4.5:1.
    let bad_dark = DiagramPalette {
        dark: true,
        paper: hex(0x1E1E1E),
        surface: hex(0x252525),
        canvas_border: hex(0x333333),
        diagram_fill: hex(0x2A2A2A),
        diagram_line: hex(0x323232),
        diagram_text: hex(0x3A3A3A),
        text_secondary: hex(0x404040),
        text_muted: hex(0x404040),
        accent: hex(0x383838),
        annotation: hex(0x444444),
        stroke_version: 1,
    };
    let repaired = DiagramTheme::from_palette(bad_dark);
    assert!(contrast_ratio(repaired.text, repaired.card_fill) >= 4.5);
    assert!(contrast_ratio(repaired.text, repaired.canvas_bg) >= 4.5);
}

#[test]
fn theme_priority_distinguishes_absent_from_explicit_default_and_forest() {
    let vl = vellum_light_style();
    let vd = vellum_dark_style();
    let plain = "flowchart LR\n  A[开始] --> B[结束]\n";
    let explicit_default =
        "%%{init: {'theme': 'default'}}%%\nflowchart LR\n  A[开始] --> B[结束]\n";
    let explicit_forest =
        "---\nconfig:\n  theme: forest\n---\nflowchart LR\n  A[开始] --> B[结束]\n";
    let zenuml = "zenuml\n  Writer->Editor.save()\n";

    // No declared theme -> Native pipeline with document Vellum Dark colors.
    let native_dark = rich::diagram_svg_with_style(plain, &vd).expect("native dark");
    assert_eq!(native_dark.pipeline, DiagramPipeline::Native);
    assert_eq!(native_dark.explicit_theme, None);
    let lower_nd = native_dark.svg.to_ascii_lowercase();
    assert!(lower_nd.contains("#202626"), "must use Vellum dark paper");
    assert!(lower_nd.contains("#94c9e3"), "must use Vellum dark line");

    // Explicit `default` MUST NOT be conflated with absent theme!
    let def_on_dark =
        rich::diagram_svg_with_style(explicit_default, &vd).expect("explicit default");
    assert_eq!(def_on_dark.pipeline, DiagramPipeline::Merman);
    assert_eq!(def_on_dark.explicit_theme.as_deref(), Some("default"));
    assert!(
        def_on_dark
            .diagnostics
            .iter()
            .any(|d| d.code == "explicit_theme_preserved")
    );
    assert!(
        !def_on_dark.svg.to_ascii_lowercase().contains("#202626"),
        "explicit default must not adopt Vellum dark canvas"
    );

    // Explicit `forest` preserves its theme and warns when conflicting with dark paper.
    let forest_dark = rich::diagram_svg_with_style(explicit_forest, &vd).expect("explicit forest");
    assert_eq!(forest_dark.pipeline, DiagramPipeline::Merman);
    assert_eq!(forest_dark.explicit_theme.as_deref(), Some("forest"));
    assert!(
        forest_dark
            .diagnostics
            .iter()
            .any(|d| d.code == "explicit_theme_preserved")
    );

    // ZenUML reports fixed-palette limitation and adds safe light backing on dark paper.
    let zen_dark = rich::diagram_svg_with_style(zenuml, &vd).expect("zenuml dark");
    assert_eq!(zen_dark.pipeline, DiagramPipeline::Merman);
    assert!(
        zen_dark
            .diagnostics
            .iter()
            .any(|d| d.code == "merman_fixed_palette")
    );
    assert!(zen_dark.svg.to_ascii_lowercase().contains("#faf9f6"));

    // Explicit `default` on light vs absent on light take distinct pipelines.
    let native_light = rich::diagram_svg_with_style(plain, &vl).expect("native light");
    let def_light = rich::diagram_svg_with_style(explicit_default, &vl).expect("def light");
    assert_eq!(native_light.pipeline, DiagramPipeline::Native);
    assert_eq!(def_light.pipeline, DiagramPipeline::Merman);
}

#[test]
fn author_explicit_styles_and_low_contrast_diagnostics_are_preserved() {
    let vl = vellum_light_style();
    let src = "flowchart TD\n  A[自定义] --> B[默认]\n  classDef warn fill:#222222,stroke:#111111,color:#333333\n  class A warn\n";
    let out = rich::diagram_svg_with_style(src, &vl).expect("styled flowchart");
    assert_eq!(out.pipeline, DiagramPipeline::Native);
    assert!(
        out.diagnostics
            .iter()
            .any(|d| d.code == "author_color_low_contrast"),
        "expected low contrast diagnostic, got {:?}",
        out.diagnostics
    );
    let lower = out.svg.to_ascii_lowercase();
    assert!(
        lower.contains("#222222") && lower.contains("#333333"),
        "author explicit fill/text must not be forcibly overwritten"
    );
}

#[test]
fn embedded_math_preserves_m4a_color_origin_on_dark_and_light_styles() {
    let vd = vellum_dark_style();
    let vl = vellum_light_style();
    let math_chart = "flowchart LR\n  A[\"$$a + \\textcolor{red}{b} + \\textcolor{black}{c}$$\"] --> B[\"$$\\frac{x}{y}$$\"]\n";

    // NativeMathFallback path: verify default ink follows Vellum diagramText while explicit colors survive.
    let dark_svg =
        render_svg_with_math_and_style(math_chart, 700.0, &vd).expect("math fallback dark");
    let light_svg =
        render_svg_with_math_and_style(math_chart, 700.0, &vl).expect("math fallback light");
    let has_color = |svg: &str, hex: &str, rgb: &str| {
        let lower = svg.to_ascii_lowercase().replace(' ', "");
        lower.contains(hex) || lower.contains(rgb)
    };
    assert!(
        has_color(&dark_svg, "#dedfd5", "rgb(222,223,213)"),
        "expected Vellum dark diagramText ink in math fallback SVG"
    );
    assert!(
        has_color(&light_svg, "#303632", "rgb(48,54,50)"),
        "expected Vellum light diagramText ink in math fallback SVG"
    );
    assert!(
        has_color(&dark_svg, "#ff0000", "rgb(255,0,0)"),
        "expected explicit red color preserved in math fallback SVG"
    );
    assert!(
        has_color(&dark_svg, "#000000", "rgb(0,0,0)"),
        "expected explicit black color preserved in math fallback SVG"
    );

    // Merman path: verify embedded math routes to Merman and renders cleanly in both modes.
    let merman_dark = rich::diagram_svg_with_style(math_chart, &vd).expect("merman math dark");
    assert_eq!(merman_dark.pipeline, DiagramPipeline::Merman);
    assert!(merman_dark.svg.to_ascii_lowercase().contains("#202626"));
}

#[test]
fn multilingual_labels_measure_and_layout_without_overlap() {
    let vd = vellum_dark_style();
    let src = "flowchart TB\n  A[中文实验] --> B[ภาษาไทยดี]\n  A --> C[測定結果]\n  B --> D[LongEnglishIdentifierForWrapping]\n  C --> D\n";
    let scene = layout_scene_auto_with_style(src, &vd).expect("multilingual scene");
    assert_eq!(scene.metrics.node_overlaps, 0);
    assert!(!scene.metrics.horizontal_overflow);
    let text: String = scene
        .primitives
        .iter()
        .filter_map(|p| match p {
            Primitive::Text(span) => Some(span.text.as_str()),
            _ => None,
        })
        .collect();
    for needle in ["中文实验", "ภาษาไทย", "測定結果", "LongEnglishIdentifier"]
    {
        assert!(text.contains(needle), "missing {needle} in {text}");
    }
}

#[test]
fn three_layer_cache_reuses_parse_and_isolates_palettes_and_fonts() {
    let src = "flowchart TD\n  A[缓存起点] --> B[缓存终点]\n";
    let vl = vellum_light_style();
    let vd = vellum_dark_style();
    let gh = github_light_style();

    let s0 = cache_stats();
    let light_1 = render_svg_auto_with_style(src, &vl).expect("light 1");
    let s1 = cache_stats();
    assert!(s1.parse_misses > s0.parse_misses);
    assert!(s1.layout_misses > s0.layout_misses);

    // Same source, different theme -> parse HIT, layout MISS (distinct palette_hash!).
    let dark_1 = render_svg_auto_with_style(src, &vd).expect("dark 1");
    let s2 = cache_stats();
    assert!(
        s2.parse_hits > s1.parse_hits,
        "parse cache must be reused across themes"
    );
    assert!(
        s2.layout_misses > s1.layout_misses,
        "layout cache must NOT reuse colored scene across themes"
    );
    assert_ne!(light_1, dark_1);

    // Repeat Light -> layout HIT and byte-identical SVG (Light -> Dark -> Light stability!).
    let light_2 = render_svg_auto_with_style(src, &vl).expect("light 2");
    let s3 = cache_stats();
    assert!(s3.layout_hits > s2.layout_hits);
    assert_eq!(light_1, light_2);

    // Third simultaneous window theme (GitHub) stays strictly isolated.
    let gh_1 = render_svg_auto_with_style(src, &gh).expect("github 1");
    assert!(gh_1.to_ascii_lowercase().contains("#4183c4"));
    assert!(light_2.to_ascii_lowercase().contains("#285775"));
    assert!(dark_1.to_ascii_lowercase().contains("#94c9e3"));

    // Different font generation -> layout cache MISS.
    let mut vl_font2 = vl.clone();
    vl_font2.font.font_generation = 99;
    vl_font2.font_hash = vl_font2.font.hash();
    assert_ne!(vl_font2.font_hash, vl.font_hash);
    let _ = render_svg_auto_with_style(src, &vl_font2).expect("font gen 99");
    let s4 = cache_stats();
    assert!(
        s4.layout_misses > s3.layout_misses,
        "font generation change must invalidate layout cache"
    );
}

#[test]
fn sequence_and_pie_follow_document_palette_on_dark_and_light() {
    let vd = vellum_dark_style();
    let seq = "sequenceDiagram\n  participant A as 作者\n  participant B as 磁盘\n  A->>B: 保存\n  B-->>A: 完成\n";
    let pie = "pie showData\n  \"草稿\" : 3\n  \"定稿\" : 7\n";
    let seq_svg = rich::diagram_svg_with_style(seq, &vd).expect("seq dark");
    let pie_svg = rich::diagram_svg_with_style(pie, &vd).expect("pie dark");
    assert_eq!(seq_svg.pipeline, DiagramPipeline::Native);
    assert_eq!(pie_svg.pipeline, DiagramPipeline::Native);
    assert!(seq_svg.svg.to_ascii_lowercase().contains("#202626"));
    assert!(pie_svg.svg.to_ascii_lowercase().contains("#202626"));
    assert!(diagram::render_svg_auto_with_style(seq, &vd).is_some());
}

#[test]
fn merman_invokes_host_opentype_measurer_on_multilingual_and_math_labels() {
    // Use an explicit preset header so ALL labels genuinely flow through Merman (never Native).
    let src = concat!(
        "---\nconfig:\n  theme: default\n---\n",
        "flowchart TB\n",
        "  A[中文实验] --> B[ภาษาไทยดี]\n",
        "  A --> C[測定結果]\n",
        "  B --> D[LongEnglishIdentifierForWrapping]\n",
        "  C --> D\n",
        "  style D fill:#e8f1fb,stroke:#2b6cb0,color:#1a365d\n",
    );
    let math_src = concat!(
        "flowchart LR\n",
        "  M1[\"$$a + \\textcolor{red}{b} + \\textcolor{black}{c}$$\"] --> M2[日本語ไทย]\n",
    );
    let vd = vellum_dark_style();
    let vl = vellum_light_style();

    let before = rich::merman_measure_calls();
    let out = rich::diagram_svg_with_style(src, &vd).expect("merman multilingual default");
    let after = rich::merman_measure_calls();
    assert_eq!(out.pipeline, DiagramPipeline::Merman);
    assert_eq!(out.explicit_theme.as_deref(), Some("default"));
    assert!(
        after > before,
        "Merman MUST call PapyrusLineMeasurer (before={before}, after={after})"
    );
    assert!(
        out.svg.to_ascii_lowercase().contains("#e8f1fb"),
        "author explicit node fill must survive Merman rendering"
    );

    let before_m = rich::merman_measure_calls();
    let math_dark = rich::diagram_svg_with_style(math_src, &vd).expect("merman math dark");
    let math_light = rich::diagram_svg_with_style(math_src, &vl).expect("merman math light");
    let after_m = rich::merman_measure_calls();
    assert_eq!(math_dark.pipeline, DiagramPipeline::Merman);
    assert_eq!(math_light.pipeline, DiagramPipeline::Merman);
    assert!(
        after_m > before_m,
        "Merman math+multilingual MUST call PapyrusLineMeasurer"
    );
    assert_ne!(math_dark.svg, math_light.svg);
    assert!(math_dark.svg.to_ascii_lowercase().contains("#202626"));
    assert!(math_light.svg.to_ascii_lowercase().contains("#f8f6f0"));

    // Verify font-role / generation change alters rendered style hash & invokes measurer again.
    let mut vd_gen2 = vd.clone();
    vd_gen2.font.primary_family = "Microsoft YaHei".into();
    vd_gen2.font.font_generation = 42;
    vd_gen2.font_hash = vd_gen2.font.hash();
    assert_ne!(vd_gen2.font_hash, vd.font_hash);
    let before_g = rich::merman_measure_calls();
    let out_g2 = rich::diagram_svg_with_style(math_src, &vd_gen2).expect("merman font gen 42");
    assert_eq!(out_g2.pipeline, DiagramPipeline::Merman);
    assert!(rich::merman_measure_calls() > before_g);
}

#[test]
#[ignore = "writes M4b SVG/PNG/HTML/PDF acceptance bundle when PAPYRUS_M4B_EXPORT_DIR is set"]
fn export_m4b_acceptance_bundle() {
    let out_dir = std::path::PathBuf::from(
        std::env::var_os("PAPYRUS_M4B_EXPORT_DIR").expect("PAPYRUS_M4B_EXPORT_DIR must be set"),
    );
    let svg_dir = out_dir.join("svg");
    let png_dir = out_dir.join("png");
    std::fs::create_dir_all(&svg_dir).unwrap();
    std::fs::create_dir_all(&png_dir).unwrap();

    // Load real bundled LXGW WenKai from repo root so Vellum exports use the real font!
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let wenkai_blob = papyrus_media::font_assets::load(&repo_root, "wenkai.regular")
        .ok()
        .map(|asset| {
            let mut sha = [0u8; 32];
            for i in 0..32 {
                sha[i] = u8::from_str_radix(&asset.entry.sha256[i * 2..i * 2 + 2], 16).unwrap();
            }
            papyrus_media::render_style::DiagramFontBlob {
                bytes: asset.data,
                face_index: asset.entry.face_index.unwrap_or(0),
                sha256: sha,
            }
        });
    assert!(
        wenkai_blob.is_some(),
        "bundled LXGW WenKai must load for M4b export"
    );

    let mut vl = vellum_light_style();
    vl.font.primary_family = "LXGW WenKai".into();
    vl.font.fallbacks = vec!["Microsoft YaHei".into(), "Segoe UI Symbol".into()];
    vl.font.extra_fonts = wenkai_blob.clone().into_iter().collect();
    vl.font_hash = vl.font.hash();

    let mut vd = vellum_dark_style();
    vd.font.primary_family = "LXGW WenKai".into();
    vd.font.fallbacks = vec!["Microsoft YaHei".into(), "Segoe UI Symbol".into()];
    vd.font.extra_fonts = wenkai_blob.into_iter().collect();
    vd.font_hash = vd.font.hash();

    let gh = github_light_style();
    let td = tex_dark_style();

    let samples: &[(&str, &str)] = &[
        (
            "flowchart_markers_classdef",
            "flowchart LR\n  A[开始] ---o B{判断}\n  B --x C[处理]\n  C <--> D[校验]\n  D -.-> E[回退]\n  E ==> F[完成]\n  classDef accent fill:#e8f1fb,stroke:#2b6cb0,color:#1a365d\n  class F accent\n",
        ),
        (
            "sequence",
            "sequenceDiagram\n  participant U as 作者\n  participant D as 磁盘\n  U->>D: 保存文稿\n  D-->>U: 原子完成\n",
        ),
        ("pie", "pie showData\n  \"草稿\" : 3\n  \"定稿\" : 7\n"),
        (
            "forest_preset",
            "---\nconfig:\n  theme: forest\n---\nflowchart LR\n  F1[显式 Forest] --> F2[保留原主题]\n",
        ),
        (
            "explicit_default",
            "%%{init: {'theme': 'default'}}%%\nflowchart LR\n  D1[显式 default] --> D2[不随深色纸反转]\n",
        ),
        (
            "math_merman",
            "flowchart LR\n  M1[\"$$x^2 + \\textcolor{red}{y} + \\textcolor{black}{z}$$\"] --> M2[\"$$\\frac{a+b}{c}$$\"]\n",
        ),
        (
            "multilingual",
            "flowchart TB\n  A[中文实验] --> B[ภาษาไทยดี]\n  A --> C[測定結果]\n  B --> D[LongEnglishIdentifierForWrapping]\n  C --> D\n",
        ),
        (
            "merman_multilingual_math",
            "flowchart TB\n  A[\"$$x^2 + \\textcolor{red}{y}$$ 中文实验\"] --> B[ภาษาไทยดี]\n  A --> C[測定結果]\n  B --> D[LongEnglishIdentifierForWrapping]\n  C --> D\n  style D fill:#e8f1fb,stroke:#2b6cb0,color:#1a365d\n",
        ),
        ("zenuml_fixed", "zenuml\n  Writer->Editor.save()\n"),
    ];

    let mut report = String::new();
    let mut md = String::from("# M4b 图表双管线验收样本\n\n");
    for &(name, src) in samples {
        for (tag, style) in [
            ("vellum_light", &vl),
            ("vellum_dark", &vd),
            ("github_light", &gh),
            ("tex_dark", &td),
        ] {
            let rendered = rich::diagram_svg_with_style(src, style)
                .unwrap_or_else(|| panic!("svg {name}_{tag}"));
            std::fs::write(svg_dir.join(format!("{name}_{tag}.svg")), &rendered.svg).unwrap();
            let (img, _) = rich::diagram_preview_with_style(src, style, 2.0)
                .unwrap_or_else(|| panic!("png {name}_{tag}"));
            img.save(png_dir.join(format!("{name}_{tag}.png"))).unwrap();
            report.push_str(&format!(
                "{name} | {tag} | pipeline={:?} | explicit={:?} | diags={:?}\n",
                rendered.pipeline, rendered.explicit_theme, rendered.diagnostics
            ));
        }
        md.push_str(&format!("## {name}\n\n```mermaid\n{src}```\n\n"));
    }
    std::fs::write(out_dir.join("pipeline_report.txt"), report).unwrap();

    let html = papyrus_media::export::html(&md, None).expect("m4b html export");
    std::fs::write(out_dir.join("m4b_matrix.html"), html).unwrap();
    let pdf_path = out_dir.join("m4b_matrix.pdf");
    let _ = std::fs::remove_file(&pdf_path);
    papyrus_media::pdf::export(&md, None, &pdf_path).expect("m4b pdf export");
}
