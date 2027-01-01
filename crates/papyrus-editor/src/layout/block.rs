use super::inline::{ActiveMathPreview, inline_formulas, inline_svgs};
use super::{Decoration, Line, base};
use crate::*;
use preview::{HtmlImgSpec, PreviewRow, RowDecor};

enum BlockMediaOutcome {
    Rendered(u64, f32),
    NotBlockMedia,
    Reveal {
        active_preview: Option<ActiveMathPreview>,
        block_diag: Option<MathDiagnosticEntry>,
    },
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

    pub(super) fn layout_line(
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
        let zoom_f = self.zoom_ratio();
        let font_size = self.effective_font_size_px();
        let (reveal_media, active_math_block_preview, block_math_diag) = if reuse {
            match self.try_layout_block_media(
                display, at, caret, origin, width, zoom_f, font_size, &theme, state, window,
            ) {
                BlockMediaOutcome::Rendered(span_end, height) => {
                    return Some((span_end, height, false));
                }
                BlockMediaOutcome::NotBlockMedia => (false, None, None),
                BlockMediaOutcome::Reveal {
                    active_preview,
                    block_diag,
                } => (true, active_preview, block_diag),
            }
        } else {
            (false, None, None)
        };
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

        if reuse
            && !reveal_media
            && !is_editing_line
            && !caret_on_row
            && !has_row_selection
            && let Some(laid_out) = self.try_layout_standalone_image(
                display,
                at,
                end,
                next,
                &text,
                origin,
                width,
                zoom_f,
                font_size,
                projection.as_ref(),
                html_img.as_ref(),
                state,
                window,
            )
        {
            return Some(laid_out);
        }

        let mut line = self.build_projected_row(
            text,
            display,
            after,
            at,
            end,
            caret,
            reuse,
            reveal_media,
            is_editing_line,
            font_size,
            row_h,
            &theme,
            projection.as_ref(),
            &state.selection,
            window,
        );
        self.apply_code_fence_highlighting(&mut line, at, &theme);

        if self.snapshot.roles.code_ligatures.is_some() && !self.single_line && !self.is_preview() {
            for run in &mut line.runs {
                run.font.family = theme.mono_font_family.clone().into();
            }
        }
        line.apply_ink(&self.snapshot);
        self.document_fonts.route(&mut line, &self.snapshot.roles);
        if self.snapshot.roles.code_ligatures.is_some()
            && !self.single_line
            && (!self.is_preview() || matches!(line.decor, RowDecor::CodeFence { .. }))
        {
            line.font_size =
                px(font_size * self.snapshot.roles.code.size_px / self.snapshot.roles.body.size_px);
            line.line_height = f32::from(line.font_size) * self.snapshot.roles.code.line_height;
        }
        let layout = Line {
            breaks: self.is_preview() && !is_editing_line && !caret_on_row,
            source: at..end,
            next,
            origin: point(origin.x - self.horizontal, origin.y),
            width: if self.is_preview() { width } else { f32::MAX },
        };
        let macro_env_hash =
            rich_media::macro_env_hash(self.parsed.as_ref().map(|(_, p, _)| p.as_ref()));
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
                &self.snapshot,
                macro_env_hash,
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
            &self.snapshot,
            macro_env_hash,
            window,
            state,
            &inline,
            self.composition.is_none().then_some(&mut self.shapes),
        );
        self.attach_diagnostics_and_cards(
            at,
            end,
            next,
            caret,
            caret_on_row,
            reuse,
            origin,
            width,
            height,
            font_size,
            row_start_idx,
            inline_math_diags,
            block_math_diag,
            active_math_block_preview,
            active_inline_preview,
            &theme,
            macro_env_hash,
            state,
            window,
        );
        if reuse {
            self.attach_row_images(
                at,
                end,
                origin,
                width,
                zoom_f,
                &mut height,
                projection.as_ref(),
                html_img.as_ref(),
                state,
            );
        }
        Some((
            next,
            height,
            next == at || to_display(next) == self.display_len() && end == next,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn try_layout_block_media(
        &mut self,
        display: u64,
        at: u64,
        caret: u64,
        origin: Point<Pixels>,
        width: f32,
        zoom_f: f32,
        font_size: f32,
        theme: &papyrus_theme::DocumentTheme,
        state: &mut SurfacePaint,
        window: &Window,
    ) -> BlockMediaOutcome {
        let Some((_, parsed, _)) = &self.parsed else {
            return BlockMediaOutcome::NotBlockMedia;
        };
        let Some((span, body_start, kind)) =
            rich_media::block_media_with_body(parsed, at, &self.dialect).or_else(|| {
                rich_media::raw_svg_block(parsed, at, |span| {
                    self.display_read(display..display + span.end - span.start)
                })
            })
        else {
            return BlockMediaOutcome::NotBlockMedia;
        };
        let to_display = |p: u64| display + (p - at);
        let caret_in_block = !self.read_only && span.start <= caret && caret <= span.end;
        let editing_in_block = self.rich()
            && self
                .editing_line
                .is_some_and(|l| span.start <= l && l <= span.end);
        let selecting_svg = matches!(&kind, rich_media::BlockMedia::Svg(_))
            && !state.selection.is_empty()
            && state.selection.start < to_display(span.end)
            && state.selection.end > display;
        let math_ink = rich_media::theme_rgba(self.snapshot.ink.math);
        let macro_env_hash = rich_media::macro_env_hash(Some(parsed.as_ref()));
        if caret_in_block || editing_in_block || selecting_svg {
            let mut active_preview = None;
            let mut block_diag = None;
            if let rich_media::BlockMedia::Math(ref source) = kind
                && !source.trim().is_empty()
            {
                block_diag = rich_media::diagnose_formula_span(source, body_start, span.clone());
                active_preview = Some((source.clone(), body_start, span, math_ink));
            }
            return BlockMediaOutcome::Reveal {
                active_preview,
                block_diag,
            };
        }
        let math_fs = (font_size * 1.25).max(8.);
        let density_q = pictures::density_bucket(zoom_f, window.scale_factor());
        let mut block_diag = None;
        let media = match kind {
            rich_media::BlockMedia::Math(ref source) => {
                if let Some(names) = papyrus_markdown::macro_only_names(source) {
                    Some(rich_media::macro_definition_badge(
                        &names,
                        span.clone(),
                        origin,
                        width,
                        font_size,
                        theme,
                        window,
                    ))
                } else {
                    let rendered = rich_media::formula(
                        source,
                        span.clone(),
                        origin,
                        width,
                        math_fs,
                        math_ink,
                        rich_media::MathContext::new(window, theme, &self.snapshot, macro_env_hash),
                    );
                    if rendered.is_none() {
                        block_diag =
                            rich_media::diagnose_formula_span(source, body_start, span.clone());
                    }
                    rendered
                }
            }
            rich_media::BlockMedia::Svg(source) => {
                self.pictures.svg(source, density_q).map(|(image, dims)| {
                    rich_media::block_bitmap(span.clone(), origin, width, image, dims, zoom_f)
                })
            }
            rich_media::BlockMedia::Mermaid(source) => {
                let diag_style =
                    rich_media::diagram_render_style(&self.snapshot, &self.document_fonts);
                self.pictures
                    .diagram(&source, &diag_style, density_q)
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
                            &diag_style,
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
                            &diag_style,
                            window,
                        )
                    })
            }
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
                stops: Default::default(),
                highlights: vec![],
                rule: false,
                shape,
                boundaries: Some(vec![(0, span.start), (0, span.end)]),
                cell: None,
            });
            state.media.push(media);
            return BlockMediaOutcome::Rendered(span.end, height);
        }
        BlockMediaOutcome::Reveal {
            active_preview: None,
            block_diag,
        }
    }

    /// Standalone committed Markdown `![alt](url)` or HTML `<img ...>` line:
    /// render ONLY the clean centered image (hiding raw alt-text / HTML tag) unless
    /// the caret/selection is on this line or the image failed to load.
    #[allow(clippy::too_many_arguments)]
    fn try_layout_standalone_image(
        &mut self,
        display: u64,
        at: u64,
        end: u64,
        next: u64,
        text: &str,
        origin: Point<Pixels>,
        width: f32,
        zoom_f: f32,
        font_size: f32,
        projection: Option<&Arc<Projection>>,
        html_img: Option<&HtmlImgSpec>,
        state: &mut SurfacePaint,
        window: &Window,
    ) -> Option<(u64, f32, bool)> {
        let to_display = |p: u64| display + (p - at);
        let standalone_md_img = projection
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
        let candidate = standalone_md_img
            .or_else(|| html_img.map(|spec| (spec.src.clone(), spec.sizing, at + 4)));
        let (dest, sizing, hit_pos) = candidate?;
        let pic = self.pictures.place_sized(
            self.path.as_deref(),
            &dest,
            hit_pos.min(end),
            point(origin.x, origin.y + px(8. * zoom_f)),
            width,
            zoom_f,
            sizing,
        )?;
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
            stops: Default::default(),
            highlights: vec![],
            rule: false,
            shape,
            boundaries: Some(vec![(0, at), (0, end)]),
            cell: None,
        });
        state.pictures.push(pic);
        Some((
            next,
            total_h,
            next == at || to_display(next) == self.display_len() && end == next,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_projected_row(
        &self,
        text: String,
        display: u64,
        after: u64,
        at: u64,
        end: u64,
        caret: u64,
        reuse: bool,
        reveal_media: bool,
        is_editing_line: bool,
        font_size: f32,
        row_h: f32,
        theme: &papyrus_theme::DocumentTheme,
        projection: Option<&Arc<Projection>>,
        selection: &Range<u64>,
        window: &Window,
    ) -> PreviewRow {
        let mut base = base(window, theme, self.is_preview() && !self.single_line);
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
        let projected = projection.filter(|_| !reveal_media).and_then(|p| {
            preview::row_with_editing(
                p,
                &text,
                at,
                caret,
                &runs[0],
                theme,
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
            marks: vec![],
            notes: vec![],
            alerts: vec![],
            anchor: 0,
            note_definition: false,
            use_stroke: false,
            heading: false,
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
                    theme,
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
            && (!selection.is_empty() && selection.start < after && selection.end > display)
        {
            line.collapsed = false;
        }
        line
    }

    /// Attach visual error underlines for document-level `MathDiagnostic`,
    /// formula-level `diagnose_syntax`, and spelling issues, plus floating
    /// live math preview / diagnostic banners below the active line.
    #[allow(clippy::too_many_arguments)]
    fn attach_diagnostics_and_cards(
        &self,
        at: u64,
        end: u64,
        next: u64,
        caret: u64,
        caret_on_row: bool,
        reuse: bool,
        origin: Point<Pixels>,
        width: f32,
        height: f32,
        font_size: f32,
        row_start_idx: usize,
        inline_math_diags: Vec<MathDiagnosticEntry>,
        block_math_diag: Option<MathDiagnosticEntry>,
        active_math_block_preview: Option<ActiveMathPreview>,
        active_inline_preview: Option<ActiveMathPreview>,
        theme: &papyrus_theme::DocumentTheme,
        macro_env_hash: u64,
        state: &mut SurfacePaint,
        window: &Window,
    ) {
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
        let active_math = active_math_block_preview
            .filter(|(_, _, span, _)| next >= span.end || (at <= caret && caret <= end))
            .or(active_inline_preview);
        let mut float_y = height + 4.;
        if let Some((math_src, body_start, math_span, math_ink)) = active_math {
            // When the closing line of an expanded multiline display-math block is visible,
            // replace any earlier caret-line card for the same block so only one preview
            // card renders cleanly below the closing `$$` without obscuring edited lines.
            if next >= math_span.end {
                state.floating_media.retain(|m| m.source != math_span);
            }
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
                    theme,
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
                math_ink,
                rich_media::MathContext::new(window, theme, &self.snapshot, macro_env_hash),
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
                    theme,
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
                theme,
                window,
            );
            state.floating_media.push(card);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn attach_row_images(
        &mut self,
        at: u64,
        end: u64,
        origin: Point<Pixels>,
        width: f32,
        zoom_f: f32,
        height: &mut f32,
        projection: Option<&Arc<Projection>>,
        html_img: Option<&HtmlImgSpec>,
        state: &mut SurfacePaint,
    ) {
        let Some(block) = projection.and_then(|p| {
            p.blocks
                .get(p.blocks.partition_point(|b| b.source.end <= at))
        }) else {
            return;
        };
        for link in block.image_links_in(at..end) {
            if let Some(pic) = self.pictures.place(
                self.path.as_deref(),
                &link.destination,
                link.source.start + 2,
                point(origin.x, origin.y + px(*height + 3. * zoom_f)),
                width,
                zoom_f,
            ) {
                *height += f32::from(pic.bounds.size.height) + 10. * zoom_f;
                state.pictures.push(pic);
            }
        }
        if let Some(spec) = html_img
            && let Some(pic) = self.pictures.place_sized(
                self.path.as_deref(),
                &spec.src,
                (at + 4).min(end),
                point(origin.x, origin.y + px(*height + 3. * zoom_f)),
                width,
                zoom_f,
                spec.sizing,
            )
        {
            *height += f32::from(pic.bounds.size.height) + 10. * zoom_f;
            state.pictures.push(pic);
        }
    }
}
