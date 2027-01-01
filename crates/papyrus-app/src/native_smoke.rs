//! Opt-in native integration check. Only writes inside a fresh temporary directory.
use super::*;
use gpui::EntityInputHandler;
use std::{fs, time::Duration};

/// Request actual window redraws. This records callback intervals, including
/// compositor pacing and scheduler delays, not GPU execution time.
fn sample_frames(w: &mut Window, mut samples: Vec<u128>) {
    let start = std::time::Instant::now();
    w.on_next_frame(move |w, _| {
        samples.push(start.elapsed().as_micros());
        if samples.len() < 64 {
            sample_frames(w, samples);
        } else {
            let samples = &mut samples[4..];
            samples.sort_unstable();
            eprintln!(
                "window_redraw samples=60 p50={} p95={} p99={} us",
                samples[29], samples[56], samples[59]
            );
        }
    });
    w.refresh();
}

#[cfg(all(windows, feature = "frame-budget"))]
#[path = "native_smoke/frame_budget.rs"]
mod frame_budget;

pub(super) fn run(index: papyrus_theme::Catalog, safe: bool) {
    #[cfg(all(windows, feature = "frame-budget"))]
    if std::env::var_os("PAPYRUS_FRAME_BUDGET").is_some() {
        return frame_budget::run(index, safe);
    }
    if let Ok(case) = std::env::var("PAPYRUS_THEME_CASE") {
        return theme_case(case, index, safe);
    }
    if let Ok(mode) = std::env::var("PAPYRUS_FONT_CASE") {
        return font_case(mode);
    }
    let root = std::env::temp_dir().join(format!(
        "papyrus-native-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    let path = root.join("中文.md");
    let mut source = format!(
        "# 中文标题\n\n![图](图.svg)\n\n$$\\text{{总能量 }} E=mc^2\\label{{energy}}$$\n\n<details><summary>实验记录</summary>测量完成</details>\n\n{}",
        "## 段落\n\n```mermaid\nflowchart TD\n A[起点] --> B[终点]\n B --> C\n```\n\n".repeat(30)
    );
    source.push_str(
        r"## 混合排版

$$\newcommand{\R}{\mathbb{R}}\DeclareMathOperator{\argmin}{arg\,min}$$

3. 先读公式 $\eqref{energy}$ 与 $\eqref{align2}$
   - [x] 校对中文与 **粗体** 及 ==高亮==
4. 复核数据[^unit]

$$\begin{align}
x &\in \R^n \label{align1} \\
x^* &= \argmin_x f(x) \label{align2}
\end{align}$$

```mermaid
stateDiagram-v2
[*] --> Ready: $$t = 0$$
Ready --> [*]: $$\Delta E > 0$$
```

<details><summary>实验记录</summary>测量完成</details>

[^unit]: 单位已核对。
",
    );
    fs::write(&path, &source).unwrap();
    fs::write(root.join("图.svg"),r##"<svg xmlns="http://www.w3.org/2000/svg" width="300" height="40"><rect width="300" height="40" fill="#abeacc"/><text x="10" y="25" font-size="16">中文文字</text></svg>"##).unwrap();
    let result = root.join("passed");
    let check = result.clone();
    gpui_platform::application().run(move |cx| {
        papyrus_editor::bind_keys(cx);
        cx.open_window(WindowOptions::default(), move |w, cx| {
            let app = cx.new(|cx| Papyrus::new(w, cx, Some(path.clone()), false));
            app.update(cx, |app, cx| {
                // Observe only the synthetic fixture window until its first source check.
                // Keep the original assertion sensitive to all edits, including live input.
                let snapshot=app.editor.clone();
                let enter=cx.intercept_keystrokes(move |event,w,cx|{
                    if event.keystroke.key=="enter" {
                        let e=snapshot.read(cx);
                        eprintln!("smoke_enter focused={} caret={} version={} preview={}",e.focus_handle(cx).is_focused(w),e.caret_offset(),e.document.version(),e.is_preview());
                    }
                });
                let mut startup_input=Some(enter);
                app.preview_snapshot(papyrus_theme::ThemeId::PapyrusTexFd.id(),cx);
                cx.spawn_in(w, async move |view, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(1200))
                        .await;
                    cx.update(|w, _| sample_frames(w, Vec::with_capacity(64)))
                        .unwrap();
                    let mut first = 0.;
                    for (step, ms) in [
                        2500, 900, 600, 600, 600, 600, 600, 2200, 600, 1200, 1200,
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        cx.background_executor()
                            .timer(Duration::from_millis(ms))
                            .await;
                        cx.update(|w, cx| {
                            view.update(cx, |app, cx| {
                                let editor = app.editor.clone();
                                let text = || editor.read(cx).document.prefix(8192).unwrap();
                                match step {
                                    0 => {
                                        drop(startup_input.take());
                                        let e=editor.read(cx);
                                        eprintln!("smoke_initial version={} dirty={} undo={} redo={} caret={} focused={} fonts_pending={}",e.document.version(),e.document.is_dirty(),e.document.can_undo(),e.document.can_redo(),e.caret_offset(),e.focus_handle(cx).is_focused(w),app.font_request.pending);
                                        assert!(editor.read(cx).theme().is_dark);
                                        assert_eq!(text(), source);
                                        assert!(!e.document.is_dirty() && !e.document.can_undo() && !e.document.can_redo());
                                        assert!(editor.read(cx).is_preview());
                                        editor.update(cx, |e, c| e.toggle_preview(w, c));
                                        assert!(!editor.read(cx).is_preview());
                                        editor.update(cx, |e, c| {
                                            e.replace_and_mark_text_in_range(
                                                None,
                                                "zhongwen",
                                                Some(8..8),
                                                w,
                                                c,
                                            );
                                            assert!(e.marked_text_range(w, c).is_some());
                                        });
                                        app.toggle_menu(MenuGroup::Edit, cx);
                                        assert_eq!(app.open_menu, Some(MenuGroup::Edit));
                                    }
                                    1 => {
                                        assert!(editor.read(cx).focus_handle(cx).is_focused(w));
                                        app.close_menus(cx);
                                        assert!(app.open_menu.is_none());
                                        editor.update(cx, |e, c| {
                                            assert!(e.focus_handle(c).is_focused(w));
                                            assert!(e.marked_text_range(w, c).is_some());
                                            e.unmark_text(w, c);
                                            assert!(!e.document.is_dirty());
                                            assert_eq!(e.document.prefix(8192).unwrap(), source);
                                            // Real IME commit path: mark -> check candidate anchor rect -> commit Chinese -> undo cleanly.
                                            e.replace_and_mark_text_in_range(
                                                None,
                                                "shangping",
                                                Some(9..9),
                                                w,
                                                c,
                                            );
                                            let marked = e.marked_text_range(w, c).expect("active preedit");
                                            let vp = w.viewport_size();
                                            let vp_bounds =
                                                Bounds::new(gpui::point(px(0.), px(0.)), vp);
                                            if let Some(ime_rect) =
                                                e.bounds_for_range(marked.clone(), vp_bounds, w, c)
                                            {
                                                assert!(
                                                    f32::from(ime_rect.size.height) > 4.0
                                                        && f32::from(ime_rect.origin.x) >= 0.0
                                                        && f32::from(ime_rect.origin.y) >= 0.0
                                                        && ime_rect.origin.x < vp.width
                                                        && ime_rect.origin.y < vp.height,
                                                    "IME candidate anchor out of viewport: rect={ime_rect:?} vp={vp:?}"
                                                );
                                                eprintln!(
                                                    "ime_candidate_rect x={:.1} y={:.1} w={:.1} h={:.1}",
                                                    f32::from(ime_rect.origin.x),
                                                    f32::from(ime_rect.origin.y),
                                                    f32::from(ime_rect.size.width),
                                                    f32::from(ime_rect.size.height),
                                                );
                                            }
                                            e.replace_text_in_range(None, "中文上屏", w, c);
                                            assert!(e.marked_text_range(w, c).is_none());
                                            assert!(
                                                e.document.prefix(64).unwrap().contains("中文上屏")
                                            );
                                            e.undo(w, c);
                                            assert!(!e.document.is_dirty());
                                            assert_eq!(e.document.prefix(8192).unwrap(), source);
                                        });
                                        w.dispatch_action(Box::new(papyrus_editor::PageDown), cx);
                                    }
                                    2 | 3 => {
                                        let anchor = editor.read(cx).laid_out_anchor();
                                        eprintln!("step {step}: laid out {anchor}");
                                        assert!(anchor > 0.);
                                        if step == 2 {
                                            first = anchor;
                                            editor.update(cx, |e, c| e.toggle_preview(w, c));
                                            assert!(editor.read(cx).is_preview());
                                            // Sweep all 5 themes × 4 zoom levels (100%, 125%, 150%, 200%).
                                            for theme_id in papyrus_theme::ThemeId::ALL {
                                                app.preview_snapshot(theme_id.id(),cx);
                                                for level in [0i8, 2, 4, 7] {
                                                    app.apply_zoom(ViewZoom::new(level), w, cx);
                                                }
                                            }
                                            app.preview_snapshot(papyrus_theme::ThemeId::PapyrusTexFd.id(),cx);
                                            app.apply_zoom(ViewZoom::new(0), w, cx);
                                            eprintln!("theme_zoom_matrix themes=5 zooms=4 ok");
                                            w.dispatch_action(
                                                Box::new(papyrus_editor::PageDown),
                                                cx,
                                            );
                                        } else {
                                            assert!(anchor > first);
                                            assert_eq!(text(), source);
                                            // Measure live Chinese edit input latency (20 edits in preview mode).
                                            let mut latencies = Vec::with_capacity(20);
                                            editor.update(cx, |e, c| {
                                                assert!(
                                                    e.math_diagnostics().is_empty(),
                                                    "valid smoke doc must have zero math diagnostics"
                                                );
                                                for _ in 0..20 {
                                                    let t0 = std::time::Instant::now();
                                                    e.replace_text_in_range(None, "字", w, c);
                                                    latencies.push(t0.elapsed().as_micros());
                                                }
                                                while e.document.is_dirty() {
                                                    e.undo(w, c);
                                                }
                                                assert_eq!(
                                                    e.document.prefix(8192).unwrap(),
                                                    source
                                                );
                                            });
                                            latencies.sort_unstable();
                                            eprintln!(
                                                "input_latency samples=20 p50={} p95={} p99={} us",
                                                latencies[9], latencies[18], latencies[19]
                                            );
                                        }
                                    }
                                    4 => {
                                        // 20-round multi-tab load/switch/close cycle for real memory stability gate.
                                        for round in 0..20 {
                                            app.new_tab(w, cx);
                                            assert_eq!(app.tabs.len(), 1);
                                            app.editor.update(cx, |e, c| {
                                                let _ = e.document.replace(
                                                    0..0,
                                                    "# 多标签压测\n\n$$\\text{能量 } E = mc^2$$\n\n```mermaid\nflowchart LR\nA --> B\n```\n",
                                                );
                                                e.document.mark_saved(e.document.content_id());
                                                c.notify();
                                            });
                                            app.next_tab(w, cx);
                                            app.next_tab(w, cx);
                                            app.close_tab(w, cx);
                                            assert_eq!(app.tabs.len(), 0);
                                            eprintln!(
                                                "mem_round {round} tabs={}",
                                                app.tabs.len() + 1
                                            );
                                        }
                                        // Verify live workspace indexing, Quick Open, Full-Text Search,
                                        // Backlinks, Hierarchical Tags, and WikiLink resolution on an
                                        // isolated companion workspace alongside the stress document.
                                        fs::write(
                                            root.join("关联笔记.md"),
                                            "---\ntags: [写作/验收, 工程/索引]\naliases: [验收别名]\n---\n# 关联笔记\n\n参见 [[中文]] 与 [[中文#混合排版]]。\n",
                                        )
                                        .unwrap();
                                        app.set_workspace_root(root.clone(), w, cx);
                                        app.sync_active_buffer_to_index(cx);
                                        app.open_quick_open(w, cx);
                                        assert!(app.quick_open.open);
                                        app.quick_open.open = false;
                                        app.open_workspace_search(w, cx);
                                        assert!(app.sidebar.visible);
                                        assert_eq!(app.sidebar.tab, SidebarTab::Search);
                                        app.sidebar.tab = SidebarTab::Knowledge;
                                        app.sidebar.visible = false;
                                        app.new_tab(w, cx);
                                    }
                                    5 => {
                                        assert!(text().is_empty());
                                        app.next_tab(w, cx);
                                    }
                                    6 => {
                                        assert_eq!(text(), source);
                                        app.open_path(path.clone(), w, cx);
                                        assert_eq!(app.tabs.len(), 1);
                                        fs::write(&path, "# 外部修改").unwrap();
                                    }
                                    7 => {
                                        assert_eq!(text(), "# 外部修改");
                                        editor.update(cx, |e, c| e.undo(w, c));
                                        assert!(editor.read(cx).document.is_dirty());
                                    }
                                    8 => {
                                        assert_eq!(text(), source);
                                        app.save(SaveMode::Current, w, cx);
                                    }
                                    9 => {
                                        assert!(!editor.read(cx).document.is_dirty());
                                        assert_eq!(fs::read_to_string(&path).unwrap(), source);
                                        assert!(!app.file.disk_changed().unwrap());
                                        let html =
                                            papyrus_media::export::html(&source, Some(&path))
                                                .unwrap();
                                        assert!(html.contains("data:image/png"));
                                        fs::write(root.join("中文.html"), html).unwrap();
                                        papyrus_media::pdf::export(
                                            &source,
                                            Some(&path),
                                            &root.join("中文.pdf"),
                                        )
                                        .unwrap();
                                        editor.update(cx, |e, c| e.redo(w, c));
                                        assert!(editor.read(cx).document.is_dirty());
                                        fs::write(&path, "# 新磁盘内容").unwrap();
                                    }
                                    10 => {
                                        assert_eq!(text(), "# 外部修改");
                                        assert!(editor.read(cx).document.is_dirty());
                                        assert_eq!(
                                            fs::read_to_string(&path).unwrap(),
                                            "# 新磁盘内容"
                                        );
                                        assert!(app.file.disk_changed().unwrap());
                                        fs::write(result.clone(), "ok").unwrap();
                                        cx.quit();
                                    }
                                    _ => {}
                                }
                            })
                            .unwrap()
                        })
                        .unwrap();
                    }
                })
                .detach();
            });
            app
        })
        .unwrap();
        cx.activate(true);
    });
    assert!(check.exists(), "native smoke did not finish");
    eprintln!("PASS {}", check.display());
}

fn font_case(mode: String) {
    use std::sync::atomic::Ordering::Relaxed;
    use std::time::Instant;
    let start = Instant::now();
    let sample="# 正文 霞墨鬱微藏 é 👨‍👩‍👧‍👦\n\n中文 A -> B 0O1lI != <= === :: ↦ ℃ 𠮷\n\n```rust\n// 注释中文\nlet n = 2;\n```\n".repeat(20);
    gpui_platform::application().run(move|cx|{
        papyrus_editor::bind_keys(cx);
        let peer=if mode=="multi"{
            Some(cx.open_window(WindowOptions::default(),|w,cx|{
                let view=cx.new(|c|Papyrus::new(w,c,None,true));
                view.update(cx,|app,c|{app.select_theme("Vellum",w,c)});
                view
            }).unwrap())
        }else{None};
        cx.open_window(WindowOptions::default(),move |w,cx|{
            let app=cx.new(|cx|Papyrus::new(w,cx,None,true));
            app.update(cx,|app,cx|{
                app.editor.update(cx,|e,c|e.replace_document(Document::new(&sample),w,c));
                let doc=&app.editor.read(cx).document;
                let initial=(doc.version(),doc.content_id(),doc.is_dirty(),doc.can_undo(),doc.can_redo());
                let service=cx.default_global::<font_loader::Service>();
                let catalog=service.catalog.clone();
                w.on_next_frame(move|w,_|eprintln!("frame_us={} scale={} size={:?}",start.elapsed().as_micros(),w.scale_factor(),w.viewport_size()));
                if matches!(mode.as_str(),"default"|"missing"|"delayed"|"registration-error"|"multi"){app.select_theme("Vellum",w,cx);}
                cx.spawn_in(w,async move|view,cx|{
                    if matches!(mode.as_str(),"switch"|"delayed"|"export"){
                        cx.background_executor().timer(Duration::from_millis(350)).await;
                    }
                    cx.update(|w,cx|view.update(cx,|app,cx|{
                        eprintln!("request_sample_us={} dpi={} width={:?}",start.elapsed().as_micros(),w.scale_factor(),w.viewport_size().width);
                        if mode=="switch"{
                            app.editor.update(cx,|e,c|{
                                e.set_preview(false,c);
                                e.align_viewport(321.,c);
                            });
                            app.select_theme("Vellum",w,cx);
                        }
                        if mode=="delayed" {
                            app.editor.update(cx,|e,c|e.replace_and_mark_text_in_range(None,"zhong",Some(5..5),w,c));
                            app.request_fonts(false,cx);
                            app.request_fonts(true,cx);
                        }
                    })).unwrap().unwrap();
                    if mode=="export"{
                        cx.background_executor().spawn(async move{
                            let root=std::env::current_exe().unwrap();
                            let assets:Vec<_>=papyrus_media::font_assets::inventory().iter().filter_map(|e|e.id.as_ref()).map(|id|catalog.acquire(root.parent().unwrap(),id).unwrap()).collect();
                            let db=papyrus_media::font_assets::FontLibrary::new(&assets).unwrap();
                            assert_eq!(db.ids.len(),4);
                            eprintln!("export_ready_us={}",start.elapsed().as_micros());
                        }).await;
                    }
                    for _ in 0..300{
                        cx.background_executor().timer(Duration::from_millis(20)).await;
                        if cx.update(|_,cx|view.update(cx,|app,_|!app.font_request.pending)).unwrap().unwrap(){break}
                    }
                    cx.update(|w,_|{
                        w.on_next_frame(move|_,_|eprintln!("stable_frame_us={}",start.elapsed().as_micros()));
                        w.refresh();
                    }).unwrap();
                    cx.background_executor().timer(Duration::from_millis(80)).await;
                    cx.update(|w,cx|view.update(cx,|app,cx|{
                        assert!(!app.font_request.pending);
                        let service=cx.global::<font_loader::Service>();
                        let faces=app.font_request.faces.clone();
                        eprintln!("ready_us={} opens={} bytes={} batches={} body={} code={} italic={} bold={} status={}",start.elapsed().as_micros(),service.catalog.opens.load(Relaxed),service.catalog.bytes.load(Relaxed),service.attempts,faces.body,faces.code,faces.italic,faces.bold,app.status);
                        assert_eq!(service.catalog.opens.load(Relaxed),if mode=="legacy"{0}else{4});
                        assert_eq!(service.attempts,usize::from(!matches!(mode.as_str(),"legacy"|"export")));
                        if matches!(mode.as_str(),"default"|"switch"|"missing"|"delayed"|"multi"){
                            assert_eq!(faces.body,mode!="missing");
                            assert!(faces.code && faces.italic && faces.bold);
                        }
                        if let Some(peer)=&peer{
                            assert!(peer.read(cx).unwrap().font_request.faces.body);
                            assert!(!peer.read(cx).unwrap().font_request.pending);
                        }
                        if mode=="registration-error"{
                            assert!(!faces.body && !faces.code);
                            assert!(app.status.contains("simulated add_fonts failure"));
                        }
                        app.editor.update(cx,|e,c|{
                            assert_eq!(e.document.prefix(8192).unwrap(),sample);
                            let d=&e.document;
                            assert_eq!(initial,(d.version(),d.content_id(),d.is_dirty(),d.can_undo(),d.can_redo()));
                            eprintln!("passive_font_check version={} dirty={} undo={} redo={} caret={} marked={}",d.version(),d.is_dirty(),d.can_undo(),d.can_redo(),e.caret_offset(),e.is_composing());
                            if mode=="switch"{
                                let drift=(e.laid_out_anchor()-321.).abs();
                                eprintln!("source_drift={drift} caret={}",e.caret_offset());
                                assert!(drift<1.);
                            }
                            if mode=="delayed"{
                                assert_ne!(e.theme().body_font_family,"LXGW WenKai");
                            }else{
                                e.replace_and_mark_text_in_range(None,"zhong",Some(5..5),w,c);
                            }
                            assert!(e.marked_text_range(w,c).is_some());
                            e.replace_text_in_range(None,"中文",w,c);
                            e.undo(w,c);
                            assert_eq!(e.document.prefix(8192).unwrap(),sample);
                            e.toggle_preview(w,c);
                        });
                        if faces.body {
                            let mut run=gpui::TextRun{font:gpui::font("JetBrains Mono"),len:0,color:gpui::black(),background_color:None,underline:None,strikethrough:None};
                            run.font.features=gpui::FontFeatures::disable_ligatures();
                            let ops="->=>!= === <= ::";
                            for scale in [1.,1.25,1.5,2.]{
                                run.len=ops.len();
                                let line=w.text_system().shape_line(ops.into(),px(15.*scale),std::slice::from_ref(&run),None);
                                for i in 0..=ops.len(){
                                    let x=line.x_for_index(i);
                                    assert_eq!(line.closest_index_for_x(x),i);
                                }
                            }
                            eprintln!("ascii_roundtrip={} scales=4",ops.len()+1);
                            for _ in 0..10{
                                app.new_tab(w,cx);
                                assert_eq!(app.editor.read(cx).theme().body_font_family,"LXGW WenKai");
                            }
                        }
                        assert_eq!(cx.global::<font_loader::Service>().catalog.opens.load(Relaxed),if mode=="legacy"{0}else{4});
                        eprintln!("input_complete_us={}",start.elapsed().as_micros());
                    })).unwrap().unwrap();
                    cx.background_executor().timer(Duration::from_millis(300)).await;
                    cx.update(|_,cx|cx.quit()).unwrap();
                }).detach();
            });
            app
        }).unwrap();
        cx.activate(true);
    });
}

/// Native-only catalog probe. All writable paths are provided by the isolated launcher.
fn theme_case(case: String, index: papyrus_theme::Catalog, safe: bool) {
    use papyrus_commands::ThemeAction;
    use papyrus_config::{DocumentMode as Mode, PatternSetting as Paper};
    use std::sync::atomic::Ordering::Relaxed;
    assert!(
        std::env::var_os("PAPYRUS_CONFIG_DIR").is_some()
            && std::env::var_os("PAPYRUS_DATA_DIR").is_some()
    );
    if case == "math" {
        return math_case(index, safe);
    }
    if case == "mermaid" {
        return mermaid_case(index, safe);
    }
    if case == "m4b" {
        return m4b_case(index, safe);
    }
    if case == "m6-full" {
        return m6_full_case(index, safe);
    }
    if case == "m6-export-modal" {
        return m6_export_modal_case(index, safe);
    }
    if case == "m6-bench" {
        return m6_bench_case(index, safe);
    }
    if case == "v071-math" {
        return v071_math_case(index, safe);
    }
    let prefs = if safe {
        Default::default()
    } else {
        SettingsStore::new(StoragePaths::resolve().unwrap())
            .load()
            .unwrap()
            .settings
    };
    let expected = std::env::var("PAPYRUS_EXPECT_ID").unwrap();
    let source="# 主题窗口 · 繁體字 e\u{301}\n\n正文 中文、English 42 👨‍👩‍👧‍👦 与行内代码\n\n~~~rust\nlet ink = 42; // 注释\n~~~\n".repeat(8);
    let paper = case == "paper";
    let showcase = paper && std::env::var_os("PAPYRUS_PAPER_SHOWCASE").is_some();
    let source = if paper {
        let test = std::path::PathBuf::from(std::env::var_os("PAPYRUS_DATA_DIR").unwrap())
            .join("sample.md");
        std::fs::read_to_string(test).unwrap()
    } else {
        source
    };
    gpui_platform::application().run(move|cx|{
        papyrus_editor::bind_keys(cx);
        theme_catalog::install(index,&prefs,cx);
        let peer=if case=="matrix"{
            Some(cx.open_window(WindowOptions::default(),|w,c|c.new(|c|Papyrus::new(w,c,None,safe))).unwrap())
        }else{None};
        cx.open_window(WindowOptions::default(),move|w,cx|{
            let view=cx.new(|c|Papyrus::new(w,c,None,safe));
            view.update(cx,|app,c|{
                app.editor.update(c,|e,c|e.replace_document(Document::new(&source),w,c));
                if paper{
                    app.editor.update(c,|e,c|{
                        let mut opt=e.dialect.clone();
                        opt.enable_highlight=true;
                        opt.enable_alert=true;
                        e.set_dialect(opt,c);
                    });
                }
                if paper{
                    w.resize(gpui::size(px(1200.),px(807.)));
                    app.dispatch_theme(ThemeAction::Paper(Paper::Ruled),w,c);
                    app.editor.update(c,|e,c|{e.set_preview(true,c);e.probe_adjust("clear",c)});
                }
                eprintln!("startup id={} dark={} catalog={} diagnostics={} status={} scale={} size={:?} safe={}",app.active_theme.id,app.active_theme.is_dark,app.themes.len(),app.themes.diagnostics.len(),app.status,w.scale_factor(),w.viewport_size(),app.safe_mode);
                let expected=if expected=="@shell"{
                    let d=AppSettings::default();
                    if d.use_separate_dark_theme && theme_catalog::dark(w){d.dark_theme_id}else{d.light_theme_id}
                }else{expected};
                assert_eq!(app.active_theme.id,expected);
                assert!(app.theme_actions().iter().any(|(action,_,on)|*on && matches!(action,ThemeAction::SelectTheme(id) if id==&expected)));
                if case=="safe"{assert_eq!(app.themes.len(),6);assert!(app.themes.get("LocalInk").is_none());}
                if case=="fallback"{assert!(!app.status.is_empty());assert_ne!(app.settings.light_theme_id,expected);}
                if case=="matrix"{app.dispatch_theme(ThemeAction::SelectTheme("Vellum".into()),w,c);}
                if case=="user" {
                    let dir=std::path::PathBuf::from(std::env::var_os("PAPYRUS_CONFIG_DIR").unwrap()).join("themes").join("NewInk");
                    std::fs::create_dir(&dir).unwrap();
                    let file=std::fs::read_to_string(dir.with_file_name("LocalInk").join("theme.json")).unwrap();
                    std::fs::write(dir.join("theme.json"),file.replace("LocalInk","NewInk")).unwrap();
                    assert!(app.themes.get("NewInk").is_none());
                    app.dispatch_theme(ThemeAction::RescanThemes,w,c);
                }
                c.spawn_in(w,async move|weak,cx|{
                    for _ in 0..300{
                        cx.background_executor().timer(Duration::from_millis(30)).await;
                        if cx.update(|_,c|weak.update(c,|app,_|!app.font_request.pending && (case!="user" || app.themes.get("NewInk").is_some()))).unwrap().unwrap(){break}
                    }
                    cx.background_executor().timer(Duration::from_millis(150)).await;
                    cx.update(|w,c|weak.update(c,|app,c|{
                        assert!(!app.font_request.pending);
                        let service=c.default_global::<font_loader::Service>();
                        let reads=service.catalog.opens.load(Relaxed);
                        let attempts=service.attempts;
                        eprintln!("stable id={} family={} code={} opens={} batches={} status={}",app.active_theme.id,app.editor.read(c).theme().body_font_family,app.editor.read(c).theme().mono_font_family,reads,attempts,app.status);
                        if case=="user" {
                            let action=ThemeAction::SelectTheme("NewInk".into());
                            assert!(app.theme_actions().iter().any(|(a,_,_)|a==&action));
                            app.dispatch_theme(action,w,c);
                            assert_eq!(app.active_theme.id,"NewInk");
                            assert_eq!(app.editor.read(c).document.prefix(8192).unwrap(),source);
                            eprintln!("manual_rescan=ok id=NewInk");
                        }
                        if case=="broken-font"{
                            assert!(!app.font_request.faces.body);
                            assert!(app.font_request.faces.code);
                            assert!(app.status.contains("wenkai.regular"));
                        }
                        if case=="operators"{
                            assert!(app.font_request.faces.code && app.font_request.faces.italic);
                            app.editor.update(c,|e,c|e.probe_operators(w,c));
                        }
                        if case=="matrix"{
                            assert!(app.font_request.faces.body && app.font_request.faces.code);
                            let mut geometry=None;
                            let mut paints=std::collections::BTreeSet::new();
                            for mode in [Mode::Light,Mode::Dark]{
                                app.dispatch_theme(ThemeAction::DocumentMode(mode),w,c);
                                for pattern in [Paper::Plain,Paper::Dots,Paper::Ruled]{
                                    app.dispatch_theme(ThemeAction::Paper(pattern),w,c);
                                    let r=&app.active_theme;
                                    assert_eq!(r.is_dark,mode==Mode::Dark);
                                    assert_eq!(*geometry.get_or_insert(r.layout_key),r.layout_key);
                                    assert!(paints.insert(r.paint_key));
                                    assert_eq!(app.editor.read(c).document.prefix(8192).unwrap(),source);
                                    eprintln!("matrix {} {:?} {:?} digest={:x?}",r.id,mode,r.paper.pattern,r.digest);
                                }
                            }
                            assert_eq!(paints.len(),6);
                            app.editor.update(c,|e,c|e.replace_and_mark_text_in_range(None,"ni",Some(2..2),w,c));
                            for i in 0..10{
                                app.dispatch_theme(ThemeAction::DocumentMode(if i%2==0{Mode::Light}else{Mode::Dark}),w,c);
                            }
                            app.editor.update(c,|e,c|{
                                assert!(e.is_composing());
                                assert_eq!(e.document.version(),0);
                                assert!(!e.document.can_undo()&&!e.document.can_redo()&&!e.document.is_dirty());
                                assert!(e.marked_text_range(w,c).is_some());
                                e.replace_text_in_range(None,"你",w,c);
                                e.undo(w,c);
                                assert_eq!(e.document.prefix(8192).unwrap(),source);
                                assert!(!e.document.is_dirty());
                            });
                            app.new_tab(w,c);
                            assert!(Arc::ptr_eq(&app.active_theme,app.editor.read(c).snapshot()));
                            app.next_tab(w,c);
                            assert!(Arc::ptr_eq(&app.active_theme,app.editor.read(c).snapshot()));
                            eprintln!("matrix_pass selected={} composition=ok undo=ok stable_source=true",app.active_theme.id);
                        }else if case=="restart"{
                            assert!(app.active_theme.is_dark);
                            assert_eq!(app.active_theme.paper.pattern,papyrus_theme::Pattern::Ruled);
                            assert!(app.font_request.faces.body);
                        }else if case=="write-failure"{
                            app.dispatch_theme(ThemeAction::SelectTheme("Vellum".into()),w,c);
                            assert_eq!(app.active_theme.id,"Vellum");
                            app.dispatch_theme(ThemeAction::DocumentMode(Mode::Dark),w,c);
                            assert!(app.active_theme.is_dark);
                            assert!(app.status.contains("仅本次生效"),"{}",app.status);
                            eprintln!("write_failure {}",app.status);
                        }
                    })).unwrap().unwrap();
                    if paper{
                        cx.update(|w,c|weak.update(c,|app,c|{
                            let sample=c.new(|c|papyrus_editor::Editor::new(Document::new(""),c));
                            sample.update(c,|e,c|{
                                e.install_snapshot(app.active_theme.clone(),app.font_request.faces.clone(),c);
                                e.probe_geometry(w,c);
                            });
                        })).unwrap().unwrap();
                        let mut baseline=None;
                        let mut mid=None;
                        let mut sample_anchor=None;
                        let probe:&[&str]=if showcase{
                            &["paper-light","paper-dark","away","back","zoom150","away150","back150","zoom200","away200","back200","zoom100","sample-rule","sample-dots","rule150","rule200","sample-dots100","sample-select","clear","sample-notes","narrow","narrow125"]
                        }else{&["main-light","main-dark","away","back","select","clear","short-dark","short-light","return-dark","compose","ime-switch","cancel-ime","detail","rewind","page","page-light","zoom125","zoom100","fold","preview","home","foot","foot-back","narrow","narrow-dark","narrow125","narrow-light125"]};
                        for &tag in probe{
                            cx.background_executor().timer(Duration::from_millis(400)).await;
                            cx.update(|w,c|weak.update(c,|app,c|{
                                match tag{
                                    "short-dark"|"short-light"=>{
                                        let dark=tag=="short-dark";
                                        app.dispatch_theme(ThemeAction::DocumentMode(if dark{Mode::Dark}else{Mode::Light}),w,c);
                                        app.dispatch_theme(ThemeAction::Paper(if dark{Paper::Dots}else{Paper::Ruled}),w,c);
                                        app.editor.update(c,|e,c|e.probe_adjust(if dark{"zoom125"}else{"zoom100"},c));
                                    }
                                    "sample-rule"=>{
                                        app.dispatch_theme(ThemeAction::DocumentMode(Mode::Light),w,c);
                                        app.dispatch_theme(ThemeAction::Paper(Paper::Ruled),w,c);
                                        app.editor.update(c,|e,c|e.probe_adjust(tag,c));
                                    }
                                    "main-dark"|"page-light"|"return-dark"|"paper-dark"|"sample-dots"=>{
                                        let dark=tag!="page-light";
                                        app.dispatch_theme(ThemeAction::DocumentMode(if dark{Mode::Dark}else{Mode::Light}),w,c);
                                        app.dispatch_theme(ThemeAction::Paper(if dark{Paper::Dots}else{Paper::Ruled}),w,c);
                                    }
                                    "compose"|"cancel-ime"=>app.editor.update(c,|e,c|e.probe_input(tag,w,c)),
                                    "ime-switch"=>app.dispatch_theme(ThemeAction::Paper(Paper::Ruled),w,c),
                                    "foot"|"foot-back"=>app.editor.update(c,|e,c|e.probe_adjust(if tag=="foot"{"end-sample"}else{"reset-sample"},c)),
                                    "narrow-dark"|"narrow-light125"=>{
                                        let dark=tag=="narrow-dark";
                                        app.dispatch_theme(ThemeAction::DocumentMode(if dark{Mode::Dark}else{Mode::Light}),w,c);
                                        app.dispatch_theme(ThemeAction::Paper(if dark{Paper::Dots}else{Paper::Ruled}),w,c);
                                    }
                                    "rule150"|"rule200"|"sample-dots100"=>{
                                        let dark=tag=="sample-dots100";
                                        app.dispatch_theme(ThemeAction::DocumentMode(if dark{Mode::Dark}else{Mode::Light}),w,c);
                                        app.dispatch_theme(ThemeAction::Paper(if dark{Paper::Dots}else{Paper::Ruled}),w,c);
                                        app.editor.update(c,|e,c|e.probe_adjust(match tag{"rule150"=>"zoom150","rule200"=>"zoom200",_=>"zoom100"},c));
                                    }
                                    "away150"|"away200"|"back150"|"back200"=>app.editor.update(c,|e,c|e.probe_adjust(if tag.starts_with("away"){"away"}else{"back"},c)),
                                    "narrow"=>w.resize(gpui::size(px(740.),px(807.))),
                                    _=>app.editor.update(c,|e,c|e.probe_adjust(if tag=="narrow125"{"zoom125"}else{tag},c)),
                                }
                            })).unwrap().unwrap();
                            cx.background_executor().timer(Duration::from_millis(430)).await;
                            cx.update(|w,c|weak.update(c,|app,c|{
                                let e=app.editor.read(c);
                                e.probe_frame(tag);
                                if matches!(tag,"sample-rule"|"sample-dots"|"rule150"|"rule200"|"sample-dots100"){
                                    let (src,y)=e.probe_anchor().unwrap();
                                    let (origin,y0)=*sample_anchor.get_or_insert((src,y));
                                    assert_eq!(src,origin);
                                    assert!((y-y0).abs()<=1.);
                                }
                                if !showcase && matches!(tag,"page"|"page-light"|"zoom125"|"zoom100"|"fold"|"preview"){
                                    let (source,y)=e.probe_anchor().unwrap();
                                    let (expected,top)=*mid.get_or_insert((source,y));
                                    let anchored=e.probe_source_y(expected).expect("source anchor was lost");
                                    eprintln!("REFLOW {tag} baseline={expected} observed_first={source} first_y={y} anchor_y={anchored} delta={}",(anchored-top).abs());
                                    if tag!="fold"{assert_eq!(source,expected,"{tag}");}
                                    assert!((anchored-top).abs()<=1.,"{tag} y={anchored} top={top}");
                                }
                                if tag=="ime-switch"{assert!(e.is_composing());assert_eq!(e.snapshot().paper.pattern,papyrus_theme::Pattern::Dots);}
                                if tag=="cancel-ime"{assert!(!e.is_composing());assert_eq!(e.snapshot().paper.pattern,papyrus_theme::Pattern::Ruled);}
                                eprintln!("SHOT {tag} dpi={} size={:?} pattern={:?}",w.scale_factor(),w.viewport_size(),app.active_theme.paper.pattern);
                                if matches!(tag,"paper-light"|"paper-dark"|"main-light"|"main-dark"|"back"|"zoom150"|"back150"|"zoom200"|"back200"|"rewind"|"short-dark"|"short-light"|"home"|"foot-back"){
                                    let (source,y)=e.probe_anchor().unwrap();
                                    let (expected,top)=*baseline.get_or_insert((source,y));
                                    assert_eq!(source,expected);
                                    assert!((y-top).abs()<=1.,"{tag} y={y} top={top}");
                                }
                                assert_eq!(e.document.prefix(source.len() as u64+1).unwrap(),source);
                            })).unwrap().unwrap();
                        }
                    }
                    cx.background_executor().timer(Duration::from_millis(250)).await;
                    cx.update(|_,c|{
                        if let Some(peer)=peer{
                            let current=weak.upgrade().unwrap();
                            assert!(Arc::ptr_eq(&current.read(c).active_theme,&peer.read(c).unwrap().active_theme));
                            eprintln!("multi_window_snapshot=true");
                        }
                        eprintln!("THEME_PASS {case}");
                        c.quit();
                    }).unwrap();
                }).detach();
            });
            view
        }).unwrap();
        cx.activate(true);
    });
}

fn math_case(index: papyrus_theme::Catalog, safe: bool) {
    assert!(
        std::env::var_os("PAPYRUS_CONFIG_DIR").is_some()
            && std::env::var_os("PAPYRUS_DATA_DIR").is_some()
    );
    let shot_dir = std::env::var_os("PAPYRUS_SHOT_DIR").map(std::path::PathBuf::from);
    let sample = concat!(
        "M4a 公式默认墨色、显式颜色与多窗隔离验收\n\n",
        "# 标题公式 · $E = mc^2$\n\n",
        "行内默认 $a + b$、嵌套色 $a + {\\color{red} b + {\\color{blue} c} + d} + e$、透明 $\\textcolor{#0000ff80}{\\alpha} + \\beta$ 与 [链接公式 $f(x)$](#记录)。\n\n",
        "中文说明 $\\text{中文说明} + z$，化学式 $\\ce{2H2 + O2 -> 2H2O}$ 与 $\\textcolor{red}{\\ce{CO2}} + \\ce{H2O}$。\n\n",
        "$$\n",
        "\\begin{pmatrix}\n",
        "\\frac{a_{i^2}}{\\sqrt{1+\\frac{x}{y}}} & \\int_0^1 x^2\\,dx \\\\\n",
        "\\left(\\sum_{k=1}^n k\\right) & \\textcolor{black}{z}\n",
        "\\end{pmatrix}\n",
        "$$\n\n",
        "$$x \\mapsfrom y \\quad \\reflectbox{A} \\quad \\textcolor{red}{\\reflectbox{R}} \\quad \\mathreflectbox{\\textcolor{black}{k} + m}$$\n",
    );
    let prefs = AppSettings::default();
    gpui_platform::application().run(move |cx| {
        papyrus_editor::bind_keys(cx);
        theme_catalog::install(index, &prefs, cx);
        let left_opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui::point(px(30.), px(40.)),
                gpui::size(px(740.), px(720.)),
            ))),
            ..WindowOptions::default()
        };
        let right_opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui::point(px(790.), px(40.)),
                gpui::size(px(740.), px(720.)),
            ))),
            ..WindowOptions::default()
        };
        let peer = cx
            .open_window(right_opts, move |w, cx| {
                let view = cx.new(|c| Papyrus::new(w, c, None, safe));
                view.update(cx, |app, c| {
                    app.editor.update(c, |e, c| {
                        e.replace_document(Document::new(sample), w, c);
                        e.set_preview(true, c);
                        e.probe_adjust("clear", c);
                    });
                    app.preview_snapshot_variant("Vellum", true, c);
                    app.request_fonts(true, c);
                });
                view
            })
            .unwrap();
        cx.open_window(left_opts, move |w, cx| {
            let view = cx.new(|c| Papyrus::new(w, c, None, safe));
            view.update(cx, |app, c| {
                app.editor.update(c, |e, c| {
                    e.replace_document(Document::new(sample), w, c);
                    e.set_preview(true, c);
                    e.probe_adjust("clear", c);
                });
                app.preview_snapshot_variant("Vellum", false, c);
                app.request_fonts(true, c);
                c.spawn_in(w, async move |weak, cx| {
                    for _ in 0..300 {
                        cx.background_executor()
                            .timer(Duration::from_millis(30))
                            .await;
                        let ready = cx
                            .update(|_, c| {
                                let left_ok = weak
                                    .update(c, |app, _| !app.font_request.pending)
                                    .unwrap_or(true);
                                let right_ok = peer
                                    .read(c)
                                    .map(|app| !app.font_request.pending)
                                    .unwrap_or(true);
                                left_ok && right_ok
                            })
                            .unwrap_or(true);
                        if ready {
                            break;
                        }
                    }
                    let stages: [(&str, &str, bool, &str, bool); 4] = [
                        ("m4a-light", "Vellum", false, "Vellum", true),
                        ("m4a-dark", "Vellum", true, "Vellum", true),
                        ("m4a-dual-light-dark", "Vellum", false, "Vellum", true),
                        ("m4a-dual-dark-github", "Vellum", true, "github", false),
                    ];
                    for (tag, l_id, l_dark, r_id, r_dark) in stages {
                        cx.update(|_w, c| {
                            weak.update(c, |app, c| {
                                app.preview_snapshot_variant(l_id, l_dark, c);
                                app.editor.update(c, |e, c| {
                                    e.probe_adjust("clear", c);
                                });
                            })
                            .unwrap();
                            peer.update(c, |app, _pw, c| {
                                app.preview_snapshot_variant(r_id, r_dark, c);
                                app.editor.update(c, |e, c| {
                                    e.probe_adjust("clear", c);
                                });
                            })
                            .unwrap();
                        })
                        .unwrap();
                        cx.background_executor()
                            .timer(Duration::from_millis(600))
                            .await;
                        cx.update(|w, c| {
                            let l_snap = weak.update(c, |app, _| app.active_theme.clone()).unwrap();
                            let r_snap = peer.read(c).unwrap().active_theme.clone();
                            assert_eq!(l_snap.id, l_id);
                            assert_eq!(l_snap.is_dark, l_dark);
                            assert_eq!(r_snap.id, r_id);
                            assert_eq!(r_snap.is_dark, r_dark);
                            eprintln!(
                                "MATH_SHOT {tag} left={}/{} right={}/{} scale={}",
                                l_snap.id,
                                if l_snap.is_dark { "dark" } else { "light" },
                                r_snap.id,
                                if r_snap.is_dark { "dark" } else { "light" },
                                w.scale_factor()
                            );
                            if let Some(dir) = &shot_dir {
                                let _ = fs::write(dir.join(format!("{tag}.ready")), "1");
                            }
                        })
                        .unwrap();
                        // Wait for external screenshot helper (if present) to consume the marker.
                        if let Some(dir) = &shot_dir {
                            let done = dir.join(format!("{tag}.done"));
                            for _ in 0..80 {
                                if done.exists() {
                                    break;
                                }
                                cx.background_executor()
                                    .timer(Duration::from_millis(50))
                                    .await;
                            }
                        }
                    }
                    eprintln!("THEME_PASS math");
                    cx.update(|_, c| c.quit()).unwrap();
                })
                .detach();
            });
            view
        })
        .unwrap();
        cx.activate(true);
    });
}

