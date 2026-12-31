//! One catalog per process. A scan never mutates the current editors.
use super::*;
use papyrus_config::{DocumentMode, PatternSetting, SettingsMutation, SettingsReducer};
use papyrus_theme::{Catalog, Pattern, Preference};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fs, io,
    path::Path,
    rc::Rc,
};

#[derive(PartialEq, Eq, Clone)]
pub(super) struct Preferences {
    light: String,
    dark: String,
    separate: bool,
    mode: DocumentMode,
    paper: BTreeMap<String, PatternSetting>,
}
impl Preferences {
    fn read(s: &AppSettings) -> Self {
        Self {
            light: s.light_theme_id.clone(),
            dark: s.dark_theme_id.clone(),
            separate: s.use_separate_dark_theme,
            mode: s.document_mode,
            paper: s.paper_overrides.clone(),
        }
    }
    pub fn apply(&self, s: &mut AppSettings) {
        s.light_theme_id.clone_from(&self.light);
        s.dark_theme_id.clone_from(&self.dark);
        s.use_separate_dark_theme = self.separate;
        s.document_mode = self.mode;
        s.paper_overrides.clone_from(&self.paper);
    }
}

pub(super) struct Themes {
    pub index: Arc<Catalog>,
    pub prefs: Preferences,
    ticket: Rc<Cell<u64>>,
    imported: BTreeMap<String, String>,
    cache: RefCell<Vec<Arc<ResolvedTheme>>>,
}
impl gpui::Global for Themes {}

pub fn dark(w: &Window) -> bool {
    matches!(
        w.appearance(),
        gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
    )
}
fn slot(s: &AppSettings, dark: bool) -> &str {
    if s.use_separate_dark_theme && dark {
        &s.dark_theme_id
    } else {
        &s.light_theme_id
    }
}

impl Themes {
    pub fn resolve(&self, s: &AppSettings, shell: bool) -> Arc<ResolvedTheme> {
        let dark = match s.document_mode {
            DocumentMode::FollowShell => shell,
            DocumentMode::Light => false,
            DocumentMode::Dark => true,
        };
        let id = slot(s, shell);
        let mut snapshot = self.index.choose(
            id,
            Preference {
                dark,
                ..Default::default()
            },
        );
        if let Some(pattern) = s.paper_overrides.get(&snapshot.id) {
            let pattern = match pattern {
                PatternSetting::Plain => Pattern::Plain,
                PatternSetting::Dots => Pattern::Dots,
                PatternSetting::Ruled => Pattern::Ruled,
            };
            snapshot = self.index.choose(
                &snapshot.id,
                Preference {
                    dark,
                    pattern: Some(pattern),
                    ..Default::default()
                },
            );
        }
        let roles = &snapshot.roles;
        let body = self.imported.get(&roles.body.faces[0]);
        let code = self.imported.get(&roles.code.faces[0]);
        if body.is_some() || code.is_some() {
            Arc::make_mut(&mut snapshot).bind_imports(self.imported.len() as u64, body, code);
        }
        let mut cache = self.cache.borrow_mut();
        if let Some(saved) = cache.iter().find(|v| {
            v.font_generation == snapshot.font_generation
                && v.digest == snapshot.digest
                && v.generation == snapshot.generation
                && v.id == snapshot.id
                && v.is_dark == snapshot.is_dark
                && v.paint_key == snapshot.paint_key
                && v.layout_key == snapshot.layout_key
        }) {
            return saved.clone();
        }
        cache.push(snapshot.clone());
        snapshot
    }
}
pub fn diagnostic(
    index: &Catalog,
    s: &AppSettings,
    dark: bool,
    doc: &ResolvedTheme,
) -> Option<String> {
    let id = slot(s, dark);
    let mut problems = index.diagnostics.clone();
    if !doc.id.eq_ignore_ascii_case(id) {
        problems.insert(0, format!("主题 {id} 不可用"))
    }
    (!problems.is_empty()).then(|| {
        format!(
            "{} · 当前主题 {} ({})",
            problems.join(" / "),
            doc.name,
            doc.id
        )
    })
}

fn user_root() -> io::Result<PathBuf> {
    Ok(StoragePaths::resolve()?.roaming_dir.join("themes"))
}

fn verified(path: &Path) -> io::Result<fs::File> {
    let file = papyrus_platform::open_stable(path)?;
    let stamp = papyrus_platform::file_stamp(&file)?;
    if stamp.links != 1 {
        return Err(io::Error::other("theme.json: multiple hard links"));
    }
    papyrus_platform::check_open_path(&file, path)?;
    Ok(file)
}
pub fn discover(safe: bool) -> Result<Catalog, String> {
    let builtin = papyrus_theme::installation()?;
    let user = (!safe)
        .then(user_root)
        .transpose()
        .map_err(|e| e.to_string())?;
    Catalog::scan(&builtin, user.as_deref(), verified)
}
pub fn install(index: Catalog, settings: &AppSettings, cx: &mut App) {
    let service = Themes {
        index: Arc::new(index),
        prefs: Preferences::read(settings),
        ticket: Default::default(),
        imported: Default::default(),
        cache: Default::default(),
    };
    cx.set_global(papyrus_editor::ThemeSeed(service.resolve(settings, false)));
    cx.set_global(service);
}

pub fn initialize(safe: bool, cx: &mut App) {
    if cx.has_global::<Themes>() {
        return;
    }
    #[cfg(test)]
    let index = Catalog::scan(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../themes")
            .canonicalize()
            .unwrap(),
        None,
        verified,
    )
    .unwrap();
    #[cfg(test)]
    let _ = safe;
    #[cfg(not(test))]
    let index = discover(safe).expect("checked installation");
    install(index, &AppSettings::default(), cx);
}

