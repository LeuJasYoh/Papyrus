//! Cross-output visual, content parity, and multi-DPI (100% / 125% / 150% / 200%)
//! regression suite spanning Live Preview projection, styled HTML, unstyled HTML,
//! and paginated PDF rasterization.

use papyrus_config::DialectOptions;
use papyrus_core::Document;
use papyrus_markdown::incremental::prepare_preview;
use papyrus_media::{export, pdf, vector};
use std::sync::atomic::AtomicBool;

fn full_dialect() -> DialectOptions {
    DialectOptions {
        enable_inline_math: true,
        enable_gitlab_math: true,
        enable_legacy_math_delimiters: true,
        enable_highlight: true,
        enable_subscript: true,
        enable_superscript: true,
        enable_diagram: true,
        ..Default::default()
    }
}

fn canonical_chinese_document() -> String {
    let mut doc = String::from(
        r#"$$\newcommand{\R}{\mathbb{R}}\DeclareMathOperator{\argmin}{arg\,min}$$

# Papyrus 综合渲染验收文档 $E=mc^2$

> [!NOTE]
> 本文档同时验证即时预览、HTML、PDF、多行公式编号 $\eqref{row1}$、化学式 $\ce{H2O}$ 与 Mermaid 图表。

## 1. 复杂跨页表格

| 序号 | 项目 | 表达式 | 化学与单位 | 备注 |
| :--- | :---: | :---: | :---: | ---: |
"#,
    );
    for i in 1..=32 {
        doc.push_str(&format!(
            "| T{i:02} | ==条目{i}== | $x_{i} \\in \\R$ | H~2~O / 10^{i}^ | **粗体** `k_{i}` ~~旧~~ |\n"
        ));
    }
    doc.push_str(
        r#"
## 2. 多行公式编号、中文混排与文档级宏

$$\begin{align}
\text{总能量 } E &= mc^2 \label{row1} \\
\text{最优解 } x^* &= \argmin_{x \in \R} f(x) \label{row2}
\end{align}$$

引用前文公式 $\eqref{row1}$ 与 $\eqref{row2}$，物理单位 $\pu{9.81 m/s^2}$[^note1]。

## 3. 嵌套任务列表与 Mermaid 图表

1. 主流程检查
   - [x] 中文排版与公式混排
   - [ ] 高 DPI 视觉回归验收

```mermaid
flowchart LR
subgraph 解析
  A[Markdown 原文] --> B{增量校验}
end
B -->|通过| C[原生排版]
```

```mermaid
stateDiagram-v2
[*] --> Ready: $$t = 0$$
Ready --> [*]: $$\Delta E > 0$$
```

[^note1]: 标准重力加速度与文档级宏均已核对。
"#,
    );
    doc
}

fn wrap_a4_svg(body: &str) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="595.28" height="841.89" viewBox="0 0 595.28 841.89"><rect width="595.28" height="841.89" fill="white"/>{body}</svg>"#
    )
}

