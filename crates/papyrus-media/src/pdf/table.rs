use std::io;

use pulldown_cmark::Alignment;

use super::layout::{Flow, LayoutCtx, Paginator, tokenize_with_inline_math};
use super::parse::Inline;
use super::text::{FontSpec, Line, Measurer, Piece, wrap_pieces};
use super::{BASELINE_FACTOR, CELL_PAD, CONTENT_TOP, TABLE_LH, TABLE_SIZE, WIDTH_SAFETY};

pub(super) fn layout_table(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: Flow,
    aligns: &[Alignment],
    header: &[Vec<Inline>],
    rows: &[Vec<Vec<Inline>>],
) -> io::Result<()> {
    let cols = aligns
        .len()
        .max(header.len())
        .max(rows.iter().map(|row| row.len()).max().unwrap_or(0));
    if cols == 0 {
        return Ok(());
    }
    let base = FontSpec {
        size: TABLE_SIZE,
        bold: false,
        italic: false,
        mono: false,
    };

    // Measure the widest hard line using the same weight as the drawing pass.
    // Include both cell insets so fitting a word does not force a hard split.
    let header_base = FontSpec { bold: true, ..base };
    let mut header_pieces: Vec<Vec<Piece>> = Vec::with_capacity(header.len());
    for cell in header {
        header_pieces.push(tokenize_with_inline_math(
            cell,
            ctx,
            header_base,
            flow.width,
            TABLE_LH * 1.4,
        )?);
    }
    let mut row_pieces: Vec<Vec<Vec<Piece>>> = Vec::with_capacity(rows.len());
    for row in rows {
        let mut cells: Vec<Vec<Piece>> = Vec::with_capacity(cols);
        for col in 0..cols {
            let empty: Vec<Inline> = Vec::new();
            let cell = row.get(col).unwrap_or(&empty);
            cells.push(tokenize_with_inline_math(
                cell,
                ctx,
                base,
                flow.width,
                TABLE_LH * 1.4,
            )?);
        }
        row_pieces.push(cells);
    }

    let mut widths = vec![24.0f32; cols];
    let mut measure_cell =
        |pieces: &[Piece], col: usize, font: FontSpec, measurer: &mut Measurer| -> io::Result<()> {
            let mut width = 0.0;
            for piece in pieces {
                match piece {
                    Piece::Text { text, style } => {
                        width += measurer.width(text, font.with_style(*style))?;
                        widths[col] =
                            widths[col].max((width * WIDTH_SAFETY).ceil() + 2.0 * CELL_PAD);
                    }
                    Piece::Formula(img) => {
                        width += img.width;
                        widths[col] =
                            widths[col].max((width * WIDTH_SAFETY).ceil() + 2.0 * CELL_PAD);
                    }
                    Piece::Break => width = 0.0,
                }
            }
            Ok(())
        };
    for (col, pieces) in header_pieces.iter().enumerate() {
        measure_cell(pieces, col, header_base, ctx.measurer)?;
    }
    for row in &row_pieces {
        for (col, pieces) in row.iter().enumerate() {
            measure_cell(pieces, col, base, ctx.measurer)?;
        }
    }
    fit_columns(&mut widths, flow.width);

    let mut header_lines: Vec<Vec<Line>> = Vec::with_capacity(header_pieces.len());
    for (col, pieces) in header_pieces.iter().enumerate() {
        let inner = (widths[col] - 2.0 * CELL_PAD).max(8.0);
        header_lines.push(wrap_pieces(pieces, header_base, inner, ctx.measurer)?);
    }
    let mut row_lines: Vec<Vec<Vec<Line>>> = Vec::with_capacity(row_pieces.len());
    for row in &row_pieces {
        let mut cells: Vec<Vec<Line>> = Vec::with_capacity(cols);
        for (col, pieces) in row.iter().enumerate() {
            let inner = (widths[col] - 2.0 * CELL_PAD).max(8.0);
            cells.push(wrap_pieces(pieces, base, inner, ctx.measurer)?);
        }
        row_lines.push(cells);
    }

    if paginator.y > CONTENT_TOP + 0.01 {
        paginator.y += 4.0;
    }
    draw_table_row(
        paginator,
        flow,
        &widths,
        aligns,
        &header_lines,
        &header_lines,
        header_base,
        true,
    )?;
    for cells in &row_lines {
        draw_table_row(
            paginator,
            flow,
            &widths,
            aligns,
            cells,
            &header_lines,
            base,
            false,
        )?;
    }
    paginator.y += 8.0;
    Ok(())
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

/// Draw one table row, repeating the header after page breaks and splitting
/// rows taller than a page into line chunks.
#[allow(clippy::too_many_arguments)]
fn draw_table_row(
    paginator: &mut Paginator,
    flow: Flow,
    widths: &[f32],
    aligns: &[Alignment],
    cells: &[Vec<Line>],
    header: &[Vec<Line>],
    base: FontSpec,
    is_header: bool,
) -> io::Result<()> {
    let total_lines = cells
        .iter()
        .map(|cell| cell.len().max(1))
        .max()
        .unwrap_or(1);
    let row_height = total_lines as f32 * TABLE_LH;
    let header_lines = header
        .iter()
        .map(|cell| cell.len().max(1))
        .max()
        .unwrap_or(1);
    let header_height = header_lines as f32 * TABLE_LH;
    let header_base = FontSpec { bold: true, ..base };

    // A header taller than a page can only be drawn once, in chunks.
    // Otherwise reserve at least one body line on each continuation page.
    let content_h = paginator.content_height();
    let content_bottom = paginator.content_bottom();
    let repeat_header = !is_header && header_height + TABLE_LH <= content_h;
    let available = if repeat_header {
        content_h - header_height
    } else {
        content_h
    };
    if row_height <= available {
        if paginator.y + row_height > content_bottom && paginator.y > CONTENT_TOP + 0.01 {
            paginator.new_page()?;
            if repeat_header {
                paginator.ensure_space(header_height)?;
                draw_row_chunk(
                    paginator,
                    flow,
                    widths,
                    aligns,
                    header,
                    0,
                    header_lines,
                    header_base,
                    true,
                )?;
                paginator.y += header_height;
            }
        }
        paginator.ensure_space(row_height)?;
        draw_row_chunk(
            paginator,
            flow,
            widths,
            aligns,
            cells,
            0,
            total_lines,
            base,
            is_header,
        )?;
        paginator.y += row_height;
    } else {
        let mut index = 0;
        while index < total_lines {
            if paginator.y + TABLE_LH > content_bottom && paginator.y > CONTENT_TOP + 0.01 {
                paginator.new_page()?;
                if repeat_header {
                    paginator.ensure_space(header_height)?;
                    draw_row_chunk(
                        paginator,
                        flow,
                        widths,
                        aligns,
                        header,
                        0,
                        header_lines,
                        header_base,
                        true,
                    )?;
                    paginator.y += header_height;
                }
            }
            paginator.ensure_space(TABLE_LH)?;
            let fit = ((content_bottom - paginator.y) / TABLE_LH).floor().max(1.0) as usize;
            let take = fit.min(total_lines - index);
            draw_row_chunk(
                paginator, flow, widths, aligns, cells, index, take, base, is_header,
            )?;
            paginator.y += take as f32 * TABLE_LH;
            index += take;
        }
    }
    Ok(())
}

/// Draw `count` lines of a row starting at line `start`, with borders.
#[allow(clippy::too_many_arguments)]
fn draw_row_chunk(
    paginator: &mut Paginator,
    flow: Flow,
    widths: &[f32],
    aligns: &[Alignment],
    cells: &[Vec<Line>],
    start: usize,
    count: usize,
    base: FontSpec,
    is_header: bool,
) -> io::Result<()> {
    let top = paginator.y;
    let height = count as f32 * TABLE_LH;
    let total_width: f32 = widths.iter().sum();
    if is_header {
        paginator.rect(flow.x, top, total_width, height, "#EFEFEF")?;
    }
    let mut x = flow.x;
    for (col, cell) in cells.iter().enumerate() {
        let column_width = widths.get(col).copied().unwrap_or(0.0);
        let inner = (column_width - 2.0 * CELL_PAD).max(0.0);
        for offset in 0..count {
            if let Some(line) = cell.get(start + offset) {
                let shift = match aligns.get(col) {
                    Some(Alignment::Right) => (inner - line.width).max(0.0),
                    Some(Alignment::Center) => ((inner - line.width) / 2.0).max(0.0),
                    _ => 0.0,
                };
                let baseline = top + offset as f32 * TABLE_LH + TABLE_SIZE * BASELINE_FACTOR;
                paginator.text_line(line, x + CELL_PAD + shift, baseline, base, "#1F1F1F")?;
            }
        }
        x += column_width;
    }
    paginator.stroke_rect(flow.x, top, total_width, height)?;
    let mut boundary = flow.x;
    for width in widths.iter().take(widths.len().saturating_sub(1)) {
        boundary += width;
        paginator.line(boundary, top, boundary, top + height)?;
    }
    Ok(())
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
}
