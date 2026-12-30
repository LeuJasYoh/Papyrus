pub use papyrus_commands;
pub use papyrus_config;
pub use papyrus_platform;
pub use papyrus_theme;

use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate};
use papyrus_commands::{CommandCatalog, CommandId, KeyContext};
use std::rc::Rc;

/// Binds a shortcut through GPUI's `KeyBinding::load` with `use_key_equivalents = true`
/// so Windows Shift+punctuation/digit normalization (`keyboard.rs`) matches reliably.
pub fn load_key_binding<A: Action>(
    keystrokes: &str,
    action: A,
    context: Option<&str>,
    cx: &App,
) -> Option<KeyBinding> {
    let predicate = context.and_then(|c| KeyBindingContextPredicate::parse(c).ok().map(Rc::new));
    KeyBinding::load(keystrokes, action.boxed_clone(), predicate, true, None, cx).ok()
}

pub fn key_context_str(ctx: KeyContext) -> Option<&'static str> {
    match ctx {
        KeyContext::Global => None,
        KeyContext::PapyrusEditor => Some("PapyrusEditor"),
        KeyContext::EditorPreview => Some("PapyrusEditor && !SourceMode && !ImeComposing"),
        KeyContext::EditorTable => Some("PapyrusEditor && !SourceMode && !ImeComposing && InTable"),
        KeyContext::SearchPanel => Some("SearchPanel"),
        KeyContext::QuickOpen => Some("QuickOpen"),
        KeyContext::Preferences => Some("Preferences"),
        KeyContext::MenuOpen => Some("PapyrusMenuOpen"),
    }
}

/// Button indices for the 3-button unsaved-changes close confirmation dialog.
/// Shared by `main.rs` and `simulate_prompt_answer` tests.
pub mod unsaved_prompt {
    pub const SAVE: usize = 0;
    pub const DISCARD: usize = 1;
    pub const CANCEL: usize = 2;
    pub const LABEL_SAVE: &str = "保存";
    pub const LABEL_DISCARD: &str = "丢弃";
    pub const LABEL_CANCEL: &str = "取消";

    pub fn buttons() -> [gpui::PromptButton; 3] {
        [
            gpui::PromptButton::new(LABEL_SAVE),
            gpui::PromptButton::new(LABEL_DISCARD),
            gpui::PromptButton::cancel(LABEL_CANCEL),
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WordStats {
    pub words: usize,
    pub chars: usize,
    pub lines: usize,
}

/// Counts words using CJK-friendly rules (each CJK ideograph counts as 1 word,
/// contiguous ASCII/Latin alphanumeric sequences count as 1 word).
pub fn count_words_cjk(text: &str) -> WordStats {
    let mut words = 0usize;
    let mut in_ascii_word = false;
    let mut chars = 0usize;
    let mut lines = if text.is_empty() { 0 } else { 1 };
    for ch in text.chars() {
        chars += 1;
        if ch == '\n' {
            lines += 1;
        }
        if is_cjk(ch) {
            if in_ascii_word {
                in_ascii_word = false;
            }
            words += 1;
        } else if ch.is_alphanumeric() {
            if !in_ascii_word {
                words += 1;
                in_ascii_word = true;
            }
        } else {
            in_ascii_word = false;
        }
    }
    WordStats {
        words,
        chars,
        lines,
    }
}

pub fn reading_time_label(words: usize, words_per_minute: u16) -> String {
    let wpm = usize::from(words_per_minute.max(60));
    let mins = words / wpm;
    if mins < 1 {
        "阅读 ≤ 1 分钟".to_string()
    } else {
        format!("阅读约 {mins} 分钟")
    }
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x4E00..=0x9FFF
            | 0x3400..=0x4DBF
            | 0xF900..=0xFAFF
            | 0x3040..=0x30FF
            | 0xAC00..=0xD7AF
    )
}

/// Returns the canonical shortcut string from `CommandCatalog` for a `CommandId`.
pub fn default_shortcut_for(id: CommandId) -> Option<&'static str> {
    CommandCatalog::spec(id).and_then(|s| s.default_shortcut)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        Context, FocusHandle, Focusable, Keystroke, Modifiers, TestAppContext, Window, actions,
        div, prelude::*,
    };
    use std::cell::Cell;
    use std::rc::Rc as StdRc;

