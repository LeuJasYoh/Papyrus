//! Pure source-ranged table model.
//!
//! This module is an independent MIT implementation. It turns the raw text of
//! one pulldown-cmark `Table` block into a rectangle of global byte ranges that
//! can be edited without re-parsing the whole document. It performs no layout,
//! no rendering and no navigation; the editor drives the cursor and selection.
//!
//! Source range conventions:
//! * Positions are UTF-8 byte offsets (`u64`); ranges are left-closed, right-open.
//! * [`Table::rows`] holds the *content* range of every cell: no padding
//!   whitespace and no `|` delimiters. The header is row `0`; the delimiter line
//!   is skipped. An empty cell is a zero-length range placed at the start of its
//!   slot (right after the opening delimiter), which doubles as a hit point.
//! * Every row has the same number of columns. A block that is ragged or whose
//!   delimiter line is malformed cannot be edited safely, so [`Table::parse`]
//!   returns `None` and the caller falls back to plain source editing.
//! * Escaped pipes (`\|`) are cell content, not delimiters. Leading/trailing
//!   pipes are optional. CRLF line endings are preserved byte-for-byte.

use std::ops::Range;

/// Horizontal alignment of a GFM table column parsed from the delimiter row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnAlign {
    Left,
    Center,
    Right,
}

/// A parsed, editable table bound to global source coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    /// The whole table block in global byte offsets.
    pub source: Range<u64>,
    /// Content ranges per cell. Row `0` is the header; the delimiter line is not
    /// represented. All rows have [`Table::cols`] entries.
    pub rows: Vec<Vec<Range<u64>>>,
    /// Per-column alignment parsed from the delimiter line (`:---`, `:---:`, `---:`).
    pub alignments: Vec<ColumnAlign>,
    /// Number of columns (shared by every row).
    cols: usize,
    /// Every physical line in source order, including the delimiter line.
    lines: Vec<Line>,
    /// Maps a public row index to its index in [`Table::lines`].
    row_line: Vec<usize>,
}

/// One physical line of the table, kept so edits can preserve untouched bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    /// Line content excluding its line ending (includes indent, pipes, cells).
    raw: Range<u64>,
    /// The line-ending bytes (`\n`, `\r\n`, or empty for a final unterminated line).
    eol: Range<u64>,
    /// Owned copy of the line ending, used by [`Table::append_row`].
    eol_text: String,
    /// Owned copy of the indent, used by [`Table::append_row`].
    indent_text: String,
    leading_pipe: bool,
    trailing_pipe: bool,
    /// Each cell's slot: padding + content + padding, between delimiters.
    slots: Vec<Range<u64>>,
    delimiter: bool,
}

/// Whitespace that may pad a cell or indent a row.
fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r')
}

/// Byte positions of unescaped `|` delimiters in a single line.
///
/// A pipe preceded by an odd number of consecutive backslashes is escaped and
/// belongs to the cell content; any other character resets the backslash run.
fn unescaped_pipes(line: &str) -> Vec<usize> {
    let mut pipes = Vec::new();
    let mut backslashes = 0usize;
    for (i, b) in line.bytes().enumerate() {
        match b {
            b'\\' => backslashes += 1,
            b'|' => {
                if backslashes.is_multiple_of(2) {
                    pipes.push(i);
                }
                backslashes = 0;
            }
            _ => backslashes = 0,
        }
    }
    pipes
}

/// Whether a trimmed delimiter-line cell is a valid GFM alignment spec.
fn parse_delimiter_align(text: &str) -> Option<ColumnAlign> {
    let t = text.trim_matches(|c| c == ' ' || c == '\t' || c == '\r');
    let left = t.starts_with(':');
    let right = t.ends_with(':');
    let inner = t.strip_prefix(':').unwrap_or(t);
    let inner = inner.strip_suffix(':').unwrap_or(inner);
    if inner.is_empty() || !inner.bytes().all(|b| b == b'-') {
        return None;
    }
    Some(match (left, right) {
        (true, true) => ColumnAlign::Center,
        (false, true) => ColumnAlign::Right,
        _ => ColumnAlign::Left,
    })
}

/// Slice `text` (which starts at global `base`) by a global byte range.
fn substr(text: &str, base: u64, from: u64, to: u64) -> &str {
    debug_assert!(base <= from && from <= to && to <= base + text.len() as u64);
    &text[(from - base) as usize..(to - base) as usize]
}

/// Trim a slot to its content range; an all-whitespace slot yields a zero-length
/// range at the slot start.
fn content_range(slot: &str, slot_start: u64) -> Range<u64> {
    let b = slot.as_bytes();
    match b.iter().position(|&x| !is_ws(x)) {
        Some(a) => {
            let z = b.iter().rposition(|&x| !is_ws(x)).unwrap() + 1;
            slot_start + a as u64..slot_start + z as u64
        }
        None => slot_start..slot_start,
    }
}

/// Parse one physical line (content without its ending) into a [`Line`].
fn parse_line(content: &str, eol: &str, gbase: u64) -> Line {
    let pipes = unescaped_pipes(content);
    let leading_pipe = !pipes.is_empty() && content[..pipes[0]].bytes().all(is_ws);
    let trailing_pipe =
        !pipes.is_empty() && content[pipes[pipes.len() - 1] + 1..].bytes().all(is_ws);

    // Split into segments around every unescaped pipe, then drop the whitespace
    // segment before a leading pipe and after a trailing pipe.
    let mut segs: Vec<Range<usize>> = Vec::new();
    let mut s = 0usize;
    for &p in &pipes {
        segs.push(s..p);
        s = p + 1;
    }
    segs.push(s..content.len());
    if leading_pipe {
        segs.remove(0);
    }
    if trailing_pipe {
        segs.pop();
    }

    let indent_local = if leading_pipe { 0..pipes[0] } else { 0..0 };
    let raw = gbase..gbase + content.len() as u64;
    let eol_range = raw.end..raw.end + eol.len() as u64;
    let slots = segs
        .into_iter()
        .map(|r| gbase + r.start as u64..gbase + r.end as u64)
        .collect();

    Line {
        raw,
        eol: eol_range,
        eol_text: eol.to_owned(),
        indent_text: content[indent_local].to_owned(),
        leading_pipe,
        trailing_pipe,
        slots,
        delimiter: false,
    }
}

