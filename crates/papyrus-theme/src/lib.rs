use serde::{Deserialize, Serialize};

/// Pure GPUI-independent RGBA color value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

const LIGHT_SYNTAX: SyntaxPalette = SyntaxPalette {
    keyword: Color::rgb(0xCF, 0x22, 0x2E),
    ty: Color::rgb(0x95, 0x38, 0x00),
    string: Color::rgb(0x0A, 0x30, 0x69),
    number: Color::rgb(0x05, 0x50, 0xAE),
    comment: Color::rgb(0x6E, 0x77, 0x81),
    function: Color::rgb(0x82, 0x50, 0xDF),
    attribute: Color::rgb(0x11, 0x63, 0x29),
    operator: Color::rgb(0xCF, 0x22, 0x2E),
    punctuation: Color::rgb(0x57, 0x60, 0x6A),
    constant: Color::rgb(0x05, 0x50, 0xAE),
    tag: Color::rgb(0x11, 0x63, 0x29),
    variable: Color::rgb(0x95, 0x38, 0x00),
};

const DARK_SYNTAX: SyntaxPalette = SyntaxPalette {
    keyword: Color::rgb(0xFF, 0x7B, 0x72),
    ty: Color::rgb(0xFF, 0xA6, 0x57),
    string: Color::rgb(0xA5, 0xD6, 0xFF),
    number: Color::rgb(0x79, 0xC0, 0xFF),
    comment: Color::rgb(0x8B, 0x94, 0x9E),
    function: Color::rgb(0xD2, 0xA8, 0xFF),
    attribute: Color::rgb(0x7E, 0xE7, 0x87),
    operator: Color::rgb(0xFF, 0x7B, 0x72),
    punctuation: Color::rgb(0x8B, 0x94, 0x9E),
    constant: Color::rgb(0x79, 0xC0, 0xFF),
    tag: Color::rgb(0x7E, 0xE7, 0x87),
    variable: Color::rgb(0xFF, 0xA6, 0x57),
};

/// Shared semantic typography and color skeleton for Papyrus documents.
/// Consumed by `papyrus-editor`, `papyrus-typeset`, and `papyrus-media`.
#[derive(Debug, Clone, PartialEq)]
pub struct DocumentTheme {
    pub id: ThemeId,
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
    pub body_font_family: &'static str,
    pub body_font_fallbacks: &'static [&'static str],
    pub mono_font_family: &'static str,
    pub mono_font_fallbacks: &'static [&'static str],
    pub body_font_stack: &'static str,
    pub mono_font_stack: &'static str,
}

const SERIF_PRIMARY: &str = "Times New Roman";
const SERIF_FALLBACKS: &[&str] = &["Source Han Serif SC", "PingFang SC", "Microsoft YaHei"];
const SANS_PRIMARY: &str = "Segoe UI";
const SANS_FALLBACKS: &[&str] = &["Microsoft YaHei UI", "PingFang SC", "Arial"];
const MONO_PRIMARY: &str = "Consolas";
const MONO_FALLBACKS: &[&str] = &[
    "Cascadia Mono",
    "Source Han Serif SC",
    "PingFang SC",
    "Microsoft YaHei",
];
const SERIF_STACK: &str = "'Times New Roman', Georgia, Cambria, 'Source Han Serif SC', 'Noto Serif CJK SC', 'Songti SC', 'Microsoft YaHei UI', serif";
const SANS_STACK: &str =
    "'Segoe UI', 'Microsoft YaHei UI', 'PingFang SC', Helvetica, Arial, sans-serif";
const MONO_STACK: &str = "'Cascadia Mono', Consolas, 'Courier New', monospace";

const HEADING_SCALES: [f32; 6] = [1.90, 1.50, 1.25, 1.15, 1.10, 1.10];
const GITHUB_HEADING_SCALES: [f32; 6] = [2.25, 1.75, 1.50, 1.25, 1.00, 1.00];

const ALERT_NOTE: Color = Color::rgb(0x09, 0x69, 0xDA);
const ALERT_TIP: Color = Color::rgb(0x1F, 0x88, 0x3D);
const ALERT_IMPORTANT: Color = Color::rgb(0x82, 0x50, 0xDF);
const ALERT_WARNING: Color = Color::rgb(0x9A, 0x67, 0x00);
const ALERT_CAUTION: Color = Color::rgb(0xCF, 0x22, 0x2E);

