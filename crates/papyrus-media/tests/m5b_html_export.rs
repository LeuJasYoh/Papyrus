// Copyright (c) 2026 LeuJasYoh and Papyrus contributors
// SPDX-License-Identifier: MIT

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use papyrus_config::{DialectOptions, ExportSettings};
use papyrus_media::diagram::DiagramPalette;
use papyrus_media::export::assets::{
    FULL_CJK_BASE64_BYTES, FULL_SINGLE_FILE_ALL_FONTS_BASE64_BYTES, HtmlExportReport,
    LIGHTWEIGHT_CODE_BASE64_BUDGET,
};
use papyrus_media::export::css::{BODY_FONT_ALIAS, CODE_FONT_ALIAS};
use papyrus_media::export::{self, export_html_to_path, html_with_presentation};
use papyrus_media::font_assets::Catalog;
use papyrus_media::render_snapshot::{
    ExportColor, ExportContext, ExportContextParams, ExportFormat, ExportOverrides,
    ExportPaperPattern, ExportPresentation, ExportStyleMode, ExportThemeSnapshot, FrozenFontBundle,
    HtmlDelivery, diagram_font_spec_from_frozen,
};
use papyrus_media::render_style::{RenderStyle, color_from_rgb_u8};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const WENKAI_MANIFEST_SHA256: &str =
    "9fe0868ce1910bfab748506c4d01015f257a1bcbc4ef08658b1744a6548ddc90";
const WENKAI_OFL_REL: &str = "lxgw-wenkai/OFL.txt";
const JB_OFL_REL: &str = "jetbrains-mono/OFL.txt";

/// Pure Chinese prose sample with >= 100 CJK Unified Ideographs and zero code spans or fences.
const SAMPLE_100_CJK: &str = "\
# 静夜墨韵百字稿

夜色渐深，窗外微风拂过青瓦与疏竹，案头素纸泛出柔和暖意。写作本是一件需要沉心静气的事情，字句在纸面缓缓落定，行距舒展而有呼吸，读者不必在刺眼的白光与拥挤的排布之间疲于奔命。我们希望每一篇长文在离开编辑器之后，依然保有最初落笔时的温润质感、清晰层次与克制留白。无论是书信、笔记、札记，还是漫长的研究手稿，都值得在离线环境里安稳保存、从容阅读与长久流传。";

/// Rich mixed sample exercising headings, prose, links, highlight, blockquote, GFM table,
/// footnote, inline/display math, Mermaid with math, standalone SVG, local PNG, and all
/// three JetBrains Mono code faces (Regular, Italic, Bold).
const SAMPLE_MIXED_ALL_FEATURES: &str = r##"# 霞墨综合排版样本

本文检验离线导出对中文正文、[本地链接参考](https://example.invalid/papyrus-spec)、==重点高亮批注== 以及脚注引用[^1] 的综合呈现效果。

## 代码三字重与斜体检测

行内常规代码 `inline_fn()`、斜体行内代码 *`italic_code`* 与粗体行内代码 **`bold_code`** 应当分别触发常规、斜体与粗体等宽字形。

```rust
// Rust 注释触发 .hl-cmt 斜体字形
fn render_vellum_sample(count: usize) -> usize {
    let base = 42;
    base + count
}
```

> 纸墨之妙，在于静水深流：排版层次清晰而不喧宾夺主。

## 三线表与数学公式

| 交付形态 | 正文字体 | 代码字体 | 离线能力 |
| --- | --- | --- | --- |
| 离线目录 | 外置 TTF | 外置 TTF | 完整离线 |
| 轻量单文件 | 系统回退 | 按需内嵌 | 轻量分享 |
| 完整单文件 | 完整内嵌 | 按需内嵌 | 单文件离线 |

行内数学公式：$x^2 + \textcolor{red}{y}$，以及独立块级数学公式：

$$E = mc^2 + \textcolor{black}{0}$$

## 流程图与矢量图形

```mermaid
flowchart LR
    A["输入 $$a+\textcolor{red}{b}$$"] --> B["离线渲染"]
```

<svg xmlns="http://www.w3.org/2000/svg" width="180" height="48" viewBox="0 0 180 48">
  <rect x="2" y="2" width="176" height="44" rx="6" fill="#F3EFE6" stroke="#2D5F7E" stroke-width="2"/>
  <text x="90" y="29" text-anchor="middle" font-size="14" fill="#2A2723">独立矢量图</text>
</svg>

![本地示意图](local-diagram.png)

[^1]: 本脚注用于验证导出样式中的脚注分割线与回跳链接。
"##;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crate parent")
        .parent()
        .expect("workspace root")
        .to_path_buf()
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

struct ManifestEntry {
    path: String,
    id: Option<String>,
    bytes: u64,
    sha256: String,
}

fn load_font_manifest() -> Vec<ManifestEntry> {
    let manifest_path = repo_root().join("assets/fonts/manifest.json");
    let raw = fs::read_to_string(&manifest_path).expect("read assets/fonts/manifest.json");
    let parsed: Value = serde_json::from_str(&raw).expect("parse assets/fonts/manifest.json");
    parsed["files"]
        .as_array()
        .expect("manifest files array")
        .iter()
        .map(|entry| ManifestEntry {
            path: entry["path"].as_str().expect("path").to_owned(),
            id: entry["id"].as_str().map(str::to_owned),
            bytes: entry["bytes"].as_u64().expect("bytes"),
            sha256: entry["sha256"].as_str().expect("sha256").to_owned(),
        })
        .collect()
}

fn manifest_by_id() -> BTreeMap<String, (u64, String)> {
    load_font_manifest()
        .into_iter()
        .filter_map(|e| e.id.map(|id| (id, (e.bytes, e.sha256))))
        .collect()
}

fn manifest_by_path() -> BTreeMap<String, (u64, String)> {
    load_font_manifest()
        .into_iter()
        .map(|e| (e.path, (e.bytes, e.sha256)))
        .collect()
}

