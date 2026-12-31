//! TrueType font discovery, complete-grapheme dynamic fallback, subsetting, and
//! PDF Type0/CIDFontType2 serialization.

use std::collections::{BTreeMap, HashMap};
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
use crate::render_snapshot::{ExportDiagnostic, ExportDiagnosticSeverity, FrozenFontAsset};

/// Frozen font binding configuration injected into [`FontRegistry`] so PDF text
/// measurement, shaping, and CID subsetting bind directly to verified M1 bundled
/// font assets (by asset ID, `bytes`, `face_index`, `postscript`, and `sha256`)
/// ahead of any host system font sharing the same family name.
#[derive(Clone, Debug, Default)]
pub(in crate::pdf) struct PdfFontBinding {
    pub(in crate::pdf) bundled_assets: Vec<FrozenFontAsset>,
    pub(in crate::pdf) body_asset_ids: Vec<String>,
    pub(in crate::pdf) body_families: Vec<String>,
    pub(in crate::pdf) code_asset_ids: Vec<String>,
    pub(in crate::pdf) code_families: Vec<String>,
    pub(in crate::pdf) strict_fonts: bool,
}

impl PdfFontBinding {
    pub(in crate::pdf) fn from_export_context(ctx: &crate::render_snapshot::ExportContext) -> Self {
        if matches!(
            ctx.presentation.style,
            crate::render_snapshot::ExportStyleMode::ExistingPreset { .. }
        ) {
            return Self {
                strict_fonts: ctx.presentation.strict_fonts,
                ..Self::default()
            };
        }
        Self {
            bundled_assets: ctx.fonts.assets.clone(),
            body_asset_ids: ctx.theme.body_role.face_ids.clone(),
            body_families: ctx.theme.body_role.families.clone(),
            code_asset_ids: ctx.theme.code_role.face_ids.clone(),
            code_families: ctx.theme.code_role.families.clone(),
            strict_fonts: ctx.presentation.strict_fonts,
        }
    }
}

/// Embedding & licensing audit result for a single font face (`fsType`, TrueType `glyf`, OFL).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::pdf) struct FontEmbeddingCheck {
    pub(in crate::pdf) family: String,
    pub(in crate::pdf) postscript: String,
    pub(in crate::pdf) embeddable: bool,
    pub(in crate::pdf) reason: Option<String>,
}

