//! Independent black-box Unicode QA verification for `papyrus-media`.
//!
//! Covers:
//! 1. Exact Unicode scalar preservation (no NFC/NFD normalization) in
//!    `export::html_with_sidebar` and `export::html_without_styles`.
//! 2. Rich rendering (`rich::render`) smoke & non-empty ink checks on Unicode
//!    Math (`Kind::Inline`/`Kind::Display`), Mermaid (`Kind::Mermaid`), and SVG
//!    (`Kind::Svg`) inputs.
//! 3. Self-contained PDF probe export via `pdf::export` (optionally writing to
//!    `PAPYRUS_UNICODE_QA_OUT`) and an independent ISO 32000-1 black-box PDF
//!    content-stream + ToUnicode CMap + ActualText reader that NEVER touches
//!    internal `papyrus-media` PDF writer structures.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use flate2::read::ZlibDecoder;
use papyrus_config::DialectOptions;
use papyrus_media::export::{html_with_sidebar, html_without_styles};
use papyrus_media::pdf;
use papyrus_media::rich::{Kind, render};

// ============================================================================
// Exact Unicode scalar comparison helpers (NEVER normalize NFC/NFD)
// ============================================================================

fn format_scalars(s: &str) -> String {
    s.chars()
        .map(|c| format!("U+{:04X}", c as u32))
        .collect::<Vec<_>>()
        .join(" ")
}

fn first_scalar_diff(expected: &str, actual: &str) -> Option<(usize, Option<char>, Option<char>)> {
    let mut e = expected.chars();
    let mut a = actual.chars();
    let mut idx = 0usize;
    loop {
        match (e.next(), a.next()) {
            (Some(ec), Some(ac)) if ec == ac => idx += 1,
            (None, None) => return None,
            (ec, ac) => return Some((idx, ec, ac)),
        }
    }
}

fn assert_exact_scalars(label: &str, expected: &str, actual: &str) {
    if let Some((idx, ec, ac)) = first_scalar_diff(expected, actual) {
        let fmt_opt = |c: Option<char>| {
            c.map(|ch| format!("U+{:04X} ({:?})", ch as u32, ch))
                .unwrap_or_else(|| "<EOF>".to_string())
        };
        panic!(
            "[{label}] Unicode scalar mismatch at scalar index {idx}:\n  expected char: {}\n  actual char:   {}\n  expected text: {:?}\n  actual text:   {:?}\n  expected U+:   {}\n  actual U+:     {}",
            fmt_opt(ec),
            fmt_opt(ac),
            expected,
            actual,
            format_scalars(expected),
            format_scalars(actual),
        );
    }
}

// ============================================================================
// Shared Unicode QA test matrix
// ============================================================================

struct ProbeCase {
    id: &'static str,
    markdown: &'static str,
    /// Expected exact Unicode scalar sequence after Markdown formatting markers
    /// (e.g. `**...**`, `` `...` ``) are stripped.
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

    // CRLF, Tab, NBSP, ZWSP, trailing spaces, and fenced code snippet
    doc.push_str("CRLF_LINE_A\r\n\r\nCRLF_LINE_B\r\n\r\n");
    doc.push_str("```text\r\n");
    doc.push_str("TAB_ROW:\tcol1\tcol2   \r\n");
    doc.push_str(
        "WS_ROW: X\u{00A0}Y P\u{200B}Q A\u{00B7}B\u{2219}C \u{20BB7}野 \u{00E9}|e\u{0301}\r\n",
    );
    doc.push_str("```\r\n\r\n");

