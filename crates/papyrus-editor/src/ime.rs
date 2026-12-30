//! Display offsets include preedit text. Document offsets refer to committed UTF-8.
use super::*;

impl Editor {
    pub(super) fn display_range(&self) -> Range<u64> {
        self.composition
            .as_ref()
            .map(|c| c.original.start + c.selection.start..c.original.start + c.selection.end)
            .unwrap_or_else(|| self.range())
    }
    pub(super) fn display_caret(&self) -> u64 {
        self.composition
            .as_ref()
            .map(|c| c.original.start + c.selection.end)
            .unwrap_or(self.caret)
    }
    pub(super) fn display_len(&self) -> u64 {
        self.document.len()
            - self
                .composition
                .as_ref()
                .map_or(0, |c| c.original.end - c.original.start)
            + self.composition.as_ref().map_or(0, |c| c.text.len() as u64)
    }
    pub(super) fn marked(&self) -> Option<Range<u64>> {
        self.composition
            .as_ref()
            .map(|c| c.original.start..c.original.start + c.text.len() as u64)
    }
    pub(super) fn display_read(&self, range: Range<u64>) -> Option<String> {
        if range.start > range.end || range.end > self.display_len() {
            return None;
        }
        let Some(c) = &self.composition else {
            return self.document.read(range).ok();
        };
        let a = c.original.start;
        let b = a + c.text.len() as u64;
        let mut result = String::new();
        if range.start < a {
            result.push_str(&self.document.read(range.start..range.end.min(a)).ok()?);
        }
        if range.start < b && range.end > a {
            result.push_str(
                c.text
                    .get((range.start.max(a) - a) as usize..(range.end.min(b) - a) as usize)?,
            );
        }
        if range.end > b {
            result.push_str(
                &self
                    .document
                    .read(c.original.end + range.start.max(b) - b..c.original.end + range.end - b)
                    .ok()?,
            );
        }
        Some(result)
    }
    fn to_utf16(&self, offset: u64) -> Option<usize> {
        if let Some(c) = &self.composition
            && offset >= c.original.start
        {
            let start = self.document.byte_to_utf16(c.original.start).ok()? as usize;
            let local = offset - c.original.start;
            if local <= c.text.len() as u64 {
                return Some(start + c.text.get(..local as usize)?.encode_utf16().count());
            }
            return Some(
                start
                    + c.text.encode_utf16().count()
                    + self
                        .document
                        .byte_to_utf16(c.original.end + local - c.text.len() as u64)
                        .ok()? as usize
                    - self.document.byte_to_utf16(c.original.end).ok()? as usize,
            );
        }
        Some(self.document.byte_to_utf16(offset).ok()? as usize)
    }
    fn byte_for_utf16(&self, offset: usize) -> Option<u64> {
        if let Some(c) = &self.composition {
            let start = self.document.byte_to_utf16(c.original.start).ok()? as usize;
            let len = c.text.encode_utf16().count();
            if offset >= start && offset <= start + len {
                return utf16_byte(&c.text, offset - start).map(|n| c.original.start + n);
            }
            if offset > start + len {
                return self
                    .document
                    .utf16_to_byte(
                        (offset - start - len
                            + self.document.byte_to_utf16(c.original.end).ok()? as usize)
                            as u64,
                    )
                    .ok()
                    .map(|n| c.original.start + c.text.len() as u64 + n - c.original.end);
            }
        }
        self.document.utf16_to_byte(offset as u64).ok()
    }
    fn bytes_for_utf16_range(&self, range: Range<usize>) -> Option<Range<u64>> {
        if range.start > range.end {
            return None;
        }
        Some(self.byte_for_utf16(range.start)?..self.byte_for_utf16(range.end)?)
    }
    fn to_utf16_range(&self, range: Range<u64>) -> Option<Range<usize>> {
        Some(self.to_utf16(range.start)?..self.to_utf16(range.end)?)
    }

