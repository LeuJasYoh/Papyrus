// Copyright (c) 2026 LeuJasYoh and Papyrus contributors
// SPDX-License-Identifier: MIT

//! Regression suite for multiline `$$ ... $$` display math blocks containing
//! lines that would otherwise trigger CommonMark block syntax (such as a
//! standalone `=` or `-` Setext heading underline, list/quote markers, etc.).

use papyrus_config::DialectOptions;
use papyrus_core::Document;
use papyrus_markdown::incremental::{
    prepare_preview, reparse, reparse_with_dialect, reparse_with_math,
};
use papyrus_markdown::{
    BlockKind, ParsedDocument, Projection, math_input, options_from_dialect, parse,
    parse_and_project_window, parse_with_dialect, parse_with_math,
};
use pulldown_cmark::{Event, HeadingLevel, Tag, TagEnd};
use std::sync::atomic::AtomicBool;

const USER_REPRO_MULTILINE: &str = concat!(
    "$$\n",
    "\\begin{pmatrix}\n",
    "\\cos\\theta & -\\sin\\theta \\\\\n",
    "\\sin\\theta & \\cos\\theta\n",
    "\\end{pmatrix}\n",
    "\\begin{pmatrix}x\\\\y\\end{pmatrix}\n",
    "=\n",
    "\\begin{pmatrix}x'\\\\y'\\end{pmatrix}\n",
    "$$\n",
);

const USER_REPRO_SINGLE_LINE: &str = "$$\\begin{pmatrix}\\cos\\theta & -\\sin\\theta \\\\ \\sin\\theta & \\cos\\theta\\end{pmatrix}\\begin{pmatrix}x\\\\y\\end{pmatrix} = \\begin{pmatrix}x'\\\\y'\\end{pmatrix}$$\n";

fn display_math_bodies(parsed: &ParsedDocument) -> Vec<String> {
    parsed
        .events
        .iter()
        .filter_map(|e| match &e.event {
            Event::DisplayMath(body) => Some(body.to_string()),
            _ => None,
        })
        .collect()
}

fn headings(parsed: &ParsedDocument) -> Vec<(HeadingLevel, String)> {
    let mut out = Vec::new();
    let mut current: Option<(HeadingLevel, String)> = None;
    for ev in &parsed.events {
        match &ev.event {
            Event::Start(Tag::Heading { level, .. }) => {
                current = Some((*level, String::new()));
            }
            Event::Text(t) | Event::Code(t) => {
                if let Some((_, ref mut buf)) = current {
                    buf.push_str(t);
                }
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some(done) = current.take() {
                    out.push(done);
                }
            }
            _ => {}
        }
    }
    out
}

fn assert_projection_covers_source(source: &str, proj: &Projection) {
    assert_eq!(proj.source_len, source.len() as u64);
    let mut cursor = 0u64;
    for block in &proj.blocks {
        assert_eq!(block.source.start, cursor);
        assert!(block.source.end >= block.source.start);
        cursor = block.source.end;
    }
    assert_eq!(cursor, source.len() as u64);
}

