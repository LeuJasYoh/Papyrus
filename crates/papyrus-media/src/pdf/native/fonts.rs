//! TrueType font discovery, complete-grapheme dynamic fallback, subsetting, and
//! PDF Type0/CIDFontType2 serialization.

use std::collections::HashMap;
use std::io;
use std::ops::Deref;
use std::sync::Arc;

use resvg::usvg::fontdb;
use subsetter::GlyphRemapper;
use unicode_bidi::BidiClass;
use unicode_script::{Script as UniScript, UnicodeScript as _};

use super::cid::{CidTable, build_cid_widths_array, build_tounicode_cmap};
use super::writer::{RawPdfWriter, zlib_compress};
use crate::pdf::invalid_data;
use crate::pdf::text::FontSpec;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum FontSlot {
    SansRegular,
    SansBold,
    SerifRegular,
    SerifBold,
    MonoRegular,
    MonoBold,
    MonoItalic,
    Symbol,
}

impl FontSlot {
    fn from_spec(spec: FontSpec) -> Self {
        if spec.mono {
            if spec.bold {
                Self::MonoBold
            } else if spec.italic {
                Self::MonoItalic
            } else {
                Self::MonoRegular
            }
        } else if spec.serif {
            if spec.bold {
                Self::SerifBold
            } else {
                Self::SerifRegular
            }
        } else if spec.bold {
            Self::SansBold
        } else {
            Self::SansRegular
        }
    }

    fn query_candidates(self) -> (&'static [&'static str], fontdb::Weight, fontdb::Style) {
        match self {
            Self::SansRegular => (
                &[
                    "Microsoft YaHei",
                    "SimHei",
                    "SimSun",
                    "Noto Sans CJK SC",
                    "WenQuanYi Micro Hei",
                    "Arial",
                ],
                fontdb::Weight::NORMAL,
                fontdb::Style::Normal,
            ),
            Self::SansBold => (
                &[
                    "Microsoft YaHei",
                    "SimHei",
                    "Noto Sans CJK SC",
                    "WenQuanYi Micro Hei",
                    "Arial",
                ],
                fontdb::Weight::BOLD,
                fontdb::Style::Normal,
            ),
            Self::SerifRegular => (
                &[
                    "Source Han Serif SC",
                    "Noto Serif CJK SC",
                    "SimSun",
                    "Times New Roman",
                    "Microsoft YaHei",
                ],
                fontdb::Weight::NORMAL,
                fontdb::Style::Normal,
            ),
            Self::SerifBold => (
                &[
                    "Source Han Serif SC",
                    "Noto Serif CJK SC",
                    "SimSun",
                    "Times New Roman",
                    "Microsoft YaHei",
                ],
                fontdb::Weight::BOLD,
                fontdb::Style::Normal,
            ),
            Self::MonoRegular => (
                &[
                    "Consolas",
                    "Courier New",
                    "DejaVu Sans Mono",
                    "Microsoft YaHei",
                ],
                fontdb::Weight::NORMAL,
                fontdb::Style::Normal,
            ),
            Self::MonoBold => (
                &[
                    "Consolas",
                    "Courier New",
                    "DejaVu Sans Mono",
                    "Microsoft YaHei",
                ],
                fontdb::Weight::BOLD,
                fontdb::Style::Normal,
            ),
            Self::MonoItalic => (
                &[
                    "Consolas",
                    "Courier New",
                    "DejaVu Sans Mono",
                    "Microsoft YaHei",
                ],
                fontdb::Weight::NORMAL,
                fontdb::Style::Italic,
            ),
            Self::Symbol => (
                &["Segoe UI Symbol", "Microsoft YaHei", "SimSun", "Arial"],
                fontdb::Weight::NORMAL,
                fontdb::Style::Normal,
            ),
        }
    }
}

pub(super) struct LoadedFont {
    pub(super) raw_data: Vec<u8>,
    pub(super) face_index: u32,
    pdf_name: String,
    pub(super) units_per_em: u16,
    pub(super) notdef_w_1000: u16,
    ascent_1000: i32,
    descent_1000: i32,
    cap_height_1000: i32,
    bbox_1000: [i32; 4],
    italic_angle: f32,
    pub(super) is_bold: bool,
    pub(super) is_italic: bool,
    pub(super) remapper: GlyphRemapper,
    pub(super) cids: CidTable,
    /// Read-only lookup cache: `ch -> Option<(orig_gid, width_1000, advance_em)>`.
    orig_cache: HashMap<char, Option<(u16, u16, f32)>>,
    /// Cached canonical `hmtx` advance in font design units keyed by `orig_gid`.
    nominal_adv_cache: HashMap<u16, i32>,
}