impl Table {
    /// Parse the raw text of one pulldown-cmark `Table` block.
    ///
    /// `text` is the block's original source; `start` is its global byte offset.
    /// Returns `None` when the block is not a safely-editable rectangle (fewer
    /// than two lines, a malformed delimiter line, or mismatched column counts).
    pub fn parse(text: &str, start: u64) -> Option<Self> {
        if text.is_empty() {
            return None;
        }

        // Split into physical lines, tracking each line's local base offset and
        // separating CRLF / LF endings from the content.
        let mut phys: Vec<(&str, &str, usize)> = Vec::new();
        let mut base = 0usize;
        let mut rest = text;
        while !rest.is_empty() {
            let (content, eol, consumed) = match rest.find('\n') {
                Some(i) => {
                    let mut ce = i;
                    if ce > 0 && rest.as_bytes()[ce - 1] == b'\r' {
                        ce -= 1;
                    }
                    (&rest[..ce], &rest[ce..=i], i + 1)
                }
                None => (rest, "", rest.len()),
            };
            phys.push((content, eol, base));
            base += consumed;
            rest = &rest[consumed..];
        }
        if phys.len() < 2 {
            return None;
        }

        let mut lines: Vec<Line> = phys
            .into_iter()
            .map(|(content, eol, local_base)| parse_line(content, eol, start + local_base as u64))
            .collect();

        // The delimiter line is the second physical line.
        let cols = lines[0].slots.len();
        if cols == 0 || lines[1].slots.len() != cols {
            return None;
        }
        let alignments: Vec<ColumnAlign> = lines[1]
            .slots
            .iter()
            .map(|slot| parse_delimiter_align(substr(text, start, slot.start, slot.end)))
            .collect::<Option<Vec<_>>>()?;
        if lines.iter().any(|line| line.slots.len() != cols) {
            return None;
        }
        lines[1].delimiter = true;

        let mut rows: Vec<Vec<Range<u64>>> = Vec::new();
        let mut row_line: Vec<usize> = Vec::new();
        for (li, line) in lines.iter().enumerate() {
            if line.delimiter {
                continue;
            }
            let cells = line
                .slots
                .iter()
                .map(|slot| content_range(substr(text, start, slot.start, slot.end), slot.start))
                .collect();
            rows.push(cells);
            row_line.push(li);
        }

        Some(Table {
            source: start..start + text.len() as u64,
            rows,
            alignments,
            cols,
            lines,
            row_line,
        })
    }

    /// Number of columns shared by every row.
    pub fn cols(&self) -> usize {
        self.cols
    }

    /// Map a global byte position to its `(row, col)`, including cell padding and
    /// the pipes/indent that bound a cell. Returns `None` outside the table, on
    /// the delimiter line, or on a line ending.
    pub fn locate(&self, pos: u64) -> Option<(usize, usize)> {
        if pos < self.source.start || pos >= self.source.end {
            return None;
        }
        for (r, &li) in self.row_line.iter().enumerate() {
            let line = &self.lines[li];
            if pos < line.raw.start || pos >= line.raw.end {
                continue;
            }
            let slots = &line.slots;
            // Indent / leading pipe belongs to the first cell.
            if pos < slots[0].start {
                return Some((r, 0));
            }
            for (c, slot) in slots.iter().enumerate() {
                if pos >= slot.start && pos < slot.end {
                    return Some((r, c));
                }
                if slot.start == slot.end && pos == slot.start {
                    return Some((r, c));
                }
            }
            // On a delimiter pipe: internal pipes map to the cell on their right,
            // the trailing pipe to the last cell.
            for (c, slot) in slots.iter().enumerate() {
                if pos == slot.end {
                    return Some((r, (c + 1).min(slots.len() - 1)));
                }
            }
            return None;
        }
        None
    }

    /// The line ending to use for a new row, following the nearest existing style.
    fn default_eol(&self) -> String {
        for line in self.lines.iter().rev() {
            if !line.eol_text.is_empty() {
                return line.eol_text.clone();
            }
        }
        "\n".to_string()
    }

    /// Build an empty row appended after the last line.
    ///
    /// Returns `(insertion_point, text_to_insert, first_cell_cursor)`:
    /// * `insertion_point` is a global offset (always [`Table::source`]`.end`);
    /// * `text_to_insert` is the exact text to insert there (it terminates the
    ///   previous last line first when the block has no trailing newline);
    /// * `first_cell_cursor` is the absolute position of the new row's first cell.
    ///
    /// The new row mimics the last row's indent and padding, and the
    /// table's line-ending style.
    pub fn append_row(&self) -> (u64, String, u64) {
        let ref_line = &self.lines[*self.row_line.last().expect("table has rows")];
        let ref_cells = self.rows.last().expect("table has rows");

        let last_line = self.lines.last().expect("table has lines");
        let has_trailing_eol = !last_line.eol_text.is_empty();
        let eol = if has_trailing_eol {
            last_line.eol_text.clone()
        } else {
            self.default_eol()
        };

        // Recreate each reference cell's padding with empty content.
        let mut new_slots: Vec<String> = Vec::with_capacity(self.cols);
        for (slot, content) in ref_line.slots.iter().zip(ref_cells.iter()) {
            let lead = (content.start - slot.start) as usize;
            let trail = (slot.end - content.end) as usize;
            let pad = (lead + trail).max(1);
            new_slots.push(" ".repeat(pad));
        }

        let mut row = String::new();
        row.push_str(&ref_line.indent_text);
        // Empty outer cells require explicit pipes even in an unframed table.
        row.push('|');
        row.push_str(&new_slots.join("|"));
        row.push('|');
        let pos = self.source.end;
        let head = ref_line.indent_text.len() + 1;
        let mut insert = String::new();
        let first_offset = if has_trailing_eol {
            insert.push_str(&row);
            insert.push_str(&eol);
            head
        } else {
            insert.push_str(&eol);
            insert.push_str(&row);
            eol.len() + head
        };
        (pos, insert, pos + first_offset as u64)
    }

