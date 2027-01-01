mod block;
mod inline;
mod shaping;
mod syntax;
mod table;

use super::*;
use inline::{Inline, InlineKind, inline_formulas};
use preview::{PreviewRow, RowDecor};
pub(super) use shaping::{ShapeCache, Stops};

pub(super) struct Cell {
    pub bounds: Bounds<Pixels>,
    pub selected: bool,
    pub header: bool,
    pub last_row: bool,
    pub active: bool,
}

pub(super) enum Decoration {
    NoteMarker {
        bounds: Bounds<Pixels>,
    },
    HeadingUnderline {
        bounds: Bounds<Pixels>,
    },
    CodeFenceRow {
        bounds: Bounds<Pixels>,
        top: bool,
        bottom: bool,
    },
    LeftBar {
        depth: u8,
        anchor: u64,
        bounds: Bounds<Pixels>,
        color: papyrus_theme::Color,
        bar_width: f32,
        tint_alpha: u8,
    },
    HorizontalRule {
        anchor: u64,
        bounds: Bounds<Pixels>,
    },
    GutterLabel {
        origin: Point<Pixels>,
        label: &'static str,
        font_size: Pixels,
        line_height: Pixels,
    },
    CodeLangTag {
        right_x: Pixels,
        top_y: Pixels,
        lang: String,
        font_size: Pixels,
        line_height: Pixels,
    },
    DiagnosticUnderline {
        bounds: Bounds<Pixels>,
    },
}

// Each laid-out block contributes two points (source byte, pixel top).
// A collapsed block can correspond to many source rows. Only the segment
// intersecting the viewport top is needed. Duplicate endpoints map to zero.
fn interpolate(value: f64, start: f64, end: f64, extent: f64) -> f64 {
    if end <= start {
        return 0.;
    }
    ((value - start) / (end - start)).clamp(0., 1.) * extent
}

fn plain(text: String, base: &TextRun, font_size: f32, line_height: f32) -> PreviewRow {
    PreviewRow {
        runs: vec![TextRun {
            len: text.len(),
            ..base.clone()
        }],
        text,
        boundaries: vec![],
        font_size: px(font_size),
        line_height,
        margin_top: 0.,
        margin_bottom: 0.,
        align: papyrus_markdown::table::ColumnAlign::Left,
        indent_x: 0.,
        right_inset_x: 0.,
        gutter_label: None,
        code_lang: None,
        collapsed: false,
        marks: vec![],
        notes: vec![],
        alerts: vec![],
        anchor: 0,
        note_definition: false,
        use_stroke: false,
        heading: false,
        decor: RowDecor::None,
    }
}

fn base(window: &Window, theme: &papyrus_theme::DocumentTheme, preview_mode: bool) -> TextRun {
    let mut font = window.text_style().font();
    font.family = if preview_mode {
        theme.body_font_family.clone().into()
    } else {
        theme.mono_font_family.clone().into()
    };
    let fallbacks = if preview_mode {
        &theme.body_font_fallbacks
    } else {
        &theme.mono_font_fallbacks
    };
    font.fallbacks = Some(FontFallbacks::from_fonts(
        fallbacks.iter().map(|s| s.to_string()).collect(),
    ));
    TextRun {
        len: 0,
        font,
        color: rgb(theme.text_primary.to_u32_rgb()).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

fn slice_runs(runs: &[TextRun], range: Range<usize>) -> Vec<TextRun> {
    let mut pos = 0;
    let mut result = vec![];
    for run in runs {
        let start = pos;
        pos += run.len;
        let len = pos.min(range.end).saturating_sub(start.max(range.start));
        if len > 0 {
            result.push(TextRun { len, ..run.clone() })
        }
        if pos >= range.end {
            break;
        }
    }
    result
}

/// Route keycap emoji sequences (`[0-9#*]\u{FE0F}?\u{20E3}`) explicitly to
/// `Segoe UI Emoji` so DirectWrite shapes the ASCII base + `U+20E3` together
/// as a single keycap emoji glyph instead of splitting across the primary text
/// font or across adjacent style runs.
pub(super) fn with_keycap_emoji_runs<'a>(
    text: &str,
    runs: &'a [TextRun],
) -> std::borrow::Cow<'a, [TextRun]> {
    if !text.contains('\u{20E3}') {
        return std::borrow::Cow::Borrowed(runs);
    }
    let mut keycaps: Vec<Range<usize>> = Vec::new();
    for (idx, _) in text.match_indices('\u{20E3}') {
        let mut start = idx;
        if let Some(prev) = text[..start].chars().next_back()
            && prev == '\u{FE0F}'
        {
            start -= prev.len_utf8();
        }
        if let Some(base_ch) = text[..start].chars().next_back()
            && matches!(base_ch, '0'..='9' | '#' | '*')
        {
            start -= base_ch.len_utf8();
            let end = idx + '\u{20E3}'.len_utf8();
            if keycaps.last().is_none_or(|prev| prev.end <= start) {
                keycaps.push(start..end);
            }
        }
    }
    if keycaps.is_empty() {
        return std::borrow::Cow::Borrowed(runs);
    }
    let total_len: usize = runs.iter().map(|r| r.len).sum();
    let mut out = Vec::with_capacity(runs.len() + keycaps.len() * 2);
    let mut pos = 0usize;
    let mut emitted_until = 0usize;
    let mut kc_idx = 0usize;
    for run in runs {
        let run_start = pos;
        let run_end = pos + run.len;
        pos = run_end;
        let mut cursor = run_start.max(emitted_until);
        if cursor >= run_end {
            continue;
        }
        while kc_idx < keycaps.len() && keycaps[kc_idx].end <= cursor {
            kc_idx += 1;
        }
        while cursor < run_end && kc_idx < keycaps.len() && keycaps[kc_idx].start < run_end {
            let kc = &keycaps[kc_idx];
            if kc.start > cursor {
                out.push(TextRun {
                    len: kc.start - cursor,
                    ..run.clone()
                });
                cursor = kc.start;
            }
            // Coalesce the entire keycap sequence into one run (even if it spans
            // adjacent style runs) so DirectWrite forms the keycap ligature intact.
            let seg_end = kc.end.min(total_len);
            if seg_end > cursor {
                let mut emoji_run = run.clone();
                emoji_run.len = seg_end - cursor;
                let mut fallback_fonts = vec![run.font.family.to_string()];
                if let Some(existing) = &run.font.fallbacks {
                    fallback_fonts.extend(existing.fallback_list().iter().cloned());
                }
                emoji_run.font.fallbacks = Some(FontFallbacks::from_fonts(fallback_fonts));
                emoji_run.font.family = "Segoe UI Emoji".into();
                out.push(emoji_run);
                cursor = seg_end;
                emitted_until = emitted_until.max(seg_end);
            }
            kc_idx += 1;
        }
        if cursor < run_end {
            out.push(TextRun {
                len: run_end - cursor,
                ..run.clone()
            });
            emitted_until = emitted_until.max(run_end);
        }
    }
    std::borrow::Cow::Owned(out)
}

