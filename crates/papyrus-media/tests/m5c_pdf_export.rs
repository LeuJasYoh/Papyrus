// Copyright (c) 2026 LeuJasYoh and Papyrus contributors
// SPDX-License-Identifier: MIT

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use flate2::read::ZlibDecoder;
use papyrus_config::{DialectOptions, ExportSettings};
use papyrus_media::diagram::DiagramPalette;
use papyrus_media::font_assets::Catalog;
use papyrus_media::pdf::{
    PdfExportReport, export_with_context_cancellable, export_with_context_report_cancellable,
};
use papyrus_media::render_snapshot::{
    ExportColor, ExportContext, ExportContextParams, ExportDiagnosticSeverity, ExportFormat,
    ExportOverrides, ExportPaperPattern, ExportPresentation, ExportStyleMode, ExportThemeSnapshot,
    FrozenFontBundle, diagram_font_spec_from_frozen,
};
use papyrus_media::render_style::{RenderStyle, color_from_rgb_u8};
use serde_json::{Value, json};

const VELLUM_REQUIRED_FONTS: &[&str] = &["wenkai.regular", "jb.regular", "jb.italic", "jb.bold"];

/// Rich showcase document covering CJK prose, headings, links, highlight, all 3 code weights
/// with syntax highlighting, blockquote, GFM alerts, merged HTML table, multi-page table,
/// footnotes, nested math, explicit red/black math, Chinese math, numbered math `\tag{1}`,
/// native Mermaid flowchart, Merman sequence/pie/math diagram, and standalone SVG.
const SAMPLE_SHOWCASE: &str = r##"# 霞墨原生矢量 PDF 综合排版样本

本文检验 Papyrus M5c 原生矢量 PDF 导出对中文正文、[离线规范链接](https://example.invalid/papyrus-m5c)、==重点荧光笔高亮批注== 以及脚注引用[^1] 的端到端排版、矢量数学与矢量图表呈现。

## 代码三字重与语法高亮

行内常规代码 `render_pdf_page()`、斜体行内代码 *`italic_token`* 与粗体行内代码 **`bold_symbol`** 应当分别嵌入对应的 JetBrains Mono 字形。

```rust
// Rust 注释触发斜体语法高亮
fn compute_vellum_layout(pages: usize) -> usize {
    let margin_pt = 58;
    let label = "Vellum Native Vector PDF";
    if pages > 0 && !label.is_empty() {
        pages * margin_pt
    } else {
        0
    }
}
```

> 纸墨之妙，在于静水深流：印刷级排版既要层次分明，也要让文字在纸面自由呼吸。

> [!NOTE]
> 原生矢量 PDF 导出直接写入 TrueType 子集化 CID 字体与 `/ToUnicode` CMap，不依赖整页位图光栅化。

> [!WARNING]
> 严格字体模式下，若缺失必需的随包字体或存在无法映射字形，导出必须在创建目标文件前中止。

## 合并单元格 HTML 表格

<table>
  <thead>
    <tr>
      <th rowspan="2">渲染管线</th>
      <th colspan="2">矢量能力</th>
    </tr>
    <tr>
      <th>字体子集</th>
      <th>色彩语义</th>
    </tr>
  </thead>
  <tbody>
    <tr>
      <td>M4a 数学公式</td>
      <td>RaTeX 原生路径</td>
      <td>支持显式红黑覆写</td>
    </tr>
    <tr>
      <td>M4b 图表引擎</td>
      <td>霞鹜文楷测量</td>
      <td>跟随当前主题令牌</td>
    </tr>
  </tbody>
</table>

## 嵌套数学公式、显式色彩与编号

行内公式：$x^2 + \textcolor{red}{y}$，无编号原生矢量块级公式（含嵌套根式、红黑显式色与中文说明）：

$$\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2} + \textcolor{red}{\alpha} + \textcolor{black}{\beta} \quad \text{矢量公式}$$

以及包含中文与显式红黑颜色的编号公式：

$$\frac{\sqrt{x^2+1}}{\sum_{i=1}^n i} + \textcolor{red}{a} + \textcolor{black}{b} + c \quad \text{中文说明} \tag{1}$$

## 原生 Mermaid 流程图与多图类型

```mermaid
flowchart TD
    A["冻结主题快照"] --> B["原生矢量布局"]
    B --> C["子集化 CID 字体"]
    C --> D["PDF 1.4 原子落盘"]
```

```mermaid
flowchart LR
    M1["$$a^2 + \textcolor{red}{b^2}$$"] --> M2["Merman 图内公式"]
```

```mermaid
sequenceDiagram
    participant U as 作者
    participant E as 导出引擎
    U->>E: 冻结上下文
    E-->>U: 返回矢量 PDF 报告
```

```mermaid
pie title 离线导出构成
    "矢量文字" : 55
    "矢量数学" : 25
    "矢量图表" : 20
```

<svg xmlns="http://www.w3.org/2000/svg" width="220" height="54" viewBox="0 0 220 54">
  <rect x="2" y="2" width="216" height="50" rx="6" fill="#F3EFE6" stroke="#2D5F7E" stroke-width="2"/>
  <text x="110" y="32" text-anchor="middle" font-size="14" fill="#2A2723">独立矢量图形验证</text>
</svg>

## 跨页数据清单表

| 编号 | 模块名称 | 架构约束 | 验收指标 |
| --- | --- | --- | --- |
| 01 | `papyrus-core` | 零 GPUI 依赖 | 编辑与 undo 正确 |
| 02 | `papyrus-markdown` | 纯解析投影 | 语法保真 |
| 03 | `papyrus-typeset` | 轻量语法高亮 | 三字重区分 |
| 04 | `papyrus-diagram` | 离线流程图 | 矢量无损 |
| 05 | `papyrus-media` | 原生 PDF 1.4 | 可选可搜可复制 |
| 06 | `papyrus-config` | 配置持久化 | 默认浅色打印 |
| 07 | `papyrus-theme` | 主题令牌真值 | 纸纹可选开关 |
| 08 | `papyrus-platform` | Windows 集成 | 原子写文件 |
| 09 | `papyrus-editor` | IME 专注输入 | 零闪烁排版 |
| 10 | `papyrus-app` | 快照冻结派发 | 后台取消安全 |
| 11 | `wenkai.regular` | OFL 随包字体 | 零系统依赖 |
| 12 | `jb.regular` | 等宽常规体 | 代码对齐 |
| 13 | `jb.italic` | 等宽斜体 | 注释区分 |
| 14 | `jb.bold` | 等宽粗体 | 关键字强调 |
| 15 | `PatBg` | 共享表单对象 | 多页仅声明一次 |
| 16 | `ToUnicode` | CMap 双向映射 | 文本复制保真 |
| 17 | `ExtGState` | 半透明状态 | 高亮与纸纹透明 |
| 18 | `StrictFonts` | 严格字体策略 | 失败不污染目标 |
| 19 | `PrintLight` | 深色文档默认浅印 | 不铺深色纸底 |
| 20 | `FollowDocument` | 显式深色导出 | 全页铺满深色纸底 |
| 21 | `ThreeLineTable` | 三线表样式 | 学术印刷质感 |
| 22 | `VectorMath` | RaTeX 矢量路径 | 高倍放大锐利 |
| 23 | `VectorDiagram` | 原生矢量图元 | 线框文字清晰 |
| 24 | `AtomicCommit` | 临时文件重命名 | 已存在目标受保护 |

[^1]: 本脚注用于验证原生矢量 PDF 导出中的脚注排版与正文引用一致性。
"##;

