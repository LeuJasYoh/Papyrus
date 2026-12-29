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

/// Polish a Pandoc-generated `.docx` file in place. If the file is not a valid ZIP
/// archive (e.g. a synthetic stub in tests), returns `Ok(())` without modifying it.
pub(crate) fn polish_docx_in_place(path: &Path) -> io::Result<()> {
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
                let polished = polish_document_xml(&xml);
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
    "<w:top w:w=\"80\" w:type=\"dxa\"/>",
    "<w:left w:w=\"115\" w:type=\"dxa\"/>",
    "<w:bottom w:w=\"80\" w:type=\"dxa\"/>",
    "<w:right w:w=\"115\" w:type=\"dxa\"/>",
    "</w:tblCellMar>",
);

/// Patch `word/document.xml` to add `<w:cantSplit/>` on every table row and crisp
/// subtle borders + cell margins on every table lacking explicit `<w:tblBorders>`.
fn polish_document_xml(xml: &str) -> String {
    let with_cant_split = inject_cant_split_on_rows(xml);
    inject_table_borders_and_margins(&with_cant_split)
}

fn inject_cant_split_on_rows(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len() + 512);
    let mut rest = xml;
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
        let Some(open_end_rel) = after.find('>') else {
            break;
        };
        let open_end = pos + 5 + open_end_rel + 1;
        out.push_str(&rest[..open_end]);
        let tail = &rest[open_end..];
        if let Some(after_trpr) = tail.strip_prefix("<w:trPr>")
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
            continue;
        }
        out.push_str("<w:trPr><w:cantSplit/></w:trPr>");
        rest = tail;
    }
    out.push_str(rest);
    out
}

fn inject_table_borders_and_margins(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len() + 1024);
    let mut rest = xml;
    while let Some(pos) = rest.find("<w:tblPr>") {
        let content_start = pos + "<w:tblPr>".len();
        let Some(close_rel) = rest[content_start..].find("</w:tblPr>") else {
            break;
        };
        let inner = &rest[content_start..content_start + close_rel];
        out.push_str(&rest[..content_start]);
        out.push_str(inner);
        if !inner.contains("<w:tblBorders") {
            out.push_str(PAPYRUS_TBL_BORDERS);
        }
        if !inner.contains("<w:tblCellMar") {
            out.push_str(PAPYRUS_TBL_CELL_MAR);
        }
        out.push_str("</w:tblPr>");
        rest = &rest[content_start + close_rel + "</w:tblPr>".len()..];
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

    let mut out = String::with_capacity(xml.len() + 32);
    out.push_str(&xml[..rfonts_start]);
    out.push_str(&patched);
    out.push_str(&xml[rfonts_end..]);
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
        let doc = "<w:tbl><w:tblPr><w:tblStyle w:val=\"Table\"/></w:tblPr><w:tr><w:tc/></w:tr><w:tr><w:trPr><w:tblHeader/></w:trPr><w:tc/></w:tr></w:tbl>";
        let out = polish_document_xml(doc);
        assert_eq!(out.matches("<w:cantSplit/>").count(), 2);
        assert_eq!(out.matches("<w:tblBorders>").count(), 1);
        assert_eq!(out.matches("<w:tblCellMar>").count(), 1);
        // Idempotent on second pass.
        assert_eq!(polish_document_xml(&out), out);

        let styles = concat!(
            "<w:docDefaults><w:rPrDefault><w:rPr>",
            "<w:rFonts w:asciiTheme=\"minorHAnsi\" w:eastAsiaTheme=\"minorEastAsia\" w:hAnsiTheme=\"minorHAnsi\" />",
            "<w:lang w:val=\"en-US\" w:eastAsia=\"zh-CN\" />",
            "</w:rPr></w:rPrDefault></w:docDefaults>",
        );
        let out_styles = polish_styles_xml(styles);
        assert!(out_styles.contains("<w:rFonts w:eastAsia=\"Microsoft YaHei\""));
        assert!(!out_styles.contains("w:eastAsiaTheme="));
        assert!(out_styles.contains("<w:lang w:val=\"en-US\" w:eastAsia=\"zh-CN\" />"));
        assert_eq!(polish_styles_xml(&out_styles), out_styles);
    }
}
