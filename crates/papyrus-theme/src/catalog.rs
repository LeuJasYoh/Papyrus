use super::*;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

pub const REPAIR: &str = "内置主题缺失或损坏，请使用 Papyrus 安装包修复安装。";
pub fn installation() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(exe.parent().ok_or("exe directory")?.join("themes"))
}

#[derive(Clone, Debug)]
pub struct Package {
    pub file: ThemeFile,
    pub digest: [u8; 32],
    pub builtin: bool,
}

#[derive(Clone, Debug)]
pub struct Catalog {
    entries: BTreeMap<String, Arc<Package>>,
    pub diagnostics: Vec<String>,
    pub generation: u64,
}

fn plain(path: &Path, dir: bool) -> io::Result<()> {
    let m = path.symlink_metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("reparse point"));
        }
    }
    if m.is_symlink() || if dir { !m.is_dir() } else { !m.is_file() } {
        return Err(io::Error::other("unexpected path type"));
    }
    Ok(())
}

fn read(root: &Path, id: &str, open: Open) -> io::Result<Vec<u8>> {
    plain(root, true)?;
    let dir = root.join(id);
    plain(&dir, true)?;
    let path = dir.join("theme.json");
    plain(&path, false)?;
    let mut data = Vec::new();
    let file = open(&path)?;
    if file.metadata()?.len() > MAX_FILE_BYTES as u64 {
        return Err(io::Error::other("file exceeds 256 KiB"));
    }
    file.take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut data)?;
    Ok(data)
}
pub type Open = fn(&Path) -> io::Result<fs::File>;