/// Dedicated Unicode torture document covering rare CJK Ext-B, CJK compatibility ideograph,
/// distinct homoglyphs, RTL Arabic & Hebrew, combining diacritics, 3 code weights, footnote,
/// and numbered nested math.
const SAMPLE_UNICODE: &str = "# Unicode 与复杂脚本保真测试\n\n\
中文正文与生僻字验证：扩展 B 区生僻字「𠮷」与兼容异体字「﨑」必须保持精确码位映射。\n\n\
同形异码点号校验：中间点 `·`、数学点 `∙`、项目符号 `•`，以及连续序列 ·∙•。\n\n\
从右到左双向脚本：阿拉伯语 مرحبا بالعالم 与希伯来语 שלום עולם 嵌入中文段落中。\n\n\
组合变音符号：分解重音 e\u{0301} 与多重组合标记 a\u{0308}\u{0301}。\n\n\
三字重等宽验证：`regular_code`、*`italic_code`*、**`bold_code`**，参见脚注[^u1]。\n\n\
$$\\frac{\\sqrt{x^2+1}}{\\sum_{i=1}^n i} \\tag{1}$$\n\n\
[^u1]: 复杂脚本测试脚注条目。\n";

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crate parent")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn load_vellum_fonts(include_system_fonts: bool) -> Arc<FrozenFontBundle> {
    let root = repo_root();
    let catalog = Catalog::default();
    let required_ids: Vec<String> = VELLUM_REQUIRED_FONTS
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let bundle =
        FrozenFontBundle::from_catalog(&root, &catalog, &required_ids, 1, include_system_fonts);
    assert!(
        bundle.missing_asset_ids.is_empty(),
        "all 4 bundled fonts must load cleanly: {:?}",
        bundle.missing_asset_ids
    );
    assert_eq!(bundle.assets.len(), 4);
    Arc::new(bundle)
}

