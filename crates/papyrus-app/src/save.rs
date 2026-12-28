//! Save frozen snapshots and reconcile completion with the active session.
use super::*;

impl Papyrus {
    pub(super) fn save(&mut self, mode: SaveMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.editor.read(cx).read_only && mode != SaveMode::As {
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
            let suggestion = self
                .file
                .path()
                .and_then(|p| p.file_name())
                .and_then(|p| p.to_str())
                .unwrap_or("Untitled.md");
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
            let target = target
                .file_name()
                .and_then(|name| {
                    target
                        .parent()
                        .and_then(|parent| parent.canonicalize().ok().map(|p| p.join(name)))
                })
                .unwrap_or_else(|| target.clone());
            if self
                .tabs
                .iter()
                .any(|tab| tab.file.path().is_some_and(|path| path == target))
            {
                self.status = "目标文件已在其他标签打开".into();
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
                Some(path) => file.save_as_overwrite(&snapshot, path),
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
                                    this.recovery.forget(this.editor.entity_id());
                                }
                                if let Some(saved_path) = this.file.path().map(PathBuf::from) {
                                    this.session_state.record_recent(
                                        saved_path,
                                        this.settings.record_recent_files,
                                    );
                                    if !this.safe_mode
                                        && let Ok(paths) = StoragePaths::resolve()
                                    {
                                        let _ = SessionStore::from_paths(&paths)
                                            .save(&this.session_state);
                                    }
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
                            if let Some(nav) = pending_nav {
                                let still_dirty = match nav {
                                    Navigation::Close => this.editor.read(cx).document.is_dirty(),
                                    Navigation::CloseWindow => this.any_dirty(cx),
                                    _ => false,
                                };
                                if !still_dirty {
                                    this.navigate_confirmed(nav, window, cx);
                                }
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