impl LoadedFont {
    fn from_bytes(raw_data: Vec<u8>, face_index: u32, tag_index: usize) -> Option<Self> {
        let face = ttf_parser::Face::parse(&raw_data, face_index).ok()?;
        // TrueType (`glyf`) outlines are required for `/CIDFontType2` + `/FontFile2`.
        face.tables().glyf?;
        let upem = face.units_per_em().max(1);
        let scale = |v: i16| ((f64::from(v) * 1000.0) / f64::from(upem)).round() as i32;
        let bbox = face.global_bounding_box();
        let ascent_1000 = scale(face.ascender());
        let descent_1000 = scale(face.descender());
        let cap_height_1000 = face
            .capital_height()
            .map(scale)
            .unwrap_or((ascent_1000 * 80) / 100);
        let raw_ps = face
            .names()
            .into_iter()
            .find(|n| n.name_id == ttf_parser::name_id::POST_SCRIPT_NAME && n.is_unicode())
            .and_then(|n| n.to_string())
            .unwrap_or_else(|| format!("PapyrusFont{tag_index}"));
        let safe_ps: String = raw_ps
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .take(36)
            .collect();
        let tag_prefix = subset_tag_prefix(tag_index);
        let pdf_name = format!(
            "{tag_prefix}+{}",
            if safe_ps.is_empty() { "Font" } else { &safe_ps }
        );

        let mut remapper = GlyphRemapper::new();
        // Always retain `.notdef` at subset GID 0.
        remapper.remap(0);
        let notdef_w_1000 = face
            .glyph_hor_advance(ttf_parser::GlyphId(0))
            .map(|a| ((f64::from(a) * 1000.0) / f64::from(upem)).round() as u16)
            .unwrap_or(500);

        let italic_angle = face.italic_angle();
        let is_bold = face.is_bold();
        let is_italic = face.is_italic();

        Some(Self {
            raw_data,
            face_index,
            pdf_name,
            units_per_em: upem,
            notdef_w_1000,
            ascent_1000,
            descent_1000,
            cap_height_1000,
            bbox_1000: [
                scale(bbox.x_min),
                scale(bbox.y_min),
                scale(bbox.x_max),
                scale(bbox.y_max),
            ],
            italic_angle,
            is_bold,
            is_italic,
            remapper,
            cids: CidTable::new(notdef_w_1000),
            orig_cache: HashMap::new(),
            nominal_adv_cache: HashMap::new(),
        })
    }

    /// Pure read-only lookup of `(orig_gid, width_1000, advance_em)` without allocating
    /// any subset GID or PDF CID (used by measurement so measuring never steals semantics).
    pub(super) fn lookup_orig_glyph_readonly(&self, ch: char) -> Option<(u16, u16, f32)> {
        if let Some(&cached) = self.orig_cache.get(&ch) {
            return cached;
        }
        let face = ttf_parser::Face::parse(&self.raw_data, self.face_index).ok()?;
        let orig = face.glyph_index(ch)?;
        if orig.0 == 0 {
            return None;
        }
        let adv_units = face.glyph_hor_advance(orig).unwrap_or(self.units_per_em);
        let w_1000 = ((f64::from(adv_units) * 1000.0) / f64::from(self.units_per_em))
            .round()
            .clamp(0.0, 65535.0) as u16;
        let adv_em = f32::from(adv_units) / f32::from(self.units_per_em);
        Some((orig.0, w_1000, adv_em))
    }

    pub(super) fn lookup_orig_glyph_cached(&mut self, ch: char) -> Option<(u16, u16, f32)> {
        if let Some(&cached) = self.orig_cache.get(&ch) {
            return cached;
        }
        let found = self.lookup_orig_glyph_readonly(ch);
        self.orig_cache.insert(ch, found);
        found
    }

