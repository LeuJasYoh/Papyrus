//! UAX #9 Bidi reordering, `rustybuzz` OpenType shaping (`GSUB`/`GPOS`),
//! unified read-only width measurement, and PDF text-operator emission.

use std::io;

use unicode_bidi::BidiInfo;
use unicode_script::Script as UniScript;
use unicode_segmentation::UnicodeSegmentation;

use super::LineSegment;
use super::cid::encode_utf16be_hex_with_bom;
use super::fonts::{FontRegistry, LoadedFont, cluster_primary_script};
use super::writer::rgb_f32;
use crate::pdf::parse::{Script, Style};
use crate::pdf::text::FontSpec;

/// Theme-resolved text paint tokens passed to inline span emission for
/// links and translucent highlight bands (`==highlight==`).
#[derive(Clone, Copy, Debug)]
pub(in crate::pdf) struct TextPaintStyle {
    pub(in crate::pdf) highlight_rgb: [u8; 3],
    pub(in crate::pdf) highlight_opacity: f32,
    pub(in crate::pdf) highlight_fg_rgb: [u8; 3],
    pub(in crate::pdf) link_rgb: [u8; 3],
}

impl Default for TextPaintStyle {
    fn default() -> Self {
        Self {
            highlight_rgb: [254, 240, 138],
            highlight_opacity: 0.72,
            highlight_fg_rgb: [133, 77, 14],
            link_rgb: [0x1F, 0x5F, 0x99],
        }
    }
}

enum ResolvedCluster {
    Tab,
    ZeroWidth(char),
    Shaped {
        font_idx: usize,
        script: Option<UniScript>,
        text: String,
    },
    Missing {
        font_idx: usize,
        text: String,
    },
}

fn split_text_across_glyphs(text: &str, glyph_count: usize) -> Vec<&str> {
    if glyph_count == 0 {
        return Vec::new();
    }
    if glyph_count == 1 {
        return vec![text];
    }
    let char_starts: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    let mut out = Vec::with_capacity(glyph_count);
    if char_starts.len() >= glyph_count {
        for g in 0..glyph_count {
            let start = char_starts[g];
            let end = if g + 1 < glyph_count {
                char_starts[g + 1]
            } else {
                text.len()
            };
            out.push(&text[start..end]);
        }
    } else {
        out.push(text);
        out.extend(std::iter::repeat_n("", glyph_count - 1));
    }
    out
}

/// Partition `text` by complete grapheme clusters, resolving each cluster through
/// `FontRegistry` and merging consecutive clusters sharing a font and compatible script.
/// Shared identically by both read-only measurement and PDF stream emission.
fn partition_clusters(
    fonts: &mut FontRegistry<'_>,
    text: &str,
    spec: FontSpec,
) -> Vec<ResolvedCluster> {
    let primary_idx = fonts.primary_index(spec);
    let mut chunks: Vec<ResolvedCluster> = Vec::new();
    for g in text.graphemes(true) {
        if g == "\t" {
            chunks.push(ResolvedCluster::Tab);
            continue;
        }
        // Preserve standalone zero-width format scalars (ZWSP, ZWNJ, ZWJ, ZWNBSP) as
        // invisible zero-width glyphs so text extraction never drops them while advancing 0pt.
        if matches!(g, "\u{200B}" | "\u{200C}" | "\u{200D}" | "\u{FEFF}") {
            let ch = g.chars().next().unwrap();
            chunks.push(ResolvedCluster::ZeroWidth(ch));
            continue;
        }
        if g.chars().all(|c| c.is_control() && c != '\t') {
            continue;
        }
        if let Some(font_idx) = fonts.resolve_cluster_font(g, spec) {
            let g_script = cluster_primary_script(g);
            let can_merge = matches!(
                chunks.last(),
                Some(ResolvedCluster::Shaped {
                    font_idx: prev_idx,
                    script: prev_script,
                    ..
                }) if *prev_idx == font_idx
                    && (g_script.is_none() || prev_script.is_none() || *prev_script == g_script)
            );
            if can_merge
                && let Some(ResolvedCluster::Shaped {
                    script: prev_script,
                    text: prev_text,
                    ..
                }) = chunks.last_mut()
            {
                if prev_script.is_none() {
                    *prev_script = g_script;
                }
                prev_text.push_str(g);
            } else {
                chunks.push(ResolvedCluster::Shaped {
                    font_idx,
                    script: g_script,
                    text: g.to_owned(),
                });
            }
        } else {
            chunks.push(ResolvedCluster::Missing {
                font_idx: primary_idx,
                text: g.to_owned(),
            });
        }
    }
    chunks
}