    // Narrow 6-column table with bold, inline code, homoglyphs, supplementary plane, combining, RTL/Indic/Thai
    doc.push_str("| 列1 | 列2 | 列3 | 列4 | 列5 | 列6 |\n");
    doc.push_str("| --- | --- | --- | --- | --- | --- |\n");
    doc.push_str("| 姓名\u{20BB7}野 | A\u{00B7}B\u{2219}C **D\u{00B7}E\u{2022}F** | \u{20000}\u{2A6A5} \u{1F970} | \u{00E9}/e\u{0301}/a\u{0308}\u{0301} | \u{0627}\u{0644}\u{0639}\u{0631}\u{0628}\u{064A}\u{0629} \u{0915}\u{093F}\u{0924}\u{093E}\u{092C} \u{0E20}\u{0E32}\u{0E29}\u{0E32}\u{0E44}\u{0E17}\u{0E22} | `A\u{2219}B\u{00B7}C` |\n");
    // Forced narrow-column wrap row (long combining, emoji clusters, supplementary plane, NBSP, ZWSP)
    doc.push_str("| 姓名\u{20BB7}野\u{20000}\u{2A6A5}姓名\u{20BB7}野\u{20000}\u{2A6A5} | e\u{0301}a\u{0308}\u{0301}e\u{0301}a\u{0308}\u{0301}e\u{0301}a\u{0308}\u{0301}e\u{0301}a\u{0308}\u{0301} | \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}\u{1F44D}\u{1F3FD}\u{1F1E8}\u{1F1F3}1\u{FE0F}\u{20E3} | NBSP:X\u{00A0}Y\u{00A0}Z ZWSP:P\u{200B}Q\u{200B}R | A\u{00B7}B\u{2219}C**D\u{00B7}E\u{2022}F**A\u{2219}B\u{00B7}C | `X\u{00A0}Y P\u{200B}Q \u{20BB7}野` |\n\n");

    // Multipage section (ensures >= 2 pages and checks subset stability across pages)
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

/// Decode minimal HTML character references emitted by pulldown-cmark / escape_html
/// so we can compare exact Unicode scalars of rendered element inner text without
/// touching any NFC/NFD normalization.
fn decode_html_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        if let Some(semi) = rest.find(';') {
            let ent = &rest[..semi];
            let decoded = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &rest[semi + 1..];
                continue;
            }
        }
        out.push('&');
    }
    out.push_str(rest);
    out
}

/// Extract text inside the first `<tag ...>...</tag>` (stripping nested tags).
fn extract_body_inner_text_without_tags(html: &str) -> String {
    let start = html.find("<body>").map(|i| i + 6).unwrap_or(0);
    let end = html.rfind("</body>").unwrap_or(html.len());
    let slice = &html[start..end];
    let mut out = String::with_capacity(slice.len());
    let mut in_tag = false;
    for ch in slice.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    decode_html_entities(&out)
}

