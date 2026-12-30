// Copyright (c) 2026 LeuJasYoh and Papyrus contributors
// SPDX-License-Identifier: MIT

//! Structured Markdown preprocessor for Pandoc exports (DOCX, EPUB, ODT, LaTeX, HTML, etc.).
//!
//! Uses `pulldown_cmark` UTF-8 byte offsets and Papyrus's own math/Mermaid/SVG/HTML-table
//! pipelines rather than fragile global regexes so code spans, code blocks, and escaped
//! text are never corrupted. Generated PNG assets live in an isolated RAII `TempDir`
//! cleaned up automatically on success, error, cancellation, timeout, or panic.

use std::collections::HashSet;
use std::fs;
use std::io::{self, Cursor, Read};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use image::ImageFormat;
use pulldown_cmark::{Alignment, BlockQuoteKind, CodeBlockKind, Event, Tag, TagEnd};

/// Preprocessed Markdown source plus an optional RAII temporary asset directory
/// containing rasterized Mermaid diagrams, SVGs, and fallback math PNGs.
pub(crate) struct PreparedPandoc {
    pub(crate) markdown: String,
    pub(crate) asset_dir: Option<tempfile::TempDir>,
    pub(crate) docx_equations: Vec<crate::docx_polish::DocxEquationBlock>,
    pub(crate) eq_sentinel_prefix: String,
}

#[derive(Clone, Copy, Debug)]
enum ContainerFrame {
    BlockQuote,
    ListItem { indent_spaces: usize },
}

struct AssetSink<'a> {
    scratch_parent: &'a Path,
    ref_prefix: Option<&'a str>,
    dir: Option<tempfile::TempDir>,
    counter: usize,
}

impl<'a> AssetSink<'a> {
    fn new(scratch_parent: &'a Path, ref_prefix: Option<&'a str>) -> Self {
        Self {
            scratch_parent,
            ref_prefix,
            dir: None,
            counter: 0,
        }
    }

    fn ensure_dir(&mut self) -> io::Result<&Path> {
        if self.dir.is_none() {
            let td = tempfile::Builder::new()
                .prefix(".papyrus-pandoc-assets-")
                .tempdir_in(self.scratch_parent)?;
            self.dir = Some(td);
        }
        Ok(self.dir.as_ref().expect("tempdir initialized").path())
    }

    fn format_ref(&self, name: &str) -> String {
        match self.ref_prefix {
            Some(pfx) if !pfx.is_empty() => format!("{pfx}/{name}"),
            _ => name.to_owned(),
        }
    }

    fn write_png(&mut self, prefix: &str, rgba: &image::RgbaImage) -> io::Result<String> {
        self.counter += 1;
        let name = format!("papyrus-{prefix}-{}.png", self.counter);
        let dir = self.ensure_dir()?;
        let mut buf = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(rgba.clone())
            .write_to(&mut buf, ImageFormat::Png)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        fs::write(dir.join(&name), buf.into_inner())?;
        Ok(self.format_ref(&name))
    }

    fn write_raw_asset(&mut self, prefix: &str, ext: &str, bytes: &[u8]) -> io::Result<String> {
        self.counter += 1;
        let name = format!("papyrus-{prefix}-{}.{ext}", self.counter);
        let dir = self.ensure_dir()?;
        fs::write(dir.join(&name), bytes)?;
        Ok(self.format_ref(&name))
    }

    fn into_dir(self) -> Option<tempfile::TempDir> {
        self.dir
    }
}

/// Strip the Windows `\\?\` verbatim prefix from standard drive paths so
/// Pandoc `--resource-path` and CLI arguments accept them cleanly.
pub(crate) fn strip_windows_verbatim(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(stripped) = s.strip_prefix(r"\\?\")
            && !stripped.starts_with("UNC\\")
            && stripped.len() < 240
        {
            return PathBuf::from(stripped);
        }
    }
    path.to_path_buf()
}