impl PreviewRow {
    pub(super) fn apply_ink(&mut self, theme: &papyrus_theme::ResolvedTheme) {
        self.use_stroke = theme.strokes.quote.amplitude_px > 0.;
        self.note_definition &= theme.strokes.annotation.show_marker;
        if self.use_stroke || theme.strokes.divider.amplitude_px > 0. {
            self.anchor = self
                .text
                .bytes()
                .take(128)
                .fold(0xcbf29ce484222325, |hash, b| {
                    (hash ^ u64::from(b)).wrapping_mul(0x100000001b3)
                });
        }
        let brush = theme.strokes.highlight;
        let marker = brush.overhang_px > 0.;
        let notes = theme.strokes.annotation.show_marker;
        if !marker {
            self.marks.clear();
        }
        if !notes {
            self.notes.clear();
        }
        if self.marks.is_empty() && self.notes.is_empty() && (!notes || self.alerts.is_empty()) {
            return;
        }
        let mut label = None;
        if notes && !self.alerts.is_empty() {
            let first = &self.alerts[0];
            let text = self.text[first.clone()].trim_start();
            if text.starts_with("[!")
                && let Some(end) = text.find(']')
            {
                let start = first.end - text.len();
                label = Some(start..start + end + 1);
            }
        }
        let mut start = 0;
        for run in &mut self.runs {
            let end = start + run.len;
            if self.marks.binary_search_by_key(&start, |r| r.start).is_ok() {
                run.background_color = None;
                if theme.highlight_uses_body {
                    run.color = rgb(theme.ink.body.to_u32_rgb()).into();
                }
            }
            if notes
                && self
                    .alerts
                    .binary_search_by_key(&start, |r| r.start)
                    .is_ok()
            {
                run.color = rgb(theme.ink.body.to_u32_rgb()).into();
            }
            if self.notes.binary_search_by_key(&start, |r| r.start).is_ok() {
                run.color = rgb(theme.ink.annotation.to_u32_rgb()).into();
            }
            start = end;
        }
        if let Some(label) = label {
            let mut styled = slice_runs(&self.runs, 0..label.start);
            for mut run in slice_runs(&self.runs, label.clone()) {
                run.color = rgb(theme.ink.annotation.to_u32_rgb()).into();
                styled.push(run);
            }
            styled.extend(slice_runs(&self.runs, label.end..self.text.len()));
            self.runs = styled;
        }
    }
    fn atoms(&self) -> Vec<Range<usize>> {
        let mut pos = 0;
        let mut result = vec![];
        for run in &self.runs {
            if run.background_color.is_some() && run.len > 0 {
                result.push(pos..pos + run.len)
            }
            pos += run.len;
        }
        result
    }
    fn shape(&self, w: &Window) -> ShapedLine {
        shaping::shape_checked(&self.text, self.font_size, &self.runs, w)
    }
}

struct Line {
    breaks: bool,
    source: Range<u64>,
    next: u64,
    origin: Point<Pixels>,
    width: f32,
}

