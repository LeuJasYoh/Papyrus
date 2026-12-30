//! Independent black-box Unicode QA verification for `papyrus-media`.
//!
//! Covers:
//! 1. Exact Unicode scalar preservation (no NFC/NFD normalization) in
//!    `export::html_with_sidebar` and `export::html_without_styles`.
//! 2. Rich rendering (`rich::render`) smoke & non-empty ink checks on Unicode
//!    Math (`Kind::Inline`/`Kind::Display`), Mermaid (`Kind::Mermaid`), and SVG
//!    (`Kind::Svg`) inputs.
//! 3. Self-contained PDF probe export via `pdf::export` (optionally writing to
//!    `PAPYRUS_UNICODE_QA_OUT`) and independent ISO 32000-1 black-box PDF
//!    content-stream + `/ToUnicode` CMap + `/ActualText` verification.

mod unicode_qa_support;

use std::fs;
use std::path::{Path, PathBuf};

use papyrus_config::DialectOptions;
use papyrus_media::export::{html_with_sidebar, html_without_styles};
use papyrus_media::pdf;
use papyrus_media::rich::{Kind, render};

use unicode_qa_support::{
    assert_exact_scalars, extract_body_inner_text_without_tags, extract_pdf_page_streams,
    extract_pdf_pages_text, first_scalar_diff, format_scalars,
};

// ============================================================================
// Shared Unicode QA test matrix
// ============================================================================

struct ProbeCase {
    id: &'static str,
    markdown: &'static str,
    expected_plain: &'static str,
}

const STANDALONE_CASES: &[ProbeCase] = &[
    ProbeCase {
        id: "G01_cjk_extb_emoji",
        markdown: "姓名 \u{20BB7}野 \u{1F970}",
        expected_plain: "姓名 \u{20BB7}野 \u{1F970}",
    },
    ProbeCase {
        id: "G02_cjk_extb_pair",
        markdown: "\u{20000}\u{2A6A5}",
        expected_plain: "\u{20000}\u{2A6A5}",
    },
    ProbeCase {
        id: "G03_homoglyph_middot_bulletop",
        markdown: "A\u{00B7}B\u{2219}C",
        expected_plain: "A\u{00B7}B\u{2219}C",
    },
    ProbeCase {
        id: "G04_homoglyph_bold_middot_bullet",
        markdown: "**D\u{00B7}E\u{2022}F**",
        expected_plain: "D\u{00B7}E\u{2022}F",
    },
    ProbeCase {
        id: "G05_homoglyph_bulletop_middot_rev",
        markdown: "A\u{2219}B\u{00B7}C",
        expected_plain: "A\u{2219}B\u{00B7}C",
    },
    ProbeCase {
        id: "G06_homoglyph_bold_bullet_middot_rev",
        markdown: "**D\u{2022}E\u{00B7}F**",
        expected_plain: "D\u{2022}E\u{00B7}F",
    },
    ProbeCase {
        id: "G07_nfc_nfd_combining",
        markdown: "\u{00E9}|e\u{0301}|a\u{0308}\u{0301}",
        expected_plain: "\u{00E9}|e\u{0301}|a\u{0308}\u{0301}",
    },
    ProbeCase {
        id: "G08_emoji_zwj_skintone_flag_vs_keycap",
        markdown: "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466} \u{1F44D}\u{1F3FD} \u{1F1E8}\u{1F1F3} \u{2708}\u{FE0E} \u{2708}\u{FE0F} 1\u{FE0F}\u{20E3}",
        expected_plain: "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466} \u{1F44D}\u{1F3FD} \u{1F1E8}\u{1F1F3} \u{2708}\u{FE0E} \u{2708}\u{FE0F} 1\u{FE0F}\u{20E3}",
    },
    ProbeCase {
        id: "G09_cjk_greek_cyrillic",
        markdown: "常用中文 \u{0395}\u{03BB}\u{03BB}\u{03B7}\u{03BD}\u{03B9}\u{03BA}\u{03AC} \u{041A}\u{0438}\u{0440}\u{0438}\u{043B}\u{043B}\u{0438}\u{0446}\u{0430}",
        expected_plain: "常用中文 \u{0395}\u{03BB}\u{03BB}\u{03B7}\u{03BD}\u{03B9}\u{03BA}\u{03AC} \u{041A}\u{0438}\u{0440}\u{0438}\u{043B}\u{043B}\u{0438}\u{0446}\u{0430}",
    },
    ProbeCase {
        id: "G10_rtl_arabic_digits_latin",
        markdown: "\u{0627}\u{0644}\u{0639}\u{0631}\u{0628}\u{064A}\u{0629} 123 (ABC)",
        expected_plain: "\u{0627}\u{0644}\u{0639}\u{0631}\u{0628}\u{064A}\u{0629} 123 (ABC)",
    },
    ProbeCase {
        id: "rtl_ligatures_and_combining_marks",
        markdown: "سلام بَ لا",
        expected_plain: "سلام بَ لا",
    },
    ProbeCase {
        id: "G11_rtl_hebrew_digits",
        markdown: "\u{05E2}\u{05D1}\u{05E8}\u{05D9}\u{05EA} 42",
        expected_plain: "\u{05E2}\u{05D1}\u{05E8}\u{05D9}\u{05EA} 42",
    },
    ProbeCase {
        id: "G12_indic_thai",
        markdown: "\u{0915}\u{093F}\u{0924}\u{093E}\u{092C} \u{0E20}\u{0E32}\u{0E29}\u{0E32}\u{0E44}\u{0E17}\u{0E22}",
        expected_plain: "\u{0915}\u{093F}\u{0924}\u{093E}\u{092C} \u{0E20}\u{0E32}\u{0E29}\u{0E32}\u{0E44}\u{0E17}\u{0E22}",
    },
    ProbeCase {
        id: "G13_nbsp_zwsp",
        markdown: "NBSP:X\u{00A0}Y ZWSP:P\u{200B}Q",
        expected_plain: "NBSP:X\u{00A0}Y ZWSP:P\u{200B}Q",
    },
    ProbeCase {
        id: "G14_inline_code_unicode",
        markdown: "`CODE:A\u{00B7}B\u{2219}C D\u{2022}E\u{00B7}F \u{20BB7}野`",
        expected_plain: "CODE:A\u{00B7}B\u{2219}C D\u{2022}E\u{00B7}F \u{20BB7}野",
    },
];

