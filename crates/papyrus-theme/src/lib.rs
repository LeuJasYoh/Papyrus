use serde::{Deserialize, Serialize};
mod catalog;
mod contrast;
mod resolve;
mod schema;
pub use catalog::*;
pub use contrast::{composite, contrast};
pub use resolve::*;
pub use schema::*;
#[cfg(test)]
mod frozen;

impl Serialize for Color {
    fn serialize<S: serde::Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        ser.serialize_str(&self.to_hex())
    }
}
impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: serde::Deserializer<'de>>(des: D) -> Result<Self, D::Error> {
        let s = String::deserialize(des)?;
        if s.starts_with('#')
            && matches!(s.len(), 7 | 9)
            && s.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
            && let Some(c) = Self::from_hex(&s)
        {
            return Ok(c);
        }
        Err(serde::de::Error::custom("expected #RRGGBB or #RRGGBBAA"))
    }
}

/// Pure GPUI-independent RGBA color value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub fn from_hex(hex: &str) -> Option<Self> {
        let s = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
        if !s.is_ascii() {
            return None;
        }
        match s.len() {
            6 => {
                let r = u8::from_str_radix(&s[0..2], 16).ok()?;
                let g = u8::from_str_radix(&s[2..4], 16).ok()?;
                let b = u8::from_str_radix(&s[4..6], 16).ok()?;
                Some(Self::rgb(r, g, b))
            }
            8 => {
                let r = u8::from_str_radix(&s[0..2], 16).ok()?;
                let g = u8::from_str_radix(&s[2..4], 16).ok()?;
                let b = u8::from_str_radix(&s[4..6], 16).ok()?;
                let a = u8::from_str_radix(&s[6..8], 16).ok()?;
                Some(Self::rgba(r, g, b, a))
            }
            _ => None,
        }
    }

    pub fn to_hex(self) -> String {
        if self.a == 255 {
            format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
        } else {
            format!("#{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
        }
    }

    pub fn to_u32_rgb(self) -> u32 {
        (u32::from(self.r) << 16) | (u32::from(self.g) << 8) | u32::from(self.b)
    }
}

/// Built-in Papyrus document theme presets (`GitHub` + 4 `Papyrus TeX` book-typesetting presets).
/// Default light: `PapyrusTexFl`; default dark: `PapyrusTexFd`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeId {
    Github,
    #[default]
    PapyrusTexFl,
    PapyrusTexNl,
    PapyrusTexFd,
    PapyrusTexNd,
}

impl ThemeId {
    pub const ALL: [ThemeId; 5] = [
        ThemeId::Github,
        ThemeId::PapyrusTexFl,
        ThemeId::PapyrusTexNl,
        ThemeId::PapyrusTexFd,
        ThemeId::PapyrusTexNd,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Github => "github",
            Self::PapyrusTexFl => "papyrus-tex-fl",
            Self::PapyrusTexNl => "papyrus-tex-nl",
            Self::PapyrusTexFd => "papyrus-tex-fd",
            Self::PapyrusTexNd => "papyrus-tex-nd",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "github" => Some(Self::Github),
            "papyrus-tex-fl" => Some(Self::PapyrusTexFl),
            "papyrus-tex-nl" => Some(Self::PapyrusTexNl),
            "papyrus-tex-fd" => Some(Self::PapyrusTexFd),
            "papyrus-tex-nd" => Some(Self::PapyrusTexNd),
            _ => None,
        }
    }

    pub const fn display_name_zh(self) -> &'static str {
        match self {
            Self::Github => "GitHub",
            Self::PapyrusTexFl => "Papyrus TeX 浅色",
            Self::PapyrusTexNl => "Papyrus TeX 浅灰",
            Self::PapyrusTexFd => "Papyrus TeX 深色",
            Self::PapyrusTexNd => "Papyrus TeX 炭灰",
        }
    }

    pub const fn display_name_en(self) -> &'static str {
        match self {
            Self::Github => "GitHub",
            Self::PapyrusTexFl => "Papyrus TeX Light",
            Self::PapyrusTexNl => "Papyrus TeX Soft Light",
            Self::PapyrusTexFd => "Papyrus TeX Dark",
            Self::PapyrusTexNd => "Papyrus TeX Soft Dark",
        }
    }

    pub const fn is_dark(self) -> bool {
        matches!(self, Self::PapyrusTexFd | Self::PapyrusTexNd)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ShellAppearance {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResolvedShellMode {
    Light,
    Dark,
}

/// Decouples application shell light/dark mode from the active document theme.
pub fn resolve_document_theme(
    shell: ResolvedShellMode,
    light_id: ThemeId,
    use_separate_dark: bool,
    dark_id: ThemeId,
) -> ThemeId {
    match shell {
        ResolvedShellMode::Light => light_id,
        ResolvedShellMode::Dark => {
            if use_separate_dark {
                dark_id
            } else {
                light_id
            }
        }
    }
}

/// Semantic syntax highlighting palette for fenced code blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyntaxPalette {
    pub keyword: Color,
    pub ty: Color,
    pub string: Color,
    pub number: Color,
    pub comment: Color,
    pub function: Color,
    pub attribute: Color,
    pub operator: Color,
    pub punctuation: Color,
    pub constant: Color,
    pub tag: Color,
    pub variable: Color,
}

/// Shared semantic typography and color skeleton for Papyrus documents.
/// Consumed by `papyrus-editor`, `papyrus-typeset`, and `papyrus-media`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentTheme {
    pub id: String,
    pub is_dark: bool,
    pub syntax: SyntaxPalette,
    pub page_bg: Color,
    pub page_frame_border: Option<Color>,
    pub surface_bg: Color,
    pub popover_bg: Color,
    pub text_primary: Color,
    pub bold_color: Color,
    pub text_muted: Color,
    pub syntax_muted: Color,
    pub meta_color: Color,
    pub heading_color: Color,
    pub link_color: Color,
    pub selection_bg: Color,
    pub selection_fg: Color,
    pub active_item_bg: Color,
    pub active_item_fg: Color,
    pub caret_color: Color,
    pub border_color: Color,
    pub blockquote_border: Color,
    pub blockquote_bg: Color,
    pub blockquote_always_bar: bool,
    pub inline_code_bg: Color,
    pub code_block_bg: Color,
    pub code_block_border: Color,
    pub code_block_radius_px: f32,
    pub table_header_bg: Color,
    pub table_border: Color,
    pub table_three_line: bool,
    pub hr_color: Color,
    pub highlight_bg: Color,
    pub highlight_fg: Color,
    pub alert_note: Color,
    pub alert_tip: Color,
    pub alert_important: Color,
    pub alert_warning: Color,
    pub alert_caution: Color,
    pub writing_column_max_width_px: f32,
    pub base_font_size_px: f32,
    pub line_height: f32,
    pub paragraph_spacing_px: f32,
    pub heading_scales: [f32; 6],
    pub h1_centered: bool,
    pub heading_underline_h1_h2: bool,
    pub body_font_family: String,
    pub body_font_fallbacks: Vec<String>,
    pub mono_font_family: String,
    pub mono_font_fallbacks: Vec<String>,
    pub body_font_stack: String,
    pub mono_font_stack: String,
}