impl Papyrus {
    pub(super) fn broadcast_themes(&mut self, cx: &mut Context<Self>) {
        let prefs = Preferences::read(&self.settings);
        if cx.global::<Themes>().prefs != prefs {
            cx.update_global::<Themes, _>(|state, _| state.prefs = prefs);
        }
        self.sync_snapshot(cx);
    }

    pub(super) fn update_theme_pref(&mut self, mutation: SettingsMutation, cx: &mut Context<Self>) {
        self.update_theme_prefs([mutation], cx);
    }

    fn update_theme_prefs(
        &mut self,
        changes: impl IntoIterator<Item = SettingsMutation>,
        cx: &mut Context<Self>,
    ) {
        cx.global::<Themes>().prefs.apply(&mut self.settings);
        let mut changed = false;
        for change in changes {
            changed |= !SettingsReducer::apply(&mut self.settings, change).is_empty();
        }
        if !changed {
            return;
        }
        self.broadcast_themes(cx);
        if self.safe_mode {
            self.status = format!("安全模式 · 主题 {} 仅本次生效", self.active_theme.name);
        } else {
            self.settings.record_recent_files = self.record_history.get();
            if let Err(error) =
                StoragePaths::resolve().and_then(|p| SettingsStore::new(p).save(&self.settings))
            {
                self.status = format!(
                    "主题 {} 仅本次生效 · 偏好设置写入失败 · {error}",
                    self.active_theme.id
                );
            }
        }
    }

    pub(super) fn sync_snapshot(&mut self, cx: &mut Context<Self>) {
        let registry = cx.global::<Themes>();
        registry.prefs.apply(&mut self.settings);
        self.themes = registry.index.clone();
        let next = registry.resolve(&self.settings, self.dark_window);
        if let Some(msg) = diagnostic(&self.themes, &self.settings, self.dark_window, &next) {
            self.status = msg;
        }
        if self.status.starts_with("主题不可用") && self.themes.get(&next.id).is_some() {
            self.status.clear()
        }
        if !Arc::ptr_eq(&self.active_theme, &next) {
            papyrus_platform::sync_window_dark_titlebar(next.is_dark);
            let reload = next.roles.embedded() != self.active_theme.roles.embedded()
                || self.active_theme.generation != next.generation;
            self.active_theme = next;
            if reload {
                self.request_fonts(!self.active_theme.roles.embedded().is_empty(), cx);
            }
            self.propagate_snapshot(cx);
        }
        if self.quick_open.open {
            self.refresh_quick_open(cx);
        }
        cx.notify();
    }
    fn propagate_snapshot(&self, cx: &mut Context<Self>) {
        for view in std::iter::once(&self.editor).chain(self.tabs.iter().map(|t| &t.editor)) {
            view.update(cx, |e, c| {
                e.install_snapshot(
                    self.active_theme.clone(),
                    self.font_request.faces.clone(),
                    c,
                )
            });
        }
        self.sync_auxiliary_editor_themes(cx);
    }

    pub(super) fn select_theme(&mut self, id: &str, w: &Window, cx: &mut Context<Self>) {
        self.select_variant(id, None, w, cx);
    }

    fn select_variant(
        &mut self,
        id: &str,
        mode: Option<DocumentMode>,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        let index = &cx.global::<Themes>().index;
        let Some(pack) = index.get(id) else {
            self.status = format!(
                "主题 {id} 已不可用，当前主题 {}。请重新扫描。",
                self.active_theme.name
            );
            cx.notify();
            return;
        };
        let id = pack.file.id.clone();
        self.dark_window = dark(w);
        let retry = self.active_theme.id == id && !self.active_theme.roles.embedded().is_empty();
        let mutation = if cx.global::<Themes>().prefs.separate && self.dark_window {
            SettingsMutation::SetDarkTheme(id)
        } else {
            SettingsMutation::SetLightTheme(id)
        };
        self.update_theme_prefs(
            std::iter::once(mutation).chain(mode.map(SettingsMutation::SetDocumentMode)),
            cx,
        );
        if retry && !self.font_request.pending && !self.active_theme.roles.embedded().is_empty() {
            self.request_fonts(true, cx);
        }
    }

    #[cfg(feature = "native-smoke")]
    pub(super) fn preview_snapshot(&mut self, id: &str, cx: &mut Context<Self>) {
        self.active_theme = self.themes.choose(id, Default::default());
        self.propagate_snapshot(cx);
    }

    #[cfg(feature = "native-smoke")]
    pub(super) fn preview_snapshot_variant(
        &mut self,
        id: &str,
        dark: bool,
        cx: &mut Context<Self>,
    ) {
        self.active_theme = self.themes.choose(
            id,
            papyrus_theme::Preference {
                dark,
                ..Default::default()
            },
        );
        self.propagate_snapshot(cx);
    }

    pub(super) fn open_theme_folder(&mut self, cx: &mut Context<Self>) {
        if self.safe_mode {
            return;
        }
        let result = user_root().and_then(|dir| {
            fs::create_dir_all(&dir)?;
            if dir.symlink_metadata()?.is_symlink() {
                return Err(io::Error::other("主题目录是链接"));
            }
            cx.open_with_system(&dir);
            Ok(())
        });
        if let Err(e) = result {
            self.status = format!("打开主题目录失败 · {e}");
        }
        cx.notify();
    }

