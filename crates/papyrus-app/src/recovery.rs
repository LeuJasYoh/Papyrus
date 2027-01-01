//! Crash recovery never writes to a document path.
use super::*;
use papyrus_config::DraftStore;
use std::{
    collections::{HashMap, HashSet},
    io,
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MEDIUM_DRAFT_BYTES: u64 = 4 * 1024 * 1024;
const SMALL_BACKUP_INTERVAL: Duration = Duration::from_secs(2);
const MEDIUM_BACKUP_INTERVAL: Duration = Duration::from_secs(5);
const LARGE_MIN_BACKUP_INTERVAL: Duration = Duration::from_secs(15);
const LARGE_MAX_BACKUP_INTERVAL: Duration = Duration::from_secs(60);
const ORPHAN_TEMP_MIN_AGE: Duration = Duration::from_secs(2);

pub(crate) struct Lease {
    store: Arc<DraftStore>,
    id: String,
    lock: Mutex<Option<std::fs::File>>,
    remove: AtomicBool,
    in_flight: AtomicBool,
}

impl Lease {
    fn claim(&self) -> io::Result<bool> {
        let mut guard = self
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.is_some() {
            return Ok(true);
        }
        let Some(lock) = self.store.claim(&self.id)? else {
            return Ok(false);
        };
        *guard = Some(lock);
        Ok(true)
    }

    fn discard(&self) -> io::Result<()> {
        let mut guard = self
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(lock) = guard.take() else {
            return Ok(());
        };
        self.store.remove_draft_with_lock(&self.id, Some(lock))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // A pending background writer holds the same lease until publication finishes.
        if self.remove.load(Ordering::Acquire)
            && let Err(error) = self.discard()
        {
            log::warn!("清理草稿失败 · {error}");
        }
    }
}

pub(super) struct LiveDraft {
    lease: Arc<Lease>,
    last_content_id: Option<u64>,
    next_allowed_at: Option<Instant>,
}

impl Recovery {
    pub(super) fn apply_draft_write_result(
        &mut self,
        id: gpui::EntityId,
        lease: &Arc<Lease>,
        version: u64,
        cooldown: Duration,
        error: Option<String>,
        status: &mut String,
    ) -> bool {
        let Some(entry) = self.live.get_mut(&id) else {
            return false;
        };
        if !Arc::ptr_eq(&entry.lease, lease) {
            return false;
        }
        entry.next_allowed_at = Some(Instant::now() + cooldown);
        match error {
            None => entry.last_content_id = Some(version),
            Some(err) => *status = format!("草稿备份失败 · {err}"),
        }
        true
    }
}

#[derive(Default)]
pub(super) struct Recovery {
    store: Option<Arc<DraftStore>>,
    live: HashMap<gpui::EntityId, LiveDraft>,
    reviewing: bool,
    checked_temp_dirs: HashSet<PathBuf>,
    reviewing_temps: bool,
}

impl Recovery {
    pub(super) fn forget(&mut self, id: gpui::EntityId) {
        if let Some(entry) = self.live.remove(&id) {
            entry.lease.remove.store(true, Ordering::Release);
        }
    }
    /// Extract a live draft lease for cross-window tab transfer WITHOUT marking
    /// the on-disk draft for removal.
    pub(super) fn take_live_draft(&mut self, id: gpui::EntityId) -> Option<LiveDraft> {
        self.live.remove(&id)
    }
    /// Install a previously extracted live draft lease into the destination window.
    pub(super) fn install_live_draft(&mut self, id: gpui::EntityId, draft: LiveDraft) {
        self.live.insert(id, draft);
    }
    pub(super) fn clear(&mut self) {
        for entry in self.live.values() {
            entry.lease.remove.store(true, Ordering::Release);
        }
        self.live.clear();
    }
    #[cfg(test)]
    pub(super) fn live_count(&self) -> usize {
        self.live.len()
    }
    fn store(&mut self) -> io::Result<Arc<DraftStore>> {
        if let Some(store) = &self.store {
            return Ok(store.clone());
        }
        let store = Arc::new(DraftStore::from_paths(&StoragePaths::resolve()?));
        self.store = Some(store.clone());
        Ok(store)
    }
}

fn backup_cooldown(doc_bytes: u64, write_elapsed: Duration) -> Duration {
    if doc_bytes >= papyrus_vfs::LARGE_THRESHOLD {
        write_elapsed
            .saturating_mul(4)
            .clamp(LARGE_MIN_BACKUP_INTERVAL, LARGE_MAX_BACKUP_INTERVAL)
    } else if doc_bytes >= MEDIUM_DRAFT_BYTES {
        write_elapsed
            .saturating_mul(2)
            .clamp(MEDIUM_BACKUP_INTERVAL, LARGE_MIN_BACKUP_INTERVAL)
    } else {
        SMALL_BACKUP_INTERVAL
    }
}

fn new_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{time}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

impl Papyrus {
    pub(super) fn start_recovery(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        static STARTED: AtomicBool = AtomicBool::new(false);
        let mut startup = !STARTED.swap(true, Ordering::Relaxed);
        cx.spawn_in(w, async move |view, cx| {
            loop {
                cx.background_executor().timer(SMALL_BACKUP_INTERVAL).await;
                let Ok(Ok(jobs)) = cx.update(|w, cx| {
                    view.update(cx, |this, cx| {
                        if startup && !this.busy {
                            startup = false;
                            this.review(w, cx, true);
                        }
                        if !workspace_ui::tab_drag::TabDragController::is_dragging(cx) {
                            this.auto_save(false, w, cx);
                        }
                        let now = Instant::now();
                        let mut jobs = vec![];
                        for editor in
                            std::iter::once(&this.editor).chain(this.tabs.iter().map(|t| &t.editor))
                        {
                            let id = editor.entity_id();
                            let e = editor.read(cx);
                            if !e.document.is_dirty() {
                                this.recovery.forget(id);
                                continue;
                            }
                            let store = match this.recovery.store() {
                                Ok(s) => s,
                                Err(err) => {
                                    this.status = format!("草稿目录不可用 · {err}");
                                    cx.notify();
                                    break;
                                }
                            };
                            let entry = this.recovery.live.entry(id).or_insert_with(|| LiveDraft {
                                lease: Arc::new(Lease {
                                    store,
                                    id: new_id(),
                                    lock: Mutex::new(None),
                                    remove: AtomicBool::new(false),
                                    in_flight: AtomicBool::new(false),
                                }),
                                last_content_id: None,
                                next_allowed_at: None,
                            });
                            if entry.lease.in_flight.load(Ordering::Acquire) {
                                continue;
                            }
                            if entry.next_allowed_at.is_some_and(|allowed| now < allowed) {
                                continue;
                            }
                            if entry.last_content_id != Some(e.document.content_id())
                                && !entry.lease.in_flight.swap(true, Ordering::AcqRel)
                            {
                                jobs.push((
                                    id,
                                    entry.lease.clone(),
                                    e.document.snapshot(),
                                    e.path.clone(),
                                ));
                            }
                        }
                        jobs
                    })
                }) else {
                    break;
                };
                // Spawn each tab's streaming backup independently so a large disk-backed
                // tab never delays 2-second backups of smaller tabs. Deliver completion on
                // an app-scoped task so closing or migrating out of the source window never
                // wedges `in_flight` or drops `last_content_id`.
                for (id, lease, snap, path) in jobs {
                    let version = snap.content_id();
                    let doc_bytes = snap.len();
                    let worker = lease.clone();
                    let bg = cx.background_executor().clone();
                    let _ = cx.update(|_, cx| {
                        cx.spawn(async move |cx| {
                            let started = Instant::now();
                            let result = bg
                                .spawn(async move {
                                    let outcome = (|| -> io::Result<()> {
                                        if !worker.claim()? {
                                            return Err(io::Error::other("草稿正在使用"));
                                        }
                                        let len = path
                                            .as_ref()
                                            .and_then(|p| p.metadata().ok())
                                            .map_or(0, |m| m.len());
                                        worker
                                            .store
                                            .save_draft_stream(&worker.id, path, len, |mut w| {
                                                snap.write_to(&mut w)
                                            })
                                            .map(|_| ())
                                    })();
                                    worker.in_flight.store(false, Ordering::Release);
                                    outcome
                                })
                                .await;
                            let elapsed = started.elapsed();
                            let cooldown = backup_cooldown(doc_bytes, elapsed);
                            let err_msg = result.err().map(|e| e.to_string());
                            cx.update(|cx| {
                                window_registry::WindowRegistry::deliver_draft_write_result(
                                    cx, id, &lease, version, cooldown, err_msg,
                                );
                            });
                        })
                        .detach();
                    });
                }
            }
        })
        .detach();
    }

    pub(super) fn recover_drafts(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.review(w, cx, false);
    }

    fn review(&mut self, w: &mut Window, cx: &mut Context<Self>, startup: bool) {
        if self.recovery.reviewing || self.busy {
            return;
        }
        let store = match self.recovery.store() {
            Ok(s) => s,
            Err(e) => {
                self.status = format!("草稿目录不可用 · {e}");
                cx.notify();
                return;
            }
        };
        self.recovery.reviewing = true;
        cx.spawn_in(w, async move |view, cx| {
            let scan = store.clone();
            let ids = cx
                .background_executor()
                .spawn(async move { scan.ids() })
                .await;
            let mut errors = 0;
            let mut shown = false;
            let ids = ids.unwrap_or_else(|_| {
                errors += 1;
                vec![]
            });
            for id in ids {
                let lease = Arc::new(Lease {
                    store: store.clone(),
                    id,
                    lock: Mutex::new(None),
                    remove: AtomicBool::new(false),
                    in_flight: AtomicBool::new(false),
                });
                let reader = lease.clone();
                let summary = match cx
                    .background_executor()
                    .spawn(async move {
                        if !reader.claim()? {
                            return Ok(None);
                        }
                        reader.store.inspect_draft(&reader.id, 160)
                    })
                    .await
                {
                    Ok(Some(s)) => s,
                    Ok(None) => continue,
                    Err(_) => {
                        errors += 1;
                        continue;
                    }
                };
                let name = summary
                    .sidecar
                    .original_path
                    .as_ref()
                    .map_or_else(|| "未命名文档".to_string(), |p| p.display().to_string());
                let size_hint = if summary.content_len >= papyrus_vfs::LARGE_THRESHOLD {
                    format!(
                        " ({:.1} MiB)",
                        summary.content_len as f64 / (1024.0 * 1024.0)
                    )
                } else {
                    String::new()
                };
                let detail = format!(
                    "{name}{size_hint}\n{}\n恢复将新建未保存的标签，保留磁盘原件。",
                    summary.preview
                );
                let Ok(Ok(Some(answer))) = cx.update(|w, cx| {
                    view.update(cx, |this, cx| {
                        if this.busy {
                            return None;
                        }
                        this.busy = true;
                        Some(w.prompt(
                            PromptLevel::Warning,
                            "发现未保存的草稿",
                            Some(&detail),
                            &[
                                gpui::PromptButton::new("恢复副本"),
                                gpui::PromptButton::new("丢弃草稿"),
                                gpui::PromptButton::cancel("稍后处理"),
                            ],
                            cx,
                        ))
                    })
                }) else {
                    break;
                };
                shown = true;
                let choice = answer.await;
                if choice == Ok(0) {
                    let load_store = store.clone();
                    let load_summary = summary.clone();
                    let doc_result = cx
                        .background_executor()
                        .spawn(async move {
                            if load_summary.content_len >= papyrus_vfs::LARGE_THRESHOLD {
                                papyrus_vfs::load_large_slice(
                                    &load_summary.path,
                                    load_summary.content_offset,
                                )
                            } else {
                                let text = load_store.read_draft_text(&load_summary)?;
                                Ok(Document::new(&text))
                            }
                        })
                        .await;
                    let _ = cx.update(|w, cx| {
                        view.update(cx, |this, cx| {
                            this.busy = false;
                            match doc_result {
                                Ok(mut doc) => {
                                    let is_large = doc.is_large();
                                    this.new_tab(w, cx);
                                    // Content IDs start at 1. Even an empty recovered file has no save point.
                                    doc.mark_saved(0);
                                    let content = doc.content_id();
                                    this.editor.update(cx, |e, cx| {
                                        e.replace_document(doc, w, cx);
                                        if is_large {
                                            e.read_only = true;
                                        }
                                        if summary.has_crlf {
                                            e.preferred_newline = "\r\n".into();
                                        }
                                    });
                                    this.recovery.live.insert(
                                        this.editor.entity_id(),
                                        LiveDraft {
                                            lease,
                                            last_content_id: Some(content),
                                            next_allowed_at: None,
                                        },
                                    );
                                    if is_large {
                                        this.start_index(w, cx);
                                    }
                                    this.status = format!("已恢复副本 · {name}");
                                }
                                Err(e) => {
                                    this.status = format!("恢复草稿失败 · {e}");
                                }
                            }
                            cx.notify();
                        })
                    });
                } else {
                    let _ = cx.update(|_, cx| {
                        view.update(cx, |this, cx| {
                            this.busy = false;
                            if choice == Ok(1)
                                && let Err(e) = lease.discard()
                            {
                                this.status = format!("丢弃失败 · {e}");
                            }
                            cx.notify();
                        })
                    });
                }
            }
            let _ = cx.update(|_, cx| {
                view.update(cx, |this, cx| {
                    this.recovery.reviewing = false;
                    if errors > 0 {
                        this.status = format!("有 {errors} 项草稿无法读取，已保留");
                    } else if !shown && !startup {
                        this.status = "没有可恢复的草稿".into();
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    /// Inspect `dir` once per session for orphaned `.papyrus-*` save temporary files
    /// left behind by an interrupted save. Never auto-deletes user content.
    pub(super) fn check_orphaned_save_temps(
        &mut self,
        dir: PathBuf,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.safe_mode
            || self.recovery.reviewing_temps
            || !self.recovery.checked_temp_dirs.insert(dir.clone())
        {
            return;
        }
        self.recovery.reviewing_temps = true;
        cx.spawn_in(w, async move |view, cx| {
            let temps = cx
                .background_executor()
                .spawn(async move {
                    papyrus_platform::find_orphaned_save_temps(&dir, ORPHAN_TEMP_MIN_AGE)
                        .unwrap_or_default()
                })
                .await;
            for temp_path in temps {
                let probe_path = temp_path.clone();
                let preview_info = cx
                    .background_executor()
                    .spawn(async move {
                        let meta = std::fs::symlink_metadata(&probe_path).ok()?;
                        if meta.file_type().is_symlink() || !meta.is_file() {
                            return None;
                        }
                        let len = meta.len();
                        let mut file = std::fs::File::open(&probe_path).ok()?;
                        let mut buf = vec![0u8; len.min(4096) as usize];
                        use std::io::Read;
                        let n = file.read(&mut buf).ok()?;
                        buf.truncate(n);
                        let preview = match std::str::from_utf8(&buf) {
                            Ok(s) => s.chars().take(160).collect::<String>(),
                            Err(err) if err.valid_up_to() > 0 => {
                                String::from_utf8_lossy(&buf[..err.valid_up_to()])
                                    .chars()
                                    .take(160)
                                    .collect::<String>()
                            }
                            Err(_) => "（非 UTF-8 或二进制内容）".into(),
                        };
                        Some((len, preview))
                    })
                    .await;
                let Some((len, preview)) = preview_info else {
                    continue;
                };
                let detail = format!(
                    "{} ({len} B)\n{preview}\n该文件可能是上次保存中断时留下的临时副本。未经确认不会自动删除。",
                    temp_path.display()
                );
                let Ok(Ok(Some(answer))) = cx.update(|w, cx| {
                    view.update(cx, |this, cx| {
                        if this.busy {
                            return None;
                        }
                        this.busy = true;
                        Some(w.prompt(
                            PromptLevel::Warning,
                            "发现未完成的保存临时文件",
                            Some(&detail),
                            &[
                                gpui::PromptButton::new("打开副本检查"),
                                gpui::PromptButton::new("移入回收站"),
                                gpui::PromptButton::cancel("稍后处理"),
                            ],
                            cx,
                        ))
                    })
                }) else {
                    break;
                };
                let choice = answer.await;
                if choice == Ok(0) {
                    let open_path = temp_path.clone();
                    let loaded = cx
                        .background_executor()
                        .spawn(async move { papyrus_vfs::load(&open_path) })
                        .await;
                    let _ = cx.update(|w, cx| {
                        view.update(cx, |this, cx| {
                            this.busy = false;
                            match loaded {
                                Ok(loaded) => {
                                    let is_large = loaded.document.is_large();
                                    let newline = loaded.file.preferred_newline().to_owned();
                                    let mut doc = loaded.document;
                                    this.new_tab(w, cx);
                                    doc.mark_saved(0);
                                    this.editor.update(cx, |e, cx| {
                                        e.replace_document(doc, w, cx);
                                        if is_large {
                                            e.read_only = true;
                                        }
                                        e.preferred_newline = newline;
                                    });
                                    if is_large {
                                        this.start_index(w, cx);
                                    }
                                    this.status = format!(
                                        "已以未保存副本打开临时文件 · {}",
                                        temp_path.display()
                                    );
                                }
                                Err(err) => {
                                    this.status = format!("无法读取临时文件 · {err}");
                                }
                            }
                            cx.notify();
                        })
                    });
                } else {
                    let _ = cx.update(|_, cx| {
                        view.update(cx, |this, cx| {
                            this.busy = false;
                            if choice == Ok(1) {
                                match papyrus_platform::trash::move_to_recycle_bin(&temp_path) {
                                    Ok(()) => {
                                        this.status = format!(
                                            "已将残留临时文件移入回收站 · {}",
                                            temp_path.display()
                                        );
                                    }
                                    Err(err) => {
                                        this.status = format!("移入回收站失败 · {err}");
                                    }
                                }
                            }
                            cx.notify();
                        })
                    });
                }
            }
            let _ = cx.update(|_, cx| {
                view.update(cx, |this, _| {
                    this.recovery.reviewing_temps = false;
                })
            });
        })
        .detach();
    }
}
