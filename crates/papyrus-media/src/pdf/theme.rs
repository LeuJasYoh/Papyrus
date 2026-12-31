//! Typographic print themes and M5c export theme resolution for native PDF export.

use papyrus_typeset::highlight::TokenKind;
use pulldown_cmark::BlockQuoteKind;

use crate::render_snapshot::{ExportColor, ExportContext, ExportPaperPattern, ExportStyleMode};

/// Available built-in PDF print theme presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PdfThemeId {
    /// Clean modern Chinese technical document style (default).
    #[default]
    Technical,
    /// Classic Chinese book / academic serif typography with three-line tables.
    Classic,
}

impl PdfThemeId {
    pub fn from_name(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "classic" | "academic" | "serif" | "book" | "tex" | "papyrus-tex-fl"
            | "papyrus-tex-nl" => Self::Classic,
            _ => Self::Technical,
        }
    }
}

/// Optional vector paper pattern (dot grid or ruled lines) in PDF points.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct PdfPaperPatternSpec {
    pub(super) pattern: ExportPaperPattern,
    pub(super) color_rgb: [u8; 3],
    pub(super) opacity: f32,
    pub(super) spacing_pt: f32,
    pub(super) dot_radius_pt: f32,
    pub(super) rule_width_pt: f32,
}

/// Complete immutable typographic token set for a PDF print theme.
#[derive(Debug, Clone)]
pub(super) struct PdfTheme {
    pub(super) margin_x: f32,
    pub(super) margin_top: f32,
    pub(super) margin_bottom: f32,
    pub(super) serif_body: bool,
    pub(super) body_size: f32,
    pub(super) body_lh: f32,
    pub(super) para_gap: f32,
    pub(super) heading_sizes: [f32; 6],
    pub(super) heading_color: String,
    pub(super) heading_rule_color: String,
    pub(super) body_color: String,
    pub(super) muted_color: String,
    pub(super) code_size: f32,
    pub(super) code_lh: f32,
    pub(super) code_pad_x: f32,
    pub(super) code_pad_y: f32,
    pub(super) code_bg: String,
    pub(super) code_border: String,
    pub(super) table_size: f32,
    pub(super) table_lh: f32,
    pub(super) table_pad_x: f32,
    pub(super) table_pad_y: f32,
    pub(super) table_header_bg: String,
    pub(super) table_border: String,
    pub(super) table_header_rule: String,
    /// Use academic three-line horizontal rules on non-merged Markdown tables.
    pub(super) three_line_simple_tables: bool,
    pub(super) quote_bar: String,
    pub(super) quote_color: String,
    pub(super) rule_color: String,
    pub(super) accent_link: String,
    pub(super) footer_color: String,
    pub(super) show_page_numbers: bool,
    pub(super) is_dark: bool,
    pub(super) paper_bg: String,
    pub(super) paper_bg_rgb: [u8; 3],
    pub(super) h1_centered: bool,
    pub(super) heading_underline_h1_h2: bool,
    pub(super) highlight_rgb: [u8; 3],
    pub(super) highlight_opacity: f32,
    pub(super) highlight_fg_rgb: [u8; 3],
    pub(super) link_rgb: [u8; 3],
    pub(super) syntax_comment_rgb: [u8; 3],
    pub(super) syntax_keyword_rgb: [u8; 3],
    pub(super) syntax_string_rgb: [u8; 3],
    pub(super) syntax_annotation_rgb: [u8; 3],
    pub(super) paper_pattern: PdfPaperPatternSpec,
    pub(super) body_families_css: String,
    pub(super) mono_families_css: String,
    pub(super) math_default_ink: [f32; 4],
    pub(super) inline_math_default_ink: [f32; 4],
}

