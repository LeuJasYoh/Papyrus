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
        self.cancel();
        self.changed(window, cx);
    }
    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.top = self.source_offset(self.top);
        if let Some(c) = self.composition.take() {
            if text.is_empty() {
                self.changed(window, cx);
                return;
            }
            self.update_text(c.original, text, window, cx);
            return;
        }
        let range = match range {
            Some(r) => match self.bytes_for_utf16_range(r) {
                Some(r) => r,
                None => return,
            },
            None => self.range(),
        };
        if !self.single_line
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
            self.cancel();
            self.changed(window, cx);
            return;
        }
        // Keep the existing mark until range validation succeeds. A rejected
        // update must not discard the IME's still-active replacement range.
        let original = if let Some(c) = &self.composition {
            c.original.clone()
        } else if let Some(r) = range {
            let Some(r) = self.bytes_for_utf16_range(r) else {
                return;
            };
            r
        } else {
            self.range()
        };
        if !self.check_edit_range(&original, cx) {
            self.changed(window, cx);
            return;
        }
        let selection = selected
            .filter(|r| r.start <= r.end)
            .and_then(|r| Some(utf16_byte(text, r.start)?..utf16_byte(text, r.end)?))
            .unwrap_or(text.len() as u64..text.len() as u64);
        self.composition = Some(Composition {
            original,
            text: text.to_owned(),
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
