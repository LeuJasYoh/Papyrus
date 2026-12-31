use std::collections::HashMap;
use std::io;

use pulldown_cmark::{Alignment, BlockQuoteKind, Event, HeadingLevel, Tag, TagEnd};

use super::{
    MAX_BLOCKS, MAX_IMAGES, MAX_INLINE_NESTING, MAX_NESTING, MAX_TABLE_CELLS, MAX_TABLE_COLS,
    MAX_TABLE_ROWS, MAX_TEXT_CHARS, invalid_data, invalid_input,
};

/// Inline styling accumulated from emphasis/strong/code/strikethrough tags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Style {
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) code: bool,
    pub(super) strike: bool,
    pub(super) underline: bool,
    pub(super) highlight: bool,
    pub(super) link: bool,
    pub(super) script: Option<Script>,
    pub(super) color: Option<[u8; 3]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Script {
    Sub,
    Super,
}

/// An inline fragment of a paragraph, heading or table cell.
#[derive(Clone)]
pub(super) enum Inline {
    Rich(crate::rich::Kind, String),
    Text { text: String, style: Style },
    Image { dest: String, alt: String },
    Break,
}

/// A table cell with optional `colspan`/`rowspan`, header flag, and alignment override.
#[derive(Clone)]
pub(super) struct TableCell {
    pub(super) inlines: Vec<Inline>,
    pub(super) colspan: usize,
    pub(super) rowspan: usize,
    pub(super) is_header: bool,
    pub(super) align: Option<Alignment>,
}

/// One slot in a normalized rectangular PDF table grid.
#[derive(Clone)]
pub(super) enum GridSlot {
    Origin(TableCell),
    Covered {
        origin_row: usize,
        origin_col: usize,
    },
}

/// Parsed YAML frontmatter metadata extracted without dumping raw YAML into the body.
#[derive(Clone, Default)]
pub(super) struct FrontmatterMeta {
    pub(super) title: Option<String>,
    pub(super) author: Option<String>,
    pub(super) date: Option<String>,
    pub(super) subtitle: Option<String>,
}

/// A block-level Markdown element.
pub(super) enum Block {
    /// Quiet document metadata header synthesized from YAML frontmatter when not
    /// already duplicated by the first H1 heading.
    MetaHeader {
        title: Option<String>,
        meta_line: Option<String>,
    },
    Heading {
        level: u8,
        inlines: Vec<Inline>,
    },
    Paragraph(Vec<Inline>),
    Code {
        lang: Option<String>,
        text: String,
    },
    List {
        ordered: bool,
        start: u64,
        items: Vec<Vec<Block>>,
    },
    Quote(Vec<Block>),
    Alert {
        kind: BlockQuoteKind,
        blocks: Vec<Block>,
    },
    Table {
        aligns: Vec<Alignment>,
        header_rows: usize,
        grid: Vec<Vec<GridSlot>>,
    },
    Footnotes(Vec<(usize, Vec<Block>)>),
    Rule,
}

/// Parse-time workload counters + document-scoped footnote & frontmatter registries.
#[derive(Default)]
struct Budget {
    dialect: papyrus_config::DialectOptions,
    blocks: usize,
    text_chars: usize,
    images: usize,
    table_cells: usize,
    frontmatter: Option<FrontmatterMeta>,
    footnote_numbers: HashMap<String, usize>,
    next_footnote: usize,
    footnote_defs: Vec<(String, Vec<Block>)>,
}

impl Budget {
    fn assign_footnote(&mut self, label: &str) -> usize {
        if let Some(&num) = self.footnote_numbers.get(label) {
            return num;
        }
        self.next_footnote += 1;
        let num = self.next_footnote;
        self.footnote_numbers.insert(label.to_owned(), num);
        num
    }
    fn block(&mut self) -> io::Result<()> {
        self.blocks += 1;
        if self.blocks > MAX_BLOCKS {
            return Err(invalid_input("markdown block count exceeds the limit"));
        }
        Ok(())
    }

    fn text(&mut self, text: &str) -> io::Result<()> {
        self.text_chars += text.chars().count();
        if self.text_chars > MAX_TEXT_CHARS {
            return Err(invalid_input("markdown text volume exceeds the limit"));
        }
        Ok(())
    }

    fn image(&mut self) -> io::Result<()> {
        self.images += 1;
        if self.images > MAX_IMAGES {
            return Err(invalid_input("markdown image count exceeds the limit"));
        }
        Ok(())
    }

    fn cell(&mut self) -> io::Result<()> {
        self.table_cells += 1;
        if self.table_cells > MAX_TABLE_CELLS {
            return Err(invalid_input("markdown table cell count exceeds the limit"));
        }
        Ok(())
    }
}

type Events<'a> = std::iter::Peekable<Box<dyn Iterator<Item = Event<'a>> + 'a>>;

#[cfg(test)]
pub(super) fn parse_document(source: &str) -> io::Result<Vec<Block>> {
    parse_with_options(source, &Default::default())
}