    fn try_emoji_autocomplete(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.emoji_autocomplete || text != ":" || !self.range().is_empty() {
            return false;
        }
        let caret = self.caret;
        let win_start = caret.saturating_sub(32);
        let Ok((actual, slice)) = self.document.read_window(win_start..caret) else {
            return false;
        };
        let rel_end = (caret - actual.start) as usize;
        let before = &slice[..rel_end];
        let Some(open_rel) = before.rfind(':') else {
            return false;
        };
        let code = &before[open_rel + 1..];
        if code.is_empty()
            || !code
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'+')
        {
            return false;
        }
        let Some(emoji) = lookup_emoji_shortcode(code) else {
            return false;
        };
        let replace_start = actual.start + open_rel as u64;
        let next = replace_start + emoji.len() as u64;
        let plan = papyrus_core::EditPlan {
            base_version: self.document.version(),
            edits: vec![papyrus_core::Edit {
                range: replace_start..caret,
                text: emoji.to_string(),
            }],
            selection_after: Some((papyrus_core::BytePos(next), papyrus_core::BytePos(next))),
        };
        self.apply_edit_plan(plan, window, cx).is_ok()
    }

    fn next_char_at(&self, pos: u64) -> Option<char> {
        if pos >= self.document.len() {
            return None;
        }
        let end = (pos + 4).min(self.document.len());
        let (actual, text) = self.document.read_window(pos..end).ok()?;
        let rel = (pos - actual.start) as usize;
        text.get(rel..)?.chars().next()
    }

    fn try_auto_pair(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let mut chars = text.chars();
        let (Some(ch), None) = (chars.next(), chars.next()) else {
            return false;
        };
        let range = self.range();
        // Skip over an already-present closing bracket when typing the same closer.
        if self.auto_pair_brackets
            && range.is_empty()
            && matches!(ch, ')' | ']' | '}' | '）' | '】' | '」' | '》' | '”')
            && self.next_char_at(range.end) == Some(ch)
        {
            self.move_to(range.end + ch.len_utf8() as u64, false, window, cx);
            return true;
        }

        let bracket_close = self.auto_pair_brackets.then_some(match ch {
            '(' => Some(")"),
            '[' => Some("]"),
            '{' => Some("}"),
            '"' => Some("\""),
            '（' => Some("）"),
            '【' => Some("】"),
            '「' => Some("」"),
            '《' => Some("》"),
            '“' => Some("”"),
            _ => None,
        });
        let md_close = self.auto_pair_markdown.then_some(match ch {
            '`' => Some("`"),
            '*' => Some("*"),
            '_' => Some("_"),
            '~' => Some("~"),
            _ => None,
        });
        let Some(close) = bracket_close.flatten().or_else(|| md_close.flatten()) else {
            return false;
        };

        if !range.is_empty() {
            let Ok(selected) = self.document.read(range.clone()) else {
                return false;
            };
            let wrapped = format!("{text}{selected}{close}");
            let start = range.start + text.len() as u64;
            let end = start + selected.len() as u64;
            let plan = papyrus_core::EditPlan {
                base_version: self.document.version(),
                edits: vec![papyrus_core::Edit {
                    range,
                    text: wrapped,
                }],
                selection_after: Some((papyrus_core::BytePos(start), papyrus_core::BytePos(end))),
            };
            return self.apply_edit_plan(plan, window, cx).is_ok();
        }

        // For symmetric quotes/markdown delimiters, skip over an identical next char
        // and avoid auto-pairing immediately before alphanumeric/CJK characters.
        if matches!(ch, '"' | '`' | '*' | '_' | '~')
            && let Some(next_ch) = self.next_char_at(range.end)
        {
            if next_ch == ch {
                self.move_to(range.end + ch.len_utf8() as u64, false, window, cx);
                return true;
            }
            if next_ch.is_alphanumeric() {
                return false;
            }
        }

        let pair = format!("{text}{close}");
        let mid = papyrus_core::BytePos(range.start + text.len() as u64);
        let plan = papyrus_core::EditPlan {
            base_version: self.document.version(),
            edits: vec![papyrus_core::Edit { range, text: pair }],
            selection_after: Some((mid, mid)),
        };
        self.apply_edit_plan(plan, window, cx).is_ok()
    }
}
impl EntityInputHandler for Editor {
    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        !self.read_only && self.document.is_writable()
    }
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let bytes = self.bytes_for_utf16_range(range.clone())?;
        if bytes.end < bytes.start || bytes.end - bytes.start > 1024 * 1024 {
            return None;
        }
        let text = self.display_read(bytes)?;
        *adjusted = Some(range);
        Some(text)
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.to_utf16_range(self.display_range())?,
            reversed: self.composition.is_none() && self.caret < self.anchor,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.to_utf16_range(self.marked()?)
    }
    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.composition.is_some() {
            self.cancel();
            self.changed(window, cx);
        }
    }
    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Windows GPUI `handle_ime_composition_inner` calls `replace_text_in_range(None, "")`
        // when `WM_IME_COMPOSITION` arrives with `lparam == 0` (composition cancelled/empty).
        // Without an explicit platform replacement range, an empty string cancels preedit
        // (or is a no-op if already cancelled) and must never delete selected original text.
        if range.is_none() && text.is_empty() {
            if self.composition.is_some() {
                self.cancel();
                self.changed(window, cx);
            }
            return;
        }
        let explicit_disp = match range {
            Some(r) => match self.bytes_for_utf16_range(r) {
                Some(r) => Some(r),
                None => return,
            },
            None => None,
        };
        self.top = self.source_offset(self.top);
        if let Some(c) = self.composition.take() {
            let (doc_range, replacement) = if let Some(disp) = explicit_disp {
                resolve_display_range_against_composition(disp, &c, text)
            } else {
                (c.original, text.to_owned())
            };
            if replacement.is_empty() && doc_range.is_empty() {
                self.changed(window, cx);
                return;
            }
            self.update_text(doc_range, &replacement, window, cx);
            return;
        }
        let is_explicit = explicit_disp.is_some();
        let range = explicit_disp.unwrap_or_else(|| self.range());
        if range.is_empty() && text.is_empty() {
            return;
        }
        if !is_explicit
            && !self.single_line
            && !self.read_only
            && self.document.is_writable()
            && range == self.range()
            && (self.try_emoji_autocomplete(text, window, cx)
                || self.try_auto_pair(text, window, cx))
        {
            return;
        }
        let typing = range.is_empty() && !text.contains(['\r', '\n', '\t']);
        self.edit(range, text, typing.then_some(EditGroup::Typing), window, cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only || !self.document.is_writable() {
            return;
        }
        if text.is_empty() {
            if self.composition.is_some() {
                self.cancel();
                self.changed(window, cx);
            }
            return;
        }
        // Keep the existing mark until range validation succeeds. A rejected
        // update must not discard the IME's still-active replacement range.
        let explicit_disp = match range {
            Some(r) => {
                let Some(r) = self.bytes_for_utf16_range(r) else {
                    return;
                };
                Some(r)
            }
            None => None,
        };
        let (original, merged_text, prefix_bytes) = if let Some(c) = &self.composition {
            if let Some(disp) = explicit_disp {
                let a = c.original.start;
                let b = a + c.text.len() as u64;
                let keep_pre = if disp.start > a && disp.start < b {
                    c.text.get(..(disp.start - a) as usize).unwrap_or("")
                } else {
                    ""
                };
                let (doc_range, merged) = resolve_display_range_against_composition(disp, c, text);
                (doc_range, merged, keep_pre.len() as u64)
            } else {
                (c.original.clone(), text.to_owned(), 0)
            }
        } else if let Some(r) = explicit_disp {
            (r, text.to_owned(), 0)
        } else {
            (self.range(), text.to_owned(), 0)
        };
        if !self.check_edit_range(&original, cx) {
            self.changed(window, cx);
            return;
        }
        let selection = selected
            .filter(|r| r.start <= r.end)
            .and_then(|r| {
                Some(
                    prefix_bytes + utf16_byte(text, r.start)?
                        ..prefix_bytes + utf16_byte(text, r.end)?,
                )
            })
            .unwrap_or(merged_text.len() as u64..merged_text.len() as u64);
        self.composition = Some(Composition {
            original,
            text: merged_text,
            selection,
        });
        self.link_target = None;
        self.follow_caret = true;
        self.changed(window, cx);
    }
    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.bytes_for_utf16_range(range)?;
        let i = self.row_for(range.start)?;
        Some(self.rows[i].rect(range.start, range.end))
    }
    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.to_utf16(self.hit(p)?)
    }
    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(r) = self.bytes_for_utf16_range(range) {
            if let Some(c) = &mut self.composition {
                let a = c.original.start;
                if r.start >= a && r.end <= a + c.text.len() as u64 {
                    c.selection = r.start - a..r.end - a;
                    self.selection_changed(window, cx);
                }
                return;
            }
            self.anchor = r.start;
            self.move_to(r.end, true, window, cx);
        }
    }
    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        self.to_utf16(self.display_len())
    }
}