    fn accept_scan(
        &mut self,
        request: u64,
        result: Result<Catalog, String>,
        cx: &mut Context<Self>,
    ) {
        let service = cx.global::<Themes>();
        if request != service.ticket.get() {
            return;
        }
        let mut index = match result {
            Ok(index) => index,
            Err(error) => {
                self.status = error;
                cx.notify();
                return;
            }
        };
        let mut kept = Vec::new();
        // Preserve live packages used by any window until a valid replacement
        // has been parsed, even when another window initiated the scan.
        for id in [
            &service.prefs.light,
            &service.prefs.dark,
            &self.active_theme.id,
        ] {
            if index.retain_live(&service.index, id) {
                kept.push(format!("{id}: 保留当前有效快照，请修复后重新扫描"));
            }
        }
        index.diagnostics.extend(kept);
        index.generation = service.index.generation + 1;
        self.status = format!("已重新扫描 · {} 个主题", index.len());
        cx.update_global::<Themes, _>(|state, _| {
            state.index = Arc::new(index);
            state.cache.borrow_mut().clear();
        });
        self.sync_snapshot(cx);
    }

    pub(super) fn rescan_themes(&mut self, cx: &mut Context<Self>) {
        let ticket = cx.global::<Themes>().ticket.clone();
        let request = ticket.get() + 1;
        ticket.set(request);
        let safe = self.safe_mode;
        self.status = "正在检查主题目录…".into();
        cx.notify();
        let job = cx
            .background_executor()
            .spawn(async move { discover(safe) });
        cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |app, cx| {
                app.accept_scan(request, result, cx);
            });
        })
        .detach();
    }
}

use papyrus_commands::{Catalog as Messages, MsgKey, ThemeAction};
type Choice = (ThemeAction, String, bool);
impl Papyrus {
    pub(super) fn theme_groups(&self) -> Vec<(&'static str, Vec<Choice>)> {
        let msg = |key| Messages::raw(self.lang(), key);
        let [themes, modes, paper, tools] = self.theme_choices();
        vec![
            (msg(MsgKey::MenuThemes), themes),
            (msg(MsgKey::ThemeMode), modes),
            (msg(MsgKey::ThemePaper), paper),
            ("", tools),
        ]
    }

    pub(super) fn theme_choices(&self) -> [Vec<Choice>; 4] {
        let msg = |key| Messages::raw(self.lang(), key);
        let pattern = self
            .settings
            .paper_overrides
            .get(&self.active_theme.id)
            .copied();
        let themes = self
            .themes
            .list()
            .into_iter()
            .map(|entry| {
                let title = if let Some(old) = papyrus_theme::ThemeId::from_id(&entry.id) {
                    if self.lang() == papyrus_commands::ResolvedLang::En {
                        old.display_name_en().to_owned()
                    } else {
                        old.display_name_zh().to_owned()
                    }
                } else {
                    entry.name.clone()
                };
                (
                    ThemeAction::SelectTheme(entry.id.clone()),
                    title,
                    self.active_theme.id == entry.id,
                )
            })
            .collect();
        let modes = [
            (DocumentMode::FollowShell, MsgKey::ThemeFollow),
            (DocumentMode::Light, MsgKey::ThemeLight),
            (DocumentMode::Dark, MsgKey::ThemeDark),
        ]
        .into_iter()
        .map(|(m, k)| {
            (
                ThemeAction::DocumentMode(m),
                msg(k).into(),
                m == self.settings.document_mode,
            )
        })
        .collect();
        let mut paper: Vec<_> = [
            (PatternSetting::Plain, MsgKey::PaperPlain),
            (PatternSetting::Dots, MsgKey::PaperDots),
            (PatternSetting::Ruled, MsgKey::PaperRuled),
        ]
        .into_iter()
        .map(|(p, k)| {
            (
                ThemeAction::Paper(p),
                msg(k).to_string(),
                Some(p) == pattern,
            )
        })
        .collect();
        paper.push((
            ThemeAction::ResetPaper,
            msg(MsgKey::ThemeReset).into(),
            pattern.is_none(),
        ));
        let mut actions = vec![(
            ThemeAction::RescanThemes,
            msg(MsgKey::ThemeRescan).to_owned(),
            false,
        )];
        if !self.safe_mode {
            if [
                &self.active_theme.roles.body.faces[0],
                &self.active_theme.roles.code.faces[0],
            ]
            .iter()
            .any(|id| papyrus_theme::user_digest(id).is_some())
            {
                actions.push((
                    ThemeAction::ImportThemeFont,
                    if self.lang() == papyrus_commands::ResolvedLang::En {
                        "Authorize local font…"
                    } else {
                        "授权本地字体…"
                    }
                    .into(),
                    false,
                ));
            }
            actions.push((
                ThemeAction::OpenThemeFolder,
                msg(MsgKey::ThemeOpen).into(),
                false,
            ))
        }
        [themes, modes, paper, actions]
    }
    pub(super) fn theme_actions(&self) -> Vec<Choice> {
        self.theme_groups()
            .into_iter()
            .flat_map(|(group, items)| {
                items.into_iter().map(move |(cmd, label, on)| {
                    let title = if group.is_empty() {
                        label
                    } else {
                        format!("{group} · {label}")
                    };
                    (cmd, title, on)
                })
            })
            .collect()
    }
    pub(super) fn dispatch_theme(
        &mut self,
        action: ThemeAction,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ThemeAction::ImportThemeFont => self.authorize_font(w, cx),
            ThemeAction::SelectVariant(id, mode) => self.select_variant(&id, Some(mode), w, cx),
            ThemeAction::SelectTheme(id) => self.select_theme(&id, w, cx),
            ThemeAction::DocumentMode(mode) => {
                self.update_theme_pref(SettingsMutation::SetDocumentMode(mode), cx)
            }
            ThemeAction::Paper(pattern) => self.update_theme_pref(
                SettingsMutation::SetPaperOverride(self.active_theme.id.clone(), pattern),
                cx,
            ),
            ThemeAction::ResetPaper => self.update_theme_pref(
                SettingsMutation::ResetPaperOverride(self.active_theme.id.clone()),
                cx,
            ),
            ThemeAction::OpenThemeFolder => self.open_theme_folder(cx),
            ThemeAction::RescanThemes => self.rescan_themes(cx),
        }
    }
}