impl Catalog {
    pub fn scan(builtin: &Path, user: Option<&Path>, open: Open) -> Result<Self, String> {
        let mut catalog = Self {
            entries: BTreeMap::new(),
            diagnostics: vec![],
            generation: 0,
        };
        catalog
            .directory(builtin, true, open)
            .map_err(|e| format!("{} · {REPAIR} {e}", builtin.display()))?;
        if catalog.entries.is_empty() {
            return Err(format!(
                "{} · {REPAIR} {}",
                builtin.display(),
                catalog.diagnostics.join("; ")
            ));
        }
        if let Some(root) = user
            && let Err(e) = catalog.directory(root, false, open)
            && e.kind() != io::ErrorKind::NotFound
        {
            catalog.diagnostics.push(format!("{}: {e}", root.display()));
        }
        Ok(catalog)
    }
    fn directory(&mut self, root: &Path, builtin: bool, open: Open) -> io::Result<()> {
        plain(root, true)?;
        let mut dirs = BTreeMap::<String, Vec<String>>::new();
        for (index, item) in fs::read_dir(root)?.enumerate() {
            if index >= 128 {
                return Err(io::Error::other("theme directory limit 128"));
            }
            let entry = item?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type()?.is_dir() || entry.file_type()?.is_symlink() {
                dirs.entry(name.to_ascii_lowercase())
                    .or_default()
                    .push(name);
            }
        }

        for (key, items) in dirs {
            let id = &items[0];
            let reserved = BUILTINS.iter().any(|name| name.eq_ignore_ascii_case(id));
            if items.len() != 1
                || !valid_id(id)
                || builtin != reserved
                || builtin && !BUILTINS.contains(&id.as_str())
            {
                self.diagnostics
                    .push(format!("{} / {id}: id 重名、非法或保留", root.display()));
                continue;
            }
            let result = (|| {
                let bytes = read(root, id, open)
                    .or_else(|e| {
                        if !matches!(e.raw_os_error(), Some(32 | 33)) {
                            return Err(e);
                        }
                        std::thread::sleep(std::time::Duration::from_millis(40));
                        read(root, id, open)
                    })
                    .map_err(|e| e.to_string())?;
                let file = ThemeFile::parse(&bytes)?;
                if file.id != *id {
                    return Err(format!("id: {} 与目录不同", file.id));
                }
                Ok::<_, String>(Package {
                    file,
                    digest: Sha256::digest(&bytes).into(),
                    builtin,
                })
            })();
            match result {
                Ok(package) => {
                    self.entries.insert(key, Arc::new(package));
                }
                Err(error) => self.diagnostics.push(format!(
                    "{}: {error}",
                    root.join(id).join("theme.json").display()
                )),
            }
        }
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn retain_live(&mut self, previous: &Catalog, id: &str) -> bool {
        if self.get(id).is_some() {
            return false;
        }
        if let Some(old) = previous.get(id) {
            self.entries.insert(id.to_ascii_lowercase(), old.clone());
            return true;
        }
        false
    }
    pub fn get(&self, id: &str) -> Option<&Arc<Package>> {
        self.entries.get(&id.to_ascii_lowercase())
    }
    pub fn list(&self) -> Vec<&ThemeFile> {
        let mut result = Vec::new();
        for id in BUILTINS {
            if let Some(p) = self.get(id) {
                result.push(&p.file)
            }
        }
        result.extend(
            self.entries
                .values()
                .filter(|e| !e.builtin)
                .map(|e| &e.file),
        );
        result
    }
    pub fn choose(&self, id: &str, pref: Preference) -> Arc<ResolvedTheme> {
        let item = self
            .get(id)
            .or_else(|| {
                self.entries.values().filter(|e| e.builtin).min_by_key(|e| {
                    let modes = &e.file.modes;
                    let same = if pref.dark {
                        modes.dark.is_some()
                    } else {
                        modes.light.is_some()
                    };
                    (!same, e.file.id.clone())
                })
            })
            .expect("at least one built-in");
        item.file.resolve(pref, item.digest, self.generation)
    }
}

#[cfg(test)]
fn test_catalog() -> &'static Catalog {
    static STAGED: std::sync::OnceLock<Catalog> = std::sync::OnceLock::new();
    STAGED.get_or_init(|| {
        let tmp = tempfile::tempdir().unwrap();
        let staged = tmp.path().join("只读 安装/themes");
        for key in BUILTINS {
            let root = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../themes")
                .join(key);
            fs::create_dir_all(staged.join(key)).unwrap();
            fs::copy(root.join("theme.json"), staged.join(key).join("theme.json")).unwrap();
        }
        let index = Catalog::scan(&staged, None, |p| fs::File::open(p)).unwrap();
        assert!(index.diagnostics.is_empty(), "{:?}", index.diagnostics);
        assert_eq!(index.entries.len(), 6);
        index
    })
}
#[cfg(test)]
pub fn test_snapshot(id: ThemeId) -> Arc<ResolvedTheme> {
    test_catalog().choose(id.id(), Preference::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn open(p: &Path) -> io::Result<fs::File> {
        fs::File::open(p)
    }
    fn sample() -> serde_json::Value {
        serde_json::from_slice(
            &fs::read(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../themes")
                    .join(BUILTINS[5])
                    .join("theme.json"),
            )
            .unwrap(),
        )
        .unwrap()
    }
    fn parse(value: &serde_json::Value) -> Result<ThemeFile, String> {
        ThemeFile::parse(&serde_json::to_vec(value).unwrap())
    }
    fn put(root: &Path, id: &str, value: &serde_json::Value) {
        let dir = root.join(id);
        fs::create_dir_all(&dir).unwrap();
        let mut v = value.clone();
        v["id"] = id.into();
        fs::write(dir.join("theme.json"), serde_json::to_vec(&v).unwrap()).unwrap()
    }

    #[test]
    fn user_font_is_content_addressed_and_requires_a_known_fallback() {
        let mut value = sample();
        let id = format!("user.{}", "a".repeat(64));
        let faces = &mut value["fontRoles"]["body"]["faces"];
        *faces = serde_json::json!([id, "system.cjk"]);
        let package = parse(&value).unwrap();
        assert_eq!(
            package
                .resolve(Default::default(), [0; 32], 0)
                .body_font_family,
            "Microsoft YaHei"
        );
        assert!(!package.font_roles.embedded().contains(id.as_str()));
        for chain in [
            serde_json::json!([id]),
            serde_json::json!(["user../font", "system.cjk"]),
            serde_json::json!(["system.cjk", id]),
        ] {
            value["fontRoles"]["body"]["faces"] = chain;
            assert!(parse(&value).unwrap_err().contains("fontRoles.body.faces"));
        }
    }

    #[test]
    fn pairs_and_paper_have_independent_geometry_and_measured_contrast() {
        let cat = test_catalog();
        let mut paints = std::collections::HashSet::new();
        let mut layouts = std::collections::HashSet::new();
        for dark in [false, true] {
            for pattern in [Pattern::Plain, Pattern::Dots, Pattern::Ruled] {
                let theme = cat.choose(
                    BUILTINS[5],
                    Preference {
                        dark,
                        pattern: Some(pattern),
                        ..Default::default()
                    },
                );
                assert_eq!(theme.is_dark, dark);
                assert_eq!(theme.paper.pattern, pattern);
                layouts.insert(theme.layout_key);
                assert!(paints.insert(theme.paint_key));
                let ink = &theme.ink;
                let paper = theme.paper.background;
                let highlight = composite(ink.highlight, paper, theme.strokes.highlight.opacity);
                for c in [
                    ink.body,
                    ink.secondary,
                    ink.annotation,
                    ink.heading,
                    ink.link,
                    ink.math,
                    ink.syntax_comment,
                    ink.syntax_keyword,
                    ink.syntax_string,
                ] {
                    assert!(
                        contrast(c, paper) >= 4.5,
                        "{}: {}",
                        c.to_hex(),
                        contrast(c, paper)
                    );
                }
                assert!(contrast(ink.body, paper) >= 7.);
                assert!(contrast(ink.rule, paper) >= 3.);
                assert!(contrast(ink.selection_text, ink.selection) >= 4.5);
                assert!(contrast(ink.diagram_text, ink.diagram_fill) >= 4.5);
                for c in [
                    ink.syntax_comment,
                    ink.syntax_keyword,
                    ink.syntax_string,
                    ink.body,
                ] {
                    assert!(contrast(c, theme.paper.code) >= 4.5);
                }
                for c in [ink.body, ink.link, ink.heading, ink.annotation] {
                    assert!(
                        contrast(
                            if theme.highlight_uses_body {
                                ink.body
                            } else {
                                c
                            },
                            highlight
                        ) >= 4.5
                    );
                }
                println!(
                    "{} {:?} body={:.2} secondary={:.2} link={:.2} annotation={:.2} marked={:.2} code={:.2}",
                    theme.id,
                    theme.is_dark,
                    contrast(ink.body, paper),
                    contrast(ink.secondary, paper),
                    contrast(ink.link, paper),
                    contrast(ink.annotation, paper),
                    contrast(ink.body, highlight),
                    contrast(ink.body, theme.paper.code)
                );
            }
        }
        assert_eq!(layouts.len(), 1);
        for id in ThemeId::ALL {
            let t = cat.choose(
                id.id(),
                Preference {
                    dark: !id.is_dark(),
                    ..Default::default()
                },
            );
            assert_eq!(t.is_dark, id.is_dark());
            assert!(t.roles.embedded().is_empty());
        }
    }

    #[test]
    fn strict_version_paths_ranges_and_defaults() {
        let base = sample();
        let parsed = parse(&base).unwrap();
        assert_eq!(
            parse(&serde_json::to_value(&parsed).unwrap()).unwrap(),
            parsed
        );
        let mut minimal = base.clone();
        minimal.as_object_mut().unwrap().remove("typography");
        minimal.as_object_mut().unwrap().remove("strokes");
        minimal["modes"].as_object_mut().unwrap().remove("Dark");
        for k in ["dots", "ruled", "pattern"] {
            minimal["modes"]["Light"]["paper"]
                .as_object_mut()
                .unwrap()
                .remove(k);
        }
        let one = parse(&minimal).unwrap();
        assert_eq!(one.strokes.table.amplitude_px, 0.);
        assert!(!one.strokes.annotation.show_marker);
        assert_eq!(one.typography, Typography::default());
        assert_eq!(
            one.modes.light.as_ref().unwrap().paper.pattern,
            Pattern::Plain
        );
        assert!(parse(&serde_json::to_value(one).unwrap()).is_ok());
        let text = base.to_string();
        for (path, bad) in [
            ("/schemaVersion", serde_json::json!(77)),
            ("/modes", serde_json::json!({})),
            ("/modes/Light", serde_json::Value::Null),
            ("/modes/Dark", serde_json::Value::Null),
            ("/modes/Light/ink/body", "＃000000".into()),
            ("/fontRoles/code/faces/0", "../bad".into()),
            ("/fontRoles/diagram/sizePx", 49.into()),
            ("/fontRoles/body/lineHeight", 1.into()),
            ("/fontRoles/headingScales/0", 3.01.into()),
            ("/strokes/table/amplitudePx", 0.01.into()),
            ("/modes/Dark/paper/dots/opacity", 0.16.into()),
            ("/typography/codeBlockRadiusPx", 33.into()),
            ("/id", "CON".into()),
            ("/id", "../../evil".into()),
            ("/id", "d:bad".into()),
            ("/name", "bad\nname".into()),
            ("/fontRoles/codeBold", "https://host/bold".into()),
        ] {
            let mut value = base.clone();
            *value.pointer_mut(path).unwrap_or_else(|| panic!("{path}")) = bad;
            let message = parse(&value).unwrap_err();
            assert!(
                message.contains(path.split('/').nth(1).unwrap()),
                "{message}: {path}"
            );
        }
        let duplicate = text.replacen(
            "\"schemaVersion\":",
            "\"schemaVersion\":1,\"schemaVersion\":",
            1,
        );
        assert!(
            ThemeFile::parse(duplicate.as_bytes())
                .unwrap_err()
                .contains("duplicate")
        );
        let mut typo = base.clone();
        typo["modes"]["Dark"]["paper"]["typoPx"] = 3.into();
        let msg = parse(&typo).unwrap_err();
        assert!(
            msg.contains("modes.Dark.paper") && msg.contains("typoPx"),
            "{msg}"
        );
        assert!(ThemeFile::parse(&vec![32; MAX_FILE_BYTES + 1]).is_err());
        assert!(ThemeFile::parse("[".repeat(17).as_bytes()).is_err());
    }

    #[test]
    fn broken_installation_is_fatal_and_user_cannot_impersonate_builtins() {
        let root = tempfile::tempdir().unwrap();
        let builtin = root.path().join("中文 暂存/themes");
        let user = root.path().join("用户/themes");
        let value = sample();
        put(&user, "User-1", &value);
        put(&user, &BUILTINS[5].to_ascii_lowercase(), &value);
        for state in 0..3 {
            if state == 1 {
                fs::create_dir_all(&builtin).unwrap()
            }
            if state == 2 {
                for id in BUILTINS {
                    put(&builtin, id, &serde_json::json!({"schemaVersion":3}))
                }
            }
            let error = Catalog::scan(&builtin, Some(&user), open).unwrap_err();
            assert!(error.contains(REPAIR) && error.contains(&builtin.display().to_string()));
        }
        put(&builtin, BUILTINS[5], &value);
        let cat = Catalog::scan(&builtin, Some(&user), open).unwrap();
        assert_eq!(cat.entries.len(), 2);
        assert!(cat.get("USER-1").is_some());
        assert!(cat.get(BUILTINS[5]).unwrap().builtin);
        assert_eq!(cat.choose("missing", Default::default()).id, BUILTINS[5]);
        assert!(
            Catalog::scan(&builtin, None, open)
                .unwrap()
                .get("User-1")
                .is_none()
        );
        let held = cat.choose("User-1", Default::default());
        fs::write(user.join("User-1/theme.json"), "{}").unwrap();
        assert!(cat.get("User-1").is_some());
        let next = Catalog::scan(&builtin, Some(&user), open).unwrap();
        assert!(next.get("User-1").is_none());
        assert_eq!(held.id, "User-1");
        assert!(next.diagnostics.iter().any(|e| e.contains("schemaVersion")));
    }
}
