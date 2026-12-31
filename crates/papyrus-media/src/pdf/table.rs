use std::io;
use std::ops::Range;

use pulldown_cmark::Alignment;

use super::WIDTH_SAFETY;
use super::layout::{Flow, LayoutCtx, Paginator, tokenize_with_inline_math};
use super::parse::{GridSlot, TableCell};
use super::text::{FontSpec, Line, Measurer, Piece, wrap_pieces};

/// Measure natural single-line width, readable minimum width, and content wrapping
/// weight for every column, then run `papyrus_typeset::optimize_table_columns`
/// followed by an exact wrap-height & dead-whitespace refinement pass.
pub(super) fn layout_table(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: &Flow,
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
    let theme = paginator.theme().clone();
    let pad_x = theme.table_pad_x;
    let pad_y = theme.table_pad_y;
    let table_lh = theme.table_lh;
    let header_rows = header_rows.min(total_rows);
    let base = FontSpec {
        size: theme.table_size,
        bold: false,
        italic: false,
        mono: false,
        serif: theme.serif_body,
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
                        &theme,
                        font,
                        flow.width,
                        table_lh * 1.4,
                    )?;
                    out_row.push(Some(pieces));
                }
                _ => out_row.push(None),
            }
        }
        cell_pieces.push(out_row);
    }

    // Stage 1: Compute per-column natural width, readable minimum width, and content weight.
    let mut natural = vec![28.0f32; cols];
    let mut minimum = vec![28.0f32; cols];
    let mut weights = vec![1.0f32; cols];
    for (r, row) in grid.iter().enumerate() {
        for (c, slot) in row.iter().enumerate() {
            if let GridSlot::Origin(cell) = slot
                && cell.colspan == 1
                && let Some(pieces) = cell_pieces[r][c].as_deref()
            {
                let font = if cell.is_header { header_base } else { base };
                let need = measure_cell_natural_width(pieces, font, pad_x, ctx.measurer)?;
                natural[c] = natural[c].max(need);
                let min_need =
                    measure_cell_min_width(pieces, font, pad_x, cell.is_header, ctx.measurer)?;
                minimum[c] = minimum[c].max(min_need);
                weights[c] += need;
            }
        }
    }
    // Account for `colspan > 1` natural width deficits across their spanned columns.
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
                let need = measure_cell_natural_width(pieces, font, pad_x, ctx.measurer)?;
                let current: f32 = natural[c..span_end].iter().sum();
                if need > current {
                    let extra = (need - current) / (span_end - c) as f32;
                    for w in &mut natural[c..span_end] {
                        *w += extra;
                    }
                }
            }
        }
    }

    // Clamp per-column minimum readable width to never exceed its natural width or 38% of table width.
    let max_min_col = (flow.width * 0.38).max(32.0);
    for c in 0..cols {
        minimum[c] = minimum[c].min(natural[c]).min(max_min_col);
    }

    let mut widths =
        papyrus_typeset::optimize_table_columns(&natural, &minimum, &weights, flow.width);

    // Stage 2: Wrap-aware column refinement — reclaim dead horizontal whitespace from
    // non-wrapping/under-utilized columns and transfer it to columns where it reduces
    // line wraps or prevents awkward short-stub wraps (e.g. parentheticals / phrases).
    if cols >= 2 && natural.iter().sum::<f32>() > flow.width * 0.99 {
        refine_columns_by_wrap_cost(
            &mut widths,
            &natural,
            &minimum,
            grid,
            &cell_pieces,
            base,
            header_base,
            pad_x,
            ctx.measurer,
        )?;
    }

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
                    let inner = (span_w - 2.0 * pad_x).max(8.0);
                    let font = if cell.is_header { header_base } else { base };
                    let pieces = cell_pieces[r][col].as_deref().unwrap_or(&[]);
                    out_row.push(Some(wrap_pieces(pieces, font, inner, ctx.measurer)?));
                }
                _ => out_row.push(None),
            }
        }
        wrapped.push(out_row);
    }

    // Two-pass row line count allocation: single-row cells first, then distribute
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

    let has_merged_cells = grid.iter().any(|row| {
        row.iter().any(|slot| match slot {
            GridSlot::Origin(c) => c.colspan > 1 || c.rowspan > 1,
            GridSlot::Covered { .. } => true,
        })
    });
    let three_line = theme.three_line_simple_tables && !has_merged_cells && header_rows == 1;

    let body_mid = ctx.measurer.optical_mid_above_baseline(base)?;
    let header_mid = ctx.measurer.optical_mid_above_baseline(header_base)?;

    let table_ctx = TableRenderCtx {
        grid,
        wrapped: &wrapped,
        row_lines: &row_lines,
        col_x: &col_x,
        aligns,
        base,
        header_base,
        body_mid,
        header_mid,
        pad_x,
        pad_y,
        table_lh,
        header_bg: &theme.table_header_bg,
        border_color: &theme.table_border,
        header_rule_color: &theme.table_header_rule,
        text_color: &theme.body_color,
        three_line,
    };

    if paginator.y > paginator.content_top() + 0.01 {
        paginator.y += 6.0;
    }

    let header_range = 0..header_rows;
    let header_height = table_ctx.group_height(header_range.clone());
    let repeat_header =
        header_rows > 0 && header_height + table_lh + 2.0 * pad_y <= paginator.content_height();
    let body_groups = partition_rowspan_groups(grid, header_rows..total_rows);
    let total_table_h = header_height
        + body_groups
            .iter()
            .map(|g| table_ctx.group_height(g.clone()))
            .sum::<f32>();

    // Small-table keep-together: if the entire table fits within 45% of the page height
    // and would otherwise split across the page boundary, move the whole table cleanly
    // to the next page instead of stranding 1–2 trailing rows under a repeated header.
    if total_table_h <= paginator.content_height() * 0.45
        && paginator.y + total_table_h > paginator.content_bottom() + 0.01
        && paginator.y > paginator.content_top() + 0.01
    {
        paginator.new_page()?;
    }

    // Keep the table header attached to at least the first body row (or one slice line
    // of an oversized body row) so a table header is never orphaned at the bottom of a page.
    if header_rows > 0 {
        let min_body_h = body_groups
            .first()
            .map(|g| {
                let gh = table_ctx.group_height(g.clone());
                let min_slice = table_lh + 2.0 * pad_y;
                if gh + header_height <= paginator.content_height() {
                    gh
                } else {
                    min_slice
                }
            })
            .unwrap_or(0.0);
        if header_height + min_body_h <= paginator.content_height() {
            paginator.ensure_space(header_height + min_body_h)?;
        }
        draw_row_group(
            paginator,
            &table_ctx,
            header_range.clone(),
            false,
            0..0,
            0.0,
            true,
            total_rows == header_rows,
        )?;
    }

    let group_count = body_groups.len();
    let available_after_header = if repeat_header {
        paginator.content_height() - header_height
    } else {
        paginator.content_height()
    };
    let mut g_idx = 0usize;
    while g_idx < group_count {
        let group = body_groups[g_idx].clone();
        // Tail/summary row protection: when one final body group remains right after this
        // group, avoid stranding that single trailing row (often a footer note or total row)
        // alone on the next page under a repeated header — keep the last two groups together.
        if g_idx > 0 && g_idx + 2 == group_count {
            let cur_h = table_ctx.group_height(group.clone());
            let last_h = table_ctx.group_height(body_groups[g_idx + 1].clone());
            let pair_h = cur_h + last_h;
            let cur_fits = paginator.y + cur_h <= paginator.content_bottom() + 0.01;
            let pair_overflows = paginator.y + pair_h > paginator.content_bottom() + 0.01;
            if cur_fits
                && pair_overflows
                && pair_h <= available_after_header
                && paginator.y > paginator.content_top() + 0.01
            {
                paginator.new_page()?;
                if repeat_header {
                    paginator.ensure_space(header_height)?;
                    let header_lines: usize =
                        table_ctx.row_lines[header_range.clone()].iter().sum();
                    draw_group_slice(
                        paginator,
                        &table_ctx,
                        header_range.clone(),
                        0,
                        header_lines,
                        true,
                        false,
                    )?;
                    paginator.y += header_height;
                }
            }
        }
        draw_row_group(
            paginator,
            &table_ctx,
            group,
            repeat_header,
            header_range.clone(),
            header_height,
            header_rows == 0 && g_idx == 0,
            g_idx + 1 == group_count,
        )?;
        g_idx += 1;
    }
    paginator.y += 10.0;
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
    body_mid: f32,
    header_mid: f32,
    pad_x: f32,
    pad_y: f32,
    table_lh: f32,
    header_bg: &'a str,
    border_color: &'a str,
    header_rule_color: &'a str,
    text_color: &'a str,
    three_line: bool,
}