pub(super) fn parse_with_options(
    source: &str,
    dialect: &papyrus_config::DialectOptions,
) -> io::Result<Vec<Block>> {
    let options = papyrus_markdown::options_from_dialect(dialect);
    let norm = papyrus_markdown::math_input::input(source, options, dialect);
    let iter: Box<dyn Iterator<Item = Event<'_>> + '_> =
        Box::new(crate::rich::export_events(source, &norm, options, dialect));
    let mut events = iter.peekable();
    let mut budget = Budget {
        dialect: dialect.clone(),
        ..Default::default()
    };
    let mut blocks = parse_blocks(&mut events, &mut budget, 0)?;

    // Synthesize a clean frontmatter metadata header only when metadata contains
    // author/date/subtitle or a title that does not duplicate the leading H1.
    if let Some(meta) = budget.frontmatter.take() {
        let first_h1 = blocks.iter().find_map(|b| match b {
            Block::Heading { level: 1, inlines } => Some(flatten_text(inlines).trim().to_owned()),
            _ => None,
        });
        let display_title = meta.title.filter(|t| {
            first_h1
                .as_deref()
                .is_none_or(|h1| !h1.eq_ignore_ascii_case(t.trim()))
        });
        let mut parts = Vec::new();
        if let Some(sub) = meta.subtitle.filter(|s| !s.trim().is_empty()) {
            parts.push(sub);
        }
        if let Some(author) = meta.author.filter(|s| !s.trim().is_empty()) {
            parts.push(author);
        }
        if let Some(date) = meta.date.filter(|s| !s.trim().is_empty()) {
            parts.push(date);
        }
        let meta_line = (!parts.is_empty()).then(|| parts.join(" · "));
        if display_title.is_some() || meta_line.is_some() {
            blocks.insert(
                0,
                Block::MetaHeader {
                    title: display_title,
                    meta_line,
                },
            );
        }
    }

    // Emit collected footnote definitions cleanly at the end in sequential reference order.
    if !budget.footnote_defs.is_empty() {
        let mut numbered: Vec<(usize, Vec<Block>)> = Vec::new();
        for (label, body) in std::mem::take(&mut budget.footnote_defs) {
            let num = budget.assign_footnote(&label);
            numbered.push((num, body));
        }
        numbered.sort_by_key(|(n, _)| *n);
        blocks.push(Block::Footnotes(numbered));
    }

    Ok(blocks)
}

