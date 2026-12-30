use super::*;
use papyrus_markdown::{BlockKind, table::Table};
use pulldown_cmark::TagEnd;

#[derive(Default)]
pub(super) struct Grids(pub Vec<Grid>);
pub(super) struct ColumnMetrics {
    pub key: (f32, f32, f32, Font),
    pub natural: Vec<f32>,
    pub minimum: Vec<f32>,
}
pub(super) struct Grid {
    pub block_index: usize,
    pub table: Table,
    pub cells: Projection,
    // Starts include the delimiter line in the header height.
    pub starts: Vec<u64>,
    pub metrics: Option<ColumnMetrics>,
    pub has_inline_math: bool,
}
impl Grids {
    #[allow(dead_code)]
    pub fn build(parsed: &ParsedDocument, source: &str) -> Self {
        Self::build_with_dialect(parsed, source, &papyrus_config::DialectOptions::default())
    }

    pub fn build_with_dialect(
        parsed: &ParsedDocument,
        source: &str,
        dialect: &papyrus_config::DialectOptions,
    ) -> Self {
        Self::build_with_dialect_offset(parsed, source, 0, dialect)
    }

    pub fn build_with_dialect_offset(
        parsed: &ParsedDocument,
        source: &str,
        base_offset: u64,
        dialect: &papyrus_config::DialectOptions,
    ) -> Self {
        let mut grids = vec![];
        for (block_index, block) in parsed.blocks.iter().enumerate() {
            if block.kind != BlockKind::Container(TagEnd::Table) {
                continue;
            }
            if block.source.start < base_offset {
                continue;
            }
            let rel_start = (block.source.start - base_offset) as usize;
            let rel_end = (block.source.end - base_offset) as usize;
            if rel_end > source.len() {
                continue;
            }
            let start = block.source.start;
            let text = &source[rel_start..rel_end];
            // Refuse a second, unbounded allocation of cell metadata.
            if text.len() > 4 * 1024 * 1024
                || text
                    .lines()
                    .any(|l| l.len() > MAX_EDITABLE_LINE_BYTES as usize)
                || text.matches('|').count() > 100_000
            {
                continue;
            }
            if let Some(table) = Table::parse(text, start) {
                let mut starts = vec![start];
                for (i, (pos, _)) in text.match_indices('\n').enumerate() {
                    if i > 0 && pos + 1 < text.len() {
                        starts.push(start + pos as u64 + 1);
                    }
                }
                if starts.len() == table.rows.len()
                    && !table.rows.is_empty()
                    && table.rows[0].len() <= 256
                {
                    let mut cells = Projection {
                        options_fingerprint: dialect.options_fingerprint(),
                        version: parsed.version,
                        content_id: parsed.content_id,
                        source_len: parsed.source_len,
                        blocks: vec![],
                    };
                    let mut ranges = table.rows.iter().flatten();
                    let events = &parsed.events[block.events.clone()];
                    let mut begin = 0;
                    let mut has_inline_math = false;
                    for (i, event) in events.iter().enumerate() {
                        match event.event {
                            pulldown_cmark::Event::InlineMath(_) => has_inline_math = true,
                            pulldown_cmark::Event::Start(pulldown_cmark::Tag::TableCell) => {
                                begin = i + 1
                            }
                            pulldown_cmark::Event::End(TagEnd::TableCell) => {
                                if let Some(range) = ranges.next() {
                                    let local_range =
                                        (range.start - base_offset)..(range.end - base_offset);
                                    let local_events: Vec<papyrus_markdown::SourceEvent> =
                                        if base_offset == 0 {
                                            Vec::new()
                                        } else {
                                            events[begin..i]
                                                .iter()
                                                .map(|ev| papyrus_markdown::SourceEvent {
                                                    event: ev.event.clone(),
                                                    source: (ev.source.start - base_offset)
                                                        ..(ev.source.end - base_offset),
                                                })
                                                .collect()
                                        };
                                    let ev_slice = if base_offset == 0 {
                                        &events[begin..i]
                                    } else {
                                        &local_events
                                    };
                                    if let Some(mut projected) =
                                        papyrus_markdown::projection::project_cell_with_dialect(
                                            source,
                                            local_range,
                                            ev_slice,
                                            dialect,
                                        )
                                    {
                                        if base_offset > 0 {
                                            projected.shift_source(base_offset as i64);
                                        }
                                        cells.blocks.push(Arc::new(projected));
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    grids.push(Grid {
                        block_index,
                        table,
                        starts,
                        metrics: None,
                        cells,
                        has_inline_math,
                    });
                }
            }
        }
        Self(grids)
    }
    pub fn index(&self, pos: u64) -> Option<usize> {
        let i = self
            .0
            .partition_point(|g| g.table.source.start <= pos)
            .checked_sub(1)?;
        (pos < self.0[i].table.source.end).then_some(i)
    }
}
type Rectangle<'a> = (&'a Table, (usize, usize), (usize, usize));
pub(super) enum Key {
    Next,
    Back,
    Enter,
    Break,
}
// Collapsed cells have two caret stops even if their last byte touches
// a pipe. Prefer a visible content boundary over the separator's affinity.
pub(super) fn cell_at(t: &Table, pos: u64) -> Option<(usize, usize)> {
    let row = t.rows.partition_point(|r| r[0].start <= pos).checked_sub(1);
    if let Some(r) = row
        && let Some(c) = t.rows[r]
            .iter()
            .position(|cell| cell.start <= pos && pos <= cell.end)
    {
        return Some((r, c));
    }
    t.locate(pos)
}
impl Editor {
    pub(super) fn rich(&self) -> bool {
        self.is_preview()
            && self.composition.is_none()
            && self.parsed.as_ref().is_some_and(|(_, p, _)| {
                p.version == self.document.version() && p.content_id == self.document.content_id()
            })
    }
    pub(super) fn active_grid(&self) -> Option<(&Table, usize, usize)> {
        if !self.rich() {
            return None;
        }
        let i = self
            .grid
            .index(self.caret)
            .or_else(|| self.grid.index(self.caret.checked_sub(1)?))?;
        let grid = &self.grid.0[i];
        let (r, c) = cell_at(&grid.table, self.caret)?;
        Some((&grid.table, r, c))
    }
    pub(super) fn grid_key(&mut self, key: Key, w: &Window, cx: &mut Context<Self>) -> bool {
        let Some((t, r, c)) = self.active_grid() else {
            return false;
        };
        let cols = t.rows[0].len();
        if self.anchor != self.caret && cell_at(t, self.anchor) != Some((r, c)) {
            return false;
        }
        let index = r * cols + c;
        let dest = match key {
            Key::Break => {
                self.update_text(self.range(), "<br>", w, cx);
                return true;
            }
            Key::Next => index + 1,
            Key::Back => index.saturating_sub(1),
            Key::Enter => index + cols,
        };
        if let Some(row) = t.rows.get(dest / cols) {
            self.move_to(row[dest % cols].start, false, w, cx);
        } else {
            let (pos, text, first) = t.append_row();
            let id = self.document.version();
            let target = if dest % cols == 0 {
                first
            } else {
                let mut full = self.display_read(t.source.clone()).unwrap_or_default();
                full.insert_str((pos - t.source.start) as usize, &text);
                Table::parse(&full, t.source.start)
                    .and_then(|new| new.rows.last()?.get(dest % cols).map(|r| r.start))
                    .unwrap_or(first)
            };
            self.update_text(pos..pos, &text, w, cx);
            if self.document.version() != id {
                self.move_to(target, false, w, cx);
            }
        }
        true
    }
    pub(super) fn grid_select(&mut self, w: &Window, cx: &mut Context<Self>) -> bool {
        let Some((t, r, c)) = self.active_grid() else {
            return false;
        };
        let cell = &t.rows[r][c];
        let selected = self.range();
        if selected == t.source {
            return false;
        }
        let range = if selected == *cell || selected.start < cell.start || selected.end > cell.end {
            t.source.clone()
        } else {
            cell.clone()
        };
        self.anchor = range.start;
        self.move_to(range.end, true, w, cx);
        true
    }
    pub(super) fn rectangle(&self) -> Option<Rectangle<'_>> {
        let (t, r, c) = self.active_grid()?;
        let a = cell_at(t, self.anchor)?;
        (a != (r, c) && self.range() != t.source).then_some((t, a, (r, c)))
    }
    pub(super) fn grid_delete(&mut self, w: &Window, cx: &mut Context<Self>) -> bool {
        let Some((t, a, b)) = self.rectangle() else {
            if self.range().is_empty()
                && let Some((t, r, c)) = self.active_grid()
            {
                let cell = &t.rows[r][c];
                if self.caret < cell.start || self.caret > cell.end {
                    return true;
                }
            }
            return false;
        };
        let Some(text) = self.display_read(t.source.clone()) else {
            return true;
        };
        let (range, replacement) = t.delete(&text, a, b);
        let start = t.source.start;
        let mut updated = text;
        updated.replace_range(
            (range.start - start) as usize..(range.end - start) as usize,
            &replacement,
        );
        let clearing = (a.0.min(b.0)..=a.0.max(b.0)).any(|r| {
            t.rows[r][a.1.min(b.1)..=a.1.max(b.1)]
                .iter()
                .any(|cell| !cell.is_empty())
        });
        let next = Table::parse(&updated, start).and_then(|t| {
            if !clearing {
                let row = &t.rows[a.0.min(b.0).min(t.rows.len() - 1)];
                let pos = row[a.1.min(b.1).min(row.len() - 1)].start;
                return Some((pos, pos));
            }
            Some((
                t.rows.get(a.0)?.get(a.1)?.start,
                t.rows.get(b.0)?.get(b.1)?.end,
            ))
        });
        let version = self.document.version();
        let anchor = self.anchor;
        self.anchor = self.caret;
        self.update_text(range, &replacement, w, cx);
        if self.document.version() == version {
            self.anchor = anchor;
        }
        if self.document.version() != version
            && let Some((anchor, caret)) = next
        {
            self.anchor = anchor;
            self.caret = caret;
            if clearing {
                self.pending_rectangle = Some((self.document.version(), anchor, caret));
            }
        }
        true
    }
    pub(super) fn grid_vertical(
        &mut self,
        down: bool,
        extend: bool,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.rich() {
            return false;
        }
        let block = if let Some((t, r, c)) = self.active_grid() {
            if let Some(row) = r
                .checked_add_signed(if down { 1 } else { -1 })
                .and_then(|i| t.rows.get(i))
            {
                self.move_to(row[c].start, extend, w, cx);
                return true;
            }
            t.source.clone()
        } else {
            let blocks = &self.parsed.as_ref().unwrap().1.blocks;
            let Some(b) = blocks.get(blocks.partition_point(|b| {
                b.source.end <= self.caret && b.source.end < self.document.len()
            })) else {
                return false;
            };
            if b.kind != BlockKind::Container(TagEnd::CodeBlock)
                || self.caret < b.source.start
                || self.caret > b.source.end
            {
                return false;
            }
            let Some(source) = self.display_read(b.source.clone()) else {
                return false;
            };
            let at = (self.caret - b.source.start) as usize;
            if (if down {
                source[at..].trim_end_matches(['\r', '\n'])
            } else {
                &source[..at]
            })
            .contains(['\n', '\r'])
            {
                return false;
            }
            b.source.clone()
        };
        if down && block.end < self.document.len() {
            self.move_to(block.end, extend, w, cx);
        } else if !down && block.start > 0 {
            self.move_to(self.previous_row(block.start), extend, w, cx);
        } else if !extend {
            let at = if down { block.end } else { block.start };
            let newline = self.preferred_newline.clone();
            if down && self.display_read(at.saturating_sub(1)..at).as_deref() == Some("\n") {
                self.move_to(at, false, w, cx);
            } else {
                self.update_text(at..at, &newline, w, cx);
                if !down {
                    self.move_to(0, false, w, cx);
                }
            }
        }
        true
    }

    pub fn table_add_row(&mut self, below: bool, w: &Window, cx: &mut Context<Self>) -> bool {
        let Some((t, r, _)) = self.active_grid() else {
            return false;
        };
        let Some(text) = self.display_read(t.source.clone()) else {
            return false;
        };
        let (range, repl, caret) = t.insert_row(&text, r, below);
        let plan = papyrus_core::EditPlan {
            base_version: self.document.version(),
            edits: vec![papyrus_core::Edit { range, text: repl }],
            selection_after: Some((papyrus_core::BytePos(caret), papyrus_core::BytePos(caret))),
        };
        self.apply_edit_plan(plan, w, cx).is_ok()
    }

    pub fn table_add_col(&mut self, after: bool, w: &Window, cx: &mut Context<Self>) -> bool {
        let Some((t, _, c)) = self.active_grid() else {
            return false;
        };
        let Some(text) = self.display_read(t.source.clone()) else {
            return false;
        };
        let (range, repl, caret) = t.insert_col(&text, c, after);
        let plan = papyrus_core::EditPlan {
            base_version: self.document.version(),
            edits: vec![papyrus_core::Edit { range, text: repl }],
            selection_after: Some((papyrus_core::BytePos(caret), papyrus_core::BytePos(caret))),
        };
        self.apply_edit_plan(plan, w, cx).is_ok()
    }

    pub fn table_delete_row(&mut self, w: &Window, cx: &mut Context<Self>) -> bool {
        let Some((t, r, _)) = self.active_grid() else {
            return false;
        };
        let Some(text) = self.display_read(t.source.clone()) else {
            return false;
        };
        let Some((range, repl, caret)) = t.delete_single_row(&text, r) else {
            return false;
        };
        let plan = papyrus_core::EditPlan {
            base_version: self.document.version(),
            edits: vec![papyrus_core::Edit { range, text: repl }],
            selection_after: Some((papyrus_core::BytePos(caret), papyrus_core::BytePos(caret))),
        };
        self.apply_edit_plan(plan, w, cx).is_ok()
    }

    pub fn table_delete_col(&mut self, w: &Window, cx: &mut Context<Self>) -> bool {
        let Some((t, _, c)) = self.active_grid() else {
            return false;
        };
        let Some(text) = self.display_read(t.source.clone()) else {
            return false;
        };
        let Some((range, repl, caret)) = t.delete_single_col(&text, c) else {
            return false;
        };
        let plan = papyrus_core::EditPlan {
            base_version: self.document.version(),
            edits: vec![papyrus_core::Edit { range, text: repl }],
            selection_after: Some((papyrus_core::BytePos(caret), papyrus_core::BytePos(caret))),
        };
        self.apply_edit_plan(plan, w, cx).is_ok()
    }

    pub fn table_prettify(&mut self, w: &Window, cx: &mut Context<Self>) -> bool {
        let Some((t, _, _)) = self.active_grid() else {
            return false;
        };
        let Some(text) = self.display_read(t.source.clone()) else {
            return false;
        };
        let (range, repl) = t.prettify(&text);
        let caret = range.start + 2;
        let plan = papyrus_core::EditPlan {
            base_version: self.document.version(),
            edits: vec![papyrus_core::Edit { range, text: repl }],
            selection_after: Some((papyrus_core::BytePos(caret), papyrus_core::BytePos(caret))),
        };
        self.apply_edit_plan(plan, w, cx).is_ok()
    }

    pub fn table_delete(&mut self, w: &Window, cx: &mut Context<Self>) -> bool {
        let Some((t, _, _)) = self.active_grid() else {
            return false;
        };
        let range = t.source.clone();
        let caret = range.start;
        let plan = papyrus_core::EditPlan {
            base_version: self.document.version(),
            edits: vec![papyrus_core::Edit {
                range,
                text: String::new(),
            }],
            selection_after: Some((papyrus_core::BytePos(caret), papyrus_core::BytePos(caret))),
        };
        self.apply_edit_plan(plan, w, cx).is_ok()
    }

    pub(super) fn grid_paste_tsv(&mut self, tsv: &str, w: &Window, cx: &mut Context<Self>) -> bool {
        if !tsv.contains('\t') && !tsv.contains('\n') {
            return false;
        }
        let Some((t, r, c)) = self.active_grid() else {
            return false;
        };
        let Some(text) = self.display_read(t.source.clone()) else {
            return false;
        };
        let Some((range, repl)) = t.paste_tsv(&text, r, c, tsv) else {
            return false;
        };
        let caret = range.start + 2;
        let plan = papyrus_core::EditPlan {
            base_version: self.document.version(),
            edits: vec![papyrus_core::Edit { range, text: repl }],
            selection_after: Some((papyrus_core::BytePos(caret), papyrus_core::BytePos(caret))),
        };
        self.apply_edit_plan(plan, w, cx).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::{AtomicBool, Document, Grids, TextRun, font, preview, rgb};
    fn parse(text: &str) -> Grids {
        let doc = Document::new(text);
        let parsed = papyrus_markdown::parse(&doc.snapshot(), &AtomicBool::new(false)).unwrap();
        Grids::build(&parsed, text)
    }
    #[test]
    fn table_projection_uses_global_ranges_and_original_delimiters() {
        let text = "前文\r\n\r\n| A | B |\r\n|---|---|\r\n| **中文** |  |\r\n\r\n尾声";
        let grids = parse(text);
        let grid = &grids.0[0];
        assert_eq!(grid.starts.len(), 2);
        assert_eq!(grid.starts[1], text.find("| **").unwrap() as u64);
        let a = &grid.table.rows[1][0];
        assert_eq!(&text[a.start as usize..a.end as usize], "**中文**");
        assert_eq!(
            grid.cells.block_at_source(a.start).unwrap().display(),
            "中文"
        );
        let b = grid.table.rows[1][1].clone();
        assert!(b.is_empty());
        assert_eq!(grid.table.locate(b.start), Some((1, 1)));
    }
    #[test]
    fn large_blocks_keep_deep_row_coordinates() {
        let mut text = String::from("| 项 | 说明 |\n|---|---|\n");
        for i in 0..500 {
            text.push_str(&format!("| {i} | **混排** |\n"))
        }
        text.push('\n');
        text.push_str(&"- 清单\n".repeat(1000));
        text.push_str("\n```rust\n");
        text.push_str(&"let x = 2;\n".repeat(5000));
        text.push_str("```\n\n");
        text.push_str(&"段落。\n\n".repeat(20_000));
        let doc = Document::new(&text);
        let parsed = papyrus_markdown::parse(&doc.snapshot(), &AtomicBool::new(false)).unwrap();
        let projection = papyrus_markdown::project(&parsed, &text).unwrap();
        let grids = Grids::build(&parsed, &text);
        let g = &grids.0[0];
        assert_eq!(g.starts.len(), 501);
        assert_eq!(g.table.locate(g.table.rows[500][1].start), Some((500, 1)));
        for needle in ["清单", "let x = 2;", "段落。"] {
            let start = text.rfind(needle).unwrap() as u64;
            let base = TextRun {
                len: 0,
                font: font("Microsoft YaHei UI"),
                color: rgb(0).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let theme = papyrus_theme::preset(papyrus_theme::ThemeId::default());
            let row = preview::row(&projection, needle, start, 0, &base, &theme, 16.).unwrap();
            assert_eq!(row.text, needle);
            assert_eq!(row.boundaries[0].1, start);
        }
    }

    #[test]
    fn huge_large_document_supports_windowed_preview_and_tables() {
        struct RepeatSource {
            chunk: Vec<u8>,
            total: u64,
        }
        impl papyrus_core::RangeSource for RepeatSource {
            fn len(&self) -> u64 {
                self.total
            }
            fn read_at(&self, offset: u64, buffer: &mut [u8]) -> std::io::Result<usize> {
                if offset >= self.total {
                    return Ok(0);
                }
                let avail = (self.total - offset).min(buffer.len() as u64) as usize;
                let mut written = 0;
                while written < avail {
                    let pos = ((offset + written as u64) % self.chunk.len() as u64) as usize;
                    let take = (avail - written).min(self.chunk.len() - pos);
                    buffer[written..written + take].copy_from_slice(&self.chunk[pos..pos + take]);
                    written += take;
                }
                Ok(avail)
            }
        }
        let unit = "## 章节\n\n**加粗** 正文\n\n| 列A | 列B |\n|---|---|\n| 1 | **值** |\n\n";
        let unit_len = unit.len() as u64;
        let repeats = (35 * 1024 * 1024) / unit_len + 1;
        let total = repeats * unit_len;
        let doc = Document::from_large(std::sync::Arc::new(RepeatSource {
            chunk: unit.as_bytes().to_vec(),
            total,
        }))
        .unwrap();
        assert!(doc.is_large());
        let win_start = (repeats / 2) * unit_len;
        let win_end = win_start + unit_len * 4;
        let dialect = papyrus_config::DialectOptions::default();
        let (parsed, projection, slice_text) = papyrus_markdown::parse_and_project_window(
            &doc.snapshot(),
            win_start..win_end,
            &dialect,
            &AtomicBool::new(false),
        )
        .unwrap();
        let grids = Grids::build_with_dialect_offset(&parsed, &slice_text, win_start, &dialect);
        assert_eq!(grids.0.len(), 4);
        assert!(grids.0[0].table.source.start >= win_start);
        assert!(
            projection
                .blocks
                .iter()
                .all(|b| b.source.start >= win_start)
        );
    }

    #[test]
    #[ignore = "release performance measurement"]
    fn bench_1gib_and_30gib_markdown_open_edit_and_windowed_preview() {
        use std::time::Instant;

        struct RepeatSource {
            chunk: Vec<u8>,
            total: u64,
        }
        impl papyrus_core::RangeSource for RepeatSource {
            fn len(&self) -> u64 {
                self.total
            }
            fn read_at(&self, offset: u64, buffer: &mut [u8]) -> std::io::Result<usize> {
                if offset >= self.total {
                    return Ok(0);
                }
                let avail = (self.total - offset).min(buffer.len() as u64) as usize;
                let mut written = 0;
                while written < avail {
                    let pos = ((offset + written as u64) % self.chunk.len() as u64) as usize;
                    let take = (avail - written).min(self.chunk.len() - pos);
                    buffer[written..written + take].copy_from_slice(&self.chunk[pos..pos + take]);
                    written += take;
                }
                Ok(avail)
            }
        }

        let unit = "## 超大文件章节\n\n这是一段 **加粗**、*斜体*、`code` 混合 Markdown 段落。\n\n| 列A | 列B | 列C |\n| --- | :---: | ---: |\n| 100 | **项目** | `OK` |\n\n";
        let unit_len = unit.len() as u64;
        let dialect = papyrus_config::DialectOptions::default();

        // --- 1 GiB: Open + Full Index + 1,000 Deep Edits + Windowed Preview ---
        let gib1 = ((1024u64 * 1024 * 1024) / unit_len + 1) * unit_len;
        let t_open_1g = Instant::now();
        let mut doc_1g = Document::from_large(std::sync::Arc::new(RepeatSource {
            chunk: unit.as_bytes().to_vec(),
            total: gib1,
        }))
        .expect("open 1 GiB");
        let open_1g_ms = t_open_1g.elapsed().as_secs_f64() * 1000.0;

        let t_idx_1g = Instant::now();
        let idx_1g = doc_1g
            .snapshot()
            .index(&AtomicBool::new(false))
            .expect("index 1 GiB");
        doc_1g.accept_index(&idx_1g).expect("accept 1 GiB index");
        let idx_1g_ms = t_idx_1g.elapsed().as_secs_f64() * 1000.0;

        let mut cursor = (gib1 / 2 / unit_len) * unit_len;
        let mut edit_ns = Vec::with_capacity(1_000);
        for i in 0..1_000u64 {
            let ch = if i % 5 == 0 { "中" } else { "a" };
            let s = Instant::now();
            doc_1g.replace(cursor..cursor, ch).expect("edit 1 GiB");
            edit_ns.push(s.elapsed().as_nanos());
            cursor += ch.len() as u64;
        }
        edit_ns.sort_unstable();
        let edit_1g_p50_us = edit_ns[500] as f64 / 1000.0;
        let edit_1g_p99_us = edit_ns[990] as f64 / 1000.0;

        let win_1g_start = (gib1 / 2 / unit_len) * unit_len;
        let (win_1g, _) = doc_1g
            .snapshot()
            .read_window(win_1g_start..(win_1g_start + 128 * 1024).min(doc_1g.len()))
            .expect("align 1 GiB window");
        let t_prev_1g = Instant::now();
        let (parsed_1g, proj_1g, slice_1g) = papyrus_markdown::parse_and_project_window(
            &doc_1g.snapshot(),
            win_1g.clone(),
            &dialect,
            &AtomicBool::new(false),
        )
        .expect("preview 1 GiB");
        let grids_1g =
            Grids::build_with_dialect_offset(&parsed_1g, &slice_1g, win_1g.start, &dialect);
        let prev_1g_ms = t_prev_1g.elapsed().as_secs_f64() * 1000.0;

        // --- 30 GiB (> u32::MAX): Open + Windowed Live Preview at 15 GiB & 29.99 GiB ---
        let gib30 = ((30u64 * 1024 * 1024 * 1024) / unit_len + 1) * unit_len;
        let t_open_30g = Instant::now();
        let doc_30g = Document::from_large(std::sync::Arc::new(RepeatSource {
            chunk: unit.as_bytes().to_vec(),
            total: gib30,
        }))
        .expect("open 30 GiB");
        let open_30g_ms = t_open_30g.elapsed().as_secs_f64() * 1000.0;

        let mid_30g = (gib30 / 2 / unit_len) * unit_len;
        let tail_30g = ((gib30 - 256 * 1024) / unit_len) * unit_len;

        let (win_mid, _) = doc_30g
            .snapshot()
            .read_window(mid_30g..(mid_30g + 128 * 1024).min(gib30))
            .expect("align 30 GiB mid window");
        let t_mid = Instant::now();
        let (parsed_mid, proj_mid, slice_mid) = papyrus_markdown::parse_and_project_window(
            &doc_30g.snapshot(),
            win_mid.clone(),
            &dialect,
            &AtomicBool::new(false),
        )
        .expect("preview 30 GiB mid");
        let grids_mid =
            Grids::build_with_dialect_offset(&parsed_mid, &slice_mid, win_mid.start, &dialect);
        let prev_30g_mid_ms = t_mid.elapsed().as_secs_f64() * 1000.0;

        let (win_tail, _) = doc_30g
            .snapshot()
            .read_window(tail_30g..(tail_30g + 128 * 1024).min(gib30))
            .expect("align 30 GiB tail window");
        let t_tail = Instant::now();
        let (parsed_tail, proj_tail, slice_tail) = papyrus_markdown::parse_and_project_window(
            &doc_30g.snapshot(),
            win_tail.clone(),
            &dialect,
            &AtomicBool::new(false),
        )
        .expect("preview 30 GiB tail");
        let grids_tail =
            Grids::build_with_dialect_offset(&parsed_tail, &slice_tail, win_tail.start, &dialect);
        let prev_30g_tail_ms = t_tail.elapsed().as_secs_f64() * 1000.0;

        assert!(!proj_1g.blocks.is_empty() && !grids_1g.0.is_empty());
        assert!(proj_mid.blocks[0].source.start >= mid_30g && !grids_mid.0.is_empty());
        assert!(proj_tail.blocks[0].source.start >= tail_30g && !grids_tail.0.is_empty());

        println!("=== 1 GiB & 30 GiB MARKDOWN BENCH ===");
        println!(
            "1GiB ({gib1} B): open={open_1g_ms:.3}ms index={idx_1g_ms:.1}ms index_mem={}B edit1000_p50={edit_1g_p50_us:.2}us edit1000_p99={edit_1g_p99_us:.2}us preview_128KiB={prev_1g_ms:.2}ms (blocks={} tables={})",
            idx_1g.memory_bytes(),
            proj_1g.blocks.len(),
            grids_1g.0.len(),
        );
        println!(
            "30GiB ({gib30} B): open={open_30g_ms:.3}ms preview_15GiB={prev_30g_mid_ms:.2}ms (blocks={} tables={}) preview_30GiB_tail={prev_30g_tail_ms:.2}ms (blocks={} tables={})",
            proj_mid.blocks.len(),
            grids_mid.0.len(),
            proj_tail.blocks.len(),
            grids_tail.0.len(),
        );
    }
}
