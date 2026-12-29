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
    assert_eq!(
        preview(
            &format!("---\nconfig:\n  theme: neutral\n---\n{chart}"),
            true
        ),
        draw("---\nconfig:\n  theme: neutral\n---")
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