impl Line {
    #[allow(clippy::too_many_arguments)]
    fn wrap(
        &self,
        line: PreviewRow,
        theme: &papyrus_theme::DocumentTheme,
        snapshot: &papyrus_theme::ResolvedTheme,
        macro_env_hash: u64,
        w: &Window,
        state: &mut SurfacePaint,
        inline: &[Inline],
        cache: Option<&mut ShapeCache>,
    ) -> f32 {
        if line.collapsed {
            return 0.;
        }
        let wrap_width = (self.width - line.indent_x - line.right_inset_x).max(24.);
        let geometry = shaping::geometry(&line, wrap_width, self.breaks, inline, w, cache);
        let ranges = &geometry.ranges;
        let row_h = line.line_height.max(10.);
        let zoom_f = (f32::from(line.font_size) / theme.base_font_size_px.max(1.)).clamp(0.4, 3.5);
        let (box_pad_top, box_pad_bottom) = match line.decor {
            RowDecor::CodeFence { first, last } => (
                if first { 10. * zoom_f } else { 0. },
                if last { 10. * zoom_f } else { 0. },
            ),
            _ => (0., 0.),
        };
        let content_top = self.origin.y + px(line.margin_top);
        let mut y = content_top + px(box_pad_top);
        let first_row_y = y;
        let mut at = self.source.start;
        for (i, range) in ranges.iter().enumerate() {
            let last = i + 1 == ranges.len();
            let boundaries = if line.boundaries.is_empty() {
                None
            } else {
                let first = line.boundaries.partition_point(|(d, _)| *d < range.start);
                let end = line.boundaries.partition_point(|(d, _)| *d <= range.end);
                Some(
                    line.boundaries[first..end]
                        .iter()
                        .map(|(d, s)| (d - range.start, *s))
                        .collect::<Vec<_>>(),
                )
            };
            let end = if last {
                self.source.end
            } else {
                boundaries
                    .as_ref()
                    .and_then(|b| b.last())
                    .map_or(self.source.start + range.end as u64, |p| p.1)
            };
            let next = if last {
                self.next
            } else if ranges[i + 1].start > range.end {
                line.boundaries
                    .iter()
                    .find(|(d, _)| *d >= ranges[i + 1].start)
                    .map_or(self.source.start + ranges[i + 1].start as u64, |p| p.1)
            } else {
                end
            };
            let fragment = geometry
                .fragments
                .get(i)
                .cloned()
                .unwrap_or_else(|| shaping::shape_fragment(&line, range, w));
            let stops =
                geometry.maps.get(i).cloned().unwrap_or_else(|| {
                    Stops::new(&fragment, &slice_runs(&line.runs, range.clone()))
                });
            let visible_inline = inline
                .iter()
                .filter(|i| i.display.start >= range.start && i.display.end <= range.end)
                .collect::<Vec<_>>();
            let row_h = row_h.max(f32::from(fragment.ascent + fragment.descent).ceil());
            let height = visible_inline
                .iter()
                .fold(row_h, |h, i| h.max(i.height + 6.));
            let align_shift = if self.width.is_finite() && self.width < 1e6 {
                match line.align {
                    papyrus_markdown::table::ColumnAlign::Left => 0.,
                    papyrus_markdown::table::ColumnAlign::Center => {
                        ((wrap_width - f32::from(fragment.width)) * 0.5).max(0.)
                    }
                    papyrus_markdown::table::ColumnAlign::Right => {
                        (wrap_width - f32::from(fragment.width)).max(0.)
                    }
                }
            } else {
                0.
            };
            let row_x = self.origin.x + px(line.indent_x + align_shift);
            let math_ctx = rich_media::MathContext::new(w, theme, snapshot, macro_env_hash);
            for item in &visible_inline {
                let x = row_x + stops.x(item.display.start - range.start);
                let top = y + px((height - item.height) * 0.5);
                match &item.kind {
                    InlineKind::Math(source) => {
                        if let Some(media) = rich_media::formula_at(
                            source,
                            item.span.clone(),
                            point(x, top),
                            item.width,
                            item.font_size,
                            item.ink,
                            math_ctx,
                        ) {
                            state.media.push(media);
                        }
                    }
                    InlineKind::Svg(img) => {
                        let bounds =
                            Bounds::new(point(x, top), size(px(item.width), px(item.height)));
                        state.media.push(rich_media::inline_bitmap(
                            item.span.clone(),
                            bounds,
                            img.clone(),
                        ));
                    }
                }
            }
            state.rows.push(Row {
                start: at,
                end,
                next,
                origin: point(row_x, y + px((height - row_h) * 0.5)),
                height: px(row_h),
                font_size: line.font_size,
                highlights: paint::paper::bands(&line.marks, range, &stops),
                rule: !line.heading
                    && !fragment.text.is_empty()
                    && matches!(
                        line.decor,
                        RowDecor::None | RowDecor::Quote { .. } | RowDecor::Alert { .. }
                    )
                    && visible_inline.is_empty(),
                stops,
                shape: fragment,
                boundaries,
                cell: None,
            });
            y += px(height);
            at = next;
        }
        let content_bottom = y + px(box_pad_bottom);
        let content_height = f32::from(content_bottom - content_top);
        if self.width.is_finite() && self.width < 1e6 {
            let block_bounds = Bounds::new(
                point(self.origin.x, content_top),
                size(px(self.width), px(content_height)),
            );
            if line.use_stroke
                && (line.note_definition || matches!(line.decor, RowDecor::Alert { .. }))
            {
                state.decorations.push(Decoration::NoteMarker {
                    bounds: block_bounds,
                });
            }
            match line.decor {
                RowDecor::None => {}
                RowDecor::HeadingUnderline => {
                    state.decorations.push(Decoration::HeadingUnderline {
                        bounds: block_bounds,
                    });
                }
                RowDecor::CodeFence { first, last } => {
                    state.decorations.push(Decoration::CodeFenceRow {
                        bounds: block_bounds,
                        top: first,
                        bottom: last,
                    });
                    if last && let Some(lang) = line.code_lang {
                        let tag_fs = (11. * zoom_f).max(7.);
                        let tag_lh = (14. * zoom_f).max(9.);
                        state.decorations.push(Decoration::CodeLangTag {
                            right_x: block_bounds.right() - px(8. * zoom_f),
                            top_y: block_bounds.bottom() - px(tag_lh + 2. * zoom_f),
                            lang,
                            font_size: px(tag_fs),
                            line_height: px(tag_lh),
                        });
                    }
                }
                RowDecor::HorizontalRule => {
                    state.decorations.push(Decoration::HorizontalRule {
                        anchor: line.anchor,
                        bounds: block_bounds,
                    });
                }
                RowDecor::Quote { depth } if depth >= 2 || line.use_stroke => {
                    state.decorations.push(Decoration::LeftBar {
                        depth,
                        anchor: line.anchor,
                        bounds: block_bounds,
                        color: theme.blockquote_border,
                        bar_width: (4. * zoom_f).max(2.),
                        tint_alpha: 0,
                    });
                }
                RowDecor::Quote { .. } => {}
                RowDecor::Alert { kind } => {
                    use pulldown_cmark::BlockQuoteKind;
                    let color = match kind {
                        BlockQuoteKind::Note => theme.alert_note,
                        BlockQuoteKind::Tip => theme.alert_tip,
                        BlockQuoteKind::Important => theme.alert_important,
                        BlockQuoteKind::Warning => theme.alert_warning,
                        BlockQuoteKind::Caution => theme.alert_caution,
                    };
                    state.decorations.push(Decoration::LeftBar {
                        depth: 0,
                        anchor: line.anchor,
                        bounds: block_bounds,
                        color,
                        bar_width: (4. * zoom_f).max(2.),
                        tint_alpha: 18,
                    });
                }
            }
            if let Some(label) = line.gutter_label {
                let gutter_fs = (10. * zoom_f).max(7.);
                let gutter_lh = (14. * zoom_f).max(9.);
                state.decorations.push(Decoration::GutterLabel {
                    origin: point(
                        self.origin.x - px(26. * zoom_f),
                        first_row_y + px(3. * zoom_f),
                    ),
                    label,
                    font_size: px(gutter_fs),
                    line_height: px(gutter_lh),
                });
            }
        }
        line.margin_top + content_height + line.margin_bottom
    }
}