/// Maps a display-space byte range (which includes active preedit text) back to a
/// document-space byte range and merged replacement text when an IME composition is active.
fn resolve_display_range_against_composition(
    disp: Range<u64>,
    c: &Composition,
    text: &str,
) -> (Range<u64>, String) {
    let a = c.original.start;
    let b = a + c.text.len() as u64;
    if disp.end <= a {
        return (disp, text.to_owned());
    }
    if disp.start >= b {
        let start = c.original.end + (disp.start - b);
        let end = c.original.end + (disp.end - b);
        return (start..end, text.to_owned());
    }
    let doc_start = if disp.start <= a {
        disp.start
    } else {
        c.original.start
    };
    let doc_end = if disp.end >= b {
        c.original.end + (disp.end - b)
    } else {
        c.original.end
    };
    let keep_pre = if disp.start > a && disp.start < b {
        c.text.get(..(disp.start - a) as usize).unwrap_or("")
    } else {
        ""
    };
    let keep_suf = if disp.end > a && disp.end < b {
        c.text.get((disp.end - a) as usize..).unwrap_or("")
    } else {
        ""
    };
    (doc_start..doc_end, format!("{keep_pre}{text}{keep_suf}"))
}

fn lookup_emoji_shortcode(code: &str) -> Option<&'static str> {
    match code.to_ascii_lowercase().as_str() {
        "smile" | "grinning" => Some("😄"),
        "wink" => Some("😉"),
        "blush" => Some("😊"),
        "heart" => Some("❤️"),
        "thumbsup" | "+1" => Some("👍"),
        "thumbsdown" | "-1" => Some("👎"),
        "check" | "white_check_mark" => Some("✅"),
        "x" | "cross" => Some("❌"),
        "warning" => Some("⚠️"),
        "info" => Some("ℹ️"),
        "bulb" | "idea" => Some("💡"),
        "fire" => Some("🔥"),
        "star" => Some("⭐"),
        "sparkles" => Some("✨"),
        "rocket" => Some("🚀"),
        "tada" | "party" => Some("🎉"),
        "memo" | "note" => Some("📝"),
        "book" => Some("📖"),
        "bookmark" => Some("🔖"),
        "pin" | "pushpin" => Some("📌"),
        "link" => Some("🔗"),
        "lock" => Some("🔒"),
        "key" => Some("🔑"),
        "bug" => Some("🐛"),
        "wrench" => Some("🔧"),
        "gear" => Some("⚙️"),
        "clock" => Some("🕒"),
        "calendar" => Some("📅"),
        "folder" => Some("📁"),
        "page" => Some("📄"),
        "thinking" => Some("🤔"),
        "ok" => Some("👌"),
        "100" => Some("💯"),
        "clap" => Some("👏"),
        "wave" => Some("👋"),
        "coffee" => Some("☕"),
        "eyes" => Some("👀"),
        _ => None,
    }
}