/// Parse a block sequence, stopping (without consuming) at the next end tag.
fn parse_blocks(
    events: &mut Events<'_>,
    budget: &mut Budget,
    depth: usize,
) -> io::Result<Vec<Block>> {
    if depth > MAX_NESTING {
        return Err(invalid_input("markdown nesting exceeds the limit"));
    }
    let mut blocks = Vec::new();
    while let Some(event) = events.peek().cloned() {
        match event {
            Event::End(_) => break,
            Event::Rule => {
                events.next();
                budget.block()?;
                blocks.push(Block::Rule);
            }
            // Tight items omit paragraph tags. Stop before nested blocks
            // and leave the item end for the enclosing list parser.
            event if is_inline_event(&event) => {
                let inlines = inline_run(events, budget, None, 0)?;
                if has_content(&inlines) {
                    budget.block()?;
                    blocks.push(Block::Paragraph(inlines));
                }
            }
            Event::Start(tag) => {
                events.next();
                match tag {
                    Tag::Paragraph => {
                        let inlines = collect_inlines(events, budget, TagEnd::Paragraph, 0)?;
                        if has_content(&inlines) {
                            budget.block()?;
                            blocks.push(Block::Paragraph(inlines));
                        }
                    }
                    Tag::Heading { level, .. } => {
                        let inlines = collect_inlines(events, budget, TagEnd::Heading(level), 0)?;
                        budget.block()?;
                        blocks.push(Block::Heading {
                            level: heading_level(level),
                            inlines,
                        });
                    }
                    Tag::CodeBlock(kind) => {
                        let mut text = String::new();
                        for event in events.by_ref() {
                            match event {
                                Event::Text(part) => {
                                    budget.text(&part)?;
                                    text.push_str(&part);
                                }
                                Event::End(TagEnd::CodeBlock) => break,
                                _ => {}
                            }
                        }
                        budget.block()?;
                        let lang = match kind {
                            pulldown_cmark::CodeBlockKind::Fenced(info) => {
                                if let Some(kind) = crate::rich::fenced(&info, &budget.dialect) {
                                    blocks.push(Block::Paragraph(vec![Inline::Rich(kind, text)]));
                                    continue;
                                }
                                let trimmed = info.trim();
                                (!trimmed.is_empty()).then(|| trimmed.to_string())
                            }
                            pulldown_cmark::CodeBlockKind::Indented => None,
                        };
                        blocks.push(Block::Code { lang, text });
                    }
                    Tag::List(start) => {
                        let mut items = Vec::new();
                        loop {
                            match events.peek().cloned() {
                                Some(Event::End(TagEnd::List(_))) => {
                                    events.next();
                                    break;
                                }
                                Some(Event::Start(Tag::Item)) => {
                                    events.next();
                                    let item = parse_blocks(events, budget, depth + 1)?;
                                    expect_end(events, |end| matches!(end, TagEnd::Item))?;
                                    items.push(item);
                                }
                                None => break,
                                _ => {
                                    events.next();
                                }
                            }
                        }
                        budget.block()?;
                        blocks.push(Block::List {
                            ordered: start.is_some(),
                            start: start.unwrap_or(1),
                            items,
                        });
                    }
                    Tag::BlockQuote(kind) => {
                        let inner = parse_blocks(events, budget, depth + 1)?;
                        expect_end(events, |end| matches!(end, TagEnd::BlockQuote(_)))?;
                        budget.block()?;
                        if let Some(kind) = kind {
                            blocks.push(Block::Alert {
                                kind,
                                blocks: inner,
                            });
                        } else {
                            blocks.push(Block::Quote(inner));
                        }
                    }
                    Tag::Table(aligns) => {
                        if aligns.len() > MAX_TABLE_COLS {
                            return Err(invalid_input("table column count exceeds the limit"));
                        }
                        let mut header: Vec<Vec<Inline>> = Vec::new();
                        let mut rows: Vec<Vec<Vec<Inline>>> = Vec::new();
                        loop {
                            match events.peek().cloned() {
                                Some(Event::End(TagEnd::Table)) => {
                                    events.next();
                                    break;
                                }
                                Some(Event::Start(Tag::TableHead)) => {
                                    events.next();
                                    if let Some(row) =
                                        parse_table_row(events, budget, TagEnd::TableHead)?
                                    {
                                        header = row;
                                    }
                                    expect_end(events, |end| matches!(end, TagEnd::TableHead))?;
                                }
                                Some(Event::Start(Tag::TableRow)) => {
                                    events.next();
                                    if let Some(row) =
                                        parse_table_row(events, budget, TagEnd::TableRow)?
                                    {
                                        if rows.len() >= MAX_TABLE_ROWS {
                                            return Err(invalid_input(
                                                "table row count exceeds the limit",
                                            ));
                                        }
                                        rows.push(row);
                                    }
                                    expect_end(events, |end| matches!(end, TagEnd::TableRow))?;
                                }
                                None => break,
                                _ => {
                                    events.next();
                                }
                            }
                        }
                        budget.block()?;
                        let col_count = aligns
                            .len()
                            .max(header.len())
                            .max(rows.iter().map(Vec::len).max().unwrap_or(0));
                        let mut grid =
                            Vec::with_capacity(usize::from(!header.is_empty()) + rows.len());
                        let header_rows = usize::from(!header.is_empty());
                        if !header.is_empty() {
                            let mut hrow = Vec::with_capacity(col_count);
                            for c in 0..col_count {
                                hrow.push(GridSlot::Origin(TableCell {
                                    inlines: header.get(c).cloned().unwrap_or_default(),
                                    colspan: 1,
                                    rowspan: 1,
                                    is_header: true,
                                    align: None,
                                }));
                            }
                            grid.push(hrow);
                        }
                        for row in rows {
                            let mut brow = Vec::with_capacity(col_count);
                            for c in 0..col_count {
                                brow.push(GridSlot::Origin(TableCell {
                                    inlines: row.get(c).cloned().unwrap_or_default(),
                                    colspan: 1,
                                    rowspan: 1,
                                    is_header: false,
                                    align: None,
                                }));
                            }
                            grid.push(brow);
                        }
                        blocks.push(Block::Table {
                            aligns,
                            header_rows,
                            grid,
                        });
                    }
                    Tag::FootnoteDefinition(label) => {
                        let body = parse_blocks(events, budget, depth + 1)?;
                        expect_end(events, |end| matches!(end, TagEnd::FootnoteDefinition))?;
                        budget.footnote_defs.push((label.into_string(), body));
                    }
                    Tag::MetadataBlock(kind) => {
                        let mut raw = String::new();
                        while let Some(Event::Text(_)) = events.peek() {
                            if let Some(Event::Text(fragment)) = events.next() {
                                budget.text(&fragment)?;
                                raw.push_str(&fragment);
                            }
                        }
                        expect_end(events, |end| *end == TagEnd::MetadataBlock(kind))?;
                        let parsed = parse_yaml_frontmatter(&raw);
                        if budget.frontmatter.is_none() {
                            budget.frontmatter = Some(parsed);
                        }
                    }
                    Tag::HtmlBlock => {
                        let mut raw = String::new();
                        while let Some(Event::Html(_)) = events.peek() {
                            if let Some(Event::Html(fragment)) = events.next() {
                                raw.push_str(&fragment);
                            }
                        }
                        expect_end(events, |end| matches!(end, TagEnd::HtmlBlock))?;
                        if crate::rich::is_standalone_svg(&raw) {
                            budget.text(&raw)?;
                            budget.block()?;
                            blocks.push(Block::Paragraph(vec![Inline::Rich(
                                crate::rich::Kind::Svg,
                                raw,
                            )]));
                            continue;
                        }
                        if crate::rich::has_standalone_svg_wrapper(&raw)
                            || papyrus_markdown::html_block::is_svg_html_block(&raw)
                        {
                            budget.text(&raw)?;
                            budget.block()?;
                            blocks.push(Block::Code {
                                lang: None,
                                text: raw,
                            });
                            continue;
                        }
                        if let Some(html_table) =
                            papyrus_markdown::html_block::parse_static_html_table(&raw)
                            && let Some(table_block) =
                                convert_html_table_to_pdf_block(html_table, budget)?
                        {
                            budget.block()?;
                            blocks.push(table_block);
                            continue;
                        }
                        let block = papyrus_markdown::Block {
                            source: 0..raw.len() as u64,
                            events: 0..0,
                            kind: papyrus_markdown::BlockKind::Container(TagEnd::HtmlBlock),
                        };
                        let projected =
                            papyrus_markdown::html_block::project_html_block(&block, &raw);
                        let mut inlines = Vec::new();
                        for line in projected.display().lines().filter(|s| !s.trim().is_empty()) {
                            if !inlines.is_empty() {
                                inlines.push(Inline::Break);
                            }
                            push_text(&mut inlines, line, Style::default(), budget)?;
                        }
                        if has_content(&inlines) {
                            budget.block()?;
                            blocks.push(Block::Paragraph(inlines));
                        }
                    }
                    other => {
                        let _ = other;
                        skip_container(events)?;
                    }
                }
            }
            _ => return Err(invalid_data("unexpected markdown block event")),
        }
    }
    Ok(blocks)
}