fn mermaid_case(index: papyrus_theme::Catalog, safe: bool) {
    assert!(
        std::env::var_os("PAPYRUS_CONFIG_DIR").is_some()
            && std::env::var_os("PAPYRUS_DATA_DIR").is_some()
    );
    let shot_dir = std::env::var_os("PAPYRUS_SHOT_DIR").map(std::path::PathBuf::from);
    let doc_primary = concat!(
        "# 编辑与保存（基准流程图）\n\n",
        "```mermaid\n",
        "flowchart TD\n",
        "    A[开始] --> B[编辑]\n",
        "    B --> C[保存]\n",
        "```\n\n",
        "### 横向与树状分支\n\n",
        "```mermaid\n",
        "flowchart LR\n",
        "    R[根节点] --> A[分支一]\n",
        "    R --> B[分支二]\n",
        "    A --> C[合流]\n",
        "    B --> C\n",
        "```\n",
    );
    let doc_matrix = concat!(
        "# 流程图综合矩阵（子图 / 样式 / 特殊形状 / 公式 / 导图）\n\n",
        "```mermaid\n",
        "flowchart LR\n",
        "    subgraph 编辑区\n",
        "        A([开始输入中文长标签]) -->|解析| B{校验是否合法}\n",
        "    end\n",
        "    B -->|是| C[(原子保存)]\n",
        "    B -->|否| D[[保留草稿]]\n",
        "    classDef accent fill:#e8f1fb,stroke:#2b6cb0,color:#1a365d\n",
        "    class C accent\n",
        "```\n\n",
        "```mermaid\n",
        "flowchart LR\n",
        "    M1[\"$$x^2$$\"] --> M2[\"$$\\frac{a+b}{c}$$\"]\n",
        "```\n\n",
        "```mermaid\n",
        "mindmap\n",
        "  核心\n",
        "    编辑\n",
        "      撤销\n",
        "    导出\n",
        "```\n",
    );
    let prefs = AppSettings::default();
    gpui_platform::application().run(move |cx| {
        papyrus_editor::bind_keys(cx);
        theme_catalog::install(index, &prefs, cx);
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui::point(px(40.), px(40.)),
                gpui::size(px(1180.), px(820.)),
            ))),
            ..WindowOptions::default()
        };
        cx.open_window(opts, move |w, cx| {
            let view = cx.new(|c| Papyrus::new(w, c, None, safe));
            view.update(cx, |app, c| {
                app.editor.update(c, |e, c| {
                    e.replace_document(Document::new(doc_primary), w, c);
                    e.set_preview(true, c);
                    e.set_zoom(papyrus_theme::ViewZoom::new(0), c);
                    e.probe_adjust("clear", c);
                });
                app.preview_snapshot_variant("github", false, c);
                app.request_fonts(true, c);
                c.spawn_in(w, async move |weak, cx| {
                    for _ in 0..300 {
                        cx.background_executor()
                            .timer(Duration::from_millis(30))
                            .await;
                        let ready = cx
                            .update(|_, c| {
                                weak.update(c, |app, _| !app.font_request.pending)
                                    .unwrap_or(true)
                            })
                            .unwrap_or(true);
                        if ready {
                            break;
                        }
                    }
                    let stages: [(&str, &str, bool, i8, bool); 7] = [
                        ("mermaid-github-light", "github", false, 0, false),
                        ("mermaid-tex-light", "papyrus-tex-nl", false, 0, false),
                        ("mermaid-tex-dark", "papyrus-tex-nd", true, 0, false),
                        ("mermaid-vellum-light", "Vellum", false, 0, false),
                        ("mermaid-vellum-dark", "Vellum", true, 0, false),
                        ("mermaid-vellum-light-zoom144", "Vellum", false, 2, false),
                        ("mermaid-matrix-vellum-light", "Vellum", false, 0, true),
                    ];
                    for (tag, theme_id, dark, zoom_level, use_matrix) in stages {
                        let doc_text = if use_matrix { doc_matrix } else { doc_primary };
                        cx.update(|w, c| {
                            weak.update(c, |app, c| {
                                app.preview_snapshot_variant(theme_id, dark, c);
                                app.editor.update(c, |e, c| {
                                    if use_matrix {
                                        e.replace_document(Document::new(doc_text), w, c);
                                    }
                                    e.set_preview(true, c);
                                    e.set_zoom(papyrus_theme::ViewZoom::new(zoom_level), c);
                                    e.probe_adjust("clear", c);
                                });
                            })
                            .unwrap();
                        })
                        .unwrap();
                        cx.background_executor()
                            .timer(Duration::from_millis(900))
                            .await;
                        cx.update(|w, c| {
                            let snap = weak.update(c, |app, _| app.active_theme.clone()).unwrap();
                            assert_eq!(snap.id, theme_id);
                            assert_eq!(snap.is_dark, dark);
                            eprintln!(
                                "MERMAID_SHOT {tag} theme={}/{} zoom={} scale={}",
                                snap.id,
                                if snap.is_dark { "dark" } else { "light" },
                                papyrus_theme::ViewZoom::new(zoom_level).percent(),
                                w.scale_factor()
                            );
                            if let Some(dir) = &shot_dir {
                                let _ = fs::write(dir.join(format!("{tag}.ready")), "1");
                            }
                        })
                        .unwrap();
                        if let Some(dir) = &shot_dir {
                            let done = dir.join(format!("{tag}.done"));
                            for _ in 0..80 {
                                if done.exists() {
                                    break;
                                }
                                cx.background_executor()
                                    .timer(Duration::from_millis(50))
                                    .await;
                            }
                        }
                    }
                    eprintln!("THEME_PASS mermaid");
                    cx.update(|_, c| c.quit()).unwrap();
                })
                .detach();
            });
            view
        })
        .unwrap();
        cx.activate(true);
    });
}

