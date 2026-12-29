use std::io;
use std::ops::Range;

use pulldown_cmark::Alignment;

use super::layout::{Flow, LayoutCtx, Paginator, tokenize_with_inline_math};
use super::parse::{GridSlot, TableCell};
use super::text::{FontSpec, Line, Measurer, Piece, wrap_pieces};
use super::{BASELINE_FACTOR, CELL_PAD, CONTENT_TOP, TABLE_LH, TABLE_SIZE, WIDTH_SAFETY};

pub(super) fn layout_table(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: Flow,
    aligns: &[Alignment],
    header_rows: usize,
    grid: &[Vec<GridSlot>],
) -> io::Result<()> {
    let total_rows = grid.len();
    let cols = aligns
        .len()
        .max(grid.iter().map(Vec::len).max().unwrap_or(0));
    if total_rows == 0 || cols == 0 {
        return Ok(());
    }
    let header_rows = header_rows.min(total_rows);
    let base = FontSpec {
        size: TABLE_SIZE,
        bold: false,
        italic: false,
        mono: false,
    };
    let header_base = FontSpec { bold: true, ..base };

    // Tokenize every origin cell once using its header/body font weight.
    let mut cell_pieces: Vec<Vec<Option<Vec<Piece>>>> = Vec::with_capacity(total_rows);
    for row in grid {
        let mut out_row = Vec::with_capacity(cols);
        for col in 0..cols {
            match row.get(col) {
                Some(GridSlot::Origin(cell)) => {
                    let font = if cell.is_header { header_base } else { base };
                    let pieces = tokenize_with_inline_math(
                        &cell.inlines,
                        ctx,
                        font,
                        flow.width,
                        TABLE_LH * 1.4,
                    )?;
                    out_row.push(Some(pieces));
                }
                _ => out_row.push(None),
            }
        }
        cell_pieces.push(out_row);
    }

    // Two-pass column sizing: single-column origins establish baseline column widths,
    // then `colspan > 1` origins distribute any remaining deficit across their spanned columns.
    let mut widths = vec![24.0f32; cols];
    for (r, row) in grid.iter().enumerate() {
        for (c, slot) in row.iter().enumerate() {
            if let GridSlot::Origin(cell) = slot
                && cell.colspan == 1
                && let Some(pieces) = cell_pieces[r][c].as_deref()
            {
                let font = if cell.is_header { header_base } else { base };
                let need = measure_cell_natural_width(pieces, font, ctx.measurer)?;
                widths[c] = widths[c].max(need);
            }
        }
    }
    for (r, row) in grid.iter().enumerate() {
        for (c, slot) in row.iter().enumerate() {
            if let GridSlot::Origin(cell) = slot
                && cell.colspan > 1
                && let Some(pieces) = cell_pieces[r][c].as_deref()
            {
                let span_end = (c + cell.colspan).min(cols);
                if span_end <= c {
                    continue;
                }
                let font = if cell.is_header { header_base } else { base };
                let need = measure_cell_natural_width(pieces, font, ctx.measurer)?;
                let current: f32 = widths[c..span_end].iter().sum();
                if need > current {
                    let extra = (need - current) / (span_end - c) as f32;
                    for w in &mut widths[c..span_end] {
                        *w += extra;
                    }
                }
            }
        }
    }
    fit_columns(&mut widths, flow.width);

    let mut col_x = Vec::with_capacity(cols + 1);
    col_x.push(flow.x);
    for &w in &widths {
        col_x.push(col_x.last().copied().unwrap_or(flow.x) + w);
    }

    // Wrap every origin cell to its full merged span width.
    let mut wrapped: Vec<Vec<Option<Vec<Line>>>> = Vec::with_capacity(total_rows);
    for (r, row) in grid.iter().enumerate() {
        let mut out_row = Vec::with_capacity(cols);
        for col in 0..cols {
            match row.get(col) {
                Some(GridSlot::Origin(cell)) => {
                    let span_end = (col + cell.colspan).min(cols);
                    let span_w = (col_x[span_end] - col_x[col]).max(16.0);
                    let inner = (span_w - 2.0 * CELL_PAD).max(8.0);
                    let font = if cell.is_header { header_base } else { base };
                    let pieces = cell_pieces[r][col].as_deref().unwrap_or(&[]);
                    out_row.push(Some(wrap_pieces(pieces, font, inner, ctx.measurer)?));
                }
                _ => out_row.push(None),
            }
        }
        wrapped.push(out_row);
    }

    // Two-pass row line height allocation: single-row cells first, then distribute
    // any extra lines from `rowspan > 1` cells across their spanned rows.
    let mut row_lines = vec![1usize; total_rows];
    for (r, row) in grid.iter().enumerate() {
        for (c, slot) in row.iter().enumerate() {
            if let GridSlot::Origin(cell) = slot
                && cell.rowspan == 1
                && let Some(lines) = wrapped[r][c].as_deref()
            {
                row_lines[r] = row_lines[r].max(lines.len().max(1));
            }
        }
    }
    for (r, row) in grid.iter().enumerate() {
        for (c, slot) in row.iter().enumerate() {
            if let GridSlot::Origin(cell) = slot
                && cell.rowspan > 1
                && let Some(lines) = wrapped[r][c].as_deref()
            {
                let span_end = (r + cell.rowspan).min(total_rows);
                let need = lines.len().max(1);
                let have: usize = row_lines[r..span_end].iter().sum();
                if need > have {
                    let deficit = need - have;
                    let count = span_end - r;
                    let each = deficit / count;
                    let rem = deficit % count;
                    for (idx, slot_lines) in row_lines[r..span_end].iter_mut().enumerate() {
                        *slot_lines += each + usize::from(idx + 1 == count) * rem;
                    }
                }
            }
        }
    }

    let table_ctx = TableRenderCtx {
        grid,
        wrapped: &wrapped,
        row_lines: &row_lines,
        col_x: &col_x,
        aligns,
        base,
        header_base,
    };

    if paginator.y > CONTENT_TOP + 0.01 {
        paginator.y += 4.0;
    }

    let header_range = 0..header_rows;
    let header_line_total: usize = row_lines[header_range.clone()].iter().sum();
    let header_height = header_line_total as f32 * TABLE_LH;
    let repeat_header = header_rows > 0 && header_height + TABLE_LH <= paginator.content_height();

    if header_rows > 0 {
        draw_row_group(
            paginator,
            &table_ctx,
            header_range.clone(),
            false,
            0..0,
            0.0,
        )?;
    }

    let body_groups = partition_rowspan_groups(grid, header_rows..total_rows);
    for group in body_groups {
        draw_row_group(
            paginator,
            &table_ctx,
            group,
            repeat_header,
            header_range.clone(),
            header_height,
        )?;
    }
    paginator.y += 8.0;
    Ok(())
}

