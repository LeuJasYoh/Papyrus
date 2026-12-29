//! End-to-end CommonMark & GFM parity tests across Live Preview projection,
//! styled HTML, unstyled HTML, and paginated PDF (page-by-page SVG inspection).

use papyrus_config::DialectOptions;
use papyrus_core::Document;
use papyrus_markdown::incremental::prepare_preview;
use papyrus_media::{export, pdf};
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

fn preview_display(source: &str, dialect: &DialectOptions) -> String {
    let doc = Document::new(source);
    let snap = doc.snapshot();
    let cancel = AtomicBool::new(false);
    let (_, proj, _) = prepare_preview(None, &snap, dialect, &cancel).unwrap();
    proj.blocks
        .iter()
        .map(|b| b.display())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn complex_multipage_table_preserves_alignment_math_highlight_and_repeated_headers() {
    let dialect = full_dialect();
    let mut md = String::from(
        "# 复杂跨页表格测试 $E=mc^2$\n\n\
         | 编号 | 指标名称 | 表达式 | 说明 | 链接与样式 |\n\
         | :--- | :---: | :---: | :--- | ---: |\n",
    );
    for i in 1..=55 {
        md.push_str(&format!(
            "| R{i:02} | ==核心指标{i}== | $x_{i}^2$ | H~2~O 与 10^{i}^ 说明文本用于跨页折行检查 | **粗体** `code_{i}` ~~旧~~ [文档](https://example.com/{i}) |\n"
        ));
    }

    let preview = preview_display(&md, &dialect);
    assert!(preview.contains("复杂跨页表格测试"));
    assert!(preview.contains("核心指标1"));
    assert!(preview.contains("核心指标55"));

    let styled_html = export::html_with_options(&md, None, &dialect).unwrap();
    let unstyled_html = export::html_without_styles(&md, None, &dialect).unwrap();
    for html in [&styled_html, &unstyled_html] {
        assert!(html.contains("<table>"));
        assert!(html.contains("<mark>核心指标1</mark>"));
        assert!(html.contains("<mark>核心指标55</mark>"));
        assert!(html.contains("<sub>2</sub>"));
        assert!(html.contains("<sup>55</sup>"));
        assert!(html.contains("data:image/png;base64,"));
        assert!(html.contains("<del>旧</del>"));
        assert!(html.contains("<code>code_55</code>"));
    }

    let pages = pdf::layout_page_svgs(&md, None, &dialect).unwrap();
    assert!(
        pages.len() >= 2,
        "55-row table must span multiple A4 pages, got {}",
        pages.len()
    );
    // Repeated header row must appear on every page containing table rows.
    for (idx, page) in pages.iter().enumerate() {
        assert!(
            page.contains("指标名称") && page.contains("表达式"),
            "page {} missing repeated table header",
            idx + 1
        );
    }
    let joined = pages.join("\n");
    assert!(joined.contains("R01") && joined.contains("R55"));
    assert!(joined.contains("核心指标1") && joined.contains("核心指标55"));
    // Highlight markers must be stripped into styled text, not leaked literally.
    assert!(
        !joined.contains("==核心指标"),
        "highlight delimiters leaked into PDF"
    );
    // Heading and table inline math must render as embedded PNG formula images.
    assert!(
        pages[0].contains("<image ") && pages[0].contains("data:image/png;base64,"),
        "PDF heading/table inline math should embed formula images"
    );
}

fn strip_tags(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut in_tag = false;
    for ch in xml.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

#[test]
fn long_nested_lists_task_lists_and_footnotes_preserve_all_content_across_pages() {
    let dialect = full_dialect();
    let mut md = String::from(
        "# 长列表、任务清单与多段脚注\n\n\
         > [!IMPORTANT]\n\
         > 嵌套引用与脚注引用[^alpha]及乱序脚注[^beta]。\n\n\
         5. 起始编号为五的有序项[^table-note]\n\
            - [x] 已完成子任务与 ==高亮==\n\
            - [ ] 待完成子任务与 `inline_code`\n\
              1. 三级嵌套有序列表\n\
              2. 带代码块的子项：\n\n\
                 ```rust\n\
                 fn ok() -> bool { true }\n\
                 ```\n\n",
    );
    for i in 1..=65 {
        md.push_str(&format!(
            "- 长列表条目 {i:02}：中文混排 ABC_123 与 **强调** 文本。\n\
               - 嵌套子项 {i:02}.a：[x] 检查段落与换行\n"
        ));
    }
    md.push_str(
        "\n| 脚注列 | 内容 |\n| --- | --- |\n| 引用 | 表内引用[^table-note] |\n\n\
         [^beta]: 第二个定义出现在前，包含第二段。\n\n\
             第二段说明文字与 `beta_code`。\n\n\
         [^alpha]: 第一个脚注定义，包含列表：\n\n\
             - 脚注内列表项\n\n\
         [^table-note]: 表格与有序列表共同引用的脚注正文。\n",
    );

    let preview = preview_display(&md, &dialect);
    for needle in [
        "起始编号为五的有序项",
        "三级嵌套有序列表",
        "长列表条目 01",
        "长列表条目 65",
        "第二个定义出现在前",
        "第二段说明文字",
        "脚注内列表项",
        "表格与有序列表共同引用的脚注正文",
    ] {
        assert!(preview.contains(needle), "preview missing: {needle}");
    }

    let html = export::html_with_options(&md, None, &dialect).unwrap();
    let plain_html = export::html_without_styles(&md, None, &dialect).unwrap();
    let html_text = strip_tags(&html);
    for needle in [
        "start=\"5\"",
        "type=\"checkbox\"",
        "checked",
        "长列表条目 01",
        "长列表条目 65",
        "第二个定义出现在前",
        "第二段说明文字",
        "脚注内列表项",
        "表格与有序列表共同引用的脚注正文",
    ] {
        assert!(html.contains(needle), "HTML missing: {needle}");
    }
    assert!(
        html.contains("<span class=\"hl-kw\">fn</span>"),
        "styled HTML should syntax-highlight Rust code"
    );
    assert!(
        html_text.contains("fn ok()"),
        "styled HTML stripped text missing fn ok()"
    );
    assert!(
        plain_html.contains("fn ok()") && !plain_html.contains("hl-kw"),
        "plain HTML must keep uncolored verbatim code"
    );

    let pages = pdf::layout_page_svgs(&md, None, &dialect).unwrap();
    assert!(
        pages.len() >= 2,
        "long list + footnotes must span multiple pages, got {}",
        pages.len()
    );
    let joined = pages.join("\n");
    let joined_text = strip_tags(&joined);
    for needle in [
        "5.",
        "[x]",
        "[ ]",
        "长列表条目 01",
        "长列表条目 65",
        ">1.</text>",
        ">2.</text>",
        ">3.</text>",
        "第二段说明文字",
        "脚注内列表项",
        "表格与有序列表共同引用的脚注正文",
    ] {
        assert!(joined.contains(needle), "PDF missing: {needle}");
    }
    assert!(
        !joined.contains("[^alpha]")
            && !joined.contains("[^beta]")
            && !joined.contains("[^table-note]"),
        "raw footnote syntax must not leak into PDF"
    );
    assert!(
        joined.contains("fill=\"#CF222E\">fn</tspan>"),
        "PDF should syntax-highlight Rust code"
    );
    assert!(
        joined_text.contains("fn ok()"),
        "PDF stripped text missing fn ok()"
    );
}

#[test]
fn gfm_alerts_safe_html_and_xss_sanitization_match_across_outputs() {
    let dialect = full_dialect();
    let md = "\
> [!NOTE]\n> 注意事项内容\n\n\
> [!TIP]\n> 实用技巧内容\n\n\
> [!WARNING]\n> 警告提示内容\n\n\
> [!CAUTION]\n> 危险操作警示\n\n\
<details><summary>展开详情</summary>折叠区正文内容</details>\n\n\
文本含 <u>下划线</u>、<mark>标记</mark>、<sub>下标</sub>、<sup>上标</sup> 与 <script>alert(1)</script>。\n\n\
[恶意链接](javascript:alert(1)) 与 [安全链接](https://example.com/ok)\n";

    let preview = preview_display(md, &dialect);
    for needle in [
        "注意事项内容",
        "实用技巧内容",
        "警告提示内容",
        "危险操作警示",
        "展开详情",
        "折叠区正文内容",
        "下划线",
    ] {
        assert!(preview.contains(needle), "preview missing: {needle}");
    }

    let html = export::html_with_options(md, None, &dialect).unwrap();
    assert!(html.contains("<u>下划线</u>"));
    assert!(html.contains("<mark>标记</mark>"));
    assert!(html.contains("<sub>下标</sub>"));
    assert!(html.contains("<sup>上标</sup>"));
    assert!(html.contains("<details><summary>展开详情</summary>"));
    assert!(!html.contains("<script>alert(1)</script>"));
    assert!(!html.contains("href=\"javascript:"));
    assert!(html.contains("href=\"https://example.com/ok\""));

    let pages = pdf::layout_page_svgs(md, None, &dialect).unwrap();
    let joined = pages.join("\n");
    for needle in [
        "Note",
        "注意事项内容",
        "Tip",
        "实用技巧内容",
        "Warning",
        "警告提示内容",
        "Caution",
        "危险操作警示",
        "展开详情",
        "折叠区正文内容",
        "下划线",
        "标记",
    ] {
        assert!(joined.contains(needle), "PDF missing: {needle}");
    }
    assert!(
        !joined.contains("[!NOTE]")
            && !joined.contains("[!TIP]")
            && !joined.contains("[!WARNING]")
            && !joined.contains("[!CAUTION]"),
        "raw alert markers must not leak into PDF"
    );
}

#[test]
fn commonmark_nested_inline_and_block_matrix_preserves_text_without_panics() {
    let dialect = full_dialect();
    let cases = [
        "# H1 **bold** *em* `code` ~~del~~ ==hi== H~2~O x^2^",
        "## H2 [link *em* `code`](https://example.com) \\*escaped\\*",
        "> > 嵌套两层引用\n> > - 引用内列表\n> >   - 二级列表与 `code`",
        "硬换行第一行  \n硬换行第二行\\\n硬换行第三行",
        "--- \n\n***\n\n___",
        "1. 紧列表一\n2. 紧列表二\n\n3. 松列表三\n\n   松列表续段",
        "    缩进代码块\n    let x = 1 + 2;",
        "| A | B |\n|---|---|\n| 缺列行 |\n| 1 | 2 | 多出列 |",
        "自动链接 <https://example.com/a?b=1&c=2> 与引用链接 [ref][id]\n\n[id]: https://example.org",
        "多义标点：*a **b** c*、_d __e__ f_、`` `inline` ``",
    ];
    for (idx, md) in cases.iter().enumerate() {
        let preview = preview_display(md, &dialect);
        assert!(!preview.is_empty(), "case {idx} preview empty: {md}");
        let html = export::html_with_options(md, None, &dialect)
            .unwrap_or_else(|e| panic!("case {idx} html failed: {e}"));
        assert!(html.contains("<body>"), "case {idx}");
        let pages = pdf::layout_page_svgs(md, None, &dialect)
            .unwrap_or_else(|e| panic!("case {idx} pdf failed: {e}"));
        assert!(!pages.is_empty(), "case {idx} pdf empty");
    }
}