    /// Look up and cache the canonical `hmtx` advance (in font design units) for `orig_gid`.
    pub(super) fn nominal_glyph_advance_units(&mut self, orig_gid: u16) -> i32 {
        if let Some(&adv) = self.nominal_adv_cache.get(&orig_gid) {
            return adv;
        }
        let adv = ttf_parser::Face::parse(&self.raw_data, self.face_index)
            .ok()
            .and_then(|face| face.glyph_hor_advance(ttf_parser::GlyphId(orig_gid)))
            .map(i32::from)
            .unwrap_or_else(|| i32::from(self.units_per_em));
        self.nominal_adv_cache.insert(orig_gid, adv);
        adv
    }

    /// Emit a pre-shaped glyph `(orig_gid)` mapped to `unicode_text`. Uses its canonical
    /// `hmtx` advance for `/W` on advancing glyphs (so kerning never freezes narrowed `/W`
    /// widths), or `0` when HarfBuzz positioned it as a zero-advance overlay (`zero_advance`).
    pub(super) fn emit_shaped_glyph(
        &mut self,
        orig_gid: u16,
        unicode: &str,
        zero_advance: bool,
    ) -> io::Result<(u16, i32)> {
        let subset_gid = self.remapper.remap(orig_gid);
        let nominal_units = self.nominal_glyph_advance_units(orig_gid);
        let w_1000 = if zero_advance {
            0
        } else {
            ((f64::from(nominal_units.max(0)) * 1000.0) / f64::from(self.units_per_em))
                .round()
                .clamp(0.0, 65535.0) as u16
        };
        let cid = self.cids.allocate(subset_gid, unicode, w_1000)?;
        Ok((cid, nominal_units))
    }

    /// True when every significant (non-joiner/non-variation-selector) scalar in `cluster`
    /// has a non-`.notdef` glyph in this font's cmap. Populates `orig_cache` without
    /// touching `remapper` or `cids`.
    pub(super) fn covers_cluster_cached(&mut self, cluster: &str) -> bool {
        let mut saw_sig = false;
        for ch in cluster.chars() {
            if is_cmap_ignorable(ch) {
                continue;
            }
            saw_sig = true;
            if self.lookup_orig_glyph_cached(ch).is_none() {
                return false;
            }
        }
        saw_sig
    }

    /// Emit a zero-width invisible glyph (e.g. U+200B ZWSP or U+FEFF ZWNBSP) preserving
    /// its Unicode scalar in `/ToUnicode` without advancing the cursor or drawing visible ink.
    pub(super) fn emit_zero_width_char(&mut self, ch: char) -> io::Result<(u16, f32)> {
        let own_invisible = self
            .lookup_orig_glyph_cached(ch)
            .and_then(|(orig_gid, _, _)| {
                let face = ttf_parser::Face::parse(&self.raw_data, self.face_index).ok()?;
                face.glyph_bounding_box(ttf_parser::GlyphId(orig_gid))
                    .is_none()
                    .then_some(orig_gid)
            });
        let subset_gid = if let Some(orig_gid) = own_invisible {
            self.remapper.remap(orig_gid)
        } else if let Some((space_gid, _, _)) = self.lookup_orig_glyph_cached(' ') {
            self.remapper.remap(space_gid)
        } else {
            0
        };
        let mut buf = [0u8; 4];
        let text = ch.encode_utf8(&mut buf);
        let cid = self.cids.allocate(subset_gid, text, 0)?;
        Ok((cid, 0.0))
    }

    /// Emit a fallback `.notdef` glyph (subset GID 0) while preserving `text` in `/ToUnicode`
    /// and marking this font as referenced so the PDF always declares its `/F{idx}` resource.
    pub(super) fn emit_missing_text(&mut self, text: &str) -> io::Result<(u16, f32)> {
        let cid = self.cids.allocate(0, text, self.notdef_w_1000)?;
        let adv_em = f32::from(self.notdef_w_1000) / 1000.0;
        Ok((cid, adv_em))
    }

    pub(super) fn is_used(&self) -> bool {
        self.cids.is_referenced()
    }
}

