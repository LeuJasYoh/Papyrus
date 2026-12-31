// Copyright (c) 2026 LeuJasYoh and Papyrus contributors
// SPDX-License-Identifier: MIT

//! Frozen export presentation contract, immutable font/theme snapshots, and
//! shared offscreen rendering context for M5a/M5b/M5c (zero GPUI dependency).
//!
//! Callers in `papyrus-app` freeze the active document content & version,
//! resolved theme tokens, validated font assets, and resolved presentation
//! options into an [`ExportContext`] before starting any background export job.
//! Subsequent document edits, theme switches, or preference mutations never
//! contaminate an in-flight export.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use papyrus_config::{DialectOptions, ExportSettings, ExportStyleSetting, HtmlDeliveryMode};
use resvg::usvg::fontdb;
use sha2::{Digest, Sha256};

use crate::diagram::DIAGRAM_ENGINE_VERSION;
use crate::font_assets::{Catalog, FontAsset, FontLibrary};
use crate::pdf::{PageSize, PdfOptions, PdfThemeId};
use crate::render_style::{DiagramFontBlob, DiagramFontSpec, RenderStyle};

/// Offscreen SVG/diagram layout contract version mixed into offscreen cache keys.
pub const OFFSCREEN_LAYOUT_VERSION: u32 = DIAGRAM_ENGINE_VERSION;

/// Target export format understood by the frozen export contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExportFormat {
    Html,
    PlainHtml,
    Pdf,
    Pandoc,
}

/// Resolved export styling mode.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ExportStyleMode {
    /// Use a built-in legacy preset (`technical`, `classic`, `papyrus-html`, `plain-html`, `pandoc`).
    ExistingPreset { preset: String },
    /// Follow the active document's light/dark theme tokens and typography.
    FollowDocument,
    /// Resolve the active theme's light print mode (default for Vellum PDF).
    PrintLight,
}

/// Styled HTML delivery mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum HtmlDelivery {
    /// Self-contained single HTML file (default).
    #[default]
    SingleFile,
    /// Offline directory bundle (`doc.html` + `doc.assets/`).
    Directory,
}

impl From<HtmlDeliveryMode> for HtmlDelivery {
    fn from(value: HtmlDeliveryMode) -> Self {
        match value {
            HtmlDeliveryMode::SingleFile => Self::SingleFile,
            HtmlDeliveryMode::Directory => Self::Directory,
        }
    }
}

/// Optional per-export explicit overrides (highest precedence over saved preferences and theme defaults).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportOverrides {
    pub style: Option<ExportStyleMode>,
    pub html_delivery: Option<HtmlDelivery>,
    pub embed_full_cjk: Option<bool>,
    pub paper_pattern: Option<bool>,
    pub strict_fonts: Option<bool>,
}

/// Frozen presentation parameters resolved at export initiation time.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExportPresentation {
    pub style: ExportStyleMode,
    pub html_delivery: HtmlDelivery,
    pub embed_full_cjk: bool,
    pub paper_pattern: bool,
    pub strict_fonts: bool,
}

/// Returns `true` for the five pre-Vellum legacy built-in themes whose default
/// export behavior preserves historical HTML/PDF presets.
pub fn is_legacy_theme_id(theme_id: &str) -> bool {
    matches!(
        theme_id.trim().to_ascii_lowercase().as_str(),
        "github" | "papyrus-tex-fl" | "papyrus-tex-nl" | "papyrus-tex-fd" | "papyrus-tex-nd"
    )
}