impl TableRenderCtx<'_> {
    fn row_height(&self, row: usize) -> f32 {
        self.row_lines[row] as f32 * self.table_lh + 2.0 * self.pad_y
    }

    fn group_height(&self, group: Range<usize>) -> f32 {
        group.map(|r| self.row_height(r)).sum()
    }
}

/// Evaluate the wrap cost of column `c` at `col_width`: `(total_lines, actual_used_width, overflow_deficit)`.
/// `overflow_deficit` is the smallest positive extra width that would reduce at least one
/// multi-line cell in this column by a line (approximated via natural width vs current width).
#[allow(clippy::too_many_arguments)]
fn eval_column_wrap(
    col: usize,
    col_width: f32,
    grid: &[Vec<GridSlot>],
    cell_pieces: &[Vec<Option<Vec<Piece>>>],
    base: FontSpec,
    header_base: FontSpec,
    pad_x: f32,
    measurer: &mut Measurer,
) -> io::Result<(usize, f32)> {
    let inner = (col_width - 2.0 * pad_x).max(8.0);
    let mut total_lines = 0usize;
    let mut max_used = 0.0f32;
    for (r, row) in grid.iter().enumerate() {
        if let Some(GridSlot::Origin(cell)) = row.get(col)
            && cell.colspan == 1
            && let Some(pieces) = cell_pieces[r][col].as_deref()
        {
            let font = if cell.is_header { header_base } else { base };
            let lines = wrap_pieces(pieces, font, inner, measurer)?;
            total_lines += lines.len().max(1);
            for line in &lines {
                max_used = max_used.max((line.width * WIDTH_SAFETY).ceil() + 2.0 * pad_x);
            }
        }
    }
    Ok((total_lines, max_used.min(col_width)))
}