impl Editor {
    pub(super) fn line_start(&self, pos: u64) -> u64 {
        if self.rich()
            && let Some(i) = self.grid.index(pos)
        {
            let g = &self.grid.0[i];
            return g.starts[g.starts.partition_point(|s| *s <= pos).saturating_sub(1)];
        }
        if pos == 0
            || self
                .display_read(pos - 1..pos)
                .is_some_and(|s| s == "\n" || s == "\r")
        {
            pos
        } else {
            self.previous_row(pos)
        }
    }

    fn before(&self, at: u64) -> u64 {
        let prev = self.previous_row(at);
        if self.rich() {
            self.line_start(prev)
        } else {
            prev
        }
    }

    pub(super) fn layout_surface(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> SurfacePaint {
        self.flush_fonts(cx);
        let h_margin = if self.single_line { 8.0 } else { MARGIN };
        let width = (f32::from(bounds.size.width) - 2. * h_margin).max(24.);
        self.viewport = f32::from(bounds.size.height);
        let caret = self.display_caret();
        let base_row_h = self.base_row_height();
        let mut state = SurfacePaint {
            paper: None,
            rows: vec![],
            selection: self.display_range(),
            caret,
            marked: self.marked(),
            pictures: vec![],
            media: vec![],
            floating_media: vec![],
            cells: vec![],
            decorations: vec![],
            page_frame: None,
            scrollbar: ScrollbarGeometry::default(),
        };
        // Keep the incoming position until a local scroll or caret action.
        // Reflow (including a late image or parse) then cannot echo back.
        let restore = self
            .reflow_row
            .take()
            .filter(|(at, _)| *at <= self.display_len() && self.composition.is_none());
        let target = if restore.is_some() {
            // Once a pixel-exact `reflow_row` restores the viewport, discard any
            // stale `link_target` so the next repaint (e.g., color-only theme
            // switch) cannot snap back to the pre-reflow line anchor.
            self.link_target = None;
            None
        } else {
            self.link_target.filter(|_| self.composition.is_none())
        };
        if let Some((offset, _)) = restore {
            self.top = self.line_start(offset);
            self.skip = 0.;
        } else if let Some(pos) = target {
            let mut at = (pos as u64).min(self.display_len());
            for _ in 0..3 {
                if at == 0 || self.document.byte_to_utf16(at).is_ok() {
                    break;
                }
                at -= 1;
            }
            self.top = self.line_start(at);
            self.skip = 0.;
        }
        let mut measured = self.measured_top;
        if self.top > self.display_len() {
            self.top = 0;
            self.skip = 0.;
        }
        if self.rich() && self.grid.index(self.top).is_some() {
            self.top = self.line_start(self.top);
        }
        let zoom_f = self.zoom_ratio();
        let col_width = if self.is_preview() {
            width.min(self.theme().writing_column_max_width_px * zoom_f)
        } else {
            width
        };
        let left_pad = if self.single_line {
            h_margin
        } else if self.is_preview() && width > col_width {
            h_margin + (width - col_width) * 0.5
        } else {
            h_margin
        };
        let top_pad = if self.single_line {
            px(4.)
        } else if self.is_preview() {
            px(52. * zoom_f)
        } else {
            px(12. * zoom_f)
        };
        let bottom_cushion = if self.single_line { 0. } else { 120. * zoom_f };
        let origin = bounds.origin + point(px(left_pad), top_pad);
        let width = col_width;
        let follow = self.follow_caret;
        for pass in 0..3 {
            state.rows.clear();
            state.cells.clear();
            state.decorations.clear();
            state.pictures.clear();
            state.media.clear();
            state.floating_media.clear();
            self.pictures.visible.clear();
            self.paper_origin.at(self.top, base_row_h);
            // Walk back only as far as needed to fill the exposed portion of the viewport.
            while self.skip < 0. && self.top > 0 {
                let prev = self.before(self.top);
                if prev >= self.top {
                    break;
                }
                let Some((after, height, _)) =
                    self.layout_line(prev, origin, width, &mut state, window)
                else {
                    break;
                };
                // An expanded image or diagram can cover several source rows.
                // Walk to the rendered block start once, just as on a forward pass.
                let prev = state.rows.first().map_or(prev, |r| {
                    if r.start < prev
                        && state
                            .media
                            .last()
                            .is_some_and(|m| m.source.start == r.start && m.source.end == after)
                    {
                        r.start
                    } else {
                        prev
                    }
                });
                // A folded gap advances the source, but consumes zero pixels in both directions.
                self.skip += height;
                self.paper_origin.advance(prev, -height);
                self.top = prev;
                state.rows.clear();
                state.cells.clear();
                state.decorations.clear();
                state.pictures.clear();
                state.media.clear();
                state.floating_media.clear();
                self.pictures.visible.clear();
            }
            self.skip = self.skip.max(0.);
            let mut at = self.top;
            let mut y = origin.y - px(self.skip);
            let overscan = if self.single_line {
                base_row_h
            } else if follow || self.pin.is_some() || restore.is_some() || target.is_some() {
                // Editing may reflow the viewport multiple times to hold the
                // caret in place. Only modest lookahead is needed for that pass.
                (base_row_h * 3.).clamp(48., 144.)
            } else {
                // Layout the visible viewport plus a bounded forward buffer.
                // The previous 2.5 extra screens repeatedly shaped and laid out
                // content that could not be painted; scrolling fills the newly
                // exposed area on each frame and distant caret jumps re-anchor.
                (f32::from(bounds.size.height) * 0.65).clamp(240., 1000.)
            };
            let mut reached_eof = false;
            while y < bounds.bottom() + px(overscan) {
                let start_rows = state.rows.len();
                let start_decor = state.decorations.len();
                let Some((next, height, last)) =
                    self.layout_line(at, point(origin.x, y), width, &mut state, window)
                else {
                    break;
                };
                if at == self.top {
                    let start = state.rows.get(start_rows).map_or(at, |r| r.start.min(at));
                    if start < at
                        && state
                            .media
                            .last()
                            .is_some_and(|m| m.source.start == start && m.source.end == next)
                    {
                        self.top = start;
                        at = start;
                    }
                    if pass == 0
                        && restore.is_none()
                        && let Some(point) = target
                    {
                        let skip =
                            interpolate(point, start as f64, next as f64, height as f64) as f32;
                        if (skip - self.skip).abs() > 0.01 {
                            let clamped = if last {
                                skip.min((height - base_row_h).max(0.))
                            } else {
                                skip
                            };
                            if (clamped - self.skip).abs() > 0.01 {
                                self.skip = clamped;
                                y = origin.y - px(clamped);
                                state.rows.clear();
                                state.cells.clear();
                                state.decorations.clear();
                                state.pictures.clear();
                                state.media.clear();
                                state.floating_media.clear();
                                self.pictures.visible.clear();
                                continue;
                            }
                        }
                    }
                    measured = self.source_offset(start) as f64
                        + interpolate(
                            self.skip as f64,
                            0.,
                            height as f64,
                            self.source_offset(next)
                                .saturating_sub(self.source_offset(start))
                                as f64,
                        );
                }
                if last
                    && at == self.top
                    && self.skip > height + bottom_cushion - base_row_h
                    && self.skip > 0.
                {
                    self.skip = (height + bottom_cushion - base_row_h).max(0.);
                    y = origin.y - px(self.skip);
                    state.rows.clear();
                    state.cells.clear();
                    state.decorations.clear();
                    state.pictures.clear();
                    state.media.clear();
                    state.floating_media.clear();
                    self.pictures.visible.clear();
                    continue;
                }
                y += px(height);
                if !last && y <= origin.y && next > at {
                    self.paper_origin.advance(next, height);
                    self.top = next;
                    self.skip = f32::from(origin.y - y);
                    state.rows.truncate(start_rows);
                    state.decorations.truncate(start_decor);
                    state.cells.clear();
                    state.pictures.clear();
                    state.media.clear();
                    state.floating_media.clear();
                    self.pictures.visible.clear();
                }
                if last || next <= at {
                    reached_eof = last;
                    break;
                }
                at = next;
            }
            if pass < 2
                && let Some((offset, dy)) = restore
                && let Some(row) = state
                    .rows
                    .iter()
                    .find(|r| r.start == offset || (r.start < offset && offset < r.next))
            {
                let diff = f32::from(row.origin.y - bounds.top() - dy);
                if diff.abs() > 0.1 {
                    let next = self.skip + diff;
                    let next = if self.top == 0 { next.max(0.) } else { next };
                    // At document start a negative offset is clamped back to
                    // zero on every pass; do not lay out the same viewport again.
                    if (next - self.skip).abs() > 0.1 {
                        self.skip = next;
                        continue;
                    }
                }
            }
            if pass < 2
                && !self.single_line
                && !follow
                && self.pin.is_none()
                && target.is_none()
                && reached_eof
                && (self.top > 0 || self.skip > 0.)
            {
                let overshoot = f32::from(bounds.bottom() - (y + px(bottom_cushion)));
                if overshoot > 1. {
                    self.skip -= overshoot;
                    continue;
                }
            }
            if pass == 2 {
                break;
            }
            if let Some(row) = state
                .rows
                .iter()
                .rfind(|r| caret >= r.start && caret <= r.end)
            {
                let delta = if let Some((_, y)) = self.pin.filter(|(p, _)| *p == caret) {
                    row.origin.y - y
                } else if follow {
                    let vp_h = f32::from(bounds.size.height);
                    let comfort_bottom = if self.single_line {
                        f32::from(row.height)
                    } else {
                        (vp_h * 0.25).clamp(f32::from(row.height), 120.)
                    };
                    let comfort_top = if self.single_line {
                        0.
                    } else {
                        (vp_h * 0.12).clamp(0., 64.)
                    };
                    let min_y = origin.y + px(comfort_top);
                    let max_y = (bounds.bottom() - px(comfort_bottom)).max(min_y);
                    row.origin.y - row.origin.y.clamp(min_y, max_y)
                } else {
                    px(0.)
                };
                if follow && row.cell.is_none() {
                    let x = row.x(caret);
                    let applied = (self.horizontal + x - x.clamp(origin.x, origin.x + px(width)))
                        .max(px(0.))
                        - self.horizontal;
                    self.horizontal += applied;
                    for row in &mut state.rows {
                        if row.cell.is_none() {
                            row.origin.x -= applied;
                        }
                    }
                }
                if delta.abs() < px(0.5) {
                    break;
                }
                let next = self.skip + f32::from(delta);
                let next = if self.top == 0 { next.max(0.) } else { next };
                if (next - self.skip).abs() < 0.5 {
                    break;
                }
                self.skip = next;
            } else if (follow || self.pin.is_some()) && pass == 0 {
                self.top = self.line_start(caret);
                self.skip = -self.pin.map_or((self.viewport * 0.4).min(208.), |(_, y)| {
                    f32::from(y - origin.y)
                });
            } else {
                break;
            }
        }
        if follow
            && self.pin.is_none()
            && self.rich()
            && let Some(row) = state
                .rows
                .iter()
                .rfind(|r| caret >= r.start && caret <= r.end)
        {
            self.pin = Some((caret, row.origin.y));
        }
        if measured != self.measured_top {
            self.measured_top = measured;
            if target.is_none() {
                // Prepaint runs after the parent has read both viewport positions.
                cx.on_next_frame(window, |_, _, cx| cx.notify());
            }
        }
        self.follow_caret = follow && self.is_preview() && self.parsing.is_some();
        if !self.is_preview()
            || self.rich()
            || !window.is_window_active()
            || self.parse_failed.is_some()
        {
            let vis_start = self.source_offset(state.rows.first().map_or(self.top, |r| r.start));
            let vis_end = self.source_offset(state.rows.last().map_or(self.top, |r| r.next));
            let visible_source_range = vis_start..vis_end.max(vis_start);
            let active_diagram_style = (self.is_preview() && self.pictures.has_diagram_items())
                .then(|| {
                    rich_media::diagram_render_style(&self.snapshot, &self.document_fonts)
                        .cache_key()
                });
            self.pictures.refresh(
                width,
                visible_source_range,
                active_diagram_style,
                window,
                cx,
            );
        }
        let doc_len = self.display_len();
        if self.is_preview() && !self.single_line && self.theme().page_frame_border.is_some() {
            let outer_pad_x = ((f32::from(bounds.size.width) - col_width) * 0.5 - 12. * zoom_f)
                .clamp(0., 76. * zoom_f);
            if outer_pad_x >= 16. * zoom_f {
                let left = origin.x - px(outer_pad_x);
                let right = origin.x + px(col_width + outer_pad_x);
                let draw_top = self.top == 0;
                let top = if draw_top {
                    bounds.top() + px(12. * zoom_f) - px(self.skip)
                } else {
                    bounds.top()
                };
                let reached_eof = state.rows.last().is_none_or(|r| r.next >= doc_len);
                let last_row_bottom = state
                    .rows
                    .last()
                    .map_or(origin.y + px(base_row_h), |r| r.origin.y + r.height);
                let natural_bottom = last_row_bottom + px(48. * zoom_f);
                let scrolled = self.top > 0 || self.skip > 1.;
                let (bottom, draw_bottom) =
                    if reached_eof && scrolled && natural_bottom < bounds.bottom() - px(4.) {
                        (natural_bottom.max(bounds.top() + px(24.)), true)
                    } else {
                        (bounds.bottom(), false)
                    };
                state.page_frame = Some(PageFrameGeometry {
                    left,
                    right,
                    top,
                    bottom,
                    draw_top,
                    draw_bottom,
                });
            }
        }
        // Compute right-side vertical scrollbar geometry for multi-line documents
        // that overflow the current viewport.
        if !self.single_line && doc_len > 0 && f32::from(bounds.size.height) > 36. {
            let visible_end = state
                .rows
                .iter()
                .rev()
                .find(|r| r.origin.y < bounds.bottom())
                .map_or(doc_len, |r| r.next.min(doc_len));
            let overflows = self.top > 0 || self.skip > 1. || visible_end < doc_len;
            if overflows {
                let track_w = px(12.);
                let track_top = bounds.top() + px(4.);
                let track_h = (f32::from(bounds.size.height) - 8.).max(24.);
                let track = Bounds::new(
                    point(bounds.right() - track_w, track_top),
                    size(track_w, px(track_h)),
                );
                let total_f = doc_len as f64;
                let vis_start = measured.clamp(0., total_f);
                let vis_span = (visible_end as f64 - vis_start).max(1.);
                let ratio = (vis_span / total_f).clamp(0.03, 1.0) as f32;
                let thumb_h = (track_h * ratio).clamp(32., track_h);
                let max_scroll_bytes = (total_f - vis_span).max(1.);
                let frac = if visible_end >= doc_len && (self.top > 0 || self.skip > 1.) {
                    1.0f32
                } else {
                    (vis_start / max_scroll_bytes).clamp(0., 1.) as f32
                };
                let thumb_y = f32::from(track_top) + frac * (track_h - thumb_h).max(0.);
                state.scrollbar = ScrollbarGeometry {
                    track,
                    thumb: Bounds::new(
                        point(bounds.right() - track_w, px(thumb_y)),
                        size(track_w, px(thumb_h)),
                    ),
                    visible_span_bytes: vis_span,
                    scrollable: true,
                };
            }
        }
        if self.is_preview()
            && !self.single_line
            && (self.snapshot.paper.pattern != papyrus_theme::Pattern::Plain
                || self.snapshot.strokes.quote.amplitude_px > 0.)
        {
            let doc_y = self.paper_origin.at(self.top, base_row_h) + f64::from(self.skip);
            let scale = self.effective_font_size_px() / self.snapshot.roles.body.size_px;
            let mut view =
                paint::paper::View::new(bounds, origin, width, doc_y, scale, window.scale_factor());
            if let Some(frame) = state.page_frame
                && frame.draw_bottom
            {
                view.clip.size.height = (frame.bottom - view.clip.top())
                    .max(px(0.))
                    .min(view.clip.size.height);
            }
            state.paper = Some(view);
        }
        state
    }
}

#[cfg(test)]
mod split_tests {
    use super::interpolate;
    #[test]
    fn folded_block_scroll_roundtrips_with_variable_row_heights() {
        for (start, end, height) in [(10., 20., 30.), (20., 50., 72.), (50., 70., 28.)] {
            for px in [0., height * 0.25, height] {
                let byte = start + interpolate(px, 0., height, end - start);
                let preview = interpolate(byte, 10., 70., 238.);
                let back = 10. + interpolate(preview, 0., 238., 60.);
                assert!((interpolate(back, start, end, height) - px).abs() < 0.001);
            }
        }
    }
    #[test]
    fn duplicate_anchors_and_document_ends() {
        assert_eq!(interpolate(4., 4., 4., 30.), 0.);
        assert_eq!(interpolate(-1., 0., 9., 30.), 0.);
        assert_eq!(interpolate(11., 0., 9., 30.), 30.);
    }

