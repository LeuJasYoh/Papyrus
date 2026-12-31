use crate::dialect::DialectOptions;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StartupAction {
    #[default]
    OpenNewBlank,
    RestoreLastClosed,
    OpenCustomFolder,
    OpenLastFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DropAction {
    #[default]
    OpenInNewWindow,
    OpenInCurrentWindow,
    InsertLink,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FileFilterMode {
    #[default]
    Supported,
    All,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DefaultLineEnding {
    Lf,
    #[default]
    Crlf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SpellCheckMode {
    Disabled,
    #[default]
    AutoByLanguage,
    FixedLanguage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ImageInsertAction {
    #[default]
    KeepOriginal,
    CopyToSameDir,
    CopyToAssetsDir,
    CopyToPerFileAssetsDir,
    CopyToCustomFolder,
    MoveToCustomFolder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HeadingStyle {
    #[default]
    Atx,
    Setext,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UnorderedListStyle {
    #[default]
    Dash,
    Asterisk,
    Plus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OrderedListStyle {
    #[default]
    Dot,
    Paren,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiLanguage {
    #[default]
    System,
    ZhHans,
    En,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExportStyleSetting {
    /// Follow the active theme's built-in export default.
    #[default]
    ThemeDefault,
    /// Explicitly follow the active document's light/dark theme.
    FollowDocument,
    /// Explicitly resolve the active theme's light print mode.
    PrintLight,
    /// Explicitly use a legacy preset (`technical`, `classic`, `papyrus-html`, etc.).
    ExistingPreset { preset: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HtmlDeliveryMode {
    #[default]
    SingleFile,
    Directory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportSettings {
    pub export_folder: String,
    pub custom_export_path: Option<String>,
    pub pandoc_path: String,
    pub open_export_location: bool,
    pub pdf_paper: String,
    pub pdf_theme: String,
    pub pdf_show_page_numbers: bool,
    pub pdf_header: String,
    pub pdf_footer: String,
    pub pdf_author: Option<String>,
    pub html_include_sidebar: bool,
    pub html_style: ExportStyleSetting,
    pub pdf_style: ExportStyleSetting,
    pub html_delivery: HtmlDeliveryMode,
    pub html_embed_full_cjk: bool,
    pub pdf_paper_pattern: bool,
    pub strict_fonts: bool,
    pub image_width_px: u32,
    pub image_font_size_px: u8,
}

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            export_folder: String::new(),
            custom_export_path: None,
            pandoc_path: String::new(),
            open_export_location: true,
            pdf_paper: "A4".to_string(),
            pdf_theme: "technical".to_string(),
            pdf_show_page_numbers: true,
            pdf_header: String::new(),
            pdf_footer: String::new(),
            pdf_author: None,
            html_include_sidebar: false,
            html_style: ExportStyleSetting::ThemeDefault,
            pdf_style: ExportStyleSetting::ThemeDefault,
            html_delivery: HtmlDeliveryMode::SingleFile,
            html_embed_full_cjk: false,
            pdf_paper_pattern: false,
            strict_fonts: false,
            image_width_px: 640,
            image_font_size_px: 24,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DocumentMode {
    #[default]
    FollowShell,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PatternSetting {
    Plain,
    Dots,
    Ruled,
}

/// Positive-semantic application settings persisted to `%APPDATA%\Papyrus\settings.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub schema_version: u32,

    // --- Files ---
    pub startup_action: StartupAction,
    pub startup_folder: Option<String>,
    pub outline_collapsible: bool,
    pub default_file_extension: String,
    pub remember_window: bool,
    pub auto_save_enabled: bool,
    pub save_on_switch: bool,
    pub record_recent_files: bool,
    pub drop_folder_action: DropAction,
    pub drop_file_action: DropAction,
    pub drop_import_action: DropAction,
    pub show_hidden_files: bool,
    pub tree_file_filter_mode: FileFilterMode,
    pub tree_file_filter_patterns: Vec<String>,
    pub library_file_filter_mode: FileFilterMode,
    pub library_file_filter_patterns: Vec<String>,

    // --- Editor ---
    pub indent_size: u8,
    pub align_list_indent: bool,
    pub auto_pair_brackets: bool,
    pub auto_pair_markdown: bool,
    pub emoji_autocomplete: bool,
    pub auto_expand_simple_blocks: bool,
    pub copy_markdown_by_default: bool,
    pub line_wise_copy_cut: bool,
    pub default_line_ending: DefaultLineEnding,
    pub spell_check_mode: SpellCheckMode,
    pub typewriter_center_caret: bool,

    // --- Image ---
    pub image_insert_action: ImageInsertAction,
    pub custom_image_folder: String,
    pub apply_image_rule_to_local: bool,
    pub apply_image_rule_to_web: bool,
    pub prefer_relative_image_path: bool,
    pub relative_path_with_dot: bool,
    pub auto_escape_image_url: bool,

    // --- Markdown / Dialect ---
    pub heading_style: HeadingStyle,
    pub ul_style: UnorderedListStyle,
    pub ol_style: OrderedListStyle,
    pub dialect: DialectOptions,

    // --- Export ---
    pub export: ExportSettings,

    // --- Appearance ---
    pub use_custom_font_size: bool,
    pub custom_font_size: u8,
    pub default_zoom_level: i8,
    pub zoom_by_ctrl_wheel: bool,
    pub show_status_bar: bool,
    pub words_per_minute: u16,
    pub show_editor_toolbar: bool,
    pub document_mode: DocumentMode,
    pub paper_overrides: std::collections::BTreeMap<String, PatternSetting>,
    pub light_theme_id: String,
    pub use_separate_dark_theme: bool,
    pub dark_theme_id: String,

    // --- General ---
    pub ui_language: UiLanguage,
    pub debug_logging: bool,

    // --- Custom Keybindings (CommandId canonical string -> keystroke spec) ---
    pub custom_keybindings: BTreeMap<String, String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,

            startup_action: StartupAction::OpenNewBlank,
            startup_folder: None,
            outline_collapsible: true,
            default_file_extension: "md".to_string(),
            remember_window: false,
            auto_save_enabled: false,
            save_on_switch: false,
            record_recent_files: true,
            drop_folder_action: DropAction::OpenInNewWindow,
            drop_file_action: DropAction::OpenInCurrentWindow,
            drop_import_action: DropAction::OpenInCurrentWindow,
            show_hidden_files: false,
            tree_file_filter_mode: FileFilterMode::Supported,
            tree_file_filter_patterns: Vec::new(),
            library_file_filter_mode: FileFilterMode::Supported,
            library_file_filter_patterns: Vec::new(),

            indent_size: 2,
            align_list_indent: false,
            auto_pair_brackets: true,
            auto_pair_markdown: true,
            emoji_autocomplete: true,
            auto_expand_simple_blocks: false,
            copy_markdown_by_default: false,
            line_wise_copy_cut: false,
            default_line_ending: DefaultLineEnding::Crlf,
            spell_check_mode: SpellCheckMode::AutoByLanguage,
            typewriter_center_caret: true,

            image_insert_action: ImageInsertAction::KeepOriginal,
            custom_image_folder: "./${filename}".to_string(),
            apply_image_rule_to_local: false,
            apply_image_rule_to_web: false,
            prefer_relative_image_path: true,
            relative_path_with_dot: false,
            auto_escape_image_url: false,

            heading_style: HeadingStyle::Atx,
            ul_style: UnorderedListStyle::Dash,
            ol_style: OrderedListStyle::Dot,
            dialect: DialectOptions {
                enable_highlight: true,
                enable_superscript: true,
                enable_subscript: true,
                ..DialectOptions::default()
            },

            export: ExportSettings::default(),

            use_custom_font_size: false,
            custom_font_size: 14,
            default_zoom_level: 0,
            zoom_by_ctrl_wheel: true,
            show_status_bar: true,
            words_per_minute: 382,
            show_editor_toolbar: false,
            document_mode: DocumentMode::FollowShell,
            paper_overrides: Default::default(),
            light_theme_id: "papyrus-tex-fl".to_string(),
            use_separate_dark_theme: true,
            dark_theme_id: "papyrus-tex-fd".to_string(),

            ui_language: UiLanguage::System,
            debug_logging: false,

            custom_keybindings: BTreeMap::new(),
        }
    }
}

impl AppSettings {
    /// Normalize ranges and enforce cross-field invariants after load or mutation.
    pub fn normalize(&mut self) {
        self.schema_version = SCHEMA_VERSION;
        self.indent_size = self.indent_size.clamp(1, 8);
        self.dialect.code_indent_size = self.dialect.code_indent_size.clamp(1, 8);
        self.custom_font_size = self.custom_font_size.clamp(9, 24);
        self.default_zoom_level = self.default_zoom_level.clamp(-3, 6);
        self.words_per_minute = self.words_per_minute.clamp(60, 2000);
        if self.default_file_extension.trim().is_empty() {
            self.default_file_extension = "md".to_string();
        }
        if self.auto_save_enabled {
            self.save_on_switch = true;
        }
    }

    pub fn is_save_on_switch_disabled(&self) -> bool {
        self.auto_save_enabled
    }

    pub fn is_startup_folder_visible(&self) -> bool {
        self.startup_action == StartupAction::OpenCustomFolder
    }

    pub fn is_custom_image_folder_visible(&self) -> bool {
        matches!(
            self.image_insert_action,
            ImageInsertAction::CopyToCustomFolder | ImageInsertAction::MoveToCustomFolder
        )
    }

    pub fn is_dark_theme_picker_visible(&self) -> bool {
        self.use_separate_dark_theme
    }
}
