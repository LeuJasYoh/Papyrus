// Copyright (c) 2026 LeuJasYoh and Papyrus contributors
// SPDX-License-Identifier: MIT

//! M6 acceptance & parity tests covering F01, R01, X01, X02, and X03.
//!
//! Uses the canonical M6 short sample verbatim from `Vellum_Dev_Plan.md`, a
//! 200-paragraph generated long document, and `fixtures/showcase/中文排版综合示范.md`
//! with real bundled fonts from `assets/fonts/`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use flate2::read::ZlibDecoder;
use papyrus_config::{DialectOptions, ExportSettings};
use papyrus_media::diagram::DiagramPalette;
use papyrus_media::export::assets::{FULL_CJK_BASE64_BYTES, LIGHTWEIGHT_CODE_BASE64_BUDGET};
use papyrus_media::export::css::{BODY_FONT_ALIAS, CODE_FONT_ALIAS};
use papyrus_media::export::{export_html_to_path, html_with_presentation};
use papyrus_media::font_assets::{Catalog, load as load_font_asset};
use papyrus_media::math::{self, Item as MathItem, Style as MathStyle, resolve_math_color};
use papyrus_media::pdf::{
    PdfExportReport, export_with_context_cancellable, export_with_context_report_cancellable,
};
use papyrus_media::render_snapshot::{
    ExportColor, ExportContext, ExportContextParams, ExportDiagnostic, ExportDiagnosticSeverity,
    ExportFormat, ExportOverrides, ExportPaperPattern, ExportPresentation, ExportStyleMode,
    ExportThemeSnapshot, FrozenFontBundle, HtmlDelivery, OffscreenContext,
    diagram_font_spec_from_frozen,
};
use papyrus_media::render_style::{DiagramFontSpec, RenderStyle, color_from_rgb_u8};
use papyrus_media::rich;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const VELLUM_REQUIRED_FONTS: &[&str] = &["wenkai.regular", "jb.regular", "jb.italic", "jb.bold"];
const WENKAI_MANIFEST_SHA256: &str =
    "9fe0868ce1910bfab748506c4d01015f257a1bcbc4ef08658b1744a6548ddc90";
const WENKAI_OFL_REL: &str = "lxgw-wenkai/OFL.txt";
const JB_OFL_REL: &str = "jetbrains-mono/OFL.txt";

/// Canonical M6 short sample verbatim from `Vellum_Dev_Plan.md` lines 476–533.
const M6_CANONICAL_SHORT_SAMPLE: &str = "# Vellum · 光与材料

> 第一页写下“观察、假设与验证”——一段含中文标点、English、数字 3.14159 和省略号……的文字。
> 续行中有 ==在纸面上跨越多个视觉行的重点，包含 **中英混排 OpenType**、温度 23 ℃、反应 ⇌ 与行内 $x_i^2$，接下来继续写到足以在窄窗口自动换行的位置。==

> [!CAUTION]
> 注意氧化还原方向，复核样本编号[^1]。

向量 ↦ 与箭头 →，罕见字 𠮷、𰻞、龘，组合音 e\u{0301}，家庭 👨‍👩‍👧‍👦，العربية 123 (ABC)，سلام，بَ。
[复现实验](#记录) 与 B 站编号、H₂O、Na⁺、SO₄²⁻、μm、αβγ、∇、∞。

---

## 记录

~~~rust
// 注释中文 A -> B，保留 0O、1lI 与字面 !=
let sample = [\"中文\", \"0123\", \"A==B\"];
let relation = 3 <= 5 && 6 != 2;
~~~

| 项目 | 结果 | 单位 |
| :--- | ---: | :--- |
| 长度 | 12.35 | mm |
| 频率 | $f=1/T$ | Hz |

行内 $a+\\color{red}{b}$ 与 $\\text{中文说明}+z$。

$$
\\begin{pmatrix}
\\frac{a_{i^2}}{\\sqrt{1+\\frac{x}{y}}} & \\int_0^1 x^2\\,dx \\\\
\\left(\\sum_{k=1}^n k\\right) & \\textcolor{black}{z}
\\end{pmatrix}
$$

~~~mermaid
flowchart TB
A[中文实验] --> B[ภาษาไทยดี]
A --> C[測定結果]
B --> D[LongEnglishIdentifierForWrapping]
C --> D
~~~

~~~mermaid
flowchart LR
A[\"$$x^2$$\"] --> B[Result]
style B fill:#FFE3C8,stroke:#984B36,color:#303632
~~~

[^1]: 复核样品后记录 H₂O 和 $\\ce{CO2}$。
";

const M6_PMATRIX_TEX: &str = r"\begin{pmatrix}
\frac{a_{i^2}}{\sqrt{1+\frac{x}{y}}} & \int_0^1 x^2\,dx \\
\left(\sum_{k=1}^n k\right) & \textcolor{black}{z}
\end{pmatrix}";

const M6_MERMAID_TB: &str = "flowchart TB\n\
A[中文实验] --> B[ภาษาไทยดี]\n\
A --> C[測定結果]\n\
B --> D[LongEnglishIdentifierForWrapping]\n\
C --> D\n";

const M6_MERMAID_LR_MATH: &str = "flowchart LR\n\
A[\"$$x^2$$\"] --> B[Result]\n\
style B fill:#FFE3C8,stroke:#984B36,color:#303632\n";

/// Pure Chinese prose sample with >= 100 CJK Unified Ideographs and zero code spans or fences.
const SAMPLE_100_CJK: &str = "\
# 静夜墨韵百字稿

夜色渐深，窗外微风拂过青瓦与疏竹，案头素纸泛出柔和暖意。写作本是一件需要沉心静气的事情，字句在纸面缓缓落定，行距舒展而有呼吸，读者不必在刺眼的白光与拥挤的排布之间疲于奔命。我们希望每一篇长文在离开编辑器之后，依然保有最初落笔时的温润质感、清晰层次与克制留白。无论是书信、笔记、札记，还是漫长的研究手稿，都值得在离线环境里安稳保存、从容阅读与长久流传。";

/// Mixed CJK + 3-weight JetBrains Mono code sample (Regular, Italic, Bold).
const SAMPLE_CODE_3_WEIGHTS: &str = r##"# 中英代码三字重校验

本段包含常规行内代码 `render_vellum()`、斜体行内代码 *`italic_token`* 与粗体行内代码 **`bold_symbol`**，并附带 Rust 代码块验证三字重嵌入与预算。

```rust
// 注释触发斜体，关键字触发粗体
fn check_weights(a: i32, b: i32) -> bool {
    let relation = a <= b && a != 0;
    relation
}
```
"##;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crate parent")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn load_showcase_markdown() -> String {
    let path = repo_root().join("fixtures/showcase/中文排版综合示范.md");
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read showcase fixture {}: {e}", path.display()))
}

/// Build a 200-paragraph long document based on the canonical M6 short sample,
/// preserving the unique H1 (`# Vellum · 光与材料`) and unique `[^1]` footnote.
/// When `use_backticks` is true, replaces `~~~` fences with ` ``` ` fences.
fn build_200_paragraph_doc(use_backticks: bool) -> String {
    let base = if use_backticks {
        M6_CANONICAL_SHORT_SAMPLE.replace("~~~", "```")
    } else {
        M6_CANONICAL_SHORT_SAMPLE.to_owned()
    };
    let footnote_marker = "\n[^1]: ";
    let (body, footnote) = base
        .split_once(footnote_marker)
        .expect("canonical sample must contain unique [^1] footnote");

    let mut out = String::with_capacity(body.len() + 200 * 180 + footnote.len() + 32);
    out.push_str(body);
    out.push_str("\n\n## 长文重复校验段落\n\n");
    for idx in 1..=200 {
        out.push_str(&format!(
            "第 {idx} 段：观察、假设与验证贯穿长文排布，English 混排、数字 3.14159、反应 ⇌、温度 23 ℃ 与行内代码 `sample_{idx} != 0` 在分页与跨页字体子集复用中保持一致。\n\n"
        ));
    }
    out.push_str("[^1]: ");
    out.push_str(footnote);
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn base64_decode(input: &str) -> Vec<u8> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }

    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    assert_eq!(bytes.len() % 4, 0, "invalid base64 length: {}", bytes.len());
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.as_chunks::<4>().0 {
        let a = val(chunk[0]).expect("valid base64 char 0");
        let b = val(chunk[1]).expect("valid base64 char 1");
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2]).expect("valid base64 char 2");
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3]).expect("valid base64 char 3");
                out.push((c << 6) | d);
            }
        }
    }
    out
}

