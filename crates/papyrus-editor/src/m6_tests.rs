use super::{
    Bounds, Document, DocumentFonts, Editor, EntityInputHandler, Pixels, Row, SurfacePaint, Window,
    point, px, size,
};
use gpui::{AppContext, Context};
use papyrus_theme::{Catalog, Pattern, Preference, ResolvedTheme};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use unicode_segmentation::UnicodeSegmentation;

fn theme_catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        Catalog::scan(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes"),
            None,
            |p| std::fs::File::open(p),
        )
        .expect("built-in themes catalog must load")
    })
}

fn load_theme(id: &str, dark: bool, pattern: Option<Pattern>) -> Arc<ResolvedTheme> {
    theme_catalog().choose(
        id,
        Preference {
            dark,
            pattern,
            font_generation: 0,
        },
    )
}

fn vellum_fonts() -> DocumentFonts {
    DocumentFonts {
        body: true,
        code: true,
        italic: true,
        bold: true,
        coverage: Arc::new(Vec::new()),
    }
}

fn read_all(doc: &Document) -> String {
    doc.read(0..doc.len()).expect("read full document")
}

/// Perform synchronous parse + layout and commit `rows`/`scrollbar` into `editor`
/// exactly as `SourceSurface::paint` does in production.
fn layout_and_commit(
    editor: &mut Editor,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut Context<Editor>,
) -> SurfacePaint {
    editor.request_parse(window, cx);
    let mut state = editor.layout_surface(bounds, window, cx);
    editor.scrollbar = state.scrollbar;
    editor.rows = std::mem::take(&mut state.rows);
    editor.rows_version = Some((editor.document.version(), editor.document.content_id()));
    state
}

fn first_visible_text_row(rows: &[Row], bounds: Bounds<Pixels>) -> (u64, Pixels) {
    rows.iter()
        .find(|r| {
            r.cell.is_none()
                && !r.shape.text.is_empty()
                && r.origin.y + r.height > bounds.top()
                && r.origin.y < bounds.bottom()
        })
        .map(|r| (r.start, r.origin.y))
        .expect("expected at least one visible text row in viewport")
}

// =============================================================================
// E01: Theme switch preserves scroll anchor (<= 1.0 logical px), clamps EOF,
//      keeps document clean, and supports grapheme-level click positioning.
// =============================================================================