impl PdfTheme {
    pub(super) fn resolve(id: PdfThemeId, show_page_numbers: bool) -> Self {
        let default_math_ink = [25.0 / 255.0, 25.0 / 255.0, 25.0 / 255.0, 1.0];
        let plain_pattern = PdfPaperPatternSpec {
            pattern: ExportPaperPattern::Plain,
            color_rgb: [216, 222, 230],
            opacity: 0.0,
            spacing_pt: 18.0,
            dot_radius_pt: 0.75,
            rule_width_pt: 0.5,
        };
        match id {
            PdfThemeId::Technical => Self {
                margin_x: 56.7,
                margin_top: 56.7,
                margin_bottom: 58.0,
                serif_body: false,
                body_size: 10.5,
                body_lh: 17.5,
                para_gap: 7.5,
                heading_sizes: [20.5, 16.0, 13.5, 12.0, 11.0, 10.5],
                heading_color: "#1B2430".to_owned(),
                heading_rule_color: "#DCE2E8".to_owned(),
                body_color: "#22262C".to_owned(),
                muted_color: "#5D6673".to_owned(),
                code_size: 9.0,
                code_lh: 13.8,
                code_pad_x: 9.0,
                code_pad_y: 5.5,
                code_bg: "#F6F8FA".to_owned(),
                code_border: "#E1E6EC".to_owned(),
                table_size: 9.5,
                table_lh: 14.5,
                table_pad_x: 6.5,
                table_pad_y: 4.5,
                table_header_bg: "#F3F5F8".to_owned(),
                table_border: "#D4DAE1".to_owned(),
                table_header_rule: "#9AA5B4".to_owned(),
                three_line_simple_tables: false,
                quote_bar: "#B8C4D0".to_owned(),
                quote_color: "#4E5968".to_owned(),
                rule_color: "#D8DEE6".to_owned(),
                accent_link: "#1F5F99".to_owned(),
                footer_color: "#8A94A2".to_owned(),
                show_page_numbers,
                is_dark: false,
                paper_bg: "#FFFFFF".to_owned(),
                paper_bg_rgb: [255, 255, 255],
                h1_centered: false,
                heading_underline_h1_h2: true,
                highlight_rgb: [254, 240, 138],
                highlight_opacity: 0.72,
                highlight_fg_rgb: [133, 77, 14],
                link_rgb: [0x1F, 0x5F, 0x99],
                syntax_comment_rgb: [0x6E, 0x77, 0x81],
                syntax_keyword_rgb: [0xCF, 0x22, 0x2E],
                syntax_string_rgb: [0x0A, 0x30, 0x69],
                syntax_annotation_rgb: [0x95, 0x38, 0x00],
                paper_pattern: plain_pattern,
                body_families_css: super::SANS_FAMILIES.to_owned(),
                mono_families_css: super::MONO_FAMILIES.to_owned(),
                math_default_ink: default_math_ink,
                inline_math_default_ink: default_math_ink,
            },
            PdfThemeId::Classic => Self {
                margin_x: 62.0,
                margin_top: 62.0,
                margin_bottom: 62.0,
                serif_body: true,
                body_size: 11.0,
                body_lh: 18.8,
                para_gap: 8.0,
                heading_sizes: [21.0, 16.5, 13.5, 12.0, 11.0, 11.0],
                heading_color: "#1F1D1A".to_owned(),
                heading_rule_color: "#DDD7CC".to_owned(),
                body_color: "#24211D".to_owned(),
                muted_color: "#635D54".to_owned(),
                code_size: 9.0,
                code_lh: 13.8,
                code_pad_x: 9.0,
                code_pad_y: 5.5,
                code_bg: "#F7F5F0".to_owned(),
                code_border: "#E3DDD2".to_owned(),
                table_size: 9.6,
                table_lh: 15.0,
                table_pad_x: 6.5,
                table_pad_y: 4.8,
                table_header_bg: "#F6F4EE".to_owned(),
                table_border: "#D5CFC4".to_owned(),
                table_header_rule: "#4A453E".to_owned(),
                three_line_simple_tables: true,
                quote_bar: "#C0B7A7".to_owned(),
                quote_color: "#575148".to_owned(),
                rule_color: "#DCD6CB".to_owned(),
                accent_link: "#295C7A".to_owned(),
                footer_color: "#8E877B".to_owned(),
                show_page_numbers,
                is_dark: false,
                paper_bg: "#FFFFFF".to_owned(),
                paper_bg_rgb: [255, 255, 255],
                h1_centered: false,
                heading_underline_h1_h2: true,
                highlight_rgb: [254, 240, 138],
                highlight_opacity: 0.72,
                highlight_fg_rgb: [133, 77, 14],
                link_rgb: [0x29, 0x5C, 0x7A],
                syntax_comment_rgb: [0x6E, 0x77, 0x81],
                syntax_keyword_rgb: [0xCF, 0x22, 0x2E],
                syntax_string_rgb: [0x0A, 0x30, 0x69],
                syntax_annotation_rgb: [0x95, 0x38, 0x00],
                paper_pattern: plain_pattern,
                body_families_css: super::SERIF_FAMILIES.to_owned(),
                mono_families_css: super::MONO_FAMILIES.to_owned(),
                math_default_ink: default_math_ink,
                inline_math_default_ink: default_math_ink,
            },
        }
    }