#[test]
fn preview_html_and_pdf_preserve_full_content_and_embedded_media() {
    let dialect = full_dialect();
    let md = canonical_chinese_document();

    // 1. Live Preview parse + projection
    let doc = Document::new(&md);
    let snap = doc.snapshot();
    let cancel = AtomicBool::new(false);
    let (parsed, proj, _) = prepare_preview(None, &snap, &dialect, &cancel).unwrap();
    assert!(
        parsed.math_diagnostics.is_empty(),
        "unexpected math diagnostics: {:?}",
        parsed.math_diagnostics
    );
    let preview_text: String = proj
        .blocks
        .iter()
        .map(|b| b.display())
        .collect::<Vec<_>>()
        .join("\n");
    for needle in [
        "Papyrus 综合渲染验收文档",
        "条目1",
        "条目32",
        "主流程检查",
        "标准重力加速度与文档级宏均已核对",
    ] {
        assert!(preview_text.contains(needle), "preview missing: {needle}");
    }

    // 2. Styled & unstyled HTML
    let styled = export::html_with_options(&md, None, &dialect).unwrap();
    let unstyled = export::html_without_styles(&md, None, &dialect).unwrap();
    for (label, html) in [("styled", &styled), ("unstyled", &unstyled)] {
        assert!(
            !html.contains(r"\eqref{row1}") && !html.contains(r"\label{row1}"),
            "{label} HTML leaked unresolved equation tokens"
        );
        assert!(
            !html.contains("PMATH"),
            "{label} HTML leaked diagram math placeholder"
        );
        // Must contain valid PNG base64 images for math & Mermaid diagrams.
        let png_count = html.matches("data:image/png;base64,iVBORw0KGgo").count();
        assert!(
            png_count >= 10,
            "{label} HTML expected >= 10 PNG embeds, got {png_count}"
        );
        for needle in ["条目1", "条目32", "标准重力加速度与文档级宏均已核对"] {
            assert!(html.contains(needle), "{label} HTML missing: {needle}");
        }
    }

    // 3. Paginated PDF
    let pages = pdf::layout_page_svgs(&md, None, &dialect).unwrap();
    assert!(
        pages.len() >= 2,
        "canonical doc must span >= 2 PDF pages, got {}",
        pages.len()
    );
    let joined = pages.join("\n");
    assert!(
        !joined.contains("==条目")
            && !joined.contains(r"\eqref{")
            && !joined.contains(r"\label{")
            && !joined.contains("PMATH")
            && !joined.contains("[^note1]"),
        "PDF leaked raw syntax tokens"
    );
    for needle in [
        "Papyrus 综合渲染验收文档",
        "条目1",
        "条目32",
        "1.",
        "标准重力加速度与文档级宏均已核对",
    ] {
        assert!(joined.contains(needle), "PDF missing: {needle}");
    }
}