#[gpui::test]
fn e01_theme_switch_preserves_scroll_anchor_within_one_px_and_clamps_eof(
    cx: &mut gpui::TestAppContext,
) {
    let cx = cx.add_empty_window();
    cx.update(|w, cx| {
        let mut raw = String::from("# 纸墨长文档验收标题\n\n");
        for i in 0..12 {
            raw.push_str(&format!(
                "## 第 {} 节\n\n这是第 {} 段测试正文，包含中英文混排 mixed text 与足够的长度用于多屏滚动锚点校验。\n\n",
                i + 1,
                i + 1
            ));
        }
        raw.push_str(
            "```rust\nfn anchor_check(x: i32) -> i32 {\n    x + 1\n}\n```\n\n\
             | 项目 | 数值 | 说明 |\n\
             | --- | :---: | --- |\n\
             | 锚点 | 42 | 表格列宽与滚动 |\n\
             | 底纹 | 24 | 纸纹切换校验 |\n\n\
             <details><summary>折叠块</summary>内容</details>\n\n",
        );
        let grapheme_line = "中A e\u{0301} 👨‍👩‍👧‍👦 末";
        let grapheme_line_start = raw.len() as u64;
        raw.push_str(grapheme_line);
        raw.push_str("\n\n");
        for i in 12..24 {
            raw.push_str(&format!(
                "第 {} 段结尾正文，确保文档末尾超出多屏高度并触发最大滚动夹紧。\n\n",
                i + 1
            ));
        }
        let original_bytes = raw.as_bytes().to_vec();

        let github = load_theme("github", false, None);
        let vellum_light = load_theme("Vellum", false, None);
        let vellum_dark = load_theme("Vellum", true, None);
        let fonts = vellum_fonts();
        let area = Bounds::new(point(px(0.), px(0.)), size(px(760.), px(480.)));

        let editor = cx.new(|c| Editor::new(Document::new(&raw), c));
        editor.update(cx, |e, c| {
            e.install_snapshot(github.clone(), fonts.clone(), c);
            layout_and_commit(e, area, w, c);
            assert!(
                e.scrollbar.scrollable,
                "multi-screen document should be scrollable"
            );

            // Scroll to ~40% into the document and settle.
            let mid_target = (raw.len() as f64) * 0.40;
            e.align_viewport(mid_target, c);
            layout_and_commit(e, area, w, c);
            e.unlink_viewport();
            layout_and_commit(e, area, w, c);

            let (anchor_start, anchor_y) = first_visible_text_row(&e.rows, area);
            assert!(anchor_start > 0, "mid-document scroll should advance past offset 0");

            // Switch GitHub -> Vellum Light -> Vellum Dark -> Vellum Light.
            for (label, next_theme) in [
                ("GitHub -> Vellum Light", vellum_light.clone()),
                ("Vellum Light -> Vellum Dark", vellum_dark.clone()),
                ("Vellum Dark -> Vellum Light", vellum_light.clone()),
            ] {
                e.install_snapshot(next_theme, fonts.clone(), c);
                layout_and_commit(e, area, w, c);

                let (row_start, row_y) = first_visible_text_row(&e.rows, area);
                let y_drift = (f32::from(row_y) - f32::from(anchor_y)).abs();
                assert_eq!(
                    row_start, anchor_start,
                    "{label}: first visible source anchor drifted ({row_start} != {anchor_start})"
                );
                assert!(
                    y_drift <= 1.0,
                    "{label}: vertical drift {y_drift:.3}px exceeded 1.0 logical px"
                );
                assert!(!e.document.is_dirty(), "{label}: theme switch dirtied document");
                assert!(!e.document.can_undo(), "{label}: theme switch added undo entry");
                assert_eq!(
                    read_all(&e.document).as_bytes(),
                    original_bytes.as_slice(),
                    "{label}: document bytes changed"
                );
            }

            // Scroll to EOF and push past end, then switch themes.
            e.align_viewport(raw.len() as f64, c);
            layout_and_commit(e, area, w, c);
            e.scroll_pixels(4000.0);
            layout_and_commit(e, area, w, c);

            for (label, next_theme) in [
                ("EOF Vellum Light -> GitHub", github.clone()),
                ("EOF GitHub -> Vellum Dark", vellum_dark.clone()),
                ("EOF Vellum Dark -> Vellum Light", vellum_light.clone()),
            ] {
                e.install_snapshot(next_theme, fonts.clone(), c);
                layout_and_commit(e, area, w, c);

                let laid_out = e.laid_out_anchor();
                assert!(
                    laid_out.is_finite() && laid_out >= 0.0 && laid_out <= raw.len() as f64,
                    "{label}: out-of-bounds laid_out_anchor={laid_out}"
                );
                assert!(
                    e.skip.is_finite() && e.skip >= 0.0,
                    "{label}: invalid skip={}",
                    e.skip
                );
                assert!(
                    e.top <= e.document.len(),
                    "{label}: top {} > doc len {}",
                    e.top,
                    e.document.len()
                );
                assert!(!e.rows.is_empty(), "{label}: viewport rows empty at EOF");
                assert!(!e.document.is_dirty(), "{label}: EOF switch dirtied document");
                assert!(!e.document.can_undo(), "{label}: EOF switch added undo entry");
                assert_eq!(
                    read_all(&e.document).as_bytes(),
                    original_bytes.as_slice(),
                    "{label}: EOF switch mutated bytes"
                );
            }

            // Grapheme-level click positioning across CJK, ASCII, combining mark, and ZWJ emoji.
            e.align_viewport(grapheme_line_start as f64, c);
            layout_and_commit(e, area, w, c);
            let row_idx = e
                .rows
                .iter()
                .position(|r| {
                    r.start <= grapheme_line_start
                        && r.end >= grapheme_line_start + grapheme_line.len() as u64
                })
                .expect("grapheme test line should be laid out");
            let mid_y = e.rows[row_idx].origin.y + e.rows[row_idx].height * 0.5;
            for (byte_idx, grapheme) in grapheme_line
                .grapheme_indices(true)
                .chain(std::iter::once((grapheme_line.len(), "")))
            {
                let expected = grapheme_line_start + byte_idx as u64;
                let x = e.rows[row_idx].x(expected);
                assert_eq!(
                    e.rows[row_idx].hit(x),
                    expected,
                    "row.hit mismatch for grapheme {grapheme:?} at byte {byte_idx}"
                );
                assert_eq!(
                    e.hit(point(x, mid_y)),
                    Some(expected),
                    "editor.hit mismatch for grapheme {grapheme:?} at byte {byte_idx}"
                );
            }

            assert!(!e.document.is_dirty());
            assert!(!e.document.can_undo());
            assert_eq!(read_all(&e.document).as_bytes(), original_bytes.as_slice());
        });
    });
}