    pub(super) fn from_export_context(ctx: &ExportContext) -> Self {
        if matches!(
            ctx.presentation.style,
            ExportStyleMode::ExistingPreset { .. }
        ) {
            return Self::resolve(ctx.effective_pdf_options().theme, ctx.pdf_show_page_numbers);
        }

        let t = &ctx.theme;
        // Defensive PrintLight guard: `papyrus-app` already resolves PrintLight to
        // the active theme's light variant via `papyrus-theme`, but if a headless
        // caller passes a dark snapshot under `PrintLight`, fall back to light paper/ink
        // while preserving typography & font roles.
        let light_fallback = (ctx.presentation.style == ExportStyleMode::PrintLight && t.is_dark)
            .then(|| crate::render_snapshot::ExportThemeSnapshot::fallback(false));
        let (is_dark, paper, ink, math_default_ink, inline_math_default_ink) =
            if let Some(ref fb) = light_fallback {
                (
                    false,
                    &fb.paper,
                    &fb.ink,
                    fb.math_default_ink,
                    fb.inline_math_default_ink,
                )
            } else {
                (
                    t.is_dark,
                    &t.paper,
                    &t.ink,
                    t.math_default_ink,
                    t.inline_math_default_ink,
                )
            };
        const PX_TO_PT: f32 = 0.75;
        let body_size = (t.body_role.size_px * PX_TO_PT).clamp(8.0, 20.0);
        let body_lh = (body_size * t.body_role.line_height).clamp(body_size * 1.2, body_size * 2.5);
        let code_size = (t.code_role.size_px * PX_TO_PT).clamp(7.5, 16.0);
        let code_lh =
            (code_size * t.code_role.line_height).clamp(code_size * 1.25, code_size * 2.2);
        let para_gap = (body_size * t.typography.paragraph_gap_em).clamp(4.0, 18.0);
        let heading_sizes = std::array::from_fn(|i| {
            (body_size * t.typography.heading_scales[i]).clamp(body_size, 28.0)
        });
        let table_size = (body_size * 0.85).clamp(8.5, 11.5);
        let table_lh = table_size * 1.55;
        let serif_body = is_serif_stack(&t.body_role.css_stack, &t.body_role.families);

        let highlight_fg_rgb = if t.typography.highlight_uses_body {
            rgb(ink.body)
        } else {
            rgb(ink.heading)
        };

        let spacing_pt = (t.paper.spacing_px * PX_TO_PT).clamp(6.0, 72.0);
        let dot_radius_pt = (t.paper.dot_radius_px * PX_TO_PT).clamp(0.25, 4.0);
        let rule_width_pt = (t.paper.rule_width_px * PX_TO_PT).clamp(0.2, 3.0);
        let paper_pattern = if ctx.presentation.paper_pattern {
            PdfPaperPatternSpec {
                pattern: t.paper.pattern,
                color_rgb: rgb(if light_fallback.is_some() {
                    paper.pattern_color
                } else {
                    t.paper.pattern_color
                }),
                opacity: t.paper.pattern_opacity.clamp(0.0, 1.0),
                spacing_pt,
                dot_radius_pt,
                rule_width_pt,
            }
        } else {
            PdfPaperPatternSpec {
                pattern: ExportPaperPattern::Plain,
                color_rgb: rgb(paper.pattern_color),
                opacity: 0.0,
                spacing_pt,
                dot_radius_pt,
                rule_width_pt,
            }
        };

        let body_families_css = if !t.body_role.css_stack.trim().is_empty() {
            t.body_role.css_stack.clone()
        } else if serif_body {
            super::SERIF_FAMILIES.to_owned()
        } else {
            super::SANS_FAMILIES.to_owned()
        };
        let mono_families_css = if !t.code_role.css_stack.trim().is_empty() {
            t.code_role.css_stack.clone()
        } else {
            super::MONO_FAMILIES.to_owned()
        };

        Self {
            margin_x: 58.0,
            margin_top: 58.0,
            margin_bottom: 60.0,
            serif_body,
            body_size,
            body_lh,
            para_gap,
            heading_sizes,
            heading_color: rgb_hex(ink.heading),
            heading_rule_color: rgb_hex(ink.rule),
            body_color: rgb_hex(ink.body),
            muted_color: rgb_hex(ink.secondary),
            code_size,
            code_lh,
            code_pad_x: 9.0,
            code_pad_y: 5.5,
            code_bg: rgb_hex(paper.code),
            code_border: rgb_hex(ink.rule),
            table_size,
            table_lh,
            table_pad_x: 6.5,
            table_pad_y: 4.8,
            table_header_bg: rgb_hex(paper.surface),
            table_border: rgb_hex(ink.rule),
            table_header_rule: rgb_hex(ink.heading),
            three_line_simple_tables: t.typography.table_three_line,
            quote_bar: rgb_hex(ink.rule),
            quote_color: rgb_hex(ink.secondary),
            rule_color: rgb_hex(ink.rule),
            accent_link: rgb_hex(ink.link),
            footer_color: rgb_hex(ink.secondary),
            show_page_numbers: ctx.pdf_show_page_numbers,
            is_dark,
            paper_bg: rgb_hex(paper.background),
            paper_bg_rgb: rgb(paper.background),
            h1_centered: t.typography.h1_centered,
            heading_underline_h1_h2: t.typography.heading_underline_h1_h2,
            highlight_rgb: rgb(ink.highlight),
            highlight_opacity: ink.highlight_opacity.clamp(0.0, 1.0),
            highlight_fg_rgb,
            link_rgb: rgb(ink.link),
            syntax_comment_rgb: rgb(ink.syntax_comment),
            syntax_keyword_rgb: rgb(ink.syntax_keyword),
            syntax_string_rgb: rgb(ink.syntax_string),
            syntax_annotation_rgb: rgb(ink.annotation),
            paper_pattern,
            body_families_css,
            mono_families_css,
            math_default_ink,
            inline_math_default_ink,
        }
    }