/// Iteratively transfer unused horizontal whitespace (or harmless slack) from columns
/// that don't need it to columns that are wrapping, strictly reducing total table line
/// count whenever possible without increasing any donor column's wraps.
#[allow(clippy::too_many_arguments)]
fn refine_columns_by_wrap_cost(
    widths: &mut [f32],
    natural: &[f32],
    minimum: &[f32],
    grid: &[Vec<GridSlot>],
    cell_pieces: &[Vec<Option<Vec<Piece>>>],
    base: FontSpec,
    header_base: FontSpec,
    pad_x: f32,
    measurer: &mut Measurer,
) -> io::Result<()> {
    let cols = widths.len();
    let mut col_lines = vec![0usize; cols];
    let mut col_used = vec![0.0f32; cols];
    for c in 0..cols {
        let (lines, used) = eval_column_wrap(
            c,
            widths[c],
            grid,
            cell_pieces,
            base,
            header_base,
            pad_x,
            measurer,
        )?;
        col_lines[c] = lines;
        col_used[c] = used;
    }

    // Pass A: Reclaim real dead whitespace (`widths[c] - col_used[c]`) from any column
    // whose wrapped/unwrapped lines don't even reach its right edge, and redistribute
    // to columns that still have `widths[c] < natural[c]`.
    let mut pool = 0.0f32;
    for c in 0..cols {
        let target = col_used[c].max(minimum[c]).min(widths[c]);
        let dead = (widths[c] - target - 1.5).max(0.0);
        if dead > 0.5 {
            let candidate_w = widths[c] - dead;
            let (new_lines, new_used) = eval_column_wrap(
                c,
                candidate_w,
                grid,
                cell_pieces,
                base,
                header_base,
                pad_x,
                measurer,
            )?;
            if new_lines <= col_lines[c] {
                widths[c] = candidate_w;
                col_used[c] = new_used;
                pool += dead;
            }
        }
    }

    if pool > 0.5 {
        // Give reclaimed dead space first to columns closest to reaching natural width
        // (eliminating the most annoying 1–2 word overflow wraps first!).
        let mut receivers: Vec<usize> = (0..cols)
            .filter(|&c| widths[c] + 0.5 < natural[c])
            .collect();
        receivers.sort_by(|&a, &b| {
            let da = natural[a] - widths[a];
            let db = natural[b] - widths[b];
            da.total_cmp(&db)
        });
        for c in receivers {
            if pool <= 0.5 {
                break;
            }
            let need = (natural[c] - widths[c]).max(0.0);
            let give = pool.min(need);
            widths[c] += give;
            pool -= give;
            let (new_lines, new_used) = eval_column_wrap(
                c,
                widths[c],
                grid,
                cell_pieces,
                base,
                header_base,
                pad_x,
                measurer,
            )?;
            col_lines[c] = new_lines;
            col_used[c] = new_used;
        }
        // Any remaining pool goes proportionally to columns so table stays aligned to margins.
        if pool > 0.5 {
            let sum_w: f32 = widths.iter().sum::<f32>().max(1.0);
            for w in widths.iter_mut() {
                *w += pool * (*w / sum_w);
            }
        }
    }

    // Pass B: Pairwise swap — if shifting up to 18pt from a wide column to a wrapping column
    // strictly reduces the total number of lines across the table (without letting any column
    // fall below its readable minimum), perform the swap (bounded to 12 improvements).
    let step_sizes = [12.0f32, 6.0f32];
    for _ in 0..12 {
        let mut best_move: Option<(usize, usize, f32, usize, usize, f32, f32)> = None;
        let mut best_gain = 0isize;
        let mut best_deficit = f32::INFINITY;
        for recv in 0..cols {
            if widths[recv] + 0.5 >= natural[recv] {
                continue;
            }
            let recv_deficit = natural[recv] - widths[recv];
            for &step in &step_sizes {
                let delta = step.min(recv_deficit);
                if delta < 2.0 {
                    continue;
                }
                let (recv_new_lines, recv_new_used) = eval_column_wrap(
                    recv,
                    widths[recv] + delta,
                    grid,
                    cell_pieces,
                    base,
                    header_base,
                    pad_x,
                    measurer,
                )?;
                if recv_new_lines >= col_lines[recv] {
                    continue;
                }
                for donor in 0..cols {
                    if donor == recv || widths[donor] - delta < minimum[donor] {
                        continue;
                    }
                    let (donor_new_lines, donor_new_used) = eval_column_wrap(
                        donor,
                        widths[donor] - delta,
                        grid,
                        cell_pieces,
                        base,
                        header_base,
                        pad_x,
                        measurer,
                    )?;
                    let gain = (col_lines[recv] as isize - recv_new_lines as isize)
                        - (donor_new_lines as isize - col_lines[donor] as isize);
                    if gain > best_gain
                        || (gain == best_gain && gain > 0 && recv_deficit < best_deficit)
                    {
                        best_gain = gain;
                        best_deficit = recv_deficit;
                        best_move = Some((
                            donor,
                            recv,
                            delta,
                            donor_new_lines,
                            recv_new_lines,
                            donor_new_used,
                            recv_new_used,
                        ));
                    }
                }
            }
        }
        let Some((donor, recv, delta, d_lines, r_lines, d_used, r_used)) = best_move else {
            break;
        };
        widths[donor] -= delta;
        widths[recv] += delta;
        col_lines[donor] = d_lines;
        col_lines[recv] = r_lines;
        col_used[donor] = d_used;
        col_used[recv] = r_used;
    }

    Ok(())
}