/// Audit a single TrueType face for PDF `/CIDFontType2` embedding eligibility
/// (`glyf` outlines + `fsType` subsetting/outline/restricted checks) plus optional
/// license verification when loaded from a bundled [`FrozenFontAsset`].
pub(in crate::pdf) fn audit_font_embedding(
    bytes: &[u8],
    face_index: u32,
    license_path: Option<&str>,
    require_known_license: bool,
) -> FontEmbeddingCheck {
    let Ok(face) = ttf_parser::Face::parse(bytes, face_index) else {
        return FontEmbeddingCheck {
            family: String::new(),
            postscript: String::new(),
            embeddable: false,
            reason: Some("invalid TrueType face data".to_owned()),
        };
    };
    let family = face
        .names()
        .into_iter()
        .find(|n| n.name_id == ttf_parser::name_id::FAMILY && n.is_unicode())
        .and_then(|n| n.to_string())
        .unwrap_or_default();
    let postscript = face
        .names()
        .into_iter()
        .find(|n| n.name_id == ttf_parser::name_id::POST_SCRIPT_NAME && n.is_unicode())
        .and_then(|n| n.to_string())
        .unwrap_or_default();

    if face.tables().glyf.is_none() {
        return FontEmbeddingCheck {
            family,
            postscript,
            embeddable: false,
            reason: Some(
                "missing TrueType glyf table (CFF/OTF not embeddable as CIDFontType2)".to_owned(),
            ),
        };
    }
    if matches!(
        face.permissions(),
        Some(ttf_parser::Permissions::Restricted)
    ) {
        return FontEmbeddingCheck {
            family,
            postscript,
            embeddable: false,
            reason: Some("OS/2 fsType prohibits embedding (Restricted License)".to_owned()),
        };
    }
    if !face.is_subsetting_allowed() {
        return FontEmbeddingCheck {
            family,
            postscript,
            embeddable: false,
            reason: Some(
                "OS/2 fsType prohibits font subsetting (No Subsetting bit set)".to_owned(),
            ),
        };
    }
    if !face.is_outline_embedding_allowed() {
        return FontEmbeddingCheck {
            family,
            postscript,
            embeddable: false,
            reason: Some("OS/2 fsType restricts font to bitmap-only embedding".to_owned()),
        };
    }
    if require_known_license {
        let verified = license_path
            .and_then(crate::export::assets::verified_ofl_license)
            .is_some();
        if !verified {
            return FontEmbeddingCheck {
                family,
                postscript,
                embeddable: false,
                reason: Some(format!(
                    "unknown or unverified font license ({})",
                    license_path.unwrap_or("none")
                )),
            };
        }
    }
    FontEmbeddingCheck {
        family,
        postscript,
        embeddable: true,
        reason: None,
    }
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

pub(super) struct LoadedFont {
    pub(super) raw_data: Vec<u8>,
    pub(super) face_index: u32,
    pub(super) family_name: String,
    pub(super) postscript_name: String,
    pub(super) bundled_asset_id: Option<String>,
    pub(super) pdf_name: String,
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
    fn from_bytes(
        raw_data: Vec<u8>,
        face_index: u32,
        tag_index: usize,
        bundled_meta: Option<&FrozenFontAsset>,
    ) -> Option<Self> {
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
        let family_name = bundled_meta
            .filter(|m| !m.family.is_empty())
            .map(|m| m.family.clone())
            .or_else(|| {
                face.names()
                    .into_iter()
                    .find(|n| n.name_id == ttf_parser::name_id::FAMILY && n.is_unicode())
                    .and_then(|n| n.to_string())
            })
            .unwrap_or_else(|| format!("PapyrusFont{tag_index}"));
        let raw_ps = bundled_meta
            .filter(|m| !m.postscript.is_empty())
            .map(|m| m.postscript.clone())
            .or_else(|| {
                face.names()
                    .into_iter()
                    .find(|n| n.name_id == ttf_parser::name_id::POST_SCRIPT_NAME && n.is_unicode())
                    .and_then(|n| n.to_string())
            })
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
        // Bundled JetBrains Mono Bold declares OS/2 weight 558 (`jb.bold`); treat
        // bundled weights >= 550 as native bold so shaping never double-strokes it.
        let is_bold = face.is_bold()
            || bundled_meta.is_some_and(|m| m.weight >= 550 || m.id.ends_with(".bold"));
        let is_italic = face.is_italic() || bundled_meta.is_some_and(|m| m.italic);

        Some(Self {
            raw_data,
            face_index,
            family_name,
            postscript_name: raw_ps,
            bundled_asset_id: bundled_meta.map(|m| m.id.clone()),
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
    binding: PdfFontBinding,
    /// Deduplicated TrueType faces loaded from bundled assets and `fontdb`.
    pub(super) fonts: Vec<LoadedFont>,
    /// Whether `fonts[i]` is an emoji-oriented face (e.g. Segoe UI Emoji).
    font_is_emoji: Vec<bool>,
    /// `(fontdb::ID) -> index in self.fonts`.
    by_db_id: HashMap<fontdb::ID, usize>,
    /// `asset_id -> index in self.fonts` for directly bound verified bundled assets.
    by_bundled_id: HashMap<String, usize>,
    /// Resolved `FontSlot -> index in self.fonts`.
    slots: HashMap<FontSlot, usize>,
    /// Ordered static fallback indices for missing glyphs (bundled body -> CJK -> Symbol).
    fallback_chain: Vec<usize>,
    /// System faces dynamically discovered from `fontdb` during this export.
    dynamic_fallbacks: Vec<usize>,
    /// Pre-filtered list of candidate faces in `fontdb` (excluding decorative dingbats).
    db_candidates: Vec<DbCandidate>,
    /// Cache: `(cluster_string, style_key) -> Option<font_idx>`.
    cluster_cache: HashMap<(String, u8), Option<usize>>,
    /// Per-family / per-asset diagnostics collected during binding & emission.
    pub(in crate::pdf) diagnostics: Vec<ExportDiagnostic>,
    /// Unmapped clusters recorded per primary family name during emission.
    pub(in crate::pdf) missing_clusters: BTreeMap<String, Vec<String>>,
    /// Bundled assets rejected due to `fsType`, outline type, or unverified license.
    pub(in crate::pdf) restricted_assets: Vec<String>,
}

impl<'a> FontRegistry<'a> {
    #[cfg(test)]
    pub(super) fn new_borrowed(db: &'a fontdb::Database) -> Option<Self> {
        Self::new_inner(FontDbRef::Borrowed(db), PdfFontBinding::default())
    }

    pub(super) fn new_borrowed_with_binding(
        db: &'a fontdb::Database,
        binding: PdfFontBinding,
    ) -> Option<Self> {
        Self::new_inner(FontDbRef::Borrowed(db), binding)
    }

    pub(in crate::pdf) fn new_owned_with_binding(
        db: Arc<fontdb::Database>,
        binding: PdfFontBinding,
    ) -> Option<FontRegistry<'static>> {
        FontRegistry::new_inner(FontDbRef::Owned(db), binding)
    }

    fn new_inner(db: FontDbRef<'a>, binding: PdfFontBinding) -> Option<Self> {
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
            binding,
            fonts: Vec::new(),
            font_is_emoji: Vec::new(),
            by_db_id: HashMap::new(),
            by_bundled_id: HashMap::new(),
            slots: HashMap::new(),
            fallback_chain: Vec::new(),
            dynamic_fallbacks: Vec::new(),
            db_candidates,
            cluster_cache: HashMap::new(),
            diagnostics: Vec::new(),
            missing_clusters: BTreeMap::new(),
            restricted_assets: Vec::new(),
        };

        // Pass 0: Load & audit every verified bundled font asset DIRECTLY by its frozen
        // bytes + face_index + PostScript metadata BEFORE consulting any system font name.
        let bundled = reg.binding.bundled_assets.clone();
        for asset in &bundled {
            reg.load_bundled_asset(asset);
        }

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

    fn load_bundled_asset(&mut self, asset: &FrozenFontAsset) -> Option<usize> {
        if let Some(&idx) = self.by_bundled_id.get(&asset.id) {
            return Some(idx);
        }
        let audit = audit_font_embedding(
            &asset.bytes,
            asset.face_index,
            asset.license_path.as_deref(),
            true,
        );
        if !audit.embeddable {
            let reason = audit
                .reason
                .unwrap_or_else(|| "not embeddable in PDF".to_owned());
            self.restricted_assets.push(asset.id.clone());
            self.diagnostics.push(ExportDiagnostic {
                code: "pdf_font_embedding_restricted",
                severity: if self.binding.strict_fonts {
                    ExportDiagnosticSeverity::Error
                } else {
                    ExportDiagnosticSeverity::Warning
                },
                message: format!(
                    "字体资产 `{}` ({}) 无法嵌入 PDF：{}",
                    asset.id,
                    if !asset.family.is_empty() {
                        asset.family.as_str()
                    } else {
                        audit.family.as_str()
                    },
                    reason
                ),
            });
            return None;
        }
        let loaded = LoadedFont::from_bytes(
            asset.bytes.as_ref().clone(),
            asset.face_index,
            self.fonts.len(),
            Some(asset),
        )?;
        let idx = self.fonts.len();
        self.fonts.push(loaded);
        self.font_is_emoji.push(false);
        self.by_bundled_id.insert(asset.id.clone(), idx);
        Some(idx)
    }

    fn resolve_bundled_for_slot(&self, slot: FontSlot) -> Option<usize> {
        if self.by_bundled_id.is_empty() {
            return None;
        }
        match slot {
            FontSlot::SansRegular | FontSlot::SerifRegular => {
                for id in &self.binding.body_asset_ids {
                    if let Some(&idx) = self.by_bundled_id.get(id) {
                        return Some(idx);
                    }
                }
                self.by_bundled_id.get("wenkai.regular").copied()
            }
            FontSlot::SansBold | FontSlot::SerifBold => {
                // Prefer a dedicated bold bundled body face if present; otherwise keep
                // the bundled body face so Vellum headings/bold stay in WenKai (with
                // controlled faux-bold) rather than jumping to an unrelated system font.
                for id in &self.binding.body_asset_ids {
                    if let Some(&idx) = self.by_bundled_id.get(id)
                        && self.fonts[idx].is_bold
                    {
                        return Some(idx);
                    }
                }
                for id in &self.binding.body_asset_ids {
                    if let Some(&idx) = self.by_bundled_id.get(id) {
                        return Some(idx);
                    }
                }
                self.by_bundled_id.get("wenkai.regular").copied()
            }
            FontSlot::MonoRegular => {
                for id in &self.binding.code_asset_ids {
                    if let Some(&idx) = self.by_bundled_id.get(id)
                        && !self.fonts[idx].is_bold
                        && !self.fonts[idx].is_italic
                    {
                        return Some(idx);
                    }
                }
                self.by_bundled_id.get("jb.regular").copied()
            }
            FontSlot::MonoBold => {
                for id in &self.binding.code_asset_ids {
                    if let Some(&idx) = self.by_bundled_id.get(id)
                        && self.fonts[idx].is_bold
                    {
                        return Some(idx);
                    }
                }
                self.by_bundled_id
                    .get("jb.bold")
                    .or_else(|| self.by_bundled_id.get("jb.regular"))
                    .copied()
            }
            FontSlot::MonoItalic => {
                for id in &self.binding.code_asset_ids {
                    if let Some(&idx) = self.by_bundled_id.get(id)
                        && self.fonts[idx].is_italic
                    {
                        return Some(idx);
                    }
                }
                self.by_bundled_id
                    .get("jb.italic")
                    .or_else(|| self.by_bundled_id.get("jb.regular"))
                    .copied()
            }
            FontSlot::Symbol => None,
        }
    }

    fn resolve_slot(&mut self, slot: FontSlot) -> Option<usize> {
        // 1. Verified bundled assets from `ExportContext.fonts` ALWAYS win over system names.
        if let Some(idx) = self.resolve_bundled_for_slot(slot) {
            return Some(idx);
        }

        // 2. Theme-specified family candidates from `ExportThemeSnapshot` (in order).
        let (default_families, weight, style) = slot.query_candidates();
        let theme_families: Vec<String> = match slot {
            FontSlot::MonoRegular | FontSlot::MonoBold | FontSlot::MonoItalic => {
                self.binding.code_families.clone()
            }
            FontSlot::SansRegular
            | FontSlot::SansBold
            | FontSlot::SerifRegular
            | FontSlot::SerifBold => self.binding.body_families.clone(),
            FontSlot::Symbol => Vec::new(),
        };
        for family in &theme_families {
            let query = fontdb::Query {
                families: &[fontdb::Family::Name(family.as_str())],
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

        // 3. Built-in CJK / Latin system candidate chain (preserves Technical & Classic).
        for &family in default_families {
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

    /// Record a missing/unmapped grapheme cluster during emission so callers receive
    /// structured per-family diagnostics and strict mode can abort before commit.
    pub(super) fn record_missing_cluster(&mut self, font_idx: usize, cluster: &str) {
        let fam = self
            .fonts
            .get(font_idx)
            .map(|f| f.family_name.clone())
            .unwrap_or_else(|| "default".to_owned());
        let entry = self.missing_clusters.entry(fam).or_default();
        if entry.len() < 32 && !entry.iter().any(|existing| existing == cluster) {
            entry.push(cluster.to_owned());
        }
    }

    /// Validate embedding restrictions and missing glyphs against strict policy.
    pub(in crate::pdf) fn validate_strict_policy(&self) -> io::Result<()> {
        if !self.binding.strict_fonts {
            return Ok(());
        }
        if !self.restricted_assets.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "严格字体模式中止 PDF 导出：字体嵌入权限或授权校验失败 [{}]",
                    self.restricted_assets.join(", ")
                ),
            ));
        }
        if !self.missing_clusters.is_empty() {
            let summary: Vec<String> = self
                .missing_clusters
                .iter()
                .map(|(fam, chars)| format!("{fam}: {}", chars.join("")))
                .collect();
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "严格字体模式中止 PDF 导出：存在无法映射字形的字符 [{}]",
                    summary.join("; ")
                ),
            ));
        }
        Ok(())
    }

    /// Collect all per-family binding, embedding, and missing-glyph diagnostics.
    pub(in crate::pdf) fn collect_diagnostics(&self) -> Vec<ExportDiagnostic> {
        let mut out = self.diagnostics.clone();
        for (family, clusters) in &self.missing_clusters {
            out.push(ExportDiagnostic {
                code: "pdf_missing_glyphs",
                severity: if self.binding.strict_fonts {
                    ExportDiagnosticSeverity::Error
                } else {
                    ExportDiagnosticSeverity::Warning
                },
                message: format!(
                    "PDF 字体族 `{family}` 及全部可用回退字体缺少字形：[{}]，已保留 /ToUnicode 并以 .notdef 占位",
                    clusters.join("、")
                ),
            });
        }
        out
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
                LoadedFont::from_bytes(bytes.to_vec(), face_index, self.fonts.len(), None)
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

    /// Patch the OS/2 `fsType` field (offset +8 inside the `OS/2` sfnt table) on an
    /// in-memory TrueType font copy so we can verify real binary `fsType` restrictions
    /// without shipping restricted third-party fonts in the repo.
    fn patch_os2_fstype(ttf: &[u8], new_fstype: u16) -> Vec<u8> {
        let mut out = ttf.to_vec();
        let num_tables = u16::from_be_bytes([out[4], out[5]]) as usize;
        for i in 0..num_tables {
            let rec = 12 + i * 16;
            if &out[rec..rec + 4] == b"OS/2" {
                let table_off =
                    u32::from_be_bytes([out[rec + 8], out[rec + 9], out[rec + 10], out[rec + 11]])
                        as usize;
                let fs_off = table_off + 8;
                let bytes = new_fstype.to_be_bytes();
                out[fs_off] = bytes[0];
                out[fs_off + 1] = bytes[1];
                return out;
            }
        }
        panic!("OS/2 table not found in bundled TrueType font");
    }

    #[test]
    fn audit_font_embedding_rejects_restricted_nosubset_bitmap_and_unknown_license() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let jb_asset = crate::font_assets::Catalog::default()
            .acquire(&root, "jb.regular")
            .expect("acquire jb.regular");
        let jb_bytes = jb_asset.data.as_slice();

        // 1. Valid bundled OFL font passes all checks.
        let ok = audit_font_embedding(jb_bytes, 0, Some("jetbrains-mono/OFL.txt"), true);
        assert!(
            ok.embeddable,
            "bundled OFL JetBrains Mono must be embeddable: {ok:?}"
        );
        assert!(ok.reason.is_none());

        // 2. Unknown / missing license fails bundled audit.
        let bad_lic = audit_font_embedding(jb_bytes, 0, Some("proprietary/EULA.txt"), true);
        assert!(!bad_lic.embeddable);
        assert!(
            bad_lic
                .reason
                .as_deref()
                .is_some_and(|r| r.contains("license"))
        );

        // 3. OS/2 fsType = 0x0002 (Restricted License) is rejected.
        let restricted = patch_os2_fstype(jb_bytes, 0x0002);
        let res_audit = audit_font_embedding(&restricted, 0, Some("jetbrains-mono/OFL.txt"), true);
        assert!(!res_audit.embeddable);
        assert!(
            res_audit
                .reason
                .as_deref()
                .is_some_and(|r| r.contains("Restricted"))
        );

        // 4. OS/2 fsType = 0x0100 (No Subsetting) is rejected.
        let no_sub = patch_os2_fstype(jb_bytes, 0x0100);
        let nosub_audit = audit_font_embedding(&no_sub, 0, Some("jetbrains-mono/OFL.txt"), true);
        assert!(!nosub_audit.embeddable);
        assert!(
            nosub_audit
                .reason
                .as_deref()
                .is_some_and(|r| r.contains("subsetting"))
        );

        // 5. OS/2 fsType = 0x0200 (Bitmap Embedding Only) is rejected.
        let bmp_only = patch_os2_fstype(jb_bytes, 0x0200);
        let bmp_audit = audit_font_embedding(&bmp_only, 0, Some("jetbrains-mono/OFL.txt"), true);
        assert!(!bmp_audit.embeddable);
        assert!(
            bmp_audit
                .reason
                .as_deref()
                .is_some_and(|r| r.contains("bitmap"))
        );

        // 6. Verify FontRegistry strict policy rejects a restricted bundled asset before commit,
        // while non-strict emits a structured warning diagnostic and safely falls back.
        let bad_asset = FrozenFontAsset {
            id: "jb.restricted".to_owned(),
            family: "JetBrains Mono".to_owned(),
            postscript: "JetBrainsMono-Regular".to_owned(),
            weight: 400,
            italic: false,
            face_index: 0,
            sha256: "0".repeat(64),
            license_path: Some("jetbrains-mono/OFL.txt".to_owned()),
            bytes: Arc::new(restricted),
        };
        let strict_reg = FontRegistry::new_owned_with_binding(
            system_fontdb(),
            PdfFontBinding {
                bundled_assets: vec![bad_asset.clone()],
                code_asset_ids: vec!["jb.restricted".to_owned()],
                strict_fonts: true,
                ..PdfFontBinding::default()
            },
        )
        .expect("registry initializes with system fallback");
        assert!(
            strict_reg.validate_strict_policy().is_err(),
            "strict_fonts=true must reject restricted bundled font before writing PDF"
        );
        let relaxed_reg = FontRegistry::new_owned_with_binding(
            system_fontdb(),
            PdfFontBinding {
                bundled_assets: vec![bad_asset],
                code_asset_ids: vec!["jb.restricted".to_owned()],
                strict_fonts: false,
                ..PdfFontBinding::default()
            },
        )
        .expect("relaxed registry");
        assert!(relaxed_reg.validate_strict_policy().is_ok());
        assert!(
            relaxed_reg
                .collect_diagnostics()
                .iter()
                .any(|d| d.code == "pdf_font_embedding_restricted"),
            "non-strict mode must record per-asset embedding restriction diagnostic"
        );
    }

    #[test]
    fn bundled_asset_beats_decoy_same_name_system_font_and_respects_jb_bold_weight() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let catalog = crate::font_assets::Catalog::default();
        let ids: Vec<String> = ["wenkai.regular", "jb.regular", "jb.italic", "jb.bold"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        // Build isolated bundle with zero system fonts (simulates host without WenKai installed).
        let bundle =
            crate::render_snapshot::FrozenFontBundle::from_catalog(&root, &catalog, &ids, 1, false);
        assert!(bundle.missing_asset_ids.is_empty());

        // Inject a decoy fontdb containing ONLY system fonts (or renamed family collision)
        // while binding the verified bundled assets.
        let binding = PdfFontBinding {
            bundled_assets: bundle.assets.clone(),
            body_asset_ids: vec!["wenkai.regular".to_owned()],
            body_families: vec!["LXGW WenKai".to_owned()],
            code_asset_ids: vec![
                "jb.regular".to_owned(),
                "jb.italic".to_owned(),
                "jb.bold".to_owned(),
            ],
            code_families: vec!["JetBrains Mono".to_owned()],
            strict_fonts: true,
        };
        let mut reg = FontRegistry::new_owned_with_binding(bundle.fontdb.clone(), binding)
            .expect("isolated bundled FontRegistry");

        let body_spec = FontSpec {
            size: 12.75,
            bold: false,
            italic: false,
            mono: false,
            serif: true,
        };
        let body_idx = reg
            .resolve_cluster_font("墨", body_spec)
            .expect("wenkai glyph");
        assert_eq!(
            reg.fonts[body_idx].bundled_asset_id.as_deref(),
            Some("wenkai.regular")
        );

        let jb_bold_spec = FontSpec {
            size: 11.25,
            bold: true,
            italic: false,
            mono: true,
            serif: false,
        };
        let bold_idx = reg
            .resolve_cluster_font("A", jb_bold_spec)
            .expect("jb bold glyph");
        assert_eq!(
            reg.fonts[bold_idx].bundled_asset_id.as_deref(),
            Some("jb.bold")
        );
        assert!(
            reg.fonts[bold_idx].is_bold,
            "bundled jb.bold (OS/2 weight 558) must be recognized as native bold without faux-bold stroke"
        );

        let jb_italic_spec = FontSpec {
            size: 11.25,
            bold: false,
            italic: true,
            mono: true,
            serif: false,
        };
        let italic_idx = reg
            .resolve_cluster_font("A", jb_italic_spec)
            .expect("jb italic glyph");
        assert_eq!(
            reg.fonts[italic_idx].bundled_asset_id.as_deref(),
            Some("jb.italic")
        );
        assert!(reg.fonts[italic_idx].is_italic);
    }
}
