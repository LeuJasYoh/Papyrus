//! Native Markdown-to-PDF export.
//!
//! Independent MIT implementation for Papyrus. [`export`] renders a frozen
//! Markdown string into a multi-page A4 PDF without GPUI, external programs,
//! network access or HTML rendering. Every page is laid out as a controlled
//! SVG fragment (text, rules, table grids and embedded local images),
//! rasterized by `resvg` with system fonts (Chinese included), JPEG-encoded
//! and wrapped in a hand-written PDF 1.4 object/xref structure.
//!
//! # Scope
//!
//! Supported: ATX headings, paragraphs, emphasis/strong/strikethrough, inline
//! code, fenced and indented code blocks, ordered/unordered/nested lists, task
//! list markers, block quotes, tables (with alignment and header repetition),
//! thematic breaks, and relative local PNG/JPEG/BMP images resolved against
//! the document directory. Local SVG images are rasterized through the bounded
//! `vector` safety envelope into PNG before embedding like other images. Links
//! render as their plain text. Text wraps at word and CJK character boundaries
//! and flows across pages.
//!
//! Footnotes retain labels in source order. HTML blocks use preview's
//! plain-text projection. Inline HTML formatting is omitted.
//! Remote URLs, data URIs, UNC paths and image paths that escape the
//! document directory are rejected. A missing, undecodable, rejected or
//! unrenderable local image renders a visible placeholder with its alt text
//! instead of failing the export. Unsupported image formats also render a
//! placeholder.
//!
//! # Limits and errors
//!
//! Work is bounded by source size, block/character/image/table counts,
//! measurement parses, page count, per-page element count and total PDF size
//! (see the `MAX_*` constants). Violations return
//! [`io::ErrorKind::InvalidInput`]; malformed Markdown event streams and
//! render failures return [`io::ErrorKind::InvalidData`]; file-system errors
//! propagate unchanged. The target is created exclusively (never
//! overwritten), synced before close, and removed again if writing fails.
//!
//! Text is rasterized, so PDF text is not selectable. Italic CJK glyphs fall
//! back to upright shapes when the system font has no italic face.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufWriter, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use image::{ImageFormat, ImageReader};
use pulldown_cmark::{Alignment, Event, HeadingLevel, Tag, TagEnd};
use resvg::{tiny_skia, usvg};

use crate::export::{MAX_SVG_EXPORT_PIXELS, MAX_SVG_EXPORT_SIDE, looks_like_svg, rasterize_svg};

/// Page dimensions in PDF points (1/72 inch).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageSize {
    pub width: f32,
    pub height: f32,
}

impl PageSize {
    pub const A4: Self = Self {
        width: 595.28,
        height: 841.89,
    };
    pub const LETTER: Self = Self {
        width: 612.0,
        height: 792.0,
    };

    pub fn from_name(name: &str) -> Self {
        if name.trim().eq_ignore_ascii_case("letter") {
            Self::LETTER
        } else {
            Self::A4
        }
    }

    fn content_width(self) -> f32 {
        self.width - 2.0 * MARGIN
    }

    fn content_bottom(self) -> f32 {
        self.height - MARGIN
    }

    fn content_height(self) -> f32 {
        self.content_bottom() - CONTENT_TOP
    }
}

/// Page margin on all sides, in points (~2 cm).
const MARGIN: f32 = 56.7;
/// Top of the content area.
const CONTENT_TOP: f32 = MARGIN;
/// Rasterization scale (2.0 = 144 dpi).
const RENDER_SCALE: f32 = 2.0;
/// JPEG quality for page rasters.
const JPEG_QUALITY: u8 = 90;
/// Body text size and line height.
const BODY_SIZE: f32 = 11.0;
const BODY_LH: f32 = 16.5;
/// Code text size and line height.
const CODE_SIZE: f32 = 9.5;
const CODE_LH: f32 = 13.5;
const CODE_PAD: f32 = 8.0;
const CODE_BG: &str = "#F5F5F5";
/// Table text size and line height.
const TABLE_SIZE: f32 = 10.0;
const TABLE_LH: f32 = 14.5;
const CELL_PAD: f32 = 5.0;
/// List and quote indents.
const LIST_INDENT: f32 = 22.0;
const QUOTE_INDENT: f32 = 14.0;
/// Heading sizes for H1..H6.
const HEADING_SIZES: [f32; 6] = [22.0, 18.0, 15.0, 13.0, 11.5, 11.0];
/// Safety factor absorbing shaping/kerning drift when summing token widths.
const WIDTH_SAFETY: f32 = 1.03;
/// Baseline offset from line top, as a fraction of the font size.
const BASELINE_FACTOR: f32 = 0.86;
/// Font family lists; CJK-capable system fonts first, generic fallback last.
const SANS_FAMILIES: &str =
    "'Microsoft YaHei','SimHei','SimSun','Noto Sans CJK SC','WenQuanYi Micro Hei',Arial,sans-serif";
const MONO_FAMILIES: &str =
    "Consolas,'Courier New','Microsoft YaHei','Noto Sans Mono CJK SC',monospace";

/// Maximum accepted Markdown source size in bytes (2 MiB).
const MAX_SOURCE_BYTES: usize = 2 * 1024 * 1024;
/// Maximum number of pages produced.
const MAX_PAGES: usize = 200;
/// Maximum number of blocks parsed.
const MAX_BLOCKS: usize = 20_000;
/// Maximum total text characters parsed.
const MAX_TEXT_CHARS: usize = 500_000;
/// Maximum number of image references parsed.
const MAX_IMAGES: usize = 64;
/// Maximum number of text-measurement parses (cache misses).
const MAX_MEASUREMENTS: usize = 40_000;
/// Maximum SVG elements emitted per page.
const MAX_PAGE_ELEMENTS: usize = 10_000;
/// Maximum nesting depth for lists and quotes.
const MAX_NESTING: usize = 16;
/// Maximum nesting depth for inline containers.
const MAX_INLINE_NESTING: usize = 32;
/// Maximum table columns, rows and cells.
const MAX_TABLE_COLS: usize = 32;
const MAX_TABLE_ROWS: usize = 2_000;
const MAX_TABLE_CELLS: usize = 20_000;
/// Maximum local image file size in bytes (16 MiB).
const MAX_IMAGE_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum accepted image width or height in pixels.
const MAX_IMAGE_SIDE: u32 = 8_192;
/// Maximum accepted image pixel count.
const MAX_IMAGE_PIXELS: u64 = 16_000_000;
/// Maximum decoder memory for one image, in bytes (128 MiB).
const MAX_IMAGE_DECODE_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum total PDF size in bytes (96 MiB).
const MAX_PDF_BYTES: usize = 96 * 1024 * 1024;

/// Render the frozen Markdown `source` as a multi-page A4 PDF at `target`.
///
/// `document` is the optional path of the Markdown file being exported; its
/// parent directory is the only base directory from which relative image
/// references may be loaded. When it is `None`, local images render as
/// placeholders. The source string is never re-read from disk.
///
/// The target file is created exclusively: an existing file is never
/// overwritten (`AlreadyExists`). Data is synced before the handle closes;
/// on write or sync failure the partial file is removed. See the module
/// documentation for the supported Markdown scope, limits and error kinds.
pub fn export(source: &str, document: Option<&Path>, target: &Path) -> io::Result<()> {
    export_with_options(source, document, target, &Default::default())
}

pub fn export_with_options(
    source: &str,
    document: Option<&Path>,
    target: &Path,
    dialect: &papyrus_config::DialectOptions,
) -> io::Result<()> {
    let never = AtomicBool::new(false);
    export_with_options_cancellable(source, document, target, dialect, &never, |_, _| {})
}

pub fn export_with_options_cancellable<F>(
    source: &str,
    document: Option<&Path>,
    target: &Path,
    dialect: &papyrus_config::DialectOptions,
    cancel: &AtomicBool,
    on_progress: F,
) -> io::Result<()>
where
    F: FnMut(usize, usize),
{
    export_with_paper_cancellable(
        source,
        document,
        target,
        dialect,
        PageSize::A4,
        cancel,
        on_progress,
    )
}

pub fn export_with_paper_cancellable<F>(
    source: &str,
    document: Option<&Path>,
    target: &Path,
    dialect: &papyrus_config::DialectOptions,
    page_size: PageSize,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> io::Result<()>
where
    F: FnMut(usize, usize),
{
    fn check_cancel(cancel: &AtomicBool) -> io::Result<()> {
        if cancel.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "export canceled",
            ));
        }
        Ok(())
    }

    check_cancel(cancel)?;
    if source.len() > MAX_SOURCE_BYTES {
        return Err(invalid_input("markdown source exceeds the size limit"));
    }
    let blocks = parse_with_options(source, dialect)?;
    check_cancel(cancel)?;
    let title = document_title(&blocks);

    let fontdb = system_fontdb();
    let mut measurer = Measurer::new(fontdb);
    let doc_dir = document
        .and_then(|doc| doc.parent())
        .and_then(|dir| fs::canonicalize(dir).ok());

    let pages = paginate(&blocks, &mut measurer, doc_dir, page_size)?;
    check_cancel(cancel)?;

    if target.exists() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "target PDF already exists",
        ));
    }
    let total_pages = pages.len();
    on_progress(0, total_pages);
    let mut pdf = StreamingPdf::create_temp_for(target, page_size)?;
    let mut total: usize = 0;
    let mut done_pages: usize = 0;
    let options = measurer.options();
    let batch_size = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 8);
    if pages.len() <= 1 || batch_size <= 1 {
        for body in &pages {
            check_cancel(cancel)?;
            let (jpeg, width, height) = render_page(body, options, page_size)?;
            total = total.saturating_add(jpeg.len());
            if total > MAX_PDF_BYTES {
                return Err(invalid_input("PDF output exceeds the size limit"));
            }
            pdf.add_page(&jpeg, width, height)?;
            done_pages += 1;
            on_progress(done_pages, total_pages);
        }
    } else {
        for chunk in pages.chunks(batch_size) {
            check_cancel(cancel)?;
            let rendered: Vec<io::Result<(Vec<u8>, u32, u32)>> = std::thread::scope(|scope| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|body| scope.spawn(move || render_page(body, options, page_size)))
                    .collect();
                handles
                    .into_iter()
                    .map(|h| {
                        h.join()
                            .unwrap_or_else(|_| Err(invalid_data("page render worker panicked")))
                    })
                    .collect()
            });
            for page_result in rendered {
                check_cancel(cancel)?;
                let (jpeg, width, height) = page_result?;
                total = total.saturating_add(jpeg.len());
                if total > MAX_PDF_BYTES {
                    return Err(invalid_input("PDF output exceeds the size limit"));
                }
                pdf.add_page(&jpeg, width, height)?;
                done_pages += 1;
                on_progress(done_pages, total_pages);
            }
        }
    }
    check_cancel(cancel)?;
    pdf.finish_and_commit(&title, target)
}

