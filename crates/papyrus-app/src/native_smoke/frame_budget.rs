//! Opt-in hardware frame-work benchmark. No compositor wait is timed.
use super::*;
use gpui::AnyWindowHandle;
use std::time::Instant;

const WARMUP: usize = 12;
const SAMPLES: usize = 120;
const BUDGET_US: u128 = 1_000_000 / 120;

fn percentile(samples: &[u128], percent: usize) -> u128 {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    sorted[(samples.len() * percent).div_ceil(100) - 1]
}

pub(super) fn run(index: papyrus_theme::Catalog, safe: bool) {
    assert!(std::env::var_os("PAPYRUS_CONFIG_DIR").is_some());
    assert!(std::env::var_os("PAPYRUS_DATA_DIR").is_some());
    let mut source = String::from("# 原生帧预算测试\n\n");
    for i in 0..100 {
        source.push_str(&format!("## 段落 {i}\n\n中文 English 混排：**加粗**、==重点==、行内公式 $E=mc^2$。\n\n> 引用中文与英文。\n\n"));
        if i % 5 == 0 {
            source.push_str("$$\n\\frac{1}{1+x^2}\n$$\n\n```mermaid\nflowchart LR\n A[开始] --> B[完成]\n```\n\n| 项目 | 数值 | 说明 |\n|---|---:|---|\n| 中文 | 42 | 示例 |\n\n");
        }
    }
    let prefs = AppSettings::default();
    gpui_platform::application().run(move |cx| {
        papyrus_editor::bind_keys(cx);
        theme_catalog::install(index, &prefs, cx);
        let handle = cx.open_window(WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui::point(px(40.), px(40.)), gpui::size(px(1200.), px(840.)),
            ))),
            ..WindowOptions::default()
        }, move |w, cx| {
            let view = cx.new(|cx| Papyrus::new(w, cx, None, safe));
            view.update(cx, |app, cx| {
                for _ in 0..4 { app.new_tab(w, cx); }
                app.editor.update(cx, |e, cx| {
                    e.replace_document(Document::new(&source), w, cx);
                    e.set_preview(true, cx);
                });
            });
            view
        }).unwrap();
        let any: AnyWindowHandle = handle.into();
        cx.spawn(async move |cx| {
            // Let asynchronous parsing/font registration settle before steady-state samples.
            cx.background_executor().timer(Duration::from_millis(600)).await;
            let mut all_pass = true;
            for phase in ["scroll", "edit", "structural-edit", "zoom", "tab-reorder"] {
                let mut cpu = Vec::with_capacity(SAMPLES);
                let mut input = Vec::with_capacity(SAMPLES);
                let mut draw = Vec::with_capacity(SAMPLES);
                let mut gpu_readback = Vec::with_capacity(SAMPLES);
                let mut total = Vec::with_capacity(SAMPLES);
                for i in 0..WARMUP + SAMPLES {
                    let start = Instant::now();
                    // Separate the input event from rendering, allowing the same
                    // GPUI invalidation flush as a normal event-loop iteration.
                    cx.update(|cx| any.update(cx, |root, w, cx| {
                        let root = root.downcast::<Papyrus>().unwrap();
                        root.update(cx, |app, cx| {
                            match phase {
                                "scroll" => app.editor.update(cx, |e, cx| {
                                    e.probe_scroll_pixels(if i % 80 < 40 { 20. } else { -20. }, cx);
                                }),
                                "edit" | "structural-edit" => app.editor.update(cx, |e, cx| {
                                    // Normal edits retain the heading marker; the stress
                                    // case alternates paragraph/heading structure.
                                    let offset = if phase == "edit" { 2 } else { 0 };
                                    if i == 0 { e.reveal(offset as u64..offset as u64, w, cx); }
                                    if i % 2 == 0 { e.replace_text_in_range(Some(offset..offset), "x", w, cx); }
                                    else { e.replace_text_in_range(Some(offset..offset+1), "", w, cx); }
                                }),
                                "zoom" => app.editor.update(cx, |e, cx| {
                                    e.set_zoom(ViewZoom::new(if i % 2 == 0 { 0 } else { 1 }), cx);
                                }),
                                "tab-reorder" => {
                                    let from = app.active_slot;
                                    let to = (from + 1) % app.tab_count();
                                    assert!(app.reorder_tab(from, to, cx));
                                }
                                _ => unreachable!(),
                            };
                        });
                    })).unwrap();
                    let input_done = Instant::now();
                    let (a,b,c) = cx.update(|cx| any.update(cx, |_, w, cx| {
                        // Real scene construction without waiting for next vblank;
                        // retain GPUI's normal dirty-view caching.
                        w.draw(cx).clear(cx);
                        let scene_done = Instant::now();
                        let image = w.render_to_image().expect("native GPU frame readback");
                        assert!(image.width() > 0 && image.height() > 0);
                        std::hint::black_box(&image);
                        if i == 0 && std::env::var_os("PAPYRUS_FRAME_SHOTS").is_some() {
                            // Optional separate visual check; PNG encoding is not part of a timing run.
                            let path = std::path::PathBuf::from(std::env::var_os("PAPYRUS_DATA_DIR").unwrap()).join(format!("frame-{phase}.png"));
                            image.save(path).expect("save frame budget screenshot");
                        }
                        drop(image);
                        let end = Instant::now();
                        ((scene_done-start).as_micros(), (end-scene_done).as_micros(), (end-start).as_micros())
                    })).unwrap();
                    if i >= WARMUP { let input_us = (input_done-start).as_micros(); input.push(input_us); draw.push(a.saturating_sub(input_us)); cpu.push(a); gpu_readback.push(b); total.push(c); }
                    // Allow pending async jobs and UI events to run between samples;
                    // the sleep is deliberately outside the measured work.
                    cx.background_executor().timer(Duration::from_millis(2)).await;
                }
                if phase == "edit" || phase == "structural-edit" {
                    let mut caught_up = false;
                    for _ in 0..100 {
                        cx.background_executor().timer(Duration::from_millis(10)).await;
                        caught_up = cx.update(|cx| any.read::<Papyrus, _, _>(cx, |root, cx| root.read(cx).editor.read(cx).probe_parse_is_current())).unwrap();
                        if caught_up { break; }
                    }
                    assert!(caught_up, "background parser never published the final edit");
                }
                let p95 = percentile(&total, 95);
                let pass = p95 <= BUDGET_US;
                eprintln!("FRAME_BREAKDOWN phase={phase} input_p95_us={} draw_p95_us={}",percentile(&input,95),percentile(&draw,95));
                eprintln!("FRAME_BUDGET phase={phase} samples={SAMPLES} cpu_p50_us={} cpu_p95_us={} cpu_p99_us={} gpu_readback_p95_us={} total_p50_us={} total_p95_us={} total_p99_us={} budget_us={BUDGET_US} pass={pass}", percentile(&cpu,50),percentile(&cpu,95),percentile(&cpu,99),percentile(&gpu_readback,95),percentile(&total,50),p95,percentile(&total,99));
                all_pass &= pass;
            }
            eprintln!("FRAME_BUDGET_RESULT pass={all_pass} (GPU readback included; no present or refresh wait)");
            cx.update(|cx| cx.quit());
        }).detach();
    });
}