fn percent_decode_to_utf8(input: &str) -> String {
    fn hex_val(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }

    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).expect("percent-decoded path must be valid UTF-8")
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
        base.paper.background = ExportColor::rgb(0x20, 0x26, 0x26);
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
        base.paper.background = ExportColor::rgb(0xF8, 0xF6, 0xF0);
        base.paper.surface = ExportColor::rgb(0xF2, 0xF0, 0xE9);
        base.paper.code = ExportColor::rgb(0xEF, 0xED, 0xE6);
        base.paper.pattern_color = ExportColor::rgb(0x52, 0x64, 0x5E);
        base.ink.body = ExportColor::rgb(0x30, 0x36, 0x32);
        base.ink.secondary = ExportColor::rgb(0x60, 0x64, 0x5F);
        base.ink.heading = ExportColor::rgb(0x28, 0x57, 0x75);
        base.ink.link = ExportColor::rgb(0x28, 0x57, 0x75);
        base.ink.annotation = ExportColor::rgb(0x98, 0x4B, 0x36);
        base.ink.highlight = ExportColor::rgb(0xF3, 0xCB, 0x48);
        base.ink.rule = ExportColor::rgb(0x52, 0x64, 0x5E);
        base.ink.selection = ExportColor::rgb(0xC7, 0xDF, 0xED);
        base.ink.selection_text = ExportColor::rgb(0x15, 0x2F, 0x42);
        base.ink.math = ExportColor::rgb(0x30, 0x36, 0x32);
        base.ink.diagram_line = ExportColor::rgb(0x28, 0x57, 0x75);
        base.ink.diagram_fill = ExportColor::rgb(0xEF, 0xED, 0xE6);
        base.ink.diagram_text = ExportColor::rgb(0x30, 0x36, 0x32);
        base.ink.syntax_comment = ExportColor::rgb(0x55, 0x5F, 0x55);
        base.ink.syntax_keyword = ExportColor::rgb(0x28, 0x57, 0x75);
        base.ink.syntax_string = ExportColor::rgb(0x80, 0x41, 0x32);
    }

    base.paper.pattern = pattern;
    base.paper.spacing_px = match pattern {
        ExportPaperPattern::Ruled => 30.6,
        ExportPaperPattern::Plain | ExportPaperPattern::Dots => 24.0,
    };
    base.paper.dot_radius_px = 1.2;
    base.paper.rule_width_px = 0.75;
    base.paper.pattern_opacity = match pattern {
        ExportPaperPattern::Plain => 0.0,
        ExportPaperPattern::Dots => 0.08,
        ExportPaperPattern::Ruled => 0.05,
    };
    base.ink.highlight_opacity = 0.24;

    base.typography.column_width_px = 800.0;
    base.typography.paragraph_gap_em = 0.65;
    base.typography.heading_scales = [1.65, 1.35, 1.15, 1.08, 1.0, 1.0];
    base.typography.h1_centered = false;
    base.typography.heading_underline_h1_h2 = false;
    base.typography.table_three_line = false;
    base.typography.code_block_radius_px = 0.0;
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
            paper: color_from_rgb_u8(0x20, 0x26, 0x26, 0xFF),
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
            paper: color_from_rgb_u8(0xF8, 0xF6, 0xF0, 0xFF),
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

