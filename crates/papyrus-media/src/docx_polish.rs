// Copyright (c) 2026 LeuJasYoh and Papyrus contributors
// SPDX-License-Identifier: MIT

//! Minimal, zero-unsafe pure-Rust OOXML post-processor for Pandoc-generated `.docx` files.
//!
//! Operates directly on the temporary `.docx` archive before atomic publication:
//! - Adds `<w:cantSplit/>` to every table row (`<w:tr>`) so Word never splits a single
//!   row mid-sentence across a page break.
//! - Adds subtle Papyrus grid borders (`#D0D7DE`) and comfortable cell padding to tables
//!   lacking explicit `<w:tblBorders>`, making both Markdown tables and merged HTML tables
//!   crisp and legible in Microsoft Word.
//! - Ensures `word/styles.xml` sets an explicit CJK East Asian font (`Microsoft YaHei`)
//!   on default run properties for balanced Chinese/Latin typography.
//!
//! Non-ZIP inputs (such as fake-pandoc unit test stubs) are ignored cleanly as no-ops.

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;

const LFH_SIG: u32 = 0x0403_4b50;
const CDH_SIG: u32 = 0x0201_4b50;
const EOCD_SIG: u32 = 0x0605_4b50;

const METHOD_STORE: u16 = 0;
const METHOD_DEFLATE: u16 = 8;

struct ZipEntry {
    name: Vec<u8>,
    method: u16,
    flags: u16,
    mod_time: u16,
    mod_date: u16,
    crc32: u32,
    comp_size: u32,
    uncomp_size: u32,
    ext_attrs: u32,
    data: Vec<u8>,
}

/// Metadata for one row inside a tagged Word display equation block.
#[derive(Clone, Debug)]
pub(crate) struct DocxEquationRowMeta {
    pub(crate) has_lhs: bool,
    pub(crate) has_rhs: bool,
    pub(crate) tag: Option<String>,
    pub(crate) est_lhs_dxa: f32,
    pub(crate) est_rhs_dxa: f32,
}

/// Sentinel-delimited Word display equation block whose Pandoc-generated native OMML
/// `<m:oMathPara>` elements are assembled into a borderless fixed-layout equation table
/// carrying flush-right equation numbers (e.g. `(1)`, `(2)`, `(3)`).
#[derive(Clone, Debug)]
pub(crate) struct DocxEquationBlock {
    pub(crate) start_marker: String,
    pub(crate) end_marker: String,
    pub(crate) is_aligned: bool,
    pub(crate) rows: Vec<DocxEquationRowMeta>,
}

/// Polish a Pandoc-generated `.docx` file in place. If the file is not a valid ZIP
/// archive (e.g. a synthetic stub in tests), returns `Ok(())` without modifying it.
pub(crate) fn polish_docx_in_place(path: &Path, equations: &[DocxEquationBlock]) -> io::Result<()> {
    let raw = fs::read(path)?;
    if raw.len() < 22 || !raw.starts_with(b"PK\x03\x04") {
        return Ok(());
    }
    let Some(mut entries) = parse_zip(&raw) else {
        return Ok(());
    };

    let mut changed = false;
    for entry in &mut entries {
        if entry.name == b"word/document.xml" {
            if let Some(xml) = decompress_entry(entry) {
                let polished = polish_document_xml(&xml, equations);
                if polished != xml {
                    recompress_entry(entry, polished.as_bytes())?;
                    changed = true;
                }
            }
        } else if entry.name == b"word/styles.xml"
            && let Some(xml) = decompress_entry(entry)
        {
            let polished = polish_styles_xml(&xml);
            if polished != xml {
                recompress_entry(entry, polished.as_bytes())?;
                changed = true;
            }
        }
    }

    if !changed {
        return Ok(());
    }

    let rebuilt = write_zip(&entries);
    fs::write(path, rebuilt)
}

const PAPYRUS_TBL_BORDERS: &str = concat!(
    "<w:tblBorders>",
    "<w:top w:val=\"single\" w:sz=\"6\" w:space=\"0\" w:color=\"9AA5B4\"/>",
    "<w:bottom w:val=\"single\" w:sz=\"6\" w:space=\"0\" w:color=\"9AA5B4\"/>",
    "<w:left w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"D4DAE1\"/>",
    "<w:right w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"D4DAE1\"/>",
    "<w:insideH w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"D4DAE1\"/>",
    "<w:insideV w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"D4DAE1\"/>",
    "</w:tblBorders>",
);

const PAPYRUS_TBL_CELL_MAR: &str = concat!(
    "<w:tblCellMar>",
    "<w:top w:w=\"75\" w:type=\"dxa\"/>",
    "<w:left w:w=\"90\" w:type=\"dxa\"/>",
    "<w:bottom w:w=\"75\" w:type=\"dxa\"/>",
    "<w:right w:w=\"90\" w:type=\"dxa\"/>",
    "</w:tblCellMar>",
);

const PAPYRUS_EQ_TBL_CAPTION: &str = "<w:tblCaption w:val=\"papyrus-equation\"/>";

/// Standard A4/Letter writing width inside 1-inch Word margins (6.25 in = 9000 twips).
const DEFAULT_WORD_TEXT_WIDTH_DXA: f32 = 9000.0;
/// Horizontal padding inside each table cell (left + right = 180 dxa) plus safety slack.
const WORD_CELL_PAD_X_DXA: f32 = 205.0;
const WORD_HEADER_SHD: &str = "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"F3F5F8\"/>";
const WORD_CELL_VALIGN: &str = "<w:vAlign w:val=\"center\"/>";
const WORD_CELL_P_SPACING: &str =
    "<w:spacing w:before=\"0\" w:after=\"0\" w:line=\"264\" w:lineRule=\"auto\"/>";

/// Patch `word/document.xml` to optimize table column widths from cell content,
/// enforce `<w:cantSplit/>` on every row, add crisp subtle borders, header shading,
/// vertical centering, clean cell spacing, and borderless numbered OMML equation tables.
fn polish_document_xml(xml: &str, equations: &[DocxEquationBlock]) -> String {
    let text_width_dxa = detect_page_text_width_dxa(xml).unwrap_or(DEFAULT_WORD_TEXT_WIDTH_DXA);
    let mut out = String::with_capacity(xml.len() + 2048);
    let mut rest = xml;
    while let Some(pos) = rest.find("<w:tbl>") {
        let Some(end_rel) = find_matching_tbl_end(&rest[pos..]) else {
            break;
        };
        out.push_str(&rest[..pos]);
        let table_xml = &rest[pos..pos + end_rel];
        if table_xml.contains(PAPYRUS_EQ_TBL_CAPTION) {
            out.push_str(table_xml);
        } else {
            out.push_str(&polish_single_table(table_xml, text_width_dxa));
        }
        rest = &rest[pos + end_rel..];
    }
    out.push_str(rest);
    replace_equation_blocks(&out, equations, text_width_dxa)
}

/// Detect usable writing width in twips (`pgSz/@w - pgMar/@left - pgMar/@right`) when present.
fn detect_page_text_width_dxa(xml: &str) -> Option<f32> {
    let pg_sz = xml.find("<w:pgSz ")?;
    let pg_sz_end = xml[pg_sz..].find('>')? + pg_sz;
    let w = extract_xml_u32(&xml[pg_sz..=pg_sz_end], "w:w")? as f32;
    let pg_mar = xml.find("<w:pgMar ")?;
    let pg_mar_end = xml[pg_mar..].find('>')? + pg_mar;
    let mar_tag = &xml[pg_mar..=pg_mar_end];
    let left = extract_xml_u32(mar_tag, "w:left").unwrap_or(1440) as f32;
    let right = extract_xml_u32(mar_tag, "w:right").unwrap_or(1440) as f32;
    let usable = w - left - right;
    (4000.0..=16000.0).contains(&usable).then_some(usable)
}