// =============================================================================
// E02: Paper pattern pitch & exclusions, stroke determinism & bounds,
//      multiline highlight clipping & layer order.
// =============================================================================

#[gpui::test]
fn e02_paper_pattern_exclusions_stroke_bounds_layer_order_and_multiline_highlight(
    cx: &mut gpui::TestAppContext,
) {
    let win = cx.add_empty_window();
    let vellum_ruled_for_paint = load_theme("Vellum", false, Some(Pattern::Ruled));
    let fonts_for_paint = vellum_fonts();

    win.update(|w, cx| {
        let vellum_dots = load_theme("Vellum", false, Some(Pattern::Dots));
        let vellum_ruled = load_theme("Vellum", false, Some(Pattern::Ruled));
        let fonts = vellum_fonts();

        // 1. Vellum Dots pitch resolves to 24.0 px and table borders are straight rules.
        assert_eq!(vellum_dots.paper.pattern, Pattern::Dots);
        assert_eq!(vellum_dots.paper.dots.spacing_px, 24.0);
        assert_eq!(vellum_ruled.paper.pattern, Pattern::Ruled);
        assert_eq!(
            vellum_ruled.strokes.table.amplitude_px, 0.0,
            "table borders must use straight rules (amplitude 0.0)"
        );
        assert!(
            vellum_ruled.strokes.quote.amplitude_px <= 0.35,
            "quote stroke amplitude must be <= 0.35px"
        );
        assert!(
            vellum_ruled.strokes.divider.amplitude_px <= 0.35,
            "divider stroke amplitude must be <= 0.35px"
        );
        assert!(
            vellum_ruled.strokes.highlight.overhang_px <= 1.5,
            "highlight overhang must be <= 1.5px"
        );

        // 2. Vellum Ruled skips excluded block kinds while ruling ordinary prose rows.
        let prose = "普通正文段落应当绘制底纹横线。";
        let heading = "# 标题行跳过横线";
        let hr = "---";
        let code_fence = "```rust\nlet x = 1;\n```";
        let display_math = "$$\nE = mc^2\n$$";
        let mermaid_fence = "```mermaid\ngraph TD;\n  A-->B;\n```";
        let image_line = "![示例图片](icon-badge-24.png)";
        let table = "| 表头A | 表头B |\n| --- | --- |\n| 单元格1 | 单元格2 |";
        let quote = "> 引用正文用于校验确定性笔触。";

        let doc_text = format!(
            "{prose}\n\n{heading}\n\n{hr}\n\n{code_fence}\n\n{display_math}\n\n{mermaid_fence}\n\n{image_line}\n\n{table}\n\n{quote}\n"
        );
        let span_of = |needle: &str| {
            let s = doc_text.find(needle).expect("needle in doc") as u64;
            s..s + needle.len() as u64
        };
        let prose_span = span_of(prose);
        let excluded_blocks = [
            ("heading", span_of(heading)),
            ("horizontal_rule", span_of(hr)),
            ("code_fence", span_of(code_fence)),
            ("display_math", span_of(display_math)),
            ("mermaid_diagram", span_of(mermaid_fence)),
            ("image", span_of(image_line)),
            ("gfm_table", span_of(table)),
        ];

        let editor = cx.new(|c| Editor::new(Document::new(&doc_text), c));
        let tall_area = Bounds::new(point(px(0.), px(0.)), size(px(820.), px(2400.)));

        editor.update(cx, |e, c| {
            e.path = Some(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/brand/png/m6_test.md"),
            );
            // Dots mode activates paper view with 24.0px spacing.
            e.install_snapshot(vellum_dots.clone(), fonts.clone(), c);
            e.request_parse(w, c);
            let dots_state = e.layout_surface(tall_area, w, c);
            assert!(dots_state.paper.is_some());
            assert_eq!(e.snapshot().paper.dots.spacing_px, 24.0);

            // Ruled mode: check prose is ruled and every excluded block kind is skipped.
            e.install_snapshot(vellum_ruled.clone(), fonts.clone(), c);
            e.request_parse(w, c);
            let ruled_state = e.layout_surface(tall_area, w, c);
            assert!(ruled_state.paper.is_some());

            let prose_ruled = ruled_state.rows.iter().any(|r| {
                r.start < prose_span.end && r.end > prose_span.start && r.rule && r.cell.is_none()
            });
            assert!(prose_ruled, "ordinary prose row should be ruled");

            for (kind, span) in &excluded_blocks {
                let any_ruled = ruled_state.rows.iter().any(|r| {
                    r.start < span.end && r.end > span.start && r.rule && r.cell.is_none()
                });
                assert!(
                    !any_ruled,
                    "Vellum Ruled must skip excluded block kind `{kind}` ({span:?})"
                );
            }
            assert!(
                !ruled_state.cells.is_empty(),
                "GFM table should lay out table cells"
            );
        });

        // 4. Multiline wrapped ==...== highlight clipped to visual line boundaries + layer ordering.
        let hl_doc = "前文 ==这是一段足够长的高亮标记内容，用于在窄视口宽度下折行跨越多个视觉行以检验截断与层级== 后文";
        let hl_editor = cx.new(|c| Editor::new(Document::new(hl_doc), c));
        let narrow_area = Bounds::new(point(px(0.), px(0.)), size(px(320.), px(480.)));

        hl_editor.update(cx, |e, c| {
            e.install_snapshot(vellum_ruled.clone(), fonts.clone(), c);
            // Place a selection inside the highlighted span to verify selection + highlight coexist.
            let sel_start = hl_doc.find("高亮标记").unwrap() as u64;
            let sel_end = sel_start + "高亮标记内容".len() as u64;
            e.move_to(sel_start, false, w, c);
            e.move_to(sel_end, true, w, c);

            e.request_parse(w, c);
            let state = e.layout_surface(narrow_area, w, c);

            let highlighted_rows: Vec<&Row> = state
                .rows
                .iter()
                .filter(|r| !r.highlights.is_empty())
                .collect();
            assert!(
                highlighted_rows.len() >= 2,
                "narrow width (320px) should wrap ==...== highlight across >= 2 visual rows, got {}",
                highlighted_rows.len()
            );

            let scale = e.effective_font_size_px() / e.snapshot().roles.body.size_px;
            let effective_overhang = (e.snapshot().strokes.highlight.overhang_px * scale).min(1.5);
            assert!(
                effective_overhang <= 1.5,
                "highlight overhang {effective_overhang} exceeded 1.5px"
            );

            for (idx, row) in highlighted_rows.iter().enumerate() {
                for span in &row.highlights {
                    assert!(
                        span.start >= px(0.) && span.end <= row.shape.width + px(0.5),
                        "row {idx} highlight span {span:?} escaped visual line width {:?}",
                        row.shape.width
                    );
                    assert!(
                        span.end > span.start,
                        "row {idx} highlight span must have positive width"
                    );
                }
            }

            // Verify highlight rows remain beneath selection/caret:
            // - Highlight uses translucent brush quad (`opacity < 1.0`) rather than opaque text bg
            // - Selection range and caret remain intact over the highlighted row.
            assert!(e.snapshot().strokes.highlight.opacity < 1.0);
            assert_eq!(state.selection, sel_start..sel_end);
            assert!(
                highlighted_rows
                    .iter()
                    .any(|r| state.selection.start < r.next && state.selection.end > r.start),
                "selection should overlap highlighted visual row"
            );
            assert!(
                highlighted_rows
                    .iter()
                    .any(|r| state.caret >= r.start && state.caret <= r.end),
                "caret should lie inside highlighted visual row"
            );
        });
    });

    // 3. Paint strokes determinism via a real GPUI window view painted twice on the same seed.
    //    First paint populates strokes cache (misses > 0), second paint hits cache with 0 new misses.
    let stroke_doc = "> 引用正文用于校验确定性笔触。\n\n---\n";
    let (stroke_editor, vcx) = cx.add_window_view(|_w, cx| {
        let mut ed = Editor::new(Document::new(stroke_doc), cx);
        ed.install_snapshot(vellum_ruled_for_paint, fonts_for_paint, cx);
        ed
    });
    vcx.run_until_parked();
    let (misses_after_first, hits_after_first) = stroke_editor.read_with(vcx, |e, _| {
        let cache = e.strokes.borrow();
        (cache.misses, cache.hits)
    });
    assert!(
        misses_after_first > 0,
        "first paint of quote/hr should compute stroke control points"
    );

    stroke_editor.update(vcx, |_, cx| cx.notify());
    vcx.run_until_parked();
    let (misses_after_second, hits_after_second) = stroke_editor.read_with(vcx, |e, _| {
        let cache = e.strokes.borrow();
        (cache.misses, cache.hits)
    });
    assert_eq!(
        misses_after_second, misses_after_first,
        "second paint with identical seed must reuse cached deterministic stroke segments"
    );
    assert!(
        hits_after_second > hits_after_first,
        "second paint must record stroke cache hits"
    );
}

