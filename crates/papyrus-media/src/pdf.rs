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

mod images;
mod layout;
mod native;
mod parse;
mod table;
mod text;
mod theme;
mod writer;

pub use theme::PdfThemeId;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use layout::{Flow, LayoutCtx, Paginator, layout_blocks};
use native::{NativePdfConfig, PdfFontBinding, TextPaintStyle};
use parse::{Block, document_title, parse_with_options};
use text::{Measurer, system_fontdb};
use theme::PdfTheme;
use writer::{StreamingPdf, render_page_on_bg};

use crate::render_snapshot::{ExportContext, ExportDiagnostic, OffscreenContext};

/// Metadata describing one subsetted CIDFont embedded in the exported native PDF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfEmbeddedFontInfo {
    pub pdf_name: String,
    pub family: String,
    pub postscript: String,
    pub bundled_asset_id: Option<String>,
}

/// Structured report returned by [`export_with_context_report_cancellable`].
#[derive(Debug, Clone, Default)]
pub struct PdfExportReport {
    pub page_count: usize,
    pub used_fonts: Vec<PdfEmbeddedFontInfo>,
    pub diagnostics: Vec<ExportDiagnostic>,
    pub used_paper_pattern_xobject: bool,
    pub native_vector_math_count: usize,
    pub native_vector_diagram_count: usize,
    pub used_raster_fallback: bool,
}

/// Configurable print layout options for native PDF export.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfOptions {
    pub page_size: PageSize,
    pub theme: PdfThemeId,
    pub show_page_numbers: bool,
}

impl Default for PdfOptions {
    fn default() -> Self {
        Self {
            page_size: PageSize::A4,
            theme: PdfThemeId::Technical,
            show_page_numbers: true,
        }
    }
}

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
}

/// Rasterization scale (2.0 = 144 dpi).
pub(super) const RENDER_SCALE: f32 = 2.0;
/// JPEG quality for page rasters.
pub(super) const JPEG_QUALITY: u8 = 90;
/// Default body text size (used by `FontSpec::body` in tests).
#[cfg(test)]
pub(super) const BODY_SIZE: f32 = 10.5;
/// Code and table spacing defaults used for heading look-ahead reservation.
pub(super) const CODE_LH: f32 = 13.8;
pub(super) const CODE_PAD: f32 = 9.0;
pub(super) const TABLE_LH: f32 = 14.5;
pub(super) const CELL_PAD: f32 = 6.5;
/// List and quote indents.
pub(super) const LIST_INDENT: f32 = 20.0;
pub(super) const QUOTE_INDENT: f32 = 14.0;
/// Safety factor absorbing shaping/kerning drift when summing token widths.
pub(super) const WIDTH_SAFETY: f32 = 1.03;
/// Baseline offset from line top, as a fraction of the font size.
pub(super) const BASELINE_FACTOR: f32 = 0.84;
/// Font family lists; CJK-capable system fonts first, generic fallback last.
pub(super) const SANS_FAMILIES: &str =
    "'Microsoft YaHei','SimHei','SimSun','Noto Sans CJK SC','WenQuanYi Micro Hei',Arial,sans-serif";
pub(super) const SERIF_FAMILIES: &str =
    "'Source Han Serif SC','Noto Serif CJK SC','SimSun','Times New Roman',Georgia,serif";
pub(super) const MONO_FAMILIES: &str =
    "Consolas,'Courier New','Microsoft YaHei','Noto Sans Mono CJK SC',monospace";