fn shape_run_advance_readonly(font: &LoadedFont, run_text: &str, size: f32, is_rtl: bool) -> f32 {
    let Some(rb_face) = rustybuzz::Face::from_slice(&font.raw_data, font.face_index) else {
        return (f32::from(font.notdef_w_1000) / 1000.0) * size;
    };
    let mut buffer = rustybuzz::UnicodeBuffer::new();
    buffer.push_str(run_text);
    buffer.set_direction(if is_rtl {
        rustybuzz::Direction::RightToLeft
    } else {
        rustybuzz::Direction::LeftToRight
    });
    buffer.guess_segment_properties();
    let glyph_buffer = rustybuzz::shape(&rb_face, &[], buffer);
    let scale = size / f32::from(font.units_per_em);
    glyph_buffer
        .glyph_positions()
        .iter()
        .map(|pos| (pos.x_advance as f32) * scale)
        .sum()
}

fn measure_shaped_run_width(
    fonts: &mut FontRegistry<'_>,
    text: &str,
    spec: FontSpec,
    is_rtl: bool,
) -> f32 {
    let primary_idx = fonts.primary_index(spec);
    let chunks = partition_clusters(fonts, text, spec);
    let mut total = 0.0f32;
    for chunk in chunks {
        match chunk {
            ResolvedCluster::Tab => {
                let adv_em = fonts.fonts[primary_idx]
                    .lookup_orig_glyph_readonly(' ')
                    .map(|(_, _, adv)| adv * 4.0)
                    .unwrap_or(1.0);
                total += adv_em * spec.size;
            }
            ResolvedCluster::ZeroWidth(_) => {}
            ResolvedCluster::Missing { font_idx, .. } => {
                total += (f32::from(fonts.fonts[font_idx].notdef_w_1000) / 1000.0) * spec.size;
            }
            ResolvedCluster::Shaped {
                font_idx,
                text: run_text,
                ..
            } => {
                total += shape_run_advance_readonly(
                    &fonts.fonts[font_idx],
                    &run_text,
                    spec.size,
                    is_rtl,
                );
            }
        }
    }
    total
}

/// Pure read-only measurement of `text` using the exact same `FontRegistry` dynamic
/// fallback, UAX #9 Bidi run segmentation, and `rustybuzz` OpenType shaping used
/// when emitting the PDF content stream. Never allocates CIDs or marks fonts used.
pub(in crate::pdf) fn measure_text_width(
    fonts: &mut FontRegistry<'_>,
    text: &str,
    spec: FontSpec,
) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    if text.is_ascii() {
        return measure_shaped_run_width(fonts, text, spec, false);
    }
    let bidi = BidiInfo::new(text, None);
    let mut total = 0.0f32;
    for para in &bidi.paragraphs {
        let (levels, visual_runs) = bidi.visual_runs(para, para.range.clone());
        for run_range in visual_runs {
            let is_rtl = levels[run_range.start].is_rtl();
            total += measure_shaped_run_width(fonts, &text[run_range], spec, is_rtl);
        }
    }
    total
}