fn load_all_vellum_fonts() -> Arc<FrozenFontBundle> {
    let root = repo_root();
    let catalog = Catalog::default();
    let required_ids = vec![
        "wenkai.regular".to_owned(),
        "jb.regular".to_owned(),
        "jb.italic".to_owned(),
        "jb.bold".to_owned(),
    ];
    let bundle = FrozenFontBundle::from_catalog(&root, &catalog, &required_ids, 1, false);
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
    base.paper.spacing_px = 24.0;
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
    base.typography.h1_centered = true;
    base.typography.heading_underline_h1_h2 = true;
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

fn m5b_dialect() -> DialectOptions {
    DialectOptions {
        enable_highlight: true,
        ..DialectOptions::default()
    }
}

fn write_sample_png(path: &Path) {
    let mut img = image::RgbaImage::new(24, 16);
    for (x, y, px) in img.enumerate_pixels_mut() {
        let r = ((x * 10) % 255) as u8;
        let g = ((y * 15) % 255) as u8;
        *px = image::Rgba([r, g, 0x75, 0xFF]);
    }
    img.save_with_format(path, image::ImageFormat::Png)
        .expect("write local sample PNG");
}

fn build_export_context(
    source: &str,
    document_path: Option<PathBuf>,
    format: ExportFormat,
    presentation: ExportPresentation,
    theme: Arc<ExportThemeSnapshot>,
    fonts: Arc<FrozenFontBundle>,
) -> ExportContext {
    ExportContext::new(ExportContextParams {
        document_version: 1,
        content_id: 1,
        source: Arc::from(source),
        document_path,
        dialect: m5b_dialect(),
        format,
        presentation,
        export_settings: ExportSettings::default(),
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

fn extract_embedded_ttf_base64_payloads(html: &str) -> Vec<String> {
    let mut payloads = Vec::new();
    let Some(css) = extract_style_block(html) else {
        return payloads;
    };
    let needle = "data:font/ttf;base64,";
    let mut rest = css;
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

fn assert_style_has_no_external_or_host_paths(css: &str) {
    for forbidden in ["C:\\", "D:\\", "\\\\", "file://", "http://", "https://"] {
        assert!(
            !css.contains(forbidden),
            "stylesheet must not contain forbidden path/scheme `{forbidden}`"
        );
    }
}

#[test]
fn m5b_100_char_cjk_three_delivery_modes_budgets_hashes_and_licenses() {
    let cjk_count = SAMPLE_100_CJK
        .chars()
        .filter(|c| ('\u{4E00}'..='\u{9FFF}').contains(c))
        .count();
    assert!(
        cjk_count >= 100,
        "SAMPLE_100_CJK must contain at least 100 CJK chars, got {cjk_count}"
    );
    assert!(
        !SAMPLE_100_CJK.contains('`'),
        "SAMPLE_100_CJK must contain zero code spans or fences"
    );

    let manifest_ids = manifest_by_id();
    let manifest_paths = manifest_by_path();
    let fonts = load_all_vellum_fonts();
    let theme = vellum_theme_snapshot(false, ExportPaperPattern::Plain, &fonts);
    let cancel = AtomicBool::new(false);

    // 1. Lightweight Single-File (0 code faces used -> 0 embedded fonts).
    let light_pres = ExportPresentation::resolve(
        ExportFormat::Html,
        &ExportOverrides {
            style: Some(ExportStyleMode::FollowDocument),
            html_delivery: Some(HtmlDelivery::SingleFile),
            embed_full_cjk: Some(false),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );
    let light_ctx = build_export_context(
        SAMPLE_100_CJK,
        None,
        ExportFormat::Html,
        light_pres,
        theme.clone(),
        fonts.clone(),
    );
    let (light_html, light_report) =
        html_with_presentation(&light_ctx, &cancel).expect("lightweight 100-CJK export");
    assert!(light_report.fonts.is_empty());
    assert_eq!(light_report.code_base64_bytes, 0);
    assert_eq!(light_report.cjk_base64_bytes, 0);
    assert!(!light_html.contains("data:font/ttf;base64"));
    assert!(!light_html.contains(BODY_FONT_ALIAS));
    let light_css = extract_style_block(&light_html).expect("lightweight style block");
    assert_style_has_no_external_or_host_paths(light_css);
    assert!(light_css.contains("LXGW WenKai"));
    assert!(light_css.contains("Microsoft YaHei"));
    assert!(light_css.contains("SimSun"));
    assert!(
        light_report
            .diagnostics
            .iter()
            .any(|d| d.code == "html_lightweight_cjk_fallback"),
        "lightweight single-file must emit html_lightweight_cjk_fallback diagnostic"
    );

    // 2. Offline Directory (<stem>.html + <stem>.assets/fonts/<sha256>.ttf + licenses).
    let dir_temp = tempfile::tempdir().expect("tempdir for 100cjk directory");
    let dir_target = dir_temp.path().join("百字样本.html");
    let dir_pres = ExportPresentation::resolve(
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
    let dir_ctx = build_export_context(
        SAMPLE_100_CJK,
        None,
        ExportFormat::Html,
        dir_pres,
        theme.clone(),
        fonts.clone(),
    );
    let dir_report =
        export_html_to_path(&dir_ctx, &dir_target, &cancel).expect("directory 100-CJK export");
    assert_eq!(dir_report.delivery, HtmlDelivery::Directory);
    assert_eq!(dir_report.fonts.len(), 4);
    assert_eq!(dir_report.code_base64_bytes, 0);
    assert_eq!(dir_report.cjk_base64_bytes, 0);

    let assets_dir = dir_temp.path().join("百字样本.assets");
    assert!(dir_target.is_file());
    assert!(assets_dir.is_dir());

    for rec in &dir_report.fonts {
        let rel = rec
            .relative_path
            .as_deref()
            .expect("directory font must have relative_path");
        let font_file = assets_dir.join(rel);
        let raw = fs::read(&font_file).expect("read exported font from disk");
        let actual_sha = sha256_hex(&raw);
        let (expected_bytes, expected_sha) = manifest_ids
            .get(&rec.id)
            .unwrap_or_else(|| panic!("manifest entry for {}", rec.id));
        assert_eq!(raw.len() as u64, *expected_bytes);
        assert_eq!(actual_sha, *expected_sha);
        assert_eq!(rec.sha256, *expected_sha);
    }

    for lic_rel in [WENKAI_OFL_REL, JB_OFL_REL] {
        let lic_file = assets_dir.join("licenses").join(lic_rel);
        let raw = fs::read(&lic_file).expect("read exported OFL license from disk");
        let (expected_bytes, expected_sha) = manifest_paths
            .get(lic_rel)
            .unwrap_or_else(|| panic!("manifest entry for {lic_rel}"));
        assert_eq!(raw.len() as u64, *expected_bytes);
        assert_eq!(sha256_hex(&raw), *expected_sha);
    }

    let dir_html = fs::read_to_string(&dir_target).expect("read directory html");
    let dir_css = extract_style_block(&dir_html).expect("directory style block");
    assert_style_has_no_external_or_host_paths(dir_css);
    assert!(dir_css.contains(&format!("font-family: \"{BODY_FONT_ALIAS}\";")));
    assert!(dir_css.contains(&format!("font-family: \"{CODE_FONT_ALIAS}\";")));
    assert!(dir_css.contains("font-weight: 400;\n  font-style: normal;"));
    assert!(dir_css.contains("font-weight: 400;\n  font-style: italic;"));
    assert!(dir_css.contains("font-weight: 700;\n  font-style: normal;"));

    // 3. Full Single-File (embeds WenKai Regular only since 0 code faces used).
    let full_pres = ExportPresentation::resolve(
        ExportFormat::Html,
        &ExportOverrides {
            style: Some(ExportStyleMode::FollowDocument),
            html_delivery: Some(HtmlDelivery::SingleFile),
            embed_full_cjk: Some(true),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );
    let full_ctx = build_export_context(
        SAMPLE_100_CJK,
        None,
        ExportFormat::Html,
        full_pres,
        theme,
        fonts,
    );
    let (full_html, full_report) =
        html_with_presentation(&full_ctx, &cancel).expect("full single-file 100-CJK export");
    assert_eq!(full_report.cjk_base64_bytes, FULL_CJK_BASE64_BYTES);
    assert_eq!(full_report.code_base64_bytes, 0);
    assert_eq!(full_report.fonts.len(), 1);
    assert_eq!(full_report.fonts[0].id, "wenkai.regular");

    let payloads = extract_embedded_ttf_base64_payloads(&full_html);
    assert_eq!(payloads.len(), 1);
    let decoded = base64_decode(&payloads[0]);
    assert_eq!(sha256_hex(&decoded), WENKAI_MANIFEST_SHA256);
    assert!(
        full_html.contains("SIL OPEN FONT LICENSE"),
        "full single-file HTML must embed OFL license notice in HTML comment"
    );
}

#[test]
fn m5b_mixed_three_code_faces_all_delivery_modes_and_strict_budgets() {
    let manifest_ids = manifest_by_id();
    let manifest_paths = manifest_by_path();
    let fonts = load_all_vellum_fonts();
    let theme = vellum_theme_snapshot(false, ExportPaperPattern::Dots, &fonts);
    let cancel = AtomicBool::new(false);

    let src_dir = tempfile::tempdir().expect("tempdir for mixed source");
    let png_path = src_dir.path().join("local-diagram.png");
    write_sample_png(&png_path);
    let md_path = src_dir.path().join("mixed.md");
    fs::write(&md_path, SAMPLE_MIXED_ALL_FEATURES).expect("write temp markdown");

    // 1. Lightweight Single-File: all 3 JetBrains Mono faces, ZERO WenKai.
    let light_pres = ExportPresentation::resolve(
        ExportFormat::Html,
        &ExportOverrides {
            style: Some(ExportStyleMode::FollowDocument),
            html_delivery: Some(HtmlDelivery::SingleFile),
            embed_full_cjk: Some(false),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );
    let light_ctx = build_export_context(
        SAMPLE_MIXED_ALL_FEATURES,
        Some(md_path.clone()),
        ExportFormat::Html,
        light_pres,
        theme.clone(),
        fonts.clone(),
    );
    let (light_html, light_report) =
        html_with_presentation(&light_ctx, &cancel).expect("lightweight mixed export");
    assert_eq!(
        light_report.code_base64_bytes,
        LIGHTWEIGHT_CODE_BASE64_BUDGET
    );
    assert_eq!(light_report.cjk_base64_bytes, 0);
    assert_eq!(light_report.fonts.len(), 3);
    assert!(
        light_report.fonts.iter().all(|f| f.id.starts_with("jb.")),
        "lightweight mode must never embed WenKai"
    );
    assert!(!light_html.contains(BODY_FONT_ALIAS));

    let light_payloads = extract_embedded_ttf_base64_payloads(&light_html);
    assert_eq!(light_payloads.len(), 3);
    let decoded_hashes: BTreeSet<String> = light_payloads
        .iter()
        .map(|p| sha256_hex(&base64_decode(p)))
        .collect();
    assert!(!decoded_hashes.contains(WENKAI_MANIFEST_SHA256));
    for id in ["jb.regular", "jb.italic", "jb.bold"] {
        let (_, expected_sha) = &manifest_ids[id];
        assert!(
            decoded_hashes.contains(expected_sha),
            "decoded base64 TTF must match manifest SHA-256 for {id}"
        );
    }

    let light_css = extract_style_block(&light_html).expect("lightweight mixed style");
    assert_style_has_no_external_or_host_paths(light_css);
    assert!(light_css.contains("--body-size: 17px;"));
    assert!(light_css.contains("--body-lh: 1.8;"));
    assert!(light_css.contains("--code-size: 15px;"));
    assert!(light_css.contains("font-weight: 700;"));
    assert!(light_css.contains("font-style: italic;"));
    assert!(light_html.contains("<mark>"));
    assert!(light_html.contains("papyrus-math"));
    assert!(light_html.contains("papyrus-diagram"));
    assert!(light_html.contains("data:image/png;base64,"));

    // 2. Offline Directory: images/ has hashed PNGs, all 4 fonts + 2 licenses exist.
    let out_dir = tempfile::tempdir().expect("tempdir for mixed directory export");
    let dir_target = out_dir.path().join("综合样本.html");
    let dir_pres = ExportPresentation::resolve(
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
    let dir_ctx = build_export_context(
        SAMPLE_MIXED_ALL_FEATURES,
        Some(md_path.clone()),
        ExportFormat::Html,
        dir_pres,
        theme.clone(),
        fonts.clone(),
    );
    let dir_report =
        export_html_to_path(&dir_ctx, &dir_target, &cancel).expect("directory mixed export");
    assert_eq!(dir_report.fonts.len(), 4);
    assert_eq!(dir_report.licenses.len(), 2);
    assert!(
        dir_report.image_count >= 1,
        "directory mixed export must emit hashed image assets"
    );

    let assets_dir = out_dir.path().join("综合样本.assets");
    let images_dir = assets_dir.join("images");
    assert!(images_dir.is_dir());
    let image_files: Vec<PathBuf> = fs::read_dir(&images_dir)
        .expect("read images dir")
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .collect();
    assert!(!image_files.is_empty());
    for img_path in &image_files {
        let bytes = fs::read(img_path).expect("read exported image");
        assert!(
            bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.starts_with(b"<svg"),
            "exported image {} must have valid PNG or SVG header",
            img_path.display()
        );
    }

    for lic_rel in [WENKAI_OFL_REL, JB_OFL_REL] {
        let lic_bytes = fs::read(assets_dir.join("licenses").join(lic_rel)).expect("read OFL");
        assert_eq!(sha256_hex(&lic_bytes), manifest_paths[lic_rel].1);
    }

    let dir_html = fs::read_to_string(&dir_target).expect("read directory mixed html");
    for rel_url in extract_all_relative_urls(&dir_html) {
        let decoded = percent_decode_to_utf8(&rel_url);
        let resolved = out_dir.path().join(&decoded);
        assert!(
            resolved.is_file(),
            "relative URL `{rel_url}` must resolve to existing file `{}`",
            resolved.display()
        );
    }

    // 3. Full Single-File: exact combined budget (WenKai + 3 JetBrains Mono).
    let full_pres = ExportPresentation::resolve(
        ExportFormat::Html,
        &ExportOverrides {
            style: Some(ExportStyleMode::FollowDocument),
            html_delivery: Some(HtmlDelivery::SingleFile),
            embed_full_cjk: Some(true),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );
    let full_ctx = build_export_context(
        SAMPLE_MIXED_ALL_FEATURES,
        Some(md_path),
        ExportFormat::Html,
        full_pres,
        theme,
        fonts,
    );
    let (full_html, full_report) =
        html_with_presentation(&full_ctx, &cancel).expect("full single-file mixed export");
    assert_eq!(full_report.cjk_base64_bytes, FULL_CJK_BASE64_BYTES);
    assert_eq!(
        full_report.code_base64_bytes,
        LIGHTWEIGHT_CODE_BASE64_BUDGET
    );
    assert_eq!(
        full_report.cjk_base64_bytes + full_report.code_base64_bytes,
        FULL_SINGLE_FILE_ALL_FONTS_BASE64_BYTES
    );
    assert_eq!(full_report.fonts.len(), 4);
    assert_eq!(extract_embedded_ttf_base64_payloads(&full_html).len(), 4);
}

#[test]
fn m5b_chinese_space_path_and_directory_relocation() {
    let fonts = load_all_vellum_fonts();
    let theme = vellum_theme_snapshot(false, ExportPaperPattern::Dots, &fonts);
    let cancel = AtomicBool::new(false);

    let root = tempfile::tempdir().expect("tempdir for relocation");
    let src_dir = root.path().join("源 文档");
    fs::create_dir_all(&src_dir).expect("create source dir");
    write_sample_png(&src_dir.join("local-diagram.png"));
    let md_path = src_dir.join("霞墨 源稿.md");
    fs::write(&md_path, SAMPLE_MIXED_ALL_FEATURES).expect("write source markdown");

    let export_dir = root.path().join("导出 测试");
    fs::create_dir_all(&export_dir).expect("create export dir");
    let target_html = export_dir.join("霞墨 样本 01.html");

    let pres = ExportPresentation::resolve(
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
    let ctx = build_export_context(
        SAMPLE_MIXED_ALL_FEATURES,
        Some(md_path),
        ExportFormat::Html,
        pres,
        theme,
        fonts,
    );
    export_html_to_path(&ctx, &target_html, &cancel).expect("export to CJK+space path");

    // Relocate the entire exported folder to a brand-new Chinese+space path.
    let relocated_dir = root.path().join("已搬迁 目标 路径");
    fs::rename(&export_dir, &relocated_dir).expect("relocate exported directory");
    assert!(!export_dir.exists());

    let moved_html_path = relocated_dir.join("霞墨 样本 01.html");
    let moved_html = fs::read_to_string(&moved_html_path).expect("read relocated html");
    let rel_urls = extract_all_relative_urls(&moved_html);
    assert!(
        rel_urls.len() >= 5,
        "expected at least 4 fonts + 1 image relative URLs, got {}",
        rel_urls.len()
    );

    let mut font_count = 0usize;
    let mut png_count = 0usize;
    for url in &rel_urls {
        let decoded = percent_decode_to_utf8(url);
        let resolved = relocated_dir.join(&decoded);
        let bytes = fs::read(&resolved).unwrap_or_else(|err| {
            panic!(
                "relocated asset `{}` (from `{url}`) failed to read: {err}",
                resolved.display()
            )
        });
        assert!(
            !bytes.is_empty(),
            "asset `{}` must be non-empty",
            resolved.display()
        );
        if decoded.ends_with(".ttf") {
            assert_eq!(
                &bytes[..4],
                b"\x00\x01\x00\x00",
                "TTF magic header mismatch for {}",
                resolved.display()
            );
            font_count += 1;
        } else if decoded.ends_with(".png") {
            assert_eq!(
                &bytes[..4],
                b"\x89PNG",
                "PNG magic header mismatch for {}",
                resolved.display()
            );
            png_count += 1;
        }
    }
    assert_eq!(font_count, 4, "all 4 relocated TTF fonts must be verified");
    assert!(
        png_count >= 1,
        "at least 1 relocated PNG image must be verified"
    );
}

#[test]
fn m5b_theme_modes_patterns_legacy_and_plain_html() {
    let fonts = load_all_vellum_fonts();
    let cancel = AtomicBool::new(false);

    // 1. Vellum Dark + Dots pattern under FollowDocument.
    let dark_dots_theme = vellum_theme_snapshot(true, ExportPaperPattern::Dots, &fonts);
    let dark_pres = ExportPresentation::resolve(
        ExportFormat::Html,
        &ExportOverrides {
            style: Some(ExportStyleMode::FollowDocument),
            html_delivery: Some(HtmlDelivery::SingleFile),
            embed_full_cjk: Some(false),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );
    let dark_ctx = build_export_context(
        SAMPLE_100_CJK,
        None,
        ExportFormat::Html,
        dark_pres,
        dark_dots_theme,
        fonts.clone(),
    );
    let (dark_html, _) = html_with_presentation(&dark_ctx, &cancel).expect("dark dots export");
    let dark_css = extract_style_block(&dark_html).expect("dark css");
    assert!(dark_css.contains("color-scheme: dark;"));
    assert!(dark_css.contains("--paper-bg: #1E201E;"));
    assert!(dark_css.contains("radial-gradient(circle,"));
    assert!(dark_css.contains("@media print"));
    assert!(dark_css.contains("background-image: none !important;"));

    // 2. Vellum Light + Ruled pattern under FollowDocument.
    let light_ruled_theme = vellum_theme_snapshot(false, ExportPaperPattern::Ruled, &fonts);
    let ruled_pres = ExportPresentation::resolve(
        ExportFormat::Html,
        &ExportOverrides {
            style: Some(ExportStyleMode::FollowDocument),
            html_delivery: Some(HtmlDelivery::SingleFile),
            embed_full_cjk: Some(false),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );
    let ruled_ctx = build_export_context(
        SAMPLE_100_CJK,
        None,
        ExportFormat::Html,
        ruled_pres,
        light_ruled_theme.clone(),
        fonts.clone(),
    );
    let (ruled_html, _) = html_with_presentation(&ruled_ctx, &cancel).expect("light ruled export");
    let ruled_css = extract_style_block(&ruled_html).expect("ruled css");
    assert!(ruled_css.contains("color-scheme: light;"));
    assert!(ruled_css.contains("--paper-bg: #FAF8F3;"));
    assert!(ruled_css.contains("main.markdown-body > p {"));
    assert!(ruled_css.contains("repeating-linear-gradient("));
    assert!(ruled_css.contains("main.markdown-body pre,\nmain.markdown-body table,"));
    assert!(ruled_css.contains("@media print"));
    assert!(ruled_css.contains("background-image: none !important;"));

    // 3. Vellum PrintLight: light paper, suppresses pattern unless explicitly enabled.
    let print_default_pres = ExportPresentation::resolve(
        ExportFormat::Html,
        &ExportOverrides {
            style: Some(ExportStyleMode::PrintLight),
            html_delivery: Some(HtmlDelivery::SingleFile),
            embed_full_cjk: Some(false),
            paper_pattern: Some(false),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );
    let print_default_ctx = build_export_context(
        SAMPLE_100_CJK,
        None,
        ExportFormat::Html,
        print_default_pres,
        light_ruled_theme.clone(),
        fonts.clone(),
    );
    let (print_default_html, _) =
        html_with_presentation(&print_default_ctx, &cancel).expect("PrintLight default export");
    let print_default_css = extract_style_block(&print_default_html).expect("PrintLight css");
    assert!(print_default_css.contains("color-scheme: light;"));
    assert!(print_default_css.contains("--paper-bg: #FAF8F3;"));
    assert!(!print_default_css.contains("repeating-linear-gradient("));

    let print_pattern_pres = ExportPresentation::resolve(
        ExportFormat::Html,
        &ExportOverrides {
            style: Some(ExportStyleMode::PrintLight),
            html_delivery: Some(HtmlDelivery::SingleFile),
            embed_full_cjk: Some(false),
            paper_pattern: Some(true),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );
    let print_pattern_ctx = build_export_context(
        SAMPLE_100_CJK,
        None,
        ExportFormat::Html,
        print_pattern_pres,
        light_ruled_theme,
        fonts.clone(),
    );
    let (print_pattern_html, _) =
        html_with_presentation(&print_pattern_ctx, &cancel).expect("PrintLight+pattern export");
    let print_pattern_css =
        extract_style_block(&print_pattern_html).expect("PrintLight+pattern css");
    assert!(print_pattern_css.contains("repeating-linear-gradient("));

    // 4. Legacy `github` preset keeps legacy CSS and embeds zero Vellum fonts.
    let legacy_pres = ExportPresentation::resolve(
        ExportFormat::Html,
        &ExportOverrides::default(),
        &ExportSettings::default(),
        "github",
    );
    assert!(matches!(
        legacy_pres.style,
        ExportStyleMode::ExistingPreset { .. }
    ));
    let legacy_theme = Arc::new(ExportThemeSnapshot::fallback(false));
    let legacy_ctx = build_export_context(
        SAMPLE_MIXED_ALL_FEATURES,
        None,
        ExportFormat::Html,
        legacy_pres,
        legacy_theme,
        fonts.clone(),
    );
    let (legacy_html, legacy_report) =
        html_with_presentation(&legacy_ctx, &cancel).expect("legacy github export");
    assert!(legacy_report.fonts.is_empty());
    assert_eq!(legacy_report.code_base64_bytes, 0);
    assert_eq!(legacy_report.cjk_base64_bytes, 0);
    let legacy_css = extract_style_block(&legacy_html).expect("legacy css");
    assert!(!legacy_css.contains(BODY_FONT_ALIAS));
    assert!(!legacy_css.contains(CODE_FONT_ALIAS));
    assert!(!legacy_css.contains("@font-face"));

    // 5. PlainHtml emits zero <style> tags.
    let plain_pres = ExportPresentation::resolve(
        ExportFormat::PlainHtml,
        &ExportOverrides::default(),
        &ExportSettings::default(),
        "Vellum",
    );
    let plain_theme = vellum_theme_snapshot(false, ExportPaperPattern::Dots, &fonts);
    let plain_ctx = build_export_context(
        SAMPLE_100_CJK,
        None,
        ExportFormat::PlainHtml,
        plain_pres,
        plain_theme,
        fonts,
    );
    let (plain_html, plain_report) =
        html_with_presentation(&plain_ctx, &cancel).expect("plain html export");
    assert!(!plain_html.contains("<style"));
    assert!(plain_report.fonts.is_empty());
}

#[test]
fn m5b_cancel_write_failure_missing_asset_and_overwrite_protection() {
    let fonts = load_all_vellum_fonts();
    let theme = vellum_theme_snapshot(false, ExportPaperPattern::Plain, &fonts);
    let never_cancel = AtomicBool::new(false);

    // 1. Overwrite protection: existing target HTML is NEVER overwritten.
    let ow_dir = tempfile::tempdir().expect("tempdir for overwrite");
    let existing_html = ow_dir.path().join("protected.html");
    let original_bytes = b"<!-- ORIGINAL USER CONTENT -->";
    fs::write(&existing_html, original_bytes).expect("seed existing html");

    let ow_pres = ExportPresentation::resolve(
        ExportFormat::Html,
        &ExportOverrides {
            style: Some(ExportStyleMode::FollowDocument),
            html_delivery: Some(HtmlDelivery::SingleFile),
            embed_full_cjk: Some(false),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );
    let ow_ctx = build_export_context(
        SAMPLE_100_CJK,
        None,
        ExportFormat::Html,
        ow_pres,
        theme.clone(),
        fonts.clone(),
    );
    let ow_err = export_html_to_path(&ow_ctx, &existing_html, &never_cancel)
        .expect_err("existing target HTML must fail with AlreadyExists");
    assert_eq!(ow_err.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(
        fs::read(&existing_html).expect("read original html"),
        original_bytes
    );

    // 2. Full Single-File missing `wenkai.regular` returns NotFound without creating target HTML.
    let miss_dir = tempfile::tempdir().expect("tempdir for missing wenkai");
    let miss_target = miss_dir.path().join("missing_wenkai.html");
    let catalog = Catalog::default();
    let code_only_fonts = Arc::new(FrozenFontBundle::from_catalog(
        &repo_root(),
        &catalog,
        &["jb.regular".to_owned()],
        2,
        false,
    ));
    let miss_pres = ExportPresentation::resolve(
        ExportFormat::Html,
        &ExportOverrides {
            style: Some(ExportStyleMode::FollowDocument),
            html_delivery: Some(HtmlDelivery::SingleFile),
            embed_full_cjk: Some(true),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );
    let miss_ctx = build_export_context(
        SAMPLE_100_CJK,
        None,
        ExportFormat::Html,
        miss_pres,
        theme.clone(),
        code_only_fonts,
    );
    let miss_err = export_html_to_path(&miss_ctx, &miss_target, &never_cancel)
        .expect_err("Full Single-File missing wenkai.regular must return NotFound");
    assert_eq!(miss_err.kind(), io::ErrorKind::NotFound);
    assert!(
        !miss_target.exists(),
        "failed export must not create target HTML"
    );

    // 3. Pre-cancelled AtomicBool aborts Full Single-File cleanly with Interrupted.
    let cancel_true = AtomicBool::new(true);
    let cancel_sf_dir = tempfile::tempdir().expect("tempdir for cancel single-file");
    let cancel_sf_target = cancel_sf_dir.path().join("canceled_full.html");
    let full_pres = ExportPresentation::resolve(
        ExportFormat::Html,
        &ExportOverrides {
            style: Some(ExportStyleMode::FollowDocument),
            html_delivery: Some(HtmlDelivery::SingleFile),
            embed_full_cjk: Some(true),
            ..ExportOverrides::default()
        },
        &ExportSettings::default(),
        "Vellum",
    );
    let cancel_sf_ctx = build_export_context(
        SAMPLE_100_CJK,
        None,
        ExportFormat::Html,
        full_pres,
        theme.clone(),
        fonts.clone(),
    );
    let sf_cancel_err = export_html_to_path(&cancel_sf_ctx, &cancel_sf_target, &cancel_true)
        .expect_err("pre-cancelled Full Single-File must return Interrupted");
    assert_eq!(sf_cancel_err.kind(), io::ErrorKind::Interrupted);
    assert!(!cancel_sf_target.exists());

    // 4. Pre-cancelled AtomicBool aborts Directory export cleanly with Interrupted,
    // leaving ZERO target HTML and ZERO newly-created asset files, while preserving
    // pre-existing sibling files inside `<stem>.assets/`.
    let cancel_dir_root = tempfile::tempdir().expect("tempdir for cancel directory");
    let cancel_dir_target = cancel_dir_root.path().join("canceled_bundle.html");
    let preexisting_assets = cancel_dir_root.path().join("canceled_bundle.assets");
    fs::create_dir_all(&preexisting_assets).expect("create preexisting assets dir");
    let sibling_file = preexisting_assets.join("user-note.txt");
    let sibling_content = b"keep me untouched";
    fs::write(&sibling_file, sibling_content).expect("write preexisting sibling file");

    let dir_pres = ExportPresentation::resolve(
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
    let cancel_dir_ctx = build_export_context(
        SAMPLE_MIXED_ALL_FEATURES,
        None,
        ExportFormat::Html,
        dir_pres,
        theme,
        fonts,
    );
    let dir_cancel_err = export_html_to_path(&cancel_dir_ctx, &cancel_dir_target, &cancel_true)
        .expect_err("pre-cancelled Directory export must return Interrupted");
    assert_eq!(dir_cancel_err.kind(), io::ErrorKind::Interrupted);
    assert!(!cancel_dir_target.exists());
    assert_eq!(
        fs::read(&sibling_file).expect("preexisting sibling file must remain intact"),
        sibling_content
    );
    assert!(!preexisting_assets.join("fonts").exists());
    assert!(!preexisting_assets.join("licenses").exists());
    assert!(!preexisting_assets.join("images").exists());
}

fn summarize_artifact(
    rel_html_path: &str,
    abs_html_path: &Path,
    report: &HtmlExportReport,
    manifest_ids: &BTreeMap<String, (u64, String)>,
) -> Value {
    let html = fs::read_to_string(abs_html_path).expect("read generated artifact html");
    let mut verified_sha256 = true;

    if report.delivery == HtmlDelivery::Directory {
        let base_dir = abs_html_path.parent().expect("artifact parent dir");
        let assets_dir_name = report
            .assets_dir_name
            .as_deref()
            .expect("directory artifact must have assets_dir_name");
        let assets_dir = base_dir.join(assets_dir_name);
        for rec in &report.fonts {
            let Some(rel) = rec.relative_path.as_deref() else {
                verified_sha256 = false;
                continue;
            };
            let bytes = fs::read(assets_dir.join(rel)).expect("read artifact font file");
            if manifest_ids
                .get(&rec.id)
                .is_none_or(|(_, expected)| sha256_hex(&bytes) != *expected)
            {
                verified_sha256 = false;
            }
        }
    } else {
        let payloads = extract_embedded_ttf_base64_payloads(&html);
        if payloads.len() != report.fonts.len() {
            verified_sha256 = false;
        }
        let decoded: BTreeSet<String> = payloads
            .iter()
            .map(|p| sha256_hex(&base64_decode(p)))
            .collect();
        for rec in &report.fonts {
            if manifest_ids
                .get(&rec.id)
                .is_none_or(|(_, expected)| !decoded.contains(expected))
            {
                verified_sha256 = false;
            }
        }
    }
    assert!(
        verified_sha256,
        "SHA-256 verification failed for artifact {rel_html_path}"
    );

    let delivery_label = match report.delivery {
        HtmlDelivery::Directory => "directory",
        HtmlDelivery::SingleFile if report.embed_full_cjk => "full_single_file",
        HtmlDelivery::SingleFile => "lightweight_single_file",
    };

    let font_records: Vec<Value> = report
        .fonts
        .iter()
        .map(|f| {
            json!({
                "id": f.id,
                "family": f.family,
                "postscript": f.postscript,
                "weight": f.weight,
                "italic": f.italic,
                "sha256": f.sha256,
                "raw_bytes": f.raw_bytes,
                "base64_bytes": f.base64_bytes,
                "relative_path": f.relative_path,
                "license_relative_path": f.license_relative_path,
            })
        })
        .collect();

    let diagnostics: Vec<Value> = report
        .diagnostics
        .iter()
        .map(|d| {
            json!({
                "code": d.code,
                "severity": format!("{:?}", d.severity),
                "message": d.message,
            })
        })
        .collect();

    json!({
        "path": rel_html_path,
        "delivery_mode": delivery_label,
        "embed_full_cjk": report.embed_full_cjk,
        "html_bytes": report.html_bytes,
        "assets_dir_name": report.assets_dir_name,
        "fonts": font_records,
        "decoded_sha256_verified": verified_sha256,
        "code_base64_bytes": report.code_base64_bytes,
        "cjk_base64_bytes": report.cjk_base64_bytes,
        "total_font_base64_bytes": report.code_base64_bytes + report.cjk_base64_bytes,
        "licenses": report.licenses,
        "image_count": report.image_count,
        "diagnostics": diagnostics,
    })
}

#[test]
#[ignore]
fn export_m5b_acceptance_bundle() {
    let manifest_ids = manifest_by_id();
    let fonts = load_all_vellum_fonts();
    let cancel = AtomicBool::new(false);

    let artifacts_root = repo_root().join("target/m5b-acceptance/artifacts");
    if artifacts_root.exists() {
        fs::remove_dir_all(&artifacts_root).expect("clean target/m5b-acceptance/artifacts");
    }
    fs::create_dir_all(&artifacts_root).expect("create target/m5b-acceptance/artifacts");

    // Prepare a temp source directory with local-diagram.png for mixed samples.
    let src_temp = tempfile::tempdir().expect("tempdir for acceptance source");
    write_sample_png(&src_temp.path().join("local-diagram.png"));
    let mixed_md_path = src_temp.path().join("mixed_acceptance.md");
    fs::write(&mixed_md_path, SAMPLE_MIXED_ALL_FEATURES).expect("write mixed source");

    let light_plain = vellum_theme_snapshot(false, ExportPaperPattern::Plain, &fonts);
    let light_dots = vellum_theme_snapshot(false, ExportPaperPattern::Dots, &fonts);
    let dark_ruled = vellum_theme_snapshot(true, ExportPaperPattern::Ruled, &fonts);
    let legacy_theme = Arc::new(ExportThemeSnapshot::fallback(false));

    struct Job<'a> {
        rel_path: &'a str,
        source: &'a str,
        doc_path: Option<PathBuf>,
        format: ExportFormat,
        presentation: ExportPresentation,
        theme: Arc<ExportThemeSnapshot>,
    }

    let make_pres = |format: ExportFormat,
                     style: Option<ExportStyleMode>,
                     delivery: Option<HtmlDelivery>,
                     full_cjk: Option<bool>,
                     theme_id: &str| {
        ExportPresentation::resolve(
            format,
            &ExportOverrides {
                style,
                html_delivery: delivery,
                embed_full_cjk: full_cjk,
                ..ExportOverrides::default()
            },
            &ExportSettings::default(),
            theme_id,
        )
    };

    let jobs = vec![
        Job {
            rel_path: "100cjk/directory/百字 样本.html",
            source: SAMPLE_100_CJK,
            doc_path: None,
            format: ExportFormat::Html,
            presentation: make_pres(
                ExportFormat::Html,
                Some(ExportStyleMode::FollowDocument),
                Some(HtmlDelivery::Directory),
                Some(false),
                "Vellum",
            ),
            theme: light_plain.clone(),
        },
        Job {
            rel_path: "100cjk/lightweight/百字 轻量.html",
            source: SAMPLE_100_CJK,
            doc_path: None,
            format: ExportFormat::Html,
            presentation: make_pres(
                ExportFormat::Html,
                Some(ExportStyleMode::FollowDocument),
                Some(HtmlDelivery::SingleFile),
                Some(false),
                "Vellum",
            ),
            theme: light_plain.clone(),
        },
        Job {
            rel_path: "100cjk/full/百字 完整.html",
            source: SAMPLE_100_CJK,
            doc_path: None,
            format: ExportFormat::Html,
            presentation: make_pres(
                ExportFormat::Html,
                Some(ExportStyleMode::FollowDocument),
                Some(HtmlDelivery::SingleFile),
                Some(true),
                "Vellum",
            ),
            theme: light_plain.clone(),
        },
        Job {
            rel_path: "mixed_light_dots/directory/综合 样本.html",
            source: SAMPLE_MIXED_ALL_FEATURES,
            doc_path: Some(mixed_md_path.clone()),
            format: ExportFormat::Html,
            presentation: make_pres(
                ExportFormat::Html,
                Some(ExportStyleMode::FollowDocument),
                Some(HtmlDelivery::Directory),
                Some(false),
                "Vellum",
            ),
            theme: light_dots.clone(),
        },
        Job {
            rel_path: "mixed_light_dots/lightweight/综合 轻量.html",
            source: SAMPLE_MIXED_ALL_FEATURES,
            doc_path: Some(mixed_md_path.clone()),
            format: ExportFormat::Html,
            presentation: make_pres(
                ExportFormat::Html,
                Some(ExportStyleMode::FollowDocument),
                Some(HtmlDelivery::SingleFile),
                Some(false),
                "Vellum",
            ),
            theme: light_dots.clone(),
        },
        Job {
            rel_path: "mixed_light_dots/full/综合 完整.html",
            source: SAMPLE_MIXED_ALL_FEATURES,
            doc_path: Some(mixed_md_path.clone()),
            format: ExportFormat::Html,
            presentation: make_pres(
                ExportFormat::Html,
                Some(ExportStyleMode::FollowDocument),
                Some(HtmlDelivery::SingleFile),
                Some(true),
                "Vellum",
            ),
            theme: light_dots,
        },
        Job {
            rel_path: "mixed_dark_ruled/directory/深色 横线.html",
            source: SAMPLE_MIXED_ALL_FEATURES,
            doc_path: Some(mixed_md_path.clone()),
            format: ExportFormat::Html,
            presentation: make_pres(
                ExportFormat::Html,
                Some(ExportStyleMode::FollowDocument),
                Some(HtmlDelivery::Directory),
                Some(false),
                "Vellum",
            ),
            theme: dark_ruled,
        },
        Job {
            rel_path: "legacy_and_plain/github_legacy.html",
            source: SAMPLE_MIXED_ALL_FEATURES,
            doc_path: Some(mixed_md_path),
            format: ExportFormat::Html,
            presentation: make_pres(ExportFormat::Html, None, None, None, "github"),
            theme: legacy_theme,
        },
        Job {
            rel_path: "legacy_and_plain/plain.html",
            source: SAMPLE_100_CJK,
            doc_path: None,
            format: ExportFormat::PlainHtml,
            presentation: make_pres(ExportFormat::PlainHtml, None, None, None, "Vellum"),
            theme: light_plain,
        },
    ];

    let mut artifact_entries = Vec::with_capacity(jobs.len());
    for job in jobs {
        let target = artifacts_root.join(job.rel_path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("create artifact parent dir");
        }
        let ctx = build_export_context(
            job.source,
            job.doc_path,
            job.format,
            job.presentation,
            job.theme,
            fonts.clone(),
        );
        let report = export::export_html_to_path(&ctx, &target, &cancel)
            .unwrap_or_else(|err| panic!("export acceptance artifact `{}`: {err}", job.rel_path));
        let summary = summarize_artifact(job.rel_path, &target, &report, &manifest_ids);
        artifact_entries.push(summary);
    }

    let manifest = json!({
        "schemaVersion": 1,
        "budgets": {
            "lightweight_code_base64_budget": LIGHTWEIGHT_CODE_BASE64_BUDGET,
            "full_cjk_base64_bytes": FULL_CJK_BASE64_BYTES,
            "full_single_file_all_fonts_base64_bytes": FULL_SINGLE_FILE_ALL_FONTS_BASE64_BYTES,
        },
        "artifacts": artifact_entries,
    });

    let manifest_path = artifacts_root.join("manifest.json");
    let pretty = serde_json::to_string_pretty(&manifest).expect("serialize acceptance manifest");
    fs::write(&manifest_path, &pretty).expect("write acceptance manifest.json");
    println!(
        "Wrote M5b acceptance manifest to {}",
        manifest_path.display()
    );
    println!("{pretty}");
}