mod imported;
#[cfg(test)]
mod tests {
    use super::{DocumentMode, PatternSetting, SettingsMutation, ThemeAction, Themes, verified};
    use crate::{Document, Papyrus};
    use gpui::EntityInputHandler;
    use std::{fs, sync::Arc};

    #[gpui::test]
    fn windows_share_document_snapshots_without_changing_composition_or_content(
        cx: &mut gpui::TestAppContext,
    ) {
        let (first, _) = cx.add_window_view(|w, c| Papyrus::new(w, c, None, true));
        let (second, cx) = cx.add_window_view(|w, c| Papyrus::new(w, c, None, true));
        let source = "# 首行\r\n\r\n𠮷 e\u{301}👨‍👩‍👧‍👦 正文";
        let version = cx.update(|w, cx| {
            second.update(cx, |p, c| {
                p.editor.update(c, |e, c| {
                    e.replace_document(Document::new(source), w, c);
                    e.reveal(2..8, w, c);
                    e.replace_and_mark_text_in_range(None, "pin", Some(3..3), w, c);
                });
                let e = p.editor.read(c);
                assert!(e.is_composing());
                (
                    e.document.version(),
                    e.document.content_id(),
                    e.caret_offset(),
                    e.snapshot().clone(),
                )
            })
        });
        cx.update(|w, cx| {
            first.update(cx, |app, c| {
                app.new_tab(w, c);
                app.update_theme_pref(SettingsMutation::SetUseSeparateDarkTheme(false), c);
                let before = app.generations(c);
                for i in 0..10 {
                    let id = if i % 2 == 0 {
                        "github"
                    } else {
                        "papyrus-tex-nl"
                    };
                    app.dispatch_theme(ThemeAction::SelectTheme(id.into()), w, c);
                    assert_eq!(app.active_theme.id, id);
                    assert_eq!(app.generations(c), before);
                    assert!(Arc::ptr_eq(
                        &app.active_theme,
                        app.tabs[0].editor.read(c).snapshot()
                    ));
                    assert!(Arc::ptr_eq(
                        &app.active_theme,
                        app.quick_open.input.read(c).snapshot()
                    ));
                }
                app.dispatch_theme(ThemeAction::DocumentMode(DocumentMode::Dark), w, c);
                app.dispatch_theme(ThemeAction::Paper(PatternSetting::Dots), w, c);
                assert_eq!(app.active_theme.paper.pattern, papyrus_theme::Pattern::Dots);
                app.dispatch_theme(ThemeAction::SelectTheme("../../themes".into()), w, c);
                assert!(app.status.contains("重新扫描"));
            });
        });
        cx.update(|w, cx| {
            let snapshot = first.read(cx).active_theme.clone();
            second.update(cx, |app, c| {
                assert!(Arc::ptr_eq(&snapshot, &app.active_theme));
                app.editor.update(c, |e, c| {
                    assert!(Arc::ptr_eq(&version.3, e.snapshot()));
                    assert_eq!(
                        (
                            e.document.version(),
                            e.document.content_id(),
                            e.caret_offset()
                        ),
                        (version.0, version.1, version.2)
                    );
                    assert_eq!(e.document.prefix(1024).unwrap(), source);
                    assert!(e.marked_text_range(w, c).is_some());
                    e.unmark_text(w, c);
                    e.install_snapshot(snapshot.clone(), Default::default(), c);
                    assert!(Arc::ptr_eq(e.snapshot(), &snapshot));
                    assert_eq!(e.document.prefix(1024).unwrap(), source);
                    assert!(
                        !e.document.is_dirty() && !e.document.can_undo() && !e.document.can_redo()
                    );
                });
                app.quick_open
                    .input
                    .update(c, |e, c| e.replace_document(Document::new(">Vellum"), w, c));
                app.refresh_quick_open(c);
                assert!(
                    app.quick_open
                        .results
                        .iter()
                        .any(|item| item.action == Some(ThemeAction::SelectTheme("Vellum".into())))
                );
            });
        });
    }