fn vellum_theme_snapshot(
    dark: bool,
    pattern: ExportPaperPattern,
    fonts: &FrozenFontBundle,
) -> Arc<ExportThemeSnapshot> {
    let mut base = ExportThemeSnapshot::fallback(dark);
    base.id = "Vellum".to_owned();
    base.name = "Vellum".to_owned();
    base.is_dark = dark;
    base.is_legacy_preset = false;

    if dark {
        base.paper.background = ExportColor::rgb(0x1E, 0x20, 0x1E);
        base.paper.surface = ExportColor::rgb(0x28, 0x30, 0x2F);
        base.paper.code = ExportColor::rgb(0x30, 0x38, 0x37);
        base.paper.pattern_color = ExportColor::rgb(0xA8, 0xBB, 0xB4);
        base.ink.body = ExportColor::rgb(0xDE, 0xDF, 0xD5);
        base.ink.secondary = ExportColor::rgb(0xAB, 0xB4, 0xAC);
        base.ink.heading = ExportColor::rgb(0x94, 0xC9, 0xE3);
        base.ink.link = ExportColor::rgb(0x94, 0xC9, 0xE3);
        base.ink.annotation = ExportColor::rgb(0xEC, 0xA7, 0x8B);
        base.ink.highlight = ExportColor::rgb(0xE2, 0xB9, 0x53);
        base.ink.rule = ExportColor::rgb(0xA8, 0xBB, 0xB4);
        base.ink.selection = ExportColor::rgb(0x35, 0x56, 0x69);
        base.ink.selection_text = ExportColor::rgb(0xFA, 0xFA, 0xF3);
        base.ink.math = ExportColor::rgb(0xDE, 0xDF, 0xD5);
        base.ink.diagram_line = ExportColor::rgb(0x94, 0xC9, 0xE3);
        base.ink.diagram_fill = ExportColor::rgb(0x30, 0x38, 0x37);
        base.ink.diagram_text = ExportColor::rgb(0xDE, 0xDF, 0xD5);
        base.ink.syntax_comment = ExportColor::rgb(0xAB, 0xB4, 0xAC);
        base.ink.syntax_keyword = ExportColor::rgb(0x94, 0xC9, 0xE3);
        base.ink.syntax_string = ExportColor::rgb(0xEC, 0xA7, 0x8B);
    } else {
        base.paper.background = ExportColor::rgb(0xFA, 0xF8, 0xF3);
        base.paper.surface = ExportColor::rgb(0xF2, 0xF0, 0xE9);
        base.paper.code = ExportColor::rgb(0xEF, 0xED, 0xE6);
        base.paper.pattern_color = ExportColor::rgb(0x52, 0x64, 0x5E);
        base.ink.body = ExportColor::rgb(0x2A, 0x27, 0x23);
        base.ink.secondary = ExportColor::rgb(0x60, 0x64, 0x5F);
        base.ink.heading = ExportColor::rgb(0x28, 0x57, 0x75);
        base.ink.link = ExportColor::rgb(0x28, 0x57, 0x75);
        base.ink.annotation = ExportColor::rgb(0x98, 0x4B, 0x36);
        base.ink.highlight = ExportColor::rgb(0xF3, 0xCB, 0x48);
        base.ink.rule = ExportColor::rgb(0x52, 0x64, 0x5E);
        base.ink.selection = ExportColor::rgb(0xC7, 0xDF, 0xED);
        base.ink.selection_text = ExportColor::rgb(0x15, 0x2F, 0x42);
        base.ink.math = ExportColor::rgb(0x2A, 0x27, 0x23);
        base.ink.diagram_line = ExportColor::rgb(0x28, 0x57, 0x75);
        base.ink.diagram_fill = ExportColor::rgb(0xEF, 0xED, 0xE6);
        base.ink.diagram_text = ExportColor::rgb(0x2A, 0x27, 0x23);
        base.ink.syntax_comment = ExportColor::rgb(0x55, 0x5F, 0x55);
        base.ink.syntax_keyword = ExportColor::rgb(0x28, 0x57, 0x75);
        base.ink.syntax_string = ExportColor::rgb(0x80, 0x41, 0x32);
    }

    base.paper.pattern = pattern;
    match pattern {
        ExportPaperPattern::Plain => {
            base.paper.spacing_px = 24.0;
            base.paper.dot_radius_px = 1.0;
            base.paper.rule_width_px = 0.75;
            base.paper.pattern_opacity = 0.0;
        }
        ExportPaperPattern::Dots => {
            base.paper.spacing_px = 24.0;
            base.paper.dot_radius_px = 1.0;
            base.paper.rule_width_px = 0.75;
            base.paper.pattern_opacity = 0.28;
        }
        ExportPaperPattern::Ruled => {
            base.paper.spacing_px = 30.6;
            base.paper.dot_radius_px = 1.0;
            base.paper.rule_width_px = 0.75;
            base.paper.pattern_opacity = 0.26;
        }
    }

    base.ink.highlight_opacity = 0.24;

    base.typography.column_width_px = 800.0;
    base.typography.paragraph_gap_em = 0.65;
    base.typography.heading_scales = [1.65, 1.35, 1.15, 1.08, 1.0, 1.0];
    base.typography.h1_centered = true;
    base.typography.heading_underline_h1_h2 = false;
    base.typography.table_three_line = true;
    base.typography.code_block_radius_px = 4.0;
    base.typography.highlight_uses_body = true;

    base.body_role.face_ids = vec!["wenkai.regular".to_owned()];
    base.body_role.families = vec!["LXGW WenKai".to_owned(), "Microsoft YaHei".to_owned()];
    base.body_role.size_px = 17.0;
    base.body_role.weight = 400;
    base.body_role.line_height = 1.8;

    base.code_role.face_ids = vec![
        "jb.regular".to_owned(),
        "jb.italic".to_owned(),
        "jb.bold".to_owned(),
    ];
    base.code_role.families = vec!["JetBrains Mono".to_owned(), "Consolas".to_owned()];
    base.code_role.size_px = 15.0;
    base.code_role.weight = 400;
    base.code_role.line_height = 1.6;

    base.diagram_role.face_ids = vec!["wenkai.regular".to_owned()];
    base.diagram_role.families = vec!["LXGW WenKai".to_owned(), "Microsoft YaHei".to_owned()];
    base.diagram_role.size_px = 16.0;
    base.diagram_role.weight = 400;
    base.diagram_role.line_height = 1.5;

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
            diagram_text: color_from_rgb_u8(0x2A, 0x27, 0x23, 0xFF),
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

fn build_pdf_context(
    source: &str,
    theme: Arc<ExportThemeSnapshot>,
    fonts: Arc<FrozenFontBundle>,
    presentation: ExportPresentation,
    export_settings: ExportSettings,
) -> ExportContext {
    ExportContext::new(ExportContextParams {
        document_version: 1,
        content_id: 1,
        source: Arc::from(source),
        document_path: None,
        dialect: DialectOptions {
            enable_highlight: true,
            ..DialectOptions::default()
        },
        format: ExportFormat::Pdf,
        presentation,
        export_settings,
        theme,
        fonts,
        extra_diagnostics: Vec::new(),
    })
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn count_bytes(haystack: &[u8], needle: &[u8]) -> usize {
    if needle.is_empty() || needle.len() > haystack.len() {
        return 0;
    }
    let mut count = 0;
    let mut pos = 0;
    while pos + needle.len() <= haystack.len() {
        if let Some(rel) = find_bytes(&haystack[pos..], needle) {
            count += 1;
            pos += rel + needle.len();
        } else {
            break;
        }
    }
    count
}

struct ParsedPage {
    dict: String,
    content_stream: String,
}

/// Extract every `/Type /Page` object dictionary and its FlateDecode-inflated content stream.
fn extract_pdf_pages(pdf_bytes: &[u8]) -> Vec<ParsedPage> {
    let mut pages = Vec::new();
    let marker = b"<< /Type /Page ";
    let mut pos = 0;
    while pos < pdf_bytes.len() {
        let Some(rel) = find_bytes(&pdf_bytes[pos..], marker) else {
            break;
        };
        let start = pos + rel;
        let Some(end_rel) = find_bytes(&pdf_bytes[start..], b"endobj") else {
            break;
        };
        let dict_slice = &pdf_bytes[start..start + end_rel];
        let dict_str = String::from_utf8_lossy(dict_slice).into_owned();
        if let Some(contents_idx) = dict_str.find("/Contents ") {
            let after = &dict_str[contents_idx + "/Contents ".len()..];
            if let Some(id_token) = after.split_whitespace().next()
                && let Ok(content_id) = id_token.parse::<usize>()
            {
                let stream = extract_flate_object_stream(pdf_bytes, content_id)
                    .unwrap_or_else(|| panic!("missing content stream for object {content_id}"));
                pages.push(ParsedPage {
                    dict: dict_str,
                    content_stream: stream,
                });
            }
        }
        pos = start + end_rel + b"endobj".len();
    }
    pages
}

fn extract_flate_object_stream(pdf_bytes: &[u8], obj_id: usize) -> Option<String> {
    let header = format!("\n{obj_id} 0 obj\n");
    let obj_start = find_bytes(pdf_bytes, header.as_bytes()).map(|i| i + 1)?;
    let slice = &pdf_bytes[obj_start..];
    let len_marker = b"/Length ";
    let len_pos = find_bytes(slice, len_marker)? + len_marker.len();
    let len_end = slice[len_pos..]
        .iter()
        .position(|b| !b.is_ascii_digit())
        .map(|o| len_pos + o)?;
    let stream_len: usize = std::str::from_utf8(&slice[len_pos..len_end])
        .ok()?
        .parse()
        .ok()?;
    let stream_marker = b"stream\n";
    let stream_start = find_bytes(slice, stream_marker)? + stream_marker.len();
    let compressed = &slice[stream_start..stream_start + stream_len];
    let mut decoder = ZlibDecoder::new(compressed);
    let mut decoded = String::new();
    decoder.read_to_string(&mut decoded).ok()?;
    Some(decoded)
}

fn build_multipage_markdown(title: &str, include_rich_features: bool) -> String {
    let mut out = format!("# {title}\n\n");
    if include_rich_features {
        out.push_str(
            "本文测试多页排布中的 ==半透明荧光笔高亮==、常规代码 `alpha_fn()`、\
             *`italic_fn`*、**`bold_fn`** 以及公式与流程图。\n\n\
             ```rust\n// 多页深色与纸纹注释\nfn page_helper(n: usize) -> usize { n + 1 }\n```\n\n\
             > [!IMPORTANT]\n> 每一页都必须独立绘制一致的纸面背景与共享纸纹 XObject。\n\n\
             $$E = mc^2 + \\textcolor{red}{\\Delta}$$\n\n\
             ```mermaid\nflowchart LR\n    P1[\"第一页\"] --> P2[\"第二页\"]\n```\n\n",
        );
    }
    for i in 1..=26 {
        out.push_str(&format!(
            "## 第 {i} 节 连续分页段落\n\n\
             这是第 {i} 节的中文长段落正文，用于确保原生矢量 PDF 至少跨两页以上，\
             以便检验每一页的纸色填充、共享纸纹表单对象 `/PatBg` 以及页码页脚的一致性。\
             行内包含 `code_item_{i}` 与 ==第 {i} 节高亮==。\n\n"
        ));
    }
    out
}

fn assert_valid_pdf_1_4(bytes: &[u8]) {
    assert!(
        bytes.starts_with(b"%PDF-1.4\n"),
        "output must start with %PDF-1.4 header"
    );
    assert!(
        find_bytes(bytes, b"%%EOF").is_some(),
        "output must end with %%EOF trailer"
    );
    assert!(
        find_bytes(bytes, b"/Subtype /Type0").is_some(),
        "native PDF must embed Type0 CIDFonts"
    );
    assert!(
        find_bytes(bytes, b"/ToUnicode").is_some(),
        "native PDF must include /ToUnicode CMap"
    );
}

fn report_to_json(report: &PdfExportReport) -> Value {
    json!({
        "page_count": report.page_count,
        "used_fonts": report.used_fonts.iter().map(|f| json!({
            "pdf_name": f.pdf_name,
            "family": f.family,
            "postscript": f.postscript,
            "bundled_asset_id": f.bundled_asset_id,
        })).collect::<Vec<_>>(),
        "diagnostics": report.diagnostics.iter().map(|d| json!({
            "code": d.code,
            "severity": match d.severity {
                ExportDiagnosticSeverity::Info => "info",
                ExportDiagnosticSeverity::Warning => "warning",
                ExportDiagnosticSeverity::Error => "error",
            },
            "message": d.message,
        })).collect::<Vec<_>>(),
        "used_paper_pattern_xobject": report.used_paper_pattern_xobject,
        "native_vector_math_count": report.native_vector_math_count,
        "native_vector_diagram_count": report.native_vector_diagram_count,
        "used_raster_fallback": report.used_raster_fallback,
    })
}

#[test]
fn vellum_light_default_no_pattern_and_dark_doc_defaults_to_print_light() {
    let resolved = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides::default(),
        &ExportSettings::default(),
        "Vellum",
    );
    assert_eq!(resolved.style, ExportStyleMode::PrintLight);
    assert!(
        !resolved.paper_pattern,
        "default Vellum PDF presentation must disable paper pattern"
    );

    let dir = tempfile::tempdir().expect("tempdir");
    let fonts = load_vellum_fonts(true);
    let cancel = AtomicBool::new(false);

    // 1. Vellum Light default export via export_with_context_report_cancellable.
    let light_theme = vellum_theme_snapshot(false, ExportPaperPattern::Plain, &fonts);
    let light_ctx = build_pdf_context(
        SAMPLE_SHOWCASE,
        light_theme,
        fonts.clone(),
        resolved.clone(),
        ExportSettings::default(),
    );
    let light_pdf = dir.path().join("vellum_light.pdf");
    let light_report =
        export_with_context_report_cancellable(&light_ctx, &light_pdf, &cancel, |_, _| {})
            .expect("Vellum Light PDF export must succeed");

    let light_bytes = fs::read(&light_pdf).expect("read light PDF");
    assert_valid_pdf_1_4(&light_bytes);
    assert!(!light_report.used_paper_pattern_xobject);
    assert!(!light_report.used_raster_fallback);
    assert!(
        light_report.native_vector_math_count > 0,
        "expected native vector math count > 0"
    );
    assert!(
        light_report.native_vector_diagram_count > 0,
        "expected native vector diagram count > 0"
    );

    for expected_id in VELLUM_REQUIRED_FONTS {
        assert!(
            light_report
                .used_fonts
                .iter()
                .any(|f| f.bundled_asset_id.as_deref() == Some(*expected_id)),
            "expected bundled font `{expected_id}` in used_fonts: {:?}",
            light_report.used_fonts
        );
    }

    // 2. Dark-document snapshot exported under default PrintLight must NOT paint dark paper RGB.
    let dark_theme = vellum_theme_snapshot(true, ExportPaperPattern::Plain, &fonts);
    let dark_as_print_light_ctx = build_pdf_context(
        SAMPLE_SHOWCASE,
        dark_theme,
        fonts,
        resolved,
        ExportSettings::default(),
    );
    let dark_print_light_pdf = dir.path().join("vellum_dark_doc_print_light.pdf");
    let dark_print_light_report = export_with_context_report_cancellable(
        &dark_as_print_light_ctx,
        &dark_print_light_pdf,
        &cancel,
        |_, _| {},
    )
    .expect("Dark doc PrintLight PDF export must succeed");
    assert!(!dark_print_light_report.used_raster_fallback);
    assert!(!dark_print_light_report.used_paper_pattern_xobject);

    let dark_print_light_bytes = fs::read(&dark_print_light_pdf).expect("read PrintLight PDF");
    assert_valid_pdf_1_4(&dark_print_light_bytes);
    let pages = extract_pdf_pages(&dark_print_light_bytes);
    assert_eq!(pages.len(), dark_print_light_report.page_count);
    assert!(!pages.is_empty());
    for (idx, page) in pages.iter().enumerate() {
        assert!(
            !page.content_stream.contains("0.1176 0.1255 0.1176 rg 0 0"),
            "PrintLight page {} must NOT paint dark paper background (#1E201E)",
            idx + 1
        );
    }
}

#[test]
fn vellum_explicit_dark_multipage_and_reusable_paper_pattern_form_xobjects() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fonts = load_vellum_fonts(true);
    let cancel = AtomicBool::new(false);
    let multipage_md = build_multipage_markdown("多页深色与纸纹矢量测试", true);

    // 1. Explicit Vellum Dark (FollowDocument, dark = true, >= 2 pages).
    let dark_theme = vellum_theme_snapshot(true, ExportPaperPattern::Plain, &fonts);
    let dark_presentation = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides {
            style: Some(ExportStyleMode::FollowDocument),
            paper_pattern: Some(false),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );
    let dark_ctx = build_pdf_context(
        &multipage_md,
        dark_theme,
        fonts.clone(),
        dark_presentation,
        ExportSettings::default(),
    );
    let dark_pdf = dir.path().join("explicit_dark.pdf");
    let dark_report =
        export_with_context_report_cancellable(&dark_ctx, &dark_pdf, &cancel, |_, _| {})
            .expect("explicit dark multi-page PDF export must succeed");
    assert!(
        dark_report.page_count >= 2,
        "explicit dark PDF must span >= 2 pages, got {}",
        dark_report.page_count
    );
    assert!(!dark_report.used_raster_fallback);

    let dark_bytes = fs::read(&dark_pdf).expect("read explicit dark PDF");
    assert_valid_pdf_1_4(&dark_bytes);
    assert!(
        find_bytes(&dark_bytes, b"/ExtGState").is_some(),
        "explicit dark PDF with highlights must emit /ExtGState"
    );
    let dark_pages = extract_pdf_pages(&dark_bytes);
    assert_eq!(dark_pages.len(), dark_report.page_count);
    for (idx, page) in dark_pages.iter().enumerate() {
        assert!(
            page.content_stream
                .starts_with("q 0.1176 0.1255 0.1176 rg 0 0 "),
            "dark page {} content stream must start with #1E201E background fill, got prefix: {:?}",
            idx + 1,
            &page.content_stream[..page.content_stream.len().min(96)]
        );
    }

    // 2. Explicit Dots AND Explicit Ruled patterns: single shared Form XObject `/PatBg` on every page.
    for (label, pattern) in [
        ("dots", ExportPaperPattern::Dots),
        ("ruled", ExportPaperPattern::Ruled),
    ] {
        let theme = vellum_theme_snapshot(false, pattern, &fonts);
        let presentation = ExportPresentation::resolve(
            ExportFormat::Pdf,
            &ExportOverrides {
                style: Some(ExportStyleMode::PrintLight),
                paper_pattern: Some(true),
                ..ExportOverrides::default()
            },
            &ExportSettings::default(),
            "Vellum",
        );
        let ctx = build_pdf_context(
            &multipage_md,
            theme,
            fonts.clone(),
            presentation,
            ExportSettings::default(),
        );
        let pdf_path = dir.path().join(format!("vellum_{label}.pdf"));
        let report = export_with_context_report_cancellable(&ctx, &pdf_path, &cancel, |_, _| {})
            .unwrap_or_else(|e| panic!("{label} pattern export failed: {e}"));
        assert!(
            report.page_count >= 2,
            "{label} PDF must span >= 2 pages, got {}",
            report.page_count
        );
        assert!(
            report.used_paper_pattern_xobject,
            "{label} report must record used_paper_pattern_xobject = true"
        );
        assert!(!report.used_raster_fallback);

        let bytes = fs::read(&pdf_path).expect("read pattern PDF");
        assert_valid_pdf_1_4(&bytes);
        assert_eq!(
            count_bytes(&bytes, b"/Subtype /Form"),
            1,
            "{label} PDF must declare /Subtype /Form EXACTLY ONCE (shared reusable Form XObject)"
        );

        let pages = extract_pdf_pages(&bytes);
        assert_eq!(pages.len(), report.page_count);
        for (idx, page) in pages.iter().enumerate() {
            assert!(
                page.dict.contains("/PatBg "),
                "{label} page {} Resources must reference /PatBg",
                idx + 1
            );
            assert!(
                page.content_stream.contains("q /PatBg Do Q"),
                "{label} page {} content stream must invoke /PatBg Do",
                idx + 1
            );
        }
    }
}

