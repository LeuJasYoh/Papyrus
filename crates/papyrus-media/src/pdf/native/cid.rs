//! PDF CID/GID/Unicode mapping table, `/W` width array, and `/ToUnicode` CMap builders.

use std::collections::{BTreeMap, HashMap};
use std::io;

use crate::pdf::invalid_data;

/// Maps `(subset_gid, unicode_text)` pairs to distinct PDF CIDs (`1..=u16::MAX-1`),
/// keeping CID `0` strictly reserved for `.notdef` while deduplicating glyph outlines
/// in the subsetted TrueType font.
pub(super) struct CidTable {
    by_key: HashMap<(u16, String, u16), u16>,
    cid_to_gid: Vec<u16>,
    cid_widths_1000: Vec<u16>,
    to_unicode: BTreeMap<u16, String>,
    referenced: bool,
}

impl CidTable {
    pub(super) fn new(notdef_w_1000: u16) -> Self {
        Self {
            by_key: HashMap::new(),
            cid_to_gid: vec![0],
            cid_widths_1000: vec![notdef_w_1000],
            to_unicode: BTreeMap::new(),
            referenced: false,
        }
    }

    /// Allocate or reuse a PDF CID for `(subset_gid, unicode_text, width_1000)`.
    /// Returns `InvalidData` on CID overflow instead of truncating or wrapping.
    pub(super) fn allocate(
        &mut self,
        subset_gid: u16,
        unicode: &str,
        width_1000: u16,
    ) -> io::Result<u16> {
        self.referenced = true;
        if subset_gid == 0 && unicode.is_empty() {
            return Ok(0);
        }
        let key = (subset_gid, unicode.to_owned(), width_1000);
        if let Some(&cid) = self.by_key.get(&key) {
            return Ok(cid);
        }
        if self.cid_to_gid.len() >= usize::from(u16::MAX) {
            return Err(invalid_data("PDF CID table overflow (> 65534 entries)"));
        }
        let cid = self.cid_to_gid.len() as u16;
        self.cid_to_gid.push(subset_gid);
        self.cid_widths_1000.push(width_1000);
        if !unicode.is_empty() {
            self.to_unicode.insert(cid, unicode.to_owned());
        }
        self.by_key.insert(key, cid);
        Ok(cid)
    }

    pub(super) fn is_referenced(&self) -> bool {
        self.referenced
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.cid_to_gid.len()
    }

    pub(super) fn is_identity(&self) -> bool {
        self.cid_to_gid
            .iter()
            .enumerate()
            .all(|(cid, &gid)| cid == usize::from(gid))
    }

    pub(super) fn cid_to_gid_be_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.cid_to_gid.len() * 2);
        for &gid in &self.cid_to_gid {
            out.extend_from_slice(&gid.to_be_bytes());
        }
        out
    }

    pub(super) fn widths_map(&self) -> BTreeMap<u16, u16> {
        self.cid_widths_1000
            .iter()
            .enumerate()
            .map(|(cid, &w)| (cid as u16, w))
            .collect()
    }

    pub(super) fn to_unicode_map(&self) -> &BTreeMap<u16, String> {
        &self.to_unicode
    }
}

pub(super) fn build_cid_widths_array(widths: &BTreeMap<u16, u16>) -> String {
    let mut out = String::from("[");
    let mut iter = widths.iter().peekable();
    while let Some((&start_gid, &first_w)) = iter.next() {
        out.push_str(&format!(" {start_gid} [{first_w}"));
        let mut prev = start_gid;
        while let Some(&(&next_gid, &next_w)) = iter.peek() {
            if next_gid == prev.saturating_add(1) {
                out.push_str(&format!(" {next_w}"));
                prev = next_gid;
                iter.next();
            } else {
                break;
            }
        }
        out.push(']');
    }
    out.push_str(" ]");
    out
}