/// Lay out `source` into paginated A4 SVG page bodies (one entry per PDF page)
/// without rasterizing to JPEG. Useful for deterministic page-by-page parity
/// and visual regression checks.
pub fn layout_page_svgs(
    source: &str,
    document: Option<&Path>,
    dialect: &papyrus_config::DialectOptions,
) -> io::Result<Vec<String>> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(invalid_input("markdown source exceeds the size limit"));
    }
    let blocks = parse_with_options(source, dialect)?;
    let fontdb = system_fontdb();
    let mut measurer = Measurer::new(fontdb);
    let doc_dir = document
        .and_then(|doc| doc.parent())
        .and_then(|dir| fs::canonicalize(dir).ok());
    paginate(&blocks, &mut measurer, doc_dir, PageSize::A4)
}

fn paginate(
    blocks: &[Block],
    measurer: &mut Measurer,
    doc_dir: Option<PathBuf>,
    page_size: PageSize,
) -> io::Result<Vec<String>> {
    let mut paginator = Paginator::new(page_size);
    {
        let mut ctx = LayoutCtx {
            measurer,
            doc_dir,
            images: 0,
        };
        let flow = Flow {
            x: MARGIN,
            width: page_size.content_width(),
            color: "#1F1F1F",
            bar_x: None,
        };
        layout_blocks(&mut paginator, &mut ctx, flow, blocks)?;
    }
    paginator.finish()
}