/// Consume one table row; returns its cells, or `None` at the row end.
///
/// `pulldown-cmark` wraps body cells in `TableRow` but puts header cells
/// directly inside `TableHead`, so the end tag that terminates the row differs
/// between the two and is passed in by the caller.
fn parse_table_row(
    events: &mut Events<'_>,
    budget: &mut Budget,
    stop: TagEnd,
) -> io::Result<Option<Vec<Vec<Inline>>>> {
    let mut cells = Vec::new();
    loop {
        match events.peek().cloned() {
            Some(Event::End(end)) if end == stop => break,
            Some(Event::Start(Tag::TableCell)) => {
                events.next();
                budget.cell()?;
                let cell = collect_inlines(events, budget, TagEnd::TableCell, 0)?;
                if cells.len() >= MAX_TABLE_COLS {
                    return Err(invalid_input("table column count exceeds the limit"));
                }
                cells.push(cell);
            }
            None => break,
            _ => {
                events.next();
            }
        }
    }
    Ok(if cells.is_empty() { None } else { Some(cells) })
}

/// Convert a parsed static HTML table into a span-preserving PDF `Block::Table`
/// that retains true `colspan`/`rowspan` topology, multi-row headers, and per-cell alignment.
fn convert_html_table_to_pdf_block(
    table: papyrus_markdown::html_block::HtmlTable,
    budget: &mut Budget,
) -> io::Result<Option<Block>> {
    if table.rows.is_empty() || table.rows.len() > MAX_TABLE_ROWS {
        return Ok(None);
    }
    let mut raw_grid: Vec<Vec<Option<GridSlot>>> = Vec::new();
    let mut row_all_headers: Vec<bool> = Vec::new();
    let mut col_aligns: Vec<Alignment> = Vec::new();

    for (r_idx, row) in table.rows.iter().enumerate() {
        while raw_grid.len() <= r_idx {
            raw_grid.push(Vec::new());
            row_all_headers.push(false);
        }
        let all_headers = !row.is_empty() && row.iter().all(|c| c.is_header);
        if all_headers {
            row_all_headers[r_idx] = true;
        }
        let mut c_idx = 0usize;
        for cell in row {
            while c_idx < raw_grid[r_idx].len() && raw_grid[r_idx][c_idx].is_some() {
                c_idx += 1;
            }
            let colspan = cell.colspan.clamp(1, MAX_TABLE_COLS);
            let rowspan = cell.rowspan.clamp(1, 64);
            if c_idx + colspan > MAX_TABLE_COLS {
                return Ok(None);
            }
            let mut inlines = Vec::new();
            for (line_idx, part) in cell.text.split('\n').enumerate() {
                if line_idx > 0 {
                    inlines.push(Inline::Break);
                }
                if !part.is_empty() {
                    push_text(&mut inlines, part, Style::default(), budget)?;
                }
            }
            let cell_align = (cell.align != Alignment::None).then_some(cell.align);
            // Measure how many consecutive rows we can actually claim without colliding
            // with an earlier rowspan slot.
            let mut actual_rowspan = 0usize;
            for dr in 0..rowspan {
                let target_r = r_idx + dr;
                if target_r >= MAX_TABLE_ROWS {
                    return Ok(None);
                }
                while raw_grid.len() <= target_r {
                    raw_grid.push(Vec::new());
                    row_all_headers.push(false);
                }
                if raw_grid[target_r].len() < c_idx + colspan {
                    raw_grid[target_r].resize(c_idx + colspan, None);
                }
                if (0..colspan).any(|dc| raw_grid[target_r][c_idx + dc].is_some()) {
                    if dr == 0 {
                        // Overlap on the origin row itself: shrink colspan if needed.
                        break;
                    }
                    break;
                }
                actual_rowspan += 1;
            }
            let actual_rowspan = actual_rowspan.max(1);
            let mut actual_colspan = 0usize;
            for dc in 0..colspan {
                if raw_grid[r_idx][c_idx + dc].is_none() {
                    actual_colspan += 1;
                } else {
                    break;
                }
            }
            if actual_colspan == 0 {
                continue;
            }
            budget.cell()?;
            raw_grid[r_idx][c_idx] = Some(GridSlot::Origin(TableCell {
                inlines,
                colspan: actual_colspan,
                rowspan: actual_rowspan,
                is_header: cell.is_header,
                align: cell_align,
            }));
            for dr in 0..actual_rowspan {
                for dc in 0..actual_colspan {
                    if dr == 0 && dc == 0 {
                        continue;
                    }
                    raw_grid[r_idx + dr][c_idx + dc] = Some(GridSlot::Covered {
                        origin_row: r_idx,
                        origin_col: c_idx,
                    });
                }
            }
            if col_aligns.len() < c_idx + actual_colspan {
                col_aligns.resize(c_idx + actual_colspan, Alignment::None);
            }
            if actual_colspan == 1
                && cell.align != Alignment::None
                && col_aligns[c_idx] == Alignment::None
            {
                col_aligns[c_idx] = cell.align;
            }
            c_idx += actual_colspan;
        }
    }

    let col_count = raw_grid.iter().map(Vec::len).max().unwrap_or(0);
    if col_count == 0 || col_count > MAX_TABLE_COLS {
        return Ok(None);
    }
    col_aligns.resize(col_count, Alignment::None);

    // Count contiguous leading rows whose origin cells are all `<th>`.
    let mut header_rows = 0usize;
    for (r_idx, row) in raw_grid.iter().enumerate() {
        let has_origin = row
            .iter()
            .any(|slot| matches!(slot, Some(GridSlot::Origin(_))));
        let all_origin_headers = row.iter().all(|slot| match slot {
            Some(GridSlot::Origin(cell)) => cell.is_header,
            Some(GridSlot::Covered {
                origin_row,
                origin_col,
            }) => {
                *origin_row <= r_idx
                    && matches!(
                        raw_grid.get(*origin_row).and_then(|r| r.get(*origin_col)),
                        Some(Some(GridSlot::Origin(origin))) if origin.is_header
                    )
            }
            None => true,
        });
        if (row_all_headers[r_idx] || (has_origin && all_origin_headers)) && all_origin_headers {
            header_rows += 1;
        } else {
            break;
        }
    }

    let total_rows = raw_grid.len();
    let mut grid: Vec<Vec<GridSlot>> = Vec::with_capacity(total_rows);
    for mut row in raw_grid {
        row.resize(col_count, None);
        let mut out_row = Vec::with_capacity(col_count);
        for slot in row {
            match slot {
                Some(s) => out_row.push(s),
                None => {
                    budget.cell()?;
                    out_row.push(GridSlot::Origin(TableCell {
                        inlines: Vec::new(),
                        colspan: 1,
                        rowspan: 1,
                        is_header: false,
                        align: None,
                    }));
                }
            }
        }
        grid.push(out_row);
    }

    // Clamp any header cell whose rowspan crosses into the body so header repetition
    // never splits a merged cell across header/body boundaries.
    if header_rows > 0 && header_rows < total_rows {
        for r in 0..header_rows {
            for c in 0..col_count {
                let overflow = match &mut grid[r][c] {
                    GridSlot::Origin(cell) if r + cell.rowspan > header_rows => {
                        let old = cell.rowspan;
                        cell.rowspan = header_rows - r;
                        Some((cell.colspan, old))
                    }
                    _ => None,
                };
                if let Some((cspan, old_rspan)) = overflow {
                    for row in grid
                        .iter_mut()
                        .take((r + old_rspan).min(total_rows))
                        .skip(header_rows)
                    {
                        for slot in row.iter_mut().take((c + cspan).min(col_count)).skip(c) {
                            *slot = GridSlot::Origin(TableCell {
                                inlines: Vec::new(),
                                colspan: 1,
                                rowspan: 1,
                                is_header: false,
                                align: None,
                            });
                        }
                    }
                }
            }
        }
    }

    Ok(Some(Block::Table {
        aligns: col_aligns,
        header_rows,
        grid,
    }))
}