#[test]
fn html_exports_preserve_exact_unicode_scalars_without_normalization() {
    let dialect = DialectOptions::default();

    // Test every standalone sample individually to verify exact scalar equality
    // (no drops, no homoglyph collapse, no NFC/NFD normalization).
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

    // Test the full combined probe document (CRLF, Tab, trailing spaces, NBSP, ZWSP, table, multipage).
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
        // Verify exact code block lines including literal tabs, trailing spaces, NBSP, ZWSP, and NFD.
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
        // Verify CRLF separated paragraphs exist cleanly without stray CR.
        assert!(text.contains("CRLF_LINE_A"));
        assert!(text.contains("CRLF_LINE_B"));
        assert!(
            !exported.contains('\r'),
            "[{variant}] unexpected raw CR U+000D leaked into HTML output"
        );
        // Verify table cells preserved exact NFC/NFD & homoglyphs & supplementary plane.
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
    // Verify TOC sidebar preserves exact Unicode scalars in headings too.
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

    // Math (RaTeX -> SVG -> RGBA): CJK, supplementary plane, Greek, Cyrillic, homoglyphs, combining, emoji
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

    // Mermaid: flowchart with Unicode node labels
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

    // Standalone SVG: Unicode text elements across groups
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
// 3. Independent ISO 32000-1 black-box PDF text extractor (pure Rust)
//    (Distinct from external PyMuPDF/pypdf extraction; never imports internal
//     papyrus-media PDF writer code or font tables.)
// ============================================================================

#[derive(Debug, Default)]
struct CMap {
    /// Source byte-length -> map from code integer to decoded Rust String.
    bf_char: BTreeMap<(usize, u32), String>,
    /// Ranges: (byte_len, start, end, entries)
    bf_ranges: Vec<(usize, u32, u32, BfRangeTarget)>,
}

#[derive(Debug)]
enum BfRangeTarget {
    BaseUtf16Be(Vec<u8>),
    Array(Vec<String>),
}

impl CMap {
    fn parse(bytes: &[u8]) -> Self {
        let s = String::from_utf8_lossy(bytes);
        let mut cmap = CMap::default();
        let lines: Vec<&str> = s.lines().collect();
        let mut i = 0;
        while i < lines.len() {
            let line = lines[i].trim();
            if line.ends_with("beginbfchar") {
                i += 1;
                while i < lines.len() && !lines[i].trim().starts_with("endbfchar") {
                    let tokens = extract_angle_hex_tokens(lines[i]);
                    if tokens.len() >= 2 {
                        let (src_len, src_code) = hex_to_code(&tokens[0]);
                        let dst = decode_utf16be_hex(&tokens[1]);
                        cmap.bf_char.insert((src_len, src_code), dst);
                    }
                    i += 1;
                }
            } else if line.ends_with("beginbfrange") {
                i += 1;
                while i < lines.len() && !lines[i].trim().starts_with("endbfrange") {
                    let l = lines[i];
                    if let Some(bracket_start) = l.find('[') {
                        let head = extract_angle_hex_tokens(&l[..bracket_start]);
                        let tail = extract_angle_hex_tokens(&l[bracket_start..]);
                        if head.len() >= 2 {
                            let (src_len, start) = hex_to_code(&head[0]);
                            let (_, end) = hex_to_code(&head[1]);
                            let arr = tail.iter().map(|h| decode_utf16be_hex(h)).collect();
                            cmap.bf_ranges
                                .push((src_len, start, end, BfRangeTarget::Array(arr)));
                        }
                    } else {
                        let tokens = extract_angle_hex_tokens(l);
                        if tokens.len() >= 3 {
                            let (src_len, start) = hex_to_code(&tokens[0]);
                            let (_, end) = hex_to_code(&tokens[1]);
                            let base = hex_to_bytes(&tokens[2]);
                            cmap.bf_ranges.push((
                                src_len,
                                start,
                                end,
                                BfRangeTarget::BaseUtf16Be(base),
                            ));
                        }
                    }
                    i += 1;
                }
            }
            i += 1;
        }
        cmap
    }

    fn decode_hex_string(&self, hex: &str) -> String {
        let bytes = hex_to_bytes(hex);
        let mut out = String::new();
        // Determine dominant code length (2 bytes for Identity-H CID fonts, else 1).
        let is_two_byte = self.bf_char.keys().any(|(len, _)| *len == 2)
            || self.bf_ranges.iter().any(|(len, _, _, _)| *len == 2);
        let step = if is_two_byte && bytes.len() % 2 == 0 {
            2
        } else {
            1
        };
        let mut i = 0;
        while i + step <= bytes.len() {
            let code = if step == 2 {
                u32::from(bytes[i]) << 8 | u32::from(bytes[i + 1])
            } else {
                u32::from(bytes[i])
            };
            if let Some(mapped) = self.lookup(step, code) {
                out.push_str(&mapped);
            } else {
                out.push('\u{FFFD}');
            }
            i += step;
        }
        out
    }

    fn lookup(&self, byte_len: usize, code: u32) -> Option<String> {
        if let Some(s) = self.bf_char.get(&(byte_len, code)) {
            return Some(s.clone());
        }
        for (len, start, end, target) in &self.bf_ranges {
            if *len == byte_len && code >= *start && code <= *end {
                let delta = code - *start;
                match target {
                    BfRangeTarget::Array(arr) => {
                        return arr.get(delta as usize).cloned();
                    }
                    BfRangeTarget::BaseUtf16Be(base) => {
                        let mut b = base.clone();
                        if let Some(last) = b.last_mut() {
                            let sum = u32::from(*last) + delta;
                            *last = (sum & 0xFF) as u8;
                            if sum > 0xFF && b.len() >= 2 {
                                let prev_idx = b.len() - 2;
                                b[prev_idx] = b[prev_idx].wrapping_add((sum >> 8) as u8);
                            }
                        }
                        return Some(decode_utf16be_bytes(&b));
                    }
                }
            }
        }
        None
    }
}

fn extract_angle_hex_tokens(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        if let Some(close) = rest.find('>') {
            let inner = &rest[..close];
            if !inner.is_empty()
                && inner
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() || b.is_ascii_whitespace())
            {
                out.push(
                    inner
                        .chars()
                        .filter(|c| c.is_ascii_hexdigit())
                        .collect::<String>(),
                );
            }
            rest = &rest[close + 1..];
        } else {
            break;
        }
    }
    out
}