/// Emit a contiguous sequence of `LineSegment::Text` with full UAX #9 Bidi reordering
/// across segment boundaries, complete-grapheme-cluster font fallback, and `rustybuzz`
/// OpenType shaping (`GSUB`/`GPOS`).
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_styled_text_span<G>(
    stream: &mut String,
    fonts: &mut FontRegistry<'_>,
    page_fonts: &mut Vec<usize>,
    segments: &[LineSegment],
    start_x: f32,
    baseline: f32,
    page_h: f32,
    base: FontSpec,
    default_rgb: [u8; 3],
    bidi_rtl: Option<bool>,
    paint: TextPaintStyle,
    alloc_alpha_gs: &mut G,
) -> io::Result<f32>
where
    G: FnMut(f32) -> String,
{
    struct StyleSpan {
        byte_range: std::ops::Range<usize>,
        style: Style,
    }

    let mut full_text = String::new();
    let mut spans: Vec<StyleSpan> = Vec::with_capacity(segments.len());
    for seg in segments {
        if let LineSegment::Text { text, style } = seg {
            if text.is_empty() {
                continue;
            }
            let start = full_text.len();
            full_text.push_str(text);
            let end = full_text.len();
            if let Some(last) = spans.last_mut()
                && last.style == *style
            {
                last.byte_range.end = end;
            } else {
                spans.push(StyleSpan {
                    byte_range: start..end,
                    style: *style,
                });
            }
        }
    }
    if full_text.is_empty() {
        return Ok(0.0);
    }

    let base_level = bidi_rtl.map(|rtl| {
        if rtl {
            unicode_bidi::Level::rtl()
        } else {
            unicode_bidi::Level::ltr()
        }
    });
    let bidi = BidiInfo::new(&full_text, base_level);
    let mut cursor_x = start_x;
    for para in &bidi.paragraphs {
        let (levels, visual_runs) = bidi.visual_runs(para, para.range.clone());
        let any_rtl = visual_runs.iter().any(|r| levels[r.start].is_rtl());

        // Render every visual piece at its exact UAX #9 visual X coordinate; when a line
        // contains RTL runs, emit the positioned pieces in logical byte order so PDF text
        // extractors preserve logical reading order while glyphs stay at true visual X.
        let mut rendered_pieces: Vec<(usize, String)> = Vec::new();
        for run_range in visual_runs {
            let is_rtl = levels[run_range.start].is_rtl();
            let mut styled_pieces: Vec<(std::ops::Range<usize>, Style)> = Vec::new();
            for sp in &spans {
                let s = run_range.start.max(sp.byte_range.start);
                let e = run_range.end.min(sp.byte_range.end);
                if s < e {
                    styled_pieces.push((s..e, sp.style));
                }
            }
            if is_rtl {
                styled_pieces.reverse();
            }

            for (piece_range, style) in styled_pieces {
                let spec = base.with_style(style);
                let run_rgb = if let Some(rgb) = style.color {
                    rgb
                } else if style.highlight {
                    paint.highlight_fg_rgb
                } else if style.link {
                    paint.link_rgb
                } else {
                    default_rgb
                };
                let eff_baseline = match style.script {
                    Some(Script::Super) => baseline - base.size * 0.34,
                    Some(Script::Sub) => baseline + base.size * 0.22,
                    None => baseline,
                };
                let piece_start_x = cursor_x;
                let logical_start = piece_range.start;
                let mut text_buf = String::new();
                let adv = emit_shaped_run(
                    &mut text_buf,
                    fonts,
                    page_fonts,
                    &full_text[piece_range],
                    piece_start_x,
                    page_h - eff_baseline,
                    spec,
                    run_rgb,
                    is_rtl,
                )?;
                cursor_x += adv;
                let mut piece_buf = String::with_capacity(text_buf.len() + 128);
                if style.highlight && adv > 0.2 && paint.highlight_opacity > 0.01 {
                    let pad_x = (spec.size * 0.12).min(1.5);
                    let hl_x = piece_start_x - pad_x;
                    let hl_w = adv + pad_x * 2.0;
                    let hl_h = spec.size * 1.18;
                    let hl_y = (page_h - eff_baseline) - spec.size * 0.24;
                    let gs_name = alloc_alpha_gs(paint.highlight_opacity);
                    let (hr, hg, hb) = rgb_f32(paint.highlight_rgb);
                    piece_buf.push_str(&format!(
                        "q /{gs_name} gs {hr:.4} {hg:.4} {hb:.4} rg {hl_x:.2} {hl_y:.2} {hl_w:.2} {hl_h:.2} re f Q\n"
                    ));
                }
                piece_buf.push_str(&text_buf);
                if style.underline && adv > 0.2 {
                    let uy = page_h - (eff_baseline + spec.size * 0.14);
                    let lw = (spec.size * 0.065).max(0.45);
                    let (r, g, b) = rgb_f32(run_rgb);
                    piece_buf.push_str(&format!(
                        "{lw:.2} w {r:.4} {g:.4} {b:.4} RG {piece_start_x:.2} {uy:.2} m {cursor_x:.2} {uy:.2} l S\n"
                    ));
                }
                if style.strike && adv > 0.2 {
                    let sy = page_h - (eff_baseline - spec.size * 0.28);
                    let lw = (spec.size * 0.065).max(0.45);
                    let (r, g, b) = rgb_f32(run_rgb);
                    piece_buf.push_str(&format!(
                        "{lw:.2} w {r:.4} {g:.4} {b:.4} RG {piece_start_x:.2} {sy:.2} m {cursor_x:.2} {sy:.2} l S\n"
                    ));
                }
                rendered_pieces.push((logical_start, piece_buf));
            }
        }
        if any_rtl {
            rendered_pieces.sort_by_key(|(start, _)| *start);
        }
        for (_, buf) in rendered_pieces {
            stream.push_str(&buf);
        }
    }
    Ok(cursor_x - start_x)
}

