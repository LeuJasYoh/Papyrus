//! Paint geometry computed by layout.
use super::*;
pub(super) mod paper;
pub(super) mod strokes;

impl Element for SourceSurface {
    type RequestLayoutState = ();
    type PrepaintState = SurfacePaint;
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> SurfacePaint {
        self.0
            .update(cx, |editor, cx| editor.layout_surface(bounds, window, cx))
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        state: &mut SurfacePaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.0.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.0.clone()), cx);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let theme = self.0.read(cx).theme();
            let snapshot = self.0.read(cx).snapshot.clone();
            let factor = self.0.read(cx).effective_font_size_px() / snapshot.roles.body.size_px;
            let ink = &snapshot.strokes;
            let sel_rgba = (u32::from(theme.selection_bg.r) << 24)
                | (u32::from(theme.selection_bg.g) << 16)
                | (u32::from(theme.selection_bg.b) << 8)
                | u32::from(theme.selection_bg.a);
            let active_cell_rgba = (u32::from(theme.selection_bg.r) << 24)
                | (u32::from(theme.selection_bg.g) << 16)
                | (u32::from(theme.selection_bg.b) << 8)
                | 96u32;
            let caret_rgb = theme.caret_color.to_u32_rgb();
            let table_rule_rgb = theme.table_border.to_u32_rgb();
            let code_bg_rgb = theme.code_block_bg.to_u32_rgb();
            let code_border_rgb = theme.code_block_border.to_u32_rgb();
            let hr_rgb = theme.hr_color.to_u32_rgb();

            let clip_top = bounds.top() - px(8.);
            let clip_bottom = bounds.bottom() + px(8.);
            let visible_y = |b: Bounds<Pixels>| b.bottom() >= clip_top && b.top() <= clip_bottom;

            #[cfg(feature = "native-smoke")]
            let ink_start = std::time::Instant::now();
            #[cfg(feature = "native-smoke")]
            let mut paper_cpu_us: u128 = 0;
            #[cfg(feature = "native-smoke")]
            let mut strokes_cpu_us: u128 = 0;
            #[cfg(feature = "native-smoke")]
            let mut highlight_cpu_us: u128 = 0;
            if state.paper.is_some() {
                #[cfg(feature = "native-smoke")]
                let t_paper = std::time::Instant::now();
                let editor = self.0.read(cx);
                paper::texture(
                    &snapshot,
                    state,
                    window,
                    &mut editor.paper_tile.borrow_mut(),
                );
                #[cfg(feature = "native-smoke")]
                {
                    paper_cpu_us += t_paper.elapsed().as_micros();
                }
            }
            if let (Some(frame), Some(frame_color)) = (state.page_frame, theme.page_frame_border) {
                let border = rgb(frame_color.to_u32_rgb());
                let y0 = frame.top.max(bounds.top());
                let y1 = frame.bottom.min(bounds.bottom());
                if y1 > y0 && frame.right > frame.left + px(2.) {
                    let h = y1 - y0;
                    window.paint_quad(fill(
                        Bounds::new(point(frame.left, y0), size(px(1.), h)),
                        border,
                    ));
                    window.paint_quad(fill(
                        Bounds::new(point(frame.right - px(1.), y0), size(px(1.), h)),
                        border,
                    ));
                    if frame.draw_top && frame.top >= bounds.top() && frame.top <= bounds.bottom() {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(frame.left, frame.top),
                                size(frame.right - frame.left, px(1.)),
                            ),
                            border,
                        ));
                    }
                    if frame.draw_bottom
                        && frame.bottom >= bounds.top()
                        && frame.bottom <= bounds.bottom()
                    {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(frame.left, frame.bottom - px(1.)),
                                size(frame.right - frame.left, px(1.)),
                            ),
                            border,
                        ));
                    }
                }
            }

            for decor in &state.decorations {
                match decor {
                    layout::Decoration::NoteMarker { bounds: rect } => {
                        if visible_y(*rect) && ink.annotation.show_marker {
                            let width = px(ink.annotation.marker_width_px * factor);
                            let h = rect.size.height.min(px(12. * factor));
                            let origin = point(
                                rect.left() - width - px(4. * factor),
                                rect.top() + px(3. * factor),
                            );
                            if origin.x >= bounds.left() {
                                window.paint_quad(
                                    fill(
                                        Bounds::new(origin, size(width, h)),
                                        rgb(snapshot.ink.annotation.to_u32_rgb()),
                                    )
                                    .corner_radii(width * 0.5),
                                );
                            }
                        }
                    }
                    layout::Decoration::HeadingUnderline { bounds: rect } => {
                        if !visible_y(*rect) {
                            continue;
                        }
                        let rect = *rect;
                        window.paint_quad(fill(
                            Bounds::new(
                                point(rect.origin.x, rect.bottom() + px(3.)),
                                size(rect.size.width, px(1.)),
                            ),
                            rgb(theme.border_color.to_u32_rgb()),
                        ));
                    }
                    layout::Decoration::CodeFenceRow {
                        bounds: rect,
                        top,
                        bottom,
                    } => {
                        if !visible_y(*rect) {
                            continue;
                        }
                        let rect = *rect;
                        let top = *top;
                        let bottom = *bottom;
                        window.paint_quad(fill(rect, rgb(code_bg_rgb)));
                        let border_color = rgb(code_border_rgb);
                        // Left & right 1px walls (0px corner radius)
                        window.paint_quad(fill(
                            Bounds::new(rect.origin, size(px(1.), rect.size.height)),
                            border_color,
                        ));
                        window.paint_quad(fill(
                            Bounds::new(
                                point(rect.right() - px(1.), rect.origin.y),
                                size(px(1.), rect.size.height),
                            ),
                            border_color,
                        ));
                        if top {
                            window.paint_quad(fill(
                                Bounds::new(rect.origin, size(rect.size.width, px(1.))),
                                border_color,
                            ));
                        }
                        if bottom {
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(rect.origin.x, rect.bottom() - px(1.)),
                                    size(rect.size.width, px(1.)),
                                ),
                                border_color,
                            ));
                        }
                    }
                    layout::Decoration::LeftBar {
                        depth,
                        anchor,
                        bounds: rect,
                        color,
                        bar_width,
                        tint_alpha,
                    } => {
                        if !visible_y(*rect) {
                            continue;
                        }
                        let rect = *rect;
                        let color = *color;
                        let bar_width = *bar_width;
                        let tint_alpha = *tint_alpha;
                        if tint_alpha > 0 {
                            let tint = (u32::from(color.r) << 24)
                                | (u32::from(color.g) << 16)
                                | (u32::from(color.b) << 8)
                                | u32::from(tint_alpha);
                            window.paint_quad(fill(rect, rgba(tint)));
                        }
                        if *depth > 0 && ink.quote.amplitude_px > 0. {
                            #[cfg(feature = "native-smoke")]
                            let t_stroke = std::time::Instant::now();
                            let view = state.paper;
                            let offset = view.map_or(0., |v| {
                                v.scroll + f64::from(f32::from(rect.top() - v.clip.top()))
                            });
                            let mut paths = self.0.read(cx).strokes.borrow_mut();
                            paths.draw(
                                window,
                                strokes::Region {
                                    bounds: rect,
                                    offset,
                                    anchor: *anchor,
                                    depth: *depth,
                                },
                                &snapshot,
                                factor,
                            );
                            #[cfg(feature = "native-smoke")]
                            {
                                strokes_cpu_us += t_stroke.elapsed().as_micros();
                            }
                            continue;
                        }
                        window.paint_quad(fill(
                            Bounds::new(rect.origin, size(px(bar_width), rect.size.height)),
                            rgb(color.to_u32_rgb()),
                        ));
                    }
                    layout::Decoration::HorizontalRule {
                        bounds: rect,
                        anchor,
                    } => {
                        if !visible_y(*rect) {
                            continue;
                        }
                        if ink.divider.amplitude_px > 0. {
                            #[cfg(feature = "native-smoke")]
                            let t_stroke = std::time::Instant::now();
                            self.0.read(cx).strokes.borrow_mut().draw(
                                window,
                                strokes::Region {
                                    bounds: *rect,
                                    offset: 0.,
                                    anchor: *anchor,
                                    depth: 0,
                                },
                                &snapshot,
                                factor,
                            );
                            #[cfg(feature = "native-smoke")]
                            {
                                strokes_cpu_us += t_stroke.elapsed().as_micros();
                            }
                            continue;
                        }
                        let rect = *rect;
                        let mid_y = rect.origin.y + rect.size.height * 0.5;
                        window.paint_quad(fill(
                            Bounds::new(point(rect.origin.x, mid_y), size(rect.size.width, px(1.))),
                            rgb(hr_rgb),
                        ));
                    }
                    layout::Decoration::GutterLabel {
                        origin,
                        label,
                        font_size,
                        line_height,
                    } => {
                        let origin = *origin;
                        let label = *label;
                        let font_size = *font_size;
                        let line_height = *line_height;
                        let mut font = window.text_style().font();
                        font.family = theme.mono_font_family.clone().into();
                        let run = TextRun {
                            len: label.len(),
                            font,
                            color: rgb(theme.syntax_muted.to_u32_rgb()).into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let shaped =
                            window
                                .text_system()
                                .shape_line(label.into(), font_size, &[run], None);
                        let _ =
                            shaped.paint(origin, line_height, TextAlign::Left, None, window, cx);
                    }
                    layout::Decoration::CodeLangTag {
                        right_x,
                        top_y,
                        lang,
                        font_size,
                        line_height,
                    } => {
                        let right_x = *right_x;
                        let top_y = *top_y;
                        let font_size = *font_size;
                        let line_height = *line_height;
                        let mut font = window.text_style().font();
                        font.family = theme.mono_font_family.clone().into();
                        let run = TextRun {
                            len: lang.len(),
                            font,
                            color: rgb(theme.text_muted.to_u32_rgb()).into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let shaped = window.text_system().shape_line(
                            lang.clone().into(),
                            font_size,
                            &[run],
                            None,
                        );
                        let origin = point(right_x - shaped.width, top_y);
                        let _ =
                            shaped.paint(origin, line_height, TextAlign::Left, None, window, cx);
                    }
                    layout::Decoration::DiagnosticUnderline { bounds: rect } => {
                        if !visible_y(*rect) {
                            continue;
                        }
                        let rect = *rect;
                        let c = theme.alert_caution;
                        let wash_alpha: u32 = if theme.is_dark { 0x22 } else { 0x16 };
                        let wash = (u32::from(c.r) << 24)
                            | (u32::from(c.g) << 16)
                            | (u32::from(c.b) << 8)
                            | wash_alpha;
                        let line_color = rgb(c.to_u32_rgb());
                        window.paint_quad(fill(rect, rgba(wash)));
                        window.paint_quad(fill(
                            Bounds::new(
                                point(rect.origin.x, rect.bottom() - px(1.5)),
                                size(rect.size.width.max(px(4.)), px(1.5)),
                            ),
                            line_color,
                        ));
                    }
                }
            }

            #[cfg(feature = "native-smoke")]
            if state.paper.is_some()
                && std::env::var("PAPYRUS_THEME_CASE").as_deref() == Ok("paper")
            {
                eprintln!(
                    "background_and_blocks_us={} viewport_rows={} marker_bytes={}",
                    ink_start.elapsed().as_micros(),
                    state.rows.len(),
                    state
                        .rows
                        .iter()
                        .map(|r| r.highlights.capacity() * std::mem::size_of::<Range<Pixels>>())
                        .sum::<usize>()
                );
            }
            for cell in &state.cells {
                if !visible_y(cell.bounds) {
                    continue;
                }
                let bg = if cell.selected {
                    rgba(sel_rgba)
                } else if cell.active {
                    rgba(active_cell_rgba)
                } else if cell.header {
                    rgb(theme.table_header_bg.to_u32_rgb())
                } else {
                    rgb(theme.page_bg.to_u32_rgb())
                };
                if theme.table_three_line {
                    window.paint_quad(fill(cell.bounds, bg));
                    if cell.header {
                        // Booktabs toprule (1.6px) and midrule (1px)
                        window.paint_quad(fill(
                            Bounds::new(cell.bounds.origin, size(cell.bounds.size.width, px(1.6))),
                            rgb(table_rule_rgb),
                        ));
                        window.paint_quad(fill(
                            Bounds::new(
                                point(cell.bounds.origin.x, cell.bounds.bottom() - px(1.)),
                                size(cell.bounds.size.width, px(1.)),
                            ),
                            rgb(table_rule_rgb),
                        ));
                    }
                    if cell.last_row {
                        // Booktabs bottomrule (1.6px)
                        window.paint_quad(fill(
                            Bounds::new(
                                point(cell.bounds.origin.x, cell.bounds.bottom() - px(1.6)),
                                size(cell.bounds.size.width, px(1.6)),
                            ),
                            rgb(table_rule_rgb),
                        ));
                    }
                } else {
                    window.paint_quad(fill(cell.bounds, rgb(theme.border_color.to_u32_rgb())));
                    let half = if ink.table != papyrus_theme::Stroke::default() {
                        let physical = (ink.table.width_px * factor * window.scale_factor())
                            .round()
                            .max(1.);
                        px(physical / window.scale_factor() * 0.5)
                    } else {
                        px(0.85)
                    };
                    window.paint_quad(fill(cell.bounds.inset(half), bg));
                }
            }
            for media in &state.media {
                if visible_y(media.bounds) {
                    media.paint(window, cx);
                }
            }
            for pic in &state.pictures {
                if !visible_y(pic.bounds) {
                    continue;
                }
                if let Some(scene) = &pic.scene {
                    pictures::paint_scene(scene, pic.bounds, window, cx);
                } else if let Some(img) = &pic.bitmap {
                    let _ = window.paint_image(
                        pic.bounds,
                        pic.bounds,
                        Default::default(),
                        img.clone(),
                        0,
                        false,
                    );
                } else {
                    window.paint_quad(fill(pic.bounds, rgb(theme.surface_bg.to_u32_rgb())));
                }
            }
            let caret_row = state
                .rows
                .iter()
                .rposition(|row| state.caret >= row.start && state.caret <= row.end);
            for (row_index, row) in state.rows.iter().enumerate() {
                if row.origin.y + row.height < clip_top || row.origin.y > clip_bottom {
                    continue;
                }
                let _ = row.shape.paint_background(
                    row.origin,
                    row.height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
                if !row.highlights.is_empty() {
                    #[cfg(feature = "native-smoke")]
                    let t_hi = std::time::Instant::now();
                    let mask = row.cell.map_or(bounds, |cell| cell.intersect(&bounds));
                    window.with_content_mask(Some(ContentMask { bounds: mask }), |window| {
                        paper::highlight(&snapshot, row, window)
                    });
                    #[cfg(feature = "native-smoke")]
                    {
                        highlight_cpu_us += t_hi.elapsed().as_micros();
                    }
                }
                if !(row.cell.is_some() && state.cells.iter().any(|c| c.selected))
                    && !state.selection.is_empty()
                    && state.selection.start < row.next
                    && state.selection.end > row.start
                {
                    window.paint_quad(fill(
                        row.rect(state.selection.start, state.selection.end),
                        rgba(sel_rgba),
                    ));
                }
                let _ = row
                    .shape
                    .paint(row.origin, row.height, TextAlign::Left, None, window, cx);
                if focus.is_focused(window)
                    && (state.selection.is_empty() || state.marked.is_some())
                    && caret_row == Some(row_index)
                {
                    window.paint_quad(fill(row.caret_rect(state.caret), rgb(caret_rgb)));
                }
            }
            #[cfg(feature = "native-smoke")]
            if std::env::var("PAPYRUS_THEME_CASE").as_deref() == Ok("m6-bench") {
                eprintln!(
                    "m6_paint_cpu paper_us={} strokes_us={} highlight_us={} total_us={} pattern={:?} dark={} rows={}",
                    paper_cpu_us,
                    strokes_cpu_us,
                    highlight_cpu_us,
                    paper_cpu_us + strokes_cpu_us + highlight_cpu_us,
                    snapshot.paper.pattern,
                    snapshot.is_dark,
                    state.rows.len(),
                );
            }
            for card in &state.floating_media {
                card.paint(window, cx);
            }
            if state.scrollbar.scrollable {
                let (hovered, dragging) = {
                    let ed = self.0.read(cx);
                    (ed.scrollbar_hovered, ed.scrollbar_drag.is_some())
                };
                let active = hovered || dragging;
                if active {
                    let track_alpha: u32 = if theme.is_dark { 0x18 } else { 0x12 };
                    let track_c = (u32::from(theme.text_muted.r) << 24)
                        | (u32::from(theme.text_muted.g) << 16)
                        | (u32::from(theme.text_muted.b) << 8)
                        | track_alpha;
                    window.paint_quad(fill(state.scrollbar.track, rgba(track_c)));
                }
                let thumb_w = if active { px(8.) } else { px(6.) };
                let thumb_x = state.scrollbar.track.right() - thumb_w - px(2.);
                let thumb_rect = Bounds::new(
                    point(thumb_x, state.scrollbar.thumb.origin.y),
                    size(thumb_w, state.scrollbar.thumb.size.height),
                );
                let thumb_alpha: u32 = if dragging {
                    0xB8
                } else if hovered {
                    0x88
                } else if theme.is_dark {
                    0x58
                } else {
                    0x48
                };
                let thumb_c = (u32::from(theme.text_muted.r) << 24)
                    | (u32::from(theme.text_muted.g) << 16)
                    | (u32::from(theme.text_muted.b) << 8)
                    | thumb_alpha;
                window.paint_quad(fill(thumb_rect, rgba(thumb_c)).corner_radii(px(4.)));
            }
        });
        self.0.update(cx, |editor, _| {
            editor.scrollbar = state.scrollbar;
            editor.image_hits = state
                .floating_media
                .iter()
                .flat_map(|m| {
                    m.hits
                        .iter()
                        .copied()
                        .chain(std::iter::once((m.bounds, m.source.start)))
                })
                .chain(state.media.iter().flat_map(|m| m.hits.iter().copied()))
                .chain(state.pictures.iter().map(|p| (p.bounds, p.source)))
                .chain(state.media.iter().map(|m| (m.bounds, m.source.start)))
                .collect();
            editor.rows = std::mem::take(&mut state.rows);
            editor.rows_version = Some((editor.document.version(), editor.document.content_id()));
        });
    }
}