fn build_probe_markdown() -> String {
    let mut doc = String::new();
    for case in STANDALONE_CASES {
        doc.push_str(case.markdown);
        doc.push_str("\n\n");
    }

    doc.push_str("CRLF_LINE_A\r\n\r\nCRLF_LINE_B\r\n\r\n");
    doc.push_str("```text\r\n");
    doc.push_str("TAB_ROW:\tcol1\tcol2   \r\n");
    doc.push_str(
        "WS_ROW: X\u{00A0}Y P\u{200B}Q A\u{00B7}B\u{2219}C \u{20BB7}野 \u{00E9}|e\u{0301}\r\n",
    );
    doc.push_str("```\r\n\r\n");

    doc.push_str("| 列1 | 列2 | 列3 | 列4 | 列5 | 列6 |\n");
    doc.push_str("| --- | --- | --- | --- | --- | --- |\n");
    doc.push_str("| 姓名\u{20BB7}野 | A\u{00B7}B\u{2219}C **D\u{00B7}E\u{2022}F** | \u{20000}\u{2A6A5} \u{1F970} | \u{00E9}/e\u{0301}/a\u{0308}\u{0301} | \u{0627}\u{0644}\u{0639}\u{0631}\u{0628}\u{064A}\u{0629} \u{0915}\u{093F}\u{0924}\u{093E}\u{092C} \u{0E20}\u{0E32}\u{0E29}\u{0E32}\u{0E44}\u{0E17}\u{0E22} | `A\u{2219}B\u{00B7}C` |\n");
    doc.push_str("| 姓名\u{20BB7}野\u{20000}\u{2A6A5}姓名\u{20BB7}野\u{20000}\u{2A6A5} | e\u{0301}a\u{0308}\u{0301}e\u{0301}a\u{0308}\u{0301}e\u{0301}a\u{0308}\u{0301}e\u{0301}a\u{0308}\u{0301} | \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}\u{1F44D}\u{1F3FD}\u{1F1E8}\u{1F1F3}1\u{FE0F}\u{20E3} | NBSP:X\u{00A0}Y\u{00A0}Z ZWSP:P\u{200B}Q\u{200B}R | A\u{00B7}B\u{2219}C**D\u{00B7}E\u{2022}F**A\u{2219}B\u{00B7}C | `X\u{00A0}Y P\u{200B}Q \u{20BB7}野` |\n\n");

    for i in 1..=45 {
        doc.push_str(&format!(
            "MP{:02}: A\u{00B7}B\u{2219}C **D\u{00B7}E\u{2022}F** 姓名\u{20BB7}野 \u{00E9}|e\u{0301}\n\n",
            i
        ));
    }
    doc
}