/// Parse simple single-line YAML frontmatter fields (`title`, `author`, `date`, `subtitle`)
/// without introducing an external YAML dependency or dumping raw YAML blocks into the PDF body.
fn parse_yaml_frontmatter(raw: &str) -> FrontmatterMeta {
    let mut meta = FrontmatterMeta::default();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let val = value
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .trim()
            .to_owned();
        if val.is_empty() {
            continue;
        }
        match key.as_str() {
            "title" => meta.title = Some(val),
            "author" => meta.author = Some(val),
            "date" => meta.date = Some(val),
            "subtitle" => meta.subtitle = Some(val),
            _ => {}
        }
    }
    meta
}

fn is_inline_event(event: &Event<'_>) -> bool {
    match event {
        Event::End(_) | Event::Rule => false,
        Event::Start(tag) => matches!(
            tag,
            Tag::Emphasis
                | Tag::Strong
                | Tag::Strikethrough
                | Tag::Link { .. }
                | Tag::Image { .. }
                | Tag::Superscript
                | Tag::Subscript
        ),
        _ => true,
    }
}

/// Collect inline content until (and including) the `stop` end tag.
fn collect_inlines(
    events: &mut Events<'_>,
    budget: &mut Budget,
    stop: TagEnd,
    depth: usize,
) -> io::Result<Vec<Inline>> {
    inline_run(events, budget, Some(stop), depth)
}

