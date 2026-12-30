//! Structural editing commands and clipboard operations.
use super::*;

impl Editor {
    /// Single entry point for structural/format edits: commits any pending IME
    /// preedit cleanly before applying `plan` as an isolated single-step undo
    /// transaction and restoring `selection_after`.
    pub fn apply_edit_plan(
        &mut self,
        plan: papyrus_core::EditPlan,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> std::io::Result<()> {
        if self.read_only || !self.document.is_writable() {
            self.status = "只读文档".into();
            cx.notify();
            return Ok(());
        }
        if self.composition.is_some() {
            // Clear uncommitted IME preedit without polluting the durable document
            // or shifting `base_version` / byte offsets expected by `plan`.
            self.cancel();
        }
        let (change, sel) = self.document.apply_plan(plan)?;
        self.note_change(&change);
        self.top = self.clamp_edit_pos(change.map.map(self.top, Affinity::Left));
        self.pin = None;
        self.editing_line = None;
        if let Some((a, b)) = sel {
            self.anchor = self.clamp_edit_pos(a.0);
            self.caret = self.clamp_edit_pos(b.0);
        } else {
            self.anchor = self.clamp_edit_pos(change.map.map(self.anchor, Affinity::Right));
            self.caret = self.clamp_edit_pos(change.map.map(self.caret, Affinity::Right));
        }
        self.changed(window, cx);
        Ok(())
    }

    pub fn select_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel();
        if self.grid_select(window, cx) {
            return;
        }
        self.anchor = 0;
        self.move_to(self.document.len(), true, window, cx);
    }

    /// Strips common inline Markdown formatting delimiters from the active
    /// selection (`Ctrl+\` — Format -> Clear Format) as a single undoable step.
    /// Also unwraps surrounding paired delimiters immediately hugging the selection.
    pub fn clear_format(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.is_preview() || self.read_only || !self.document.is_writable() {
            return;
        }
        let mut range = self.range();
        if range.is_empty() {
            return;
        }
        // Expand range over paired delimiters hugging the selection (e.g. after Ctrl+B).
        for (open, close) in [
            ("<u>", "</u>"),
            ("**", "**"),
            ("__", "__"),
            ("~~", "~~"),
            ("==", "=="),
            ("`", "`"),
            ("*", "*"),
            ("_", "_"),
            ("^", "^"),
            ("~", "~"),
        ] {
            let ol = open.len() as u64;
            let cl = close.len() as u64;
            if range.start >= ol
                && range.end + cl <= self.document.len()
                && self
                    .document
                    .read(range.start - ol..range.start)
                    .ok()
                    .as_deref()
                    == Some(open)
                && self
                    .document
                    .read(range.end..range.end + cl)
                    .ok()
                    .as_deref()
                    == Some(close)
            {
                range = range.start - ol..range.end + cl;
            }
        }
        let Ok(selected) = self.document.read(range.clone()) else {
            return;
        };
        let stripped = strip_inline_markdown_markers(&selected);
        if stripped == selected {
            return;
        }
        let end = papyrus_core::BytePos(range.start + stripped.len() as u64);
        let plan = papyrus_core::EditPlan {
            base_version: self.document.version(),
            edits: vec![papyrus_core::Edit {
                range: range.clone(),
                text: stripped,
            }],
            selection_after: Some((papyrus_core::BytePos(range.start), end)),
        };
        if let Err(err) = self.apply_edit_plan(plan, window, cx) {
            self.status = err.to_string();
            cx.notify();
        }
    }

    pub fn set_heading(&mut self, level: u8, window: &Window, cx: &mut Context<Self>) {
        if !self.is_preview() {
            return;
        }
        let setext = self.heading_style == papyrus_config::HeadingStyle::Setext;
        let nl = self.preferred_newline.clone();
        if let Some(plan) =
            format_ops::set_heading_level_with_style(&self.document, self.caret, level, setext, &nl)
        {
            let _ = self.apply_edit_plan(plan, window, cx);
        }
    }

    pub fn adjust_heading(&mut self, increase: bool, window: &Window, cx: &mut Context<Self>) {
        if !self.is_preview() {
            return;
        }
        if let Some(plan) = format_ops::adjust_heading_level(&self.document, self.caret, increase) {
            let _ = self.apply_edit_plan(plan, window, cx);
        }
    }

    pub fn toggle_line_prefix(&mut self, prefix: &str, window: &Window, cx: &mut Context<Self>) {
        if !self.is_preview() {
            return;
        }
        if let Some(plan) = format_ops::toggle_line_prefix(&self.document, self.caret, prefix) {
            let _ = self.apply_edit_plan(plan, window, cx);
        }
    }

    pub fn toggle_task_status(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.is_preview() {
            return;
        }
        if let Some(plan) = format_ops::toggle_task_status(&self.document, self.caret) {
            let _ = self.apply_edit_plan(plan, window, cx);
        }
    }

    pub fn indent_list(&mut self, outdent: bool, window: &Window, cx: &mut Context<Self>) {
        if !self.is_preview() {
            return;
        }
        if let Some(plan) = format_ops::indent_line_aligned(
            &self.document,
            self.caret,
            self.indent_size,
            self.align_list_indent,
            outdent,
        ) {
            let _ = self.apply_edit_plan(plan, window, cx);
        }
    }