fn github_light_theme_snapshot() -> Arc<ExportThemeSnapshot> {
    let mut base = ExportThemeSnapshot::fallback(false);
    base.id = "github".to_owned();
    base.name = "GitHub Light".to_owned();
    base.is_dark = false;
    base.is_legacy_preset = true;
    base.diagram_style = RenderStyle::new(
        false,
        "github",
        DiagramPalette {
            dark: false,
            paper: color_from_rgb_u8(0xFF, 0xFF, 0xFF, 0xFF),
            surface: color_from_rgb_u8(0xFA, 0xFA, 0xFA, 0xFF),
            canvas_border: color_from_rgb_u8(0xE7, 0xE7, 0xE7, 0xFF),
            diagram_fill: color_from_rgb_u8(0xF8, 0xF8, 0xF8, 0xFF),
            diagram_line: color_from_rgb_u8(0x41, 0x83, 0xC4, 0xFF),
            diagram_text: color_from_rgb_u8(0x33, 0x33, 0x33, 0xFF),
            text_secondary: color_from_rgb_u8(0x77, 0x77, 0x77, 0xFF),
            text_muted: color_from_rgb_u8(0x77, 0x77, 0x77, 0xFF),
            accent: color_from_rgb_u8(0x41, 0x83, 0xC4, 0xFF),
            annotation: color_from_rgb_u8(0xCF, 0x22, 0x2E, 0xFF),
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
    );
    Arc::new(base)
}

fn m6_dialect() -> DialectOptions {
    DialectOptions {
        enable_highlight: true,
        ..DialectOptions::default()
    }
}

fn build_context(
    source: &str,
    format: ExportFormat,
    presentation: ExportPresentation,
    export_settings: ExportSettings,
    theme: Arc<ExportThemeSnapshot>,
    fonts: Arc<FrozenFontBundle>,
) -> ExportContext {
    ExportContext::new(ExportContextParams {
        document_version: 1,
        content_id: 1,
        source: Arc::from(source),
        document_path: None,
        dialect: m6_dialect(),
        format,
        presentation,
        export_settings,
        theme,
        fonts,
        extra_diagnostics: Vec::new(),
    })
}

fn extract_style_block(html: &str) -> Option<&str> {
    let (_, after_open) = html.split_once("<style>")?;
    let (css, _) = after_open.split_once("</style>")?;
    Some(css)
}

fn extract_all_ttf_base64_payloads(html: &str) -> Vec<String> {
    let mut payloads = Vec::new();
    let needle = "data:font/ttf;base64,";
    let mut rest = html;
    while let Some((_, after)) = rest.split_once(needle) {
        let end = after.find(['"', '\'', ')']).unwrap_or(after.len());
        payloads.push(after[..end].to_owned());
        rest = &after[end..];
    }
    payloads
}

fn extract_all_relative_urls(html: &str) -> Vec<String> {
    let mut urls = Vec::new();
    if let Some(css) = extract_style_block(html) {
        let mut rest = css;
        while let Some((_, after)) = rest.split_once("url(\"") {
            if let Some((u, tail)) = after.split_once("\")") {
                if !u.starts_with("data:") {
                    urls.push(u.to_owned());
                }
                rest = tail;
            } else {
                break;
            }
        }
    }
    let mut rest = html;
    while let Some((_, after)) = rest.split_once("src=\"") {
        if let Some((u, tail)) = after.split_once('"') {
            if !u.starts_with("data:") {
                urls.push(u.to_owned());
            }
            rest = tail;
        } else {
            break;
        }
    }
    urls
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

fn fontdb_has_glyph(db: &resvg::usvg::fontdb::Database, ch: char) -> bool {
    for face_info in db.faces() {
        let found = db
            .with_face_data(face_info.id, |data, index| {
                ttf_parser::Face::parse(data, index)
                    .ok()
                    .is_some_and(|face| face.glyph_index(ch).is_some())
            })
            .unwrap_or(false);
        if found {
            return true;
        }
    }
    false
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else {
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

fn diagnostics_to_json(diags: &[ExportDiagnostic]) -> Vec<Value> {
    diags
        .iter()
        .map(|d| {
            json!({
                "code": d.code,
                "severity": match d.severity {
                    ExportDiagnosticSeverity::Info => "info",
                    ExportDiagnosticSeverity::Warning => "warning",
                    ExportDiagnosticSeverity::Error => "error",
                },
                "message": d.message,
            })
        })
        .collect()
}

// ============================================================================
// 1. F01: cmap rare-char verification & dynamic fallback / all-chain-missing
// ============================================================================

#[test]
fn f01_cmap_rare_chars_and_dynamic_fallback_diagnostics() {
    let wenkai = load_font_asset(&repo_root(), "wenkai.regular").expect("load wenkai.regular");
    let wenkai_face = ttf_parser::Face::parse(&wenkai.data, 0).expect("parse wenkai.regular");

    // Explicitly check canonical M6 rare chars against bundled wenkai.regular cmap.
    let rare_hits: Vec<(char, u32, Option<u16>)> = ['𠮷', '𰻞', '龘']
        .into_iter()
        .map(|ch| (ch, ch as u32, wenkai_face.glyph_index(ch).map(|g| g.0)))
        .collect();
    // 龘 (U+9F98) is in BMP and covered by LXGW WenKai; record all three explicitly.
    assert!(
        rare_hits
            .iter()
            .any(|(ch, _, gid)| *ch == '龘' && gid.is_some()),
        "expected wenkai.regular to cover 龘 (U+9F98), hits={rare_hits:?}"
    );
    println!("F01 wenkai.regular rare cmap hits: {rare_hits:?}");

    // Build a system-only fontdb to dynamically pick:
    // (a) a scalar missing from wenkai.regular that IS present in system fontdb;
    // (b) a scalar missing from BOTH bundled fonts AND system fontdb.
    let mut sys_db = resvg::usvg::fontdb::Database::new();
    sys_db.load_system_fonts();

    let bundled_fonts = load_vellum_fonts(true);
    let bundled_has_glyph = |ch: char| {
        bundled_fonts.assets.iter().any(|asset| {
            ttf_parser::Face::parse(&asset.bytes, asset.face_index)
                .ok()
                .is_some_and(|face| face.glyph_index(ch).is_some())
        })
    };

    let sys_fallback_candidates = [
        'ا', 'س', 'ب', 'ก', 'ข', 'ภ', '😀', '𠮷', '𰻞', 'अ', 'א', 'ש',
    ];
    let system_present_char = sys_fallback_candidates
        .into_iter()
        .find(|&ch| wenkai_face.glyph_index(ch).is_none() && fontdb_has_glyph(&sys_db, ch))
        .expect(
            "Windows system fontdb must provide at least one scalar missing from wenkai.regular",
        );

    let missing_everywhere_candidates = [
        '\u{10FFFD}',
        '\u{10FFFE}',
        '\u{E001}',
        '\u{F0001}',
        '\u{10ABCD}',
    ];
    let all_chain_missing_char = missing_everywhere_candidates
        .into_iter()
        .find(|&ch| !bundled_has_glyph(ch) && !fontdb_has_glyph(&sys_db, ch))
        .expect("must find a Unicode scalar missing from both bundled and system fonts");

    println!(
        "F01 dynamic picks: system_fallback=U+{:04X} ({system_present_char}), all_chain_missing=U+{:04X}",
        system_present_char as u32, all_chain_missing_char as u32
    );

    let dir = tempfile::tempdir().expect("tempdir");
    let cancel = AtomicBool::new(false);
    let theme = vellum_theme_snapshot(false, ExportPaperPattern::Plain, &bundled_fonts);

    // Export (a) system-fallback scalar: must succeed cleanly with zero missing-glyph diagnostics.
    let sys_doc = format!("# 系统回退验证\n\n正文含文楷与系统回退字符：{system_present_char}。\n");
    let non_strict_pres = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides::default(),
        &ExportSettings::default(),
        "Vellum",
    );
    let sys_ctx = build_context(
        &sys_doc,
        ExportFormat::Pdf,
        non_strict_pres.clone(),
        ExportSettings::default(),
        theme.clone(),
        bundled_fonts.clone(),
    );
    let sys_pdf = dir.path().join("system_fallback.pdf");
    let sys_report = export_with_context_report_cancellable(&sys_ctx, &sys_pdf, &cancel, |_, _| {})
        .expect("PDF export with system-present fallback char must succeed");
    assert!(sys_pdf.is_file());
    assert!(
        !sys_report
            .diagnostics
            .iter()
            .any(|d| d.code == "pdf_missing_glyphs"),
        "system-present fallback char U+{:04X} should not trigger pdf_missing_glyphs: {:?}",
        system_present_char as u32,
        sys_report.diagnostics
    );

    // Export (b) all-chain-missing scalar: non-strict succeeds with honest `pdf_missing_glyphs`
    // diagnostic; strict fails before creating the target file.
    let missing_doc = format!(
        "# 全链缺字验证\n\n系统回退：{system_present_char}；全链缺字：{all_chain_missing_char}。\n"
    );
    let non_strict_ctx = build_context(
        &missing_doc,
        ExportFormat::Pdf,
        non_strict_pres,
        ExportSettings::default(),
        theme.clone(),
        bundled_fonts.clone(),
    );
    let missing_pdf = dir.path().join("all_chain_missing.pdf");
    let missing_report =
        export_with_context_report_cancellable(&non_strict_ctx, &missing_pdf, &cancel, |_, _| {})
            .expect("non-strict PDF with all-chain-missing scalar must succeed with diagnostic");
    assert!(missing_pdf.is_file());
    assert!(
        missing_report
            .diagnostics
            .iter()
            .any(|d| d.code == "pdf_missing_glyphs"),
        "all-chain-missing scalar U+{:04X} must emit pdf_missing_glyphs diagnostic: {:?}",
        all_chain_missing_char as u32,
        missing_report.diagnostics
    );

    let strict_pres = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides {
            strict_fonts: Some(true),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );
    let strict_ctx = build_context(
        &missing_doc,
        ExportFormat::Pdf,
        strict_pres,
        ExportSettings::default(),
        theme,
        bundled_fonts,
    );
    let strict_pdf = dir.path().join("strict_all_chain_missing.pdf");
    let strict_err =
        export_with_context_report_cancellable(&strict_ctx, &strict_pdf, &cancel, |_, _| {})
            .expect_err("strict PDF with all-chain-missing scalar must fail");
    assert!(
        matches!(
            strict_err.kind(),
            io::ErrorKind::InvalidData | io::ErrorKind::NotFound
        ),
        "unexpected strict error kind: {:?}",
        strict_err.kind()
    );
    assert!(
        !strict_pdf.exists(),
        "strict failure must abort before writing target PDF"
    );
}

// ============================================================================
// 2. R01: Math metrics / color-origin & Mermaid dual-pipeline theme parity
// ============================================================================

#[test]
fn r01_math_metrics_color_origin_and_mermaid_theme_parity() {
    let fonts = load_vellum_fonts(true);
    let vellum_light = vellum_theme_snapshot(false, ExportPaperPattern::Plain, &fonts);
    let vellum_dark = vellum_theme_snapshot(true, ExportPaperPattern::Plain, &fonts);
    let github_light = github_light_theme_snapshot();

    // (a) Pure-KaTeX formula width/height/depth metrics are identical between Vellum and legacy.
    let pure_katex = r"\frac{a_{i^2}}{\sqrt{1+\frac{x}{y}}} + \int_0^1 x^2\,dx";
    let scene_a = math::layout(
        pure_katex,
        MathStyle::Display,
        &BTreeMap::new().into_iter().collect(),
    )
    .expect("layout pure KaTeX A");
    let scene_b = math::layout(pure_katex, MathStyle::Display, &Default::default())
        .expect("layout pure KaTeX B");
    assert_eq!(scene_a.width.to_bits(), scene_b.width.to_bits());
    assert_eq!(scene_a.height.to_bits(), scene_b.height.to_bits());
    assert_eq!(scene_a.depth.to_bits(), scene_b.depth.to_bits());
    assert!(scene_a.width > 0.0 && scene_a.height > 0.0);

    // (b) M6 pmatrix preserves `\textcolor{black}{z}` as explicit #000000 while default items
    // follow `ink.math` (light #303632 vs dark #DEDFD5).
    let pmatrix_scene = math::layout(M6_PMATRIX_TEX, MathStyle::Display, &Default::default())
        .expect("pmatrix scene");
    let dark_ink = vellum_dark.ink.math.to_rgba_f32();
    let light_ink = vellum_light.ink.math.to_rgba_f32();

    let mut foreground_count = 0usize;
    let mut explicit_black_count = 0usize;
    for item in &pmatrix_scene.items {
        let color = match item {
            MathItem::Glyph { color, .. }
            | MathItem::Line { color, .. }
            | MathItem::Rect { color, .. }
            | MathItem::Path { color, .. } => color,
        };
        if color.foreground {
            foreground_count += 1;
            let resolved_dark = resolve_math_color(color, dark_ink);
            let resolved_light = resolve_math_color(color, light_ink);
            assert!((resolved_dark[0] - dark_ink[0]).abs() < 1e-4);
            assert!((resolved_light[0] - light_ink[0]).abs() < 1e-4);
        } else if color.rgba[0] < 0.01 && color.rgba[1] < 0.01 && color.rgba[2] < 0.01 {
            explicit_black_count += 1;
            let resolved_dark = resolve_math_color(color, dark_ink);
            assert!(
                resolved_dark[0] < 0.01 && resolved_dark[1] < 0.01 && resolved_dark[2] < 0.01,
                "explicit \\textcolor{{black}}{{z}} must stay #000000 even in dark mode, got {resolved_dark:?}"
            );
        }
    }
    assert!(foreground_count > 5, "expected foreground math items");
    assert!(
        explicit_black_count >= 1,
        "expected explicit black item for \\textcolor{{black}}{{z}}"
    );

    let pmatrix_dark_svg =
        rich::math_svg_rgba(M6_PMATRIX_TEX, true, dark_ink).expect("pmatrix dark svg");
    let pmatrix_light_svg =
        rich::math_svg_rgba(M6_PMATRIX_TEX, true, light_ink).expect("pmatrix light svg");
    assert_ne!(pmatrix_dark_svg, pmatrix_light_svg);
    let dark_svg_norm = pmatrix_dark_svg.to_ascii_lowercase().replace(' ', "");
    assert!(
        dark_svg_norm.contains("#000000") || dark_svg_norm.contains("rgb(0,0,0)"),
        "dark pmatrix SVG must preserve explicit black \\textcolor{{black}}{{z}}"
    );
    assert!(
        dark_svg_norm.contains("#dedfd5") || dark_svg_norm.contains("rgb(222,223,213)"),
        "dark pmatrix SVG must paint default items with Vellum Dark ink.math"
    );

    // (c) Inline `$a+\color{red}{b}$` keeps explicit red `b` + default `a`; `$\text{中文说明}+z$` succeeds.
    let inline_color_scene =
        math::layout(r"a+\color{red}{b}", MathStyle::Text, &Default::default())
            .expect("inline colored math scene");
    let mut has_default_item = false;
    let mut has_explicit_red = false;
    for item in &inline_color_scene.items {
        let color = match item {
            MathItem::Glyph { color, .. }
            | MathItem::Line { color, .. }
            | MathItem::Rect { color, .. }
            | MathItem::Path { color, .. } => color,
        };
        if color.foreground {
            has_default_item = true;
        } else if color.rgba[0] > 0.8 && color.rgba[1] < 0.1 && color.rgba[2] < 0.1 {
            has_explicit_red = true;
        }
    }
    assert!(
        has_default_item,
        "inline a+\\color{{red}}{{b}} must keep default foreground `a`"
    );
    assert!(
        has_explicit_red,
        "inline a+\\color{{red}}{{b}} must keep explicit red `b`"
    );

    let light_offscreen = OffscreenContext::from_theme_and_fonts(
        &vellum_light,
        &fonts,
        2.0,
        Some([0xFA, 0xF8, 0xF3, 0xFF]),
        false,
    );
    let dark_offscreen = OffscreenContext::from_theme_and_fonts(
        &vellum_dark,
        &fonts,
        2.0,
        Some([0x1E, 0x20, 0x1E, 0xFF]),
        false,
    );
    let cjk_math_img =
        rich::math_preview_with_context(r"\text{中文说明}+z", false, &light_offscreen)
            .expect("inline CJK math preview");
    assert!(cjk_math_img.width() > 20 && cjk_math_img.height() > 10);

    // (d) Both M6 Mermaid diagrams across Vellum Light, Vellum Dark, and GitHub Light.
    let tb_light_1 =
        rich::diagram_svg_with_style(M6_MERMAID_TB, &vellum_light.diagram_style).expect("tb light");
    let tb_dark =
        rich::diagram_svg_with_style(M6_MERMAID_TB, &vellum_dark.diagram_style).expect("tb dark");
    let tb_github = rich::diagram_svg_with_style(M6_MERMAID_TB, &github_light.diagram_style)
        .expect("tb github");
    let tb_light_2 = rich::diagram_svg_with_style(M6_MERMAID_TB, &vellum_light.diagram_style)
        .expect("tb light repeat");
    assert_ne!(tb_light_1.svg, tb_dark.svg);
    assert_ne!(tb_light_1.svg, tb_github.svg);
    assert_ne!(tb_dark.svg, tb_github.svg);
    assert_eq!(
        tb_light_1.svg, tb_light_2.svg,
        "Light -> Dark -> GitHub -> Light must not suffer cross-theme cache contamination"
    );

    let (tb_light_png, tb_light_sz) =
        rich::diagram_preview_with_context(M6_MERMAID_TB, &light_offscreen)
            .expect("tb light raster");
    let (tb_dark_png, tb_dark_sz) =
        rich::diagram_preview_with_context(M6_MERMAID_TB, &dark_offscreen).expect("tb dark raster");
    assert!(tb_light_sz.0 > 50.0 && tb_light_sz.1 > 50.0);
    assert!(tb_dark_sz.0 > 50.0 && tb_dark_sz.1 > 50.0);
    assert_ne!(
        tb_light_png.get_pixel(0, 0).0,
        tb_dark_png.get_pixel(0, 0).0
    );

    let lr_light = rich::diagram_svg_with_style(M6_MERMAID_LR_MATH, &vellum_light.diagram_style)
        .expect("lr math light");
    let lr_dark = rich::diagram_svg_with_style(M6_MERMAID_LR_MATH, &vellum_dark.diagram_style)
        .expect("lr math dark");
    let lr_github = rich::diagram_svg_with_style(M6_MERMAID_LR_MATH, &github_light.diagram_style)
        .expect("lr math github");
    assert_ne!(lr_light.svg, lr_dark.svg);
    assert_ne!(lr_light.svg, lr_github.svg);

    // Explicit `style B fill:#FFE3C8,stroke:#984B36,color:#303632` preserved verbatim in both themes.
    for (tag, svg) in [("light", &lr_light.svg), ("dark", &lr_dark.svg)] {
        let lower = svg.to_ascii_lowercase();
        assert!(
            lower.contains("#ffe3c8"),
            "M6 LR diagram ({tag}) must preserve explicit fill #FFE3C8"
        );
        assert!(
            lower.contains("#984b36"),
            "M6 LR diagram ({tag}) must preserve explicit stroke #984B36"
        );
        assert!(
            lower.contains("#303632"),
            "M6 LR diagram ({tag}) must preserve explicit text color #303632"
        );
    }
    // Diagram default text/math role matches theme palette.
    assert!(lr_light.svg.to_ascii_lowercase().contains("#f8f6f0"));
    assert!(lr_dark.svg.to_ascii_lowercase().contains("#202626"));
    assert!(
        lr_dark.svg.to_ascii_lowercase().contains("#dedfd5")
            || lr_dark
                .svg
                .to_ascii_lowercase()
                .replace(' ', "")
                .contains("rgb(222,223,213)"),
        "dark LR diagram with $$x^2$$ must use Vellum dark diagram_text ink"
    );

    let (lr_light_png, lr_light_sz) =
        rich::diagram_preview_with_context(M6_MERMAID_LR_MATH, &light_offscreen)
            .expect("lr light raster");
    let (lr_dark_png, lr_dark_sz) =
        rich::diagram_preview_with_context(M6_MERMAID_LR_MATH, &dark_offscreen)
            .expect("lr dark raster");
    assert!(lr_light_sz.0 > 40.0 && lr_light_sz.1 > 20.0);
    assert!(lr_dark_sz.0 > 40.0 && lr_dark_sz.1 > 20.0);
    assert_ne!(
        lr_light_png.get_pixel(0, 0).0,
        lr_dark_png.get_pixel(0, 0).0
    );
}

// ============================================================================
// 3. X01 / X03: HTML 3-delivery modes, relocation, budgets & PlainHtml parity
// ============================================================================

#[test]
fn x01_x03_html_three_delivery_modes_relocation_and_plain_html_parity() {
    let fonts = load_vellum_fonts(true);
    let theme = vellum_theme_snapshot(false, ExportPaperPattern::Plain, &fonts);
    let cancel = AtomicBool::new(false);

    let make_pres = |delivery: HtmlDelivery, full_cjk: bool| {
        ExportPresentation::resolve(
            ExportFormat::Html,
            &ExportOverrides {
                style: Some(ExportStyleMode::FollowDocument),
                html_delivery: Some(delivery),
                embed_full_cjk: Some(full_cjk),
                ..ExportOverrides::default()
            },
            &ExportSettings::default(),
            "Vellum",
        )
    };

    // (a) 100-CJK pure Chinese sample, 3-weight code sample, and M6 canonical short sample.
    for (name, source, expected_code_faces) in [
        ("cjk100", SAMPLE_100_CJK, 0usize),
        ("code3", SAMPLE_CODE_3_WEIGHTS, 3usize),
        ("m6_short", M6_CANONICAL_SHORT_SAMPLE, 3usize),
    ] {
        // 1. Lightweight SingleFile: ZERO WenKai payload anywhere in HTML, JetBrains Mono only for used faces.
        let light_ctx = build_context(
            source,
            ExportFormat::Html,
            make_pres(HtmlDelivery::SingleFile, false),
            ExportSettings::default(),
            theme.clone(),
            fonts.clone(),
        );
        let (light_html, light_report) = html_with_presentation(&light_ctx, &cancel)
            .unwrap_or_else(|e| panic!("{name} light: {e}"));
        assert_eq!(
            light_report.cjk_base64_bytes, 0,
            "{name} lightweight must have 0 CJK base64"
        );
        assert!(
            light_report.code_base64_bytes <= LIGHTWEIGHT_CODE_BASE64_BUDGET,
            "{name} code_base64_bytes={} exceeds budget {}",
            light_report.code_base64_bytes,
            LIGHTWEIGHT_CODE_BASE64_BUDGET
        );
        assert_eq!(
            light_report.fonts.len(),
            expected_code_faces,
            "{name} lightweight font count mismatch: {:?}",
            light_report.fonts
        );
        assert!(!light_html.contains(BODY_FONT_ALIAS));
        for payload in extract_all_ttf_base64_payloads(&light_html) {
            let hash = sha256_hex(&base64_decode(&payload));
            assert_ne!(
                hash, WENKAI_MANIFEST_SHA256,
                "{name} lightweight HTML must NEVER contain WenKai base64 payload"
            );
        }

        // 2. Full-CJK SingleFile: EXACTLY 1 WenKai Regular Base64 payload + OFL license notice.
        let full_ctx = build_context(
            source,
            ExportFormat::Html,
            make_pres(HtmlDelivery::SingleFile, true),
            ExportSettings::default(),
            theme.clone(),
            fonts.clone(),
        );
        let (full_html, full_report) = html_with_presentation(&full_ctx, &cancel)
            .unwrap_or_else(|e| panic!("{name} full: {e}"));
        assert_eq!(
            full_report.cjk_base64_bytes, FULL_CJK_BASE64_BYTES,
            "{name} full CJK base64 delta mismatch"
        );
        let full_hashes: Vec<String> = extract_all_ttf_base64_payloads(&full_html)
            .iter()
            .map(|p| sha256_hex(&base64_decode(p)))
            .collect();
        let wenkai_occurrences = full_hashes
            .iter()
            .filter(|h| h.as_str() == WENKAI_MANIFEST_SHA256)
            .count();
        assert_eq!(
            wenkai_occurrences, 1,
            "{name} full single-file must contain EXACTLY 1 WenKai payload"
        );
        assert!(
            full_html.contains("SIL OPEN FONT LICENSE"),
            "{name} full single-file must include OFL license notice"
        );

        // 3. Offline Directory + copy/relocation to a Chinese+space directory (`中文 搬迁 目录`).
        let temp = tempfile::tempdir().expect("tempdir");
        let export_dir = temp.path().join(format!("{name}_origin"));
        fs::create_dir_all(&export_dir).unwrap();
        let target_html = export_dir.join("doc.html");
        let dir_ctx = build_context(
            source,
            ExportFormat::Html,
            make_pres(HtmlDelivery::Directory, false),
            ExportSettings::default(),
            theme.clone(),
            fonts.clone(),
        );
        let dir_report = export_html_to_path(&dir_ctx, &target_html, &cancel)
            .unwrap_or_else(|e| panic!("{name} directory: {e}"));
        assert_eq!(dir_report.delivery, HtmlDelivery::Directory);
        assert_eq!(dir_report.fonts.len(), 4);
        assert!(
            export_dir
                .join("doc.assets/licenses")
                .join(WENKAI_OFL_REL)
                .is_file()
        );
        assert!(
            export_dir
                .join("doc.assets/licenses")
                .join(JB_OFL_REL)
                .is_file()
        );

        let relocated_dir = temp.path().join("中文 搬迁 目录").join(name);
        copy_dir_recursive(&export_dir, &relocated_dir).expect("copy directory bundle");
        fs::remove_dir_all(&export_dir).expect("remove original export dir");

        let moved_html =
            fs::read_to_string(relocated_dir.join("doc.html")).expect("read moved html");
        let urls = extract_all_relative_urls(&moved_html);
        assert!(
            urls.len() >= 4,
            "{name} relocated HTML must reference at least 4 font assets, got {}",
            urls.len()
        );
        for url in &urls {
            let decoded = percent_decode_to_utf8(url);
            let resolved = relocated_dir.join(&decoded);
            assert!(
                resolved.is_file(),
                "{name} relocated relative URL `{url}` missing at {}",
                resolved.display()
            );
        }
    }

    // (b) PlainHtml has no Vellum CSS or font regression.
    let plain_pres = ExportPresentation::resolve(
        ExportFormat::PlainHtml,
        &ExportOverrides::default(),
        &ExportSettings::default(),
        "Vellum",
    );
    let plain_ctx = build_context(
        M6_CANONICAL_SHORT_SAMPLE,
        ExportFormat::PlainHtml,
        plain_pres,
        ExportSettings::default(),
        theme,
        fonts,
    );
    let (plain_html, plain_report) =
        html_with_presentation(&plain_ctx, &cancel).expect("plain html export");
    assert!(!plain_html.contains("<style"));
    assert!(!plain_html.contains(BODY_FONT_ALIAS));
    assert!(!plain_html.contains(CODE_FONT_ALIAS));
    assert!(plain_report.fonts.is_empty());
}

// ============================================================================
// 4. X01 / X03: PDF full matrix & black-box stream verification
// ============================================================================

#[test]
fn x01_x03_pdf_full_matrix_and_blackbox_stream_checks() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fonts = load_vellum_fonts(true);
    let system_only = Arc::new(FrozenFontBundle::system_only(1));
    let cancel = AtomicBool::new(false);

    let default_pres = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides::default(),
        &ExportSettings::default(),
        "Vellum",
    );
    assert_eq!(default_pres.style, ExportStyleMode::PrintLight);
    assert!(!default_pres.paper_pattern);

    // 1. Vellum Light default (no pattern) on canonical M6 short sample.
    let light_ctx = build_context(
        M6_CANONICAL_SHORT_SAMPLE,
        ExportFormat::Pdf,
        default_pres.clone(),
        ExportSettings::default(),
        vellum_theme_snapshot(false, ExportPaperPattern::Plain, &fonts),
        fonts.clone(),
    );
    let light_pdf = dir.path().join("vellum_light_default.pdf");
    let light_report =
        export_with_context_report_cancellable(&light_ctx, &light_pdf, &cancel, |_, _| {})
            .expect("vellum light default PDF");
    let light_bytes = fs::read(&light_pdf).unwrap();
    assert!(light_bytes.starts_with(b"%PDF-1.4\n"));
    assert!(!light_report.used_paper_pattern_xobject);
    assert!(find_bytes(&light_bytes, b"/FontFile2 ").is_some());
    assert!(find_bytes(&light_bytes, b"/CIDToGIDMap").is_some());
    assert!(find_bytes(&light_bytes, b"/ToUnicode").is_some());
    let light_pages = extract_pdf_pages(&light_bytes);
    assert!(
        light_pages
            .iter()
            .any(|p| p.content_stream.contains("/ActualText")),
        "M6 short sample with combining mark e\\u{{0301}}/RTL must emit /ActualText in PDF stream"
    );

    // 2. Vellum Dark default -> PrintLight (light variant bg, no dark paper fill, no pattern).
    let dark_print_light_ctx = build_context(
        M6_CANONICAL_SHORT_SAMPLE,
        ExportFormat::Pdf,
        default_pres,
        ExportSettings::default(),
        vellum_theme_snapshot(true, ExportPaperPattern::Plain, &fonts),
        fonts.clone(),
    );
    let dark_pl_pdf = dir.path().join("vellum_dark_default_printlight.pdf");
    let dark_pl_report = export_with_context_report_cancellable(
        &dark_print_light_ctx,
        &dark_pl_pdf,
        &cancel,
        |_, _| {},
    )
    .expect("vellum dark PrintLight PDF");
    assert!(!dark_pl_report.used_paper_pattern_xobject);
    let dark_pl_bytes = fs::read(&dark_pl_pdf).unwrap();
    for page in extract_pdf_pages(&dark_pl_bytes) {
        assert!(
            !page.content_stream.contains("0.1255 0.1490 0.1490 rg 0 0"),
            "PrintLight must not paint dark background #202626"
        );
    }

    // 3. Vellum Dark explicit FollowDocument (dark bg on every page).
    let dark_explicit_pres = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides {
            style: Some(ExportStyleMode::FollowDocument),
            paper_pattern: Some(false),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );
    let dark_explicit_ctx = build_context(
        M6_CANONICAL_SHORT_SAMPLE,
        ExportFormat::Pdf,
        dark_explicit_pres,
        ExportSettings::default(),
        vellum_theme_snapshot(true, ExportPaperPattern::Plain, &fonts),
        fonts.clone(),
    );
    let dark_exp_pdf = dir.path().join("vellum_dark_explicit.pdf");
    export_with_context_report_cancellable(&dark_explicit_ctx, &dark_exp_pdf, &cancel, |_, _| {})
        .expect("vellum dark explicit PDF");
    let dark_exp_bytes = fs::read(&dark_exp_pdf).unwrap();
    let dark_exp_pages = extract_pdf_pages(&dark_exp_bytes);
    assert!(!dark_exp_pages.is_empty());
    for page in &dark_exp_pages {
        assert!(
            page.content_stream
                .starts_with("q 0.1255 0.1490 0.1490 rg 0 0 "),
            "explicit dark FollowDocument must paint #202626 background on every page"
        );
    }

    // 4. Vellum Light explicit Dots & explicit Ruled (shared Form XObject `/PatBg`).
    for (tag, pattern) in [
        ("dots", ExportPaperPattern::Dots),
        ("ruled", ExportPaperPattern::Ruled),
    ] {
        let pres = ExportPresentation::resolve(
            ExportFormat::Pdf,
            &ExportOverrides {
                style: Some(ExportStyleMode::PrintLight),
                paper_pattern: Some(true),
                ..ExportOverrides::default()
            },
            &ExportSettings::default(),
            "Vellum",
        );
        let ctx = build_context(
            M6_CANONICAL_SHORT_SAMPLE,
            ExportFormat::Pdf,
            pres,
            ExportSettings::default(),
            vellum_theme_snapshot(false, pattern, &fonts),
            fonts.clone(),
        );
        let pdf_path = dir.path().join(format!("vellum_light_{tag}.pdf"));
        let report = export_with_context_report_cancellable(&ctx, &pdf_path, &cancel, |_, _| {})
            .unwrap_or_else(|e| panic!("vellum {tag} PDF: {e}"));
        assert!(report.used_paper_pattern_xobject);
        let bytes = fs::read(&pdf_path).unwrap();
        assert_eq!(count_bytes(&bytes, b"/Subtype /Form"), 1);
        for page in extract_pdf_pages(&bytes) {
            assert!(page.dict.contains("/PatBg "));
            assert!(page.content_stream.contains("q /PatBg Do Q"));
        }
    }

    // 5. Legacy Technical (A4) & Classic (Letter) + Vellum Letter.
    let tech_settings = ExportSettings {
        pdf_paper: "a4".to_owned(),
        pdf_theme: "technical".to_owned(),
        ..ExportSettings::default()
    };
    let tech_ctx = build_context(
        M6_CANONICAL_SHORT_SAMPLE,
        ExportFormat::Pdf,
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
        Arc::new(ExportThemeSnapshot::fallback(false)),
        system_only.clone(),
    );
    let tech_pdf = dir.path().join("legacy_technical.pdf");
    export_with_context_report_cancellable(&tech_ctx, &tech_pdf, &cancel, |_, _| {})
        .expect("legacy technical A4 PDF");
    let tech_bytes = fs::read(&tech_pdf).unwrap();
    assert!(find_bytes(&tech_bytes, b"/MediaBox [0 0 595.28 841.89]").is_some());

    let classic_settings = ExportSettings {
        pdf_paper: "letter".to_owned(),
        pdf_theme: "classic".to_owned(),
        ..ExportSettings::default()
    };
    let classic_ctx = build_context(
        M6_CANONICAL_SHORT_SAMPLE,
        ExportFormat::Pdf,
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
        Arc::new(ExportThemeSnapshot::fallback(false)),
        system_only,
    );
    let classic_pdf = dir.path().join("legacy_classic.pdf");
    export_with_context_report_cancellable(&classic_ctx, &classic_pdf, &cancel, |_, _| {})
        .expect("legacy classic Letter PDF");
    let classic_bytes = fs::read(&classic_pdf).unwrap();
    assert!(find_bytes(&classic_bytes, b"/MediaBox [0 0 612.00 792.00]").is_some());

    let letter_settings = ExportSettings {
        pdf_paper: "letter".to_owned(),
        ..ExportSettings::default()
    };
    let vellum_letter_ctx = build_context(
        M6_CANONICAL_SHORT_SAMPLE,
        ExportFormat::Pdf,
        ExportPresentation::resolve(
            ExportFormat::Pdf,
            &ExportOverrides::default(),
            &letter_settings,
            "Vellum",
        ),
        letter_settings,
        vellum_theme_snapshot(false, ExportPaperPattern::Plain, &fonts),
        fonts.clone(),
    );
    let vellum_letter_pdf = dir.path().join("vellum_letter.pdf");
    export_with_context_report_cancellable(
        &vellum_letter_ctx,
        &vellum_letter_pdf,
        &cancel,
        |_, _| {},
    )
    .expect("vellum Letter PDF");
    let vellum_letter_bytes = fs::read(&vellum_letter_pdf).unwrap();
    assert!(find_bytes(&vellum_letter_bytes, b"/MediaBox [0 0 612.00 792.00]").is_some());

    // 6. 200-paragraph multi-page doc (backtick fence variant) verifying cross-page subset sharing.
    let doc_200 = build_200_paragraph_doc(true);
    let long_ctx = build_context(
        &doc_200,
        ExportFormat::Pdf,
        ExportPresentation::resolve(
            ExportFormat::Pdf,
            &ExportOverrides::default(),
            &ExportSettings::default(),
            "Vellum",
        ),
        ExportSettings::default(),
        vellum_theme_snapshot(false, ExportPaperPattern::Plain, &fonts),
        fonts,
    );
    let long_pdf = dir.path().join("vellum_200para.pdf");
    let long_report =
        export_with_context_report_cancellable(&long_ctx, &long_pdf, &cancel, |_, _| {})
            .expect("200-paragraph PDF export");
    assert!(
        long_report.page_count >= 6,
        "200-paragraph doc must span many pages, got {}",
        long_report.page_count
    );
    let long_bytes = fs::read(&long_pdf).unwrap();
    assert!(long_bytes.starts_with(b"%PDF-1.4\n"));
    assert!(find_bytes(&long_bytes, b"%%EOF").is_some());
    assert!(find_bytes(&long_bytes, b"/FontFile2 ").is_some());
    assert!(find_bytes(&long_bytes, b"/CIDToGIDMap").is_some());
    assert!(find_bytes(&long_bytes, b"/ToUnicode").is_some());
    let font_file2_count = count_bytes(&long_bytes, b"/FontFile2 ");
    assert!(
        font_file2_count <= long_report.used_fonts.len(),
        "font subsets must be shared across all {} pages (FontFile2={font_file2_count}, used_fonts={})",
        long_report.page_count,
        long_report.used_fonts.len()
    );
    let long_pages = extract_pdf_pages(&long_bytes);
    assert_eq!(long_pages.len(), long_report.page_count);
    assert!(
        long_pages
            .iter()
            .any(|p| p.content_stream.contains("/ActualText")),
        "200-paragraph doc must retain /ActualText in page streams"
    );
}

// ============================================================================
// 5. X02: Cancel, write-failure, and existing-target protection
// ============================================================================

#[test]
fn x02_cancel_write_failure_and_existing_target_protection() {
    let fonts = load_vellum_fonts(true);
    let theme = vellum_theme_snapshot(false, ExportPaperPattern::Plain, &fonts);
    let never_cancel = AtomicBool::new(false);
    let pre_canceled = AtomicBool::new(true);

    let sentinel_bytes = b"PAPYRUS-M6-SENTINEL-TARGET-DO-NOT-MODIFY-0123456789";
    let sentinel_sha = sha256_hex(sentinel_bytes);

    // --- HTML Directory ---
    let html_dir = tempfile::tempdir().expect("html tempdir");
    let existing_html = html_dir.path().join("sentinel.html");
    fs::write(&existing_html, sentinel_bytes).expect("seed sentinel html");

    let html_dir_pres = ExportPresentation::resolve(
        ExportFormat::Html,
        &ExportOverrides {
            style: Some(ExportStyleMode::FollowDocument),
            html_delivery: Some(HtmlDelivery::Directory),
            embed_full_cjk: Some(false),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );
    let html_ctx = build_context(
        M6_CANONICAL_SHORT_SAMPLE,
        ExportFormat::Html,
        html_dir_pres,
        ExportSettings::default(),
        theme.clone(),
        fonts.clone(),
    );

    // (a) Cancel on existing sentinel target -> Interrupted, sentinel SHA-256 unchanged, zero leaked temps.
    let err = export_html_to_path(&html_ctx, &existing_html, &pre_canceled)
        .expect_err("canceled HTML directory export must fail");
    assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    assert_eq!(sha256_hex(&fs::read(&existing_html).unwrap()), sentinel_sha);

    // (b) Existing target overwrite protection -> AlreadyExists, sentinel SHA-256 unchanged.
    let err = export_html_to_path(&html_ctx, &existing_html, &never_cancel)
        .expect_err("existing HTML target must fail with AlreadyExists");
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(sha256_hex(&fs::read(&existing_html).unwrap()), sentinel_sha);

    // (c) Write failure when parent path is a regular file (cannot create dir / write) -> Err,
    // no leaked staging files in parent folder.
    let file_blocker = html_dir.path().join("not-a-dir");
    fs::write(&file_blocker, b"blocker").unwrap();
    let bad_html_target = file_blocker.join("out.html");
    assert!(export_html_to_path(&html_ctx, &bad_html_target, &never_cancel).is_err());
    assert!(file_blocker.is_file());

    // (d) Write failure colliding with an existing directory -> Err.
    let colliding_html_dir = html_dir.path().join("collide.html");
    fs::create_dir_all(&colliding_html_dir).unwrap();
    assert!(export_html_to_path(&html_ctx, &colliding_html_dir, &never_cancel).is_err());

    let html_entries: BTreeSet<String> = fs::read_dir(html_dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        html_entries,
        BTreeSet::from([
            "collide.html".to_owned(),
            "not-a-dir".to_owned(),
            "sentinel.html".to_owned(),
        ]),
        "zero staging temp files or directories may leak in HTML parent folder: {html_entries:?}"
    );

    // --- PDF ---
    let pdf_dir = tempfile::tempdir().expect("pdf tempdir");
    let existing_pdf = pdf_dir.path().join("sentinel.pdf");
    fs::write(&existing_pdf, sentinel_bytes).expect("seed sentinel pdf");

    let pdf_pres = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides::default(),
        &ExportSettings::default(),
        "Vellum",
    );
    let pdf_ctx = build_context(
        M6_CANONICAL_SHORT_SAMPLE,
        ExportFormat::Pdf,
        pdf_pres,
        ExportSettings::default(),
        theme,
        fonts,
    );

    // (a) Cancel on existing sentinel target -> Interrupted, sentinel SHA-256 unchanged.
    let err = export_with_context_cancellable(&pdf_ctx, &existing_pdf, &pre_canceled, |_, _| {})
        .expect_err("canceled PDF export must fail");
    assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    assert_eq!(sha256_hex(&fs::read(&existing_pdf).unwrap()), sentinel_sha);

    // (b) Existing target overwrite protection -> AlreadyExists, sentinel SHA-256 unchanged.
    let err = export_with_context_cancellable(&pdf_ctx, &existing_pdf, &never_cancel, |_, _| {})
        .expect_err("existing PDF target must fail with AlreadyExists");
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(sha256_hex(&fs::read(&existing_pdf).unwrap()), sentinel_sha);

    // (c) Write failure into nonexistent parent dir -> Err.
    let missing_pdf_parent = pdf_dir.path().join("nonexistent-subdir");
    let bad_pdf_target = missing_pdf_parent.join("out.pdf");
    assert!(
        export_with_context_cancellable(&pdf_ctx, &bad_pdf_target, &never_cancel, |_, _| {})
            .is_err()
    );
    assert!(!missing_pdf_parent.exists());

    // (d) Write failure colliding with an existing directory -> Err.
    let colliding_pdf_dir = pdf_dir.path().join("collide.pdf");
    fs::create_dir_all(&colliding_pdf_dir).unwrap();
    assert!(
        export_with_context_cancellable(&pdf_ctx, &colliding_pdf_dir, &never_cancel, |_, _| {})
            .is_err()
    );

    let pdf_entries: BTreeSet<String> = fs::read_dir(pdf_dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        pdf_entries,
        BTreeSet::from(["collide.pdf".to_owned(), "sentinel.pdf".to_owned()]),
        "zero staging temp files or directories may leak in PDF parent folder: {pdf_entries:?}"
    );
}

// ============================================================================
// 6. Ignored generator: produce real M6 acceptance artifacts & manifest.json
// ============================================================================

#[test]
#[ignore = "generates M6 acceptance export artifacts under target/m6-acceptance/exports/"]
fn generate_m6_acceptance_exports() {
    let out_root = repo_root().join("target/m6-acceptance/exports");
    if out_root.exists() {
        fs::remove_dir_all(&out_root).expect("clean target/m6-acceptance/exports");
    }
    fs::create_dir_all(&out_root).expect("create target/m6-acceptance/exports");

    let fonts = load_vellum_fonts(true);
    let system_only = Arc::new(FrozenFontBundle::system_only(1));
    let cancel = AtomicBool::new(false);

    let vellum_light_plain = vellum_theme_snapshot(false, ExportPaperPattern::Plain, &fonts);
    let vellum_light_dots = vellum_theme_snapshot(false, ExportPaperPattern::Dots, &fonts);
    let vellum_light_ruled = vellum_theme_snapshot(false, ExportPaperPattern::Ruled, &fonts);
    let vellum_dark_plain = vellum_theme_snapshot(true, ExportPaperPattern::Plain, &fonts);
    let showcase_md = load_showcase_markdown();
    let doc_200 = build_200_paragraph_doc(true);

    let mut manifest_entries: Vec<Value> = Vec::new();
    let record_file = |entries: &mut Vec<Value>,
                       rel_path: &str,
                       delivery_style: &str,
                       diagnostics: Vec<Value>| {
        let abs = out_root.join(rel_path);
        let bytes = fs::read(&abs)
            .unwrap_or_else(|e| panic!("failed to read generated artifact {}: {e}", abs.display()));
        entries.push(json!({
            "relative_path": rel_path,
            "bytes": bytes.len(),
            "delivery_style": delivery_style,
            "font_diagnostics": diagnostics,
            "sha256": sha256_hex(&bytes),
        }));
    };

    // --- HTML exports ---
    let html_pres = |delivery: HtmlDelivery, full_cjk: bool| {
        ExportPresentation::resolve(
            ExportFormat::Html,
            &ExportOverrides {
                style: Some(ExportStyleMode::FollowDocument),
                html_delivery: Some(delivery),
                embed_full_cjk: Some(full_cjk),
                ..ExportOverrides::default()
            },
            &ExportSettings::default(),
            "Vellum",
        )
    };

    let html_jobs: Vec<(
        &str,
        &str,
        &str,
        ExportPresentation,
        Arc<ExportThemeSnapshot>,
    )> = vec![
        (
            "short-dir/vellum_short.html",
            "html/directory/vellum-light",
            M6_CANONICAL_SHORT_SAMPLE,
            html_pres(HtmlDelivery::Directory, false),
            vellum_light_plain.clone(),
        ),
        (
            "short-lightweight.html",
            "html/lightweight-single-file/vellum-light",
            M6_CANONICAL_SHORT_SAMPLE,
            html_pres(HtmlDelivery::SingleFile, false),
            vellum_light_plain.clone(),
        ),
        (
            "short-full-cjk.html",
            "html/full-cjk-single-file/vellum-light",
            M6_CANONICAL_SHORT_SAMPLE,
            html_pres(HtmlDelivery::SingleFile, true),
            vellum_light_plain.clone(),
        ),
        (
            "cjk100-dir/cjk100.html",
            "html/directory/vellum-light",
            SAMPLE_100_CJK,
            html_pres(HtmlDelivery::Directory, false),
            vellum_light_plain.clone(),
        ),
        (
            "cjk100-lightweight.html",
            "html/lightweight-single-file/vellum-light",
            SAMPLE_100_CJK,
            html_pres(HtmlDelivery::SingleFile, false),
            vellum_light_plain.clone(),
        ),
        (
            "cjk100-full-cjk.html",
            "html/full-cjk-single-file/vellum-light",
            SAMPLE_100_CJK,
            html_pres(HtmlDelivery::SingleFile, true),
            vellum_light_plain.clone(),
        ),
        (
            "code3-lightweight.html",
            "html/lightweight-single-file/vellum-light",
            SAMPLE_CODE_3_WEIGHTS,
            html_pres(HtmlDelivery::SingleFile, false),
            vellum_light_plain.clone(),
        ),
        (
            "showcase-dir/showcase.html",
            "html/directory/vellum-light",
            &showcase_md,
            html_pres(HtmlDelivery::Directory, false),
            vellum_light_plain.clone(),
        ),
        (
            "showcase-lightweight.html",
            "html/lightweight-single-file/vellum-light",
            &showcase_md,
            html_pres(HtmlDelivery::SingleFile, false),
            vellum_light_plain.clone(),
        ),
        (
            "showcase-dark-lightweight.html",
            "html/lightweight-single-file/vellum-dark",
            &showcase_md,
            html_pres(HtmlDelivery::SingleFile, false),
            vellum_dark_plain.clone(),
        ),
    ];

    let mut short_dir_diags = Vec::new();
    for (rel, style_label, src, pres, theme) in html_jobs {
        let target = out_root.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let ctx = build_context(
            src,
            ExportFormat::Html,
            pres,
            ExportSettings::default(),
            theme,
            fonts.clone(),
        );
        let report = export_html_to_path(&ctx, &target, &cancel)
            .unwrap_or_else(|e| panic!("M6 HTML export `{rel}` failed: {e}"));
        let diags = diagnostics_to_json(&report.diagnostics);
        if rel == "short-dir/vellum_short.html" {
            short_dir_diags = diags.clone();
        }
        record_file(&mut manifest_entries, rel, style_label, diags);
    }

    // Actual copy of `short-dir` to `relocated/中文 搬迁 目录/`.
    let relocated_dir = out_root.join("relocated/中文 搬迁 目录");
    copy_dir_recursive(&out_root.join("short-dir"), &relocated_dir)
        .expect("copy short-dir to relocated Chinese+space path");
    record_file(
        &mut manifest_entries,
        "relocated/中文 搬迁 目录/vellum_short.html",
        "html/directory-relocated/vellum-light",
        short_dir_diags,
    );

    // --- PDF exports ---
    let pdf_default_pres = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides::default(),
        &ExportSettings::default(),
        "Vellum",
    );
    let pdf_dark_explicit_pres = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides {
            style: Some(ExportStyleMode::FollowDocument),
            paper_pattern: Some(false),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );
    let pdf_pattern_pres = ExportPresentation::resolve(
        ExportFormat::Pdf,
        &ExportOverrides {
            style: Some(ExportStyleMode::PrintLight),
            paper_pattern: Some(true),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );

    let tech_settings = ExportSettings {
        pdf_paper: "a4".to_owned(),
        pdf_theme: "technical".to_owned(),
        ..ExportSettings::default()
    };
    let classic_settings = ExportSettings {
        pdf_paper: "letter".to_owned(),
        pdf_theme: "classic".to_owned(),
        ..ExportSettings::default()
    };
    let letter_settings = ExportSettings {
        pdf_paper: "letter".to_owned(),
        ..ExportSettings::default()
    };

    let pdf_jobs: Vec<(&str, &str, ExportContext)> = vec![
        (
            "vellum-light-default.pdf",
            "pdf/vellum-light/print-light-no-pattern",
            build_context(
                M6_CANONICAL_SHORT_SAMPLE,
                ExportFormat::Pdf,
                pdf_default_pres.clone(),
                ExportSettings::default(),
                vellum_light_plain.clone(),
                fonts.clone(),
            ),
        ),
        (
            "vellum-dark-default-printlight.pdf",
            "pdf/vellum-dark/default-print-light",
            build_context(
                M6_CANONICAL_SHORT_SAMPLE,
                ExportFormat::Pdf,
                pdf_default_pres.clone(),
                ExportSettings::default(),
                vellum_dark_plain.clone(),
                fonts.clone(),
            ),
        ),
        (
            "vellum-dark-explicit.pdf",
            "pdf/vellum-dark/follow-document",
            build_context(
                M6_CANONICAL_SHORT_SAMPLE,
                ExportFormat::Pdf,
                pdf_dark_explicit_pres.clone(),
                ExportSettings::default(),
                vellum_dark_plain.clone(),
                fonts.clone(),
            ),
        ),
        (
            "vellum-light-dots.pdf",
            "pdf/vellum-light/dots-pattern",
            build_context(
                M6_CANONICAL_SHORT_SAMPLE,
                ExportFormat::Pdf,
                pdf_pattern_pres.clone(),
                ExportSettings::default(),
                vellum_light_dots,
                fonts.clone(),
            ),
        ),
        (
            "vellum-light-ruled.pdf",
            "pdf/vellum-light/ruled-pattern",
            build_context(
                M6_CANONICAL_SHORT_SAMPLE,
                ExportFormat::Pdf,
                pdf_pattern_pres,
                ExportSettings::default(),
                vellum_light_ruled,
                fonts.clone(),
            ),
        ),
        (
            "legacy-technical.pdf",
            "pdf/legacy-technical/a4",
            build_context(
                M6_CANONICAL_SHORT_SAMPLE,
                ExportFormat::Pdf,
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
                Arc::new(ExportThemeSnapshot::fallback(false)),
                system_only.clone(),
            ),
        ),
        (
            "legacy-classic.pdf",
            "pdf/legacy-classic/letter",
            build_context(
                M6_CANONICAL_SHORT_SAMPLE,
                ExportFormat::Pdf,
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
                Arc::new(ExportThemeSnapshot::fallback(false)),
                system_only,
            ),
        ),
        (
            "vellum-letter.pdf",
            "pdf/vellum-light/letter",
            build_context(
                M6_CANONICAL_SHORT_SAMPLE,
                ExportFormat::Pdf,
                pdf_default_pres.clone(),
                letter_settings,
                vellum_light_plain.clone(),
                fonts.clone(),
            ),
        ),
        (
            "vellum-200para.pdf",
            "pdf/vellum-light/200-paragraphs",
            build_context(
                &doc_200,
                ExportFormat::Pdf,
                pdf_default_pres.clone(),
                ExportSettings::default(),
                vellum_light_plain.clone(),
                fonts.clone(),
            ),
        ),
        (
            "showcase-vellum-light.pdf",
            "pdf/vellum-light/showcase",
            build_context(
                &showcase_md,
                ExportFormat::Pdf,
                pdf_default_pres,
                ExportSettings::default(),
                vellum_light_plain.clone(),
                fonts.clone(),
            ),
        ),
        (
            "showcase-vellum-dark.pdf",
            "pdf/vellum-dark/showcase-follow-document",
            build_context(
                &showcase_md,
                ExportFormat::Pdf,
                pdf_dark_explicit_pres,
                ExportSettings::default(),
                vellum_dark_plain.clone(),
                fonts.clone(),
            ),
        ),
    ];

    for (rel, style_label, ctx) in pdf_jobs {
        let target = out_root.join(rel);
        let report: PdfExportReport =
            export_with_context_report_cancellable(&ctx, &target, &cancel, |_, _| {})
                .unwrap_or_else(|e| panic!("M6 PDF export `{rel}` failed: {e}"));
        record_file(
            &mut manifest_entries,
            rel,
            style_label,
            diagnostics_to_json(&report.diagnostics),
        );
    }

    // --- Offscreen SVG/PNG diagrams & math SVGs ---
    let light_offscreen = OffscreenContext::from_theme_and_fonts(
        &vellum_light_plain,
        &fonts,
        2.0,
        Some([0xFA, 0xF8, 0xF3, 0xFF]),
        false,
    );

    let tb_light_svg =
        rich::diagram_svg_with_style(M6_MERMAID_TB, &vellum_light_plain.diagram_style)
            .expect("diagram-m6-tb-light.svg");
    fs::write(out_root.join("diagram-m6-tb-light.svg"), &tb_light_svg.svg).unwrap();
    record_file(
        &mut manifest_entries,
        "diagram-m6-tb-light.svg",
        "svg/mermaid-tb/vellum-light",
        Vec::new(),
    );

    let tb_dark_svg = rich::diagram_svg_with_style(M6_MERMAID_TB, &vellum_dark_plain.diagram_style)
        .expect("diagram-m6-tb-dark.svg");
    fs::write(out_root.join("diagram-m6-tb-dark.svg"), &tb_dark_svg.svg).unwrap();
    record_file(
        &mut manifest_entries,
        "diagram-m6-tb-dark.svg",
        "svg/mermaid-tb/vellum-dark",
        Vec::new(),
    );

    let (tb_light_png, _) = rich::diagram_preview_with_context(M6_MERMAID_TB, &light_offscreen)
        .expect("diagram-m6-tb-light.png");
    tb_light_png
        .save(out_root.join("diagram-m6-tb-light.png"))
        .unwrap();
    record_file(
        &mut manifest_entries,
        "diagram-m6-tb-light.png",
        "png/mermaid-tb/vellum-light",
        Vec::new(),
    );

    let lr_light_svg =
        rich::diagram_svg_with_style(M6_MERMAID_LR_MATH, &vellum_light_plain.diagram_style)
            .expect("diagram-m6-lr-math-light.svg");
    fs::write(
        out_root.join("diagram-m6-lr-math-light.svg"),
        &lr_light_svg.svg,
    )
    .unwrap();
    record_file(
        &mut manifest_entries,
        "diagram-m6-lr-math-light.svg",
        "svg/mermaid-lr-math/vellum-light",
        Vec::new(),
    );

    let lr_dark_svg =
        rich::diagram_svg_with_style(M6_MERMAID_LR_MATH, &vellum_dark_plain.diagram_style)
            .expect("diagram-m6-lr-math-dark.svg");
    fs::write(
        out_root.join("diagram-m6-lr-math-dark.svg"),
        &lr_dark_svg.svg,
    )
    .unwrap();
    record_file(
        &mut manifest_entries,
        "diagram-m6-lr-math-dark.svg",
        "svg/mermaid-lr-math/vellum-dark",
        Vec::new(),
    );

    let (lr_light_png, _) =
        rich::diagram_preview_with_context(M6_MERMAID_LR_MATH, &light_offscreen)
            .expect("diagram-m6-lr-math-light.png");
    lr_light_png
        .save(out_root.join("diagram-m6-lr-math-light.png"))
        .unwrap();
    record_file(
        &mut manifest_entries,
        "diagram-m6-lr-math-light.png",
        "png/mermaid-lr-math/vellum-light",
        Vec::new(),
    );

    let math_light_svg = rich::math_svg_rgba(
        M6_PMATRIX_TEX,
        true,
        vellum_light_plain.ink.math.to_rgba_f32(),
    )
    .expect("math-pmatrix-light.svg");
    fs::write(out_root.join("math-pmatrix-light.svg"), &math_light_svg).unwrap();
    record_file(
        &mut manifest_entries,
        "math-pmatrix-light.svg",
        "svg/math-pmatrix/vellum-light",
        Vec::new(),
    );

    let math_dark_svg = rich::math_svg_rgba(
        M6_PMATRIX_TEX,
        true,
        vellum_dark_plain.ink.math.to_rgba_f32(),
    )
    .expect("math-pmatrix-dark.svg");
    fs::write(out_root.join("math-pmatrix-dark.svg"), &math_dark_svg).unwrap();
    record_file(
        &mut manifest_entries,
        "math-pmatrix-dark.svg",
        "svg/math-pmatrix/vellum-dark",
        Vec::new(),
    );

    let manifest = json!({
        "schemaVersion": 1,
        "outputs": manifest_entries,
    });
    fs::write(
        out_root.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).expect("serialize manifest.json"),
    )
    .expect("write manifest.json");
}