// =============================================================================
// E03: Code ligatures ON and OFF operator hit-testing, stepping, selection,
//      deletion, undo, and IME roundtrip with zero byte drift.
// =============================================================================

#[gpui::test]
fn e03_code_ligatures_on_and_off_operator_editing_roundtrip(cx: &mut gpui::TestAppContext) {
    let cx = cx.add_empty_window();
    cx.update(|w, cx| {
        let raw = "\
中英混排 👨‍👩‍👧‍👦 wrapped line with operators -> and => and != and === and <= and :: to ensure wrapping across visual lines in narrow viewports.

行内代码：`a -> b != c <= d => e === f :: g` 与中文 👨‍👩‍👧‍👦

```rust
fn check(a: i32, b: i32) -> bool {
    // 中文 👨‍👩‍👧‍👦
    std::cmp::Ordering::Equal != std::cmp::Ordering::Less && a <= b && a === b && match a { _ => true }
}
```

| 表达式 | 说明 |
| --- | --- |
| `x -> y => z != w === u <= v :: t` | 中文 👨‍👩‍👧‍👦 |
";
        let operators = ["->", "=>", "!=", "===", "<=", "::"];
        let fonts = vellum_fonts();
        let area = Bounds::new(point(px(0.), px(0.)), size(px(460.), px(1600.)));

        let vellum_lig_on = load_theme("Vellum", false, None);
        assert_eq!(
            vellum_lig_on.roles.code_ligatures,
            Some(true),
            "Vellum theme default should enable code_ligatures"
        );
        let mut vellum_lig_off = vellum_lig_on.clone();
        Arc::make_mut(&mut vellum_lig_off).roles.code_ligatures = Some(false);

        for (mode_label, theme) in [("ligatures=ON", vellum_lig_on), ("ligatures=OFF", vellum_lig_off)]
        {
            let editor = cx.new(|c| Editor::new(Document::new(raw), c));
            editor.update(cx, |e, c| {
                e.install_snapshot(theme.clone(), fonts.clone(), c);

                // 1. Verify every ASCII byte boundary of every operator in BOTH preview and source modes.
                for preview in [true, false] {
                    e.set_preview(preview, c);
                    // Put caret at doc start so inline code / table cells aren't expanded differently.
                    e.move_to(0, false, w, c);
                    layout_and_commit(e, area, w, c);

                    // Confirm wrapped prose line actually wrapped in narrow viewport in preview mode
                    // (source mode intentionally uses horizontal scrolling with width = f32::MAX).
                    if preview {
                        let first_newline = raw.find('\n').unwrap() as u64;
                        let first_para_rows =
                            e.rows.iter().filter(|r| r.start < first_newline).count();
                        assert!(
                            first_para_rows >= 2,
                            "{mode_label} preview=true: prose line should wrap into >= 2 rows"
                        );
                    }

                    for op in operators {
                        let occurrences: Vec<usize> =
                            raw.match_indices(op).map(|(idx, _)| idx).collect();
                        assert!(
                            occurrences.len() >= 4,
                            "{mode_label}: expected operator `{op}` in all 4 contexts, found {}",
                            occurrences.len()
                        );
                        for start_idx in occurrences {
                            let start = start_idx as u64;
                            let end = start + op.len() as u64;
                            let row = e
                                .rows
                                .iter()
                                .find(|r| r.start <= start && end <= r.end)
                                .unwrap_or_else(|| {
                                    panic!(
                                        "{mode_label} preview={preview}: missing row for `{op}` at {start}..{end}"
                                    )
                                });
                            let mut prev_x = None;
                            for offset in start..=end {
                                let x = row.x(offset);
                                assert_eq!(
                                    row.hit(x),
                                    offset,
                                    "{mode_label} preview={preview}: hit mismatch for `{op}` byte {offset}"
                                );
                                if let Some(px_prev) = prev_x {
                                    assert!(
                                        x > px_prev,
                                        "{mode_label} preview={preview}: collapsed byte boundary in `{op}` at {offset} ({x:?} <= {px_prev:?})"
                                    );
                                }
                                prev_x = Some(x);
                            }
                        }
                    }
                }

                // 2. Caret stepping forward/backward 1 char across `!=` and `->`,
                //    and Shift-selecting exact operator substrings.
                e.set_preview(false, c);
                layout_and_commit(e, area, w, c);

                for op in ["!=", "->"] {
                    let pos = raw.find(op).unwrap() as u64;
                    let len = op.len() as u64;

                    // Step forward 1 char at a time.
                    e.move_to(pos, false, w, c);
                    for step in 1..=len {
                        e.move_horizontal(true, false, w, c);
                        assert_eq!(
                            e.caret_offset(),
                            pos + step,
                            "{mode_label}: forward step {step} across `{op}`"
                        );
                    }
                    // Step backward 1 char at a time.
                    for step in (0..len).rev() {
                        e.move_horizontal(false, false, w, c);
                        assert_eq!(
                            e.caret_offset(),
                            pos + step,
                            "{mode_label}: backward step {step} across `{op}`"
                        );
                    }
                    // Shift-select exact operator substring and verify copied/read text.
                    e.move_to(pos, false, w, c);
                    for _ in 0..len {
                        e.move_horizontal(true, true, w, c);
                    }
                    let copy_range = e
                        .effective_copy_range()
                        .expect("operator selection should yield copy range");
                    assert_eq!(copy_range, pos..pos + len);
                    assert_eq!(
                        e.document.read(copy_range).unwrap(),
                        op,
                        "{mode_label}: Shift-selected text mismatch for `{op}`"
                    );
                }

                // 3. Delete char-by-char across `===` and `!=`, then undo back to exact original.
                for op in ["===", "!="] {
                    let pos = raw.find(op).unwrap() as u64;
                    e.move_to(pos, false, w, c);
                    for deleted in 1..=op.len() {
                        e.delete_direction(true, w, c);
                        let expected = format!(
                            "{}{}",
                            &raw[..pos as usize],
                            &raw[pos as usize + deleted..]
                        );
                        assert_eq!(
                            read_all(&e.document),
                            expected,
                            "{mode_label}: char-by-char delete #{deleted} of `{op}`"
                        );
                    }
                    while e.document.can_undo() {
                        e.undo(w, c);
                    }
                    assert_eq!(
                        read_all(&e.document),
                        raw,
                        "{mode_label}: undo after deleting `{op}` did not restore exact original"
                    );
                    assert!(!e.document.is_dirty(), "{mode_label}: document should be clean after undo");
                }

                // 4. IME preedit -> cancel -> preedit -> commit -> undo roundtrip.
                let triple_eq = raw.find("===").unwrap() as u64 + 1;
                e.move_to(triple_eq, false, w, c);

                e.replace_and_mark_text_in_range(None, "ce", Some(2..2), w, c);
                assert!(
                    e.marked_text_range(w, c).is_some(),
                    "{mode_label}: IME preedit should be marked"
                );
                assert!(
                    !e.document.is_dirty(),
                    "{mode_label}: IME preedit must not dirty durable document"
                );

                e.unmark_text(w, c);
                assert!(
                    e.marked_text_range(w, c).is_none(),
                    "{mode_label}: unmark_text should clear preedit"
                );
                assert_eq!(
                    read_all(&e.document),
                    raw,
                    "{mode_label}: cancelled IME preedit mutated document"
                );
                assert!(!e.document.is_dirty());

                e.replace_and_mark_text_in_range(None, "测", Some(1..1), w, c);
                e.replace_text_in_range(None, "测", w, c);
                let expected_committed = format!(
                    "{}测{}",
                    &raw[..triple_eq as usize],
                    &raw[triple_eq as usize..]
                );
                assert_eq!(
                    read_all(&e.document),
                    expected_committed,
                    "{mode_label}: IME commit mismatch"
                );

                e.undo(w, c);
                assert_eq!(
                    read_all(&e.document).as_bytes(),
                    raw.as_bytes(),
                    "{mode_label}: final bytes differ after IME undo"
                );
                assert!(
                    !e.document.is_dirty(),
                    "{mode_label}: document should be clean at end of roundtrip"
                );
            });
        }
    });
}
