use crate::settings::AppSettings;
use serde_json::{Map, Value};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const ENV_CONFIG_DIR: &str = "PAPYRUS_CONFIG_DIR";
pub const ENV_DATA_DIR: &str = "PAPYRUS_DATA_DIR";

/// Storage directory layout contract:
/// - Default (portable / app-local): `<exe_dir>/data/` holds `settings.json`,
///   `state/`, `drafts/`, `cache/`, `logs/`, and `updates/`, and `<exe_dir>/documents/`
///   is the default save directory for new documents.
/// - Read-only fallback (when `<exe_dir>` is not writable):
///   Roaming (`%APPDATA%\Papyrus\`), Local (`%LOCALAPPDATA%\Papyrus\`), and
///   Documents (`%USERPROFILE%\Documents\Papyrus\`).
/// - Environment overrides: `PAPYRUS_CONFIG_DIR` and `PAPYRUS_DATA_DIR`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoragePaths {
    pub roaming_dir: PathBuf,
    pub local_dir: PathBuf,
    pub documents_dir: PathBuf,
}

fn portable_dir_if_writable(exe_dir: &Path) -> Option<PathBuf> {
    let data_dir = exe_dir.join("data");
    if fs::create_dir_all(&data_dir).is_err() {
        return None;
    }
    let probe = data_dir.join(format!(".papyrus-write-probe-{}", std::process::id()));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            Some(data_dir)
        }
        Err(_) => None,
    }
}

impl StoragePaths {
    pub fn resolve() -> io::Result<Self> {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        Self::resolve_with_exe_dir(exe_dir.as_deref())
    }

    pub fn resolve_with_exe_dir(exe_dir: Option<&Path>) -> io::Result<Self> {
        let env_config = std::env::var_os(ENV_CONFIG_DIR).filter(|v| !v.is_empty());
        let env_data = std::env::var_os(ENV_DATA_DIR).filter(|v| !v.is_empty());

        let portable = if env_config.is_none() || env_data.is_none() {
            exe_dir.and_then(portable_dir_if_writable)
        } else {
            None
        };

        let roaming_dir = match env_config {
            Some(val) => PathBuf::from(val),
            None => match &portable {
                Some(dir) => dir.clone(),
                None => dirs::config_dir()
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::NotFound, "roaming config dir unavailable")
                    })?
                    .join("Papyrus"),
            },
        };
        let local_dir = match env_data.as_ref() {
            Some(val) => PathBuf::from(val),
            None => match portable.as_ref() {
                Some(dir) => dir.clone(),
                None => dirs::data_local_dir()
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::NotFound, "local data dir unavailable")
                    })?
                    .join("Papyrus"),
            },
        };
        let documents_dir = match env_data {
            Some(_) => local_dir.join("documents"),
            None => match portable {
                Some(_) => exe_dir
                    .map(|dir| dir.join("documents"))
                    .unwrap_or_else(|| local_dir.join("documents")),
                None => dirs::document_dir()
                    .map(|dir| dir.join("Papyrus"))
                    .unwrap_or_else(|| local_dir.join("documents")),
            },
        };
        Ok(Self {
            roaming_dir,
            local_dir,
            documents_dir,
        })
    }

    pub fn from_roots(roaming_dir: PathBuf, local_dir: PathBuf) -> Self {
        let documents_dir = local_dir.join("documents");
        Self {
            roaming_dir,
            local_dir,
            documents_dir,
        }
    }

    pub fn settings_file(&self) -> PathBuf {
        self.roaming_dir.join("settings.json")
    }

    pub fn settings_backup_file(&self) -> PathBuf {
        self.roaming_dir.join("settings.json.bak")
    }

    pub fn state_dir(&self) -> PathBuf {
        self.local_dir.join("state")
    }

    pub fn drafts_dir(&self) -> PathBuf {
        self.local_dir.join("drafts")
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.local_dir.join("cache")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.local_dir.join("logs")
    }

    pub fn updates_dir(&self) -> PathBuf {
        self.local_dir.join("updates")
    }

    pub fn documents_dir(&self) -> PathBuf {
        self.documents_dir.clone()
    }

    pub fn ensure_documents_dir(&self) -> io::Result<PathBuf> {
        fs::create_dir_all(&self.documents_dir)?;
        Ok(self.documents_dir.clone())
    }

    pub fn ensure_dirs(&self) -> io::Result<()> {
        fs::create_dir_all(&self.roaming_dir)?;
        fs::create_dir_all(self.state_dir())?;
        fs::create_dir_all(self.drafts_dir())?;
        fs::create_dir_all(self.cache_dir())?;
        fs::create_dir_all(self.logs_dir())?;
        fs::create_dir_all(self.updates_dir())?;
        fs::create_dir_all(&self.documents_dir)?;
        Ok(())
    }

    /// Compute a stable 128-bit (32 lowercase hex char) isolation scope key from
    /// the normalized roaming and local storage directories so portable installations
    /// or custom `PAPYRUS_CONFIG_DIR` / `PAPYRUS_DATA_DIR` environments stay isolated.
    pub fn instance_scope_id(&self) -> String {
        let roaming = normalize_scope_path(&self.roaming_dir);
        let local = normalize_scope_path(&self.local_dir);
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"papyrus-instance-scope-v1\0");
        hasher.update(roaming.as_bytes());
        hasher.update(b"\0");
        hasher.update(local.as_bytes());
        let hex = hasher.finalize().to_hex();
        hex.as_str()[..32].to_owned()
    }
}