/// Preprocess `source` into Pandoc-ready Markdown and an isolated RAII asset directory.
/// When `asset_ref_prefix` is `Some(dir_name)` (used for LaTeX companion bundles),
/// generated and local image references are rewritten to `{dir_name}/{file}`.
pub(crate) fn prepare_markdown(
    source: &str,
    target_format: &str,
    doc_dir: Option<&Path>,
    dialect: &papyrus_config::DialectOptions,
    scratch_parent: &Path,
    asset_ref_prefix: Option<&str>,
) -> io::Result<PreparedPandoc> {
    let options = papyrus_markdown::options_from_dialect(dialect);
    let norm = papyrus_markdown::math_input::input(source, options, dialect);
    let raw_events: Vec<(Event<'_>, Range<usize>)> =
        papyrus_markdown::math_input::events_with_offsets(source, &norm, options, dialect)
            .collect();

    let first_h1 = find_first_h1_text(&raw_events);
    let doc_labels = papyrus_markdown::equations::collect_document_labels(source, options, dialect);
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    let mut docx_equations: Vec<crate::docx_polish::DocxEquationBlock> = Vec::new();
    let eq_sentinel_prefix = unique_eq_sentinel_prefix(source);
    let mut assets = AssetSink::new(scratch_parent, asset_ref_prefix);
    let canonical_doc_dir = doc_dir.and_then(|d| fs::canonicalize(d).ok());

    let mut idx = 0usize;
    let mut code_depth = 0usize;
    let mut metadata_depth = 0usize;
    let mut link_depth = 0usize;
    let mut image_depth = 0usize;
    let mut table_depth = 0usize;
    let mut footnote_depth = 0usize;
    let mut heading_depth = 0usize;
    let mut inline_span_depth = 0usize;
    let mut container_stack: Vec<ContainerFrame> = Vec::new();

    while idx < raw_events.len() {
        let (ref event, ref range) = raw_events[idx];
        match event {
            Event::Start(Tag::MetadataBlock(_)) => {
                let meta_range = range.clone();
                let end_idx = find_matching_end(&raw_events, idx, |e| {
                    matches!(e, Event::End(TagEnd::MetadataBlock(_)))
                });
                if let Some(ref h1) = first_h1
                    && let Some(raw_meta) = source.get(meta_range.clone())
                    && let Some(rewritten) = strip_duplicate_yaml_title(raw_meta, h1)
                {
                    edits.push((meta_range, rewritten));
                }
                idx = end_idx + 1;
            }
            Event::End(TagEnd::MetadataBlock(_)) => {
                metadata_depth = metadata_depth.saturating_sub(1);
                idx += 1;
            }
            Event::Start(Tag::Link { .. }) => {
                link_depth += 1;
                idx += 1;
            }
            Event::End(TagEnd::Link) => {
                link_depth = link_depth.saturating_sub(1);
                idx += 1;
            }
            Event::Start(Tag::Heading { .. }) => {
                heading_depth += 1;
                idx += 1;
            }
            Event::End(TagEnd::Heading(_)) => {
                heading_depth = heading_depth.saturating_sub(1);
                idx += 1;
            }
            Event::Start(Tag::FootnoteDefinition(_)) => {
                footnote_depth += 1;
                idx += 1;
            }
            Event::End(TagEnd::FootnoteDefinition) => {
                footnote_depth = footnote_depth.saturating_sub(1);
                idx += 1;
            }
            Event::Start(Tag::Emphasis | Tag::Strong | Tag::Strikethrough) => {
                inline_span_depth += 1;
                idx += 1;
            }
            Event::End(TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough) => {
                inline_span_depth = inline_span_depth.saturating_sub(1);
                idx += 1;
            }
            Event::Start(Tag::BlockQuote(kind_opt)) => {
                container_stack.push(ContainerFrame::BlockQuote);
                if let Some(kind) = kind_opt
                    && let Some(alert_edit) = rewrite_gfm_alert_header(source, range.clone(), *kind)
                {
                    edits.push(alert_edit);
                }
                idx += 1;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                if let Some(pos) = container_stack
                    .iter()
                    .rposition(|f| matches!(f, ContainerFrame::BlockQuote))
                {
                    container_stack.remove(pos);
                }
                idx += 1;
            }
            Event::Start(Tag::Item) => {
                let indent_spaces = compute_list_item_indent(source, range.start, &container_stack);
                container_stack.push(ContainerFrame::ListItem { indent_spaces });
                idx += 1;
            }
            Event::End(TagEnd::Item) => {
                if let Some(pos) = container_stack
                    .iter()
                    .rposition(|f| matches!(f, ContainerFrame::ListItem { .. }))
                {
                    container_stack.remove(pos);
                }
                idx += 1;
            }
            Event::Start(Tag::Table(_)) => {
                table_depth += 1;
                idx += 1;
            }
            Event::End(TagEnd::Table) => {
                table_depth = table_depth.saturating_sub(1);
                idx += 1;
            }
            Event::Start(Tag::Paragraph) => {
                // CommonMark parses single-line `<svg>...</svg>` as a paragraph of inline HTML.
                if let Some(raw_para) = source.get(range.clone())
                    && crate::rich::has_standalone_svg_wrapper(raw_para)
                {
                    let end_idx = find_matching_end(&raw_events, idx, |e| {
                        matches!(e, Event::End(TagEnd::Paragraph))
                    });
                    if crate::rich::is_standalone_svg(raw_para)
                        && let Some((rgba, (w, _))) =
                            crate::rich::standalone_svg_at_density(raw_para, 2.0)
                        && let Ok(name) = assets.write_png("svg", &rgba)
                    {
                        let prefix = line_container_prefix(source, range.start);
                        let attr = image_width_attr(w, target_format);
                        edits.push((range.clone(), format!("{prefix}![]({name}){attr}")));
                    } else {
                        let fenced = fence_safe_text(raw_para);
                        edits.push((range.clone(), fenced));
                    }
                    idx = end_idx + 1;
                    continue;
                }
                idx += 1;
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => {
                let block_range = range.clone();
                let info_str = info.as_ref().to_owned();
                let end_idx = find_matching_end(&raw_events, idx, |e| {
                    matches!(e, Event::End(TagEnd::CodeBlock))
                });
                let mut body = String::new();
                for (ev, _) in &raw_events[idx + 1..end_idx] {
                    if let Event::Text(t) = ev {
                        body.push_str(t);
                    }
                }
                if let Some(rich_kind) = crate::rich::fenced(&info_str, dialect) {
                    let prefix = line_container_prefix(source, block_range.start);
                    match rich_kind {
                        crate::rich::Kind::Mermaid => {
                            if let Some((rgba, (w, _))) =
                                crate::rich::diagram_preview_at_density(&body, false, 2.0)
                                && let Ok(name) = assets.write_png("mermaid", &rgba)
                            {
                                let attr = image_width_attr(w, target_format);
                                edits.push((block_range, format!("{prefix}![]({name}){attr}")));
                            }
                        }
                        crate::rich::Kind::Svg => {
                            if let Some((rgba, (w, _))) =
                                crate::rich::standalone_svg_at_density(&body, 2.0)
                                && let Ok(name) = assets.write_png("svg", &rgba)
                            {
                                let attr = image_width_attr(w, target_format);
                                edits.push((block_range, format!("{prefix}![]({name}){attr}")));
                            }
                        }
                        crate::rich::Kind::Display => {
                            if papyrus_markdown::macro_only_names(&body).is_some() {
                                edits.push((block_range, String::new()));
                            } else {
                                let min_start = edits.last().map_or(0, |e| e.0.end);
                                let compact_inline = table_depth > 0
                                    || footnote_depth > 0
                                    || heading_depth > 0
                                    || inline_span_depth > 0
                                    || link_depth > 0;
                                if let Some(edit) = format_display_math_edit(
                                    source,
                                    block_range,
                                    &body,
                                    target_format,
                                    &container_stack,
                                    compact_inline,
                                    min_start,
                                    &mut assets,
                                    &eq_sentinel_prefix,
                                    &mut docx_equations,
                                ) {
                                    edits.push(edit);
                                }
                            }
                        }
                        _ => {}
                    }
                } else if let Some(norm_edit) =
                    normalize_fenced_lang_header(source, block_range, &info_str)
                {
                    edits.push(norm_edit);
                }
                idx = end_idx + 1;
            }
            Event::Start(Tag::CodeBlock(_)) => {
                code_depth += 1;
                idx += 1;
            }
            Event::End(TagEnd::CodeBlock) => {
                code_depth = code_depth.saturating_sub(1);
                idx += 1;
            }
            Event::DisplayMath(expanded) if code_depth == 0 && metadata_depth == 0 => {
                if papyrus_markdown::macro_only_names(expanded).is_some() {
                    edits.push((range.clone(), String::new()));
                } else {
                    let min_start = edits.last().map_or(0, |e| e.0.end);
                    let compact_inline = table_depth > 0
                        || footnote_depth > 0
                        || heading_depth > 0
                        || inline_span_depth > 0
                        || link_depth > 0;
                    if let Some(edit) = format_display_math_edit(
                        source,
                        range.clone(),
                        expanded,
                        target_format,
                        &container_stack,
                        compact_inline,
                        min_start,
                        &mut assets,
                        &eq_sentinel_prefix,
                        &mut docx_equations,
                    ) {
                        edits.push(edit);
                    }
                }
                idx += 1;
            }
            Event::InlineMath(expanded) if code_depth == 0 && metadata_depth == 0 => {
                if dialect.enable_inline_math
                    && let Some(replacement) =
                        format_inline_math_for_pandoc(expanded, target_format, &mut assets)
                {
                    edits.push((range.clone(), replacement));
                }
                idx += 1;
            }
            Event::Start(Tag::HtmlBlock) if code_depth == 0 && metadata_depth == 0 => {
                let block_range = range.clone();
                let end_idx = find_matching_end(&raw_events, idx, |e| {
                    matches!(e, Event::End(TagEnd::HtmlBlock))
                });
                let mut raw = String::new();
                for (ev, _) in &raw_events[idx + 1..end_idx] {
                    if let Event::Html(part) | Event::Text(part) = ev {
                        raw.push_str(part);
                    }
                }
                let prefix = line_container_prefix(source, block_range.start);
                if crate::rich::is_standalone_svg(&raw) {
                    if let Some((rgba, (w, _))) = crate::rich::standalone_svg_at_density(&raw, 2.0)
                        && let Ok(name) = assets.write_png("svg", &rgba)
                    {
                        let attr = image_width_attr(w, target_format);
                        edits.push((block_range, format!("{prefix}![]({name}){attr}\n")));
                    }
                } else if crate::rich::has_standalone_svg_wrapper(&raw)
                    || papyrus_markdown::html_block::is_svg_html_block(&raw)
                {
                    edits.push((block_range, fence_safe_text(&raw)));
                } else if target_format != "html"
                    && let Some(html_table) =
                        papyrus_markdown::html_block::parse_static_html_table(&raw)
                    && let Some(grid_md) = html_table_to_pandoc_grid(&html_table, &prefix)
                {
                    edits.push((block_range, grid_md));
                } else if contains_unsafe_active_html(&raw) {
                    edits.push((block_range, String::new()));
                }
                idx = end_idx + 1;
            }
            Event::InlineHtml(raw) if code_depth == 0 && metadata_depth == 0 => {
                if papyrus_markdown::html_block::is_svg_html_block(raw) {
                    let start_byte = range.start;
                    let mut end_byte = range.end;
                    let mut svg_buf = raw.to_string();
                    let trimmed_end = raw.trim_end();
                    let mut closed = trimmed_end.ends_with("/>")
                        || trimmed_end.len().checked_sub(6).is_some_and(|s| {
                            trimmed_end.as_bytes()[s..].eq_ignore_ascii_case(b"</svg>")
                        });
                    let mut svg_depth = usize::from(!closed);
                    let mut j = idx + 1;
                    while svg_depth > 0 && j < raw_events.len() {
                        match &raw_events[j].0 {
                            Event::InlineHtml(part) | Event::Html(part) => {
                                if svg_buf.len() + part.len() <= 65_536 {
                                    svg_buf.push_str(part);
                                    end_byte = raw_events[j].1.end;
                                    if papyrus_markdown::html_block::is_svg_html_block(part)
                                        && !part.trim_end().ends_with("/>")
                                    {
                                        svg_depth += 1;
                                    } else if part.trim().eq_ignore_ascii_case("</svg>") {
                                        svg_depth = svg_depth.saturating_sub(1);
                                        if svg_depth == 0 {
                                            closed = true;
                                        }
                                    }
                                    j += 1;
                                } else {
                                    break;
                                }
                            }
                            Event::Text(part) if svg_buf.len() + part.len() <= 65_536 => {
                                svg_buf.push_str(part);
                                end_byte = raw_events[j].1.end;
                                j += 1;
                            }
                            Event::SoftBreak if svg_buf.len() < 65_536 => {
                                svg_buf.push('\n');
                                end_byte = raw_events[j].1.end;
                                j += 1;
                            }
                            _ => break,
                        }
                    }
                    if closed
                        && crate::rich::is_standalone_svg(&svg_buf)
                        && let Some((rgba, (_, h))) =
                            crate::rich::standalone_svg_at_density(&svg_buf, 2.0)
                        && let Ok(name) = assets.write_png("inlinesvg", &rgba)
                    {
                        let height_attr = if h <= 36.0 { "{height=1.2em}" } else { "" };
                        edits.push((start_byte..end_byte, format!("![]({name}){height_attr}")));
                    } else if contains_unsafe_active_html(&svg_buf) {
                        edits.push((start_byte..end_byte, String::new()));
                    }
                    idx = j;
                    continue;
                } else if contains_unsafe_active_html(raw) {
                    edits.push((range.clone(), String::new()));
                } else if target_format != "html"
                    && let Some((span_end_idx, byte_end, rewritten)) =
                        rewrite_inline_html_formatting(source, &raw_events, idx)
                {
                    edits.push((range.start..byte_end, rewritten));
                    idx = span_end_idx + 1;
                    continue;
                }
                idx += 1;
            }
            Event::Start(Tag::Image { dest_url, .. }) if code_depth == 0 && metadata_depth == 0 => {
                let img_range = range.clone();
                let dest = dest_url.as_ref().to_owned();
                let end_idx =
                    find_matching_end(&raw_events, idx, |e| matches!(e, Event::End(TagEnd::Image)));
                let mut alt = String::new();
                for (ev, _) in &raw_events[idx + 1..end_idx] {
                    if let Event::Text(t) | Event::Code(t) = ev {
                        alt.push_str(t);
                    }
                }
                if let Some(replacement) = rewrite_image_for_pandoc(
                    &dest,
                    &alt,
                    doc_dir,
                    canonical_doc_dir.as_deref(),
                    &mut assets,
                ) {
                    edits.push((img_range, replacement));
                }
                image_depth += 1;
                idx = end_idx + 1;
                image_depth = image_depth.saturating_sub(1);
            }
            Event::Text(_) if code_depth == 0 && metadata_depth == 0 && image_depth == 0 => {
                // Coalesce contiguous verbatim text events so `[[target|alias]]`,
                // `==highlight==`, and `:emoji:` spanning multiple events are handled intact.
                let mut run_end_idx = idx;
                let run_start = range.start;
                let mut run_end = range.end;
                while run_end_idx + 1 < raw_events.len() {
                    if let (Event::Text(_), next_r) = &raw_events[run_end_idx + 1]
                        && next_r.start == run_end
                    {
                        run_end = next_r.end;
                        run_end_idx += 1;
                    } else {
                        break;
                    }
                }
                let min_start = edits.last().map_or(0, |e| e.0.end);
                let eff_start = run_start.max(min_start);
                if eff_start < run_end
                    && let Some(raw_slice) = source.get(eff_start..run_end)
                {
                    let mut current = std::borrow::Cow::Borrowed(raw_slice);
                    if let Some(rewritten) =
                        rewrite_prose_extensions(&current, dialect, link_depth > 0)
                    {
                        current = std::borrow::Cow::Owned(rewritten);
                    }
                    if let Some(resolved) = papyrus_markdown::equations::resolve_prose_equation_refs(
                        &current,
                        &doc_labels,
                    ) {
                        current = std::borrow::Cow::Owned(resolved);
                    }
                    if let std::borrow::Cow::Owned(final_text) = current {
                        edits.push((eff_start..run_end, final_text));
                    }
                }
                idx = run_end_idx + 1;
            }
            _ => {
                idx += 1;
            }
        }
    }

    let markdown = apply_non_overlapping_edits(source, edits);
    let eq_sentinel_prefix = if docx_equations.is_empty() {
        String::new()
    } else {
        eq_sentinel_prefix
    };
    Ok(PreparedPandoc {
        markdown,
        asset_dir: assets.into_dir(),
        docx_equations,
        eq_sentinel_prefix,
    })
}

/// Generate a deterministic, collision-free per-export ASCII alphanumeric sentinel prefix
/// that is guaranteed never to appear anywhere in `source`.
fn unique_eq_sentinel_prefix(source: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in source.as_bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut prefix = format!("PAPYRUSEQTOK{:012X}M", hash & 0xFFFF_FFFF_FFFF);
    while source.contains(&prefix) {
        prefix.push('Z');
    }
    prefix
}

/// Compute the CommonMark continuation indentation (in spaces) contributed by the list item
/// starting at `item_start`, relative to any enclosing `container_stack` frames.
fn compute_list_item_indent(
    source: &str,
    item_start: usize,
    outer_stack: &[ContainerFrame],
) -> usize {
    let line_start = source[..item_start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = source[item_start..]
        .find('\n')
        .map_or(source.len(), |d| item_start + d);
    let line = source[line_start..line_end].trim_end_matches('\r');
    let bytes = line.as_bytes();

    // Skip blockquote `>` prefixes already accounted for by outer BlockQuote frames.
    let outer_bqs = outer_stack
        .iter()
        .filter(|f| matches!(f, ContainerFrame::BlockQuote))
        .count();
    let mut pos = 0usize;
    let mut skipped_bqs = 0usize;
    while skipped_bqs < outer_bqs && pos < bytes.len() {
        while pos < bytes.len() && bytes[pos] == b' ' {
            pos += 1;
        }
        if bytes.get(pos) == Some(&b'>') {
            pos += 1;
            if bytes.get(pos) == Some(&b' ') {
                pos += 1;
            }
            skipped_bqs += 1;
        } else {
            break;
        }
    }

    // Count spaces already accounted for by outer ListItem frames after the last BlockQuote.
    let last_bq = outer_stack
        .iter()
        .rposition(|f| matches!(f, ContainerFrame::BlockQuote));
    let tail_frames = match last_bq {
        Some(idx) => &outer_stack[idx + 1..],
        None => outer_stack,
    };
    let outer_list_cols: usize = tail_frames
        .iter()
        .map(|f| match *f {
            ContainerFrame::ListItem { indent_spaces } => indent_spaces,
            ContainerFrame::BlockQuote => 0,
        })
        .sum();

    let mut cols_from_segment = 0usize;
    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
        cols_from_segment += if bytes[pos] == b'\t' { 4 } else { 1 };
        pos += 1;
    }

    // Parse unordered (`-`, `*`, `+`) or ordered (`123.` / `123)`) marker.
    let marker_len = if pos < bytes.len() && matches!(bytes[pos], b'-' | b'*' | b'+') {
        pos += 1;
        1usize
    } else {
        let d_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos > d_start && pos < bytes.len() && matches!(bytes[pos], b'.' | b')') {
            pos += 1;
            pos - d_start
        } else {
            return 2;
        }
    };

    let mut after_spaces = 0usize;
    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
        after_spaces += if bytes[pos] == b'\t' { 4 } else { 1 };
        pos += 1;
    }
    let content_spaces = if pos >= bytes.len() || after_spaces >= 5 {
        1
    } else {
        after_spaces.max(1)
    };
    let total_cols = cols_from_segment + marker_len + content_spaces;
    total_cols.saturating_sub(outer_list_cols).clamp(2, 8)
}

fn container_prefixes(stack: &[ContainerFrame]) -> (String, String) {
    let mut cont = String::new();
    for frame in stack {
        match *frame {
            ContainerFrame::BlockQuote => cont.push_str("> "),
            ContainerFrame::ListItem { indent_spaces } => {
                for _ in 0..indent_spaces {
                    cont.push(' ');
                }
            }
        }
    }
    let last_bq = stack
        .iter()
        .rposition(|f| matches!(f, ContainerFrame::BlockQuote));
    let mut blank = String::new();
    if let Some(end_idx) = last_bq {
        for frame in &stack[..=end_idx] {
            match *frame {
                ContainerFrame::BlockQuote => blank.push_str("> "),
                ContainerFrame::ListItem { indent_spaces } => {
                    for _ in 0..indent_spaces {
                        blank.push(' ');
                    }
                }
            }
        }
    }
    (cont, blank)
}

fn is_blank_container_line(line: &str) -> bool {
    line.bytes()
        .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'>'))
}

