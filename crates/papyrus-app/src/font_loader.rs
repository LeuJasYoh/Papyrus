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
}
