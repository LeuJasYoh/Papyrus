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
            // Do not silently lose pending IME preedit; commit it first as its own step.
            if let Some(comp) = self.composition.take()
                && !comp.text.is_empty()
            {
                let change = self.document.replace(comp.original, &comp.text)?;
                self.note_change(&change);
            }
        }
        let (change, sel) = self.document.apply_plan(plan)?;
        self.note_change(&change);
        self.top = change.map.map(self.top, Affinity::Left);
        self.pin = None;
        self.editing_line = None;
        if let Some((a, b)) = sel {
            self.anchor = a.0;
            self.caret = b.0;
        }
        self.changed(window, cx);
        Ok(())
    }

    /// Strips common inline Markdown formatting delimiters from the active
    /// selection (`Ctrl+\` — Format -> Clear Format) as a single undoable step.
    pub fn clear_format(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.is_preview() || self.read_only || !self.document.is_writable() {
            return;
        }
        let range = self.range();
        if range.is_empty() {
            return;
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
        if let Some(plan) = format_ops::set_heading_level(&self.document, self.caret, level) {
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
        if let Some(plan) =
            format_ops::indent_line(&self.document, self.caret, self.indent_size, outdent)
        {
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
        if let Some(range) = format_ops::select_line_range(&self.document, self.caret) {
            self.anchor = range.start;
            self.caret = range.end;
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
}