fn measure_cell_natural_width(
    pieces: &[Piece],
    font: FontSpec,
    pad_x: f32,
    measurer: &mut Measurer,
) -> io::Result<f32> {
    let mut best = 28.0f32;
    let mut width = 0.0f32;
    for piece in pieces {
        match piece {
            Piece::Text { text, style } => {
                width += measurer.width(text, font.with_style(*style))?;
                best = best.max((width * WIDTH_SAFETY).ceil() + 2.0 * pad_x);
            }
            Piece::Formula(img) => {
                width += img.width;
                best = best.max((width * WIDTH_SAFETY).ceil() + 2.0 * pad_x);
            }
            Piece::Break => width = 0.0,
        }
    }
    Ok(best)
}

/// Minimum readable column width: preserves short label/status cells (<= 5.5 em,
/// e.g. 2–5 CJK chars or short headers) and short indivisible Latin/code tokens so
/// one giant prose/URL column never crushes compact neighbouring columns.
fn measure_cell_min_width(
    pieces: &[Piece],
    font: FontSpec,
    pad_x: f32,
    is_header: bool,
    measurer: &mut Measurer,
) -> io::Result<f32> {
    let mut min_w = font.size * 2.2 + 2.0 * pad_x;
    let nat = measure_cell_natural_width(pieces, font, pad_x, measurer)?;
    let compact_cap = font.size * 5.5 + 2.0 * pad_x;
    if nat <= compact_cap || (is_header && nat <= font.size * 6.5 + 2.0 * pad_x) {
        min_w = min_w.max(nat);
    }
    for piece in pieces {
        match piece {
            Piece::Text { text, style } => {
                let t = text.trim();
                if t.is_empty() {
                    continue;
                }
                let chars = t.chars().count();
                // Keep short indivisible Latin words / hex color codes / short identifiers intact.
                if chars <= 12 && !t.chars().any(papyrus_typeset::is_cjk_wide) {
                    let w = measurer.width(t, font.with_style(*style))?;
                    min_w = min_w.max((w * WIDTH_SAFETY).ceil() + 2.0 * pad_x);
                }
            }
            Piece::Formula(img) => {
                min_w = min_w.max((img.width * WIDTH_SAFETY).ceil() + 2.0 * pad_x);
            }
            Piece::Break => {}
        }
    }
    Ok(min_w)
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

#[allow(clippy::too_many_arguments)]
fn draw_row_group(
    paginator: &mut Paginator,
    tctx: &TableRenderCtx<'_>,
    group: Range<usize>,
    repeat_header: bool,
    header_range: Range<usize>,
    header_height: f32,
    is_first_group: bool,
    is_last_group: bool,
) -> io::Result<()> {
    let total_lines: usize = tctx.row_lines[group.clone()].iter().sum();
    if total_lines == 0 {
        return Ok(());
    }
    let group_height = tctx.group_height(group.clone());
    let content_h = paginator.content_height();
    let content_bottom = paginator.content_bottom();
    let available = if repeat_header {
        content_h - header_height
    } else {
        content_h
    };

    if group_height <= available {
        let mut page_started = is_first_group;
        if paginator.y + group_height > content_bottom
            && paginator.y > paginator.content_top() + 0.01
        {
            paginator.new_page()?;
            if repeat_header {
                paginator.ensure_space(header_height)?;
                let header_lines: usize = tctx.row_lines[header_range.clone()].iter().sum();
                draw_group_slice(
                    paginator,
                    tctx,
                    header_range.clone(),
                    0,
                    header_lines,
                    true,
                    false,
                )?;
                paginator.y += header_height;
                page_started = false;
            } else {
                page_started = true;
            }
        }
        paginator.ensure_space(group_height)?;
        draw_group_slice(
            paginator,
            tctx,
            group,
            0,
            total_lines,
            page_started,
            is_last_group,
        )?;
        paginator.y += group_height;
    } else {
        // Oversized single row/group spanning multiple pages: slice line-by-line cleanly.
        let mut offset = 0usize;
        let single_line_h = tctx.table_lh + 2.0 * tctx.pad_y;
        while offset < total_lines {
            let mut page_started = is_first_group && offset == 0;
            if paginator.y + single_line_h > content_bottom
                && paginator.y > paginator.content_top() + 0.01
            {
                paginator.new_page()?;
                if repeat_header {
                    paginator.ensure_space(header_height)?;
                    let header_lines: usize = tctx.row_lines[header_range.clone()].iter().sum();
                    draw_group_slice(
                        paginator,
                        tctx,
                        header_range.clone(),
                        0,
                        header_lines,
                        true,
                        false,
                    )?;
                    paginator.y += header_height;
                    page_started = false;
                } else {
                    page_started = true;
                }
            }
            paginator.ensure_space(single_line_h)?;
            let usable = (content_bottom - paginator.y - 2.0 * tctx.pad_y).max(tctx.table_lh);
            let fit = (usable / tctx.table_lh).floor().max(1.0) as usize;
            let take = fit.min(total_lines - offset);
            let slice_is_last = is_last_group && offset + take >= total_lines;
            let slice_h = draw_group_slice(
                paginator,
                tctx,
                group.clone(),
                offset,
                take,
                page_started,
                slice_is_last,
            )?;
            paginator.y += slice_h;
            offset += take;
        }
    }
    Ok(())
}

/// Draw a vertical slice `slice_start..slice_start+slice_count` (measured in table lines)
/// of an atomic row group, returning the vertical height consumed. Borders are stroked
/// strictly around each origin cell's merged rectangle so merged `colspan`/`rowspan`
/// regions never receive erroneous internal dividers.
fn draw_group_slice(
    paginator: &mut Paginator,
    tctx: &TableRenderCtx<'_>,
    group: Range<usize>,
    slice_start: usize,
    slice_count: usize,
    is_top_of_table: bool,
    is_bottom_of_table: bool,
) -> io::Result<f32> {
    let top = paginator.y;
    let slice_end = slice_start + slice_count;
    let cols = tctx.col_x.len().saturating_sub(1);

    let mut cum_lines = Vec::with_capacity(group.len() + 1);
    cum_lines.push(0usize);
    for r in group.clone() {
        cum_lines.push(cum_lines.last().copied().unwrap_or(0) + tctx.row_lines[r]);
    }
    let total_group_lines = *cum_lines.last().unwrap_or(&0);
    let is_full_group = slice_start == 0 && slice_end == total_group_lines;

    // Precompute vertical y-coordinate of each logical row boundary within the slice.
    let mut row_y = Vec::with_capacity(group.len() + 1);
    let mut cur_y = top;
    row_y.push(cur_y);
    for r in group.clone() {
        let local_r = r - group.start;
        let rs = cum_lines[local_r].max(slice_start);
        let re = cum_lines[local_r + 1].min(slice_end);
        let vis = re.saturating_sub(rs);
        if vis > 0 {
            cur_y += vis as f32 * tctx.table_lh + 2.0 * tctx.pad_y;
        }
        row_y.push(cur_y);
    }
    let slice_height = cur_y - top;

    // Pass 1: header cell background fills (omitted in Classic three-line mode for crisp book look).
    if !tctx.three_line {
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
                    &row_y,
                    tctx.col_x,
                    cols,
                    slice_start,
                    slice_end,
                ) {
                    paginator.rect(cx, cy, cw, ch, tctx.header_bg)?;
                }
            }
        }
    }

    // Pass 2: cell text lines (vertically centered within cell box when full group) & borders.
    let mut drew_header_row = false;
    for r in group.clone() {
        let local_r = r - group.start;
        for (c, slot) in tctx.grid[r].iter().enumerate() {
            let GridSlot::Origin(cell) = slot else {
                continue;
            };
            if cell.is_header {
                drew_header_row = true;
            }
            let Some((cx, cy, cw, ch, cell_start_line, vis_start)) = cell_slice_box(
                cell,
                r,
                c,
                local_r,
                &group,
                &cum_lines,
                &row_y,
                tctx.col_x,
                cols,
                slice_start,
                slice_end,
            ) else {
                continue;
            };
            let inner_h = (ch - 2.0 * tctx.pad_y).max(tctx.table_lh);
            let vis_capacity = ((inner_h / tctx.table_lh).round() as usize).max(1);
            let inner = (cw - 2.0 * tctx.pad_x).max(0.0);
            let font = if cell.is_header {
                tctx.header_base
            } else {
                tctx.base
            };
            let align = cell.align.or_else(|| tctx.aligns.get(c).copied());
            if let Some(lines) = tctx.wrapped[r][c].as_deref() {
                let start_idx = vis_start.saturating_sub(cell_start_line);
                let drawn_count = lines.len().saturating_sub(start_idx).min(vis_capacity);
                let optical_mid = if cell.is_header {
                    tctx.header_mid
                } else {
                    tctx.body_mid
                };
                // Place the optical midpoint of the drawn line stack symmetrically at the
                // vertical center of the cell box using real shaped font metrics (splits
                // extra line-height leading equally above and below instead of top-anchoring).
                let first_baseline = if is_full_group && drawn_count > 0 {
                    let stack_span = (drawn_count.saturating_sub(1)) as f32 * tctx.table_lh;
                    cy + (ch - stack_span) * 0.5 + optical_mid
                } else {
                    cy + tctx.pad_y + tctx.table_lh * 0.5 + optical_mid
                };
                for dy in 0..drawn_count {
                    let line_idx = start_idx + dy;
                    if let Some(line) = lines.get(line_idx) {
                        let shift = match align {
                            Some(Alignment::Right) => (inner - line.width).max(0.0),
                            Some(Alignment::Center) => ((inner - line.width) / 2.0).max(0.0),
                            _ => 0.0,
                        };
                        let baseline = first_baseline + dy as f32 * tctx.table_lh;
                        paginator.text_line(
                            line,
                            cx + tctx.pad_x + shift,
                            baseline,
                            font,
                            tctx.text_color,
                        )?;
                    }
                }
            }
            if !tctx.three_line {
                paginator.stroke_rect_styled(cx, cy, cw, ch, tctx.border_color, 0.55)?;
            }
        }
    }

    // Crisp horizontal rules:
    // - Three-line academic table: top 1.1pt rule, header-bottom 0.65pt rule, bottom 1.1pt rule.
    // - Grid table: subtle header bottom rule for visual hierarchy.
    let left_x = tctx.col_x[0];
    let right_x = tctx.col_x[cols];
    if tctx.three_line {
        if is_top_of_table {
            paginator.line_styled(left_x, top, right_x, top, tctx.header_rule_color, 1.1)?;
        }
        if drew_header_row {
            paginator.line_styled(
                left_x,
                top + slice_height,
                right_x,
                top + slice_height,
                tctx.header_rule_color,
                0.65,
            )?;
        }
        if is_bottom_of_table {
            paginator.line_styled(
                left_x,
                top + slice_height,
                right_x,
                top + slice_height,
                tctx.header_rule_color,
                1.1,
            )?;
        }
    } else if drew_header_row {
        paginator.line_styled(
            left_x,
            top + slice_height,
            right_x,
            top + slice_height,
            tctx.header_rule_color,
            0.85,
        )?;
    }

    Ok(slice_height)
}