// ============================================================================
// 1. HTML export exact Unicode scalar audit (styled & plain)
// ============================================================================

#[test]
fn html_exports_preserve_exact_unicode_scalars_without_normalization() {
    let dialect = DialectOptions::default();

    for case in STANDALONE_CASES {
        for (variant, exported) in [
            (
                "html_with_sidebar",
                html_with_sidebar(case.markdown, None, &dialect, true).expect("styled html"),
            ),
            (
                "html_without_styles",
                html_without_styles(case.markdown, None, &dialect).expect("plain html"),
            ),
        ] {
            let text = extract_body_inner_text_without_tags(&exported);
            let trimmed = text.trim_matches(|c| c == '\n' || c == '\r');
            assert_exact_scalars(
                &format!("{variant}::{}", case.id),
                case.expected_plain,
                trimmed,
            );
        }
    }

    let probe = build_probe_markdown();
    for (variant, exported) in [
        (
            "html_with_sidebar_full",
            html_with_sidebar(&probe, None, &dialect, true).expect("styled full html"),
        ),
        (
            "html_without_styles_full",
            html_without_styles(&probe, None, &dialect).expect("plain full html"),
        ),
    ] {
        let text = extract_body_inner_text_without_tags(&exported);
        let expected_tab_line = "TAB_ROW:\tcol1\tcol2   ";
        assert!(
            text.contains(expected_tab_line),
            "[{variant}] missing exact tab+trailing-space line; expected U+: {}",
            format_scalars(expected_tab_line)
        );
        let expected_ws_line =
            "WS_ROW: X\u{00A0}Y P\u{200B}Q A\u{00B7}B\u{2219}C \u{20BB7}野 \u{00E9}|e\u{0301}";
        assert!(
            text.contains(expected_ws_line),
            "[{variant}] missing exact NBSP/ZWSP/NFD code line; expected U+: {}",
            format_scalars(expected_ws_line)
        );
        assert!(text.contains("CRLF_LINE_A"));
        assert!(text.contains("CRLF_LINE_B"));
        assert!(
            !exported.contains('\r'),
            "[{variant}] unexpected raw CR U+000D leaked into HTML output"
        );
        for needle in [
            "姓名\u{20BB7}野",
            "A\u{00B7}B\u{2219}C",
            "D\u{00B7}E\u{2022}F",
            "\u{20000}\u{2A6A5} \u{1F970}",
            "\u{00E9}/e\u{0301}/a\u{0308}\u{0301}",
            "\u{0627}\u{0644}\u{0639}\u{0631}\u{0628}\u{064A}\u{0629}",
            "\u{0915}\u{093F}\u{0924}\u{093E}\u{092C}",
            "\u{0E20}\u{0E32}\u{0E29}\u{0E32}\u{0E44}\u{0E17}\u{0E22}",
            "A\u{2219}B\u{00B7}C",
            "MP45:",
        ] {
            assert!(
                text.contains(needle),
                "[{variant}] missing expected Unicode sequence {needle:?} ({})",
                format_scalars(needle)
            );
        }
    }

    let toc_md = "# 姓名 \u{20BB7}野 \u{1F970} A\u{00B7}B\u{2219}C \u{00E9}|e\u{0301}|a\u{0308}\u{0301} \u{0627}\u{0644}\u{0639}\u{0631}\u{0628}\u{064A}\u{0629}\n\n正文。\n";
    let toc_html = html_with_sidebar(toc_md, None, &dialect, true).expect("toc html");
    assert!(toc_html.contains("class=\"papyrus-toc\""));
    let expected_heading = "姓名 \u{20BB7}野 \u{1F970} A\u{00B7}B\u{2219}C \u{00E9}|e\u{0301}|a\u{0308}\u{0301} \u{0627}\u{0644}\u{0639}\u{0631}\u{0628}\u{064A}\u{0629}";
    let toc_occurrences = toc_html.matches(expected_heading).count();
    assert!(
        toc_occurrences >= 2,
        "expected heading Unicode scalars in both TOC sidebar and <h1>, found {toc_occurrences}"
    );
}