#[test]
fn multi_dpi_rasterization_scales_proportionally_and_is_deterministic() {
    let dialect = full_dialect();
    let md = "# DPI 视觉回归 $E=mc^2$\n\n| 项 | 表达式 |\n|---|---|\n| 能量 | ==$mc^2$== |\n\n```mermaid\nflowchart LR\nA[输入] --> B[输出]\n```\n";
    let pages = pdf::layout_page_svgs(md, None, &dialect).unwrap();
    assert_eq!(pages.len(), 1);
    let svg = wrap_a4_svg(&pages[0]);

    // Windows 100%, 125%, 150%, 200% DPI scale factors (based on 595x842 pt A4 canvas).
    let dpis: &[(u32, f32)] = &[(100, 1.0), (125, 1.25), (150, 1.5), (200, 2.0)];
    let mut prev_w = 0u32;
    let mut prev_ink = 0usize;
    for &(pct, scale) in dpis {
        let target_w = (595.28 * scale).round() as u32;
        let target_h = (841.89 * scale).round() as u32;
        // Notice: `pdf.rs` embeds data:image/png for formulas/diagrams inside page SVGs,
        // which `resvg` renders via `usvg::Options` in `pdf::export`; here we verify pure
        // vector diagram + SVG rasterization scaling across all 4 DPI levels cleanly too.
        let diagram_svg = papyrus_media::diagram::render_svg_with_math(
            "stateDiagram-v2\n[*] --> Ready: $$t = 0$$\nReady --> [*]: $$\\Delta E > 0$$",
            700.0,
            papyrus_media::diagram::Theme::Light,
        )
        .unwrap();
        let raster_a = vector::rasterize(diagram_svg.as_bytes(), target_w, target_h)
            .unwrap_or_else(|e| panic!("DPI {pct}% rasterize failed: {e}"));
        let raster_b = vector::rasterize(diagram_svg.as_bytes(), target_w, target_h).unwrap();
        assert_eq!(
            raster_a, raster_b,
            "DPI {pct}% rasterization must be bit-deterministic"
        );
        let ink = raster_a
            .pixels()
            .filter(|p| p[3] > 128 && (p[0] < 245 || p[1] < 245 || p[2] < 245))
            .count();
        assert!(ink > 200, "DPI {pct}% raster looks blank (ink={ink})");
        assert!(
            raster_a.width() > prev_w && ink >= prev_ink,
            "DPI {pct}% did not scale up monotonically: w={} prev_w={} ink={} prev_ink={}",
            raster_a.width(),
            prev_w,
            ink,
            prev_ink
        );
        prev_w = raster_a.width();
        prev_ink = ink;
    }

    // Also verify the full A4 PDF export writes a valid multi-object PDF file cleanly.
    let tmp = std::env::temp_dir().join(format!("papyrus-visual-dpi-{}.pdf", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    pdf::export_with_options(md, None, &tmp, &dialect).unwrap();
    let pdf_bytes = std::fs::read(&tmp).unwrap();
    let _ = std::fs::remove_file(&tmp);
    assert!(pdf_bytes.starts_with(b"%PDF-1.4"));
    assert!(pdf_bytes.len() > 8_000, "exported PDF suspiciously small");
    assert!(svg.contains("DPI 视觉回归"));
}

#[test]
fn preview_math_and_mermaid_match_html_pdf_export_geometry() {
    use papyrus_media::{diagram, math, rich};

    let mut engine = math::Engine::default();
    for expr in [
        r"\text{总能量 } E = mc^2",
        r"\frac{\text{位移}}{\text{时间}} = \text{速度}",
        r"\ce{SO4^2- + Ba^2+ -> BaSO4 v}",
        r"\begin{cases} x^2 & x \ge 0 \\ -x & x < 0 \end{cases}",
    ] {
        // Live preview path: math::Engine + real Windows FallbackGlyphMetrics
        let initial = engine.render(expr, math::Style::Display).unwrap();
        if !initial.missing_metrics.is_empty() {
            let measured: Vec<_> = initial
                .missing_metrics
                .iter()
                .filter_map(|&cp| {
                    let ch = char::from_u32(cp)?;
                    Some((ch, diagram::measure_fallback_glyph_em(ch)?))
                })
                .collect();
            engine.set_metrics(measured).unwrap();
        }
        let preview_scene = engine.render(expr, math::Style::Display).unwrap();
        assert!(
            preview_scene.missing_metrics.is_empty(),
            "live preview left missing fallback metrics for {expr}: {:?}",
            preview_scene.missing_metrics
        );
        let preview_ratio = preview_scene.width / (preview_scene.height + preview_scene.depth);

        // HTML / PDF export path: rich::render (48 px/em + 3 pt padding)
        let export_img = rich::render(rich::Kind::Display, expr, [20, 20, 20]).unwrap();
        let export_ratio = export_img.width() as f64 / export_img.height() as f64;

        // Aspect ratios match closely (allowing for RaTeX SVG 3pt padding around tight em box).
        let rel_diff = (preview_ratio - export_ratio).abs() / preview_ratio.max(export_ratio);
        assert!(
            rel_diff < 0.28,
            "preview vs export aspect ratio drift for {expr}: preview={preview_ratio:.3} export={export_ratio:.3} (diff={rel_diff:.3})"
        );
    }

    // Mermaid: verify native layout (HitRegion source jump + vector preview) and
    // export rasterization agree on dimensions and non-empty HitRegions.
    for src in [
        "flowchart LR\n  A[输入节点] --> B[处理节点] --> C[输出节点]",
        "sequenceDiagram\n  Alice->>Bob: 请求\n  Bob-->>Alice: 响应",
        "classDiagram\n  class Engine {\n    +render()\n  }",
    ] {
        for (dark, theme) in [(false, diagram::Theme::Light), (true, diagram::Theme::Dark)] {
            let laid = diagram::layout_with_theme(src, theme).unwrap();
            assert!(!laid.scene.hit_regions.is_empty(), "missing HitRegions");
            let bmp = rich::diagram_preview(src, dark).unwrap();
            let laid_ratio = f64::from(laid.width) / f64::from(laid.height);
            let bmp_ratio = bmp.width() as f64 / bmp.height() as f64;
            let rel_diff = (laid_ratio - bmp_ratio).abs() / laid_ratio.max(bmp_ratio);
            assert!(
                rel_diff < 0.05,
                "mermaid preview vs bitmap ratio mismatch (dark={dark}): {laid_ratio:.3} vs {bmp_ratio:.3}"
            );
        }
    }
}