/// Find the byte end of the outermost `<w:tbl>...</w:tbl>` starting at index 0.
fn find_matching_tbl_end(s: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < s.len() {
        if s[i..].starts_with("<w:tbl>") {
            depth += 1;
            i += "<w:tbl>".len();
        } else if s[i..].starts_with("</w:tbl>") {
            depth = depth.saturating_sub(1);
            i += "</w:tbl>".len();
            if depth == 0 {
                return Some(i);
            }
        } else {
            let next_lt = s[i + 1..].find('<').map(|d| i + 1 + d).unwrap_or(s.len());
            i = next_lt;
        }
    }
    None
}

fn polish_single_table(table_xml: &str, text_width_dxa: f32) -> String {
    // Do not attempt nested-table column rewriting; still apply borders/cantSplit safely.
    let has_nested = table_xml["<w:tbl>".len()..].contains("<w:tbl>");
    let cols = count_grid_cols(table_xml);
    let col_widths = if !has_nested && cols >= 2 {
        Some(compute_table_col_widths_dxa(
            table_xml,
            cols,
            text_width_dxa,
        ))
    } else {
        None
    };

    let with_tbl_pr = polish_tbl_pr(table_xml, col_widths.as_deref());
    let with_grid = if let Some(ref widths) = col_widths {
        replace_tbl_grid(&with_tbl_pr, widths)
    } else {
        with_tbl_pr
    };
    polish_table_rows(&with_grid, col_widths.as_deref(), cols)
}

fn count_grid_cols(table_xml: &str) -> usize {
    let Some(start) = table_xml.find("<w:tblGrid>") else {
        return 0;
    };
    let Some(end_rel) = table_xml[start..].find("</w:tblGrid>") else {
        return 0;
    };
    table_xml[start..start + end_rel]
        .matches("<w:gridCol")
        .count()
}

/// Estimate content-aware column widths (in twips / dxa) using the shared
/// `papyrus_typeset::optimize_table_columns` allocator so CJK text, English phrases,
/// parentheticals, and compact label columns receive balanced proportions in Word.
fn compute_table_col_widths_dxa(table_xml: &str, cols: usize, total_dxa: f32) -> Vec<u32> {
    let mut natural = vec![680.0f32; cols];
    let mut minimum = vec![640.0f32; cols];
    let mut weights = vec![1.0f32; cols];

    for tr in iter_top_level_elements(table_xml, "<w:tr", "</w:tr>") {
        let is_header = tr.contains("<w:tblHeader");
        let mut col = 0usize;
        for tc in iter_top_level_elements(tr, "<w:tc", "</w:tc>") {
            let span = extract_grid_span(tc).max(1);
            let span_end = (col + span).min(cols);
            if col >= cols {
                break;
            }
            let text = extract_cell_plain_text(tc);
            let is_verbatim = tc.contains("VerbatimChar");
            // Measure calibrated Word advance width (accounting for ` / ` natural wrap points
            // and `VerbatimChar` Consolas monospace runs).
            let nat = estimate_word_column_natural_dxa(&text, is_header, is_verbatim)
                + WORD_CELL_PAD_X_DXA;
            if span == 1 {
                natural[col] = natural[col].max(nat);
                let min_w = estimate_word_min_width_dxa(&text, is_header, is_verbatim, nat);
                minimum[col] = minimum[col].max(min_w);
                weights[col] += nat;
            } else {
                let cur: f32 = natural[col..span_end].iter().sum();
                if nat > cur {
                    let extra = (nat - cur) / (span_end - col) as f32;
                    for slot in &mut natural[col..span_end] {
                        *slot += extra;
                    }
                }
            }
            col += span;
        }
    }

    let max_min = (total_dxa * 0.36).max(800.0);
    for c in 0..cols {
        minimum[c] = minimum[c].min(natural[c]).min(max_min);
    }

    let alloc = papyrus_typeset::optimize_table_columns(&natural, &minimum, &weights, total_dxa);
    let target = total_dxa.round() as u32;
    let mut widths: Vec<u32> = alloc.iter().map(|&w| (w.round() as u32).max(480)).collect();

    // Transfer spare width above `natural` (or from columns that wrap anyway on `/` or spaces)
    // to columns that are slightly below their natural single-line width.
    let mut surplus: f32 = 0.0;
    for c in 0..cols {
        let cap = (natural[c] * 1.03).ceil();
        if (widths[c] as f32) > cap {
            let take = (widths[c] as f32 - cap).min((widths[c] as f32 - minimum[c]).max(0.0));
            if take > 10.0 {
                widths[c] -= take.round() as u32;
                surplus += take;
            }
        }
    }
    if surplus > 10.0 {
        let mut deficits: Vec<(usize, f32)> = (0..cols)
            .filter_map(|c| {
                let d = natural[c] - widths[c] as f32;
                (d > 10.0).then_some((c, d))
            })
            .collect();
        // Prioritize columns closest to fitting on a single line (smallest deficit first).
        deficits.sort_by(|a, b| a.1.total_cmp(&b.1));
        for (c, d) in deficits {
            let give = d.min(surplus);
            widths[c] += give.round() as u32;
            surplus -= give;
            if surplus < 10.0 {
                break;
            }
        }
    }

    let sum: u32 = widths.iter().sum();
    if let Some(last) = widths.last_mut() {
        if sum < target {
            *last += target - sum;
        } else if sum > target && *last > (sum - target) + 480 {
            *last -= sum - target;
        }
    }
    widths
}

/// Calibrated Microsoft YaHei + Calibri 10.5pt (+ Consolas 11pt for `VerbatimChar`)
/// table advance width in twips (1 pt = 20 dxa).
fn estimate_word_column_natural_dxa(text: &str, bold: bool, verbatim: bool) -> f32 {
    let full = estimate_word_text_width_dxa(text, bold, verbatim);
    // Pure non-CJK slash-separated pairs (e.g. `#FFFFFF / #FAFAFA`) and long mixed cells
    // (> 12 CJK em) containing an explicit ` / ` separator wrap cleanly at ` / ` without
    // hoarding space from neighboring single-line columns.
    let split_slash = text.contains(" / ")
        && (!text.chars().any(papyrus_typeset::is_cjk_wide) || full > 211.0 * 12.0);
    if split_slash {
        let parts: Vec<&str> = text.split(" / ").collect();
        let mut widest = 0.0f32;
        for (idx, part) in parts.iter().enumerate() {
            let trimmed = part.trim();
            let candidate = if idx + 1 < parts.len() {
                format!("{trimmed} /")
            } else {
                trimmed.to_owned()
            };
            widest = widest.max(estimate_word_text_width_dxa(&candidate, bold, verbatim));
        }
        return widest;
    }
    full
}

fn estimate_word_text_width_dxa(text: &str, bold: bool, verbatim: bool) -> f32 {
    let mult = if bold { 1.06 } else { 1.03 };
    let mut best = 0.0f32;
    for line in text.split('\n') {
        let mut w = 0.0f32;
        for ch in line.chars() {
            w += word_char_width_dxa(ch, verbatim);
        }
        best = best.max(w * mult);
    }
    best
}

fn word_char_width_dxa(ch: char, verbatim: bool) -> f32 {
    if papyrus_typeset::is_cjk_wide(ch) {
        211.0
    } else if ch.is_ascii_whitespace() {
        48.0
    } else if verbatim && ch.is_ascii() && ch != '/' {
        121.0
    } else if matches!(
        ch,
        'i' | 'l'
            | 'I'
            | 'j'
            | 't'
            | 'f'
            | 'r'
            | '.'
            | ','
            | ':'
            | ';'
            | '!'
            | '|'
            | '/'
            | '('
            | ')'
            | '['
            | ']'
    ) {
        64.0
    } else if matches!(ch, 'M' | 'W') {
        158.0
    } else if matches!(ch, 'm' | 'w') {
        142.0
    } else if ch.is_ascii_uppercase() {
        122.0
    } else if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
        102.0
    } else {
        100.0
    }
}

