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

    #[test]
    fn t01_boundary_validation_and_directory_discovery_cap() {
        let base = sample();

        // Valid lower & upper boundary values must all parse cleanly.
        for (path, valid_vals) in [
            (
                "/fontRoles/columnWidthPx",
                [serde_json::json!(360.0), serde_json::json!(1600.0)],
            ),
            (
                "/fontRoles/paragraphGapEm",
                [serde_json::json!(0.0), serde_json::json!(3.0)],
            ),
            (
                "/modes/Light/paper/dots/spacingPx",
                [serde_json::json!(12.0), serde_json::json!(96.0)],
            ),
            (
                "/modes/Light/paper/dots/diameterPx",
                [serde_json::json!(0.5), serde_json::json!(3.0)],
            ),
            (
                "/modes/Light/paper/ruled/offsetEm",
                [serde_json::json!(0.0), serde_json::json!(0.4)],
            ),
            (
                "/strokes/highlight/heightEm",
                [serde_json::json!(0.3), serde_json::json!(1.1)],
            ),
            (
                "/strokes/highlight/overhangPx",
                [serde_json::json!(0.0), serde_json::json!(4.0)],
            ),
        ] {
            for val in valid_vals {
                let mut v = base.clone();
                *v.pointer_mut(path).unwrap_or_else(|| panic!("{path}")) = val.clone();
                assert!(
                    parse(&v).is_ok(),
                    "expected valid boundary {path}={val}: {:?}",
                    parse(&v)
                );
            }
        }

        // Just-out-of-range values must all be rejected.
        for (path, bad_vals) in [
            (
                "/fontRoles/columnWidthPx",
                [serde_json::json!(359.9), serde_json::json!(1600.1)],
            ),
            (
                "/fontRoles/paragraphGapEm",
                [serde_json::json!(-0.01), serde_json::json!(3.01)],
            ),
            (
                "/modes/Light/paper/dots/spacingPx",
                [serde_json::json!(11.9), serde_json::json!(96.1)],
            ),
            (
                "/modes/Light/paper/dots/diameterPx",
                [serde_json::json!(0.49), serde_json::json!(3.01)],
            ),
            (
                "/modes/Light/paper/ruled/offsetEm",
                [serde_json::json!(-0.01), serde_json::json!(0.41)],
            ),
            (
                "/strokes/highlight/heightEm",
                [serde_json::json!(0.29), serde_json::json!(1.11)],
            ),
            (
                "/strokes/highlight/overhangPx",
                [serde_json::json!(-0.01), serde_json::json!(4.01)],
            ),
        ] {
            for val in bad_vals {
                let mut v = base.clone();
                *v.pointer_mut(path).unwrap_or_else(|| panic!("{path}")) = val.clone();
                let err = parse(&v).unwrap_err();
                assert!(
                    err.contains("outside"),
                    "expected range error for {path}={val}, got: {err}"
                );
            }
        }

        // faces count: 0 rejected, 1 accepted, 8 accepted, 9 (>8) rejected.
        let eight_faces = serde_json::json!([
            "system.cjk",
            "system.mono",
            "system.serif",
            "system.sans",
            "system.symbol",
            "system.emoji",
            "system.yaheiUI",
            "system.han"
        ]);
        let nine_faces = serde_json::json!([
            "system.cjk",
            "system.mono",
            "system.serif",
            "system.sans",
            "system.symbol",
            "system.emoji",
            "system.yaheiUI",
            "system.han",
            "system.pingfang"
        ]);
        for (faces, expect_ok) in [
            (serde_json::json!([]), false),
            (serde_json::json!(["system.cjk"]), true),
            (eight_faces, true),
            (nine_faces, false),
        ] {
            let mut v = base.clone();
            v["fontRoles"]["body"]["faces"] = faces.clone();
            let res = parse(&v);
            assert_eq!(res.is_ok(), expect_ok, "faces={faces}: {res:?}");
            if !expect_ok {
                assert!(res.unwrap_err().contains("fontRoles.body.faces"));
            }
        }

        // >128 directory discovery cap in user themes directory produces a diagnostic
        // while keeping built-in themes intact.
        let tmp = tempfile::tempdir().unwrap();
        let builtin = tmp.path().join("builtin");
        let user = tmp.path().join("user");
        put(&builtin, BUILTINS[5], &base);
        fs::create_dir_all(&user).unwrap();
        for i in 0..129 {
            fs::create_dir_all(user.join(format!("extra_{i:03}"))).unwrap();
        }
        let cat = Catalog::scan(&builtin, Some(&user), open).unwrap();
        assert!(cat.get(BUILTINS[5]).is_some());
        assert!(
            cat.diagnostics
                .iter()
                .any(|d| d.contains("theme directory limit 128")),
            "expected directory cap diagnostic, got: {:?}",
            cat.diagnostics
        );
    }

    #[test]
    fn t01_invalid_schema_version_and_duplicate_keys_preserve_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let builtin = tmp.path().join("builtin");
        let user = tmp.path().join("user");
        let base = sample();
        put(&builtin, BUILTINS[5], &base);
        put(&user, "Custom-Fallback", &base);

        let initial = Catalog::scan(&builtin, Some(&user), open).unwrap();
        assert!(initial.get("Custom-Fallback").is_some());

        // 1. Invalid schemaVersion is rejected; raw catalog falls back to built-in,
        // and retain_live preserves the previously valid package.
        let mut bad_ver = base.clone();
        bad_ver["id"] = "Custom-Fallback".into();
        bad_ver["schemaVersion"] = 2.into();
        fs::write(
            user.join("Custom-Fallback/theme.json"),
            serde_json::to_vec(&bad_ver).unwrap(),
        )
        .unwrap();

        let mut after_bad_ver = Catalog::scan(&builtin, Some(&user), open).unwrap();
        assert!(after_bad_ver.get("Custom-Fallback").is_none());
        assert!(
            after_bad_ver
                .diagnostics
                .iter()
                .any(|d| d.contains("schemaVersion")),
            "{:?}",
            after_bad_ver.diagnostics
        );
        assert_eq!(
            after_bad_ver
                .choose("Custom-Fallback", Preference::default())
                .id,
            BUILTINS[5]
        );
        assert!(after_bad_ver.retain_live(&initial, "Custom-Fallback"));
        assert_eq!(
            after_bad_ver
                .choose("Custom-Fallback", Preference::default())
                .id,
            "Custom-Fallback"
        );

        // 2. Duplicate JSON keys are rejected; raw catalog falls back to built-in,
        // and retain_live preserves the previously valid package.
        let mut valid_custom = base.clone();
        valid_custom["id"] = "Custom-Fallback".into();
        let raw_json = serde_json::to_string(&valid_custom).unwrap();
        let dup_json = raw_json.replacen("\"name\":", "\"name\":\"Dup\",\"name\":", 1);
        fs::write(user.join("Custom-Fallback/theme.json"), dup_json).unwrap();

        let mut after_dup = Catalog::scan(&builtin, Some(&user), open).unwrap();
        assert!(after_dup.get("Custom-Fallback").is_none());
        assert!(
            after_dup
                .diagnostics
                .iter()
                .any(|d| d.contains("duplicate")),
            "{:?}",
            after_dup.diagnostics
        );
        assert_eq!(
            after_dup
                .choose("Custom-Fallback", Preference::default())
                .id,
            BUILTINS[5]
        );
        assert!(after_dup.retain_live(&initial, "Custom-Fallback"));
        assert_eq!(
            after_dup
                .choose("Custom-Fallback", Preference::default())
                .id,
            "Custom-Fallback"
        );
    }

    #[test]
    fn t01_runtime_id_preservation_vellum_roundtrip_and_section3_contrast() {
        let cat = test_catalog();

        // Runtime ID preservation for built-in Vellum (both Light and Dark) and custom themes.
        for dark in [false, true] {
            let vellum = cat.choose(
                "Vellum",
                Preference {
                    dark,
                    ..Default::default()
                },
            );
            assert_eq!(vellum.id, "Vellum");
            assert_eq!(vellum.document.id, "Vellum");
            assert!(ThemeId::from_id(&vellum.id).is_none());
        }

        let mut custom = sample();
        custom["id"] = "Custom_Ink_Runtime".into();
        let custom_file = parse(&custom).unwrap();
        let custom_resolved = custom_file.resolve(Preference::default(), [1; 32], 1);
        assert_eq!(custom_resolved.id, "Custom_Ink_Runtime");
        assert_eq!(custom_resolved.document.id, "Custom_Ink_Runtime");

        // codeLigatures & italicComments JSON round-trip on built-in Vellum theme.
        let vellum_file = &cat.get("Vellum").unwrap().file;
        assert_eq!(vellum_file.font_roles.code_ligatures, Some(true));
        assert!(vellum_file.font_roles.italic_comments);
        let roundtripped = ThemeFile::parse(&serde_json::to_vec(vellum_file).unwrap()).unwrap();
        assert_eq!(roundtripped.font_roles.code_ligatures, Some(true));
        assert!(roundtripped.font_roles.italic_comments);
        assert_eq!(&roundtripped, vellum_file);

        let mut toggled = vellum_file.clone();
        toggled.font_roles.code_ligatures = Some(false);
        toggled.font_roles.italic_comments = false;
        let toggled_rt = ThemeFile::parse(&serde_json::to_vec(&toggled).unwrap()).unwrap();
        assert_eq!(toggled_rt.font_roles.code_ligatures, Some(false));
        assert!(!toggled_rt.font_roles.italic_comments);

        let mut omitted = vellum_file.clone();
        omitted.font_roles.code_ligatures = None;
        let omitted_json = serde_json::to_string(&omitted).unwrap();
        assert!(!omitted_json.contains("codeLigatures"));
        let omitted_rt = ThemeFile::parse(omitted_json.as_bytes()).unwrap();
        assert_eq!(omitted_rt.font_roles.code_ligatures, None);

        // Section 3 contrast thresholds for Vellum Light & Vellum Dark:
        // >= 7:1 body, >= 4.5:1 muted / code / comments / highlight-composited.
        for dark in [false, true] {
            let resolved = cat.choose(
                "Vellum",
                Preference {
                    dark,
                    ..Default::default()
                },
            );
            let paper = resolved.paper.background;
            let code_bg = resolved.paper.code;
            let ink = &resolved.ink;
            let hl_bg = composite(ink.highlight, paper, resolved.strokes.highlight.opacity);

            assert!(
                contrast(ink.body, paper) >= 7.0,
                "dark={dark} body contrast {:.2} < 7.0",
                contrast(ink.body, paper)
            );
            assert!(
                contrast(ink.secondary, paper) >= 4.5,
                "dark={dark} muted contrast {:.2} < 4.5",
                contrast(ink.secondary, paper)
            );
            assert!(
                contrast(ink.syntax_comment, paper) >= 4.5,
                "dark={dark} comment-on-paper contrast {:.2} < 4.5",
                contrast(ink.syntax_comment, paper)
            );
            for (label, c) in [
                ("code body", ink.body),
                ("code comment", ink.syntax_comment),
                ("code keyword", ink.syntax_keyword),
                ("code string", ink.syntax_string),
            ] {
                assert!(
                    contrast(c, code_bg) >= 4.5,
                    "dark={dark} {label} contrast {:.2} < 4.5",
                    contrast(c, code_bg)
                );
            }
            for (label, c) in [
                ("highlight body", ink.body),
                (
                    "highlight link",
                    if resolved.highlight_uses_body {
                        ink.body
                    } else {
                        ink.link
                    },
                ),
                (
                    "highlight heading",
                    if resolved.highlight_uses_body {
                        ink.body
                    } else {
                        ink.heading
                    },
                ),
                (
                    "highlight annotation",
                    if resolved.highlight_uses_body {
                        ink.body
                    } else {
                        ink.annotation
                    },
                ),
            ] {
                assert!(
                    contrast(c, hl_bg) >= 4.5,
                    "dark={dark} {label} contrast {:.2} < 4.5",
                    contrast(c, hl_bg)
                );
            }
        }
    }
}
