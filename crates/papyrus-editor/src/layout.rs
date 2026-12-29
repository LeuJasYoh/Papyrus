mod shaping;
pub(super) use shaping::ShapeCache;
mod table;
use super::*;
use preview::{PreviewRow, RowDecor};

pub(super) struct Cell {
    pub bounds: Bounds<Pixels>,
    pub selected: bool,
    pub header: bool,
    pub last_row: bool,
    pub active: bool,
}

pub(super) enum Decoration {
    HeadingUnderline {
        bounds: Bounds<Pixels>,
    },
    CodeFenceRow {
        bounds: Bounds<Pixels>,
        top: bool,
        bottom: bool,
    },
    LeftBar {
        bounds: Bounds<Pixels>,
        color: papyrus_theme::Color,
        bar_width: f32,
        tint_alpha: u8,
    },
    HorizontalRule {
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
        decor: RowDecor::None,
    }
}
fn base(window: &Window, theme: &papyrus_theme::DocumentTheme, preview_mode: bool) -> TextRun {
    let mut font = window.text_style().font();
    font.family = if preview_mode {
        theme.body_font_family.into()
    } else {
        theme.mono_font_family.into()
    };
    let fallbacks = if preview_mode {
        theme.body_font_fallbacks
    } else {
        theme.mono_font_fallbacks
    };
    font.fallbacks = Some(FontFallbacks::from_fonts(
        fallbacks.iter().map(|s| (*s).to_string()).collect(),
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
impl PreviewRow {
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
        w.text_system()
            .shape_line(self.text.clone().into(), self.font_size, &self.runs, None)
    }
}
enum InlineKind {
    Math(String),
    Svg(Arc<RenderImage>),
}

struct Inline {
    display: Range<usize>,
    span: Range<u64>,
    kind: InlineKind,
    font_size: f32,
    height: f32,
    width: f32,
}
type ActiveMathPreview = (String, u64, Range<u64>);

#[allow(clippy::too_many_arguments)]
fn inline_formulas(
    mut row: PreviewRow,
    events: &[papyrus_markdown::SourceEvent],
    caret: u64,
    read_only: bool,
    is_editing_line: bool,
    width: f32,
    theme: &papyrus_theme::DocumentTheme,
    w: &Window,
) -> (
    PreviewRow,
    Vec<Inline>,
    Option<ActiveMathPreview>,
    Vec<MathDiagnosticEntry>,
) {
    let mut objects = vec![];
    let mut active_preview: Option<ActiveMathPreview> = None;
    let mut diagnostics: Vec<MathDiagnosticEntry> = vec![];
    if row.boundaries.is_empty() {
        return (row, objects, active_preview, diagnostics);
    }
    let font_size = f32::from(row.font_size);
    let ink = rgb(theme.text_primary.to_u32_rgb());
    let font = base(w, theme, true);
    let space = "\u{2007}";
    let space_width = f32::from(
        w.text_system()
            .shape_line(
                space.into(),
                row.font_size,
                &[TextRun {
                    len: space.len(),
                    ..font.clone()
                }],
                None,
            )
            .width,
    )
    .max(1.);
    for event in events {
        let pulldown_cmark::Event::InlineMath(source) = &event.event else {
            continue;
        };
        let caret_in_span = !read_only && event.source.start <= caret && caret <= event.source.end;
        let delim_len = if row
            .boundaries
            .iter()
            .find(|(_, s)| *s == event.source.start)
            .and_then(|(d, _)| row.text.get(*d..))
            .is_some_and(|s| s.starts_with(r"\(") || s.starts_with("$`") || s.starts_with("$$"))
        {
            2u64
        } else {
            1u64
        };
        let body_start = (event.source.start + delim_len).min(event.source.end);
        if caret_in_span && !source.trim().is_empty() {
            active_preview = Some((source.to_string(), body_start, event.source.clone()));
            if let Some(diag) =
                rich_media::diagnose_formula_span(source, body_start, event.source.clone())
            {
                diagnostics.push(diag);
            }
        }
        if caret_in_span || is_editing_line || source.trim().is_empty() {
            continue;
        }
        let Some(start) = row
            .boundaries
            .iter()
            .find(|(_, s)| *s == event.source.start)
            .map(|(d, _)| *d)
        else {
            continue;
        };
        let Some(end) = row
            .boundaries
            .iter()
            .rfind(|(_, s)| *s == event.source.end)
            .map(|(d, _)| *d)
        else {
            continue;
        };
        if start >= end
            || row.text.get(start..end).is_none_or(|s| {
                !(s.starts_with('$') && s.ends_with('$')
                    || s.starts_with(r"\(") && s.ends_with(r"\)"))
            })
        {
            continue;
        }
        let max_fit_w = (width - space_width).max(16.);
        let Some(test) = rich_media::formula_at(
            source,
            event.source.clone(),
            point(px(0.), px(0.)),
            max_fit_w,
            font_size,
            ink,
            w,
        ) else {
            if let Some(diag) =
                rich_media::diagnose_formula_span(source, body_start, event.source.clone())
            {
                diagnostics.push(diag);
            }
            continue;
        };
        let max_slots = ((width / space_width).floor() as usize).clamp(1, 200);
        let reserved = (((f32::from(test.bounds.size.width) + 2.) / space_width).ceil() as usize)
            .clamp(1, max_slots);
        let placeholder = space.repeat(reserved);
        let mut runs = slice_runs(&row.runs, 0..start);
        runs.push(TextRun {
            len: placeholder.len(),
            ..font.clone()
        });
        runs.extend(slice_runs(&row.runs, end..row.text.len()));
        let replaced_end = start + placeholder.len();
        let mut boundaries: Vec<_> = row
            .boundaries
            .iter()
            .filter(|(d, s)| *d < start || (*d == start && *s < event.source.start))
            .copied()
            .collect();
        boundaries.extend(
            placeholder
                .char_indices()
                .map(|(i, _)| (start + i, event.source.start)),
        );
        boundaries.push((replaced_end, event.source.end));
        boundaries.extend(
            row.boundaries
                .iter()
                .filter(|(d, s)| *d > end || (*d == end && *s > event.source.end))
                .map(|(d, s)| (replaced_end + (*d - end), *s)),
        );
        row.text.replace_range(start..end, &placeholder);
        row.runs = runs;
        row.boundaries = boundaries;
        objects.push(Inline {
            display: start..replaced_end,
            span: event.source.clone(),
            kind: InlineKind::Math(source.to_string()),
            font_size,
            height: f32::from(test.bounds.size.height),
            width: f32::from(test.bounds.size.width),
        });
    }
    (row, objects, active_preview, diagnostics)
}

/// Replace complete inline `<svg ...>...</svg>` snippets within a text row with
/// bounded placeholders and inline bitmap objects, revealing raw XML whenever
/// the caret enters the span or the line is actively being edited.
#[allow(clippy::too_many_arguments)]
fn inline_svgs(
    mut row: PreviewRow,
    mut objects: Vec<Inline>,
    caret: u64,
    read_only: bool,
    is_editing_line: bool,
    width: f32,
    zoom_f: f32,
    density_q: u8,
    theme: &papyrus_theme::DocumentTheme,
    pictures: &mut pictures::Pictures,
    w: &Window,
) -> (PreviewRow, Vec<Inline>) {
    if is_editing_line
        || row.boundaries.is_empty()
        || !(row.text.contains("<svg") || row.text.contains("<SVG"))
    {
        return (row, objects);
    }
    let font_size = f32::from(row.font_size);
    let max_inline_h = (font_size * 1.45).max(8.);
    let font = base(w, theme, true);
    let space = "\u{2007}";
    let space_width = f32::from(
        w.text_system()
            .shape_line(
                space.into(),
                row.font_size,
                &[TextRun {
                    len: space.len(),
                    ..font.clone()
                }],
                None,
            )
            .width,
    )
    .max(1.);

    let mut search_from = 0usize;
    while search_from < row.text.len() {
        let tail = &row.text[search_from..];
        let Some(rel_open) = tail.find("<svg").into_iter().chain(tail.find("<SVG")).min() else {
            break;
        };
        let open_pos = search_from + rel_open;
        let Some(after_open) = row.text.as_bytes().get(open_pos + 4) else {
            break;
        };
        if !matches!(after_open, b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/') {
            search_from = open_pos + 4;
            continue;
        }
        let after = &row.text[open_pos..];
        let Some(rel_close) = after
            .find("</svg>")
            .into_iter()
            .chain(after.find("</SVG>"))
            .min()
        else {
            break;
        };
        let close_end = open_pos + rel_close + 6;
        let svg_src = &row.text[open_pos..close_end];
        let has_inline_geometry = (svg_src.contains("viewBox")
            || (svg_src.contains("width") && svg_src.contains("height")))
            && svg_src[4..svg_src.len() - 6].contains('<');
        if !has_inline_geometry || !papyrus_media::rich::is_standalone_svg(svg_src) {
            search_from = close_end;
            continue;
        }
        let Some(src_start) = row
            .boundaries
            .iter()
            .find(|(d, _)| *d == open_pos)
            .map(|(_, s)| *s)
        else {
            search_from = close_end;
            continue;
        };
        let Some(src_end) = row
            .boundaries
            .iter()
            .rfind(|(d, _)| *d == close_end)
            .map(|(_, s)| *s)
        else {
            search_from = close_end;
            continue;
        };
        let caret_in_span = !read_only && src_start <= caret && caret <= src_end;
        if caret_in_span {
            search_from = close_end;
            continue;
        }
        let Some((img, dims)) = pictures.svg(svg_src.to_owned(), density_q) else {
            search_from = close_end;
            continue;
        };
        let raw_w = f32::from(dims.width).max(1.);
        let raw_h = f32::from(dims.height).max(1.);
        let max_fit_w = (width - space_width).max(16.);
        let scale = (max_inline_h / raw_h)
            .min(max_fit_w / raw_w)
            .min(zoom_f.max(0.25));
        let draw_w = (raw_w * scale).max(4.);
        let draw_h = (raw_h * scale).max(4.);
        let max_slots = ((width / space_width).floor() as usize).clamp(1, 200);
        let reserved = (((draw_w + 2.) / space_width).ceil() as usize).clamp(1, max_slots);
        let placeholder = space.repeat(reserved);
        let old_len = close_end - open_pos;
        let new_len = placeholder.len();
        let replaced_end = open_pos + new_len;

        // Shift existing inline objects that come after this replacement.
        for obj in &mut objects {
            if obj.display.start >= close_end {
                obj.display.start = obj.display.start + new_len - old_len;
                obj.display.end = obj.display.end + new_len - old_len;
            }
        }

        let mut runs = slice_runs(&row.runs, 0..open_pos);
        runs.push(TextRun {
            len: new_len,
            ..font.clone()
        });
        runs.extend(slice_runs(&row.runs, close_end..row.text.len()));
        let mut boundaries: Vec<_> = row
            .boundaries
            .iter()
            .filter(|(d, s)| *d < open_pos || (*d == open_pos && *s < src_start))
            .copied()
            .collect();
        boundaries.extend(
            placeholder
                .char_indices()
                .map(|(i, _)| (open_pos + i, src_start)),
        );
        boundaries.push((replaced_end, src_end));
        boundaries.extend(
            row.boundaries
                .iter()
                .filter(|(d, s)| *d > close_end || (*d == close_end && *s > src_end))
                .map(|(d, s)| (replaced_end + (*d - close_end), *s)),
        );
        row.text.replace_range(open_pos..close_end, &placeholder);
        row.runs = runs;
        row.boundaries = boundaries;
        objects.push(Inline {
            display: open_pos..replaced_end,
            span: src_start..src_end,
            kind: InlineKind::Svg(img),
            font_size,
            height: draw_h,
            width: draw_w,
        });
        search_from = replaced_end;
    }
    (row, objects)
}
struct Line {
    breaks: bool,
    source: Range<u64>,
    next: u64,
    origin: Point<Pixels>,
    width: f32,
}
impl Line {
    fn wrap(
        &self,
        line: PreviewRow,
        theme: &papyrus_theme::DocumentTheme,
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
            let visible_inline = inline
                .iter()
                .filter(|i| i.display.start >= range.start && i.display.end <= range.end)
                .collect::<Vec<_>>();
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
            let ink = rgb(theme.text_primary.to_u32_rgb());
            for item in visible_inline {
                let x = row_x + fragment.x_for_index(item.display.start - range.start);
                let top = y + px((height - item.height) * 0.5);
                match &item.kind {
                    InlineKind::Math(source) => {
                        if let Some(media) = rich_media::formula_at(
                            source,
                            item.span.clone(),
                            point(x, top),
                            item.width,
                            item.font_size,
                            ink,
                            w,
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
                        bounds: block_bounds,
                    });
                }
                RowDecor::Quote { depth } if depth >= 2 => {
                    state.decorations.push(Decoration::LeftBar {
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
}
impl Editor {
    // Translate only whole blocks outside outstanding edits. The cached
    // projection is read-only; commands still require a current parse.
    fn stable_source(&self, at: u64) -> Option<u64> {
        if !self.is_preview() {
            return None;
        }
        let (_, doc, _) = self.parsed.as_ref()?;
        if let Some(c) = &self.composition
            && doc.version == self.document.version()
            && doc.content_id == self.document.content_id()
            && !c.text.contains(['\r', '\n'])
            && let Some(i) = self.grid.index(self.source_offset(at))
            && let table = &self.grid.0[i].table
            && let Some((r, col)) = grid::cell_at(table, c.original.start)
            && let cell = &table.rows[r][col]
            && cell.start <= c.original.start
            && c.original.end <= cell.end
        {
            return Some(self.source_offset(at));
        }
        let mut before = at;
        let mut after = self.display_len().checked_sub(at)?;
        if let Some(c) = &self.composition {
            if at < c.original.start {
                after = c.original.start - at;
            } else {
                before = at.checked_sub(c.original.start + c.text.len() as u64 + 1)?;
            }
        }
        let current = self.source_offset(at);
        let mut old = current;
        if doc.version != self.document.version() || doc.content_id != self.document.content_id() {
            let dirty = self.pending_edits.as_ref()?;
            if current < dirty.start {
                after = after.min(dirty.start - current);
            } else {
                before = before.min(current.checked_sub(dirty.end + 1)?);
                old = doc
                    .source_len
                    .checked_sub(self.document.len().checked_sub(current)?)?;
            }
        } else if self.composition.is_none() {
            return Some(at);
        }
        let block = doc
            .blocks
            .get(doc.blocks.partition_point(|b| b.source.end <= old))?;
        if block.source.start > old {
            return None;
        }
        if old - block.source.start <= before && block.source.end - old <= after {
            return Some(old);
        }
        // A picture and the following text can be soft-separated lines of one
        // paragraph. Reuse only intact rows, never part of a folded formula.
        if after > 0
            && block.kind
                == papyrus_markdown::BlockKind::Container(pulldown_cmark::TagEnd::Paragraph)
            && rich_media::block_media_with_options(doc, old, &self.dialect).is_none()
            && let Some((_, next)) = self.row_text(at)
            && next - at <= after
        {
            return Some(old);
        }
        None
    }

    fn layout_line(
        &mut self,
        display: u64,
        origin: Point<Pixels>,
        width: f32,
        state: &mut SurfacePaint,
        window: &Window,
    ) -> Option<(u64, f32, bool)> {
        let source = self.stable_source(display);
        let at = source.unwrap_or(display);
        let first = (
            state.rows.len(),
            state.media.len(),
            state.pictures.len(),
            state.floating_media.len(),
        );
        let (next, h, last) =
            self.layout_projected_line(display, source, origin, width, state, window)?;
        if at == display {
            return Some((next, h, last));
        }
        // All outputs for this block share one translation, including hit targets.
        let shift = |pos: u64| pos.saturating_add_signed(display as i64 - at as i64);
        for row in &mut state.rows[first.0..] {
            row.start = shift(row.start);
            row.end = shift(row.end);
            row.next = shift(row.next);
            if let Some(bounds) = &mut row.boundaries {
                for (_, pos) in bounds {
                    *pos = shift(*pos);
                }
            }
        }
        for media in state.media[first.1..]
            .iter_mut()
            .chain(&mut state.floating_media[first.3..])
        {
            media.source = shift(media.source.start)..shift(media.source.end);
            for (_, target) in &mut media.hits {
                *target = shift(*target);
            }
        }
        for pic in &mut state.pictures[first.2..] {
            pic.source = shift(pic.source);
        }
        Some((shift(next), h, last))
    }

    fn layout_projected_line(
        &mut self,
        display: u64,
        source: Option<u64>,
        origin: Point<Pixels>,
        width: f32,
        state: &mut SurfacePaint,
        window: &Window,
    ) -> Option<(u64, f32, bool)> {
        let reuse = source.is_some();
        let at = source.unwrap_or(display);
        let to_display = |p: u64| display + (p - at);
        let caret = if reuse && !self.rich() {
            u64::MAX
        } else {
            self.display_caret()
        };
        if reuse && let Some(i) = self.grid.index(at) {
            let (next, height) = self.grid_line(i, at, origin, width, state, window);
            return Some((
                next,
                height,
                to_display(next) == self.display_len()
                    && self
                        .display_read(to_display(next) - 1..to_display(next))
                        .as_deref()
                        != Some("\n"),
            ));
        }
        let theme = self.theme();
        let zoom_f = self.zoom.factor();
        let font_size = self.effective_font_size_px();
        let mut reveal_media = false;
        let mut active_math_block_preview: Option<ActiveMathPreview> = None;
        let mut block_math_diag: Option<MathDiagnosticEntry> = None;
        if reuse
            && let Some((_, parsed, _)) = &self.parsed
            && let Some((span, body_start, kind)) =
                rich_media::block_media_with_body(parsed, at, &self.dialect).or_else(|| {
                    rich_media::raw_svg_block(parsed, at, |span| {
                        self.display_read(display..display + span.end - span.start)
                    })
                })
        {
            let caret_in_block = !self.read_only && span.start <= caret && caret <= span.end;
            let editing_in_block = self.rich()
                && self
                    .editing_line
                    .is_some_and(|l| span.start <= l && l <= span.end);
            let selecting_svg = matches!(&kind, rich_media::BlockMedia::Svg(_))
                && !state.selection.is_empty()
                && state.selection.start < to_display(span.end)
                && state.selection.end > display;
            reveal_media = caret_in_block || editing_in_block || selecting_svg;
            if reveal_media {
                if let rich_media::BlockMedia::Math(ref source) = kind
                    && !source.trim().is_empty()
                {
                    block_math_diag =
                        rich_media::diagnose_formula_span(source, body_start, span.clone());
                    active_math_block_preview = Some((source.clone(), body_start, span.clone()));
                }
            } else {
                let ink = rgb(theme.text_primary.to_u32_rgb());
                let math_fs = (font_size * 1.25).max(8.);
                let density_q = pictures::density_bucket(zoom_f, window.scale_factor());
                let media = match kind {
                    rich_media::BlockMedia::Math(ref source) => {
                        if let Some(names) = papyrus_markdown::macro_only_names(source) {
                            Some(rich_media::macro_definition_badge(
                                &names,
                                span.clone(),
                                origin,
                                width,
                                font_size,
                                &theme,
                                window,
                            ))
                        } else {
                            let rendered = rich_media::formula(
                                source,
                                span.clone(),
                                origin,
                                width,
                                math_fs,
                                ink,
                                window,
                            );
                            if rendered.is_none() {
                                block_math_diag = rich_media::diagnose_formula_span(
                                    source,
                                    body_start,
                                    span.clone(),
                                );
                            }
                            rendered
                        }
                    }
                    rich_media::BlockMedia::Svg(source) => {
                        self.pictures.svg(source, density_q).map(|(image, dims)| {
                            rich_media::block_bitmap(
                                span.clone(),
                                origin,
                                width,
                                image,
                                dims,
                                zoom_f,
                            )
                        })
                    }
                    rich_media::BlockMedia::Mermaid(source) => self
                        .pictures
                        .diagram(&source, theme.is_dark, density_q)
                        .map(|(image, dims)| {
                            rich_media::diagram_bitmap(
                                &source,
                                span.clone(),
                                body_start,
                                origin,
                                width,
                                image,
                                dims,
                                zoom_f,
                                theme.is_dark,
                            )
                        })
                        .or_else(|| {
                            rich_media::mermaid(
                                &source,
                                span.clone(),
                                body_start,
                                origin,
                                width,
                                zoom_f,
                                theme.is_dark,
                                window,
                            )
                        }),
                };
                if let Some(media) = media {
                    let height = f32::from(media.bounds.size.height) + 22. * zoom_f;
                    let shape = window
                        .text_system()
                        .shape_line("".into(), px(16.), &[], None);
                    state.rows.push(Row {
                        start: span.start,
                        end: span.end,
                        next: span.end,
                        origin,
                        height: px(height),
                        font_size: px(font_size),
                        shape,
                        boundaries: Some(vec![(0, span.start), (0, span.end)]),
                        cell: None,
                    });
                    state.media.push(media);
                    return Some((span.end, height, false));
                }
                reveal_media = true;
            }
        }
        let (text, after) = self.row_text(display)?;
        let next = at + (after - display);
        let end = at + text.len() as u64;

        let is_editing_line = !self.single_line
            && at <= caret
            && caret <= end
            && (self.editing_line == Some(at) || self.auto_expand_simple_blocks);
        let projection = self
            .parsed
            .as_ref()
            .filter(|_| reuse)
            .map(|(_, _, p)| p.clone());
        let row_h = self.base_row_height();
        let caret_on_row = !self.read_only && at <= caret && caret <= end;
        let has_row_selection = !state.selection.is_empty()
            && state.selection.start < after
            && state.selection.end > display;
        let html_img = preview::parse_standalone_html_img(&text);

        // Standalone committed Markdown `![alt](url)` or HTML `<img ...>` line:
        // render ONLY the clean centered image (hiding raw alt-text / HTML tag) unless
        // the caret/selection is on this line or the image failed to load!
        if reuse && !reveal_media && !is_editing_line && !caret_on_row && !has_row_selection {
            let standalone_md_img = projection
                .as_ref()
                .and_then(|p| {
                    p.blocks
                        .get(p.blocks.partition_point(|b| b.source.end <= at))
                })
                .and_then(|block| {
                    let link = block
                        .links()
                        .find(|l| l.is_image && l.source.start >= at && l.source.end <= end)?;
                    let before = &text[..(link.source.start - at) as usize];
                    let after = &text[(link.source.end - at) as usize..];
                    (before.trim().is_empty() && after.trim().is_empty()).then(|| {
                        (
                            link.destination,
                            pictures::ImageSizing::Auto,
                            link.source.start + 2,
                        )
                    })
                });
            let candidate = standalone_md_img.or_else(|| {
                html_img
                    .as_ref()
                    .map(|spec| (spec.src.clone(), spec.sizing, at + 4))
            });
            if let Some((ref dest, sizing, hit_pos)) = candidate
                && let Some(pic) = self.pictures.place_sized(
                    self.path.as_deref(),
                    dest,
                    hit_pos.min(end),
                    point(origin.x, origin.y + px(8. * zoom_f)),
                    width,
                    zoom_f,
                    sizing,
                )
            {
                let total_h = f32::from(pic.bounds.size.height) + 18. * zoom_f;
                let shape = window
                    .text_system()
                    .shape_line("".into(), px(font_size), &[], None);
                state.rows.push(Row {
                    start: at,
                    end,
                    next,
                    origin,
                    height: px(total_h),
                    font_size: px(font_size),
                    shape,
                    boundaries: Some(vec![(0, at), (0, end)]),
                    cell: None,
                });
                state.pictures.push(pic);
                return Some((
                    next,
                    total_h,
                    next == at || to_display(next) == self.display_len() && end == next,
                ));
            }
        }

        let mut base = base(window, &theme, self.is_preview() && !self.single_line);
        base.len = text.len();
        let mut runs = vec![];
        if !reuse && let Some(marked) = self.marked() {
            let a = marked.start.max(at).min(end);
            let b = marked.end.max(at).min(end);
            if a < b {
                if a > at {
                    runs.push(TextRun {
                        len: (a - at) as usize,
                        ..base.clone()
                    });
                }
                runs.push(TextRun {
                    len: (b - a) as usize,
                    underline: Some(UnderlineStyle {
                        color: Some(rgb(theme.link_color.to_u32_rgb()).into()),
                        thickness: px(1.),
                        wavy: false,
                    }),
                    ..base.clone()
                });
                if b < end {
                    runs.push(TextRun {
                        len: (end - b) as usize,
                        ..base.clone()
                    });
                }
            }
        }
        if runs.is_empty() {
            runs.push(base);
        }
        let projected = projection.as_ref().filter(|_| !reveal_media).and_then(|p| {
            preview::row_with_editing(
                p,
                &text,
                at,
                caret,
                &runs[0],
                &theme,
                font_size,
                is_editing_line,
            )
        });

        let mut line = projected.unwrap_or(PreviewRow {
            text,
            runs,
            boundaries: vec![],
            font_size: px(font_size),
            line_height: row_h,
            margin_top: 0.,
            margin_bottom: 0.,
            align: papyrus_markdown::table::ColumnAlign::Left,
            indent_x: 0.,
            right_inset_x: 0.,
            gutter_label: None,
            code_lang: None,
            collapsed: false,
            decor: RowDecor::None,
        });
        // Keep paragraph geometry while rendering marked text. Do not
        // copy stale text runs or byte boundaries.
        if !reuse
            && self.is_preview()
            && let Some((snap, doc, p)) = &self.parsed
        {
            let pos = self.source_offset(display);
            if let Some(block) = doc
                .blocks
                .get(doc.blocks.partition_point(|b| b.source.end <= pos))
                && block.source.start == pos
                && let Ok(orig) =
                    snap.read(pos..block.source.end.min(pos + MAX_EDITABLE_LINE_BYTES))
                && let Some(old) = preview::row_with_editing(
                    p,
                    orig.lines().next().unwrap_or(""),
                    pos,
                    pos,
                    &line.runs[0],
                    &theme,
                    font_size,
                    true,
                )
            {
                line.margin_top = old.margin_top;
                line.margin_bottom = old.margin_bottom;
                line.line_height = old.line_height;
                line.font_size = old.font_size;
                line.indent_x = old.indent_x;
            }
        }
        if line.collapsed
            && (!state.selection.is_empty()
                && state.selection.start < after
                && state.selection.end > display)
        {
            line.collapsed = false;
        }
        if matches!(line.decor, RowDecor::CodeFence { .. }) {
            let is_last_fence = matches!(line.decor, RowDecor::CodeFence { last: true, .. });
            let fence_info: Option<(Range<u64>, String)> =
                self.parsed.as_ref().and_then(|(_, parsed, _)| {
                    let block = parsed
                        .blocks
                        .get(parsed.blocks.partition_point(|b| b.source.end <= at))?;
                    for ev in &parsed.events[block.events.clone()] {
                        if let pulldown_cmark::Event::Start(pulldown_cmark::Tag::CodeBlock(
                            pulldown_cmark::CodeBlockKind::Fenced(lang),
                        )) = &ev.event
                        {
                            return Some((block.source.clone(), lang.trim().to_string()));
                        }
                    }
                    None
                });
            if let Some((block_range, lang_str)) = fence_info {
                if is_last_fence && !lang_str.is_empty() {
                    line.code_lang = Some(lang_str.clone());
                }
                let lang = papyrus_typeset::highlight::Language::from_info(&lang_str);
                let is_delim = {
                    let t = line.text.trim_start();
                    t.starts_with("```") || t.starts_with("~~~")
                };
                if lang != papyrus_typeset::highlight::Language::Plain
                    && !line.collapsed
                    && !is_delim
                    && !line.text.is_empty()
                {
                    let doc_ver = self.parsed.as_ref()?.1.version;
                    let cache_key = (doc_ver, block_range.start, block_range.end);
                    if !self.code_highlights.contains_key(&cache_key) {
                        if self.code_highlights.len() >= 64
                            || self
                                .code_highlights
                                .keys()
                                .next()
                                .is_some_and(|(v, _, _)| *v != doc_ver)
                        {
                            self.code_highlights.clear();
                        }
                        if let Ok(block_text) = self.parsed.as_ref()?.0.read(block_range.clone()) {
                            let mut state = papyrus_typeset::highlight::LineState::Normal;
                            let mut entries = Vec::new();
                            let mut offset = block_range.start;
                            let mut started = false;
                            for raw_part in block_text.split_inclusive('\n') {
                                let clean = raw_part
                                    .strip_suffix('\n')
                                    .unwrap_or(raw_part)
                                    .strip_suffix('\r')
                                    .unwrap_or_else(|| {
                                        raw_part.strip_suffix('\n').unwrap_or(raw_part)
                                    });
                                let trimmed = clean.trim_start();
                                let is_fence =
                                    trimmed.starts_with("```") || trimmed.starts_with("~~~");
                                if !started && is_fence {
                                    started = true;
                                    entries.push((offset, Vec::new()));
                                } else if is_fence {
                                    entries.push((offset, Vec::new()));
                                } else {
                                    let spans = papyrus_typeset::highlight::highlight_line(
                                        lang, clean, &mut state,
                                    );
                                    entries.push((offset, spans));
                                }
                                offset += raw_part.len() as u64;
                            }
                            self.code_highlights.insert(cache_key, entries);
                        }
                    }
                    if let Some(entries) = self.code_highlights.get(&cache_key)
                        && let Ok(idx) = entries.binary_search_by_key(&at, |(pos, _)| *pos)
                    {
                        let spans = &entries[idx].1;
                        if !spans.is_empty() {
                            apply_syntax_highlights(&mut line.runs, line.text.len(), spans, &theme);
                        }
                    }
                }
            }
        }
        let layout = Line {
            breaks: self.is_preview() && !is_editing_line && !caret_on_row,
            source: at..end,
            next,
            origin: point(origin.x - self.horizontal, origin.y),
            width: if self.is_preview() { width } else { f32::MAX },
        };
        let (line, inline, active_inline_preview, inline_math_diags) = if reuse
            && !reveal_media
            && let Some((_, parsed, _)) = &self.parsed
            && let Some(block) = parsed
                .blocks
                .get(parsed.blocks.partition_point(|b| b.source.end <= at))
        {
            let evs = &parsed.events[block.events.clone()];
            let lo = evs.partition_point(|ev| ev.source.end < at);
            let mut hi = lo;
            while hi < evs.len() && evs[hi].source.start <= end {
                hi += 1;
            }
            let (line, inline, active, diags) = inline_formulas(
                line,
                &evs[lo..hi],
                caret,
                self.read_only,
                is_editing_line,
                width,
                &theme,
                window,
            );
            let density_q = pictures::density_bucket(zoom_f, window.scale_factor());
            let (line, inline) = inline_svgs(
                line,
                inline,
                caret,
                self.read_only,
                is_editing_line,
                width,
                zoom_f,
                density_q,
                &theme,
                &mut self.pictures,
                window,
            );
            (line, inline, active, diags)
        } else {
            (line, vec![], None, vec![])
        };
        let row_start_idx = state.rows.len();
        let mut height = layout.wrap(
            line,
            &theme,
            window,
            state,
            &inline,
            self.composition.is_none().then_some(&mut self.shapes),
        );
        // Attach visual error underlines for document-level MathDiagnostic and
        // formula-level diagnose_syntax spans overlapping this laid-out line.
        let mut row_diags: Vec<MathDiagnosticEntry> = inline_math_diags;
        if let Some(diag) = block_math_diag.clone() {
            row_diags.push(diag);
        }
        if reuse && let Some((_, parsed, _)) = &self.parsed {
            for diag in &parsed.math_diagnostics {
                if diag.source.start < end && diag.source.end > at {
                    row_diags.push(MathDiagnosticEntry {
                        source: diag.source.clone(),
                        message: diag.message.clone(),
                    });
                }
            }
        }
        if !row_diags.is_empty() {
            for row in &state.rows[row_start_idx..] {
                for diag in &row_diags {
                    let lo = diag.source.start.max(row.start);
                    let hi = diag.source.end.min(row.end);
                    if lo < hi {
                        let rect = row.rect(lo, hi);
                        if rect.size.width > px(0.) {
                            state
                                .decorations
                                .push(Decoration::DiagnosticUnderline { bounds: rect });
                        }
                    }
                }
            }
        }
        if self.spelling_version == Some((self.document.version(), self.document.content_id()))
            && !self.spelling_issues.is_empty()
        {
            for row in &state.rows[row_start_idx..] {
                for issue in &self.spelling_issues {
                    if issue.range.end <= row.start || issue.range.start >= row.end {
                        continue;
                    }
                    let lo = issue.range.start.max(row.start);
                    let hi = issue.range.end.min(row.end);
                    if lo < hi {
                        let rect = row.rect(lo, hi);
                        if rect.size.width > px(0.) {
                            state
                                .decorations
                                .push(Decoration::DiagnosticUnderline { bounds: rect });
                        }
                    }
                }
            }
        }
        // Live floating math preview card and/or diagnostic banner below the active line.
        let active_math = active_math_block_preview
            .filter(|(_, _, span)| next >= span.end || (at <= caret && caret <= end))
            .or(active_inline_preview);
        let mut float_y = height + 4.;
        if let Some((math_src, body_start, math_span)) = active_math {
            let syn_diag =
                rich_media::diagnose_formula_span(&math_src, body_start, math_span.clone());
            if let Some(diag) = syn_diag {
                let card = rich_media::diagnostic_card(
                    "公式语法错误：",
                    &diag.message,
                    diag.source.start,
                    math_span.clone(),
                    point(origin.x, origin.y + px(float_y)),
                    width,
                    font_size,
                    &theme,
                    window,
                );
                float_y += f32::from(card.bounds.size.height) + 4.;
                state.floating_media.push(card);
            } else if let Some(card) = rich_media::formula_preview_card(
                &math_src,
                math_span.clone(),
                point(origin.x, origin.y + px(float_y)),
                width,
                (font_size * 1.12).max(8.),
                &theme,
                window,
            ) {
                float_y += f32::from(card.bounds.size.height) + 4.;
                state.floating_media.push(card);
            }
            if let Some(doc_diag) = row_diags.iter().find(|d| {
                d.source.start < math_span.end
                    && d.source.end > math_span.start
                    && Some(*d) != block_math_diag.as_ref()
            }) {
                let card = rich_media::diagnostic_card(
                    "公式诊断：",
                    &doc_diag.message,
                    doc_diag.source.start,
                    doc_diag.source.clone(),
                    point(origin.x, origin.y + px(float_y)),
                    width,
                    font_size,
                    &theme,
                    window,
                );
                state.floating_media.push(card);
            }
        } else if caret_on_row
            && let Some(doc_diag) = row_diags
                .iter()
                .find(|d| d.source.start <= caret && caret <= d.source.end)
        {
            let card = rich_media::diagnostic_card(
                "公式诊断：",
                &doc_diag.message,
                doc_diag.source.start,
                doc_diag.source.clone(),
                point(origin.x, origin.y + px(float_y)),
                width,
                font_size,
                &theme,
                window,
            );
            state.floating_media.push(card);
        }
        if reuse
            && let Some(block) = projection.as_ref().and_then(|p| {
                p.blocks
                    .get(p.blocks.partition_point(|b| b.source.end <= at))
            })
        {
            for link in block.image_links_in(at..end) {
                if let Some(pic) = self.pictures.place(
                    self.path.as_deref(),
                    &link.destination,
                    link.source.start + 2,
                    point(origin.x, origin.y + px(height + 3. * zoom_f)),
                    width,
                    zoom_f,
                ) {
                    height += f32::from(pic.bounds.size.height) + 10. * zoom_f;
                    state.pictures.push(pic);
                }
            }
            if let Some(spec) = html_img
                && let Some(pic) = self.pictures.place_sized(
                    self.path.as_deref(),
                    &spec.src,
                    (at + 4).min(end),
                    point(origin.x, origin.y + px(height + 3. * zoom_f)),
                    width,
                    zoom_f,
                    spec.sizing,
                )
            {
                height += f32::from(pic.bounds.size.height) + 10. * zoom_f;
                state.pictures.push(pic);
            }
        }
        Some((
            next,
            height,
            next == at || to_display(next) == self.display_len() && end == next,
        ))
    }
    pub(super) fn layout_surface(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> SurfacePaint {
        let h_margin = if self.single_line { 8.0 } else { MARGIN };
        let width = (f32::from(bounds.size.width) - 2. * h_margin).max(24.);
        self.viewport = f32::from(bounds.size.height);
        let caret = self.display_caret();
        let base_row_h = self.base_row_height();
        let mut state = SurfacePaint {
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
        let target = self.link_target.filter(|_| self.composition.is_none());
        if let Some(pos) = target {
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
        let zoom_f = self.zoom.factor();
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
            // Walk back only as far as needed to fill the exposed portion of the viewport.
            while self.skip < 0. && self.top > 0 {
                let prev = self.before(self.top);
                if prev >= self.top {
                    break;
                }
                let Some((_, height, _)) =
                    self.layout_line(prev, origin, width, &mut state, window)
                else {
                    break;
                };
                self.skip += height.max(1.);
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
            } else {
                (f32::from(bounds.size.height).max(600.) * 2.5).min(2600.)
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
                    if let Some(point) = target {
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
                    self.pictures.visible.clear();
                    continue;
                }
                y += px(height);
                if !last && y <= origin.y && next > at {
                    self.top = next;
                    self.skip = f32::from(origin.y - y);
                    state.rows.truncate(start_rows);
                    state.decorations.truncate(start_decor);
                    state.cells.clear();
                    state.pictures.clear();
                    state.media.clear();
                    self.pictures.visible.clear();
                }
                if last || next <= at {
                    reached_eof = last;
                    break;
                }
                at = next;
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
                self.skip += f32::from(delta);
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
            self.pictures.refresh(width, window, cx);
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
        state
    }
}

fn syntax_token_color(
    kind: papyrus_typeset::highlight::TokenKind,
    theme: &papyrus_theme::DocumentTheme,
) -> (Hsla, bool) {
    use papyrus_typeset::highlight::TokenKind;
    let p = &theme.syntax;
    match kind {
        TokenKind::Plain => (rgb(theme.text_primary.to_u32_rgb()).into(), false),
        TokenKind::Keyword => (rgb(p.keyword.to_u32_rgb()).into(), false),
        TokenKind::Type => (rgb(p.ty.to_u32_rgb()).into(), false),
        TokenKind::String => (rgb(p.string.to_u32_rgb()).into(), false),
        TokenKind::Number => (rgb(p.number.to_u32_rgb()).into(), false),
        TokenKind::Comment => (rgb(p.comment.to_u32_rgb()).into(), true),
        TokenKind::Function => (rgb(p.function.to_u32_rgb()).into(), false),
        TokenKind::Attribute => (rgb(p.attribute.to_u32_rgb()).into(), false),
        TokenKind::Operator => (rgb(p.operator.to_u32_rgb()).into(), false),
        TokenKind::Punctuation => (rgb(p.punctuation.to_u32_rgb()).into(), false),
        TokenKind::Constant => (rgb(p.constant.to_u32_rgb()).into(), false),
        TokenKind::Tag => (rgb(p.tag.to_u32_rgb()).into(), false),
        TokenKind::Variable => (rgb(p.variable.to_u32_rgb()).into(), false),
    }
}

fn apply_syntax_highlights(
    runs: &mut Vec<TextRun>,
    text_len: usize,
    spans: &[papyrus_typeset::highlight::HighlightSpan],
    theme: &papyrus_theme::DocumentTheme,
) {
    let Some(template) = runs.first().cloned() else {
        return;
    };
    let mut out = Vec::with_capacity(spans.len() * 2 + 1);
    let mut cursor = 0usize;
    for span in spans {
        let start = span.range.start.min(text_len);
        let end = span.range.end.min(text_len);
        if start >= end || start < cursor {
            continue;
        }
        if start > cursor {
            out.push(TextRun {
                len: start - cursor,
                ..template.clone()
            });
        }
        let (color, italic) = syntax_token_color(span.kind, theme);
        let mut run = TextRun {
            len: end - start,
            color,
            ..template.clone()
        };
        if italic {
            run.font.style = FontStyle::Italic;
        }
        out.push(run);
        cursor = end;
    }
    if cursor < text_len {
        out.push(TextRun {
            len: text_len - cursor,
            ..template
        });
    }
    if !out.is_empty() {
        *runs = out;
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
        let theme = papyrus_theme::preset(papyrus_theme::ThemeId::default());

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