fn invalid_input(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn invalid_data(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

// ---------------------------------------------------------------------------
// Markdown parsing
// ---------------------------------------------------------------------------

/// Inline styling accumulated from emphasis/strong/code/strikethrough tags.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Style {
    bold: bool,
    italic: bool,
    code: bool,
    strike: bool,
    highlight: bool,
    script: Option<Script>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Script {
    Sub,
    Super,
}

/// An inline fragment of a paragraph, heading or table cell.
#[derive(Clone)]
enum Inline {
    Rich(crate::rich::Kind, String),
    Text { text: String, style: Style },
    Image { dest: String, alt: String },
    Break,
}

/// A block-level Markdown element.
enum Block {
    Heading {
        level: u8,
        inlines: Vec<Inline>,
    },
    Paragraph(Vec<Inline>),
    Code(String),
    List {
        ordered: bool,
        start: u64,
        items: Vec<Vec<Block>>,
    },
    Quote(Vec<Block>),
    Table {
        aligns: Vec<Alignment>,
        header: Vec<Vec<Inline>>,
        rows: Vec<Vec<Vec<Inline>>>,
    },
    Rule,
}

/// Parse-time workload counters.
#[derive(Default)]
struct Budget {
    dialect: papyrus_config::DialectOptions,
    blocks: usize,
    text_chars: usize,
    images: usize,
    table_cells: usize,
}

impl Budget {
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
fn parse_document(source: &str) -> io::Result<Vec<Block>> {
    parse_with_options(source, &Default::default())
}

fn parse_with_options(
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
    parse_blocks(&mut events, &mut budget, 0)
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
                        if let pulldown_cmark::CodeBlockKind::Fenced(info) = kind
                            && let Some(kind) = crate::rich::fenced(&info, &budget.dialect)
                        {
                            blocks.push(Block::Paragraph(vec![Inline::Rich(kind, text)]));
                            continue;
                        }
                        blocks.push(Block::Code(text.replace('\t', "    ")));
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
                        let mut inner = parse_blocks(events, budget, depth + 1)?;
                        if let Some(kind) = kind {
                            let marker = format!("[!{kind:?}]").to_ascii_uppercase();
                            prepend_label(&mut inner, &marker, budget)?;
                        }
                        expect_end(events, |end| matches!(end, TagEnd::BlockQuote(_)))?;
                        budget.block()?;
                        blocks.push(Block::Quote(inner));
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
                        blocks.push(Block::Table {
                            aligns,
                            header,
                            rows,
                        });
                    }
                    Tag::FootnoteDefinition(label) => {
                        let mut body = parse_blocks(events, budget, depth + 1)?;
                        expect_end(events, |end| matches!(end, TagEnd::FootnoteDefinition))?;
                        prepend_label(&mut body, &format!("[^{label}]:"), budget)?;
                        blocks.append(&mut body);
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
                        budget.block()?;
                        blocks.push(Block::Code(raw));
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
                            blocks.push(Block::Code(raw));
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

/// Expand a parsed static HTML table (including `colspan`/`rowspan`) into a
/// normalized rectangular PDF `Block::Table`.
fn convert_html_table_to_pdf_block(
    table: papyrus_markdown::html_block::HtmlTable,
    budget: &mut Budget,
) -> io::Result<Option<Block>> {
    if table.rows.is_empty() || table.rows.len() > MAX_TABLE_ROWS {
        return Ok(None);
    }
    let mut grid: Vec<Vec<Option<String>>> = Vec::new();
    let mut row_is_header: Vec<bool> = Vec::new();
    let mut col_aligns: Vec<Alignment> = Vec::new();

    for (r_idx, row) in table.rows.iter().enumerate() {
        while grid.len() <= r_idx {
            grid.push(Vec::new());
            row_is_header.push(false);
        }
        let all_headers = !row.is_empty() && row.iter().all(|c| c.is_header);
        if all_headers {
            row_is_header[r_idx] = true;
        }
        let mut c_idx = 0usize;
        for cell in row {
            while c_idx < grid[r_idx].len() && grid[r_idx][c_idx].is_some() {
                c_idx += 1;
            }
            let colspan = cell.colspan.clamp(1, MAX_TABLE_COLS);
            let rowspan = cell.rowspan.clamp(1, 64);
            if c_idx + colspan > MAX_TABLE_COLS {
                return Ok(None);
            }
            for dr in 0..rowspan {
                let target_r = r_idx + dr;
                if target_r >= MAX_TABLE_ROWS {
                    return Ok(None);
                }
                while grid.len() <= target_r {
                    grid.push(Vec::new());
                    row_is_header.push(false);
                }
                if grid[target_r].len() < c_idx + colspan {
                    grid[target_r].resize(c_idx + colspan, None);
                }
                for dc in 0..colspan {
                    let text = if dr == 0 && dc == 0 {
                        cell.text.clone()
                    } else {
                        String::new()
                    };
                    if grid[target_r][c_idx + dc].is_none() {
                        grid[target_r][c_idx + dc] = Some(text);
                    }
                }
            }
            if col_aligns.len() < c_idx + colspan {
                col_aligns.resize(c_idx + colspan, Alignment::None);
            }
            if cell.align != Alignment::None && col_aligns[c_idx] == Alignment::None {
                col_aligns[c_idx] = cell.align;
            }
            c_idx += colspan;
        }
    }

    let col_count = grid.iter().map(Vec::len).max().unwrap_or(0);
    if col_count == 0 || col_count > MAX_TABLE_COLS {
        return Ok(None);
    }
    col_aligns.resize(col_count, Alignment::None);

    let mut pdf_rows: Vec<Vec<Vec<Inline>>> = Vec::with_capacity(grid.len());
    for mut row in grid {
        row.resize(col_count, None);
        let mut cells = Vec::with_capacity(col_count);
        for slot in row {
            budget.cell()?;
            let text = slot.unwrap_or_default();
            let mut inlines = Vec::new();
            for (line_idx, part) in text.split('\n').enumerate() {
                if line_idx > 0 {
                    inlines.push(Inline::Break);
                }
                if !part.is_empty() {
                    push_text(&mut inlines, part, Style::default(), budget)?;
                }
            }
            cells.push(inlines);
        }
        pdf_rows.push(cells);
    }

    let header = if row_is_header.first().copied().unwrap_or(false) {
        pdf_rows.remove(0)
    } else {
        Vec::new()
    };
    Ok(Some(Block::Table {
        aligns: col_aligns,
        header,
        rows: pdf_rows,
    }))
}

fn prepend_label(body: &mut Vec<Block>, label: &str, budget: &mut Budget) -> io::Result<()> {
    let mut marker = Vec::new();
    push_text(
        &mut marker,
        &format!("{label} "),
        Style {
            bold: true,
            ..Style::default()
        },
        budget,
    )?;
    if let Some(Block::Paragraph(first)) = body.first_mut() {
        first.splice(0..0, marker);
    } else {
        budget.block()?;
        body.insert(0, Block::Paragraph(marker));
    }
    Ok(())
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
            Event::Text(text) => push_markdown_text(&mut out, &text, budget)?,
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
                // Links render as their plain text; destinations are dropped.
                let inner = collect_inlines(events, budget, TagEnd::Link, depth + 1)?;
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
                push_text(&mut out, &format!("[^{label}]"), Style::default(), budget)?;
            }
            Event::Html(raw) | Event::InlineHtml(raw) => {
                if papyrus_markdown::html_block::is_svg_html_block(&raw) {
                    let mut svg_buf = raw.to_string();
                    let mut svg_depth = 1usize;
                    let mut closed = raw.trim_end().ends_with("/>")
                        || raw.trim_end().to_ascii_lowercase().ends_with("</svg>");
                    if closed {
                        svg_depth = 0;
                    }
                    while svg_depth > 0 {
                        match events.peek() {
                            Some(Event::InlineHtml(_) | Event::Html(_)) => {
                                let Some(Event::InlineHtml(part) | Event::Html(part)) =
                                    events.next()
                                else {
                                    break;
                                };
                                if svg_buf.len() + part.len() <= 65_536 {
                                    svg_buf.push_str(&part);
                                    if papyrus_markdown::html_block::is_svg_html_block(&part)
                                        && !part.trim_end().ends_with("/>")
                                    {
                                        svg_depth += 1;
                                    } else if part.trim().eq_ignore_ascii_case("</svg>") {
                                        svg_depth = svg_depth.saturating_sub(1);
                                        if svg_depth == 0 {
                                            closed = true;
                                        }
                                    }
                                } else {
                                    svg_buf.push_str(&part);
                                    break;
                                }
                            }
                            Some(Event::Text(_)) if svg_buf.len() < 65_536 => {
                                if let Some(Event::Text(part)) = events.next() {
                                    svg_buf.push_str(&part);
                                }
                            }
                            Some(Event::SoftBreak) if svg_buf.len() < 65_536 => {
                                events.next();
                                svg_buf.push('\n');
                            }
                            _ => break,
                        }
                    }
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
                        _ => {}
                    }
                }
            }
            Event::Rule => return Err(invalid_data("unexpected inline rule")),
        }
    }
    Ok(out)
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

/// Intraword scripts (H~2~O, x^2^) and highlights (==mark==) are plain text
/// in pulldown-cmark. Only scan ordinary Markdown text, never code, URLs, math or HTML.
fn push_markdown_text(out: &mut Vec<Inline>, text: &str, budget: &mut Budget) -> io::Result<()> {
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

/// Drop control characters that are invalid in XML/SVG text.
fn sanitize_inline(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

fn apply_style(inlines: &mut [Inline], mutate: impl Fn(&mut Style)) {
    for inline in inlines {
        if let Inline::Text { style, .. } = inline {
            mutate(style);
        }
    }
}

fn flatten_text(inlines: &[Inline]) -> String {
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

fn document_title(blocks: &[Block]) -> String {
    for block in blocks {
        if let Block::Heading { inlines, .. } = block {
            let text = flatten_text(inlines);
            let text: String = text.chars().filter(|c| !c.is_control()).take(120).collect();
            if !text.trim().is_empty() {
                return text;
            }
        }
    }
    "Papyrus Export".to_string()
}

// ---------------------------------------------------------------------------
// Fonts and text measurement
// ---------------------------------------------------------------------------

/// Shared system font database, loaded once per process across `vector` and `pdf`.
fn system_fontdb() -> Arc<usvg::fontdb::Database> {
    crate::shared_fontdb()
}

/// Concrete font selection for a run of text.
#[derive(Clone, Copy, PartialEq)]
struct FontSpec {
    size: f32,
    bold: bool,
    italic: bool,
    mono: bool,
}

impl FontSpec {
    fn body() -> Self {
        Self {
            size: BODY_SIZE,
            bold: false,
            italic: false,
            mono: false,
        }
    }

    fn with_style(self, style: Style) -> Self {
        Self {
            size: if style.script.is_some() {
                self.size * 0.75
            } else {
                self.size
            },
            bold: self.bold || style.bold,
            italic: self.italic || style.italic,
            mono: self.mono || style.code,
        }
    }

    fn families(self) -> &'static str {
        if self.mono {
            MONO_FAMILIES
        } else {
            SANS_FAMILIES
        }
    }

    fn key_flags(self) -> u8 {
        u8::from(self.bold) | (u8::from(self.italic) << 1) | (u8::from(self.mono) << 2)
    }
}

/// Measures text by letting `usvg` shape it into paths and reading the ink
/// bounding box — the same shaping used for final rendering. Results are
/// cached; a conservative per-character estimate is used when no font could
/// be resolved, so layout always makes progress.
struct Measurer {
    options: usvg::Options<'static>,
    cache: HashMap<(String, u32, u8), f32>,
    parses: usize,
}

impl Measurer {
    fn new(fontdb: Arc<usvg::fontdb::Database>) -> Self {
        let options = usvg::Options {
            fontdb,
            font_family: "Microsoft YaHei".to_string(),
            ..usvg::Options::default()
        };
        Self {
            options,
            cache: HashMap::new(),
            parses: 0,
        }
    }

    fn options(&self) -> &usvg::Options<'static> {
        &self.options
    }

    fn width(&mut self, text: &str, spec: FontSpec) -> io::Result<f32> {
        if text.is_empty() {
            return Ok(0.0);
        }
        let key = (text.to_string(), spec.size.to_bits(), spec.key_flags());
        if let Some(&width) = self.cache.get(&key) {
            return Ok(width);
        }
        if self.parses >= MAX_MEASUREMENTS {
            return Err(invalid_input("text measurement budget exceeded"));
        }
        self.parses += 1;
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100000\" height=\"200\">\
             <text x=\"0\" y=\"100\" font-family=\"{}\" font-size=\"{}\" font-weight=\"{}\" \
             font-style=\"{}\" xml:space=\"preserve\">{}</text></svg>",
            spec.families(),
            spec.size,
            if spec.bold { "bold" } else { "normal" },
            if spec.italic { "italic" } else { "normal" },
            escape_xml(text),
        );
        let measured = match usvg::Tree::from_str(&svg, &self.options) {
            Ok(tree) if !tree.root().children().is_empty() => {
                tree.root().abs_bounding_box().width()
            }
            _ => 0.0,
        };
        let width = if measured > 0.0 {
            measured
        } else {
            estimate_width(text, spec.size)
        };
        self.cache.insert(key, width);
        Ok(width)
    }
}

/// Conservative fallback advance estimate used when shaping yields nothing.
fn estimate_width(text: &str, size: f32) -> f32 {
    text.chars()
        .map(|c| {
            if is_wide(c) {
                size
            } else if c == ' ' {
                size * 0.3
            } else {
                size * 0.55
            }
        })
        .sum()
}

/// Full-width/CJK characters that occupy one em and may break anywhere.
fn is_wide(c: char) -> bool {
    let u = c as u32;
    (0x2E80..=0x9FFF).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
        || (0xFE30..=0xFE4F).contains(&u)
        || (0x3000..=0x30FF).contains(&u)
        || (0xFF00..=0xFFEF).contains(&u)
        || (0x20000..=0x2FA1F).contains(&u)
}

fn escape_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Wrapping
// ---------------------------------------------------------------------------

/// A wrappable piece: styled text or a forced line break.
struct FormulaImage {
    png: String,
    width: f32,
    height: f32,
}
enum Piece {
    Formula(std::sync::Arc<FormulaImage>),
    Text { text: String, style: Style },
    Break,
}

/// Split inlines into wrap tokens: one per CJK character, one per Latin word,
/// with spaces attached to the preceding token.
fn tokenize(inlines: &[Inline]) -> Vec<Piece> {
    let mut pieces: Vec<Piece> = Vec::new();
    for inline in inlines {
        match inline {
            Inline::Rich(_, src) => tokenize_text(&mut pieces, src, Style::default()),
            Inline::Break => pieces.push(Piece::Break),
            Inline::Image { alt, .. } => {
                pieces.push(Piece::Text {
                    text: format!("[{alt}]"),
                    style: Style::default(),
                });
            }
            Inline::Text { text, style } => tokenize_text(&mut pieces, text, *style),
        }
    }
    pieces
}

fn tokenize_text(pieces: &mut Vec<Piece>, text: &str, style: Style) {
    let mut word = String::new();
    for c in text.chars() {
        if c == '\r' {
            continue;
        }
        if c == '\n' {
            flush_word(pieces, &mut word, style);
            pieces.push(Piece::Break);
        } else if c.is_whitespace() {
            flush_word(pieces, &mut word, style);
            match pieces.last_mut() {
                Some(Piece::Text { text, .. }) => text.push(' '),
                _ => pieces.push(Piece::Text {
                    text: " ".to_string(),
                    style,
                }),
            }
        } else if is_wide(c) {
            flush_word(pieces, &mut word, style);
            pieces.push(Piece::Text {
                text: c.to_string(),
                style,
            });
        } else {
            word.push(c);
        }
    }
    flush_word(pieces, &mut word, style);
}

fn flush_word(pieces: &mut Vec<Piece>, word: &mut String, style: Style) {
    if !word.is_empty() {
        pieces.push(Piece::Text {
            text: std::mem::take(word),
            style,
        });
    }
}

/// A laid-out line: styled segments and their summed measured width.
#[derive(Default)]
struct Line {
    // (empty piece index, horizontal advance at its start, image)
    formulas: Vec<(usize, f32, std::sync::Arc<FormulaImage>)>,
    pieces: Vec<(String, Style)>,
    width: f32,
}

impl Line {
    fn new() -> Self {
        Self::default()
    }
}

/// Greedy wrap with a width safety factor; over-wide tokens are hard-split
/// by character so no line can overflow the content box.
fn wrap_pieces(
    pieces: &[Piece],
    base: FontSpec,
    available: f32,
    measurer: &mut Measurer,
) -> io::Result<Vec<Line>> {
    let available = available.max(8.0);
    let mut lines: Vec<Line> = Vec::new();
    let mut current = Line::new();
    for piece in pieces {
        match piece {
            Piece::Formula(img) => {
                if !current.pieces.is_empty() && current.width + img.width > available {
                    lines.push(std::mem::take(&mut current));
                }
                current
                    .formulas
                    .push((current.pieces.len(), current.width, img.clone()));
                current.pieces.push((String::new(), Style::default()));
                current.width += img.width;
            }
            Piece::Break => lines.push(std::mem::take(&mut current)),
            Piece::Text { text, style } => {
                let spec = base.with_style(*style);
                let width = measurer.width(text, spec)?;
                if width * WIDTH_SAFETY > available {
                    if !current.pieces.is_empty() {
                        lines.push(std::mem::take(&mut current));
                    }
                    hard_split(
                        text,
                        *style,
                        base,
                        available,
                        measurer,
                        &mut lines,
                        &mut current,
                    )?;
                } else if (current.width + width) * WIDTH_SAFETY <= available
                    || current.pieces.is_empty()
                {
                    current.pieces.push((text.clone(), *style));
                    current.width += width;
                } else {
                    lines.push(std::mem::take(&mut current));
                    current.pieces.push((text.clone(), *style));
                    current.width = width;
                }
            }
        }
    }
    if !current.pieces.is_empty() {
        lines.push(current);
    }
    Ok(lines)
}

fn hard_split(
    text: &str,
    style: Style,
    base: FontSpec,
    available: f32,
    measurer: &mut Measurer,
    lines: &mut Vec<Line>,
    current: &mut Line,
) -> io::Result<()> {
    let spec = base.with_style(style);
    for c in text.chars() {
        let piece = c.to_string();
        let width = measurer.width(&piece, spec)?;
        if !current.pieces.is_empty() && (current.width + width) * WIDTH_SAFETY > available {
            lines.push(std::mem::take(current));
        }
        current.pieces.push((piece, style));
        current.width += width;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Page layout
// ---------------------------------------------------------------------------

/// Horizontal flow context for a block container.
#[derive(Clone, Copy)]
struct Flow {
    x: f32,
    width: f32,
    color: &'static str,
    /// Optional quote bar drawn at this x for every text line.
    bar_x: Option<f32>,
}

struct LayoutCtx<'a> {
    measurer: &'a mut Measurer,
    doc_dir: Option<PathBuf>,
    images: usize,
}

/// Accumulates SVG bodies per page and tracks the vertical cursor.
struct Paginator {
    page_size: PageSize,
    pages: Vec<String>,
    body: String,
    y: f32,
    elements: usize,
}

impl Paginator {
    fn new(page_size: PageSize) -> Self {
        Self {
            page_size,
            pages: Vec::new(),
            body: String::new(),
            y: CONTENT_TOP,
            elements: 0,
        }
    }

    fn content_bottom(&self) -> f32 {
        self.page_size.content_bottom()
    }

    fn content_height(&self) -> f32 {
        self.page_size.content_height()
    }

    fn new_page(&mut self) -> io::Result<()> {
        if self.pages.len() >= MAX_PAGES {
            return Err(invalid_input("page count exceeds the limit"));
        }
        self.pages.push(std::mem::take(&mut self.body));
        self.y = CONTENT_TOP;
        self.elements = 0;
        Ok(())
    }

    fn ensure_space(&mut self, height: f32) -> io::Result<()> {
        if self.y + height > self.content_bottom() + 0.01 && self.y > CONTENT_TOP + 0.01 {
            self.new_page()?;
        }
        Ok(())
    }

    fn emit(&mut self, svg: String) -> io::Result<()> {
        self.elements += 1;
        if self.elements > MAX_PAGE_ELEMENTS {
            return Err(invalid_input("per-page element count exceeds the limit"));
        }
        self.body.push_str(&svg);
        Ok(())
    }

    fn rect(&mut self, x: f32, y: f32, width: f32, height: f32, fill: &str) -> io::Result<()> {
        self.emit(format!(
            "<rect x=\"{x:.2}\" y=\"{y:.2}\" width=\"{width:.2}\" height=\"{height:.2}\" fill=\"{fill}\"/>"
        ))
    }

    fn stroke_rect(&mut self, x: f32, y: f32, width: f32, height: f32) -> io::Result<()> {
        self.emit(format!(
            "<rect x=\"{x:.2}\" y=\"{y:.2}\" width=\"{width:.2}\" height=\"{height:.2}\" \
             fill=\"none\" stroke=\"#BDBDBD\" stroke-width=\"0.7\"/>"
        ))
    }

    fn line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32) -> io::Result<()> {
        self.emit(format!(
            "<line x1=\"{x1:.2}\" y1=\"{y1:.2}\" x2=\"{x2:.2}\" y2=\"{y2:.2}\" \
             stroke=\"#BDBDBD\" stroke-width=\"0.7\"/>"
        ))
    }

    fn text_line(
        &mut self,
        line: &Line,
        x: f32,
        baseline: f32,
        base: FontSpec,
        color: &str,
    ) -> io::Result<()> {
        let mut svg = format!(
            "<text x=\"{x:.2}\" y=\"{baseline:.2}\" font-family=\"{}\" font-size=\"{:.2}\"{}{} \
             fill=\"{color}\" xml:space=\"preserve\">",
            base.families(),
            base.size,
            if base.bold {
                " font-weight=\"bold\""
            } else {
                ""
            },
            if base.italic {
                " font-style=\"italic\""
            } else {
                ""
            },
        );
        let mut i = 0;
        let mut images = String::new();
        let mut formulas = line.formulas.iter().peekable();
        while i < line.pieces.len() {
            if let Some((_, offset, img)) = formulas.next_if(|(index, _, _)| *index == i) {
                let left = x + offset;
                let top = baseline - base.size * 0.33 - img.height * 0.5;
                images.push_str(&format!(r#"<image x="{left:.2}" y="{top:.2}" width="{:.2}" height="{:.2}" href="data:image/png;base64,{}"/>"#,img.width,img.height,img.png));
                svg.push_str(&format!(
                    r#"<tspan x="{:.2}">&#x200B;</tspan>"#,
                    left + img.width
                ));
                i += 1;
                continue;
            }

            let style = line.pieces[i].1;
            let mut j = i;
            let mut text = String::new();
            while j < line.pieces.len()
                && line.pieces[j].1 == style
                && formulas.peek().is_none_or(|(idx, _, _)| *idx != j)
            {
                text.push_str(&line.pieces[j].0);
                j += 1;
            }
            let spec = base.with_style(style);
            let styled = spec.bold != base.bold
                || spec.italic != base.italic
                || spec.mono != base.mono
                || style.strike
                || style.highlight
                || style.script.is_some();
            if styled {
                svg.push_str("<tspan");
                if spec.bold != base.bold {
                    svg.push_str(if spec.bold {
                        " font-weight=\"bold\""
                    } else {
                        " font-weight=\"normal\""
                    });
                }
                if spec.italic != base.italic {
                    svg.push_str(if spec.italic {
                        " font-style=\"italic\""
                    } else {
                        " font-style=\"normal\""
                    });
                }
                if spec.mono != base.mono {
                    svg.push_str(&format!(" font-family=\"{}\"", spec.families()));
                }
                if let Some(script) = style.script {
                    let shift = match script {
                        Script::Sub => "sub",
                        Script::Super => "super",
                    };
                    svg.push_str(&format!(
                        " font-size=\"{:.2}\" baseline-shift=\"{shift}\"",
                        spec.size
                    ));
                }
                if style.strike {
                    svg.push_str(" text-decoration=\"line-through\"");
                }
                if style.highlight {
                    svg.push_str(" fill=\"#854D0E\"");
                }
                svg.push('>');
            }
            svg.push_str(&escape_xml(&text));
            if styled {
                svg.push_str("</tspan>");
            }
            i = j;
        }
        svg.push_str("</text>");
        svg.push_str(&images);
        self.emit(svg)
    }

    fn finish(mut self) -> io::Result<Vec<String>> {
        if !self.body.is_empty() || self.pages.is_empty() {
            if self.pages.len() >= MAX_PAGES {
                return Err(invalid_input("page count exceeds the limit"));
            }
            self.pages.push(self.body);
        }
        Ok(self.pages)
    }
}

/// Draw one wrapped text line, advancing the cursor by `line_height`.
fn draw_line(
    paginator: &mut Paginator,
    flow: Flow,
    line: &Line,
    base: FontSpec,
    line_height: f32,
) -> io::Result<()> {
    let extra = line
        .formulas
        .iter()
        .map(|(_, _, img)| (img.height + 4. - line_height).max(0.))
        .fold(0.0f32, f32::max);
    let line_height = line_height + extra;
    paginator.ensure_space(line_height)?;
    if let Some(bar_x) = flow.bar_x {
        paginator.rect(bar_x, paginator.y, 3.0, line_height, "#C9C9C9")?;
    }
    let baseline = paginator.y + base.size * BASELINE_FACTOR + extra * 0.5;
    paginator.text_line(line, flow.x, baseline, base, flow.color)?;
    paginator.y += line_height;
    Ok(())
}

fn layout_blocks(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: Flow,
    blocks: &[Block],
) -> io::Result<()> {
    // Keep at most one decoded standalone image for the next paragraph.
    let mut pending = None;
    for (index, block) in blocks.iter().enumerate() {
        match block {
            Block::Heading { level, inlines } => {
                let size = HEADING_SIZES[usize::from(level.saturating_sub(1)).min(5)];
                let base = FontSpec {
                    size,
                    bold: true,
                    italic: false,
                    mono: false,
                };
                let line_height = size * 1.35;
                if paginator.y > CONTENT_TOP + 0.01 {
                    paginator.y += if *level <= 2 { 14.0 } else { 10.0 };
                }
                // Images inside headings degrade to their alt text.
                let inlines: Vec<Inline> = inlines
                    .iter()
                    .map(|inline| match inline {
                        Inline::Image { alt, .. } => Inline::Text {
                            text: format!("[{alt}]"),
                            style: Style::default(),
                        },
                        other => other.clone(),
                    })
                    .collect();
                let heading_pieces =
                    tokenize_with_inline_math(&inlines, ctx, base, flow.width, line_height * 1.4)?;
                let lines = wrap_pieces(&heading_pieces, base, flow.width, ctx.measurer)?;
                let reserve = match blocks.get(index + 1) {
                    Some(Block::Paragraph(items)) => {
                        pending = match items.as_slice() {
                            [Inline::Rich(kind, src)] if *kind != crate::rich::Kind::Inline => {
                                resolve_rich(ctx, *kind, src)?
                            }
                            [Inline::Image { dest, .. }] => {
                                Some(resolve_image(ctx.doc_dir.as_deref(), dest)?)
                            }
                            _ => None,
                        };
                        6.0 + match &pending {
                            Some(ResolvedImage::Loaded { width, height, .. }) => {
                                image_size(flow, paginator.content_height(), *width, *height).1
                            }
                            _ => BODY_LH,
                        }
                    }
                    Some(Block::Table { .. }) => 6.0 + TABLE_LH * 2.0 + CELL_PAD * 4.0 + 4.0,
                    Some(Block::Code(_)) => 6.0 + CODE_PAD * 2.0 + CODE_LH + 6.0,
                    Some(Block::Heading {
                        level: next_level, ..
                    }) => {
                        let next_sz =
                            HEADING_SIZES[usize::from(next_level.saturating_sub(1)).min(5)];
                        6.0 + 10.0 + next_sz * 1.35 + 6.0 + BODY_LH
                    }
                    Some(_) => 6.0 + BODY_LH,
                    None => 0.0,
                };
                let needed = lines.len() as f32 * line_height + reserve;
                if needed <= paginator.content_height() {
                    paginator.ensure_space(needed)?;
                }
                for line in &lines {
                    draw_line(paginator, flow, line, base, line_height)?;
                }
                paginator.y += 6.0;
            }
            Block::Paragraph(inlines) => {
                if let (Some(image), [item]) = (pending.take(), inlines.as_slice()) {
                    let (dest, alt) = match item {
                        Inline::Image { dest, alt } => (dest.as_str(), alt.as_str()),
                        Inline::Rich(_, src) => ("", src.as_str()),
                        _ => unreachable!("only standalone media are prepared ahead"),
                    };
                    place_resolved(paginator, ctx, flow, image, dest, alt)?;
                } else {
                    layout_paragraph(paginator, ctx, flow, inlines)?;
                }
                paginator.y += 6.0;
            }
            Block::Code(text) => {
                if paginator.y > CONTENT_TOP + 0.01 {
                    paginator.y += 4.0;
                }
                let base = FontSpec {
                    size: CODE_SIZE,
                    bold: false,
                    italic: false,
                    mono: true,
                };
                let inner_width = (flow.width - 2.0 * CODE_PAD).max(8.0);
                for source_line in text.trim_end_matches('\n').split('\n') {
                    let pieces = if source_line.is_empty() {
                        Vec::new()
                    } else {
                        vec![Piece::Text {
                            text: source_line.to_string(),
                            style: Style::default(),
                        }]
                    };
                    let lines = wrap_pieces(&pieces, base, inner_width, ctx.measurer)?;
                    if lines.is_empty() {
                        paginator.ensure_space(CODE_LH)?;
                        paginator.rect(flow.x, paginator.y, flow.width, CODE_LH, CODE_BG)?;
                        paginator.y += CODE_LH;
                    }
                    for line in &lines {
                        paginator.ensure_space(CODE_LH)?;
                        paginator.rect(flow.x, paginator.y, flow.width, CODE_LH, CODE_BG)?;
                        let baseline = paginator.y + CODE_SIZE * BASELINE_FACTOR;
                        paginator.text_line(line, flow.x + CODE_PAD, baseline, base, "#1F1F1F")?;
                        paginator.y += CODE_LH;
                    }
                }
                paginator.y += 6.0;
            }
            Block::List {
                ordered,
                start,
                items,
            } => {
                let base = FontSpec::body();
                for (index, item) in items.iter().enumerate() {
                    let marker = if *ordered {
                        format!("{}.", start.saturating_add(index as u64))
                    } else {
                        "\u{2022}".to_string()
                    };
                    let item_min_space =
                        first_item_min_height(item).min(paginator.content_height());
                    paginator.ensure_space(item_min_space)?;
                    let marker_line = Line {
                        pieces: vec![(marker, Style::default())],
                        formulas: vec![],
                        width: 0.0,
                    };
                    let baseline = paginator.y + BODY_SIZE * BASELINE_FACTOR;
                    paginator.text_line(&marker_line, flow.x, baseline, base, flow.color)?;
                    let item_flow = Flow {
                        x: flow.x + LIST_INDENT,
                        width: (flow.width - LIST_INDENT).max(40.0),
                        ..flow
                    };
                    layout_blocks(paginator, ctx, item_flow, item)?;
                    paginator.y += 3.0;
                }
                paginator.y += 3.0;
            }
            Block::Quote(inner) => {
                let quote_flow = Flow {
                    x: flow.x + QUOTE_INDENT,
                    width: (flow.width - QUOTE_INDENT).max(40.0),
                    color: "#575757",
                    bar_x: Some(flow.x),
                };
                layout_blocks(paginator, ctx, quote_flow, inner)?;
                paginator.y += 4.0;
            }
            Block::Table {
                aligns,
                header,
                rows,
            } => {
                layout_table(paginator, ctx, flow, aligns, header, rows)?;
            }
            Block::Rule => {
                paginator.ensure_space(14.0)?;
                let y = paginator.y + 7.0;
                paginator.line(flow.x, y, flow.x + flow.width, y)?;
                paginator.y += 14.0;
            }
        }
    }
    Ok(())
}

/// Lay out a paragraph, placing inline images as standalone centered blocks.
fn layout_paragraph(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: Flow,
    inlines: &[Inline],
) -> io::Result<()> {
    let base = FontSpec::body();
    let mut run: Vec<Inline> = Vec::new();
    for inline in inlines {
        match inline {
            Inline::Rich(crate::rich::Kind::Inline, _) => run.push(inline.clone()),
            Inline::Rich(kind, src) => {
                if let Some(image) = resolve_rich(ctx, *kind, src)? {
                    flush_paragraph_run(paginator, ctx, flow, &run, base)?;
                    run.clear();
                    place_resolved(paginator, ctx, flow, image, "", src)?;
                } else {
                    run.push(inline.clone());
                }
            }
            Inline::Image { dest, alt } => {
                flush_paragraph_run(paginator, ctx, flow, &run, base)?;
                run.clear();
                place_image(paginator, ctx, flow, dest, alt)?;
            }
            other => run.push(other.clone()),
        }
    }
    flush_paragraph_run(paginator, ctx, flow, &run, base)
}

fn first_item_min_height(item: &[Block]) -> f32 {
    match item.first() {
        Some(Block::Heading { level, .. }) => {
            HEADING_SIZES[usize::from(level.saturating_sub(1)).min(5)] * 1.35 + 6.0
        }
        Some(Block::Code(_)) => CODE_LH + 4.0,
        Some(Block::Table { .. }) => TABLE_LH * 2.0 + 4.0,
        Some(Block::List { items, .. }) => items
            .first()
            .map_or(BODY_LH, |inner| first_item_min_height(inner)),
        Some(Block::Quote(inner)) => first_item_min_height(inner),
        _ => BODY_LH,
    }
}

fn tokenize_with_inline_math(
    run: &[Inline],
    ctx: &mut LayoutCtx<'_>,
    base: FontSpec,
    max_width: f32,
    max_height: f32,
) -> io::Result<Vec<Piece>> {
    let mut pieces = Vec::new();
    let mut start = 0;
    for (i, item) in run.iter().enumerate() {
        if let Inline::Rich(
            kind @ (crate::rich::Kind::Inline | crate::rich::Kind::InlineSvg),
            source,
        ) = item
            && ctx.images < MAX_IMAGES
            && let Some(image) = crate::rich::render(*kind, source, [25; 3])
        {
            pieces.extend(tokenize(&run[start..i]));
            let target_scale = if *kind == crate::rich::Kind::Inline {
                base.size / 48.
            } else {
                (base.size * 1.35 / image.height().max(1) as f32).min(0.75)
            };
            let scale = target_scale
                .min(max_width / image.width().max(1) as f32)
                .min(max_height / image.height().max(1) as f32);
            pieces.push(Piece::Formula(std::sync::Arc::new(FormulaImage {
                width: image.width() as f32 * scale,
                height: image.height() as f32 * scale,
                png: base64_encode(&encode_flattened_png(&image)?),
            })));
            start = i + 1;
            ctx.images += 1;
        }
    }
    pieces.extend(tokenize(&run[start..]));
    Ok(pieces)
}

fn flush_paragraph_run(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: Flow,
    run: &[Inline],
    base: FontSpec,
) -> io::Result<()> {
    if run.is_empty() {
        return Ok(());
    }
    let pieces =
        tokenize_with_inline_math(run, ctx, base, flow.width, paginator.content_height() - 8.)?;
    let lines = wrap_pieces(&pieces, base, flow.width, ctx.measurer)?;
    for line in &lines {
        draw_line(paginator, flow, line, base, BODY_LH)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Images
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum ResolvedImage {
    Loaded {
        png_base64: String,
        width: u32,
        height: u32,
    },
    Placeholder,
}

/// Resolve a Markdown image destination against the document directory.
///
/// Remote references and directory escapes are hard errors; missing files,
/// unsupported formats and decode failures degrade to a placeholder.
fn resolve_image(doc_dir: Option<&Path>, dest: &str) -> io::Result<ResolvedImage> {
    let dest = dest.trim();
    if dest.is_empty() {
        return Ok(ResolvedImage::Placeholder);
    }
    if dest.contains("://")
        || dest.starts_with("data:")
        || dest.starts_with("file:")
        || dest.starts_with("\\\\")
    {
        return Err(invalid_input(
            "remote, embedded and UNC image references are not supported",
        ));
    }
    let Some(dir) = doc_dir else {
        return Ok(ResolvedImage::Placeholder);
    };
    let decoded = percent_decode(dest);
    let joined = dir.join(decoded.as_str());
    let Ok(canonical) = fs::canonicalize(&joined) else {
        return Ok(ResolvedImage::Placeholder);
    };
    if !canonical.starts_with(dir) {
        return Err(invalid_input("image path escapes the document directory"));
    }
    let Ok(metadata) = fs::metadata(&canonical) else {
        return Ok(ResolvedImage::Placeholder);
    };
    if !metadata.is_file() {
        return Ok(ResolvedImage::Placeholder);
    }
    if metadata.len() > MAX_IMAGE_FILE_BYTES {
        return Err(invalid_input("image file exceeds the size limit"));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    fs::File::open(&canonical)?
        .take(MAX_IMAGE_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_IMAGE_FILE_BYTES {
        return Err(invalid_input("image file exceeds the size limit"));
    }
    let format = match image::guess_format(&bytes) {
        Ok(format @ (ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Bmp)) => format,
        _ if looks_like_svg(&decoded, &bytes) => {
            let Ok(rgba) = rasterize_svg(&bytes, MAX_SVG_EXPORT_SIDE, MAX_SVG_EXPORT_PIXELS) else {
                return Ok(ResolvedImage::Placeholder);
            };
            let (width, height) = rgba.dimensions();
            if width == 0
                || height == 0
                || width > MAX_IMAGE_SIDE
                || height > MAX_IMAGE_SIDE
                || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
            {
                return Ok(ResolvedImage::Placeholder);
            }
            let png = encode_flattened_png(&rgba)?;
            if png.len() as u64 > MAX_IMAGE_FILE_BYTES {
                return Ok(ResolvedImage::Placeholder);
            }
            return Ok(ResolvedImage::Loaded {
                png_base64: base64_encode(&png),
                width,
                height,
            });
        }
        _ => return Ok(ResolvedImage::Placeholder),
    };

    // Probe header dimensions without side caps so oversized images are
    // rejected explicitly below instead of degrading to a placeholder.
    let mut probe_limits = image::Limits::default();
    probe_limits.max_image_width = Some(u32::MAX);
    probe_limits.max_image_height = Some(u32::MAX);
    let mut reader = ImageReader::new(Cursor::new(&bytes));
    reader.set_format(format);
    reader.limits(probe_limits);
    let (width, height) = match reader.into_dimensions() {
        Ok(dimensions) => dimensions,
        Err(_) => return Ok(ResolvedImage::Placeholder),
    };
    if width == 0 || height == 0 {
        return Ok(ResolvedImage::Placeholder);
    }
    if width > MAX_IMAGE_SIDE || height > MAX_IMAGE_SIDE {
        return Err(invalid_input("image dimensions exceed the limit"));
    }
    if u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return Err(invalid_input("image pixel count exceeds the limit"));
    }

    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_SIDE);
    limits.max_image_height = Some(MAX_IMAGE_SIDE);
    limits.max_alloc = Some(MAX_IMAGE_DECODE_BYTES);
    let mut reader = ImageReader::new(Cursor::new(&bytes));
    reader.set_format(format);
    reader.limits(limits);
    let Ok(decoded_image) = reader.decode() else {
        return Ok(ResolvedImage::Placeholder);
    };
    let rgba = decoded_image.into_rgba8();
    let (width, height) = rgba.dimensions();
    let png = encode_flattened_png(&rgba)?;
    Ok(ResolvedImage::Loaded {
        png_base64: base64_encode(&png),
        width,
        height,
    })
}

/// Flatten alpha over white and encode as PNG for the page SVG data URI.
fn encode_flattened_png(rgba: &image::RgbaImage) -> io::Result<Vec<u8>> {
    let (width, height) = rgba.dimensions();
    let mut rgb = image::RgbImage::new(width, height);
    for (x, y, pixel) in rgba.enumerate_pixels() {
        let alpha = u32::from(pixel[3]);
        let blend =
            |channel: u8| ((u32::from(channel) * alpha + 255 * (255 - alpha) + 127) / 255) as u8;
        rgb.put_pixel(
            x,
            y,
            image::Rgb([blend(pixel[0]), blend(pixel[1]), blend(pixel[2])]),
        );
    }
    let mut png = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(rgb)
        .write_to(&mut png, ImageFormat::Png)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok(png.into_inner())
}

/// Use identical dimensions for heading lookahead and page placement.
fn image_size(flow: Flow, max_height: f32, width: u32, height: u32) -> (f32, f32) {
    // Natural size at 96 dpi source pixels -> 72 dpi points.
    let natural_w = width as f32 * 0.75;
    let natural_h = height as f32 * 0.75;
    let scale = (flow.width / natural_w)
        .min(max_height / natural_h)
        .min(1.0);
    let draw_w = (natural_w * scale).max(1.0);
    let draw_h = (natural_h * scale).max(1.0);
    (draw_w, draw_h)
}

fn resolve_rich(
    ctx: &LayoutCtx<'_>,
    kind: crate::rich::Kind,
    src: &str,
) -> io::Result<Option<ResolvedImage>> {
    if ctx.images >= MAX_IMAGES {
        return Ok(None);
    }
    let Some(img) = crate::rich::render(kind, src, [25; 3]) else {
        return Ok(None);
    };
    let scale = kind.export_scale();
    Ok(Some(ResolvedImage::Loaded {
        png_base64: base64_encode(&encode_flattened_png(&img)?),
        width: (img.width() as f32 * scale).ceil() as u32,
        height: (img.height() as f32 * scale).ceil() as u32,
    }))
}

fn place_image(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: Flow,
    dest: &str,
    alt: &str,
) -> io::Result<()> {
    let image = resolve_image(ctx.doc_dir.as_deref(), dest)?;
    place_resolved(paginator, ctx, flow, image, dest, alt)
}
fn place_resolved(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: Flow,
    image: ResolvedImage,
    dest: &str,
    alt: &str,
) -> io::Result<()> {
    match image {
        ResolvedImage::Placeholder => {
            let label = if alt.trim().is_empty() { dest } else { alt };
            let inlines = [Inline::Text {
                text: format!("[image: {label}]"),
                style: Style {
                    italic: true,
                    ..Style::default()
                },
            }];
            let base = FontSpec::body();
            let lines = wrap_pieces(&tokenize(&inlines), base, flow.width, ctx.measurer)?;
            for line in &lines {
                draw_line(paginator, flow, line, base, BODY_LH)?;
            }
            paginator.y += 4.0;
            Ok(())
        }
        ResolvedImage::Loaded {
            png_base64,
            width,
            height,
        } => {
            ctx.images += 1;
            if ctx.images > MAX_IMAGES {
                return Err(invalid_input("rendered image count exceeds the limit"));
            }
            let (draw_w, draw_h) = image_size(flow, paginator.content_height(), width, height);
            paginator.ensure_space(draw_h)?;
            let x = flow.x + ((flow.width - draw_w) / 2.0).max(0.0);
            paginator.emit(format!(
                "<image x=\"{x:.2}\" y=\"{:.2}\" width=\"{draw_w:.2}\" height=\"{draw_h:.2}\" \
                 preserveAspectRatio=\"none\" href=\"data:image/png;base64,{png_base64}\"/>",
                paginator.y,
            ))?;
            paginator.y += draw_h + 8.0;
            Ok(())
        }
    }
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

/// Decode `%XX` escapes in Markdown image destinations.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| -> Option<u8> {
                match b {
                    b'0'..=b'9' => Some(b - b'0'),
                    b'a'..=b'f' => Some(b - b'a' + 10),
                    b'A'..=b'F' => Some(b - b'A' + 10),
                    _ => None,
                }
            };
            if let (Some(high), Some(low)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(high * 16 + low);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).map(|&b| u32::from(b)).unwrap_or(0);
        let b2 = chunk.get(2).map(|&b| u32::from(b)).unwrap_or(0);
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(triple >> 18) as usize & 63] as char);
        out.push(TABLE[(triple >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(triple >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[triple as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Tables
// ---------------------------------------------------------------------------

fn layout_table(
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

// ---------------------------------------------------------------------------
// Rasterization
// ---------------------------------------------------------------------------

/// Rasterize one page SVG body and JPEG-encode it.
fn render_page(
    body: &str,
    options: &usvg::Options<'static>,
    page_size: PageSize,
) -> io::Result<(Vec<u8>, u32, u32)> {
    let page_w = page_size.width;
    let page_h = page_size.height;
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{page_w:.2}\" height=\"{page_h:.2}\" \
         viewBox=\"0 0 {page_w:.2} {page_h:.2}\">\
         <rect x=\"0\" y=\"0\" width=\"{page_w:.2}\" height=\"{page_h:.2}\" fill=\"white\"/>{body}</svg>"
    );
    let tree = usvg::Tree::from_str(&svg, options)
        .map_err(|err| invalid_data(&format!("page SVG failed to parse: {err}")))?;
    let width = (page_w * RENDER_SCALE).ceil() as u32;
    let height = (page_h * RENDER_SCALE).ceil() as u32;
    let mut pixmap = tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| invalid_data("failed to allocate the page raster"))?;
    pixmap.fill(tiny_skia::Color::WHITE);
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(RENDER_SCALE, RENDER_SCALE),
        &mut pixmap.as_mut(),
    );
    // The white fill keeps every pixel opaque; drop alpha for JPEG.
    let data = pixmap.data();
    let mut rgb = Vec::with_capacity(data.len() / 4 * 3);
    for pixel in data.as_chunks::<4>().0 {
        rgb.extend_from_slice(&[pixel[0], pixel[1], pixel[2]]);
    }
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
        .encode(&rgb, width, height, image::ExtendedColorType::Rgb8)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok((jpeg, width, height))
}

// ---------------------------------------------------------------------------
// Streaming PDF writing
// ---------------------------------------------------------------------------

/// Minimal streaming PDF 1.4 writer: writes each page JPEG directly to a
/// sibling temporary file so peak memory stays bounded to a single page raster
/// instead of holding all pages plus a full serialized PDF buffer in RAM.
struct StreamingPdf {
    page_size: PageSize,
    writer: Option<BufWriter<File>>,
    temp_path: tempfile::TempPath,
    written: u64,
    /// Byte offsets for objects 1..=N (`offsets[id - 1]`).
    /// Slots 0..3 are reserved for catalog (1), page tree (2), and info (3).
    offsets: Vec<u64>,
    page_ids: Vec<usize>,
}

impl StreamingPdf {
    fn create_temp_for(target: &Path, page_size: PageSize) -> io::Result<Self> {
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let (file, temp_path) = tempfile::Builder::new()
            .prefix(".papyrus-pdf-")
            .tempfile_in(parent)?
            .into_parts();
        let mut this = Self {
            page_size,
            writer: Some(BufWriter::with_capacity(64 * 1024, file)),
            temp_path,

            written: 0,
            offsets: vec![0; 3],
            page_ids: Vec::new(),
        };
        // Binary comment line marks the file as containing binary data.
        this.write_bytes(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n")?;
        Ok(this)
    }

    fn write_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        let writer = self
            .writer
            .as_mut()
            .ok_or_else(|| io::Error::other("PDF writer closed"))?;
        writer.write_all(bytes)?;
        self.written = self.written.saturating_add(bytes.len() as u64);
        Ok(())
    }

    fn write_object(&mut self, id: usize, body: &[u8]) -> io::Result<()> {
        if self.offsets.len() < id {
            self.offsets.resize(id, 0);
        }
        self.offsets[id - 1] = self.written;
        let header = format!("{id} 0 obj\n");
        self.write_bytes(header.as_bytes())?;
        self.write_bytes(body)?;
        self.write_bytes(b"\nendobj\n")
    }

    fn write_stream_object(&mut self, id: usize, dict: &str, data: &[u8]) -> io::Result<()> {
        if self.offsets.len() < id {
            self.offsets.resize(id, 0);
        }
        self.offsets[id - 1] = self.written;
        let header = format!("{id} 0 obj\n{dict}\nstream\n");
        self.write_bytes(header.as_bytes())?;
        self.write_bytes(data)?;
        self.write_bytes(b"\nendstream\nendobj\n")
    }

    fn alloc_id(&mut self) -> usize {
        self.offsets.push(0);
        self.offsets.len()
    }

    fn add_page(&mut self, jpeg: &[u8], width: u32, height: u32) -> io::Result<()> {
        let image_id = self.alloc_id();
        let image_dict = format!(
            "<< /Type /XObject /Subtype /Image /Width {width} /Height {height} \
             /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>",
            jpeg.len()
        );
        self.write_stream_object(image_id, &image_dict, jpeg)?;

        let page_w = self.page_size.width;
        let page_h = self.page_size.height;
        let content_id = self.alloc_id();
        let content = format!("q\n{page_w:.2} 0 0 {page_h:.2} 0 0 cm\n/Im0 Do\nQ\n");
        let content_dict = format!("<< /Length {} >>", content.len());
        self.write_stream_object(content_id, &content_dict, content.as_bytes())?;

        let page_id = self.alloc_id();
        let page = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {page_w:.2} {page_h:.2}] \
             /Resources << /XObject << /Im0 {image_id} 0 R >> /ProcSet [/PDF /ImageC] >> \
             /Contents {content_id} 0 R >>"
        );
        self.write_object(page_id, page.as_bytes())?;
        self.page_ids.push(page_id);
        Ok(())
    }

    fn finish_and_commit(mut self, title: &str, target: &Path) -> io::Result<()> {
        let kids = self
            .page_ids
            .iter()
            .map(|id| format!("{id} 0 R"))
            .collect::<Vec<_>>()
            .join(" ");
        let catalog = b"<< /Type /Catalog /Pages 2 0 R >>";
        let pages = format!(
            "<< /Type /Pages /Kids [{kids}] /Count {} >>",
            self.page_ids.len()
        );
        let info = format!(
            "<< /Producer (Papyrus) /Title {} /CreationDate ({}) >>",
            pdf_string(title),
            creation_date()
        );
        self.write_object(1, catalog)?;
        self.write_object(2, pages.as_bytes())?;
        self.write_object(3, info.as_bytes())?;

        let xref_offset = self.written;
        let count = self.offsets.len();
        let xref_header = format!("xref\n0 {}\n0000000000 65535 f \n", count + 1);
        self.write_bytes(xref_header.as_bytes())?;
        for idx in 0..count {
            let entry = format!("{:010} 00000 n \n", self.offsets[idx]);
            self.write_bytes(entry.as_bytes())?;
        }
        let trailer = format!(
            "trailer\n<< /Size {} /Root 1 0 R /Info 3 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            count + 1
        );
        self.write_bytes(trailer.as_bytes())?;

        if let Some(mut writer) = self.writer.take() {
            writer.flush()?;
            let file = writer.into_inner().map_err(|err| err.into_error())?;
            file.sync_all()?;
        }

        // Atomically publish without ever overwriting an existing target.
        self.temp_path
            .persist_noclobber(target)
            .map_err(|e| e.error)
    }
}

/// Encode a PDF text string: ASCII literal with escapes, otherwise UTF-16BE
/// hex with a byte-order mark.
fn pdf_string(text: &str) -> String {
    if text.is_ascii() {
        let mut out = String::from("(");
        for c in text.chars() {
            match c {
                '(' => out.push_str("\\("),
                ')' => out.push_str("\\)"),
                '\\' => out.push_str("\\\\"),
                c if (c as u32) < 32 => out.push(' '),
                c => out.push(c),
            }
        }
        out.push(')');
        out
    } else {
        let mut out = String::from("<FEFF");
        for unit in text.encode_utf16() {
            out.push_str(&format!("{unit:04X}"));
        }
        out.push('>');
        out
    }
}

fn creation_date() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0);
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "D:{year:04}{month:02}{day:02}{:02}{:02}{:02}+00'00'",
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60
    )
}

/// Convert days since the Unix epoch to a civil (year, month, day) date.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    /// Unique temp directory removed on drop; never touches the repository.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "papyrus-pdf-{tag}-{}-{nanos}-{sequence}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            TempDir(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn encode_image(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba([30, 90, 160, 255]));
        let mut cursor = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut cursor, format)
            .expect("encode test image");
        cursor.into_inner()
    }

    fn find_last(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .rposition(|window| window == needle)
    }

    /// Validate header, xref offsets and page count; returns the page count.
    fn validate_pdf(bytes: &[u8]) -> usize {
        assert!(bytes.starts_with(b"%PDF-1.4"), "missing PDF header");
        assert!(bytes.ends_with(b"%%EOF\n"), "missing EOF marker");
        let startxref = find_last(bytes, b"startxref\n").expect("startxref keyword");
        let rest = &bytes[startxref + 10..];
        let end = rest
            .iter()
            .position(|b| *b == b'\n')
            .expect("startxref value");
        let xref_offset: usize = std::str::from_utf8(&rest[..end])
            .expect("ascii")
            .trim()
            .parse()
            .expect("xref offset");
        assert_eq!(&bytes[xref_offset..xref_offset + 5], b"xref\n");
        let header_start = xref_offset + 5;
        let newline = bytes[header_start..]
            .iter()
            .position(|b| *b == b'\n')
            .expect("xref subsection")
            + header_start;
        let subsection = std::str::from_utf8(&bytes[header_start..newline]).expect("ascii");
        let mut parts = subsection.split_whitespace();
        assert_eq!(parts.next(), Some("0"));
        let entries: usize = parts.next().expect("entry count").parse().expect("count");
        let table = &bytes[newline + 1..];
        // The table starts with the free entry for object 0, so the entry for
        // object `index` is at `index * 20`, not `(index - 1) * 20`.
        assert_eq!(
            &table[..20],
            b"0000000000 65535 f \n",
            "object 0 must be free"
        );
        for index in 1..entries {
            let entry = &table[index * 20..(index + 1) * 20];
            assert_eq!(entry.len(), 20);
            assert_eq!(entry[17], b'n', "entry {index} must be in use");
            let offset: usize = std::str::from_utf8(&entry[..10])
                .expect("ascii")
                .parse()
                .expect("object offset");
            let expected = format!("{index} 0 obj");
            assert!(
                bytes[offset..].starts_with(expected.as_bytes()),
                "object {index} offset is wrong"
            );
        }
        let pages_pos = find_last(bytes, b"/Type /Pages").expect("page tree");
        let count_pos = bytes[pages_pos..]
            .windows(7)
            .position(|window| window == b"/Count ")
            .expect("page count")
            + pages_pos;
        let rest = &bytes[count_pos + 7..];
        let end = rest
            .iter()
            .position(|b| !b.is_ascii_digit())
            .expect("count digits");
        let pages: usize = std::str::from_utf8(&rest[..end])
            .expect("ascii")
            .parse()
            .expect("page count");
        // Objects = catalog + pages + info + 3 per page; entries = objects + 1.
        assert_eq!(entries, 4 + 3 * pages, "object count must match pages");
        pages
    }

    fn export_ok(source: &str, document: Option<&Path>, target: &Path) -> Vec<u8> {
        export(source, document, target).expect("export should succeed");
        fs::read(target).expect("read exported PDF")
    }

    #[test]
    fn first_heading_becomes_utf16_document_title() {
        let temp = TempDir::new("title");
        let target = temp.path().join("notes.pdf");
        let bytes = export_ok("Intro\n\n# **中文** 🌱\n\n## Next", None, &target);
        assert_eq!(validate_pdf(&bytes), 1);
        assert!(find_last(&bytes, b"/Title <FEFF4E2D65870020D83CDF31>").is_some());
    }

    #[test]
    fn empty_source_produces_one_valid_page() {
        let temp = TempDir::new("empty");
        let target = temp.path().join("out.pdf");
        let bytes = export_ok("", None, &target);
        assert_eq!(validate_pdf(&bytes), 1);
    }

    #[test]
    fn native_math_and_mermaid_export() {
        let temp = TempDir::new("math-diagram");
        let source = "中文 $x^2$ and $y$ end\n\n$$x^2$$\n\n```math\nx^2\n```\n\n```mermaid\nstateDiagram-v2\n[*] --> Ready\n```\n";
        let html = crate::export::html(source, None).unwrap();
        assert_eq!(html.matches("data:image/png;base64,").count(), 5);
        let d = papyrus_config::DialectOptions {
            enable_diagram: false,
            enable_gitlab_math: false,
            enable_inline_math: false,
            ..Default::default()
        };
        let plain = crate::export::html_without_styles(source, None, &d).unwrap();
        assert_eq!(plain.matches("data:image/png;base64,").count(), 1);
        assert!(plain.contains("language-mermaid"));
        let bytes = export_ok(source, None, &temp.path().join("out.pdf"));
        assert_eq!(validate_pdf(&bytes), 1);
    }
    #[test]
    fn rich_document_exports_valid_pdf() {
        let temp = TempDir::new("rich");
        let target = temp.path().join("out.pdf");
        let source = "# 标题一\n\n\
                      这是一段中文段落，包含 **加粗**、*斜体*、~~删除线~~ 和 `inline code`。\n\n\
                      ## Second heading\n\n\
                      - first item\n- second item\n  - nested item\n\n\
                      1. one\n2. two\n\n\
                      > quoted text\n\n\
                      ```rust\nfn main() {}\n```\n\n\
                      | Name | 值 |\n| --- | ---: |\n| alpha | 1 |\n| beta | 2 |\n\n\
                      ---\n\n\
                      A plain English paragraph with mixed 中英文 content.\n";
        let bytes = export_ok(source, None, &target);
        assert!(validate_pdf(&bytes) >= 1);
        assert!(find_last(&bytes, b"/DCTDecode").is_some());
        assert!(find_last(&bytes, b"/Subtype /Image").is_some());
    }

    #[test]
    fn long_document_paginates_within_limits() {
        let temp = TempDir::new("pages");
        let target = temp.path().join("out.pdf");
        let mut source = String::from("# Pagination\n\n");
        for index in 0..300 {
            source.push_str(&format!(
                "Paragraph {index} with enough text to occupy a couple of lines when wrapped \
                 at the content width of an A4 page.\n\n"
            ));
        }
        let bytes = export_ok(&source, None, &target);
        let pages = validate_pdf(&bytes);
        assert!(pages > 1, "long document must paginate");
        assert!(pages <= MAX_PAGES);
    }

    #[test]
    fn existing_target_is_never_overwritten() {
        let temp = TempDir::new("exists");
        let target = temp.path().join("out.pdf");
        fs::write(&target, b"sentinel").expect("write sentinel");
        let err = export("# Hi\n", None, &target).expect_err("existing target");
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&target).expect("read sentinel"), b"sentinel");
    }

    #[test]
    fn missing_parent_directory_errors_and_leaves_no_file() {
        let temp = TempDir::new("missing-dir");
        let target = temp.path().join("absent").join("out.pdf");
        assert!(export("# Hi\n", None, &target).is_err());
        assert!(!target.exists());
        assert_eq!(fs::read_dir(temp.path()).expect("read temp").count(), 0);
    }

    #[test]
    fn remote_and_data_images_are_rejected() {
        let temp = TempDir::new("remote");
        for (index, dest) in [
            "https://example.com/a.png",
            "http://example.com/a.png",
            "data:image/png;base64,AAAA",
            "file:///C:/Windows/win.ini",
        ]
        .iter()
        .enumerate()
        {
            let target = temp.path().join(format!("out{index}.pdf"));
            let source = format!("![x]({dest})\n");
            let err = export(&source, None, &target).expect_err("remote image");
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
            assert!(!target.exists(), "no partial file for {dest}");
        }
    }

    #[test]
    fn image_escaping_document_directory_is_rejected() {
        let temp = TempDir::new("escape");
        let doc_dir = temp.path().join("docs");
        fs::create_dir_all(&doc_dir).expect("create docs dir");
        let document = doc_dir.join("note.md");
        fs::write(temp.path().join("secret.png"), b"not really an image").expect("write secret");
        let target = temp.path().join("out.pdf");
        let err =
            export("![x](../secret.png)\n", Some(&document), &target).expect_err("escaping image");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(!target.exists());
    }

    #[test]
    fn relative_local_image_is_embedded() {
        let temp = TempDir::new("image");
        let document = temp.path().join("note.md");
        fs::write(
            temp.path().join("pic.png"),
            encode_image(40, 20, ImageFormat::Png),
        )
        .expect("write image");
        let target = temp.path().join("out.pdf");
        let bytes = export_ok(
            "Before\n\n![picture](pic.png)\n\nAfter\n",
            Some(&document),
            &target,
        );
        assert!(validate_pdf(&bytes) >= 1);
        assert!(find_last(&bytes, b"/Subtype /Image").is_some());
    }

    #[test]
    fn svg_source_survives_pdf_fallback() {
        let src = "<svg>\n<g>\n</svg>";
        let pieces = tokenize(&[Inline::Rich(crate::rich::Kind::Svg, src.into())]);
        assert_eq!(
            pieces.iter().filter(|p| matches!(p, Piece::Break)).count(),
            2
        );
        let large = format!("<svg>\n<!--{}-->\n</svg>", "x".repeat(65536));
        let blocks = parse_document(&large).unwrap();
        assert!(matches!(&blocks[..], [Block::Code(s)] if s.trim() == large));
    }

    #[test]
    fn standalone_svg_is_an_image_in_pdf() {
        let temp = TempDir::new("standalone-svg");
        let src = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><circle cx="10" cy="10" r="8"/></svg>"#;
        let bytes = export_ok(src, None, &temp.path().join("out.pdf"));
        assert_eq!(validate_pdf(&bytes), 1);
        assert!(find_last(&bytes, b"/Subtype /Image").is_some());
    }

    #[test]
    fn relative_local_svg_is_rasterized_and_embedded() {
        let temp = TempDir::new("svg-image");
        let document = temp.path().join("note.md");
        let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"40\" height=\"20\">\
                   <rect width=\"40\" height=\"20\" fill=\"#ff0000\"/></svg>";
        fs::write(temp.path().join("pic.svg"), svg).expect("write svg");
        match resolve_image(Some(&temp.path().canonicalize().unwrap()), "pic.svg")
            .expect("resolve svg")
        {
            ResolvedImage::Loaded {
                png_base64,
                width,
                height,
            } => {
                assert_eq!((width, height), (40, 20));
                assert!(png_base64.starts_with("iVBORw0KGgo"), "must be PNG");
            }
            ResolvedImage::Placeholder => panic!("SVG must be rasterized, not a placeholder"),
        }
        let target = temp.path().join("out.pdf");
        let bytes = export_ok(
            "Before\n\n![矢量](pic.svg)\n\nAfter\n",
            Some(&document),
            &target,
        );
        assert_eq!(validate_pdf(&bytes), 1);
        assert!(find_last(&bytes, b"/Subtype /Image").is_some());
    }

    #[test]
    fn rejected_or_malformed_svg_renders_placeholder() {
        let temp = TempDir::new("svg-bad");
        let document = temp.path().join("note.md");
        fs::write(
            temp.path().join("unsafe.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\">\
             <script>alert(1)</script></svg>",
        )
        .expect("write unsafe svg");
        fs::write(temp.path().join("malformed.svg"), "<svg").expect("write malformed svg");
        for name in ["unsafe.svg", "malformed.svg"] {
            let resolved =
                resolve_image(Some(&temp.path().canonicalize().unwrap()), name).expect("fallback");
            assert!(
                matches!(resolved, ResolvedImage::Placeholder),
                "{name} must degrade to a placeholder"
            );
        }
        let target = temp.path().join("out.pdf");
        let bytes = export_ok(
            "![坏图](unsafe.svg)\n\n![坏图2](malformed.svg)\n",
            Some(&document),
            &target,
        );
        assert!(validate_pdf(&bytes) >= 1);
    }

    #[test]
    fn svg_render_dimensions_are_bounded() {
        let temp = TempDir::new("svg-bounded");
        let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100000\" height=\"50000\">\
                   <rect width=\"100000\" height=\"50000\" fill=\"#00ff00\"/></svg>";
        fs::write(temp.path().join("huge.svg"), svg).expect("write svg");
        match resolve_image(Some(&temp.path().canonicalize().unwrap()), "huge.svg")
            .expect("resolve bounded svg")
        {
            ResolvedImage::Loaded { width, height, .. } => {
                assert!(width <= MAX_SVG_EXPORT_SIDE && height <= MAX_SVG_EXPORT_SIDE);
                assert!(u64::from(width) * u64::from(height) <= MAX_SVG_EXPORT_PIXELS);
            }
            ResolvedImage::Placeholder => panic!("bounded SVG should render"),
        }
    }

    #[test]
    fn svg_escaping_document_directory_is_rejected() {
        let temp = TempDir::new("svg-escape");
        let doc_dir = temp.path().join("docs");
        fs::create_dir_all(&doc_dir).expect("create docs dir");
        let document = doc_dir.join("note.md");
        fs::write(
            temp.path().join("secret.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"/>",
        )
        .expect("write secret svg");
        let target = temp.path().join("out.pdf");
        let err = export("![x](../secret.svg)\n", Some(&document), &target)
            .expect_err("escaping svg image");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(!target.exists());
    }

    #[test]
    fn oversized_svg_file_is_rejected() {
        let temp = TempDir::new("svg-big-file");
        let path = temp.path().join("big.svg");
        let file = fs::File::create(&path).expect("create svg");
        file.set_len(MAX_IMAGE_FILE_BYTES + 1).expect("extend svg");
        drop(file);
        let err = resolve_image(Some(&temp.path().canonicalize().unwrap()), "big.svg")
            .expect_err("oversized svg");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn missing_local_image_renders_placeholder() {
        let temp = TempDir::new("missing-image");
        let document = temp.path().join("note.md");
        let target = temp.path().join("out.pdf");
        let bytes = export_ok("![gone](absent.png)\n", Some(&document), &target);
        assert!(validate_pdf(&bytes) >= 1);
    }

    #[test]
    fn image_without_document_renders_placeholder() {
        let temp = TempDir::new("no-doc");
        let target = temp.path().join("out.pdf");
        let bytes = export_ok("![x](pic.png)\n", None, &target);
        assert!(validate_pdf(&bytes) >= 1);
    }

    #[test]
    fn oversized_image_dimensions_are_rejected() {
        let temp = TempDir::new("big-image");
        let document = temp.path().join("note.md");
        fs::write(
            temp.path().join("wide.png"),
            encode_image(MAX_IMAGE_SIDE + 1, 1, ImageFormat::Png),
        )
        .expect("write wide image");
        let target = temp.path().join("out.pdf");
        let err = export("![x](wide.png)\n", Some(&document), &target).expect_err("wide image");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(!target.exists());
    }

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
    fn enabled_scripts_and_strikethrough_reach_the_same_page() {
        let dialect = papyrus_config::DialectOptions {
            enable_superscript: true,
            enable_subscript: true,
            ..Default::default()
        };
        let blocks = parse_with_options(r"H~2~O x^3^ ~~old~~ ~4~ ^5^ `H~6~O`", &dialect).unwrap();
        let mut measurer = Measurer::new(system_fontdb());
        let pages = paginate(&blocks, &mut measurer, None, PageSize::A4).unwrap();
        let svg = &pages[0];
        for fragment in [
            "baseline-shift=\"sub\">2",
            "baseline-shift=\"super\">3",
            "text-decoration=\"line-through\">old",
            "baseline-shift=\"sub\">4",
            "baseline-shift=\"super\">5",
            "H~6~O",
        ] {
            assert!(svg.contains(fragment), "missing {fragment} in {svg}");
        }
    }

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
    fn heading_stays_with_first_body_line() {
        let source = format!("{}\n\n# heading\n\nparagraph", "text  \n".repeat(41));
        let blocks = parse_document(&source).unwrap();
        let mut measurer = Measurer::new(system_fontdb());
        let pages = paginate(&blocks, &mut measurer, None, PageSize::A4).unwrap();
        assert_eq!(pages.len(), 2);
        assert!(pages[1].contains("heading") && pages[1].contains("paragraph"));
    }

    #[test]
    fn heading_stays_with_a_standalone_diagram() {
        let source = "## 标题\n\n~~~mermaid\nflowchart TD\n A[起点] --> B[终点]\n B --> C\n~~~\n\n"
            .repeat(8);
        let blocks = parse_document(&source).unwrap();
        let mut measurer = Measurer::new(system_fontdb());
        let pages = paginate(&blocks, &mut measurer, None, PageSize::A4).unwrap();
        assert!(pages.len() > 1);
        assert_eq!(
            pages
                .iter()
                .map(|p| p.matches("<image ").count())
                .sum::<usize>(),
            8
        );
        for page in pages {
            assert_eq!(
                page.matches("标题").count(),
                page.matches("<image ").count()
            );
        }
    }

    #[test]
    fn mixed_content_reaches_pdf_page_drawing() {
        let source = "---\nkey: metadata\n---\n\n> [!NOTE]\n> alerttext\n\n7. **firstitem**\n   - [x] inneritem\n8. lastitem[^note]\n\n<details><summary>caption</summary>detailsbody</details>\n\n<table><tr><td>leftcell</td><td>rightcell</td></tr></table>\n\n<script>unsafeJS()</script>\n\nlineone<br>linetwo <img alt=\"picturealt\" src=\"https://example.org/x\">\n\n[^note]: **definition**\n\n    continuation\n";
        let blocks = parse_document(source).unwrap();
        let mut measurer = Measurer::new(system_fontdb());
        let pages = paginate(&blocks, &mut measurer, None, PageSize::A4).unwrap();
        assert_eq!(pages.len(), 1);
        let svg = &pages[0];
        for fragment in [
            "metadata",
            "[!NOTE]",
            "alerttext",
            "7.",
            "firstitem",
            "[x]",
            "inneritem",
            "8.",
            "lastitem",
            "caption",
            "detailsbody",
            "leftcell",
            "rightcell",
            "lineone",
            "linetwo",
            "picturealt",
            "definition",
            "continuation",
        ] {
            assert!(svg.contains(fragment), "missing {fragment} in {svg}");
        }
        assert_eq!(svg.matches("[^note]").count(), 2);
        assert!(!svg.contains("unsafeJS") && !svg.contains("example.org"));
        let temp = TempDir::new("mixed");
        let pdf = export_ok(source, None, &temp.path().join("mixed.pdf"));
        assert_eq!(validate_pdf(&pdf), 1);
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

    #[test]
    fn oversized_source_is_rejected() {
        let temp = TempDir::new("big-source");
        let target = temp.path().join("out.pdf");
        let source = "a".repeat(MAX_SOURCE_BYTES + 1);
        let err = export(&source, None, &target).expect_err("oversized source");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(!target.exists());
    }

    #[test]
    fn wrapping_respects_width_and_splits_cjk() {
        let mut measurer = Measurer::new(system_fontdb());
        let text = "这是一段很长的中文文本，用来验证折行是否能够在内容宽度之内进行，\
                    并且混合了 English words and punctuation.";
        let inlines = [Inline::Text {
            text: text.to_string(),
            style: Style::default(),
        }];
        let available = 200.0;
        let lines = wrap_pieces(
            &tokenize(&inlines),
            FontSpec::body(),
            available,
            &mut measurer,
        )
        .expect("wrap");
        assert!(lines.len() > 1, "long text must wrap");
        for line in &lines {
            assert!(
                line.width <= available,
                "line width {} exceeds {available}",
                line.width
            );
            assert!(!line.pieces.is_empty());
        }
    }

    #[test]
    fn hard_split_handles_unbreakable_tokens() {
        let mut measurer = Measurer::new(system_fontdb());
        let long_word = "x".repeat(500);
        let inlines = [Inline::Text {
            text: long_word,
            style: Style::default(),
        }];
        let lines =
            wrap_pieces(&tokenize(&inlines), FontSpec::body(), 100.0, &mut measurer).expect("wrap");
        assert!(lines.len() > 1);
        for line in &lines {
            assert!(line.width <= 100.0);
        }
    }

    #[test]
    fn wide_table_and_long_code_export() {
        let temp = TempDir::new("table-code");
        let target = temp.path().join("out.pdf");
        let mut source = String::from("| A | B | C |\n| --- | --- | --- |\n");
        for index in 0..60 {
            source.push_str(&format!(
                "| row {index} cell one | 中文单元格内容 {index} | longer English cell text {index} |\n"
            ));
        }
        source.push_str("\n```\n");
        source.push_str(&"long_code_line_".repeat(200));
        source.push_str("\n```\n");
        let bytes = export_ok(&source, None, &target);
        assert!(validate_pdf(&bytes) >= 1);
    }

    #[test]
    fn base64_matches_known_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn percent_decode_handles_escapes_and_literals() {
        assert_eq!(percent_decode("a%20b.png"), "a b.png");
        assert_eq!(percent_decode("%E4%B8%AD.png"), "中.png");
        assert_eq!(percent_decode("plain.png"), "plain.png");
        assert_eq!(percent_decode("bad%zz.png"), "bad%zz.png");
    }

    #[test]
    fn civil_date_conversion_is_correct() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
    }

    #[test]
    fn pdf_string_escapes_and_encodes_unicode() {
        assert_eq!(pdf_string("a(b)c\\d"), "(a\\(b\\)c\\\\d)");
        let unicode = pdf_string("中文");
        assert!(unicode.starts_with("<FEFF"));
        assert!(unicode.ends_with('>'));
    }

    #[test]
    fn cancellable_pdf_export_reports_progress_and_cleans_temp_on_cancel() {
        let dir = std::env::temp_dir().join(format!(
            "papyrus-pdf-cancel-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("out.pdf");
        let md = "# 章节\n\n测试中文段落。\n\n".repeat(40);
        let cancel = AtomicBool::new(false);
        let mut saw_progress = false;
        let err = export_with_options_cancellable(
            &md,
            None,
            &target,
            &Default::default(),
            &cancel,
            |done, total| {
                if total > 0 {
                    saw_progress = true;
                }
                if done == 0 {
                    cancel.store(true, Ordering::Release);
                }
            },
        )
        .expect_err("mid-export cancel must return Interrupted");
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert!(saw_progress);
        assert!(!target.exists());
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            0,
            "canceled PDF export must leave zero temp files behind"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
