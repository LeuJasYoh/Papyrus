//! Navigation, document installation and background indexing.
use super::*;

impl Papyrus {
    pub(super) fn navigate_confirmed(
        &mut self,
        navigation: Navigation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match navigation {
            Navigation::CloseWindow => {
                self.cancel_index();
                self.cancel_export();
                self.recovery.clear();
                window.remove_window();
            }
            Navigation::Close => {
                if let Some(path) = self.file.path().map(PathBuf::from) {
                    self.session_state
                        .borrow_mut()
                        .push_closed(path, self.record_history.get());
                    self.persist_history();
                }
                self.close_tab(window, cx);
            }
            Navigation::New => self.new_tab(window, cx),
            Navigation::Open => {
                self.busy = true;
                let version = self.editor.read(cx).document.version();
                let paths = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some("打开 Markdown 文件".into()),
                });
                cx.spawn_in(window, async move |view, cx| {
                    let chosen = paths.await;
                    let _ = cx.update(|window, cx| {
                        view.update(cx, |this, cx| {
                            this.busy = false;
                            if this.editor.read(cx).document.version() != version {
                                this.status = "文档在打开期间发生修改，请重新打开。".into();
                            } else {
                                match chosen {
                                    Ok(Ok(Some(paths))) => {
                                        if let Some(path) = paths.into_iter().next() {
                                            this.open_path(path, window, cx);
                                        }
                                    }
                                    Ok(Err(error)) => {
                                        this.status = format!("打开对话框失败 · {error}")
                                    }
                                    Err(error) => this.status = format!("打开对话框中断 · {error}"),
                                    Ok(Ok(None)) => {}
                                }
                            }
                            cx.notify();
                        })
                    });
                })
                .detach();
            }
        }
    }

    pub(super) fn open_path_at_range(
        &mut self,
        path: PathBuf,
        range: std::ops::Range<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let canonical = std::fs::canonicalize(&path).unwrap_or(path);
        if self.select_path(&canonical, window, cx) {
            let clamped_end = range.end.min(self.editor.read(cx).document.len());
            let clamped_start = range.start.min(clamped_end);
            self.editor
                .update(cx, |e, c| e.reveal(clamped_start..clamped_end, window, c));
            cx.notify();
            return;
        }
        self.pending_reveal = Some((canonical.clone(), range));
        self.open_path(canonical, window, cx);
    }

    pub(super) fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
            self.status = "不支持符号链接文件".into();
            cx.notify();
            return;
        }
        let path = std::fs::canonicalize(&path).unwrap_or(path);
        if self.select_path(&path, window, cx) {
            return;
        }
        self.busy = true;
        let version = self.editor.read(cx).document.version();
        self.status = format!("正在打开 {}…", path.display());
        let started = std::time::Instant::now();
        let task = cx
            .background_executor()
            .spawn(async move { papyrus_vfs::load(path) });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                view.update(cx, |this, cx| {
                    this.busy = false;
                    if this.editor.read(cx).document.version() != version {
                        this.status = "当前文件已修改，保留当前内容。请重试打开。".into();
                    } else {
                        match result {
                            Ok(loaded) => {
                                let bytes = loaded.document.len();
                                log::info!(
                                    "Loaded {bytes} logical bytes in {:?}",
                                    started.elapsed()
                                );
                                this.open_loaded(loaded, window, cx);
                                window.on_next_frame(move |window, _| {
                                    log::info!(
                                        "Document frame callback after {:?}, DPI scale {:.2}",
                                        started.elapsed(),
                                        window.scale_factor()
                                    );
                                });
                            }
                            Err(error) => this.status = format!("打开失败 · {error}"),
                        }
                    }
                    cx.notify();
                })
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn install(
        &mut self,
        loaded: LoadedDocument,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_index();
        self.external_reload = None;
        self.last_auto_attempt.remove(&self.editor.entity_id());
        let large = loaded.document.is_large();
        let read_only = loaded.file.is_read_only();
        self.file = loaded.file;
        self.status = loaded.warning.unwrap_or_default();
        self.editor.update(cx, |editor, cx| {
            editor.replace_document(loaded.document, window, cx);
            editor.path = self.file.path().map(PathBuf::from);
            editor.read_only = read_only || large;
            editor.preferred_newline = self.file.preferred_newline().into();
        });
        self.open_workspace_parent(window, cx);
        if let Some(path) = self.file.path().map(PathBuf::from) {
            if let Some(parent) = path.parent() {
                self.check_orphaned_save_temps(parent.to_path_buf(), window, cx);
            }
            self.session_state
                .borrow_mut()
                .record_recent(path.clone(), self.record_history.get());
            self.persist_history();
            if let Some((pending_path, range)) = self.pending_reveal.take() {
                let canon_open = std::fs::canonicalize(&path).unwrap_or(path);
                let canon_pending = std::fs::canonicalize(&pending_path).unwrap_or(pending_path);
                if canon_open == canon_pending {
                    let len = self.editor.read(cx).document.len();
                    let clamped_end = range.end.min(len);
                    let clamped_start = range.start.min(clamped_end);
                    self.editor.update(cx, |editor, cx| {
                        editor.reveal(clamped_start..clamped_end, window, cx);
                    });
                }
            } else {
                self.apply_pending_heading(&path, window, cx);
            }
        }
        self.workspace.synced_active_sig = None;
        self.sync_active_buffer_to_index(cx);
        self.poll_tree(cx);
        self.refresh_outline(window, cx);
        self.start_watcher(window, cx);
        if large && !read_only {
            self.start_index(window, cx);
        }
    }

    pub(super) fn start_index(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let snapshot = self.editor.read(cx).document.snapshot();
        let cancel = Arc::new(AtomicBool::new(false));
        self.indexing = Some(cancel.clone());
        self.status = "正在建立大文件索引…".into();
        let worker_cancel = cancel.clone();
        let indexed = Arc::new(AtomicU64::new(0));
        let worker_progress = indexed.clone();
        let progress_cancel = cancel.clone();
        let total = snapshot.len();
        let index_started = std::time::Instant::now();
        cx.spawn_in(window, async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(200))
                    .await;
                let active = cx
                    .update(|_, cx| {
                        view.update(cx, |this, cx| {
                            if !this
                                .indexing
                                .as_ref()
                                .is_some_and(|current| Arc::ptr_eq(current, &progress_cancel))
                            {
                                return false;
                            }
                            let bytes = indexed.load(Ordering::Relaxed);
                            this.status = format!("正在建立大文件索引 · {bytes} / {total} B");
                            cx.notify();
                            true
                        })
                    })
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or(false);
                if !active {
                    break;
                }
            }
        })
        .detach();
        let task = cx
            .background_executor()
            .spawn(async move { snapshot.index_with_progress(&worker_cancel, &worker_progress) });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = cx.update(|_, cx| {
                view.update(cx, |this, cx| {
                    if !this
                        .indexing
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &cancel))
                    {
                        return;
                    }
                    this.indexing = None;
                    match result {
                        Ok(index) => {
                            log::info!("Index completed in {:?}: {} bytes, {} lines, {} bytes index capacity", index_started.elapsed(), index.indexed_bytes(), index.line_count(), index.memory_bytes());
                            let accepted = this.editor.update(cx, |editor, cx| {
                                editor.document.accept_index(&index)?;
                                editor.read_only = false;
                                cx.notify();
                                Ok::<(), std::io::Error>(())
                            });
                            this.status = match accepted {
                                Ok(()) => "大文件索引已完成".into(),
                                Err(error) => format!("索引校验失败 · {error}"),
                            };
                        }
                        Err(error) => this.status = format!("索引未完成 · {error}"),
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }
}
