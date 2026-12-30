//! A theme can request an identity, never a file path or a grant.
use super::*;
use std::io::Read;

fn bounded(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let file = verified(path)?;
    let mut data = Vec::new();
    if file.metadata()?.len() > limit {
        return Err(io::Error::other("file too large"));
    }
    file.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(io::Error::other("file grew during import"));
    }
    Ok(data)
}

fn load(root: &Path, hash: &str) -> Result<(String, Vec<u8>), String> {
    if root.components().any(|part|matches!(part,std::path::Component::Prefix(p) if matches!(p.kind(),std::path::Prefix::UNC(..)|std::path::Prefix::VerbatimUNC(..)|std::path::Prefix::DeviceNS(_)))) {
        return Err("UNC paths are unsupported".into());
    }
    let folder = root.join("fonts").join(hash);
    for dir in [root.join("fonts"), folder.clone()] {
        let info = dir
            .symlink_metadata()
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if info.file_attributes() & 0x400 != 0 {
                return Err("reparse point".into());
            }
        }
        if !info.is_dir() || info.is_symlink() {
            return Err("unexpected font directory".into());
        }
    }
    let license = bounded(&folder.join("license.txt"), 256 * 1024)
        .map_err(|e| format!("license.txt: {e}"))?;
    let text = std::str::from_utf8(&license).map_err(|e| e.to_string())?;
    if !text.contains("SIL OPEN FONT LICENSE Version 1.1")
        || !text.contains("PERMISSION & CONDITIONS")
        || !text.contains("DISCLAIMER")
    {
        return Err("license.txt: expected SIL OFL 1.1".into());
    }
    let data = bounded(&folder.join("original.ttf"), 48 * 1024 * 1024)
        .map_err(|e| format!("original.ttf: {e}"))?;
    let name = papyrus_media::font_assets::imported_family(&data, hash)?;
    Ok((name, data))
}

impl Papyrus {
    pub(super) fn requested_font(&self, cx: &App) -> Option<String> {
        if self.safe_mode || self.themes.get(&self.active_theme.id)?.builtin {
            return None;
        }
        let roles = &self.active_theme.roles;
        [&roles.body.faces[0], &roles.code.faces[0]]
            .into_iter()
            .find(|id| {
                papyrus_theme::user_digest(id).is_some()
                    && !cx.global::<Themes>().imported.contains_key(*id)
            })
            .cloned()
    }

    pub(super) fn authorize_font(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.requested_font(cx) else {
            return;
        };
        let hash = papyrus_theme::user_digest(&id).unwrap().to_owned();
        let root = match StoragePaths::resolve() {
            Ok(paths) => paths.local_dir,
            Err(e) => {
                self.status = e.to_string();
                cx.notify();
                return;
            }
        };
        let message = format!(
            "{} · {}\n{}\n仅在您信任来源并确认 OFL 1.1 许可后加载 original.ttf 和 license.txt。本次运行有效。",
            self.active_theme.name,
            id,
            root.join("fonts").join(&hash).display()
        );
        let reply = w.prompt(
            PromptLevel::Warning,
            "授权当前主题使用本地字体？",
            Some(&message),
            &[
                gpui::PromptButton::new("授权加载"),
                gpui::PromptButton::cancel("使用回退字体"),
            ],
            cx,
        );
        let digest = self.active_theme.digest;
        cx.spawn_in(w, async move |view, cx| {
            if !matches!(reply.await, Ok(0)) {
                return;
            }
            let prepared = cx
                .background_executor()
                .spawn(async move { load(&root, &hash) })
                .await;
            let _ = cx.update(|_, cx| {
                view.update(cx, |app, cx| {
                    if app.active_theme.digest != digest
                        || app.requested_font(cx).as_ref() != Some(&id)
                    {
                        return;
                    }
                    let result = prepared.and_then(|(name, bytes)| {
                        if cx
                            .text_system()
                            .all_font_names()
                            .iter()
                            .any(|n| n.eq_ignore_ascii_case(&name))
                            || papyrus_media::font_assets::inventory()
                                .iter()
                                .any(|e| e.family.as_ref() == Some(&name))
                        {
                            return Err(format!("{name}: 字体族已存在"));
                        }
                        cx.text_system()
                            .add_fonts(vec![std::borrow::Cow::Owned(bytes)])
                            .map_err(|e| e.to_string())?;
                        cx.update_global::<Themes, _>(|service, _| {
                            service.imported.insert(id.clone(), name.clone());
                            service.cache.borrow_mut().clear();
                        });
                        app.sync_snapshot(cx);
                        Ok(name)
                    });
                    app.status = match result {
                        Ok(name) => format!("{id} · 已登记 {name}"),
                        Err(e) => format!("{id} · {e} · 使用回退字体"),
                    };
                    cx.notify();
                })
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn approved_local_face_is_bounded_and_verified_before_gpui() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
        let record = papyrus_media::font_assets::inventory()
            .iter()
            .find(|e| {
                e.family.is_some()
                    && e.weight == Some(400)
                    && e.italic == Some(false)
                    && e.bytes < 1_000_000
            })
            .unwrap();
        let dir = root.join("fonts").join(&record.sha256);
        fs::create_dir_all(&dir).unwrap();
        let font = dir.join("original.ttf");
        fs::copy(source.join(&record.path), &font).unwrap();
        let license = dir.join("license.txt");
        fs::write(&license, "MIT").unwrap();
        assert!(load(&root, &record.sha256).unwrap_err().contains("OFL"));
        fs::copy(source.join(record.license_path.as_ref().unwrap()), &license).unwrap();
        assert_eq!(
            load(&root, &record.sha256).unwrap().0,
            *record.family.as_ref().unwrap()
        );
        fs::write(&font, b"invalid").unwrap();
        assert!(load(&root, &record.sha256).unwrap_err().contains("SHA-256"));
        fs::hard_link(&font, dir.join("link")).unwrap();
        assert!(
            load(&root, &record.sha256)
                .unwrap_err()
                .contains("hard link")
        );
    }
}