// ============================================================================
// 2. Rich rendering (Math / Mermaid / SVG) Unicode audit
// ============================================================================

#[test]
fn rich_render_unicode_matrix_produces_visible_ink_without_panics() {
    let dump_dir = std::env::var_os("PAPYRUS_UNICODE_QA_RICH_DIR").map(PathBuf::from);
    if let Some(ref d) = dump_dir {
        fs::create_dir_all(d).expect("create rich dump dir");
    }

    let math_cases = [
        (
            "math_cjk_extb",
            "\\text{姓名 \u{20BB7}野 \u{20000}\u{2A6A5} \u{1F970}} + x",
        ),
        (
            "math_homoglyphs",
            "\\text{A\u{00B7}B\u{2219}C D\u{2022}E\u{00B7}F}",
        ),
        (
            "math_nfc_nfd",
            "\\text{\u{00E9}|e\u{0301}|a\u{0308}\u{0301}}",
        ),
        ("math_greek_cyrillic", r"\text{Ελληνικά Кириллица}"),
        ("math_rtl_indic_thai", r"\text{العربية עברית किताब ภาษาไทย}"),
    ];
    for (name, expr) in math_cases {
        let img = render(Kind::Display, expr, [0, 0, 0])
            .unwrap_or_else(|| panic!("math render returned None for {name}: {expr}"));
        let ink = img.pixels().filter(|p| p[3] > 64).count();
        assert!(
            ink > 20,
            "math render produced near-blank image ({ink} ink px) for {name}: {expr}"
        );
        if let Some(ref d) = dump_dir {
            img.save(d.join(format!("{name}.png")))
                .expect("save math png");
        }
    }

    let mermaid_src = concat!(
        "flowchart LR\n",
        "A[\"姓名 \u{20BB7}野 \u{1F970} A\u{00B7}B\u{2219}C\"] --> B[\"Ελληνικά Кириллица\"]\n",
        "B --> C[\"\u{00E9}|e\u{0301} العربية کتاب ภาษาไทย\"]\n",
    );
    let diagram = render(Kind::Mermaid, mermaid_src, [0, 0, 0])
        .expect("mermaid render with Unicode labels should succeed");
    assert!(
        diagram.pixels().filter(|p| p[3] > 64).count() > 200,
        "mermaid Unicode diagram produced too little ink"
    );
    if let Some(ref d) = dump_dir {
        diagram
            .save(d.join("mermaid_unicode.png"))
            .expect("save mermaid png");
    }

    let svg_src = concat!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"640\" height=\"160\">",
        "<rect width=\"640\" height=\"160\" fill=\"#ffffff\"/>",
        "<text x=\"12\" y=\"36\" font-size=\"20\" fill=\"#000000\">姓名 \u{20BB7}野 \u{1F970} A\u{00B7}B\u{2219}C D\u{2022}E\u{00B7}F</text>",
        "<text x=\"12\" y=\"76\" font-size=\"20\" fill=\"#000000\">\u{00E9}|e\u{0301}|a\u{0308}\u{0301} Ελληνικά Кириллица</text>",
        "<text x=\"12\" y=\"116\" font-size=\"20\" fill=\"#000000\">العربية 123 עברית 42 किताब ภาษาไทย</text>",
        "</svg>",
    );
    let svg_img = render(Kind::Svg, svg_src, [0, 0, 0])
        .expect("standalone SVG Unicode render should succeed");
    assert!(
        svg_img
            .pixels()
            .filter(|p| p[3] < 255 || p[0] < 200)
            .count()
            > 100,
        "standalone SVG Unicode render produced blank image"
    );
    if let Some(ref d) = dump_dir {
        svg_img
            .save(d.join("svg_unicode.png"))
            .expect("save svg png");
    }
}

