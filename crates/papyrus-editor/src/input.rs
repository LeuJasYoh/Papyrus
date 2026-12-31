//! GPUI actions and pointer handling.
use super::*;

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.request_parse(window, cx);
        if self.focus_subscription.is_none() {
            self.activation = Some(cx.observe_window_activation(window, |_, _, cx| cx.notify()));
            self.focus_subscription =
                Some(
                    cx.on_focus_out(&self.focus, window, |editor, _, window, cx| {
                        // Preserve uncommitted IME composition when focus leaves
                        // transiently (e.g. menus or popovers); only clear drag selection.
                        editor.selecting = false;
                        editor.editing_line = None;
                        editor.changed(window, cx);
                    }),
                );
        }
        div()
            .size_full()
            .overflow_hidden()
            .id("source-editor")
            .role(Role::MultilineTextInput)
            .aria_label("Markdown 源码编辑区")
            .track_focus(&self.focus)
            .key_context("PapyrusEditor")
            .cursor(CursorStyle::IBeam)
            .bg(rgb(self.theme().page_bg.to_u32_rgb()))
            .on_action(
                cx.listener(|e: &mut Self, _: &Left, w, c| e.move_horizontal(false, false, w, c)),
            )
            .on_action(
                cx.listener(|e: &mut Self, _: &Right, w, c| e.move_horizontal(true, false, w, c)),
            )
            .on_action(
                cx.listener(|e: &mut Self, _: &WordLeft, w, c| e.move_word(false, false, w, c)),
            )
            .on_action(
                cx.listener(|e: &mut Self, _: &WordRight, w, c| e.move_word(true, false, w, c)),
            )
            .on_action(cx.listener(|e: &mut Self, _: &SelectLeft, w, c| {
                e.move_horizontal(false, true, w, c)
            }))
            .on_action(cx.listener(|e: &mut Self, _: &SelectRight, w, c| {
                e.move_horizontal(true, true, w, c)
            }))
            .on_action(
                cx.listener(|e: &mut Self, _: &SelectWordLeft, w, c| {
                    e.move_word(false, true, w, c)
                }),
            )
            .on_action(
                cx.listener(|e: &mut Self, _: &SelectWordRight, w, c| {
                    e.move_word(true, true, w, c)
                }),
            )
            .on_action(cx.listener(|e: &mut Self, _: &Up, w, c| {
                if e.completion_active {
                    c.emit(CompletionKey(CompletionAction::Up));
                } else if e.single_line {
                    c.emit(ArrowVertical { up: true });
                } else {
                    e.move_vertical(false, false, w, c);
                }
            }))
            .on_action(cx.listener(|e: &mut Self, _: &Down, w, c| {
                if e.completion_active {
                    c.emit(CompletionKey(CompletionAction::Down));
                } else if e.single_line {
                    c.emit(ArrowVertical { up: false });
                } else {
                    e.move_vertical(true, false, w, c);
                }
            }))
            .on_action(
                cx.listener(|e: &mut Self, _: &SelectUp, w, c| e.move_vertical(false, true, w, c)),
            )
            .on_action(
                cx.listener(|e: &mut Self, _: &SelectDown, w, c| e.move_vertical(true, true, w, c)),
            )
            .on_action(cx.listener(|e: &mut Self, _: &Home, w, c| e.line_edge(false, false, w, c)))
            .on_action(cx.listener(|e: &mut Self, _: &End, w, c| e.line_edge(true, false, w, c)))
            .on_action(
                cx.listener(|e: &mut Self, _: &SelectHome, w, c| e.line_edge(false, true, w, c)),
            )
            .on_action(
                cx.listener(|e: &mut Self, _: &SelectEnd, w, c| e.line_edge(true, true, w, c)),
            )
            .on_action(
                cx.listener(|e: &mut Self, _: &DocumentStart, w, c| e.move_to(0, false, w, c)),
            )
            .on_action(cx.listener(|e: &mut Self, _: &DocumentEnd, w, c| {
                e.move_to(e.document.len(), false, w, c)
            }))
            .on_action(
                cx.listener(|e: &mut Self, _: &SelectDocumentStart, w, c| e.move_to(0, true, w, c)),
            )
            .on_action(cx.listener(|e: &mut Self, _: &SelectDocumentEnd, w, c| {
                e.move_to(e.document.len(), true, w, c)
            }))
            .on_action(cx.listener(|e: &mut Self, _: &SelectAll, w, c| {
                e.cancel();
                if e.grid_select(w, c) {
                    return;
                }
                e.anchor = 0;
                e.move_to(e.document.len(), true, w, c);
            }))
            .on_action(
                cx.listener(|e: &mut Self, _: &Backspace, w, c| e.delete_direction(false, w, c)),
            )
            .on_action(cx.listener(|e: &mut Self, _: &Delete, w, c| e.delete_direction(true, w, c)))
            .on_action(
                cx.listener(|e: &mut Self, _: &DeleteWordBackward, w, c| {
                    e.delete_word(false, w, c)
                }),
            )
            .on_action(
                cx.listener(|e: &mut Self, _: &DeleteWordForward, w, c| e.delete_word(true, w, c)),
            )
            .on_action(cx.listener(|e: &mut Self, _: &Newline, w, c| {
                if e.completion_active {
                    c.emit(CompletionKey(CompletionAction::Accept));
                } else if e.single_line {
                    c.emit(Submit);
                } else if !e.grid_key(grid::Key::Enter, w, c) {
                    e.insert_line(false, w, c)
                }
            }))
            .on_action(cx.listener(|e: &mut Self, _: &ExitBlock, w, c| {
                if e.single_line {
                    c.emit(Submit);
                } else if !e.grid_key(grid::Key::Enter, w, c) {
                    e.exit_current_block(w, c)
                }
            }))
            .on_action(cx.listener(|e: &mut Self, _: &SoftBreak, w, c| {
                if !e.grid_key(grid::Key::Break, w, c) {
                    e.insert_line(true, w, c)
                }
            }))
            .on_action(cx.listener(|e: &mut Self, _: &BackTab, w, c| {
                if !e.grid_key(grid::Key::Back, w, c) && !e.single_line {
                    let spaces = if e.code_block_at(e.caret).is_some() {
                        4
                    } else {
                        e.indent_size
                    };
                    if let Some(plan) = format_ops::indent_line(&e.document, e.caret, spaces, true)
                    {
                        let _ = e.apply_edit_plan(plan, w, c);
                    }
                }
            }))
            .on_action(cx.listener(|e: &mut Self, _: &Tab, w, c| {
                if e.completion_active {
                    c.emit(CompletionKey(CompletionAction::Accept));
                    return;
                }
                e.cancel();
                if !e.grid_key(grid::Key::Next, w, c) {
                    if !e.single_line
                        && e.code_block_at(e.caret).is_some()
                        && let Some(plan) = format_ops::indent_line(&e.document, e.caret, 4, false)
                    {
                        let _ = e.apply_edit_plan(plan, w, c);
                        return;
                    }
                    if !e.single_line
                        && e.is_preview()
                        && e.is_in_list()
                        && let Some(plan) = format_ops::indent_line_aligned(
                            &e.document,
                            e.caret,
                            e.indent_size,
                            e.align_list_indent,
                            false,
                        )
                    {
                        let _ = e.apply_edit_plan(plan, w, c);
                        return;
                    }
                    e.update_text(e.range(), "\t", w, c);
                }
            }))
            .on_action(cx.listener(|e: &mut Self, _: &Undo, w, c| e.undo(w, c)))
            .on_action(cx.listener(|e: &mut Self, _: &Redo, w, c| e.redo(w, c)))
            .on_action(cx.listener(|e: &mut Self, _: &Copy, _, c| {
                e.copy_selection(c);
            }))
            .on_action(cx.listener(|e: &mut Self, _: &Cut, w, c| {
                e.cancel();
                if !e.read_only
                    && e.document.is_writable()
                    && e.copy_selection(c)
                    && !e.grid_delete(w, c)
                {
                    let cut_range = e.effective_cut_range();
                    if !cut_range.is_empty() {
                        e.update_text(cut_range, "", w, c);
                    }
                }
            }))
            .on_action(cx.listener(|e: &mut Self, _: &Paste, w, c| {
                e.cancel();
                e.paste(w, c);
            }))
            .on_action(cx.listener(|e: &mut Self, _: &Cancel, w, c| {
                if e.completion_active {
                    c.emit(CompletionKey(CompletionAction::Dismiss));
                    return;
                }
                if e.marked().is_some() {
                    e.cancel();
                    papyrus_platform::cancel_active_ime_composition();
                    e.changed(w, c);
                } else if !e.range().is_empty() {
                    e.anchor = e.caret;
                    e.changed(w, c);
                } else {
                    c.propagate();
                }
            }))
            .on_action(cx.listener(|e: &mut Self, _: &FollowLink, w, c| {
                if !e.single_line {
                    if e.follow_footnote_at(e.caret, w, c) {
                        return;
                    }
                    c.emit(LinkFollowRequested { offset: e.caret });
                }
            }))
            .on_action(cx.listener(|e: &mut Self, _: &PageUp, _, c| {
                let step = (e.viewport - e.base_row_height()).max(e.base_row_height());
                e.scroll_pixels(-step);
                c.notify();
            }))
            .on_action(cx.listener(|e: &mut Self, _: &PageDown, _, c| {
                let step = (e.viewport - e.base_row_height()).max(e.base_row_height());
                e.scroll_pixels(step);
                c.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|e: &mut Self, m: &MouseDownEvent, w, c| {
                    w.focus(&e.focus, c);
                    if e.scrollbar.scrollable && e.scrollbar.track.contains(&m.position) {
                        let grab_offset = if e.scrollbar.thumb.contains(&m.position) {
                            f32::from(m.position.y - e.scrollbar.thumb.origin.y)
                        } else {
                            let half = f32::from(e.scrollbar.thumb.size.height) * 0.5;
                            e.scrub_scrollbar(m.position.y, half, c);
                            half
                        };
                        e.scrollbar_drag = Some(grab_offset);
                        c.notify();
                        return;
                    }
                    if e.is_preview()
                        && !e.single_line
                        && !m.modifiers.shift
                        && let Some(row) = e.rows.iter().find(|r| {
                            let hit_w = px(22. * e.zoom.factor());
                            m.position.y >= r.origin.y
                                && m.position.y <= r.origin.y + r.height
                                && m.position.x >= r.origin.x - px(4. * e.zoom.factor())
                                && m.position.x <= r.origin.x + hit_w
                                && (r.shape.text.starts_with("☐ ")
                                    || r.shape.text.starts_with("☑ "))
                        })
                    {
                        let start = e.source_offset(row.start);
                        if let Some(plan) = format_ops::toggle_task_status(&e.document, start) {
                            let _ = e.apply_edit_plan(plan, w, c);
                            return;
                        }
                    }
                    if e.is_preview()
                        && !e.single_line
                        && !m.modifiers.shift
                        && m.click_count == 1
                        && e.click_footnote_at_position(m.position, w, c)
                    {
                        return;
                    }
                    if !e.single_line
                        && m.modifiers.control
                        && let Some(at) = e.hit(m.position)
                    {
                        let offset = e.source_offset(at);
                        if e.follow_footnote_at(offset, w, c) {
                            return;
                        }
                        e.move_to(offset, false, w, c);
                        c.emit(LinkFollowRequested { offset });
                        return;
                    }
                    e.selecting = true;
                    if let Some(at) = e.hit(m.position) {
                        let offset = e.source_offset(at);
                        if m.click_count >= 3 {
                            e.selecting = false;
                            if let Some(line_range) =
                                format_ops::select_line_range(&e.document, offset)
                            {
                                e.anchor = line_range.start;
                                e.move_to(line_range.end, true, w, c);
                            }
                        } else if m.click_count == 2 {
                            e.selecting = false;
                            if let Some(word_range) = format_ops::word_range_at(&e.document, offset)
                            {
                                e.anchor = word_range.start;
                                e.move_to(word_range.end, true, w, c);
                            }
                        } else {
                            let y = e.row_for(at).map(|i| e.rows[i].origin.y);
                            e.move_to(offset, m.modifiers.shift, w, c);
                            e.pin = y.map(|y| (e.caret, y));
                        }
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|e: &mut Self, _: &MouseUpEvent, _, c| {
                    e.selecting = false;
                    if e.scrollbar_drag.take().is_some() {
                        c.notify();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|_e: &mut Self, event: &MouseDownEvent, _, c| {
                    c.stop_propagation();
                    c.emit(ContextMenuRequested(event.position));
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|e: &mut Self, _: &MouseUpEvent, _, c| {
                    e.selecting = false;
                    if e.scrollbar_drag.take().is_some() {
                        c.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|e: &mut Self, m: &MouseMoveEvent, w, c| {
                if let Some(grab_offset) = e.scrollbar_drag {
                    e.scrub_scrollbar(m.position.y, grab_offset, c);
                    return;
                }
                let hovered = e.scrollbar.scrollable && e.scrollbar.track.contains(&m.position);
                if hovered != e.scrollbar_hovered {
                    e.scrollbar_hovered = hovered;
                    c.notify();
                }
                if e.selecting {
                    let vp_h = e.viewport.max(100.);
                    let my = f32::from(m.position.y);
                    let top_edge = 54.0;
                    let bot_edge = vp_h - 18.0;
                    if my < top_edge {
                        e.scroll_pixels(-((top_edge - my).clamp(6., 48.)));
                    } else if my > bot_edge {
                        e.scroll_pixels((my - bot_edge).clamp(6., 48.));
                    }
                    if let Some(at) = e.hit(m.position) {
                        e.move_to(e.source_offset(at), true, w, c);
                    }
                }
            }))
            .on_scroll(cx.listener(|e: &mut Self, event: &ScrollEvent, _, c| {
                let row_h = e.base_row_height();
                let (dx_px, dy_px) = match event.delta {
                    ScrollDelta::Lines(p) => (p.x * row_h, p.y * row_h * 1.4),
                    ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
                };
                if event.modifiers.control && !e.single_line && e.zoom_by_ctrl_wheel && dy_px != 0.
                {
                    let now = std::time::Instant::now();
                    let detent = match event.delta {
                        ScrollDelta::Lines(p) => (p.y / 3.0).clamp(-3.0, 3.0),
                        ScrollDelta::Pixels(p) => (f32::from(p.y) / 60.0).clamp(-3.0, 3.0),
                    };
                    if detent != 0.0 {
                        let timed_out = e.wheel_zoom_at.is_some_and(|t| {
                            now.duration_since(t) > std::time::Duration::from_millis(300)
                        });
                        if timed_out || e.wheel_zoom_accum.signum() * detent.signum() < 0.0 {
                            e.wheel_zoom_accum = 0.0;
                        }
                        e.wheel_zoom_at = Some(now);
                        e.wheel_zoom_accum += detent;
                        let prev = e.zoom;
                        let mut next = prev;
                        while e.wheel_zoom_accum >= 1.0 {
                            e.wheel_zoom_accum -= 1.0;
                            next = e.zoom_in(c);
                        }
                        while e.wheel_zoom_accum <= -1.0 {
                            e.wheel_zoom_accum += 1.0;
                            next = e.zoom_out(c);
                        }
                        if next != prev {
                            c.emit(ZoomChanged(next));
                        }
                    }
                    return;
                }
                if event.modifiers.shift || dx_px.abs() > dy_px.abs() {
                    let shift_px = if event.modifiers.shift { dy_px } else { dx_px };
                    if let Some(row) = e
                        .rows
                        .iter()
                        .find(|r| r.cell.is_some_and(|b| b.contains(&event.position)))
                        && let Some(i) = e.grid.index(row.start)
                    {
                        let start = e.grid.0[i].table.source.start;
                        let old = e.table_scroll.filter(|s| s.0 == start).map_or(0., |s| s.1);
                        e.table_scroll = Some((start, (old - shift_px).max(0.)));
                    } else {
                        e.horizontal = (e.horizontal - px(shift_px)).max(px(0.));
                    }
                    e.follow_caret = false;
                } else if dy_px != 0. {
                    // Smooth sub-row pixel scrolling (positive delta.y scrolls up, decreasing skip).
                    let step = (-dy_px).clamp(-800., 800.);
                    e.scroll_pixels(step);
                }
                c.notify();
            }))
            .child(SourceSurface(cx.entity()))
    }
}