#[test]
fn legacy_presets_technical_classic_and_a4_letter_media_boxes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fonts = Arc::new(FrozenFontBundle::system_only(1));
    let cancel = AtomicBool::new(false);
    let sample = format!(
        "{}\n\n| Column A | Column B |\n| --- | --- |\n| Alpha | Beta |\n",
        build_multipage_markdown("Legacy Preset MediaBox Check", false)
    );

    // 1. Technical preset on A4 with page numbers enabled (multi-page so footer renders).
    let tech_settings = ExportSettings {
        pdf_paper: "a4".to_owned(),
        pdf_theme: "technical".to_owned(),
        pdf_show_page_numbers: true,
        ..ExportSettings::default()
    };
    let tech_presentation = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides {
            style: Some(ExportStyleMode::ExistingPreset {
                preset: "technical".to_owned(),
            }),
            ..ExportOverrides::default()
        },
        &tech_settings,
        "github",
    );
    let tech_ctx = build_pdf_context(
        &sample,
        Arc::new(ExportThemeSnapshot::fallback(false)),
        fonts.clone(),
        tech_presentation.clone(),
        tech_settings,
    );
    let tech_pdf = dir.path().join("legacy_technical_a4.pdf");
    let tech_report =
        export_with_context_report_cancellable(&tech_ctx, &tech_pdf, &cancel, |_, _| {})
            .expect("technical A4 export must succeed");
    assert!(
        tech_report.page_count >= 2,
        "legacy test sample must span >= 2 pages so footer page numbers render"
    );
    let tech_bytes = fs::read(&tech_pdf).expect("read technical PDF");
    assert_valid_pdf_1_4(&tech_bytes);
    assert!(
        find_bytes(&tech_bytes, b"/MediaBox [0 0 595.28 841.89]").is_some(),
        "A4 PDF must declare MediaBox [0 0 595.28 841.89]"
    );
    let tech_pages = extract_pdf_pages(&tech_bytes);

    // 2. Same Technical A4 with pdf_show_page_numbers = false must suppress footer page numbers on every page.
    let no_num_settings = ExportSettings {
        pdf_paper: "a4".to_owned(),
        pdf_theme: "technical".to_owned(),
        pdf_show_page_numbers: false,
        ..ExportSettings::default()
    };
    let no_num_ctx = build_pdf_context(
        &sample,
        Arc::new(ExportThemeSnapshot::fallback(false)),
        fonts.clone(),
        tech_presentation,
        no_num_settings,
    );
    let no_num_pdf = dir.path().join("legacy_technical_a4_no_numbers.pdf");
    export_with_context_report_cancellable(&no_num_ctx, &no_num_pdf, &cancel, |_, _| {})
        .expect("no-page-number export must succeed");
    let no_num_bytes = fs::read(&no_num_pdf).expect("read no-page-number PDF");
    let no_num_pages = extract_pdf_pages(&no_num_bytes);
    assert_eq!(tech_pages.len(), no_num_pages.len());
    for (idx, (with_num, without_num)) in tech_pages.iter().zip(&no_num_pages).enumerate() {
        let bt_with = with_num.content_stream.matches("BT ").count();
        let bt_without = without_num.content_stream.matches("BT ").count();
        assert!(
            bt_without < bt_with,
            "page {} must omit footer BT text block when pdf_show_page_numbers = false ({bt_without} vs {bt_with})",
            idx + 1
        );
    }

    // 3. Classic preset on Letter.
    let classic_settings = ExportSettings {
        pdf_paper: "letter".to_owned(),
        pdf_theme: "classic".to_owned(),
        pdf_show_page_numbers: true,
        ..ExportSettings::default()
    };
    let classic_presentation = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides {
            style: Some(ExportStyleMode::ExistingPreset {
                preset: "classic".to_owned(),
            }),
            ..ExportOverrides::default()
        },
        &classic_settings,
        "papyrus-tex-fl",
    );
    let classic_ctx = build_pdf_context(
        &sample,
        Arc::new(ExportThemeSnapshot::fallback(false)),
        fonts,
        classic_presentation,
        classic_settings,
    );
    let classic_pdf = dir.path().join("legacy_classic_letter.pdf");
    let classic_report =
        export_with_context_report_cancellable(&classic_ctx, &classic_pdf, &cancel, |_, _| {})
            .expect("classic Letter export must succeed");
    assert!(classic_report.page_count >= 2);
    let classic_bytes = fs::read(&classic_pdf).expect("read classic PDF");
    assert_valid_pdf_1_4(&classic_bytes);
    assert!(
        find_bytes(&classic_bytes, b"/MediaBox [0 0 612.00 792.00]").is_some(),
        "Letter PDF must declare MediaBox [0 0 612.00 792.00]"
    );
}