fn estimate_word_min_width_dxa(text: &str, is_header: bool, verbatim: bool, natural: f32) -> f32 {
    let mut min_w = 211.0 * 2.2 + WORD_CELL_PAD_X_DXA;
    // Compact labels / names / headers (<= 8.5 CJK em in body, <= 6.0 CJK em in headers)
    // stay single-line so short mixed-script names never orphan a single trailing CJK char.
    let has_slash_sep = text.contains(" / ");
    let compact_cap = if is_header {
        211.0 * 6.0 + WORD_CELL_PAD_X_DXA
    } else {
        211.0 * 8.5 + WORD_CELL_PAD_X_DXA
    };
    if !has_slash_sep && natural <= compact_cap {
        min_w = min_w.max(natural);
    }
    // Keep short indivisible Latin tokens / hex color codes intact on one line.
    for token in text.split(|c: char| c.is_whitespace() || c == '/') {
        let chars = token.chars().count();
        if chars > 0 && chars <= 14 && !token.chars().any(papyrus_typeset::is_cjk_wide) {
            let tw = estimate_word_text_width_dxa(token, is_header, verbatim) + WORD_CELL_PAD_X_DXA;
            min_w = min_w.max(tw);
        }
    }
    min_w
}

fn extract_cell_plain_text(tc_xml: &str) -> String {
    let mut out = String::new();
    let mut first_p = true;
    for p in iter_top_level_elements(tc_xml, "<w:p", "</w:p>") {
        if !first_p {
            out.push('\n');
        }
        first_p = false;
        let mut rest = p;
        while let Some(pos) = rest.find("<w:t") {
            let after = &rest[pos + 4..];
            if !after
                .as_bytes()
                .first()
                .is_some_and(|&b| b == b'>' || b == b' ')
            {
                rest = after;
                continue;
            }
            let Some(gt) = after.find('>') else {
                break;
            };
            let content = &after[gt + 1..];
            let Some(end) = content.find("</w:t>") else {
                break;
            };
            out.push_str(&unescape_xml_basic(&content[..end]));
            rest = &content[end + "</w:t>".len()..];
        }
    }
    out
}

fn unescape_xml_basic(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

fn extract_grid_span(tc_xml: &str) -> usize {
    let Some(pr_start) = tc_xml.find("<w:tcPr>") else {
        return 1;
    };
    let Some(pr_end) = tc_xml[pr_start..].find("</w:tcPr>") else {
        return 1;
    };
    let pr = &tc_xml[pr_start..pr_start + pr_end];
    let Some(gs) = pr.find("<w:gridSpan") else {
        return 1;
    };
    let Some(gt) = pr[gs..].find('>') else {
        return 1;
    };
    extract_xml_u32(&pr[gs..=gs + gt], "w:val").unwrap_or(1) as usize
}

fn extract_xml_u32(tag: &str, attr_name: &str) -> Option<u32> {
    let needle = format!("{attr_name}=\"");
    let pos = tag.find(&needle)?;
    let val_start = pos + needle.len();
    let val_end = tag[val_start..].find('"')? + val_start;
    tag[val_start..val_end].parse().ok()
}

fn iter_top_level_elements<'a>(xml: &'a str, open_prefix: &str, close_tag: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(pos) = rest.find(open_prefix) {
        let after = &rest[pos + open_prefix.len()..];
        let valid_open = after
            .as_bytes()
            .first()
            .is_some_and(|&b| b == b'>' || b == b' ');
        if !valid_open {
            rest = after;
            continue;
        }
        let Some(end_rel) = rest[pos..].find(close_tag) else {
            break;
        };
        let end = pos + end_rel + close_tag.len();
        out.push(&rest[pos..end]);
        rest = &rest[end..];
    }
    out
}

fn polish_tbl_pr(table_xml: &str, col_widths: Option<&[u32]>) -> String {
    let Some(pos) = table_xml.find("<w:tblPr>") else {
        return table_xml.to_owned();
    };
    let content_start = pos + "<w:tblPr>".len();
    let Some(close_rel) = table_xml[content_start..].find("</w:tblPr>") else {
        return table_xml.to_owned();
    };
    let inner = &table_xml[content_start..content_start + close_rel];
    let mut patched_inner = inner.to_owned();
    if let Some(widths) = col_widths {
        let total: u32 = widths.iter().sum();
        let new_tbl_w = format!("<w:tblW w:w=\"{total}\" w:type=\"dxa\"/>");
        if let Some(w_pos) = patched_inner.find("<w:tblW")
            && let Some(w_end) = patched_inner[w_pos..].find('>')
        {
            patched_inner.replace_range(w_pos..=w_pos + w_end, &new_tbl_w);
        } else {
            patched_inner.insert_str(0, &new_tbl_w);
        }
    }
    if !patched_inner.contains("<w:tblBorders") {
        patched_inner.push_str(PAPYRUS_TBL_BORDERS);
    }
    if !patched_inner.contains("<w:tblCellMar") {
        patched_inner.push_str(PAPYRUS_TBL_CELL_MAR);
    }

    let mut out = String::with_capacity(table_xml.len() + 512);
    out.push_str(&table_xml[..content_start]);
    out.push_str(&patched_inner);
    out.push_str(&table_xml[content_start + close_rel..]);
    out
}

fn replace_tbl_grid(table_xml: &str, widths: &[u32]) -> String {
    let Some(start) = table_xml.find("<w:tblGrid>") else {
        return table_xml.to_owned();
    };
    let Some(end_rel) = table_xml[start..].find("</w:tblGrid>") else {
        return table_xml.to_owned();
    };
    let end = start + end_rel + "</w:tblGrid>".len();
    let mut grid = String::from("<w:tblGrid>");
    for &w in widths {
        grid.push_str(&format!("<w:gridCol w:w=\"{w}\"/>"));
    }
    grid.push_str("</w:tblGrid>");

    let mut out = String::with_capacity(table_xml.len() + 64);
    out.push_str(&table_xml[..start]);
    out.push_str(&grid);
    out.push_str(&table_xml[end..]);
    out
}

fn polish_table_rows(table_xml: &str, col_widths: Option<&[u32]>, cols: usize) -> String {
    let raw_rows = iter_top_level_elements(table_xml, "<w:tr", "</w:tr>");
    let row_count = raw_rows.len();
    // Detect if the final row is a full-width summary/footer note (single cell spanning all cols)
    // so we keep the penultimate data row attached to it via `<w:keepNext/>`.
    let last_is_full_span_footer = raw_rows.last().is_some_and(|tr| {
        let cells = iter_top_level_elements(tr, "<w:tc", "</w:tc>");
        cols >= 2 && cells.len() == 1 && extract_grid_span(cells[0]) >= cols
    });
    let small_table = row_count <= 7;

    let mut out = String::with_capacity(table_xml.len() + 1024);
    let mut rest = table_xml;
    let mut row_idx = 0usize;
    while let Some(pos) = rest.find("<w:tr") {
        let after = &rest[pos + 5..];
        let is_tr = after
            .as_bytes()
            .first()
            .is_some_and(|&b| b == b'>' || b == b' ');
        if !is_tr {
            out.push_str(&rest[..pos + 5]);
            rest = after;
            continue;
        }
        let Some(end_rel) = rest[pos..].find("</w:tr>") else {
            break;
        };
        let end = pos + end_rel + "</w:tr>".len();
        out.push_str(&rest[..pos]);
        let tr = &rest[pos..end];
        let is_header = tr.contains("<w:tblHeader");
        // Keep header rows with body, keep small tables together, and keep the last data row
        // attached to a trailing full-width footer row.
        let keep_with_next = row_idx + 1 < row_count
            && (is_header || small_table || (last_is_full_span_footer && row_idx + 2 == row_count));
        out.push_str(&polish_single_row(
            tr,
            col_widths,
            is_header,
            keep_with_next,
        ));
        rest = &rest[end..];
        row_idx += 1;
    }
    out.push_str(rest);
    out
}