    /// A no-op edit (zero-length range, empty replacement).
    fn noop(&self) -> (Range<u64>, String) {
        (self.source.start..self.source.start, String::new())
    }

    /// Delete a rectangular selection, in two stages.
    ///
    /// `text` is the table block's original source (matching [`Table::source`]).
    /// `a` and `b` are `(row, col)` corners in the same indexing as [`Table::rows`]
    /// and [`Table::locate`]; the rectangle is their bounding box.
    ///
    /// * If any selected cell still has content, only the content of the selected
    ///   cells is cleared; padding, pipes and every unselected byte are preserved.
    /// * Once the rectangle is empty, structure is removed: whole rows when the
    ///   selection spans all columns, whole columns when it spans all rows, or the
    ///   entire table when it spans both. Removing the header promotes the first
    ///   remaining row and preserves the original delimiter. An already-empty proper
    ///   sub-rectangle has no structure to remove and yields a no-op.
    ///
    /// Returns `(range, replacement)` to apply to the source; the range is always
    /// within [`Table::source`].
    pub fn delete(&self, text: &str, a: (usize, usize), b: (usize, usize)) -> (Range<u64>, String) {
        let r0 = a.0.min(b.0);
        let r1 = a.0.max(b.0);
        let c0 = a.1.min(b.1);
        let c1 = a.1.max(b.1);
        if r1 >= self.rows.len() || c1 >= self.cols {
            return self.noop();
        }

        let any_nonempty =
            (r0..=r1).any(|r| (c0..=c1).any(|c| self.rows[r][c].start < self.rows[r][c].end));
        if any_nonempty {
            return self.clear_rect(text, r0, c0, r1, c1);
        }

        let all_cols = c0 == 0 && c1 == self.cols - 1;
        let all_rows = r0 == 0 && r1 == self.rows.len() - 1;
        if all_cols && all_rows {
            return (self.source.clone(), String::new());
        }
        if all_cols {
            if r0 == 0 {
                let promoted = &self.lines[self.row_line[r1 + 1]];
                let delimiter = &self.lines[1];
                let mut replacement = substr(
                    text,
                    self.source.start,
                    promoted.raw.start,
                    promoted.raw.end,
                )
                .to_owned();
                replacement.push_str(&delimiter.eol_text);
                replacement.push_str(substr(
                    text,
                    self.source.start,
                    delimiter.raw.start,
                    delimiter.raw.end,
                ));
                replacement.push_str(&promoted.eol_text);
                return (self.source.start..promoted.eol.end, replacement);
            }
            return self.delete_rows(r0, r1);
        }
        if all_rows {
            return self.delete_cols(text, c0, c1);
        }
        self.noop()
    }

    /// Clear the content of the selected rectangle, copying every other byte in
    /// the covered span verbatim.
    fn clear_rect(
        &self,
        text: &str,
        r0: usize,
        c0: usize,
        r1: usize,
        c1: usize,
    ) -> (Range<u64>, String) {
        // Clearing an unframed edge can turn the next pipe into an outer
        // delimiter. Supply explicit edges only on affected rows.
        if (r0..=r1).any(|r| {
            let line = &self.lines[self.row_line[r]];
            (c0 == 0 && !line.leading_pipe) || (c1 + 1 == self.cols && !line.trailing_pipe)
        }) {
            let first = self.lines[self.row_line[r0]].raw.start;
            let last = self.lines[self.row_line[r1]].raw.end;
            let mut out = String::new();
            let mut cursor = first;
            for r in r0..=r1 {
                let line = &self.lines[self.row_line[r]];
                out.push_str(substr(text, self.source.start, cursor, line.raw.start));
                cursor = line.raw.start;
                if c0 == 0 && !line.leading_pipe {
                    out.push('|')
                }
                for cell in &self.rows[r][c0..=c1] {
                    out.push_str(substr(text, self.source.start, cursor, cell.start));
                    cursor = cell.end;
                }
                out.push_str(substr(text, self.source.start, cursor, line.raw.end));
                cursor = line.raw.end;
                if c1 + 1 == self.cols && !line.trailing_pipe {
                    out.push('|')
                }
            }
            return (first..last, out);
        }
        let lo = self.rows[r0][c0].start;
        let hi = self.rows[r1][c1].end;
        let base = self.source.start;
        let mut out = String::new();
        let mut cursor = lo;
        for row in &self.rows[r0..=r1] {
            for cell in &row[c0..=c1] {
                out.push_str(substr(text, base, cursor, cell.start));
                cursor = cell.end; // drop the content
            }
        }
        out.push_str(substr(text, base, cursor, hi));
        (lo..hi, out)
    }

    /// Remove whole body rows `r0..=r1` (their full lines, including endings).
    fn delete_rows(&self, r0: usize, r1: usize) -> (Range<u64>, String) {
        let from = self.lines[self.row_line[r0]].raw.start;
        let to = self.lines[self.row_line[r1]].eol.end;
        (from..to, String::new())
    }

    /// Remove columns `c0..=c1` from every line, preserving the remaining cells,
    /// pipe style, indent and line endings byte-for-byte.
    fn delete_cols(&self, text: &str, c0: usize, c1: usize) -> (Range<u64>, String) {
        let base = self.source.start;
        let mut out = String::new();
        for line in &self.lines {
            out.push_str(&line.indent_text);
            if line.leading_pipe {
                out.push('|');
            }
            let mut first = true;
            for (c, slot) in line.slots.iter().enumerate() {
                if c >= c0 && c <= c1 {
                    continue;
                }
                if !first {
                    out.push('|');
                }
                out.push_str(substr(text, base, slot.start, slot.end));
                first = false;
            }
            if line.trailing_pipe {
                out.push('|');
            }
            out.push_str(&line.eol_text);
        }
        (self.source.clone(), out)
    }

