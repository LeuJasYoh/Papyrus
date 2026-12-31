use papyrus_media::rich::{Kind, render};

const CASES: &[(&str, &str)] = &[
    (
        "flowchart",
        "flowchart LR\nsubgraph 处理\nA[输入] -->|读取| B{合法}\nend\nB --> C[完成]",
    ),
    (
        "sequence",
        "sequenceDiagram\nparticipant E as 编辑器\nloop 重试\nE->>D: save\nD-->>E: ok\nend",
    ),
    ("class", "classDiagram\nVehicle <|-- Bike\nBike : +ride()"),
    (
        "state",
        "stateDiagram-v2\n[*] --> Ready\nReady --> Done: finish\nDone --> [*]",
    ),
    ("er", "erDiagram\nAUTHOR ||--o{ BOOK : writes"),
    (
        "gantt",
        "gantt\ndateFormat YYYY-MM-DD\nsection Paper\nReview :r, 2025-01-01, 2d\nEdit :after r, 3d",
    ),
    ("pie", "pie showData\n\"Draft\" : 3\n\"Ready\" : 7"),
    (
        "mindmap",
        "mindmap\n  root((Papyrus))\n    Edit\n      Undo\n    Export",
    ),
    (
        "git",
        "gitGraph\ncommit id: \"base\"\nbranch docs\ncommit id: \"notes\"\ncheckout main\nmerge docs",
    ),
    ("timeline", "timeline\n2024 : Draft\n2025 : Release"),
    (
        "journey",
        "journey\nsection Publish\nOpen : 4: Author\nProofread : 3: Reviewer",
    ),
    ("xy", "xychart-beta\nx-axis [Jan, Feb, Mar]\nbar [1,3,2]"),
    (
        "quadrant",
        "quadrantChart\nx-axis Low --> High\ny-axis Cheap --> Dear\nBook: [0.3, 0.7]",
    ),
    ("sankey", "sankey-beta\nDraft,Review,4\nReview,Done,3"),
    (
        "block",
        "block-beta\ncolumns 2\nA[\"Input\"] B[\"Output\"]\nA --> B",
    ),
    (
        "architecture",
        "architecture-beta\nservice db(database)[Store]\nservice api(server)[API]\napi:R -- L:db",
    ),
    (
        "kanban",
        "kanban\n  todo[Todo]\n    a[Write]\n  done[Done]\n    b[Read]",
    ),
    (
        "radar",
        "radar-beta\naxis a[\"Speed\"], b[\"Size\"], c[\"Quality\"]\ncurve v[\"Editor\"]{3,5,4}",
    ),
    (
        "treemap",
        "treemap-beta\n\"Writing\"\n    \"Paper\": 5\n    \"Notes\": 2",
    ),
    (
        "c4",
        "C4Context\nPerson(writer, \"Writer\")\nSystem(editor, \"Editor\")\nRel(writer, editor, \"Uses\")",
    ),
    (
        "requirement",
        "requirementDiagram\nrequirement safe {\nid: 1\ntext: save draft\nrisk: low\nverifymethod: test\n}",
    ),
    ("zen", "zenuml\nWriter->Editor.save()"),
    ("packet", "packet-beta\n0-7: \"Type\"\n8-31: \"Payload\""),
    (
        "math",
        r#"flowchart LR
A["$$x^2$$"] --> B"#,
    ),
];
#[test]
fn static_diagrams() {
    for &(name, src) in CASES {
        let img = render(Kind::Mermaid, src, [0; 3]).unwrap_or_else(|| panic!("{name}: {src}"));
        assert!(
            img.width() > 20
                && img.height() > 20
                && img.width() <= 4096
                && img.height() <= 3072
                && img.pixels().filter(|p| p[3] > 128).nth(100).is_some(),
            "{name}"
        );
        snapshot(name, &img);
    }
}

fn snapshot(name: &str, img: &image::RgbaImage) {
    if let Some(dir) = std::env::var_os("PAPYRUS_MERMAID_SNAPSHOTS") {
        img.save(std::path::PathBuf::from(dir).join(format!("{name}.png")))
            .unwrap();
    }
}

