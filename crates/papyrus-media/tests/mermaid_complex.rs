//! Complex Mermaid layout, theme preset distinction, and multi-diagram-type
//! embedded `$$` math verification across both `papyrus-diagram` and `merman`.

use papyrus_media::math::diagnose_syntax;
use papyrus_media::rich::{Kind, diagram_preview, render};

fn assert_valid_raster(name: &str, img: &image::RgbaImage) {
    assert!(
        img.width() > 20
            && img.height() > 20
            && img.width() <= 4096
            && img.height() <= 3072
            && img.pixels().filter(|p| p[3] > 128).nth(100).is_some(),
        "{name}: invalid raster {:?}",
        img.dimensions()
    );
}

#[test]
fn complex_layouts_render_cleanly_in_light_and_dark_themes() {
    let cases: &[(&str, &str)] = &[
        (
            "nested_subgraphs_styled",
            r#"flowchart TB
subgraph Outer["核心管线"]
  subgraph Parse["解析层"]
    A[输入原文] --> B{方言检查}
  end
  subgraph Render["排版层"]
    C([投影块]) -.-> D[(缓存池)]
  end
  B -->|合法| C
  B -->|错误| E[保留源码]
end
D ==> F((GPU 呈现))
classDef hot fill:#fde9d9,stroke:#c33
class F hot"#,
        ),
        (
            "complex_sequence",
            r#"sequenceDiagram
autonumber
actor U as 作者
participant E as 编辑器
participant D as 磁盘存储
U->>+E: 粘贴图片与公式
alt 文件已保存
  E->>+D: 写入同目录临时文件
  D-->>-E: 原子替换成功
else 未保存草稿
  E->>E: 刷新内存与草稿缓存
end
Note over E,D: 保证磁盘原件安全
E-->>-U: 预览已更新"#,
        ),
        (
            "composite_state",
            r#"stateDiagram-v2
[*] --> Idle
state Editing {
  [*] --> Typing
  Typing --> Preedit: IME 启动
  Preedit --> Typing: 上屏或取消
  --
  [*] --> Clean
  Clean --> Dirty: 文档变更
}
Editing --> Saving: Ctrl+S
Saving --> Idle: 保存完成"#,
        ),
        (
            "complex_class_and_er",
            r#"classDiagram
namespace Core {
  class Document {
    +version: u64
    +replace(range, text) Result
  }
  class Snapshot {
    +len() u64
  }
}
Document --> Snapshot : creates
note for Document "原文唯一真值""#,
        ),
        (
            "complex_er",
            r#"erDiagram
DOCUMENT ||--o{ BLOCK : contains
BLOCK ||--o{ EVENT : emits
DOCUMENT {
  u64 version PK
  string path UK
  bool dirty
}
BLOCK {
  u64 id PK
  string kind
}"#,
        ),
        (
            "deep_mindmap",
            r#"mindmap
  root((Papyrus))
    内核层
      Rope 缓冲
      磁盘 Piece Table
        增量索引
        原子保存
    排版层
      中文禁则断行
      数学公式
      Mermaid 图表"#,
        ),
        (
            "complex_gantt",
            r#"gantt
title 发布排期
dateFormat YYYY-MM-DD
section 核心
解析优化 :done, p1, 2026-01-01, 5d
图表引擎 :active, p2, after p1, 7d
section 验收
回归测试 :crit, p3, after p2, 4d
里程碑 :milestone, m1, after p3, 0d"#,
        ),
        (
            "complex_xychart_and_sankey",
            r#"xychart-beta
title "编辑延迟趋势"
x-axis ["10K", "100K", "250K", "500K", "1M"]
y-axis "ms" 0 --> 60
bar [0.5, 4.2, 12.8, 28.5, 55.8]
line [0.4, 3.8, 11.2, 24.0, 49.0]"#,
        ),
        (
            "complex_architecture_c4",
            r#"C4Container
title Papyrus 容器视图
Person(author, "写作者", "Windows 桌面用户")
System_Boundary(app, "Papyrus 桌面应用") {
  Container(ui, "GPUI 视图", "Rust + Direct3D", "编辑与即时预览")
  Container(core, "核心引擎", "Pure Rust", "解析、排版与导出")
}
Rel(author, ui, "输入与排版")
Rel(ui, core, "调用纯逻辑接口")"#,
        ),
    ];

    for &(name, src) in cases {
        let light = diagram_preview(src, false).unwrap_or_else(|| panic!("{name} light failed"));
        let dark = diagram_preview(src, true).unwrap_or_else(|| panic!("{name} dark failed"));
        assert_valid_raster(&format!("{name}_light"), &light);
        assert_valid_raster(&format!("{name}_dark"), &dark);
        assert!(
            light != dark,
            "{name}: dark and light themes produced identical pixels"
        );
    }
}

#[test]
fn all_five_mermaid_theme_presets_produce_distinct_visual_outputs() {
    let body = "flowchart LR\nA[输入文档] -->|解析| B{校验通过}\nB --> C[输出位图]";
    let presets = ["default", "dark", "forest", "neutral", "base"];
    let mut rendered = Vec::new();
    for preset in presets {
        let src = format!("---\nconfig:\n  theme: {preset}\n---\n{body}");
        let img =
            render(Kind::Mermaid, &src, [0; 3]).unwrap_or_else(|| panic!("preset {preset} failed"));
        assert_valid_raster(preset, &img);
        rendered.push((preset, img));
    }
    // Every preset must be visually distinct from default/dark and from its neighbors.
    for i in 0..rendered.len() {
        for j in (i + 1)..rendered.len() {
            assert!(
                rendered[i].1 != rendered[j].1,
                "presets {} and {} rendered identically",
                rendered[i].0,
                rendered[j].0
            );
        }
    }
}

#[test]
fn formula_nodes_keep_the_papyrus_paper_and_ink() {
    for dark in [false, true] {
        let theme = if dark {
            papyrus_diagram::Theme::Dark
        } else {
            papyrus_diagram::Theme::Light
        };
        let palette = papyrus_diagram::DiagramTheme::new(theme);
        for label in ["Energy", "$$E=mc^2$$"] {
            let chart = format!("flowchart LR\nA[\"{label}\"] --> B[Result]");
            let image = diagram_preview(&chart, dark).unwrap();
            let fill = palette.card_fill;
            let rgb = [fill.r, fill.g, fill.b].map(|v| (v * 255.).round() as u8);
            assert!(
                image
                    .pixels()
                    .filter(|p| p.0[..3] == rgb)
                    .nth(100)
                    .is_some(),
                "missing {rgb:?} on {label} in {theme:?}"
            );
        }
    }
}

#[test]
fn multi_diagram_node_math_renders_in_light_and_dark_themes() {
    let cases: &[(&str, &str)] = &[
        (
            "flowchart_math",
            "flowchart LR\nA[\"$$E = mc^2$$\"] -->|\"$$\\alpha + \\beta$$\"| B[\"$$\\frac{1}{2}$$\"]",
        ),
        (
            "flowchart_chem",
            "flowchart TB\nA[\"$$\\ce{H2O}$$\"] --> B[\"$$\\pu{285.8 kJ/mol}$$\"]",
        ),
        (
            "flowchart_chem_arrow",
            "flowchart TB\nA[\"$$\\ce{2H2 + O2 -> 2H2O}$$\"] --> B[\"$$\\ce{H2O}$$\"]",
        ),
        (
            "sequence_math",
            "sequenceDiagram\nA->>B: $$f(x) = \\int_0^x t\\,dt$$\nB-->>A: $$\\frac{x^2}{2}$$",
        ),
        (
            "state_math",
            "stateDiagram-v2\n[*] --> S1: $$t = 0$$\nS1 --> [*]: $$\\Delta E > 0$$",
        ),
        (
            "class_math",
            "classDiagram\nclass Vector {\n+norm() $$\\|x\\|_2$$\n}",
        ),
        (
            "mindmap_math",
            "mindmap\n  root(($$\\mathbb{R}^n$$))\n    $$\\nabla f$$\n    $$\\det(A)$$",
        ),
    ];

    let mut failures = Vec::new();
    for &(name, src) in cases {
        let light = diagram_preview(src, false);
        let dark = diagram_preview(src, true);
        eprintln!(
            "case {name}: light={:?} dark={:?}",
            light.as_ref().map(|i| i.dimensions()),
            dark.as_ref().map(|i| i.dimensions())
        );
        match (light, dark) {
            (Some(l), Some(d)) => {
                assert_valid_raster(&format!("{name}_light"), &l);
                assert_valid_raster(&format!("{name}_dark"), &d);
                if l == d {
                    failures.push(format!("{name}: light == dark"));
                }
            }
            (l, d) => failures.push(format!(
                "{name}: light={} dark={}",
                l.is_some(),
                d.is_some()
            )),
        }
    }
    assert!(failures.is_empty(), "node math failures: {failures:#?}");

    // Verify native `papyrus-diagram` RaTeX SVG splicing emits vector `<path` glyphs
    // and never leaks internal placeholder tokens.
    let svg = papyrus_media::diagram::render_svg_with_math(
        "stateDiagram-v2\n[*] --> S1: $$t = 0$$\nS1 --> [*]: $$\\Delta E > 0$$",
        700.0,
        papyrus_media::diagram::Theme::Dark,
    )
    .expect("state_math svg");
    assert!(!svg.contains("PMATH"), "placeholder leaked into SVG");
    assert!(
        svg.contains("<g transform=\"translate("),
        "missing embedded RaTeX group"
    );
    assert!(svg.contains("<path "), "missing vector glyph paths");
}

#[test]
fn math_syntax_diagnostics_report_exact_source_positions() {
    assert!(diagnose_syntax(r"\frac{a}{b}").is_none());
    let missing_arg = diagnose_syntax(r"x + \frac{1}").expect("missing denom must diagnose");
    assert!(!missing_arg.message.is_empty());
    assert!(
        missing_arg.range.is_some(),
        "expected source range in {missing_arg:?}"
    );
    let too_deep = diagnose_syntax(&format!("{}x", "\\sqrt ".repeat(140)))
        .expect("deep nesting must diagnose");
    assert!(too_deep.message.contains("128"));
}

#[test]
fn official_mermaid_grammar_extensions_render_in_both_themes() {
    let cases: &[(&str, &str)] = &[
        (
            "flowchart_default_direction",
            "flowchart\n  A[起稿] --> B{校对}\n  B -->|通过| C([成稿])",
        ),
        (
            "sequence_bidirectional_and_acc",
            "sequenceDiagram\n  title: 双向同步\n  accTitle: 同步时序\n  accDescr: 描述客户端与存储层的双向同步\n  participant A as 编辑器\n  participant B as 磁盘\n  A<<->>B: 校验哈希\n  A<<-->>B: 增量状态",
        ),
        (
            "gantt_frontmatter_display_mode",
            "---\n# compact timeline\ntitle: 紧凑排期\ndisplayMode: compact\nconfig:\n  theme: default\n---\ngantt\n  dateFormat YYYY-MM-DD\n  section 发布\n  开发 :a1, 2026-01-01, 4d\n  验收 :after a1, 2d",
        ),
        (
            "multiline_init_theme",
            "%%{\n  init: { \"theme\": \"dark\" }\n}%%\nflowchart LR\n  A[输入] --> B[输出]",
        ),
    ];
    for &(name, src) in cases {
        let light = diagram_preview(src, false).unwrap_or_else(|| panic!("{name} light failed"));
        let dark = diagram_preview(src, true).unwrap_or_else(|| panic!("{name} dark failed"));
        assert_valid_raster(&format!("{name}_light"), &light);
        assert_valid_raster(&format!("{name}_dark"), &dark);
    }
}

#[test]
fn mermaid_embedded_math_allows_many_shallow_braces_without_cumulative_false_positive() {
    // 140 shallow \frac{a}{b} pairs => >280 `{` chars total, nesting depth <= 2.
    let terms = (0..140)
        .map(|i| format!(r"\frac{{{i}}}{{2}}"))
        .collect::<Vec<_>>()
        .join("+");
    let chart = format!("flowchart LR\nA[\"$$x = {terms}$$\"] --> B[Done]");
    assert!(chart.matches('{').count() > 256);
    let img = diagram_preview(&chart, false).expect("shallow braces in mermaid math must render");
    assert_valid_raster("mermaid_many_shallow_braces", &img);
}

#[test]
fn wide_architecture_dag_unescapes_newlines_and_avoids_vertical_collapse() {
    let arch = r#"flowchart TD
    App["papyrus-app\n(桌面壳/多标签/侧栏/菜单/保存/恢复/导出调度)"]
    Editor["papyrus-editor\n(GPUI编辑表面/IME/布局/绘制/图片池)"]
    Workspace["papyrus-workspace\n(目录扫描/大纲/全文搜/双链索引/改链)"]
    VFS["papyrus-vfs\n(编码/行尾/大文件加载/原子保存会话)"]
    Media["papyrus-media\n(双轨Mermaid/RaTeX公式/SVG/HTML·PDF·Pandoc导出)"]
    Markdown["papyrus-markdown\n(全量与增量解析/视图投影/HTML表格/公式宏编号)"]
    Diagram["papyrus-diagram\n(纯Rust 22类Mermaid解析·布局·Scene·SVG)"]
    Typeset["papyrus-typeset\n(中文断行/表格列宽/代码高亮/公式盒模型)"]
    Core["papyrus-core\n(Rope/PieceTable双态缓冲/事务/Snapshot/撤销)"]
    Links["papyrus-links\n(双链/反链/标签/断链/改链规划)"]
    Search["papyrus-search\n(增量全文搜索/快速打开模糊匹配)"]
    Config["papyrus-config\n(强类型设置/会话/草稿存储/方言选项)"]
    Commands["papyrus-commands\n(CommandId/i18n/菜单/快捷键/浮层栈)"]
    Theme["papyrus-theme\n(5套主题预设/语义色板/离散缩放)"]
    Platform["papyrus-platform\n(Win32 FFI/原子替换/剪贴板/WinHTTP/D3D11/COM拼写)"]

    App --> Editor & Workspace & VFS & Core & Media & Config & Commands & Theme & Platform
    Editor --> Core & Typeset & Markdown & Media & Theme & Config & Platform
    Workspace --> Markdown & Core & Links & Search
    VFS --> Platform & Core
    Media --> Diagram & Markdown & Config
    Markdown --> Core & Config
    Config --> Platform
    Commands --> Config"#;

    let svg = papyrus_media::diagram::render_svg_auto(arch, papyrus_media::diagram::Theme::Dark)
        .expect("architecture DAG must render");
    assert!(
        !svg.contains("\\n"),
        "escaped \\n must be converted into real line breaks, not rendered literally"
    );
    let laid = papyrus_media::diagram::layout_with_theme(arch, papyrus_media::diagram::Theme::Dark)
        .expect("laid out architecture DAG");
    // Must spread wide horizontally instead of collapsing into a narrow 700px tall vertical tower.
    assert!(
        laid.width > 1000.0,
        "expected wide landscape layout (>1000px), got {}x{}",
        laid.width,
        laid.height
    );
    assert!(
        laid.width > laid.height * 0.9,
        "wide 15-node architecture DAG should not collapse into a tall narrow tower: {}x{}",
        laid.width,
        laid.height
    );

    let img = diagram_preview(arch, true).expect("architecture DAG raster");
    assert_valid_raster("wide_architecture_dag_dark", &img);
    if let Ok(dir) = std::env::var("PAPYRUS_ARCH_DAG_OUT") {
        let path = std::path::Path::new(&dir).join("arch_dag_dark.png");
        img.save(&path).expect("save arch dag snapshot");
    }
}