/// Returns `true` when `before_on_line` consists solely of optional blockquote/indent
/// prefixes followed by a bare list marker (`- `, `* `, `+ `, `1. `, `1) `, etc.)
/// with no prose before the equation.
fn is_bare_list_marker_line(before_on_line: &str) -> bool {
    let bytes = before_on_line.as_bytes();
    let mut pos = 0usize;
    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t' | b'>') {
        pos += 1;
    }
    if pos >= bytes.len() {
        return false;
    }
    if matches!(bytes[pos], b'-' | b'*' | b'+') {
        pos += 1;
    } else {
        let d_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos == d_start || pos >= bytes.len() || !matches!(bytes[pos], b'.' | b')') {
            return false;
        }
        pos += 1;
    }
    pos < bytes.len() && bytes[pos..].iter().all(|b| matches!(b, b' ' | b'\t'))
}

/// Splice a multi-line block replacement (`lines`) into `source` at `range`, guaranteeing
/// blank-line isolation from surrounding prose, list items, and blockquotes without ever
/// duplicating container prefixes (`> ` / list indent) or overlapping prior edits.
fn splice_block_edit(
    source: &str,
    range: Range<usize>,
    lines: &[String],
    stack: &[ContainerFrame],
    min_start: usize,
) -> (Range<usize>, String) {
    let (cont_prefix, blank_line) = container_prefixes(stack);
    let mut block_body = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            block_body.push('\n');
        }
        if line.is_empty() {
            block_body.push_str(&blank_line);
        } else {
            block_body.push_str(&cont_prefix);
            block_body.push_str(line);
        }
    }

    let line_start = source[..range.start].rfind('\n').map_or(0, |i| i + 1);
    let before_on_line = &source[line_start..range.start];
    let (edit_start, leading) =
        if is_blank_container_line(before_on_line) && line_start >= min_start {
            let prev_non_blank = if line_start == 0 {
                false
            } else {
                let prev_end = line_start - 1;
                let prev_start = source[..prev_end].rfind('\n').map_or(0, |i| i + 1);
                !is_blank_container_line(&source[prev_start..prev_end])
            };
            let lead = if prev_non_blank {
                format!("{blank_line}\n")
            } else {
                String::new()
            };
            (line_start, lead)
        } else if is_bare_list_marker_line(before_on_line) {
            // Under CommonMark §5.2, a blank line after `- ` creates an empty orphan bullet;
            // emit a single newline so the first block stays directly inside this list item.
            (range.start, "\n".to_owned())
        } else {
            (range.start, format!("\n{blank_line}\n"))
        };

    let range_ends_with_nl = source[..range.end].ends_with('\n');
    let after = &source[range.end..];
    let (edit_end, trailing) = if range_ends_with_nl {
        let trail = if after.is_empty() {
            "\n".to_owned()
        } else {
            let next_line_end = after.find('\n').unwrap_or(after.len());
            if is_blank_container_line(&after[..next_line_end]) {
                "\n".to_owned()
            } else {
                format!("\n{blank_line}\n")
            }
        };
        (range.end, trail)
    } else {
        let rest_of_line_end = after.find('\n').unwrap_or(after.len());
        let rest_of_line = &after[..rest_of_line_end];
        if rest_of_line.trim().is_empty() {
            let trail = if rest_of_line_end == after.len() {
                String::new()
            } else {
                let after_nl = &after[rest_of_line_end + 1..];
                if after_nl.is_empty() {
                    String::new()
                } else {
                    let next_line_end = after_nl.find('\n').unwrap_or(after_nl.len());
                    if is_blank_container_line(&after_nl[..next_line_end]) {
                        String::new()
                    } else {
                        format!("\n{blank_line}")
                    }
                }
            };
            (range.end, trail)
        } else {
            // Consume horizontal spaces immediately after `range.end` so extra spaces cannot
            // push trailing prose past 4 spaces into an indented code block inside list items.
            let ws_len = rest_of_line.len() - rest_of_line.trim_start_matches([' ', '\t']).len();
            (range.end + ws_len, format!("\n{blank_line}\n{cont_prefix}"))
        }
    };

    let mut replacement = String::with_capacity(leading.len() + block_body.len() + trailing.len());
    replacement.push_str(&leading);
    replacement.push_str(&block_body);
    replacement.push_str(&trailing);
    (edit_start..edit_end, replacement)
}