/// Discrete Windows zoom levels `-3..=6` matching 57%–298% body scaling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct ViewZoom {
    level: i8,
}

impl ViewZoom {
    pub const MIN_LEVEL: i8 = -3;
    pub const MAX_LEVEL: i8 = 6;
    pub const ZOOM_PERCENTAGES: [u16; 10] = [57, 69, 83, 100, 120, 144, 172, 207, 248, 298];

    pub const fn new(level: i8) -> Self {
        let clamped = if level < Self::MIN_LEVEL {
            Self::MIN_LEVEL
        } else if level > Self::MAX_LEVEL {
            Self::MAX_LEVEL
        } else {
            level
        };
        Self { level: clamped }
    }

    pub const fn level(self) -> i8 {
        self.level
    }

    pub const fn zoom_in(self) -> Self {
        Self::new(self.level.saturating_add(1))
    }

    pub const fn zoom_out(self) -> Self {
        Self::new(self.level.saturating_sub(1))
    }

    pub const fn reset() -> Self {
        Self { level: 0 }
    }

    pub const fn percent(self) -> u16 {
        let idx = (self.level - Self::MIN_LEVEL) as usize;
        Self::ZOOM_PERCENTAGES[idx]
    }

    pub fn factor(self) -> f32 {
        f32::from(self.percent()) / 100.0
    }

