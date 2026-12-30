// SPDX-License-Identifier: MIT
//! End-to-end DOCX equation integrity tests (real Pandoc when available, auto-skipped offline).
//!
//! Independently parses every exported `.docx` archive's `word/document.xml` and `word/styles.xml`
//! using `roxmltree::Document::parse` to verify:
//! - Surrounding body text, list items, and blockquotes are NEVER swallowed around numbered equations.
//! - Internal sentinel markers NEVER leak into `word/document.xml`, even when Pandoc fails to convert
//!   an unsupported command (e.g. `\unsupportedFoo{x}`) to OMML.
//! - Literal user text containing `PAPYRUSEQBLOCK0START` / `PAPYRUSEQBLOCK0END` is preserved untouched.
//! - Native editable `<m:oMathPara>` and right-aligned equation tags `(7)`, `(1)`, `(2)`, `(3)` work
//!   across paragraphs, fenced math blocks, lists, blockquotes, and the full Chinese showcase document.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use flate2::read::DeflateDecoder;
use papyrus_config::DialectOptions;
use papyrus_media::export::pandoc_with_options_cancellable;

const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const M_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";

fn find_pandoc_program() -> Option<String> {
    if let Ok(explicit) = std::env::var("PAPYRUS_TEST_PANDOC") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() && Path::new(trimmed).is_file() {
            return Some(trimmed.to_owned());
        }
    }
    if Command::new("pandoc")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return Some("pandoc".to_owned());
    }
    None
}