/// Maximum accepted Markdown source size in bytes (2 MiB).
const MAX_SOURCE_BYTES: usize = 2 * 1024 * 1024;
/// Maximum number of pages produced.
pub(super) const MAX_PAGES: usize = 200;
/// Maximum number of blocks parsed.
pub(super) const MAX_BLOCKS: usize = 20_000;
/// Maximum total text characters parsed.
pub(super) const MAX_TEXT_CHARS: usize = 500_000;
/// Maximum number of image references parsed.
pub(super) const MAX_IMAGES: usize = 256;
/// Maximum number of text-measurement parses (cache misses).
pub(super) const MAX_MEASUREMENTS: usize = 40_000;
/// Maximum SVG elements emitted per page.
pub(super) const MAX_PAGE_ELEMENTS: usize = 10_000;
/// Maximum nesting depth for lists and quotes.
pub(super) const MAX_NESTING: usize = 16;
/// Maximum nesting depth for inline containers.
pub(super) const MAX_INLINE_NESTING: usize = 32;
/// Maximum table columns, rows and cells.
pub(super) const MAX_TABLE_COLS: usize = 32;
pub(super) const MAX_TABLE_ROWS: usize = 2_000;
pub(super) const MAX_TABLE_CELLS: usize = 20_000;
/// Maximum local image file size in bytes (16 MiB).
pub(super) const MAX_IMAGE_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum accepted image width or height in pixels.
pub(super) const MAX_IMAGE_SIDE: u32 = 8_192;
/// Maximum accepted image pixel count.
pub(super) const MAX_IMAGE_PIXELS: u64 = 16_000_000;
/// Maximum decoder memory for one image, in bytes (128 MiB).
pub(super) const MAX_IMAGE_DECODE_BYTES: u64 = 128 * 1024 * 1024;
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
    on_progress: F,
) -> io::Result<()>
where
    F: FnMut(usize, usize),
{
    export_with_pdf_options_cancellable(
        source,
        document,
        target,
        dialect,
        PdfOptions {
            page_size,
            ..PdfOptions::default()
        },
        cancel,
        on_progress,
    )
}

/// Export PDF using a frozen M5a/M5c [`ExportContext`], consuming the frozen
/// theme tokens, M1 bundled font library, paper pattern, and M4a/M4b vector math
/// and diagram pipelines.
///
/// Validates strict font requirements BEFORE creating or modifying `target`.
pub fn export_with_context_cancellable<F>(
    ctx: &ExportContext,
    target: &Path,
    cancel: &AtomicBool,
    on_progress: F,
) -> io::Result<()>
where
    F: FnMut(usize, usize),
{
    export_with_context_report_cancellable(ctx, target, cancel, on_progress).map(|_| ())
}

/// Export PDF using a frozen [`ExportContext`] and return a structured
/// [`PdfExportReport`] listing embedded subsetted fonts, diagnostics, vector
/// math/diagram counts, and paper-pattern Form XObject reuse.
pub fn export_with_context_report_cancellable<F>(
    ctx: &ExportContext,
    target: &Path,
    cancel: &AtomicBool,
    on_progress: F,
) -> io::Result<PdfExportReport>
where
    F: FnMut(usize, usize),
{
    // Validate frozen font assets & library build BEFORE touching `target`.
    ctx.validate()?;
    let page_size = PageSize::from_name(&ctx.pdf_paper);
    let theme = PdfTheme::from_export_context(ctx);
    let binding = PdfFontBinding::from_export_context(ctx);
    let default_family = ctx
        .theme
        .body_role
        .families
        .first()
        .map(String::as_str)
        .unwrap_or("Microsoft YaHei");
    let offscreen = if ctx.presentation.style == crate::render_snapshot::ExportStyleMode::PrintLight
        && ctx.theme.is_dark
    {
        let mut light_theme = crate::render_snapshot::ExportThemeSnapshot::fallback(false);
        light_theme.body_role = ctx.theme.body_role.clone();
        light_theme.code_role = ctx.theme.code_role.clone();
        light_theme.diagram_role = ctx.theme.diagram_role.clone();
        light_theme.typography = ctx.theme.typography.clone();
        light_theme.font_generation = ctx.theme.font_generation;
        let diagram_font = crate::render_snapshot::diagram_font_spec_from_frozen(
            &light_theme.diagram_role,
            &ctx.fonts,
        );
        let light_palette = light_theme.diagram_style.palette;
        light_theme.diagram_style = crate::render_style::RenderStyle::new(
            false,
            &ctx.theme.id,
            light_palette,
            diagram_font,
        );
        OffscreenContext::from_theme_and_fonts(
            &light_theme,
            &ctx.fonts,
            RENDER_SCALE,
            None,
            ctx.presentation.strict_fonts,
        )
    } else {
        ctx.offscreen_context(RENDER_SCALE, None)
    };
    let mut report = export_core(
        &ctx.source,
        ctx.document_path.as_deref(),
        target,
        &ctx.dialect,
        page_size,
        theme,
        ctx.fonts.fontdb.clone(),
        binding,
        default_family,
        Some(offscreen),
        ctx.presentation.strict_fonts,
        cancel,
        on_progress,
    )?;
    let mut all_diagnostics = ctx.diagnostics.clone();
    all_diagnostics.extend(report.diagnostics);
    report.diagnostics = all_diagnostics;
    Ok(report)
}