struct TableRenderCtx<'a> {
    grid: &'a [Vec<GridSlot>],
    wrapped: &'a [Vec<Option<Vec<Line>>>],
    row_lines: &'a [usize],
    col_x: &'a [f32],
    aligns: &'a [Alignment],
    base: FontSpec,
    header_base: FontSpec,
}

fn measure_cell_natural_width(
    pieces: &[Piece],
    font: FontSpec,
    measurer: &mut Measurer,
) -> io::Result<f32> {
    let mut best = 24.0f32;
    let mut width = 0.0f32;
    for piece in pieces {
        match piece {
            Piece::Text { text, style } => {
                width += measurer.width(text, font.with_style(*style))?;
                best = best.max((width * WIDTH_SAFETY).ceil() + 2.0 * CELL_PAD);
            }
            Piece::Formula(img) => {
                width += img.width;
                best = best.max((width * WIDTH_SAFETY).ceil() + 2.0 * CELL_PAD);
            }
            Piece::Break => width = 0.0,
        }
    }
    Ok(best)
}

/// Partition `rows` into minimal contiguous ranges such that no `rowspan` crosses
/// a group boundary.
fn partition_rowspan_groups(grid: &[Vec<GridSlot>], rows: Range<usize>) -> Vec<Range<usize>> {
    let mut groups = Vec::new();
    let mut r = rows.start;
    while r < rows.end {
        let group_start = r;
        let mut group_end = r + 1;
        let mut scan = r;
        while scan < group_end && scan < rows.end {
            for slot in &grid[scan] {
                if let GridSlot::Origin(cell) = slot {
                    group_end = group_end.max((scan + cell.rowspan).min(rows.end));
                }
            }
            scan += 1;
        }
        groups.push(group_start..group_end);
        r = group_end;
    }
    groups
}