    #[gpui::test]
    fn newest_valid_rescan_wins_and_broken_builtin_directory_freezes_state(
        cx: &mut gpui::TestAppContext,
    ) {
        let (app, cx) = cx.add_window_view(|w, c| Papyrus::new(w, c, None, true));
        cx.update(|w, cx| {
            app.update(cx, |app, c| {
                let temp = tempfile::tempdir().unwrap();
                let dir = temp
                    .path()
                    .canonicalize()
                    .unwrap()
                    .join("用户 目录")
                    .join("themes");
                let pack = dir.join("Ink_Test");
                fs::create_dir_all(&pack).unwrap();
                let index = &app.themes;
                let mut file = index.get("github").unwrap().file.clone();
                file.id = "Ink_Test".into();
                file.name = "试验 甲".into();
                let digest_id = format!("user.{}", "a".repeat(64));
                file.font_roles.body.faces.insert(0, digest_id.clone());
                let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../themes")
                    .canonicalize()
                    .unwrap();
                let scan = || papyrus_theme::Catalog::scan(&source, Some(&dir), verified);
                let write = |f: &papyrus_theme::ThemeFile| {
                    fs::write(pack.join("theme.json"), serde_json::to_vec(f).unwrap()).unwrap()
                };
                write(&file);
                assert!(!app.themes.list().iter().any(|f| f.id == file.id));
                let token = c.global::<Themes>().ticket.clone();
                token.set(2);
                app.accept_scan(1, scan(), c);
                assert!(app.themes.get(&file.id).is_none());
                let inspected = scan().unwrap();
                assert!(
                    inspected.get(&file.id).is_some(),
                    "{:?}",
                    inspected.diagnostics
                );
                app.accept_scan(2, Ok(inspected), c);
                assert!(
                    app.theme_actions()
                        .iter()
                        .any(|(a, _, _)| a == &ThemeAction::SelectTheme(file.id.clone()))
                );
                app.dispatch_theme(ThemeAction::SelectTheme(file.id.clone()), w, c);
                let saved = app.active_theme.clone();
                assert_eq!(saved.name, file.name);
                assert_eq!(saved.body_font_family, "Segoe UI");
                assert!(app.requested_font(c).is_none());
                app.safe_mode = false;
                assert_eq!(app.requested_font(c), Some(digest_id));
                assert!(
                    app.theme_actions()
                        .iter()
                        .any(|(action, _, _)| *action == ThemeAction::ImportThemeFont)
                );
                app.safe_mode = true;
                fs::write(pack.join("theme.json"), b"{").unwrap();
                app.accept_scan(2, scan(), c);
                assert_eq!(app.active_theme.digest, saved.digest);
                assert!(app.status.contains("theme.json") && app.status.contains(&file.id));
                let pinned = app.active_theme.clone();
                app.accept_scan(2, Err(papyrus_theme::REPAIR.into()), c);
                assert!(Arc::ptr_eq(&pinned, &app.active_theme));
                assert!(app.status.contains(papyrus_theme::REPAIR));
                file.name = "试验 乙".into();
                write(&file);
                app.accept_scan(2, scan(), c);
                assert_eq!(app.active_theme.name, file.name);
                assert_ne!(app.active_theme.digest, saved.digest);
                assert_eq!(saved.name, "试验 甲");
                assert_eq!(app.active_theme.layout_key, saved.layout_key);
            })
        });
    }

    #[gpui::test]
    fn t03_manual_rescan_gating_and_zero_font_io(cx: &mut gpui::TestAppContext) {
        use std::path::{Path, PathBuf};
        use std::sync::Mutex;

        static OPENED_PATHS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
        fn recording_open(path: &Path) -> std::io::Result<fs::File> {
            OPENED_PATHS.lock().unwrap().push(path.to_path_buf());
            verified(path)
        }

        let (app, wcx) = cx.add_window_view(|w, c| Papyrus::new(w, c, None, true));
        wcx.update(|w, cx| {
            app.update(cx, |app, c| {
                let temp = tempfile::tempdir().unwrap();
                let root = temp.path().canonicalize().unwrap();
                let user_dir = root.join("themes");
                let pack = user_dir.join("Gate_Theme");
                fs::create_dir_all(&pack).unwrap();
                // Place an unused font file next to the theme to ensure scanning never opens it.
                fs::write(pack.join("unused.ttf"), b"not-opened-during-scan").unwrap();

                let mut file = app.themes.get("github").unwrap().file.clone();
                file.id = "Gate_Theme".into();
                file.name = "Version 1".into();
                fs::write(pack.join("theme.json"), serde_json::to_vec(&file).unwrap()).unwrap();

                let builtin = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../themes")
                    .canonicalize()
                    .unwrap();

                OPENED_PATHS.lock().unwrap().clear();
                let initial =
                    papyrus_theme::Catalog::scan(&builtin, Some(&user_dir), recording_open)
                        .unwrap();
                let ticket = c.global::<Themes>().ticket.get();
                app.accept_scan(ticket, Ok(initial), c);
                app.dispatch_theme(ThemeAction::SelectTheme("Gate_Theme".into()), w, c);
                assert_eq!(app.active_theme.name, "Version 1");

                // Atomically replace theme.json on disk with "Version 2".
                file.name = "Version 2".into();
                let tmp_json = pack.join("theme.json.tmp");
                fs::write(&tmp_json, serde_json::to_vec(&file).unwrap()).unwrap();
                fs::rename(&tmp_json, pack.join("theme.json")).unwrap();

                // Active snapshot and catalog MUST NOT change until manual rescan is called.
                assert_eq!(app.active_theme.name, "Version 1");
                assert_eq!(app.themes.get("Gate_Theme").unwrap().file.name, "Version 1");

                // Explicit manual rescan picks up the atomically replaced theme.
                let rescanned =
                    papyrus_theme::Catalog::scan(&builtin, Some(&user_dir), recording_open)
                        .unwrap();
                let next_ticket = c.global::<Themes>().ticket.get();
                app.accept_scan(next_ticket, Ok(rescanned), c);
                assert_eq!(app.active_theme.name, "Version 2");

                // Verify scanning only opened theme.json files and 0 font files.
                let opened = OPENED_PATHS.lock().unwrap();
                assert!(!opened.is_empty());
                assert!(
                    opened
                        .iter()
                        .all(|p| p.file_name().and_then(|n| n.to_str()) == Some("theme.json")),
                    "scan opened non-theme file: {:?}",
                    *opened
                );
                assert!(
                    !c.has_global::<crate::font_loader::Service>(),
                    "scanning must not trigger bundled font loading"
                );
            });
        });
    }