    actions!(
        papyrus_test,
        [
            TestZoomIn,
            TestZoomOut,
            TestActualSize,
            TestOrderedList,
            TestUnorderedList,
            TestInlineCode,
            TestStrike,
            TestOutline,
            TestArticles,
            TestFileTree,
        ]
    );

    struct ShortcutView {
        focus: FocusHandle,
        last_action: StdRc<Cell<&'static str>>,
    }

    impl Focusable for ShortcutView {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus.clone()
        }
    }

    impl Render for ShortcutView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let last = self.last_action.clone();
            let mut root = div()
                .key_context("PapyrusEditor")
                .track_focus(&self.focus)
                .on_action(move |_: &TestZoomIn, _, _| last.set("zoom_in"));
            let last = self.last_action.clone();
            root = root.on_action(move |_: &TestZoomOut, _, _| last.set("zoom_out"));
            let last = self.last_action.clone();
            root = root.on_action(move |_: &TestActualSize, _, _| last.set("actual_size"));
            let last = self.last_action.clone();
            root = root.on_action(move |_: &TestOrderedList, _, _| last.set("ordered_list"));
            let last = self.last_action.clone();
            root = root.on_action(move |_: &TestUnorderedList, _, _| last.set("unordered_list"));
            let last = self.last_action.clone();
            root = root.on_action(move |_: &TestInlineCode, _, _| last.set("inline_code"));
            let last = self.last_action.clone();
            root = root.on_action(move |_: &TestStrike, _, _| last.set("strike"));
            let last = self.last_action.clone();
            root = root.on_action(move |_: &TestOutline, _, _| last.set("outline"));
            let last = self.last_action.clone();
            root = root.on_action(move |_: &TestArticles, _, _| last.set("articles"));
            let last = self.last_action.clone();
            root = root.on_action(move |_: &TestFileTree, _, _| last.set("file_tree"));
            root
        }
    }

    // Windows can report the shifted symbol with the Shift flag cleared.
    #[gpui::test]
    fn shift_punctuation_and_digit_bindings_load_and_dispatch(cx: &mut TestAppContext) {
        let last_action = StdRc::new(Cell::new(""));
        let last_clone = last_action.clone();

        cx.update(|cx| {
            let specs: Vec<KeyBinding> = [
                ("ctrl-shift-=", TestZoomIn.boxed_clone()),
                ("ctrl-+", TestZoomIn.boxed_clone()),
                ("ctrl-shift--", TestZoomOut.boxed_clone()),
                ("ctrl-_", TestZoomOut.boxed_clone()),
                ("ctrl-shift-0", TestActualSize.boxed_clone()),
                ("ctrl-)", TestActualSize.boxed_clone()),
                ("ctrl-shift-1", TestOutline.boxed_clone()),
                ("ctrl-!", TestOutline.boxed_clone()),
                ("ctrl-shift-2", TestArticles.boxed_clone()),
                ("ctrl-@", TestArticles.boxed_clone()),
                ("ctrl-shift-3", TestFileTree.boxed_clone()),
                ("ctrl-#", TestFileTree.boxed_clone()),
                ("ctrl-shift-[", TestOrderedList.boxed_clone()),
                ("ctrl-{", TestOrderedList.boxed_clone()),
                ("ctrl-shift-]", TestUnorderedList.boxed_clone()),
                ("ctrl-}", TestUnorderedList.boxed_clone()),
                ("ctrl-shift-`", TestInlineCode.boxed_clone()),
                ("ctrl-~", TestInlineCode.boxed_clone()),
                ("alt-shift-5", TestStrike.boxed_clone()),
                ("alt-%", TestStrike.boxed_clone()),
            ]
            .into_iter()
            .map(|(k, a)| {
                KeyBinding::load(k, a, None, true, None, cx)
                    .unwrap_or_else(|e| panic!("failed to load keybinding `{k}`: {e:?}"))
            })
            .collect();
            cx.bind_keys(specs);
        });

        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            ShortcutView {
                focus,
                last_action: last_clone,
            }
        });
        let _ = view;

        let win_normalized_cases = [
            (
                "+",
                Modifiers {
                    control: true,
                    ..Default::default()
                },
                "zoom_in",
            ),
            (
                "_",
                Modifiers {
                    control: true,
                    ..Default::default()
                },
                "zoom_out",
            ),
            (
                ")",
                Modifiers {
                    control: true,
                    ..Default::default()
                },
                "actual_size",
            ),
            (
                "!",
                Modifiers {
                    control: true,
                    ..Default::default()
                },
                "outline",
            ),
            (
                "@",
                Modifiers {
                    control: true,
                    ..Default::default()
                },
                "articles",
            ),
            (
                "#",
                Modifiers {
                    control: true,
                    ..Default::default()
                },
                "file_tree",
            ),
            (
                "{",
                Modifiers {
                    control: true,
                    ..Default::default()
                },
                "ordered_list",
            ),
            (
                "}",
                Modifiers {
                    control: true,
                    ..Default::default()
                },
                "unordered_list",
            ),
            (
                "~",
                Modifiers {
                    control: true,
                    ..Default::default()
                },
                "inline_code",
            ),
            (
                "%",
                Modifiers {
                    alt: true,
                    ..Default::default()
                },
                "strike",
            ),
        ];

        for (key, modifiers, expected) in win_normalized_cases {
            last_action.set("");
            let ks = Keystroke {
                modifiers,
                key: key.to_string(),
                key_char: Some(key.to_string()),
            };
            cx.update(|window, cx| {
                window.dispatch_keystroke(ks, cx);
            });
            assert_eq!(
                last_action.get(),
                expected,
                "Windows-normalized keystroke `{key}` failed to dispatch `{expected}`"
            );
        }
    }

    // These isolated editor windows bypass Papyrus::new and the application bootstrap.
    fn seed_editor_themes(cx: &mut TestAppContext) {
        use std::{fs, path::Path};
        let temp = tempfile::tempdir().unwrap();
        let staged = temp.path().join("独立窗口/themes");
        for id in papyrus_theme::BUILTINS {
            let dir = staged.join(id);
            fs::create_dir_all(&dir).unwrap();
            fs::copy(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../themes")
                    .join(id)
                    .join("theme.json"),
                dir.join("theme.json"),
            )
            .unwrap();
        }
        let index = papyrus_theme::Catalog::scan(&staged, None, |p| fs::File::open(p)).unwrap();
        assert_eq!(index.len(), 6, "{:?}", index.diagnostics);
        let theme = index.choose(
            &papyrus_config::AppSettings::default().light_theme_id,
            Default::default(),
        );
        cx.update(|app| app.set_global(papyrus_editor::ThemeSeed(theme)));
    }

    #[gpui::test]
    fn ime_preedit_stays_out_of_document_until_commit(cx: &mut TestAppContext) {
        seed_editor_themes(cx);
        use gpui::EntityInputHandler;
        use papyrus_core::Document;
        use papyrus_editor::Editor;

        let (editor, cx) = cx.add_window_view(|window, cx| {
            let editor = Editor::new(Document::new(""), cx);
            editor.focus_handle(cx).focus(window, cx);
            editor
        });
        cx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                e.replace_and_mark_text_in_range(None, "zhongwen", Some(8..8), window, cx);
                assert_eq!(e.marked_text_range(window, cx), Some(0..8));
            })
        });

        cx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                assert!(e.focus_handle(cx).is_focused(window));
                assert_eq!(e.marked_text_range(window, cx), Some(0..8));
                assert!(!e.document.is_dirty());
                e.replace_text_in_range(None, "中文", window, cx);
                assert_eq!(e.marked_text_range(window, cx), None);
                assert_eq!(e.document.read(0..e.document.len()).unwrap(), "中文");
            })
        });
    }

    #[gpui::test]
    fn chinese_composition_replaces_only_the_selected_table_text(cx: &mut TestAppContext) {
        seed_editor_themes(cx);
        use gpui::EntityInputHandler;
        use papyrus_core::Document;
        use papyrus_editor::Editor;

        let source = "|😀列|公式|\n|---|---|\n|原文|$x$|";
        let start = source.split_once("原文").unwrap().0.encode_utf16().count();
        let (editor, cx) = cx.add_window_view(|window, cx| {
            let e = Editor::new(Document::new(source), cx);
            e.focus_handle(cx).focus(window, cx);
            e
        });
        cx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                for commit in [false, true] {
                    e.replace_and_mark_text_in_range(
                        Some(start..start + 2),
                        "zhong",
                        Some(5..5),
                        window,
                        cx,
                    );
                    e.replace_and_mark_text_in_range(None, "中文😀", Some(4..4), window, cx);
                    assert_eq!(e.marked_text_range(window, cx), Some(start..start + 4));
                    assert_eq!(e.document.prefix(1024).unwrap(), source);
                    let reversed = std::ops::Range {
                        start: start + 2,
                        end: start,
                    };
                    e.set_selected_text_range(reversed, window, cx);
                    assert_eq!(
                        e.selected_text_range(false, window, cx).unwrap().range,
                        start + 4..start + 4
                    );
                    if commit {
                        e.replace_text_in_range(None, "中文", window, cx);
                        assert_eq!(
                            e.document.prefix(1024).unwrap(),
                            source.replace("原文", "中文")
                        );
                        e.undo(window, cx);
                    } else {
                        e.unmark_text(window, cx);
                    }
                    assert_eq!(e.document.prefix(1024).unwrap(), source);
                    assert!(!e.document.is_dirty());
                }
            })
        });
    }

    #[gpui::test]
    async fn unsaved_close_three_button_prompt(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            ShortcutView {
                focus,
                last_action: StdRc::new(Cell::new("")),
            }
        });

        for (label, expected) in [
            (unsaved_prompt::LABEL_SAVE, unsaved_prompt::SAVE),
            (unsaved_prompt::LABEL_DISCARD, unsaved_prompt::DISCARD),
            (unsaved_prompt::LABEL_CANCEL, unsaved_prompt::CANCEL),
        ] {
            let rx = cx.update(|window, cx| {
                let btns = unsaved_prompt::buttons();
                window.prompt(
                    gpui::PromptLevel::Warning,
                    "有未保存的修改",
                    Some("关闭标签前是否保存本标签未保存的修改？"),
                    &btns,
                    cx,
                )
            });
            cx.simulate_prompt_answer(label);
            let got = rx.await.expect("prompt answered");
            assert_eq!(got, expected);
        }
    }

    #[gpui::test]
    fn auto_pair_handles_cjk_boundaries_and_ime_coexistence(cx: &mut TestAppContext) {
        seed_editor_themes(cx);
        use gpui::EntityInputHandler;
        use papyrus_core::Document;
        use papyrus_editor::Editor;

        let (editor, cx) = cx.add_window_view(|window, cx| {
            let mut e = Editor::new(Document::new("中文测试"), cx);
            e.auto_pair_brackets = true;
            e.auto_pair_markdown = true;
            e.focus_handle(cx).focus(window, cx);
            e
        });
        cx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                // Caret at 0, right before multi-byte Chinese char "中" (3 bytes).
                // Symmetric markdown delimiter `*` must NOT panic or fail char boundary
                // and must NOT auto-pair before alphanumeric/CJK char "中".
                e.replace_text_in_range(None, "*", window, cx);
                assert_eq!(e.document.prefix(64).unwrap(), "*中文测试");

                // Undo back to "中文测试", move to end, test Chinese full-width brackets.
                e.undo(window, cx);
                assert_eq!(e.document.prefix(64).unwrap(), "中文测试");
                e.reveal(e.document.len()..e.document.len(), window, cx);
                e.replace_text_in_range(None, "（", window, cx);
                assert_eq!(e.document.prefix(64).unwrap(), "中文测试（）");
                e.replace_text_in_range(None, "内容", window, cx);
                e.replace_text_in_range(None, "）", window, cx);
                assert_eq!(e.document.prefix(64).unwrap(), "中文测试（内容）");

                // Active IME preedit must never leak raw pinyin into document on apply_edit_plan.
                e.replace_and_mark_text_in_range(None, "pinyin", Some(6..6), window, cx);
                assert!(e.is_composing());
                let base_ver = e.document.version();
                let end = e.document.len();
                let plan = papyrus_core::EditPlan {
                    base_version: base_ver,
                    edits: vec![papyrus_core::Edit {
                        range: end..end,
                        text: "!".into(),
                    }],
                    selection_after: Some((
                        papyrus_core::BytePos(end + 1),
                        papyrus_core::BytePos(end + 1),
                    )),
                };
                e.apply_edit_plan(plan, window, cx).unwrap();
                assert!(!e.is_composing());
                assert_eq!(e.document.prefix(64).unwrap(), "中文测试（内容）!");
            })
        });
    }

    #[test]
    fn cjk_word_count_and_reading_time() {
        let stats = count_words_cjk("你好世界 hello world\n第二行");
        assert_eq!(stats.words, 9); // 4 + 2 + 3
        assert_eq!(stats.lines, 2);
        assert_eq!(reading_time_label(stats.words, 382), "阅读 ≤ 1 分钟");
        assert_eq!(reading_time_label(1000, 382), "阅读约 2 分钟");
    }
}