fn inline_run(
    events: &mut Events<'_>,
    budget: &mut Budget,
    stop: Option<TagEnd>,
    depth: usize,
) -> io::Result<Vec<Inline>> {
    if depth > MAX_INLINE_NESTING {
        return Err(invalid_input("markdown inline nesting exceeds the limit"));
    }
    let mut out = Vec::new();
    while stop.is_some() || events.peek().is_some_and(is_inline_event) {
        let Some(event) = events.next() else {
            return Err(invalid_data("unexpected end of markdown events"));
        };
        match event {
            Event::End(end) if Some(end) == stop => return Ok(out),
            Event::End(_) => return Err(invalid_data("unbalanced markdown events")),
            Event::Text(text) => {
                let mut combined = text.into_string();
                while let Some(Event::Text(_)) = events.peek() {
                    if let Some(Event::Text(more)) = events.next() {
                        combined.push_str(&more);
                    }
                }
                push_markdown_text(&mut out, &combined, budget)?;
            }
            Event::Code(text) => {
                budget.text(&text)?;
                let text = sanitize_inline(&text);
                if !text.is_empty() {
                    out.push(Inline::Text {
                        text,
                        style: Style {
                            code: true,
                            ..Style::default()
                        },
                    });
                }
            }
            Event::SoftBreak => {
                out.push(Inline::Text {
                    text: " ".to_string(),
                    style: Style::default(),
                });
            }
            Event::HardBreak => out.push(Inline::Break),
            Event::TaskListMarker(checked) => {
                out.push(Inline::Text {
                    text: if checked { "[x] " } else { "[ ] " }.to_string(),
                    style: Style::default(),
                });
            }
            Event::Start(Tag::Emphasis) => {
                let mut inner = collect_inlines(events, budget, TagEnd::Emphasis, depth + 1)?;
                apply_style(&mut inner, |style| style.italic = true);
                out.extend(inner);
            }
            Event::Start(Tag::Strong) => {
                let mut inner = collect_inlines(events, budget, TagEnd::Strong, depth + 1)?;
                apply_style(&mut inner, |style| style.bold = true);
                out.extend(inner);
            }
            Event::Start(Tag::Strikethrough) => {
                let mut inner = collect_inlines(events, budget, TagEnd::Strikethrough, depth + 1)?;
                apply_style(&mut inner, |style| style.strike = true);
                out.extend(inner);
            }
            Event::Start(Tag::Link { .. }) => {
                // Links render as their styled plain text; destinations are dropped.
                let mut inner = collect_inlines(events, budget, TagEnd::Link, depth + 1)?;
                apply_style(&mut inner, |style| style.link = true);
                out.extend(inner);
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                let inner = collect_inlines(events, budget, TagEnd::Image, depth + 1)?;
                budget.image()?;
                out.push(Inline::Image {
                    dest: dest_url.to_string(),
                    alt: flatten_text(&inner),
                });
            }
            Event::Start(Tag::Superscript) => {
                let mut inner = collect_inlines(events, budget, TagEnd::Superscript, depth + 1)?;
                apply_style(&mut inner, |style| style.script = Some(Script::Super));
                out.extend(inner);
            }
            Event::Start(Tag::Subscript) => {
                let mut inner = collect_inlines(events, budget, TagEnd::Subscript, depth + 1)?;
                apply_style(&mut inner, |style| style.script = Some(Script::Sub));
                out.extend(inner);
            }
            Event::Start(other) => {
                let _ = other;
                skip_container(events)?;
            }
            Event::InlineMath(src) if !budget.dialect.enable_inline_math => {
                push_text(&mut out, &format!("${src}$"), Style::default(), budget)?
            }
            Event::InlineMath(src) => {
                budget.text(&src)?;
                out.push(Inline::Rich(crate::rich::Kind::Inline, src.to_string()));
            }
            Event::DisplayMath(src) => {
                if papyrus_markdown::macro_only_names(&src).is_some() {
                    continue;
                }
                budget.text(&src)?;
                out.push(Inline::Rich(crate::rich::Kind::Display, src.to_string()));
            }
            Event::FootnoteReference(label) => {
                let num = budget.assign_footnote(&label);
                push_text(
                    &mut out,
                    &num.to_string(),
                    Style {
                        script: Some(Script::Super),
                        link: true,
                        ..Style::default()
                    },
                    budget,
                )?;
            }
            Event::Html(raw) | Event::InlineHtml(raw) => {
                if papyrus_markdown::html_block::is_svg_html_block(&raw) {
                    let (svg_buf, closed) = crate::rich::collect_inline_svg(&raw, events);
                    budget.text(&svg_buf)?;
                    if closed && crate::rich::is_standalone_svg(&svg_buf) {
                        out.push(Inline::Rich(crate::rich::Kind::InlineSvg, svg_buf));
                    } else {
                        push_text(&mut out, &svg_buf, Style::default(), budget)?;
                    }
                } else if let Some(tag) = papyrus_markdown::html_block::parse_open_tag(&raw) {
                    match tag.name.as_str() {
                        "br" => out.push(Inline::Break),
                        "img" => push_text(
                            &mut out,
                            tag.alt.or(tag.src).as_deref().unwrap_or("[image]"),
                            Style::default(),
                            budget,
                        )?,
                        "b" | "strong" | "i" | "em" | "u" | "ins" | "mark" | "sub" | "sup"
                        | "kbd" | "code" | "samp" | "tt" | "s" | "del" | "strike"
                            if !tag.self_closing =>
                        {
                            let mut inner =
                                collect_inline_html_tag(events, budget, &tag.name, depth + 1)?;
                            apply_inline_html_style(&mut inner, &tag.name);
                            out.extend(inner);
                        }
                        _ => {}
                    }
                }
            }
            Event::Rule => return Err(invalid_data("unexpected inline rule")),
        }
    }
    Ok(out)
}

