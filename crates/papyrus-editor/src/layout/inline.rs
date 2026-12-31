use super::{base, slice_runs};
use crate::*;
use preview::PreviewRow;

pub(super) enum InlineKind {
    Math(String),
    Svg(Arc<RenderImage>),
}

pub(super) struct Inline {
    pub(super) display: Range<usize>,
    pub(super) span: Range<u64>,
    pub(super) kind: InlineKind,
    pub(super) font_size: f32,
    pub(super) height: f32,
    pub(super) width: f32,
    pub(super) ink: Rgba,
}

pub(super) type ActiveMathPreview = (String, u64, Range<u64>, Rgba);

fn run_color_at(runs: &[TextRun], offset: usize, fallback: Rgba) -> Rgba {
    let mut pos = 0usize;
    for run in runs {
        let next = pos + run.len;
        if offset < next {
            return run.color.into();
        }
        pos = next;
    }
    fallback
}

const FIGURE_SPACE: &str = "\u{2007}";

fn figure_space_width(row: &PreviewRow, font: &TextRun, w: &Window) -> f32 {
    f32::from(
        w.text_system()
            .shape_line(
                FIGURE_SPACE.into(),
                row.font_size,
                &[TextRun {
                    len: FIGURE_SPACE.len(),
                    ..font.clone()
                }],
                None,
            )
            .width,
    )
    .max(1.)
}

fn splice_placeholder(
    row: &mut PreviewRow,
    display_range: Range<usize>,
    source_range: Range<u64>,
    placeholder: &str,
    font: &TextRun,
) -> usize {
    let start = display_range.start;
    let end = display_range.end;
    let replaced_end = start + placeholder.len();
    let mut runs = slice_runs(&row.runs, 0..start);
    runs.push(TextRun {
        len: placeholder.len(),
        ..font.clone()
    });
    runs.extend(slice_runs(&row.runs, end..row.text.len()));
    let mut boundaries: Vec<_> = row
        .boundaries
        .iter()
        .filter(|(d, s)| *d < start || (*d == start && *s < source_range.start))
        .copied()
        .collect();
    boundaries.extend(
        placeholder
            .char_indices()
            .map(|(i, _)| (start + i, source_range.start)),
    );
    boundaries.push((replaced_end, source_range.end));
    boundaries.extend(
        row.boundaries
            .iter()
            .filter(|(d, s)| *d > end || (*d == end && *s > source_range.end))
            .map(|(d, s)| (replaced_end + (*d - end), *s)),
    );
    for bands in [&mut row.marks, &mut row.notes] {
        bands.retain_mut(|band| {
            if band.end <= start {
                return true;
            }
            if band.start < end {
                return false;
            }
            *band = replaced_end + (band.start - end)..replaced_end + (band.end - end);
            true
        });
    }
    row.text.replace_range(start..end, placeholder);
    row.runs = runs;
    row.boundaries = boundaries;
    replaced_end
}

#[allow(clippy::too_many_arguments)]
pub(super) fn inline_formulas(
    mut row: PreviewRow,
    events: &[papyrus_markdown::SourceEvent],
    caret: u64,
    read_only: bool,
    is_editing_line: bool,
    width: f32,
    theme: &papyrus_theme::DocumentTheme,
    snapshot: &papyrus_theme::ResolvedTheme,
    macro_env_hash: u64,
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
    let fallback_ink = rich_media::theme_rgba(theme.text_primary);
    let font = base(w, theme, true);
    let space_width = figure_space_width(&row, &font, w);
    let math_ctx = rich_media::MathContext::new(w, theme, snapshot, macro_env_hash);
    for event in events {
        let pulldown_cmark::Event::InlineMath(source) = &event.event else {
            continue;
        };
        let caret_in_span = !read_only && event.source.start <= caret && caret <= event.source.end;
        let display_start = row
            .boundaries
            .iter()
            .find(|(_, s)| *s == event.source.start)
            .map(|(d, _)| *d);
        let inline_ink = display_start
            .map(|d| run_color_at(&row.runs, d, fallback_ink))
            .unwrap_or(fallback_ink);
        let delim_len = if display_start
            .and_then(|d| row.text.get(d..))
            .is_some_and(|s| s.starts_with(r"\(") || s.starts_with("$`") || s.starts_with("$$"))
        {
            2u64
        } else {
            1u64
        };
        let body_start = (event.source.start + delim_len).min(event.source.end);
        if caret_in_span && !source.trim().is_empty() {
            active_preview = Some((
                source.to_string(),
                body_start,
                event.source.clone(),
                inline_ink,
            ));
            if let Some(diag) =
                rich_media::diagnose_formula_span(source, body_start, event.source.clone())
            {
                diagnostics.push(diag);
            }
        }
        if caret_in_span || is_editing_line || source.trim().is_empty() {
            continue;
        }
        let Some(start) = display_start else {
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
            inline_ink,
            math_ctx,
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
        let placeholder = FIGURE_SPACE.repeat(reserved);
        let replaced_end = splice_placeholder(
            &mut row,
            start..end,
            event.source.clone(),
            &placeholder,
            &font,
        );
        objects.push(Inline {
            display: start..replaced_end,
            span: event.source.clone(),
            kind: InlineKind::Math(source.to_string()),
            font_size,
            height: f32::from(test.bounds.size.height),
            width: f32::from(test.bounds.size.width),
            ink: inline_ink,
        });
    }
    (row, objects, active_preview, diagnostics)
}

/// Replace complete inline `<svg ...>...</svg>` snippets within a text row with
/// bounded placeholders and inline bitmap objects, revealing raw XML whenever
/// the caret enters the span or the line is actively being edited.
#[allow(clippy::too_many_arguments)]
pub(super) fn inline_svgs(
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
    let space_width = figure_space_width(&row, &font, w);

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
        let placeholder = FIGURE_SPACE.repeat(reserved);
        let old_len = close_end - open_pos;
        let new_len = placeholder.len();

        // Shift existing inline objects that come after this replacement.
        for obj in &mut objects {
            if obj.display.start >= close_end {
                obj.display.start = obj.display.start + new_len - old_len;
                obj.display.end = obj.display.end + new_len - old_len;
            }
        }

        let replaced_end = splice_placeholder(
            &mut row,
            open_pos..close_end,
            src_start..src_end,
            &placeholder,
            &font,
        );
        objects.push(Inline {
            display: open_pos..replaced_end,
            span: src_start..src_end,
            kind: InlineKind::Svg(img),
            font_size,
            height: draw_h,
            width: draw_w,
            ink: rich_media::theme_rgba(theme.text_primary),
        });
        search_from = replaced_end;
    }
    (row, objects)
}