fn normalize_scope_path(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        }
    });
    let mut normalized = resolved.to_string_lossy().into_owned();
    #[cfg(windows)]
    {
        normalized = normalized.replace('/', "\\");
        if let Some(stripped) = normalized.strip_prefix(r"\\?\") {
            normalized = stripped.to_owned();
        }
        while normalized.ends_with('\\') && normalized.len() > 1 {
            normalized.pop();
        }
        normalized.make_ascii_lowercase();
    }
    #[cfg(not(windows))]
    {
        while normalized.ends_with('/') && normalized.len() > 1 {
            normalized.pop();
        }
    }
    normalized
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadOutcome {
    pub settings: AppSettings,
    pub warnings: Vec<String>,
    pub corrupt_backup: Option<PathBuf>,
}

pub struct SettingsStore {
    paths: StoragePaths,
}

impl SettingsStore {
    pub fn new(paths: StoragePaths) -> Self {
        Self { paths }
    }

    pub fn paths(&self) -> &StoragePaths {
        &self.paths
    }

    /// Load settings with two-tier corruption recovery:
    /// 1. If the entire file is invalid JSON (or not a JSON object), rename it to
    ///    `settings.json.corrupt-<unix_ms>` and fall back to defaults without clobbering.
    /// 2. If the JSON object has individual fields with invalid types/values, fall back
    ///    only those fields to defaults while preserving all valid fields.
    pub fn load(&self) -> io::Result<LoadOutcome> {
        let path = self.paths.settings_file();
        if !path.exists() {
            return Ok(LoadOutcome {
                settings: AppSettings::default(),
                warnings: Vec::new(),
                corrupt_backup: None,
            });
        }

        let raw = fs::read_to_string(&path)?;
        let parsed: Value = match serde_json::from_str(&raw) {
            Ok(Value::Object(map)) => Value::Object(map),
            Ok(_) | Err(_) => {
                let backup = backup_corrupt_file(&path)?;
                return Ok(LoadOutcome {
                    settings: AppSettings::default(),
                    warnings: vec![format!(
                        "Invalid settings JSON backed up to {}",
                        backup.display()
                    )],
                    corrupt_backup: Some(backup),
                });
            }
        };

        // Fast path: full struct deserializes cleanly.
        if let Ok(mut settings) = serde_json::from_value::<AppSettings>(parsed.clone()) {
            migrate_legacy_export_settings(&parsed, &mut settings);
            settings.normalize();
            return Ok(LoadOutcome {
                settings,
                warnings: Vec::new(),
                corrupt_backup: None,
            });
        }

        // Field-level fallback: merge valid fields onto default JSON object.
        let mut base = match serde_json::to_value(AppSettings::default()) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        };
        let mut warnings = Vec::new();
        if let Value::Object(ref incoming) = parsed {
            for (key, value) in incoming {
                if !base.contains_key(key) {
                    continue;
                }
                let mut probe = base.clone();
                probe.insert(key.clone(), value.clone());
                if serde_json::from_value::<AppSettings>(Value::Object(probe)).is_ok() {
                    base.insert(key.clone(), value.clone());
                } else {
                    warnings.push(format!("Reset invalid setting field `{key}` to default"));
                }
            }
        }