fn draw_row_group(
    paginator: &mut Paginator,
    tctx: &TableRenderCtx<'_>,
    group: Range<usize>,
    repeat_header: bool,
    header_range: Range<usize>,
    header_height: f32,
) -> io::Result<()> {
    let total_lines: usize = tctx.row_lines[group.clone()].iter().sum();
    if total_lines == 0 {
        return Ok(());
    }
    let group_height = total_lines as f32 * TABLE_LH;
    let content_h = paginator.content_height();
    let content_bottom = paginator.content_bottom();
    let available = if repeat_header {
        content_h - header_height
    } else {
        content_h
    };

    if group_height <= available {
        if paginator.y + group_height > content_bottom && paginator.y > CONTENT_TOP + 0.01 {
            paginator.new_page()?;
            if repeat_header {
                paginator.ensure_space(header_height)?;
                let header_lines: usize = tctx.row_lines[header_range.clone()].iter().sum();
                draw_group_slice(paginator, tctx, header_range.clone(), 0, header_lines)?;
                paginator.y += header_height;
            }
        }
        paginator.ensure_space(group_height)?;
        draw_group_slice(paginator, tctx, group, 0, total_lines)?;
        paginator.y += group_height;
    } else {
        let mut offset = 0usize;
        while offset < total_lines {
            if paginator.y + TABLE_LH > content_bottom && paginator.y > CONTENT_TOP + 0.01 {
                paginator.new_page()?;
                if repeat_header {
                    paginator.ensure_space(header_height)?;
                    let header_lines: usize = tctx.row_lines[header_range.clone()].iter().sum();
                    draw_group_slice(paginator, tctx, header_range.clone(), 0, header_lines)?;
                    paginator.y += header_height;
                }
            }
            paginator.ensure_space(TABLE_LH)?;
            let fit = ((content_bottom - paginator.y) / TABLE_LH).floor().max(1.0) as usize;
            let take = fit.min(total_lines - offset);
            draw_group_slice(paginator, tctx, group.clone(), offset, take)?;
            paginator.y += take as f32 * TABLE_LH;
            offset += take;
        }
    }
    Ok(())
}