    /// Insert an empty row above or below `at_row` (clamping above header to below header
    /// so the GFM header + delimiter structure remains valid).
    pub fn insert_row(&self, text: &str, at_row: usize, below: bool) -> (Range<u64>, String, u64) {
        let target_row = at_row.min(self.rows.len().saturating_sub(1));
        if below && target_row + 1 == self.rows.len() {
            let (pos, ins, caret) = self.append_row();
            return (pos..pos, ins, caret);
        }
        let eol = self.default_eol();
        let ref_line = &self.lines[*self.row_line.last().expect("table has rows")];
        let mut new_row = String::new();
        new_row.push_str(&ref_line.indent_text);
        new_row.push('|');
        for _ in 0..self.cols {
            new_row.push_str("  |");
        }
        // Row 0 is the header; inserting "above" row 0 inserts a new first body row right
        // after the delimiter, or if `target_row > 0` inserts directly before `row_line[target_row]`.
        let insert_pos = if below {
            let line_idx = if target_row == 0 {
                1 // delimiter line
            } else {
                self.row_line[target_row]
            };
            self.lines[line_idx].eol.end
        } else if target_row == 0 {
            self.lines[1].eol.end
        } else {
            self.lines[self.row_line[target_row]].raw.start
        };
        let _ = text;
        let insert_text = format!("{new_row}{eol}");
        let caret = insert_pos + ref_line.indent_text.len() as u64 + 2;
        (insert_pos..insert_pos, insert_text, caret)
    }

    /// Insert an empty column before or after `at_col` across header, delimiter, and all body rows.
    pub fn insert_col(&self, text: &str, at_col: usize, after: bool) -> (Range<u64>, String, u64) {
        let insert_at = if after {
            (at_col + 1).min(self.cols)
        } else {
            at_col.min(self.cols)
        };
        let base = self.source.start;
        let mut out = String::new();
        let mut caret = self.source.start;
        for (li, line) in self.lines.iter().enumerate() {
            out.push_str(&line.indent_text);
            out.push('|');
            for c in 0..=self.cols {
                if c == insert_at {
                    if li == 0 {
                        caret = self.source.start + out.len() as u64 + 1;
                    }
                    if line.delimiter {
                        out.push_str(" --- |");
                    } else {
                        out.push_str("  |");
                    }
                }
                if c < self.cols {
                    let slot = &line.slots[c];
                    out.push_str(substr(text, base, slot.start, slot.end));
                    out.push('|');
                }
            }
            out.push_str(&line.eol_text);
        }
        (self.source.clone(), out, caret)
    }

    /// Delete a single row (`at_row`). If only one row exists, deletes the whole table.
    pub fn delete_single_row(
        &self,
        text: &str,
        at_row: usize,
    ) -> Option<(Range<u64>, String, u64)> {
        if at_row >= self.rows.len() {
            return None;
        }
        if self.rows.len() <= 1 {
            return Some((self.source.clone(), String::new(), self.source.start));
        }
        if at_row == 0 {
            let promoted = &self.lines[self.row_line[1]];
            let delimiter = &self.lines[1];
            let base = self.source.start;
            let mut out = String::new();
            out.push_str(substr(text, base, promoted.raw.start, promoted.raw.end));
            out.push_str(&self.lines[0].eol_text);
            out.push_str(substr(text, base, delimiter.raw.start, delimiter.eol.end));
            let range = self.lines[0].raw.start..promoted.eol.end;
            let caret = self.source.start + promoted.indent_text.len() as u64 + 2;
            return Some((range, out, caret));
        }
        let (range, repl) = self.delete_rows(at_row, at_row);
        let prev_row = at_row.saturating_sub(1);
        let caret = self.rows[prev_row][0].start;
        Some((range, repl, caret))
    }

    /// Delete a single column (`at_col`) when the table has more than 1 column.
    pub fn delete_single_col(
        &self,
        text: &str,
        at_col: usize,
    ) -> Option<(Range<u64>, String, u64)> {
        if at_col >= self.cols || self.cols <= 1 {
            return None;
        }
        let (range, out) = self.delete_cols(text, at_col, at_col);
        Some((range, out, self.source.start + 2))
    }

    /// Prettify/align all columns cleanly while preserving alignment markers and line endings.
    pub fn prettify(&self, text: &str) -> (Range<u64>, String) {
        let base = self.source.start;
        let mut widths = vec![3usize; self.cols];
        for row in &self.rows {
            for (c, cell) in row.iter().enumerate() {
                let s = substr(text, base, cell.start, cell.end);
                let w: usize = s.chars().map(|ch| if ch.is_ascii() { 1 } else { 2 }).sum();
                widths[c] = widths[c].max(w);
            }
        }
        let mut out = String::new();
        let mut row_iter = self.rows.iter();
        for line in &self.lines {
            out.push_str(&line.indent_text);
            out.push('|');
            if line.delimiter {
                for (c, &w) in widths.iter().enumerate() {
                    let align = self.alignments.get(c).copied().unwrap_or(ColumnAlign::Left);
                    let dashes = match align {
                        ColumnAlign::Center => {
                            format!(":{}:", "-".repeat(w.saturating_sub(2).max(1)))
                        }
                        ColumnAlign::Right => {
                            format!("{}:", "-".repeat(w.saturating_sub(1).max(2)))
                        }
                        ColumnAlign::Left => "-".repeat(w.max(3)),
                    };
                    out.push(' ');
                    out.push_str(&dashes);
                    out.push_str(" |");
                }
            } else if let Some(cells) = row_iter.next() {
                for (c, cell) in cells.iter().enumerate() {
                    let s = substr(text, base, cell.start, cell.end);
                    let w: usize = s.chars().map(|ch| if ch.is_ascii() { 1 } else { 2 }).sum();
                    let pad = widths[c].saturating_sub(w);
                    out.push(' ');
                    out.push_str(s);
                    for _ in 0..pad {
                        out.push(' ');
                    }
                    out.push_str(" |");
                }
            }
            out.push_str(&line.eol_text);
        }
        (self.source.clone(), out)
    }

