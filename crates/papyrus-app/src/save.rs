//! Save frozen snapshots and reconcile completion with the active session.
use super::*;

impl Papyrus {
    pub(super) fn save(&mut self, mode: SaveMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving.contains_key(&self.editor.entity_id()) {
            self.status = "正在自动保存，请稍后重试".into();
            cx.notify();
            return;
        }
        if self.busy {
            return;
        }
        if self.editor.read(cx).read_only && mode != SaveMode::As {
            self.pending_close_after_save = None;
            self.status = "当前文档只读，无法保存。".into();
            cx.notify();
            return;
        }
        if mode != SaveMode::Current || self.file.path().is_none() {
            let directory = self
                .file
                .path()
                .and_then(|p| p.parent())
                .map(|p| p.to_path_buf())
                .unwrap_or_else(default_save_directory);
            let untitled = format!("Untitled.{}", self.new_extension());
            let suggestion = self
                .file
                .path()
                .and_then(|p| p.file_name())
                .and_then(|p| p.to_str())
                .unwrap_or(&untitled);
            let converted_name = (mode == SaveMode::Utf8).then(|| {
                let stem = self
                    .file
                    .path()
                    .and_then(|p| p.file_stem())
                    .and_then(|s| s.to_str())
                    .unwrap_or("Untitled");
                format!("{stem}.utf8.md")
            });
            let path = cx.prompt_for_new_path(
                &directory,
                Some(converted_name.as_deref().unwrap_or(suggestion)),
            );
            self.busy = true;
            cx.spawn_in(window, async move |view, cx| {
                let path = path.await;
                let _ = cx.update(|window, cx| {
                    view.update(cx, |this, cx| {
                        this.busy = false;
                        match path {
                            Ok(Ok(Some(path))) => this.save_snapshot(Some(path), mode, window, cx),
                            Ok(Err(error)) => {
                                this.pending_close_after_save = None;
                                this.status = format!("保存对话框失败 · {error}");
                            }
                            Err(error) => {
                                this.pending_close_after_save = None;
                                this.status = format!("保存对话框中断 · {error}");
                            }
                            Ok(Ok(None)) => {
                                this.pending_close_after_save = None;
                            }
                        }
                        cx.notify();
                    })
                });
            })
            .detach();
        } else {
            self.save_snapshot(None, mode, window, cx);
        }
    }

    pub(super) fn save_snapshot(
        &mut self,
        path: Option<PathBuf>,
        mode: SaveMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self.editor.read(cx).document.snapshot();
        let content_id = self.editor.read(cx).document.content_id();
        if let Some(target) = &path {
            let target = std::fs::canonicalize(target).unwrap_or_else(|_| {
                target
                    .file_name()
                    .and_then(|name| {
                        target
                            .parent()
                            .and_then(|parent| parent.canonicalize().ok().map(|p| p.join(name)))
                    })
                    .unwrap_or_else(|| target.clone())
            });
            if self
                .tabs
                .iter()
                .any(|tab| tab.file.path().is_some_and(|p| paths_equal(p, &target)))
            {
                self.pending_close_after_save = None;
                self.status = "目标文件已在其他标签打开".into();
                cx.notify();
                return;
            }
            if window_registry::WindowRegistry::is_open_in_other_window(
                cx,
                &target,
                window.window_handle().window_id(),
            ) {
                self.pending_close_after_save = None;
                self.status = "目标文件已在其他窗口打开".into();
                cx.notify();
                return;
            }
        }
        let raw_copy = self.editor.read(cx).read_only;
        let mut file = std::mem::replace(&mut self.file, FileSession::new());
        self.busy = true;
        self.status = "正在保存…".into();
        let task = cx.background_executor().spawn(async move {
            let result = match path {
                Some(path) if raw_copy => file.save_original_copy(path),
                Some(path) if mode == SaveMode::Utf8 => file.save_as_utf8(&snapshot, path),
                Some(path) => file.save_as_default(&snapshot, path),
                None => file.save_snapshot(&snapshot),
            };
            (file, result)
        });
        cx.spawn_in(window, async move |view, cx| {
            let (file, result) = task.await;
            let _ = cx.update(|window, cx| {
                view.update(cx, |this, cx| {
                    this.file = file;
                    this.busy = false;
                    let pending_nav = this.pending_close_after_save.take();
                    match result {
                        Ok(()) => {
                            if !raw_copy {
                                this.editor.update(cx, |editor, cx| {
                                    editor.path = this.file.path().map(PathBuf::from);
                                    editor.document.mark_saved(content_id);
                                    cx.notify();
                                });
                                if !this.editor.read(cx).document.is_dirty() {
                                    let id = this.editor.entity_id();
                                    this.recovery.forget(id);
                                    this.last_auto_attempt.remove(&id);
                                }
                                if let Some(saved_path) = this.file.path().map(PathBuf::from) {
                                    this.session_state
                                        .borrow_mut()
                                        .record_recent(saved_path, this.record_history.get());
                                }
                                this.workspace.synced_active_sig = None;
                                this.sync_active_buffer_to_index(cx);
                            }
                            this.status = if raw_copy {
                                "已另存原始字节副本"
                            } else if mode == SaveMode::Utf8 {
                                "已另存 UTF-8 副本"
                            } else {
                                "已保存"
                            }
                            .into();
                            if !raw_copy {
                                this.persist_history();
                            }
                            if let Some(nav) = pending_nav
                                && !this.editor.read(cx).document.is_dirty()
                            {
                                this.navigate(nav, window, cx);
                            }
                        }
                        Err(error) => this.status = format!("保存失败 · {error}"),
                    }
                    cx.notify();
                })
            });
        })
        .detach();
        cx.notify();
    }
}