const DARK_ALERT_NOTE: Color = Color::rgb(0x58, 0xA6, 0xFF);
const DARK_ALERT_TIP: Color = Color::rgb(0x3F, 0xB9, 0x50);
const DARK_ALERT_IMPORTANT: Color = Color::rgb(0xA3, 0x71, 0xF7);
const DARK_ALERT_WARNING: Color = Color::rgb(0xD2, 0x99, 0x22);
const DARK_ALERT_CAUTION: Color = Color::rgb(0xF8, 0x51, 0x49);

pub fn preset(id: ThemeId) -> DocumentTheme {
    match id {
        ThemeId::Github => DocumentTheme {
            id,
            is_dark: false,
            syntax: LIGHT_SYNTAX,
            page_bg: Color::rgb(0xFF, 0xFF, 0xFF),
            page_frame_border: None,
            surface_bg: Color::rgb(0xFA, 0xFA, 0xFA),
            popover_bg: Color::rgb(0xFF, 0xFF, 0xFF),
            text_primary: Color::rgb(0x33, 0x33, 0x33),
            bold_color: Color::rgb(0x22, 0x22, 0x22),
            text_muted: Color::rgb(0x77, 0x77, 0x77),
            syntax_muted: Color::rgb(0xA7, 0xA7, 0xA7),
            meta_color: Color::rgb(0xB4, 0x65, 0x4D),
            heading_color: Color::rgb(0x22, 0x22, 0x22),
            link_color: Color::rgb(0x41, 0x83, 0xC4),
            selection_bg: Color::rgb(0xB5, 0xD6, 0xFC),
            selection_fg: Color::rgb(0x00, 0x00, 0x00),
            active_item_bg: Color::rgb(0xE6, 0xF0, 0xFE),
            active_item_fg: Color::rgb(0x22, 0x22, 0x22),
            caret_color: Color::rgb(0x33, 0x33, 0x33),
            border_color: Color::rgb(0xEE, 0xEE, 0xEE),
            blockquote_border: Color::rgb(0xDF, 0xE2, 0xE5),
            blockquote_bg: Color::rgb(0xFF, 0xFF, 0xFF),
            blockquote_always_bar: true,
            inline_code_bg: Color::rgb(0xF3, 0xF4, 0xF4),
            code_block_bg: Color::rgb(0xF8, 0xF8, 0xF8),
            code_block_border: Color::rgb(0xE7, 0xEA, 0xED),
            code_block_radius_px: 3.0,
            table_header_bg: Color::rgb(0xF8, 0xF8, 0xF8),
            table_border: Color::rgb(0xDF, 0xE2, 0xE5),
            table_three_line: false,
            hr_color: Color::rgb(0xE7, 0xE7, 0xE7),
            highlight_bg: Color::rgb(0xFF, 0xFF, 0x00),
            highlight_fg: Color::rgb(0x00, 0x00, 0x00),
            alert_note: ALERT_NOTE,
            alert_tip: ALERT_TIP,
            alert_important: ALERT_IMPORTANT,
            alert_warning: ALERT_WARNING,
            alert_caution: ALERT_CAUTION,
            writing_column_max_width_px: 860.0,
            base_font_size_px: 16.0,
            line_height: 1.6,
            paragraph_spacing_px: 13.0,
            heading_scales: GITHUB_HEADING_SCALES,
            h1_centered: false,
            heading_underline_h1_h2: true,
            body_font_family: SANS_PRIMARY,
            body_font_fallbacks: SANS_FALLBACKS,
            mono_font_family: MONO_PRIMARY,
            mono_font_fallbacks: MONO_FALLBACKS,
            body_font_stack: SANS_STACK,
            mono_font_stack: MONO_STACK,
        },
        ThemeId::PapyrusTexFl => DocumentTheme {
            id,
            is_dark: false,
            syntax: LIGHT_SYNTAX,
            page_bg: Color::rgb(0xFF, 0xFF, 0xFF),
            page_frame_border: Some(Color::rgb(0xA8, 0xA8, 0xA8)),
            surface_bg: Color::rgb(0xFF, 0xFF, 0xFF),
            popover_bg: Color::rgb(0xFF, 0xFF, 0xFF),
            text_primary: Color::rgb(0x00, 0x00, 0x00),
            bold_color: Color::rgb(0x00, 0x00, 0x00),
            text_muted: Color::rgb(0x66, 0x66, 0x66),
            syntax_muted: Color::rgb(0xC7, 0xC5, 0xC5),
            meta_color: Color::rgb(0x5B, 0x80, 0x8D),
            heading_color: Color::rgb(0x00, 0x00, 0x00),
            link_color: Color::rgb(0x7E, 0x8B, 0x92),
            selection_bg: Color::rgb(0xDA, 0xE3, 0xEA),
            selection_fg: Color::rgb(0x00, 0x00, 0x00),
            active_item_bg: Color::rgb(0xC0, 0xC0, 0xC0),
            active_item_fg: Color::rgb(0x00, 0x00, 0x00),
            caret_color: Color::rgb(0x00, 0x00, 0x00),
            border_color: Color::rgb(0xEA, 0xEA, 0xEA),
            blockquote_border: Color::rgb(0xB3, 0xB3, 0xB3),
            blockquote_bg: Color::rgb(0xFF, 0xFF, 0xFF),
            blockquote_always_bar: false,
            inline_code_bg: Color::rgb(0xEE, 0xEE, 0xEE),
            code_block_bg: Color::rgb(0xFF, 0xFF, 0xFF),
            code_block_border: Color::rgb(0x80, 0x80, 0x80),
            code_block_radius_px: 0.0,
            table_header_bg: Color::rgb(0xFF, 0xFF, 0xFF),
            table_border: Color::rgb(0x00, 0x00, 0x00),
            table_three_line: true,
            hr_color: Color::rgb(0x00, 0x00, 0x00),
            highlight_bg: Color::rgb(0xFF, 0xFF, 0x00),
            highlight_fg: Color::rgb(0x00, 0x00, 0x00),
            alert_note: ALERT_NOTE,
            alert_tip: ALERT_TIP,
            alert_important: ALERT_IMPORTANT,
            alert_warning: ALERT_WARNING,
            alert_caution: ALERT_CAUTION,
            writing_column_max_width_px: 832.0,
            base_font_size_px: 16.1,
            line_height: 1.618,
            paragraph_spacing_px: 16.1,
            heading_scales: HEADING_SCALES,
            h1_centered: true,
            heading_underline_h1_h2: false,
            body_font_family: SERIF_PRIMARY,
            body_font_fallbacks: SERIF_FALLBACKS,
            mono_font_family: MONO_PRIMARY,
            mono_font_fallbacks: MONO_FALLBACKS,
            body_font_stack: SERIF_STACK,
            mono_font_stack: MONO_STACK,
        },
        ThemeId::PapyrusTexNl => DocumentTheme {
            id,
            is_dark: false,
            syntax: LIGHT_SYNTAX,
            page_bg: Color::rgb(0xFF, 0xFF, 0xFF),
            page_frame_border: Some(Color::rgb(0xA8, 0xA8, 0xA8)),
            surface_bg: Color::rgb(0xFA, 0xFA, 0xFA),
            popover_bg: Color::rgb(0xFF, 0xFF, 0xFF),
            text_primary: Color::rgb(0x00, 0x00, 0x00),
            bold_color: Color::rgb(0x00, 0x00, 0x00),
            text_muted: Color::rgb(0x66, 0x66, 0x66),
            syntax_muted: Color::rgb(0xC7, 0xC5, 0xC5),
            meta_color: Color::rgb(0x5B, 0x80, 0x8D),
            heading_color: Color::rgb(0x00, 0x00, 0x00),
            link_color: Color::rgb(0x7E, 0x8B, 0x92),
            selection_bg: Color::rgb(0xDA, 0xE3, 0xEA),
            selection_fg: Color::rgb(0x00, 0x00, 0x00),
            active_item_bg: Color::rgb(0xF0, 0xF0, 0xF0),
            active_item_fg: Color::rgb(0x00, 0x00, 0x00),
            caret_color: Color::rgb(0x00, 0x00, 0x00),
            border_color: Color::rgb(0xE6, 0xE6, 0xE6),
            blockquote_border: Color::rgb(0xB3, 0xB3, 0xB3),
            blockquote_bg: Color::rgb(0xFF, 0xFF, 0xFF),
            blockquote_always_bar: false,
            inline_code_bg: Color::rgb(0xEE, 0xEE, 0xEE),
            code_block_bg: Color::rgb(0xFA, 0xFA, 0xFA),
            code_block_border: Color::rgb(0x7D, 0x7D, 0x7D),
            code_block_radius_px: 0.0,
            table_header_bg: Color::rgb(0xFF, 0xFF, 0xFF),
            table_border: Color::rgb(0x00, 0x00, 0x00),
            table_three_line: true,
            hr_color: Color::rgb(0x00, 0x00, 0x00),
            highlight_bg: Color::rgb(0xFF, 0xFF, 0x00),
            highlight_fg: Color::rgb(0x00, 0x00, 0x00),
            alert_note: ALERT_NOTE,
            alert_tip: ALERT_TIP,
            alert_important: ALERT_IMPORTANT,
            alert_warning: ALERT_WARNING,
            alert_caution: ALERT_CAUTION,
            writing_column_max_width_px: 832.0,
            base_font_size_px: 16.1,
            line_height: 1.618,
            paragraph_spacing_px: 16.1,
            heading_scales: HEADING_SCALES,
            h1_centered: true,
            heading_underline_h1_h2: false,
            body_font_family: SERIF_PRIMARY,
            body_font_fallbacks: SERIF_FALLBACKS,
            mono_font_family: MONO_PRIMARY,
            mono_font_fallbacks: MONO_FALLBACKS,
            body_font_stack: SERIF_STACK,
            mono_font_stack: MONO_STACK,
        },
        ThemeId::PapyrusTexFd => DocumentTheme {
            id,
            is_dark: true,
            syntax: DARK_SYNTAX,
            page_bg: Color::rgb(0x22, 0x22, 0x22),
            page_frame_border: Some(Color::rgb(0xB4, 0xB4, 0xB4)),
            surface_bg: Color::rgb(0x22, 0x22, 0x22),
            popover_bg: Color::rgb(0x2A, 0x2A, 0x2A),
            text_primary: Color::rgb(0xB4, 0xB4, 0xB4),
            bold_color: Color::rgb(0xFF, 0xFF, 0xFF),
            text_muted: Color::rgb(0x80, 0x80, 0x80),
            syntax_muted: Color::rgb(0x68, 0x68, 0x68),
            meta_color: Color::rgb(0x7D, 0xA3, 0xB0),
            heading_color: Color::rgb(0xC8, 0xC8, 0xC8),
            link_color: Color::rgb(0x80, 0x80, 0x80),
            selection_bg: Color::rgb(0x46, 0x46, 0x46),
            selection_fg: Color::rgb(0xFF, 0xFF, 0xFF),
            active_item_bg: Color::rgb(0x46, 0x46, 0x46),
            active_item_fg: Color::rgb(0xFF, 0xFF, 0xFF),
            caret_color: Color::rgb(0xB4, 0xB4, 0xB4),
            border_color: Color::rgb(0x36, 0x36, 0x36),
            blockquote_border: Color::rgb(0xB3, 0xB3, 0xB3),
            blockquote_bg: Color::rgb(0x22, 0x22, 0x22),
            blockquote_always_bar: false,
            inline_code_bg: Color::rgb(0x49, 0x49, 0x49),
            code_block_bg: Color::rgb(0x22, 0x22, 0x22),
            code_block_border: Color::rgb(0x91, 0x91, 0x91),
            code_block_radius_px: 0.0,
            table_header_bg: Color::rgb(0x22, 0x22, 0x22),
            table_border: Color::rgb(0xB4, 0xB4, 0xB4),
            table_three_line: true,
            hr_color: Color::rgb(0xB4, 0xB4, 0xB4),
            highlight_bg: Color::rgb(0x5C, 0x52, 0x18),
            highlight_fg: Color::rgb(0xF2, 0xEC, 0xBF),
            alert_note: DARK_ALERT_NOTE,
            alert_tip: DARK_ALERT_TIP,
            alert_important: DARK_ALERT_IMPORTANT,
            alert_warning: DARK_ALERT_WARNING,
            alert_caution: DARK_ALERT_CAUTION,
            writing_column_max_width_px: 832.0,
            base_font_size_px: 16.1,
            line_height: 1.618,
            paragraph_spacing_px: 16.1,
            heading_scales: HEADING_SCALES,
            h1_centered: true,
            heading_underline_h1_h2: false,
            body_font_family: SERIF_PRIMARY,
            body_font_fallbacks: SERIF_FALLBACKS,
            mono_font_family: MONO_PRIMARY,
            mono_font_fallbacks: MONO_FALLBACKS,
            body_font_stack: SERIF_STACK,
            mono_font_stack: MONO_STACK,
        },
        ThemeId::PapyrusTexNd => DocumentTheme {
            id,
            is_dark: true,
            syntax: DARK_SYNTAX,
            page_bg: Color::rgb(0x28, 0x28, 0x28),
            page_frame_border: Some(Color::rgb(0xB4, 0xB4, 0xB4)),
            surface_bg: Color::rgb(0x32, 0x32, 0x32),
            popover_bg: Color::rgb(0x32, 0x32, 0x32),
            text_primary: Color::rgb(0xB4, 0xB4, 0xB4),
            bold_color: Color::rgb(0xFF, 0xFF, 0xFF),
            text_muted: Color::rgb(0x80, 0x80, 0x80),
            syntax_muted: Color::rgb(0x6E, 0x6E, 0x6E),
            meta_color: Color::rgb(0x7D, 0xA3, 0xB0),
            heading_color: Color::rgb(0xC8, 0xC8, 0xC8),
            link_color: Color::rgb(0x80, 0x80, 0x80),
            selection_bg: Color::rgb(0x46, 0x46, 0x46),
            selection_fg: Color::rgb(0xFF, 0xFF, 0xFF),
            active_item_bg: Color::rgb(0x46, 0x46, 0x46),
            active_item_fg: Color::rgb(0xFF, 0xFF, 0xFF),
            caret_color: Color::rgb(0xB4, 0xB4, 0xB4),
            border_color: Color::rgb(0x3E, 0x3E, 0x3E),
            blockquote_border: Color::rgb(0xB3, 0xB3, 0xB3),
            blockquote_bg: Color::rgb(0x28, 0x28, 0x28),
            blockquote_always_bar: false,
            inline_code_bg: Color::rgb(0x46, 0x46, 0x46),
            code_block_bg: Color::rgb(0x32, 0x32, 0x32),
            code_block_border: Color::rgb(0x99, 0x99, 0x99),
            code_block_radius_px: 0.0,
            table_header_bg: Color::rgb(0x28, 0x28, 0x28),
            table_border: Color::rgb(0xB4, 0xB4, 0xB4),
            table_three_line: true,
            hr_color: Color::rgb(0xB4, 0xB4, 0xB4),
            highlight_bg: Color::rgb(0x5C, 0x52, 0x18),
            highlight_fg: Color::rgb(0xF2, 0xEC, 0xBF),
            alert_note: DARK_ALERT_NOTE,
            alert_tip: DARK_ALERT_TIP,
            alert_important: DARK_ALERT_IMPORTANT,
            alert_warning: DARK_ALERT_WARNING,
            alert_caution: DARK_ALERT_CAUTION,
            writing_column_max_width_px: 832.0,
            base_font_size_px: 16.1,
            line_height: 1.618,
            paragraph_spacing_px: 16.1,
            heading_scales: HEADING_SCALES,
            h1_centered: true,
            heading_underline_h1_h2: false,
            body_font_family: SERIF_PRIMARY,
            body_font_fallbacks: SERIF_FALLBACKS,
            mono_font_family: MONO_PRIMARY,
            mono_font_fallbacks: MONO_FALLBACKS,
            body_font_stack: SERIF_STACK,
            mono_font_stack: MONO_STACK,
        },
    }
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
            assert_eq!(t.id, id);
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
