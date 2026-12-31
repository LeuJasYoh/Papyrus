//! Native PDF 1.4 vector text and graphics writer.
//!
//! Emits real selectable, searchable, copyable Unicode text via subsetted
//! TrueType CIDFonts (`Type0` + `CIDFontType2` + `/Identity-H` + `/ToUnicode` CMap),
//! native PDF vector paths for table borders, rules, backgrounds, and text
//! decorations, and lossless FlateDecode PNG XObjects strictly for embedded
//! media blocks (math formulas, Mermaid diagrams, SVGs, and user images).
//!
//! Zero `unsafe` code; never uses hidden-text overlays over full-page bitmaps.

mod cid;
mod fonts;
mod shaping;
pub(super) mod vector_draw;
mod writer;

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use resvg::usvg::fontdb;

pub(in crate::pdf) use fonts::{FontRegistry, PdfFontBinding, is_emoji_cluster};
pub(in crate::pdf) use shaping::{TextPaintStyle, measure_text_width};
pub(in crate::pdf) use vector_draw::{
    PdfVectorGraphic, diagram_scene_to_vector_graphic, math_scene_to_vector_graphic,
};

use fonts::write_subsetted_cid_font;
use shaping::{emit_styled_text_span, emit_text_run};
use vector_draw::{build_paper_pattern_form_stream, emit_vector_graphic};
use writer::{RawPdfWriter, rgb_f32, zlib_compress};

use super::parse::Style;
use super::text::FontSpec;
use super::theme::PdfPaperPatternSpec;
use super::writer::{creation_date, pdf_string};
use super::{MAX_PDF_BYTES, PageSize, PdfEmbeddedFontInfo, invalid_data, invalid_input};
use crate::render_snapshot::ExportDiagnostic;

/// Horizontal anchor for single-run positioned text (equation numbers, footers).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TextAnchor {
    Middle,
    End,
}

/// One segment inside a wrapped `TextLine`.
#[derive(Clone, Debug)]
pub(super) enum LineSegment {
    Text {
        text: String,
        style: Style,
    },
    Formula {
        offset_x: f32,
        top_y: f32,
        width: f32,
        height: f32,
        png_bytes: Arc<Vec<u8>>,
    },
    VectorFormula {
        offset_x: f32,
        top_y: f32,
        width: f32,
        height: f32,
        graphic: Arc<PdfVectorGraphic>,
    },
}

/// Page-level vector drawing operation in top-down PDF points (`(0,0)` = top-left).
#[derive(Clone, Debug)]
pub(super) enum PdfOp {
    FillRect {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        rgb: [u8; 3],
    },
    StrokeRect {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        rgb: [u8; 3],
        stroke_width: f32,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        rgb: [u8; 3],
        stroke_width: f32,
    },
    Image {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        png_bytes: Arc<Vec<u8>>,
    },
    VectorGraphic {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        graphic: Arc<PdfVectorGraphic>,
    },
    TextLine {
        x: f32,
        baseline: f32,
        base: FontSpec,
        rgb: [u8; 3],
        bidi_rtl: Option<bool>,
        segments: Vec<LineSegment>,
    },
    AnchoredText {
        x: f32,
        baseline: f32,
        anchor: TextAnchor,
        font: FontSpec,
        rgb: [u8; 3],
        text: String,
    },
}

/// Configuration for native PDF 1.4 emission (paper background, reusable paper
/// pattern Form XObject, text highlight/link paint tokens, and font binding).
#[derive(Clone, Debug)]
pub(super) struct NativePdfConfig {
    pub(super) paper_bg_rgb: [u8; 3],
    pub(super) margin_x: f32,
    pub(super) margin_top: f32,
    pub(super) margin_bottom: f32,
    pub(super) paper_pattern: PdfPaperPatternSpec,
    pub(super) text_paint: TextPaintStyle,
    pub(super) font_binding: PdfFontBinding,
    pub(super) strict_fonts: bool,
}