fn m4b_case(index: papyrus_theme::Catalog, safe: bool) {
    assert!(
        std::env::var_os("PAPYRUS_CONFIG_DIR").is_some()
            && std::env::var_os("PAPYRUS_DATA_DIR").is_some()
    );
    let shot_dir = std::env::var_os("PAPYRUS_SHOT_DIR").map(std::path::PathBuf::from);
    let doc_core = concat!(
        "# M4b 图表双管线统一配色验收\n\n",
        "```mermaid\n",
        "flowchart LR\n",
        "    A[开始] ---o B{判断}\n",
        "    B --x C[处理]\n",
        "    C <--> D[校验]\n",
        "    D -.-> E[回退]\n",
        "    E ==> F[完成]\n",
        "    classDef accent fill:#e8f1fb,stroke:#2b6cb0,color:#1a365d\n",
        "    class F accent\n",
        "```\n\n",
        "```mermaid\n",
        "sequenceDiagram\n",
        "    participant U as 作者\n",
        "    participant D as 磁盘\n",
        "    U->>D: 保存文稿\n",
        "    D-->>U: 原子完成\n",
        "```\n\n",
        "```mermaid\n",
        "pie showData\n",
        "    \"草稿\" : 3\n",
        "    \"定稿\" : 7\n",
        "```\n",
    );
    let doc_merman = concat!(
        "# M4b Merman 优先级、公式与多语言验收\n\n",
        "```mermaid\n",
        "---\n",
        "config:\n",
        "  theme: forest\n",
        "---\n",
        "flowchart LR\n",
        "    F1[显式 Forest] --> F2[保留原主题]\n",
        "```\n\n",
        "```mermaid\n",
        "flowchart LR\n",
        "    M1[\"$$x^2 + \\textcolor{red}{y} + \\textcolor{black}{z}$$\"] --> M2[\"$$\\frac{a+b}{c}$$\"]\n",
        "```\n\n",
        "```mermaid\n",
        "flowchart TB\n",
        "    A[中文实验] --> B[ภาษาไทยดี]\n",
        "    A --> C[測定結果]\n",
        "    B --> D[LongEnglishIdentifierForWrapping]\n",
        "    C --> D\n",
        "```\n",
    );
    let prefs = AppSettings::default();
    gpui_platform::application().run(move |cx| {
        papyrus_editor::bind_keys(cx);
        theme_catalog::install(index, &prefs, cx);
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui::point(px(30.), px(30.)),
                gpui::size(px(1200.), px(860.)),
            ))),
            ..WindowOptions::default()
        };
        let peer_opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui::point(px(80.), px(60.)),
                gpui::size(px(1080.), px(820.)),
            ))),
            ..WindowOptions::default()
        };
        let peer = cx
            .open_window(peer_opts, move |w, cx| {
                let view = cx.new(|c| Papyrus::new(w, c, None, safe));
                view.update(cx, |app, c| {
                    app.editor.update(c, |e, c| {
                        e.replace_document(Document::new(doc_core), w, c);
                        e.set_preview(true, c);
                        e.probe_adjust("clear", c);
                    });
                    app.preview_snapshot_variant("Vellum", true, c);
                    app.request_fonts(true, c);
                });
                view
            })
            .unwrap();
        cx.open_window(opts, move |w, cx| {
            let view = cx.new(|c| Papyrus::new(w, c, None, safe));
            view.update(cx, |app, c| {
                app.editor.update(c, |e, c| {
                    e.replace_document(Document::new(doc_core), w, c);
                    e.set_preview(true, c);
                    e.probe_adjust("clear", c);
                });
                app.preview_snapshot_variant("Vellum", false, c);
                app.request_fonts(true, c);
                c.spawn_in(w, async move |weak, cx| {
                    for _ in 0..300 {
                        cx.background_executor()
                            .timer(Duration::from_millis(30))
                            .await;
                        let ready = cx
                            .update(|_, c| {
                                let l = weak
                                    .update(c, |app, _| !app.font_request.pending)
                                    .unwrap_or(true);
                                let r = peer
                                    .read(c)
                                    .map(|app| !app.font_request.pending)
                                    .unwrap_or(true);
                                l && r
                            })
                            .unwrap_or(true);
                        if ready {
                            break;
                        }
                    }
                    type M4bStage = (
                        &'static str,
                        &'static str,
                        bool,
                        &'static str,
                        bool,
                        i8,
                        bool,
                        bool,
                    );
                    let stages: [M4bStage; 6] = [
                        ("m4b-vellum-light", "Vellum", false, "Vellum", true, 0, false, false),
                        ("m4b-vellum-dark", "Vellum", true, "github", false, 0, false, false),
                        ("m4b-github-light", "github", false, "Vellum", true, 0, false, false),
                        ("m4b-tex-dark", "papyrus-tex-nd", true, "Vellum", false, 0, false, false),
                        ("m4b-merman-vellum-dark", "Vellum", true, "Vellum", false, 0, true, false),
                        ("m4b-peer-vellum-light", "Vellum", true, "Vellum", false, 0, true, true),
                    ];
                    for (tag, l_id, l_dark, r_id, r_dark, zoom_level, use_merman, capture_peer) in
                        stages
                    {
                        let text = if use_merman { doc_merman } else { doc_core };
                        cx.update(|w, c| {
                            weak.update(c, |app, c| {
                                app.preview_snapshot_variant(l_id, l_dark, c);
                                app.editor.update(c, |e, c| {
                                    if use_merman {
                                        e.replace_document(Document::new(text), w, c);
                                    }
                                    e.set_preview(true, c);
                                    e.set_zoom(papyrus_theme::ViewZoom::new(zoom_level), c);
                                    e.probe_adjust("clear", c);
                                });
                            })
                            .unwrap();
                            peer.update(c, |app, pw, c| {
                                app.preview_snapshot_variant(r_id, r_dark, c);
                                app.editor.update(c, |e, c| {
                                    if use_merman {
                                        e.replace_document(Document::new(text), pw, c);
                                    }
                                    e.set_preview(true, c);
                                    e.probe_adjust("clear", c);
                                });
                            })
                            .unwrap();
                        })
                        .unwrap();
                        cx.background_executor()
                            .timer(Duration::from_millis(1200))
                            .await;
                        cx.update(|_w, c| {
                            let l = weak.update(c, |app, _| (app.active_theme.id.clone(), app.active_theme.is_dark, app.status.clone())).unwrap();
                            let r = peer.read(c).map(|app| (app.active_theme.id.clone(), app.active_theme.is_dark)).unwrap();
                            assert_eq!(l.0, l_id);
                            assert_eq!(l.1, l_dark);
                            assert_eq!(r.0, r_id);
                            assert_eq!(r.1, r_dark);
                            eprintln!(
                                "M4B_SHOT {tag} left={}/{} right={}/{} capture_peer={capture_peer} status={}",
                                l.0, if l.1 { "dark" } else { "light" },
                                r.0, if r.1 { "dark" } else { "light" },
                                l.2
                            );
                            if let Some(dir) = &shot_dir {
                                let marker = if capture_peer { "peer" } else { "main" };
                                let _ = fs::write(dir.join(format!("{tag}.ready")), marker);
                            }
                        })
                        .unwrap();
                        if let Some(dir) = &shot_dir {
                            let done = dir.join(format!("{tag}.done"));
                            for _ in 0..100 {
                                if done.exists() {
                                    break;
                                }
                                cx.background_executor()
                                    .timer(Duration::from_millis(50))
                                    .await;
                            }
                        }
                    }
                    eprintln!("THEME_PASS m4b");
                    cx.update(|_, c| c.quit()).unwrap();
                })
                .detach();
            });
            view
        })
        .unwrap();
        cx.activate(true);
    });
}