pub(super) fn write_subsetted_cid_font(
    pdf: &mut RawPdfWriter,
    font: &LoadedFont,
) -> io::Result<usize> {
    let subset_ttf = subsetter::subset(&font.raw_data, font.face_index, &font.remapper)
        .map_err(|err| invalid_data(&format!("TrueType font subsetting failed: {err:?}")))?;
    let compressed_font = zlib_compress(&subset_ttf)?;

    // 1. FontFile2 stream
    let font_file_id = pdf.alloc_id();
    let font_file_dict = format!(
        "<< /Filter /FlateDecode /Length {} /Length1 {} >>",
        compressed_font.len(),
        subset_ttf.len()
    );
    pdf.write_stream_object(font_file_id, &font_file_dict, &compressed_font)?;

    // 2. FontDescriptor
    let desc_id = pdf.alloc_id();
    let [x0, y0, x1, y1] = font.bbox_1000;
    let stem_v = if font.is_bold { 120 } else { 80 };
    let desc_obj = format!(
        "<< /Type /FontDescriptor /FontName /{} /Flags 32 \
         /FontBBox [{x0} {y0} {x1} {y1}] /ItalicAngle {:.1} \
         /Ascent {} /Descent {} /CapHeight {} /StemV {stem_v} \
         /FontFile2 {font_file_id} 0 R >>",
        font.pdf_name, font.italic_angle, font.ascent_1000, font.descent_1000, font.cap_height_1000,
    );
    pdf.write_object(desc_id, desc_obj.as_bytes())?;

    // 3. Compact `/W` glyph width array (indexed strictly by PDF CID) + `/CIDToGIDMap`
    let cid_to_gid_entry = if font.cids.is_identity() {
        "/Identity".to_owned()
    } else {
        let map_bytes = font.cids.cid_to_gid_be_bytes();
        let compressed_map = zlib_compress(&map_bytes)?;
        let map_id = pdf.alloc_id();
        let map_dict = format!(
            "<< /Filter /FlateDecode /Length {} >>",
            compressed_map.len()
        );
        pdf.write_stream_object(map_id, &map_dict, &compressed_map)?;
        format!("{map_id} 0 R")
    };
    let w_array = build_cid_widths_array(&font.cids.widths_map());
    let cid_id = pdf.alloc_id();
    let cid_obj = format!(
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /{} \
         /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> \
         /FontDescriptor {desc_id} 0 R /DW 1000 /W {w_array} /CIDToGIDMap {cid_to_gid_entry} >>",
        font.pdf_name,
    );
    pdf.write_object(cid_id, cid_obj.as_bytes())?;

    // 4. `/ToUnicode` CMap stream (chunked <= 100 entries per `beginbfchar` block)
    let cmap = build_tounicode_cmap(font.cids.to_unicode_map());
    let compressed_cmap = zlib_compress(cmap.as_bytes())?;
    let cmap_id = pdf.alloc_id();
    let cmap_dict = format!(
        "<< /Filter /FlateDecode /Length {} >>",
        compressed_cmap.len()
    );
    pdf.write_stream_object(cmap_id, &cmap_dict, &compressed_cmap)?;

    // 5. `/Type0` composite font
    let type0_id = pdf.alloc_id();
    let type0_obj = format!(
        "<< /Type /Font /Subtype /Type0 /BaseFont /{} /Encoding /Identity-H \
         /DescendantFonts [{cid_id} 0 R] /ToUnicode {cmap_id} 0 R >>",
        font.pdf_name,
    );
    pdf.write_object(type0_id, type0_obj.as_bytes())?;
    Ok(type0_id)
}

/// Generate a unique 6-letter uppercase PDF subset tag (`A..=Z`, ISO 32000-1 §9.6.4)
/// via base-26 encoding so >26 embedded fonts never wrap or collide.
fn subset_tag_prefix(tag_index: usize) -> String {
    // Base offset corresponds to "PAPYRA" in base-26 (`((((15*26+0)*26+15)*26+24)*26+17)*26+0`).
    const BASE_PAPYRA: usize = ((((15 * 26) * 26 + 15) * 26 + 24) * 26 + 17) * 26;
    const MOD: usize = 26 * 26 * 26 * 26 * 26 * 26;
    let mut n = (BASE_PAPYRA + tag_index) % MOD;
    let mut chars = [b'A'; 6];
    for slot in chars.iter_mut().rev() {
        *slot = b'A' + (n % 26) as u8;
        n /= 26;
    }
    String::from_utf8(chars.to_vec()).expect("ascii uppercase")
}