// ============================================================================
// 3. PDF Probe & Strict Black-Box Unicode Scalar Regression Assertions
// ============================================================================

#[test]
fn pdf_probe_export_succeeds_and_is_multipage() {
    let probe = build_probe_markdown();
    let (pdf_path, _guard) = if let Ok(out) = std::env::var("PAPYRUS_UNICODE_QA_OUT") {
        let p = PathBuf::from(out);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).expect("create probe output directory");
        }
        let _ = fs::remove_file(&p);
        (p, None)
    } else {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join("unicode-probe.pdf");
        (p, Some(dir))
    };

    pdf::export(&probe, None, &pdf_path).expect("pdf::export on Unicode probe");
    let bytes = fs::read(&pdf_path).expect("read generated PDF");
    assert!(bytes.starts_with(b"%PDF-1.4\n"), "valid PDF 1.4 header");
    let pages = extract_pdf_pages_text(&bytes);
    assert!(
        pages.len() >= 2,
        "expected multipage PDF (>=2 pages), got {}",
        pages.len()
    );
}

#[test]
fn pdf_blackbox_strict_unicode_scalar_preservation() {
    let probe = build_probe_markdown();
    let dir = tempfile::tempdir().expect("tempdir");
    let pdf_path = dir.path().join("strict-unicode-probe.pdf");
    pdf::export(&probe, None, &pdf_path).expect("pdf::export");

    let bytes = fs::read(&pdf_path).expect("read pdf");
    let pages = extract_pdf_pages_text(&bytes);
    let all_lines: Vec<String> = pages.into_iter().flatten().collect();

    let mut failures = Vec::new();
    for (idx, case) in STANDALONE_CASES.iter().enumerate() {
        let actual = all_lines.get(idx).map(String::as_str).unwrap_or("");
        if let Some((diff_idx, ec, ac)) = first_scalar_diff(case.expected_plain, actual) {
            failures.push(format!(
                "  - [{}] first diff at scalar #{diff_idx}: expected {:?} ({:?}) vs actual {:?} ({:?})\n      expected U+: {}\n      actual   U+: {}",
                case.id,
                ec.map(|c| format!("U+{:04X}", c as u32)),
                case.expected_plain,
                ac.map(|c| format!("U+{:04X}", c as u32)),
                actual,
                format_scalars(case.expected_plain),
                format_scalars(actual),
            ));
        }
    }

    assert!(
        failures.is_empty(),
        "PDF black-box Unicode scalar mismatches ({} / {} standalone cases failed):\n{}",
        failures.len(),
        STANDALONE_CASES.len(),
        failures.join("\n")
    );
}