/// Outcome returned by [`write_native_pdf`].
#[derive(Clone, Debug, Default)]
pub(super) struct NativePdfOutcome {
    pub(super) written: bool,
    pub(super) used_fonts: Vec<PdfEmbeddedFontInfo>,
    pub(super) diagnostics: Vec<ExportDiagnostic>,
    pub(super) used_paper_pattern_xobject: bool,
}

/// Parse `#RGB` or `#RRGGBB` into `[r, g, b]`; falls back to dark charcoal ink.
pub(super) fn parse_hex_rgb(hex: &str) -> [u8; 3] {
    let s = hex.trim().trim_start_matches('#');
    if !s.is_ascii() {
        return [34, 38, 44];
    }
    if s.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&s[0..2], 16),
            u8::from_str_radix(&s[2..4], 16),
            u8::from_str_radix(&s[4..6], 16),
        )
    {
        return [r, g, b];
    }
    if s.len() == 3
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&s[0..1], 16),
            u8::from_str_radix(&s[1..2], 16),
            u8::from_str_radix(&s[2..3], 16),
        )
    {
        return [r * 17, g * 17, b * 17];
    }
    [34, 38, 44]
}

fn alloc_alpha_gs(
    alpha: f32,
    pdf: &mut RawPdfWriter,
    gs_cache: &mut BTreeMap<u16, (String, usize)>,
    used_list: &mut Vec<(String, usize)>,
) -> io::Result<String> {
    let clamped = if alpha.is_finite() {
        alpha.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let key = (clamped * 1000.0).round() as u16;
    if let Some((name, obj_id)) = gs_cache.get(&key) {
        if !used_list.iter().any(|(_, id)| *id == *obj_id) {
            used_list.push((name.clone(), *obj_id));
        }
        return Ok(name.clone());
    }
    let name = format!("GSa{key}");
    let obj_id = pdf.alloc_id();
    let val = f32::from(key) / 1000.0;
    let body = format!("<< /Type /ExtGState /ca {val:.3} /CA {val:.3} >>");
    pdf.write_object(obj_id, body.as_bytes())?;
    gs_cache.insert(key, (name.clone(), obj_id));
    used_list.push((name.clone(), obj_id));
    Ok(name)
}

/// Write a genuine native vector PDF 1.4 document with subsetted TrueType CIDFonts,
/// `/ToUnicode` CMaps, native vector graphics (math, diagrams, paper patterns,
/// translucent highlights), and locally embedded PNG XObjects where needed.
#[allow(clippy::too_many_arguments)]
pub(super) fn write_native_pdf<F>(
    pages: &[Vec<PdfOp>],
    page_size: PageSize,
    title: &str,
    target: &Path,
    fontdb: &fontdb::Database,
    warm_fonts: Option<FontRegistry<'static>>,
    config: &NativePdfConfig,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> io::Result<NativePdfOutcome>
where
    F: FnMut(usize, usize),
{
    let Some(mut fonts) = warm_fonts
        .or_else(|| FontRegistry::new_borrowed_with_binding(fontdb, config.font_binding.clone()))
    else {
        if config.strict_fonts {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "严格字体模式中止 PDF 导出：未找到可嵌入的 TrueType 字体",
            ));
        }
        return Ok(NativePdfOutcome::default());
    };

    // Fail early before opening or touching the target directory if bundled font
    // embedding / license validation already failed under strict mode.
    fonts.validate_strict_policy()?;

    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let (file, temp_path) = tempfile::Builder::new()
        .prefix(".papyrus-pdf-")
        .tempfile_in(parent)?
        .into_parts();
    let mut pdf = RawPdfWriter::new(file);
    pdf.write_bytes(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n")?;

    struct NativePageEntry {
        content_id: usize,
        xobjects: Vec<(String, usize)>,
        fonts: Vec<usize>,
        extgstates: Vec<(String, usize)>,
    }

    let mut image_cache: HashMap<(u32, usize), (String, usize)> = HashMap::new();
    let mut gs_cache: BTreeMap<u16, (String, usize)> = BTreeMap::new();
    let mut page_entries: Vec<NativePageEntry> = Vec::with_capacity(pages.len());

    // Emit ONE reusable Paper Pattern Form XObject (`/PatBg`) shared across all pages.
    let mut pat_gs: Vec<(String, usize)> = Vec::new();
    let mut pat_io_err: Option<io::Error> = None;
    let pat_stream = {
        let mut alloc_pat_gs = |alpha: f32| -> String {
            match alloc_alpha_gs(alpha, &mut pdf, &mut gs_cache, &mut pat_gs) {
                Ok(name) => name,
                Err(e) => {
                    if pat_io_err.is_none() {
                        pat_io_err = Some(e);
                    }
                    "GSa1000".to_owned()
                }
            }
        };
        build_paper_pattern_form_stream(
            page_size.width,
            page_size.height,
            config.margin_x,
            config.margin_top,
            config.margin_bottom,
            config.paper_pattern.pattern,
            config.paper_pattern.color_rgb,
            config.paper_pattern.opacity,
            config.paper_pattern.spacing_pt,
            config.paper_pattern.dot_radius_pt,
            config.paper_pattern.rule_width_pt,
            &mut alloc_pat_gs,
        )
    };
    if let Some(err) = pat_io_err {
        return Err(err);
    }
    let pat_bg_id = if let Some(pat_content) = pat_stream {
        let compressed = zlib_compress(pat_content.as_bytes())?;
        let obj_id = pdf.alloc_id();
        let mut pat_res = String::from("<< /ProcSet [/PDF]");
        if !pat_gs.is_empty() {
            pat_res.push_str(" /ExtGState <<");
            for (name, gs_id) in &pat_gs {
                pat_res.push_str(&format!(" /{name} {gs_id} 0 R"));
            }
            pat_res.push_str(" >>");
        }
        pat_res.push_str(" >>");
        let dict = format!(
            "<< /Type /XObject /Subtype /Form /FormType 1 /BBox [0 0 {:.2} {:.2}] \
             /Resources {pat_res} /Filter /FlateDecode /Length {} >>",
            page_size.width,
            page_size.height,
            compressed.len()
        );
        pdf.write_stream_object(obj_id, &dict, &compressed)?;
        Some(obj_id)
    } else {
        None
    };

    let total_pages = pages.len();
    let page_w = page_size.width;
    let page_h = page_size.height;
    for (page_idx, ops) in pages.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "export canceled",
            ));
        }

        let mut stream = String::with_capacity(8192);
        let mut page_xobjects: Vec<(String, usize)> = Vec::new();
        let mut page_fonts: Vec<usize> = Vec::new();
        let mut page_extgstates: Vec<(String, usize)> = Vec::new();
        let mut gs_err: Option<io::Error> = None;

        // Paint full-page paper background on every page when non-white (e.g. Vellum ivory or dark ink paper).
        if config.paper_bg_rgb != [255, 255, 255] {
            let (r, g, b) = rgb_f32(config.paper_bg_rgb);
            stream.push_str(&format!(
                "q {r:.4} {g:.4} {b:.4} rg 0 0 {page_w:.2} {page_h:.2} re f Q\n"
            ));
        }
        // Replay shared Paper Pattern Form XObject (`/PatBg`) over the paper fill.
        if let Some(pat_id) = pat_bg_id {
            page_xobjects.push(("PatBg".to_owned(), pat_id));
            stream.push_str("q /PatBg Do Q\n");
        }

        for op in ops {
            match op {
                PdfOp::FillRect {
                    x,
                    y,
                    width,
                    height,
                    rgb,
                } => {
                    let py = page_h - y - height;
                    let (r, g, b) = rgb_f32(*rgb);
                    stream.push_str(&format!(
                        "{r:.4} {g:.4} {b:.4} rg {x:.2} {py:.2} {width:.2} {height:.2} re f\n"
                    ));
                }
                PdfOp::StrokeRect {
                    x,
                    y,
                    width,
                    height,
                    rgb,
                    stroke_width,
                } => {
                    let py = page_h - y - height;
                    let (r, g, b) = rgb_f32(*rgb);
                    stream.push_str(&format!(
                        "{stroke_width:.2} w {r:.4} {g:.4} {b:.4} RG {x:.2} {py:.2} {width:.2} {height:.2} re S\n"
                    ));
                }
                PdfOp::Line {
                    x1,
                    y1,
                    x2,
                    y2,
                    rgb,
                    stroke_width,
                } => {
                    let py1 = page_h - y1;
                    let py2 = page_h - y2;
                    let (r, g, b) = rgb_f32(*rgb);
                    stream.push_str(&format!(
                        "{stroke_width:.2} w {r:.4} {g:.4} {b:.4} RG {x1:.2} {py1:.2} m {x2:.2} {py2:.2} l S\n"
                    ));
                }
                PdfOp::Image {
                    x,
                    y,
                    width,
                    height,
                    png_bytes,
                } => {
                    let im_name = embed_png_xobject(
                        &mut pdf,
                        &mut image_cache,
                        &mut page_xobjects,
                        png_bytes,
                    )?;
                    let py = page_h - y - height;
                    stream.push_str(&format!(
                        "q {width:.2} 0 0 {height:.2} {x:.2} {py:.2} cm /{im_name} Do Q\n"
                    ));
                }
                PdfOp::VectorGraphic {
                    x,
                    y,
                    width,
                    height,
                    graphic,
                } => {
                    let mut alloc_gs = |alpha: f32| -> String {
                        match alloc_alpha_gs(alpha, &mut pdf, &mut gs_cache, &mut page_extgstates) {
                            Ok(name) => name,
                            Err(e) => {
                                if gs_err.is_none() {
                                    gs_err = Some(e);
                                }
                                "GSa1000".to_owned()
                            }
                        }
                    };
                    emit_vector_graphic(
                        &mut stream,
                        &mut fonts,
                        &mut page_fonts,
                        graphic,
                        *x,
                        *y,
                        *width,
                        *height,
                        page_h,
                        &mut alloc_gs,
                    )?;
                    if let Some(err) = gs_err.take() {
                        return Err(err);
                    }
                }
                PdfOp::TextLine {
                    x,
                    baseline,
                    base,
                    rgb,
                    bidi_rtl,
                    segments,
                } => {
                    let mut cursor_x = *x;
                    let mut idx = 0usize;
                    while idx < segments.len() {
                        match &segments[idx] {
                            LineSegment::Formula {
                                offset_x,
                                top_y,
                                width,
                                height,
                                png_bytes,
                            } => {
                                let im_name = embed_png_xobject(
                                    &mut pdf,
                                    &mut image_cache,
                                    &mut page_xobjects,
                                    png_bytes,
                                )?;
                                let left = x + offset_x;
                                let py = page_h - top_y - height;
                                stream.push_str(&format!(
                                    "q {width:.2} 0 0 {height:.2} {left:.2} {py:.2} cm /{im_name} Do Q\n"
                                ));
                                cursor_x = left + width;
                                idx += 1;
                            }
                            LineSegment::VectorFormula {
                                offset_x,
                                top_y,
                                width,
                                height,
                                graphic,
                            } => {
                                let left = x + offset_x;
                                let mut alloc_gs = |alpha: f32| -> String {
                                    match alloc_alpha_gs(
                                        alpha,
                                        &mut pdf,
                                        &mut gs_cache,
                                        &mut page_extgstates,
                                    ) {
                                        Ok(name) => name,
                                        Err(e) => {
                                            if gs_err.is_none() {
                                                gs_err = Some(e);
                                            }
                                            "GSa1000".to_owned()
                                        }
                                    }
                                };
                                emit_vector_graphic(
                                    &mut stream,
                                    &mut fonts,
                                    &mut page_fonts,
                                    graphic,
                                    left,
                                    *top_y,
                                    *width,
                                    *height,
                                    page_h,
                                    &mut alloc_gs,
                                )?;
                                if let Some(err) = gs_err.take() {
                                    return Err(err);
                                }
                                cursor_x = left + width;
                                idx += 1;
                            }
                            LineSegment::Text { .. } => {
                                let start_idx = idx;
                                while idx < segments.len()
                                    && matches!(segments[idx], LineSegment::Text { .. })
                                {
                                    idx += 1;
                                }
                                let mut alloc_gs = |alpha: f32| -> String {
                                    match alloc_alpha_gs(
                                        alpha,
                                        &mut pdf,
                                        &mut gs_cache,
                                        &mut page_extgstates,
                                    ) {
                                        Ok(name) => name,
                                        Err(e) => {
                                            if gs_err.is_none() {
                                                gs_err = Some(e);
                                            }
                                            "GSa1000".to_owned()
                                        }
                                    }
                                };
                                let advance = emit_styled_text_span(
                                    &mut stream,
                                    &mut fonts,
                                    &mut page_fonts,
                                    &segments[start_idx..idx],
                                    cursor_x,
                                    *baseline,
                                    page_h,
                                    *base,
                                    *rgb,
                                    *bidi_rtl,
                                    config.text_paint,
                                    &mut alloc_gs,
                                )?;
                                if let Some(err) = gs_err.take() {
                                    return Err(err);
                                }
                                cursor_x += advance;
                            }
                        }
                    }
                }
                PdfOp::AnchoredText {
                    x,
                    baseline,
                    anchor,
                    font,
                    rgb,
                    text,
                } => {
                    let measured_w = measure_text_width(&mut fonts, text, *font);
                    let start_x = match anchor {
                        TextAnchor::Middle => x - measured_w * 0.5,
                        TextAnchor::End => x - measured_w,
                    };
                    emit_text_run(
                        &mut stream,
                        &mut fonts,
                        &mut page_fonts,
                        text,
                        start_x,
                        page_h - baseline,
                        *font,
                        *rgb,
                    )?;
                }
            }
        }

        let compressed = zlib_compress(stream.as_bytes())?;
        let content_id = pdf.alloc_id();
        let content_dict = format!("<< /Filter /FlateDecode /Length {} >>", compressed.len());
        pdf.write_stream_object(content_id, &content_dict, &compressed)?;
        if pdf.written_bytes() as usize > MAX_PDF_BYTES {
            return Err(invalid_input("PDF output exceeds the size limit"));
        }
        page_entries.push(NativePageEntry {
            content_id,
            xobjects: page_xobjects,
            fonts: page_fonts,
            extgstates: page_extgstates,
        });
        on_progress(page_idx + 1, total_pages);
    }

    if cancel.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "export canceled",
        ));
    }

    // Strict-font verification BEFORE committing target file: aborts cleanly on
    // restricted fonts or missing glyphs without ever creating/overwriting `target`.
    fonts.validate_strict_policy()?;

    // Pass 2: Subset and write every font face actually referenced across all pages ONCE.
    let mut font_obj_ids: HashMap<usize, usize> = HashMap::new();
    let mut used_fonts: Vec<PdfEmbeddedFontInfo> = Vec::new();
    for (font_idx, font) in fonts.fonts.iter().enumerate() {
        if !font.is_used() {
            continue;
        }
        let type0_id = write_subsetted_cid_font(&mut pdf, font)?;
        font_obj_ids.insert(font_idx, type0_id);
        used_fonts.push(PdfEmbeddedFontInfo {
            pdf_name: font.pdf_name.clone(),
            family: font.family_name.clone(),
            postscript: font.postscript_name.clone(),
            bundled_asset_id: font.bundled_asset_id.clone(),
        });
        if pdf.written_bytes() as usize > MAX_PDF_BYTES {
            return Err(invalid_input("PDF output exceeds the size limit"));
        }
    }

    // Pass 3: Write Page objects referencing their shared Font, XObject, and ExtGState resources.
    let mut page_ids = Vec::with_capacity(page_entries.len());
    for NativePageEntry {
        content_id,
        xobjects: page_xobjects,
        fonts: page_fonts,
        extgstates: page_extgstates,
    } in page_entries
    {
        let mut resources = String::from("<< /ProcSet [/PDF /Text /ImageC]");
        if !page_fonts.is_empty() {
            resources.push_str(" /Font <<");
            for font_idx in page_fonts {
                if let Some(&obj_id) = font_obj_ids.get(&font_idx) {
                    resources.push_str(&format!(" /F{font_idx} {obj_id} 0 R"));
                }
            }
            resources.push_str(" >>");
        }
        if !page_xobjects.is_empty() {
            resources.push_str(" /XObject <<");
            for (name, obj_id) in page_xobjects {
                resources.push_str(&format!(" /{name} {obj_id} 0 R"));
            }
            resources.push_str(" >>");
        }
        if !page_extgstates.is_empty() {
            resources.push_str(" /ExtGState <<");
            for (name, obj_id) in page_extgstates {
                resources.push_str(&format!(" /{name} {obj_id} 0 R"));
            }
            resources.push_str(" >>");
        }
        resources.push_str(" >>");

        let page_id = pdf.alloc_id();
        let page_obj = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {page_w:.2} {page_h:.2}] \
             /Resources {resources} /Contents {content_id} 0 R >>"
        );
        pdf.write_object(page_id, page_obj.as_bytes())?;
        page_ids.push(page_id);
    }

    // Catalog, Pages, Info, Xref, Trailer.
    let kids = page_ids
        .iter()
        .map(|id| format!("{id} 0 R"))
        .collect::<Vec<_>>()
        .join(" ");
    pdf.write_object(1, b"<< /Type /Catalog /Pages 2 0 R >>")?;
    let pages_obj = format!(
        "<< /Type /Pages /Kids [{kids}] /Count {} >>",
        page_ids.len()
    );
    pdf.write_object(2, pages_obj.as_bytes())?;
    let info_obj = format!(
        "<< /Producer (Papyrus) /Title {} /CreationDate ({}) >>",
        pdf_string(title),
        creation_date()
    );
    pdf.write_object(3, info_obj.as_bytes())?;

    let diagnostics = fonts.collect_diagnostics();
    pdf.finish_and_commit(temp_path, target)?;
    Ok(NativePdfOutcome {
        written: true,
        used_fonts,
        diagnostics,
        used_paper_pattern_xobject: pat_bg_id.is_some(),
    })
}

