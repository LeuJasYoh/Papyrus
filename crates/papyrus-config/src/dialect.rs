use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SmartPunctuationMode {
    #[default]
    OnInput,
    OnRendering,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DefaultCodeLangOption {
    Never,
    #[default]
    Always,
    WhenEmpty,
}

/// Single authoritative Markdown dialect and rendering-behavior options shared
/// across parsing, live preview, HTML export, PDF export, and Pandoc export.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct DialectOptions {
    pub strict_mode: bool,
    pub enable_auto_link: bool,
    pub enable_inline_math: bool,
    pub enable_subscript: bool,
    pub enable_superscript: bool,
    pub enable_highlight: bool,
    pub enable_alert: bool,
    /// Papyrus locked default: `true` (renders built-in Mermaid diagrams by default).
    pub enable_diagram: bool,
    pub smart_punctuation_mode: SmartPunctuationMode,
    pub smart_quotes: bool,
    pub user_quotes: Option<[String; 4]>,
    pub smart_dashes: bool,
    pub two_hyphens_to_em: bool,
    pub remap_unicode_punctuation: bool,
    pub show_code_line_numbers: bool,
    pub code_fence_line_wrap: bool,
    pub shift_tab_auto_indent: bool,
    pub code_indent_size: u8,
    /// Empty string means no default; `"__LAST"` reuses the last used language.
    pub default_code_lang: String,
    pub default_code_lang_option: DefaultCodeLangOption,
    pub enable_legacy_math_delimiters: bool,
    pub enable_gitlab_math: bool,
    pub legacy_inline_math_parse: bool,
    pub auto_numbering_for_math: String,
    /// Papyrus locked default: `"latex"`.
    pub math_format_on_copy: String,
    pub indent_first_line: bool,
    pub show_br_and_line_break: bool,
    pub ignore_single_line_break: bool,
    pub preserve_line_break_on_export: bool,
}

impl Default for DialectOptions {
    fn default() -> Self {
        Self {
            strict_mode: false,
            enable_auto_link: true,
            enable_inline_math: true,
            enable_subscript: false,
            enable_superscript: false,
            enable_highlight: false,
            enable_alert: true,
            enable_diagram: true,
            smart_punctuation_mode: SmartPunctuationMode::OnInput,
            smart_quotes: false,
            user_quotes: None,
            smart_dashes: false,
            two_hyphens_to_em: false,
            remap_unicode_punctuation: false,
            show_code_line_numbers: false,
            code_fence_line_wrap: true,
            shift_tab_auto_indent: false,
            code_indent_size: 4,
            default_code_lang: String::new(),
            default_code_lang_option: DefaultCodeLangOption::Always,
            enable_legacy_math_delimiters: true,
            enable_gitlab_math: true,
            legacy_inline_math_parse: false,
            auto_numbering_for_math: String::new(),
            math_format_on_copy: "latex".to_string(),
            indent_first_line: false,
            show_br_and_line_break: true,
            ignore_single_line_break: false,
            preserve_line_break_on_export: false,
        }
    }
}

impl DialectOptions {
    /// Deterministic fingerprint used by `ParsedDocument` and layout caches to
    /// invalidate cached AST/projections immediately when any dialect toggle changes.
    pub fn options_fingerprint(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.hash(&mut hasher);
        hasher.finish()
    }
}