#[test]
fn pdf_rtl_ligature_diacritic_inline_tab_kerning_body_feff_and_zwj_monotonic_x() {
    let md = concat!(
        "سلام\n\n",
        "ب\u{064E}\n\n",
        "`A\tB`\n\n",
        "VA VVVVVV\n\n",
        "A\u{FEFF}B\n\n",
        "**C\u{FEFF}D** `E\u{FEFF}F`\n\n",
        "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466} ",
        "\u{1F469}\u{200D}\u{2764}\u{FE0F}\u{200D}\u{1F48B}\u{200D}\u{1F468} ",
        "\u{1F3F3}\u{FE0F}\u{200D}\u{1F308}\n",
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let pdf_path = dir.path().join("r2-regressions.pdf");
    pdf::export(md, None, &pdf_path).expect("export r2 regressions pdf");
    let bytes = fs::read(&pdf_path).expect("read pdf");
    let lines: Vec<String> = extract_pdf_pages_text(&bytes)
        .into_iter()
        .flatten()
        .collect();

    assert_exact_scalars(
        "RTL Lam-Alef ligature",
        "سلام",
        lines.first().map(String::as_str).unwrap_or(""),
    );
    assert_exact_scalars(
        "RTL base+diacritic",
        "ب\u{064E}",
        lines.get(1).map(String::as_str).unwrap_or(""),
    );
    assert_exact_scalars(
        "Inline code tab",
        "A\tB",
        lines.get(2).map(String::as_str).unwrap_or(""),
    );
    assert_exact_scalars(
        "Kerned Latin",
        "VA VVVVVV",
        lines.get(3).map(String::as_str).unwrap_or(""),
    );
    assert_exact_scalars(
        "Body U+FEFF preservation",
        "A\u{FEFF}B",
        lines.get(4).map(String::as_str).unwrap_or(""),
    );
    assert_exact_scalars(
        "Styled & inline code U+FEFF preservation",
        "C\u{FEFF}D E\u{FEFF}F",
        lines.get(5).map(String::as_str).unwrap_or(""),
    );
    assert_exact_scalars(
        "Multi-ZWJ emoji sequences",
        "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466} \u{1F469}\u{200D}\u{2764}\u{FE0F}\u{200D}\u{1F48B}\u{200D}\u{1F468} \u{1F3F3}\u{FE0F}\u{200D}\u{1F308}",
        lines.get(6).map(String::as_str).unwrap_or(""),
    );

    // Verify every `/ActualText` LTR multi-glyph cluster emits monotonically
    // non-decreasing `Tm` X coordinates (never jumping backward like the old family emoji bug).
    let streams = extract_pdf_page_streams(&bytes);
    for stream in &streams {
        for line in stream.lines() {
            if !line.contains("/ActualText") {
                continue;
            }
            let tokens: Vec<&str> = line.split_whitespace().collect();
            let mut xs = Vec::new();
            for w in tokens.windows(7) {
                if w[6] == "Tm"
                    && let Ok(x) = w[4].parse::<f64>()
                {
                    xs.push(x);
                }
            }
            for pair in xs.windows(2) {
                assert!(
                    pair[1] + 0.005 >= pair[0],
                    "non-monotonic Tm X inside multi-glyph LTR cluster ({:.2} -> {:.2}): {line}",
                    pair[0],
                    pair[1]
                );
            }
        }
    }
}

#[test]
fn pdf_narrow_table_col3_emoji_wraps_strictly_inside_cell_borders() {
    let probe = build_probe_markdown();
    let dir = tempfile::tempdir().expect("tempdir");
    let pdf_path = dir.path().join("table-col3-check.pdf");
    pdf::export(&probe, None, &pdf_path).expect("export probe");
    let bytes = fs::read(&pdf_path).expect("read pdf");
    let streams = extract_pdf_page_streams(&bytes);
    let page1 = streams.first().expect("page 1 stream");

    // Extract vertical table column boundaries from `StrokeRect` cell rectangles (`x y w h re S`).
    // Format: `0.55 w r g b RG x y w h re S`
    let mut cell_rects: Vec<(f64, f64, f64, f64)> = Vec::new();
    for line in page1.lines() {
        let toks: Vec<&str> = line.split_whitespace().collect();
        if toks.len() >= 12
            && toks[10] == "re"
            && toks[11] == "S"
            && let (Ok(x), Ok(y), Ok(w), Ok(h)) = (
                toks[6].parse::<f64>(),
                toks[7].parse::<f64>(),
                toks[8].parse::<f64>(),
                toks[9].parse::<f64>(),
            )
            && w < 200.0
            && h > 15.0
        {
            cell_rects.push((x, y, w, h));
        }
    }
    let mut vertical_xs: Vec<f64> = Vec::new();
    for &(x, _, w, _) in &cell_rects {
        for edge in [x, x + w] {
            if !vertical_xs.iter().any(|&v| (v - edge).abs() < 0.5) {
                vertical_xs.push(edge);
            }
        }
    }
    vertical_xs.sort_by(|a, b| a.total_cmp(b));
    assert!(
        vertical_xs.len() >= 7,
        "expected 7 vertical column boundaries for 6-column table, got {:?}",
        vertical_xs
    );
    // Column 3 (0-indexed col 2) spans vertical_xs[2]..vertical_xs[3].
    let col3_left = vertical_xs[2];
    let col3_right = vertical_xs[3];
    let table_y_min = cell_rects.iter().map(|r| r.1).fold(f64::INFINITY, f64::min);
    let table_y_max = cell_rects
        .iter()
        .map(|r| r.1 + r.3)
        .fold(f64::NEG_INFINITY, f64::max);

    // Every `Tm` origin drawn inside Row 2 Col 3 (9.50 Tf) must stay strictly inside
    // `[col3_left, col3_right - 10.0]` so even the rightmost ~13pt emoji (`1️⃣`) never
    // crosses `col3_right`.
    let mut table_col3_ops: Vec<(f64, f64)> = Vec::new();
    for line in page1.lines() {
        if !line.contains("BT /F") || !line.contains("9.50 Tf") {
            continue;
        }
        let toks: Vec<&str> = line.split_whitespace().collect();
        for (x, y) in tokens_tm_xy(&toks) {
            if x >= col3_left - 1.0 && x <= col3_right + 1.0 && y >= table_y_min && y <= table_y_max
            {
                table_col3_ops.push((x, y));
            }
        }
    }
    assert!(
        !table_col3_ops.is_empty(),
        "expected table Col 3 text ops inside [{col3_left:.2}, {col3_right:.2}]"
    );
    // Verify none of the emoji runs in Col 3 bleed across `col3_right` (rightmost glyph
    // in Col 3 starts at least 13pt inside `col3_right` since `1️⃣` is 13.04pt wide).
    for &(x, y) in &table_col3_ops {
        assert!(
            x >= col3_left && x <= col3_right - 12.0,
            "Col 3 glyph at ({x:.2}, {y:.2}) risks overflowing Col 3 bounds [{col3_left:.2}, {col3_right:.2}]"
        );
    }
}

fn tokens_tm_xy(toks: &[&str]) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    for w in toks.windows(7) {
        if w[6] == "Tm"
            && let (Ok(x), Ok(y)) = (w[4].parse::<f64>(), w[5].parse::<f64>())
        {
            out.push((x, y));
        }
    }
    out
}