/// Emit a single-style text string (used by `AnchoredText` such as equation numbers/footers)
/// using full Bidi + cluster font fallback + `rustybuzz` shaping.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_text_run(
    stream: &mut String,
    fonts: &mut FontRegistry<'_>,
    page_fonts: &mut Vec<usize>,
    text: &str,
    start_x: f32,
    pdf_baseline_y: f32,
    spec: FontSpec,
    rgb: [u8; 3],
) -> io::Result<f32> {
    if text.is_empty() {
        return Ok(0.0);
    }
    let bidi = BidiInfo::new(text, None);
    let mut cursor_x = start_x;
    for para in &bidi.paragraphs {
        let (levels, visual_runs) = bidi.visual_runs(para, para.range.clone());
        let any_rtl = visual_runs.iter().any(|r| levels[r.start].is_rtl());
        let mut rendered_pieces: Vec<(usize, String)> = Vec::new();
        for run_range in visual_runs {
            let is_rtl = levels[run_range.start].is_rtl();
            let logical_start = run_range.start;
            let mut piece_buf = String::new();
            cursor_x += emit_shaped_run(
                &mut piece_buf,
                fonts,
                page_fonts,
                &text[run_range],
                cursor_x,
                pdf_baseline_y,
                spec,
                rgb,
                is_rtl,
            )?;
            rendered_pieces.push((logical_start, piece_buf));
        }
        if any_rtl {
            rendered_pieces.sort_by_key(|(start, _)| *start);
        }
        for (_, buf) in rendered_pieces {
            stream.push_str(&buf);
        }
    }
    Ok(cursor_x - start_x)
}

