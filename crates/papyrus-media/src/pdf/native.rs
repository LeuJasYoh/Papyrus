//! Native PDF 1.4 vector text and graphics writer.
//!
//! Emits real selectable, searchable, copyable Unicode text via subsetted
//! TrueType CIDFonts (`Type0` + `CIDFontType2` + `/Identity-H` + `/ToUnicode` CMap),
//! native PDF vector paths for table borders, rules, backgrounds, and text
//! decorations, and lossless FlateDecode PNG XObjects strictly for embedded
//! media blocks (math formulas, Mermaid diagrams, SVGs, and user images).
//!
//! Zero `unsafe` code; never uses hidden-text overlays over full-page bitmaps.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use flate2::Compression;
use flate2::write::ZlibEncoder;
use resvg::usvg::fontdb;
use subsetter::GlyphRemapper;
use unicode_bidi::BidiInfo;
use unicode_script::{Script as UniScript, UnicodeScript as _};
use unicode_segmentation::UnicodeSegmentation;

use super::parse::{Script, Style};
use super::text::FontSpec;
use super::writer::{creation_date, pdf_string};
use super::{MAX_PDF_BYTES, PageSize, invalid_data, invalid_input};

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
    TextLine {
        x: f32,
        baseline: f32,
        base: FontSpec,
        rgb: [u8; 3],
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

/// Parse `#RGB` or `#RRGGBB` into `[r, g, b]`; falls back to dark charcoal ink.
pub(super) fn parse_hex_rgb(hex: &str) -> [u8; 3] {
    let s = hex.trim().trim_start_matches('#');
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

/// Maps `(subset_gid, unicode_text)` pairs to distinct PDF CIDs (`1..=u16::MAX-1`),
/// keeping CID `0` strictly reserved for `.notdef` while deduplicating glyph outlines
/// in the subsetted TrueType font.
struct CidTable {
    by_key: HashMap<(u16, String), u16>,
    cid_to_gid: Vec<u16>,
    cid_widths_1000: Vec<u16>,
    to_unicode: BTreeMap<u16, String>,
    referenced: bool,
}

impl CidTable {
    fn new(notdef_w_1000: u16) -> Self {
        Self {
            by_key: HashMap::new(),
            cid_to_gid: vec![0],
            cid_widths_1000: vec![notdef_w_1000],
            to_unicode: BTreeMap::new(),
            referenced: false,
        }
    }

    /// Allocate or reuse a PDF CID for `(subset_gid, unicode_text)`.
    /// Returns `InvalidData` on CID overflow instead of truncating or wrapping.
    fn allocate(&mut self, subset_gid: u16, unicode: &str, width_1000: u16) -> io::Result<u16> {
        self.referenced = true;
        if subset_gid == 0 && unicode.is_empty() {
            return Ok(0);
        }
        let key = (subset_gid, unicode.to_owned());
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

    fn is_identity(&self) -> bool {
        self.cid_to_gid
            .iter()
            .enumerate()
            .all(|(cid, &gid)| cid == usize::from(gid))
    }

    fn cid_to_gid_be_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.cid_to_gid.len() * 2);
        for &gid in &self.cid_to_gid {
            out.extend_from_slice(&gid.to_be_bytes());
        }
        out
    }

    fn widths_map(&self) -> BTreeMap<u16, u16> {
        self.cid_widths_1000
            .iter()
            .enumerate()
            .map(|(cid, &w)| (cid as u16, w))
            .collect()
    }
}

struct LoadedFont {
    raw_data: Vec<u8>,
    face_index: u32,
    pdf_name: String,
    units_per_em: u16,
    notdef_w_1000: u16,
    ascent_1000: i32,
    descent_1000: i32,
    cap_height_1000: i32,
    bbox_1000: [i32; 4],
    italic_angle: f32,
    is_bold: bool,
    is_italic: bool,
    remapper: GlyphRemapper,
    cids: CidTable,
    /// Read-only lookup cache: `ch -> Option<(orig_gid, width_1000, advance_em)>`.
    orig_cache: HashMap<char, Option<(u16, u16, f32)>>,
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
        let tag_letter = (b'A' + (tag_index % 26) as u8) as char;
        let pdf_name = format!(
            "PAPYR{tag_letter}+{}",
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
        })
    }

    /// Pure read-only lookup of `(orig_gid, width_1000, advance_em)` without allocating
    /// any subset GID or PDF CID (used by measurement so measuring never steals semantics).
    fn lookup_orig_glyph_readonly(&self, ch: char) -> Option<(u16, u16, f32)> {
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

    fn lookup_orig_glyph_cached(&mut self, ch: char) -> Option<(u16, u16, f32)> {
        if let Some(&cached) = self.orig_cache.get(&ch) {
            return cached;
        }
        let found = self.lookup_orig_glyph_readonly(ch);
        self.orig_cache.insert(ch, found);
        found
    }

    /// Look up the canonical `hmtx` advance (in font design units) for `orig_gid`.
    fn nominal_glyph_advance_units(&self, orig_gid: u16) -> i32 {
        ttf_parser::Face::parse(&self.raw_data, self.face_index)
            .ok()
            .and_then(|face| face.glyph_hor_advance(ttf_parser::GlyphId(orig_gid)))
            .map(i32::from)
            .unwrap_or_else(|| i32::from(self.units_per_em))
    }

    /// Emit a pre-shaped glyph `(orig_gid)` mapped to `unicode_text` using its canonical
    /// `hmtx` advance for `/W` (so kerned pair occurrences never freeze a narrowed `/W`
    /// width onto unkerned occurrences of the same CID). Returns `(cid, canonical_adv_units)`.
    fn emit_shaped_glyph(&mut self, orig_gid: u16, unicode: &str) -> io::Result<(u16, i32)> {
        let subset_gid = self.remapper.remap(orig_gid);
        let nominal_units = self.nominal_glyph_advance_units(orig_gid);
        let w_1000 = ((f64::from(nominal_units.max(0)) * 1000.0) / f64::from(self.units_per_em))
            .round()
            .clamp(0.0, 65535.0) as u16;
        let cid = self.cids.allocate(subset_gid, unicode, w_1000)?;
        Ok((cid, nominal_units))
    }

    /// True when every significant (non-joiner/non-variation-selector) scalar in `cluster`
    /// has a non-`.notdef` glyph in this font's cmap.
    fn covers_cluster_readonly(&self, cluster: &str) -> bool {
        let mut saw_sig = false;
        for ch in cluster.chars() {
            if is_cmap_ignorable(ch) {
                continue;
            }
            saw_sig = true;
            if self.lookup_orig_glyph_readonly(ch).is_none() {
                return false;
            }
        }
        saw_sig
    }

    /// Emit a zero-width invisible glyph (e.g. U+200B ZWSP) preserving its Unicode scalar
    /// in `/ToUnicode` without advancing the cursor or drawing a visible `.notdef` box.
    fn emit_zero_width_char(&mut self, ch: char) -> io::Result<(u16, f32)> {
        let subset_gid = if let Some((orig_gid, _, _)) = self.lookup_orig_glyph_cached(ch) {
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
    fn emit_missing_text(&mut self, text: &str) -> io::Result<(u16, f32)> {
        let cid = self.cids.allocate(0, text, self.notdef_w_1000)?;
        let adv_em = f32::from(self.notdef_w_1000) / 1000.0;
        Ok((cid, adv_em))
    }

    fn is_used(&self) -> bool {
        self.cids.referenced
    }
}

/// Format/joiner/variation-selector scalars that do not require an explicit cmap entry
/// of their own when checking whether a font covers a grapheme cluster.
fn is_cmap_ignorable(ch: char) -> bool {
    matches!(
        ch,
        '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FE0E}' | '\u{FE0F}' | '\u{FEFF}'
    )
}

fn cluster_wants_emoji_font(cluster: &str) -> bool {
    if cluster.contains('\u{FE0E}') {
        return false;
    }
    if cluster.contains('\u{FE0F}') || cluster.contains('\u{200D}') || cluster.contains('\u{20E3}')
    {
        return true;
    }
    cluster.chars().any(|c| {
        let u = c as u32;
        (0x1F1E6..=0x1F1FF).contains(&u) || (0x1F300..=0x1FAFF).contains(&u)
    })
}

fn cluster_has_combining_mark(cluster: &str) -> bool {
    cluster.chars().skip(1).any(|c| {
        matches!(
            c as u32,
            0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
        )
    })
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

fn is_embeddable_face(face: &ttf_parser::Face<'_>) -> bool {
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

fn cluster_primary_script(cluster: &str) -> Option<UniScript> {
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

#[derive(Clone)]
struct DbCandidate {
    id: fontdb::ID,
    weight: fontdb::Weight,
    style: fontdb::Style,
    is_emoji: bool,
    is_symbol: bool,
}

struct FontRegistry<'a> {
    db: &'a fontdb::Database,
    /// Deduplicated TrueType faces loaded from `fontdb`.
    fonts: Vec<LoadedFont>,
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
    fn new(db: &'a fontdb::Database) -> Option<Self> {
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
            // Last-resort scan for any embeddable TrueType face in the system DB.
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

    fn primary_index(&self, spec: FontSpec) -> usize {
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
    /// and actual TrueType cmap coverage. Returns `None` if no installed embeddable font
    /// covers the cluster.
    fn resolve_cluster_font(&mut self, cluster: &str, spec: FontSpec) -> Option<usize> {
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
        let wants_emoji = cluster_wants_emoji_font(cluster);
        let has_combining = cluster_has_combining_mark(cluster);
        let symbol_idx = self.slots.get(&FontSlot::Symbol).copied();
        let primary_idx = self.primary_index(spec);

        if !wants_emoji {
            if self.fonts[primary_idx].covers_cluster_readonly(cluster) {
                return Some(primary_idx);
            }
            if spec.bold
                && let Some(&sb_idx) = self.slots.get(&FontSlot::SansBold)
                && sb_idx != primary_idx
                && self.fonts[sb_idx].covers_cluster_readonly(cluster)
            {
                return Some(sb_idx);
            }
            for &idx in &self.fallback_chain {
                // Defer `Symbol` when resolving Latin/prose combining marks so dynamic
                // prose fonts with full GPOS mark stacking (e.g. Arial/Segoe UI) win first.
                if has_combining && symbol_idx == Some(idx) {
                    continue;
                }
                if idx != primary_idx && self.fonts[idx].covers_cluster_readonly(cluster) {
                    return Some(idx);
                }
            }
        }

        // Check already-loaded dynamic fallbacks (emoji first when emoji requested).
        for pass in 0..2 {
            let match_emoji = (pass == 0) == wants_emoji;
            for &idx in &self.dynamic_fallbacks {
                if self.font_is_emoji[idx] == match_emoji
                    && self.fonts[idx].covers_cluster_readonly(cluster)
                {
                    return Some(idx);
                }
            }
        }

        // Dynamic system `fontdb` scan: match weight/style & emoji suitability without
        // cloning bytes until an embeddable face actually covers the complete cluster.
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

        // Last resort: allow Symbol / static fallback fonts if no prose dynamic font covered it.
        self.fallback_chain
            .iter()
            .find(|&&idx| self.fonts[idx].covers_cluster_readonly(cluster))
            .copied()
    }

    /// Pure read-only measurement of a single character advance in em without allocating
    /// CIDs or mutating fonts.
    fn measure_char_advance(&self, ch: char, spec: FontSpec) -> f32 {
        if matches!(ch, '\u{200B}' | '\u{FEFF}') {
            return 0.0;
        }
        let primary_idx = self.primary_index(spec);
        if let Some((_, _, adv)) = self.fonts[primary_idx].lookup_orig_glyph_readonly(ch) {
            return adv;
        }
        if spec.bold
            && let Some(&sb_idx) = self.slots.get(&FontSlot::SansBold)
            && sb_idx != primary_idx
            && let Some((_, _, adv)) = self.fonts[sb_idx].lookup_orig_glyph_readonly(ch)
        {
            return adv;
        }
        for &idx in self
            .fallback_chain
            .iter()
            .chain(self.dynamic_fallbacks.iter())
        {
            if idx == primary_idx {
                continue;
            }
            if let Some((_, _, adv)) = self.fonts[idx].lookup_orig_glyph_readonly(ch) {
                return adv;
            }
        }
        f32::from(self.fonts[primary_idx].notdef_w_1000) / 1000.0
    }
}

/// Write a genuine native vector PDF 1.4 document with subsetted TrueType CIDFonts,
/// `/ToUnicode` CMaps, vector graphics, and locally embedded PNG XObjects.
///
/// Returns `Ok(true)` if written natively, or `Ok(false)` if no embeddable TrueType
/// font was available (allowing the caller to fall back cleanly to the raster path).
#[allow(clippy::too_many_arguments)]
pub(super) fn write_native_pdf<F>(
    pages: &[Vec<PdfOp>],
    page_size: PageSize,
    title: &str,
    target: &Path,
    fontdb: &fontdb::Database,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> io::Result<bool>
where
    F: FnMut(usize, usize),
{
    let Some(mut fonts) = FontRegistry::new(fontdb) else {
        return Ok(false);
    };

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
        images: Vec<(String, usize)>,
        fonts: Vec<usize>,
    }

    // Deduplicated embedded PNG images: `(crc32, byte_len) -> (im_name, obj_id)`.
    let mut image_cache: HashMap<(u32, usize), (String, usize)> = HashMap::new();
    let mut page_entries: Vec<NativePageEntry> = Vec::with_capacity(pages.len());

    let total_pages = pages.len();
    for (page_idx, ops) in pages.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "export canceled",
            ));
        }

        let mut stream = String::with_capacity(8192);
        let mut page_images: Vec<(String, usize)> = Vec::new();
        let mut page_fonts: Vec<usize> = Vec::new();
        let page_h = page_size.height;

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
                    let im_name =
                        embed_png_xobject(&mut pdf, &mut image_cache, &mut page_images, png_bytes)?;
                    let py = page_h - y - height;
                    stream.push_str(&format!(
                        "q {width:.2} 0 0 {height:.2} {x:.2} {py:.2} cm /{im_name} Do Q\n"
                    ));
                }
                PdfOp::TextLine {
                    x,
                    baseline,
                    base,
                    rgb,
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
                                    &mut page_images,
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
                            LineSegment::Text { .. } => {
                                let start_idx = idx;
                                while idx < segments.len()
                                    && matches!(segments[idx], LineSegment::Text { .. })
                                {
                                    idx += 1;
                                }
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
                                )?;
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
                    let measured_w = measure_text_run_width(&fonts, text, *font);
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
        if pdf.written as usize > MAX_PDF_BYTES {
            return Err(invalid_input("PDF output exceeds the size limit"));
        }
        page_entries.push(NativePageEntry {
            content_id,
            images: page_images,
            fonts: page_fonts,
        });
        on_progress(page_idx + 1, total_pages);
    }

    if cancel.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "export canceled",
        ));
    }

    // Pass 2: Subset and write every font face actually referenced across all pages.
    let mut font_obj_ids: HashMap<usize, usize> = HashMap::new();
    for (font_idx, font) in fonts.fonts.iter().enumerate() {
        if !font.is_used() {
            continue;
        }
        let type0_id = write_subsetted_cid_font(&mut pdf, font)?;
        font_obj_ids.insert(font_idx, type0_id);
        if pdf.written as usize > MAX_PDF_BYTES {
            return Err(invalid_input("PDF output exceeds the size limit"));
        }
    }

    // Pass 3: Write Page objects referencing their Font and XObject resources.
    let mut page_ids = Vec::with_capacity(page_entries.len());
    let page_w = page_size.width;
    let page_h = page_size.height;
    for NativePageEntry {
        content_id,
        images: page_images,
        fonts: page_fonts,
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
        if !page_images.is_empty() {
            resources.push_str(" /XObject <<");
            for (name, obj_id) in page_images {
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

    pdf.finish_and_commit(temp_path, target)?;
    Ok(true)
}

fn rgb_f32(rgb: [u8; 3]) -> (f32, f32, f32) {
    (
        f32::from(rgb[0]) / 255.0,
        f32::from(rgb[1]) / 255.0,
        f32::from(rgb[2]) / 255.0,
    )
}

fn measure_text_run_width(fonts: &FontRegistry<'_>, text: &str, spec: FontSpec) -> f32 {
    let mut total = 0.0f32;
    for ch in text.chars() {
        if ch == '\u{FEFF}' || (ch.is_control() && ch != '\t') {
            continue;
        }
        let adv_em = if ch == '\t' {
            fonts.measure_char_advance(' ', spec) * 4.0
        } else {
            fonts.measure_char_advance(ch, spec)
        };
        total += adv_em * spec.size;
    }
    total
}

fn encode_utf16be_hex_with_bom(text: &str) -> String {
    let mut out = String::with_capacity(4 + text.len() * 4);
    out.push_str("FEFF");
    for unit in text.encode_utf16() {
        out.push_str(&format!("{unit:04X}"));
    }
    out
}

/// Emit a contiguous sequence of `LineSegment::Text` with full UAX #9 Bidi reordering
/// across segment boundaries, complete-grapheme-cluster font fallback, and `rustybuzz`
/// OpenType shaping (`GSUB`/`GPOS`).
#[allow(clippy::too_many_arguments)]
fn emit_styled_text_span(
    stream: &mut String,
    fonts: &mut FontRegistry<'_>,
    page_fonts: &mut Vec<usize>,
    segments: &[LineSegment],
    start_x: f32,
    baseline: f32,
    page_h: f32,
    base: FontSpec,
    default_rgb: [u8; 3],
) -> io::Result<f32> {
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

    let bidi = BidiInfo::new(&full_text, None);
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
                let run_rgb = if let Some(hex) = style.color {
                    parse_hex_rgb(hex)
                } else if style.highlight {
                    parse_hex_rgb("#854D0E")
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
                let mut piece_buf = String::new();
                let adv = emit_shaped_run(
                    &mut piece_buf,
                    fonts,
                    page_fonts,
                    &full_text[piece_range],
                    piece_start_x,
                    page_h - eff_baseline,
                    spec,
                    run_rgb,
                    is_rtl,
                    true,
                )?;
                cursor_x += adv;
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
fn emit_text_run(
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
                true,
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

/// Partition `text` by complete grapheme clusters, group consecutive clusters sharing a
/// resolved font and compatible Unicode script, shape each homogeneous run with `rustybuzz`,
/// and emit PDF text operators with exact glyph offsets and scoped `/ActualText`.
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
    allow_actual_text: bool,
) -> io::Result<f32> {
    let primary_idx = fonts.primary_index(spec);
    let mut chunks: Vec<ResolvedCluster> = Vec::new();
    for g in text.graphemes(true) {
        if g == "\u{FEFF}" {
            continue;
        }
        if g == "\t" {
            chunks.push(ResolvedCluster::Tab);
            continue;
        }
        if g == "\u{200B}" {
            chunks.push(ResolvedCluster::ZeroWidth('\u{200B}'));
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

    if chunks.is_empty() {
        return Ok(0.0);
    }

    // Inside an RTL run, distinct font chunks lay out visually right-to-left while we
    // record each chunk's logical order index so emission preserves logical reading order.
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
            ResolvedCluster::Missing {
                font_idx,
                text: missing,
            } => {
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
                    allow_actual_text,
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
/// cluster-scoped `/ActualText` whenever a cluster expands to multiple glyphs or is RTL.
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
    allow_actual_text: bool,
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

    // Let `rustybuzz` perform native UAX #9 Rule L4 mirroring for RTL runs (never double-mirror).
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

    // Group shaped glyphs by HarfBuzz cluster index.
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

    // Simple neutral-only RTL runs (single-glyph zero-offset clusters such as `" ("`
    // between digits and parenthesized Latin in an RTL paragraph) are NOT reversed back
    // to logical order by PDF extractors (unlike strong Arabic/Hebrew letters). Emit
    // their positioned clusters in logical order while keeping each cluster at its exact
    // UAX #9 visual X coordinate.
    let is_simple_neutral_rtl = is_rtl
        && groups.len() > 1
        && groups.iter().all(|g| {
            g.end_glyph - g.start_glyph == 1
                && positions[g.start_glyph].x_offset == 0
                && positions[g.start_glyph].y_offset == 0
        })
        && !run_text.chars().any(|c| {
            matches!(
                unicode_bidi::bidi_class(c),
                unicode_bidi::BidiClass::R | unicode_bidi::BidiClass::AL
            )
        });
    if is_simple_neutral_rtl {
        let mut positioned: Vec<(f32, ShapedGroup<'_>)> = Vec::with_capacity(groups.len());
        let mut vx = start_x;
        for group in groups {
            let gx = vx;
            vx += (positions[group.start_glyph].x_advance as f32) * scale;
            positioned.push((gx, group));
        }
        // Visual order in RTL is reverse of logical order -> reverse back to emit logically.
        positioned.reverse();
        for (gx, group) in positioned {
            let k = group.start_glyph;
            let gid = infos[k].glyph_id as u16;
            let (cid, _) = font.emit_shaped_glyph(gid, group.text)?;
            write_cid_run_bt(
                stream,
                font_idx,
                spec.size,
                rgb,
                faux_bold,
                faux_italic,
                gx,
                pdf_baseline_y,
                &[cid],
            );
        }
        return Ok(vx - start_x);
    }

    // Do NOT wrap RTL visual runs in `/ActualText`: PDF readers (MuPDF, pypdf) already
    // apply UAX #9 reversal to RTL `/ToUnicode` glyphs, so adding logical `/ActualText`
    // would double-reverse RTL text. Multi-glyph LTR clusters (combining marks, Indic
    // matras, decomposed emoji) DO use cluster-scoped `/ActualText` INSIDE `BT ... ET`
    // right after `Tm` so baseline Y is established before `BDC`.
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
            // In RTL runs, a single ligature glyph (e.g. mandatory Arabic Lam-Alef `لا`)
            // is reversed by PDF readers along with its surrounding RTL glyphs, so store
            // its `/ToUnicode` scalars in visual order (reversed) to roundtrip cleanly.
            let rev_storage: String;
            let to_unicode_str = if is_rtl && group.text.chars().count() > 1 {
                rev_storage = group.text.chars().rev().collect();
                rev_storage.as_str()
            } else {
                group.text
            };
            let (cid, nominal_units) = font.emit_shaped_glyph(gid, to_unicode_str)?;
            if simple_batch.is_empty() {
                simple_batch_x = cursor_x;
            }
            simple_batch.push(cid);
            cursor_x += (adv_units as f32) * scale;
            // If GPOS kerning adjusted `x_advance` away from the canonical `hmtx` `/W`
            // width, flush the batch so the next glyph starts at the exact kerned X.
            if adv_units != nominal_units {
                flush_simple(stream, &mut simple_batch, simple_batch_x);
            }
            continue;
        }

        // Multi-glyph cluster (combining marks, Indic matra reordering, decomposed emoji)
        // or glyph with non-zero GPOS (x_offset, y_offset).
        flush_simple(stream, &mut simple_batch, simple_batch_x);
        let wrap_cluster_actual = !is_rtl && allow_actual_text && glyph_count > 1;
        let glyph_texts = split_text_across_glyphs(group.text, glyph_count);

        // Precompute exact visual `(gx, gy, gid)` for every glyph in the cluster.
        let mut cluster_glyphs: Vec<(f32, f32, u16)> = Vec::with_capacity(glyph_count);
        for k in group.start_glyph..group.end_glyph {
            let pos = positions[k];
            let gx = cursor_x + (pos.x_offset as f32) * scale;
            let gy = pdf_baseline_y + (pos.y_offset as f32) * scale;
            cluster_glyphs.push((gx, gy, infos[k].glyph_id as u16));
            cursor_x += (pos.x_advance as f32) * scale;
        }
        // Inside an RTL multi-glyph cluster (e.g. Arabic/Hebrew `بَ` = `[mark, base]` in
        // `rustybuzz` visual order), emit glyphs in logical `[base, mark]` order at their
        // exact visual `(gx, gy)` positions so every reader extracts `base + mark`.
        if is_rtl && cluster_glyphs.len() > 1 {
            cluster_glyphs.reverse();
        }

        stream.push_str("BT ");
        stream.push_str(&format!("/F{font_idx} {:.2} Tf ", spec.size));
        stream.push_str(&format!("{r:.4} {g_col:.4} {b:.4} rg "));
        if faux_bold {
            let sw = (spec.size * 0.026).max(0.2);
            stream.push_str(&format!("2 Tr {sw:.3} w {r:.4} {g_col:.4} {b:.4} RG "));
        }
        // Establish line baseline `Tm` before opening `BDC /ActualText` so every PDF
        // extractor associates the cluster with the current line's Y coordinate.
        let (gx0, gy0, _) = cluster_glyphs[0];
        stream.push_str(&format!("1 0 {slant} 1 {gx0:.2} {gy0:.2} Tm "));
        if wrap_cluster_actual {
            let hex = encode_utf16be_hex_with_bom(group.text);
            stream.push_str(&format!("/Span << /ActualText <{hex}> >> BDC "));
        }

        for (local_idx, (gx, gy, gid)) in cluster_glyphs.into_iter().enumerate() {
            let raw_u = glyph_texts.get(local_idx).copied().unwrap_or("");
            let rev_u: String;
            let unicode_for_glyph = if is_rtl && raw_u.chars().count() > 1 {
                rev_u = raw_u.chars().rev().collect();
                rev_u.as_str()
            } else {
                raw_u
            };
            let (cid, _) = font.emit_shaped_glyph(gid, unicode_for_glyph)?;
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

fn write_subsetted_cid_font(pdf: &mut RawPdfWriter, font: &LoadedFont) -> io::Result<usize> {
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
    let cmap = build_tounicode_cmap(&font.cids.to_unicode);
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

fn build_cid_widths_array(widths: &BTreeMap<u16, u16>) -> String {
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

fn build_tounicode_cmap(map: &BTreeMap<u16, String>) -> String {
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

fn zlib_compress(data: &[u8]) -> io::Result<Vec<u8>> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data)?;
    enc.finish()
}

struct RawPdfWriter {
    writer: Option<BufWriter<File>>,
    written: u64,
    offsets: Vec<u64>,
}

impl RawPdfWriter {
    fn new(file: File) -> Self {
        Self {
            writer: Some(BufWriter::with_capacity(64 * 1024, file)),
            written: 0,
            offsets: vec![0; 3], // 1: Catalog, 2: Pages, 3: Info
        }
    }

    fn alloc_id(&mut self) -> usize {
        self.offsets.push(0);
        self.offsets.len()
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
        self.write_bytes(format!("{id} 0 obj\n").as_bytes())?;
        self.write_bytes(body)?;
        self.write_bytes(b"\nendobj\n")
    }

    fn write_stream_object(&mut self, id: usize, dict: &str, data: &[u8]) -> io::Result<()> {
        if self.offsets.len() < id {
            self.offsets.resize(id, 0);
        }
        self.offsets[id - 1] = self.written;
        self.write_bytes(format!("{id} 0 obj\n{dict}\nstream\n").as_bytes())?;
        self.write_bytes(data)?;
        self.write_bytes(b"\nendstream\nendobj\n")
    }

    fn finish_and_commit(mut self, temp_path: tempfile::TempPath, target: &Path) -> io::Result<()> {
        let xref_offset = self.written;
        let count = self.offsets.len();
        self.write_bytes(format!("xref\n0 {}\n0000000000 65535 f \n", count + 1).as_bytes())?;
        for idx in 0..count {
            self.write_bytes(format!("{:010} 00000 n \n", self.offsets[idx]).as_bytes())?;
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
        temp_path.persist_noclobber(target).map_err(|e| e.error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::text::system_fontdb;

    #[test]
    fn cid_table_separates_homoglyphs_sharing_one_subset_gid_in_both_orders() {
        for order in [
            ["\u{00B7}", "\u{2219}", "\u{2022}"],
            ["\u{2022}", "\u{2219}", "\u{00B7}"],
        ] {
            let mut tbl = CidTable::new(500);
            assert!(tbl.is_identity());
            assert!(!tbl.referenced);

            // Three distinct Unicode scalars all share subset GID 7.
            let c1 = tbl.allocate(7, order[0], 333).unwrap();
            let c2 = tbl.allocate(7, order[1], 333).unwrap();
            let c3 = tbl.allocate(7, order[2], 333).unwrap();
            // Repeated allocation reuses the exact same CID.
            assert_eq!(tbl.allocate(7, order[1], 333).unwrap(), c2);
            // Non-BMP scalar and multi-scalar combining cluster also get distinct CIDs.
            let c_bmp2 = tbl.allocate(12, "𠮷", 1000).unwrap();
            let c_comb = tbl.allocate(15, "e\u{0301}", 550).unwrap();

            assert_eq!((c1, c2, c3, c_bmp2, c_comb), (1, 2, 3, 4, 5));
            assert!(!tbl.is_identity());

            // Explicit 2-byte big-endian CIDToGIDMap maps CIDs 1, 2, 3 all to subset GID 7.
            let be = tbl.cid_to_gid_be_bytes();
            assert_eq!(be.len(), 6 * 2);
            let mapped: Vec<u16> = be
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_be_bytes(*b))
                .collect();
            assert_eq!(mapped, vec![0, 7, 7, 7, 12, 15]);

            // Widths are indexed strictly by CID.
            let widths = tbl.widths_map();
            assert_eq!(widths.get(&0), Some(&500));
            assert_eq!(widths.get(&1), Some(&333));
            assert_eq!(widths.get(&2), Some(&333));
            assert_eq!(widths.get(&3), Some(&333));
            assert_eq!(widths.get(&4), Some(&1000));
            assert_eq!(widths.get(&5), Some(&550));

            // ToUnicode CMap preserves exact UTF-16BE sequences including surrogate pairs & combining marks.
            let cmap = build_tounicode_cmap(&tbl.to_unicode);
            let hex = |s: &str| {
                s.encode_utf16()
                    .map(|u| format!("{u:04X}"))
                    .collect::<String>()
            };
            assert!(cmap.contains(&format!("<0001> <{}>", hex(order[0]))));
            assert!(cmap.contains(&format!("<0002> <{}>", hex(order[1]))));
            assert!(cmap.contains(&format!("<0003> <{}>", hex(order[2]))));
            assert!(cmap.contains("<0004> <D842DFB7>")); // U+20BB7 𠮷
            assert!(cmap.contains("<0005> <00650301>")); // e + U+0301
        }
    }

    #[test]
    fn cid_table_rejects_overflow_without_wrapping() {
        let mut tbl = CidTable::new(500);
        // Fast-forward table to max capacity (65535 entries: CIDs 0..=65534).
        tbl.cid_to_gid.resize(usize::from(u16::MAX), 1);
        tbl.cid_widths_1000.resize(usize::from(u16::MAX), 500);
        let err = tbl.allocate(2, "X", 500).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn readonly_measurement_does_not_mutate_cid_table_or_mark_font_used() {
        let db = system_fontdb();
        let Some(fonts) = FontRegistry::new(&db) else {
            return;
        };
        let spec = FontSpec {
            size: 10.5,
            bold: false,
            italic: false,
            mono: false,
            serif: false,
        };
        let w = measure_text_run_width(&fonts, "A·B∙C 123", spec);
        assert!(w > 10.0);
        assert!(
            fonts
                .fonts
                .iter()
                .all(|f| !f.is_used() && f.cids.cid_to_gid.len() == 1),
            "measurement must never allocate CIDs or mark fonts used"
        );
    }

    #[test]
    fn zero_glyph_single_char_page_declares_font_resource_and_preserves_tounicode() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("pua-single.pdf");
        // U+10FFFD is a non-character / unmapped code point guaranteed missing in system fonts.
        crate::pdf::export("\u{10FFFD}", None, &target).expect("export single unmapped char");
        let bytes = std::fs::read(&target).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        // The page's `/Resources` must declare `/Font << /F0 ... >>` whenever `/F0` is drawn.
        assert!(
            text.contains("/Font << /F0 "),
            "unmapped single-char page must still declare its referenced font resource"
        );
        assert!(text.contains("/Subtype /Type0"));
        assert!(text.contains("/ToUnicode "));
    }

    #[test]
    fn dynamic_fallback_finds_installed_fonts_and_preserves_truly_missing_clusters() {
        let db = system_fontdb();
        let Some(mut fonts) = FontRegistry::new(&db) else {
            return;
        };
        let spec = FontSpec {
            size: 10.5,
            bold: false,
            italic: false,
            mono: false,
            serif: false,
        };
        // Truly unmapped Unicode non-character must return None (never bogusly mapped).
        assert_eq!(fonts.resolve_cluster_font("\u{10FFFD}", spec), None);

        // If any embeddable TrueType face in the host fontdb covers a probe cluster
        // (e.g. CJK Ext-B `𠮷`, Arabic `ع`, Devanagari `क`, Thai `ภ`, Emoji `🥰`),
        // dynamic fallback MUST resolve to a font that genuinely covers it.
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
                    fonts.fonts[idx].covers_cluster_readonly(cluster),
                    "resolved font for {cluster:?} must actually cover the cluster"
                );
            }
        }
    }
}