#[test]
#[ignore = "Diagnostic helper: dump pure-Rust PDF extracted lines for PAPYRUS_UNICODE_QA_INSPECT or fresh probe"]
fn pdf_blackbox_dump_extracted_lines() {
    let bytes = if let Ok(path) = std::env::var("PAPYRUS_UNICODE_QA_INSPECT") {
        fs::read(Path::new(&path)).expect("read inspect pdf")
    } else {
        let probe = build_probe_markdown();
        let dir = tempfile::tempdir().expect("tempdir");
        let pdf_path = dir.path().join("dump-probe.pdf");
        pdf::export(&probe, None, &pdf_path).expect("pdf::export");
        fs::read(&pdf_path).expect("read pdf")
    };
    let pages = extract_pdf_pages_text(&bytes);
    for (pi, lines) in pages.iter().enumerate() {
        println!("=== PAGE {} ({} lines) ===", pi + 1, lines.len());
        for (li, line) in lines.iter().enumerate() {
            println!("  [{:02}] {:?} | {}", li, line, format_scalars(line));
        }
    }
}

#[test]
#[ignore = "Diagnostic helper: export R2 P1 repro cases to PAPYRUS_R2_REPRO_OUT"]
fn export_r2_p1_repro_pdf() {
    let out =
        PathBuf::from(std::env::var("PAPYRUS_R2_REPRO_OUT").expect("set PAPYRUS_R2_REPRO_OUT"));
    if let Some(p) = out.parent() {
        fs::create_dir_all(p).expect("mkdir");
    }
    let _ = fs::remove_file(&out);
    let md = concat!(
        "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}\n\n",
        "سلام\n\n",
        "ب\u{064E}\n\n",
        "A\u{FEFF}B\n\n",
        "العربية 123 (ABC)\n\n",
        "\u{1F469}\u{200D}\u{2764}\u{FE0F}\u{200D}\u{1F48B}\u{200D}\u{1F468} ",
        "\u{1F3F3}\u{FE0F}\u{200D}\u{1F308}\n\n",
        "a\u{0308}\u{0301} e\u{0301}\n",
    );
    pdf::export(md, None, &out).expect("export r2 repro");
}