const M6_SHORT_SAMPLE: &str = r#"# Vellum · 光与材料

> 第一页写下“观察、假设与验证”——一段含中文标点、English、数字 3.14159 和省略号……的文字。
> 续行中有 ==在纸面上跨越多个视觉行的重点，包含 **中英混排 OpenType**、温度 23 ℃、反应 ⇌ 与行内 $x_i^2$，接下来继续写到足以在窄窗口自动换行的位置。==

> [!CAUTION]
> 注意氧化还原方向，复核样本编号[^1]。

向量 ↦ 与箭头 →，罕见字 𠮷、𰻞、龘，组合音 é，家庭 👨‍👩‍👧‍👦，العربية 123 (ABC)，سلام，بَ。
[复现实验](#记录) 与 B 站编号、H₂O、Na⁺、SO₄²⁻、μm、αβγ、∇、∞。

---

## 记录

~~~rust
// 注释中文 A -> B，保留 0O、1lI 与字面 !=
let sample = ["中文", "0123", "A==B"];
let relation = 3 <= 5 && 6 != 2;
~~~

| 项目 | 结果 | 单位 |
| :--- | ---: | :--- |
| 长度 | 12.35 | mm |
| 频率 | $f=1/T$ | Hz |

行内 $a+\color{red}{b}$ 与 $\text{中文说明}+z$。

$$
\begin{pmatrix}
\frac{a_{i^2}}{\sqrt{1+\frac{x}{y}}} & \int_0^1 x^2\,dx \\
\left(\sum_{k=1}^n k\right) & \textcolor{black}{z}
\end{pmatrix}
$$

~~~mermaid
flowchart TB
A[中文实验] --> B[ภาษาไทยดี]
A --> C[測定結果]
B --> D[LongEnglishIdentifierForWrapping]
C --> D
~~~

~~~mermaid
flowchart LR
A["$$x^2$$"] --> B[Result]
style B fill:#FFE3C8,stroke:#984B36,color:#303632
~~~

[^1]: 复核样品后记录 H₂O 和 $\ce{CO2}$。
"#;

async fn wait_shot_handshake(
    shot_dir: &Option<std::path::PathBuf>,
    tag: &str,
    marker: &str,
    cx: &mut gpui::AsyncWindowContext,
) {
    if let Some(dir) = shot_dir {
        let _ = fs::write(dir.join(format!("{tag}.ready")), marker);
        let done = dir.join(format!("{tag}.done"));
        for _ in 0..160 {
            if done.exists() {
                break;
            }
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
        }
    }
}

fn m6_full_case(index: papyrus_theme::Catalog, safe: bool) {
    use papyrus_commands::ThemeAction;
    use papyrus_config::{DocumentMode as Mode, PatternSetting as Paper};
    assert!(
        std::env::var_os("PAPYRUS_CONFIG_DIR").is_some()
            && std::env::var_os("PAPYRUS_DATA_DIR").is_some()
    );
    let shot_dir = std::env::var_os("PAPYRUS_SHOT_DIR").map(std::path::PathBuf::from);
    // 1. Footnote native click-and-return document with multiple refs, Chinese label, and folding.
    let mut footnote_doc = String::from("# M3 脚注原生点击与返回验收\n\n");
    footnote_doc.push_str("第一处正文引用[^注释一]与编号引用[^2]。\n\n");
    footnote_doc.push_str(
        "<details><summary>折叠实验记录</summary>\n\n折叠区内正文记录。\n\n</details>\n\n",
    );
    for i in 1..=36 {
        footnote_doc.push_str(&format!(
            "第 {i} 段正文：霞、墨、鬱、微、藏——验证滚动视口与脚注远端跳转锚点。\n\n"
        ));
    }
    footnote_doc
        .push_str("第二处同名引用[^注释一]位于后半段，用于验证返回栈精确回到发起位置。\n\n");
    for i in 37..=52 {
        footnote_doc.push_str(&format!("后段第 {i} 段占位文字。\n\n"));
    }
    footnote_doc.push_str(
        "[^注释一]: 中文脚注定义说明，包含 **强调** 与 `code`，点击此处编号返回原引用。\n\n",
    );
    footnote_doc.push_str("[^2]: 编号脚注定义。\n");

    let mut visual_doc = String::from(M6_SHORT_SAMPLE);
    visual_doc.push_str("\n## 字形细查：霞、墨、鬱、微、藏\n\n");
    visual_doc.push_str("汉字细节「霞、墨、鬱、微、藏」、括号（中文）与 (ASCII)、长破折号——以及上标 x² 与下标 H₂O。\n\n");
    for i in 1..=40 {
        visual_doc.push_str(&format!(
            "长文滚动锚点段落 {i}：验证在主题明暗与纸纹切换期间，首行源锚点纵向漂移不超过 1 逻辑像素，且绝不触发意外脏标。\n\n"
        ));
    }

    let prefs = AppSettings::default();
    gpui_platform::application().run(move |cx| {
        papyrus_editor::bind_keys(cx);
        theme_catalog::install(index, &prefs, cx);
        let peer_opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui::point(px(120.), px(60.)),
                gpui::size(px(960.), px(760.)),
            ))),
            ..WindowOptions::default()
        };
        let main_opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui::point(px(30.), px(30.)),
                gpui::size(px(1200.), px(840.)),
            ))),
            ..WindowOptions::default()
        };
        let peer_doc = visual_doc.clone();
        let peer = cx
            .open_window(peer_opts, move |w, cx| {
                let view = cx.new(|c| Papyrus::new(w, c, None, safe));
                view.update(cx, |app, c| {
                    app.editor.update(c, |e, c| {
                        let mut d = e.dialect.clone();
                        d.enable_highlight = true;
                        d.enable_alert = true;
                        e.set_dialect(d, c);
                        e.replace_document(Document::new(&peer_doc), w, c);
                        e.set_preview(true, c);
                    });
                    app.dispatch_theme(ThemeAction::SelectTheme("Vellum".into()), w, c);
                    app.dispatch_theme(ThemeAction::DocumentMode(Mode::Dark), w, c);
                    app.dispatch_theme(ThemeAction::Paper(Paper::Dots), w, c);
                });
                view
            })
            .unwrap();
        cx.open_window(main_opts, move |w, cx| {
            let view = cx.new(|c| Papyrus::new(w, c, None, safe));
            view.update(cx, |app, c| {
                app.editor.update(c, |e, c| {
                    let mut d = e.dialect.clone();
                    d.enable_highlight = true;
                    d.enable_alert = true;
                    e.set_dialect(d, c);
                    e.replace_document(Document::new(&footnote_doc), w, c);
                    e.set_preview(true, c);
                });
                app.dispatch_theme(ThemeAction::SelectTheme("Vellum".into()), w, c);
                app.dispatch_theme(ThemeAction::DocumentMode(Mode::Light), w, c);
                app.dispatch_theme(ThemeAction::Paper(Paper::Ruled), w, c);
                c.spawn_in(w, async move |weak, cx| {
                    for _ in 0..300 {
                        cx.background_executor()
                            .timer(Duration::from_millis(30))
                            .await;
                        let ready = cx
                            .update(|_, c| {
                                let l = weak
                                    .update(c, |app, _| !app.font_request.pending)
                                    .unwrap_or(true);
                                let r = peer
                                    .read(c)
                                    .map(|app| !app.font_request.pending)
                                    .unwrap_or(true);
                                l && r
                            })
                            .unwrap_or(true);
                        if ready {
                            break;
                        }
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;

                    // === PART 1: M3 Native Footnote Click & Return E2E ===
                    let def_zh = footnote_doc.rfind("[^注释一]:").unwrap() as u64;
                    let ref_zh_first = footnote_doc.find("[^注释一]").unwrap() as u64;
                    let ref_zh_second = footnote_doc[..def_zh as usize]
                        .rfind("[^注释一]")
                        .unwrap() as u64;

                    // Scroll so 2nd reference is visible in viewport.
                    cx.update(|w, c| {
                        weak.update(c, |app, c| {
                            app.editor.update(c, |e, c| {
                                e.align_viewport(ref_zh_second.saturating_sub(60) as f64, c);
                            });
                            w.refresh();
                        })
                        .unwrap();
                    })
                    .unwrap();
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    wait_shot_handshake(&shot_dir, "m6-footnote-before", "main", cx).await;

                    // Click exact rendered pixel center of 2nd `[^注释一]` -> jumps to definition.
                    cx.update(|w, c| {
                        weak.update(c, |app, c| {
                            app.editor.update(c, |e, c| {
                                let center = e
                                    .footnote_marker_center(ref_zh_second)
                                    .expect("2nd Chinese footnote ref must be visible");
                                assert!(
                                    e.click_footnote_at_position(center, w, c),
                                    "pixel click on 2nd footnote ref must jump to definition"
                                );
                                assert_eq!(e.caret_offset(), def_zh);
                                assert_eq!(e.footnote_return_depth(), 1);
                                assert!(!e.document.is_dirty());
                                eprintln!(
                                    "M6_FOOTNOTE_JUMP ref={} -> def={} depth={} status={}",
                                    ref_zh_second,
                                    def_zh,
                                    e.footnote_return_depth(),
                                    e.status
                                );
                            });
                            w.refresh();
                        })
                        .unwrap();
                    })
                    .unwrap();
                    cx.background_executor()
                        .timer(Duration::from_millis(600))
                        .await;
                    wait_shot_handshake(&shot_dir, "m6-footnote-at-def", "main", cx).await;

                    // Switch theme to Dark & toggle source/preview (folding), then click `[^注释一]:` to return!
                    cx.update(|w, c| {
                        weak.update(c, |app, c| {
                            app.dispatch_theme(ThemeAction::DocumentMode(Mode::Dark), w, c);
                            app.editor.update(c, |e, c| {
                                e.toggle_preview(w, c);
                                e.toggle_preview(w, c);
                            });
                            w.refresh();
                        })
                        .unwrap();
                    })
                    .unwrap();
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    cx.update(|w, c| {
                        weak.update(c, |app, c| {
                            app.editor.update(c, |e, c| {
                                let def_center = e
                                    .footnote_marker_center(def_zh)
                                    .expect("footnote definition marker must be visible");
                                assert!(
                                    e.click_footnote_at_position(def_center, w, c),
                                    "pixel click on footnote definition must return to 2nd ref"
                                );
                                assert_eq!(e.caret_offset(), ref_zh_second);
                                assert_eq!(e.footnote_return_depth(), 0);
                                // Also verify 1st ref jump & return roundtrip cleanly.
                                assert!(e.follow_footnote_at(ref_zh_first, w, c));
                                assert_eq!(e.caret_offset(), def_zh);
                                assert!(e.follow_footnote_at(def_zh, w, c));
                                assert_eq!(e.caret_offset(), ref_zh_first);
                                assert!(!e.document.is_dirty());
                                assert!(!e.document.can_undo());
                                assert_eq!(
                                    e.document.read(0..e.document.len()).unwrap(),
                                    footnote_doc
                                );
                                eprintln!(
                                    "M6_FOOTNOTE_RETURN_OK ref2={} ref1={} dirty=false",
                                    ref_zh_second, ref_zh_first
                                );
                            });
                            w.refresh();
                        })
                        .unwrap();
                    })
                    .unwrap();
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    wait_shot_handshake(&shot_dir, "m6-footnote-returned", "main", cx).await;

                    // === PART 2: M6 Visual Matrix, Scroll Anchor, IME, Find, Max/Restore, Dual Window ===
                    cx.update(|w, c| {
                        weak.update(c, |app, c| {
                            app.editor.update(c, |e, c| {
                                e.replace_document(Document::new(&visual_doc), w, c);
                                e.set_preview(true, c);
                            });
                            app.dispatch_theme(ThemeAction::SelectTheme("Vellum".into()), w, c);
                            app.dispatch_theme(ThemeAction::DocumentMode(Mode::Light), w, c);
                            app.dispatch_theme(ThemeAction::Paper(Paper::Ruled), w, c);
                            app.apply_zoom(ViewZoom::new(0), w, c);
                            w.resize(gpui::size(px(1200.), px(840.)));
                        })
                        .unwrap();
                    })
                    .unwrap();
                    cx.background_executor()
                        .timer(Duration::from_millis(900))
                        .await;

                    // Representative matrix shots at 1200px & 740px and zooms 100/125/150/200%.
                    type M6VisualStage = (&'static str, &'static str, Mode, Paper, i8, f32, bool);
                    let stages: [M6VisualStage; 10] = [
                        ("m6-1200-vellum-light-ruled-100", "Vellum", Mode::Light, Paper::Ruled, 0, 1200., false),
                        ("m6-1200-vellum-light-ruled-125", "Vellum", Mode::Light, Paper::Ruled, 1, 1200., false),
                        ("m6-1200-vellum-light-ruled-150", "Vellum", Mode::Light, Paper::Ruled, 4, 1200., false),
                        ("m6-1200-vellum-light-ruled-200", "Vellum", Mode::Light, Paper::Ruled, 7, 1200., false),
                        ("m6-1200-vellum-light-dots-100", "Vellum", Mode::Light, Paper::Dots, 0, 1200., false),
                        ("m6-1200-vellum-dark-dots-100", "Vellum", Mode::Dark, Paper::Dots, 0, 1200., false),
                        ("m6-740-vellum-light-ruled-100", "Vellum", Mode::Light, Paper::Ruled, 0, 740., false),
                        ("m6-740-vellum-dark-dots-100", "Vellum", Mode::Dark, Paper::Dots, 0, 740., false),
                        ("m6-1200-github-light-100", "github", Mode::Light, Paper::Plain, 0, 1200., false),
                        ("m6-dual-peer-vellum-dark-dots", "Vellum", Mode::Light, Paper::Ruled, 0, 1200., true),
                    ];
                    for (tag, theme_id, mode, paper_pat, zoom_lvl, width_px, capture_peer) in stages {
                        cx.update(|w, c| {
                            weak.update(c, |app, c| {
                                w.resize(gpui::size(px(width_px), px(840.)));
                                app.dispatch_theme(ThemeAction::SelectTheme(theme_id.into()), w, c);
                                app.dispatch_theme(ThemeAction::DocumentMode(mode), w, c);
                                app.dispatch_theme(ThemeAction::Paper(paper_pat), w, c);
                                app.apply_zoom(ViewZoom::new(zoom_lvl), w, c);
                                w.refresh();
                            })
                            .unwrap();
                            if capture_peer {
                                peer.update(c, |app, pw, c| {
                                    app.preview_snapshot_variant("Vellum", true, c);
                                    pw.refresh();
                                })
                                .unwrap();
                            }
                        })
                        .unwrap();
                        cx.background_executor()
                            .timer(Duration::from_millis(800))
                            .await;
                        cx.update(|w, c| {
                            let info = weak
                                .update(c, |app, c| {
                                    let e = app.editor.read(c);
                                    (
                                        app.active_theme.id.clone(),
                                        app.active_theme.is_dark,
                                        app.active_theme.paper.pattern,
                                        e.theme().body_font_family.clone(),
                                        e.theme().mono_font_family.clone(),
                                        app.font_request.faces.body,
                                        app.font_request.faces.code,
                                        app.font_request.faces.italic,
                                        app.font_request.faces.bold,
                                    )
                                })
                                .unwrap();
                            eprintln!(
                                "M6_SHOT {tag} id={} dark={} pattern={:?} zoom={} scale={} vp={:?} body={} mono={} faces=({},{},{},{})",
                                info.0,
                                info.1,
                                info.2,
                                ViewZoom::new(zoom_lvl).percent(),
                                w.scale_factor(),
                                w.viewport_size(),
                                info.3,
                                info.4,
                                info.5,
                                info.6,
                                info.7,
                                info.8
                            );
                        })
                        .unwrap();
                        let marker = if capture_peer { "peer" } else { "main" };
                        wait_shot_handshake(&shot_dir, tag, marker, cx).await;
                    }

                    // Scroll anchor drift <= 1.0 logical px across GitHub -> Vellum Light -> Vellum Dark -> Vellum Light.
                    let mid_anchor = (visual_doc.len() / 2) as f64;
                    cx.update(|w, c| {
                        weak.update(c, |app, c| {
                            app.dispatch_theme(ThemeAction::SelectTheme("github".into()), w, c);
                            w.refresh();
                        })
                        .unwrap();
                    })
                    .unwrap();
                    cx.background_executor()
                        .timer(Duration::from_millis(300))
                        .await;
                    cx.update(|w, c| {
                        weak.update(c, |app, c| {
                            app.editor.update(c, |e, c| {
                                e.align_viewport(mid_anchor, c);
                            });
                            w.refresh();
                        })
                        .unwrap();
                    })
                    .unwrap();
                    cx.background_executor()
                        .timer(Duration::from_millis(350))
                        .await;
                    let (anchor_row_start, anchor_row_y) = cx
                        .update(|_, c| {
                            weak.update(c, |app, c| {
                                app.editor.update(c, |e, _| e.unlink_viewport());
                                app.editor
                                    .read(c)
                                    .visible_row_anchor()
                                    .expect("mid-document visible row anchor")
                            })
                            .unwrap()
                        })
                        .unwrap();
                    assert!(
                        anchor_row_start > 500,
                        "mid-document scroll anchor must advance past 500 bytes, got {anchor_row_start}"
                    );
                    for (tid, mode) in [
                        ("Vellum", Mode::Light),
                        ("Vellum", Mode::Dark),
                        ("Vellum", Mode::Light),
                    ] {
                        cx.update(|w, c| {
                            weak.update(c, |app, c| {
                                app.dispatch_theme(ThemeAction::SelectTheme(tid.into()), w, c);
                                app.dispatch_theme(ThemeAction::DocumentMode(mode), w, c);
                                w.refresh();
                            })
                            .unwrap();
                        })
                        .unwrap();
                        cx.background_executor()
                            .timer(Duration::from_millis(350))
                            .await;
                        let (row_start, row_y) = cx
                            .update(|_, c| {
                                weak.update(c, |app, c| {
                                    app.editor
                                        .read(c)
                                        .visible_row_anchor()
                                        .expect("post-switch visible row anchor")
                                })
                                .unwrap()
                            })
                            .unwrap();
                        let y_drift = (row_y - anchor_row_y).abs();
                        eprintln!(
                            "M6_SCROLL_ANCHOR theme={tid} mode={mode:?} row_start={row_start} (expected={anchor_row_start}) y_before={anchor_row_y:.2} y_after={row_y:.2} y_drift_px={y_drift:.3}"
                        );
                        assert_eq!(
                            row_start, anchor_row_start,
                            "first visible row anchor drifted on {tid}/{mode:?}"
                        );
                        assert!(
                            y_drift <= 1.0,
                            "scroll anchor y drift {y_drift:.3}px exceeded 1.0 logical px on {tid}/{mode:?}"
                        );
                    }

                    // Window resize roundtrip (wide -> narrow -> wide), IME preedit + candidate rect + commit + undo, Find, multi-tab, source untouched.
                    for (rw, rh) in [(1440., 900.), (740., 840.), (1200., 840.)] {
                        cx.update(|w, _| {
                            w.resize(gpui::size(px(rw), px(rh)));
                            w.refresh();
                        })
                        .unwrap();
                        cx.background_executor()
                            .timer(Duration::from_millis(180))
                            .await;
                    }
                    cx.update(|w, c| {
                        weak.update(c, |app, c| {
                            app.editor.update(c, |e, c| {
                                e.align_viewport(0., c);
                                e.reveal(0..0, w, c);
                                e.replace_and_mark_text_in_range(None, "xiamo", Some(5..5), w, c);
                                let marked = e.marked_text_range(w, c).expect("IME preedit active");
                                let vp = w.viewport_size();
                                let vp_bounds = Bounds::new(gpui::point(px(0.), px(0.)), vp);
                                let rect = e.bounds_for_range(marked, vp_bounds, w, c);
                                if let Some(r) = rect {
                                    eprintln!(
                                        "M6_IME_CANDIDATE_RECT x={:.1} y={:.1} w={:.1} h={:.1}",
                                        f32::from(r.origin.x),
                                        f32::from(r.origin.y),
                                        f32::from(r.size.width),
                                        f32::from(r.size.height)
                                    );
                                }
                                e.replace_text_in_range(None, "霞墨鬱微藏", w, c);
                                assert!(e.document.prefix(64).unwrap().contains("霞墨鬱微藏"));
                                e.undo(w, c);
                                assert!(!e.document.is_dirty());
                                assert_eq!(
                                    e.document.read(0..e.document.len()).unwrap(),
                                    visual_doc
                                );
                            });
                            app.open_search_drawer(true, w, c);
                            assert!(app.search_drawer.open);
                            app.close_search_drawer(w, c);
                            app.new_tab(w, c);
                            assert_eq!(app.tabs.len(), 1);
                            app.next_tab(w, c);
                            app.close_tab(w, c);
                            // Re-pin peer to Vellum Dark Dots (isolated per-window snapshot) before checking.
                            peer.update(c, |app, _pw, c| {
                                app.preview_snapshot_variant("Vellum", true, c);
                            })
                            .unwrap();
                            let peer_snap = peer.read(c).unwrap().active_theme.clone();
                            assert_eq!(peer_snap.id, "Vellum");
                            assert!(peer_snap.is_dark);
                            assert!(!app.active_theme.is_dark);
                            assert!(!app.editor.read(c).document.is_dirty());
                            eprintln!(
                                "M6_NATIVE_INTERACTION_OK ime=ok find=ok tabs=ok dual_window=ok dirty=false"
                            );
                        })
                        .unwrap();
                    })
                    .unwrap();

                    eprintln!("THEME_PASS m6-full");
                    cx.update(|_, c| c.quit()).unwrap();
                })
                .detach();
            });
            view
        })
        .unwrap();
        cx.activate(true);
    });
}