#[allow(clippy::too_many_arguments)]
fn cell_slice_box(
    cell: &TableCell,
    r: usize,
    c: usize,
    local_r: usize,
    group: &Range<usize>,
    cum_lines: &[usize],
    row_y: &[f32],
    col_x: &[f32],
    cols: usize,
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
    let cy = row_y[local_r];
    let ch = (row_y[local_end_r] - cy).max(0.0);
    if ch <= 0.01 {
        return None;
    }
    Some((cx, cy, cw, ch, cell_start_line, vis_start))
}

#[cfg(test)]
mod tests {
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
        let opt = papyrus_typeset::optimize_table_columns(
            &[30., 10000., 40.],
            &[30., 40., 40.],
            &[30., 10000., 40.],
            470.,
        );
        assert!(
            (opt[0] - 30.).abs() < 0.5 && (opt[1] - 400.).abs() < 0.5 && (opt[2] - 40.).abs() < 0.5
        );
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
        // Exactly 10 origin cells -> exactly 10 stroked cell rects and at most 1 header bottom rule.
        let stroked_rects = svg.matches("fill=\"none\" stroke=\"#D4DAE1\"").count();
        assert_eq!(
            stroked_rects, 10,
            "expected exactly 10 merged origin cell borders (no extra split rects), got {stroked_rects}"
        );
        // Header bottom rule is 1 line; zero extra vertical/internal divider lines across merged cells.
        assert!(
            svg.matches("<line ").count() <= 1,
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

    #[test]
    fn mixed_cjk_english_table_never_orphans_closing_paren_on_new_line() {
        let source = "\
| 名称 | 场景 | 底色 | 样式 | 字体说明 |
| :--- | :--- | :---: | :---: | :--- |
| ThemeA | 技术文档与日常笔记 | `#FFFFFF` | 细框网格 | 现代无衬线（Segoe UI） |
| ThemeB | 论文草稿与纯白阅读 | `#FFFFFF` | 学术三线表 | 书卷衬线（思源宋体 / Times） |
| ThemeC | 长时间专注写作 | `#FFFFFF` / `#FAFAFA` | 学术三线表 | 纸面与侧栏轻度分层 |
";
        let blocks = parse_document(source).unwrap();
        let mut measurer = Measurer::new(system_fontdb());
        let pages = paginate(&blocks, &mut measurer, None, PageSize::A4).unwrap();
        assert_eq!(pages.len(), 1);
        let svg = &pages[0];
        // No `<text>` element in the rendered table may begin with a closing parenthesis `）` or `)`.
        assert!(
            !svg.contains(">）</text>") && !svg.contains(">)</text>"),
            "closing parenthesis was orphaned onto its own line in table SVG"
        );
    }

    #[test]
    fn table_header_is_never_orphaned_at_page_bottom() {
        // Fill most of page 1, then place a multi-row header HTML table near the page bottom.
        let mut source = String::from("# 页尾表头防孤立测试\n\n");
        for i in 0..33 {
            source.push_str(&format!(
                "占位正文行 {i}，用于将后续表格推至页尾边界附近。\n\n"
            ));
        }
        source.push_str(
            "<table><thead><tr><th rowspan=\"2\">表头甲</th><th colspan=\"2\">分组表头</th></tr><tr><th>子栏一</th><th>子栏二</th></tr></thead><tbody><tr><td>首行数据</td><td>值一</td><td>值二</td></tr></tbody></table>\n",
        );
        let blocks = parse_document(&source).unwrap();
        let mut measurer = Measurer::new(system_fontdb());
        let pages = paginate(&blocks, &mut measurer, None, PageSize::A4).unwrap();
        // Whichever page contains `表头甲` must also contain `首行数据` (never an orphaned header).
        for (idx, page) in pages.iter().enumerate() {
            if page.contains("表头甲") {
                assert!(
                    page.contains("首行数据"),
                    "page {idx} has an orphaned table header without its first body row"
                );
            }
        }
    }

    #[test]
    fn table_cell_text_is_optically_vertically_centered_at_144dpi() {
        use super::super::theme::PdfTheme;
        use super::super::{PdfOptions, PdfThemeId, RENDER_SCALE, layout_page_svgs_with_options};
        use resvg::{tiny_skia, usvg};

        let source = "\
| 主题名称 | 适用场景 | 字体气质 |
| :--- | :--- | :--- |
| 甲行 | 技术文档与日常笔记 | 现代无衬线 |
| 乙行 | 这是一段用于触发自动换行从而形成两行单元格的中文说明文字 | 纸面与侧栏轻度分层 |
";
        let dialect = papyrus_config::DialectOptions::default();
        let measurer_ref = Measurer::new(system_fontdb());
        let opts = measurer_ref.options();

        // Check both Technical (sans + full grid) and Classic (serif + three-line).
        for theme_id in [PdfThemeId::Technical, PdfThemeId::Classic] {
            let pages = layout_page_svgs_with_options(
                source,
                None,
                &dialect,
                PdfOptions {
                    page_size: PageSize::A4,
                    theme: theme_id,
                    show_page_numbers: false,
                },
            )
            .expect("layout table");
            assert_eq!(pages.len(), 1);
            let page_w = PageSize::A4.width;
            let page_h = PageSize::A4.height;
            let full_svg = format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{page_w:.2}\" height=\"{page_h:.2}\" \
                 viewBox=\"0 0 {page_w:.2} {page_h:.2}\">\
                 <rect x=\"0\" y=\"0\" width=\"{page_w:.2}\" height=\"{page_h:.2}\" fill=\"white\"/>{}</svg>",
                pages[0]
            );
            let tree = usvg::Tree::from_str(&full_svg, opts).expect("parse svg");
            let w = (page_w * RENDER_SCALE).ceil() as u32;
            let h = (page_h * RENDER_SCALE).ceil() as u32;
            let mut pixmap = tiny_skia::Pixmap::new(w, h).unwrap();
            pixmap.fill(tiny_skia::Color::WHITE);
            resvg::render(
                &tree,
                tiny_skia::Transform::from_scale(RENDER_SCALE, RENDER_SCALE),
                &mut pixmap.as_mut(),
            );
            let data = pixmap.data();
            let theme = PdfTheme::resolve(theme_id, false);
            let table_top_px = (theme.margin_top * RENDER_SCALE).round() as usize;
            let row0_h =
                ((theme.table_lh + 2.0 * theme.table_pad_y) * RENDER_SCALE).round() as usize;
            let x0 = ((theme.margin_x + 4.0) * RENDER_SCALE).round() as usize;
            let x1 = ((theme.margin_x + 120.0) * RENDER_SCALE).round() as usize;

            // Measure header row (row 0) and first data row (row 1) ink bounds inside cell box.
            for (row_idx, (y_start, y_end)) in [
                (0usize, (table_top_px + 2, table_top_px + row0_h - 2)),
                (
                    1usize,
                    (table_top_px + row0_h + 2, table_top_px + row0_h * 2 - 2),
                ),
            ] {
                let mut ink_top = None;
                let mut ink_bot = None;
                for y in y_start..=y_end {
                    let mut has_ink = false;
                    for x in x0..=x1 {
                        let idx = (y * w as usize + x) * 4;
                        let lum =
                            (data[idx] as u32 + data[idx + 1] as u32 + data[idx + 2] as u32) / 3;
                        if lum < 170 {
                            has_ink = true;
                            break;
                        }
                    }
                    if has_ink {
                        if ink_top.is_none() {
                            ink_top = Some(y);
                        }
                        ink_bot = Some(y);
                    }
                }
                let (it, ib) = (ink_top.expect("row ink top"), ink_bot.expect("row ink bot"));
                let top_pad = it.saturating_sub(y_start - 2) as isize;
                let bot_pad = (y_end + 2).saturating_sub(ib) as isize;
                assert!(
                    (top_pad - bot_pad).abs() <= 2,
                    "{theme_id:?} row {row_idx} vertical centering off: top={top_pad}px bot={bot_pad}px"
                );
            }
        }
    }