    /// Combines theme base font size (or clamped `custom_font_size_px` 9..=24)
    /// with the active zoom factor.
    pub fn effective_font_size_px(
        self,
        theme_base_px: f32,
        custom_font_size_px: Option<u8>,
    ) -> f32 {
        let base = match custom_font_size_px {
            Some(px) => f32::from(px.clamp(9, 24)),
            None => theme_base_px.max(1.0),
        };
        base * self.factor()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn preset(id: ThemeId) -> DocumentTheme {
        test_snapshot(id).document.clone()
    }
    #[test]
    fn frozen_legacy_fields() {
        let originals: std::collections::BTreeMap<String, DocumentTheme> =
            serde_json::from_str(super::frozen::ORIGINAL).unwrap();
        for id in ThemeId::ALL {
            assert_eq!(&preset(id), &originals[id.id()], "{}", id.id());
        }
    }

    #[test]
    fn color_hex_roundtrip() {
        let c = Color::from_hex("#3286FE").unwrap();
        assert_eq!(c, Color::rgb(0x32, 0x86, 0xFE));
        assert_eq!(c.to_hex(), "#3286FE");

        let ca = Color::from_hex("#3286FE80").unwrap();
        assert_eq!(ca, Color::rgba(0x32, 0x86, 0xFE, 0x80));
        assert_eq!(ca.to_hex(), "#3286FE80");
        assert!(Color::from_hex("#123").is_none());
    }

    #[test]
    fn four_presets_are_valid_and_distinct_light_dark() {
        for id in ThemeId::ALL {
            assert_eq!(ThemeId::from_id(id.id()), Some(id));
            let t = preset(id);
            assert_eq!(t.id, id.id());
            assert_eq!(t.is_dark, id.is_dark());
            assert!(t.writing_column_max_width_px >= 600.0);
            assert!(t.line_height > 1.2);
            assert!(!id.display_name_zh().is_empty());
            assert!(!id.display_name_en().is_empty());
        }
        assert!(!ThemeId::PapyrusTexFl.is_dark());
        assert!(!ThemeId::PapyrusTexNl.is_dark());
        assert!(ThemeId::PapyrusTexFd.is_dark());
        assert!(ThemeId::PapyrusTexNd.is_dark());
    }

    #[test]
    fn calibrated_presets_match_contract_card_geometry_and_surfaces() {
        let fl = preset(ThemeId::PapyrusTexFl);
        let nl = preset(ThemeId::PapyrusTexNl);
        let fd = preset(ThemeId::PapyrusTexFd);
        let nd = preset(ThemeId::PapyrusTexNd);

        // Full presets are monolithic (page == surface == code block bg).
        assert_eq!(fl.page_bg, fl.surface_bg);
        assert_eq!(fl.page_bg, fl.code_block_bg);
        assert_eq!(fd.page_bg, fd.surface_bg);
        assert_eq!(fd.page_bg, fd.code_block_bg);

        // Normal presets elevate sidebar and code fences subtly.
        assert_ne!(nl.page_bg, nl.surface_bg);
        assert_eq!(nl.surface_bg, nl.code_block_bg);
        assert_ne!(nd.page_bg, nd.surface_bg);
        assert_eq!(nd.surface_bg, nd.code_block_bg);

        // Dark themes render bold text brighter than regular body text.
        assert_eq!(fd.bold_color, Color::rgb(0xFF, 0xFF, 0xFF));
        assert_eq!(nd.bold_color, Color::rgb(0xFF, 0xFF, 0xFF));
        assert_eq!(fd.text_primary, Color::rgb(0xB4, 0xB4, 0xB4));

        // Shared typography rhythm across all 4 presets.
        for t in [fl, nl, fd, nd] {
            assert!((t.base_font_size_px - 16.1).abs() < 0.01);
            assert!((t.line_height - 1.618).abs() < 0.001);
            assert!((t.writing_column_max_width_px - 832.0).abs() < 0.1);
            assert_eq!(t.code_block_radius_px, 0.0);
            assert!(t.h1_centered);
            assert!(t.table_three_line);
            assert!(t.page_frame_border.is_some());
        }
        assert!(preset(ThemeId::Github).page_frame_border.is_none());
    }

    #[test]
    fn shell_appearance_decouples_from_document_theme() {
        assert_eq!(
            resolve_document_theme(
                ResolvedShellMode::Light,
                ThemeId::PapyrusTexFl,
                true,
                ThemeId::PapyrusTexFd,
            ),
            ThemeId::PapyrusTexFl
        );
        assert_eq!(
            resolve_document_theme(
                ResolvedShellMode::Dark,
                ThemeId::PapyrusTexFl,
                true,
                ThemeId::PapyrusTexFd,
            ),
            ThemeId::PapyrusTexFd
        );
        assert_eq!(
            resolve_document_theme(
                ResolvedShellMode::Dark,
                ThemeId::PapyrusTexNl,
                false,
                ThemeId::PapyrusTexFd,
            ),
            ThemeId::PapyrusTexNl
        );
    }

    #[test]
    fn view_zoom_discrete_levels_and_font_multiplication() {
        let mut z = ViewZoom::default();
        assert_eq!(z.level(), 0);
        assert_eq!(z.percent(), 100);

        for (i, &expected) in ViewZoom::ZOOM_PERCENTAGES.iter().enumerate() {
            let level = ViewZoom::MIN_LEVEL + i as i8;
            assert_eq!(ViewZoom::new(level).percent(), expected);
        }

        // Clamping at boundaries.
        assert_eq!(ViewZoom::new(-99).level(), -3);
        assert_eq!(ViewZoom::new(99).level(), 6);
        z = ViewZoom::new(6).zoom_in();
        assert_eq!(z.percent(), 298);
        z = ViewZoom::new(-3).zoom_out();
        assert_eq!(z.percent(), 57);

        // Multiplication with custom font size clamped 9..=24.
        let z120 = ViewZoom::new(1);
        assert!((z120.effective_font_size_px(16.0, Some(20)) - 24.0).abs() < 0.01);
        assert!((z120.effective_font_size_px(16.0, Some(50)) - 28.8).abs() < 0.01);
    }
}