fn hex_to_bytes(hex: &str) -> Vec<u8> {
    let clean: Vec<u8> = hex.bytes().filter(|b| b.is_ascii_hexdigit()).collect();
    let mut out = Vec::with_capacity(clean.len() / 2);
    let mut i = 0;
    while i + 1 < clean.len() {
        let hi = (clean[i] as char).to_digit(16).unwrap_or(0) as u8;
        let lo = (clean[i + 1] as char).to_digit(16).unwrap_or(0) as u8;
        out.push((hi << 4) | lo);
        i += 2;
    }
    out
}

fn hex_to_code(hex: &str) -> (usize, u32) {
    let bytes = hex_to_bytes(hex);
    let mut val = 0u32;
    for &b in &bytes {
        val = (val << 8) | u32::from(b);
    }
    (bytes.len(), val)
}

fn decode_utf16be_bytes(bytes: &[u8]) -> String {
    let slice = if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        &bytes[2..]
    } else {
        bytes
    };
    let units: Vec<u16> = slice
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_be_bytes(*c))
        .collect();
    char::decode_utf16(units)
        .map(|r| r.unwrap_or('\u{FFFD}'))
        .collect()
}

fn decode_utf16be_hex(hex: &str) -> String {
    decode_utf16be_bytes(&hex_to_bytes(hex))
}

struct PdfObject {
    dict: String,
    stream: Option<Vec<u8>>,
}