#[cfg(test)]
mod unicode_tests {
    use crate::{Document, Editor};
    use gpui::{AppContext, Bounds, EntityInputHandler, point, px, size};
    use unicode_segmentation::UnicodeSegmentation;

    #[gpui::test]
    fn editing_respects_grapheme_clusters_across_combining_supplementary_and_emoji(
        cx: &mut gpui::TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        cx.update(|w, cx| {
            let samples = [
                "é|e\u{301}|a\u{308}\u{301}",
                "姓名 𠮷野 🥰 𠀀𪚥",
                "👨‍👩‍👧‍👦 👍🏽 🇨🇳 ✈︎ ✈️ 1️⃣",
            ];
            for sample in samples {
                let expected_boundaries: Vec<u64> = sample
                    .grapheme_indices(true)
                    .map(|(i, _)| i as u64)
                    .chain(std::iter::once(sample.len() as u64))
                    .collect();
                let editor = cx.new(|cx| Editor::new(Document::new(sample), cx));
                editor.update(cx, |e, cx| {
                    e.set_preview(false, cx);
                    // Right arrow steps strictly through extended grapheme boundaries.
                    let mut forward = vec![e.caret];
                    while e.caret < e.document.len() {
                        e.move_horizontal(true, false, w, cx);
                        forward.push(e.caret);
                    }
                    assert_eq!(forward, expected_boundaries, "Right steps for {sample:?}");

                    // Left arrow reverses through the exact same grapheme boundaries.
                    let mut backward = vec![e.caret];
                    while e.caret > 0 {
                        e.move_horizontal(false, false, w, cx);
                        backward.push(e.caret);
                    }
                    backward.reverse();
                    assert_eq!(backward, expected_boundaries, "Left steps for {sample:?}");

                    // Shift+Right selection selects one full grapheme at a time, Copy/Paste roundtrips.
                    e.move_horizontal(true, true, w, cx);
                    let first_grapheme = sample.graphemes(true).next().unwrap();
                    assert_eq!(e.document.read(e.range()).unwrap(), first_grapheme);
                    let copied = e.document.read(e.range()).unwrap();
                    e.move_to(e.document.len(), false, w, cx);
                    e.insert_line(false, w, cx);
                    e.update_text(e.range(), &copied, w, cx);
                    assert_eq!(
                        e.document.read(0..e.document.len()).unwrap(),
                        format!("{sample}\n{first_grapheme}")
                    );
                    e.undo(w, cx);
                    e.undo(w, cx);
                    assert_eq!(e.document.read(0..e.document.len()).unwrap(), sample);
                    e.redo(w, cx);
                    e.redo(w, cx);
                    assert_eq!(
                        e.document.read(0..e.document.len()).unwrap(),
                        format!("{sample}\n{first_grapheme}")
                    );
                    e.undo(w, cx);
                    e.undo(w, cx);

                    // Backspace from end deletes one complete grapheme cluster per press.
                    e.move_to(e.document.len(), false, w, cx);
                    let mut remaining_graphemes: Vec<&str> = sample.graphemes(true).collect();
                    while !remaining_graphemes.is_empty() {
                        remaining_graphemes.pop();
                        e.delete_direction(false, w, cx);
                        assert_eq!(
                            e.document.read(0..e.document.len()).unwrap(),
                            remaining_graphemes.concat(),
                            "Backspace for {sample:?}"
                        );
                    }
                    // Undo restores back to original text cleanly (grouped or step-by-step).
                    while e.document.can_undo() {
                        e.undo(w, cx);
                    }
                    assert_eq!(e.document.read(0..e.document.len()).unwrap(), sample);

                    // Delete from start deletes one complete grapheme cluster per press.
                    e.move_to(0, false, w, cx);
                    let mut forward_graphemes: std::collections::VecDeque<&str> =
                        sample.graphemes(true).collect();
                    while !forward_graphemes.is_empty() {
                        forward_graphemes.pop_front();
                        e.delete_direction(true, w, cx);
                        let expected: String = forward_graphemes.iter().copied().collect();
                        assert_eq!(
                            e.document.read(0..e.document.len()).unwrap(),
                            expected,
                            "Delete for {sample:?}"
                        );
                    }
                });
            }
        });
    }