pub fn export_with_pdf_options_cancellable<F>(
    source: &str,
    document: Option<&Path>,
    target: &Path,
    dialect: &papyrus_config::DialectOptions,
    pdf_options: PdfOptions,
    cancel: &AtomicBool,
    on_progress: F,
) -> io::Result<()>
where
    F: FnMut(usize, usize),
{
    let theme = PdfTheme::resolve(pdf_options.theme, pdf_options.show_page_numbers);
    let fontdb = system_fontdb();
    export_core(
        source,
        document,
        target,
        dialect,
        pdf_options.page_size,
        theme,
        fontdb,
        PdfFontBinding::default(),
        "Microsoft YaHei",
        None,
        false,
        cancel,
        on_progress,
    )
    .map(|_| ())
}

#[allow(clippy::too_many_arguments)]
fn export_core<F>(
    source: &str,
    document: Option<&Path>,
    target: &Path,
    dialect: &papyrus_config::DialectOptions,
    page_size: PageSize,
    theme: PdfTheme,
    fontdb: Arc<resvg::usvg::fontdb::Database>,
    font_binding: PdfFontBinding,
    default_family: &str,
    offscreen: Option<OffscreenContext>,
    strict_fonts: bool,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> io::Result<PdfExportReport>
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

    let mut measurer = Measurer::new_with_binding(
        Arc::clone(&fontdb),
        font_binding.clone(),
        default_family,
        &theme.body_families_css,
        &theme.mono_families_css,
    );
    if strict_fonts && !measurer.has_fonts() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "严格字体模式中止 PDF 导出：未找到可嵌入的 TrueType 字体",
        ));
    }

    let doc_dir = document
        .and_then(|doc| doc.parent())
        .and_then(|dir| fs::canonicalize(dir).ok());

    let build_svg_body = !measurer.has_fonts();
    let paper_bg = theme.paper_bg.clone();
    let paper_bg_rgb = theme.paper_bg_rgb;
    let native_config = NativePdfConfig {
        paper_bg_rgb,
        margin_x: theme.margin_x,
        margin_top: theme.margin_top,
        margin_bottom: theme.margin_bottom,
        paper_pattern: theme.paper_pattern.clone(),
        text_paint: TextPaintStyle {
            highlight_rgb: theme.highlight_rgb,
            highlight_opacity: theme.highlight_opacity,
            highlight_fg_rgb: theme.highlight_fg_rgb,
            link_rgb: theme.link_rgb,
        },
        font_binding,
        strict_fonts,
    };

    let paginated = paginate_core(
        &blocks,
        &mut measurer,
        doc_dir,
        page_size,
        theme,
        offscreen,
        build_svg_body,
    )?;
    check_cancel(cancel)?;

    if target.exists() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "target PDF already exists",
        ));
    }
    let total_pages = paginated.page_ops.len();
    on_progress(0, total_pages);

    // Primary path: genuine native PDF 1.4 vector text + subsetted TrueType CIDFonts
    // + `/ToUnicode` CMaps + native vector graphics (math, diagrams, paper pattern, highlights).
    let outcome = native::write_native_pdf(
        &paginated.page_ops,
        page_size,
        &title,
        target,
        &fontdb,
        measurer.take_font_registry(),
        &native_config,
        cancel,
        &mut on_progress,
    )?;
    if outcome.written {
        return Ok(PdfExportReport {
            page_count: total_pages,
            used_fonts: outcome.used_fonts,
            diagnostics: outcome.diagnostics,
            used_paper_pattern_xobject: outcome.used_paper_pattern_xobject,
            native_vector_math_count: paginated.native_vector_math,
            native_vector_diagram_count: paginated.native_vector_diagrams,
            used_raster_fallback: false,
        });
    }

    // Graceful fallback if the host OS has zero embeddable TrueType fonts (non-strict mode only).
    let pages = &paginated.svg_pages;
    let mut pdf = StreamingPdf::create_temp_for(target, page_size)?;
    let mut total: usize = 0;
    let mut done_pages: usize = 0;
    let options = measurer.options();
    let batch_size = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 8);
    if pages.len() <= 1 || batch_size <= 1 {
        for body in pages {
            check_cancel(cancel)?;
            let (jpeg, width, height) =
                render_page_on_bg(body, options, page_size, &paper_bg, paper_bg_rgb)?;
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
            let paper_bg_ref = paper_bg.as_str();
            let rendered: Vec<io::Result<(Vec<u8>, u32, u32)>> = std::thread::scope(|scope| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|body| {
                        scope.spawn(move || {
                            render_page_on_bg(body, options, page_size, paper_bg_ref, paper_bg_rgb)
                        })
                    })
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
    pdf.finish_and_commit(&title, target)?;
    Ok(PdfExportReport {
        page_count: total_pages,
        used_fonts: Vec::new(),
        diagnostics: outcome.diagnostics,
        used_paper_pattern_xobject: false,
        native_vector_math_count: paginated.native_vector_math,
        native_vector_diagram_count: paginated.native_vector_diagrams,
        used_raster_fallback: true,
    })
}

/// Lay out `source` into paginated A4 SVG page bodies (one entry per PDF page)
/// without rasterizing to JPEG. Useful for deterministic page-by-page parity
/// and visual regression checks.
pub fn layout_page_svgs(
    source: &str,
    document: Option<&Path>,
    dialect: &papyrus_config::DialectOptions,
) -> io::Result<Vec<String>> {
    layout_page_svgs_with_options(source, document, dialect, PdfOptions::default())
}

pub fn layout_page_svgs_with_options(
    source: &str,
    document: Option<&Path>,
    dialect: &papyrus_config::DialectOptions,
    pdf_options: PdfOptions,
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
    paginate_with_options(&blocks, &mut measurer, doc_dir, pdf_options)
}

#[cfg(test)]
fn paginate(
    blocks: &[Block],
    measurer: &mut Measurer,
    doc_dir: Option<PathBuf>,
    page_size: PageSize,
) -> io::Result<Vec<String>> {
    paginate_with_options(
        blocks,
        measurer,
        doc_dir,
        PdfOptions {
            page_size,
            ..PdfOptions::default()
        },
    )
}

struct PaginatedPages {
    svg_pages: Vec<String>,
    page_ops: Vec<Vec<native::PdfOp>>,
    native_vector_math: usize,
    native_vector_diagrams: usize,
}

fn paginate_with_options(
    blocks: &[Block],
    measurer: &mut Measurer,
    doc_dir: Option<PathBuf>,
    pdf_options: PdfOptions,
) -> io::Result<Vec<String>> {
    let theme = PdfTheme::resolve(pdf_options.theme, pdf_options.show_page_numbers);
    paginate_core(
        blocks,
        measurer,
        doc_dir,
        pdf_options.page_size,
        theme,
        None,
        true,
    )
    .map(|p| p.svg_pages)
}

fn paginate_core(
    blocks: &[Block],
    measurer: &mut Measurer,
    doc_dir: Option<PathBuf>,
    page_size: PageSize,
    theme: PdfTheme,
    offscreen: Option<OffscreenContext>,
    build_svg_body: bool,
) -> io::Result<PaginatedPages> {
    let flow = Flow {
        x: theme.margin_x,
        width: page_size.width - 2.0 * theme.margin_x,
        color: theme.body_color.clone(),
        bar_x: None,
        bar_color: theme.quote_bar.clone(),
        bg_fill: None,
        font_scale: 1.0,
    };
    let mut paginator = Paginator::new(page_size, theme);
    let (native_vector_math, native_vector_diagrams) = {
        let mut ctx = LayoutCtx {
            measurer,
            doc_dir,
            images: 0,
            offscreen,
            build_svg_body,
            native_vector_math: 0,
            native_vector_diagrams: 0,
        };
        layout_blocks(&mut paginator, &mut ctx, &flow, blocks)?;
        (ctx.native_vector_math, ctx.native_vector_diagrams)
    };
    let (svg_pages, page_ops) = paginator.finish_with_ops()?;
    Ok(PaginatedPages {
        svg_pages,
        page_ops,
        native_vector_math,
        native_vector_diagrams,
    })
}

pub(super) fn invalid_input(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

pub(super) fn invalid_data(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use image::ImageFormat;

    use crate::export::{MAX_SVG_EXPORT_PIXELS, MAX_SVG_EXPORT_SIDE};

    use images::{ResolvedImage, resolve_image};
    use parse::{Inline, parse_document};
    use text::{Piece, tokenize};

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
        // Native vector PDFs contain catalog + pages + info + 2 objects per page
        // (content stream + page dict) plus subsetted font and embedded image objects.
        assert!(
            entries >= 4 + 2 * pages,
            "object count ({entries}) must cover catalog, pages, info, and {pages} pages"
        );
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
        assert!(find_last(&bytes, b"/Subtype /Type0").is_some());
        assert!(find_last(&bytes, b"/ToUnicode ").is_some());
        assert!(find_last(&bytes, b"/FlateDecode").is_some());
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
        assert!(matches!(&blocks[..], [Block::Code { text: s, .. }] if s.trim() == large));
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
                ..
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
        let source = "---\ntitle: 文档元标题\nauthor: 审校者\nkey: metadata\n---\n\n> [!NOTE]\n> alerttext\n\n7. **firstitem**\n   - [x] inneritem\n8. lastitem[^note]\n\n<details><summary>caption</summary>detailsbody</details>\n\n<table><tr><td>leftcell</td><td>rightcell</td></tr></table>\n\n<script>unsafeJS()</script>\n\nlineone<br>linetwo <img alt=\"picturealt\" src=\"https://example.org/x\">\n\n[^note]: **definition**\n\n    continuation\n";
        let blocks = parse_document(source).unwrap();
        let mut measurer = Measurer::new(system_fontdb());
        let pages = paginate(&blocks, &mut measurer, None, PageSize::A4).unwrap();
        assert_eq!(pages.len(), 1);
        let svg = &pages[0];
        for fragment in [
            "文档元标题",
            "审校者",
            "Note",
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
            "baseline-shift=\"super\"",
            ">1.</text>",
        ] {
            assert!(svg.contains(fragment), "missing {fragment} in {svg}");
        }
        assert!(
            !svg.contains("key: metadata"),
            "raw YAML frontmatter must not dump as code block"
        );
        assert!(
            !svg.contains("[!NOTE]"),
            "raw alert syntax must not leak into PDF"
        );
        assert!(
            !svg.contains("[^note]"),
            "raw footnote syntax must not leak into PDF"
        );
        assert!(!svg.contains("unsafeJS") && !svg.contains("example.org"));
        let temp = TempDir::new("mixed");
        let pdf = export_ok(source, None, &temp.path().join("mixed.pdf"));
        assert_eq!(validate_pdf(&pdf), 1);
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

    #[test]
    fn pdf_highlights_fenced_code_and_preserves_inline_html_and_wikilinks() {
        let source = "\
段落含 <u>下划线</u>、<kbd>Ctrl+S</kbd>、<mark>重点</mark> 与 [[docs/spec|规范文档]]。

```rs
// comment
fn greet(name: &str) -> usize {
    let msg = \"hello\";
    name.len() + msg.len()
}
```

```unknownlang
plain <raw> & text
```
";
        let blocks = parse_document(source).unwrap();
        let mut measurer = Measurer::new(system_fontdb());
        let pages = paginate(&blocks, &mut measurer, None, PageSize::A4).unwrap();
        assert_eq!(pages.len(), 1);
        let svg = &pages[0];
        assert!(svg.contains("text-decoration=\"underline\">下划线"));
        assert!(svg.contains("Ctrl+S"));
        assert!(svg.contains("fill=\"#854D0E\">重点"));
        assert!(svg.contains("规范文档") && !svg.contains("[[docs/spec"));
        assert!(svg.contains("fill=\"#CF222E\">fn</tspan>"));
        assert!(svg.contains("fill=\"#6E7781\">// comment</tspan>"));
        assert!(svg.contains("fill=\"#0A3069\">&quot;hello&quot;</tspan>"));
        assert!(svg.contains("plain &lt;raw&gt; &amp; text"));
    }

    #[test]
    fn pdf_semantics_classic_theme_three_line_table_and_page_numbers() {
        let source = "\
---
title: 中文长文排版测试
author: Papyrus
date: 2026-12-30
---

# 中文长文排版测试

正文包含脚注引用[^note1]与行内说明。

> [!NOTE]
> 提示块不应暴露原始标记。

| 列一 | 列二 |
| --- | --- |
| 甲 | 乙 |

[^note1]: 这是正式编号的脚注正文。
";
        let dialect = papyrus_config::DialectOptions::default();
        let classic_pages = layout_page_svgs_with_options(
            source,
            None,
            &dialect,
            PdfOptions {
                page_size: PageSize::A4,
                theme: PdfThemeId::Classic,
                show_page_numbers: true,
            },
        )
        .expect("classic layout");
        assert_eq!(classic_pages.len(), 1);
        let svg = &classic_pages[0];
        // Frontmatter parsed into metadata (duplicate title suppressed, never raw YAML code block).
        assert!(!svg.contains("title: 中文长文排版测试"));
        assert!(svg.contains("Papyrus"));
        assert!(svg.contains("2026-12-30"));
        assert_eq!(svg.matches("中文长文排版测试").count(), 1);
        // Alert renders cleanly without leaking raw `[!NOTE]` marker.
        assert!(!svg.contains("[!NOTE]"));
        assert!(svg.contains("提示块不应暴露原始标记。"));
        // Footnote renders as superscript `1` and bottom numbered entry.
        assert!(!svg.contains("[^note1]"));
        assert!(svg.contains("这是正式编号的脚注正文。"));
        // Classic theme uses serif font family; single-page docs cleanly omit page footers.
        assert!(svg.contains("Source Han Serif SC"));
        assert!(!svg.contains(">1 / 1<"));

        // Multi-page documents show centered `i / N` page numbers when enabled and omit when disabled.
        let multi = format!(
            "{source}\n{}",
            "分页段落用于验证多页页码与关闭选项。\n\n".repeat(45)
        );
        let with_nums = layout_page_svgs_with_options(
            &multi,
            None,
            &dialect,
            PdfOptions {
                page_size: PageSize::A4,
                theme: PdfThemeId::Classic,
                show_page_numbers: true,
            },
        )
        .expect("classic multi-page layout");
        assert!(with_nums.len() >= 2);
        let n = with_nums.len();
        assert!(with_nums[0].contains(&format!(">1 / {n}<")));
        assert!(with_nums[n - 1].contains(&format!(">{n} / {n}<")));

        let no_footer = layout_page_svgs_with_options(
            &multi,
            None,
            &dialect,
            PdfOptions {
                page_size: PageSize::A4,
                theme: PdfThemeId::Technical,
                show_page_numbers: false,
            },
        )
        .expect("technical multi-page layout without page numbers");
        assert!(no_footer.len() >= 2);
        assert!(!no_footer[0].contains(&format!(">1 / {}<", no_footer.len())));
    }

    #[test]
    fn native_pdf_embeds_subsetted_cid_fonts_and_selectable_unicode_text() {
        let temp = TempDir::new("native-vector-pdf");
        let target = temp.path().join("native.pdf");
        let source = "\
# 中文原生矢量标题

这段正文包含 English words、**加粗**、`code_token`，以及表格与公式：

| 栏目 | 说明 |
| --- | --- |
| 字体 | 现代无衬线（Segoe UI） |

$$E = mc^2 \\label{eq1}$$
";
        let bytes = export_ok(source, None, &target);
        assert_eq!(validate_pdf(&bytes), 1);

        // Must emit genuine native vector CIDFontType2 + subsetted FontFile2 + ToUnicode CMap,
        // NOT whole-page JPEG bitmaps (`/DCTDecode`).
        assert!(find_last(&bytes, b"/Subtype /Type0").is_some());
        assert!(find_last(&bytes, b"/Subtype /CIDFontType2").is_some());
        assert!(find_last(&bytes, b"/FontFile2 ").is_some());
        assert!(find_last(&bytes, b"/ToUnicode ").is_some());
        assert!(find_last(&bytes, b"/Encoding /Identity-H").is_some());
        assert!(
            find_last(&bytes, b"/DCTDecode").is_none(),
            "native vector PDF must not rasterize whole pages as JPEG"
        );
        // Embedded display math formula is locally rasterized as lossless FlateDecode XObject.
        assert!(find_last(&bytes, b"/Subtype /Image").is_some());
        // Subsetted font keeps total 1-page PDF compact (< 400 KiB instead of multi-MB unsubsetted TTF).
        assert!(
            bytes.len() < 400 * 1024,
            "subsetted native PDF should stay compact, got {} bytes",
            bytes.len()
        );
    }
}