    /// Semantic styling for GFM Alerts `(label, accent_hex, tint_hex)`.
    ///
    /// Preserves the exact light-paper palette when `!self.is_dark` and blends
    /// harmonious tints over `self.paper_bg_rgb` with legible light accents on dark paper.
    pub(super) fn alert_style(&self, kind: BlockQuoteKind) -> (&'static str, String, String) {
        if !self.is_dark {
            return match kind {
                BlockQuoteKind::Note => ("Note", "#1F5F99".to_owned(), "#F3F6FA".to_owned()),
                BlockQuoteKind::Tip => ("Tip", "#1E6F50".to_owned(), "#F2F8F5".to_owned()),
                BlockQuoteKind::Important => {
                    ("Important", "#6B46A8".to_owned(), "#F6F3FA".to_owned())
                }
                BlockQuoteKind::Warning => ("Warning", "#9A6314".to_owned(), "#FAF7F0".to_owned()),
                BlockQuoteKind::Caution => ("Caution", "#B83232".to_owned(), "#FCF3F3".to_owned()),
            };
        }

        let (label, accent_rgb) = match kind {
            BlockQuoteKind::Note => ("Note", [0x79, 0xB8, 0xFF]),
            BlockQuoteKind::Tip => ("Tip", [0x6E, 0xD4, 0xA2]),
            BlockQuoteKind::Important => ("Important", [0xB8, 0x9B, 0xF5]),
            BlockQuoteKind::Warning => ("Warning", [0xE5, 0xB8, 0x69]),
            BlockQuoteKind::Caution => ("Caution", [0xF2, 0x8B, 0x82]),
        };
        let tint_rgb = blend_rgb(self.paper_bg_rgb, accent_rgb, 0.14);
        (label, format_hex(accent_rgb), format_hex(tint_rgb))
    }

    /// Semantic RGB syntax token color derived from the theme's syntax palette so
    /// both light and dark themes maintain legible code highlighting.
    pub(super) fn syntax_token_rgb(&self, kind: TokenKind) -> Option<[u8; 3]> {
        match kind {
            TokenKind::Plain => None,
            TokenKind::Keyword | TokenKind::Operator => Some(self.syntax_keyword_rgb),
            TokenKind::Type | TokenKind::Variable | TokenKind::Attribute | TokenKind::Tag => {
                Some(self.syntax_annotation_rgb)
            }
            TokenKind::String => Some(self.syntax_string_rgb),
            TokenKind::Number | TokenKind::Constant | TokenKind::Function => Some(self.link_rgb),
            TokenKind::Comment | TokenKind::Punctuation => Some(self.syntax_comment_rgb),
        }
    }
}

fn rgb(color: ExportColor) -> [u8; 3] {
    [color.r, color.g, color.b]
}

fn rgb_hex(color: ExportColor) -> String {
    format_hex(rgb(color))
}

fn format_hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn blend_rgb(base: [u8; 3], overlay: [u8; 3], alpha: f32) -> [u8; 3] {
    let a = alpha.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    [
        (f32::from(base[0]) * inv + f32::from(overlay[0]) * a).round() as u8,
        (f32::from(base[1]) * inv + f32::from(overlay[1]) * a).round() as u8,
        (f32::from(base[2]) * inv + f32::from(overlay[2]) * a).round() as u8,
    ]
}

fn is_serif_stack(css_stack: &str, families: &[String]) -> bool {
    let looks_serif = |name: &str| {
        let lower = name
            .trim()
            .trim_matches(|c| c == '\'' || c == '"')
            .to_ascii_lowercase();
        if lower.is_empty() || lower.contains("sans") {
            return false;
        }
        lower == "serif"
            || lower.contains("serif")
            || lower.contains("song")
            || lower.contains("ming")
            || lower.contains("mincho")
            || lower.contains("kai")
            || lower.contains("georgia")
            || lower.contains("times")
            || lower.contains("garamond")
            || lower.contains("palatino")
            || lower.contains("cambria")
            || lower.contains("stix")
    };
    families.iter().any(|f| looks_serif(f)) || css_stack.split(',').any(looks_serif)
}