    #[gpui::test]
    fn ime_preedit_update_cancel_blur_commit_undo_and_exact_platform_range_with_non_bmp(
        cx: &mut gpui::TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        cx.update(|w, cx| {
            let prefix = "𠮷野 🥰 👨‍👩‍👧‍👦 ";
            let prefix_u16 = prefix.encode_utf16().count();
            let editor = cx.new(|cx| Editor::new(Document::new(prefix), cx));
            editor.update(cx, |e, cx| {
                let bounds = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.)));
                e.move_to(prefix.len() as u64, false, w, cx);
                e.request_parse(w, cx);
                e.layout_surface(bounds, w, cx);

                // 1. Preedit start + update after non-BMP & ZWJ emoji.
                let base_ver = e.document.version();
                e.replace_and_mark_text_in_range(None, "ni", Some(2..2), w, cx);
                assert_eq!(e.marked_text_range(w, cx), Some(prefix_u16..prefix_u16 + 2));
                assert_eq!(
                    e.selected_text_range(false, w, cx).unwrap().range,
                    prefix_u16 + 2..prefix_u16 + 2
                );
                assert_eq!(e.text_length_utf16(w, cx), Some(prefix_u16 + 2));
                let mut adj = None;
                assert_eq!(
                    e.text_for_range(0..prefix_u16 + 2, &mut adj, w, cx)
                        .as_deref(),
                    Some("𠮷野 🥰 👨‍👩‍👧‍👦 ni")
                );

                // Update preedit with non-BMP emoji inside preedit.
                e.replace_and_mark_text_in_range(None, "ni🥰hao", Some(4..4), w, cx);
                let pre_u16 = "ni🥰hao".encode_utf16().count(); // 2 + 2 + 3 = 7
                assert_eq!(
                    e.marked_text_range(w, cx),
                    Some(prefix_u16..prefix_u16 + pre_u16)
                );
                assert_eq!(
                    e.selected_text_range(false, w, cx).unwrap().range,
                    prefix_u16 + 4..prefix_u16 + 4
                );
                assert_eq!(e.document.version(), base_ver);

                // Simulate transient blur (focus_out clears selecting/editing_line, keeps composition).
                e.selecting = false;
                e.editing_line = None;
                e.changed(w, cx);
                assert!(e.is_composing());
                assert_eq!(
                    e.marked_text_range(w, cx),
                    Some(prefix_u16..prefix_u16 + pre_u16)
                );

                // Cancel composition leaves durable document untouched.
                e.unmark_text(w, cx);
                assert!(!e.is_composing());
                assert_eq!(e.document.version(), base_ver);
                assert_eq!(e.document.read(0..e.document.len()).unwrap(), prefix);

                // Commit and undo.
                e.replace_and_mark_text_in_range(None, "nihao", Some(5..5), w, cx);
                e.replace_text_in_range(None, "你好𠮷", w, cx);
                assert!(!e.is_composing());
                assert_eq!(
                    e.document.read(0..e.document.len()).unwrap(),
                    format!("{prefix}你好𠮷")
                );
                assert_eq!(
                    e.selected_text_range(false, w, cx).unwrap().range,
                    prefix_u16 + 4..prefix_u16 + 4
                );
                e.undo(w, cx);
                assert_eq!(e.document.read(0..e.document.len()).unwrap(), prefix);
                assert_eq!(e.caret, prefix.len() as u64);
            });