// Keep the session path visible while a worker owns the baseline. Tab movement
// is allowed, so match the completion by editor identity, never by tab position.
impl Papyrus {
    pub(super) fn auto_save(&mut self, switching: bool, _w: &mut Window, cx: &mut Context<Self>) {
        let editor = self.editor.clone();
        let id = editor.entity_id();
        let e = editor.read(cx);
        let enabled = if switching {
            self.settings.save_on_switch
        } else {
            self.settings.auto_save_enabled
        };
        if self.safe_mode
            || self.busy
            || !papyrus_config::can_auto_save(papyrus_config::AutoSaveCheck {
                auto_save_enabled: enabled,
                has_disk_path: self.file.path().is_some(),
                is_dirty: e.document.is_dirty() || self.saving.contains_key(&id),
                is_readonly: e.read_only || self.file.is_read_only(),
                is_large_unindexed: e.document.is_large() && e.document.line_index().is_none(),
                disk_changed_conflict: self.external_reload.is_some(),
                ime_composing: e.is_composing(),
            })
        {
            return;
        }
        let snapshot = e.document.snapshot();
        let content = snapshot.content_id();
        if let Some(pending) = self.saving.get_mut(&id) {
            if switching {
                *pending = Some(snapshot);
            }
            return;
        }
        let now = std::time::Instant::now();
        if !switching
            && let Some(attempt) = self.last_auto_attempt.get(&id)
            && attempt.content_id == content
            && attempt.retry_after.is_none_or(|at| now < at)
        {
            return;
        }
        self.last_auto_attempt.insert(
            id,
            AutoSaveAttempt {
                content_id: content,
                retry_after: None,
            },
        );
        self.saving.insert(id, None);
        let mut file = self.file.take_for_save();
        // Run the completion loop on an app-scoped task (instead of `spawn_in(w)`) so
        // closing the source window after a tab migrates still delivers the updated
        // `FileSession` and error/retry state to whichever window currently owns `editor`.
        cx.spawn(async move |view, cx| {
            let mut snap = snapshot;
            loop {
                let saved = snap.content_id();
                let (session, result) = cx
                    .background_executor()
                    .spawn(async move {
                        let result = file.save_snapshot(&snap);
                        (file, result)
                    })
                    .await;
                file = session;
                let saved_ok = result.is_ok();
                let transient_err = result.as_ref().err().is_some_and(is_transient_save_error);
                let formatted_err = result.as_ref().err().map(|err| {
                    format!(
                        "自动保存失败 · {} · {err}",
                        file.path()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default()
                    )
                });
                let next_snap = cx.update(|cx| {
                    let delivered = view.update(cx, |this, cx| {
                        let queued = this.saving.remove(&id);
                        let owns_here = this.owns_editor(id);
                        let active = this.editor == editor;
                        if let Some(ref msg) = formatted_err {
                            if transient_err {
                                this.last_auto_attempt.insert(
                                    id,
                                    AutoSaveAttempt {
                                        content_id: saved,
                                        retry_after: Some(
                                            std::time::Instant::now()
                                                + std::time::Duration::from_secs(4),
                                        ),
                                    },
                                );
                            }
                            if owns_here {
                                this.status = msg.clone();
                            }
                        } else {
                            editor.update(cx, |e, cx| {
                                e.document.mark_saved(saved);
                                cx.notify();
                            });
                            if owns_here && !editor.read(cx).document.is_dirty() {
                                this.recovery.forget(id);
                            }
                            if active {
                                this.status = "已自动保存".into();
                                this.workspace.synced_active_sig = None;
                                this.sync_active_buffer_to_index(cx);
                            } else if owns_here
                                && let Some(saved_path) = file.path().map(PathBuf::from)
                            {
                                this.sync_editor_to_index(Some(&saved_path), &editor, cx);
                            }
                            if let Some(Some(next)) = queued
                                && owns_here
                                && next.content_id() != saved
                            {
                                this.saving.insert(id, None);
                                return (true, Some(next));
                            }
                        }
                        if active {
                            this.file = std::mem::take(&mut file);
                            cx.notify();
                            (true, None)
                        } else if let Some(tab) = this.tabs.iter_mut().find(|t| t.editor == editor)
                        {
                            tab.file = std::mem::take(&mut file);
                            if saved_ok {
                                tab.status = "已自动保存".into();
                            } else if let Some(ref msg) = formatted_err {
                                tab.status = msg.clone();
                            }
                            cx.notify();
                            (true, None)
                        } else {
                            (false, None)
                        }
                    });
                    match delivered {
                        Ok((true, next)) => next,
                        Ok((false, _)) => {
                            let note = if saved_ok {
                                Some("已自动保存".to_owned())
                            } else {
                                formatted_err.clone()
                            };
                            window_registry::WindowRegistry::deliver_autosave_file(
                                cx,
                                id,
                                std::mem::take(&mut file),
                                saved_ok,
                                note,
                                transient_err.then_some(saved),
                            );
                            None
                        }
                        Err(_) => {
                            if saved_ok {
                                editor.update(cx, |e, cx| {
                                    e.document.mark_saved(saved);
                                    cx.notify();
                                });
                            }
                            let note = if saved_ok {
                                Some("已自动保存".to_owned())
                            } else {
                                formatted_err.clone()
                            };
                            window_registry::WindowRegistry::deliver_autosave_file(
                                cx,
                                id,
                                std::mem::take(&mut file),
                                saved_ok,
                                note,
                                transient_err.then_some(saved),
                            );
                            None
                        }
                    }
                });
                let Some(next) = next_snap else {
                    break;
                };
                snap = next;
            }
        })
        .detach();
    }
}