#[test]
fn user_repro_multiline_matrix_with_standalone_equals_parses_as_display_math() {
    let cancel = AtomicBool::new(false);
    let dialect = DialectOptions::default();

    let doc = Document::new(USER_REPRO_MULTILINE);
    let snap = doc.snapshot();
    let parsed_dialect = parse_with_dialect(&snap, &dialect, &cancel).unwrap();
    let parsed_math = parse_with_math(&snap, &cancel).unwrap();

    // Print diagnostics on failure so reproduction logs capture exact pre-fix events.
    let debug_events: Vec<_> = parsed_dialect
        .events
        .iter()
        .map(|e| (&e.source, &e.event))
        .collect();
    assert!(
        headings(&parsed_dialect).is_empty(),
        "multiline display math must NOT degrade into a Setext heading! events={debug_events:#?}"
    );
    assert!(
        headings(&parsed_math).is_empty(),
        "parse_with_math must NOT degrade into a Setext heading!"
    );

    let expected_body = &USER_REPRO_MULTILINE[2..USER_REPRO_MULTILINE.len() - 3];
    for (label, parsed) in [("dialect", &parsed_dialect), ("with_math", &parsed_math)] {
        let bodies = display_math_bodies(parsed);
        assert_eq!(
            bodies.len(),
            1,
            "{label}: expected exactly 1 DisplayMath event, got {bodies:?}; events={:?}",
            parsed.events
        );
        assert_eq!(bodies[0], expected_body, "{label}: math body mismatch");

        let math_ev = parsed
            .events
            .iter()
            .find(|e| matches!(e.event, Event::DisplayMath(_)))
            .unwrap();
        assert_eq!(
            &USER_REPRO_MULTILINE[math_ev.source.start as usize..math_ev.source.end as usize],
            USER_REPRO_MULTILINE.trim_end_matches('\n'),
            "{label}: DisplayMath source span must cover exact $$...$$ delimiters"
        );
    }

    // Export event stream (`math_input::input` + `events_with_offsets`) must agree identically!
    let opts = options_from_dialect(&dialect);
    let norm = math_input::input(USER_REPRO_MULTILINE, opts, &dialect);
    assert_eq!(norm.len(), USER_REPRO_MULTILINE.len());
    let export_evs: Vec<_> =
        math_input::events_with_offsets(USER_REPRO_MULTILINE, &norm, opts, &dialect).collect();
    assert!(
        !export_evs
            .iter()
            .any(|(e, _)| matches!(e, Event::Start(Tag::Heading { .. }))),
        "export event stream must not produce a Setext heading: {export_evs:#?}"
    );
    let export_math: Vec<_> = export_evs
        .iter()
        .filter_map(|(e, r)| match e {
            Event::DisplayMath(body) => Some((body.to_string(), r.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(export_math.len(), 1);
    assert_eq!(export_math[0].0, expected_body);
    assert_eq!(
        &USER_REPRO_MULTILINE[export_math[0].1.clone()],
        USER_REPRO_MULTILINE.trim_end_matches('\n')
    );

    // Single-line equivalent still parses cleanly as DisplayMath too.
    let single_doc = Document::new(USER_REPRO_SINGLE_LINE);
    let single_parsed = parse_with_dialect(&single_doc.snapshot(), &dialect, &cancel).unwrap();
    assert_eq!(display_math_bodies(&single_parsed).len(), 1);
    assert!(headings(&single_parsed).is_empty());

    // Original document bytes are completely untouched.
    assert_eq!(doc.read(0..doc.len()).unwrap(), USER_REPRO_MULTILINE);
}

#[test]
fn multiline_display_math_survives_other_block_like_lines_and_crlf() {
    let cancel = AtomicBool::new(false);
    let dialect = DialectOptions::default();

    let cases = [
        ("standalone_double_equals", "$$\na + b\n==\nc + d\n$$\n"),
        (
            "standalone_minus_and_triple_dash",
            "$$\n\\begin{bmatrix}1\\\\0\\end{bmatrix}\n-\n\\begin{bmatrix}0\\\\1\\end{bmatrix}\n---\n0\n$$\n",
        ),
        (
            "leading_plus_minus_gt_hash_and_list_markers",
            "$$\nx\n+ y\n- z\n* w\n> 0\n# 1\n1. 2\n$$\n",
        ),
        (
            "align_env_with_standalone_equals",
            "$$\n\\begin{aligned}\nf(x) & = x^2 \\\\\n=\n& (x)(x)\n\\end{aligned}\n$$\n",
        ),
        (
            "crlf_line_endings_with_standalone_equals",
            "$$\r\n\\begin{pmatrix}a\\end{pmatrix}\r\n=\r\n\\begin{pmatrix}b\\end{pmatrix}\r\n$$\r\n",
        ),
        (
            "opening_and_closing_with_trailing_spaces_and_indent",
            "  $$  \n\\begin{pmatrix}1\\end{pmatrix}\n  =  \n\\begin{pmatrix}1\\end{pmatrix}\n  $$  \n",
        ),
        (
            "first_line_inline_start_multiline_with_equals",
            "$$\\begin{pmatrix}x\\end{pmatrix}\n=\n\\begin{pmatrix}y\\end{pmatrix}$$\n",
        ),
        (
            "legacy_bracket_delimiters_with_standalone_equals",
            "\\[\n\\begin{pmatrix}x\\end{pmatrix}\n=\n\\begin{pmatrix}y\\end{pmatrix}\n\\]\n",
        ),
    ];

    for (name, src) in cases {
        let doc = Document::new(src);
        let snap = doc.snapshot();
        let parsed = parse_with_dialect(&snap, &dialect, &cancel).unwrap();
        assert!(
            headings(&parsed).is_empty(),
            "{name}: unexpected heading in {:#?}",
            parsed.events
        );
        let bodies = display_math_bodies(&parsed);
        assert_eq!(
            bodies.len(),
            1,
            "{name}: expected 1 DisplayMath, got {bodies:?}; events={:#?}",
            parsed.events
        );
        assert!(
            bodies[0].contains('=') || bodies[0].contains('-') || bodies[0].contains('>'),
            "{name}: math body lost operator line: {:?}",
            bodies[0]
        );

        let (_, proj, _) = prepare_preview(None, &snap, &dialect, &cancel).unwrap();
        assert_projection_covers_source(src, &proj);
    }
}

#[test]
fn setext_headings_outside_math_remain_intact() {
    let cancel = AtomicBool::new(false);
    let dialect = DialectOptions::default();

    let src = concat!(
        "一级 Setext 标题\n",
        "=\n\n",
        "另一个一级标题\n",
        "===\n\n",
        "二级 Setext 标题\n",
        "-\n\n",
        "另一个二级标题\n",
        "---\n\n",
        "$$\n",
        "A\n",
        "=\n",
        "B\n",
        "$$\n\n",
        "公式后 Setext 标题\n",
        "===\n\n",
        "公式后分割线\n\n",
        "---\n",
    );

    let doc = Document::new(src);
    let snap = doc.snapshot();
    let parsed = parse_with_dialect(&snap, &dialect, &cancel).unwrap();

    let h = headings(&parsed);
    assert_eq!(
        h,
        vec![
            (HeadingLevel::H1, "一级 Setext 标题".to_string()),
            (HeadingLevel::H1, "另一个一级标题".to_string()),
            (HeadingLevel::H2, "二级 Setext 标题".to_string()),
            (HeadingLevel::H2, "另一个二级标题".to_string()),
            (HeadingLevel::H1, "公式后 Setext 标题".to_string()),
        ],
        "Setext headings outside math must remain intact"
    );
    assert_eq!(display_math_bodies(&parsed), vec!["\nA\n=\nB\n"]);
    assert!(
        parsed.blocks.iter().any(|b| b.kind == BlockKind::Rule),
        "thematic break after blank line must remain Rule"
    );

    // Export path must agree on Setext headings + display math + Rule.
    let opts = options_from_dialect(&dialect);
    let norm = math_input::input(src, opts, &dialect);
    let export_evs: Vec<_> = math_input::events(src, &norm, opts, &dialect).collect();
    assert_eq!(
        export_evs
            .iter()
            .filter(|e| matches!(e, Event::Start(Tag::Heading { .. })))
            .count(),
        5
    );
    assert_eq!(
        export_evs
            .iter()
            .filter(|e| matches!(e, Event::DisplayMath(_)))
            .count(),
        1
    );
    assert!(export_evs.iter().any(|e| matches!(e, Event::Rule)));
}

#[test]
fn inline_math_unclosed_escaped_and_code_blocks_stay_safe() {
    let cancel = AtomicBool::new(false);
    let dialect = DialectOptions::default();

    // 1. Inline math + escaped delimiters + literal code blocks.
    let src = concat!(
        "行内公式 $a = b$ 与转义 \\$100。\n\n",
        "\\$$\n",
        "不是公式的标题\n",
        "=\n",
        "\\$$\n\n",
        "```markdown\n",
        "$$\n",
        "A\n",
        "=\n",
        "B\n",
        "$$\n",
        "```\n\n",
        "~~~\n",
        "$$\n",
        "未闭合代码块内的美元符号\n",
        "~~~\n\n",
        "    $$\n",
        "    缩进代码块\n",
        "    =\n",
        "    $$\n\n",
        "行内代码 `$$` 与 `$x$`。\n\n",
        "$$\n",
        "x\n",
        "=\n",
        "y\n",
        "$$\n",
    );
    let doc = Document::new(src);
    let parsed = parse_with_dialect(&doc.snapshot(), &dialect, &cancel).unwrap();

    // Only the final real $$...$$ block becomes DisplayMath!
    assert_eq!(display_math_bodies(&parsed), vec!["\nx\n=\ny\n"]);
    assert!(
        parsed
            .events
            .iter()
            .any(|e| matches!(&e.event, Event::InlineMath(s) if &**s == "a = b")),
        "inline math must still work"
    );
    assert!(
        headings(&parsed)
            .iter()
            .any(|(lvl, t)| *lvl == HeadingLevel::H1 && t.contains("不是公式的标题")),
        "escaped \\$$ must NOT suppress normal Setext heading"
    );

    // 2. Unclosed $$ must NOT swallow the rest of the document or fabricate DisplayMath.
    let unclosed = concat!("$$\n", "a\n", "=\n", "b\n\n", "后续正常标题\n", "===\n",);
    let doc_u = Document::new(unclosed);
    let parsed_u = parse_with_dialect(&doc_u.snapshot(), &dialect, &cancel).unwrap();
    assert!(
        display_math_bodies(&parsed_u).is_empty(),
        "unclosed $$ must not produce DisplayMath"
    );
    assert!(
        headings(&parsed_u)
            .iter()
            .any(|(lvl, t)| *lvl == HeadingLevel::H1 && t == "后续正常标题"),
        "unclosed $$ must not swallow subsequent Setext heading"
    );
}

#[test]
fn blockquote_and_list_multiline_math_and_dialect_off_behave_correctly() {
    let cancel = AtomicBool::new(false);
    let dialect = DialectOptions::default();

    // Blockquote with multiline $$...$$ containing `=`
    let quoted = concat!(
        "> $$\n",
        "> \\begin{pmatrix}x\\end{pmatrix}\n",
        "> =\n",
        "> \\begin{pmatrix}y\\end{pmatrix}\n",
        "> $$\n",
    );
    let parsed_q =
        parse_with_dialect(&Document::new(quoted).snapshot(), &dialect, &cancel).unwrap();
    assert!(
        headings(&parsed_q).is_empty(),
        "quoted multiline math must not degrade into Setext heading: {:#?}",
        parsed_q.events
    );
    let q_bodies = display_math_bodies(&parsed_q);
    assert_eq!(
        q_bodies.len(),
        1,
        "quoted multiline math events={:#?}",
        parsed_q.events
    );
    assert!(q_bodies[0].contains("\\begin{pmatrix}x\\end{pmatrix}"));
    assert!(q_bodies[0].contains('='));
    assert!(q_bodies[0].contains("\\begin{pmatrix}y\\end{pmatrix}"));

    // List item with multiline $$...$$ containing `=`
    let listed = concat!(
        "- $$\n",
        "  \\begin{pmatrix}x\\end{pmatrix}\n",
        "  =\n",
        "  \\begin{pmatrix}y\\end{pmatrix}\n",
        "  $$\n",
    );
    let parsed_l =
        parse_with_dialect(&Document::new(listed).snapshot(), &dialect, &cancel).unwrap();
    assert!(
        headings(&parsed_l).is_empty(),
        "list multiline math must not degrade into Setext heading: {:#?}",
        parsed_l.events
    );
    let l_bodies = display_math_bodies(&parsed_l);
    assert_eq!(
        l_bodies.len(),
        1,
        "list multiline math events={:#?}",
        parsed_l.events
    );
    assert!(l_bodies[0].contains('='));

    // Math disabled (`parse`) must emit ZERO DisplayMath events and keep ordinary Setext semantics!
    let parsed_no_math = parse(&Document::new(USER_REPRO_MULTILINE).snapshot(), &cancel).unwrap();
    assert!(display_math_bodies(&parsed_no_math).is_empty());
    assert!(
        !headings(&parsed_no_math).is_empty(),
        "when ENABLE_MATH is disabled, ordinary CommonMark Setext behavior applies"
    );

    // Legacy delimiters disabled: `\[ ... = ... \]` stays ordinary Markdown.
    let no_legacy = DialectOptions {
        enable_legacy_math_delimiters: false,
        ..Default::default()
    };
    let legacy_src = "\\[\na\n=\nb\n\\]\n";
    let parsed_no_legacy =
        parse_with_dialect(&Document::new(legacy_src).snapshot(), &no_legacy, &cancel).unwrap();
    assert!(display_math_bodies(&parsed_no_legacy).is_empty());

    // Inline math disabled: `$x = 1$` stays text, display math with `=` still works.
    let no_inline = DialectOptions {
        enable_inline_math: false,
        ..Default::default()
    };
    let mixed = format!("行内 $x = 1$\n\n{USER_REPRO_MULTILINE}");
    let parsed_no_inline =
        parse_with_dialect(&Document::new(&mixed).snapshot(), &no_inline, &cancel).unwrap();
    assert!(
        !parsed_no_inline
            .events
            .iter()
            .any(|e| matches!(e.event, Event::InlineMath(_)))
    );
    assert_eq!(display_math_bodies(&parsed_no_inline).len(), 1);
}

#[test]
fn incremental_window_and_edit_roundtrip_match_full_parse_and_preserve_bytes() {
    let cancel = AtomicBool::new(false);
    let dialect = DialectOptions::default();

    let initial = format!("前文段落。\n\n{USER_REPRO_MULTILINE}\n后文段落。\n");
    let mut doc = Document::new(&initial);
    let snap0 = doc.snapshot();
    let (parsed0, proj0, _) = prepare_preview(None, &snap0, &dialect, &cancel).unwrap();
    assert_eq!(display_math_bodies(&parsed0).len(), 1);
    assert!(headings(&parsed0).is_empty());
    assert_projection_covers_source(&initial, &proj0);

    // 1. Viewport window parse (`parse_and_project_window`) agrees identically.
    let (win_parsed, win_proj, _) =
        parse_and_project_window(&snap0, 0..snap0.len(), &dialect, &cancel).unwrap();
    assert_eq!(
        display_math_bodies(&win_parsed),
        display_math_bodies(&parsed0)
    );
    assert_eq!(headings(&win_parsed), headings(&parsed0));
    assert_projection_covers_source(&initial, &win_proj);

    // 2. Edit prose BEFORE the formula -> incremental reparse matches full parse.
    doc.replace(0..0, "新增首句。").unwrap();
    let snap1 = doc.snapshot();
    let inc1 = reparse_with_dialect(&parsed0, &snap0, &snap1, &dialect, &cancel).unwrap();
    let full1 = parse_with_dialect(&snap1, &dialect, &cancel).unwrap();
    assert_eq!(inc1.document, full1);
    let (prep1, proj1, src1) =
        prepare_preview(Some((&snap0, &parsed0, &proj0)), &snap1, &dialect, &cancel).unwrap();
    assert_eq!(prep1, full1);
    assert_projection_covers_source(&src1, &proj1);

    // 3. Edit INSIDE the formula (remove `=` -> still valid; re-insert `=` -> still valid;
    //    delete closing `$$` -> degrades to unclosed; undo -> restores exact formula & bytes).
    let eq_pos = src1.find("\n=\n").unwrap() as u64 + 1;
    doc.replace(eq_pos..eq_pos + 1, "+").unwrap();
    let snap2 = doc.snapshot();
    let inc2 = reparse_with_dialect(&prep1, &snap1, &snap2, &dialect, &cancel).unwrap();
    let full2 = parse_with_dialect(&snap2, &dialect, &cancel).unwrap();
    assert_eq!(inc2.document, full2);
    assert_eq!(display_math_bodies(&full2).len(), 1);

    // Also verify `reparse_with_math` and `reparse` (math disabled).
    let m0 = parse_with_math(&snap0, &cancel).unwrap();
    let m1 = reparse_with_math(&m0, &snap0, &snap1, &cancel).unwrap();
    assert_eq!(m1.document, parse_with_math(&snap1, &cancel).unwrap());

    let p0 = parse(&snap0, &cancel).unwrap();
    let p1 = reparse(&p0, &snap0, &snap1, &cancel).unwrap();
    assert_eq!(p1.document, parse(&snap1, &cancel).unwrap());

    // Undo back to original and confirm exact source bytes are untouched.
    doc.replace(eq_pos..eq_pos + 1, "=").unwrap();
    doc.replace(0.."新增首句。".len() as u64, "").unwrap();
    assert_eq!(doc.read(0..doc.len()).unwrap(), initial);

    // 4. Delete closing `$$` (making the block unclosed) -> degrades safely without swallowing
    //    following blocks; re-insert `$$` -> restores exact DisplayMath via incremental reparse!
    let doc_with_heading = format!("{USER_REPRO_MULTILINE}\n正常后续标题\n===\n");
    let mut live = Document::new(&doc_with_heading);
    let s0 = live.snapshot();
    let p0 = parse_with_dialect(&s0, &dialect, &cancel).unwrap();
    assert_eq!(display_math_bodies(&p0).len(), 1);
    assert_eq!(
        headings(&p0),
        vec![(HeadingLevel::H1, "正常后续标题".to_string())]
    );

    let close_pos = doc_with_heading.rfind("$$").unwrap() as u64;
    live.replace(close_pos..close_pos + 2, "").unwrap();
    let s1 = live.snapshot();
    let inc_open = reparse_with_dialect(&p0, &s0, &s1, &dialect, &cancel).unwrap();
    let full_open = parse_with_dialect(&s1, &dialect, &cancel).unwrap();
    assert_eq!(inc_open.document, full_open);
    assert!(display_math_bodies(&full_open).is_empty());
    assert!(
        headings(&full_open)
            .iter()
            .any(|(l, t)| *l == HeadingLevel::H1 && t == "正常后续标题")
    );

    live.replace(close_pos..close_pos, "$$").unwrap();
    let s2 = live.snapshot();
    let inc_reclosed =
        reparse_with_dialect(&inc_open.document, &s1, &s2, &dialect, &cancel).unwrap();
    let full_reclosed = parse_with_dialect(&s2, &dialect, &cancel).unwrap();
    assert_eq!(inc_reclosed.document, full_reclosed);
    assert_eq!(display_math_bodies(&full_reclosed).len(), 1);
    assert_eq!(
        headings(&full_reclosed),
        vec![(HeadingLevel::H1, "正常后续标题".to_string())]
    );
    assert_eq!(live.read(0..live.len()).unwrap(), doc_with_heading);
}

#[test]
fn advanced_edge_cases_nesting_cjk_indents_frontmatter_and_tables() {
    let cancel = AtomicBool::new(false);
    let dialect = DialectOptions::default();

    // 1. 4-space LaTeX indentation + multibyte CJK inside multiline $$...$$
    let indented_cjk = concat!(
        "$$\n",
        "    \\text{旋转矩阵} = \\begin{pmatrix}\n",
        "    \\cos\\theta & -\\sin\\theta \\\\\n",
        "    \\sin\\theta & \\cos\\theta\n",
        "    \\end{pmatrix}\n",
        "    =\n",
        "    \\text{结果}\n",
        "$$\n",
    );
    let p = parse_with_dialect(&Document::new(indented_cjk).snapshot(), &dialect, &cancel).unwrap();
    assert!(headings(&p).is_empty());
    let bodies = display_math_bodies(&p);
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0], &indented_cjk[2..indented_cjk.len() - 3]);
    assert!(bodies[0].contains("    \\text{旋转矩阵}"));
    assert!(bodies[0].contains("\n    =\n"));

    // 2. Leading `---` thematic break (NOT YAML frontmatter because line 1 is blank)
    //    followed by multiline $$...$$ and Setext `---` heading!
    let rule_then_math = concat!("---\n\n", "$$\nA\n=\nB\n$$\n\n", "小节标题\n---\n",);
    let p_rule =
        parse_with_dialect(&Document::new(rule_then_math).snapshot(), &dialect, &cancel).unwrap();
    assert_eq!(display_math_bodies(&p_rule), vec!["\nA\n=\nB\n"]);
    assert_eq!(
        headings(&p_rule),
        vec![(HeadingLevel::H2, "小节标题".to_string())]
    );
    assert!(p_rule.blocks.iter().any(|b| b.kind == BlockKind::Rule));

    // 3. Real YAML frontmatter containing literal `$$` must NOT be parsed as DisplayMath.
    let yaml_fm = concat!(
        "---\n",
        "title: test\n",
        "note: |\n",
        "  $$\n",
        "  a\n",
        "  =\n",
        "  b\n",
        "  $$\n",
        "---\n\n",
        "$$\nx\n=\ny\n$$\n",
    );
    let p_fm = parse_with_dialect(&Document::new(yaml_fm).snapshot(), &dialect, &cancel).unwrap();
    assert_eq!(display_math_bodies(&p_fm), vec!["\nx\n=\ny\n"]);

    // 4. Nested containers: `> > $$`, `> - $$`, `- > $$`, `1. $$`.
    for (name, src) in [
        ("nested_quote", "> > $$\n> > a\n> > =\n> > b\n> > $$\n"),
        ("list_in_quote", "> - $$\n>   a\n>   =\n>   b\n>   $$\n"),
        ("quote_in_list", "- > $$\n  > a\n  > =\n  > b\n  > $$\n"),
        ("ordered_list", "1. $$\n   a\n   =\n   b\n   $$\n"),
    ] {
        let p_nested =
            parse_with_dialect(&Document::new(src).snapshot(), &dialect, &cancel).unwrap();
        assert!(
            headings(&p_nested).is_empty(),
            "{name}: unexpected heading in {:#?}",
            p_nested.events
        );
        let b = display_math_bodies(&p_nested);
        assert_eq!(b.len(), 1, "{name}: {:#?}", p_nested.events);
        assert_eq!(b[0], "\na\n=\nb\n", "{name}: restored body mismatch");
    }

    // 5. Escaped backslash before `$$` (`\\$$` closes / opens), triple `$$$` ignored,
    //    escaped dollar before `$$` (`\$$$`), and back-to-back multiline `$$` blocks.
    let back_to_back = "$$\na\n=\nb\n$$\n$$\nc\n=\nd\n$$\n";
    let p_b2b =
        parse_with_dialect(&Document::new(back_to_back).snapshot(), &dialect, &cancel).unwrap();
    assert!(headings(&p_b2b).is_empty());
    assert_eq!(
        display_math_bodies(&p_b2b),
        vec!["\na\n=\nb\n", "\nc\n=\nd\n"]
    );

    let even_bs = "前文\\\\$$\na\n=\nb\n$$\n";
    let p_even = parse_with_dialect(&Document::new(even_bs).snapshot(), &dialect, &cancel).unwrap();
    assert!(headings(&p_even).is_empty());
    assert_eq!(display_math_bodies(&p_even), vec!["\na\n=\nb\n"]);

    // 6. GFM table cell single-line `| $$a \| b$$ |` keeps pulldown's `\|` -> `|` unescaping.
    let table_math = "| Expr |\n| --- |\n| $$a \\| b$$ |\n";
    let p_tbl =
        parse_with_dialect(&Document::new(table_math).snapshot(), &dialect, &cancel).unwrap();
    assert_eq!(display_math_bodies(&p_tbl), vec!["a | b"]);

    // 7. Equation label collection (`collect_document_labels`) works across multiline `=`!
    let labeled = concat!(
        "$$\n",
        "\\begin{aligned}\n",
        "\\begin{pmatrix}x\\end{pmatrix}\n",
        "=\n",
        "\\begin{pmatrix}y\\end{pmatrix}\n",
        "\\end{aligned}\n",
        "\\label{rot}\n",
        "$$\n\n",
        "参见式 $\\eqref{rot}$。\n",
    );
    let opts = options_from_dialect(&dialect);
    let labels = papyrus_markdown::equations::collect_document_labels(labeled, opts, &dialect);
    assert_eq!(labels.get("rot").map(String::as_str), Some("1"));
}

#[test]
fn adversarial_commonmark_constructs_never_leak_mask_bytes() {
    let cancel = AtomicBool::new(false);
    let dialect = DialectOptions::default();

    // 1. Indented code block inside blockquote after an unquoted paragraph.
    let bug1 = "paragraph\n>     $$\n>     hello\n>     $$\n";
    let p1 = parse_with_dialect(&Document::new(bug1).snapshot(), &dialect, &cancel).unwrap();
    assert!(display_math_bodies(&p1).is_empty());
    assert!(
        p1.events
            .iter()
            .any(|e| matches!(&e.event, Event::Text(t) if t.contains("hello"))),
        "indented code block inside quote must preserve verbatim content: {:#?}",
        p1.events
    );
    assert!(
        !p1.events
            .iter()
            .any(|e| matches!(&e.event, Event::Text(t) if t.contains("xxxxx"))),
        "mask bytes must never leak into code block: {:#?}",
        p1.events
    );

    // 2. Tab after `>` inside quoted multiline math.
    let bug2 = "> $$\n>\ta = 1\n> =\n> b\n> $$\n";
    let p2 = parse_with_dialect(&Document::new(bug2).snapshot(), &dialect, &cancel).unwrap();
    assert_eq!(display_math_bodies(&p2), vec!["\na = 1\n=\nb\n"]);

    // 3. Tab indent on continuation line inside list item multiline math.
    let bug3 = "- $$\n\ta = 1\n  =\n  b\n  $$\n";
    let p3 = parse_with_dialect(&Document::new(bug3).snapshot(), &dialect, &cancel).unwrap();
    assert_eq!(display_math_bodies(&p3), vec!["\na = 1\n=\nb\n"]);

    // 4. Tab + 3 spaces after list marker (`-\t   $$`) is an indented code block in CommonMark.
    let bug4 = "-\t   $$\n\t   hello\n\t   $$\n";
    let p4 = parse_with_dialect(&Document::new(bug4).snapshot(), &dialect, &cancel).unwrap();
    assert!(display_math_bodies(&p4).is_empty());
    assert!(
        !p4.events
            .iter()
            .any(|e| matches!(&e.event, Event::Text(t) if t.contains("xxxxx"))),
        "list indented code block must not leak mask bytes: {:#?}",
        p4.events
    );

    // 5a. Fenced code block inside `- >` closes properly so following `$$` is protected.
    let bug5a = "- > ```\n  > code\n  > ```\n\n$$\na = 1\n=\nb\n$$\n";
    let p5a = parse_with_dialect(&Document::new(bug5a).snapshot(), &dialect, &cancel).unwrap();
    assert!(headings(&p5a).is_empty());
    assert_eq!(display_math_bodies(&p5a), vec!["\na = 1\n=\nb\n"]);

    // 5b. Unclosed fenced code block inside list item exits on dedent so following `$$` is protected.
    let bug5b = "- ```\n  code\n\n$$\na = 1\n=\nb\n$$\n";
    let p5b = parse_with_dialect(&Document::new(bug5b).snapshot(), &dialect, &cancel).unwrap();
    assert!(headings(&p5b).is_empty());
    assert_eq!(display_math_bodies(&p5b), vec!["\na = 1\n=\nb\n"]);

    // 6. GFM table body rows without `|` must not be masked.
    let bug6 = "| A | B |\n|---|---|\n$$\nhello\n$$\n";
    let p6 = parse_with_dialect(&Document::new(bug6).snapshot(), &dialect, &cancel).unwrap();
    assert!(
        p6.events
            .iter()
            .any(|e| matches!(&e.event, Event::Text(t) if t.contains("hello"))),
        "GFM table cell must keep verbatim `hello`: {:#?}",
        p6.events
    );
    assert!(
        !p6.events
            .iter()
            .any(|e| matches!(&e.event, Event::Text(t) if t.contains("xxxxx")))
    );

    // 7a. Multiline link reference definition title containing `$$ ... $$`.
    let bug7a = "[foo]: /url \"a $$\nhello\n$$\"\n\n[foo]\n";
    let p7a = parse_with_dialect(&Document::new(bug7a).snapshot(), &dialect, &cancel).unwrap();
    assert_eq!(p7a.references[0].title.as_deref(), Some("a $$\nhello\n$$"));

    // 7b. Multiline inline link title containing `$$ ... $$`.
    let bug7b = "[link](/url \"$$\nhello\n$$\")\n";
    let p7b = parse_with_dialect(&Document::new(bug7b).snapshot(), &dialect, &cancel).unwrap();
    assert!(p7b.events.iter().any(|e| matches!(
        &e.event,
        Event::Start(Tag::Link { title, .. }) if title.as_ref() == "$$\nhello\n$$"
    )));

    // 7c. HTML block Type 7 (`<span>\n$$\nhello\n$$\n</span>`).
    let bug7c = "<span>\n$$\nhello\n$$\n</span>\n";
    let p7c = parse_with_dialect(&Document::new(bug7c).snapshot(), &dialect, &cancel).unwrap();
    assert!(
        p7c.events
            .iter()
            .any(|e| matches!(&e.event, Event::Html(h) if h.contains("hello")))
    );
    assert!(
        !p7c.events
            .iter()
            .any(|e| matches!(&e.event, Event::Html(h) if h.contains("xxxxx")))
    );

    // 7d. Multiline inline HTML comment containing `$$ ... $$`.
    let bug7d = "text <!-- $$\nhello\n$$ -->\n";
    let p7d = parse_with_dialect(&Document::new(bug7d).snapshot(), &dialect, &cancel).unwrap();
    assert!(
        p7d.events
            .iter()
            .any(|e| matches!(&e.event, Event::InlineHtml(h) if h.contains("hello")))
    );
    assert!(
        !p7d.events
            .iter()
            .any(|e| matches!(&e.event, Event::InlineHtml(h) if h.contains("xxxxx")))
    );

    // 7e. Single-`$` multiline inline math containing `$$`.
    let bug7e = "$a + $$\nhello\n$$ + b$\n";
    let p7e = parse_with_dialect(&Document::new(bug7e).snapshot(), &dialect, &cancel).unwrap();
    assert!(
        !p7e.events.iter().any(|e| match &e.event {
            Event::InlineMath(s) | Event::DisplayMath(s) | Event::Text(s) => s.contains("xxxxx"),
            _ => false,
        }),
        "inline math must never leak mask bytes: {:#?}",
        p7e.events
    );

    // 8. Unclosed backtick before fenced code block must not skip fence opener.
    let bug8 = "`unclosed\n```\n`\n$$\nhello\n$$\n```\n";
    let p8 = parse_with_dialect(&Document::new(bug8).snapshot(), &dialect, &cancel).unwrap();
    assert!(display_math_bodies(&p8).is_empty());
    assert!(
        p8.events
            .iter()
            .any(|e| matches!(&e.event, Event::Text(t) if t.contains("hello")))
    );
    assert!(
        !p8.events
            .iter()
            .any(|e| matches!(&e.event, Event::Text(t) if t.contains("xxxxx")))
    );

    // 9. Bare `\r` line endings: valid multiline math works, `\r\r` blank line aborts unclosed `$$`.
    let bug9a = "$$\ra = 1\r=\rb\r$$\r";
    let p9a = parse_with_dialect(&Document::new(bug9a).snapshot(), &dialect, &cancel).unwrap();
    assert!(headings(&p9a).is_empty());
    assert_eq!(display_math_bodies(&p9a), vec!["\ra = 1\r=\rb\r"]);

    let bug9b = "$$\ra = 1\r\rfoo\n$$\n";
    let p9b = parse_with_dialect(&Document::new(bug9b).snapshot(), &dialect, &cancel).unwrap();
    assert!(
        display_math_bodies(&p9b).is_empty(),
        "bare CR blank line `\\r\\r` must abort unclosed `$$`: {:#?}",
        p9b.events
    );
}