#[test]
fn three_font_environments_isolated_bundled_decoy_and_cluster_fallback() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cancel = AtomicBool::new(false);
    let default_presentation = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides::default(),
        &ExportSettings::default(),
        "Vellum",
    );

    let cjk_and_three_code_weights = "\
# 随包字体环境隔离检验

静夜思绪落于纸面，检验霞鹜文楷与等宽三字重。

行内代码：`regular_fn()`、*`italic_fn`*、**`bold_fn`**。
";

    // Env A: Isolated (include_system_fonts = false) -> zero system fonts used.
    let isolated_fonts = load_vellum_fonts(false);
    let isolated_theme = vellum_theme_snapshot(false, ExportPaperPattern::Plain, &isolated_fonts);
    let isolated_ctx = build_pdf_context(
        cjk_and_three_code_weights,
        isolated_theme,
        isolated_fonts,
        default_presentation.clone(),
        ExportSettings::default(),
    );
    let isolated_pdf = dir.path().join("env_a_isolated.pdf");
    let isolated_report =
        export_with_context_report_cancellable(&isolated_ctx, &isolated_pdf, &cancel, |_, _| {})
            .expect("Env A isolated export must succeed");
    for id in VELLUM_REQUIRED_FONTS {
        assert!(
            isolated_report
                .used_fonts
                .iter()
                .any(|f| f.bundled_asset_id.as_deref() == Some(*id)),
            "Env A must embed bundled `{id}`, got: {:?}",
            isolated_report.used_fonts
        );
    }
    assert!(
        isolated_report
            .used_fonts
            .iter()
            .all(|f| f.bundled_asset_id.is_some()),
        "Env A must use ZERO system fonts, got: {:?}",
        isolated_report.used_fonts
    );

    // Env B: System fonts enabled + explicit decoy font loaded first in fontdb.
    let sys_fonts = load_vellum_fonts(true);
    let sys_theme = vellum_theme_snapshot(false, ExportPaperPattern::Plain, &sys_fonts);
    let sys_ctx = build_pdf_context(
        cjk_and_three_code_weights,
        sys_theme,
        sys_fonts.clone(),
        default_presentation.clone(),
        ExportSettings::default(),
    );
    let sys_pdf = dir.path().join("env_b_system_plus_bundled.pdf");
    let sys_report = export_with_context_report_cancellable(&sys_ctx, &sys_pdf, &cancel, |_, _| {})
        .expect("Env B system+bundled export must succeed");
    for id in VELLUM_REQUIRED_FONTS {
        assert!(
            sys_report
                .used_fonts
                .iter()
                .any(|f| f.bundled_asset_id.as_deref() == Some(*id)),
            "Env B must prefer bundled `{id}` over system fonts, got: {:?}",
            sys_report.used_fonts
        );
    }

    // Decoy fontdb: load a decoy font (jb.regular + system fonts) FIRST in fontdb while
    // `bundle.assets` retains the real bundled `wenkai.regular` -> bundled `wenkai.regular` must win!
    let mut decoy_db = resvg::usvg::fontdb::Database::new();
    if let Some(jb) = sys_fonts.assets.iter().find(|a| a.id == "jb.regular") {
        decoy_db.load_font_data((*jb.bytes).clone());
    }
    decoy_db.load_system_fonts();
    let mut decoy_bundle = (*sys_fonts).clone();
    decoy_bundle.fontdb = Arc::new(decoy_db);
    let decoy_fonts = Arc::new(decoy_bundle);
    let decoy_theme = vellum_theme_snapshot(false, ExportPaperPattern::Plain, &decoy_fonts);
    let decoy_ctx = build_pdf_context(
        cjk_and_three_code_weights,
        decoy_theme,
        decoy_fonts,
        default_presentation.clone(),
        ExportSettings::default(),
    );
    let decoy_pdf = dir.path().join("env_b_decoy_fontdb.pdf");
    let decoy_report =
        export_with_context_report_cancellable(&decoy_ctx, &decoy_pdf, &cancel, |_, _| {})
            .expect("Env B decoy fontdb export must succeed");
    assert!(
        decoy_report
            .used_fonts
            .iter()
            .any(|f| f.bundled_asset_id.as_deref() == Some("wenkai.regular")),
        "Env B decoy fontdb must still select bundled wenkai.regular, got: {:?}",
        decoy_report.used_fonts
    );

    // Env C: Cluster fallback for rare CJK, variant, homoglyphs, RTL Arabic/Hebrew, combining marks.
    let cluster_theme = vellum_theme_snapshot(false, ExportPaperPattern::Plain, &sys_fonts);
    let cluster_ctx = build_pdf_context(
        SAMPLE_UNICODE,
        cluster_theme,
        sys_fonts,
        default_presentation,
        ExportSettings::default(),
    );
    let cluster_pdf = dir.path().join("env_c_cluster_fallback.pdf");
    let cluster_report =
        export_with_context_report_cancellable(&cluster_ctx, &cluster_pdf, &cancel, |_, _| {})
            .expect("Env C cluster fallback export must succeed");
    assert!(!cluster_report.used_raster_fallback);
    assert!(!cluster_report.used_fonts.is_empty());

    let cluster_bytes = fs::read(&cluster_pdf).expect("read Env C PDF");
    assert_valid_pdf_1_4(&cluster_bytes);
    assert!(
        find_bytes(&cluster_bytes, b"/CIDToGIDMap").is_some(),
        "Env C PDF must include /CIDToGIDMap for subsetted CIDFonts"
    );
}