    pub fn toggle_inline_style(
        &mut self,
        open: &str,
        close: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_preview() {
            return;
        }
        if let Some(plan) =
            format_ops::toggle_inline_wrap(&self.document, self.range(), open, close)
        {
            let _ = self.apply_edit_plan(plan, window, cx);
        }
    }

    pub fn insert_link(&mut self, is_image: bool, window: &Window, cx: &mut Context<Self>) {
        if !self.is_preview() {
            return;
        }
        if let Some(plan) = format_ops::insert_link_or_image(&self.document, self.range(), is_image)
        {
            let _ = self.apply_edit_plan(plan, window, cx);
        }
    }

    pub fn insert_fenced(&mut self, fence: &str, window: &Window, cx: &mut Context<Self>) {
        if !self.is_preview() {
            return;
        }
        let nl = self.preferred_newline.clone();
        if let Some(plan) =
            format_ops::insert_fenced_block(&self.document, self.range(), fence, &nl)
        {
            let _ = self.apply_edit_plan(plan, window, cx);
        }
    }

    pub fn insert_default_table(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.is_preview() {
            return;
        }
        let nl = self.preferred_newline.clone();
        let plan = format_ops::insert_table(&self.document, self.caret, 3, 4, &nl);
        let _ = self.apply_edit_plan(plan, window, cx);
    }

    pub fn insert_hr(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.is_preview() {
            return;
        }
        let nl = self.preferred_newline.clone();
        let plan = format_ops::insert_hr(&self.document, self.caret, &nl);
        let _ = self.apply_edit_plan(plan, window, cx);
    }

    pub fn insert_alert(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.is_preview() {
            return;
        }
        let nl = self.preferred_newline.clone();
        let range = self.range();
        let body = if !range.is_empty() {
            self.document.read(range.clone()).unwrap_or_default()
        } else {
            String::new()
        };
        let snippet = format!("> [!NOTE]{nl}> {body}");
        let caret_after = papyrus_core::BytePos(range.start + snippet.len() as u64);
        let plan = papyrus_core::EditPlan {
            base_version: self.document.version(),
            edits: vec![papyrus_core::Edit {
                range,
                text: snippet,
            }],
            selection_after: Some((caret_after, caret_after)),
        };
        let _ = self.apply_edit_plan(plan, window, cx);
    }

    pub fn move_current_line(&mut self, up: bool, window: &Window, cx: &mut Context<Self>) {
        if !self.is_preview() {
            return;
        }
        let nl = self.preferred_newline.clone();
        if let Some(plan) = format_ops::move_line(&self.document, self.caret, up, &nl) {
            let _ = self.apply_edit_plan(plan, window, cx);
        }
    }

    pub fn select_current_line(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.cancel();
        if let Some(range) = format_ops::select_line_range(&self.document, self.caret) {
            self.anchor = self.clamp_edit_pos(range.start);
            self.caret = self.clamp_edit_pos(range.end);
            self.changed(window, cx);
        }
    }

    pub fn copy_as_markdown(&mut self, cx: &mut Context<Self>) {
        let range = self.effective_copy_range();
        if let Some(r) = range
            && let Ok(text) = self.document.read(r)
        {
            let _ = papyrus_platform::clipboard::write_clipboard_text_and_html(&text, None);
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    pub fn copy_as_html(&mut self, cx: &mut Context<Self>) {
        let range = self.effective_copy_range();
        if let Some(r) = range
            && let Ok(md) = self.document.read(r)
            && let Ok(html) = papyrus_media::export::html(&md, self.path.as_deref())
        {
            let _ = papyrus_platform::clipboard::write_clipboard_text_and_html(&html, Some(&html));
            cx.write_to_clipboard(ClipboardItem::new_string(html));
        }
    }

    pub fn copy_as_plain_text(&mut self, cx: &mut Context<Self>) {
        let range = self.effective_copy_range();
        if let Some(r) = range
            && let Ok(md) = self.document.read(r)
        {
            let plain = strip_inline_markdown_markers(&md);
            let _ = papyrus_platform::clipboard::write_clipboard_text_and_html(&plain, None);
            cx.write_to_clipboard(ClipboardItem::new_string(plain));
        }
    }

    pub fn paste_as_plain_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel();
        if let Ok(snap) = papyrus_platform::clipboard::read_clipboard_text_and_html()
            && let Some(plain) = snap.plain_text
        {
            self.update_text(self.range(), &plain, window, cx);
            return;
        }
        self.paste(window, cx);
    }

    pub fn has_selection(&self) -> bool {
        !self.range().is_empty()
    }

    pub(super) fn effective_copy_range(&self) -> Option<Range<u64>> {
        let r = self.range();
        if !r.is_empty() {
            return Some(r);
        }
        if self.line_wise_copy_cut {
            format_ops::select_line_range(&self.document, self.caret)
        } else {
            None
        }
    }

    pub(super) fn effective_cut_range(&self) -> Range<u64> {
        let r = self.range();
        if !r.is_empty() {
            return r;
        }
        if self.line_wise_copy_cut
            && let Some(line) = format_ops::select_line_range(&self.document, self.caret)
        {
            let mut end = line.end;
            let len = self.document.len();
            if end + 2 <= len && self.document.read(end..end + 2).ok().as_deref() == Some("\r\n") {
                end += 2;
            } else if end < len && self.document.read(end..end + 1).ok().as_deref() == Some("\n") {
                end += 1;
            }
            return line.start..end;
        }
        r
    }
}