/// Collect inline content nested inside an opening inline HTML tag (e.g. `<b>...</b>`)
/// until the matching closing tag is encountered or the enclosing block/inline container ends.
fn collect_inline_html_tag(
    events: &mut Events<'_>,
    budget: &mut Budget,
    tag_name: &str,
    depth: usize,
) -> io::Result<Vec<Inline>> {
    if depth > MAX_INLINE_NESTING {
        return Err(invalid_input("markdown inline nesting exceeds the limit"));
    }
    let mut out = Vec::new();
    while let Some(peeked) = events.peek() {
        match peeked {
            Event::End(_) | Event::Rule => break,
            Event::Start(tag) if !is_inline_event(&Event::Start(tag.clone())) => break,
            Event::Html(raw) | Event::InlineHtml(raw) if is_matching_close_tag(raw, tag_name) => {
                events.next();
                break;
            }
            _ => {}
        }
        let Some(event) = events.next() else {
            break;
        };
        match event {
            Event::Text(text) => {
                let mut combined = text.into_string();
                while let Some(Event::Text(_)) = events.peek() {
                    if let Some(Event::Text(more)) = events.next() {
                        combined.push_str(&more);
                    }
                }
                push_markdown_text(&mut out, &combined, budget)?;
            }
            Event::Code(text) => {
                budget.text(&text)?;
                let text = sanitize_inline(&text);
                if !text.is_empty() {
                    out.push(Inline::Text {
                        text,
                        style: Style {
                            code: true,
                            ..Style::default()
                        },
                    });
                }
            }
            Event::SoftBreak => out.push(Inline::Text {
                text: " ".to_string(),
                style: Style::default(),
            }),
            Event::HardBreak => out.push(Inline::Break),
            Event::Start(Tag::Emphasis) => {
                let mut inner = collect_inlines(events, budget, TagEnd::Emphasis, depth + 1)?;
                apply_style(&mut inner, |style| style.italic = true);
                out.extend(inner);
            }
            Event::Start(Tag::Strong) => {
                let mut inner = collect_inlines(events, budget, TagEnd::Strong, depth + 1)?;
                apply_style(&mut inner, |style| style.bold = true);
                out.extend(inner);
            }
            Event::Start(Tag::Strikethrough) => {
                let mut inner = collect_inlines(events, budget, TagEnd::Strikethrough, depth + 1)?;
                apply_style(&mut inner, |style| style.strike = true);
                out.extend(inner);
            }
            Event::Start(Tag::Link { .. }) => {
                let mut inner = collect_inlines(events, budget, TagEnd::Link, depth + 1)?;
                apply_style(&mut inner, |style| style.link = true);
                out.extend(inner);
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                let inner = collect_inlines(events, budget, TagEnd::Image, depth + 1)?;
                budget.image()?;
                out.push(Inline::Image {
                    dest: dest_url.to_string(),
                    alt: flatten_text(&inner),
                });
            }
            Event::Start(Tag::Superscript) => {
                let mut inner = collect_inlines(events, budget, TagEnd::Superscript, depth + 1)?;
                apply_style(&mut inner, |style| style.script = Some(Script::Super));
                out.extend(inner);
            }
            Event::Start(Tag::Subscript) => {
                let mut inner = collect_inlines(events, budget, TagEnd::Subscript, depth + 1)?;
                apply_style(&mut inner, |style| style.script = Some(Script::Sub));
                out.extend(inner);
            }
            Event::InlineMath(src) if !budget.dialect.enable_inline_math => {
                push_text(&mut out, &format!("${src}$"), Style::default(), budget)?
            }
            Event::InlineMath(src) => {
                budget.text(&src)?;
                out.push(Inline::Rich(crate::rich::Kind::Inline, src.to_string()));
            }
            Event::FootnoteReference(label) => {
                let num = budget.assign_footnote(&label);
                push_text(
                    &mut out,
                    &num.to_string(),
                    Style {
                        script: Some(Script::Super),
                        link: true,
                        ..Style::default()
                    },
                    budget,
                )?;
            }
            Event::Html(raw) | Event::InlineHtml(raw) => {
                if let Some(tag) = papyrus_markdown::html_block::parse_open_tag(&raw) {
                    match tag.name.as_str() {
                        "br" => out.push(Inline::Break),
                        "img" => push_text(
                            &mut out,
                            tag.alt.or(tag.src).as_deref().unwrap_or("[image]"),
                            Style::default(),
                            budget,
                        )?,
                        "b" | "strong" | "i" | "em" | "u" | "ins" | "mark" | "sub" | "sup"
                        | "kbd" | "code" | "samp" | "tt" | "s" | "del" | "strike"
                            if !tag.self_closing =>
                        {
                            let mut inner =
                                collect_inline_html_tag(events, budget, &tag.name, depth + 1)?;
                            apply_inline_html_style(&mut inner, &tag.name);
                            out.extend(inner);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

fn is_matching_close_tag(raw: &str, expected: &str) -> bool {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("</").and_then(|s| s.strip_suffix('>')) else {
        return false;
    };
    rest.trim().eq_ignore_ascii_case(expected)
}

fn apply_inline_html_style(inlines: &mut [Inline], tag_name: &str) {
    match tag_name {
        "b" | "strong" => apply_style(inlines, |s| s.bold = true),
        "i" | "em" => apply_style(inlines, |s| s.italic = true),
        "u" | "ins" => apply_style(inlines, |s| s.underline = true),
        "mark" => apply_style(inlines, |s| s.highlight = true),
        "sub" => apply_style(inlines, |s| s.script = Some(Script::Sub)),
        "sup" => apply_style(inlines, |s| s.script = Some(Script::Super)),
        "kbd" | "code" | "samp" | "tt" => apply_style(inlines, |s| s.code = true),
        "s" | "del" | "strike" => apply_style(inlines, |s| s.strike = true),
        _ => {}
    }
}

/// Skip a container whose start tag was already consumed.
fn skip_container(events: &mut Events<'_>) -> io::Result<()> {
    let mut depth = 1usize;
    for event in events.by_ref() {
        match event {
            Event::Start(_) => depth += 1,
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Ok(());
                }
            }
            _ => {}
        }
    }
    Err(invalid_data("unexpected end of markdown events"))
}

fn expect_end(events: &mut Events<'_>, matches: impl Fn(&TagEnd) -> bool) -> io::Result<()> {
    match events.next() {
        Some(Event::End(end)) if matches(&end) => Ok(()),
        _ => Err(invalid_data("unbalanced markdown events")),
    }
}

/// Intraword scripts (H~2~O, x^2^), highlights (==mark==), and wiki-links
/// (`[[target|alias]]`) are plain text in pulldown-cmark. Only scan ordinary
/// Markdown text, never code, URLs, math or HTML.
fn push_markdown_text(out: &mut Vec<Inline>, text: &str, budget: &mut Budget) -> io::Result<()> {
    let expanded = strip_wiki_link_delimiters(text);
    let text = expanded.as_ref();
    use papyrus_markdown::dialect_scan::{InlineExtKind, scan_text_extensions};
    let mut start = 0;
    if (budget.dialect.enable_subscript && text.contains('~'))
        || (budget.dialect.enable_superscript && text.contains('^'))
        || (budget.dialect.enable_highlight && text.contains("=="))
    {
        for item in scan_text_extensions(text, &budget.dialect, true) {
            let style = match item.kind {
                InlineExtKind::Subscript => Style {
                    script: Some(Script::Sub),
                    ..Style::default()
                },
                InlineExtKind::Superscript => Style {
                    script: Some(Script::Super),
                    ..Style::default()
                },
                InlineExtKind::Highlight => Style {
                    highlight: true,
                    ..Style::default()
                },
                _ => continue,
            };
            push_text(out, &text[start..item.full.start], Style::default(), budget)?;
            push_text(out, &text[item.inner], style, budget)?;
            start = item.full.end;
        }
    }
    push_text(out, &text[start..], Style::default(), budget)
}

/// Convert `[[target#heading|alias]]` wiki-links in plain text to readable display text.
fn strip_wiki_link_delimiters(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains("[[") {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut changed = false;
    while let Some(open) = rest.find("[[") {
        // Leave transclusions `![[...]]` untouched if preceded by `!`.
        if open > 0 && rest.as_bytes()[open - 1] == b'!' {
            out.push_str(&rest[..open + 2]);
            rest = &rest[open + 2..];
            continue;
        }
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("]]") else {
            break;
        };
        let inner = &after_open[..close];
        if inner.is_empty() || inner.contains('\n') || inner.contains('[') {
            out.push_str(&rest[..open + 2]);
            rest = after_open;
            continue;
        }
        out.push_str(&rest[..open]);
        let display = match inner.split_once('|') {
            Some((_, alias)) if !alias.trim().is_empty() => alias.trim(),
            Some((target, _)) => target.trim(),
            None => inner.trim(),
        };
        out.push_str(display);
        rest = &after_open[close + 2..];
        changed = true;
    }
    if !changed {
        return std::borrow::Cow::Borrowed(text);
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

fn push_text(
    out: &mut Vec<Inline>,
    text: &str,
    style: Style,
    budget: &mut Budget,
) -> io::Result<()> {
    budget.text(text)?;
    let text = sanitize_inline(text);
    if !text.is_empty() {
        out.push(Inline::Text { text, style });
    }
    Ok(())
}

/// Drop control characters that are invalid in XML/SVG text while preserving literal `\t`.
fn sanitize_inline(text: &str) -> String {
    text.chars()
        .filter(|&c| c == '\t' || !c.is_control())
        .collect()
}

fn apply_style(inlines: &mut [Inline], mutate: impl Fn(&mut Style)) {
    for inline in inlines {
        if let Inline::Text { style, .. } = inline {
            mutate(style);
        }
    }
}

pub(super) fn flatten_text(inlines: &[Inline]) -> String {
    let mut out = String::new();
    for inline in inlines {
        match inline {
            Inline::Text { text, .. } => out.push_str(text),
            Inline::Break => out.push(' '),
            Inline::Rich(_, alt) | Inline::Image { alt, .. } => out.push_str(alt),
        }
    }
    out
}

fn has_content(inlines: &[Inline]) -> bool {
    inlines.iter().any(|inline| match inline {
        Inline::Text { text, .. } => !text.trim().is_empty(),
        Inline::Rich(..) | Inline::Image { .. } | Inline::Break => true,
    })
}

fn heading_level(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

pub(super) fn document_title(blocks: &[Block]) -> String {
    for block in blocks {
        match block {
            Block::Heading { inlines, .. } => {
                let text = flatten_text(inlines);
                let text: String = text.chars().filter(|c| !c.is_control()).take(120).collect();
                if !text.trim().is_empty() {
                    return text;
                }
            }
            Block::MetaHeader {
                title: Some(title), ..
            } => {
                let text: String = title
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(120)
                    .collect();
                if !text.trim().is_empty() {
                    return text;
                }
            }
            _ => {}
        }
    }
    "Papyrus Export".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tight_list_preserves_inline_runs_around_nested_blocks() {
        let blocks = parse_document(
            "3. **首项** 后文\n   - [x] 编码 \x60abc\x60\n   - [ ] 未完成\n4. [末项](#end)\n",
        )
        .unwrap();
        let [
            Block::List {
                start: 3, items, ..
            },
        ] = blocks.as_slice()
        else {
            panic!("ordered list")
        };
        let [Block::Paragraph(first), Block::List { items: nested, .. }] = items[0].as_slice()
        else {
            panic!("nested list")
        };
        assert_eq!(flatten_text(first), "首项 后文");
        assert!(matches!(
            first[0],
            Inline::Text {
                style: Style { bold: true, .. },
                ..
            }
        ));
        for (item, want) in [
            (&nested[0], "[x] 编码 abc"),
            (&nested[1], "[ ] 未完成"),
            (&items[1], "末项"),
        ] {
            let [Block::Paragraph(body)] = item.as_slice() else {
                panic!("tight paragraph")
            };
            assert_eq!(flatten_text(body), want);
        }
    }

    #[test]
    fn html_is_never_rendered() {
        let blocks =
            parse_document("<script>alert('xss')</script>\n\nText with <b>inline html</b> here.\n")
                .expect("parse");
        let mut text = String::new();
        for block in &blocks {
            if let Block::Paragraph(inlines) = block {
                text.push_str(&flatten_text(inlines));
            }
        }
        assert!(!text.contains("alert"), "script content must be dropped");
        assert!(!text.contains("<b>"), "inline HTML must be dropped");
        assert!(text.contains("Text with"), "surrounding text survives");
        assert!(text.contains("inline html"), "inner text survives");
    }
}