    #[gpui::test]
    fn t03_font_authorization_rejection_keeps_safe_fallback(cx: &mut gpui::TestAppContext) {
        let (app, wcx) = cx.add_window_view(|w, c| Papyrus::new(w, c, None, true));
        let digest_id = format!("user.{}", "b".repeat(64));

        wcx.update(|w, cx| {
            app.update(cx, |app, c| {
                let temp = tempfile::tempdir().unwrap();
                let user_dir = temp.path().canonicalize().unwrap().join("themes");
                let pack = user_dir.join("Auth_Reject");
                fs::create_dir_all(&pack).unwrap();

                let mut file = app.themes.get("github").unwrap().file.clone();
                file.id = "Auth_Reject".into();
                file.name = "Auth Reject Test".into();
                file.font_roles.body.faces = vec![digest_id.clone(), "system.cjk".into()];
                fs::write(pack.join("theme.json"), serde_json::to_vec(&file).unwrap()).unwrap();

                let builtin = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../themes")
                    .canonicalize()
                    .unwrap();
                let catalog =
                    papyrus_theme::Catalog::scan(&builtin, Some(&user_dir), verified).unwrap();
                let ticket = c.global::<Themes>().ticket.get();
                app.accept_scan(ticket, Ok(catalog), c);
                app.safe_mode = false;
                app.dispatch_theme(ThemeAction::SelectTheme("Auth_Reject".into()), w, c);

                assert_eq!(app.active_theme.id, "Auth_Reject");
                assert_eq!(app.active_theme.body_font_family, "Microsoft YaHei");
                assert_eq!(app.requested_font(c).as_deref(), Some(digest_id.as_str()));

                // Trigger authorization prompt, then reject it ("使用回退字体" = button index 1).
                app.dispatch_theme(ThemeAction::ImportThemeFont, w, c);
            });
        });

        wcx.simulate_prompt_answer("使用回退字体");
        wcx.run_until_parked();

        wcx.update(|_, cx| {
            assert!(
                cx.global::<Themes>().imported.is_empty(),
                "rejected authorization must not import any font"
            );
            let app = app.read(cx);
            assert_eq!(app.active_theme.body_font_family, "Microsoft YaHei");
            assert_eq!(app.requested_font(cx).as_deref(), Some(digest_id.as_str()));
        });
    }

    #[gpui::test]
    fn t02_missing_user_themes_dir_fallback_and_zero_dirty_side_effects(
        cx: &mut gpui::TestAppContext,
    ) {
        let (app, wcx) = cx.add_window_view(|w, c| Papyrus::new(w, c, None, true));

        // 1. Missing/renamed user themes directory falls back to built-in while preserving
        //    the saved custom theme ID in AppSettings.
        let temp = tempfile::tempdir().unwrap();
        let renamed_missing_dir = temp.path().join("renamed_user_themes");
        let builtin = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../themes")
            .canonicalize()
            .unwrap();
        let scanned =
            papyrus_theme::Catalog::scan(&builtin, Some(&renamed_missing_dir), verified).unwrap();
        assert!(scanned.diagnostics.is_empty());

        let saved = papyrus_config::AppSettings {
            light_theme_id: "Missing_User_Theme".into(),
            use_separate_dark_theme: false,
            ..Default::default()
        };

        let fallback = scanned.choose(&saved.light_theme_id, Default::default());
        assert_ne!(fallback.id, "Missing_User_Theme");
        assert!(scanned.get(&fallback.id).unwrap().builtin);
        let diag = super::diagnostic(&scanned, &saved, false, &fallback)
            .expect("missing user theme must produce fallback diagnostic");
        assert!(diag.contains("Missing_User_Theme"));
        assert_eq!(saved.light_theme_id, "Missing_User_Theme");

        // 2. Switching themes, modes, and paper patterns leaves Document content_id,
        //    is_dirty(), and can_undo() completely untouched.
        wcx.update(|w, cx| {
            app.update(cx, |app, c| {
                app.editor.update(c, |e, c| {
                    e.replace_document(Document::new("# 洁净文档\n\n主题切换不改脏状态"), w, c);
                });
                let clean_id = app.editor.read(c).document.content_id();
                assert!(!app.editor.read(c).document.is_dirty());
                assert!(!app.editor.read(c).document.can_undo());

                for action in [
                    ThemeAction::SelectTheme("github".into()),
                    ThemeAction::SelectTheme("papyrus-tex-nl".into()),
                    ThemeAction::DocumentMode(DocumentMode::Dark),
                    ThemeAction::Paper(PatternSetting::Dots),
                    ThemeAction::Paper(PatternSetting::Ruled),
                    ThemeAction::DocumentMode(DocumentMode::Light),
                    ThemeAction::ResetPaper,
                    ThemeAction::DocumentMode(DocumentMode::FollowShell),
                ] {
                    app.dispatch_theme(action, w, c);
                    let doc = &app.editor.read(c).document;
                    assert_eq!(doc.content_id(), clean_id);
                    assert!(!doc.is_dirty());
                    assert!(!doc.can_undo());
                }
            });
        });
    }

