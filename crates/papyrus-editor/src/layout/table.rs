//! Measure columns and lay out visible table cells.
use super::*;

impl Editor {
    pub(super) fn grid_line(
        &mut self,
        i: usize,
        at: u64,
        origin: Point<Pixels>,
        width: f32,
        state: &mut SurfacePaint,
        w: &Window,
    ) -> (u64, f32) {
        let theme = self.theme();
        let zoom_f = self.zoom_ratio();
        let font_size = self.effective_font_size_px();
        let row_h = self.base_row_height();
        let cell_pad_x = 9. * zoom_f;
        let cell_pad_y = 5. * zoom_f;
        let mut run = base(w, &theme, true);
        let key = (font_size, zoom_f, w.scale_factor(), run.font.clone());
        if self.grid.0[i].metrics.as_ref().is_none_or(|m| m.key != key) {
            let grid = &self.grid.0[i];
            let mut natural = vec![60f32 * zoom_f; grid.table.rows[0].len()];
            let mut minimum = vec![48f32 * zoom_f; natural.len()];
            // Sample at most 96 rows on initial layout so 500+ row tables do not
            // stall the first frame with thousands of DirectWrite shape calls.
            let total_rows = grid.table.rows.len();
            let sample_indices: Vec<usize> = if total_rows <= 96 {
                (0..total_rows).collect()
            } else {
                let mut indices: Vec<usize> = (0..48).collect();
                let remaining = total_rows - 48;
                let step = (remaining / 48).max(1);
                let mut idx = 48;
                while idx < total_rows && indices.len() < 96 {
                    indices.push(idx);
                    idx += step;
                }
                indices
            };
            for r in sample_indices {
                let row = &grid.table.rows[r];
                run.font.weight = if r == 0 {
                    FontWeight::BOLD
                } else {
                    FontWeight::NORMAL
                };
                for (c, cell) in row.iter().enumerate() {
                    let text = self
                        .parsed
                        .as_ref()
                        .unwrap()
                        .0
                        .read(cell.clone())
                        .unwrap_or_default();
                    let mut line = preview::row(
                        &grid.cells,
                        &text,
                        cell.start,
                        u64::MAX,
                        &run,
                        &theme,
                        font_size,
                    )
                    .unwrap_or_else(|| plain(text, &run, font_size, row_h));
                    line.apply_ink(&self.snapshot);
                    self.document_fonts.route(&mut line, &self.snapshot.roles);
                    let shape = line.shape(w);
                    let stops = shaping::Stops::new(&shape, &line.runs);
                    natural[c] = natural[c].max(f32::from(shape.width) + cell_pad_x * 2. + 2.);
                    for atom in line.atoms() {
                        minimum[c] = minimum[c].max(
                            f32::from(stops.x(atom.end) - stops.x(atom.start))
                                + cell_pad_x * 2.
                                + 2.,
                        );
                    }
                }
            }
            self.grid.0[i].metrics = Some(grid::ColumnMetrics {
                key,
                natural,
                minimum,
            });
        }
        let grid = &self.grid.0[i];
        let table = &grid.table;
        let r = grid.starts.partition_point(|s| *s <= at).saturating_sub(1);
        let mut next = grid.starts.get(r + 1).copied().unwrap_or(table.source.end);
        let composing = self
            .composition
            .as_ref()
            .filter(|c| at <= c.original.start && c.original.start < next);
        let delta = composing.map_or(0, |c| {
            c.text.len() as i64 - (c.original.end - c.original.start) as i64
        });
        next = next.saturating_add_signed(delta);
        let grid::ColumnMetrics {
            natural, minimum, ..
        } = grid.metrics.as_ref().unwrap();
        let borrow = (natural.iter().sum::<f32>() - width).clamp(0., MARGIN * 2. - 4.);
        let mut widths = papyrus_typeset::columns(natural, minimum, width + borrow);
        // Full-width tables: stretch narrow tables proportionally to fill the writing column
        // so they span the full writing column width cleanly.
        let total_w: f32 = widths.iter().sum();
        if total_w > 0. && total_w < width && !widths.is_empty() {
            let extra = width - total_w;
            for w_col in &mut widths {
                *w_col += extra * (*w_col / total_w);
            }
        }
        let max_scroll = (widths.iter().sum::<f32>() - width - borrow).max(0.);
        let mut scroll = self
            .table_scroll
            .filter(|s| s.0 == table.source.start)
            .map_or(0., |s| s.1)
            .min(max_scroll);
        if self.follow_caret
            && let Some((_, c)) = grid::cell_at(table, self.caret)
        {
            let left = widths[..c].iter().sum::<f32>();
            scroll = scroll
                .max(left + widths[c] - width - borrow)
                .min(left)
                .max(0.);
            self.table_scroll = Some((table.source.start, scroll));
        }
        let rect = self
            .rectangle()
            .filter(|(t, _, _)| t.source == table.source)
            .map(|(_, a, b)| (a, b));
        let mut x = origin.x - px(borrow / 2. + scroll);
        let mut height = 0f32;
        let first = state.rows.len();
        let mut spans = vec![];
        run.font.weight = if r == 0 {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        };
        let row_events: Vec<papyrus_markdown::SourceEvent> = if grid.has_inline_math {
            let row_start = table.rows[r].first().map_or(at, |c| c.start);
            let row_end = table.rows[r].last().map_or(next, |c| c.end);
            self.parsed
                .as_ref()
                .and_then(|(_, parsed, _)| {
                    let idx = parsed
                        .blocks
                        .partition_point(|b| b.source.end <= table.source.start);
                    parsed.blocks.get(idx).map(|b| {
                        let evs = &parsed.events[b.events.clone()];
                        let lo = evs.partition_point(|ev| ev.source.end < row_start);
                        evs[lo..]
                            .iter()
                            .take_while(|ev| ev.source.start <= row_end)
                            .filter(|ev| matches!(ev.event, pulldown_cmark::Event::InlineMath(_)))
                            .cloned()
                            .collect()
                    })
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let macro_env_hash =
            rich_media::macro_env_hash(self.parsed.as_ref().map(|(_, p, _)| p.as_ref()));
        for (c, range) in table.rows[r].iter().enumerate() {
            let editing = composing.is_some_and(|ime| {
                range.start <= ime.original.start && ime.original.end <= range.end
            });
            let mut mapped = range.clone();
            if composing.is_some_and(|ime| ime.original.start < range.start) {
                mapped.start = mapped.start.saturating_add_signed(delta);
                mapped.end = mapped.end.saturating_add_signed(delta);
            } else if editing {
                mapped.end = mapped.end.saturating_add_signed(delta);
            }
            let text = if editing {
                self.display_read(mapped.clone()).unwrap_or_default()
            } else {
                self.parsed
                    .as_ref()
                    .unwrap()
                    .0
                    .read(range.clone())
                    .unwrap_or_default()
            };
            let caret_in_cell = editing
                || (range.start <= self.caret
                    && self.caret <= range.end
                    && self.pending_edits.is_none());
            let mut line = if caret_in_cell {
                plain(text, &run, font_size, row_h)
            } else {
                preview::row(
                    &grid.cells,
                    &text,
                    range.start,
                    u64::MAX,
                    &run,
                    &theme,
                    font_size,
                )
                .unwrap_or_else(|| plain(text, &run, font_size, row_h))
            };
            line.align = table
                .alignments
                .get(c)
                .copied()
                .unwrap_or(papyrus_markdown::table::ColumnAlign::Left);
            let cell_width = (widths[c] - cell_pad_x * 2.).max(24.);
            line.apply_ink(&self.snapshot);
            self.document_fonts.route(&mut line, &self.snapshot.roles);
            let (mut line, inline, active_cell_math, _cell_diags) =
                if !row_events.is_empty() && !caret_in_cell {
                    let cell_events: Vec<_> = row_events
                        .iter()
                        .filter(|ev| ev.source.start >= range.start && ev.source.end <= range.end)
                        .cloned()
                        .collect();
                    inline_formulas(
                        line,
                        &cell_events,
                        u64::MAX,
                        self.read_only,
                        false,
                        cell_width,
                        &theme,
                        &self.snapshot,
                        macro_env_hash,
                        w,
                    )
                } else {
                    (line, vec![], None, vec![])
                };
            let _ = active_cell_math;
            if mapped.start != range.start {
                for (_, pos) in &mut line.boundaries {
                    *pos = pos.saturating_add_signed(delta);
                }
            }
            let mut inline = inline;
            if mapped.start != range.start {
                for obj in &mut inline {
                    obj.span = obj.span.start.saturating_add_signed(delta)
                        ..obj.span.end.saturating_add_signed(delta);
                }
            }
            let start = state.rows.len();
            let layout = Line {
                breaks: !line.boundaries.is_empty(),
                next: mapped.end + 1,
                source: mapped,
                origin: point(x + px(cell_pad_x), origin.y + px(cell_pad_y)),
                width: cell_width,
            };
            height = height.max(
                layout.wrap(
                    line,
                    &theme,
                    &self.snapshot,
                    macro_env_hash,
                    w,
                    state,
                    &inline,
                    self.composition.is_none().then_some(&mut self.shapes),
                ) + cell_pad_y * 2.,
            );
            spans.push((start..state.rows.len(), x));
            x += px(widths[c]);
        }
        let is_last_row = r + 1 == table.rows.len();
        for (c, (span, x)) in spans.into_iter().enumerate() {
            let bounds = Bounds::new(point(x, origin.y), size(px(widths[c]), px(height)));
            for row in &mut state.rows[span] {
                row.cell = Some(bounds);
            }
            let selected = rect.is_some_and(|(a, b)| {
                (a.0.min(b.0)..=a.0.max(b.0)).contains(&r)
                    && (a.1.min(b.1)..=a.1.max(b.1)).contains(&c)
            });
            state.cells.push(Cell {
                bounds,
                selected,
                header: r == 0,
                last_row: is_last_row,
                active: state.selection.is_empty()
                    && grid::cell_at(table, self.caret) == Some((r, c)),
            });
        }
        if first == state.rows.len() {
            height = row_h;
        }
        (next, height)
    }
}
