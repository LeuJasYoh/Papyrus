//! Observe external changes without replacing unsaved edits.
use super::*;

impl Papyrus {
    pub(crate) fn start_watcher(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.watching
            || (self.file.path().is_none()
                && !self.sidebar.visible
                && self.workspace.root.is_none())
        {
            return;
        }
        self.watching = true;
        cx.spawn_in(w, async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(850))
                    .await;
                let keep_watching = cx
                    .update(|w, cx| {
                        view.update(cx, |this, cx| {
                            if this.file.path().is_none()
                                && !this.sidebar.visible
                                && this.workspace.root.is_none()
                            {
                                this.poll_tree(cx);
                                this.watching = false;
                                return false;
                            }
                            this.refresh_outline(w, cx);
                            this.poll_tree(cx);
                            this.poll_workspace_index(cx);
                            this.check_external(w, cx);
                            true
                        })
                    })
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or(false);
                if !keep_watching {
                    break;
                }
            }
        })
        .detach();
    }
    fn check_external(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy
            || self.saving.contains_key(&self.editor.entity_id())
            || self.external_reload.is_some()
        {
            return;
        }
        let Some(path) = self.file.path().map(PathBuf::from) else {
            return;
        };
        match self.file.disk_changed() {
            Ok(false) => return,
            Err(err) => {
                let status = format!("无法确认磁盘文件 · {err}");
                if self.status != status {
                    self.status = status;
                    cx.notify()
                }
                return;
            }
            Ok(true) => {}
        }
        let editor = self.editor.read(cx);
        if editor.document.is_dirty() || editor.document.is_large() || editor.read_only {
            let status = "磁盘文件已变化 · 保留内存内容，请另存或重新打开";
            if self.status != status {
                self.status = status.into();
                cx.notify()
            }
            return;
        }
        let version = editor.document.version();
        let id = editor.document.content_id();
        self.external_reload = Some((path.clone(), version, id));
        let worker_path = path.clone();
        let task = cx
            .background_executor()
            .spawn(async move { smoothed_load(worker_path) });
        cx.spawn_in(w, async move |view, cx| {
            let result = task.await;
            let _ = cx.update(|w, cx| {
                view.update(cx, |this, cx| {
                    if this.external_reload.as_ref() != Some(&(path.clone(), version, id)) {
                        return;
                    }
                    this.external_reload = None;
                    let current = this.editor.read(cx);
                    if this.busy
                        || current.document.is_dirty()
                        || current.document.version() != version
                        || current.document.content_id() != id
                        || this.file.path() != Some(path.as_path())
                    {
                        return;
                    }
                    match result {
                        Ok(loaded)
                            if !loaded.document.is_large() && !loaded.file.is_read_only() =>
                        {
                            if let Ok(text) = loaded.document.read(0..loaded.document.len()) {
                                let same = current
                                    .document
                                    .read(0..current.document.len())
                                    .ok()
                                    .as_deref()
                                    == Some(text.as_str());
                                // Own the line ending before `loaded.file` is moved
                                // into `this.file` below.
                                let newline = loaded.file.preferred_newline().to_owned();
                                if same
                                    || this
                                        .editor
                                        .update(cx, |e, c| e.reload_clean(&text, w, c))
                                        .is_ok()
                                {
                                    this.file = loaded.file;
                                    this.editor.update(cx, |e, c| {
                                        e.preferred_newline = newline;
                                        c.notify()
                                    });
                                    this.status = "已检测磁盘变化并重载 · Ctrl+Z 可恢复".into();
                                }
                            }
                        }
                        Ok(_) => this.status = "磁盘文件已变化 · 请重新打开检查编码或大小".into(),
                        Err(err) => this.status = format!("磁盘重载等待 · {err}"),
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }
}