    #[gpui::test]
    fn x02_delete_user_theme_and_rescan_mid_export_preserves_frozen_snapshot(
        cx: &mut gpui::TestAppContext,
    ) {
        use papyrus_media::render_snapshot::{
            ExportColor, ExportContext, ExportContextParams, ExportFontRoleSpec, ExportFormat,
            ExportInkSpec, ExportOverrides, ExportPaperPattern, ExportPaperSpec,
            ExportPresentation, ExportThemeSnapshot, ExportTypographySpec, FrozenFontBundle,
            diagram_font_spec_from_frozen,
        };
        use std::sync::atomic::AtomicBool;

        let (app, wcx) = cx.add_window_view(|w, c| Papyrus::new(w, c, None, true));
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let user_dir = root.join("themes");
        let pack = user_dir.join("Custom_X02");
        fs::create_dir_all(&pack).unwrap();

        let builtin = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../themes")
            .canonicalize()
            .unwrap();

        // Freeze ExportThemeSnapshot from Custom_X02 while it is active.
        let (frozen_theme, frozen_fonts, initial_fp) = wcx.update(|w, cx| {
            app.update(cx, |app, c| {
                let mut file = app.themes.get("github").unwrap().file.clone();
                file.id = "Custom_X02".into();
                file.name = "Custom X02 Theme".into();
                let light = file.modes.light.as_mut().unwrap();
                light.paper.background = papyrus_theme::Color::rgb(0xFB, 0xF7, 0xEE);
                light.ink.body = papyrus_theme::Color::rgb(0x24, 0x30, 0x28);
                light.paper.pattern = papyrus_theme::Pattern::Dots;
                fs::write(pack.join("theme.json"), serde_json::to_vec(&file).unwrap()).unwrap();

                let catalog =
                    papyrus_theme::Catalog::scan(&builtin, Some(&user_dir), verified).unwrap();
                let ticket = c.global::<Themes>().ticket.get();
                app.accept_scan(ticket, Ok(catalog), c);
                app.dispatch_theme(ThemeAction::SelectTheme("Custom_X02".into()), w, c);
                assert_eq!(app.active_theme.id, "Custom_X02");

                let resolved = app.active_theme.clone();
                let fonts = Arc::new(FrozenFontBundle::system_only(resolved.font_generation));
                let ec = |col: papyrus_theme::Color| ExportColor::rgba(col.r, col.g, col.b, col.a);
                let role_spec = |role: &'static str, r: &papyrus_theme::FaceRole, stack: String| {
                    ExportFontRoleSpec {
                        role,
                        face_ids: r.faces.clone(),
                        families: r
                            .faces
                            .iter()
                            .filter_map(|id| papyrus_theme::family(id).map(str::to_owned))
                            .collect(),
                        size_px: r.size_px,
                        weight: r.weight,
                        line_height: r.line_height,
                        css_stack: stack,
                    }
                };
                let body_role = role_spec(
                    "body",
                    &resolved.roles.body,
                    resolved.body_font_stack.clone(),
                );
                let code_role = role_spec(
                    "code",
                    &resolved.roles.code,
                    resolved.mono_font_stack.clone(),
                );
                let diagram_role = role_spec(
                    "diagram",
                    &resolved.roles.diagram,
                    resolved.body_font_stack.clone(),
                );
                let to_diag_rgb = |col: papyrus_theme::Color| {
                    papyrus_media::render_style::color_from_rgb_u8(col.r, col.g, col.b, col.a)
                };
                let palette = papyrus_media::diagram::DiagramPalette {
                    dark: resolved.is_dark,
                    paper: to_diag_rgb(resolved.paper.background),
                    surface: to_diag_rgb(resolved.paper.surface),
                    canvas_border: to_diag_rgb(resolved.document.border_color),
                    diagram_fill: to_diag_rgb(resolved.ink.diagram_fill),
                    diagram_line: to_diag_rgb(resolved.ink.diagram_line),
                    diagram_text: to_diag_rgb(resolved.ink.diagram_text),
                    text_secondary: to_diag_rgb(resolved.ink.secondary),
                    text_muted: to_diag_rgb(resolved.ink.secondary),
                    accent: to_diag_rgb(resolved.ink.heading),
                    annotation: to_diag_rgb(resolved.ink.annotation),
                    stroke_version: resolved.strokes.version,
                };
                let diagram_font = diagram_font_spec_from_frozen(&diagram_role, &fonts);
                let diagram_style = papyrus_media::render_style::RenderStyle::new(
                    resolved.is_dark,
                    &resolved.id,
                    palette,
                    diagram_font,
                );
                let snap = Arc::new(ExportThemeSnapshot {
                    id: resolved.id.clone(),
                    name: resolved.name.clone(),
                    is_dark: resolved.is_dark,
                    is_legacy_preset: false,
                    paper: ExportPaperSpec {
                        background: ec(resolved.paper.background),
                        code: ec(resolved.paper.code),
                        surface: ec(resolved.paper.surface),
                        pattern: ExportPaperPattern::Dots,
                        pattern_color: ec(resolved.ink.rule),
                        pattern_opacity: resolved.paper.dots.opacity,
                        spacing_px: resolved.paper.dots.spacing_px,
                        dot_radius_px: resolved.paper.dots.diameter_px * 0.5,
                        rule_width_px: 0.0,
                        margin_line_x_px: None,
                        margin_line_color: None,
                        margin_line_opacity: 0.0,
                    },
                    ink: ExportInkSpec {
                        body: ec(resolved.ink.body),
                        secondary: ec(resolved.ink.secondary),
                        heading: ec(resolved.ink.heading),
                        link: ec(resolved.ink.link),
                        rule: ec(resolved.ink.rule),
                        highlight: ec(resolved.ink.highlight),
                        highlight_opacity: resolved.strokes.highlight.opacity,
                        selection: ec(resolved.ink.selection),
                        selection_text: ec(resolved.ink.selection_text),
                        annotation: ec(resolved.ink.annotation),
                        math: ec(resolved.ink.math),
                        diagram_fill: ec(resolved.ink.diagram_fill),
                        diagram_line: ec(resolved.ink.diagram_line),
                        diagram_text: ec(resolved.ink.diagram_text),
                        syntax_comment: ec(resolved.ink.syntax_comment),
                        syntax_keyword: ec(resolved.ink.syntax_keyword),
                        syntax_string: ec(resolved.ink.syntax_string),
                    },
                    typography: ExportTypographySpec {
                        column_width_px: resolved.roles.column_width_px,
                        paragraph_gap_em: resolved.roles.paragraph_gap_em,
                        heading_scales: resolved.roles.heading_scales,
                        h1_centered: resolved.h1_centered,
                        heading_underline_h1_h2: resolved.heading_underline_h1_h2,
                        blockquote_always_bar: resolved.blockquote_always_bar,
                        table_three_line: resolved.table_three_line,
                        code_block_radius_px: resolved.code_block_radius_px,
                        page_frame_border: resolved.page_frame_border.map(ec),
                        highlight_uses_body: resolved.highlight_uses_body,
                    },
                    body_role,
                    code_role,
                    diagram_role,
                    layout_key: resolved.layout_key,
                    paint_key: resolved.paint_key,
                    theme_digest: resolved.digest,
                    theme_generation: resolved.generation,
                    font_generation: resolved.font_generation,
                    diagram_style,
                    math_default_ink: ec(resolved.ink.math).to_rgba_f32(),
                    inline_math_default_ink: ec(resolved.ink.body).to_rgba_f32(),
                });
                let fp = snap.fingerprint();
                (snap, fonts, fp)
            })
        });

