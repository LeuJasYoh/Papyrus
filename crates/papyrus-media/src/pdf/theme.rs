//! Typographic print themes for native PDF export.
//!
//! All PDF themes render on crisp white paper regardless of whether the editor
//! is currently using a dark appearance, preserving Papyrus's restrained
//! paper-and-ink aesthetic.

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

/// Complete immutable typographic token set for a PDF print theme.
#[derive(Debug, Clone, Copy)]
pub(super) struct PdfTheme {
    pub(super) margin_x: f32,
    pub(super) margin_top: f32,
    pub(super) margin_bottom: f32,
    pub(super) serif_body: bool,
    pub(super) body_size: f32,
    pub(super) body_lh: f32,
    pub(super) para_gap: f32,
    pub(super) heading_sizes: [f32; 6],
    pub(super) heading_color: &'static str,
    pub(super) heading_rule_color: &'static str,
    pub(super) body_color: &'static str,
    pub(super) muted_color: &'static str,
    pub(super) code_size: f32,
    pub(super) code_lh: f32,
    pub(super) code_pad_x: f32,
    pub(super) code_pad_y: f32,
    pub(super) code_bg: &'static str,
    pub(super) code_border: &'static str,
    pub(super) table_size: f32,
    pub(super) table_lh: f32,
    pub(super) table_pad_x: f32,
    pub(super) table_pad_y: f32,
    pub(super) table_header_bg: &'static str,
    pub(super) table_border: &'static str,
    pub(super) table_header_rule: &'static str,
    /// Use academic three-line horizontal rules on non-merged Markdown tables.
    pub(super) three_line_simple_tables: bool,
    pub(super) quote_bar: &'static str,
    pub(super) quote_color: &'static str,
    pub(super) rule_color: &'static str,
    pub(super) accent_link: &'static str,
    pub(super) footer_color: &'static str,
    pub(super) show_page_numbers: bool,
}

impl PdfTheme {
    pub(super) fn resolve(id: PdfThemeId, show_page_numbers: bool) -> Self {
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
                heading_color: "#1B2430",
                heading_rule_color: "#DCE2E8",
                body_color: "#22262C",
                muted_color: "#5D6673",
                code_size: 9.0,
                code_lh: 13.8,
                code_pad_x: 9.0,
                code_pad_y: 5.5,
                code_bg: "#F6F8FA",
                code_border: "#E1E6EC",
                table_size: 9.5,
                table_lh: 14.5,
                table_pad_x: 6.5,
                table_pad_y: 4.5,
                table_header_bg: "#F3F5F8",
                table_border: "#D4DAE1",
                table_header_rule: "#9AA5B4",
                three_line_simple_tables: false,
                quote_bar: "#B8C4D0",
                quote_color: "#4E5968",
                rule_color: "#D8DEE6",
                accent_link: "#1F5F99",
                footer_color: "#8A94A2",
                show_page_numbers,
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
                heading_color: "#1F1D1A",
                heading_rule_color: "#DDD7CC",
                body_color: "#24211D",
                muted_color: "#635D54",
                code_size: 9.0,
                code_lh: 13.8,
                code_pad_x: 9.0,
                code_pad_y: 5.5,
                code_bg: "#F7F5F0",
                code_border: "#E3DDD2",
                table_size: 9.6,
                table_lh: 15.0,
                table_pad_x: 6.5,
                table_pad_y: 4.8,
                table_header_bg: "#F6F4EE",
                table_border: "#D5CFC4",
                table_header_rule: "#4A453E",
                three_line_simple_tables: true,
                quote_bar: "#C0B7A7",
                quote_color: "#575148",
                rule_color: "#DCD6CB",
                accent_link: "#295C7A",
                footer_color: "#8E877B",
                show_page_numbers,
            },
        }
    }
}