impl ExportPresentation {
    /// Resolve presentation parameters using strict precedence:
    /// `explicit override > saved format preference > theme default`.
    ///
    /// - `PlainHtml` and `Pandoc` preserve their existing unstyled / external semantics.
    /// - Vellum and disk theme packages default styled HTML to [`ExportStyleMode::FollowDocument`]
    ///   and PDF to [`ExportStyleMode::PrintLight`] with `paper_pattern = false`.
    /// - Legacy built-in themes preserve existing HTML and PDF (`technical`/`classic`) presets.
    pub fn resolve(
        format: ExportFormat,
        explicit: &ExportOverrides,
        saved: &ExportSettings,
        theme_id: &str,
    ) -> Self {
        let legacy_theme = is_legacy_theme_id(theme_id);
        match format {
            ExportFormat::PlainHtml => Self {
                style: ExportStyleMode::ExistingPreset {
                    preset: "plain-html".to_owned(),
                },
                html_delivery: HtmlDelivery::SingleFile,
                embed_full_cjk: false,
                paper_pattern: false,
                strict_fonts: explicit.strict_fonts.unwrap_or(saved.strict_fonts),
            },
            ExportFormat::Pandoc => Self {
                style: ExportStyleMode::ExistingPreset {
                    preset: "pandoc".to_owned(),
                },
                html_delivery: HtmlDelivery::SingleFile,
                embed_full_cjk: false,
                paper_pattern: false,
                strict_fonts: false,
            },
            ExportFormat::Html => {
                let style = explicit
                    .style
                    .clone()
                    .or_else(|| style_from_setting(&saved.html_style))
                    .unwrap_or_else(|| {
                        if legacy_theme {
                            ExportStyleMode::ExistingPreset {
                                preset: "papyrus-html".to_owned(),
                            }
                        } else {
                            ExportStyleMode::FollowDocument
                        }
                    });
                Self {
                    style,
                    html_delivery: explicit
                        .html_delivery
                        .unwrap_or_else(|| saved.html_delivery.into()),
                    embed_full_cjk: explicit.embed_full_cjk.unwrap_or(saved.html_embed_full_cjk),
                    paper_pattern: explicit.paper_pattern.unwrap_or(false),
                    strict_fonts: explicit.strict_fonts.unwrap_or(saved.strict_fonts),
                }
            }
            ExportFormat::Pdf => {
                let style = explicit
                    .style
                    .clone()
                    .or_else(|| style_from_setting(&saved.pdf_style))
                    .unwrap_or_else(|| {
                        if legacy_theme {
                            ExportStyleMode::ExistingPreset {
                                preset: normalized_pdf_preset(&saved.pdf_theme),
                            }
                        } else {
                            ExportStyleMode::PrintLight
                        }
                    });
                Self {
                    style,
                    html_delivery: HtmlDelivery::SingleFile,
                    embed_full_cjk: false,
                    paper_pattern: explicit.paper_pattern.unwrap_or(saved.pdf_paper_pattern),
                    strict_fonts: explicit.strict_fonts.unwrap_or(saved.strict_fonts),
                }
            }
        }
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        match &self.style {
            ExportStyleMode::ExistingPreset { preset } => {
                h.update([0u8]);
                h.update(preset.as_bytes());
            }
            ExportStyleMode::FollowDocument => h.update([1u8]),
            ExportStyleMode::PrintLight => h.update([2u8]),
        }
        h.update([0xff]);
        h.update([match self.html_delivery {
            HtmlDelivery::SingleFile => 0u8,
            HtmlDelivery::Directory => 1u8,
        }]);
        h.update([
            u8::from(self.embed_full_cjk),
            u8::from(self.paper_pattern),
            u8::from(self.strict_fonts),
        ]);
        h.finalize().into()
    }
}

fn style_from_setting(setting: &ExportStyleSetting) -> Option<ExportStyleMode> {
    match setting {
        ExportStyleSetting::ThemeDefault => None,
        ExportStyleSetting::FollowDocument => Some(ExportStyleMode::FollowDocument),
        ExportStyleSetting::PrintLight => Some(ExportStyleMode::PrintLight),
        ExportStyleSetting::ExistingPreset { preset } => Some(ExportStyleMode::ExistingPreset {
            preset: preset.trim().to_owned(),
        }),
    }
}