#[test]
fn snapshot_immutability_cancel_write_failure_target_protection_and_strict_mode() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fonts = load_vellum_fonts(true);
    let cancel = AtomicBool::new(false);

    // 1. Snapshot immutability: freeze v1 context, mutate external theme/source/settings, export frozen ctx.
    let mut external_source = "# V1 Immutable Snapshot Title\n\nFrozen V1 body text.".to_owned();
    let mut external_settings = ExportSettings {
        pdf_paper: "a4".to_owned(),
        ..ExportSettings::default()
    };
    let mut external_theme =
        (*vellum_theme_snapshot(false, ExportPaperPattern::Plain, &fonts)).clone();
    let frozen_presentation = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides::default(),
        &external_settings,
        "Vellum",
    );
    let frozen_ctx = build_pdf_context(
        &external_source,
        Arc::new(external_theme.clone()),
        fonts.clone(),
        frozen_presentation.clone(),
        external_settings.clone(),
    );

    // Mutate all external inputs after freezing.
    external_source.clear();
    external_source.push_str("# V2 Mutated Title\n\nMutated body.");
    external_settings.pdf_paper = "letter".to_owned();
    external_theme.is_dark = true;
    external_theme.paper.background = ExportColor::rgb(0x1E, 0x20, 0x1E);
    let _ = (&external_source, &external_settings, &external_theme);

    let frozen_pdf = dir.path().join("frozen_v1.pdf");
    let frozen_report =
        export_with_context_report_cancellable(&frozen_ctx, &frozen_pdf, &cancel, |_, _| {})
            .expect("frozen v1 export must succeed");
    assert_eq!(frozen_report.page_count, 1);
    let frozen_bytes = fs::read(&frozen_pdf).expect("read frozen v1 PDF");
    assert!(
        find_bytes(&frozen_bytes, b"/Title (V1 Immutable Snapshot Title)").is_some(),
        "exported PDF must retain frozen V1 title"
    );
    assert!(
        find_bytes(&frozen_bytes, b"/MediaBox [0 0 595.28 841.89]").is_some(),
        "exported PDF must retain frozen V1 A4 MediaBox"
    );

    // 2. Cancellation: AtomicBool::new(true) -> Interrupted, target absent, zero .papyrus-pdf-* temp files.
    let cancel_dir = tempfile::tempdir().expect("cancel tempdir");
    let cancel_target = cancel_dir.path().join("canceled.pdf");
    let already_canceled = AtomicBool::new(true);
    let cancel_err =
        export_with_context_cancellable(&frozen_ctx, &cancel_target, &already_canceled, |_, _| {})
            .expect_err("canceled export must fail");
    assert_eq!(cancel_err.kind(), io::ErrorKind::Interrupted);
    assert!(
        !cancel_target.exists(),
        "canceled export must not create target"
    );
    let stray_temps: Vec<_> = fs::read_dir(cancel_dir.path())
        .expect("read cancel dir")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(".papyrus-pdf-"))
        .collect();
    assert!(
        stray_temps.is_empty(),
        "canceled export must leave zero .papyrus-pdf-* temp files, found: {stray_temps:?}"
    );

    // 3. Write failure (nonexistent parent dir) -> Err, no stray files.
    let missing_parent = dir.path().join("does-not-exist-dir");
    let bad_target = missing_parent.join("out.pdf");
    let write_err = export_with_context_cancellable(&frozen_ctx, &bad_target, &cancel, |_, _| {})
        .expect_err("export into nonexistent directory must fail");
    assert!(
        matches!(
            write_err.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied | io::ErrorKind::Other
        ),
        "unexpected error kind for missing parent dir: {:?}",
        write_err.kind()
    );
    assert!(!missing_parent.exists());

    // 4. Existing target protection: sentinel untouched, AlreadyExists returned.
    let sentinel_target = dir.path().join("protected.pdf");
    let sentinel = b"EXISTING-PDF-SENTINEL";
    fs::write(&sentinel_target, sentinel).expect("write sentinel");
    let exists_err =
        export_with_context_cancellable(&frozen_ctx, &sentinel_target, &cancel, |_, _| {})
            .expect_err("export onto existing file must fail with AlreadyExists");
    assert_eq!(exists_err.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(
        fs::read(&sentinel_target).expect("read sentinel"),
        sentinel,
        "existing target file bytes must remain completely untouched"
    );

    // 5a. Strict font mode: missing bundled asset ID.
    let root = repo_root();
    let catalog = Catalog::default();
    let missing_ids = vec![
        "wenkai.regular".to_owned(),
        "nonexistent.font.asset".to_owned(),
    ];
    let missing_bundle = Arc::new(FrozenFontBundle::from_catalog(
        &root,
        &catalog,
        &missing_ids,
        2,
        true,
    ));
    let missing_theme = vellum_theme_snapshot(false, ExportPaperPattern::Plain, &missing_bundle);

    let strict_presentation = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides {
            strict_fonts: Some(true),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );
    let strict_missing_ctx = build_pdf_context(
        "# Strict Missing Asset\n\nBody text.",
        missing_theme.clone(),
        missing_bundle.clone(),
        strict_presentation.clone(),
        ExportSettings::default(),
    );
    let strict_missing_target = dir.path().join("strict_missing_asset.pdf");
    let strict_missing_err = export_with_context_report_cancellable(
        &strict_missing_ctx,
        &strict_missing_target,
        &cancel,
        |_, _| {},
    )
    .expect_err("strict_fonts=true with missing asset must fail");
    assert_eq!(strict_missing_err.kind(), io::ErrorKind::NotFound);
    assert!(
        !strict_missing_target.exists(),
        "strict missing asset failure must abort BEFORE creating target"
    );

    let non_strict_missing_ctx = build_pdf_context(
        "# Non-Strict Missing Asset\n\nBody text.",
        missing_theme,
        missing_bundle,
        frozen_presentation.clone(),
        ExportSettings::default(),
    );
    let non_strict_missing_target = dir.path().join("non_strict_missing_asset.pdf");
    let non_strict_missing_report = export_with_context_report_cancellable(
        &non_strict_missing_ctx,
        &non_strict_missing_target,
        &cancel,
        |_, _| {},
    )
    .expect("strict_fonts=false with missing asset must succeed");
    assert!(
        non_strict_missing_report
            .diagnostics
            .iter()
            .any(|d| d.code == "missing_font_asset"),
        "non-strict missing asset must emit missing_font_asset diagnostic: {:?}",
        non_strict_missing_report.diagnostics
    );

    // 5b. Strict font mode: unmapped character `\u{10FFFD}`.
    let unmapped_source = "# Unmapped Glyph Test\n\nContains unmapped PUA char: \u{10FFFD}.";
    let isolated_fonts = load_vellum_fonts(false);
    let isolated_theme = vellum_theme_snapshot(false, ExportPaperPattern::Plain, &isolated_fonts);

    let strict_unmapped_ctx = build_pdf_context(
        unmapped_source,
        isolated_theme.clone(),
        isolated_fonts.clone(),
        strict_presentation,
        ExportSettings::default(),
    );
    let strict_unmapped_target = dir.path().join("strict_unmapped_new.pdf");
    let strict_unmapped_err = export_with_context_report_cancellable(
        &strict_unmapped_ctx,
        &strict_unmapped_target,
        &cancel,
        |_, _| {},
    )
    .expect_err("strict_fonts=true with unmapped char must fail");
    assert!(
        matches!(
            strict_unmapped_err.kind(),
            io::ErrorKind::InvalidData | io::ErrorKind::NotFound
        ),
        "unexpected error kind for strict unmapped glyph: {:?}",
        strict_unmapped_err.kind()
    );
    assert!(
        !strict_unmapped_target.exists(),
        "strict unmapped glyph failure must abort BEFORE creating target"
    );

    // Verify strict unmapped glyph also leaves an existing sentinel file untouched.
    let strict_sentinel_target = dir.path().join("strict_unmapped_sentinel.pdf");
    fs::write(&strict_sentinel_target, sentinel).expect("write strict sentinel");
    let _ = export_with_context_report_cancellable(
        &strict_unmapped_ctx,
        &strict_sentinel_target,
        &cancel,
        |_, _| {},
    )
    .expect_err("strict unmapped glyph must fail");
    assert_eq!(
        fs::read(&strict_sentinel_target).expect("read strict sentinel"),
        sentinel,
        "strict unmapped glyph failure must leave existing sentinel untouched"
    );

    // Non-strict mode succeeds and records `pdf_missing_glyphs` diagnostic.
    let non_strict_unmapped_ctx = build_pdf_context(
        unmapped_source,
        isolated_theme,
        isolated_fonts,
        frozen_presentation,
        ExportSettings::default(),
    );
    let non_strict_unmapped_target = dir.path().join("non_strict_unmapped.pdf");
    let non_strict_unmapped_report = export_with_context_report_cancellable(
        &non_strict_unmapped_ctx,
        &non_strict_unmapped_target,
        &cancel,
        |_, _| {},
    )
    .expect("strict_fonts=false with unmapped char must succeed");
    assert!(
        non_strict_unmapped_report
            .diagnostics
            .iter()
            .any(|d| d.code == "pdf_missing_glyphs"),
        "non-strict unmapped glyph must emit pdf_missing_glyphs diagnostic: {:?}",
        non_strict_unmapped_report.diagnostics
    );
}