        let mut settings: AppSettings =
            serde_json::from_value(Value::Object(base)).unwrap_or_else(|_| AppSettings::default());
        migrate_legacy_export_settings(&parsed, &mut settings);
        settings.normalize();

        Ok(LoadOutcome {
            settings,
            warnings,
            corrupt_backup: None,
        })
    }

    /// Save settings atomically via `papyrus_platform::atomic_write`, rotating the
    /// previous `settings.json` to `settings.json.bak` first.
    pub fn save(&self, settings: &AppSettings) -> io::Result<()> {
        fs::create_dir_all(&self.paths.roaming_dir)?;
        let path = self.paths.settings_file();
        if path.exists() {
            let bak = self.paths.settings_backup_file();
            let _ = fs::copy(&path, &bak);
        }
        let mut normalized = settings.clone();
        normalized.normalize();
        let bytes = serde_json::to_vec_pretty(&normalized)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        let replace = path.exists();
        papyrus_platform::atomic_write(&path, replace, |file| file.write_all(&bytes), || Ok(()))
    }
}

fn migrate_legacy_export_settings(raw: &Value, settings: &mut AppSettings) {
    let Some(export_obj) = raw.get("export").and_then(Value::as_object) else {
        return;
    };
    // Pre-M5a settings files did not carry `pdf_style`. Distinguish the historical
    // default `"technical"` (which older versions always serialized) from an explicit
    // user preset choice (such as `"classic"`), preserving the user's choice while
    // allowing default configs to adopt theme defaults cleanly.
    if !export_obj.contains_key("pdf_style")
        && let Some(raw_theme) = export_obj.get("pdf_theme").and_then(Value::as_str)
    {
        let trimmed = raw_theme.trim();
        if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("technical") {
            settings.export.pdf_style = crate::settings::ExportStyleSetting::ExistingPreset {
                preset: trimmed.to_owned(),
            };
        }
    }
}