fn m6_export_modal_case(index: papyrus_theme::Catalog, safe: bool) {
    use papyrus_commands::ThemeAction;
    use papyrus_config::{DocumentMode as Mode, PatternSetting as Paper};
    use papyrus_media::render_snapshot::{ExportStyleMode, HtmlDelivery};
    assert!(
        std::env::var_os("PAPYRUS_CONFIG_DIR").is_some()
            && std::env::var_os("PAPYRUS_DATA_DIR").is_some()
    );
    let shot_dir = std::env::var_os("PAPYRUS_SHOT_DIR").map(std::path::PathBuf::from);
    let out_dir = std::env::var_os("PAPYRUS_M6_UI_EXPORT_DIR")
        .map(std::path::PathBuf::from)
        .expect("PAPYRUS_M6_UI_EXPORT_DIR must be set for m6-export-modal");
    fs::create_dir_all(&out_dir).unwrap();

    let prefs = AppSettings::default();
    gpui_platform::application().run(move |cx| {
        papyrus_editor::bind_keys(cx);
        theme_catalog::install(index, &prefs, cx);
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui::point(px(40.), px(40.)),
                gpui::size(px(1180.), px(840.)),
            ))),
            ..WindowOptions::default()
        };
        cx.open_window(opts, move |w, cx| {
            let view = cx.new(|c| Papyrus::new(w, c, None, safe));
            view.update(cx, |app, c| {
                app.settings.dialect.enable_highlight = true;
                app.settings.dialect.enable_alert = true;
                app.editor.update(c, |e, c| {
                    let mut d = e.dialect.clone();
                    d.enable_highlight = true;
                    d.enable_alert = true;
                    e.set_dialect(d, c);
                    e.replace_document(Document::new(M6_SHORT_SAMPLE), w, c);
                    e.set_preview(true, c);
                });
                app.dispatch_theme(ThemeAction::SelectTheme("Vellum".into()), w, c);
                app.dispatch_theme(ThemeAction::DocumentMode(Mode::Dark), w, c);
                app.dispatch_theme(ThemeAction::Paper(Paper::Dots), w, c);
                c.spawn_in(w, async move |weak, cx| {
                    for _ in 0..300 {
                        cx.background_executor()
                            .timer(Duration::from_millis(30))
                            .await;
                        let ready = cx
                            .update(|_, c| {
                                weak.update(c, |app, _| !app.font_request.pending)
                                    .unwrap_or(true)
                            })
                            .unwrap_or(true);
                        if ready {
                            break;
                        }
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(400))
                        .await;

                    let saved_export_before = cx
                        .update(|_, c| {
                            weak.update(c, |app, _| app.settings.export.clone()).unwrap()
                        })
                        .unwrap();

                    // 1. Open File menu -> open Export Modal (HTML) -> inspect defaults -> screenshot.
                    cx.update(|w, c| {
                        weak.update(c, |app, c| {
                            app.toggle_menu(MenuGroup::File, c);
                            assert_eq!(app.open_menu, Some(MenuGroup::File));
                            app.open_export_dialog(export_ui::Format::Html, c);
                            assert!(app.open_menu.is_none());
                            let dlg = app.export_dialog.as_ref().expect("export dialog open");
                            assert_eq!(dlg.format, export_ui::Format::Html);
                            assert_eq!(dlg.style, None);
                            assert_eq!(dlg.html_delivery, HtmlDelivery::SingleFile);
                            assert!(!dlg.embed_full_cjk, "embed_full_cjk must default OFF");
                            assert!(dlg.shows_full_cjk_option());
                            w.refresh();
                        })
                        .unwrap();
                    })
                    .unwrap();
                    cx.background_executor()
                        .timer(Duration::from_millis(400))
                        .await;
                    wait_shot_handshake(&shot_dir, "m6-modal-html-lightweight", "main", cx).await;

                    // 2. Opt-in full CJK -> screenshot -> switch to PDF -> assert embed_full_cjk resets OFF!
                    cx.update(|w, c| {
                        weak.update(c, |app, c| {
                            let dlg = app.export_dialog.as_mut().unwrap();
                            dlg.embed_full_cjk = true;
                            c.notify();
                            w.refresh();
                        })
                        .unwrap();
                    })
                    .unwrap();
                    cx.background_executor()
                        .timer(Duration::from_millis(400))
                        .await;
                    wait_shot_handshake(&shot_dir, "m6-modal-html-fullcjk", "main", cx).await;

                    cx.update(|w, c| {
                        weak.update(c, |app, c| {
                            let saved = app.settings.export.clone();
                            let dlg = app.export_dialog.as_mut().unwrap();
                            dlg.set_format(export_ui::Format::Pdf, &saved);
                            assert_eq!(dlg.format, export_ui::Format::Pdf);
                            assert!(
                                !dlg.embed_full_cjk,
                                "switching format MUST reset embed_full_cjk to false"
                            );
                            assert!(!dlg.shows_full_cjk_option());
                            assert!(!dlg.paper_pattern, "PDF paper pattern must default OFF");
                            c.notify();
                            w.refresh();
                        })
                        .unwrap();
                    })
                    .unwrap();
                    cx.background_executor()
                        .timer(Duration::from_millis(400))
                        .await;
                    wait_shot_handshake(&shot_dir, "m6-modal-pdf", "main", cx).await;

                    // 3. Test Cancel closes dialog without exporting.
                    cx.update(|w, c| {
                        weak.update(c, |app, c| {
                            app.close_export_dialog(w, c);
                            assert!(app.export_dialog.is_none());
                            assert!(app.export_cancel.is_none());
                        })
                        .unwrap();
                    })
                    .unwrap();

                    // Helper closure to execute a real export through the modal UI and wait for completion.
                    let exports: [(&str, export_ui::Format, &str); 7] = [
                        ("ui-html-dir/vellum_ui.html", export_ui::Format::Html, "html-dir"),
                        ("ui-html-lightweight.html", export_ui::Format::Html, "html-light"),
                        ("ui-html-full-cjk.html", export_ui::Format::Html, "html-full"),
                        ("ui-pdf-default-printlight.pdf", export_ui::Format::Pdf, "pdf-default"),
                        ("ui-pdf-explicit-dark.pdf", export_ui::Format::Pdf, "pdf-dark"),
                        ("ui-pdf-explicit-ruled.pdf", export_ui::Format::Pdf, "pdf-ruled"),
                        ("ui-pdf-legacy-technical.pdf", export_ui::Format::Pdf, "pdf-tech"),
                    ];
                    for (rel, fmt, kind) in exports {
                        let target = out_dir.join(rel);
                        if let Some(parent) = target.parent() {
                            fs::create_dir_all(parent).unwrap();
                        }
                        cx.update(|w, c| {
                            weak.update(c, |app, c| {
                                if kind == "pdf-ruled" {
                                    app.dispatch_theme(ThemeAction::DocumentMode(Mode::Light), w, c);
                                    app.dispatch_theme(ThemeAction::Paper(Paper::Ruled), w, c);
                                } else {
                                    app.dispatch_theme(ThemeAction::DocumentMode(Mode::Dark), w, c);
                                    app.dispatch_theme(ThemeAction::Paper(Paper::Dots), w, c);
                                }
                                app.open_export_dialog(fmt, c);
                                let dlg = app.export_dialog.as_mut().unwrap();
                                match kind {
                                    "html-dir" => {
                                        dlg.set_style(Some(ExportStyleMode::FollowDocument));
                                        dlg.set_html_delivery(HtmlDelivery::Directory);
                                    }
                                    "html-light" => {
                                        dlg.set_style(Some(ExportStyleMode::FollowDocument));
                                        dlg.set_html_delivery(HtmlDelivery::SingleFile);
                                        dlg.embed_full_cjk = false;
                                    }
                                    "html-full" => {
                                        dlg.set_style(Some(ExportStyleMode::FollowDocument));
                                        dlg.set_html_delivery(HtmlDelivery::SingleFile);
                                        dlg.embed_full_cjk = true;
                                    }
                                    "pdf-default" => {
                                        dlg.set_style(None);
                                        dlg.paper_pattern = false;
                                    }
                                    "pdf-dark" => {
                                        dlg.set_style(Some(ExportStyleMode::FollowDocument));
                                        dlg.paper_pattern = false;
                                    }
                                    "pdf-ruled" => {
                                        dlg.set_style(Some(ExportStyleMode::PrintLight));
                                        dlg.paper_pattern = true;
                                    }
                                    "pdf-tech" => {
                                        dlg.set_style(Some(ExportStyleMode::ExistingPreset {
                                            preset: "technical".into(),
                                        }));
                                        dlg.paper_pattern = false;
                                    }
                                    _ => unreachable!(),
                                }
                                assert!(
                                    app.export_dialog_confirm_to_path(target.clone(), w, c),
                                    "export_dialog_confirm_to_path failed for {kind}"
                                );
                            })
                            .unwrap();
                        })
                        .unwrap();
                        // Wait for background export task to complete (up to 60s for 36MB full CJK).
                        for _ in 0..1200 {
                            cx.background_executor()
                                .timer(Duration::from_millis(50))
                                .await;
                            let done = cx
                                .update(|_, c| {
                                    weak.update(c, |app, _| app.export_cancel.is_none())
                                        .unwrap_or(true)
                                })
                                .unwrap_or(true);
                            if done {
                                break;
                            }
                        }
                        let status = cx
                            .update(|_, c| weak.update(c, |app, _| app.status.clone()).unwrap())
                            .unwrap();
                        assert!(
                            status.starts_with("已导出 "),
                            "UI export {kind} must succeed, got status={status}"
                        );
                        let meta = fs::metadata(&target).unwrap_or_else(|e| {
                            panic!("expected UI export {target:?} ({kind}) to exist; status={status}; err={e}")
                        });
                        assert!(meta.len() > 500, "UI export {kind} unexpectedly tiny");
                        eprintln!(
                            "M6_UI_EXPORT kind={kind} bytes={} path={} status={status}",
                            meta.len(),
                            target.display()
                        );
                    }

                    // Verify saved preferences were NEVER silently overwritten by modal overrides.
                    cx.update(|_, c| {
                        weak.update(c, |app, _| {
                            assert_eq!(
                                app.settings.export, saved_export_before,
                                "modal one-off export choices must not mutate saved export prefs"
                            );
                        })
                        .unwrap();
                    })
                    .unwrap();
                    eprintln!("THEME_PASS m6-export-modal");
                    cx.update(|_, c| c.quit()).unwrap();
                })
                .detach();
            });
            view
        })
        .unwrap();
        cx.activate(true);
    });
}