pub(super) fn build_tounicode_cmap(map: &BTreeMap<u16, String>) -> String {
    let mut out = String::from(
        "/CIDInit /ProcSet findresource begin\n\
         12 dict begin\n\
         begincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n\
         /CMapType 2 def\n\
         1 begincodespacerange\n\
         <0000> <FFFF>\n\
         endcodespacerange\n",
    );
    let entries: Vec<(u16, &str)> = map.iter().map(|(&c, s)| (c, s.as_str())).collect();
    for chunk in entries.chunks(100) {
        out.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for &(cid, text) in chunk {
            out.push_str(&format!("<{cid:04X}> <"));
            for unit in text.encode_utf16() {
                out.push_str(&format!("{unit:04X}"));
            }
            out.push_str(">\n");
        }
        out.push_str("endbfchar\n");
    }
    out.push_str(
        "endcmap\n\
         CMapName currentdict /CMap defineresource pop\n\
         end\n\
         end\n",
    );
    out
}

pub(super) fn encode_utf16be_hex_with_bom(text: &str) -> String {
    let mut out = String::with_capacity(4 + text.len() * 4);
    out.push_str("FEFF");
    for unit in text.encode_utf16() {
        out.push_str(&format!("{unit:04X}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cid_table_separates_homoglyphs_sharing_one_subset_gid_in_both_orders() {
        for order in [
            ["\u{00B7}", "\u{2219}", "\u{2022}"],
            ["\u{2022}", "\u{2219}", "\u{00B7}"],
        ] {
            let mut tbl = CidTable::new(500);
            assert!(tbl.is_identity());
            assert!(!tbl.is_referenced());

            let c1 = tbl.allocate(7, order[0], 333).unwrap();
            let c2 = tbl.allocate(7, order[1], 333).unwrap();
            let c3 = tbl.allocate(7, order[2], 333).unwrap();
            assert_eq!(tbl.allocate(7, order[1], 333).unwrap(), c2);
            let c_bmp2 = tbl.allocate(12, "𠮷", 1000).unwrap();
            let c_comb = tbl.allocate(15, "e\u{0301}", 550).unwrap();

            assert_eq!((c1, c2, c3, c_bmp2, c_comb), (1, 2, 3, 4, 5));
            assert!(!tbl.is_identity());

            let be = tbl.cid_to_gid_be_bytes();
            assert_eq!(be.len(), 6 * 2);
            let mapped: Vec<u16> = be
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_be_bytes(*b))
                .collect();
            assert_eq!(mapped, vec![0, 7, 7, 7, 12, 15]);

            let widths = tbl.widths_map();
            assert_eq!(widths.get(&0), Some(&500));
            assert_eq!(widths.get(&1), Some(&333));
            assert_eq!(widths.get(&2), Some(&333));
            assert_eq!(widths.get(&3), Some(&333));
            assert_eq!(widths.get(&4), Some(&1000));
            assert_eq!(widths.get(&5), Some(&550));

            let cmap = build_tounicode_cmap(tbl.to_unicode_map());
            let hex = |s: &str| {
                s.encode_utf16()
                    .map(|u| format!("{u:04X}"))
                    .collect::<String>()
            };
            assert!(cmap.contains(&format!("<0001> <{}>", hex(order[0]))));
            assert!(cmap.contains(&format!("<0002> <{}>", hex(order[1]))));
            assert!(cmap.contains(&format!("<0003> <{}>", hex(order[2]))));
            assert!(cmap.contains("<0004> <D842DFB7>"));
            assert!(cmap.contains("<0005> <00650301>"));
        }
    }

    #[test]
    fn cid_table_rejects_overflow_without_wrapping() {
        let mut tbl = CidTable::new(500);
        tbl.cid_to_gid.resize(usize::from(u16::MAX), 1);
        tbl.cid_widths_1000.resize(usize::from(u16::MAX), 500);
        let err = tbl.allocate(2, "X", 500).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