/// Format/joiner/variation-selector/tag scalars that do not require an explicit cmap
/// entry of their own when checking whether a font covers a grapheme cluster.
pub(super) fn is_cmap_ignorable(ch: char) -> bool {
    matches!(
        ch,
        '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FE0E}' | '\u{FE0F}' | '\u{FEFF}' | '\u{E0020}'
            ..='\u{E007F}'
    )
}

fn is_default_bmp_emoji(c: char) -> bool {
    matches!(
        c as u32,
        0x231A..=0x231B
            | 0x23E9..=0x23F3
            | 0x23F8..=0x23FA
            | 0x2614..=0x2615
            | 0x2648..=0x2653
            | 0x267F
            | 0x2693
            | 0x26A1
            | 0x26AA..=0x26AB
            | 0x26BD..=0x26BE
            | 0x26C4..=0x26C5
            | 0x26CE
            | 0x26D4
            | 0x26EA
            | 0x26F2..=0x26F5
            | 0x26FA
            | 0x26FD
            | 0x2705
            | 0x270A..=0x270B
            | 0x2728
            | 0x274C
            | 0x274E
            | 0x2753..=0x2755
            | 0x2757
            | 0x2795..=0x2797
            | 0x27B0
            | 0x27BF
    )
}

/// True when `cluster` should be routed to an emoji-oriented font (and treated as a
/// standalone breakable emoji cluster during layout wrapping).
///
/// Only treats `U+200D` (ZWJ) as an emoji signal when `cluster` has no non-Common/Inherited
/// script, so Indic/Arabic ZWJ conjuncts (e.g. Devanagari `क्‍ष`) stay in their script font.
pub(in crate::pdf) fn is_emoji_cluster(cluster: &str) -> bool {
    if cluster.contains('\u{FE0E}') {
        return false;
    }
    if cluster.contains('\u{FE0F}') || cluster.contains('\u{20E3}') {
        return true;
    }
    if cluster.contains('\u{200D}') && cluster_primary_script(cluster).is_none() {
        return true;
    }
    cluster.chars().any(|c| {
        let u = c as u32;
        (0x1F1E6..=0x1F1FF).contains(&u)
            || (0x1F300..=0x1FAFF).contains(&u)
            || is_default_bmp_emoji(c)
    })
}

fn cluster_has_combining_mark(cluster: &str) -> bool {
    cluster
        .chars()
        .skip(1)
        .any(|c| !is_cmap_ignorable(c) && unicode_bidi::bidi_class(c) == BidiClass::NSM)
}

pub(super) fn is_embeddable_face(face: &ttf_parser::Face<'_>) -> bool {
    if face.tables().glyf.is_none() {
        return false;
    }
    if !face.is_subsetting_allowed() || !face.is_outline_embedding_allowed() {
        return false;
    }
    !matches!(
        face.permissions(),
        Some(ttf_parser::Permissions::Restricted)
    )
}

pub(super) fn cluster_primary_script(cluster: &str) -> Option<UniScript> {
    for ch in cluster.chars() {
        let sc = ch.script();
        if !matches!(
            sc,
            UniScript::Common | UniScript::Inherited | UniScript::Unknown
        ) {
            return Some(sc);
        }
    }
    None
}

enum FontDbRef<'a> {
    Borrowed(&'a fontdb::Database),
    Owned(Arc<fontdb::Database>),
}

impl Deref for FontDbRef<'_> {
    type Target = fontdb::Database;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Borrowed(db) => db,
            Self::Owned(db) => db,
        }
    }
}

#[derive(Clone)]
struct DbCandidate {
    id: fontdb::ID,
    weight: fontdb::Weight,
    style: fontdb::Style,
    is_emoji: bool,
    is_symbol: bool,
}