fn polish_single_row(
    tr_xml: &str,
    col_widths: Option<&[u32]>,
    is_header: bool,
    keep_with_next: bool,
) -> String {
    let Some(open_end) = tr_xml.find('>').map(|i| i + 1) else {
        return tr_xml.to_owned();
    };
    let mut out = String::with_capacity(tr_xml.len() + 256);
    out.push_str(&tr_xml[..open_end]);
    let mut rest = &tr_xml[open_end..];
    if let Some(after_trpr) = rest.strip_prefix("<w:trPr>")
        && let Some(close_trpr) = after_trpr.find("</w:trPr>")
    {
        let inner = &after_trpr[..close_trpr];
        out.push_str("<w:trPr>");
        if !inner.contains("<w:cantSplit") {
            out.push_str("<w:cantSplit/>");
        }
        out.push_str(inner);
        out.push_str("</w:trPr>");
        rest = &after_trpr[close_trpr + "</w:trPr>".len()..];
    } else {
        out.push_str("<w:trPr><w:cantSplit/></w:trPr>");
    }

    let mut col = 0usize;
    while let Some(pos) = rest.find("<w:tc") {
        let after = &rest[pos + 5..];
        let is_tc = after
            .as_bytes()
            .first()
            .is_some_and(|&b| b == b'>' || b == b' ');
        if !is_tc {
            out.push_str(&rest[..pos + 5]);
            rest = after;
            continue;
        }
        let Some(end_rel) = rest[pos..].find("</w:tc>") else {
            break;
        };
        let end = pos + end_rel + "</w:tc>".len();
        out.push_str(&rest[..pos]);
        let tc = &rest[pos..end];
        let span = extract_grid_span(tc).max(1);
        let span_w = col_widths.map(|ws| {
            let end_col = (col + span).min(ws.len());
            ws.get(col..end_col)
                .map(|s| s.iter().sum::<u32>())
                .unwrap_or(0)
        });
        out.push_str(&polish_single_cell(tc, span_w, is_header, keep_with_next));
        col += span;
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

fn polish_single_cell(
    tc_xml: &str,
    span_w: Option<u32>,
    is_header: bool,
    keep_with_next: bool,
) -> String {
    let Some(open_end) = tc_xml.find('>').map(|i| i + 1) else {
        return tc_xml.to_owned();
    };
    let mut out = String::with_capacity(tc_xml.len() + 128);
    out.push_str(&tc_xml[..open_end]);
    let mut rest = &tc_xml[open_end..];

    let (existing_inner, body_after_pr) = if let Some(after_pr) = rest.strip_prefix("<w:tcPr>")
        && let Some(close_pr) = after_pr.find("</w:tcPr>")
    {
        (
            &after_pr[..close_pr],
            &after_pr[close_pr + "</w:tcPr>".len()..],
        )
    } else if let Some(after_sc) = rest
        .strip_prefix("<w:tcPr/>")
        .or_else(|| rest.strip_prefix("<w:tcPr />"))
    {
        ("", after_sc)
    } else {
        ("", rest)
    };
    rest = body_after_pr;

    // Emit `<w:tcPr>` in valid OOXML child element order:
    // `tcW` -> existing (`gridSpan`, `vMerge`, ...) -> `shd` -> `vAlign`.
    let mut pr = String::from("<w:tcPr>");
    let cleaned_inner = if let Some(w) = span_w.filter(|&v| v > 0) {
        pr.push_str(&format!("<w:tcW w:w=\"{w}\" w:type=\"dxa\"/>"));
        strip_self_closing_element(existing_inner, "<w:tcW")
    } else {
        existing_inner.to_owned()
    };
    let cleaned_inner = strip_self_closing_element(&cleaned_inner, "<w:vAlign");
    pr.push_str(&cleaned_inner);
    if is_header && !cleaned_inner.contains("<w:shd") {
        pr.push_str(WORD_HEADER_SHD);
    }
    pr.push_str(WORD_CELL_VALIGN);
    pr.push_str("</w:tcPr>");
    out.push_str(&pr);
    out.push_str(&polish_cell_paragraphs(rest, keep_with_next));
    out
}

fn strip_self_closing_element(xml: &str, open_prefix: &str) -> String {
    let mut out = xml.to_owned();
    while let Some(pos) = out.find(open_prefix) {
        let Some(end_rel) = out[pos..].find('>') else {
            break;
        };
        out.replace_range(pos..=pos + end_rel, "");
    }
    out
}

fn polish_cell_paragraphs(body_xml: &str, keep_with_next: bool) -> String {
    let mut out = String::with_capacity(body_xml.len() + 128);
    let mut rest = body_xml;
    while let Some(pos) = rest.find("<w:p") {
        let after = &rest[pos + 4..];
        let is_p = after
            .as_bytes()
            .first()
            .is_some_and(|&b| b == b'>' || b == b' ');
        if !is_p {
            out.push_str(&rest[..pos + 4]);
            rest = after;
            continue;
        }
        let Some(open_end_rel) = after.find('>') else {
            break;
        };
        let open_end = pos + 4 + open_end_rel + 1;
        out.push_str(&rest[..open_end]);
        let tail = &rest[open_end..];
        if let Some(after_ppr) = tail.strip_prefix("<w:pPr>")
            && let Some(close_ppr) = after_ppr.find("</w:pPr>")
        {
            let inner = &after_ppr[..close_ppr];
            // OOXML `CT_PPr` requires `<w:pStyle>` before `<w:keepNext>` / `<w:spacing>`.
            let (pstyle_part, rest_inner) = if inner.starts_with("<w:pStyle")
                && let Some(end_gt) = inner.find('>')
            {
                (&inner[..=end_gt], &inner[end_gt + 1..])
            } else {
                ("", inner)
            };
            out.push_str("<w:pPr>");
            out.push_str(pstyle_part);
            if keep_with_next && !inner.contains("<w:keepNext") {
                out.push_str("<w:keepNext/>");
            }
            if !inner.contains("<w:spacing") {
                out.push_str(WORD_CELL_P_SPACING);
            }
            out.push_str(rest_inner);
            out.push_str("</w:pPr>");
            rest = &after_ppr[close_ppr + "</w:pPr>".len()..];
            continue;
        }
        out.push_str("<w:pPr>");
        if keep_with_next {
            out.push_str("<w:keepNext/>");
        }
        out.push_str(WORD_CELL_P_SPACING);
        out.push_str("</w:pPr>");
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// Ensure `word/styles.xml` includes crisp CJK East Asian font (`Microsoft YaHei`)
/// in `<w:docDefaults>` so Chinese text never falls back to mismatched legacy fonts.
fn polish_styles_xml(xml: &str) -> String {
    let Some(defaults_pos) = xml.find("<w:rPrDefault>") else {
        return xml.to_owned();
    };
    let Some(end_rel) = xml[defaults_pos..].find("</w:rPrDefault>") else {
        return xml.to_owned();
    };
    let block = &xml[defaults_pos..defaults_pos + end_rel];
    let Some(rfonts_rel) = block.find("<w:rFonts ") else {
        return xml.to_owned();
    };
    let rfonts_start = defaults_pos + rfonts_rel;
    let Some(rfonts_end_rel) = xml[rfonts_start..defaults_pos + end_rel].find('>') else {
        return xml.to_owned();
    };
    let rfonts_end = rfonts_start + rfonts_end_rel + 1;
    let tag = &xml[rfonts_start..rfonts_end];
    if tag.contains("w:eastAsia=") {
        return xml.to_owned();
    }
    // Remove `w:eastAsiaTheme="..."` if present so Word honours the explicit `w:eastAsia` font.
    let cleaned = strip_xml_attr(tag, "w:eastAsiaTheme");
    let insert_at = "<w:rFonts ".len();
    let mut patched = String::with_capacity(cleaned.len() + 32);
    patched.push_str(&cleaned[..insert_at]);
    patched.push_str("w:eastAsia=\"Microsoft YaHei\" ");
    patched.push_str(&cleaned[insert_at..]);

    let mut out = String::with_capacity(xml.len() + 64);
    out.push_str(&xml[..rfonts_start]);
    out.push_str(&patched);
    out.push_str(&xml[rfonts_end..]);
    ensure_table_style_font_size(&out)
}

/// Set `Table` style run font size to 10.5pt (`w:sz="21"`, standard Chinese 五号 table type)
/// inside `word/styles.xml` when not already specified, keeping body text at 12pt.
fn ensure_table_style_font_size(xml: &str) -> String {
    let Some(pos) = xml.find("w:styleId=\"Table\"") else {
        return xml.to_owned();
    };
    let Some(end_rel) = xml[pos..].find("</w:style>") else {
        return xml.to_owned();
    };
    let style_block = &xml[pos..pos + end_rel];
    if style_block.contains("<w:sz ") {
        return xml.to_owned();
    }
    // OOXML `CT_Style` requires `<w:rPr>` before `<w:tblPr>` and `<w:tblStylePr>`.
    let rel_insert = style_block
        .find("<w:tblPr")
        .or_else(|| style_block.find("<w:tblStylePr"))
        .unwrap_or(end_rel);
    let insert_at = pos + rel_insert;
    let mut out = String::with_capacity(xml.len() + 64);
    out.push_str(&xml[..insert_at]);
    out.push_str("<w:rPr><w:sz w:val=\"21\"/><w:szCs w:val=\"21\"/></w:rPr>");
    out.push_str(&xml[insert_at..]);
    out
}

// ---------------------------------------------------------------------------
// Borderless Fixed-Layout Numbered OMML Equation Tables
// ---------------------------------------------------------------------------

fn replace_equation_blocks(
    xml: &str,
    equations: &[DocxEquationBlock],
    text_width_dxa: f32,
) -> String {
    if equations.is_empty() {
        return xml.to_owned();
    }
    let mut cur = xml.to_owned();
    for eq in equations {
        let Some((start_p_begin, start_p_end)) = find_paragraph_containing(&cur, &eq.start_marker)
        else {
            continue;
        };
        let Some((end_p_begin_rel, end_p_end_rel)) =
            find_paragraph_containing(&cur[start_p_end..], &eq.end_marker)
        else {
            continue;
        };
        let end_p_begin = start_p_end + end_p_begin_rel;
        let end_p_end = start_p_end + end_p_end_rel;
        let inner = &cur[start_p_end..end_p_begin];
        let omaths = extract_omath_paras(inner);
        let expected_slots: usize = eq
            .rows
            .iter()
            .map(|r| usize::from(r.has_lhs) + usize::from(r.has_rhs))
            .sum();
        if omaths.len() != expected_slots || omaths.is_empty() {
            continue;
        }
        let table = build_equation_table(eq, &omaths, text_width_dxa);
        cur.replace_range(start_p_begin..end_p_end, &table);
    }
    cur
}

fn find_paragraph_containing(xml: &str, needle: &str) -> Option<(usize, usize)> {
    let hit = xml.find(needle)?;
    // Walk backwards to locate the enclosing `<w:p>` or `<w:p ...>`, skipping `<w:pPr>` / `<w:pStyle>`.
    let mut search_end = hit;
    let p_start = loop {
        let pos = xml[..search_end].rfind("<w:p")?;
        if matches!(xml.as_bytes().get(pos + 4), Some(b'>' | b' ')) {
            break pos;
        }
        search_end = pos;
    };
    let end_rel = xml[hit..].find("</w:p>")?;
    Some((p_start, hit + end_rel + "</w:p>".len()))
}

fn extract_omath_paras(xml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(pos) = rest.find("<m:oMathPara") {
        let Some(end_rel) = rest[pos..].find("</m:oMathPara>") else {
            break;
        };
        let end = pos + end_rel + "</m:oMathPara>".len();
        out.push(rest[pos..end].to_owned());
        rest = &rest[end..];
    }
    out
}

fn with_omath_jc(omath_para: &str, jc: &str) -> String {
    let jc_xml = format!("<m:oMathParaPr><m:jc m:val=\"{jc}\"/></m:oMathParaPr>");
    if let Some(pr_start) = omath_para.find("<m:oMathParaPr>")
        && let Some(pr_end_rel) = omath_para[pr_start..].find("</m:oMathParaPr>")
    {
        let mut out = String::with_capacity(omath_para.len() + 32);
        out.push_str(&omath_para[..pr_start]);
        out.push_str(&jc_xml);
        out.push_str(&omath_para[pr_start + pr_end_rel + "</m:oMathParaPr>".len()..]);
        return out;
    }
    if let Some(open_end) = omath_para.find('>') {
        let mut out = String::with_capacity(omath_para.len() + jc_xml.len());
        out.push_str(&omath_para[..=open_end]);
        out.push_str(&jc_xml);
        out.push_str(&omath_para[open_end + 1..]);
        return out;
    }
    omath_para.to_owned()
}

fn escape_xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

fn build_equation_table(eq: &DocxEquationBlock, omaths: &[String], text_width_dxa: f32) -> String {
    let total = text_width_dxa.round().max(4000.0) as u32;
    let max_tag_w = eq
        .rows
        .iter()
        .filter_map(|r| r.tag.as_deref())
        .map(|t| estimate_word_text_width_dxa(t, false, false))
        .fold(0.0f32, f32::max);
    let w_tag = ((max_tag_w + 180.0).max(900.0).min(text_width_dxa * 0.22)).round() as u32;

    let (w0, w1, w2) = if eq.is_aligned {
        let usable = total.saturating_sub(w_tag);
        let max_lhs = eq.rows.iter().map(|r| r.est_lhs_dxa).fold(0.0f32, f32::max);
        let max_rhs = eq.rows.iter().map(|r| r.est_rhs_dxa).fold(0.0f32, f32::max);
        let total_est = max_lhs + max_rhs;
        let ideal_lhs = ((text_width_dxa - total_est) * 0.5).max(120.0) + max_lhs;
        let min_lhs = (max_lhs + 180.0).min(usable as f32 * 0.48);
        let max_allowed_lhs = (usable as f32 - max_rhs.min(usable as f32 * 0.58))
            .max(min_lhs)
            .min(usable as f32 * 0.65);
        let w_lhs = ideal_lhs.clamp(min_lhs, max_allowed_lhs).round() as u32;
        let w_rhs = usable.saturating_sub(w_lhs);
        (w_lhs, w_rhs, w_tag)
    } else {
        let w_side = w_tag;
        let w_mid = total.saturating_sub(w_side * 2);
        (w_side, w_mid, w_side)
    };

    let mut out = String::with_capacity(2048);
    out.push_str("<w:tbl><w:tblPr>");
    out.push_str("<w:tblStyle w:val=\"TableNormal\"/>");
    out.push_str(&format!("<w:tblW w:w=\"{total}\" w:type=\"dxa\"/>"));
    out.push_str(concat!(
        "<w:tblBorders>",
        "<w:top w:val=\"nil\"/>",
        "<w:left w:val=\"nil\"/>",
        "<w:bottom w:val=\"nil\"/>",
        "<w:right w:val=\"nil\"/>",
        "<w:insideH w:val=\"nil\"/>",
        "<w:insideV w:val=\"nil\"/>",
        "</w:tblBorders>",
        "<w:tblLayout w:type=\"fixed\"/>",
        "<w:tblCellMar>",
        "<w:top w:w=\"40\" w:type=\"dxa\"/>",
        "<w:left w:w=\"0\" w:type=\"dxa\"/>",
        "<w:bottom w:w=\"40\" w:type=\"dxa\"/>",
        "<w:right w:w=\"0\" w:type=\"dxa\"/>",
        "</w:tblCellMar>",
        "<w:tblLook w:val=\"0000\" w:firstRow=\"0\" w:lastRow=\"0\" w:firstColumn=\"0\" w:lastColumn=\"0\" w:noHBand=\"1\" w:noVBand=\"1\"/>",
    ));
    out.push_str(PAPYRUS_EQ_TBL_CAPTION);
    out.push_str("</w:tblPr>");
    out.push_str(&format!(
        "<w:tblGrid><w:gridCol w:w=\"{w0}\"/><w:gridCol w:w=\"{w1}\"/><w:gridCol w:w=\"{w2}\"/></w:tblGrid>"
    ));

    let mut slot = 0usize;
    let row_count = eq.rows.len();
    for (row_idx, row) in eq.rows.iter().enumerate() {
        let keep_next = if row_idx + 1 < row_count {
            "<w:keepNext/>"
        } else {
            ""
        };
        out.push_str("<w:tr><w:trPr><w:cantSplit/></w:trPr>");
        if eq.is_aligned {
            // Col 0: right-aligned LHS with slight right margin (`55 dxa`) matching `\thickmuskip`.
            out.push_str(&format!(
                "<w:tc><w:tcPr><w:tcW w:w=\"{w0}\" w:type=\"dxa\"/>\
                 <w:tcMar><w:right w:w=\"55\" w:type=\"dxa\"/></w:tcMar>\
                 <w:vAlign w:val=\"center\"/></w:tcPr>\
                 <w:p><w:pPr>{keep_next}<w:spacing w:before=\"30\" w:after=\"30\"/><w:jc w:val=\"right\"/></w:pPr>"
            ));
            if row.has_lhs {
                out.push_str(&with_omath_jc(&omaths[slot], "right"));
                slot += 1;
            }
            out.push_str("</w:p></w:tc>");

            // Col 1: left-aligned RHS.
            out.push_str(&format!(
                "<w:tc><w:tcPr><w:tcW w:w=\"{w1}\" w:type=\"dxa\"/>\
                 <w:vAlign w:val=\"center\"/></w:tcPr>\
                 <w:p><w:pPr>{keep_next}<w:spacing w:before=\"30\" w:after=\"30\"/><w:jc w:val=\"left\"/></w:pPr>"
            ));
            if row.has_rhs {
                out.push_str(&with_omath_jc(&omaths[slot], "left"));
                slot += 1;
            }
            out.push_str("</w:p></w:tc>");
        } else {
            // Col 0: empty balancing spacer so Col 1 stays centered on the page.
            out.push_str(&format!(
                "<w:tc><w:tcPr><w:tcW w:w=\"{w0}\" w:type=\"dxa\"/><w:vAlign w:val=\"center\"/></w:tcPr>\
                 <w:p><w:pPr>{keep_next}<w:spacing w:before=\"30\" w:after=\"30\"/></w:pPr></w:p></w:tc>"
            ));
            // Col 1: centered native OMML display equation.
            out.push_str(&format!(
                "<w:tc><w:tcPr><w:tcW w:w=\"{w1}\" w:type=\"dxa\"/><w:vAlign w:val=\"center\"/></w:tcPr>\
                 <w:p><w:pPr>{keep_next}<w:spacing w:before=\"30\" w:after=\"30\"/><w:jc w:val=\"center\"/></w:pPr>"
            ));
            if row.has_rhs {
                out.push_str(&with_omath_jc(&omaths[slot], "center"));
                slot += 1;
            }
            out.push_str("</w:p></w:tc>");
        }

        // Col 2: flush-right equation number `(1)` / `(2)` / `(3)` (or empty on `\notag`).
        out.push_str(&format!(
            "<w:tc><w:tcPr><w:tcW w:w=\"{w2}\" w:type=\"dxa\"/><w:vAlign w:val=\"center\"/></w:tcPr>\
             <w:p><w:pPr>{keep_next}<w:spacing w:before=\"30\" w:after=\"30\"/><w:jc w:val=\"right\"/></w:pPr>"
        ));
        if let Some(tag) = &row.tag {
            out.push_str(&format!("<w:r><w:t>{}</w:t></w:r>", escape_xml_text(tag)));
        }
        out.push_str("</w:p></w:tc></w:tr>");
    }
    out.push_str("</w:tbl>");
    out
}

fn strip_xml_attr(tag: &str, attr_name: &str) -> String {
    let needle = format!("{attr_name}=\"");
    let Some(pos) = tag.find(&needle) else {
        return tag.to_owned();
    };
    let val_start = pos + needle.len();
    let Some(val_end_rel) = tag[val_start..].find('"') else {
        return tag.to_owned();
    };
    let attr_end = val_start + val_end_rel + 1;
    let trim_start = if pos > 0 && tag.as_bytes()[pos - 1] == b' ' {
        pos - 1
    } else {
        pos
    };
    let mut out = String::with_capacity(tag.len());
    out.push_str(&tag[..trim_start]);
    out.push_str(&tag[attr_end..]);
    out
}

// ---------------------------------------------------------------------------
// Minimal bounds-checked ZIP reader / writer (Store + Deflate)
// ---------------------------------------------------------------------------

fn read_u16(b: &[u8], off: usize) -> Option<u16> {
    let s: [u8; 2] = b.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(s))
}

fn read_u32(b: &[u8], off: usize) -> Option<u32> {
    let s: [u8; 4] = b.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(s))
}

fn parse_zip(buf: &[u8]) -> Option<Vec<ZipEntry>> {
    // Locate EOCD scanning backwards within the last 65 KiB + 22 bytes.
    let min_pos = buf.len().saturating_sub(65_557);
    let mut eocd = None;
    let mut pos = buf.len().checked_sub(22)?;
    loop {
        if read_u32(buf, pos) == Some(EOCD_SIG) {
            let comment_len = read_u16(buf, pos + 20)? as usize;
            if pos + 22 + comment_len == buf.len() {
                eocd = Some(pos);
                break;
            }
        }
        if pos == min_pos {
            break;
        }
        pos -= 1;
    }
    let eocd = eocd?;
    let entry_count = read_u16(buf, eocd + 10)? as usize;
    let cd_size = read_u32(buf, eocd + 12)? as usize;
    let cd_offset = read_u32(buf, eocd + 16)? as usize;
    if cd_offset.checked_add(cd_size)? > eocd {
        return None;
    }

    let mut entries = Vec::with_capacity(entry_count);
    let mut cur = cd_offset;
    for _ in 0..entry_count {
        if read_u32(buf, cur)? != CDH_SIG {
            return None;
        }
        let flags = read_u16(buf, cur + 8)?;
        let method = read_u16(buf, cur + 10)?;
        let mod_time = read_u16(buf, cur + 12)?;
        let mod_date = read_u16(buf, cur + 14)?;
        let crc32 = read_u32(buf, cur + 16)?;
        let comp_size = read_u32(buf, cur + 20)?;
        let uncomp_size = read_u32(buf, cur + 24)?;
        let name_len = read_u16(buf, cur + 28)? as usize;
        let extra_len = read_u16(buf, cur + 30)? as usize;
        let comment_len = read_u16(buf, cur + 32)? as usize;
        let ext_attrs = read_u32(buf, cur + 38)?;
        let local_off = read_u32(buf, cur + 42)? as usize;

        let name = buf.get(cur + 46..cur + 46 + name_len)?.to_vec();
        cur = cur.checked_add(46 + name_len + extra_len + comment_len)?;

        // Read compressed payload from Local File Header.
        if read_u32(buf, local_off)? != LFH_SIG {
            return None;
        }
        let lfh_name_len = read_u16(buf, local_off + 26)? as usize;
        let lfh_extra_len = read_u16(buf, local_off + 28)? as usize;
        let data_start = local_off.checked_add(30 + lfh_name_len + lfh_extra_len)?;
        let data_end = data_start.checked_add(comp_size as usize)?;
        let data = buf.get(data_start..data_end)?.to_vec();

        entries.push(ZipEntry {
            name,
            method,
            flags: flags & !0x0008, // clear data-descriptor bit since we write exact header sizes
            mod_time,
            mod_date,
            crc32,
            comp_size,
            uncomp_size,
            ext_attrs,
            data,
        });
    }
    Some(entries)
}

fn decompress_entry(entry: &ZipEntry) -> Option<String> {
    let bytes = match entry.method {
        METHOD_STORE => entry.data.clone(),
        METHOD_DEFLATE => {
            let mut dec = DeflateDecoder::new(entry.data.as_slice());
            let mut out = Vec::with_capacity(entry.uncomp_size as usize);
            dec.read_to_end(&mut out).ok()?;
            out
        }
        _ => return None,
    };
    String::from_utf8(bytes).ok()
}

fn recompress_entry(entry: &mut ZipEntry, plain: &[u8]) -> io::Result<()> {
    let crc = crc32fast::hash(plain);
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
    enc.write_all(plain)?;
    let compressed = enc.finish()?;
    entry.method = METHOD_DEFLATE;
    entry.crc32 = crc;
    entry.comp_size = compressed.len() as u32;
    entry.uncomp_size = plain.len() as u32;
    entry.data = compressed;
    Ok(())
}

fn write_zip(entries: &[ZipEntry]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut offsets = Vec::with_capacity(entries.len());

    for e in entries {
        offsets.push(out.len() as u32);
        out.extend_from_slice(&LFH_SIG.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&e.flags.to_le_bytes());
        out.extend_from_slice(&e.method.to_le_bytes());
        out.extend_from_slice(&e.mod_time.to_le_bytes());
        out.extend_from_slice(&e.mod_date.to_le_bytes());
        out.extend_from_slice(&e.crc32.to_le_bytes());
        out.extend_from_slice(&e.comp_size.to_le_bytes());
        out.extend_from_slice(&e.uncomp_size.to_le_bytes());
        out.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(&e.name);
        out.extend_from_slice(&e.data);
    }

    let cd_start = out.len() as u32;
    for (e, &off) in entries.iter().zip(&offsets) {
        out.extend_from_slice(&CDH_SIG.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version made by
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&e.flags.to_le_bytes());
        out.extend_from_slice(&e.method.to_le_bytes());
        out.extend_from_slice(&e.mod_time.to_le_bytes());
        out.extend_from_slice(&e.mod_date.to_le_bytes());
        out.extend_from_slice(&e.crc32.to_le_bytes());
        out.extend_from_slice(&e.comp_size.to_le_bytes());
        out.extend_from_slice(&e.uncomp_size.to_le_bytes());
        out.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len
        out.extend_from_slice(&0u16.to_le_bytes()); // disk start
        out.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        out.extend_from_slice(&e.ext_attrs.to_le_bytes());
        out.extend_from_slice(&off.to_le_bytes());
        out.extend_from_slice(&e.name);
    }
    let cd_size = out.len() as u32 - cd_start;

    out.extend_from_slice(&EOCD_SIG.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk num
    out.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_start.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injects_cant_split_borders_and_cjk_font_without_duplicating() {
        let doc = concat!(
            "<w:tbl><w:tblPr><w:tblStyle w:val=\"Table\"/><w:tblW w:type=\"pct\" w:w=\"5000\"/></w:tblPr>",
            "<w:tblGrid><w:gridCol w:w=\"1440\"/><w:gridCol w:w=\"1800\"/><w:gridCol w:w=\"1440\"/></w:tblGrid>",
            "<w:tr><w:trPr><w:tblHeader w:val=\"on\"/></w:trPr>",
            "<w:tc><w:p><w:r><w:t>短列</w:t></w:r></w:p></w:tc>",
            "<w:tc><w:p><w:r><w:t>底色</w:t></w:r></w:p></w:tc>",
            "<w:tc><w:p><w:r><w:t>字体气质</w:t></w:r></w:p></w:tc></w:tr>",
            "<w:tr>",
            "<w:tc><w:p><w:r><w:t>甲</w:t></w:r></w:p></w:tc>",
            "<w:tc><w:p><w:r><w:t>#FFFFFF</w:t></w:r></w:p></w:tc>",
            "<w:tc><w:p><w:r><w:t>现代无衬线（Segoe UI）</w:t></w:r></w:p></w:tc></w:tr>",
            "</w:tbl>",
        );
        let out = polish_document_xml(doc, &[]);
        assert_eq!(out.matches("<w:cantSplit/>").count(), 2);
        assert_eq!(out.matches("<w:tblBorders>").count(), 1);
        assert_eq!(out.matches("<w:tblCellMar>").count(), 1);
        assert_eq!(out.matches("<w:vAlign w:val=\"center\"/>").count(), 6);
        assert_eq!(out.matches("w:fill=\"F3F5F8\"").count(), 3);
        assert_eq!(out.matches("w:after=\"0\"").count(), 6);
        // Column 3 (longest content) must be wider than compact column 2 (`#FFFFFF`).
        let cols: Vec<u32> = out
            .split("<w:gridCol w:w=\"")
            .skip(1)
            .map(|s| s.split('"').next().unwrap().parse::<u32>().unwrap())
            .collect();
        assert_eq!(cols.len(), 3);
        assert!(
            cols[2] > cols[1] && cols[2] >= 2800,
            "content-heavy column 3 should receive generous width: {cols:?}"
        );
        // Idempotent on second pass.
        assert_eq!(polish_document_xml(&out, &[]), out);

        // Self-closing `<w:tcPr />` must never duplicate `<w:tcPr>`, and `<w:pStyle>` stays first.
        let sc_doc = concat!(
            "<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w=\"4500\"/><w:gridCol w:w=\"4500\"/></w:tblGrid>",
            "<w:tr><w:tc><w:tcPr /><w:p><w:pPr><w:pStyle w:val=\"Compact\"/></w:pPr><w:r><w:t>A</w:t></w:r></w:p></w:tc>",
            "<w:tc><w:tcPr/><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc></w:tr></w:tbl>",
        );
        let sc_out = polish_document_xml(sc_doc, &[]);
        assert!(!sc_out.contains("<w:tcPr />") && !sc_out.contains("<w:tcPr/>"));
        assert!(sc_out.contains("<w:pPr><w:pStyle w:val=\"Compact\"/>"));

        let styles = concat!(
            "<w:docDefaults><w:rPrDefault><w:rPr>",
            "<w:rFonts w:asciiTheme=\"minorHAnsi\" w:eastAsiaTheme=\"minorEastAsia\" w:hAnsiTheme=\"minorHAnsi\" />",
            "<w:lang w:val=\"en-US\" w:eastAsia=\"zh-CN\" />",
            "</w:rPr></w:rPrDefault></w:docDefaults>",
            "<w:style w:type=\"table\" w:styleId=\"Table\"><w:tblPr/></w:style>",
        );
        let out_styles = polish_styles_xml(styles);
        assert!(out_styles.contains("<w:rFonts w:eastAsia=\"Microsoft YaHei\""));
        assert!(!out_styles.contains("w:eastAsiaTheme="));
        assert!(out_styles.contains("<w:lang w:val=\"en-US\" w:eastAsia=\"zh-CN\" />"));
        assert!(
            out_styles.find("<w:sz w:val=\"21\"/>").unwrap()
                < out_styles.find("<w:tblPr/>").unwrap(),
            "CT_Style requires <w:rPr> before <w:tblPr>"
        );
        assert_eq!(polish_styles_xml(&out_styles), out_styles);
    }

    #[test]
    fn equation_blocks_preserve_native_omml_and_right_aligned_tags() {
        let doc = concat!(
            "<w:body>",
            "<w:p><w:r><w:t>PAPYRUSEQBLOCK0START</w:t></w:r></w:p>",
            "<w:p><m:oMathPara><m:oMath><m:r><m:t>E=mc^2</m:t></m:r></m:oMath></m:oMathPara></w:p>",
            "<w:p><w:r><w:t>PAPYRUSEQBLOCK0END</w:t></w:r></w:p>",
            "<w:p><w:r><w:t>PAPYRUSEQBLOCK1START</w:t></w:r></w:p>",
            "<w:p><m:oMathPara><m:oMath><m:r><m:t>f(x)</m:t></m:r></m:oMath></m:oMathPara></w:p>",
            "<w:p><m:oMathPara><m:oMath><m:r><m:t>=x^2</m:t></m:r></m:oMath></m:oMathPara></w:p>",
            "<w:p><m:oMathPara><m:oMath><m:r><m:t>=g(x)</m:t></m:r></m:oMath></m:oMathPara></w:p>",
            "<w:p><w:r><w:t>PAPYRUSEQBLOCK1END</w:t></w:r></w:p>",
            "</w:body>",
        );
        let eqs = vec![
            DocxEquationBlock {
                start_marker: "PAPYRUSEQBLOCK0START".to_owned(),
                end_marker: "PAPYRUSEQBLOCK0END".to_owned(),
                is_aligned: false,
                rows: vec![DocxEquationRowMeta {
                    has_lhs: false,
                    has_rhs: true,
                    tag: Some("(1)".to_owned()),
                    est_lhs_dxa: 0.0,
                    est_rhs_dxa: 1800.0,
                }],
            },
            DocxEquationBlock {
                start_marker: "PAPYRUSEQBLOCK1START".to_owned(),
                end_marker: "PAPYRUSEQBLOCK1END".to_owned(),
                is_aligned: true,
                rows: vec![
                    DocxEquationRowMeta {
                        has_lhs: true,
                        has_rhs: true,
                        tag: Some("(2)".to_owned()),
                        est_lhs_dxa: 600.0,
                        est_rhs_dxa: 1200.0,
                    },
                    DocxEquationRowMeta {
                        has_lhs: false,
                        has_rhs: true,
                        tag: None,
                        est_lhs_dxa: 0.0,
                        est_rhs_dxa: 1200.0,
                    },
                ],
            },
        ];
        let out = polish_document_xml(doc, &eqs);
        assert!(!out.contains("PAPYRUSEQBLOCK0START"));
        assert!(!out.contains("PAPYRUSEQBLOCK1END"));
        assert_eq!(out.matches("<m:oMath>").count(), 4);
        assert!(out.contains("<w:t>(1)</w:t>"));
        assert!(out.contains("<w:t>(2)</w:t>"));
        assert!(out.contains(PAPYRUS_EQ_TBL_CAPTION));
        // Second pass must leave equation tables untouched (no borders injected).
        let pass2 = polish_document_xml(&out, &[]);
        assert_eq!(pass2, out);
        assert!(!pass2.contains("w:color=\"9AA5B4\""));
    }

    #[test]
    fn calibrated_table_columns_prevent_cjk_orphan_and_mixed_paren_split() {
        let doc = concat!(
            "<w:tbl><w:tblPr/><w:tblGrid>",
            "<w:gridCol w:w=\"1800\"/><w:gridCol w:w=\"1800\"/><w:gridCol w:w=\"1800\"/>",
            "<w:gridCol w:w=\"1800\"/><w:gridCol w:w=\"1800\"/></w:tblGrid>",
            "<w:tr><w:trPr><w:tblHeader w:val=\"on\"/></w:trPr>",
            "<w:tc><w:p><w:r><w:t>主题名称</w:t></w:r></w:p></w:tc>",
            "<w:tc><w:p><w:r><w:t>适用场景</w:t></w:r></w:p></w:tc>",
            "<w:tc><w:p><w:r><w:t>纸面底色</w:t></w:r></w:p></w:tc>",
            "<w:tc><w:p><w:r><w:t>表格样式</w:t></w:r></w:p></w:tc>",
            "<w:tc><w:p><w:r><w:t>字体气质</w:t></w:r></w:p></w:tc></w:tr>",
            "<w:tr>",
            "<w:tc><w:p><w:r><w:t>Papyrus TeX 浅色</w:t></w:r></w:p></w:tc>",
            "<w:tc><w:p><w:r><w:t>技术文档与日常笔记</w:t></w:r></w:p></w:tc>",
            "<w:tc><w:p><w:r><w:rPr><w:rStyle w:val=\"VerbatimChar\"/></w:rPr><w:t>#FFFFFF</w:t></w:r><w:r><w:t> / </w:t></w:r><w:r><w:rPr><w:rStyle w:val=\"VerbatimChar\"/></w:rPr><w:t>#FAFAFA</w:t></w:r></w:p></w:tc>",
            "<w:tc><w:p><w:r><w:t>学术三线表</w:t></w:r></w:p></w:tc>",
            "<w:tc><w:p><w:r><w:t>现代无衬线（Segoe UI）</w:t></w:r></w:p></w:tc></w:tr>",
            "<w:tr>",
            "<w:tc><w:p><w:r><w:t>Papyrus TeX 浅灰</w:t></w:r></w:p></w:tc>",
            "<w:tc><w:p><w:r><w:t>学术论文与长文</w:t></w:r></w:p></w:tc>",
            "<w:tc><w:p><w:r><w:t>#F5F6F8 / #ECEEF2</w:t></w:r></w:p></w:tc>",
            "<w:tc><w:p><w:r><w:t>学术三线表</w:t></w:r></w:p></w:tc>",
            "<w:tc><w:p><w:r><w:t>书卷衬线（思源宋体 / Times）</w:t></w:r></w:p></w:tc></w:tr>",
            "</w:tbl>",
        );
        let out = polish_document_xml(doc, &[]);
        let cols: Vec<u32> = out
            .split("<w:gridCol w:w=\"")
            .skip(1)
            .map(|s| s.split('"').next().unwrap().parse::<u32>().unwrap())
            .collect();
        assert_eq!(cols.len(), 5);
        assert!(
            cols[0] >= 1780,
            "col 0 must fit 'Papyrus TeX 浅色' on 1 line without trailing CJK orphan: {cols:?}"
        );
        assert!(
            cols[4] >= 2460,
            "col 4 must fit '现代无衬线（Segoe UI）' on 1 line cleanly: {cols:?}"
        );
        assert_eq!(cols.iter().sum::<u32>(), 9000);
    }
}
