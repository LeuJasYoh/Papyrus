//! Opt-in native integration check. Only writes inside a fresh temporary directory.
use super::*;
use std::{fs, time::Duration};

pub(super) fn run() {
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
    let source = format!(
        "# 中文标题\n\n![图](图.svg)\n\n{}",
        "## 段落\n\n```mermaid\nflowchart TD\n A[起点] --> B[终点]\n B --> C\n```\n\n".repeat(30)
    );
    fs::write(&path, &source).unwrap();
    fs::write(root.join("图.svg"),r##"<svg xmlns="http://www.w3.org/2000/svg" width="300" height="40"><rect width="300" height="40" fill="#abeacc"/><text x="10" y="25" font-size="16">中文文字</text></svg>"##).unwrap();
    let result = root.join("passed");
    let check = result.clone();
    gpui_platform::application().run(move |cx| {
        papyrus_editor::bind_keys(cx);
        cx.open_window(WindowOptions::default(), move |w, cx| {
            let app = cx.new(|cx| Papyrus::new(w, cx, Some(path.clone())));
            app.update(cx, |_, cx| {
                cx.spawn_in(w, async move |view, cx| {
                    let mut first = 0.;
                    for (step, ms) in [1200, 900, 600, 600, 600, 600, 2200, 1200, 1200, 1800]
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
                                        assert_eq!(text(), source);
                                        assert!(editor.read(cx).is_preview());
                                        editor.update(cx, |e, c| e.toggle_preview(w, c));
                                        assert!(!editor.read(cx).is_preview());
                                    }
                                    1 => {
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
                                            w.dispatch_action(
                                                Box::new(papyrus_editor::PageDown),
                                                cx,
                                            );
                                        } else {
                                            assert!(anchor > first);
                                            assert_eq!(text(), source);
                                            app.new_tab(w, cx);
                                        }
                                    }
                                    4 => {
                                        assert!(text().is_empty());
                                        app.next_tab(w, cx);
                                    }
                                    5 => {
                                        assert_eq!(text(), source);
                                        app.open_path(path.clone(), w, cx);
                                        assert_eq!(app.tabs.len(), 1);
                                        fs::write(&path, "# 外部修改").unwrap();
                                    }
                                    6 => {
                                        assert_eq!(text(), "# 外部修改");
                                        editor.update(cx, |e, c| e.undo(w, c));
                                        assert!(editor.read(cx).document.is_dirty());
                                    }
                                    7 => {
                                        assert_eq!(text(), source);
                                        app.save(SaveMode::Current, w, cx);
                                    }
                                    8 => {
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
                                    _ => {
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