#[test]
fn theme_headers_only_accept_a_single_known_preset() {
    let chart = "flowchart LR\nA[输入] --> B[输出]";
    let draw = |prefix: &str| render(Kind::Mermaid, &format!("{prefix}\n{chart}"), [0; 3]);
    let dark = draw("---\r\nconfig:\r\n  theme: dark\r\n---").unwrap();
    let titled = draw("---\ntitle: 写作流程\nconfig:\n  theme: dark\n---").unwrap();
    assert!(titled.height() > dark.height());
    let init = draw("%%{init: {'theme': 'dark'}}%%").unwrap();
    assert!(dark == init);
    let preview = papyrus_media::rich::diagram_preview;
    assert_eq!(preview(chart, true).unwrap(), dark);
    let neutral_light = draw("---\nconfig:\n  theme: neutral\n---").unwrap();
    let neutral_on_light_preview = preview(
        &format!("---\nconfig:\n  theme: neutral\n---\n{chart}"),
        false,
    )
    .unwrap();
    let neutral_on_dark_preview = preview(
        &format!("---\nconfig:\n  theme: neutral\n---\n{chart}"),
        true,
    )
    .unwrap();
    assert_eq!(neutral_on_light_preview, neutral_light);
    // On dark paper, explicit light preset `neutral` keeps its light palette inside
    // an independent padded light backing frame (never flipped dark).
    assert!(
        neutral_on_dark_preview.width() > neutral_light.width()
            && neutral_on_dark_preview.height() > neutral_light.height()
    );
    assert!(dark != draw("").unwrap());
    snapshot("dark", &dark);
    for preset in ["base", "default", "forest", "neutral"] {
        assert!(
            draw(&format!("---\nconfig:\n  theme: {preset}\n---")).is_some(),
            "{preset}"
        );
    }
    for invalid in [
        "---\nconfig:\n  theme: dark\n  securityLevel: loose\n---",
        "---\nconfig:\n  theme: unknown\n---",
        "---\nconfig:\n  theme: dark\n---\n---\nconfig:\n  theme: default\n---",
        "%%{init: {'theme':'dark','themeCSS':'body{}'}}%%",
        "%%{init: {'theme':'dark'}}%%\n%%{init: {'theme':'base'}}%%",
        "%%{init: {'securityLevel':'loose'}}%%",
        "%% comment\n%%{init: {'theme':'dark'}}%%",
    ] {
        assert!(draw(invalid).is_none(), "{invalid}");
    }
}

#[test]
fn math_changes_node_layout() {
    let chart = |expr: &str| {
        render(
            Kind::Mermaid,
            &format!(
                r#"flowchart LR
A["$${expr}$$"] --> B"#
            ),
            [0; 3],
        )
        .unwrap()
    };
    let fraction = chart(r"\frac{1}{2}");
    let flat = chart("1/2");
    assert!(
        fraction.height() > flat.height(),
        "{:?} vs {:?}",
        fraction.dimensions(),
        flat.dimensions()
    );
    let chem = chart(r"\ce{H2O}");
    assert!(chem != flat);
    snapshot("chem", &chem);
    snapshot("fraction", &fraction);
}

#[test]
fn limits_apply_before_layout_even_with_a_theme() {
    for body in [
        "a".repeat(65537),
        "A\n".repeat(1025),
        "A-->".repeat(513),
        "$$x$$".repeat(65),
        format!("$$x$$ {}", "{".repeat(257)),
    ] {
        let src = format!("---\nconfig:\n  theme: base\n---\nflowchart LR\n{body}");
        assert!(render(Kind::Mermaid, &src, [0; 3]).is_none());
    }
}

#[test]
fn showcase_edit_save_flowchart_compact_and_directed() {
    let src = "flowchart TD\n    A[开始] --> B[编辑]\n    B --> C[保存]\n";
    let light =
        papyrus_media::diagram::layout_scene_auto(src, papyrus_media::diagram::Theme::Light)
            .expect("light scene");
    let dark = papyrus_media::diagram::layout_scene_auto(src, papyrus_media::diagram::Theme::Dark)
        .expect("dark scene");
    assert_eq!(light.metrics.diagram_kind, "flowchart");
    assert_eq!(dark.metrics.diagram_kind, "flowchart");
    assert!(
        light.width < 420.0,
        "compact 3-node flowchart should not expand to 700px, got {}",
        light.width
    );
    let svg = papyrus_media::diagram::render_svg_auto(src, papyrus_media::diagram::Theme::Light)
        .expect("light svg");
    assert_eq!(svg.matches("<polygon ").count(), 2);
    assert!(svg.contains("开始") && svg.contains("编辑") && svg.contains("保存"));

    let math_src = "flowchart LR\n    A[\"$$x^2$$\"] --> B[\"$$x^2 + y^2$$\"]\n";
    let math_light = papyrus_media::rich::diagram_preview(math_src, false).expect("math light");
    let math_dark = papyrus_media::rich::diagram_preview(math_src, true).expect("math dark");
    assert!(math_light.width() > 40 && math_dark.width() > 40);
    assert!(math_light != math_dark);
}