#[ignore]
#[test]
fn generate_m5c_acceptance_bundle() {
    let out_root = repo_root().join("target/m5c-acceptance");
    let pdfs_dir = out_root.join("pdfs");
    let reports_dir = out_root.join("reports");
    fs::create_dir_all(&pdfs_dir).expect("create target/m5c-acceptance/pdfs");
    fs::create_dir_all(&reports_dir).expect("create target/m5c-acceptance/reports");

    // Clean prior PDFs so reruns do not hit AlreadyExists.
    for entry in fs::read_dir(&pdfs_dir).expect("read pdfs dir").flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("pdf") {
            let _ = fs::remove_file(path);
        }
    }

    let cancel = AtomicBool::new(false);
    let fonts_sys = load_vellum_fonts(true);
    let fonts_isolated = load_vellum_fonts(false);
    let fonts_system_only = Arc::new(FrozenFontBundle::system_only(1));

    let default_vellum_pres = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides::default(),
        &ExportSettings::default(),
        "Vellum",
    );
    let explicit_dark_pres = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides {
            style: Some(ExportStyleMode::FollowDocument),
            paper_pattern: Some(false),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );
    let explicit_pattern_pres = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides {
            style: Some(ExportStyleMode::PrintLight),
            paper_pattern: Some(true),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );

    let multipage_dark_md = build_multipage_markdown("霞墨显式深色多页导出样本", true);
    let multipage_dots_md = build_multipage_markdown("霞墨点阵纸纹多页导出样本", true);
    let multipage_ruled_md = build_multipage_markdown("霞墨横线纸纹多页导出样本", true);

    let legacy_md = "\
# Legacy Preset Acceptance Sample

This document verifies backward compatibility with the Technical (A4) and Classic (Letter) PDF presets.

## Three-Line Table & Code

```rust
fn legacy_preset_check(x: i32) -> i32 {
    x * 2
}
```

| Preset | Paper | Table Style |
| --- | --- | --- |
| Technical | A4 | Grid |
| Classic | Letter | Three-Line |
";

    let isolated_md = "\
# 零系统文楷隔离导出验证

本样本在关闭系统字体扫描的隔离环境中导出，验证随包霞鹜文楷与 JetBrains Mono 三字重独立工作。

行内代码：`isolated_regular()`、*`isolated_italic`*、**`isolated_bold`**。

```rust
// 隔离环境注释斜体
fn isolated_bundle_ok() -> bool {
    true
}
```
";

    // Build decoy fontdb with jb.regular + system fonts loaded before bundled assets.
    let mut decoy_db = resvg::usvg::fontdb::Database::new();
    if let Some(jb) = fonts_sys.assets.iter().find(|a| a.id == "jb.regular") {
        decoy_db.load_font_data((*jb.bytes).clone());
    }
    decoy_db.load_system_fonts();
    let mut decoy_bundle = (*fonts_sys).clone();
    decoy_bundle.fontdb = Arc::new(decoy_db);
    let decoy_fonts = Arc::new(decoy_bundle);

    let tech_settings = ExportSettings {
        pdf_paper: "a4".to_owned(),
        pdf_theme: "technical".to_owned(),
        pdf_show_page_numbers: true,
        ..ExportSettings::default()
    };
    let classic_settings = ExportSettings {
        pdf_paper: "letter".to_owned(),
        pdf_theme: "classic".to_owned(),
        pdf_show_page_numbers: true,
        ..ExportSettings::default()
    };

    let jobs: Vec<(&str, ExportContext)> = vec![
        (
            "01_vellum_light_showcase",
            build_pdf_context(
                SAMPLE_SHOWCASE,
                vellum_theme_snapshot(false, ExportPaperPattern::Plain, &fonts_sys),
                fonts_sys.clone(),
                default_vellum_pres.clone(),
                ExportSettings::default(),
            ),
        ),
        (
            "02_vellum_dark_doc_default_print_light",
            build_pdf_context(
                SAMPLE_SHOWCASE,
                vellum_theme_snapshot(true, ExportPaperPattern::Plain, &fonts_sys),
                fonts_sys.clone(),
                default_vellum_pres.clone(),
                ExportSettings::default(),
            ),
        ),
        (
            "03_vellum_explicit_dark",
            build_pdf_context(
                &multipage_dark_md,
                vellum_theme_snapshot(true, ExportPaperPattern::Plain, &fonts_sys),
                fonts_sys.clone(),
                explicit_dark_pres,
                ExportSettings::default(),
            ),
        ),
        (
            "04_vellum_dots_pattern",
            build_pdf_context(
                &multipage_dots_md,
                vellum_theme_snapshot(false, ExportPaperPattern::Dots, &fonts_sys),
                fonts_sys.clone(),
                explicit_pattern_pres.clone(),
                ExportSettings::default(),
            ),
        ),
        (
            "05_vellum_ruled_pattern",
            build_pdf_context(
                &multipage_ruled_md,
                vellum_theme_snapshot(false, ExportPaperPattern::Ruled, &fonts_sys),
                fonts_sys.clone(),
                explicit_pattern_pres,
                ExportSettings::default(),
            ),
        ),
        (
            "06_legacy_technical_a4",
            build_pdf_context(
                legacy_md,
                Arc::new(ExportThemeSnapshot::fallback(false)),
                fonts_system_only.clone(),
                ExportPresentation::resolve(
                    ExportFormat::Pdf,
                    &ExportOverrides {
                        style: Some(ExportStyleMode::ExistingPreset {
                            preset: "technical".to_owned(),
                        }),
                        ..ExportOverrides::default()
                    },
                    &tech_settings,
                    "github",
                ),
                tech_settings,
            ),
        ),
        (
            "07_legacy_classic_letter",
            build_pdf_context(
                legacy_md,
                Arc::new(ExportThemeSnapshot::fallback(false)),
                fonts_system_only,
                ExportPresentation::resolve(
                    ExportFormat::Pdf,
                    &ExportOverrides {
                        style: Some(ExportStyleMode::ExistingPreset {
                            preset: "classic".to_owned(),
                        }),
                        ..ExportOverrides::default()
                    },
                    &classic_settings,
                    "papyrus-tex-fl",
                ),
                classic_settings,
            ),
        ),
        (
            "08_unicode_homoglyphs_rtl_combining_rare",
            build_pdf_context(
                SAMPLE_UNICODE,
                vellum_theme_snapshot(false, ExportPaperPattern::Plain, &fonts_sys),
                fonts_sys.clone(),
                default_vellum_pres.clone(),
                ExportSettings::default(),
            ),
        ),
        (
            "09_isolated_no_system_wenkai",
            build_pdf_context(
                isolated_md,
                vellum_theme_snapshot(false, ExportPaperPattern::Plain, &fonts_isolated),
                fonts_isolated,
                default_vellum_pres.clone(),
                ExportSettings::default(),
            ),
        ),
        (
            "10_decoy_same_name_system_font",
            build_pdf_context(
                isolated_md,
                vellum_theme_snapshot(false, ExportPaperPattern::Plain, &decoy_fonts),
                decoy_fonts,
                default_vellum_pres,
                ExportSettings::default(),
            ),
        ),
    ];

    let mut reports_map: BTreeMap<String, Value> = BTreeMap::new();
    for (stem, ctx) in &jobs {
        let target = pdfs_dir.join(format!("{stem}.pdf"));
        let report = export_with_context_report_cancellable(ctx, &target, &cancel, |_, _| {})
            .unwrap_or_else(|e| panic!("failed to export acceptance PDF `{stem}`: {e}"));
        reports_map.insert((*stem).to_owned(), report_to_json(&report));
    }

    let manifest = build_acceptance_manifest();
    fs::write(
        out_root.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).expect("serialize manifest.json"),
    )
    .expect("write manifest.json");

    fs::write(
        reports_dir.join("rust_export_reports.json"),
        serde_json::to_string_pretty(&reports_map).expect("serialize rust_export_reports.json"),
    )
    .expect("write rust_export_reports.json");
}