fn backup_corrupt_file(path: &Path) -> io::Result<PathBuf> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("settings.json");
    let backup = path.with_file_name(format!("{file_name}.corrupt-{ts}"));
    fs::rename(path, &backup)?;
    Ok(backup)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reducer::{SettingsMutation, SettingsReducer, SettingsSideEffect};
    use crate::settings::UiLanguage;
    use tempfile::tempdir;

    fn test_store() -> (tempfile::TempDir, SettingsStore) {
        let dir = tempdir().unwrap();
        let paths = StoragePaths::from_roots(dir.path().join("roaming"), dir.path().join("local"));
        (dir, SettingsStore::new(paths))
    }

    #[test]
    fn roundtrip_save_load_and_backup_rotation() {
        let (_dir, store) = test_store();
        let mut settings = AppSettings {
            custom_font_size: 18,
            default_zoom_level: 2,
            light_theme_id: "papyrus-tex-nl".to_string(),
            ..Default::default()
        };

        store.save(&settings).unwrap();
        assert!(store.paths().settings_file().exists());
        assert!(!store.paths().settings_backup_file().exists());

        settings.custom_font_size = 20;
        store.save(&settings).unwrap();
        assert!(store.paths().settings_backup_file().exists());

        let loaded = store.load().unwrap();
        assert!(loaded.warnings.is_empty());
        assert!(loaded.corrupt_backup.is_none());
        assert_eq!(loaded.settings.custom_font_size, 20);
        assert_eq!(loaded.settings.default_zoom_level, 2);
        assert_eq!(loaded.settings.light_theme_id, "papyrus-tex-nl");
    }

    #[test]
    fn field_level_corruption_falls_back_only_bad_field() {
        let (_dir, store) = test_store();
        fs::create_dir_all(&store.paths().roaming_dir).unwrap();
        fs::write(
            store.paths().settings_file(),
            r#"{"indent_size": 4, "default_zoom_level": "not-a-number", "show_status_bar": false}"#,
        )
        .unwrap();

        let loaded = store.load().unwrap();
        assert!(loaded.corrupt_backup.is_none());
        assert_eq!(loaded.settings.indent_size, 4);
        assert!(!loaded.settings.show_status_bar);
        assert_eq!(loaded.settings.default_zoom_level, 0);
        assert_eq!(loaded.warnings.len(), 1);
        assert!(loaded.warnings[0].contains("default_zoom_level"));
    }

    #[test]
    fn whole_file_corrupt_json_is_backed_up_not_clobbered() {
        let (_dir, store) = test_store();
        fs::create_dir_all(&store.paths().roaming_dir).unwrap();
        let bad = "{ broken json";
        fs::write(store.paths().settings_file(), bad).unwrap();

        let loaded = store.load().unwrap();
        assert_eq!(loaded.settings, AppSettings::default());
        let backup = loaded.corrupt_backup.expect("corrupt backup created");
        assert!(backup.exists());
        assert_eq!(fs::read_to_string(&backup).unwrap(), bad);
        assert!(!store.paths().settings_file().exists());
    }

    #[test]
    fn reducer_enforces_auto_save_locks_save_on_switch() {
        let mut s = AppSettings::default();
        assert!(!s.auto_save_enabled);
        assert!(!s.save_on_switch);
        assert!(!s.is_save_on_switch_disabled());

        let effects = SettingsReducer::apply(&mut s, SettingsMutation::SetAutoSave(true));
        assert!(effects.contains(&SettingsSideEffect::Persist));
        assert!(s.auto_save_enabled);
        assert!(s.save_on_switch);
        assert!(s.is_save_on_switch_disabled());

        // Attempting to turn off save_on_switch while auto_save is enabled is ignored.
        let effects = SettingsReducer::apply(&mut s, SettingsMutation::SetSaveOnSwitch(false));
        assert!(effects.is_empty());
        assert!(s.save_on_switch);
    }

    #[test]
    fn reducer_emits_reparse_and_restart_side_effects() {
        let mut s = AppSettings::default();
        let mut dialect = s.dialect.clone();
        let before = dialect.options_fingerprint();
        dialect.enable_highlight = !dialect.enable_highlight;
        assert_ne!(before, dialect.options_fingerprint());

        let effects = SettingsReducer::apply(&mut s, SettingsMutation::SetDialect(dialect));
        assert!(effects.contains(&SettingsSideEffect::ReparseDocuments));

        let effects =
            SettingsReducer::apply(&mut s, SettingsMutation::SetUiLanguage(UiLanguage::En));
        assert!(effects.contains(&SettingsSideEffect::RestartRequired));
    }

    #[test]
    fn portable_storage_resolves_to_exe_adjacent_data_dir() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StoragePaths::resolve_with_exe_dir(Some(dir.path())).unwrap();
        let expected = dir.path().join("data");
        assert_eq!(paths.roaming_dir, expected);
        assert_eq!(paths.local_dir, expected);
        assert_eq!(paths.documents_dir(), dir.path().join("documents"));
        assert_eq!(paths.settings_file(), expected.join("settings.json"));
        assert_eq!(paths.cache_dir(), expected.join("cache"));
    }

    #[test]
    fn instance_scope_id_normalizes_case_and_slashes() {
        let dir = tempdir().unwrap();
        let roaming = dir.path().join("RoamingDir");
        let local = dir.path().join("LocalDir");
        fs::create_dir_all(&roaming).unwrap();
        fs::create_dir_all(&local).unwrap();

        let base = StoragePaths::from_roots(roaming.clone(), local.clone());
        let base_id = base.instance_scope_id();
        assert_eq!(base_id.len(), 32);
        assert!(
            base_id
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );

        #[cfg(windows)]
        {
            // Non-existent path variant tests the fallback normalization path for
            // casing, slash direction, trailing slashes, and `\\?\` prefix.
            let raw_a = format!(
                "{}/SubFolder/Config/",
                dir.path().to_string_lossy().replace('\\', "/")
            );
            let raw_b = format!(
                r"\\?\{}\subfolder\config\",
                dir.path()
                    .to_string_lossy()
                    .trim_start_matches(r"\\?\")
                    .replace('/', "\\")
            );
            let local_a = format!(
                "{}/SubFolder/Data///",
                dir.path().to_string_lossy().replace('\\', "/")
            );
            let local_b = format!(
                r"{}\SUBFOLDER\DATA",
                dir.path().to_string_lossy().replace('/', "\\")
            );
            let paths_a = StoragePaths::from_roots(PathBuf::from(raw_a), PathBuf::from(local_a));
            let paths_b = StoragePaths::from_roots(PathBuf::from(raw_b), PathBuf::from(local_b));
            assert_eq!(paths_a.instance_scope_id(), paths_b.instance_scope_id());

            // Existing canonicalized directory vs uppercase/slash variant.
            let alt_roaming = PathBuf::from(format!(
                "{}/",
                roaming.to_string_lossy().replace('\\', "/").to_uppercase()
            ));
            let alt_local = PathBuf::from(format!(
                "{}/",
                local.to_string_lossy().replace('\\', "/").to_lowercase()
            ));
            let alt = StoragePaths::from_roots(alt_roaming, alt_local);
            assert_eq!(base_id, alt.instance_scope_id());

            // Drive root preserves `c:`.
            let root_a = StoragePaths::from_roots(PathBuf::from(r"C:\"), PathBuf::from(r"D:\"));
            let root_b = StoragePaths::from_roots(PathBuf::from("c:/"), PathBuf::from("d:///"));
            assert_eq!(root_a.instance_scope_id(), root_b.instance_scope_id());
        }
    }

    #[test]
    fn instance_scope_id_isolates_portable_and_custom_storage_dirs() {
        let dir_a = tempdir().unwrap();
        let dir_b = tempdir().unwrap();

        let portable_a = StoragePaths::resolve_with_exe_dir(Some(dir_a.path())).unwrap();
        let portable_b = StoragePaths::resolve_with_exe_dir(Some(dir_b.path())).unwrap();
        assert_ne!(
            portable_a.instance_scope_id(),
            portable_b.instance_scope_id()
        );

        // Distinct roaming_dir (PAPYRUS_CONFIG_DIR) with shared local_dir.
        let shared_local = dir_a.path().join("shared_local");
        let cfg_a = StoragePaths::from_roots(dir_a.path().join("cfg_a"), shared_local.clone());
        let cfg_b = StoragePaths::from_roots(dir_a.path().join("cfg_b"), shared_local);
        assert_ne!(cfg_a.instance_scope_id(), cfg_b.instance_scope_id());

        // Shared roaming_dir with distinct local_dir (PAPYRUS_DATA_DIR).
        let shared_roaming = dir_a.path().join("shared_roaming");
        let data_a = StoragePaths::from_roots(shared_roaming.clone(), dir_a.path().join("data_a"));
        let data_b = StoragePaths::from_roots(shared_roaming, dir_a.path().join("data_b"));
        assert_ne!(data_a.instance_scope_id(), data_b.instance_scope_id());
    }
}

#[cfg(test)]
mod appearance_tests {
    use super::*;
    use crate::{DocumentMode, PatternSetting, SettingsMutation, SettingsReducer};
    #[test]
    fn legacy_appearance_slots_survive_restart_and_per_theme_paper_reset() {
        let temp = tempfile::tempdir().unwrap();
        let paths = StoragePaths::from_roots(temp.path().join("用户"), temp.path().join("本地"));
        let store = SettingsStore::new(paths.clone());
        fs::create_dir_all(&paths.roaming_dir).unwrap();
        for key in [
            "github",
            "papyrus-tex-fl",
            "papyrus-tex-nl",
            "papyrus-tex-fd",
            "papyrus-tex-nd",
        ] {
            fs::write(
                paths.settings_file(),
                serde_json::json!({"light_theme_id":key,"dark_theme_id":key}).to_string(),
            )
            .unwrap();
            let mut s = store.load().unwrap().settings;
            assert_eq!(s.document_mode, DocumentMode::FollowShell);
            assert!(s.paper_overrides.is_empty());
            assert_eq!(s.light_theme_id, key);
            assert_eq!(s.dark_theme_id, key);
            assert!(
                SettingsReducer::apply(&mut s, SettingsMutation::SetLightTheme(key.into()))
                    .is_empty()
            );
            store.save(&s).unwrap();
            assert_eq!(store.load().unwrap().settings, s);
        }
        for mode in [
            DocumentMode::Light,
            DocumentMode::Dark,
            DocumentMode::FollowShell,
        ] {
            for pattern in [
                PatternSetting::Plain,
                PatternSetting::Dots,
                PatternSetting::Ruled,
            ] {
                let mut s = store.load().unwrap().settings;
                SettingsReducer::apply(&mut s, SettingsMutation::SetLightTheme("Vellum".into()));
                SettingsReducer::apply(&mut s, SettingsMutation::SetDocumentMode(mode));
                SettingsReducer::apply(
                    &mut s,
                    SettingsMutation::SetPaperOverride("Vellum".into(), pattern),
                );
                SettingsReducer::apply(
                    &mut s,
                    SettingsMutation::SetPaperOverride("github".into(), PatternSetting::Dots),
                );
                assert!(
                    SettingsReducer::apply(
                        &mut s,
                        SettingsMutation::SetPaperOverride("Vellum".into(), pattern)
                    )
                    .is_empty()
                );
                store.save(&s).unwrap();
                let mut loaded = store.load().unwrap().settings;
                assert_eq!(loaded, s);
                SettingsReducer::apply(
                    &mut loaded,
                    SettingsMutation::ResetPaperOverride("Vellum".into()),
                );
                assert_eq!(loaded.paper_overrides.len(), 1);
                assert_eq!(loaded.paper_overrides["github"], PatternSetting::Dots);
                store.save(&loaded).unwrap();
                assert_eq!(store.load().unwrap().settings, loaded);
            }
        }
        fs::write(paths.settings_file(), "{").unwrap();
        let recovered = store.load().unwrap();
        assert_eq!(recovered.settings, AppSettings::default());
        assert!(recovered.corrupt_backup.unwrap().is_file());
        let previous: AppSettings =
            serde_json::from_slice(&fs::read(paths.settings_backup_file()).unwrap()).unwrap();
        assert_eq!(previous.light_theme_id, "Vellum");
    }

    #[test]
    fn legacy_export_migration_distinguishes_default_technical_from_user_preset() {
        use crate::{ExportStyleSetting, HtmlDeliveryMode};

        let temp = tempfile::tempdir().unwrap();
        let paths =
            StoragePaths::from_roots(temp.path().join("roaming"), temp.path().join("local"));
        let store = SettingsStore::new(paths.clone());
        fs::create_dir_all(&paths.roaming_dir).unwrap();

        // 1. Pre-M5a config with historical default `"pdf_theme": "technical"` migrates to ThemeDefault.
        fs::write(
            paths.settings_file(),
            r#"{"export": {"pdf_paper": "A4", "pdf_theme": "technical"}}"#,
        )
        .unwrap();
        let loaded = store.load().unwrap().settings;
        assert_eq!(loaded.export.pdf_theme, "technical");
        assert_eq!(loaded.export.pdf_style, ExportStyleSetting::ThemeDefault);
        assert_eq!(loaded.export.html_style, ExportStyleSetting::ThemeDefault);
        assert_eq!(loaded.export.html_delivery, HtmlDeliveryMode::SingleFile);
        assert!(!loaded.export.html_embed_full_cjk);
        assert!(!loaded.export.pdf_paper_pattern);
        assert!(!loaded.export.strict_fonts);

        // 2. Pre-M5a config with explicit `"pdf_theme": "classic"` preserves ExistingPreset("classic").
        fs::write(
            paths.settings_file(),
            r#"{"export": {"pdf_paper": "Letter", "pdf_theme": "classic"}}"#,
        )
        .unwrap();
        let loaded = store.load().unwrap().settings;
        assert_eq!(loaded.export.pdf_theme, "classic");
        assert_eq!(
            loaded.export.pdf_style,
            ExportStyleSetting::ExistingPreset {
                preset: "classic".into()
            }
        );

        // 3. Explicit M5a `"existing_preset": "technical"` is NOT rewritten back to ThemeDefault.
        let mut s = AppSettings::default();
        assert!(
            !SettingsReducer::apply(
                &mut s,
                SettingsMutation::SetPdfThemePreset("technical".into()),
            )
            .is_empty()
        );
        assert!(
            !SettingsReducer::apply(
                &mut s,
                SettingsMutation::SetHtmlDelivery(HtmlDeliveryMode::Directory),
            )
            .is_empty()
        );
        assert!(
            !SettingsReducer::apply(&mut s, SettingsMutation::SetStrictFonts(true),).is_empty()
        );
        store.save(&s).unwrap();
        let reloaded = store.load().unwrap().settings;
        assert_eq!(
            reloaded.export.pdf_style,
            ExportStyleSetting::ExistingPreset {
                preset: "technical".into()
            }
        );
        assert_eq!(reloaded.export.html_delivery, HtmlDeliveryMode::Directory);
        assert!(reloaded.export.strict_fonts);

        // 4. Switching back to ThemeDefault while pdf_theme remains "classic" stays ThemeDefault.
        let mut s2 = reloaded;
        s2.export.pdf_theme = "classic".into();
        SettingsReducer::apply(
            &mut s2,
            SettingsMutation::SetPdfStyle(ExportStyleSetting::ThemeDefault),
        );
        store.save(&s2).unwrap();
        let reloaded2 = store.load().unwrap().settings;
        assert_eq!(reloaded2.export.pdf_theme, "classic");
        assert_eq!(reloaded2.export.pdf_style, ExportStyleSetting::ThemeDefault);
    }

    #[test]
    fn t02_simultaneous_corruption_of_settings_and_backup_recovers_safely() {
        let temp = tempfile::tempdir().unwrap();
        let paths =
            StoragePaths::from_roots(temp.path().join("roaming"), temp.path().join("local"));
        let store = SettingsStore::new(paths.clone());
        fs::create_dir_all(&paths.roaming_dir).unwrap();

        let bad_main = "{ invalid main settings json";
        let bad_bak = "<<< invalid backup json >>>";
        fs::write(paths.settings_file(), bad_main).unwrap();
        fs::write(paths.settings_backup_file(), bad_bak).unwrap();

        let outcome = store.load().unwrap();
        assert_eq!(outcome.settings, AppSettings::default());
        assert!(
            !outcome.warnings.is_empty(),
            "expected diagnostic warning on simultaneous corruption"
        );
        let corrupt_backup = outcome
            .corrupt_backup
            .expect("corrupt settings.json must be preserved as backup");
        assert!(corrupt_backup.is_file());
        assert_eq!(fs::read_to_string(&corrupt_backup).unwrap(), bad_main);
        assert!(!paths.settings_file().exists());
        // Existing .bak is untouched during load.
        assert_eq!(
            fs::read_to_string(paths.settings_backup_file()).unwrap(),
            bad_bak
        );

        // Subsequent save writes cleanly and reloads without error.
        let mut next = outcome.settings;
        SettingsReducer::apply(&mut next, SettingsMutation::SetLightTheme("Vellum".into()));
        SettingsReducer::apply(
            &mut next,
            SettingsMutation::SetDocumentMode(DocumentMode::Dark),
        );
        SettingsReducer::apply(
            &mut next,
            SettingsMutation::SetPaperOverride("Vellum".into(), PatternSetting::Ruled),
        );
        store.save(&next).unwrap();

        let reloaded = store.load().unwrap();
        assert!(reloaded.warnings.is_empty());
        assert!(reloaded.corrupt_backup.is_none());
        assert_eq!(reloaded.settings, next);
        // The preserved corrupt backup from the earlier recovery remains intact.
        assert_eq!(fs::read_to_string(&corrupt_backup).unwrap(), bad_main);
    }

    #[test]
    fn t02_legacy_pre_vellum_config_migrates_and_roundtrips_mode_and_pattern() {
        use crate::ExportStyleSetting;

        let temp = tempfile::tempdir().unwrap();
        let paths =
            StoragePaths::from_roots(temp.path().join("roaming"), temp.path().join("local"));
        let store = SettingsStore::new(paths.clone());
        fs::create_dir_all(&paths.roaming_dir).unwrap();

        // Pre-Vellum config JSON without document_mode, paper_overrides, or pdf_style/html_style.
        let pre_vellum_json = serde_json::json!({
            "schema_version": 1,
            "indent_size": 4,
            "custom_font_size": 19,
            "auto_save_enabled": true,
            "save_on_switch": false,
            "light_theme_id": "papyrus-tex-nl",
            "use_separate_dark_theme": true,
            "dark_theme_id": "papyrus-tex-nd",
            "export": {
                "pdf_paper": "Letter",
                "pdf_theme": "classic"
            }
        });
        fs::write(paths.settings_file(), pre_vellum_json.to_string()).unwrap();

        let outcome = store.load().unwrap();
        assert!(outcome.warnings.is_empty());
        assert!(outcome.corrupt_backup.is_none());
        let mut settings = outcome.settings;
        assert_eq!(settings.indent_size, 4);
        assert_eq!(settings.custom_font_size, 19);
        assert!(settings.auto_save_enabled);
        assert!(settings.save_on_switch); // normalized invariant
        assert_eq!(settings.light_theme_id, "papyrus-tex-nl");
        assert!(settings.use_separate_dark_theme);
        assert_eq!(settings.dark_theme_id, "papyrus-tex-nd");
        assert_eq!(settings.document_mode, DocumentMode::FollowShell);
        assert!(settings.paper_overrides.is_empty());
        assert_eq!(
            settings.export.pdf_style,
            ExportStyleSetting::ExistingPreset {
                preset: "classic".into()
            }
        );

        // Mutate mode and paper pattern, save, and verify clean round-trip while preserving
        // all explicit user choices.
        SettingsReducer::apply(
            &mut settings,
            SettingsMutation::SetDocumentMode(DocumentMode::Dark),
        );
        SettingsReducer::apply(
            &mut settings,
            SettingsMutation::SetPaperOverride("papyrus-tex-nd".into(), PatternSetting::Dots),
        );
        store.save(&settings).unwrap();

        let reloaded = store.load().unwrap().settings;
        assert_eq!(reloaded, settings);
        assert_eq!(reloaded.document_mode, DocumentMode::Dark);
        assert_eq!(
            reloaded.paper_overrides.get("papyrus-tex-nd"),
            Some(&PatternSetting::Dots)
        );
        assert_eq!(reloaded.light_theme_id, "papyrus-tex-nl");
        assert_eq!(reloaded.dark_theme_id, "papyrus-tex-nd");
        assert_eq!(reloaded.indent_size, 4);
        assert_eq!(reloaded.custom_font_size, 19);
        assert_eq!(
            reloaded.export.pdf_style,
            ExportStyleSetting::ExistingPreset {
                preset: "classic".into()
            }
        );
    }
}
