//! Caret movement, deletion and history navigation.
use super::*;

impl Editor {
    fn step(&self, forward: bool) -> u64 {
        if forward {
            self.document
                .next_grapheme(self.caret)
                .unwrap_or(self.caret)
        } else {
            self.document
                .previous_grapheme(self.caret)
                .unwrap_or(self.caret)
        }
    }
    pub(super) fn move_horizontal(
        &mut self,
        forward: bool,
        extend: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let selection = self.range();
        if selection.is_empty()
            && let Some((t, r, c)) = self.active_grid()
        {
            let cell = &t.rows[r][c];
            if (forward && self.caret >= cell.end) || (!forward && self.caret <= cell.start) {
                let idx = r * t.cols() + c;
                if let Some(target) = idx.checked_add_signed(if forward { 1 } else { -1 })
                    && let Some(row) = t.rows.get(target / t.cols())
                {
                    let dest = &row[target % t.cols()];
                    self.move_to(
                        if forward { dest.start } else { dest.end },
                        extend,
                        window,
                        cx,
                    );
                } else {
                    self.grid_vertical(forward, extend, window, cx);
                }
                return;
            }
        }
        let next = if !extend && !selection.is_empty() {
            if forward {
                selection.end
            } else {
                selection.start
            }
        } else {
            self.step(forward)
        };
        self.move_to(next, extend, window, cx);
    }
    pub(super) fn move_word(
        &mut self,
        forward: bool,
        extend: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let next = format_ops::word_step(&self.document, self.caret, forward);
        self.move_to(next, extend, window, cx);
    }
    pub(super) fn delete_word(&mut self, forward: bool, window: &Window, cx: &mut Context<Self>) {
        self.cancel();
        let selection = self.range();
        if !selection.is_empty() {
            self.edit(selection, "", None, window, cx);
            return;
        }
        let other = format_ops::word_step(&self.document, self.caret, forward);
        let range = self.caret.min(other)..self.caret.max(other);
        if !range.is_empty() {
            self.edit(range, "", None, window, cx);
        }
    }
    pub(super) fn code_block_at(&self, pos: u64) -> Option<Range<u64>> {
        let (_, parsed, _) = self.parsed.as_ref()?;
        let idx = parsed.blocks.partition_point(|b| b.source.end <= pos);
        let block = parsed.blocks.get(idx)?;
        if block.kind == papyrus_markdown::BlockKind::Container(pulldown_cmark::TagEnd::CodeBlock)
            && block.source.start <= pos
            && pos <= block.source.end
        {
            Some(block.source.clone())
        } else {
            None
        }
    }
    pub(super) fn delete_direction(
        &mut self,
        forward: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel();
        let selection = self.range();
        if self.grid_delete(window, cx) {
            return;
        }
        if selection.is_empty()
            && let Some((t, r, c)) = self.active_grid()
        {
            let cell = &t.rows[r][c];
            if (forward && self.caret >= cell.end) || (!forward && self.caret <= cell.start) {
                return;
            }
        }
        if !forward
            && selection.is_empty()
            && !self.single_line
            && (self.auto_pair_brackets || self.auto_pair_markdown)
            && let Some(pair_range) = self.empty_auto_pair_around_caret()
        {
            self.edit(pair_range, "", None, window, cx);
            return;
        }
        if !forward
            && selection.is_empty()
            && self.is_preview()
            && !self.single_line
            && let Some(plan) = format_ops::smart_preview_backspace(
                &self.document,
                self.caret,
                self.code_block_at(self.caret).is_some(),
            )
        {
            if self.apply_edit_plan(plan, window, cx).is_ok() {
                self.editing_line = Some(self.line_start(self.caret));
            }
            return;
        }
        let grouped = selection.is_empty();
        let other = self.step(forward);
        let range = if selection.is_empty() {
            self.caret.min(other)..self.caret.max(other)
        } else {
            selection
        };
        if !range.is_empty() {
            self.edit(
                range,
                "",
                grouped.then_some(if forward {
                    EditGroup::Delete
                } else {
                    EditGroup::Backspace
                }),
                window,
                cx,
            );
        }
    }
    fn empty_auto_pair_around_caret(&self) -> Option<Range<u64>> {
        let caret = self.caret;
        if caret == 0 || caret >= self.document.len() {
            return None;
        }
        let prev = self.document.previous_grapheme(caret).ok()?;
        let next = self.document.next_grapheme(caret).ok()?;
        let left = self.document.read(prev..caret).ok()?;
        let right = self.document.read(caret..next).ok()?;
        let matched = (self.auto_pair_brackets
            && matches!(
                (left.as_str(), right.as_str()),
                ("(", ")")
                    | ("[", "]")
                    | ("{", "}")
                    | ("\"", "\"")
                    | ("（", "）")
                    | ("【", "】")
                    | ("「", "」")
                    | ("《", "》")
                    | ("“", "”")
            ))
            || (self.auto_pair_markdown
                && matches!(
                    (left.as_str(), right.as_str()),
                    ("`", "`") | ("*", "*") | ("_", "_") | ("~", "~")
                ));
        matched.then_some(prev..next)
    }

    pub fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.history(false, window, cx);
    }
    pub fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.history(true, window, cx);
    }
    fn history(&mut self, redo: bool, window: &Window, cx: &mut Context<Self>) {
        self.cancel();
        self.pin = None;
        if self.read_only || !self.document.is_writable() {
            return;
        }
        let previous_id = self.document.content_id();
        let result = if redo {
            self.document.redo()
        } else {
            self.document.undo()
        };
        match result {
            Ok(Some(change)) => {
                self.note_change(&change);
                self.caret = self.clamp_edit_pos(change.map.map(self.caret, Affinity::Right));
                self.anchor = self.caret;
                if !redo
                    && let Some((_, _, anchor, caret)) =
                        self.link_undo_selection
                            .iter()
                            .rev()
                            .find(|(before, after, _, _)| {
                                *before == change.content_id && *after == previous_id
                            })
                {
                    self.anchor = self.clamp_edit_pos(*anchor);
                    self.caret = self.clamp_edit_pos(*caret);
                }
                self.top = self
                    .clamp_edit_pos(change.map.map(self.top, Affinity::Left))
                    .min(self.caret);
                self.link_target = None;
                self.follow_caret = true;
                self.changed(window, cx);
            }
            Ok(None) => {}
            Err(e) => {
                self.status = e.to_string();
                cx.notify();
            }
        }
    }
}