    #[test]
    #[ignore = "release performance measurement"]
    fn bench_large_doc_list_and_table_projection_frames() {
        use std::sync::atomic::AtomicBool;
        use std::time::Instant;

        // Fixed corpus: 500-row table + 1,000-item styled list + 20,000 paragraphs.
        let mut text = String::with_capacity(1_500_000);
        text.push_str("# 大文档滚动与块内裁剪基准\n\n");
        let table_start = text.len();
        text.push_str("| 编号 | 名称 | 状态 | 备注 | 链接 |\n| --- | --- | :---: | --- | ---: |\n");
        for i in 0..500 {
            text.push_str(&format!(
                "| {i} | **项目 {i}** | `OK` | 中文说明文本 *斜体* | [link](https://example.com/{i}) |\n"
            ));
        }
        text.push('\n');
        let list_start = text.len();
        for i in 0..1_000 {
            text.push_str(&format!(
                "- 第 {i} 项：**重点内容** 与 `inline_code_{i}` 以及 [参考](https://example.com/{i})\n"
            ));
        }
        text.push('\n');
        let para_start = text.len();
        for i in 0..20_000 {
            text.push_str(&format!(
                "第 {i} 段正文：包含 **加粗**、*斜体*、`code` 与中英文混排测试内容。\n\n"
            ));
        }

        let doc = papyrus_core::Document::new(&text);
        let t_parse = Instant::now();
        let parsed = papyrus_markdown::parse(&doc.snapshot(), &AtomicBool::new(false)).unwrap();
        let parse_ms = t_parse.elapsed().as_secs_f64() * 1000.0;

        let t_proj = Instant::now();
        let projection = papyrus_markdown::project(&parsed, &text).unwrap();
        let proj_ms = t_proj.elapsed().as_secs_f64() * 1000.0;

        let t_grid = Instant::now();
        let grids = super::super::grid::Grids::build(&parsed, &text);
        let grid_ms = t_grid.elapsed().as_secs_f64() * 1000.0;

        let base = gpui::TextRun {
            len: 0,
            font: gpui::font("Microsoft YaHei UI"),
            color: gpui::rgb(0x242a34).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let theme = crate::test_theme(papyrus_theme::ThemeId::default());

        let pct = |samples: &mut Vec<u128>, p: f64| -> f64 {
            samples.sort_unstable();
            let idx = (((samples.len() - 1) as f64) * p).round() as usize;
            samples[idx.min(samples.len() - 1)] as f64 / 1_000_000.0
        };

        // Collect line offsets for the 1,000-item list and 20,000 paragraphs.
        let list_lines: Vec<(u64, &str)> = text[list_start..para_start]
            .split('\n')
            .scan(list_start as u64, |off, line| {
                let start = *off;
                *off += line.len() as u64 + 1;
                Some((start, line))
            })
            .filter(|(_, line)| !line.is_empty())
            .collect();
        let para_lines: Vec<(u64, &str)> = text[para_start..]
            .split('\n')
            .scan(para_start as u64, |off, line| {
                let start = *off;
                *off += line.len() as u64 + 1;
                Some((start, line))
            })
            .filter(|(_, line)| !line.is_empty())
            .collect();

        // Simulate 60 scroll frames (35 visible rows/frame) inside the 1,000-item list.
        let mut list_frame_ns = Vec::with_capacity(60);
        for f in 0..60 {
            let start_idx = (f * 15) % (list_lines.len() - 35);
            let s = Instant::now();
            for &(at, line) in &list_lines[start_idx..start_idx + 35] {
                let row = super::super::preview::row_with_editing(
                    &projection,
                    line,
                    at,
                    u64::MAX,
                    &base,
                    &theme,
                    16.,
                    false,
                );
                std::hint::black_box(row);
            }
            list_frame_ns.push(s.elapsed().as_nanos());
        }

        // Simulate 120 scroll frames (35 visible rows/frame) across the 20,000 paragraphs.
        let mut para_frame_ns = Vec::with_capacity(120);
        for f in 0..120 {
            let start_idx = (f * 160) % (para_lines.len() - 35);
            let s = Instant::now();
            for &(at, line) in &para_lines[start_idx..start_idx + 35] {
                let row = super::super::preview::row_with_editing(
                    &projection,
                    line,
                    at,
                    u64::MAX,
                    &base,
                    &theme,
                    16.,
                    false,
                );
                std::hint::black_box(row);
            }
            para_frame_ns.push(s.elapsed().as_nanos());
        }

        // Simulate 60 scroll frames (30 visible rows/frame) inside the 500-row table.
        let grid = &grids.0[0];
        let mut table_frame_ns = Vec::with_capacity(60);
        for f in 0..60 {
            let start_row = (f * 7) % (grid.table.rows.len() - 30);
            let s = Instant::now();
            for r in start_row..start_row + 30 {
                for cell in &grid.table.rows[r] {
                    let cell_text = &text[cell.start as usize..cell.end as usize];
                    let row = super::super::preview::row(
                        &grid.cells,
                        cell_text,
                        cell.start,
                        u64::MAX,
                        &base,
                        &theme,
                        16.,
                    );
                    std::hint::black_box(row);
                }
            }
            table_frame_ns.push(s.elapsed().as_nanos());
        }
        let _ = table_start;

        println!("=== EDITOR LARGE DOC / LIST / TABLE BENCH ===");
        println!(
            "parse_ms={parse_ms:.2} project_ms={proj_ms:.2} grid_build_ms={grid_ms:.2} blocks={}",
            projection.blocks.len()
        );
        println!(
            "list_1000_frame_35rows: p50={:.3}ms p95={:.3}ms p99={:.3}ms",
            pct(&mut list_frame_ns, 0.50),
            pct(&mut list_frame_ns, 0.95),
            pct(&mut list_frame_ns, 0.99),
        );
        println!(
            "para_20000_frame_35rows: p50={:.3}ms p95={:.3}ms p99={:.3}ms",
            pct(&mut para_frame_ns, 0.50),
            pct(&mut para_frame_ns, 0.95),
            pct(&mut para_frame_ns, 0.99),
        );
        println!(
            "table_500_frame_30rows: p50={:.3}ms p95={:.3}ms p99={:.3}ms",
            pct(&mut table_frame_ns, 0.50),
            pct(&mut table_frame_ns, 0.95),
            pct(&mut table_frame_ns, 0.99),
        );
    }
}