            // 2. IME must obey platform-supplied replacement range strictly without widening
            //    to an entire grapheme cluster (e.g. replacing only U+0301 in "e\u{301}").
            let comb_ed = cx.new(|cx| Editor::new(Document::new("e\u{301}x"), cx));
            comb_ed.update(cx, |e, cx| {
                // UTF-16: 'e' = 0..1, '\u{301}' = 1..2, 'x' = 2..3.
                e.replace_and_mark_text_in_range(Some(1..2), "\u{308}", Some(1..1), w, cx);
                assert_eq!(e.marked_text_range(w, cx), Some(1..2));
                e.replace_text_in_range(None, "\u{308}", w, cx);
                assert_eq!(e.document.read(0..e.document.len()).unwrap(), "e\u{308}x");
            });

            // 3. Explicit platform replacement range during active composition must be obeyed
            //    (e.g. reconversion/expansion covering preceding non-BMP emoji).
            let reconv_ed = cx.new(|cx| Editor::new(Document::new("𠮷野 🥰"), cx));
            reconv_ed.update(cx, |e, cx| {
                // UTF-16: '𠮷'(0..2) '野'(2..3) ' '(3..4) '🥰'(4..6)
                e.move_to(e.document.len(), false, w, cx);
                e.replace_and_mark_text_in_range(None, "wo", Some(2..2), w, cx);
                // Platform replaces UTF-16 4..8 ('🥰' + "wo") with "我".
                e.replace_text_in_range(Some(4..8), "我", w, cx);
                assert_eq!(e.document.read(0..e.document.len()).unwrap(), "𠮷野 我");

                // Same for replace_and_mark_text_in_range expanding over preceding '野' (2..3) + ' '(3..4) + '我'(4..5).
                e.replace_and_mark_text_in_range(None, "a", Some(1..1), w, cx);
                // Display is "𠮷野 我a": '𠮷'(0..2) '野'(2..3) ' '(3..4) '我'(4..5) 'a'(5..6)
                e.replace_and_mark_text_in_range(Some(4..6), "们", Some(1..1), w, cx);
                e.replace_text_in_range(None, "们", w, cx);
                assert_eq!(e.document.read(0..e.document.len()).unwrap(), "𠮷野 们");
            });
        });
    }

    #[gpui::test]
    fn source_preview_toggle_cursor_mapping_with_supplementary_and_combining_marks(
        cx: &mut gpui::TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        cx.update(|w, cx| {
            let md = "# **𠮷野 🥰**\n\n- é|e\u{301}|a\u{308}\u{301}\n- [👨‍👩‍👧‍👦 👍🏽 🇨🇳 ✈︎ ✈️ 1️⃣](https://example.com) 𠀀𪚥\n";
            let editor = cx.new(|cx| Editor::new(Document::new(md), cx));
            editor.update(cx, |e, cx| {
                let bounds = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.)));
                let probe_offsets = [
                    md.find("𠮷").unwrap() as u64,
                    md.find("野").unwrap() as u64,
                    md.find("🥰").unwrap() as u64,
                    md.find("e\u{301}").unwrap() as u64,
                    md.find("a\u{308}\u{301}").unwrap() as u64,
                    md.find("👨‍👩‍👧‍👦").unwrap() as u64,
                    md.find("1️⃣").unwrap() as u64,
                    md.find("𠀀").unwrap() as u64,
                    md.find("𪚥").unwrap() as u64,
                ];
                for &pos in &probe_offsets {
                    e.move_to(pos, false, w, cx);
                    assert!(e.is_preview());
                    e.request_parse(w, cx);
                    let prev_paint = e.layout_surface(bounds, w, cx);
                    let prev_row = prev_paint
                        .rows
                        .iter()
                        .rfind(|r| pos >= r.start && pos <= r.end)
                        .expect("caret row in preview");
                    let prev_x = prev_row.x(pos);
                    assert!(f32::from(prev_x).is_finite());
                    let hit_pos = prev_row.hit(prev_x);
                    assert!(
                        md.is_char_boundary(hit_pos as usize),
                        "preview hit split UTF-8 at {hit_pos}"
                    );

                    // Toggle to source mode: caret source offset stays exact.
                    e.toggle_preview(w, cx);
                    assert!(!e.is_preview());
                    assert_eq!(e.caret, pos);
                    let src_paint = e.layout_surface(bounds, w, cx);
                    let src_row = src_paint
                        .rows
                        .iter()
                        .rfind(|r| pos >= r.start && pos <= r.end)
                        .expect("caret row in source");
                    let src_x = src_row.x(pos);
                    assert!(f32::from(src_x).is_finite());
                    let src_hit = src_row.hit(src_x);
                    assert_eq!(src_hit, pos, "source hit roundtrip for offset {pos}");

                    // Toggle back to preview mode: caret remains exact.
                    e.toggle_preview(w, cx);
                    assert!(e.is_preview());
                    assert_eq!(e.caret, pos);
                }
            });
        });
    }

    #[gpui::test]
    fn ime_cancel_preserves_original_text_across_selections_modes_and_structures(
        cx: &mut gpui::TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        cx.update(|w, cx| {
            // 1. Minimal Codex reproduction: source mode + select all + preedit + lparam==0 cancel.
            let editor = cx.new(|cx| Editor::new(Document::new("已有原文𠮷"), cx));
            editor.update(cx, |e, cx| {
                e.set_preview(false, cx);
                e.select_all(w, cx);
                let base_ver = e.document.version();
                let base_dirty = e.document.is_dirty();
                let base_can_undo = e.document.can_undo();
                let base_anchor = e.anchor;
                let base_caret = e.caret;

                e.replace_and_mark_text_in_range(None, "ni", Some(2..2), w, cx);
                assert!(e.is_composing());
                e.replace_text_in_range(None, "", w, cx);

                assert!(!e.is_composing());
                assert_eq!(
                    e.document.read(0..e.document.len()).unwrap(),
                    "已有原文𠮷",
                    "IME cancel with lparam==0 must never delete selected text"
                );
                assert_eq!(e.document.version(), base_ver);
                assert_eq!(e.document.is_dirty(), base_dirty);
                assert_eq!(e.document.can_undo(), base_can_undo);
                assert_eq!((e.anchor, e.caret), (base_anchor, base_caret));

                // 2. Stray/delayed lparam==0 after suspend() (tab switch) while selection remains.
                e.replace_and_mark_text_in_range(None, "hao", Some(3..3), w, cx);
                e.suspend(w, cx);
                assert!(!e.is_composing());
                e.replace_text_in_range(None, "", w, cx);
                assert_eq!(
                    e.document.read(0..e.document.len()).unwrap(),
                    "已有原文𠮷",
                    "Delayed lparam==0 after suspend must not delete active selection"
                );
                assert_eq!(e.document.version(), base_ver);
                assert!(!e.document.is_dirty());
                assert!(!e.document.can_undo());

                // 3. Empty preedit update cancels cleanly without mutating document.
                e.replace_and_mark_text_in_range(None, "ni", Some(2..2), w, cx);
                e.replace_and_mark_text_in_range(None, "", None, w, cx);
                assert!(!e.is_composing());
                assert_eq!(e.document.read(0..e.document.len()).unwrap(), "已有原文𠮷");
                assert_eq!(e.document.version(), base_ver);

                // 4. Formal commit still replaces the selected original text.
                e.replace_and_mark_text_in_range(None, "ni", Some(2..2), w, cx);
                e.replace_text_in_range(None, "替换文本", w, cx);
                assert_eq!(e.document.read(0..e.document.len()).unwrap(), "替换文本");
                e.undo(w, cx);
                assert_eq!(e.document.read(0..e.document.len()).unwrap(), "已有原文𠮷");
                assert!(!e.document.is_dirty());

                // 5. Explicit UTF-16 range deletion (Some(range), "") MUST still delete that range.
                // "已有原文𠮷": '已'(0..1) '有'(1..2) '原'(2..3) '文'(3..4) '𠮷'(4..6)
                e.move_to(0, false, w, cx);
                e.replace_text_in_range(Some(4..6), "", w, cx);
                assert_eq!(e.document.read(0..e.document.len()).unwrap(), "已有原文");
                e.undo(w, cx);
                assert_eq!(e.document.read(0..e.document.len()).unwrap(), "已有原文𠮷");

                // 6. Explicit UTF-16 range deletion during active composition deletes only the explicit range.
                e.move_to(e.document.len(), false, w, cx);
                e.replace_and_mark_text_in_range(None, "wo", Some(2..2), w, cx);
                // Display: "已有原文𠮷wo", UTF-16 4..8 is '𠮷' + "wo".
                e.replace_text_in_range(Some(4..8), "", w, cx);
                assert_eq!(e.document.read(0..e.document.len()).unwrap(), "已有原文");
                e.undo(w, cx);
                assert_eq!(e.document.read(0..e.document.len()).unwrap(), "已有原文𠮷");
            });

            // 7. Reversed selection, Emoji, combining marks, table cell, and link in both source & preview modes.
            let cases: &[(&str, &str)] = &[
                ("reversed-emoji", "前缀 👨‍👩‍👧‍👦 👍🏽 e\u{301}a\u{308}\u{301} 后缀"),
                (
                    "table-cell",
                    "| 列A | 列B |\n| --- | --- |\n| 1 | 已有𠮷单元 |\n",
                ),
                ("link", "查看 [已有链接𠮷](https://example.com) 说明"),
            ];
            for &(label, text) in cases {
                for preview in [false, true] {
                    let ed = cx.new(|cx| Editor::new(Document::new(text), cx));
                    ed.update(cx, |e, cx| {
                        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.)));
                        e.set_preview(preview, cx);
                        e.request_parse(w, cx);
                        e.layout_surface(bounds, w, cx);

                        // Select a meaningful substring in REVERSED direction (anchor > caret).
                        let (sel_start, sel_end) = if label == "table-cell" {
                            let s = text.find("已有𠮷单元").unwrap() as u64;
                            (s, s + "已有𠮷单元".len() as u64)
                        } else if label == "link" {
                            let s = text.find("已有链接𠮷").unwrap() as u64;
                            (s, s + "已有链接𠮷".len() as u64)
                        } else {
                            let s = text.find("👨‍👩‍👧‍👦").unwrap() as u64;
                            let end = text.find(" 后缀").unwrap() as u64;
                            (s, end)
                        };
                        e.anchor = sel_end;
                        e.caret = sel_start;
                        let base_ver = e.document.version();

                        e.replace_and_mark_text_in_range(None, "zhong", Some(5..5), w, cx);
                        assert!(e.is_composing());
                        // Simulate transient blur before cancel.
                        e.selecting = false;
                        e.editing_line = None;
                        e.changed(w, cx);
                        assert!(e.is_composing());

                        // Windows lparam==0 cancel.
                        e.replace_text_in_range(None, "", w, cx);
                        assert!(!e.is_composing());
                        assert_eq!(
                            e.document.read(0..e.document.len()).unwrap(),
                            text,
                            "{label} preview={preview}: IME cancel altered text"
                        );
                        assert_eq!(e.document.version(), base_ver);
                        assert!(!e.document.is_dirty());
                        assert!(!e.document.can_undo());
                        assert_eq!((e.anchor, e.caret), (sel_end, sel_start));
                    });
                }
            }
        });
    }

    #[gpui::test]
    fn edit_plan_replace_all_crlf_forming_edit_and_long_word_step_keep_valid_boundaries(
        cx: &mut gpui::TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        cx.update(|w, cx| {
            // 1. Replace All (selection_after: None) shrinking multibyte text must remap & clamp caret/anchor.
            let ed = cx.new(|cx| Editor::new(Document::new("中文中文中文"), cx));
            ed.update(cx, |e, cx| {
                e.move_to(e.document.len(), false, w, cx);
                let plan = papyrus_core::EditPlan {
                    base_version: e.document.version(),
                    edits: vec![papyrus_core::Edit {
                        range: 0..e.document.len(),
                        text: "aaa".into(),
                    }],
                    selection_after: None,
                };
                e.apply_edit_plan(plan, w, cx).unwrap();
                assert!(e.caret <= e.document.len());
                assert!(e.anchor <= e.document.len());
                // Subsequent typing and IME UTF-16 queries must succeed.
                e.replace_text_in_range(None, "!", w, cx);
                assert_eq!(e.document.read(0..e.document.len()).unwrap(), "aaa!");
            });

            // 2. Deleting "x" between "\r" and "\n" must not trap caret inside CRLF.
            let crlf_ed = cx.new(|cx| Editor::new(Document::new("\rx\n"), cx));
            crlf_ed.update(cx, |e, cx| {
                e.update_text(1..2, "", w, cx);
                assert_eq!(e.document.read(0..e.document.len()).unwrap(), "\r\n");
                // Caret snapped to 0 (before \r\n), never trapped at 1 (\r|\n).
                assert_eq!(e.caret, 0);
                e.move_horizontal(true, false, w, cx);
                assert_eq!(e.caret, 2);
                // Reveal with an interior CRLF offset also clamps safely.
                e.reveal(1..1, w, cx);
                assert_eq!(e.caret, 0);
            });

            // 3. Long repeated Regional Indicator flags (>512 bytes) never invert pairing parity in word_step.
            let flags = "🇨🇳".repeat(80); // 80 * 8 = 640 bytes > 512
            let doc = Document::new(&flags);
            let back = crate::format_ops::word_step(&doc, doc.len(), false);
            assert_eq!(
                back % 8,
                0,
                "backward word_step split Regional Indicator pair"
            );
            let fwd = crate::format_ops::word_step(&doc, 0, true);
            assert_eq!(
                fwd % 8,
                0,
                "forward word_step split Regional Indicator pair"
            );
        });
    }
}