fn seg(label: &str, text: &str, allow_nfc: bool, exact_codepoints: bool) -> Value {
    json!({
        "label": label,
        "text": text,
        "allow_nfc": allow_nfc,
        "exact_codepoints": exact_codepoints,
    })
}

fn math_probe(label: &str, tex: &str, probe: &str) -> Value {
    json!({
        "label": label,
        "tex": tex,
        "probe": probe,
    })
}

fn build_acceptance_manifest() -> Value {
    let showcase_segments = vec![
        seg("h1_title", "霞墨原生矢量 PDF 综合排版样本", false, false),
        seg("highlight_text", "重点荧光笔高亮批注", false, false),
        seg("code_regular", "render_pdf_page()", false, false),
        seg("code_italic", "italic_token", false, false),
        seg("code_bold", "bold_symbol", false, false),
        seg(
            "code_block_line",
            "fn compute_vellum_layout(pages: usize) -> usize {",
            false,
            false,
        ),
        seg("merged_table_cell", "RaTeX 原生路径", false, false),
        seg("multipage_table_cell", "子集化 CID 字体", false, false),
        seg("equation_tag", "(1)", false, false),
        seg(
            "footnote_text",
            "本脚注用于验证原生矢量 PDF 导出中的脚注排版与正文引用一致性。",
            false,
            false,
        ),
    ];
    let showcase_math_probes = vec![
        math_probe(
            "native_vector_katex_greek_outline",
            r"\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2} + \textcolor{red}{\alpha} + \textcolor{black}{\beta} \quad \text{矢量公式}",
            "\u{03B1}",
        ),
        math_probe(
            "native_vector_cjk_fallback_text",
            r"\text{矢量公式}",
            "矢量公式",
        ),
        math_probe(
            "nested_colored_chinese_tag",
            r"\frac{\sqrt{x^2+1}}{\sum_{i=1}^n i} + \textcolor{red}{a} + \textcolor{black}{b} + c \quad \text{中文说明} \tag{1}",
            "(1)",
        ),
    ];

    let unicode_segments = vec![
        seg("cjk_prose", "中文正文与生僻字验证", false, false),
        seg("rare_cjk_ext_b", "𠮷", false, true),
        seg("cjk_variant", "﨑", false, true),
        seg("homoglyph_middle_dot", "\u{00B7}", false, true),
        seg("homoglyph_bullet_operator", "\u{2219}", false, true),
        seg("homoglyph_bullet", "\u{2022}", false, true),
        seg(
            "homoglyph_sequence",
            "\u{00B7}\u{2219}\u{2022}",
            false,
            true,
        ),
        seg("rtl_arabic", "مرحبا بالعالم", false, false),
        seg("rtl_hebrew", "שלום עולם", false, false),
        seg("combining_e_acute", "e\u{0301}", true, false),
        seg(
            "combining_a_diaeresis_acute",
            "a\u{0308}\u{0301}",
            true,
            false,
        ),
        seg("code_regular", "regular_code", false, false),
        seg("code_italic", "italic_code", false, false),
        seg("code_bold", "bold_code", false, false),
        seg("equation_tag", "(1)", false, false),
        seg("footnote_text", "复杂脚本测试脚注条目。", false, false),
    ];
    let unicode_math_probes = vec![math_probe(
        "nested_tag_1",
        r"\frac{\sqrt{x^2+1}}{\sum_{i=1}^n i} \tag{1}",
        "(1)",
    )];

    json!({
        "cases": {
            "01_vellum_light_showcase": {
                "expected_segments": showcase_segments,
                "vector_math_probes": showcase_math_probes,
            },
            "02_vellum_dark_doc_default_print_light": {
                "expected_segments": [
                    seg("h1_title", "霞墨原生矢量 PDF 综合排版样本", false, false),
                    seg("code_block_line", "fn compute_vellum_layout(pages: usize) -> usize {", false, false),
                    seg("equation_tag", "(1)", false, false),
                ],
                "vector_math_probes": [
                    math_probe("inline_colored", r"x^2 + \textcolor{red}{y}", "x"),
                ],
            },
            "03_vellum_explicit_dark": {
                "expected_segments": [
                    seg("h1_title", "霞墨显式深色多页导出样本", false, false),
                    seg("highlight_text", "半透明荧光笔高亮", false, false),
                    seg("code_line", "fn page_helper(n: usize) -> usize { n + 1 }", false, false),
                    seg("section_26", "第 26 节 连续分页段落", false, false),
                ],
                "vector_math_probes": [
                    math_probe("dark_math", r"E = mc^2 + \textcolor{red}{\Delta}", "E"),
                ],
            },
            "04_vellum_dots_pattern": {
                "expected_segments": [
                    seg("h1_title", "霞墨点阵纸纹多页导出样本", false, false),
                    seg("section_26", "第 26 节 连续分页段落", false, false),
                ],
                "vector_math_probes": [],
            },
            "05_vellum_ruled_pattern": {
                "expected_segments": [
                    seg("h1_title", "霞墨横线纸纹多页导出样本", false, false),
                    seg("section_26", "第 26 节 连续分页段落", false, false),
                ],
                "vector_math_probes": [],
            },
            "06_legacy_technical_a4": {
                "expected_segments": [
                    seg("h1_title", "Legacy Preset Acceptance Sample", false, false),
                    seg("code_line", "fn legacy_preset_check(x: i32) -> i32 {", false, false),
                    seg("table_cell", "Technical", false, false),
                ],
                "vector_math_probes": [],
            },
            "07_legacy_classic_letter": {
                "expected_segments": [
                    seg("h1_title", "Legacy Preset Acceptance Sample", false, false),
                    seg("table_cell", "Three-Line", false, false),
                ],
                "vector_math_probes": [],
            },
            "08_unicode_homoglyphs_rtl_combining_rare": {
                "expected_segments": unicode_segments,
                "vector_math_probes": unicode_math_probes,
            },
            "09_isolated_no_system_wenkai": {
                "expected_segments": [
                    seg("h1_title", "零系统文楷隔离导出验证", false, false),
                    seg("code_regular", "isolated_regular()", false, false),
                    seg("code_italic", "isolated_italic", false, false),
                    seg("code_bold", "isolated_bold", false, false),
                ],
                "vector_math_probes": [],
            },
            "10_decoy_same_name_system_font": {
                "expected_segments": [
                    seg("h1_title", "零系统文楷隔离导出验证", false, false),
                    seg("code_line", "fn isolated_bundle_ok() -> bool {", false, false),
                ],
                "vector_math_probes": [],
            },
        }
    })
}