fn export_docx(
    pandoc: &str,
    source: &str,
    dir: Option<&Path>,
    out_path: &Path,
) -> std::io::Result<()> {
    let dialect = DialectOptions {
        enable_inline_math: true,
        enable_highlight: true,
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    pandoc_with_options_cancellable(
        source,
        out_path,
        dir,
        Some(pandoc),
        &dialect,
        &cancel,
        Duration::from_secs(60),
    )
}

fn read_zip_entry(zip_path: &Path, entry_name: &str) -> String {
    let buf = fs::read(zip_path).expect("read docx archive");
    let read_u16 =
        |off: usize| -> u16 { u16::from_le_bytes(buf[off..off + 2].try_into().unwrap()) };
    let read_u32 =
        |off: usize| -> u32 { u32::from_le_bytes(buf[off..off + 4].try_into().unwrap()) };

    let min_pos = buf.len().saturating_sub(65_557);
    let mut pos = buf.len() - 22;
    let eocd = loop {
        if read_u32(pos) == 0x0605_4b50 && pos + 22 + read_u16(pos + 20) as usize == buf.len() {
            break pos;
        }
        assert!(pos > min_pos, "missing ZIP EOCD");
        pos -= 1;
    };
    let count = read_u16(eocd + 10) as usize;
    let mut cur = read_u32(eocd + 16) as usize;
    for _ in 0..count {
        assert_eq!(read_u32(cur), 0x0201_4b50, "invalid ZIP CDH");
        let method = read_u16(cur + 10);
        let comp_size = read_u32(cur + 20) as usize;
        let name_len = read_u16(cur + 28) as usize;
        let extra_len = read_u16(cur + 30) as usize;
        let comment_len = read_u16(cur + 32) as usize;
        let local_off = read_u32(cur + 42) as usize;
        let name = std::str::from_utf8(&buf[cur + 46..cur + 46 + name_len]).unwrap();
        cur += 46 + name_len + extra_len + comment_len;
        if name == entry_name {
            assert_eq!(read_u32(local_off), 0x0403_4b50, "invalid ZIP LFH");
            let lfh_name_len = read_u16(local_off + 26) as usize;
            let lfh_extra_len = read_u16(local_off + 28) as usize;
            let data_start = local_off + 30 + lfh_name_len + lfh_extra_len;
            let data = &buf[data_start..data_start + comp_size];
            let plain = match method {
                0 => data.to_vec(),
                8 => {
                    let mut dec = DeflateDecoder::new(data);
                    let mut out = Vec::new();
                    dec.read_to_end(&mut out).expect("inflate docx entry");
                    out
                }
                other => panic!("unsupported ZIP compression method {other}"),
            };
            return String::from_utf8(plain).expect("utf-8 xml");
        }
    }
    panic!("entry `{entry_name}` not found in {}", zip_path.display());
}

struct ParsedDocx {
    raw_xml: String,
    paragraphs: Vec<String>,
    omath_para_count: usize,
    list_paragraph_count: usize,
    table_count: usize,
    all_text: String,
}

fn inspect_docx(docx_path: &Path) -> ParsedDocx {
    let raw_xml = read_zip_entry(docx_path, "word/document.xml");
    let doc = roxmltree::Document::parse(&raw_xml).expect("word/document.xml must be valid XML");

    let mut paragraphs = Vec::new();
    let mut omath_para_count = 0usize;
    let mut list_paragraph_count = 0usize;
    let mut table_count = 0usize;

    for node in doc.descendants() {
        if !node.is_element() {
            continue;
        }
        let tag = node.tag_name();
        if tag.name() == "oMathPara" && tag.namespace() == Some(M_NS) {
            omath_para_count += 1;
        }
        if tag.name() == "tbl" && tag.namespace() == Some(W_NS) {
            table_count += 1;
        }
        if tag.name() == "p" && tag.namespace() == Some(W_NS) {
            let has_num_pr = node.children().any(|c| {
                c.is_element()
                    && c.tag_name().name() == "pPr"
                    && c.tag_name().namespace() == Some(W_NS)
                    && c.children().any(|gc| {
                        gc.is_element()
                            && gc.tag_name().name() == "numPr"
                            && gc.tag_name().namespace() == Some(W_NS)
                    })
            });
            if has_num_pr {
                list_paragraph_count += 1;
            }
            let mut text = String::new();
            for desc in node.descendants() {
                if desc.is_element()
                    && desc.tag_name().name() == "t"
                    && matches!(desc.tag_name().namespace(), Some(W_NS) | Some(M_NS))
                    && let Some(t) = desc.text()
                {
                    text.push_str(t);
                }
            }
            paragraphs.push(text);
        }
    }

    let all_text = paragraphs.join("\n");
    ParsedDocx {
        raw_xml,
        paragraphs,
        omath_para_count,
        list_paragraph_count,
        table_count,
        all_text,
    }
}

fn assert_no_internal_sentinels(parsed: &ParsedDocx, case_name: &str) {
    assert!(
        !parsed.raw_xml.contains("PAPYRUSEQ") && !parsed.all_text.contains("PAPYRUSEQ"),
        "[{case_name}] internal sentinel leaked into word/document.xml!\nParagraphs: {:#?}",
        parsed.paragraphs
    );
}

#[test]
fn real_pandoc_case1_adjacent_lines_numbered_equation() {
    let Some(pandoc) = find_pandoc_program() else {
        eprintln!("skipping: pandoc not found (set PAPYRUS_TEST_PANDOC or install pandoc)");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("case1.docx");
    let src = "前文保留\n$$E=mc^2 \\tag{7}$$\n后文保留\n";
    export_docx(&pandoc, src, None, &out).expect("export case1");
    let parsed = inspect_docx(&out);
    assert_no_internal_sentinels(&parsed, "case1");
    assert!(
        parsed.all_text.contains("前文保留"),
        "[case1] lost 前文保留:\n{}",
        parsed.all_text
    );
    assert!(
        parsed.all_text.contains("后文保留"),
        "[case1] lost 后文保留:\n{}",
        parsed.all_text
    );
    assert_eq!(parsed.omath_para_count, 1, "[case1] expected 1 oMathPara");
    assert_eq!(parsed.table_count, 1, "[case1] expected 1 equation table");
    assert!(
        parsed.all_text.contains("(7)"),
        "[case1] missing tag (7):\n{}",
        parsed.all_text
    );
}

#[test]
fn real_pandoc_case2_inline_same_line_numbered_equation() {
    let Some(pandoc) = find_pandoc_program() else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("case2.docx");
    let src = "前文保留 $$E=mc^2 \\tag{7}$$ 后文保留\n";
    export_docx(&pandoc, src, None, &out).expect("export case2");
    let parsed = inspect_docx(&out);
    assert_no_internal_sentinels(&parsed, "case2");
    assert!(
        parsed.all_text.contains("前文保留"),
        "[case2] lost 前文保留:\n{}",
        parsed.all_text
    );
    assert!(
        parsed.all_text.contains("后文保留"),
        "[case2] lost 后文保留:\n{}",
        parsed.all_text
    );
    assert_eq!(parsed.omath_para_count, 1, "[case2] expected 1 oMathPara");
    assert!(
        parsed.all_text.contains("(7)"),
        "[case2] missing tag (7):\n{}",
        parsed.all_text
    );
}

#[test]
fn real_pandoc_case3_labeled_equation_and_eqref() {
    let Some(pandoc) = find_pandoc_program() else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("case3.docx");
    let src = "前文保留\n$$E=mc^2 \\label{einstein}$$\n后文保留，参见 \\eqref{einstein}。\n";
    export_docx(&pandoc, src, None, &out).expect("export case3");
    let parsed = inspect_docx(&out);
    assert_no_internal_sentinels(&parsed, "case3");
    assert!(
        parsed.all_text.contains("前文保留"),
        "[case3] lost 前文保留:\n{}",
        parsed.all_text
    );
    assert!(
        parsed.all_text.contains("后文保留"),
        "[case3] lost 后文保留:\n{}",
        parsed.all_text
    );
    assert!(
        parsed.all_text.contains("参见 (1)"),
        "[case3] missing resolved eqref `参见 (1)`:\n{}",
        parsed.all_text
    );
    assert_eq!(parsed.omath_para_count, 1, "[case3] expected 1 oMathPara");
    assert!(
        parsed.paragraphs.iter().any(|p| p.trim() == "(1)"),
        "[case3] missing equation tag (1):\n{:#?}",
        parsed.paragraphs
    );
}

#[test]
fn real_pandoc_case4_list_item_inline_numbered_equation() {
    let Some(pandoc) = find_pandoc_program() else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("case4.docx");
    let src = "- 前文保留 $$x^2 \\tag{7}$$ 后文保留\n- 下一行\n";
    export_docx(&pandoc, src, None, &out).expect("export case4");
    let parsed = inspect_docx(&out);
    assert_no_internal_sentinels(&parsed, "case4");
    assert!(
        parsed.all_text.contains("前文保留"),
        "[case4] lost 前文保留:\n{}",
        parsed.all_text
    );
    assert!(
        parsed.all_text.contains("后文保留"),
        "[case4] lost 后文保留:\n{}",
        parsed.all_text
    );
    assert!(
        parsed.all_text.contains("下一行"),
        "[case4] lost 下一行:\n{}",
        parsed.all_text
    );
    assert!(
        parsed.list_paragraph_count >= 2,
        "[case4] expected at least 2 list paragraphs, got {}:\n{:#?}",
        parsed.list_paragraph_count,
        parsed.paragraphs
    );
    assert_eq!(parsed.omath_para_count, 1, "[case4] expected 1 oMathPara");
    assert!(
        parsed.all_text.contains("(7)"),
        "[case4] missing tag (7):\n{}",
        parsed.all_text
    );
}

#[test]
fn real_pandoc_case5_fenced_math_block_adjacent_text() {
    let Some(pandoc) = find_pandoc_program() else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("case5.docx");
    let src = "前文保留\n```math\nE=mc^2 \\tag{7}\n```\n后文保留\n";
    export_docx(&pandoc, src, None, &out).expect("export case5");
    let parsed = inspect_docx(&out);
    assert_no_internal_sentinels(&parsed, "case5");
    assert!(
        parsed.all_text.contains("前文保留"),
        "[case5] lost 前文保留:\n{}",
        parsed.all_text
    );
    assert!(
        parsed.all_text.contains("后文保留"),
        "[case5] lost 后文保留:\n{}",
        parsed.all_text
    );
    assert_eq!(parsed.omath_para_count, 1, "[case5] expected 1 oMathPara");
    assert!(
        parsed.all_text.contains("(7)"),
        "[case5] missing tag (7):\n{}",
        parsed.all_text
    );
}

#[test]
fn real_pandoc_blockquote_and_list_block_numbered_equations() {
    let Some(pandoc) = find_pandoc_program() else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();

    // Single-line blockquote equation + multiline blockquote equation
    let out_bq = tmp.path().join("blockquote.docx");
    let src_bq =
        "> $$E=mc^2 \\tag{7}$$\n\n> 前文保留\n> $$a^2 + b^2 = c^2 \\tag{8}$$\n> 后文保留\n";
    export_docx(&pandoc, src_bq, None, &out_bq).expect("export blockquote");
    let parsed_bq = inspect_docx(&out_bq);
    assert_no_internal_sentinels(&parsed_bq, "blockquote");
    assert!(parsed_bq.all_text.contains("前文保留"));
    assert!(parsed_bq.all_text.contains("后文保留"));
    assert_eq!(
        parsed_bq.omath_para_count, 2,
        "expected 2 oMathPara in blockquote"
    );
    assert!(
        parsed_bq.all_text.contains("(7)") && parsed_bq.all_text.contains("(8)"),
        "[blockquote] missing tags (7)/(8):\n{}",
        parsed_bq.all_text
    );

    // List item block equation
    let out_list = tmp.path().join("list_block.docx");
    let src_list = "- item\n\n  $$E=mc^2 \\tag{7}$$\n\n- next item\n";
    export_docx(&pandoc, src_list, None, &out_list).expect("export list_block");
    let parsed_list = inspect_docx(&out_list);
    assert_no_internal_sentinels(&parsed_list, "list_block");
    assert!(parsed_list.all_text.contains("item"));
    assert!(parsed_list.all_text.contains("next item"));
    assert_eq!(
        parsed_list.omath_para_count, 1,
        "expected 1 oMathPara in list_block"
    );
    assert!(
        parsed_list.all_text.contains("(7)"),
        "[list_block] missing tag (7):\n{}",
        parsed_list.all_text
    );
}

#[test]
fn real_pandoc_bug2_unsupported_latex_command_never_leaks_sentinels() {
    let Some(pandoc) = find_pandoc_program() else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("unsupported.docx");
    let src = "前文保留\n\n$$\\unsupportedFoo{x} \\tag{7}$$\n\n后文保留\n";
    export_docx(&pandoc, src, None, &out).expect("export unsupported");
    let parsed = inspect_docx(&out);
    assert_no_internal_sentinels(&parsed, "unsupported_cmd");
    assert!(
        parsed.all_text.contains("前文保留"),
        "[unsupported] lost 前文保留:\n{}",
        parsed.all_text
    );
    assert!(
        parsed.all_text.contains("后文保留"),
        "[unsupported] lost 后文保留:\n{}",
        parsed.all_text
    );
    assert!(
        parsed.all_text.contains("(7)"),
        "[unsupported] lost tag (7):\n{}",
        parsed.all_text
    );
    assert!(
        parsed.all_text.contains("unsupportedFoo"),
        "[unsupported] lost formula text:\n{}",
        parsed.all_text
    );
}

#[test]
fn real_pandoc_literal_user_sentinel_text_is_never_corrupted() {
    let Some(pandoc) = find_pandoc_program() else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("literal_user_sentinel.docx");
    let src = concat!(
        "用户字面量 PAPYRUSEQBLOCK0START 与 PAPYRUSEQBLOCK0END 必须完整保留。\n\n",
        "$$E=mc^2 \\tag{7}$$\n\n",
        "尾部再次出现 PAPYRUSEQBLOCK0START。\n",
    );
    export_docx(&pandoc, src, None, &out).expect("export literal_user_sentinel");
    let parsed = inspect_docx(&out);
    assert_eq!(
        parsed.all_text.matches("PAPYRUSEQBLOCK0START").count(),
        2,
        "user literal PAPYRUSEQBLOCK0START must be preserved twice:\n{}",
        parsed.all_text
    );
    assert_eq!(
        parsed.all_text.matches("PAPYRUSEQBLOCK0END").count(),
        1,
        "user literal PAPYRUSEQBLOCK0END must be preserved once:\n{}",
        parsed.all_text
    );
    // Internal markers must use a distinct collision-free token and never leak.
    assert!(
        !parsed.raw_xml.contains("PAPYRUSEQBLOCKX") && !parsed.raw_xml.contains("PAPYRUSEQTOK"),
        "internal sentinel leaked alongside user literal text"
    );
    assert_eq!(parsed.omath_para_count, 1);
    assert!(parsed.all_text.contains("(7)"));
}

#[test]
fn real_pandoc_showcase_docx_preserves_equations_tables_and_typography() {
    let Some(pandoc) = find_pandoc_program() else {
        return;
    };
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let showcase_dir = manifest_dir.join("../../fixtures/showcase");
    let showcase_md = showcase_dir.join("中文排版综合示范.md");
    let src = fs::read_to_string(&showcase_md).expect("read showcase markdown");

    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("showcase.docx");
    export_docx(&pandoc, &src, Some(&showcase_dir), &out).expect("export showcase");
    let parsed = inspect_docx(&out);
    assert_no_internal_sentinels(&parsed, "showcase");

    assert!(parsed.all_text.contains("纸面之上：中文长文写作与排版实践"));
    assert!(parsed.all_text.contains("(1)"));
    assert!(parsed.all_text.contains("(2)"));
    assert!(parsed.all_text.contains("(3)"));
    assert!(
        parsed.omath_para_count >= 5,
        "expected >= 5 native oMathPara in showcase, got {}",
        parsed.omath_para_count
    );
    assert!(parsed.raw_xml.contains("TableNormal"));
    assert!(parsed.raw_xml.contains("w:val=\"0000\""));
    assert!(parsed.raw_xml.contains("<w:cantSplit/>"));
    assert!(parsed.raw_xml.contains("w:gridSpan"));
    assert!(parsed.raw_xml.contains("w:vMerge"));

    let styles = read_zip_entry(&out, "word/styles.xml");
    assert!(styles.contains("Microsoft YaHei"));
}

#[test]
fn real_pandoc_extra_edge_cases_partial_align_highlight_and_pipe_table() {
    let Some(pandoc) = find_pandoc_program() else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();

    // 1. Highlighted prose immediately surrounding an inline display equation + $\eqref{...}$
    let out1 = tmp.path().join("highlight_eq.docx");
    let src1 = "==前文强调== $$E=mc^2 \\label{rel}$$ ==后文强调==，参见 $\\eqref{rel}$ 与 \\eqref{rel}。\n";
    export_docx(&pandoc, src1, None, &out1).expect("export highlight_eq");
    let p1 = inspect_docx(&out1);
    assert_no_internal_sentinels(&p1, "highlight_eq");
    assert!(
        p1.all_text.contains("前文强调"),
        "lost 前文强调: {}",
        p1.all_text
    );
    assert!(
        p1.all_text.contains("后文强调"),
        "lost 后文强调: {}",
        p1.all_text
    );
    assert!(
        p1.all_text.contains("与 (1)"),
        "lost prose eqref: {}",
        p1.all_text
    );
    assert_eq!(p1.omath_para_count, 1);

    // 2. Partial OMML failure inside multi-row align environment
    let out2 = tmp.path().join("partial_align.docx");
    let src2 = concat!(
        "前文保留\n\n",
        "$$\\begin{align}\n",
        "a &= b + c \\tag{10} \\\\\n",
        "d &= \\unsupportedFoo{x} \\tag{11}\n",
        "\\end{align}$$\n\n",
        "后文保留\n",
    );
    export_docx(&pandoc, src2, None, &out2).expect("export partial_align");
    let p2 = inspect_docx(&out2);
    assert_no_internal_sentinels(&p2, "partial_align");
    assert!(p2.all_text.contains("前文保留"));
    assert!(p2.all_text.contains("后文保留"));
    assert!(p2.all_text.contains("(10)") && p2.all_text.contains("(11)"));
    assert!(p2.all_text.contains("unsupportedFoo"));
    assert!(
        p2.omath_para_count >= 3,
        "3 valid aligned slots should stay native OMML, got {}",
        p2.omath_para_count
    );

    // 3. Display math inside a Markdown pipe table cell must not corrupt table structure
    let out3 = tmp.path().join("pipe_table.docx");
    let src3 = "| 名称 | 公式 |\n| --- | --- |\n| 质能 | $$E=mc^2 \\tag{7}$$ |\n";
    export_docx(&pandoc, src3, None, &out3).expect("export pipe_table");
    let p3 = inspect_docx(&out3);
    assert_no_internal_sentinels(&p3, "pipe_table");
    assert!(p3.all_text.contains("质能"));
    assert_eq!(p3.table_count, 1);
    assert!(p3.all_text.contains("(7)"));

    // 4. List item starting immediately with a numbered display equation (must not create orphan empty bullet)
    let out4 = tmp.path().join("list_immediate_eq.docx");
    let src4 = "- $$x^2 \\tag{7}$$\n- 下一行\n";
    export_docx(&pandoc, src4, None, &out4).expect("export list_immediate_eq");
    let p4 = inspect_docx(&out4);
    assert_no_internal_sentinels(&p4, "list_immediate_eq");
    assert!(
        p4.all_text.contains("下一行"),
        "lost 下一行: {}",
        p4.all_text
    );
    assert_eq!(p4.omath_para_count, 0);
    assert!(p4.all_text.contains("(7)"));
    assert_eq!(p4.list_paragraph_count, 2);
    assert_eq!(p4.table_count, 0);

    // 5. Footnotes, headings, bold, and links containing display math must not break containers or leak sentinels
    let out5 = tmp.path().join("inline_containers_and_footnotes.docx");
    let src5 = concat!(
        "# 标题 $$a=b \\tag{1}$$\n\n",
        "**加粗 $$c=d \\tag{2}$$ 尾部**\n\n",
        "[链接 $$e=f \\tag{3}$$](https://example.com)\n\n",
        "正文[^fn1]\n\n",
        "[^fn1]: 脚注前文 $$g=h \\tag{4}$$ 脚注后文\n",
    );
    export_docx(&pandoc, src5, None, &out5).expect("export inline_containers_and_footnotes");
    let p5 = inspect_docx(&out5);
    assert_no_internal_sentinels(&p5, "inline_containers_and_footnotes");
    assert!(p5.all_text.contains("标题"));
    assert!(p5.all_text.contains("加粗") && p5.all_text.contains("尾部"));
    assert!(p5.all_text.contains("链接"));
    let fn_xml = read_zip_entry(&out5, "word/footnotes.xml");
    assert!(!fn_xml.contains("PAPYRUSEQ"));
    assert!(fn_xml.contains("脚注前文") && fn_xml.contains("脚注后文"));

    for tag in ["(1)", "(2)", "(3)"] {
        assert!(p5.all_text.contains(tag));
    }
    assert!(fn_xml.contains("(4)"));

    let cases = concat!(
        "公式见 \\eqref{eqtable}。脚注[^a]，公式见 \\eqref{f}。\n\n",
        "| 序 | 公式 |\n| --- | --- |\n| 1 | $$x^2 \\label{eqtable}$$ |\n\n",
        "[^a]: 公式 $$X=Y \\label{f}$$ 末尾。\n\n",
        "1. $$X=Y \\tag{7}$$\n2. 后一个\n3. 后一个\n",
    );
    let out = tmp.path().join("numbering.docx");
    export_docx(&pandoc, cases, None, &out).unwrap();
    let parsed = inspect_docx(&out);
    assert_no_internal_sentinels(&parsed, "numbering");
    assert!(parsed.all_text.contains("公式见 (1)") && parsed.all_text.contains("公式见 (2)"));
    let notes = read_zip_entry(&out, "word/footnotes.xml");
    let doc = roxmltree::Document::parse(&parsed.raw_xml).unwrap();
    let footnotes = roxmltree::Document::parse(&notes).unwrap();
    let check_math = |node: roxmltree::Node<'_, '_>, tag: &str| {
        assert!(node.descendants().any(|n| n.has_tag_name((M_NS, "oMath"))));
        assert!(
            node.descendants()
                .any(|n| n.has_tag_name((W_NS, "t")) && n.text().is_some_and(|s| s.contains(tag)))
        );
    };
    check_math(
        doc.descendants()
            .find(|n| n.has_tag_name((W_NS, "tbl")))
            .unwrap(),
        "(1)",
    );
    check_math(footnotes.root(), "(2)");
    let list: Vec<_> = doc
        .descendants()
        .filter(|n| {
            n.has_tag_name((W_NS, "p")) && n.descendants().any(|d| d.has_tag_name((W_NS, "numPr")))
        })
        .collect();
    assert_eq!(list.len(), 3);
    check_math(list[0], "(7)");
    let ids: Vec<_> = list
        .iter()
        .map(|p| {
            p.descendants()
                .find(|n| n.has_tag_name((W_NS, "numId")))
                .unwrap()
                .attribute((W_NS, "val"))
                .unwrap()
        })
        .collect();
    assert_eq!(ids, [ids[0]; 3]);
    for xml in [&p5.raw_xml, &fn_xml, &parsed.raw_xml, &notes] {
        let tree = roxmltree::Document::parse(xml).unwrap();
        assert!(!xml.contains("PAPYRUSEQ") && !xml.contains(r"\tag{") && !xml.contains(r"\label{"));
        let expected = if xml == &p5.raw_xml {
            3
        } else if xml == &parsed.raw_xml {
            2
        } else {
            1
        };
        assert_eq!(
            tree.descendants()
                .filter(|n| n.has_tag_name((M_NS, "oMath")))
                .count(),
            expected
        );
    }

    // Optional QA artifact export for Word COM visual verification (when PAPYRUS_QA_EXPORT_DIR is set).
    if let Ok(qa_dir) = std::env::var("PAPYRUS_QA_EXPORT_DIR")
        && !qa_dir.trim().is_empty()
    {
        let qa_path = PathBuf::from(qa_dir);
        fs::create_dir_all(&qa_path).expect("create QA export dir");

        let qa_doc = concat!(
            "# DOCX 编号公式完整性综合验证\n\n",
            "## Case 1：紧邻换行\n\n",
            "前文保留\n$$E=mc^2 \\tag{7}$$\n后文保留\n\n",
            "## Case 2：同行行内块公式\n\n",
            "前文保留 $$E=mc^2 \\tag{7}$$ 后文保留\n\n",
            "## Case 3：标签编号与交叉引用\n\n",
            "前文保留\n$$E=mc^2 \\label{einstein}$$\n后文保留，参见 \\eqref{einstein}。\n\n",
            "## Case 4：列表项行内块公式\n\n",
            "- 前文保留 $$x^2 \\tag{7}$$ 后文保留\n- 下一行\n\n",
            "## Case 5：math 代码围栏\n\n",
            "前文保留\n```math\nE=mc^2 \\tag{7}\n```\n后文保留\n\n",
            "## Case 6：引用块与列表块公式\n\n",
            "> 前文保留\n> $$a^2 + b^2 = c^2 \\tag{8}$$\n> 后文保留\n\n",
            "- item\n\n  $$E=mc^2 \\tag{9}$$\n\n- next item\n\n",
            "## Case 7：未支持命令与字面量保护\n\n",
            "前文保留\n\n$$\\unsupportedFoo{x} \\tag{7}$$\n\n后文保留\n\n",
            "文档字面量 PAPYRUSEQBLOCK0START 与 PAPYRUSEQBLOCK0END 必须原样保留。\n",
        );
        let qa_docx = qa_path.join("equations_qa.docx");
        let _ = fs::remove_file(&qa_docx);
        export_docx(
            &pandoc,
            &format!("{cases}\n{src5}\n{qa_doc}"),
            None,
            &qa_docx,
        )
        .expect("export equations_qa.docx");
        let p_qa = inspect_docx(&qa_docx);
        assert_eq!(p_qa.all_text.matches("PAPYRUSEQBLOCK0START").count(), 1);
        assert_eq!(p_qa.all_text.matches("PAPYRUSEQBLOCK0END").count(), 1);
        assert!(p_qa.all_text.contains("参见 (3)"));
        assert!(p_qa.all_text.contains("unsupportedFoo"));
        assert!(p_qa.omath_para_count >= 7);

        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let showcase_dir = manifest_dir.join("../../fixtures/showcase");
        let showcase_md = fs::read_to_string(showcase_dir.join("中文排版综合示范.md")).unwrap();
        let showcase_docx = qa_path.join("showcase.docx");
        let _ = fs::remove_file(&showcase_docx);
        export_docx(&pandoc, &showcase_md, Some(&showcase_dir), &showcase_docx)
            .expect("export showcase.docx");
        let p_sc = inspect_docx(&showcase_docx);
        assert_no_internal_sentinels(&p_sc, "showcase_qa");

        let report = format!(
            "equations_qa.docx: oMathPara={}, tables={}, list_paras={}, bytes={}\n\
             showcase.docx: oMathPara={}, tables={}, list_paras={}, bytes={}\n",
            p_qa.omath_para_count,
            p_qa.table_count,
            p_qa.list_paragraph_count,
            fs::metadata(&qa_docx).unwrap().len(),
            p_sc.omath_para_count,
            p_sc.table_count,
            p_sc.list_paragraph_count,
            fs::metadata(&showcase_docx).unwrap().len(),
        );
        fs::write(qa_path.join("xml_audit.txt"), report).unwrap();
    }
}