fn embed_png_xobject(
    pdf: &mut RawPdfWriter,
    cache: &mut HashMap<(u32, usize), (String, usize)>,
    page_images: &mut Vec<(String, usize)>,
    png_bytes: &[u8],
) -> io::Result<String> {
    let key = (crc32fast::hash(png_bytes), png_bytes.len());
    if let Some((name, obj_id)) = cache.get(&key) {
        if !page_images.iter().any(|(_, id)| *id == *obj_id) {
            page_images.push((name.clone(), *obj_id));
        }
        return Ok(name.clone());
    }

    let dyn_img = image::load_from_memory(png_bytes)
        .map_err(|err| invalid_data(&format!("embedded PNG failed to decode: {err}")))?;
    let rgb = dyn_img.to_rgb8();
    let (w, h) = rgb.dimensions();
    let compressed = zlib_compress(rgb.as_raw())?;

    let obj_id = pdf.alloc_id();
    let dict = format!(
        "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} \
         /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Length {} >>",
        compressed.len()
    );
    pdf.write_stream_object(obj_id, &dict, &compressed)?;

    let name = format!("Im{}", cache.len());
    cache.insert(key, (name.clone(), obj_id));
    page_images.push((name.clone(), obj_id));
    Ok(name)
}

#[cfg(test)]
mod tests {
    #[test]
    fn zero_glyph_single_char_page_declares_font_resource_and_preserves_tounicode() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("pua-single.pdf");
        crate::pdf::export("\u{10FFFD}", None, &target).expect("export single unmapped char");
        let bytes = std::fs::read(&target).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            text.contains("/Font << /F0 "),
            "unmapped single-char page must still declare its referenced font resource"
        );
        assert!(text.contains("/Subtype /Type0"));
        assert!(text.contains("/ToUnicode "));
    }
}