#[allow(clippy::too_many_arguments)]
fn emit_shaped_run(
    stream: &mut String,
    fonts: &mut FontRegistry<'_>,
    page_fonts: &mut Vec<usize>,
    text: &str,
    start_x: f32,
    pdf_baseline_y: f32,
    spec: FontSpec,
    rgb: [u8; 3],
    is_rtl: bool,
) -> io::Result<f32> {
    let primary_idx = fonts.primary_index(spec);
    let chunks = partition_clusters(fonts, text, spec);
    if chunks.is_empty() {
        return Ok(0.0);
    }

    let mut indexed_chunks: Vec<(usize, ResolvedCluster)> =
        chunks.into_iter().enumerate().collect();
    if is_rtl {
        indexed_chunks.reverse();
    }

    let (r, g_col, b) = rgb_f32(rgb);
    let mut cursor_x = start_x;
    let mut rendered_chunks: Vec<(usize, String)> = Vec::with_capacity(indexed_chunks.len());
    for (logical_idx, chunk) in indexed_chunks {
        let mut chunk_buf = String::new();
        match chunk {
            ResolvedCluster::Tab => {
                if !page_fonts.contains(&primary_idx) {
                    page_fonts.push(primary_idx);
                }
                let space_info = fonts.fonts[primary_idx].lookup_orig_glyph_cached(' ');
                let (subset_gid, w_1000, adv_em) = if let Some((orig, w, adv)) = space_info {
                    (
                        fonts.fonts[primary_idx].remapper.remap(orig),
                        w.saturating_mul(4),
                        adv * 4.0,
                    )
                } else {
                    (0, 1000, 1.0)
                };
                let cid = fonts.fonts[primary_idx]
                    .cids
                    .allocate(subset_gid, "\t", w_1000)?;
                write_cid_run_bt(
                    &mut chunk_buf,
                    primary_idx,
                    spec.size,
                    (r, g_col, b),
                    false,
                    false,
                    cursor_x,
                    pdf_baseline_y,
                    &[cid],
                );
                cursor_x += adv_em * spec.size;
            }
            ResolvedCluster::ZeroWidth(ch) => {
                if !page_fonts.contains(&primary_idx) {
                    page_fonts.push(primary_idx);
                }
                let (cid, adv_em) = fonts.fonts[primary_idx].emit_zero_width_char(ch)?;
                write_invisible_cid_bt(
                    &mut chunk_buf,
                    primary_idx,
                    spec.size,
                    cursor_x,
                    pdf_baseline_y,
                    cid,
                );
                cursor_x += adv_em * spec.size;
            }
            ResolvedCluster::Missing {
                font_idx,
                text: missing,
            } => {
                fonts.record_missing_cluster(font_idx, &missing);
                if !page_fonts.contains(&font_idx) {
                    page_fonts.push(font_idx);
                }
                let (cid, adv_em) = fonts.fonts[font_idx].emit_missing_text(&missing)?;
                write_cid_run_bt(
                    &mut chunk_buf,
                    font_idx,
                    spec.size,
                    (r, g_col, b),
                    false,
                    false,
                    cursor_x,
                    pdf_baseline_y,
                    &[cid],
                );
                cursor_x += adv_em * spec.size;
            }
            ResolvedCluster::Shaped {
                font_idx,
                text: run_text,
                ..
            } => {
                if !page_fonts.contains(&font_idx) {
                    page_fonts.push(font_idx);
                }
                let adv = shape_and_emit_font_run(
                    &mut chunk_buf,
                    &mut fonts.fonts[font_idx],
                    font_idx,
                    &run_text,
                    cursor_x,
                    pdf_baseline_y,
                    spec,
                    (r, g_col, b),
                    is_rtl,
                )?;
                cursor_x += adv;
            }
        }
        rendered_chunks.push((logical_idx, chunk_buf));
    }

    if is_rtl {
        rendered_chunks.sort_by_key(|(idx, _)| *idx);
    }
    for (_, buf) in rendered_chunks {
        stream.push_str(&buf);
    }

    Ok(cursor_x - start_x)
}

/// Emit a single invisible CID (`3 Tr ... 0 Tr`, ISO 32000-1 §9.3.6) so zero-width
/// format characters preserve `/ToUnicode` without ever painting visible `.notdef` ink.
fn write_invisible_cid_bt(
    stream: &mut String,
    font_idx: usize,
    size: f32,
    x: f32,
    y: f32,
    cid: u16,
) {
    stream.push_str(&format!(
        "BT /F{font_idx} {size:.2} Tf 3 Tr 1 0 0 1 {x:.2} {y:.2} Tm <{cid:04X}> Tj 0 Tr ET\n"
    ));
}