        // Delete the user theme directory on disk, switch away, and run manual rescan mid-export.
        fs::remove_dir_all(&pack).unwrap();
        assert!(!pack.exists());
        wcx.update(|w, cx| {
            app.update(cx, |app, c| {
                app.dispatch_theme(ThemeAction::SelectTheme("github".into()), w, c);
                let rescanned =
                    papyrus_theme::Catalog::scan(&builtin, Some(&user_dir), verified).unwrap();
                assert!(rescanned.get("Custom_X02").is_none());
                let ticket = c.global::<Themes>().ticket.get();
                app.accept_scan(ticket, Ok(rescanned), c);
                assert!(app.themes.get("Custom_X02").is_none());
                assert_eq!(app.active_theme.id, "github");
            });
        });

        // Frozen snapshot still resolves its exact deleted theme colors/fonts and exports succeed.
        assert_eq!(frozen_theme.id, "Custom_X02");
        assert_eq!(
            frozen_theme.paper.background,
            ExportColor::rgb(0xFB, 0xF7, 0xEE)
        );
        assert_eq!(frozen_theme.ink.body, ExportColor::rgb(0x24, 0x30, 0x28));
        assert_eq!(frozen_theme.fingerprint(), initial_fp);

        let cancel = AtomicBool::new(false);
        let export_settings = papyrus_config::ExportSettings::default();
        let source: Arc<str> = Arc::from("# X02 Mid-Export\n\n正文内容与 `code` 片段。");

        let html_presentation = ExportPresentation::resolve(
            ExportFormat::Html,
            &ExportOverrides::default(),
            &export_settings,
            &frozen_theme.id,
        );
        let html_ctx = ExportContext::new(ExportContextParams {
            document_version: 1,
            content_id: 1,
            source: source.clone(),
            document_path: None,
            dialect: papyrus_config::DialectOptions::default(),
            format: ExportFormat::Html,
            presentation: html_presentation,
            export_settings: export_settings.clone(),
            theme: frozen_theme.clone(),
            fonts: frozen_fonts.clone(),
            extra_diagnostics: Vec::new(),
        });
        let out_html = root.join("x02_out.html");
        papyrus_media::export::export_html_to_path(&html_ctx, &out_html, &cancel).unwrap();
        let html_text = fs::read_to_string(&out_html).unwrap();
        assert!(html_text.contains("X02 Mid-Export"));
        assert!(
            html_text.to_ascii_lowercase().contains("#fbf7ee"),
            "exported HTML must preserve frozen custom theme background color"
        );
        assert!(
            html_text.to_ascii_lowercase().contains("#243028"),
            "exported HTML must preserve frozen custom theme ink color"
        );

        let pdf_presentation = ExportPresentation::resolve(
            ExportFormat::Pdf,
            &ExportOverrides::default(),
            &export_settings,
            &frozen_theme.id,
        );
        let pdf_ctx = ExportContext::new(ExportContextParams {
            document_version: 1,
            content_id: 1,
            source,
            document_path: None,
            dialect: papyrus_config::DialectOptions::default(),
            format: ExportFormat::Pdf,
            presentation: pdf_presentation,
            export_settings,
            theme: frozen_theme,
            fonts: frozen_fonts,
            extra_diagnostics: Vec::new(),
        });
        let out_pdf = root.join("x02_out.pdf");
        papyrus_media::pdf::export_with_context_report_cancellable(
            &pdf_ctx,
            &out_pdf,
            &cancel,
            |_, _| {},
        )
        .unwrap();
        let pdf_bytes = fs::read(&out_pdf).unwrap();
        assert!(pdf_bytes.starts_with(b"%PDF-"));
        assert!(pdf_bytes.len() > 512);
    }
}