fn parse_pdf_objects(pdf: &[u8]) -> BTreeMap<u32, PdfObject> {
    let mut objects = BTreeMap::new();
    let mut i = 0usize;
    while i < pdf.len() {
        // Look for `<num> <gen> obj`
        if pdf[i].is_ascii_digit() && (i == 0 || pdf[i - 1] == b'\n' || pdf[i - 1] == b'\r') {
            let start = i;
            while i < pdf.len() && pdf[i].is_ascii_digit() {
                i += 1;
            }
            let obj_num = std::str::from_utf8(&pdf[start..i])
                .ok()
                .and_then(|s| s.parse::<u32>().ok());
            if let Some(num) = obj_num
                && i < pdf.len()
                && pdf[i] == b' '
            {
                let mut j = i + 1;
                while j < pdf.len() && pdf[j].is_ascii_digit() {
                    j += 1;
                }
                if pdf.get(j..j + 4) == Some(b" obj") {
                    let body_start = j + 4;
                    if let Some(end_rel) = find_subslice(&pdf[body_start..], b"endobj") {
                        let body = &pdf[body_start..body_start + end_rel];
                        let obj = parse_single_object(body);
                        objects.insert(num, obj);
                        i = body_start + end_rel + 6;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    objects
}

fn parse_single_object(body: &[u8]) -> PdfObject {
    if let Some(stream_pos) = find_subslice(body, b"stream") {
        let dict = String::from_utf8_lossy(&body[..stream_pos]).into_owned();
        let mut data_start = stream_pos + 6;
        if body.get(data_start) == Some(&b'\r') {
            data_start += 1;
        }
        if body.get(data_start) == Some(&b'\n') {
            data_start += 1;
        }
        let data_end = find_subslice(&body[data_start..], b"endstream")
            .map(|p| data_start + p)
            .unwrap_or(body.len());
        let mut raw = &body[data_start..data_end];
        while raw.ends_with(b"\n") || raw.ends_with(b"\r") {
            raw = &raw[..raw.len() - 1];
        }
        let stream = if dict.contains("/FlateDecode") {
            let mut dec = ZlibDecoder::new(raw);
            let mut out = Vec::new();
            if dec.read_to_end(&mut out).is_ok() {
                Some(out)
            } else {
                Some(raw.to_vec())
            }
        } else {
            Some(raw.to_vec())
        };
        PdfObject { dict, stream }
    } else {
        PdfObject {
            dict: String::from_utf8_lossy(body).into_owned(),
            stream: None,
        }
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_indirect_ref(dict: &str, key: &str) -> Option<u32> {
    let idx = dict.find(key)?;
    let rest = dict[idx + key.len()..].trim_start();
    let mut parts = rest.split_whitespace();
    let num = parts.next()?.parse::<u32>().ok()?;
    let _gen = parts.next()?.parse::<u32>().ok()?;
    if parts.next()? == "R" {
        Some(num)
    } else {
        None
    }
}

fn extract_font_cmaps(
    objects: &BTreeMap<u32, PdfObject>,
    page_dict: &str,
) -> BTreeMap<String, CMap> {
    let mut font_section = page_dict.to_string();
    if let Some(res_ref) = parse_indirect_ref(page_dict, "/Resources")
        && let Some(res_obj) = objects.get(&res_ref)
    {
        font_section = res_obj.dict.clone();
    }
    if let Some(font_ref) = parse_indirect_ref(&font_section, "/Font")
        && let Some(font_obj) = objects.get(&font_ref)
    {
        font_section = font_obj.dict.clone();
    } else if let Some(idx) = font_section.find("/Font") {
        font_section = font_section[idx..].to_string();
    }

    let mut cmaps = BTreeMap::new();
    let tokens: Vec<&str> = font_section
        .split(|c: char| c.is_ascii_whitespace() || matches!(c, '<' | '>' | '[' | ']'))
        .filter(|s| !s.is_empty())
        .collect();
    for w in tokens.windows(4) {
        if w[0].starts_with('/')
            && w[3] == "R"
            && let Ok(font_obj_id) = w[1].parse::<u32>()
            && let Some(font_obj) = objects.get(&font_obj_id)
            && let Some(cmap_id) = parse_indirect_ref(&font_obj.dict, "/ToUnicode")
            && let Some(cmap_obj) = objects.get(&cmap_id)
            && let Some(stream) = &cmap_obj.stream
        {
            cmaps.insert(w[0][1..].to_string(), CMap::parse(stream));
        }
    }
    cmaps
}

fn decode_pdf_literal_string(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        return decode_utf16be_bytes(bytes);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// Parse a PDF page content stream and return reconstructed text lines
/// (handling `/ActualText` marked content spans as well as `Tf`/`Tj`/`TJ`).
fn extract_page_lines(stream: &[u8], cmaps: &BTreeMap<String, CMap>) -> Vec<String> {
    let s = String::from_utf8_lossy(stream);
    let mut lines: Vec<String> = Vec::new();
    let mut current_line = String::new();
    let mut current_font = String::new();
    let mut last_y: Option<f64> = None;

    // Track marked-content stack; `Some(text)` suppresses inner glyph decoding
    // because `/ActualText` replaces the marked content per ISO 32000-1 §14.9.4.
    let mut mc_actual_text_depth = 0usize;

    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut operands: Vec<String> = Vec::new();

    while i < bytes.len() {
        // Skip whitespace
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        // Skip comments
        if bytes[i] == b'%' {
            while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        // Dictionary `<< ... >>` (e.g. for BDC with /ActualText)
        if bytes.get(i..i + 2) == Some(b"<<") {
            let start = i;
            let mut depth = 0usize;
            while i + 1 < bytes.len() {
                if &bytes[i..i + 2] == b"<<" {
                    depth += 1;
                    i += 2;
                } else if &bytes[i..i + 2] == b">>" {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            operands.push(s[start..i].to_string());
            continue;
        }
        // Hex string `<...>`
        if bytes[i] == b'<' {
            let start = i;
            i += 1;
            while i < bytes.len() && bytes[i] != b'>' {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            operands.push(s[start..i].to_string());
            continue;
        }
        // Literal string `(...)`
        if bytes[i] == b'(' {
            let start = i;
            i += 1;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'(' {
                    depth += 1;
                } else if bytes[i] == b')' {
                    depth -= 1;
                }
                i += 1;
            }
            operands.push(s[start..i].to_string());
            continue;
        }
        // Array `[...]`
        if bytes[i] == b'[' {
            let start = i;
            i += 1;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'(' {
                    i += 1;
                    let mut pdepth = 1usize;
                    while i < bytes.len() && pdepth > 0 {
                        if bytes[i] == b'\\' {
                            i += 2;
                            continue;
                        }
                        if bytes[i] == b'(' {
                            pdepth += 1;
                        } else if bytes[i] == b')' {
                            pdepth -= 1;
                        }
                        i += 1;
                    }
                    continue;
                }
                if bytes[i] == b'[' {
                    depth += 1;
                } else if bytes[i] == b']' {
                    depth -= 1;
                }
                i += 1;
            }
            operands.push(s[start..i].to_string());
            continue;
        }
        // Name or number or operator
        let start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'<' | b'>' | b'(' | b')' | b'[' | b']' | b'%')
        {
            if i > start && bytes[i] == b'/' {
                break;
            }
            i += 1;
        }
        let tok = &s[start..i];
        match tok {
            "BT" => {
                operands.clear();
            }
            "ET" => {
                operands.clear();
            }
            "Tf" => {
                if operands.len() >= 2 {
                    let fname = &operands[operands.len() - 2];
                    if let Some(stripped) = fname.strip_prefix('/') {
                        current_font = stripped.to_string();
                    }
                }
                operands.clear();
            }
            "Tm" => {
                if operands.len() >= 6
                    && let Ok(y) = operands[operands.len() - 1].parse::<f64>()
                {
                    if let Some(prev_y) = last_y
                        && (y - prev_y).abs() > 1.5
                        && !current_line.is_empty()
                    {
                        lines.push(std::mem::take(&mut current_line));
                    }
                    last_y = Some(y);
                }
                operands.clear();
            }
            "Td" | "TD" => {
                if operands.len() >= 2
                    && let Ok(dy) = operands[operands.len() - 1].parse::<f64>()
                {
                    let new_y = last_y.unwrap_or(0.0) + dy;
                    if dy.abs() > 1.5 && !current_line.is_empty() {
                        lines.push(std::mem::take(&mut current_line));
                    }
                    last_y = Some(new_y);
                }
                operands.clear();
            }
            "T*" => {
                if !current_line.is_empty() {
                    lines.push(std::mem::take(&mut current_line));
                }
                operands.clear();
            }
            "BDC" => {
                if let Some(props) = operands.last()
                    && let Some(actual) = extract_actual_text_from_props(props)
                {
                    current_line.push_str(&actual);
                    mc_actual_text_depth += 1;
                }
                operands.clear();
            }
            "EMC" => {
                mc_actual_text_depth = mc_actual_text_depth.saturating_sub(1);
                operands.clear();
            }
            "Tj" => {
                if mc_actual_text_depth == 0
                    && let Some(arg) = operands.last()
                {
                    current_line.push_str(&decode_pdf_text_token(arg, &current_font, cmaps));
                }
                operands.clear();
            }
            "TJ" => {
                if mc_actual_text_depth == 0
                    && let Some(arg) = operands.last()
                    && arg.starts_with('[')
                    && arg.ends_with(']')
                {
                    let inner = &arg[1..arg.len() - 1];
                    for elem in tokenize_tj_array(inner) {
                        current_line.push_str(&decode_pdf_text_token(&elem, &current_font, cmaps));
                    }
                }
                operands.clear();
            }
            _ => {
                // If it looks like a PDF operator (all ASCII alpha/punctuation not starting with `/` or digit/sign),
                // clear operands so graphics operators don't pollute text operators.
                let is_operand = tok.starts_with('/')
                    || tok
                        .bytes()
                        .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.'))
                    || matches!(tok, "true" | "false" | "null");
                if is_operand {
                    operands.push(tok.to_string());
                } else {
                    operands.clear();
                }
            }
        }
    }
    if !current_line.is_empty() {
        lines.push(current_line);
    }
    lines
}

fn extract_actual_text_from_props(props: &str) -> Option<String> {
    let idx = props.find("/ActualText")?;
    let rest = props[idx + "/ActualText".len()..].trim_start();
    if let Some(after) = rest.strip_prefix('<') {
        let end = after.find('>')?;
        return Some(decode_utf16be_hex(&after[..end]));
    }
    if let Some(after) = rest.strip_prefix('(') {
        let mut raw = Vec::new();
        let b = after.as_bytes();
        let mut i = 0;
        let mut depth = 1usize;
        while i < b.len() && depth > 0 {
            if b[i] == b'\\' && i + 1 < b.len() {
                i += 1;
                match b[i] {
                    b'n' => raw.push(b'\n'),
                    b'r' => raw.push(b'\r'),
                    b't' => raw.push(b'\t'),
                    b'(' | b')' | b'\\' => raw.push(b[i]),
                    b'0'..=b'7' => {
                        let mut oct = b[i] - b'0';
                        for _ in 0..2 {
                            if i + 1 < b.len() && (b'0'..=b'7').contains(&b[i + 1]) {
                                i += 1;
                                oct = oct.wrapping_mul(8).wrapping_add(b[i] - b'0');
                            } else {
                                break;
                            }
                        }
                        raw.push(oct);
                    }
                    other => raw.push(other),
                }
            } else if b[i] == b'(' {
                depth += 1;
                raw.push(b'(');
            } else if b[i] == b')' {
                depth -= 1;
                if depth > 0 {
                    raw.push(b')');
                }
            } else {
                raw.push(b[i]);
            }
            i += 1;
        }
        return Some(decode_pdf_literal_string(&raw));
    }
    None
}

fn tokenize_tj_array(inner: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = inner.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'>' {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            out.push(inner[start..i].to_string());
        } else if bytes[i] == b'(' {
            let start = i;
            i += 1;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'(' {
                    depth += 1;
                } else if bytes[i] == b')' {
                    depth -= 1;
                }
                i += 1;
            }
            out.push(inner[start..i].to_string());
        } else {
            i += 1;
        }
    }
    out
}

fn is_strong_rtl_char(c: char) -> bool {
    let u = c as u32;
    (0x0590..=0x05FF).contains(&u)
        || (0x0600..=0x06FF).contains(&u)
        || (0x0750..=0x077F).contains(&u)
        || (0x08A0..=0x08FF).contains(&u)
        || (0xFB50..=0xFDFF).contains(&u)
        || (0xFE70..=0xFEFF).contains(&u)
}

/// ISO 32000-1 PDF content streams encode strong-RTL glyphs in visual left-to-right order
/// inside a `Tj` string; conformant extractors (MuPDF, pypdf, PDFium, Acrobat) reverse
/// strong-RTL glyph runs back to logical Unicode order.
fn visual_rtl_tj_to_logical(decoded: String) -> String {
    if decoded.chars().count() > 1 && decoded.chars().all(is_strong_rtl_char) {
        decoded.chars().rev().collect()
    } else {
        decoded
    }
}

fn decode_pdf_text_token(tok: &str, font: &str, cmaps: &BTreeMap<String, CMap>) -> String {
    if tok.starts_with('<') && tok.ends_with('>') {
        let hex = &tok[1..tok.len() - 1];
        if let Some(cmap) = cmaps.get(font) {
            return visual_rtl_tj_to_logical(cmap.decode_hex_string(hex));
        }
        return String::from_utf8_lossy(&hex_to_bytes(hex)).into_owned();
    }
    if tok.starts_with('(') && tok.ends_with(')') {
        return decode_pdf_literal_string(&tok.as_bytes()[1..tok.len() - 1]);
    }
    String::new()
}

fn extract_pdf_pages_text(pdf_bytes: &[u8]) -> Vec<Vec<String>> {
    let objects = parse_pdf_objects(pdf_bytes);
    let mut pages = Vec::new();
    for obj in objects.values() {
        if obj.dict.contains("/Type /Page") && !obj.dict.contains("/Type /Pages") {
            let cmaps = extract_font_cmaps(&objects, &obj.dict);
            if let Some(content_id) = parse_indirect_ref(&obj.dict, "/Contents")
                && let Some(content_obj) = objects.get(&content_id)
                && let Some(stream) = &content_obj.stream
            {
                pages.push(extract_page_lines(stream, &cmaps));
            }
        }
    }
    pages
}

// ============================================================================
// 4. PDF Probe Generator (offline-safe; honors PAPYRUS_UNICODE_QA_OUT)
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

// ============================================================================
// 5. Strict Black-Box PDF Unicode Scalar Regression Assertions (RED -> GREEN)
//    Run with:
//      cargo test --locked -p papyrus-media --test unicode_qa -- --ignored --nocapture
// ============================================================================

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
fn pdf_rtl_ligature_diacritic_inline_tab_and_kerning_regression() {
    let md = "سلام\n\nب\u{064E}\n\n`A\tB`\n\nVA VVVVVV\n";
    let dir = tempfile::tempdir().expect("tempdir");
    let pdf_path = dir.path().join("rtl-lig-kern.pdf");
    pdf::export(md, None, &pdf_path).expect("export rtl ligature / kerning pdf");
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

    // 1. Built-in HTML (styled + plain) & PDF for showcase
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

    // 2. Real Pandoc exports (DOCX, EPUB, ODT, LaTeX) for showcase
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

    // 3. Real multi-format Unicode probe exports (HTML, DOCX, EPUB, ODT, LaTeX)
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