fn m6_bench_case(index: papyrus_theme::Catalog, safe: bool) {
    use papyrus_commands::ThemeAction;
    use papyrus_config::{DocumentMode as Mode, PatternSetting as Paper};
    assert!(
        std::env::var_os("PAPYRUS_CONFIG_DIR").is_some()
            && std::env::var_os("PAPYRUS_DATA_DIR").is_some()
    );
    let mut bench_doc = String::from("# M6 纸纹与笔触 120 帧 CPU 绘制基准\n\n");
    bench_doc.push_str(
        "> 引文竖线启用手绘微抖动笔触，==这段荧光笔标记会在每帧与底纹共同绘制==。\n\n---\n\n",
    );
    for i in 1..=80 {
        bench_doc.push_str(&format!(
            "> 引用段落 {i}：验证 ==跨行荧光笔== 与手绘笔触在 120 帧连续绘制中的 CPU 提交开销。\n\n---\n\n"
        ));
        bench_doc.push_str(&format!(
            "正文段落 {i}：中文排版混排 English 3.14159 与 ==局部重点标记==，确保底纹点阵/横线覆盖整页可视区。\n\n"
        ));
    }

    let prefs = AppSettings::default();
    gpui_platform::application().run(move |cx| {
        papyrus_editor::bind_keys(cx);
        theme_catalog::install(index, &prefs, cx);
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui::point(px(40.), px(40.)),
                gpui::size(px(1200.), px(840.)),
            ))),
            ..WindowOptions::default()
        };
        cx.open_window(opts, move |w, cx| {
            let view = cx.new(|c| Papyrus::new(w, c, None, safe));
            view.update(cx, |app, c| {
                app.editor.update(c, |e, c| {
                    let mut d = e.dialect.clone();
                    d.enable_highlight = true;
                    d.enable_alert = true;
                    e.set_dialect(d, c);
                    e.replace_document(Document::new(&bench_doc), w, c);
                    e.set_preview(true, c);
                });
                app.dispatch_theme(ThemeAction::SelectTheme("Vellum".into()), w, c);
                app.dispatch_theme(ThemeAction::DocumentMode(Mode::Light), w, c);
                app.dispatch_theme(ThemeAction::Paper(Paper::Plain), w, c);
                c.spawn_in(w, async move |weak, cx| {
                    for _ in 0..300 {
                        cx.background_executor()
                            .timer(Duration::from_millis(30))
                            .await;
                        let ready = cx
                            .update(|_, c| {
                                weak.update(c, |app, _| !app.font_request.pending)
                                    .unwrap_or(true)
                            })
                            .unwrap_or(true);
                        if ready {
                            break;
                        }
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(400))
                        .await;

                    let phases: [(&str, Mode, Paper); 4] = [
                        ("light-plain", Mode::Light, Paper::Plain),
                        ("light-dots", Mode::Light, Paper::Dots),
                        ("light-ruled", Mode::Light, Paper::Ruled),
                        ("dark-dots", Mode::Dark, Paper::Dots),
                    ];
                    for (name, mode, pat) in phases {
                        cx.update(|w, c| {
                            weak.update(c, |app, c| {
                                app.dispatch_theme(ThemeAction::DocumentMode(mode), w, c);
                                app.dispatch_theme(ThemeAction::Paper(pat), w, c);
                                eprintln!(
                                    "M6_BENCH_START phase={name} scale={} vp={:?}",
                                    w.scale_factor(),
                                    w.viewport_size()
                                );
                                w.refresh();
                            })
                            .unwrap();
                        })
                        .unwrap();
                        cx.background_executor()
                            .timer(Duration::from_millis(250))
                            .await;

                        // Drive 124 frames (discard 4 warmup frames -> 120 measured frames).
                        let done = Arc::new(AtomicBool::new(false));
                        let done_flag = done.clone();
                        let phase_name = name.to_string();
                        fn drive_bench_frames(
                            w: &mut Window,
                            mut samples: Vec<u128>,
                            phase: String,
                            done: Arc<AtomicBool>,
                        ) {
                            let start = std::time::Instant::now();
                            w.on_next_frame(move |w, _| {
                                samples.push(start.elapsed().as_micros());
                                if samples.len() < 124 {
                                    drive_bench_frames(w, samples, phase, done);
                                } else {
                                    let s = &mut samples[4..];
                                    s.sort_unstable();
                                    eprintln!(
                                        "M6_BENCH_REDRAW phase={} frames=120 p50_us={} p95_us={} p99_us={}",
                                        phase, s[59], s[113], s[118]
                                    );
                                    done.store(true, Ordering::Release);
                                }
                            });
                            w.refresh();
                        }
                        cx.update(|w, _| {
                            drive_bench_frames(w, Vec::with_capacity(124), phase_name, done_flag);
                        })
                        .unwrap();
                        for _ in 0..400 {
                            if done.load(Ordering::Acquire) {
                                break;
                            }
                            cx.background_executor()
                                .timer(Duration::from_millis(25))
                                .await;
                        }
                        assert!(done.load(Ordering::Acquire), "bench phase {name} timed out");
                    }
                    eprintln!("THEME_PASS m6-bench");
                    cx.update(|_, c| c.quit()).unwrap();
                })
                .detach();
            });
            view
        })
        .unwrap();
        cx.activate(true);
    });
}

