use papyrus_diagram::{
    DeterministicMetrics, Diagram, LayoutOptions, Marker, Primitive, Rect, SystemFonts, Theme,
    layout_diagram, natural_width, parse_diagram,
};
use std::collections::BTreeMap;

fn node_rects(scene: &papyrus_diagram::Scene) -> BTreeMap<&str, Rect> {
    scene
        .hit_regions
        .iter()
        .map(|hit| (hit.node_id.as_str(), hit.rect))
        .collect()
}

fn shape_and_edge_counts(scene: &papyrus_diagram::Scene) -> (usize, usize) {
    let shapes = scene
        .primitives
        .iter()
        .filter(|p| matches!(p, Primitive::GraphShape { .. }))
        .count();
    let edges = scene
        .primitives
        .iter()
        .filter(|p| {
            matches!(
                p,
                Primitive::GraphPath {
                    end: Marker::Arrow,
                    ..
                }
            )
        })
        .count();
    (shapes, edges)
}

#[test]
fn showcase_edit_save_flowchart_stays_graph_and_compact() {
    let source = "flowchart TD\n    A[开始] --> B[编辑]\n    B --> C[保存]\n";
    let parsed = parse_diagram(source).expect("parse showcase flowchart");
    assert!(
        matches!(parsed, Diagram::Graph(_)),
        "ordinary linear flowchart must parse as Graph, never Tree"
    );

    let mut fonts = SystemFonts::new().unwrap();
    let auto_w = natural_width(&parsed, 280.0, 1800.0, &mut fonts);
    assert!(
        auto_w < 400.0,
        "compact 3-node TD chain must not expand to 700px dead box, got {auto_w}"
    );
    let scene = layout_diagram(
        &parsed,
        &LayoutOptions {
            width: auto_w,
            theme: Theme::Light,
            ..Default::default()
        },
        &mut fonts,
    )
    .expect("layout showcase flowchart");

    assert_eq!(scene.metrics.diagram_kind, "flowchart");
    assert_eq!(scene.metrics.node_overlaps, 0);
    assert!(!scene.metrics.horizontal_overflow);

    let (shapes, edges) = shape_and_edge_counts(&scene);
    assert_eq!(shapes, 3, "must render 3 independent node shapes");
    assert_eq!(edges, 2, "must render 2 directed arrow edges");

    let rects = node_rects(&scene);
    let (a, b, c) = (rects["A"], rects["B"], rects["C"]);
    assert!(
        a.y + a.height < b.y,
        "TD ordering A above B: {a:?} vs {b:?}"
    );
    assert!(
        b.y + b.height < c.y,
        "TD ordering B above C: {b:?} vs {c:?}"
    );
    let cx = |r: Rect| r.x + r.width / 2.0;
    assert!((cx(a) - cx(b)).abs() < 1.0 && (cx(b) - cx(c)).abs() < 1.0);

    for hit in &scene.hit_regions {
        assert!(!hit.source_range.is_empty());
        assert!(source.is_char_boundary(hit.source_range.start));
        assert!(source.is_char_boundary(hit.source_range.end));
    }

    let svg = scene.to_svg();
    assert_eq!(
        svg.matches("<polygon ").count(),
        2,
        "SVG must contain 2 crisp arrow polygons"
    );
    // Validate shaft pullback: edge stroke endpoint stops cleanly inside arrow base.
    for path in scene.primitives.iter().filter_map(|p| match p {
        Primitive::GraphPath {
            points,
            end: Marker::Arrow,
            ..
        } => Some(points),
        _ => None,
    }) {
        let tip = path.last().unwrap();
        let needle = format!("L {:.3} {:.3}\"", tip.x, tip.y);
        assert!(
            !svg.contains(&needle),
            "edge stroke must pull back before arrow tip {tip:?} in SVG"
        );
    }
}

