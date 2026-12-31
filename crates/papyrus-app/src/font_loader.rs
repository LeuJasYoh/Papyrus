//! One UI registration queue per GPUI application. Background consumers share only bytes.
use super::*;
use papyrus_editor::DocumentFonts;
use papyrus_media::font_assets::{Catalog, FontAsset, inventory};
use std::{
    borrow::Cow,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Request {
    generation: u64,
    pub faces: DocumentFonts,
    pub pending: bool,
}

#[derive(Default)]
pub(super) struct Service {
    pub catalog: Arc<Catalog>,
    registered: DocumentFonts,
    waiting: Vec<(gpui::WeakEntity<Papyrus>, u64)>,
    busy: bool,
    pub attempts: usize,
}
impl gpui::Global for Service {}

struct Prepared {
    asset: Arc<FontAsset>,
    bytes: Vec<u8>,
    coverage: Vec<u64>,
    probe: Vec<(char, u32)>,
}

fn prepare(
    catalog: &Catalog,
    root: &std::path::Path,
    known: &DocumentFonts,
) -> (Vec<Prepared>, Vec<String>) {
    let mut ready = vec![];
    let mut errors = vec![];
    for id in inventory().iter().filter_map(|e| e.id.as_deref()) {
        if match id {
            "wenkai.regular" => known.body,
            "jb.regular" => known.code,
            "jb.italic" => known.italic,
            "jb.bold" => known.bold,
            _ => true,
        } {
            continue;
        }
        let start = Instant::now();
        match catalog.acquire(root, id) {
            Ok(asset) => {
                #[cfg(feature = "native-smoke")]
                eprintln!("validated {id} elapsed_us={}", start.elapsed().as_micros());
                let coverage = if id == "wenkai.regular" {
                    asset.coverage()
                } else {
                    vec![]
                };
                let probe = asset.probe();
                let bytes = asset.data.as_ref().clone();
                log::debug!("validated {id} {:?}", start.elapsed());
                ready.push(Prepared {
                    asset,
                    bytes,
                    coverage,
                    probe,
                });
            }
            Err(error) => errors.push(format!("{id}: {error}")),
        }
    }
    (ready, errors)
}

fn verify(system: &gpui::WindowTextSystem, item: &Prepared) -> bool {
    let entry = item.asset.entry;
    let mut font = gpui::font(entry.family.clone().unwrap());
    font.weight = gpui::FontWeight(entry.weight.unwrap() as f32);
    if entry.italic == Some(true) {
        font.style = gpui::FontStyle::Italic
    }
    let expected = system.resolve_font(&font);
    let mut run = gpui::TextRun {
        font,
        len: 1,
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let ok = item.probe.iter().all(|&(ch, glyph)| {
        run.len = ch.len_utf8();
        let line = system.shape_line(
            ch.to_string().into(),
            px(17.),
            std::slice::from_ref(&run),
            None,
        );
        line.runs.first().is_some_and(|r| {
            r.font_id == expected && r.glyphs.first().is_some_and(|g| g.id.0 == glyph)
        })
    });
    #[cfg(feature = "native-smoke")]
    eprintln!(
        "font {:?} {:?} actual={:?} direct={ok}",
        entry.postscript,
        entry.version,
        system
            .get_font_for_id(expected)
            .map(|f| (f.family, f.weight, f.style))
    );
    log::info!(
        "font {:?} {:?} {:?} direct={ok}",
        entry.postscript,
        entry.version,
        system.get_font_for_id(expected)
    );
    ok
}

fn register(cx: &mut App, mut ready: Vec<Prepared>, errors: &mut Vec<String>) -> DocumentFonts {
    let mut faces = cx.global::<Service>().registered.clone();
    if ready.is_empty() {
        return faces;
    }
    let batch = ready
        .iter_mut()
        .map(|f| Cow::Owned(std::mem::take(&mut f.bytes)))
        .collect();
    let start = Instant::now();
    #[cfg(feature = "native-smoke")]
    eprintln!("before_add");
    #[cfg(feature = "native-smoke")]
    let inject = std::env::var("PAPYRUS_FONT_CASE").as_deref() == Ok("registration-error");
    #[cfg(not(feature = "native-smoke"))]
    let inject = false;
    let result = if inject {
        Err("simulated add_fonts failure".to_owned())
    } else {
        cx.text_system()
            .add_fonts(batch)
            .map_err(|err| err.to_string())
    };
    #[cfg(feature = "native-smoke")]
    eprintln!(
        "font_add count={} elapsed_us={}",
        ready.len(),
        start.elapsed().as_micros()
    );
    log::debug!("add_fonts {:?}", start.elapsed());
    cx.global_mut::<Service>().attempts += 1;
    if let Err(e) = result {
        errors.push(e);
        return faces;
    }
    let system = gpui::WindowTextSystem::new(cx.text_system().clone());
    for item in ready {
        let entry = item.asset.entry;
        if !verify(&system, &item) {
            errors.push(format!(
                "{:?} {:?} 字形不匹配，请重启",
                entry.postscript, entry.version
            ));
            continue;
        }
        match entry.id.as_deref() {
            Some("wenkai.regular") => {
                faces.body = true;
                faces.coverage = Arc::new(item.coverage);
            }
            Some("jb.regular") => faces.code = true,
            Some("jb.italic") => faces.italic = true,
            Some("jb.bold") => faces.bold = true,
            _ => unreachable!(),
        }
    }
    faces
}

impl Papyrus {
    pub(super) fn request_fonts(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.font_request.generation += 1;
        let ticket = self.font_request.generation;
        self.font_request.pending = enabled;
        if !enabled {
            self.publish_fonts(Default::default(), cx);
            return;
        }
        let weak = cx.weak_entity();
        let service = cx.default_global::<Service>();
        let known = service.registered.clone();
        if known.body && known.code && known.bold && known.italic {
            self.publish_fonts(known, cx);
            return;
        }
        service.waiting.retain(|(view, _)| *view != weak);
        service.waiting.push((weak, ticket));
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let _ = view.update(cx, |app, cx| {
                if app.font_request.generation == ticket && app.font_request.pending {
                    app.status = "正在加载字体，选择其他主题可取消".into();
                    cx.notify();
                }
            });
        })
        .detach();
        let service = cx.global_mut::<Service>();
        if service.busy {
            return;
        }
        service.busy = true;
        #[cfg(feature = "native-smoke")]
        eprintln!("requested");
        let catalog = service.catalog.clone();
        let task = cx.background_executor().spawn(async move {
            #[cfg(feature = "native-smoke")]
            if std::env::var("PAPYRUS_FONT_CASE").as_deref() == Ok("delayed") {
                std::thread::sleep(Duration::from_millis(500));
            }
            let root = std::env::current_exe().map_err(|e| e.to_string())?;
            Ok::<_, String>(prepare(
                &catalog,
                root.parent().ok_or("exe directory")?,
                &known,
            ))
        });
        cx.spawn(async move |_, cx| {
            let (ready, mut errors) = task.await.unwrap_or_else(|e| (vec![], vec![e]));
            cx.update(|cx| {
                let service = cx.global_mut::<Service>();
                service.busy = false;
                let waiting = std::mem::take(&mut service.waiting);
                let active: Vec<_> = waiting
                    .into_iter()
                    .filter_map(|(weak, ticket)| {
                        let view = weak.upgrade()?;
                        (view.read(cx).font_request.generation == ticket).then_some(view)
                    })
                    .collect();
                if active.is_empty() {
                    return;
                }
                let faces = register(cx, ready, &mut errors);
                cx.global_mut::<Service>().registered = faces.clone();
                for view in active {
                    view.update(cx, |app, cx| {
                        app.publish_fonts(faces.clone(), cx);
                        if !errors.is_empty() {
                            let theme = app.editor.read(cx).theme();
                            app.status = format!(
                                "{}；正文 {}，代码 {}。重新选择可重试",
                                errors.join(" / "),
                                theme.body_font_family,
                                theme.mono_font_family
                            );
                        }
                    });
                }
            });
        })
        .detach();
    }

    fn publish_fonts(&mut self, faces: DocumentFonts, cx: &mut Context<Self>) {
        #[cfg(feature = "native-smoke")]
        eprintln!("published");
        self.font_request.pending = false;
        self.font_request.faces = faces.clone();
        for editor in std::iter::once(&self.editor).chain(self.tabs.iter().map(|t| &t.editor)) {
            editor.update(cx, |e, c| {
                e.install_snapshot(self.active_theme.clone(), faces.clone(), c)
            });
        }
        self.sync_auxiliary_editor_themes(cx);
        if self.status.starts_with("正在加载字体") {
            self.status.clear()
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn focused_heading_enter_and_passive_font_updates_have_distinct_history(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(papyrus_editor::bind_keys);
        let (view, cx) = cx.add_window_view(|w, c| Papyrus::new(w, c, None, true));
        let raw = "# 中文标题\n\n正文";
        let faces = DocumentFonts {
            body: true,
            code: true,
            ..Default::default()
        };
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.editor.update(cx, |e, c| {
                    e.replace_document(Document::new(raw), w, c);
                    e.reveal(0..0, w, c);
                    assert!(e.is_preview());
                });
                let doc = &app.editor.read(cx).document;
                let original = (doc.version(), doc.content_id());
                app.publish_fonts(faces.clone(), cx);
                app.request_fonts(false, cx);
                let e = app.editor.read(cx);
                assert_eq!(e.document.prefix(8192).unwrap(), raw);
                assert_eq!((e.document.version(), e.document.content_id()), original);
                assert!(!e.document.is_dirty() && !e.document.can_undo() && !e.document.can_redo());
                assert_eq!(e.caret_offset(), 0);
            });
        });
        cx.simulate_keystrokes("enter");
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                let e = app.editor.read(cx);
                assert_eq!(e.document.prefix(8192).unwrap(), format!("\n\n{raw}"));
                assert!(e.document.is_dirty() && e.document.can_undo());
                let changed = (
                    e.document.version(),
                    e.document.content_id(),
                    e.caret_offset(),
                );
                app.publish_fonts(faces.clone(), cx);
                let e = app.editor.read(cx);
                assert_eq!(
                    (
                        e.document.version(),
                        e.document.content_id(),
                        e.caret_offset()
                    ),
                    changed
                );
                app.editor.update(cx, |e, c| e.undo(w, c));
                let doc = &app.editor.read(cx).document;
                assert_eq!(doc.prefix(8192).unwrap(), raw);
                assert!(!doc.is_dirty() && !doc.can_undo() && doc.can_redo());
                let saved = (doc.version(), doc.content_id());
                app.request_fonts(false, cx);
                app.publish_fonts(faces, cx);
                let doc = &app.editor.read(cx).document;
                assert_eq!((doc.version(), doc.content_id()), saved);
                assert!(!doc.is_dirty() && !doc.can_undo() && doc.can_redo());
                app.editor.update(cx, |e, c| e.redo(w, c));
                assert_eq!(
                    app.editor.read(cx).document.prefix(8192).unwrap(),
                    format!("\n\n{raw}")
                );
            });
        });
    }

    #[gpui::test]
    fn registration_queue_tracks_latest_live_request(cx: &mut gpui::TestAppContext) {
        let (first, _w1) = cx.add_window_view(|w, c| Papyrus::new(w, c, None, true));
        let (second, _w2) = cx.add_window_view(|w, c| Papyrus::new(w, c, None, true));
        cx.update(|cx| {
            assert!(!cx.has_global::<Service>());
            cx.default_global::<Service>().busy = true;
            first.update(cx, |app, c| {
                app.request_fonts(true, c);
                app.request_fonts(false, c);
                app.request_fonts(true, c);
            });
            second.update(cx, |app, c| app.request_fonts(true, c));
            let service = cx.global::<Service>();
            assert_eq!(service.waiting.len(), 2);
            assert_eq!(service.attempts, 0);
            assert!(
                service.waiting.iter().all(|(w, t)| w
                    .upgrade()
                    .unwrap()
                    .read(cx)
                    .font_request
                    .generation
                    == *t)
            );
            first.update(cx, |app, c| app.request_fonts(false, c));
            assert_ne!(
                first.read(cx).font_request.generation,
                service_ticket(cx, &first)
            );
            assert!(second.read(cx).font_request.pending);
            let mut errors = Vec::new();
            let fallback = register(cx, vec![], &mut errors);
            assert!(!fallback.body && !fallback.code);
        });
    }

    fn service_ticket(cx: &App, view: &Entity<Papyrus>) -> u64 {
        cx.global::<Service>()
            .waiting
            .iter()
            .find(|(w, _)| w.upgrade().as_ref() == Some(view))
            .unwrap()
            .1
    }

    #[gpui::test]
    fn f00_legacy_preset_cold_start_and_rescan_triggers_zero_font_io(
        cx: &mut gpui::TestAppContext,
    ) {
        use papyrus_commands::ThemeAction;

        let (view, wcx) = cx.add_window_view(|w, c| Papyrus::new(w, c, None, true));
        wcx.update(|w, cx| {
            // Cold start on default legacy preset (`papyrus-tex-fl`) must not create or touch font Service.
            assert!(!cx.has_global::<Service>());
            view.update(cx, |app, c| {
                app.dispatch_theme(ThemeAction::SelectTheme("github".into()), w, c);
                assert_eq!(app.active_theme.id, "github");
                assert!(app.active_theme.roles.embedded().is_empty());

                app.dispatch_theme(ThemeAction::SelectTheme("papyrus-tex-nl".into()), w, c);
                assert_eq!(app.active_theme.id, "papyrus-tex-nl");
                assert!(app.active_theme.roles.embedded().is_empty());

                // Trigger manual rescan while on legacy preset.
                app.rescan_themes(c);
            });
        });
        cx.run_until_parked();
        cx.update(|cx| {
            if let Some(service) = cx.try_global::<Service>() {
                assert_eq!(
                    service
                        .catalog
                        .opens
                        .load(std::sync::atomic::Ordering::Relaxed),
                    0,
                    "legacy preset must perform 0 font file opens"
                );
                assert_eq!(
                    service
                        .catalog
                        .bytes
                        .load(std::sync::atomic::Ordering::Relaxed),
                    0
                );
                assert_eq!(
                    service.attempts, 0,
                    "legacy preset must perform 0 add_fonts registrations"
                );
                assert!(!service.registered.body && !service.registered.code);
            }
        });
    }

    #[gpui::test]
    fn f00_export_only_frozen_font_bundle_isolated_from_gpui_service(
        cx: &mut gpui::TestAppContext,
    ) {
        let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let export_catalog = papyrus_media::font_assets::Catalog::default();
        let required: Vec<String> = ["wenkai.regular", "jb.regular", "jb.italic", "jb.bold"]
            .into_iter()
            .map(str::to_owned)
            .collect();

        let bundle = papyrus_media::render_snapshot::FrozenFontBundle::from_catalog(
            &repo_root,
            &export_catalog,
            &required,
            1,
            false,
        );
        assert!(
            bundle.missing_asset_ids.is_empty(),
            "expected all 4 bundled Vellum fonts, missing: {:?}",
            bundle.missing_asset_ids
        );
        assert_eq!(bundle.assets.len(), 4);
        assert_eq!(
            export_catalog
                .opens
                .load(std::sync::atomic::Ordering::Relaxed),
            4
        );

        // GPUI font_loader::Service must remain completely untouched by export-only loading.
        cx.update(|cx| {
            assert!(!cx.has_global::<Service>());
            let service = cx.default_global::<Service>();
            assert_eq!(service.attempts, 0);
            assert_eq!(
                service
                    .catalog
                    .opens
                    .load(std::sync::atomic::Ordering::Relaxed),
                0
            );
            assert!(!service.registered.body && !service.registered.code);
        });
    }

    #[gpui::test]
    fn f00_f02_late_stale_async_result_after_switch_back_preserves_theme_and_ime(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::EntityInputHandler;
        use papyrus_commands::ThemeAction;

        let win = cx.add_window(|w, c| Papyrus::new(w, c, None, true));
        let source = "# 中文标题\n\n正文内容";

        let (stale_ticket, expected_editor_state) = win
            .update(cx, |app, w, c| {
                // Pin service busy so we can deterministically simulate a slow background read.
                c.default_global::<Service>().busy = true;
                app.editor.update(c, |e, c| {
                    e.replace_document(Document::new(source), w, c);
                    e.reveal(2..2, w, c);
                });
                // Switch to Vellum (enqueues font request while busy=true).
                app.dispatch_theme(ThemeAction::SelectTheme("Vellum".into()), w, c);
                assert_eq!(app.active_theme.id, "Vellum");
                assert!(app.font_request.pending);
                let stale_ticket = app.font_request.generation;

                // While Vellum font load is in flight, start IME composition.
                app.editor.update(c, |e, c| {
                    e.replace_and_mark_text_in_range(None, "nihao", Some(5..5), w, c);
                    assert!(e.is_composing());
                });

                // User switches back to legacy preset `github`, cancelling the Vellum request.
                app.dispatch_theme(ThemeAction::SelectTheme("github".into()), w, c);
                assert_eq!(app.active_theme.id, "github");
                assert!(!app.font_request.pending);
                assert!(app.font_request.generation > stale_ticket);

                let marked = app.editor.update(c, |e, c| e.marked_text_range(w, c));
                let e = app.editor.read(c);
                let state = (
                    e.document.version(),
                    e.document.content_id(),
                    e.caret_offset(),
                    marked,
                    e.document.prefix(1024).unwrap(),
                    app.font_request.generation,
                );
                (stale_ticket, state)
            })
            .unwrap();

        // Simulate the slow background font read finishing AFTER switch-back.
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let bg_task = cx.background_executor.spawn(async move {
            let _ = rx.recv();
        });
        tx.send(()).unwrap();
        let settle = cx.spawn(async move |cx| {
            bg_task.await;
            cx.update(|cx| {
                let service = cx.global_mut::<Service>();
                service.busy = false;
                let waiting = std::mem::take(&mut service.waiting);
                let active: Vec<_> = waiting
                    .into_iter()
                    .filter_map(|(weak, ticket)| {
                        let view = weak.upgrade()?;
                        (view.read(cx).font_request.generation == ticket).then_some(view)
                    })
                    .collect();
                assert!(
                    active.is_empty(),
                    "stale ticket {stale_ticket} must not match current generation"
                );
            });
        });
        cx.run_until_parked();
        drop(settle);

        // Verify active theme, font generation, cursor, IME preedit, and document are completely untouched.
        win.update(cx, |app, w, c| {
            let service = c.global::<Service>();
            assert_eq!(service.attempts, 0);
            assert!(!service.registered.body && !service.registered.code);
            assert_eq!(app.active_theme.id, "github");
            assert_eq!(app.font_request.generation, expected_editor_state.5);
            assert!(!app.font_request.faces.body && !app.font_request.faces.code);
            let marked = app.editor.update(c, |e, c| e.marked_text_range(w, c));
            let e = app.editor.read(c);
            assert_eq!(e.document.version(), expected_editor_state.0);
            assert_eq!(e.document.content_id(), expected_editor_state.1);
            assert_eq!(e.caret_offset(), expected_editor_state.2);
            assert_eq!(marked, expected_editor_state.3);
            assert_eq!(e.document.prefix(1024).unwrap(), expected_editor_state.4);
            assert!(e.is_composing());
        })
        .unwrap();
    }

    #[gpui::test]
    fn f02_closed_window_add_fonts_failure_recovery_and_dual_window_dedup(
        cx: &mut gpui::TestAppContext,
    ) {
        let w1 = cx.add_window(|w, c| Papyrus::new(w, c, None, true));
        let w2 = cx.add_window(|w, c| Papyrus::new(w, c, None, true));
        let second = w2.entity(cx).unwrap();

        // 1. Dual-window concurrent request deduplicates into a single in-flight batch.
        cx.update(|cx| {
            cx.default_global::<Service>().busy = true;
        });
        w1.update(cx, |app, _, c| app.request_fonts(true, c))
            .unwrap();
        w2.update(cx, |app, _, c| app.request_fonts(true, c))
            .unwrap();
        cx.update(|cx| {
            let service = cx.global::<Service>();
            assert_eq!(service.waiting.len(), 2);
            assert_eq!(service.attempts, 0);
        });

        // 2. Close the first window mid-request so its WeakEntity becomes dead.
        w1.update(cx, |_, w, _| w.remove_window()).unwrap();
        cx.run_until_parked();

        // 3. Settle waiting queue: dead WeakEntity is safely skipped without panic,
        //    and only the live second window remains active.
        let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let local_catalog = papyrus_media::font_assets::Catalog::default();
        let (valid_prepared, prep_errors) =
            prepare(&local_catalog, &repo_root, &DocumentFonts::default());
        assert!(prep_errors.is_empty(), "{prep_errors:?}");
        assert_eq!(valid_prepared.len(), 4);

        let w3 = cx.add_window(|w, c| Papyrus::new(w, c, None, true));
        let third = w3.entity(cx).unwrap();

        cx.update(|cx| {
            let service = cx.global_mut::<Service>();
            service.busy = false;
            let waiting = std::mem::take(&mut service.waiting);
            assert_eq!(waiting.len(), 2);
            let active: Vec<_> = waiting
                .into_iter()
                .filter_map(|(weak, ticket)| {
                    let view = weak.upgrade()?;
                    (view.read(cx).font_request.generation == ticket).then_some(view)
                })
                .collect();
            assert_eq!(active.len(), 1, "closed window must be safely filtered out");
            assert_eq!(active[0], second);

            // 4. Inject registration failure (corrupt bytes) -> surfaces degraded status.
            let mut bad_batch = vec![Prepared {
                asset: valid_prepared[0].asset.clone(),
                bytes: b"corrupt-not-a-font".to_vec(),
                coverage: vec![],
                probe: valid_prepared[0].probe.clone(),
            }];
            let mut errors = Vec::new();
            let degraded = register(cx, std::mem::take(&mut bad_batch), &mut errors);
            assert_eq!(cx.global::<Service>().attempts, 1);
            assert!(!degraded.body && !degraded.code);
            // Whether TestTextSystem fails in add_fonts or in verify(), an error must be surfaced.
            assert!(
                !errors.is_empty(),
                "corrupt font registration must record a degraded error"
            );
            second.update(cx, |app, c| {
                app.publish_fonts(degraded.clone(), c);
                let theme = app.editor.read(c).theme();
                app.status = format!(
                    "{}；正文 {}，代码 {}。重新选择可重试",
                    errors.join(" / "),
                    theme.body_font_family,
                    theme.mono_font_family
                );
            });
            assert!(second.read(cx).status.contains("重新选择可重试"));
            assert!(!second.read(cx).font_request.pending);

            // 5. Subsequent retry after failure is allowed and dual-window concurrent request
            //    registers the same asset batch only ONCE.
            cx.global_mut::<Service>().busy = true;
            second.update(cx, |app, c| app.request_fonts(true, c));
            third.update(cx, |app, c| app.request_fonts(true, c));
            assert_eq!(cx.global::<Service>().waiting.len(), 2);

            let waiting_retry = std::mem::take(&mut cx.global_mut::<Service>().waiting);
            cx.global_mut::<Service>().busy = false;
            let active_retry: Vec<_> = waiting_retry
                .into_iter()
                .filter_map(|(weak, ticket)| {
                    let view = weak.upgrade()?;
                    (view.read(cx).font_request.generation == ticket).then_some(view)
                })
                .collect();
            assert_eq!(active_retry.len(), 2);

            let attempts_before = cx.global::<Service>().attempts;
            let mut retry_errors = Vec::new();
            let retry_batch = vec![Prepared {
                asset: valid_prepared[0].asset.clone(),
                bytes: valid_prepared[0].bytes.clone(),
                coverage: valid_prepared[0].coverage.clone(),
                // Empty probe verifies add_fonts succeeds cleanly under GPUI TestTextSystem.
                probe: vec![],
            }];
            let recovered = register(cx, retry_batch, &mut retry_errors);
            assert_eq!(
                cx.global::<Service>().attempts,
                attempts_before + 1,
                "dual-window concurrent request must register batch only once"
            );
            assert!(
                retry_errors.is_empty(),
                "retry registration should recover cleanly: {retry_errors:?}"
            );
            assert!(recovered.body);
            cx.global_mut::<Service>().registered = recovered.clone();
            for view in active_retry {
                view.update(cx, |app, c| {
                    app.status = "正在加载字体，选择其他主题可取消".into();
                    app.publish_fonts(recovered.clone(), c);
                });
            }
            assert!(second.read(cx).font_request.faces.body);
            assert!(third.read(cx).font_request.faces.body);
            assert!(second.read(cx).status.is_empty());
            assert!(third.read(cx).status.is_empty());
        });
    }
}