    /// Paste a tab/newline-separated TSV grid starting at `(start_row, start_col)`,
    /// automatically appending rows if needed and escaping literal `|` as `\|`.
    pub fn paste_tsv(
        &self,
        text: &str,
        start_row: usize,
        start_col: usize,
        tsv: &str,
    ) -> Option<(Range<u64>, String)> {
        if start_row >= self.rows.len() || start_col >= self.cols {
            return None;
        }
        let tsv_rows: Vec<Vec<String>> = tsv
            .lines()
            .map(|line| {
                line.split('\t')
                    .map(|cell| cell.trim().replace('|', r"\|"))
                    .collect()
            })
            .collect();
        if tsv_rows.is_empty() {
            return None;
        }
        let base = self.source.start;
        let total_rows = self.rows.len().max(start_row + tsv_rows.len());
        let mut grid: Vec<Vec<String>> = self
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|c| substr(text, base, c.start, c.end).to_string())
                    .collect()
            })
            .collect();
        while grid.len() < total_rows {
            grid.push(vec![String::new(); self.cols]);
        }
        for (dr, rvals) in tsv_rows.into_iter().enumerate() {
            for (dc, val) in rvals.into_iter().enumerate() {
                let tc = start_col + dc;
                if tc < self.cols {
                    grid[start_row + dr][tc] = val;
                }
            }
        }
        let eol = self.default_eol();
        let indent = &self.lines[0].indent_text;
        let delim_raw = substr(text, base, self.lines[1].raw.start, self.lines[1].raw.end);
        let trailing_eol = !self.lines.last().unwrap().eol_text.is_empty();
        let mut out = String::new();
        for (r, cells) in grid.iter().enumerate() {
            out.push_str(indent);
            out.push('|');
            for val in cells {
                out.push(' ');
                out.push_str(val);
                out.push_str(" |");
            }
            if r + 1 < grid.len() || trailing_eol {
                out.push_str(&eol);
            }
            if r == 0 {
                out.push_str(delim_raw);
                out.push_str(&eol);
            }
        }
        Some((self.source.clone(), out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Apply a `(range, replacement)` edit to a block that starts at `start`.
    fn apply(text: &str, start: u64, range: &Range<u64>, replacement: &str) -> String {
        let mut out = text.to_owned();
        out.replace_range(
            (range.start - start) as usize..(range.end - start) as usize,
            replacement,
        );
        out
    }

    fn cell<'a>(text: &'a str, t: &Table, r: usize, c: usize) -> &'a str {
        let range = &t.rows[r][c];
        &text[(range.start - t.source.start) as usize..(range.end - t.source.start) as usize]
    }

    const BASIC: &str = "| a | b |\n| --- | --- |\n| c | d |\n";

    #[test]
    fn parse_basic_ranges_and_global_offset() {
        let start = 100u64;
        let t = Table::parse(BASIC, start).expect("parse");
        assert_eq!(t.source, start..start + BASIC.len() as u64);
        assert_eq!(t.cols(), 2);
        assert_eq!(t.rows.len(), 2); // header + one body row, delimiter skipped
        assert_eq!(cell(BASIC, &t, 0, 0), "a");
        assert_eq!(cell(BASIC, &t, 0, 1), "b");
        assert_eq!(cell(BASIC, &t, 1, 0), "c");
        assert_eq!(cell(BASIC, &t, 1, 1), "d");
        // Content ranges exclude padding and pipes.
        let a = &t.rows[0][0];
        assert_eq!(a.start, start + 2); // "| a" -> 'a' at local 2
        assert_eq!(a.end, start + 3);
        // Every range is within source and ordered.
        for row in &t.rows {
            for range in row {
                assert!(t.source.start <= range.start && range.end <= t.source.end);
                assert!(range.start <= range.end);
            }
        }
    }

    #[test]
    fn parse_matches_consumer_line_count() {
        // grid.rs builds one Y-start per content row from newline positions and
        // requires starts.len() == rows.len().
        for text in [
            BASIC,
            "| a | b |\n| --- | --- |\n| c | d |",
            "a | b\n--- | ---\nc | d\n",
        ] {
            let t = Table::parse(text, 0).expect("parse");
            let mut starts = vec![0u64];
            for (i, (pos, _)) in text.match_indices('\n').enumerate() {
                if i > 0 && pos + 1 < text.len() {
                    starts.push(pos as u64 + 1);
                }
            }
            assert_eq!(starts.len(), t.rows.len(), "for {text:?}");
        }
    }

    #[test]
    fn optional_pipes_and_single_column() {
        let text = "a | b\n--- | ---\nc | d\n";
        let t = Table::parse(text, 0).expect("parse");
        assert_eq!(t.rows.len(), 2);
        assert_eq!(cell(text, &t, 0, 0), "a");
        assert_eq!(cell(text, &t, 1, 1), "d");

        let single = "head\n---\nbody\n";
        let t = Table::parse(single, 0).expect("single column");
        assert_eq!(t.cols(), 1);
        assert_eq!(cell(single, &t, 0, 0), "head");
        assert_eq!(cell(single, &t, 1, 0), "body");
    }

    #[test]
    fn escaped_pipes_are_content_not_delimiters() {
        let text = "| a\\|b | c |\n| --- | --- |\n| d | e |\n";
        let t = Table::parse(text, 0).expect("parse");
        assert_eq!(t.cols(), 2);
        assert_eq!(cell(text, &t, 0, 0), "a\\|b");
        assert_eq!(cell(text, &t, 0, 1), "c");

        // Even number of backslashes leaves the pipe a delimiter.
        let text = "| a\\\\| b |\n| --- | --- |\n| c | d |\n";
        let t = Table::parse(text, 0).expect("parse");
        assert_eq!(t.cols(), 2);
        assert_eq!(cell(text, &t, 0, 0), "a\\\\");
        assert_eq!(cell(text, &t, 0, 1), "b");

        // An escaped trailing pipe is content, not a trailing delimiter.
        let text = "a | b \\|\n--- | ---\nc | d\n";
        let t = Table::parse(text, 0).expect("parse");
        assert_eq!(t.cols(), 2);
        assert_eq!(cell(text, &t, 0, 1), "b \\|");
    }

    #[test]
    fn crlf_ranges_and_append_style() {
        let text = "| a | b |\r\n| --- | --- |\r\n| c | d |\r\n";
        let t = Table::parse(text, 0).expect("parse");
        assert_eq!(t.rows.len(), 2);
        assert_eq!(cell(text, &t, 0, 0), "a");
        assert_eq!(cell(text, &t, 1, 1), "d");
        let (pos, insert, first) = t.append_row();
        assert_eq!(pos, t.source.end);
        assert!(insert.contains("\r\n"), "new row keeps CRLF: {insert:?}");
        let updated = apply(text, 0, &(pos..pos), &insert);
        let t2 = Table::parse(&updated, 0).expect("reparse");
        assert_eq!(t2.rows.len(), 3);
        assert_eq!(first, t2.rows.last().unwrap()[0].start);
    }

    #[test]
    fn empty_cells_are_zero_length_hit_points() {
        let text = "| a |  |\n| --- | --- |\n|  | d |\n";
        let t = Table::parse(text, 0).expect("parse");
        let empty = &t.rows[0][1];
        assert_eq!(empty.start, empty.end);
        let empty2 = &t.rows[1][0];
        assert_eq!(empty2.start, empty2.end);
        // The zero-length point still locates to its cell.
        assert_eq!(t.locate(empty.start), Some((0, 1)));
        assert_eq!(t.locate(empty2.start), Some((1, 0)));
        assert_eq!(cell(text, &t, 0, 0), "a");
        assert_eq!(cell(text, &t, 1, 1), "d");
    }

    #[test]
    fn irregular_blocks_return_none() {
        assert!(Table::parse("", 0).is_none());
        assert!(Table::parse("| a |\n", 0).is_none()); // no delimiter line
        assert!(Table::parse("| a | b |\n| --- | --- |\n| c |\n", 0).is_none()); // ragged
        assert!(Table::parse("| a | b |\n| --- |\n| c | d |\n", 0).is_none()); // delimiter cols
        assert!(Table::parse("| a |\n| xxx |\n| c |\n", 0).is_none()); // bad delimiter
        assert!(Table::parse("| a |\n| : |\n| c |\n", 0).is_none()); // no dashes
        assert!(Table::parse("|\n|\n", 0).is_none()); // zero columns
    }

    #[test]
    fn delimiter_specs_with_alignment_are_accepted() {
        let text = "| a | b | c |\n| :--- | ---: | :---: |\n| 1 | 2 | 3 |\n";
        let t = Table::parse(text, 0).expect("parse");
        assert_eq!(t.cols(), 3);
        assert_eq!(cell(text, &t, 1, 2), "3");
    }

    #[test]
    fn locate_covers_content_padding_pipes_and_indent() {
        let text = "| a | b |\n| --- | --- |\n| c | d |\n";
        let t = Table::parse(text, 0).expect("parse");
        // Header line: "| a | b |"
        assert_eq!(t.locate(0), Some((0, 0))); // leading pipe
        assert_eq!(t.locate(1), Some((0, 0))); // padding
        assert_eq!(t.locate(2), Some((0, 0))); // 'a'
        assert_eq!(t.locate(3), Some((0, 0))); // padding
        assert_eq!(t.locate(4), Some((0, 1))); // internal pipe -> right cell
        assert_eq!(t.locate(6), Some((0, 1))); // 'b'
        assert_eq!(t.locate(8), Some((0, 1))); // trailing pipe
        // Body row.
        let body = text.find("| c").unwrap() as u64;
        assert_eq!(t.locate(body + 2), Some((1, 0))); // 'c'
        assert_eq!(t.locate(body + 6), Some((1, 1))); // 'd'
        // Delimiter line and line endings are not editable cells.
        let delim = text.find("| ---").unwrap() as u64;
        assert_eq!(t.locate(delim + 2), None);
        assert_eq!(t.locate(9), None); // header '\n'
        assert_eq!(t.locate(t.source.end), None);
        let offset = Table::parse(BASIC, 5).expect("parse");
        assert_eq!(offset.locate(4), None); // before source.start
    }

    #[test]
    fn locate_with_indent_and_no_leading_pipe() {
        let text = "  a | b\n  --- | ---\n  c | d\n";
        let t = Table::parse(text, 0).expect("parse");
        assert_eq!(cell(text, &t, 0, 0), "a");
        assert_eq!(t.locate(0), Some((0, 0))); // indent maps to first cell
        assert_eq!(t.locate(2), Some((0, 0))); // 'a'
        assert_eq!(t.locate(4), Some((0, 1))); // pipe -> right cell
    }

    #[test]
    fn append_row_basic_inserts_at_end_and_reparse() {
        let t = Table::parse(BASIC, 0).expect("parse");
        let (pos, insert, first) = t.append_row();
        assert_eq!(pos, t.source.end);
        assert!(insert.ends_with('\n'));
        let updated = apply(BASIC, 0, &(pos..pos), &insert);
        let t2 = Table::parse(&updated, 0).expect("reparse");
        assert_eq!(t2.rows.len(), t.rows.len() + 1);
        let last = t2.rows.last().unwrap();
        assert_eq!(last.len(), t.cols());
        for range in last {
            assert_eq!(range.start, range.end); // new cells are empty
        }
        assert_eq!(first, last[0].start);
        // Unselected original bytes are untouched.
        assert!(updated.starts_with(BASIC));
    }

    #[test]
    fn append_row_without_trailing_newline_terminates_previous_line() {
        let text = "| a | b |\n| --- | --- |\n| c | d |";
        let t = Table::parse(text, 0).expect("parse");
        let (pos, insert, first) = t.append_row();
        assert_eq!(pos, t.source.end);
        assert!(
            insert.starts_with('\n'),
            "must terminate the last line: {insert:?}"
        );
        let updated = apply(text, 0, &(pos..pos), &insert);
        let t2 = Table::parse(&updated, 0).expect("reparse");
        assert_eq!(t2.rows.len(), 3);
        assert_eq!(first, t2.rows.last().unwrap()[0].start);
    }

    #[test]
    fn append_unframed_row_remains_parseable() {
        let text = "a | b\n--- | ---\nc | d\n";
        let t = Table::parse(text, 0).expect("parse");
        let (_, insert, _) = t.append_row();
        let row = insert.trim_end_matches('\n');
        assert!(row.starts_with('|') && row.ends_with('|'));
        assert_eq!(row.matches('|').count(), 3);
        assert_eq!(
            Table::parse(&format!("{text}{insert}"), 0)
                .unwrap()
                .rows
                .len(),
            3
        );
    }

    #[test]
    fn delete_clears_rectangle_content_and_preserves_the_rest() {
        // 3 columns, 2 body rows; clear a 2x2 sub-rectangle.
        let text = "| a | b | x |\n| --- | --- | --- |\n| c | d | y |\n| e | f | z |\n";
        let t = Table::parse(text, 0).expect("parse");
        let (range, repl) = t.delete(text, (1, 0), (2, 1));
        let updated = apply(text, 0, &range, &repl);
        let t2 = Table::parse(&updated, 0).expect("reparse");
        assert_eq!(t2.rows.len(), t.rows.len());
        assert_eq!(t2.cols(), t.cols());
        // Cleared cells are empty.
        for (r, c) in [(1, 0), (1, 1), (2, 0), (2, 1)] {
            let range = &t2.rows[r][c];
            assert_eq!(range.start, range.end, "cell ({r},{c}) should be empty");
        }
        // Unselected cells keep their exact content.
        assert_eq!(cell(&updated, &t2, 0, 0), "a");
        assert_eq!(cell(&updated, &t2, 0, 2), "x");
        assert_eq!(cell(&updated, &t2, 1, 2), "y");
        assert_eq!(cell(&updated, &t2, 2, 2), "z");
        // Header and delimiter lines are byte-identical.
        assert!(updated.starts_with("| a | b | x |\n| --- | --- | --- |\n"));
    }

    #[test]
    fn delete_single_cell_content() {
        let t = Table::parse(BASIC, 0).expect("parse");
        let (range, repl) = t.delete(BASIC, (1, 0), (1, 0));
        assert_eq!(repl, "");
        assert_eq!(range, t.rows[1][0]);
        let updated = apply(BASIC, 0, &range, &repl);
        let t2 = Table::parse(&updated, 0).expect("reparse");
        assert_eq!(t2.rows[1][0].start, t2.rows[1][0].end);
        assert_eq!(cell(&updated, &t2, 1, 1), "d");
    }

    #[test]
    fn delete_empty_full_width_rows_removes_lines() {
        // Body row 1 is already empty across all columns.
        let text = "| a | b |\n| --- | --- |\n|  |  |\n| c | d |\n";
        let t = Table::parse(text, 0).expect("parse");
        let (range, repl) = t.delete(text, (1, 0), (1, 1));
        assert_eq!(repl, "");
        let updated = apply(text, 0, &range, &repl);
        assert_eq!(updated, "| a | b |\n| --- | --- |\n| c | d |\n");
        let t2 = Table::parse(&updated, 0).expect("reparse");
        assert_eq!(t2.rows.len(), 2);
        assert_eq!(cell(&updated, &t2, 1, 0), "c");
    }

    #[test]
    fn delete_empty_full_height_column_removes_column() {
        // Column 1 is empty in every row.
        let text = "| a |  | x |\n| --- | --- | --- |\n| c |  | y |\n";
        let t = Table::parse(text, 0).expect("parse");
        let (range, repl) = t.delete(text, (0, 1), (1, 1));
        assert_eq!(range, t.source);
        let updated = apply(text, 0, &range, &repl);
        let t2 = Table::parse(&updated, 0).expect("reparse");
        assert_eq!(t2.cols(), 2);
        assert_eq!(cell(&updated, &t2, 0, 0), "a");
        assert_eq!(cell(&updated, &t2, 0, 1), "x");
        assert_eq!(cell(&updated, &t2, 1, 0), "c");
        assert_eq!(cell(&updated, &t2, 1, 1), "y");
        // Delimiter line keeps the same number of columns.
        assert!(updated.contains("| --- | --- |"));
    }

    #[test]
    fn delete_empty_whole_table_removes_source() {
        let text = "|  |  |\n| --- | --- |\n|  |  |\n";
        let t = Table::parse(text, 0).expect("parse");
        let (range, repl) = t.delete(text, (0, 0), (1, 1));
        assert_eq!(range, t.source);
        assert_eq!(repl, "");
    }

    #[test]
    fn delete_with_content_then_structure_two_stage() {
        let text = "| a | b |\n| --- | --- |\n| c | d |\n";
        let t = Table::parse(text, 0).expect("parse");
        // Stage 1: full-width body row still has content -> clear only.
        let (range, repl) = t.delete(text, (1, 0), (1, 1));
        let cleared = apply(text, 0, &range, &repl);
        let t2 = Table::parse(&cleared, 0).expect("reparse after clear");
        assert_eq!(t2.rows.len(), 2); // structure intact
        // Stage 2: now empty -> remove the row.
        let (range2, repl2) = t2.delete(&cleared, (1, 0), (1, 1));
        assert_eq!(repl2, "");
        let removed = apply(&cleared, 0, &range2, &repl2);
        assert_eq!(removed, "| a | b |\n| --- | --- |\n");
        let t3 = Table::parse(&removed, 0).expect("reparse after remove");
        assert_eq!(t3.rows.len(), 1);
    }

    #[test]
    fn delete_empty_partial_rectangle_is_noop() {
        let text = "| a |  | x |\n| --- | --- | --- |\n| c |  | y |\n";
        let t = Table::parse(text, 0).expect("parse");
        // A proper sub-rectangle that is already empty (col 1, one row).
        let (range, repl) = t.delete(text, (1, 1), (1, 1));
        assert_eq!(repl, "");
        assert_eq!(range.start, range.end);
        let updated = apply(text, 0, &range, &repl);
        assert_eq!(updated, text);
    }

    #[test]
    fn clearing_unframed_edges_keeps_empty_cells() {
        let text = "A | B\n--- | ---\nx | y\np | q";
        let table = Table::parse(text, 0).unwrap();
        let (range, insert) = table.delete(text, (1, 0), (2, 1));
        let updated = apply(text, 0, &range, &insert);
        let table = Table::parse(&updated, 0).unwrap();
        assert_eq!(table.rows.len(), 3);
        assert!(table.rows[1..].iter().flatten().all(Range::is_empty));
    }

    #[test]
    fn delete_empty_header_keeps_unselected_rows() {
        let text = "|  |  |\n| :--- | ---: |\n| c | d |\n| e | f |";
        let t = Table::parse(text, 0).unwrap();
        let (range, repl) = t.delete(text, (0, 0), (0, 1));
        assert_eq!(
            apply(text, 0, &range, &repl),
            "| c | d |\n| :--- | ---: |\n| e | f |"
        );
    }

    #[test]
    fn delete_out_of_bounds_is_noop() {
        let t = Table::parse(BASIC, 0).expect("parse");
        let (range, repl) = t.delete(BASIC, (9, 9), (9, 9));
        assert_eq!(repl, "");
        assert_eq!(range.start, range.end);
    }

    #[test]
    fn delete_preserves_unselected_bytes_exactly() {
        let text = "| alpha | beta | gamma |\n| --- | --- | --- |\n| one | two | three |\n";
        let t = Table::parse(text, 0).expect("parse");
        let (range, repl) = t.delete(text, (1, 1), (1, 1));
        let updated = apply(text, 0, &range, &repl);
        // Only the word "two" disappears; every other byte is unchanged.
        assert_eq!(updated, text.replace("two", ""));
    }

    #[test]
    fn five_hundred_rows_parse_locate_append_and_edit_first_cell() {
        let mut text = String::from("| h0 | h1 |\n| --- | --- |\n");
        for i in 0..500 {
            text.push_str(&format!("| r{i}c0 | r{i}c1 |\n"));
        }
        let start = 4096u64;
        let t = Table::parse(&text, start).expect("parse 500 rows");
        assert_eq!(t.rows.len(), 501); // header + 500 body rows
        assert_eq!(t.cols(), 2);
        assert_eq!(t.source, start..start + text.len() as u64);

        // Spot-check first, middle and last rows.
        assert_eq!(cell(&text, &t, 0, 0), "h0");
        assert_eq!(cell(&text, &t, 250, 1), "r249c1");
        assert_eq!(cell(&text, &t, 500, 0), "r499c0");
        let last_cell = &t.rows[500][1];
        assert_eq!(t.locate(last_cell.start), Some((500, 1)));
        assert_eq!(t.locate(t.rows[0][0].start), Some((0, 0)));

        // Append a row and confirm the cursor lands in the new first cell.
        let (pos, insert, first) = t.append_row();
        assert_eq!(pos, t.source.end);
        let updated = apply(&text, start, &(pos..pos), &insert);
        let t2 = Table::parse(&updated, start).expect("reparse 501 rows");
        assert_eq!(t2.rows.len(), 502);
        assert_eq!(first, t2.rows.last().unwrap()[0].start);

        // Edit the first cell of the first body row (consumer "编辑首格").
        let (range, repl) = t.delete(&text, (1, 0), (1, 0));
        assert_eq!(repl, "");
        let edited = apply(&text, start, &range, &repl);
        let t3 = Table::parse(&edited, start).expect("reparse after first-cell edit");
        assert_eq!(t3.rows.len(), 501);
        assert_eq!(t3.rows[1][0].start, t3.rows[1][0].end);
        assert_eq!(cell(&edited, &t3, 1, 1), "r0c1");
        assert_eq!(cell(&edited, &t3, 500, 1), "r499c1");
    }

    #[test]
    fn unicode_cells_keep_raw_byte_ranges() {
        let text = "| 名称 | 值 |\n| --- | --- |\n| 甲 | 42 |\n";
        let t = Table::parse(text, 7).expect("parse");
        assert_eq!(cell(text, &t, 0, 0), "名称");
        assert_eq!(cell(text, &t, 1, 0), "甲");
        let range = &t.rows[1][0];
        assert!(text.is_char_boundary((range.start - 7) as usize));
        assert!(text.is_char_boundary((range.end - 7) as usize));
        assert_eq!(t.locate(range.start), Some((1, 0)));
    }

    #[test]
    fn parses_column_alignments_from_delimiter_row() {
        use super::ColumnAlign;
        let text = "| 左 | 中 | 右 | 默认 |\n| :--- | :---: | ---: | --- |\n| 1 | 2 | 3 | 4 |\n";
        let t = Table::parse(text, 0).expect("parse aligned table");
        assert_eq!(
            t.alignments,
            vec![
                ColumnAlign::Left,
                ColumnAlign::Center,
                ColumnAlign::Right,
                ColumnAlign::Left,
            ]
        );
    }

    #[test]
    fn structural_table_ops_insert_delete_prettify_and_paste_tsv() {
        let src = "| A | B |\n| :--- | ---: |\n| 1 | 2 |\n";
        let t = Table::parse(src, 0).unwrap();

        // Insert row below
        let (r, repl, _) = t.insert_row(src, 1, true);
        let s1 = apply(src, 0, &r, &repl);
        let t1 = Table::parse(&s1, 0).unwrap();
        assert_eq!(t1.rows.len(), 3);

        // Insert column after col 0
        let (r, repl, _) = t1.insert_col(&s1, 0, true);
        let s2 = apply(&s1, 0, &r, &repl);
        let t2 = Table::parse(&s2, 0).unwrap();
        assert_eq!(t2.cols(), 3);

        // Paste 2x2 TSV at (1, 0) with a pipe character inside a cell
        let (r, repl) = t2
            .paste_tsv(&s2, 1, 0, "中文|管道\t42\n第三行\t99")
            .unwrap();
        let s3 = apply(&s2, 0, &r, &repl);
        let t3 = Table::parse(&s3, 0).unwrap();
        assert_eq!(cell(&s3, &t3, 1, 0), r"中文\|管道");
        assert_eq!(cell(&s3, &t3, 1, 1), "42");
        assert_eq!(cell(&s3, &t3, 2, 0), "第三行");

        // Prettify keeps alignments and valid table structure
        let (r, repl) = t3.prettify(&s3);
        let s4 = apply(&s3, 0, &r, &repl);
        let t4 = Table::parse(&s4, 0).unwrap();
        assert_eq!(t4.cols(), 3);
        assert_eq!(t4.rows.len(), 3);

        // Delete row & delete col
        let (r, repl, _) = t4.delete_single_row(&s4, 2).unwrap();
        let s5 = apply(&s4, 0, &r, &repl);
        let t5 = Table::parse(&s5, 0).unwrap();
        assert_eq!(t5.rows.len(), 2);

        let (r, repl, _) = t5.delete_single_col(&s5, 1).unwrap();
        let s6 = apply(&s5, 0, &r, &repl);
        let t6 = Table::parse(&s6, 0).unwrap();
        assert_eq!(t6.cols(), 2);
    }
}