#[test]
#[ignore = "writes SVG/PNG/HTML/PDF acceptance bundle when PAPYRUS_EXPORT_ACCEPTANCE_DIR is set"]
fn export_mermaid_acceptance_bundle() {
    let out_dir = std::path::PathBuf::from(
        std::env::var_os("PAPYRUS_EXPORT_ACCEPTANCE_DIR")
            .expect("PAPYRUS_EXPORT_ACCEPTANCE_DIR must be set"),
    );
    let svg_dir = out_dir.join("svg");
    let png_dir = out_dir.join("svg_png");
    std::fs::create_dir_all(&svg_dir).unwrap();
    std::fs::create_dir_all(&png_dir).unwrap();

    let samples: &[(&str, &str)] = &[
        (
            "edit_save_td",
            "flowchart TD\n    A[开始] --> B[编辑]\n    B --> C[保存]\n",
        ),
        (
            "chain_bt",
            "flowchart BT\n    A[底端] --> B[中间]\n    B --> C[顶端]\n",
        ),
        (
            "chain_lr",
            "flowchart LR\n    A[开始] --> B[编辑]\n    B --> C[保存]\n",
        ),
        (
            "chain_rl",
            "flowchart RL\n    A[右侧] --> B[中间]\n    B --> C[左侧]\n",
        ),
        (
            "tree_branch",
            "flowchart TD\n    R[根节点] --> A[分支一]\n    R --> B[分支二]\n    A --> C[叶子一]\n    A --> D[叶子二]\n",
        ),
        (
            "merge",
            "flowchart TD\n    A[草稿] --> C[归档]\n    B[定稿] --> C[归档]\n",
        ),
        (
            "cycle",
            "flowchart LR\n    A[编辑] --> B[审校]\n    B --> C[修订]\n    C --> A\n",
        ),
        (
            "subgraph_styled",
            "flowchart LR\n    subgraph 编辑区\n        A[输入] -->|解析| B{合法?}\n    end\n    B -->|是| C[预览]\n    classDef accent fill:#e8f1fb,stroke:#2b6cb0,color:#1a365d\n    class C accent\n",
        ),
        (
            "long_cjk_shapes",
            "flowchart TD\n    A([这是一段较长的中文起始节点说明文字用于检查换行]) -->|验证通过| B{是否需要保存未提交的修改内容}\n    B -->|是| C[(本地磁盘数据库)]\n    B -->|否| D[[放弃本次草稿]]\n",
        ),
        (
            "math_lr",
            "flowchart LR\n    A[\"$$x^2$$\"] --> B[\"$$\\frac{a+b}{c}$$\"]\n",
        ),
        (
            "mindmap",
            "mindmap\n  核心\n    编辑\n      撤销\n    导出\n",
        ),
        (
            "sequence",
            "sequenceDiagram\n    participant A as 编辑器\n    participant B as 磁盘\n    A->>B: 保存\n    B-->>A: 完成\n",
        ),
        ("pie", "pie showData\n    \"草稿\" : 3\n    \"完成\" : 7\n"),
    ];

    let mut md_matrix = String::from("# Mermaid 流程图专项导出验收样本\n\n");
    for &(name, src) in samples {
        for (suffix, dark) in [("light", false), ("dark", true)] {
            let theme = if dark {
                papyrus_media::diagram::Theme::Dark
            } else {
                papyrus_media::diagram::Theme::Light
            };
            if !src.contains("$$")
                && let Some(svg) = papyrus_media::diagram::render_svg_auto(src, theme)
            {
                std::fs::write(svg_dir.join(format!("{name}_{suffix}.svg")), &svg).unwrap();
            }
            let (img, _) = papyrus_media::rich::diagram_preview_at_density(src, dark, 2.0)
                .unwrap_or_else(|| panic!("preview {name}_{suffix}"));
            img.save(png_dir.join(format!("{name}_{suffix}.png")))
                .unwrap();
        }
        md_matrix.push_str(&format!("## {name}\n\n```mermaid\n{src}```\n\n"));
    }

    // Export matrix HTML & PDF via Papyrus's own export pipeline.
    let matrix_html = papyrus_media::export::html(&md_matrix, None).expect("export matrix html");
    assert!(
        matrix_html.contains("mermaid")
            || matrix_html.contains("<svg")
            || matrix_html.contains("data:image/png")
    );
    std::fs::write(out_dir.join("flowchart_matrix.html"), matrix_html).unwrap();
    let matrix_pdf = out_dir.join("flowchart_matrix.pdf");
    let _ = std::fs::remove_file(&matrix_pdf);
    papyrus_media::pdf::export(&md_matrix, None, &matrix_pdf).expect("export matrix pdf");

    // Also export the real showcase document HTML & PDF.
    let showcase_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/showcase/中文排版综合示范.md");
    let showcase_md = std::fs::read_to_string(&showcase_path).expect("read showcase");
    let showcase_html =
        papyrus_media::export::html(&showcase_md, Some(&showcase_path)).expect("showcase html");
    std::fs::write(out_dir.join("showcase.html"), showcase_html).unwrap();
    let showcase_pdf = out_dir.join("showcase.pdf");
    let _ = std::fs::remove_file(&showcase_pdf);
    papyrus_media::pdf::export(&showcase_md, Some(&showcase_path), &showcase_pdf)
        .expect("showcase pdf");
}