/// Shared embeddable TrueType registry used identically for both layout measurement
/// (`pdf/text.rs`) and PDF content-stream emission (`pdf/native/`).
pub(in crate::pdf) struct FontRegistry<'a> {
    db: FontDbRef<'a>,
    /// Deduplicated TrueType faces loaded from `fontdb`.
    pub(super) fonts: Vec<LoadedFont>,
    /// Whether `fonts[i]` is an emoji-oriented face (e.g. Segoe UI Emoji).
    font_is_emoji: Vec<bool>,
    /// `(fontdb::ID) -> index in self.fonts`.
    by_db_id: HashMap<fontdb::ID, usize>,
    /// Resolved `FontSlot -> index in self.fonts`.
    slots: HashMap<FontSlot, usize>,
    /// Ordered static fallback indices for missing glyphs (CJK + Symbol).
    fallback_chain: Vec<usize>,
    /// System faces dynamically discovered from `fontdb` during this export.
    dynamic_fallbacks: Vec<usize>,
    /// Pre-filtered list of candidate faces in `fontdb` (excluding decorative dingbats).
    db_candidates: Vec<DbCandidate>,
    /// Cache: `(cluster_string, style_key) -> Option<font_idx>`.
    cluster_cache: HashMap<(String, u8), Option<usize>>,
}

impl<'a> FontRegistry<'a> {
    pub(super) fn new_borrowed(db: &'a fontdb::Database) -> Option<Self> {
        Self::new_inner(FontDbRef::Borrowed(db))
    }