#[test]
#[ignore = "Requires Pandoc on PATH and PAPYRUS_UNICODE_QA_EXPORT_DIR; generates real multi-format acceptance artifacts"]
fn export_real_multi_format_acceptance_bundle() {
    let out_dir = PathBuf::from(
        std::env::var("PAPYRUS_UNICODE_QA_EXPORT_DIR").expect("set PAPYRUS_UNICODE_QA_EXPORT_DIR"),
    );
    fs::create_dir_all(&out_dir).expect("create export dir");

    let showcase_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/showcase/中文排版综合示范.md");
    let showcase_src = fs::read_to_string(&showcase_path).expect("read showcase");
    let dialect = DialectOptions {
        enable_inline_math: true,
        enable_highlight: true,
        enable_subscript: true,
        enable_superscript: true,
        enable_diagram: true,
        ..DialectOptions::default()
    };
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let timeout = std::time::Duration::from_secs(120);
    let showcase_dir = showcase_path.parent();

    let styled_html = html_with_sidebar(&showcase_src, Some(&showcase_path), &dialect, true)
        .expect("styled html");
    fs::write(out_dir.join("showcase-styled.html"), &styled_html).expect("write styled html");
    let plain_html =
        html_without_styles(&showcase_src, Some(&showcase_path), &dialect).expect("plain html");
    fs::write(out_dir.join("showcase-plain.html"), &plain_html).expect("write plain html");
    let showcase_pdf = out_dir.join("showcase-a4.pdf");
    let _ = fs::remove_file(&showcase_pdf);
    pdf::export_with_options(&showcase_src, Some(&showcase_path), &showcase_pdf, &dialect)
        .expect("showcase pdf");

    for ext in ["docx", "epub", "odt", "tex"] {
        let target = out_dir.join(format!("showcase.{ext}"));
        let _ = fs::remove_file(&target);
        if ext == "tex" {
            let _ = fs::remove_dir_all(out_dir.join("showcase_assets"));
        }
        papyrus_media::export::pandoc_with_options_cancellable(
            &showcase_src,
            &target,
            showcase_dir,
            None,
            &dialect,
            &cancel,
            timeout,
        )
        .unwrap_or_else(|e| panic!("pandoc {ext} showcase export failed: {e}"));
    }

    let probe = build_probe_markdown();
    fs::write(
        out_dir.join("unicode-probe-styled.html"),
        html_with_sidebar(&probe, None, &dialect, false).expect("probe styled html"),
    )
    .expect("write probe styled html");
    fs::write(
        out_dir.join("unicode-probe-plain.html"),
        html_without_styles(&probe, None, &dialect).expect("probe plain html"),
    )
    .expect("write probe plain html");
    for ext in ["docx", "epub", "odt", "tex"] {
        let target = out_dir.join(format!("unicode-probe.{ext}"));
        let _ = fs::remove_file(&target);
        if ext == "tex" {
            let _ = fs::remove_dir_all(out_dir.join("unicode-probe_assets"));
        }
        papyrus_media::export::pandoc_with_options_cancellable(
            &probe, &target, None, None, &dialect, &cancel, timeout,
        )
        .unwrap_or_else(|e| panic!("pandoc {ext} probe export failed: {e}"));
    }
}