fn find_matching_end(
    events: &[(Event<'_>, Range<usize>)],
    start_idx: usize,
    is_target_end: impl Fn(&Event<'_>) -> bool,
) -> usize {
    let mut depth = 1usize;
    let mut i = start_idx + 1;
    while i < events.len() {
        match &events[i].0 {
            Event::Start(_) => depth += 1,
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                if depth == 0 && is_target_end(&events[i].0) {
                    return i;
                }
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    events.len().saturating_sub(1)
}

/// Apply sorted, non-overlapping byte-range edits onto `source`.
fn apply_non_overlapping_edits(source: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
    if edits.is_empty() {
        return source.to_owned();
    }
    edits.sort_by(|a, b| a.0.start.cmp(&b.0.start).then(b.0.end.cmp(&a.0.end)));
    let mut out = String::with_capacity(source.len() + 256);
    let mut cursor = 0usize;
    for (range, replacement) in edits {
        if range.start < cursor
            || range.end > source.len()
            || !source.is_char_boundary(range.start)
            || !source.is_char_boundary(range.end)
        {
            continue;
        }
        out.push_str(&source[cursor..range.start]);
        out.push_str(&replacement);
        cursor = range.end;
    }
    out.push_str(&source[cursor..]);
    out
}

/// Extract leading blockquote/list indentation before `offset` on its line so
/// replaced block elements stay properly nested inside quotes or lists.
fn line_container_prefix(source: &str, offset: usize) -> String {
    let line_start = source[..offset].rfind('\n').map_or(0, |i| i + 1);
    let before = &source[line_start..offset];
    if before.chars().all(|c| matches!(c, ' ' | '\t' | '>')) {
        before.to_owned()
    } else {
        String::new()
    }
}

/// Normalize fenced code block language aliases (`rs` -> `rust`, `ts` -> `typescript`,
/// `py` -> `python`, `pwsh` -> `powershell`, `{.rust}` -> `rust`, etc.) so Pandoc's
/// Skylighting highlights all Papyrus-supported languages.
fn normalize_fenced_lang_header(
    source: &str,
    block_range: Range<usize>,
    info: &str,
) -> Option<(Range<usize>, String)> {
    let lang = papyrus_typeset::highlight::Language::from_info(info);
    let pandoc_name = lang.pandoc_name()?;
    let block_slice = source.get(block_range.clone())?;
    let first_line_end = block_slice.find('\n').unwrap_or(block_slice.len());
    let first_line = &block_slice[..first_line_end];
    let trimmed_line = first_line.trim_end_matches('\r');
    let fence_start = trimmed_line.find(['`', '~'])?;
    let fence_char = trimmed_line.as_bytes()[fence_start];
    let mut fence_end = fence_start;
    while fence_end < trimmed_line.len() && trimmed_line.as_bytes()[fence_end] == fence_char {
        fence_end += 1;
    }
    let current_info = trimmed_line[fence_end..].trim();
    if current_info.eq_ignore_ascii_case(pandoc_name) {
        return None;
    }
    let cr = if first_line.ends_with('\r') { "\r" } else { "" };
    let replacement = format!("{}{pandoc_name}{cr}", &trimmed_line[..fence_end]);
    Some((
        block_range.start..block_range.start + first_line_end,
        replacement,
    ))
}

/// Rewrite GFM alert markers (`> [!NOTE]`) into clean bold headings inside the
/// blockquote so Pandoc 2.x and 3.x render alert labels cleanly across DOCX/ODT/EPUB/LaTeX.
fn rewrite_gfm_alert_header(
    source: &str,
    range: Range<usize>,
    kind: BlockQuoteKind,
) -> Option<(Range<usize>, String)> {
    let slice = source.get(range.clone())?;
    let marker = match kind {
        BlockQuoteKind::Note => "[!NOTE]",
        BlockQuoteKind::Tip => "[!TIP]",
        BlockQuoteKind::Important => "[!IMPORTANT]",
        BlockQuoteKind::Warning => "[!WARNING]",
        BlockQuoteKind::Caution => "[!CAUTION]",
    };
    let label = match kind {
        BlockQuoteKind::Note => "Note",
        BlockQuoteKind::Tip => "Tip",
        BlockQuoteKind::Important => "Important",
        BlockQuoteKind::Warning => "Warning",
        BlockQuoteKind::Caution => "Caution",
    };
    let first_line_end = slice.find('\n').unwrap_or(slice.len());
    let first_line = &slice[..first_line_end];
    let upper = first_line.to_ascii_uppercase();
    let rel = upper.find(marker)?;
    let abs_start = range.start + rel;
    let abs_end = abs_start + marker.len();
    Some((abs_start..abs_end, format!("**{label}**  ")))
}

/// Estimate approximate display width (in Word twips / dxa) of a LaTeX math fragment
/// for initial `align` column proportioning (Word still lays out native OMML directly).
fn estimate_latex_math_width_dxa(latex: &str) -> f32 {
    let mut units = 0.0f32;
    let bytes = latex.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            let cmd = &latex[start..i];
            units += match cmd {
                "quad" => 1.5,
                "qquad" => 3.0,
                "sum" | "int" | "prod" => 1.8,
                "frac" | "dfrac" | "tfrac" => 0.5,
                "left" | "right" | "text" | "mathrm" | "mathbf" | "mathbb" | "mathcal"
                | "operatorname" | "displaystyle" | "limits" => 0.0,
                _ => 1.0,
            };
        } else if matches!(bytes[i], b'{' | b'}' | b'^' | b'_' | b' ' | b'\n' | b'\r') {
            i += 1;
        } else {
            let ch = latex[i..].chars().next().unwrap_or('x');
            units += if papyrus_typeset::is_cjk_wide(ch) {
                1.0
            } else {
                0.55
            };
            i += ch.len_utf8();
        }
    }
    (units * 220.0).max(240.0)
}

/// Convert inline math into Pandoc-native `$...$` (or selective RaTeX PNG fallback
/// for Pandoc-unsupported commands such as mhchem `\ce`/`\pu`).
fn format_inline_math_for_pandoc(
    expanded: &str,
    target_format: &str,
    assets: &mut AssetSink<'_>,
) -> Option<String> {
    let cleaned = rewrite_def_macros_to_providecommand(expanded);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return Some(String::new());
    }
    if target_format != "latex"
        && needs_math_image_fallback(trimmed)
        && let Some(rgba) = crate::rich::render(crate::rich::Kind::Inline, expanded, [25; 3])
        && let Ok(name) = assets.write_png("math", &rgba)
    {
        return Some(format!("![]({name}){{height=1.2em}}"));
    }
    // Inline `$...$` in Pandoc must not start/end with whitespace or contain blank lines.
    let one_line = trimmed.replace('\r', "").replace('\n', " ");
    Some(format!("${}$", one_line.trim()))
}

/// Convert display math (`$$...$$` or fenced ` ```math `) into container-isolated
/// Pandoc Markdown, emitting collision-free sentinel-delimited OMML slots for tagged
/// DOCX equations across top-level paragraphs, lists, and blockquotes.
#[allow(clippy::too_many_arguments)]
fn format_display_math_edit(
    source: &str,
    range: Range<usize>,
    expanded: &str,
    target_format: &str,
    container_stack: &[ContainerFrame],
    in_table: bool,
    min_start: usize,
    assets: &mut AssetSink<'_>,
    eq_sentinel_prefix: &str,
    docx_equations: &mut Vec<crate::docx_polish::DocxEquationBlock>,
) -> Option<(Range<usize>, String)> {
    let cleaned = rewrite_def_macros_to_providecommand(expanded);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return Some((range, String::new()));
    }

    if target_format != "latex" && needs_math_image_fallback(trimmed) {
        let kind = crate::rich::Kind::Display;
        if let Some(rgba) = crate::rich::render(kind, expanded, [25; 3])
            && let Ok(name) = assets.write_png("math", &rgba)
        {
            let logical_w = rgba.width() as f32 * kind.export_scale();
            let attr = image_width_attr(logical_w, target_format);
            let img = format!("![]({name}){attr}");
            if in_table {
                return Some((range, img));
            }
            return Some(splice_block_edit(
                source,
                range,
                &[img],
                container_stack,
                min_start,
            ));
        }
    }

    // Preserve the containing paragraph's numbering, style and hyperlinks.
    // Pandoc emits editable inline OMML and a neighbouring text run for the tag.
    let line_start = source[..range.start].rfind('\n').map_or(0, |i| i + 1);
    if target_format == "docx"
        && (in_table || is_bare_list_marker_line(&source[line_start..range.start]))
    {
        let (macros, body) = split_leading_providecommand(trimmed);
        if let Some(tagged) = papyrus_markdown::equations::split_tagged_display_equation(body) {
            let mut parts = Vec::new();
            for row in tagged.rows {
                let mut tex = row.latex;
                if tex.contains('&') && !tex.contains(r"\begin{") {
                    tex = format!("\\begin{{aligned}}{tex}\\end{{aligned}}");
                }
                let math = format!("{macros}\n{tex}");
                if let Some(slot) = format_inline_math_for_pandoc(&math, target_format, assets) {
                    parts.push(slot);
                }
                if let Some(tag) = row.tag {
                    let mut escaped = String::new();
                    for ch in tag.chars() {
                        if ch.is_ascii_punctuation() {
                            escaped.push('\\');
                        }
                        escaped.push(ch);
                    }
                    parts.push(escaped);
                }
            }
            return Some((range, parts.join(" ")));
        }
        return Some((
            range,
            format_inline_math_for_pandoc(trimmed, target_format, assets)?,
        ));
    }

    if in_table {
        let one_line = trimmed.replace('\r', "").replace('\n', " ");
        return Some((range, format!("$${}$$", one_line.trim())));
    }

    if target_format == "docx" {
        let (macros, body) = split_leading_providecommand(trimmed);
        if let Some(tagged) = papyrus_markdown::equations::split_tagged_display_equation(body) {
            let idx = docx_equations.len();
            let start_marker = format!("{eq_sentinel_prefix}{idx}START");
            let end_marker = format!("{eq_sentinel_prefix}{idx}END");
            let mut lines: Vec<String> = Vec::new();
            lines.push(start_marker.clone());
            lines.push(String::new());

            let push_math_slot = |lines: &mut Vec<String>, slot_tex: &str| {
                lines.push("$$".to_owned());
                if !macros.is_empty() {
                    for l in macros.lines() {
                        lines.push(l.to_owned());
                    }
                }
                for l in slot_tex.lines() {
                    lines.push(l.to_owned());
                }
                lines.push("$$".to_owned());
                lines.push(String::new());
            };

            let mut rows_meta = Vec::with_capacity(tagged.rows.len());
            for row in &tagged.rows {
                if tagged.is_aligned
                    && let Some((lhs, rhs)) = &row.aligned_split
                {
                    let has_lhs = !lhs.is_empty();
                    let has_rhs = !rhs.is_empty();
                    if has_lhs {
                        push_math_slot(&mut lines, lhs);
                    }
                    if has_rhs {
                        push_math_slot(&mut lines, rhs);
                    }
                    rows_meta.push(crate::docx_polish::DocxEquationRowMeta {
                        has_lhs,
                        has_rhs,
                        tag: row.tag.clone(),
                        est_lhs_dxa: if has_lhs {
                            estimate_latex_math_width_dxa(lhs)
                        } else {
                            0.0
                        },
                        est_rhs_dxa: if has_rhs {
                            estimate_latex_math_width_dxa(rhs)
                        } else {
                            0.0
                        },
                        fallback_lhs: lhs.clone(),
                        fallback_rhs: rhs.clone(),
                    });
                } else {
                    let row_tex = if row.latex.contains('&') && !row.latex.contains(r"\begin{") {
                        format!("\\begin{{aligned}}\n{}\n\\end{{aligned}}", row.latex)
                    } else {
                        row.latex.clone()
                    };
                    push_math_slot(&mut lines, &row_tex);
                    rows_meta.push(crate::docx_polish::DocxEquationRowMeta {
                        has_lhs: false,
                        has_rhs: true,
                        tag: row.tag.clone(),
                        est_lhs_dxa: 0.0,
                        est_rhs_dxa: estimate_latex_math_width_dxa(&row.latex),
                        fallback_lhs: String::new(),
                        fallback_rhs: row.latex.clone(),
                    });
                }
            }
            lines.push(end_marker.clone());
            docx_equations.push(crate::docx_polish::DocxEquationBlock {
                start_marker,
                end_marker,
                is_aligned: tagged.is_aligned,
                rows: rows_meta,
            });
            return Some(splice_block_edit(
                source,
                range,
                &lines,
                container_stack,
                min_start,
            ));
        }
    }

    if target_format == "latex" {
        let clean_tex = prepare_display_math_for_latex(trimmed);
        if let Some(raw_env) = clean_tex.strip_prefix("RAW_ENV:") {
            let lines: Vec<String> = raw_env.lines().map(str::to_owned).collect();
            return Some(splice_block_edit(
                source,
                range,
                &lines,
                container_stack,
                min_start,
            ));
        }
        let mut lines = Vec::new();
        lines.push("$$".to_owned());
        lines.extend(clean_tex.lines().map(str::to_owned));
        lines.push("$$".to_owned());
        return Some(splice_block_edit(
            source,
            range,
            &lines,
            container_stack,
            min_start,
        ));
    }

    let mut lines = Vec::new();
    lines.push("$$".to_owned());
    lines.extend(trimmed.lines().map(str::to_owned));
    lines.push("$$".to_owned());
    Some(splice_block_edit(
        source,
        range,
        &lines,
        container_stack,
        min_start,
    ))
}

/// Prepare a display math block specifically for LaTeX output:
/// - Strips redundant `\qquad` immediately preceding `\tag{...}` so `amsmath` puts tags flush-right.
/// - Emits standalone AMS display environments (`align`, `gather`, `equation`, `multline`, `eqnarray`,
///   starred or unstarred) WITHOUT an outer `$$...$$` wrapper (preventing fatal `\[ \begin{align} \]`
///   nesting errors in real XeLaTeX/Tectonic/pdflatex compilation), hoisting any leading
///   `\providecommand` definitions outside the math environment.
fn prepare_display_math_for_latex(trimmed: &str) -> String {
    let cleaned = trimmed.replace(r"\qquad\tag{", r"\tag{");
    let (macros, body) = split_leading_providecommand(&cleaned);
    let body_trimmed = body.trim();
    const STANDALONE_ENVS: &[&str] = &[
        "align",
        "align*",
        "gather",
        "gather*",
        "equation",
        "equation*",
        "multline",
        "multline*",
        "eqnarray",
        "eqnarray*",
    ];
    for env in STANDALONE_ENVS {
        let begin = format!("\\begin{{{env}}}");
        let end = format!("\\end{{{env}}}");
        if body_trimmed.starts_with(&begin) && body_trimmed.ends_with(&end) {
            if macros.is_empty() {
                return format!("RAW_ENV:{body_trimmed}");
            }
            return format!("RAW_ENV:{macros}\n{body_trimmed}");
        }
    }
    cleaned
}

fn split_leading_providecommand(s: &str) -> (&str, &str) {
    let mut pos = 0usize;
    let bytes = s.as_bytes();
    loop {
        let rest = &s[pos..];
        let ws = rest.len() - rest.trim_start().len();
        pos += ws;
        if !s[pos..].starts_with(r"\providecommand{") {
            break;
        }
        let mut i = pos + r"\providecommand".len();
        let mut groups = 0usize;
        // Skip `{name}`, optional `[args]`, and `{body}`.
        while i < bytes.len() && groups < 2 {
            match bytes[i] {
                b'[' if groups == 1 => {
                    while i < bytes.len() && bytes[i] != b']' {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                }
                b'{' => {
                    let mut depth = 0usize;
                    while i < bytes.len() {
                        match bytes[i] {
                            b'\\' if i + 1 < bytes.len() => i += 2,
                            b'{' => {
                                depth += 1;
                                i += 1;
                            }
                            b'}' => {
                                depth -= 1;
                                i += 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => i += 1,
                        }
                    }
                    groups += 1;
                }
                b' ' | b'\t' | b'\r' | b'\n' => i += 1,
                _ => break,
            }
        }
        if groups == 2 {
            pos = i;
        } else {
            break;
        }
    }
    (s[..pos].trim(), &s[pos..])
}

/// Post-process a Pandoc-generated standalone `.tex` file in place so it compiles cleanly
/// out of the box with XeLaTeX / LuaLaTeX / Tectonic:
/// - Injects `xeCJK` + cross-platform CJK font fallback (`Microsoft YaHei` / `Noto Sans CJK SC` / `PingFang SC` / `SimSun`).
/// - Adds `mhchem` when `\ce{`/`\pu{` is used, `cancel` when `\cancel{` is used, `mathtools`,
///   `ulem` when `\sout{` is used, CJK-safe `\hl` highlight macro, and `\mapsfrom` / `\mathreflectbox`.
/// - Adds clean A4 margins (`geometry`) and balanced Chinese line spread.
pub(crate) fn polish_latex_in_place(path: &Path) -> io::Result<()> {
    let raw = fs::read_to_string(path)?;
    let polished = polish_latex_tex(&raw);
    if polished != raw {
        fs::write(path, polished)?;
    }
    Ok(())
}

pub(crate) fn polish_latex_tex(tex: &str) -> String {
    let Some(doc_start) = tex.find(r"\begin{document}") else {
        return tex.to_owned();
    };
    let preamble = &tex[..doc_start];
    let body = &tex[doc_start..];

    let mut extra = String::new();
    extra.push_str("% Papyrus LaTeX typography and package support\n");
    if !preamble.contains("{geometry}") && !preamble.contains("geometry}") {
        extra.push_str("\\usepackage[a4paper,margin=2.2cm]{geometry}\n");
    }
    if !preamble.contains("{mathtools}") {
        extra.push_str("\\usepackage{mathtools}\n");
    }
    if (body.contains(r"\ce{") || body.contains(r"\pu{")) && !preamble.contains("{mhchem}") {
        extra.push_str("\\usepackage[version=4]{mhchem}\n");
    }
    if (body.contains(r"\cancel{") || body.contains(r"\bcancel{") || body.contains(r"\xcancel{"))
        && !preamble.contains("{cancel}")
    {
        extra.push_str("\\usepackage{cancel}\n");
    }
    let needs_ulem = body.contains(r"\sout{") || body.contains(r"\st{") || body.contains(r"\ul{");
    if needs_ulem && !preamble.contains("{ulem}") {
        extra.push_str("\\usepackage[normalem]{ulem}\n");
    }
    // Pandoc loads `soul` for `\hl`, `\ul`, and `\st`, which crashes (`Reconstruction failed`)
    // on Chinese `xeCJK` text; override all three with CJK-safe macros (`xcolor` + `ulem`).
    let has_soul = preamble.contains("{soul}");
    if body.contains(r"\hl{") {
        if has_soul {
            extra.push_str("\\renewcommand{\\hl}[1]{\\colorbox{yellow!35}{#1}}\n");
        } else if !preamble.contains(r"\hl") {
            extra.push_str("\\providecommand{\\hl}[1]{\\colorbox{yellow!35}{#1}}\n");
        }
    }
    if body.contains(r"\ul{") {
        if has_soul {
            extra.push_str("\\renewcommand{\\ul}[1]{\\uline{#1}}\n");
        } else if !preamble.contains(r"\ul") {
            extra.push_str("\\providecommand{\\ul}[1]{\\uline{#1}}\n");
        }
    }
    if body.contains(r"\st{") {
        if has_soul {
            extra.push_str("\\renewcommand{\\st}[1]{\\sout{#1}}\n");
        } else if !preamble.contains(r"\st") {
            extra.push_str("\\providecommand{\\st}[1]{\\sout{#1}}\n");
        }
    }
    if body.contains(r"\mapsfrom") && !preamble.contains(r"\mapsfrom") {
        extra.push_str(
            "\\providecommand{\\mapsfrom}{\\mathrel{\\reflectbox{\\ensuremath{\\mapsto}}}}\n",
        );
    }
    if body.contains(r"\mathreflectbox") && !preamble.contains(r"\mathreflectbox") {
        extra.push_str(
            "\\providecommand{\\mathreflectbox}[1]{\\mathord{\\reflectbox{\\ensuremath{#1}}}}\n",
        );
    }
    if !preamble.contains("{xeCJK}") {
        extra.push_str(concat!(
            "\\ifPDFTeX\\else\n",
            "  \\usepackage{xeCJK}\n",
            "  \\IfFontExistsTF{Microsoft YaHei}{\\setCJKmainfont{Microsoft YaHei}\\setCJKsansfont{Microsoft YaHei}}{%\n",
            "    \\IfFontExistsTF{Noto Sans CJK SC}{\\setCJKmainfont{Noto Sans CJK SC}\\setCJKsansfont{Noto Sans CJK SC}}{%\n",
            "      \\IfFontExistsTF{PingFang SC}{\\setCJKmainfont{PingFang SC}}{%\n",
            "        \\IfFontExistsTF{SimSun}{\\setCJKmainfont{SimSun}}{}}}}\n",
            "  \\IfFontExistsTF{Consolas}{\\setmonofont{Consolas}}{}\n",
            "\\fi\n",
            "\\linespread{1.22}\\selectfont\n",
        ));
    }

    let mut out = String::with_capacity(tex.len() + extra.len() + 16);
    out.push_str(preamble);
    out.push_str(&extra);
    out.push_str(body);
    out
}

/// Returns `true` for commands that Pandoc's `texmath` reader cannot convert to OMML
/// (such as mhchem `\ce`/`\pu`, cancel strokes, or reflected boxes), triggering selective RaTeX PNG fallback.
fn needs_math_image_fallback(latex: &str) -> bool {
    const UNSUPPORTED: &[&str] = &[
        r"\ce{",
        r"\ce ",
        r"\pu{",
        r"\pu ",
        r"\cancel{",
        r"\bcancel{",
        r"\xcancel{",
        r"\sout{",
        r"\mapsfrom",
        r"\reflectbox",
        r"\mathreflectbox",
        r"\xlongequal",
        r"\xrightleftharpoons",
        r"\xleftrightharpoons",
    ];
    UNSUPPORTED.iter().any(|needle| latex.contains(needle))
}

fn find_first_h1_text(events: &[(Event<'_>, Range<usize>)]) -> Option<String> {
    let mut i = 0usize;
    while i < events.len() {
        if let Event::Start(Tag::Heading {
            level: pulldown_cmark::HeadingLevel::H1,
            ..
        }) = events[i].0
        {
            let mut text = String::new();
            i += 1;
            while i < events.len() {
                match &events[i].0 {
                    Event::End(TagEnd::Heading(_)) => break,
                    Event::Text(t) | Event::Code(t) => text.push_str(t),
                    _ => {}
                }
                i += 1;
            }
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
        i += 1;
    }
    None
}

/// Remove a YAML frontmatter `title:` line when it matches the document's leading H1,
/// preventing Pandoc DOCX/ODT/EPUB/LaTeX from printing two identical document titles.
fn strip_duplicate_yaml_title(raw_meta: &str, h1_text: &str) -> Option<String> {
    let mut kept = Vec::new();
    let mut removed = false;
    let mut has_other_fields = false;
    for line in raw_meta.lines() {
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "..." {
            kept.push(line);
            continue;
        }
        if let Some((key, val)) = trimmed.split_once(':')
            && key.trim().eq_ignore_ascii_case("title")
        {
            let cleaned = val.trim().trim_matches('"').trim_matches('\'').trim();
            if cleaned.eq_ignore_ascii_case(h1_text.trim()) {
                removed = true;
                continue;
            }
        }
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            has_other_fields = true;
        }
        kept.push(line);
    }
    if !removed {
        return None;
    }
    if !has_other_fields {
        return Some(String::new());
    }
    let mut out = kept.join("\n");
    if raw_meta.ends_with('\n') {
        out.push('\n');
    }
    Some(out)
}

/// Rewrite `\def\name#1#2{body}` / `\gdef\name{body}` prefixes into Pandoc-compatible
/// `\providecommand{\name}[2]{body}` so Pandoc's `+latex_macros` expands them natively
/// into editable Word OMML.
pub(crate) fn rewrite_def_macros_to_providecommand(latex: &str) -> String {
    if !latex.contains(r"\def\") && !latex.contains(r"\def ") && !latex.contains(r"\gdef") {
        return latex.to_owned();
    }
    let bytes = latex.as_bytes();
    let mut out = String::with_capacity(latex.len() + 32);
    let mut i = 0usize;
    while i < bytes.len() {
        let rest = &latex[i..];
        let after_kw = if let Some(r) = rest.strip_prefix(r"\gdef") {
            Some((5usize, r))
        } else {
            rest.strip_prefix(r"\def").map(|r| (4usize, r))
        };
        if let Some((kw_len, after)) = after_kw
            && after
                .as_bytes()
                .first()
                .is_some_and(|b| !b.is_ascii_alphabetic())
            && let Some((rewritten, consumed)) = parse_def_to_providecommand(&latex[i + kw_len..])
        {
            out.push_str(&rewritten);
            i += kw_len + consumed;
            continue;
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_def_to_providecommand(s: &str) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    let mut pos = 0usize;
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    if bytes.get(pos) != Some(&b'\\') {
        return None;
    }
    pos += 1;
    let name_start = pos;
    while pos < bytes.len() && bytes[pos].is_ascii_alphabetic() {
        pos += 1;
    }
    if pos == name_start {
        return None;
    }
    let name = &s[name_start..pos];
    let mut max_arg = 0u8;
    while pos < bytes.len() && bytes[pos] != b'{' {
        if bytes[pos] == b'#' && pos + 1 < bytes.len() && bytes[pos + 1].is_ascii_digit() {
            let d = bytes[pos + 1] - b'0';
            max_arg = max_arg.max(d);
            pos += 2;
        } else if bytes[pos].is_ascii_whitespace() {
            pos += 1;
        } else {
            return None;
        }
    }
    if bytes.get(pos) != Some(&b'{') {
        return None;
    }
    let body_start = pos + 1;
    let mut depth = 1usize;
    pos += 1;
    while pos < bytes.len() && depth > 0 {
        if bytes[pos] == b'\\' && pos + 1 < bytes.len() {
            pos += 2;
            continue;
        }
        if bytes[pos] == b'{' {
            depth += 1;
        } else if bytes[pos] == b'}' {
            depth -= 1;
        }
        pos += 1;
    }
    if depth != 0 {
        return None;
    }
    let body = &s[body_start..pos - 1];
    let nargs = if max_arg > 0 {
        format!("[{max_arg}]")
    } else {
        String::new()
    };
    Some((format!(r"\providecommand{{\{name}}}{nargs}{{{body}}}"), pos))
}

fn rewrite_image_for_pandoc(
    dest: &str,
    alt: &str,
    doc_dir: Option<&Path>,
    canonical_doc_dir: Option<&Path>,
    assets: &mut AssetSink<'_>,
) -> Option<String> {
    let cleaned = dest
        .chars()
        .filter(|c| !c.is_ascii_control())
        .collect::<String>();
    let cleaned = cleaned.trim();
    let lower = cleaned.to_ascii_lowercase();

    // Never allow remote fetches, data URLs, absolute host paths, or parent-dir traversal.
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || cleaned.starts_with("//")
        || lower.starts_with("data:")
        || lower.starts_with("javascript:")
        || lower.starts_with("file:")
        || cleaned.starts_with('/')
        || cleaned.starts_with('\\')
        || (cleaned.len() >= 2
            && cleaned.as_bytes()[0].is_ascii_alphabetic()
            && cleaned.as_bytes()[1] == b':')
        || Path::new(cleaned).components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        let label = if alt.trim().is_empty() {
            "图片"
        } else {
            alt.trim()
        };
        return Some(format!("[图片: {label}]"));
    }

    let doc_dir = doc_dir?;
    let decoded = percent_decode_simple(cleaned);
    for candidate in [cleaned, decoded.as_str()] {
        if candidate.is_empty()
            || Path::new(candidate).components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            continue;
        }
        let full = doc_dir.join(candidate);
        let Ok(canon) = fs::canonicalize(&full) else {
            continue;
        };
        if let Some(cbase) = canonical_doc_dir
            && !canon.starts_with(cbase)
        {
            let label = if alt.trim().is_empty() {
                "图片"
            } else {
                alt.trim()
            };
            return Some(format!("[图片: {label}]"));
        }
        let Ok(meta) = fs::metadata(&canon) else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > 8 * 1024 * 1024 {
            continue;
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        if fs::File::open(&canon)
            .and_then(|f| f.take(8 * 1024 * 1024 + 1).read_to_end(&mut bytes))
            .is_err()
        {
            continue;
        }
        if crate::export::looks_like_svg(candidate, &bytes) {
            if let Ok(rgba) = crate::export::rasterize_svg(
                &bytes,
                crate::export::MAX_SVG_EXPORT_SIDE,
                crate::export::MAX_SVG_EXPORT_PIXELS,
            ) && let Ok(name) = assets.write_png("local-svg", &rgba)
            {
                let safe_alt = alt.replace(['[', ']'], "");
                return Some(format!("![{safe_alt}]({name})"));
            }
            let label = if alt.trim().is_empty() {
                "SVG"
            } else {
                alt.trim()
            };
            return Some(format!("[图片: {label}]"));
        }
        // For companion bundle targets (e.g. LaTeX `<stem>_assets/`), copy local raster
        // images into the companion folder so the exported `.tex` stays self-contained.
        if assets.ref_prefix.is_some()
            && let Ok(fmt) = image::guess_format(&bytes)
        {
            let ext = match fmt {
                ImageFormat::Png => Some("png"),
                ImageFormat::Jpeg => Some("jpg"),
                ImageFormat::Bmp => Some("bmp"),
                _ => None,
            };
            if let Some(ext) = ext
                && let Ok(rel_ref) = assets.write_raw_asset("img", ext, &bytes)
            {
                let safe_alt = alt.replace(['[', ']'], "");
                return Some(format!("![{safe_alt}]({rel_ref})"));
            }
        }
        break;
    }
    None
}

fn percent_decode_simple(text: &str) -> String {
    fn hex(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Format an explicit logical physical width attribute (`{width=Xpt}`) so 2x-density
/// PNG diagrams, SVGs, and fallback math match Papyrus's logical preview dimensions in
/// Word/ODT/LaTeX instead of being blown up at 72 DPI.
fn image_width_attr(logical_css_px: f32, target_format: &str) -> String {
    if !logical_css_px.is_finite() || logical_css_px <= 0.0 || target_format == "html" {
        return String::new();
    }
    // 1 CSS px = 0.75 pt; cap at standard 450pt (~6.25in) printable text width.
    let pt = (logical_css_px * 0.75).clamp(18.0, 450.0);
    format!("{{width={pt:.1}pt}}")
}

/// Convert safe inline HTML formatting tags (`<br>`, `<sub>`, `<sup>`, `<mark>`,
/// `<u>`, `<ins>`, `<kbd>`) into Pandoc native inline syntax for non-HTML targets
/// so DOCX/ODT/LaTeX preserve subscript, superscript, highlight, underline, and breaks.
fn rewrite_inline_html_formatting(
    source: &str,
    events: &[(Event<'_>, Range<usize>)],
    idx: usize,
) -> Option<(usize, usize, String)> {
    let Event::InlineHtml(raw) = &events[idx].0 else {
        return None;
    };
    let tag_lower = raw.trim().to_ascii_lowercase();
    if matches!(tag_lower.as_str(), "<br>" | "<br/>" | "<br />") {
        return Some((idx, events[idx].1.end, "  \n".to_owned()));
    }
    let (open_name, wrap_prefix, wrap_suffix) = match tag_lower.as_str() {
        "<sub>" => ("sub", "~", "~"),
        "<sup>" => ("sup", "^", "^"),
        "<mark>" => ("mark", "[", "]{.mark}"),
        "<u>" | "<ins>" => (
            if tag_lower == "<u>" { "u" } else { "ins" },
            "[",
            "]{.underline}",
        ),
        "<kbd>" => ("kbd", "`", "`"),
        _ => return None,
    };
    let close_needle = format!("</{open_name}>");
    let mut j = idx + 1;
    let inner_start = events[idx].1.end;
    while j < events.len() && j <= idx + 16 {
        match &events[j].0 {
            Event::InlineHtml(end_raw) if end_raw.trim().eq_ignore_ascii_case(&close_needle) => {
                let inner_end = events[j].1.start;
                let inner = source.get(inner_start..inner_end)?;
                if inner.contains('\n') || inner.contains('<') {
                    return None;
                }
                return Some((
                    j,
                    events[j].1.end,
                    format!("{wrap_prefix}{inner}{wrap_suffix}"),
                ));
            }
            Event::Text(_) | Event::Code(_) => j += 1,
            _ => return None,
        }
    }
    None
}

fn contains_unsafe_active_html(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    for needle in [
        "<script",
        "<iframe",
        "<object",
        "<embed",
        "<applet",
        "<form",
        "<meta",
        "<base",
        "javascript:",
        "vbscript:",
        "onerror=",
        "onload=",
        "onclick=",
        "onmouseover=",
        "onfocus=",
    ] {
        if lower.contains(needle) {
            return true;
        }
    }
    false
}

fn fence_safe_text(raw: &str) -> String {
    let trimmed = raw.trim_end();
    format!("~~~~text\n{trimmed}\n~~~~\n")
}

/// Rewrite Papyrus prose extensions (`[[target|alias]]`, `==highlight==`, `:emoji:`)
/// strictly on plain prose runs outside code, math, HTML, and images.
fn rewrite_prose_extensions(
    text: &str,
    dialect: &papyrus_config::DialectOptions,
    inside_link: bool,
) -> Option<String> {
    let mut current = text.to_owned();
    let mut changed = false;

    if current.contains("[[") {
        let mut out = String::with_capacity(current.len());
        let mut rest = current.as_str();
        let mut local_changed = false;
        while let Some(open) = rest.find("[[") {
            if open > 0 && rest.as_bytes()[open - 1] == b'!' {
                out.push_str(&rest[..open + 2]);
                rest = &rest[open + 2..];
                continue;
            }
            let after_open = &rest[open + 2..];
            let Some(close) = after_open.find("]]") else {
                break;
            };
            let inner = &after_open[..close];
            if inner.is_empty() || inner.contains('\n') || inner.contains('[') {
                out.push_str(&rest[..open + 2]);
                rest = after_open;
                continue;
            }
            out.push_str(&rest[..open]);
            let display = match inner.split_once('|') {
                Some((_, alias)) if !alias.trim().is_empty() => alias.trim(),
                Some((target, _)) => target.trim(),
                None => inner.trim(),
            };
            out.push_str(display);
            rest = &after_open[close + 2..];
            local_changed = true;
        }
        if local_changed {
            out.push_str(rest);
            current = out;
            changed = true;
        }
    }

    if (dialect.enable_highlight && current.contains("==")) || current.contains(':') {
        use papyrus_markdown::dialect_scan::{InlineExtKind, scan_text_extensions};
        let matches = scan_text_extensions(&current, dialect, inside_link);
        if !matches.is_empty() {
            let mut out = String::with_capacity(current.len() + 16);
            let mut cursor = 0usize;
            let mut local_changed = false;
            for m in matches {
                match m.kind {
                    InlineExtKind::Highlight => {
                        out.push_str(&current[cursor..m.full.start]);
                        out.push('[');
                        out.push_str(&current[m.inner]);
                        out.push_str("]{.mark}");
                        cursor = m.full.end;
                        local_changed = true;
                    }
                    InlineExtKind::Emoji(glyph) => {
                        out.push_str(&current[cursor..m.full.start]);
                        out.push_str(glyph);
                        cursor = m.full.end;
                        local_changed = true;
                    }
                    _ => {}
                }
            }
            if local_changed {
                out.push_str(&current[cursor..]);
                current = out;
                changed = true;
            }
        }
    }

    changed.then_some(current)
}

// ---------------------------------------------------------------------------
// Static HTML <table> -> Pandoc grid_tables (preserves true colspan & rowspan!)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct GridCell {
    lines: Vec<String>,
    colspan: usize,
    rowspan: usize,
    is_header: bool,
    align: Alignment,
}

#[derive(Clone)]
enum Slot {
    Origin(GridCell),
    Covered {
        origin_row: usize,
        origin_col: usize,
    },
}

/// Convert a parsed static HTML table into a Pandoc `grid_tables` block so
/// DOCX (`w:gridSpan`/`w:vMerge`), ODT, EPUB, and LaTeX preserve true merged cells.
pub(crate) fn html_table_to_pandoc_grid(
    table: &papyrus_markdown::html_block::HtmlTable,
    prefix: &str,
) -> Option<String> {
    if table.rows.is_empty() || table.rows.len() > 256 {
        return None;
    }
    let mut raw: Vec<Vec<Option<Slot>>> = Vec::new();
    for (r_idx, row) in table.rows.iter().enumerate() {
        while raw.len() <= r_idx {
            raw.push(Vec::new());
        }
        let mut c_idx = 0usize;
        for cell in row {
            while c_idx < raw[r_idx].len() && raw[r_idx][c_idx].is_some() {
                c_idx += 1;
            }
            let cspan = cell.colspan.clamp(1, 32);
            let rspan = cell.rowspan.clamp(1, 32);
            if c_idx + cspan > 32 {
                return None;
            }
            let mut actual_rspan = 0usize;
            for dr in 0..rspan {
                let tr = r_idx + dr;
                if tr >= 256 {
                    return None;
                }
                while raw.len() <= tr {
                    raw.push(Vec::new());
                }
                if raw[tr].len() < c_idx + cspan {
                    raw[tr].resize(c_idx + cspan, None);
                }
                if (0..cspan).any(|dc| raw[tr][c_idx + dc].is_some()) {
                    break;
                }
                actual_rspan += 1;
            }
            let actual_rspan = actual_rspan.max(1);
            let mut actual_cspan = 0usize;
            for dc in 0..cspan {
                if raw[r_idx][c_idx + dc].is_none() {
                    actual_cspan += 1;
                } else {
                    break;
                }
            }
            if actual_cspan == 0 {
                continue;
            }
            let clean_lines: Vec<String> = cell
                .text
                .split('\n')
                .map(|l| l.trim().replace('|', "\\|"))
                .filter(|l| !l.is_empty())
                .collect();
            raw[r_idx][c_idx] = Some(Slot::Origin(GridCell {
                lines: if clean_lines.is_empty() {
                    vec![String::new()]
                } else {
                    clean_lines
                },
                colspan: actual_cspan,
                rowspan: actual_rspan,
                is_header: cell.is_header,
                align: cell.align,
            }));
            for dr in 0..actual_rspan {
                for dc in 0..actual_cspan {
                    if dr == 0 && dc == 0 {
                        continue;
                    }
                    raw[r_idx + dr][c_idx + dc] = Some(Slot::Covered {
                        origin_row: r_idx,
                        origin_col: c_idx,
                    });
                }
            }
            c_idx += actual_cspan;
        }
    }

    let ncols = raw.iter().map(Vec::len).max().unwrap_or(0);
    let nrows = raw.len();
    if ncols == 0 || nrows == 0 {
        return None;
    }
    let mut grid: Vec<Vec<Slot>> = Vec::with_capacity(nrows);
    for mut row in raw {
        row.resize(ncols, None);
        grid.push(
            row.into_iter()
                .map(|s| {
                    s.unwrap_or(Slot::Origin(GridCell {
                        lines: vec![String::new()],
                        colspan: 1,
                        rowspan: 1,
                        is_header: false,
                        align: Alignment::None,
                    }))
                })
                .collect(),
        );
    }

    // Determine contiguous leading header rows.
    let mut header_rows = 0usize;
    for (r, row) in grid.iter().enumerate() {
        let all_hdr = row.iter().all(|slot| match slot {
            Slot::Origin(c) => c.is_header,
            Slot::Covered {
                origin_row,
                origin_col,
            } => {
                *origin_row <= r
                    && matches!(
                        grid.get(*origin_row).and_then(|gr| gr.get(*origin_col)),
                        Some(Slot::Origin(c)) if c.is_header
                    )
            }
        });
        if all_hdr {
            header_rows += 1;
        } else {
            break;
        }
    }
    // Clamp header cell rowspan at header_rows so the `===` header separator is cleanly horizontal.
    if header_rows > 0 && header_rows < nrows {
        'check: for (r, row) in grid.iter().enumerate().take(header_rows) {
            for slot in row.iter().take(ncols) {
                if let Slot::Origin(cell) = slot
                    && r + cell.rowspan > header_rows
                {
                    header_rows = 0;
                    break 'check;
                }
            }
        }
    }

    // Compute per-column display widths (minimum 6, capped at 32 so wide cells wrap cleanly).
    let mut col_w = vec![6usize; ncols];
    let mut col_align = vec![Alignment::None; ncols];
    for row in &grid {
        for (c, slot) in row.iter().enumerate() {
            if let Slot::Origin(cell) = slot
                && cell.colspan == 1
            {
                let max_w = cell
                    .lines
                    .iter()
                    .map(|l| display_width(l))
                    .max()
                    .unwrap_or(0);
                col_w[c] = col_w[c].max((max_w + 2).min(34));
                if cell.align != Alignment::None && col_align[c] == Alignment::None {
                    col_align[c] = cell.align;
                }
            }
        }
    }
    for row in &grid {
        for (c, slot) in row.iter().enumerate() {
            if let Slot::Origin(cell) = slot
                && cell.colspan > 1
            {
                let span_end = (c + cell.colspan).min(ncols);
                let max_w = cell
                    .lines
                    .iter()
                    .map(|l| display_width(l))
                    .max()
                    .unwrap_or(0);
                let need = (max_w + 2).min(64);
                let avail: usize =
                    col_w[c..span_end].iter().sum::<usize>() + (span_end - c).saturating_sub(1);
                if need > avail {
                    let extra = (need - avail).div_ceil(span_end - c);
                    for w in &mut col_w[c..span_end] {
                        *w += extra;
                    }
                }
            }
        }
    }

    // Wrap each origin cell's text to its merged display width.
    let mut wrapped: Vec<Vec<Option<Vec<String>>>> = vec![vec![None; ncols]; nrows];
    for (r, row) in grid.iter().enumerate() {
        for (c, slot) in row.iter().enumerate() {
            if let Slot::Origin(cell) = slot {
                let span_end = (c + cell.colspan).min(ncols);
                let span_w: usize =
                    col_w[c..span_end].iter().sum::<usize>() + (span_end - c).saturating_sub(1);
                let inner_w = span_w.saturating_sub(2).max(2);
                let mut lines = Vec::new();
                for raw_line in &cell.lines {
                    lines.extend(wrap_display_width(raw_line, inner_w));
                }
                if lines.is_empty() {
                    lines.push(String::new());
                }
                wrapped[r][c] = Some(lines);
            }
        }
    }

    // Allocate visual line count per row.
    let mut row_h = vec![1usize; nrows];
    for (r, row) in grid.iter().enumerate() {
        for (c, slot) in row.iter().enumerate() {
            if let Slot::Origin(cell) = slot
                && cell.rowspan == 1
                && let Some(lines) = wrapped[r][c].as_deref()
            {
                row_h[r] = row_h[r].max(lines.len().max(1));
            }
        }
    }
    for (r, row) in grid.iter().enumerate() {
        for (c, slot) in row.iter().enumerate() {
            if let Slot::Origin(cell) = slot
                && cell.rowspan > 1
                && let Some(lines) = wrapped[r][c].as_deref()
            {
                let span_end = (r + cell.rowspan).min(nrows);
                // Spanned rows also get 1 vertical slot per internal border line.
                let avail: usize =
                    row_h[r..span_end].iter().sum::<usize>() + (span_end - r).saturating_sub(1);
                if lines.len() > avail {
                    row_h[span_end - 1] += lines.len() - avail;
                }
            }
        }
    }

    // Precompute vertical line offset for each logical row inside the grid body.
    // Between row r and r+1 there is 1 border line.
    let mut row_top = vec![0usize; nrows];
    let mut cur_y = 0usize;
    for r in 0..nrows {
        row_top[r] = cur_y;
        cur_y += row_h[r] + 1;
    }

    let mut out = String::new();
    // Top border
    out.push_str(prefix);
    out.push_str(&draw_horizontal_border(&col_w, None, '-', None));
    out.push('\n');

    let mut drawn_origins: HashSet<(usize, usize)> = HashSet::new();
    for r in 0..nrows {
        for dy in 0..row_h[r] {
            out.push_str(prefix);
            let mut c = 0usize;
            while c < ncols {
                let (orig_r, orig_c) = origin_of(&grid, r, c);
                let Slot::Origin(cell) = &grid[orig_r][orig_c] else {
                    c += 1;
                    continue;
                };
                let span_end = (orig_c + cell.colspan).min(ncols);
                let span_w: usize =
                    col_w[orig_c..span_end].iter().sum::<usize>() + (span_end - orig_c - 1);
                let line_idx = (row_top[r] + dy).saturating_sub(row_top[orig_r]);
                let text = wrapped[orig_r][orig_c]
                    .as_deref()
                    .and_then(|ls| ls.get(line_idx))
                    .map(String::as_str)
                    .unwrap_or("");
                out.push('|');
                out.push(' ');
                out.push_str(text);
                let used = 1 + display_width(text);
                for _ in used..span_w {
                    out.push(' ');
                }
                drawn_origins.insert((orig_r, orig_c));
                c = span_end;
            }
            out.push('|');
            out.push('\n');
        }

        // Border below row `r`.
        let is_header_sep = header_rows > 0 && r + 1 == header_rows;
        let fill = if is_header_sep { '=' } else { '-' };
        let align_opt = if is_header_sep {
            Some(col_align.as_slice())
        } else {
            None
        };
        out.push_str(prefix);
        if r + 1 == nrows {
            out.push_str(&draw_horizontal_border(&col_w, None, fill, align_opt));
        } else {
            // For each column, check if row r and row r+1 belong to the same rowspan origin.
            let mut open_cols = vec![false; ncols];
            for (c, open) in open_cols.iter_mut().enumerate() {
                *open = origin_of(&grid, r, c) == origin_of(&grid, r + 1, c);
            }
            if open_cols.iter().all(|&o| !o) {
                out.push_str(&draw_horizontal_border(&col_w, None, fill, align_opt));
            } else {
                // Draw partial border: spaces (or continued text) for rowspan-open columns, `---` for closed columns.
                let border_y = row_top[r] + row_h[r];
                let mut c = 0usize;
                while c < ncols {
                    if open_cols[c] {
                        let (orig_r, orig_c) = origin_of(&grid, r, c);
                        let Slot::Origin(cell) = &grid[orig_r][orig_c] else {
                            c += 1;
                            continue;
                        };
                        let span_end = (orig_c + cell.colspan).min(ncols);
                        let span_w: usize =
                            col_w[orig_c..span_end].iter().sum::<usize>() + (span_end - orig_c - 1);
                        let left_closed = c > 0 && !open_cols[c - 1];
                        out.push(if left_closed { '+' } else { '|' });
                        let line_idx = border_y.saturating_sub(row_top[orig_r]);
                        let text = wrapped[orig_r][orig_c]
                            .as_deref()
                            .and_then(|ls| ls.get(line_idx))
                            .map(String::as_str)
                            .unwrap_or("");
                        out.push(' ');
                        out.push_str(text);
                        let used = 1 + display_width(text);
                        for _ in used..span_w {
                            out.push(' ');
                        }
                        c = span_end;
                    } else {
                        out.push('+');
                        for _ in 0..col_w[c] {
                            out.push(fill);
                        }
                        c += 1;
                    }
                }
                out.push(if open_cols[ncols - 1] { '|' } else { '+' });
            }
        }
        out.push('\n');
    }
    let _ = drawn_origins;
    Some(out)
}

fn origin_of(grid: &[Vec<Slot>], r: usize, c: usize) -> (usize, usize) {
    match grid[r][c] {
        Slot::Origin(_) => (r, c),
        Slot::Covered {
            origin_row,
            origin_col,
        } => (origin_row, origin_col),
    }
}

fn draw_horizontal_border(
    col_w: &[usize],
    _mask: Option<&[bool]>,
    fill: char,
    aligns: Option<&[Alignment]>,
) -> String {
    let mut s = String::new();
    for (c, &w) in col_w.iter().enumerate() {
        s.push('+');
        let align = aligns
            .and_then(|a| a.get(c).copied())
            .unwrap_or(Alignment::None);
        match align {
            Alignment::Left if w >= 2 => {
                s.push(':');
                for _ in 1..w {
                    s.push(fill);
                }
            }
            Alignment::Right if w >= 2 => {
                for _ in 0..w - 1 {
                    s.push(fill);
                }
                s.push(':');
            }
            Alignment::Center if w >= 3 => {
                s.push(':');
                for _ in 1..w - 1 {
                    s.push(fill);
                }
                s.push(':');
            }
            _ => {
                for _ in 0..w {
                    s.push(fill);
                }
            }
        }
    }
    s.push('+');
    s
}

fn char_display_width(c: char) -> usize {
    let u = c as u32;
    if (0x1100..=0x115F).contains(&u)
        || (0x2E80..=0x9FFF).contains(&u)
        || (0xAC00..=0xD7A3).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
        || (0xFE10..=0xFE6F).contains(&u)
        || (0xFF00..=0xFF60).contains(&u)
        || (0xFFE0..=0xFFE6).contains(&u)
        || (0x20000..=0x2FA1F).contains(&u)
    {
        2
    } else {
        1
    }
}

fn display_width(s: &str) -> usize {
    s.chars().map(char_display_width).sum()
}

fn wrap_display_width(text: &str, max_w: usize) -> Vec<String> {
    let max_w = max_w.max(2);
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;
    for ch in text.chars() {
        let w = char_display_width(ch);
        if cur_w > 0 && cur_w + w > max_w {
            lines.push(std::mem::take(&mut cur));
            cur_w = 0;
        }
        cur.push(ch);
        cur_w += w;
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_def_macros_into_pandoc_providecommand() {
        let src = r"\def\R{\mathbb{R}}\def\vecb#1{\mathbf{#1}}\gdef\inner#1#2{\langle #1, #2 \rangle} x \in \R";
        let got = rewrite_def_macros_to_providecommand(src);
        assert!(got.contains(r"\providecommand{\R}{\mathbb{R}}"));
        assert!(got.contains(r"\providecommand{\vecb}[1]{\mathbf{#1}}"));
        assert!(got.contains(r"\providecommand{\inner}[2]{\langle #1, #2 \rangle}"));
        assert!(!got.contains(r"\def"));
        assert!(!got.contains(r"\gdef"));
    }

    #[test]
    fn preprocessor_renders_mermaid_normalizes_lang_and_preserves_code() {
        let temp = tempfile::tempdir().unwrap();
        let md = "\
# 标题

```rs
// Do not touch [[wiki]] or ==mark== or $x^2$ inside code!
fn main() {}
```

```mermaid
flowchart LR
  A[起点] --> B[终点]
```

行内 [[guide/a|规范]] 与 ==高亮== 与 $x^2$ 与 $$\\ce{2H2 + O2 -> 2H2O}$$。
";
        let dialect = papyrus_config::DialectOptions {
            enable_highlight: true,
            enable_inline_math: true,
            ..Default::default()
        };
        let prep = prepare_markdown(md, "docx", None, &dialect, temp.path(), None).unwrap();
        assert!(prep.markdown.contains("```rust"));
        assert!(
            prep.markdown
                .contains("// Do not touch [[wiki]] or ==mark== or $x^2$ inside code!")
        );
        assert!(prep.markdown.contains("![](papyrus-mermaid-1.png)"));
        assert!(!prep.markdown.contains("flowchart LR"));
        assert!(prep.markdown.contains("规范") && !prep.markdown.contains("[[guide/a"));
        assert!(prep.markdown.contains("[高亮]{.mark}"));
        assert!(prep.markdown.contains("$x^2$"));
        assert!(prep.markdown.contains("![](papyrus-math-2.png)"));
        let asset_dir = prep.asset_dir.as_ref().expect("temp asset dir created");
        assert!(asset_dir.path().join("papyrus-mermaid-1.png").is_file());
        assert!(asset_dir.path().join("papyrus-math-2.png").is_file());
    }

    #[test]
    fn latex_polish_adds_mhchem_xecjk_cjk_safe_soul_and_unwraps_align() {
        let raw_tex = concat!(
            "\\documentclass{article}\n",
            "\\usepackage{xcolor}\n",
            "\\usepackage{soul}\n",
            "\\usepackage{amsmath,amssymb}\n",
            "\\begin{document}\n",
            "\\hl{重点} \\ul{下划线} \\st{删除} $\\ce{2H2 + O2 -> 2H2O}$ $A \\mapsfrom B$\n",
            "\\end{document}\n",
        );
        let polished = polish_latex_tex(raw_tex);
        assert!(polished.contains("\\usepackage[version=4]{mhchem}"));
        assert!(polished.contains("\\usepackage{xeCJK}"));
        assert!(polished.contains("\\usepackage[normalem]{ulem}"));
        assert!(polished.contains("\\renewcommand{\\hl}[1]{\\colorbox{yellow!35}{#1}}"));
        assert!(polished.contains("\\renewcommand{\\ul}[1]{\\uline{#1}}"));
        assert!(polished.contains("\\renewcommand{\\st}[1]{\\sout{#1}}"));
        assert!(polished.contains("\\providecommand{\\mapsfrom}"));

        let align_in = r"\providecommand{\R}{\mathbb{R}}\begin{align} x \in \R \tag{1} \end{align}";
        let unwrapped = prepare_display_math_for_latex(align_in);
        assert!(
            unwrapped.starts_with("RAW_ENV:\\providecommand{\\R}{\\mathbb{R}}\n\\begin{align}"),
            "standalone align must not be nested inside $$...$$: {unwrapped}"
        );
    }

    #[test]
    fn docx_equation_isolation_preserves_surrounding_text_lists_and_blockquotes() {
        let temp = tempfile::tempdir().unwrap();
        let dialect = papyrus_config::DialectOptions {
            enable_inline_math: true,
            ..Default::default()
        };

        // Case 2: inline display math surrounded by prose on the same line
        let prep_inline = prepare_markdown(
            "前文保留 $$E=mc^2 \\tag{7}$$ 后文保留\n",
            "docx",
            None,
            &dialect,
            temp.path(),
            None,
        )
        .unwrap();
        assert_eq!(prep_inline.docx_equations.len(), 1);
        let eq = &prep_inline.docx_equations[0];
        assert!(
            prep_inline
                .markdown
                .contains(&format!("前文保留 \n\n{}\n\n", eq.start_marker))
        );
        assert!(
            prep_inline
                .markdown
                .contains(&format!("\n\n{}\n\n后文保留", eq.end_marker))
        );

        // Case 4: list item with inline display math keeps list continuation indent
        let prep_list = prepare_markdown(
            "- 前文保留 $$x^2 \\tag{7}$$ 后文保留\n- 下一行\n",
            "docx",
            None,
            &dialect,
            temp.path(),
            None,
        )
        .unwrap();
        assert_eq!(prep_list.docx_equations.len(), 1);
        let eq_l = &prep_list.docx_equations[0];
        assert!(
            prep_list
                .markdown
                .contains(&format!("\n\n  {}\n\n", eq_l.start_marker))
        );
        assert!(prep_list.markdown.contains(&format!(
            "\n\n  {}\n\n  后文保留\n- 下一行",
            eq_l.end_marker
        )));

        // Case 4b: extra trailing spaces after inline display math must not become a code block,
        // and trailing ==highlight== still rewrites cleanly without edit-range overlap.
        let prep_spaces = prepare_markdown(
            "- 前文 $$x^2 \\tag{7}$$     ==后文==\n- 下一行\n",
            "docx",
            None,
            &papyrus_config::DialectOptions {
                enable_inline_math: true,
                enable_highlight: true,
                ..Default::default()
            },
            temp.path(),
            None,
        )
        .unwrap();
        assert_eq!(prep_spaces.docx_equations.len(), 1);
        assert!(
            prep_spaces
                .markdown
                .contains("\n\n  [后文]{.mark}\n- 下一行"),
            "trailing spaces must be trimmed while preserving highlight: {}",
            prep_spaces.markdown
        );

        // Case 4c: list item beginning immediately with a display equation must not emit
        // a blank line after the bare `- ` marker (CommonMark §5.2 orphan bullet).
        let prep_bare = prepare_markdown(
            "- $$x^2 \\tag{7}$$\n- 下一行\n",
            "docx",
            None,
            &dialect,
            temp.path(),
            None,
        )
        .unwrap();
        assert!(prep_bare.docx_equations.is_empty());
        assert!(prep_bare.markdown.starts_with(r"- $x^2$ \(7\)"));

        // Footnotes, headings, bold, and links must stay on compact single-line branch (no sentinels).
        let prep_compact = prepare_markdown(
            concat!(
                "# 标题 $$a=b \\tag{1}$$\n\n",
                "**加粗 $$c=d \\tag{2}$$ 尾部**\n\n",
                "[链接 $$e=f \\tag{3}$$](https://example.com)\n\n",
                "正文[^fn1]\n\n",
                "[^fn1]: 脚注公式 $$g=h \\tag{4}$$ 结束\n",
            ),
            "docx",
            None,
            &dialect,
            temp.path(),
            None,
        )
        .unwrap();
        assert!(
            prep_compact.docx_equations.is_empty(),
            "footnotes/headings/bold/links must not emit multiline sentinel blocks: {}",
            prep_compact.markdown
        );
        assert!(prep_compact.eq_sentinel_prefix.is_empty());
        assert!(prep_compact.markdown.contains(r"# 标题 $a=b$ \(1\)"));
        assert!(prep_compact.markdown.contains(r"**加粗 $c=d$ \(2\) 尾部**"));
        assert!(
            prep_compact
                .markdown
                .contains(r"[^fn1]: 脚注公式 $g=h$ \(4\) 结束")
        );

        // Case 6: multiline blockquote must NEVER double-emit `> >`
        let prep_bq = prepare_markdown(
            "> 前文保留\n> $$a^2+b^2=c^2 \\tag{8}$$\n> 后文保留\n",
            "docx",
            None,
            &dialect,
            temp.path(),
            None,
        )
        .unwrap();
        assert_eq!(prep_bq.docx_equations.len(), 1);
        assert!(
            !prep_bq.markdown.contains("> >"),
            "blockquote prefix must not duplicate: {}",
            prep_bq.markdown
        );
        assert!(prep_bq.markdown.contains("> 前文保留\n> \n> "));
        assert!(prep_bq.markdown.contains("\n> \n> 后文保留"));

        // Collision safety: user text containing legacy or matching sentinel prefixes
        let hostile = "PAPYRUSEQBLOCK0START\n\n$$x^2 \\tag{1}$$\n";
        let prep_hostile =
            prepare_markdown(hostile, "docx", None, &dialect, temp.path(), None).unwrap();
        assert!(!prep_hostile.eq_sentinel_prefix.is_empty());
        assert!(!hostile.contains(&prep_hostile.eq_sentinel_prefix));
        assert!(prep_hostile.markdown.contains("PAPYRUSEQBLOCK0START"));
    }
}