#[test]
fn flowchart_directions_preserve_declared_axis_order() {
    let cases = [
        ("TD", true, true),
        ("TB", true, true),
        ("BT", true, false),
        ("LR", false, true),
        ("RL", false, false),
    ];
    let mut fonts = DeterministicMetrics;
    for (dir, vertical, forward) in cases {
        let src = format!("flowchart {dir}\n  A[甲] --> B[乙]\n  B --> C[丙]\n");
        let parsed = parse_diagram(&src).unwrap();
        assert!(matches!(parsed, Diagram::Graph(_)), "{dir} must be Graph");
        let scene = layout_diagram(&parsed, &LayoutOptions::default(), &mut fonts).unwrap();
        assert_eq!(scene.metrics.diagram_kind, "flowchart");
        assert_eq!(scene.metrics.node_overlaps, 0);
        let (shapes, edges) = shape_and_edge_counts(&scene);
        assert_eq!((shapes, edges), (3, 2), "{dir} shapes/edges");
        let rects = node_rects(&scene);
        let (a, b, c) = (rects["A"], rects["B"], rects["C"]);
        if vertical {
            if forward {
                assert!(a.y < b.y && b.y < c.y, "{dir}: {a:?} {b:?} {c:?}");
            } else {
                assert!(a.y > b.y && b.y > c.y, "{dir}: {a:?} {b:?} {c:?}");
            }
        } else if forward {
            assert!(a.x < b.x && b.x < c.x, "{dir}: {a:?} {b:?} {c:?}");
        } else {
            assert!(a.x > b.x && b.x > c.x, "{dir}: {a:?} {b:?} {c:?}");
        }
    }
}

#[test]
fn tree_shaped_branch_merge_cycle_subgraph_and_styled_flowcharts_stay_graphs() {
    let cases = [
        (
            "tree_branch",
            "flowchart TD\n  R[根节点] --> A[分支一]\n  R --> B[分支二]\n  A --> C[叶子一]\n  A --> D[叶子二]\n",
            5,
            4,
        ),
        (
            "merge",
            "flowchart TD\n  A[草稿] --> C[归档]\n  B[定稿] --> C[归档]\n",
            3,
            2,
        ),
        (
            "cycle",
            "flowchart LR\n  A[编辑] --> B[审校]\n  B --> C[修订]\n  C --> A\n",
            3,
            3,
        ),
        (
            "long_cjk_shapes_labels",
            "flowchart TD\n  A([这是一段较长的中文起始节点说明文字用于检查换行]) -->|验证通过| B{是否需要保存未提交的修改内容}\n  B -->|是| C[(本地磁盘数据库)]\n  B -->|否| D[[放弃本次草稿]]\n",
            4,
            3,
        ),
        (
            "subgraph_styled",
            "flowchart LR\n  subgraph 编辑区\n    A[输入] -->|解析| B{合法?}\n  end\n  B -->|是| C[预览]\n  classDef accent fill:#e8f1fb,stroke:#2b6cb0,color:#1a365d\n  class C accent\n",
            5, // 3 nodes + 1 container outline + 1 container header band
            2,
        ),
    ];
    let mut fonts = DeterministicMetrics;
    for (name, src, exp_shapes, exp_edges) in cases {
        let parsed = parse_diagram(src).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(matches!(parsed, Diagram::Graph(_)), "{name} must be Graph");
        for theme in [Theme::Light, Theme::Dark] {
            let scene = layout_diagram(
                &parsed,
                &LayoutOptions {
                    width: 700.0,
                    theme,
                    ..Default::default()
                },
                &mut fonts,
            )
            .unwrap_or_else(|e| panic!("{name} {theme:?}: {e}"));
            assert_eq!(scene.metrics.diagram_kind, "flowchart", "{name}");
            assert_eq!(scene.metrics.node_overlaps, 0, "{name} {theme:?}");
            let (shapes, edges) = shape_and_edge_counts(&scene);
            assert_eq!(
                (shapes, edges),
                (exp_shapes, exp_edges),
                "{name} {theme:?} shapes/edges"
            );
        }
    }
}

#[test]
fn explicit_mindmap_sequence_and_pie_remain_intact() {
    let mut fonts = DeterministicMetrics;
    let mindmap = parse_diagram("mindmap\n  核心\n    编辑\n      撤销\n    导出\n").unwrap();
    assert!(matches!(mindmap, Diagram::Tree(_)));
    let mm_scene = layout_diagram(&mindmap, &LayoutOptions::default(), &mut fonts).unwrap();
    assert_eq!(mm_scene.metrics.diagram_kind, "tree");

    let seq = parse_diagram("sequenceDiagram\n  A->>B: 保存\n  B-->>A: 完成\n").unwrap();
    assert!(matches!(seq, Diagram::Sequence(_)));
    let seq_scene = layout_diagram(&seq, &LayoutOptions::default(), &mut fonts).unwrap();
    assert_eq!(seq_scene.metrics.diagram_kind, "sequence");

    let pie = parse_diagram("pie showData\n  \"草稿\" : 3\n  \"完成\" : 7\n").unwrap();
    assert!(matches!(pie, Diagram::Pie(_)));
    let pie_scene = layout_diagram(&pie, &LayoutOptions::default(), &mut fonts).unwrap();
    assert_eq!(pie_scene.metrics.diagram_kind, "pie");
}