    #[test]
    fn small_table_moves_intact_and_large_table_keeps_last_data_row_with_footer_note() {
        // 1. Small merged table near bottom of page 1 must move completely intact to page 2
        //    instead of repeating its 2-row header on page 2 just for a 1-row footer note.
        let mut small_doc = String::from("# 小表格整体跨页测试\n\n");
        for i in 0..27 {
            small_doc.push_str(&format!("填充正文行 {i}，占用第一页约四分之三高度。\n\n"));
        }
        small_doc.push_str(
            "<table><thead><tr><th rowspan=\"2\">管线</th><th colspan=\"2\">能力</th></tr><tr><th>公式</th><th>表格</th></tr></thead>\
             <tbody><tr><td>内置导出</td><td>矢量</td><td>合并</td></tr>\
             <tr><td colspan=\"3\">说明：表尾注记不应独自跨页。</td></tr></tbody></table>\n",
        );
        let blocks = parse_document(&small_doc).unwrap();
        let mut measurer = Measurer::new(system_fontdb());
        let pages = paginate(&blocks, &mut measurer, None, PageSize::A4).unwrap();
        assert_eq!(pages.len(), 2, "small table should move intact to page 2");
        assert!(
            !pages[0].contains("内置导出"),
            "small table should not split across pages"
        );
        assert!(
            pages[1].contains("管线")
                && pages[1].contains("内置导出")
                && pages[1].contains("说明：表尾注记不应独自跨页。"),
            "page 2 should contain the entire intact small table"
        );

        // 2. Multi-page table (> 45% page height) must keep its last data row together with
        //    its trailing summary/footer row instead of stranding the footer alone on page 2.
        let mut large_rows = String::new();
        for i in 1..=26 {
            large_rows.push_str(&format!(
                "<tr><td>数据行{i}</td><td>内容甲{i}</td><td>内容乙{i}</td></tr>\n"
            ));
        }
        large_rows.push_str("<tr><td colspan=\"3\">表尾总计说明：不应单独跨页。</td></tr>\n");
        let large_doc = format!(
            "# 跨页表尾同行测试\n\n{}\n<table><thead><tr><th>编号</th><th>甲</th><th>乙</th></tr></thead><tbody>{}</tbody></table>\n",
            "前置说明段落。\n\n".repeat(4),
            large_rows
        );
        let blocks2 = parse_document(&large_doc).unwrap();
        let pages2 = paginate(&blocks2, &mut measurer, None, PageSize::A4).unwrap();
        assert!(pages2.len() >= 2, "large table should span >= 2 pages");
        let last_page = pages2.last().unwrap();
        assert!(last_page.contains("表尾总计说明：不应单独跨页。"));
        assert!(
            last_page.contains("数据行26"),
            "trailing footer row was stranded alone on the last page without the final data row"
        );
    }
}