fn is_transient_save_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
    ) || matches!(err.raw_os_error(), Some(32 | 33))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn rapid_switches_save_only_the_departing_editor(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("switch.md");
        std::fs::File::create_new(&path).unwrap();
        let (app, cx) = cx.add_window_view(|w, cx| Papyrus::new(w, cx, None, true));
        cx.update(|w, cx| {
            app.update(cx, |app, cx| {
                app.safe_mode = false;
                let loaded = papyrus_vfs::load(&path).unwrap();
                app.file = loaded.file;
                app.editor.update(cx, |e, _| {
                    e.document = loaded.document;
                    e.document.replace(0..0, "一").unwrap();
                });
                app.auto_save(false, w, cx);
                app.auto_save(true, w, cx);
                assert!(app.saving.is_empty());
                app.settings.save_on_switch = true;
                app.auto_save(false, w, cx);
                assert!(app.saving.is_empty());
                app.new_tab(w, cx);
                assert_eq!(app.saving.len(), 1);
                app.next_tab(w, cx);
                app.editor.update(cx, |e, _| {
                    e.document.replace(0..0, "二").unwrap();
                });
                app.next_tab(w, cx);
                app.editor.update(cx, |e, _| {
                    e.document.replace(0..0, "未命名").unwrap();
                });
            })
        });
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "二一");
        cx.update(|w, cx| {
            app.update(cx, |app, cx| {
                assert!(app.saving.is_empty());
                assert!(app.editor.read(cx).document.is_dirty());
                app.next_tab(w, cx);
                assert!(!app.editor.read(cx).document.is_dirty());
                app.settings.auto_save_enabled = true;
                app.editor.update(cx, |e, _| {
                    e.document.replace(0..0, "三").unwrap();
                });
                app.auto_save(false, w, cx);
                app.editor.update(cx, |e, _| {
                    e.document.replace(0..0, "四").unwrap();
                });
            })
        });
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "三二一");
        std::fs::write(&path, "外部修改").unwrap();
        cx.update(|w, cx| {
            app.update(cx, |app, cx| {
                assert!(app.editor.read(cx).document.is_dirty());
                app.auto_save(false, w, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                assert!(app.editor.read(cx).document.is_dirty());
                assert!(app.status.contains("自动保存失败"), "{}", app.status);
            })
        });
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "外部修改");
        std::fs::remove_file(path).unwrap();
    }

    #[gpui::test]
    fn auto_save_tracks_attempts_per_editor_independently(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path_a = dir.path().join("a.md");
        let path_b = dir.path().join("b.md");
        std::fs::write(&path_a, "A0").unwrap();
        std::fs::write(&path_b, "B0").unwrap();
        let (app, cx) = cx.add_window_view(|w, cx| Papyrus::new(w, cx, None, true));
        cx.update(|w, cx| {
            app.update(cx, |app, cx| {
                app.safe_mode = false;
                app.settings.auto_save_enabled = true;
                let loaded_a = papyrus_vfs::load(&path_a).unwrap();
                app.file = loaded_a.file;
                app.editor.update(cx, |e, _| {
                    e.document = loaded_a.document;
                    e.document.replace(0..0, "1").unwrap();
                });
                // External conflict causes Tab A's attempt to fail without overwriting disk.
                std::fs::write(&path_a, "EXT").unwrap();
                app.auto_save(false, w, cx);

                app.new_tab(w, cx);
                let loaded_b = papyrus_vfs::load(&path_b).unwrap();
                app.file = loaded_b.file;
                app.editor.update(cx, |e, _| {
                    e.document = loaded_b.document;
                    e.document.replace(0..0, "2").unwrap();
                });
                app.auto_save(false, w, cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(&path_a).unwrap(), "EXT");
        assert_eq!(std::fs::read_to_string(&path_b).unwrap(), "2B0");
        cx.update(|w, cx| {
            app.update(cx, |app, cx| {
                // Switching back to Tab A keeps its recorded failed attempt so it does not spam retries.
                app.next_tab(w, cx);
                app.status.clear();
                app.auto_save(false, w, cx);
                assert!(app.saving.is_empty());
                assert!(app.status.is_empty());
            })
        });
    }

    #[gpui::test]
    fn auto_save_retries_after_transient_lock_clears(cx: &mut gpui::TestAppContext) {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_SHARE_READ: u32 = 0x0000_0001;
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("locked.md");
            std::fs::write(&path, "初始").unwrap();
            let (app, cx) = cx.add_window_view(|w, cx| Papyrus::new(w, cx, None, true));
            let held = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(&path)
                .unwrap();
            cx.update(|w, cx| {
                app.update(cx, |app, cx| {
                    app.safe_mode = false;
                    app.settings.auto_save_enabled = true;
                    let loaded = papyrus_vfs::load(&path).unwrap();
                    app.file = loaded.file;
                    app.editor.update(cx, |e, _| {
                        e.document = loaded.document;
                        e.document.replace(0..0, "修改").unwrap();
                    });
                    app.auto_save(false, w, cx);
                })
            });
            cx.run_until_parked();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "初始");
            drop(held);
            cx.update(|w, cx| {
                app.update(cx, |app, cx| {
                    let id = app.editor.entity_id();
                    let attempt = app.last_auto_attempt.get_mut(&id).unwrap();
                    assert!(
                        attempt.retry_after.is_some(),
                        "transient sharing violation must schedule a retry"
                    );
                    attempt.retry_after = Some(std::time::Instant::now());
                    app.auto_save(false, w, cx);
                })
            });
            cx.run_until_parked();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "修改初始");
        }
    }
}