/// Draw a vertical slice `slice_start..slice_start+slice_count` (measured in table lines)
/// of an atomic row group. Borders are stroked strictly around each origin cell's merged
/// rectangle so merged `colspan`/`rowspan` regions never receive erroneous internal dividers.
fn draw_group_slice(
    paginator: &mut Paginator,
    tctx: &TableRenderCtx<'_>,
    group: Range<usize>,
    slice_start: usize,
    slice_count: usize,
) -> io::Result<()> {
    let top = paginator.y;
    let slice_end = slice_start + slice_count;
    let cols = tctx.col_x.len().saturating_sub(1);

    let mut cum_lines = Vec::with_capacity(group.len() + 1);
    cum_lines.push(0usize);
    for r in group.clone() {
        cum_lines.push(cum_lines.last().copied().unwrap_or(0) + tctx.row_lines[r]);
    }

    // Pass 1: header cell background fills.
    for r in group.clone() {
        let local_r = r - group.start;
        for (c, slot) in tctx.grid[r].iter().enumerate() {
            let GridSlot::Origin(cell) = slot else {
                continue;
            };
            if !cell.is_header {
                continue;
            }
            if let Some((cx, cy, cw, ch, _, _)) = cell_slice_box(
                cell,
                r,
                c,
                local_r,
                &group,
                &cum_lines,
                tctx.col_x,
                cols,
                top,
                slice_start,
                slice_end,
            ) {
                paginator.rect(cx, cy, cw, ch, "#EFEFEF")?;
            }
        }
    }

    // Pass 2: cell text lines and merged outer borders (zero internal divider lines).
    for r in group.clone() {
        let local_r = r - group.start;
        for (c, slot) in tctx.grid[r].iter().enumerate() {
            let GridSlot::Origin(cell) = slot else {
                continue;
            };
            let Some((cx, cy, cw, ch, cell_start_line, vis_start)) = cell_slice_box(
                cell,
                r,
                c,
                local_r,
                &group,
                &cum_lines,
                tctx.col_x,
                cols,
                top,
                slice_start,
                slice_end,
            ) else {
                continue;
            };
            let vis_lines = ((ch / TABLE_LH).round() as usize).max(1);
            let inner = (cw - 2.0 * CELL_PAD).max(0.0);
            let font = if cell.is_header {
                tctx.header_base
            } else {
                tctx.base
            };
            let align = cell.align.or_else(|| tctx.aligns.get(c).copied());
            if let Some(lines) = tctx.wrapped[r][c].as_deref() {
                for dy in 0..vis_lines {
                    let line_idx = (vis_start - cell_start_line) + dy;
                    if let Some(line) = lines.get(line_idx) {
                        let shift = match align {
                            Some(Alignment::Right) => (inner - line.width).max(0.0),
                            Some(Alignment::Center) => ((inner - line.width) / 2.0).max(0.0),
                            _ => 0.0,
                        };
                        let baseline = cy + dy as f32 * TABLE_LH + TABLE_SIZE * BASELINE_FACTOR;
                        paginator.text_line(
                            line,
                            cx + CELL_PAD + shift,
                            baseline,
                            font,
                            "#1F1F1F",
                        )?;
                    }
                }
            }
            paginator.stroke_rect(cx, cy, cw, ch)?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cell_slice_box(
    cell: &TableCell,
    r: usize,
    c: usize,
    local_r: usize,
    group: &Range<usize>,
    cum_lines: &[usize],
    col_x: &[f32],
    cols: usize,
    top: f32,
    slice_start: usize,
    slice_end: usize,
) -> Option<(f32, f32, f32, f32, usize, usize)> {
    let span_end_r = (r + cell.rowspan).min(group.end);
    let local_end_r = span_end_r - group.start;
    let cell_start_line = cum_lines[local_r];
    let cell_end_line = cum_lines[local_end_r];
    let vis_start = cell_start_line.max(slice_start);
    let vis_end = cell_end_line.min(slice_end);
    if vis_start >= vis_end {
        return None;
    }
    let span_end_c = (c + cell.colspan).min(cols);
    let cx = col_x[c];
    let cw = (col_x[span_end_c] - cx).max(0.0);
    let cy = top + (vis_start - slice_start) as f32 * TABLE_LH;
    let ch = (vis_end - vis_start) as f32 * TABLE_LH;
    Some((cx, cy, cw, ch, cell_start_line, vis_start))
}

/// Cap the widest columns first. A single long URL must not squeeze
/// neighbouring Chinese cells below their padding and glyph width.
fn fit_columns(widths: &mut [f32], available: f32) {
    if widths.iter().sum::<f32>() <= available {
        return;
    }
    let mut sorted = widths.to_vec();
    sorted.sort_unstable_by(f32::total_cmp);
    let mut remaining = available;
    for (i, width) in sorted.iter().enumerate() {
        let share = remaining / (sorted.len() - i) as f32;
        if *width >= share {
            for col in widths {
                *col = col.min(share);
            }
            break;
        }
        remaining -= width;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::parse::parse_document;
    use crate::pdf::text::{Measurer, system_fontdb};
    use crate::pdf::{PageSize, paginate};

    #[test]
    fn table_page_breaks_repeat_only_headers_that_fit() {
        let mut measurer = Measurer::new(system_fontdb());
        for (count, repeat) in [(1, true), (60, false)] {
            let header = "column<br>".repeat(count);
            let source = format!("|{header}|\n|---|\n{}", "|bodyrow|\n".repeat(105));
            let blocks = parse_document(&source).unwrap();
            let pages = paginate(&blocks, &mut measurer, None, PageSize::A4).unwrap();
            assert!(pages.len() >= 3);
            assert_eq!(pages.concat().matches("bodyrow").count(), 105);
            if repeat {
                assert!(
                    pages
                        .iter()
                        .all(|page| page.contains("column") && page.contains("bodyrow"))
                );
            } else {
                assert_eq!(pages.concat().matches("column").count(), count);
            }
        }
    }

    #[test]
    fn long_cell_keeps_neighbouring_columns_and_header_across_pages() {
        let mut widths = [30., 10000., 40.];
        fit_columns(&mut widths, 470.);
        assert_eq!(widths, [30., 400., 40.]);
        let source = format!(
            "|编号|说明|状态|\n|---|---|---|\n|甲|{}|已核对|\n|乙|尾行|完成|\n\n$$E=mc^2\\label{{energy}}$$\n\n见 $\\eqref{{energy}}$。[^unit]\n\n[^unit]: 单位核验",
            "长文本".repeat(1800)
        );
        let mut measurer = Measurer::new(system_fontdb());
        let pages = paginate(
            &parse_document(&source).unwrap(),
            &mut measurer,
            None,
            PageSize::A4,
        )
        .unwrap();
        assert!(pages.len() > 1);
        let table_pages: Vec<_> = pages
            .iter()
            .filter(|page| page.contains('长') || page.contains("尾行"))
            .collect();
        assert!(table_pages.len() > 1);
        assert!(table_pages.iter().all(|page| page.contains("编号")));
        let drawn = pages.concat();
        let styled = crate::export::html(&source, None).unwrap();
        let plain = crate::export::html_without_styles(&source, None, &Default::default()).unwrap();
        for output in [&drawn, &styled, &plain] {
            assert_eq!(output.matches('长').count(), 1800);
            for marker in ["已核对", "尾行", "单位核验"] {
                assert_eq!(output.matches(marker).count(), 1, "{marker}");
            }
            assert_eq!(output.matches("data:image/png;base64,").count(), 2);
        }
    }

    #[test]
    fn html_table_colspan_and_rowspan_preserve_merged_borders_without_internal_dividers() {
        let source = r#"<table>
<thead>
  <tr><th rowspan="2">模块</th><th colspan="2" align="center">导出指标</th></tr>
  <tr><th>格式</th><th>状态</th></tr>
</thead>
<tbody>
  <tr><td rowspan="2">核心引擎</td><td>HTML</td><td>支持</td></tr>
  <tr><td>PDF</td><td>合并边框</td></tr>
  <tr><td colspan="3" align="center">总计：两项通过</td></tr>
</tbody>
</table>"#;
        let blocks = parse_document(source).unwrap();
        let mut measurer = Measurer::new(system_fontdb());
        let pages = paginate(&blocks, &mut measurer, None, PageSize::A4).unwrap();
        assert_eq!(pages.len(), 1);
        let svg = &pages[0];
        for text in [
            "模块",
            "导出指标",
            "格式",
            "状态",
            "核心引擎",
            "HTML",
            "PDF",
            "合并边框",
            "总计：两项通过",
        ] {
            assert!(svg.contains(text), "merged HTML table PDF missing {text}");
        }
        // There are exactly 10 origin cells -> exactly 10 stroked cell rects and 0 table `<line` dividers.
        let stroked_rects = svg.matches("fill=\"none\" stroke=\"#BDBDBD\"").count();
        assert_eq!(
            stroked_rects, 10,
            "expected exactly 10 merged origin cell borders (no extra split rects), got {stroked_rects}"
        );
        assert!(
            !svg.contains("<line "),
            "merged table must not draw raw grid <line> dividers across spanned cells"
        );
    }

    #[test]
    fn html_table_multi_row_header_repeats_across_pdf_pages() {
        let mut body = String::new();
        for i in 1..=65 {
            body.push_str(&format!(
                "<tr><td>行{i}</td><td>左值{i}</td><td>右值{i}</td></tr>\n"
            ));
        }
        let source = format!(
            "<table>\n<thead>\n<tr><th rowspan=\"2\">条目</th><th colspan=\"2\">双栏分组</th></tr>\n<tr><th>甲栏</th><th>乙栏</th></tr>\n</thead>\n<tbody>\n{body}</tbody>\n</table>"
        );
        let blocks = parse_document(&source).unwrap();
        let mut measurer = Measurer::new(system_fontdb());
        let pages = paginate(&blocks, &mut measurer, None, PageSize::A4).unwrap();
        assert!(pages.len() >= 2, "expected multipage table");
        for (idx, page) in pages.iter().enumerate() {
            assert!(page.contains("条目"), "page {idx} missing row-0 header");
            assert!(
                page.contains("双栏分组"),
                "page {idx} missing colspan header"
            );
            assert!(page.contains("甲栏"), "page {idx} missing row-1 subheader");
        }
    }
}
