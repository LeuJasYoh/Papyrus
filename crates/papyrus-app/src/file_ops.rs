//! Navigation, document installation and background indexing.
use super::*;

impl Papyrus {
    fn can_reopen(&self, cx: &App) -> bool {
        !self.busy
            && !self.saving.contains_key(&self.editor.entity_id())
            && !self.editor.read(cx).is_composing()
            && !self.editor.read(cx).document.is_dirty()
    }

    pub(super) fn choose_encoding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let en = self.lang() == papyrus_commands::ResolvedLang::En;
        let Some(path) = self.file.path().map(PathBuf::from) else {
            return;
        };
        if !self.can_reopen(cx) {
            self.status = if en {
                "Finish saving before reopening."
            } else {
                "请先完成保存再重新打开。"
            }
            .into();
            cx.notify();
            return;
        }
        let options = [
            None,
            Some(Encoding::Utf8),
            Some(Encoding::Utf8Bom),
            Some(Encoding::Utf16Le),
            Some(Encoding::Utf16LeBom),
            Some(Encoding::Utf16Be),
            Some(Encoding::Utf16BeBom),
            Some(Encoding::Gbk),
        ];
        let mut buttons = options
            .map(|item| {
                gpui::PromptButton::new(item.map_or(
                    if en { "Auto" } else { "自动检测" },
                    papyrus_vfs::encoding::encoding_label,
                ))
            })
            .to_vec();
        use papyrus_vfs::LegacyCandidate;
        let previews = [
            LegacyCandidate::ShiftJis,
            LegacyCandidate::Big5,
            LegacyCandidate::Gb18030,
            LegacyCandidate::EucJp,
            LegacyCandidate::EucKr,
            LegacyCandidate::Windows1252,
        ];
        buttons.push(gpui::PromptButton::new(if en {
            "Preview…"
        } else {
            "只读预览…"
        }));
        buttons.push(gpui::PromptButton::cancel(if en {
            "Cancel"
        } else {
            "取消"
        }));
        let answer = window.prompt(
            PromptLevel::Info,
            if en {
                "Reopen with encoding"
            } else {
                "使用指定编码重新打开"
            },
            Some(if en {
                "Reads the original bytes without converting the file."
            } else {
                "重新读取磁盘原件，不转换文件编码。"
            }),
            &buttons,
            cx,
        );
        let editor = self.editor.clone();
        let version = editor.read(cx).document.version();
        self.busy = true;
        cx.spawn_in(window, async move |view, cx| {
            let choice = match answer.await {
                Ok(i) if i < options.len() => Some(i),
                Ok(i) if i == options.len() => {
                    let mut labels = previews
                        .map(|item| gpui::PromptButton::new(item.label()))
                        .to_vec();
                    labels.push(gpui::PromptButton::cancel(if en {
                        "Cancel"
                    } else {
                        "取消"
                    }));
                    let prompt = cx.update(|window, cx| {
                        window.prompt(
                            PromptLevel::Info,
                            if en {
                                "Read-only preview"
                            } else {
                                "只读编码预览"
                            },
                            None,
                            &labels,
                            cx,
                        )
                    });
                    match prompt {
                        Ok(prompt) => prompt
                            .await
                            .ok()
                            .filter(|&j| j < previews.len())
                            .map(|j| options.len() + j),
                        Err(_) => None,
                    }
                }
                _ => None,
            };
            let result = if let Some(choice) = choice {
                let source = path.clone();
                Some(
                    cx.background_executor()
                        .spawn(async move {
                            if choice >= options.len() {
                                return papyrus_vfs::preview_legacy(
                                    source,
                                    previews[choice - options.len()],
                                );
                            }
                            match options[choice] {
                                Some(enc) => papyrus_vfs::open_with_encoding(source, enc),
                                None => papyrus_vfs::load(source),
                            }
                        })
                        .await,
                )
            } else {
                None
            };
            let _ = cx.update(|window, cx| {
                view.update(cx, |this, cx| {
                    this.busy = false;
                    if let Some(result) = result {
                        if this.editor != editor
                            || this.file.path() != Some(path.as_path())
                            || !this.can_reopen(cx)
                            || editor.read(cx).document.version() != version
                            || this.file.disk_changed().unwrap_or(true)
                        {
                            this.status = if en {
                                "File changed or busy. Reopen cancelled."
                            } else {
                                "文件已变化或正在保存，已取消重新打开。"
                            }
                            .into();
                        } else {
                            match result {
                                Ok(loaded) => this.install(loaded, window, cx),
                                Err(err) => {
                                    this.status = if en {
                                        format!("Reopen failed · {}", err.kind())
                                    } else {
                                        format!("重新打开失败 · {err}")
                                    }
                                }
                            }
                        }
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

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
                self.evict_all_tab_caches(window, cx);
                self.detach_workspace(cx);
                self.recovery.clear();
                if !self.safe_mode && cx.windows().len() == 1 {
                    placement::record(window);
                }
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

    pub(super) fn enqueue_open_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for path in paths {
            self.pending_opens.push_back((path, None));
        }
        self.drain_pending_opens(window, cx);
    }

    pub(super) fn drain_pending_opens(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        while let Some((path, range)) = self.pending_opens.pop_front() {
            if let Some(range) = range {
                self.open_path_at_range(path, range, window, cx);
            } else {
                self.open_path(path, window, cx);
            }
            if self.busy {
                break;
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
        if self.busy {
            self.pending_opens.push_back((path, Some(range)));
            return;
        }
        let canonical = window_registry::normalize_for_dedup(&path);
        if self.select_path(&canonical, window, cx) {
            let clamped_end = range.end.min(self.editor.read(cx).document.len());
            let clamped_start = range.start.min(clamped_end);
            self.editor
                .update(cx, |e, c| e.reveal(clamped_start..clamped_end, window, c));
            cx.notify();
            return;
        }
        if window_registry::WindowRegistry::focus_open_path_in_other_window(
            cx,
            &canonical,
            Some(range.clone()),
            Some(window.window_handle().window_id()),
        ) {
            return;
        }
        self.pending_reveal = Some((canonical.clone(), range));
        self.open_path(canonical, window, cx);
    }

    pub(super) fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            self.pending_opens.push_back((path, None));
            return;
        }
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
            self.status = "不支持符号链接文件".into();
            cx.notify();
            return;
        }
        let path = window_registry::normalize_for_dedup(&path);
        if path.is_dir() {
            self.open_folder_workspace(path, window, cx);
            return;
        }
        if self.select_path(&path, window, cx) {
            return;
        }
        if window_registry::WindowRegistry::focus_open_path_in_other_window(
            cx,
            &path,
            None,
            Some(window.window_handle().window_id()),
        ) {
            return;
        }
        self.busy = true;
        let active_id = self.editor.entity_id();
        let version = self.editor.read(cx).document.version();
        let was_reusable_blank = self.can_reuse_active_blank_tab(cx);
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
                    let active_edited_while_loading = was_reusable_blank
                        && this.editor.entity_id() == active_id
                        && this.editor.read(cx).document.version() != version;
                    if active_edited_while_loading {
                        // User started typing in the previously blank tab while the
                        // file loaded; never overwrite their edits—open in a new tab.
                        match result {
                            Ok(loaded) => {
                                this.status.clear();
                                this.new_tab(window, cx);
                                this.install(loaded, window, cx);
                            }
                            Err(error) => this.status = format!("打开失败 · {error}"),
                        }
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
                    this.drain_pending_opens(window, cx);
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
        self.attach_implicit_parent(window, cx);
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