#[allow(clippy::too_many_arguments)]
fn write_cid_run_bt(
    stream: &mut String,
    font_idx: usize,
    size: f32,
    rgb: (f32, f32, f32),
    faux_bold: bool,
    faux_italic: bool,
    x: f32,
    y: f32,
    cids: &[u16],
) {
    let (r, g, b) = rgb;
    let slant = if faux_italic { "0.21" } else { "0" };
    stream.push_str("BT ");
    stream.push_str(&format!("/F{font_idx} {size:.2} Tf "));
    stream.push_str(&format!("{r:.4} {g:.4} {b:.4} rg "));
    if faux_bold {
        let sw = (size * 0.026).max(0.2);
        stream.push_str(&format!("2 Tr {sw:.3} w {r:.4} {g:.4} {b:.4} RG "));
    }
    stream.push_str(&format!("1 0 {slant} 1 {x:.2} {y:.2} Tm <"));
    for &cid in cids {
        stream.push_str(&format!("{cid:04X}"));
    }
    stream.push_str("> Tj ");
    if faux_bold {
        stream.push_str("0 Tr ");
    }
    stream.push_str("ET\n");
}

/// Shape `run_text` with `rustybuzz` using `font`, emitting exact glyph positions and
/// cluster-scoped `/ActualText` whenever a cluster expands to multiple glyphs (LTR).
#[allow(clippy::too_many_arguments)]
fn shape_and_emit_font_run(
    stream: &mut String,
    font: &mut LoadedFont,
    font_idx: usize,
    run_text: &str,
    start_x: f32,
    pdf_baseline_y: f32,
    spec: FontSpec,
    rgb: (f32, f32, f32),
    is_rtl: bool,
) -> io::Result<f32> {
    let Some(rb_face) = rustybuzz::Face::from_slice(&font.raw_data, font.face_index) else {
        let (cid, adv_em) = font.emit_missing_text(run_text)?;
        write_cid_run_bt(
            stream,
            font_idx,
            spec.size,
            rgb,
            false,
            false,
            start_x,
            pdf_baseline_y,
            &[cid],
        );
        return Ok(adv_em * spec.size);
    };

    let mut buffer = rustybuzz::UnicodeBuffer::new();
    buffer.push_str(run_text);
    buffer.set_direction(if is_rtl {
        rustybuzz::Direction::RightToLeft
    } else {
        rustybuzz::Direction::LeftToRight
    });
    buffer.guess_segment_properties();
    let glyph_buffer = rustybuzz::shape(&rb_face, &[], buffer);
    let infos = glyph_buffer.glyph_infos();
    let positions = glyph_buffer.glyph_positions();
    if infos.is_empty() {
        return Ok(0.0);
    }

    let faux_bold = spec.bold && !font.is_bold;
    let faux_italic = spec.italic && !font.is_italic;
    let scale = spec.size / f32::from(font.units_per_em);

    struct ShapedGroup<'t> {
        text: &'t str,
        start_glyph: usize,
        end_glyph: usize,
    }
    let mut groups: Vec<ShapedGroup<'_>> = Vec::new();
    let mut i = 0usize;
    let mut prev_rtl_bound = run_text.len();
    while i < infos.len() {
        let c = infos[i].cluster as usize;
        let mut j = i + 1;
        while j < infos.len() && infos[j].cluster as usize == c {
            j += 1;
        }
        let slice = if is_rtl {
            let end = prev_rtl_bound.min(run_text.len());
            let start = c.min(end);
            prev_rtl_bound = start;
            run_text.get(start..end).unwrap_or("")
        } else {
            let start = c.min(run_text.len());
            let end = if j < infos.len() {
                (infos[j].cluster as usize).clamp(start, run_text.len())
            } else {
                run_text.len()
            };
            run_text.get(start..end).unwrap_or("")
        };
        groups.push(ShapedGroup {
            text: slice,
            start_glyph: i,
            end_glyph: j,
        });
        i = j;
    }

    if is_rtl {
        // Keep visual origins from shaping, but emit clusters in source order.
        // A ligature's CID must map to its logical Unicode sequence.
        let mut cursor = start_x;
        let origins: Vec<_> = positions
            .iter()
            .map(|pos| {
                let x = cursor + pos.x_offset as f32 * scale;
                cursor += pos.x_advance as f32 * scale;
                (x, pdf_baseline_y + pos.y_offset as f32 * scale)
            })
            .collect();
        for group in groups.into_iter().rev() {
            let range = group.start_glyph..group.end_glyph;
            let texts = split_text_across_glyphs(group.text, range.len());
            for (k, text) in range.rev().zip(texts) {
                let (x, y) = origins[k];
                let gid = infos[k].glyph_id as u16;
                let (cid, _) = font.emit_shaped_glyph(gid, text, positions[k].x_advance <= 0)?;
                write_cid_run_bt(
                    stream,
                    font_idx,
                    spec.size,
                    rgb,
                    faux_bold,
                    faux_italic,
                    x,
                    y,
                    &[cid],
                );
            }
        }
        return Ok(cursor - start_x);
    }

    let mut cursor_x = start_x;
    let mut simple_batch_x = start_x;
    let mut simple_batch: Vec<u16> = Vec::new();

    let flush_simple = |stream: &mut String, batch: &mut Vec<u16>, batch_x: f32| {
        if !batch.is_empty() {
            write_cid_run_bt(
                stream,
                font_idx,
                spec.size,
                rgb,
                faux_bold,
                faux_italic,
                batch_x,
                pdf_baseline_y,
                batch,
            );
            batch.clear();
        }
    };

    let (r, g_col, b) = rgb;
    let slant = if faux_italic { "0.21" } else { "0" };

    for group in groups {
        let glyph_count = group.end_glyph - group.start_glyph;
        let has_offset = (group.start_glyph..group.end_glyph)
            .any(|k| positions[k].x_offset != 0 || positions[k].y_offset != 0);

        if glyph_count == 1 && !has_offset {
            let k = group.start_glyph;
            let gid = infos[k].glyph_id as u16;
            let adv_units = positions[k].x_advance;
            let (cid, nominal_units) = font.emit_shaped_glyph(gid, group.text, adv_units <= 0)?;
            if simple_batch.is_empty() {
                simple_batch_x = cursor_x;
            }
            simple_batch.push(cid);
            cursor_x += (adv_units as f32) * scale;
            if adv_units != nominal_units {
                flush_simple(stream, &mut simple_batch, simple_batch_x);
            }
            continue;
        }

        flush_simple(stream, &mut simple_batch, simple_batch_x);
        let wrap_cluster_actual = glyph_count > 1;
        let glyph_texts = split_text_across_glyphs(group.text, glyph_count);

        // Precompute exact visual `(gx, gy, gid, shaped_x_advance)` for every glyph in the cluster.
        let mut cluster_glyphs: Vec<(f32, f32, u16, i32)> = Vec::with_capacity(glyph_count);
        for k in group.start_glyph..group.end_glyph {
            let pos = positions[k];
            let gx = cursor_x + (pos.x_offset as f32) * scale;
            let gy = pdf_baseline_y + (pos.y_offset as f32) * scale;
            let gid = infos[k].glyph_id as u16;
            cluster_glyphs.push((gx, gy, gid, pos.x_advance));
            cursor_x += (pos.x_advance as f32) * scale;
        }
        if cluster_glyphs.len() > 1 {
            // Only reorder LTR multi-glyph clusters when there is an actual backward X jump
            // or a non-positive-advance overlay trailing an advancing glyph at the same X
            // (e.g. Segoe UI Emoji ZWJ sequences like `👨‍👩‍👧‍👦` / `👩‍❤️‍💋‍👨`). Monotonic
            // base+combining-mark clusters (e.g. `e\u{0301}`, `a\u{0308}\u{0301}`) keep their
            // original HarfBuzz order and base->mark `/ToUnicode` pairing untouched.
            let needs_reorder = cluster_glyphs.windows(2).any(|w| {
                let ax = (w[0].0 * 100.0).round() as i64;
                let bx = (w[1].0 * 100.0).round() as i64;
                bx < ax || (cluster_glyphs.len() >= 3 && bx == ax && w[0].3 > 0 && w[1].3 <= 0)
            });
            if needs_reorder {
                cluster_glyphs.sort_by(|a, b| {
                    let ax = (a.0 * 100.0).round() as i64;
                    let bx = (b.0 * 100.0).round() as i64;
                    ax.cmp(&bx).then_with(|| a.3.cmp(&b.3))
                });
            }
        }

        stream.push_str("BT ");
        stream.push_str(&format!("/F{font_idx} {:.2} Tf ", spec.size));
        stream.push_str(&format!("{r:.4} {g_col:.4} {b:.4} rg "));
        if faux_bold {
            let sw = (spec.size * 0.026).max(0.2);
            stream.push_str(&format!("2 Tr {sw:.3} w {r:.4} {g_col:.4} {b:.4} RG "));
        }
        let (gx0, gy0, _, _) = cluster_glyphs[0];
        stream.push_str(&format!("1 0 {slant} 1 {gx0:.2} {gy0:.2} Tm "));
        if wrap_cluster_actual {
            let hex = encode_utf16be_hex_with_bom(group.text);
            stream.push_str(&format!("/Span << /ActualText <{hex}> >> BDC "));
        }

        for (local_idx, (gx, gy, gid, x_adv)) in cluster_glyphs.into_iter().enumerate() {
            let raw_u = glyph_texts.get(local_idx).copied().unwrap_or("");
            let (cid, _) = font.emit_shaped_glyph(gid, raw_u, x_adv <= 0)?;
            if local_idx > 0 {
                stream.push_str(&format!("1 0 {slant} 1 {gx:.2} {gy:.2} Tm "));
            }
            stream.push_str(&format!("<{cid:04X}> Tj "));
        }

        if wrap_cluster_actual {
            stream.push_str("EMC ");
        }
        if faux_bold {
            stream.push_str("0 Tr ");
        }
        stream.push_str("ET\n");
    }

    flush_simple(stream, &mut simple_batch, simple_batch_x);
    Ok(cursor_x - start_x)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::text::system_fontdb;

    #[test]
    fn readonly_measurement_does_not_mutate_cid_table_or_mark_font_used() {
        let db = system_fontdb();
        let Some(mut fonts) = FontRegistry::new_borrowed(&db) else {
            return;
        };
        let spec = FontSpec {
            size: 10.5,
            bold: false,
            italic: false,
            mono: false,
            serif: false,
        };
        let w = measure_text_width(&mut fonts, "A·B∙C 123 👨‍👩‍👧‍👦 👍🏽 🇨🇳 1️⃣", spec);
        assert!(w > 40.0);
        assert!(
            fonts
                .fonts
                .iter()
                .all(|f| !f.is_used() && f.cids.len() == 1),
            "measurement must never allocate CIDs or mark fonts used"
        );
    }

    #[test]
    fn measured_width_matches_emitted_advance_across_scripts_and_emoji() {
        let db = system_fontdb();
        let Some(mut fonts) = FontRegistry::new_borrowed(&db) else {
            return;
        };
        let spec = FontSpec {
            size: 9.5,
            bold: false,
            italic: false,
            mono: false,
            serif: false,
        };
        for sample in [
            "Hello World",
            "中文排版测试",
            "A\u{FEFF}B\u{200B}C",
            "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}\u{1F44D}\u{1F3FD}\u{1F1E8}\u{1F1F3}1\u{FE0F}\u{20E3}",
            "العربية 123 (ABC)",
            "किताब ภาษาไทย",
        ] {
            let measured = measure_text_width(&mut fonts, sample, spec);
            let mut stream = String::new();
            let mut page_fonts = Vec::new();
            let emitted = emit_text_run(
                &mut stream,
                &mut fonts,
                &mut page_fonts,
                sample,
                0.0,
                100.0,
                spec,
                [0, 0, 0],
            )
            .expect("emit");
            assert!(
                (measured - emitted).abs() < 0.01,
                "measurement ({measured:.3}) diverged from emitted advance ({emitted:.3}) for {sample:?}"
            );
        }
    }
}
