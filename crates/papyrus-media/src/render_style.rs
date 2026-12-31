//! Unified document-level diagram rendering style, font role specification,
//! diagnostics, and deterministic cache keys shared by both `papyrus-diagram`
//! and `merman` pipelines (zero GPUI dependency).

use papyrus_diagram::{Color, DiagramFontRole, DiagramPalette};
use sha2::{Digest, Sha256};
use std::sync::Arc;

/// Validated bundled font blob passed to both `papyrus-diagram` measurement and
/// `resvg` rasterization so diagram typography matches the active document theme.
#[derive(Clone, Debug)]
pub struct DiagramFontBlob {
    pub bytes: Arc<Vec<u8>>,
    pub face_index: u32,
    pub sha256: [u8; 32],
}

/// Resolved diagram font role (mirrors `papyrus_theme::FaceRole` without adding
/// a `papyrus-media -> papyrus-theme` dependency edge).
#[derive(Clone, Debug)]
pub struct DiagramFontSpec {
    pub primary_family: String,
    pub fallbacks: Vec<String>,
    pub size_px: f32,
    pub weight: u16,
    pub line_height: f32,
    pub font_generation: u64,
    pub extra_fonts: Vec<DiagramFontBlob>,
}

impl DiagramFontSpec {
    pub fn fallback() -> Self {
        Self {
            primary_family: String::new(),
            fallbacks: Vec::new(),
            size_px: 15.0,
            weight: 400,
            line_height: 1.5,
            font_generation: 0,
            extra_fonts: Vec::new(),
        }
    }

    pub fn hash(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(self.primary_family.as_bytes());
        hasher.update([0xff]);
        for fb in &self.fallbacks {
            hasher.update(fb.as_bytes());
            hasher.update([0xfe]);
        }
        hasher.update(normalize_f32(self.size_px).to_bits().to_le_bytes());
        hasher.update(self.weight.to_le_bytes());
        hasher.update(normalize_f32(self.line_height).to_bits().to_le_bytes());
        hasher.update(self.font_generation.to_le_bytes());
        for blob in &self.extra_fonts {
            hasher.update(blob.sha256);
            hasher.update(blob.face_index.to_le_bytes());
        }
        hasher.finalize().into()
    }

    pub fn to_diagram_role(&self) -> DiagramFontRole {
        DiagramFontRole {
            primary_family: self.primary_family.clone(),
            fallbacks: self.fallbacks.clone(),
            weight: self.weight,
            font_generation: self.font_generation,
            extra_fonts: self
                .extra_fonts
                .iter()
                .map(|b| (b.bytes.clone(), b.face_index))
                .collect(),
        }
    }

    pub fn css_font_family(&self) -> String {
        let mut families = Vec::new();
        if !self.primary_family.is_empty() {
            families.push(self.primary_family.clone());
        }
        for fb in &self.fallbacks {
            if !fb.is_empty() && !families.iter().any(|existing| existing == fb) {
                families.push(fb.clone());
            }
        }
        if families.is_empty() {
            return "\"Microsoft YaHei\", \"Segoe UI\", sans-serif".to_owned();
        }
        families
            .into_iter()
            .map(|f| format!("\"{}\"", f.replace('"', "")))
            .chain(["sans-serif".to_owned()])
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Unified render style shared by native layout, SVG output, rasterization, and
/// editor hit-region/fallback rendering.
#[derive(Clone, Debug)]
pub struct RenderStyle {
    pub dark: bool,
    pub theme_id: String,
    pub palette: DiagramPalette,
    pub font: DiagramFontSpec,
    pub stroke_version: u32,
    pub palette_hash: [u8; 32],
    pub font_hash: [u8; 32],
}

impl RenderStyle {
    pub fn new(
        dark: bool,
        theme_id: impl Into<String>,
        palette: DiagramPalette,
        font: DiagramFontSpec,
    ) -> Self {
        let theme_id = theme_id.into();
        let stroke_version = palette.stroke_version;
        let palette_hash = compute_palette_hash(dark, &theme_id, stroke_version, palette);
        let font_hash = font.hash();
        Self {
            dark,
            theme_id,
            palette,
            font,
            stroke_version,
            palette_hash,
            font_hash,
        }
    }

    /// Compatible default Papyrus light/dark style used by legacy callers.
    pub fn fallback(dark: bool) -> Self {
        let theme_id = if dark {
            "papyrus-default-dark"
        } else {
            "papyrus-default-light"
        };
        Self::new(
            dark,
            theme_id,
            DiagramPalette::fallback(dark),
            DiagramFontSpec::fallback(),
        )
    }

    /// Composite cache key covering palette, font role, stroke version, and theme mode.
    pub fn cache_key(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(self.palette_hash);
        hasher.update(self.font_hash);
        hasher.update(self.stroke_version.to_le_bytes());
        hasher.update([u8::from(self.dark)]);
        hasher.finalize().into()
    }
}

fn normalize_f32(v: f32) -> f32 {
    if !v.is_finite() || v == 0.0 { 0.0 } else { v }
}

fn compute_palette_hash(
    dark: bool,
    theme_id: &str,
    stroke_version: u32,
    palette: DiagramPalette,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update([u8::from(dark)]);
    hasher.update(theme_id.as_bytes());
    hasher.update([0xff]);
    hasher.update(stroke_version.to_le_bytes());
    hasher.update(palette.fingerprint());
    hasher.finalize().into()
}

/// Which rendering pipeline actually produced a Mermaid SVG.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagramPipeline {
    Native,
    Merman,
    NativeMathFallback,
}

/// Non-fatal diagnostic emitted when rendering a diagram (e.g. author color
/// contrast conflict or fixed-palette Merman diagram family).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagramDiagnostic {
    pub code: &'static str,
    pub message: String,
}

/// Full output returned by `rich::diagram_svg_with_style`.
#[derive(Clone, Debug)]
pub struct DiagramRenderOutput {
    pub svg: String,
    pub pipeline: DiagramPipeline,
    pub explicit_theme: Option<String>,
    pub diagnostics: Vec<DiagramDiagnostic>,
}

/// Construct a `papyrus_diagram::Color` from sRGB bytes `0..=255`.
pub fn color_from_rgb_u8(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color {
        r: f64::from(r) / 255.0,
        g: f64::from(g) / 255.0,
        b: f64::from(b) / 255.0,
        a: f64::from(a) / 255.0,
    }
}

/// Check WCAG relative luminance contrast between two colors (returns `>= 1.0`).
pub fn contrast_ratio(a: Color, b: Color) -> f64 {
    a.contrast_ratio(b)
}
