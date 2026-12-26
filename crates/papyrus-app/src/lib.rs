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
/// Shared by `main.rs` and B-layer `simulate_prompt_answer` tests.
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
mod poc_tests {
    use super::*;
    use gpui::{
        Context, FocusHandle, Focusable, Keystroke, Modifiers, TestAppContext, Window, actions,
        div, prelude::*,
    };
    use papyrus_commands::{OverlayAnchor, OverlayEntry, OverlayGroup, OverlayId, OverlayManager};
    use std::cell::Cell;
    use std::rc::Rc as StdRc;

    actions!(
        papyrus_poc,
        [
            PocZoomIn,
            PocZoomOut,
            PocActualSize,
            PocOrderedList,
            PocUnorderedList,
            PocInlineCode,
            PocStrike,
            PocOutline,
            PocArticles,
            PocFileTree,
        ]
    );

    struct PocView {
        focus: FocusHandle,
        last_action: StdRc<Cell<&'static str>>,
        ime_preedit: String,
        overlays: OverlayManager,
    }

    impl Focusable for PocView {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus.clone()
        }
    }

    impl Render for PocView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let last = self.last_action.clone();
            let mut root = div()
                .key_context("PapyrusEditor")
                .track_focus(&self.focus)
                .on_action(move |_: &PocZoomIn, _, _| last.set("zoom_in"));
            let last = self.last_action.clone();
            root = root.on_action(move |_: &PocZoomOut, _, _| last.set("zoom_out"));
            let last = self.last_action.clone();
            root = root.on_action(move |_: &PocActualSize, _, _| last.set("actual_size"));
            let last = self.last_action.clone();
            root = root.on_action(move |_: &PocOrderedList, _, _| last.set("ordered_list"));
            let last = self.last_action.clone();
            root = root.on_action(move |_: &PocUnorderedList, _, _| last.set("unordered_list"));
            let last = self.last_action.clone();
            root = root.on_action(move |_: &PocInlineCode, _, _| last.set("inline_code"));
            let last = self.last_action.clone();
            root = root.on_action(move |_: &PocStrike, _, _| last.set("strike"));
            let last = self.last_action.clone();
            root = root.on_action(move |_: &PocOutline, _, _| last.set("outline"));
            let last = self.last_action.clone();
            root = root.on_action(move |_: &PocArticles, _, _| last.set("articles"));
            let last = self.last_action.clone();
            root = root.on_action(move |_: &PocFileTree, _, _| last.set("file_tree"));
            root
        }
    }

    /// PoC 1: Verify `KeyBinding::load(..., use_key_equivalents=true)` binds all
    /// Shift+punctuation/digit shortcuts cleanly and verify Windows-normalized
    /// keystrokes (`shift=false` with shifted symbol) match when bound.
    #[gpui::test]
    fn poc1_shift_punctuation_and_digit_bindings_load_and_dispatch(cx: &mut TestAppContext) {
        let last_action = StdRc::new(Cell::new(""));
        let last_clone = last_action.clone();

        cx.update(|cx| {
            let specs: Vec<KeyBinding> = [
                ("ctrl-shift-=", PocZoomIn.boxed_clone()),
                ("ctrl-+", PocZoomIn.boxed_clone()),
                ("ctrl-shift--", PocZoomOut.boxed_clone()),
                ("ctrl-_", PocZoomOut.boxed_clone()),
                ("ctrl-shift-0", PocActualSize.boxed_clone()),
                ("ctrl-)", PocActualSize.boxed_clone()),
                ("ctrl-shift-1", PocOutline.boxed_clone()),
                ("ctrl-!", PocOutline.boxed_clone()),
                ("ctrl-shift-2", PocArticles.boxed_clone()),
                ("ctrl-@", PocArticles.boxed_clone()),
                ("ctrl-shift-3", PocFileTree.boxed_clone()),
                ("ctrl-#", PocFileTree.boxed_clone()),
                ("ctrl-shift-[", PocOrderedList.boxed_clone()),
                ("ctrl-{", PocOrderedList.boxed_clone()),
                ("ctrl-shift-]", PocUnorderedList.boxed_clone()),
                ("ctrl-}", PocUnorderedList.boxed_clone()),
                ("ctrl-shift-`", PocInlineCode.boxed_clone()),
                ("ctrl-~", PocInlineCode.boxed_clone()),
                ("alt-shift-5", PocStrike.boxed_clone()),
                ("alt-%", PocStrike.boxed_clone()),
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
            PocView {
                focus,
                last_action: last_clone,
                ime_preedit: String::new(),
                overlays: OverlayManager::new(),
            }
        });
        let _ = view;

        // Simulate Windows-normalized keystrokes (shift=false, shifted char key)
        // matching `gpui-pre-windows/src/keyboard.rs:154-156`.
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

    /// PoC 2: In-window self-drawn menu overlay (Route B) preserves editor focus
    /// and IME preedit text when opening menu and dismissing with Esc.
    #[gpui::test]
    fn poc2_in_window_menu_preserves_focus_and_ime_preedit(cx: &mut TestAppContext) {
        let last_action = StdRc::new(Cell::new(""));
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            PocView {
                focus,
                last_action,
                ime_preedit: "zhongwen".to_string(),
                overlays: OverlayManager::new(),
            }
        });

        view.update(cx, |v, cx| {
            v.overlays.open(OverlayEntry {
                id: OverlayId::TopMenu,
                group: OverlayGroup::Menu,
                anchor: OverlayAnchor::Viewport,
                dismiss_on_outside_click: true,
                blocks_background_editing: false,
            });
            cx.notify();
        });

        cx.update(|window, cx| {
            let v = view.read(cx);
            assert!(v.focus.is_focused(window));
            assert_eq!(v.ime_preedit, "zhongwen");
            assert!(v.overlays.is_open(OverlayId::TopMenu));
        });

        view.update(cx, |v, cx| {
            assert_eq!(v.overlays.on_escape(), Some(OverlayId::TopMenu));
            cx.notify();
        });

        cx.update(|window, cx| {
            let v = view.read(cx);
            assert!(v.focus.is_focused(window));
            assert_eq!(v.ime_preedit, "zhongwen");
            assert!(!v.overlays.is_open(OverlayId::TopMenu));
        });
    }

    /// Increment A B-layer test: 3-button unsaved close prompt (`保存 / 丢弃 / 取消`)
    /// verified via `simulate_prompt_answer` using shared button constants.
    #[gpui::test]
    async fn inc_a_unsaved_close_three_button_prompt(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            PocView {
                focus,
                last_action: StdRc::new(Cell::new("")),
                ime_preedit: String::new(),
                overlays: OverlayManager::new(),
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

    #[test]
    fn inc_a_cjk_word_count_and_reading_time() {
        let stats = count_words_cjk("你好世界 hello world\n第二行");
        assert_eq!(stats.words, 9); // 4 + 2 + 3
        assert_eq!(stats.lines, 2);
        assert_eq!(reading_time_label(stats.words, 382), "阅读 ≤ 1 分钟");
        assert_eq!(reading_time_label(1000, 382), "阅读约 2 分钟");
    }
}
