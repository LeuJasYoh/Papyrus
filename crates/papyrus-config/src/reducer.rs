use crate::dialect::DialectOptions;
use crate::settings::{
    AppSettings, ExportStyleSetting, HtmlDeliveryMode, StartupAction, UiLanguage,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsSideEffect {
    Persist,
    ClearRecentFiles,
    RestartRequired,
    ReparseDocuments,
    RelayoutDocuments,
    RefreshFileTree,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsMutation {
    SetAutoSave(bool),
    SetSaveOnSwitch(bool),
    SetRecordRecentFiles(bool),
    SetStartupAction(StartupAction),
    SetShowHiddenFiles(bool),
    SetUseCustomFontSize(bool),
    SetCustomFontSize(u8),
    SetDefaultZoomLevel(i8),
    SetDocumentMode(crate::DocumentMode),
    SetPaperOverride(String, crate::PatternSetting),
    ResetPaperOverride(String),
    SetLightTheme(String),
    SetUseSeparateDarkTheme(bool),
    SetDarkTheme(String),
    SetHtmlStyle(ExportStyleSetting),
    SetPdfStyle(ExportStyleSetting),
    SetPdfThemePreset(String),
    SetHtmlDelivery(HtmlDeliveryMode),
    SetHtmlEmbedFullCjk(bool),
    SetPdfPaperPattern(bool),
    SetStrictFonts(bool),
    SetUiLanguage(UiLanguage),
    SetDialect(DialectOptions),
    ResetToDefaults,
}

pub struct SettingsReducer;

impl SettingsReducer {
    pub fn apply(
        settings: &mut AppSettings,
        mutation: SettingsMutation,
    ) -> Vec<SettingsSideEffect> {
        if matches!(&mutation,
            SettingsMutation::SetLightTheme(v) if *v==settings.light_theme_id)
            || matches!(&mutation,SettingsMutation::SetDarkTheme(v) if *v==settings.dark_theme_id)
            || matches!(&mutation,SettingsMutation::SetUseSeparateDarkTheme(v) if *v==settings.use_separate_dark_theme)
        {
            return Vec::new();
        }
        let mut effects = Vec::new();
        match mutation {
            SettingsMutation::SetAutoSave(enabled) => {
                settings.auto_save_enabled = enabled;
                if enabled {
                    settings.save_on_switch = true;
                }
                effects.push(SettingsSideEffect::Persist);
            }
            SettingsMutation::SetSaveOnSwitch(enabled) => {
                if !settings.auto_save_enabled {
                    settings.save_on_switch = enabled;
                    effects.push(SettingsSideEffect::Persist);
                }
            }
            SettingsMutation::SetRecordRecentFiles(enabled) => {
                settings.record_recent_files = enabled;
                effects.push(SettingsSideEffect::Persist);
                if !enabled {
                    effects.push(SettingsSideEffect::ClearRecentFiles);
                }
            }
            SettingsMutation::SetStartupAction(action) => {
                settings.startup_action = action;
                effects.push(SettingsSideEffect::Persist);
            }
            SettingsMutation::SetShowHiddenFiles(show) => {
                settings.show_hidden_files = show;
                effects.push(SettingsSideEffect::Persist);
                effects.push(SettingsSideEffect::RefreshFileTree);
            }
            SettingsMutation::SetUseCustomFontSize(enabled) => {
                settings.use_custom_font_size = enabled;
                effects.push(SettingsSideEffect::Persist);
                effects.push(SettingsSideEffect::RelayoutDocuments);
            }
            SettingsMutation::SetCustomFontSize(px) => {
                settings.custom_font_size = px.clamp(9, 24);
                effects.push(SettingsSideEffect::Persist);
                effects.push(SettingsSideEffect::RelayoutDocuments);
            }
            SettingsMutation::SetDefaultZoomLevel(level) => {
                settings.default_zoom_level = level.clamp(-3, 6);
                effects.push(SettingsSideEffect::Persist);
                effects.push(SettingsSideEffect::RelayoutDocuments);
            }
            SettingsMutation::SetDocumentMode(mode) => {
                if settings.document_mode != mode {
                    settings.document_mode = mode;
                    effects.push(SettingsSideEffect::Persist);
                }
            }
            SettingsMutation::SetPaperOverride(id, pattern) => {
                if settings.paper_overrides.insert(id, pattern) != Some(pattern) {
                    effects.push(SettingsSideEffect::Persist);
                }
            }
            SettingsMutation::ResetPaperOverride(id) => {
                if settings.paper_overrides.remove(&id).is_some() {
                    effects.push(SettingsSideEffect::Persist);
                }
            }
            SettingsMutation::SetLightTheme(id) => {
                settings.light_theme_id = id;
                effects.push(SettingsSideEffect::Persist);
                effects.push(SettingsSideEffect::RelayoutDocuments);
            }
            SettingsMutation::SetUseSeparateDarkTheme(enabled) => {
                settings.use_separate_dark_theme = enabled;
                effects.push(SettingsSideEffect::Persist);
                effects.push(SettingsSideEffect::RelayoutDocuments);
            }
            SettingsMutation::SetDarkTheme(id) => {
                settings.dark_theme_id = id;
                effects.push(SettingsSideEffect::Persist);
                effects.push(SettingsSideEffect::RelayoutDocuments);
            }
            SettingsMutation::SetHtmlStyle(style) => {
                if settings.export.html_style != style {
                    settings.export.html_style = style;
                    effects.push(SettingsSideEffect::Persist);
                }
            }
            SettingsMutation::SetPdfStyle(style) => {
                if settings.export.pdf_style != style {
                    settings.export.pdf_style = style;
                    effects.push(SettingsSideEffect::Persist);
                }
            }
            SettingsMutation::SetPdfThemePreset(preset) => {
                let target_style = ExportStyleSetting::ExistingPreset {
                    preset: preset.clone(),
                };
                if settings.export.pdf_theme != preset || settings.export.pdf_style != target_style
                {
                    settings.export.pdf_theme = preset;
                    settings.export.pdf_style = target_style;
                    effects.push(SettingsSideEffect::Persist);
                }
            }
            SettingsMutation::SetHtmlDelivery(delivery) => {
                if settings.export.html_delivery != delivery {
                    settings.export.html_delivery = delivery;
                    effects.push(SettingsSideEffect::Persist);
                }
            }
            SettingsMutation::SetHtmlEmbedFullCjk(embed) => {
                if settings.export.html_embed_full_cjk != embed {
                    settings.export.html_embed_full_cjk = embed;
                    effects.push(SettingsSideEffect::Persist);
                }
            }
            SettingsMutation::SetPdfPaperPattern(enabled) => {
                if settings.export.pdf_paper_pattern != enabled {
                    settings.export.pdf_paper_pattern = enabled;
                    effects.push(SettingsSideEffect::Persist);
                }
            }
            SettingsMutation::SetStrictFonts(strict) => {
                if settings.export.strict_fonts != strict {
                    settings.export.strict_fonts = strict;
                    effects.push(SettingsSideEffect::Persist);
                }
            }
            SettingsMutation::SetUiLanguage(lang) => {
                if settings.ui_language != lang {
                    settings.ui_language = lang;
                    effects.push(SettingsSideEffect::Persist);
                    effects.push(SettingsSideEffect::RestartRequired);
                }
            }
            SettingsMutation::SetDialect(dialect) => {
                let changed =
                    settings.dialect.options_fingerprint() != dialect.options_fingerprint();
                settings.dialect = dialect;
                settings.normalize();
                effects.push(SettingsSideEffect::Persist);
                if changed {
                    effects.push(SettingsSideEffect::ReparseDocuments);
                }
            }
            SettingsMutation::ResetToDefaults => {
                let prev_lang = settings.ui_language;
                *settings = AppSettings::default();
                effects.push(SettingsSideEffect::Persist);
                effects.push(SettingsSideEffect::ReparseDocuments);
                effects.push(SettingsSideEffect::RelayoutDocuments);
                effects.push(SettingsSideEffect::RefreshFileTree);
                if prev_lang != settings.ui_language {
                    effects.push(SettingsSideEffect::RestartRequired);
                }
            }
        }
        settings.normalize();
        effects
    }
}
