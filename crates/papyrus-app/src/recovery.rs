//! Crash recovery never writes to a document path.
use super::*;
use papyrus_config::DraftStore;
use std::{
    collections::HashMap,
    io,
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

struct Lease {
    store: Arc<DraftStore>,
    id: String,
    lock: Mutex<Option<std::fs::File>>,
    remove: AtomicBool,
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

#[derive(Default)]
pub(super) struct Recovery {
    store: Option<Arc<DraftStore>>,
    live: HashMap<gpui::EntityId, (Arc<Lease>, Option<u64>)>,
    reviewing: bool,
}

impl Recovery {
    pub(super) fn forget(&mut self, id: gpui::EntityId) {
        if let Some((lease, _)) = self.live.remove(&id) {
            lease.remove.store(true, Ordering::Release);
        }
    }
    pub(super) fn clear(&mut self) {
        for (lease, _) in self.live.values() {
            lease.remove.store(true, Ordering::Release);
        }
        self.live.clear();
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
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let Ok(Ok(jobs)) = cx.update(|w, cx| {
                    view.update(cx, |this, cx| {
                        if startup && !this.busy {
                            startup = false;
                            this.review(w, cx, true);
                        }
                        this.auto_save(false, w, cx);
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
                            let (lease, last) = this.recovery.live.entry(id).or_insert_with(|| {
                                (
                                    Arc::new(Lease {
                                        store,
                                        id: new_id(),
                                        lock: Mutex::new(None),
                                        remove: AtomicBool::new(false),
                                    }),
                                    None,
                                )
                            });
                            if *last != Some(e.document.content_id()) {
                                jobs.push((
                                    id,
                                    lease.clone(),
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
                for (id, lease, snap, path) in jobs {
                    let version = snap.content_id();
                    let worker = lease.clone();
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            if !worker.claim()? {
                                return Err(io::Error::other("草稿正在使用"));
                            }
                            let source = snap.read(0..snap.len())?;
                            let len = path
                                .as_ref()
                                .and_then(|p| p.metadata().ok())
                                .map_or(0, |m| m.len());
                            worker
                                .store
                                .save_draft(&worker.id, path, len, &source)
                                .map(|_| ())
                        })
                        .await;
                    let _ = cx.update(|_, cx| {
                        view.update(cx, |this, cx| {
                            if let Some((current, last)) = this.recovery.live.get_mut(&id)
                                && Arc::ptr_eq(current, &lease)
                            {
                                match result {
                                    Ok(()) => *last = Some(version),
                                    Err(e) => {
                                        this.status = format!("草稿备份失败 · {e}");
                                        cx.notify();
                                    }
                                }
                            }
                        })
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
                });
                let reader = lease.clone();
                let draft = match cx
                    .background_executor()
                    .spawn(async move {
                        if !reader.claim()? {
                            return Ok(None);
                        }
                        reader.store.load_draft(&reader.id)
                    })
                    .await
                {
                    Ok(Some(d)) => d,
                    Ok(None) => continue,
                    Err(_) => {
                        errors += 1;
                        continue;
                    }
                };
                let name = draft
                    .sidecar
                    .original_path
                    .as_ref()
                    .map_or_else(|| "未命名文档".to_string(), |p| p.display().to_string());
                let preview: String = draft.content.chars().take(160).collect();
                let detail = format!("{name}\n{preview}\n恢复将新建未保存的标签，保留磁盘原件。");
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
                let _ = cx.update(|w, cx| {
                    view.update(cx, |this, cx| {
                        this.busy = false;
                        match choice {
                            Ok(0) => {
                                this.new_tab(w, cx);
                                let mut doc = Document::new(&draft.content);
                                // Content IDs start at 1. Even an empty recovered file has no save point.
                                doc.mark_saved(0);
                                let content = doc.content_id();
                                this.editor.update(cx, |e, cx| {
                                    e.replace_document(doc, w, cx);
                                    if draft.content.contains("\r\n") {
                                        e.preferred_newline = "\r\n".into();
                                    }
                                });
                                this.recovery
                                    .live
                                    .insert(this.editor.entity_id(), (lease, Some(content)));
                                this.status = format!("已恢复副本 · {name}");
                            }
                            Ok(1) => {
                                if let Err(e) = lease.discard() {
                                    this.status = format!("丢弃失败 · {e}")
                                }
                            }
                            _ => {}
                        }
                        cx.notify();
                    })
                });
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
}