fn normalized_pdf_preset(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "technical".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Pure sRGB RGBA color owned by [`ExportThemeSnapshot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExportColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl ExportColor {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn to_rgba_u8(self) -> [u8; 4] {
        [self.r, self.g, self.b, self.a]
    }

    pub fn to_rgba_f32(self) -> [f32; 4] {
        [
            f32::from(self.r) / 255.0,
            f32::from(self.g) / 255.0,
            f32::from(self.b) / 255.0,
            f32::from(self.a) / 255.0,
        ]
    }

    pub fn to_hex(self) -> String {
        if self.a == 255 {
            format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
        } else {
            format!("#{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ExportPaperPattern {
    #[default]
    Plain,
    Dots,
    Ruled,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExportPaperSpec {
    pub background: ExportColor,
    pub surface: ExportColor,
    pub code: ExportColor,
    pub pattern: ExportPaperPattern,
    pub pattern_color: ExportColor,
    pub pattern_opacity: f32,
    pub spacing_px: f32,
    pub dot_radius_px: f32,
    pub rule_width_px: f32,
    pub margin_line_x_px: Option<f32>,
    pub margin_line_color: Option<ExportColor>,
    pub margin_line_opacity: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExportInkSpec {
    pub body: ExportColor,
    pub heading: ExportColor,
    pub secondary: ExportColor,
    pub link: ExportColor,
    pub rule: ExportColor,
    pub highlight: ExportColor,
    pub highlight_opacity: f32,
    pub selection: ExportColor,
    pub selection_text: ExportColor,
    pub annotation: ExportColor,
    pub math: ExportColor,
    pub diagram_fill: ExportColor,
    pub diagram_line: ExportColor,
    pub diagram_text: ExportColor,
    pub syntax_comment: ExportColor,
    pub syntax_keyword: ExportColor,
    pub syntax_string: ExportColor,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExportFontRoleSpec {
    pub role: &'static str,
    pub face_ids: Vec<String>,
    pub families: Vec<String>,
    pub size_px: f32,
    pub weight: u16,
    pub line_height: f32,
    pub css_stack: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExportTypographySpec {
    pub column_width_px: f32,
    pub paragraph_gap_em: f32,
    pub heading_scales: [f32; 6],
    pub h1_centered: bool,
    pub heading_underline_h1_h2: bool,
    pub blockquote_always_bar: bool,
    pub table_three_line: bool,
    pub code_block_radius_px: f32,
    pub page_frame_border: Option<ExportColor>,
    pub highlight_uses_body: bool,
}

/// Pure owned theme snapshot frozen at export start and consumed by M5a/M5b/M5c.
#[derive(Debug, Clone)]
pub struct ExportThemeSnapshot {
    pub id: String,
    pub name: String,
    pub is_dark: bool,
    pub is_legacy_preset: bool,
    pub paper: ExportPaperSpec,
    pub ink: ExportInkSpec,
    pub typography: ExportTypographySpec,
    pub body_role: ExportFontRoleSpec,
    pub code_role: ExportFontRoleSpec,
    pub diagram_role: ExportFontRoleSpec,
    pub layout_key: [u8; 32],
    pub paint_key: [u8; 32],
    pub theme_digest: [u8; 32],
    pub theme_generation: u64,
    pub font_generation: u64,
    pub diagram_style: RenderStyle,
    pub math_default_ink: [f32; 4],
    pub inline_math_default_ink: [f32; 4],
}

impl ExportThemeSnapshot {
    /// Safe built-in fallback snapshot used by tests and legacy headless callers.
    pub fn fallback(dark: bool) -> Self {
        let (bg, surface, code, body, heading, secondary, link, rule, math, hl, ann) = if dark {
            (
                ExportColor::rgb(0x1E, 0x20, 0x1E),
                ExportColor::rgb(0x25, 0x28, 0x25),
                ExportColor::rgb(0x28, 0x2B, 0x28),
                ExportColor::rgb(0xDE, 0xDF, 0xD5),
                ExportColor::rgb(0xEF, 0xF0, 0xE8),
                ExportColor::rgb(0xA4, 0xA8, 0x9C),
                ExportColor::rgb(0x8E, 0xB8, 0xD8),
                ExportColor::rgb(0x3E, 0x43, 0x3D),
                ExportColor::rgb(0xDE, 0xDF, 0xD5),
                ExportColor::rgb(0x4E, 0x44, 0x22),
                ExportColor::rgb(0xD8, 0x9E, 0x7A),
            )
        } else {
            (
                ExportColor::rgb(0xFA, 0xF8, 0xF3),
                ExportColor::rgb(0xF3, 0xEF, 0xE6),
                ExportColor::rgb(0xF1, 0xEC, 0xE2),
                ExportColor::rgb(0x2A, 0x27, 0x23),
                ExportColor::rgb(0x1D, 0x1B, 0x18),
                ExportColor::rgb(0x6B, 0x65, 0x5B),
                ExportColor::rgb(0x2D, 0x5F, 0x7E),
                ExportColor::rgb(0xD8, 0xD2, 0xC6),
                ExportColor::rgb(0x2A, 0x27, 0x23),
                ExportColor::rgb(0xF7, 0xE5, 0x9E),
                ExportColor::rgb(0x9E, 0x4A, 0x36),
            )
        };
        let diagram_style = RenderStyle::fallback(dark);
        let id = if dark {
            "papyrus-tex-fd".to_owned()
        } else {
            "papyrus-tex-fl".to_owned()
        };
        let digest = Sha256::digest(id.as_bytes()).into();
        Self {
            id: id.clone(),
            name: id,
            is_dark: dark,
            is_legacy_preset: true,
            paper: ExportPaperSpec {
                background: bg,
                surface,
                code,
                pattern: ExportPaperPattern::Plain,
                pattern_color: rule,
                pattern_opacity: 0.0,
                spacing_px: 24.0,
                dot_radius_px: 1.0,
                rule_width_px: 0.75,
                margin_line_x_px: None,
                margin_line_color: None,
                margin_line_opacity: 0.0,
            },
            ink: ExportInkSpec {
                body,
                heading,
                secondary,
                link,
                rule,
                highlight: hl,
                highlight_opacity: 0.45,
                selection: link,
                selection_text: bg,
                annotation: ann,
                math,
                diagram_fill: surface,
                diagram_line: rule,
                diagram_text: body,
                syntax_comment: secondary,
                syntax_keyword: link,
                syntax_string: ann,
            },
            typography: ExportTypographySpec {
                column_width_px: 760.0,
                paragraph_gap_em: 0.85,
                heading_scales: [2.0, 1.5, 1.25, 1.12, 1.0, 0.95],
                h1_centered: false,
                heading_underline_h1_h2: false,
                blockquote_always_bar: true,
                table_three_line: false,
                code_block_radius_px: 4.0,
                page_frame_border: None,
                highlight_uses_body: false,
            },
            body_role: ExportFontRoleSpec {
                role: "body",
                face_ids: Vec::new(),
                families: vec!["Microsoft YaHei".to_owned()],
                size_px: 16.0,
                weight: 400,
                line_height: 1.7,
                css_stack: "'Microsoft YaHei', sans-serif".to_owned(),
            },
            code_role: ExportFontRoleSpec {
                role: "code",
                face_ids: Vec::new(),
                families: vec!["Consolas".to_owned()],
                size_px: 14.0,
                weight: 400,
                line_height: 1.55,
                css_stack: "'Consolas', monospace".to_owned(),
            },
            diagram_role: ExportFontRoleSpec {
                role: "diagram",
                face_ids: Vec::new(),
                families: vec!["Microsoft YaHei".to_owned()],
                size_px: 15.0,
                weight: 400,
                line_height: 1.5,
                css_stack: "'Microsoft YaHei', sans-serif".to_owned(),
            },
            layout_key: digest,
            paint_key: digest,
            theme_digest: digest,
            theme_generation: 0,
            font_generation: 0,
            diagram_style,
            math_default_ink: math.to_rgba_f32(),
            inline_math_default_ink: body.to_rgba_f32(),
        }
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(self.id.as_bytes());
        h.update([
            0xff,
            u8::from(self.is_dark),
            u8::from(self.is_legacy_preset),
        ]);
        h.update(self.paper.background.to_rgba_u8());
        h.update(self.paper.surface.to_rgba_u8());
        h.update([match self.paper.pattern {
            ExportPaperPattern::Plain => 0u8,
            ExportPaperPattern::Dots => 1u8,
            ExportPaperPattern::Ruled => 2u8,
        }]);
        h.update(self.layout_key);
        h.update(self.paint_key);
        h.update(self.theme_digest);
        h.update(self.theme_generation.to_le_bytes());
        h.update(self.font_generation.to_le_bytes());
        h.update(self.diagram_style.cache_key());
        for c in self.math_default_ink {
            h.update(c.to_bits().to_le_bytes());
        }
        for c in self.inline_math_default_ink {
            h.update(c.to_bits().to_le_bytes());
        }
        h.finalize().into()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportDiagnosticSeverity {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportDiagnostic {
    pub code: &'static str,
    pub severity: ExportDiagnosticSeverity,
    pub message: String,
}

/// Immutable verified font asset pinned for an export job (shared by M5a/M5b/M5c).
#[derive(Debug, Clone)]
pub struct FrozenFontAsset {
    pub id: String,
    pub family: String,
    pub postscript: String,
    pub weight: u16,
    pub italic: bool,
    pub face_index: u32,
    pub sha256: String,
    pub license_path: Option<String>,
    pub bytes: Arc<Vec<u8>>,
}

impl FrozenFontAsset {
    pub fn from_asset(asset: &FontAsset) -> Self {
        let e = asset.entry;
        Self {
            id: e.id.clone().unwrap_or_else(|| e.path.clone()),
            family: e.family.clone().unwrap_or_default(),
            postscript: e.postscript.clone().unwrap_or_default(),
            weight: e.weight.unwrap_or(400),
            italic: e.italic.unwrap_or(false),
            face_index: e.face_index.unwrap_or(0),
            sha256: e.sha256.clone(),
            license_path: e.license_path.clone(),
            bytes: asset.data.clone(),
        }
    }

    pub fn to_diagram_blob(&self) -> DiagramFontBlob {
        DiagramFontBlob {
            bytes: self.bytes.clone(),
            face_index: self.face_index,
            sha256: decode_hex_32(&self.sha256)
                .unwrap_or_else(|| Sha256::digest(&*self.bytes).into()),
        }
    }
}

/// Frozen font library, asset inventory, digests, and missing-asset diagnostics for one export.
#[derive(Clone)]
pub struct FrozenFontBundle {
    pub generation: u64,
    pub fingerprint: [u8; 32],
    pub assets: Vec<FrozenFontAsset>,
    pub missing_asset_ids: Vec<String>,
    pub library_fallback_error: Option<String>,
    pub diagnostics: Vec<ExportDiagnostic>,
    pub fontdb: Arc<fontdb::Database>,
    pub includes_system_fonts: bool,
}

impl std::fmt::Debug for FrozenFontBundle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrozenFontBundle")
            .field("generation", &self.generation)
            .field("assets", &self.assets.len())
            .field("missing_asset_ids", &self.missing_asset_ids)
            .field("library_fallback_error", &self.library_fallback_error)
            .field("includes_system_fonts", &self.includes_system_fonts)
            .finish()
    }
}

impl FrozenFontBundle {
    /// System-font-only bundle for themes requiring no bundled OFL font assets.
    pub fn system_only(generation: u64) -> Self {
        let mut h = Sha256::new();
        h.update(b"system-only");
        h.update(generation.to_le_bytes());
        Self {
            generation,
            fingerprint: h.finalize().into(),
            assets: Vec::new(),
            missing_asset_ids: Vec::new(),
            library_fallback_error: None,
            diagnostics: Vec::new(),
            fontdb: crate::shared_fontdb(),
            includes_system_fonts: true,
        }
    }

    /// Acquire and freeze all `required_ids` from the M1 [`Catalog`] rooted at `root`.
    /// Missing or invalid assets are recorded in `missing_asset_ids` and `diagnostics`
    /// rather than panicking so callers can decide strict error vs documented fallback.
    pub fn from_catalog(
        root: &Path,
        catalog: &Catalog,
        required_ids: &[String],
        generation: u64,
        include_system_fonts: bool,
    ) -> Self {
        let mut loaded = Vec::new();
        let mut missing = Vec::new();
        let mut diagnostics = Vec::new();
        let mut seen = std::collections::BTreeSet::new();

        for id in required_ids {
            if !seen.insert(id.clone()) {
                continue;
            }
            match catalog.acquire(root, id) {
                Ok(asset) => loaded.push(asset),
                Err(err) => {
                    missing.push(id.clone());
                    diagnostics.push(ExportDiagnostic {
                        code: "missing_font_asset",
                        severity: ExportDiagnosticSeverity::Warning,
                        message: format!(
                            "字体资产 `{id}` 不可用（{err}），非严格模式将使用安全回退字体"
                        ),
                    });
                }
            }
        }
        Self::from_assets(
            loaded,
            missing,
            diagnostics,
            generation,
            include_system_fonts,
        )
    }

    /// Build a frozen bundle from already-validated [`FontAsset`] handles.
    /// Setting `include_system_fonts = false` builds an isolated `fontdb` containing
    /// ONLY the supplied bundled assets (useful for verifying offline/bundled rendering).
    pub fn from_assets(
        loaded: Vec<Arc<FontAsset>>,
        missing_asset_ids: Vec<String>,
        mut diagnostics: Vec<ExportDiagnostic>,
        generation: u64,
        include_system_fonts: bool,
    ) -> Self {
        let empty = fontdb::Database::new();
        let base_db = if include_system_fonts {
            crate::shared_fontdb()
        } else {
            Arc::new(empty)
        };

        let (fontdb, lib_fp, library_fallback_error) =
            match FontLibrary::with_base(&base_db, &loaded) {
                Ok(lib) => {
                    if !include_system_fonts {
                        let mut db = (*lib.database).clone();
                        if let Some(first_family) =
                            loaded.iter().find_map(|a| a.entry.family.as_deref())
                        {
                            db.set_sans_serif_family(first_family);
                            db.set_serif_family(first_family);
                        }
                        if let Some(mono_family) = loaded
                            .iter()
                            .find(|a| {
                                a.entry
                                    .id
                                    .as_deref()
                                    .is_some_and(|id| id.starts_with("jb."))
                            })
                            .and_then(|a| a.entry.family.as_deref())
                        {
                            db.set_monospace_family(mono_family);
                        }
                        (Arc::new(db), lib.fingerprint, None)
                    } else {
                        (lib.database, lib.fingerprint, None)
                    }
                }
                Err(err) => {
                    diagnostics.push(ExportDiagnostic {
                        code: "font_library_build_fallback",
                        severity: ExportDiagnosticSeverity::Warning,
                        message: format!("构建离线字体库失败（{err}），已回退至基础字体库"),
                    });
                    (base_db, [0u8; 32], Some(err))
                }
            };

        let mut assets: Vec<FrozenFontAsset> = loaded
            .iter()
            .map(|a| FrozenFontAsset::from_asset(a))
            .collect();
        assets.sort_by(|a, b| a.id.cmp(&b.id));

        let mut h = Sha256::new();
        h.update(lib_fp);
        h.update(generation.to_le_bytes());
        h.update([u8::from(include_system_fonts)]);
        if let Some(ref err) = library_fallback_error {
            h.update(b"lib-fallback:");
            h.update(err.as_bytes());
            h.update([0]);
        }
        for a in &assets {
            h.update(a.sha256.as_bytes());
            h.update(a.face_index.to_le_bytes());
        }
        for miss in &missing_asset_ids {
            h.update(b"missing:");
            h.update(miss.as_bytes());
            h.update([0]);
        }

        Self {
            generation,
            fingerprint: h.finalize().into(),
            assets,
            missing_asset_ids,
            library_fallback_error,
            diagnostics,
            fontdb,
            includes_system_fonts: include_system_fonts,
        }
    }

    /// Enforce strict font policy before writing any export output.
    /// Rejects both missing font assets AND font-library build fallbacks even when
    /// the raw asset list is non-empty.
    pub fn validate(&self, strict_fonts: bool) -> io::Result<()> {
        if !strict_fonts {
            return Ok(());
        }
        if !self.missing_asset_ids.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "严格字体模式中止导出：缺少所需字体资产 [{}]",
                    self.missing_asset_ids.join(", ")
                ),
            ));
        }
        if let Some(ref err) = self.library_fallback_error {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("严格字体模式中止导出：离线字体库构建失败并已回退（{err}）"),
            ));
        }
        Ok(())
    }
}

/// Standalone SVG delivery preference recorded on [`OffscreenContext`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum OffscreenSvgDelivery {
    /// Keep text elements with authorized font family references (default).
    #[default]
    AuthorizedEmbed,
    /// Convert text to vector glyph outlines (preserves `<title>`/`<desc>`, affects text selection).
    OutlinePaths,
}

/// Reusable offscreen SVG, Mermaid, and Math rendering context built from M1 font
/// assets and M4a/M4b color/font roles.
#[derive(Clone)]
pub struct OffscreenContext {
    pub fontdb: Arc<fontdb::Database>,
    pub font_hash: [u8; 32],
    pub font_generation: u64,
    pub default_font_family: String,
    pub language_fallbacks: Vec<String>,
    pub render_style: RenderStyle,
    pub math_default_ink: [f32; 4],
    pub inline_math_default_ink: [f32; 4],
    pub scale: f32,
    pub target_background: Option<[u8; 4]>,
    pub layout_version: u32,
    pub strict_fonts: bool,
    pub svg_delivery: OffscreenSvgDelivery,
    pub has_custom_fontdb: bool,
}

impl std::fmt::Debug for OffscreenContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OffscreenContext")
            .field("font_generation", &self.font_generation)
            .field("default_font_family", &self.default_font_family)
            .field("scale", &self.scale)
            .field("target_background", &self.target_background)
            .field("layout_version", &self.layout_version)
            .field("strict_fonts", &self.strict_fonts)
            .finish()
    }
}

impl OffscreenContext {
    /// Default offscreen context using the shared system font database and fallback style.
    pub fn fallback(dark: bool) -> Self {
        let theme = ExportThemeSnapshot::fallback(dark);
        let fonts = FrozenFontBundle::system_only(0);
        Self::from_theme_and_fonts(&theme, &fonts, 2.0, None, false)
    }

    /// Construct an offscreen context directly from frozen theme and font bundle snapshots.
    pub fn from_theme_and_fonts(
        theme: &ExportThemeSnapshot,
        fonts: &FrozenFontBundle,
        scale: f32,
        target_background: Option<[u8; 4]>,
        strict_fonts: bool,
    ) -> Self {
        let default_font_family = theme
            .diagram_role
            .families
            .first()
            .or_else(|| theme.body_role.families.first())
            .cloned()
            .unwrap_or_else(|| "Microsoft YaHei".to_owned());
        let language_fallbacks = if theme.diagram_role.families.len() > 1 {
            theme.diagram_role.families[1..].to_vec()
        } else if theme.body_role.families.len() > 1 {
            theme.body_role.families[1..].to_vec()
        } else {
            vec!["Microsoft YaHei".to_owned()]
        };

        // Ensure the render_style carries any frozen bundled font blobs so both
        // `papyrus-diagram` and `merman` measure with the exact frozen font assets.
        let mut style = theme.diagram_style.clone();
        if !fonts.assets.is_empty() && style.font.extra_fonts.is_empty() {
            let mut blobs = Vec::new();
            for asset in &fonts.assets {
                if theme.diagram_role.face_ids.is_empty()
                    || theme.diagram_role.face_ids.iter().any(|id| id == &asset.id)
                {
                    blobs.push(asset.to_diagram_blob());
                }
            }
            if !blobs.is_empty() {
                let mut font = style.font.clone();
                font.extra_fonts = blobs;
                font.font_generation = fonts.generation;
                style = RenderStyle::new(style.dark, style.theme_id.clone(), style.palette, font);
            }
        }

        let mut font_hasher = Sha256::new();
        font_hasher.update(fonts.fingerprint);
        font_hasher.update(style.font_hash);
        let font_hash: [u8; 32] = font_hasher.finalize().into();

        Self {
            fontdb: fonts.fontdb.clone(),
            font_hash,
            font_generation: fonts.generation.max(theme.font_generation),
            default_font_family,
            language_fallbacks,
            render_style: style,
            math_default_ink: theme.math_default_ink,
            inline_math_default_ink: theme.inline_math_default_ink,
            scale: if scale.is_finite() && scale > 0.0 {
                scale
            } else {
                1.0
            },
            target_background,
            layout_version: OFFSCREEN_LAYOUT_VERSION,
            strict_fonts,
            svg_delivery: OffscreenSvgDelivery::AuthorizedEmbed,
            has_custom_fontdb: !fonts.assets.is_empty() || !fonts.includes_system_fonts,
        }
    }

    /// Deterministic offscreen cache key covering content digest, target dimensions,
    /// font assets & generation, language/fallbacks, effective scale, target background,
    /// render style, math default inks, and layout version.
    pub fn cache_key(&self, content_sha256: [u8; 32], width: u32, height: u32) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(content_sha256);
        h.update(width.to_le_bytes());
        h.update(height.to_le_bytes());
        h.update(self.font_hash);
        h.update(self.font_generation.to_le_bytes());
        h.update(self.default_font_family.as_bytes());
        h.update([0xff]);
        for fb in &self.language_fallbacks {
            h.update(fb.as_bytes());
            h.update([0xfe]);
        }
        let norm_scale = if !self.scale.is_finite() || self.scale == 0.0 {
            0.0f32
        } else {
            self.scale
        };
        h.update(norm_scale.to_bits().to_le_bytes());
        match self.target_background {
            Some(bg) => {
                h.update([1u8]);
                h.update(bg);
            }
            None => h.update([0u8]),
        }
        h.update(self.render_style.cache_key());
        for c in self.math_default_ink {
            h.update(c.to_bits().to_le_bytes());
        }
        for c in self.inline_math_default_ink {
            h.update(c.to_bits().to_le_bytes());
        }
        h.update(self.layout_version.to_le_bytes());
        h.update([match self.svg_delivery {
            OffscreenSvgDelivery::AuthorizedEmbed => 0u8,
            OffscreenSvgDelivery::OutlinePaths => 1u8,
        }]);
        h.finalize().into()
    }
}

/// Complete immutable snapshot for a single export job.
///
/// Created on the UI thread when export starts (before background execution) so
/// subsequent edits, theme switches, or setting changes never pollute the export.
#[derive(Clone, Debug)]
pub struct ExportContext {
    pub document_version: u64,
    pub content_id: u64,
    pub source: Arc<str>,
    pub document_path: Option<PathBuf>,
    pub dialect: DialectOptions,
    pub format: ExportFormat,
    pub presentation: ExportPresentation,
    pub html_include_sidebar: bool,
    pub pdf_paper: String,
    pub pdf_show_page_numbers: bool,
    pub pdf_legacy_theme: String,
    pub pandoc_path: Option<String>,
    pub theme: Arc<ExportThemeSnapshot>,
    pub fonts: Arc<FrozenFontBundle>,
    pub diagnostics: Vec<ExportDiagnostic>,
    pub snapshot_hash: [u8; 32],
}

/// Construction parameters for [`ExportContext::new`].
pub struct ExportContextParams {
    pub document_version: u64,
    pub content_id: u64,
    pub source: Arc<str>,
    pub document_path: Option<PathBuf>,
    pub dialect: DialectOptions,
    pub format: ExportFormat,
    pub presentation: ExportPresentation,
    pub export_settings: ExportSettings,
    pub theme: Arc<ExportThemeSnapshot>,
    pub fonts: Arc<FrozenFontBundle>,
    pub extra_diagnostics: Vec<ExportDiagnostic>,
}

impl ExportContext {
    pub fn new(params: ExportContextParams) -> Self {
        let mut diagnostics = params.fonts.diagnostics.clone();
        diagnostics.extend(params.extra_diagnostics);

        let mut h = Sha256::new();
        h.update(params.document_version.to_le_bytes());
        h.update(params.content_id.to_le_bytes());
        h.update(Sha256::digest(params.source.as_bytes()));
        if let Some(ref p) = params.document_path {
            h.update(p.to_string_lossy().as_bytes());
        }
        h.update([0xff]);
        h.update(params.dialect.options_fingerprint().to_le_bytes());
        h.update([match params.format {
            ExportFormat::Html => 0u8,
            ExportFormat::PlainHtml => 1u8,
            ExportFormat::Pdf => 2u8,
            ExportFormat::Pandoc => 3u8,
        }]);
        h.update(params.presentation.fingerprint());
        h.update([
            u8::from(params.export_settings.html_include_sidebar),
            u8::from(params.export_settings.pdf_show_page_numbers),
        ]);
        h.update(params.export_settings.pdf_paper.as_bytes());
        h.update([0xfe]);
        h.update(params.export_settings.pdf_theme.as_bytes());
        h.update(params.theme.fingerprint());
        h.update(params.fonts.fingerprint);
        let snapshot_hash: [u8; 32] = h.finalize().into();

        let pandoc_path = {
            let trimmed = params.export_settings.pandoc_path.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        };

        Self {
            document_version: params.document_version,
            content_id: params.content_id,
            source: params.source,
            document_path: params.document_path,
            dialect: params.dialect,
            format: params.format,
            presentation: params.presentation,
            html_include_sidebar: params.export_settings.html_include_sidebar,
            pdf_paper: params.export_settings.pdf_paper,
            pdf_show_page_numbers: params.export_settings.pdf_show_page_numbers,
            pdf_legacy_theme: params.export_settings.pdf_theme,
            pandoc_path,
            theme: params.theme,
            fonts: params.fonts,
            diagnostics,
            snapshot_hash,
        }
    }

    /// Validate frozen assets and policies BEFORE creating or touching any output file.
    pub fn validate(&self) -> io::Result<()> {
        self.fonts.validate(self.presentation.strict_fonts)
    }

    /// Build a reusable [`OffscreenContext`] inheriting the frozen theme, font library,
    /// diagram [`RenderStyle`], and M4a math ink semantics.
    pub fn offscreen_context(
        &self,
        scale: f32,
        target_background: Option<[u8; 4]>,
    ) -> OffscreenContext {
        OffscreenContext::from_theme_and_fonts(
            &self.theme,
            &self.fonts,
            scale,
            target_background,
            self.presentation.strict_fonts,
        )
    }

    /// Resolve legacy [`PdfOptions`] for M5a compatibility with the current native PDF engine.
    pub fn effective_pdf_options(&self) -> PdfOptions {
        let theme = match &self.presentation.style {
            ExportStyleMode::ExistingPreset { preset } => PdfThemeId::from_name(preset),
            ExportStyleMode::PrintLight | ExportStyleMode::FollowDocument => {
                if self.theme.typography.table_three_line {
                    PdfThemeId::Classic
                } else {
                    PdfThemeId::from_name(&self.pdf_legacy_theme)
                }
            }
        };
        PdfOptions {
            page_size: PageSize::from_name(&self.pdf_paper),
            theme,
            show_page_numbers: self.pdf_show_page_numbers,
        }
    }
}

/// Helper to build a [`DiagramFontSpec`] directly from frozen font role + bundle.
pub fn diagram_font_spec_from_frozen(
    role: &ExportFontRoleSpec,
    fonts: &FrozenFontBundle,
) -> DiagramFontSpec {
    let primary_family = role.families.first().cloned().unwrap_or_default();
    let fallbacks = if role.families.len() > 1 {
        role.families[1..].to_vec()
    } else {
        Vec::new()
    };
    let extra_fonts = fonts
        .assets
        .iter()
        .filter(|a| role.face_ids.is_empty() || role.face_ids.iter().any(|id| id == &a.id))
        .map(FrozenFontAsset::to_diagram_blob)
        .collect();
    DiagramFontSpec {
        primary_family,
        fallbacks,
        size_px: role.size_px,
        weight: role.weight,
        line_height: role.line_height,
        font_generation: fonts.generation,
        extra_fonts,
    }
}

fn decode_hex_32(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}