    pub(in crate::pdf) fn new_owned(db: Arc<fontdb::Database>) -> Option<FontRegistry<'static>> {
        FontRegistry::new_inner(FontDbRef::Owned(db))
    }

    fn new_inner(db: FontDbRef<'a>) -> Option<Self> {
        let mut db_candidates = Vec::new();
        for face in db.faces() {
            let fam_lower = face
                .families
                .first()
                .map(|(name, _)| name.to_ascii_lowercase())
                .unwrap_or_default();
            let is_dingbat = fam_lower.contains("wingdings")
                || fam_lower.contains("webdings")
                || fam_lower.contains("marlett")
                || fam_lower.contains("mdl2")
                || fam_lower.contains("fluent icons")
                || fam_lower.contains("bookshelf symbol");
            if is_dingbat {
                continue;
            }
            let is_emoji = fam_lower.contains("emoji");
            let is_symbol = is_emoji || fam_lower.contains("symbol");
            db_candidates.push(DbCandidate {
                id: face.id,
                weight: face.weight,
                style: face.style,
                is_emoji,
                is_symbol,
            });
        }

        let mut reg = Self {
            db,
            fonts: Vec::new(),
            font_is_emoji: Vec::new(),
            by_db_id: HashMap::new(),
            slots: HashMap::new(),
            fallback_chain: Vec::new(),
            dynamic_fallbacks: Vec::new(),
            db_candidates,
            cluster_cache: HashMap::new(),
        };
        for slot in [
            FontSlot::SansRegular,
            FontSlot::SansBold,
            FontSlot::SerifRegular,
            FontSlot::SerifBold,
            FontSlot::MonoRegular,
            FontSlot::MonoBold,
            FontSlot::MonoItalic,
            FontSlot::Symbol,
        ] {
            if let Some(idx) = reg.resolve_slot(slot) {
                reg.slots.insert(slot, idx);
            }
        }
        // Fallback chain: SansRegular -> SerifRegular -> Symbol -> SansBold.
        for slot in [
            FontSlot::SansRegular,
            FontSlot::SerifRegular,
            FontSlot::Symbol,
            FontSlot::SansBold,
        ] {
            if let Some(&idx) = reg.slots.get(&slot)
                && !reg.fallback_chain.contains(&idx)
            {
                reg.fallback_chain.push(idx);
            }
        }
        if reg.fonts.is_empty() {
            let ids: Vec<fontdb::ID> = reg.db_candidates.iter().map(|c| c.id).collect();
            for id in ids {
                if let Some(idx) = reg.load_face_id(id) {
                    reg.slots.insert(FontSlot::SansRegular, idx);
                    reg.fallback_chain.push(idx);
                    break;
                }
            }
        }
        (!reg.fonts.is_empty()).then_some(reg)
    }

    fn resolve_slot(&mut self, slot: FontSlot) -> Option<usize> {
        let (families, weight, style) = slot.query_candidates();
        for &family in families {
            let query = fontdb::Query {
                families: &[fontdb::Family::Name(family)],
                weight,
                stretch: fontdb::Stretch::Normal,
                style,
            };
            if let Some(id) = self.db.query(&query)
                && let Some(idx) = self.load_face_id(id)
            {
                return Some(idx);
            }
        }
        None
    }

    fn load_face_id(&mut self, id: fontdb::ID) -> Option<usize> {
        if let Some(&idx) = self.by_db_id.get(&id) {
            return Some(idx);
        }
        let is_emoji = self
            .db
            .face(id)
            .and_then(|f| f.families.first())
            .is_some_and(|(name, _)| name.to_ascii_lowercase().contains("emoji"));
        let loaded = self
            .db
            .with_face_data(id, |bytes, face_index| {
                let parsed = ttf_parser::Face::parse(bytes, face_index).ok()?;
                if !is_embeddable_face(&parsed) {
                    return None;
                }
                LoadedFont::from_bytes(bytes.to_vec(), face_index, self.fonts.len())
            })
            .flatten()?;
        let idx = self.fonts.len();
        self.fonts.push(loaded);
        self.font_is_emoji.push(is_emoji);
        self.by_db_id.insert(id, idx);
        Some(idx)
    }

    pub(super) fn primary_index(&self, spec: FontSpec) -> usize {
        let primary_slot = FontSlot::from_spec(spec);
        self.slots
            .get(&primary_slot)
            .copied()
            .or_else(|| self.fallback_chain.first().copied())
            .unwrap_or(0)
    }

    fn style_key(spec: FontSpec) -> u8 {
        u8::from(spec.bold)
            | (u8::from(spec.italic) << 1)
            | (u8::from(spec.mono) << 2)
            | (u8::from(spec.serif) << 3)
    }

    /// Resolve the best embeddable TrueType font covering the complete grapheme cluster
    /// `cluster`, prioritizing requested style/family, then previously loaded dynamic
    /// fallbacks, then scanning system `fontdb` faces by weight/style/emoji suitability
    /// and actual TrueType cmap coverage. Never mutates CID tables or subset remappers.
    pub(super) fn resolve_cluster_font(&mut self, cluster: &str, spec: FontSpec) -> Option<usize> {
        let sk = Self::style_key(spec);
        let cache_key = (cluster.to_owned(), sk);
        if let Some(&cached) = self.cluster_cache.get(&cache_key) {
            return cached;
        }
        let found = self.resolve_cluster_font_uncached(cluster, spec);
        self.cluster_cache.insert(cache_key, found);
        found
    }

    fn resolve_cluster_font_uncached(&mut self, cluster: &str, spec: FontSpec) -> Option<usize> {
        let wants_emoji = is_emoji_cluster(cluster);
        let has_combining = cluster_has_combining_mark(cluster);
        let symbol_idx = self.slots.get(&FontSlot::Symbol).copied();
        let primary_idx = self.primary_index(spec);

        if !wants_emoji {
            if self.fonts[primary_idx].covers_cluster_cached(cluster) {
                return Some(primary_idx);
            }
            if spec.bold
                && let Some(&sb_idx) = self.slots.get(&FontSlot::SansBold)
                && sb_idx != primary_idx
                && self.fonts[sb_idx].covers_cluster_cached(cluster)
            {
                return Some(sb_idx);
            }
            for &idx in &self.fallback_chain {
                if has_combining && symbol_idx == Some(idx) {
                    continue;
                }
                if idx != primary_idx && self.fonts[idx].covers_cluster_cached(cluster) {
                    return Some(idx);
                }
            }
        }

        for pass in 0..2 {
            let match_emoji = (pass == 0) == wants_emoji;
            for &idx in &self.dynamic_fallbacks {
                if self.font_is_emoji[idx] == match_emoji
                    && self.fonts[idx].covers_cluster_cached(cluster)
                {
                    return Some(idx);
                }
            }
        }

        let sig_chars: Vec<char> = cluster.chars().filter(|&c| !is_cmap_ignorable(c)).collect();
        if sig_chars.is_empty() {
            return Some(primary_idx);
        }

        let target_weight = if spec.bold {
            fontdb::Weight::BOLD
        } else {
            fontdb::Weight::NORMAL
        };
        let target_style = if spec.italic {
            fontdb::Style::Italic
        } else {
            fontdb::Style::Normal
        };

        let mut best: Option<(i32, fontdb::ID)> = None;
        for cand in &self.db_candidates {
            if self.by_db_id.contains_key(&cand.id) {
                continue;
            }
            let mut score = 0i32;
            if wants_emoji {
                if cand.is_emoji {
                    score += 1000;
                } else if cand.is_symbol {
                    score += 300;
                }
            } else if cand.is_emoji {
                score -= 400;
            } else if cand.is_symbol {
                score -= 100;
            }
            let weight_diff = (i32::from(cand.weight.0) - i32::from(target_weight.0)).abs();
            score -= weight_diff / 25;
            if cand.style == target_style {
                score += 60;
            } else if cand.style == fontdb::Style::Normal {
                score += 20;
            }

            if let Some((best_score, _)) = best
                && score <= best_score
            {
                continue;
            }

            let covers = self
                .db
                .with_face_data(cand.id, |bytes, face_idx| {
                    let face = ttf_parser::Face::parse(bytes, face_idx).ok()?;
                    if !is_embeddable_face(&face) {
                        return Some(false);
                    }
                    let all_ok = sig_chars
                        .iter()
                        .all(|&ch| face.glyph_index(ch).is_some_and(|g| g.0 != 0));
                    Some(all_ok)
                })
                .flatten()
                .unwrap_or(false);

            if covers {
                best = Some((score, cand.id));
                if (wants_emoji && score >= 1000) || (!wants_emoji && score >= 50) {
                    break;
                }
            }
        }

        if let Some((_, id)) = best
            && let Some(idx) = self.load_face_id(id)
        {
            if !self.dynamic_fallbacks.contains(&idx) {
                self.dynamic_fallbacks.push(idx);
            }
            return Some(idx);
        }

        self.fallback_chain
            .iter()
            .copied()
            .find(|&idx| self.fonts[idx].covers_cluster_cached(cluster))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::text::system_fontdb;

    #[test]
    fn subset_tag_prefix_is_unique_across_more_than_26_fonts() {
        let tags: std::collections::HashSet<String> = (0..100).map(subset_tag_prefix).collect();
        assert_eq!(tags.len(), 100);
        assert!(
            tags.iter()
                .all(|t| t.len() == 6 && t.bytes().all(|b| b.is_ascii_uppercase()))
        );
        assert_eq!(subset_tag_prefix(0), "PAPYRA");
        assert_eq!(subset_tag_prefix(26), "PAPYSA");
    }

    #[test]
    fn indic_and_arabic_zwj_conjuncts_are_not_misrouted_as_emoji() {
        // Devanagari conjunct with ZWJ (`क्‍ष`) and Arabic ZWJ joining must NOT route to Emoji.
        assert!(!is_emoji_cluster("\u{0915}\u{094D}\u{200D}\u{0937}"));
        assert!(!is_emoji_cluster("\u{0628}\u{200D}"));
        // Family emoji ZWJ sequence and keycap MUST route to Emoji.
        assert!(is_emoji_cluster(
            "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}"
        ));
        assert!(is_emoji_cluster("1\u{FE0F}\u{20E3}"));
        // Text presentation selector U+FE0E disables Emoji routing.
        assert!(!is_emoji_cluster("\u{2708}\u{FE0E}"));
    }

    #[test]
    fn dynamic_fallback_finds_installed_fonts_and_preserves_truly_missing_clusters() {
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
        assert_eq!(fonts.resolve_cluster_font("\u{10FFFD}", spec), None);

        for cluster in ["\u{20BB7}", "\u{0639}", "\u{0915}", "\u{0E20}", "\u{1F970}"] {
            let any_host_covers = fonts.db_candidates.iter().any(|cand| {
                db.with_face_data(cand.id, |bytes, face_idx| {
                    let face = ttf_parser::Face::parse(bytes, face_idx).ok()?;
                    if !is_embeddable_face(&face) {
                        return Some(false);
                    }
                    let ch = cluster.chars().next()?;
                    Some(face.glyph_index(ch).is_some_and(|g| g.0 != 0))
                })
                .flatten()
                .unwrap_or(false)
            });
            if any_host_covers {
                let resolved = fonts.resolve_cluster_font(cluster, spec);
                assert!(
                    resolved.is_some(),
                    "host fontdb covers {cluster:?}, so dynamic fallback must find an embeddable font"
                );
                let idx = resolved.unwrap();
                assert!(
                    fonts.fonts[idx].covers_cluster_cached(cluster),
                    "resolved font for {cluster:?} must actually cover the cluster"
                );
            }
        }
    }
}