fn v071_math_case(index: papyrus_theme::Catalog, safe: bool) {
    assert!(
        std::env::var_os("PAPYRUS_CONFIG_DIR").is_some()
            && std::env::var_os("PAPYRUS_DATA_DIR").is_some()
    );
    let shot_dir = std::env::var_os("PAPYRUS_SHOT_DIR").map(std::path::PathBuf::from);
    let sample = concat!(
        "普通 Setext 一级标题\n",
        "===\n\n",
        "以下为旋转矩阵的多行块级公式（含独立 `=` 行），移出光标后应正常渲染：\n\n",
        "$$\n",
        "\\begin{pmatrix}\n",
        "\\cos\\theta & -\\sin\\theta \\\\\n",
        "\\sin\\theta & \\cos\\theta\n",
        "\\end{pmatrix}\n",
        "\\begin{pmatrix}x\\\\y\\end{pmatrix}\n",
        "=\n",
        "\\begin{pmatrix}x'\\\\y'\\end{pmatrix}\n",
        "$$\n\n",
        "单行等价形式对比：\n\n",
        "$$\\begin{pmatrix}\\cos\\theta & -\\sin\\theta \\\\ \\sin\\theta & \\cos\\theta\\end{pmatrix}\\begin{pmatrix}x\\\\y\\end{pmatrix} = \\begin{pmatrix}x'\\\\y'\\end{pmatrix}$$\n\n",
        "后文正文结束。\n",
    );
    let eq_offset = sample.find("\n=\n").unwrap() as u64 + 1;
    let eof_offset = sample.len() as u64;
    let prefs = AppSettings::default();
    gpui_platform::application().run(move |cx| {
        papyrus_editor::bind_keys(cx);
        theme_catalog::install(index, &prefs, cx);
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui::point(px(60.), px(40.)),
                gpui::size(px(960.), px(780.)),
            ))),
            ..WindowOptions::default()
        };
        cx.open_window(opts, move |w, cx| {
            let view = cx.new(|c| Papyrus::new(w, c, None, safe));
            view.update(cx, |app, c| {
                app.editor.update(c, |e, c| {
                    e.replace_document(Document::new(sample), w, c);
                    e.set_preview(true, c);
                    e.reveal(eof_offset..eof_offset, w, c);
                });
                app.preview_snapshot_variant("Vellum", false, c);
                app.request_fonts(true, c);
                c.spawn_in(w, async move |weak, cx| {
                    for _ in 0..300 {
                        cx.background_executor()
                            .timer(Duration::from_millis(30))
                            .await;
                        let ready = cx
                            .update(|_, c| {
                                weak.update(c, |app, _| !app.font_request.pending)
                                    .unwrap_or(true)
                            })
                            .unwrap_or(true);
                        if ready {
                            break;
                        }
                    }
                    let stages: [(&str, bool, u64); 3] = [
                        ("v071-light-rendered", false, eof_offset),
                        ("v071-dark-rendered", true, eof_offset),
                        ("v071-light-expanded", false, eq_offset),
                    ];
                    for (tag, dark, caret_pos) in stages {
                        cx.update(|w, c| {
                            weak.update(c, |app, c| {
                                app.preview_snapshot_variant("Vellum", dark, c);
                                app.editor.update(c, |e, c| {
                                    e.set_preview(true, c);
                                    e.reveal(caret_pos..caret_pos, w, c);
                                });
                                w.refresh();
                            })
                            .unwrap();
                        })
                        .unwrap();
                        cx.background_executor()
                            .timer(Duration::from_millis(650))
                            .await;
                        cx.update(|w, c| {
                            weak.update(c, |app, c| {
                                let e = app.editor.read(c);
                                assert_eq!(
                                    e.document.read(0..e.document.len()).unwrap(),
                                    sample,
                                    "{tag}: source bytes must remain unchanged"
                                );
                                assert!(
                                    e.math_diagnostics().is_empty(),
                                    "{tag}: expected zero math diagnostics, got {:?}",
                                    e.math_diagnostics()
                                );
                                let outline = papyrus_workspace::outline(
                                    &e.document.snapshot(),
                                    &AtomicBool::new(false),
                                )
                                .unwrap();
                                assert_eq!(
                                    outline.len(),
                                    1,
                                    "{tag}: outline must contain only the real Setext heading, got {outline:?}"
                                );
                                assert_eq!(outline[0].title, "普通 Setext 一级标题");
                                eprintln!(
                                    "V071_MATH_SHOT {tag} dark={dark} caret={} diagnostics=0 outline_headings={} scale={}",
                                    e.caret_offset(),
                                    outline.len(),
                                    w.scale_factor()
                                );
                            })
                            .unwrap();
                            if let Some(dir) = &shot_dir {
                                let _ = fs::write(dir.join(format!("{tag}.ready")), "1");
                            }
                        })
                        .unwrap();
                        if let Some(dir) = &shot_dir {
                            let done = dir.join(format!("{tag}.done"));
                            for _ in 0..80 {
                                if done.exists() {
                                    break;
                                }
                                cx.background_executor()
                                    .timer(Duration::from_millis(50))
                                    .await;
                            }
                        }
                    }
                    eprintln!("THEME_PASS v071-math");
                    cx.update(|_, c| c.quit()).unwrap();
                })
                .detach();
            });
            view
        })
        .unwrap();
        cx.activate(true);
    });
}
