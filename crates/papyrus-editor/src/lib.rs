//! Native source editing surface. The document owns all durable text; composition is a view projection.
use gpui::{prelude::*, *};
use papyrus_core::{Affinity, Document, EditGroup};
use papyrus_markdown::{ParsedDocument, projection::Projection};
use std::ops::Range;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
pub mod format_ops;
mod grid;
mod layout;
mod pictures;
mod preview;
mod rich_media;
use unicode_segmentation::UnicodeSegmentation;

const ROW_BYTES: u64 = 1024;
const MAX_EDITABLE_LINE_BYTES: u64 = 64 * 1024;
/// Small documents parse synchronously before prepaint.
const SYNC_PARSE_THRESHOLD: u64 = 256 * 1024;
const ROW_HEIGHT: f32 = 26.;
const MARGIN: f32 = 18.;

actions!(
    source_editor,
    [
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        Home,
        End,
        SelectHome,
        SelectEnd,
        DocumentStart,
        DocumentEnd,
        SelectDocumentStart,
        SelectDocumentEnd,
        SelectAll,
        Backspace,
        Delete,
        Newline,
        Tab,
        BackTab,
        SoftBreak,
        ExitBlock,
        Undo,
        Redo,
        Copy,
        Cut,
        Paste,
        Cancel,
        PageUp,
        PageDown
    ]
);

pub fn bind_keys(cx: &mut App) {
    mathglyph::load_fonts(cx);
    cx.bind_keys([
        KeyBinding::new("left", Left, Some("PapyrusEditor")),
        KeyBinding::new("right", Right, Some("PapyrusEditor")),
        KeyBinding::new("up", Up, Some("PapyrusEditor")),
        KeyBinding::new("down", Down, Some("PapyrusEditor")),
        KeyBinding::new("shift-left", SelectLeft, Some("PapyrusEditor")),
        KeyBinding::new("shift-right", SelectRight, Some("PapyrusEditor")),
        KeyBinding::new("shift-up", SelectUp, Some("PapyrusEditor")),
        KeyBinding::new("shift-down", SelectDown, Some("PapyrusEditor")),
        KeyBinding::new("home", Home, Some("PapyrusEditor")),
        KeyBinding::new("end", End, Some("PapyrusEditor")),
        KeyBinding::new("shift-home", SelectHome, Some("PapyrusEditor")),
        KeyBinding::new("shift-end", SelectEnd, Some("PapyrusEditor")),
        KeyBinding::new("ctrl-home", DocumentStart, Some("PapyrusEditor")),
        KeyBinding::new("ctrl-end", DocumentEnd, Some("PapyrusEditor")),
        KeyBinding::new(
            "ctrl-shift-home",
            SelectDocumentStart,
            Some("PapyrusEditor"),
        ),
        KeyBinding::new("ctrl-shift-end", SelectDocumentEnd, Some("PapyrusEditor")),
        KeyBinding::new("pageup", PageUp, Some("PapyrusEditor")),
        KeyBinding::new("pagedown", PageDown, Some("PapyrusEditor")),
        KeyBinding::new("ctrl-a", SelectAll, Some("PapyrusEditor")),
        KeyBinding::new("backspace", Backspace, Some("PapyrusEditor")),
        KeyBinding::new("delete", Delete, Some("PapyrusEditor")),
        KeyBinding::new("enter", Newline, Some("PapyrusEditor")),
        KeyBinding::new("ctrl-enter", ExitBlock, Some("PapyrusEditor")),
        KeyBinding::new("shift-tab", BackTab, Some("PapyrusEditor")),
        KeyBinding::new("shift-enter", SoftBreak, Some("PapyrusEditor")),
        KeyBinding::new("tab", Tab, Some("PapyrusEditor")),
        KeyBinding::new("ctrl-z", Undo, Some("PapyrusEditor")),
        KeyBinding::new("ctrl-y", Redo, Some("PapyrusEditor")),
        KeyBinding::new("ctrl-shift-z", Redo, Some("PapyrusEditor")),
        KeyBinding::new("ctrl-c", Copy, Some("PapyrusEditor")),
        KeyBinding::new("ctrl-x", Cut, Some("PapyrusEditor")),
        KeyBinding::new("ctrl-v", Paste, Some("PapyrusEditor")),
        KeyBinding::new("escape", Cancel, Some("PapyrusEditor")),
    ]);
}

struct Composition {
    original: Range<u64>,
    text: String,
    selection: Range<u64>,
}

struct Row {
    start: u64,
    end: u64,
    next: u64,
    origin: Point<Pixels>,
    height: Pixels,
    font_size: Pixels,
    shape: ShapedLine,
    cell: Option<Bounds<Pixels>>,
    // Display byte boundaries paired with their original document offsets.
    boundaries: Option<Vec<(usize, u64)>>,
}
impl Row {
    fn x(&self, offset: u64) -> Pixels {
        let offset = offset.clamp(self.start, self.end);
        let index = self
            .boundaries
            .as_ref()
            .map_or((offset - self.start) as usize, |map| {
                let index = map.partition_point(|(_, source)| *source < offset);
                map.get(index)
                    .or_else(|| map.last())
                    .map_or(0, |(display, _)| *display)
            });
        self.origin.x + self.shape.x_for_index(index)
    }
    fn source_for_display(&self, index: usize) -> u64 {
        self.boundaries
            .as_ref()
            .map_or(self.start + index as u64, |map| {
                let i = map.partition_point(|(display, _)| *display < index);
                map.get(i)
                    .or_else(|| map.last())
                    .map_or(self.start, |(_, source)| *source)
            })
    }
    fn hit(&self, x: Pixels) -> u64 {
        let raw = self.shape.closest_index_for_x(x - self.origin.x);
        let text = self.shape.text.as_str();
        let mut previous = 0;
        for (offset, _) in text.grapheme_indices(true) {
            if offset >= raw {
                let offset = if (x - self.origin.x - self.shape.x_for_index(previous)).abs()
                    <= (x - self.origin.x - self.shape.x_for_index(offset)).abs()
                {
                    previous
                } else {
                    offset
                };
                return self.source_for_display(offset);
            }
            previous = offset;
        }
        self.source_for_display(text.len())
    }
    fn rect(&self, a: u64, b: u64) -> Bounds<Pixels> {
        let left = self.x(a);
        let right = self.x(b);
        Bounds::new(
            point(left.min(right), self.origin.y),
            size((right - left).abs().max(px(1.)), self.height),
        )
    }
    fn caret_rect(&self, at: u64) -> Bounds<Pixels> {
        let x = self.x(at);
        let h = (self.font_size * 1.18).min(self.height).max(px(14.));
        let y = self.origin.y + (self.height - h) * 0.5;
        Bounds::new(point(x, y), size(px(1.5), h))
    }
}

#[derive(Clone, Copy, Default)]
struct ScrollbarGeometry {
    track: Bounds<Pixels>,
    thumb: Bounds<Pixels>,
    visible_span_bytes: f64,
    scrollable: bool,
}

pub struct Submit;
impl EventEmitter<Submit> for Editor {}
pub struct ZoomChanged(pub papyrus_theme::ViewZoom);
impl EventEmitter<ZoomChanged> for Editor {}
pub struct ContextMenuRequested(pub Point<Pixels>);
impl EventEmitter<ContextMenuRequested> for Editor {}
type CodeHighlightLine = (u64, Vec<papyrus_typeset::highlight::HighlightSpan>);
type CodeHighlightCache = std::collections::HashMap<(u64, u64, u64), Vec<CodeHighlightLine>>;

pub struct Editor {
    pub document: Document,
    pub path: Option<std::path::PathBuf>,
    pub theme_id: papyrus_theme::ThemeId,
    pub zoom: papyrus_theme::ViewZoom,
    pub custom_font_size: Option<u8>,
    pub zoom_by_ctrl_wheel: bool,
    pub indent_size: u8,
    pub line_wise_copy_cut: bool,
    pub copy_markdown_by_default: bool,
    pub dialect: papyrus_config::DialectOptions,
    grid: grid::Grids,
    pending_rectangle: Option<(u64, u64, u64)>,
    pictures: pictures::Pictures,
    skip: f32,
    link_target: Option<f64>,
    measured_top: f64,
    viewport: f32,
    pin: Option<(u64, Pixels)>,
    table_scroll: Option<(u64, f32)>,
    pub status: String,
    pub read_only: bool,
    pub single_line: bool,
    pub preferred_newline: String,
    focus: FocusHandle,
    anchor: u64,
    caret: u64,
    top: u64,
    editing_line: Option<u64>,
    pending_edits: Option<Range<u64>>,
    horizontal: Pixels,
    selecting: bool,
    scrollbar: ScrollbarGeometry,
    scrollbar_hovered: bool,
    scrollbar_drag: Option<f32>,
    composition: Option<Composition>,
    rows: Vec<Row>,
    image_hits: Vec<(Bounds<Pixels>, u64)>,
    rows_version: Option<(u64, u64)>,
    focus_subscription: Option<Subscription>,
    activation: Option<Subscription>,
    follow_caret: bool,
    link_undo_selection: std::collections::VecDeque<(u64, u64, u64, u64)>,
    preview: bool,
    parsed: Option<(papyrus_core::Snapshot, Arc<ParsedDocument>, Arc<Projection>)>,
    parsed_window: Option<Range<u64>>,
    parsing: Option<(u64, u64, Arc<AtomicBool>)>,
    parse_failed: Option<(u64, u64)>,
    code_highlights: CodeHighlightCache,
}

impl Editor {
    pub fn new(document: Document, cx: &mut Context<Self>) -> Self {
        Self {
            document,
            path: None,
            theme_id: papyrus_theme::ThemeId::default(),
            zoom: papyrus_theme::ViewZoom::default(),
            custom_font_size: None,
            zoom_by_ctrl_wheel: true,
            indent_size: 2,
            line_wise_copy_cut: false,
            copy_markdown_by_default: false,
            dialect: papyrus_config::AppSettings::default().dialect,
            grid: Default::default(),
            pending_rectangle: None,
            pictures: Default::default(),
            skip: 0.,
            link_target: None,
            measured_top: 0.,
            viewport: 0.,
            pin: None,
            table_scroll: None,
            status: String::new(),
            read_only: false,
            single_line: false,
            preferred_newline: "\n".into(),
            focus: cx.focus_handle(),
            anchor: 0,
            caret: 0,
            top: 0,
            editing_line: None,
            pending_edits: None,
            horizontal: px(0.),
            selecting: false,
            scrollbar: ScrollbarGeometry::default(),
            scrollbar_hovered: false,
            scrollbar_drag: None,
            composition: None,
            rows: Vec::new(),
            image_hits: vec![],
            rows_version: None,
            focus_subscription: None,
            activation: None,
            follow_caret: true,
            link_undo_selection: Default::default(),
            preview: true,
            parsed: None,
            parsed_window: None,
            parsing: None,
            parse_failed: None,
            code_highlights: std::collections::HashMap::new(),
        }
    }
    pub fn replace_document(
        &mut self,
        document: Document,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_parse();
        self.parsed = None;
        self.pending_edits = None;
        self.parsed_window = None;
        self.grid = Default::default();
        self.pending_rectangle = None;
        self.pictures.clear(window);
        self.path = None;
        self.skip = 0.;
        self.pin = None;
        self.table_scroll = None;
        self.parse_failed = None;
        self.link_undo_selection.clear();
        self.preview = true;
        self.document = document;
        self.status.clear();
        self.read_only = false;
        self.preferred_newline = "\n".into();
        self.anchor = 0;
        self.caret = 0;
        self.top = 0;
        self.editing_line = None;
        self.horizontal = px(0.);
        self.composition = None;
        self.rows.clear();
        self.link_target = None;
        self.follow_caret = true;
        self.changed(window, cx);
    }
    pub fn set_preview(&mut self, preview: bool, cx: &mut Context<Self>) {
        if self.preview == preview {
            return;
        }
        self.editing_line = None;
        self.preview = preview;
        self.link_target = None;
        self.pin = None;
        self.skip = 0.;
        self.horizontal = px(0.);
        self.rows.clear();
        cx.notify();
    }
    pub fn suspend(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.cancel();
        self.cancel_parse();
        self.pictures.visible.clear();
        self.rows.clear();
        cx.notify();
    }
    /// Evict heavy derived caches (parsed tree, projection, table grids, syntax
    /// highlights, laid-out rows, and decoded image bitmaps) for an inactive or
    /// closed tab while preserving document text, caret, and scroll position.
    pub fn evict_caches(&mut self, window: &mut Window) {
        self.cancel_parse();
        self.parsed = None;
        self.pending_edits = None;
        self.parsed_window = None;
        self.grid = Default::default();
        self.code_highlights.clear();
        self.code_highlights.shrink_to_fit();
        self.rows.clear();
        self.rows.shrink_to_fit();
        self.image_hits.clear();
        self.pictures.release_bitmaps(window);
    }
    pub fn has_warm_caches(&self) -> bool {
        self.parsed.is_some()
            || !self.grid.0.is_empty()
            || !self.code_highlights.is_empty()
            || !self.rows.is_empty()
    }
    /// Fractional source position at the top of the last completed layout.
    pub fn viewport_anchor(&self) -> f64 {
        self.link_target.unwrap_or(self.measured_top)
    }
    /// Position reconstructed from the actual pixel layout, including clamping.
    pub fn laid_out_anchor(&self) -> f64 {
        self.measured_top
    }
    pub fn unlink_viewport(&mut self) {
        self.link_target = None;
    }
    pub fn align_viewport(&mut self, pos: f64, cx: &mut Context<Self>) {
        if self.composition.is_some() {
            return;
        }
        self.link_target = Some(pos.clamp(0., self.document.len() as f64));
        self.pin = None;
        self.follow_caret = false;
        cx.notify();
    }
    pub fn reveal(&mut self, range: Range<u64>, window: &mut Window, cx: &mut Context<Self>) {
        if self.document.read(range.clone()).is_err() {
            return;
        }
        self.move_to(range.start, false, window, cx);
        self.move_to(range.end, true, window, cx);
        self.focus.focus(window, cx);
    }
    pub fn reload_clean(
        &mut self,
        text: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> std::io::Result<()> {
        if self.document.is_dirty() || self.read_only {
            return Err(std::io::Error::other("document is dirty or read-only"));
        }
        self.cancel();
        self.document.break_undo_group();
        let change = self.document.replace(0..self.document.len(), text)?;
        self.note_change(&change);
        self.document.mark_saved(change.content_id);
        self.anchor = 0;
        self.caret = 0;
        self.top = 0;
        self.editing_line = None;
        self.skip = 0.;
        self.pin = None;
        self.link_target = None;
        self.follow_caret = true;
        self.changed(window, cx);
        Ok(())
    }
    pub fn preview_available(&self) -> bool {
        true
    }

    pub fn is_preview(&self) -> bool {
        self.preview && self.preview_available()
    }

    pub fn toggle_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel();
        self.preview = !self.preview;
        self.pin = None;
        self.skip = 0.;
        self.rows.clear();
        self.horizontal = px(0.);
        self.focus.focus(window, cx);
        cx.notify();
    }

    // Bounding interval in the latest document across pending transactions.
    fn note_change(&mut self, change: &papyrus_core::Change) {
        if let Some((_, mut dirty)) = change.changed_ranges() {
            if let Some(prev) = self.pending_edits.take() {
                dirty.start = dirty.start.min(change.map.map(prev.start, Affinity::Left));
                dirty.end = dirty.end.max(change.map.map(prev.end, Affinity::Right));
            }
            self.pending_edits = Some(dirty);
        }
    }

    fn cancel_parse(&mut self) {
        if let Some((_, _, cancel)) = self.parsing.take() {
            cancel.store(true, Ordering::Release);
        }
    }

    fn apply_parse_result(
        &mut self,
        snapshot: papyrus_core::Snapshot,
        parsed: ParsedDocument,
        projection: Projection,
        grids: grid::Grids,
    ) {
        let mut doc_imgs: Vec<String> = Vec::new();
        for block in &projection.blocks {
            for link in &block.links {
                if link.is_image {
                    doc_imgs.push(link.destination.clone());
                }
            }
            if block.kind
                == papyrus_markdown::BlockKind::Container(pulldown_cmark::TagEnd::HtmlBlock)
                || block.display.contains("<img")
            {
                for line in block.display.lines() {
                    if let Some(spec) = preview::parse_standalone_html_img(line) {
                        doc_imgs.push(spec.src);
                    }
                }
            }
        }
        self.pictures
            .set_document_images(self.path.as_deref(), &doc_imgs);
        self.grid = grids;
        self.pending_rectangle = None;
        self.parsed = Some((snapshot, Arc::new(parsed), Arc::new(projection)));
        self.pending_edits = None;
        self.parse_failed = None;
    }

    fn request_windowed_parse(
        &mut self,
        snapshot: papyrus_core::Snapshot,
        dialect: &papyrus_config::DialectOptions,
        dialect_fp: u64,
    ) {
        const WINDOW_BEFORE: u64 = 32 * 1024;
        const WINDOW_AFTER: u64 = 96 * 1024;
        const MARGIN_BEFORE: u64 = 8 * 1024;
        const MARGIN_AFTER: u64 = 32 * 1024;

        let doc_len = snapshot.len();
        let anchor = self.top.min(doc_len);
        let need_start = anchor.saturating_sub(MARGIN_BEFORE);
        let need_end = anchor.saturating_add(MARGIN_AFTER).min(doc_len);

        let window_fresh = self
            .parsed_window
            .as_ref()
            .is_some_and(|win| win.start <= need_start && win.end >= need_end);
        if window_fresh
            && self.parsed.as_ref().is_some_and(|(_, parsed, _)| {
                parsed.matches(&snapshot) && parsed.options_fingerprint == dialect_fp
            })
        {
            return;
        }

        self.cancel_parse();
        let raw_start = anchor.saturating_sub(WINDOW_BEFORE);
        let raw_end = anchor.saturating_add(WINDOW_AFTER).min(doc_len);
        let Ok((aligned, text)) = snapshot.read_window(raw_start..raw_end) else {
            return;
        };
        // Snap window boundaries to blank lines when possible so paragraphs,
        // tables, and list items at the edges are not split mid-block.
        let mut win_start = aligned.start;
        if win_start > 0 {
            let max_shift = anchor.saturating_sub(win_start) as usize;
            let prefix = &text[..max_shift.min(text.len())];
            if let Some(pos) = prefix.find("\n\n") {
                win_start += (pos + 2) as u64;
            } else if let Some(pos) = prefix.find("\r\n\r\n") {
                win_start += (pos + 4) as u64;
            } else if let Some(pos) = prefix.find('\n') {
                win_start += (pos + 1) as u64;
            }
        }
        let mut win_end = aligned.end;
        if win_end < doc_len {
            let min_rel = need_end.saturating_sub(aligned.start) as usize;
            if min_rel < text.len() {
                let tail = &text[min_rel..];
                if let Some(pos) = tail.rfind("\n\n") {
                    win_end = aligned.start + (min_rel + pos + 2) as u64;
                } else if let Some(pos) = tail.rfind("\r\n\r\n") {
                    win_end = aligned.start + (min_rel + pos + 4) as u64;
                } else if let Some(pos) = tail.rfind('\n') {
                    win_end = aligned.start + (min_rel + pos + 1) as u64;
                }
            }
        }
        if win_start > win_end {
            win_start = aligned.start;
            win_end = aligned.end;
        }
        let win_range = win_start..win_end;
        let never_cancel = AtomicBool::new(false);
        match papyrus_markdown::parse_and_project_window(
            &snapshot,
            win_range.clone(),
            dialect,
            &never_cancel,
        ) {
            Ok((parsed, projection, slice_text)) => {
                let grids = grid::Grids::build_with_dialect_offset(
                    &parsed,
                    &slice_text,
                    win_range.start,
                    dialect,
                );
                self.parsed_window = Some(win_range);
                self.apply_parse_result(snapshot, parsed, projection, grids);
            }
            Err(error) => {
                self.parsed_window = None;
                self.status = format!("超大文件局部预览回退源码 · {error}");
            }
        }
    }

    fn request_parse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_preview() {
            self.cancel_parse();
            return;
        }
        let snapshot = self.document.snapshot();
        let version = snapshot.version();
        let id = snapshot.content_id();
        let dialect = self.dialect.clone();
        let dialect_fp = dialect.options_fingerprint();
        if snapshot.is_large() || snapshot.len() >= papyrus_core::LARGE_THRESHOLD {
            self.request_windowed_parse(snapshot, &dialect, dialect_fp);
            return;
        }
        self.parsed_window = None;
        if self.parse_failed == Some((version, id))
            || self.parsed.as_ref().is_some_and(|(_, parsed, _)| {
                parsed.matches(&snapshot) && parsed.options_fingerprint == dialect_fp
            })
            || self
                .parsing
                .as_ref()
                .is_some_and(|(v, i, _)| *v == version && *i == id)
        {
            return;
        }
        self.cancel_parse();
        let previous = self
            .parsed
            .as_ref()
            .map(|(snapshot, parsed, _)| (snapshot.clone(), parsed.clone()));

        if snapshot.len() <= SYNC_PARSE_THRESHOLD {
            let never_cancel = AtomicBool::new(false);
            let parsed = if let Some((old_snapshot, old)) = previous {
                papyrus_markdown::incremental::reparse_with_dialect(
                    &old,
                    &old_snapshot,
                    &snapshot,
                    &dialect,
                    &never_cancel,
                )
                .map(|outcome| outcome.document)
                .or_else(|_| {
                    papyrus_markdown::parse_with_dialect(&snapshot, &dialect, &never_cancel)
                })
            } else {
                papyrus_markdown::parse_with_dialect(&snapshot, &dialect, &never_cancel)
            };
            let result = parsed.and_then(|parsed| {
                let source = snapshot.read(0..snapshot.len())?;
                let projection = papyrus_markdown::projection::project_with_dialect(
                    &parsed,
                    &source,
                    &dialect,
                    &never_cancel,
                )?;
                let grids = grid::Grids::build_with_dialect(&parsed, &source, &dialect);
                Ok((parsed, projection, grids))
            });
            match result {
                Ok((parsed, projection, grids)) => {
                    self.apply_parse_result(snapshot, parsed, projection, grids);
                }
                Err(error) => {
                    self.parse_failed = Some((version, id));
                    self.status = format!("即时预览失败 · 当前显示源码 · {error}");
                }
            }
            return;
        }

        let cancel = Arc::new(AtomicBool::new(false));
        self.parsing = Some((version, id, cancel.clone()));
        let worker_cancel = cancel.clone();
        let task = cx.background_executor().spawn(async move {
            let parsed = if let Some((old_snapshot, old)) = previous {
                papyrus_markdown::incremental::reparse_with_dialect(
                    &old,
                    &old_snapshot,
                    &snapshot,
                    &dialect,
                    &worker_cancel,
                )
                .map(|outcome| outcome.document)
                .or_else(|error| {
                    if error.kind() == std::io::ErrorKind::Interrupted {
                        Err(error)
                    } else {
                        papyrus_markdown::parse_with_dialect(&snapshot, &dialect, &worker_cancel)
                    }
                })
            } else {
                papyrus_markdown::parse_with_dialect(&snapshot, &dialect, &worker_cancel)
            };
            let result = parsed.and_then(|parsed| {
                let source = snapshot.read(0..snapshot.len())?;
                let projection = papyrus_markdown::projection::project_with_dialect(
                    &parsed,
                    &source,
                    &dialect,
                    &worker_cancel,
                )?;
                let grids = grid::Grids::build_with_dialect(&parsed, &source, &dialect);
                Ok((parsed, projection, grids))
            });
            (snapshot, result)
        });
        cx.spawn_in(window, async move |view, cx| {
            let (snapshot, result) = task.await;
            let _ = cx.update(|_, cx| {
                view.update(cx, |editor, cx| {
                    if !editor
                        .parsing
                        .as_ref()
                        .is_some_and(|(_, _, current)| Arc::ptr_eq(current, &cancel))
                    {
                        return;
                    }
                    editor.parsing = None;
                    if editor.document.version() == version && editor.document.content_id() == id {
                        match result {
                            Ok((parsed, projection, grids)) => {
                                editor.apply_parse_result(snapshot, parsed, projection, grids);
                            }
                            Err(error) => {
                                editor.parse_failed = Some((version, id));
                                editor.status = format!("即时预览失败 · 当前显示源码 · {error}");
                            }
                        }
                        cx.notify();
                    }
                })
            });
        })
        .detach();
    }

    pub fn theme(&self) -> papyrus_theme::DocumentTheme {
        papyrus_theme::preset(self.theme_id)
    }

    pub fn effective_font_size_px(&self) -> f32 {
        self.zoom
            .effective_font_size_px(self.theme().base_font_size_px, self.custom_font_size)
    }

    pub fn set_theme(&mut self, id: papyrus_theme::ThemeId, cx: &mut Context<Self>) {
        if self.theme_id != id {
            self.theme_id = id;
            for g in &mut self.grid.0 {
                g.metrics = None;
            }
            cx.notify();
        }
    }

    pub fn set_dialect(&mut self, dialect: papyrus_config::DialectOptions, cx: &mut Context<Self>) {
        if self.dialect != dialect {
            self.dialect = dialect;
            self.cancel_parse();
            self.parsed = None;
            self.pending_edits = None;
            self.parse_failed = None;
            cx.notify();
        }
    }

    pub fn set_zoom(&mut self, zoom: papyrus_theme::ViewZoom, cx: &mut Context<Self>) {
        if self.zoom != zoom {
            let old_factor = self.zoom.factor();
            let new_factor = zoom.factor();
            self.zoom = zoom;
            self.pin = None;
            if old_factor > 0. {
                self.skip *= new_factor / old_factor;
            }
            for g in &mut self.grid.0 {
                g.metrics = None;
            }
            cx.notify();
        }
    }

    pub fn zoom_in(&mut self, cx: &mut Context<Self>) -> papyrus_theme::ViewZoom {
        let next = self.zoom.zoom_in();
        self.set_zoom(next, cx);
        next
    }

    pub fn zoom_out(&mut self, cx: &mut Context<Self>) -> papyrus_theme::ViewZoom {
        let next = self.zoom.zoom_out();
        self.set_zoom(next, cx);
        next
    }

    pub fn zoom_reset(&mut self, cx: &mut Context<Self>) -> papyrus_theme::ViewZoom {
        let next = papyrus_theme::ViewZoom::reset();
        self.set_zoom(next, cx);
        next
    }

    fn range(&self) -> Range<u64> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }
    fn display_range(&self) -> Range<u64> {
        self.composition
            .as_ref()
            .map(|c| c.original.start + c.selection.start..c.original.start + c.selection.end)
            .unwrap_or_else(|| self.range())
    }
    fn display_caret(&self) -> u64 {
        self.composition
            .as_ref()
            .map(|c| c.original.start + c.selection.end)
            .unwrap_or(self.caret)
    }
    fn display_len(&self) -> u64 {
        self.document.len()
            - self
                .composition
                .as_ref()
                .map_or(0, |c| c.original.end - c.original.start)
            + self.composition.as_ref().map_or(0, |c| c.text.len() as u64)
    }
    fn marked(&self) -> Option<Range<u64>> {
        self.composition
            .as_ref()
            .map(|c| c.original.start..c.original.start + c.text.len() as u64)
    }
    fn display_read(&self, range: Range<u64>) -> Option<String> {
        if range.start > range.end || range.end > self.display_len() {
            return None;
        }
        let Some(c) = &self.composition else {
            return self.document.read(range).ok();
        };
        let a = c.original.start;
        let b = a + c.text.len() as u64;
        let mut result = String::new();
        if range.start < a {
            result.push_str(&self.document.read(range.start..range.end.min(a)).ok()?);
        }
        if range.start < b && range.end > a {
            result.push_str(
                c.text
                    .get((range.start.max(a) - a) as usize..(range.end.min(b) - a) as usize)?,
            );
        }
        if range.end > b {
            result.push_str(
                &self
                    .document
                    .read(c.original.end + range.start.max(b) - b..c.original.end + range.end - b)
                    .ok()?,
            );
        }
        Some(result)
    }
    fn to_utf16(&self, offset: u64) -> Option<usize> {
        if let Some(c) = &self.composition
            && offset >= c.original.start
        {
            let start = self.document.byte_to_utf16(c.original.start).ok()? as usize;
            let local = offset - c.original.start;
            if local <= c.text.len() as u64 {
                return Some(start + c.text.get(..local as usize)?.encode_utf16().count());
            }
            return Some(
                start
                    + c.text.encode_utf16().count()
                    + self
                        .document
                        .byte_to_utf16(c.original.end + local - c.text.len() as u64)
                        .ok()? as usize
                    - self.document.byte_to_utf16(c.original.end).ok()? as usize,
            );
        }
        Some(self.document.byte_to_utf16(offset).ok()? as usize)
    }
    fn byte_for_utf16(&self, offset: usize) -> Option<u64> {
        if let Some(c) = &self.composition {
            let start = self.document.byte_to_utf16(c.original.start).ok()? as usize;
            let len = c.text.encode_utf16().count();
            if offset >= start && offset <= start + len {
                return utf16_byte(&c.text, offset - start).map(|n| c.original.start + n);
            }
            if offset > start + len {
                return self
                    .document
                    .utf16_to_byte(
                        (offset - start - len
                            + self.document.byte_to_utf16(c.original.end).ok()? as usize)
                            as u64,
                    )
                    .ok()
                    .map(|n| c.original.start + c.text.len() as u64 + n - c.original.end);
            }
        }
        self.document.utf16_to_byte(offset as u64).ok()
    }
    fn bytes_for_utf16_range(&self, range: Range<usize>) -> Option<Range<u64>> {
        Some(self.byte_for_utf16(range.start)?..self.byte_for_utf16(range.end)?)
    }
    fn to_utf16_range(&self, range: Range<u64>) -> Option<Range<usize>> {
        Some(self.to_utf16(range.start)?..self.to_utf16(range.end)?)
    }
    fn changed(&self, window: &Window, cx: &mut Context<Self>) {
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }
    fn selection_changed(&self, window: &Window, cx: &mut Context<Self>) {
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }
    fn cancel(&mut self) {
        self.top = self.source_offset(self.top);
        self.composition = None;
    }
    fn source_offset(&self, pos: u64) -> u64 {
        let Some(composition) = &self.composition else {
            return pos;
        };
        let mark_end = composition.original.start + composition.text.len() as u64;
        if pos < composition.original.start {
            pos
        } else if pos < mark_end {
            composition.original.start
        } else {
            composition.original.end + pos - mark_end
        }
    }
    fn move_to(&mut self, at: u64, extend: bool, window: &Window, cx: &mut Context<Self>) {
        self.cancel();
        self.pin = None;
        self.document.break_undo_group();
        self.caret = at.min(self.document.len());
        if !extend {
            self.anchor = self.caret;
        }
        if let Some(ed) = self.editing_line
            && self.line_start(self.caret) != ed
        {
            self.editing_line = None;
        }
        self.link_target = None;
        self.follow_caret = true;
        self.selection_changed(window, cx);
    }
    fn check_edit_range(&mut self, range: &Range<u64>, cx: &mut Context<Self>) -> bool {
        let result = line_is_editable(&self.document, range.start).and_then(|start| {
            if start && range.start != range.end {
                line_is_editable(&self.document, range.end)
            } else {
                Ok(start)
            }
        });
        match result {
            Ok(true) => true,
            Ok(false) => {
                self.status = "当前超长行超过 64 KiB，保持只读分段显示".into();
                cx.notify();
                false
            }
            Err(error) => {
                self.status = error.to_string();
                cx.notify();
                false
            }
        }
    }
    fn update_text(
        &mut self,
        range: Range<u64>,
        text: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.edit(range, text, None, window, cx);
    }
    fn edit(
        &mut self,
        range: Range<u64>,
        text: &str,
        group: Option<EditGroup>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.pin = None;
        if self.is_preview()
            && self.pending_rectangle == Some((self.document.version(), self.anchor, self.caret))
        {
            self.status = "正在更新表格，请稍后重试".into();
            cx.notify();
            return;
        }
        if self.rectangle().is_some() && range == self.range() {
            self.status = "请先选中单个单元格，或用 Delete 清空矩形选区".into();
            cx.notify();
            return;
        }
        let normalized;
        let text = if self.single_line && text.contains(['\r', '\n', '\t']) {
            normalized = text.replace(['\r', '\n', '\t'], " ");
            normalized.as_str()
        } else {
            text
        };
        let mut range = range;
        let original_range = range.clone();
        if self.is_preview()
            && text.is_empty()
            && !range.is_empty()
            && let Some((_, parsed, projection)) = &self.parsed
            && parsed.version == self.document.version()
            && parsed.content_id == self.document.content_id()
        {
            let first = projection
                .blocks
                .partition_point(|b| b.source.end <= range.start);
            for block in &projection.blocks[first..] {
                if block.source.start >= range.end {
                    break;
                }
                for link in &block.links {
                    if !link.text_source.is_empty()
                        && range.start <= link.text_source.start
                        && range.end >= link.text_source.end
                    {
                        range.start = range.start.min(link.source.start);
                        range.end = range.end.max(link.source.end);
                    }
                }
            }
        }
        if range.is_empty() && text.is_empty() {
            return;
        }
        if self.read_only || !self.document.is_writable() {
            self.status = "只读文档".into();
            cx.notify();
            return;
        }
        if !self.check_edit_range(&range, cx) {
            return;
        }
        let next = range.start + text.len() as u64;
        let expanded_link = range != original_range;
        let previous_id = self.document.content_id();

        let result = if let Some(group) = group.filter(|_| !expanded_link) {
            self.document.replace_grouped(range, text, group)
        } else {
            self.document.replace(range, text)
        };
        match result {
            Ok(change) => {
                self.note_change(&change);
                if expanded_link {
                    if self.link_undo_selection.len() == 1024 {
                        self.link_undo_selection.pop_front();
                    }
                    self.link_undo_selection.push_back((
                        previous_id,
                        change.content_id,
                        self.anchor,
                        self.caret,
                    ));
                }
                let old_caret_y = self.row_for(self.caret).map(|i| self.rows[i].origin.y);
                self.top = change.map.map(self.top, Affinity::Left);
                self.caret = next;
                self.anchor = next;
                let single_line_edit = !self.single_line && !text.contains(['\r', '\n']);
                self.editing_line = if single_line_edit {
                    Some(self.line_start(self.caret))
                } else {
                    None
                };
                self.pin = if single_line_edit {
                    old_caret_y.map(|y| (self.caret, y))
                } else {
                    None
                };
                self.link_target = None;
                self.follow_caret = true;
                self.status.clear();
                self.changed(window, cx);
            }
            Err(e) => {
                self.status = e.to_string();
                cx.notify();
            }
        }
    }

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

    fn effective_copy_range(&self) -> Option<Range<u64>> {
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
    fn move_horizontal(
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
    fn code_block_at(&self, pos: u64) -> Option<Range<u64>> {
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
    fn delete_direction(&mut self, forward: bool, window: &Window, cx: &mut Context<Self>) {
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
                self.caret = change.map.map(self.caret, Affinity::Right);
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
                    self.anchor = *anchor;
                    self.caret = *caret;
                }
                self.top = change.map.map(self.top, Affinity::Left).min(self.caret);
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
    fn chunk(&self, start: u64, length: u64) -> Option<String> {
        let end = (start + length).min(self.display_len());
        (0..=3).find_map(|back| {
            (end >= start + back)
                .then(|| self.display_read(start..end - back))
                .flatten()
        })
    }
    fn row_text(&self, start: u64) -> Option<(String, u64)> {
        let (mut text, mut next) = self.row_chunk(start)?;
        if self.is_preview() {
            while next == start + text.len() as u64
                && next < self.display_len()
                && text.len() < MAX_EDITABLE_LINE_BYTES as usize
            {
                let (more, after) = self.row_chunk(next)?;
                if after <= next {
                    break;
                }
                text.push_str(&more);
                next = after;
            }
        }
        Some((text, next))
    }
    fn row_chunk(&self, start: u64) -> Option<(String, u64)> {
        let mut text = self.chunk(start, ROW_BYTES + 64)?;
        if text.len() as u64 > ROW_BYTES {
            let end = text
                .grapheme_indices(true)
                .map(|(n, _)| n)
                .take_while(|&n| n as u64 <= ROW_BYTES)
                .last()
                .unwrap_or(0);
            if end > 0 {
                text.truncate(end);
            }
        }
        let boundary = start + text.len() as u64;
        if text.ends_with('\r')
            && boundary < self.display_len()
            && self.display_read(boundary..boundary + 1).as_deref() == Some("\n")
        {
            text.push('\n');
        }
        let (content, taken) = split_source_row(&text);
        Some((content.to_owned(), start + taken as u64))
    }
    fn previous_row(&self, at: u64) -> u64 {
        if at == 0 {
            return 0;
        }
        let base = at.saturating_sub(if self.is_preview() {
            MAX_EDITABLE_LINE_BYTES
        } else {
            ROW_BYTES
        });
        for shift in 0..=3 {
            let start = (base + shift).min(at);
            if let Some(s) = self.display_read(start..at) {
                let scan = s
                    .strip_suffix("\r\n")
                    .or_else(|| s.strip_suffix(['\r', '\n']))
                    .unwrap_or(&s);
                return scan
                    .rfind(['\r', '\n'])
                    .map_or(start, |n| start + n as u64 + 1);
            }
        }
        0
    }
    fn row_for(&self, offset: u64) -> Option<usize> {
        if self.rows_version != Some((self.document.version(), self.document.content_id())) {
            return None;
        }
        self.rows.iter().position(|r| {
            offset >= r.start && (offset < r.next || offset == r.end && r.end == self.display_len())
        })
    }
    fn move_vertical(
        &mut self,
        forward: bool,
        extend: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.grid_vertical(forward, extend, window, cx) {
            return;
        }
        let current = self.row_for(self.caret);
        let at = if let Some(i) = current {
            let x = self.rows[i].x(self.caret);
            let target = if forward {
                self.rows.get(i + 1)
            } else {
                i.checked_sub(1).and_then(|j| self.rows.get(j))
            };
            if let Some(row) = target {
                row.hit(x)
            } else if forward {
                self.rows[i].next
            } else {
                self.previous_row(self.rows[i].start)
            }
        } else {
            self.caret
        };
        self.move_to(at, extend, window, cx);
    }
    fn line_edge(&mut self, end: bool, extend: bool, window: &Window, cx: &mut Context<Self>) {
        let target = self
            .row_for(self.caret)
            .map(|i| {
                if end {
                    self.rows[i].end
                } else {
                    self.rows[i].start
                }
            })
            .unwrap_or(self.caret);
        self.move_to(target, extend, window, cx);
    }
    fn base_row_height(&self) -> f32 {
        if self.single_line {
            return ROW_HEIGHT;
        }
        let theme = self.theme();
        (self.effective_font_size_px() * theme.line_height).max(10.)
    }
    fn scroll_pixels(&mut self, delta_y: f32) {
        self.cancel();
        self.pin = None;
        self.link_target = None;
        self.skip += delta_y;
        self.follow_caret = false;
    }
    fn scrub_scrollbar(&mut self, mouse_y: Pixels, grab_offset: f32, cx: &mut Context<Self>) {
        if !self.scrollbar.scrollable {
            return;
        }
        let track_top = f32::from(self.scrollbar.track.origin.y);
        let track_h = f32::from(self.scrollbar.track.size.height);
        let thumb_h = f32::from(self.scrollbar.thumb.size.height);
        let travel = (track_h - thumb_h).max(1.);
        let frac = ((f32::from(mouse_y) - grab_offset - track_top) / travel).clamp(0., 1.);
        let total = self.display_len() as f64;
        let max_start = (total - self.scrollbar.visible_span_bytes).max(0.);
        let target = (f64::from(frac) * max_start).clamp(0., total);
        self.cancel();
        self.align_viewport(target, cx);
    }
    fn hit(&self, p: Point<Pixels>) -> Option<u64> {
        if self.rows_version != Some((self.document.version(), self.document.content_id())) {
            return None;
        }
        if let Some((_, at)) = self
            .image_hits
            .iter()
            .find(|(bounds, _)| bounds.contains(&p))
        {
            return Some(*at);
        }
        self.rows
            .iter()
            .min_by(|a, b| {
                let distance = |r: &Row| {
                    let dy = (p.y - r.origin.y - r.height * 0.5).abs();
                    let dx = r.cell.map_or(px(0.), |c| {
                        (c.left() - p.x).max(p.x - c.right()).max(px(0.))
                    });
                    if r.cell.is_some_and(|c| c.contains(&p)) {
                        f32::from(dy).min(1000.)
                    } else {
                        1001. + f32::from(dy) * 10. + f32::from(dx)
                    }
                };
                distance(a).total_cmp(&distance(b))
            })
            .map(|r| r.hit(p.x))
    }
    fn insert_line(&mut self, soft_break: bool, window: &Window, cx: &mut Context<Self>) {
        self.cancel();
        let end = self.caret;
        let nearby = self
            .document
            .read_window(end.saturating_sub(ROW_BYTES)..end)
            .map(|(_, text)| text)
            .unwrap_or_default();
        let following = self.chunk(end, ROW_BYTES).unwrap_or_default();
        let newline = nearby_newline(&nearby, &following)
            .unwrap_or(&self.preferred_newline)
            .to_owned();
        if !soft_break
            && self.is_preview()
            && !self.single_line
            && self.range().is_empty()
            && let Some(plan) = format_ops::smart_preview_enter(
                &self.document,
                self.caret,
                &newline,
                self.code_block_at(self.caret).is_some(),
            )
        {
            let _ = self.apply_edit_plan(plan, window, cx);
            return;
        }
        self.update_text(self.range(), &newline, window, cx);
    }
    fn exit_current_block(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.cancel();
        let end = self.caret;
        let nearby = self
            .document
            .read_window(end.saturating_sub(ROW_BYTES)..end)
            .map(|(_, text)| text)
            .unwrap_or_default();
        let following = self.chunk(end, ROW_BYTES).unwrap_or_default();
        let newline = nearby_newline(&nearby, &following)
            .unwrap_or(&self.preferred_newline)
            .to_owned();
        if self.is_preview()
            && let Some(span) = self.code_block_at(self.caret)
        {
            let plan = format_ops::exit_code_block(&self.document, span.end, &newline);
            let _ = self.apply_edit_plan(plan, window, cx);
            return;
        }
        self.insert_line(false, window, cx);
    }
    fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some((table, a, b)) = self.rectangle() {
            let mut text = String::new();
            for row in &table.rows[a.0.min(b.0)..=a.0.max(b.0)] {
                if !text.is_empty() {
                    text.push_str("\r\n")
                }
                for (i, cell) in row[a.1.min(b.1)..=a.1.max(b.1)].iter().enumerate() {
                    if i > 0 {
                        text.push('\t')
                    }
                    let Ok(value) = self.document.read(cell.clone()) else {
                        return false;
                    };
                    text.push_str(&value);
                }
            }
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            return true;
        }
        let Some(range) = self.effective_copy_range() else {
            return false;
        };
        if range.end - range.start > 32 * 1024 * 1024 {
            self.status = "选区过大，无法复制".into();
            cx.notify();
            return false;
        }
        if let Ok(text) = self.document.read(range) {
            let plain = if self.copy_markdown_by_default || !self.is_preview() {
                text.clone()
            } else {
                strip_inline_markdown_markers(&text)
            };
            let html = if self.is_preview() {
                papyrus_media::export::html(&text, self.path.as_deref()).ok()
            } else {
                None
            };
            if papyrus_platform::clipboard::write_clipboard_text_and_html(&plain, html.as_deref())
                .is_err()
            {
                cx.write_to_clipboard(ClipboardItem::new_string(plain));
            }
            true
        } else {
            false
        }
    }
}

/// Check line length around an edit endpoint using a bounded, UTF-8 aligned window.
fn line_is_editable(document: &Document, position: u64) -> std::io::Result<bool> {
    for radius in [ROW_BYTES, MAX_EDITABLE_LINE_BYTES] {
        let (window, text) = document.read_window(
            position.saturating_sub(radius)..position.saturating_add(radius).min(document.len()),
        )?;
        let split = (position - window.start) as usize;
        let before = text
            .get(..split)
            .ok_or_else(|| std::io::Error::other("invalid edit endpoint"))?;
        let after = text
            .get(split..)
            .ok_or_else(|| std::io::Error::other("invalid edit endpoint"))?;
        let left = before
            .rfind(['\r', '\n'])
            .map(|n| before.len() - n - 1)
            .or_else(|| (window.start == 0).then_some(before.len()));
        let right = after
            .find(['\r', '\n'])
            .or_else(|| (window.end == document.len()).then_some(after.len()));
        if let (Some(left), Some(right)) = (left, right) {
            return Ok((left + right) as u64 <= MAX_EDITABLE_LINE_BYTES);
        }
    }
    Ok(false)
}

fn split_source_row(text: &str) -> (&str, usize) {
    if let Some(index) = text.find(['\r', '\n']) {
        let width = if text[index..].starts_with("\r\n") {
            2
        } else {
            1
        };
        (&text[..index], index + width)
    } else {
        (text, text.len())
    }
}

fn nearby_newline(before: &str, after: &str) -> Option<&'static str> {
    if let Some(n) = after.find(['\r', '\n']) {
        return Some(if after[n..].starts_with("\r\n") {
            "\r\n"
        } else if after.as_bytes()[n] == b'\r' {
            "\r"
        } else {
            "\n"
        });
    }
    before.rfind(['\r', '\n']).map(|n| {
        if before.as_bytes()[n] == b'\r' {
            "\r"
        } else if n > 0 && before.as_bytes()[n - 1] == b'\r' {
            "\r\n"
        } else {
            "\n"
        }
    })
}

fn utf16_byte(text: &str, offset: usize) -> Option<u64> {
    let mut pos = 0;
    for (byte, ch) in text.char_indices() {
        if pos == offset {
            return Some(byte as u64);
        }
        pos += ch.len_utf16();
        if pos > offset {
            return None;
        }
    }
    (pos == offset).then_some(text.len() as u64)
}

impl Drop for Editor {
    fn drop(&mut self) {
        self.cancel_parse();
    }
}

impl Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl EntityInputHandler for Editor {
    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        !self.read_only && self.document.is_writable()
    }
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let bytes = self.bytes_for_utf16_range(range.clone())?;
        if bytes.end < bytes.start || bytes.end - bytes.start > 1024 * 1024 {
            return None;
        }
        let text = self.display_read(bytes)?;
        *adjusted = Some(range);
        Some(text)
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.to_utf16_range(self.display_range())?,
            reversed: self.composition.is_none() && self.caret < self.anchor,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.to_utf16_range(self.marked()?)
    }
    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel();
        self.changed(window, cx);
    }
    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.top = self.source_offset(self.top);
        if let Some(c) = self.composition.take() {
            if text.is_empty() {
                self.changed(window, cx);
                return;
            }
            self.update_text(c.original, text, window, cx);
            return;
        }
        let typing =
            range.is_none() && self.range().is_empty() && !text.contains(['\r', '\n', '\t']);
        let range = match range {
            Some(r) => match self.bytes_for_utf16_range(r) {
                Some(r) => r,
                None => return,
            },
            None => self.range(),
        };
        self.edit(range, text, typing.then_some(EditGroup::Typing), window, cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only || !self.document.is_writable() {
            return;
        }
        if text.is_empty() {
            self.cancel();
            self.changed(window, cx);
            return;
        }
        let original = if let Some(c) = self.composition.take() {
            c.original
        } else if let Some(r) = range {
            let Some(r) = self.bytes_for_utf16_range(r) else {
                return;
            };
            r
        } else {
            self.range()
        };
        if !self.check_edit_range(&original, cx) {
            self.changed(window, cx);
            return;
        }
        let selection = selected
            .and_then(|r| Some(utf16_byte(text, r.start)?..utf16_byte(text, r.end)?))
            .unwrap_or(text.len() as u64..text.len() as u64);
        self.composition = Some(Composition {
            original,
            text: text.to_owned(),
            selection,
        });
        self.link_target = None;
        self.follow_caret = true;
        self.changed(window, cx);
    }
    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.bytes_for_utf16_range(range)?;
        let i = self.row_for(range.start)?;
        Some(self.rows[i].rect(range.start, range.end))
    }
    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.to_utf16(self.hit(p)?)
    }
    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(r) = self.bytes_for_utf16_range(range) {
            if let Some(c) = &mut self.composition {
                let a = c.original.start;
                if r.start >= a && r.end <= a + c.text.len() as u64 {
                    c.selection = r.start - a..r.end - a;
                    self.selection_changed(window, cx);
                }
                return;
            }
            self.anchor = r.start;
            self.move_to(r.end, true, window, cx);
        }
    }
    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        self.to_utf16(self.display_len())
    }
}

#[derive(Clone, Copy)]
struct PageFrameGeometry {
    left: Pixels,
    right: Pixels,
    top: Pixels,
    bottom: Pixels,
    draw_top: bool,
    draw_bottom: bool,
}

struct SourceSurface(Entity<Editor>);
struct SurfacePaint {
    media: Vec<rich_media::Media>,
    floating_media: Vec<rich_media::Media>,
    pictures: Vec<pictures::Picture>,
    cells: Vec<layout::Cell>,
    decorations: Vec<layout::Decoration>,
    page_frame: Option<PageFrameGeometry>,
    scrollbar: ScrollbarGeometry,
    rows: Vec<Row>,
    selection: Range<u64>,
    caret: u64,
    marked: Option<Range<u64>>,
}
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
                        bounds: rect,
                        color,
                        bar_width,
                        tint_alpha,
                    } => {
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
                        window.paint_quad(fill(
                            Bounds::new(rect.origin, size(px(bar_width), rect.size.height)),
                            rgb(color.to_u32_rgb()),
                        ));
                    }
                    layout::Decoration::HorizontalRule { bounds: rect } => {
                        let rect = *rect;
                        let mid_y = rect.origin.y + rect.size.height * 0.5;
                        window.paint_quad(fill(
                            Bounds::new(point(rect.origin.x, mid_y), size(rect.size.width, px(1.))),
                            rgb(hr_rgb),
                        ));
                    }
                    layout::Decoration::GutterLabel { origin, label } => {
                        let origin = *origin;
                        let label = *label;
                        let mut font = window.text_style().font();
                        font.family = theme.mono_font_family.into();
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
                                .shape_line(label.into(), px(10.), &[run], None);
                        let _ = shaped.paint(origin, px(14.), TextAlign::Left, None, window, cx);
                    }
                    layout::Decoration::CodeLangTag {
                        right_x,
                        top_y,
                        lang,
                    } => {
                        let right_x = *right_x;
                        let top_y = *top_y;
                        let mut font = window.text_style().font();
                        font.family = theme.mono_font_family.into();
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
                            px(11.),
                            &[run],
                            None,
                        );
                        let origin = point(right_x - shaped.width, top_y);
                        let _ = shaped.paint(origin, px(14.), TextAlign::Left, None, window, cx);
                    }
                }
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
                    window.paint_quad(fill(cell.bounds.inset(px(0.85)), bg));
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
                let _ = row.shape.paint_background(
                    row.origin,
                    row.height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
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
                .pictures
                .iter()
                .map(|p| (p.bounds, p.source))
                .chain(state.media.iter().map(|m| (m.bounds, m.source.start)))
                .collect();
            editor.rows = std::mem::take(&mut state.rows);
            editor.rows_version = Some((editor.document.version(), editor.document.content_id()));
        });
    }
}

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
            .on_action(cx.listener(|e: &mut Self, _: &SelectLeft, w, c| {
                e.move_horizontal(false, true, w, c)
            }))
            .on_action(cx.listener(|e: &mut Self, _: &SelectRight, w, c| {
                e.move_horizontal(true, true, w, c)
            }))
            .on_action(
                cx.listener(|e: &mut Self, _: &Up, w, c| e.move_vertical(false, false, w, c)),
            )
            .on_action(
                cx.listener(|e: &mut Self, _: &Down, w, c| e.move_vertical(true, false, w, c)),
            )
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
            .on_action(cx.listener(|e: &mut Self, _: &Newline, w, c| {
                if e.single_line {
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
                e.cancel();
                if !e.grid_key(grid::Key::Next, w, c) {
                    if !e.single_line
                        && e.code_block_at(e.caret).is_some()
                        && let Some(plan) = format_ops::indent_line(&e.document, e.caret, 4, false)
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
                    e.update_text(e.range(), "", w, c);
                }
            }))
            .on_action(cx.listener(|e: &mut Self, _: &Paste, w, c| {
                e.cancel();
                e.paste(w, c);
            }))
            .on_action(cx.listener(|e: &mut Self, _: &Cancel, w, c| {
                e.cancel();
                e.changed(w, c);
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
                            m.position.y >= r.origin.y
                                && m.position.y <= r.origin.y + r.height
                                && m.position.x >= r.origin.x - px(4.)
                                && m.position.x <= r.origin.x + px(22.)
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
                    e.selecting = true;
                    if let Some(at) = e.hit(m.position) {
                        let y = e.row_for(at).map(|i| e.rows[i].origin.y);
                        e.move_to(e.source_offset(at), m.modifiers.shift, w, c);
                        e.pin = y.map(|y| (e.caret, y));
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
                if e.selecting
                    && let Some(at) = e.hit(m.position)
                {
                    e.move_to(e.source_offset(at), true, w, c);
                }
            }))
            .on_scroll(cx.listener(|e: &mut Self, event: &ScrollEvent, _, c| {
                let row_h = e.base_row_height();
                let (dx_px, dy_px) = match event.delta {
                    ScrollDelta::Lines(p) => (p.x * row_h, p.y * row_h * 1.4),
                    ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
                };
                if event.modifiers.control && e.zoom_by_ctrl_wheel && dy_px != 0. {
                    let next = if dy_px > 0. {
                        e.zoom_in(c)
                    } else {
                        e.zoom_out(c)
                    };
                    c.emit(ZoomChanged(next));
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

fn strip_inline_markdown_markers(input: &str) -> String {
    let mut s = input.to_string();
    for token in ["**", "__", "~~", "==", "<u>", "</u>", "`", "*", "_"] {
        s = s.replace(token, "");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::{
        Document, MAX_EDITABLE_LINE_BYTES, line_is_editable, nearby_newline, split_source_row,
        utf16_byte,
    };

    #[test]
    fn long_source_line_is_bounded_and_read_only() {
        let text = format!(
            "{}\r\n中文",
            "x".repeat(MAX_EDITABLE_LINE_BYTES as usize + 1)
        );
        let document = Document::new(&text);
        assert!(!line_is_editable(&document, 0).unwrap());
        assert!(!line_is_editable(&document, MAX_EDITABLE_LINE_BYTES).unwrap());
        assert!(line_is_editable(&document, document.len()).unwrap());
        let exact = Document::new(&"a".repeat(MAX_EDITABLE_LINE_BYTES as usize));
        assert!(line_is_editable(&exact, exact.len() / 2).unwrap());
    }

    #[test]
    fn mixed_line_endings_and_utf16() {
        assert_eq!(split_source_row("中文\r\nhello"), ("中文", 8));
        assert_eq!(split_source_row("x\ry"), ("x", 2));
        assert_eq!(split_source_row("x\ny"), ("x", 2));
        assert_eq!(utf16_byte("中🙂e", 1), Some(3));
        assert_eq!(utf16_byte("中🙂e", 2), None);
        assert_eq!(utf16_byte("中🙂e", 3), Some(7));
        assert_eq!(nearby_newline("a\r\n", "b\rc"), Some("\r"));
        assert_eq!(nearby_newline("a\r\n", "b"), Some("\r\n"));
    }

    #[test]
    fn strip_inline_markdown_markers_clears_styles() {
        assert_eq!(
            super::strip_inline_markdown_markers("**粗体** _斜体_ ~~删除~~ <u>下划线</u> `code`"),
            "粗体 斜体 删除 下划线 code"
        );
    }

    #[gpui::test]
    fn theme_and_zoom_never_mutate_document_or_undo(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext;
        let doc = Document::new("# 标题\n\n正文内容");
        let original_version = doc.version();
        let original_len = doc.len();
        let editor = cx.new(|cx| super::Editor::new(doc, cx));

        editor.update(cx, |e, cx| {
            e.set_theme(papyrus_theme::ThemeId::PapyrusTexFd, cx);
            assert_eq!(e.theme_id, papyrus_theme::ThemeId::PapyrusTexFd);
            assert!(e.theme().is_dark);

            assert_eq!(e.zoom_in(cx).percent(), 120);
            assert_eq!(e.zoom_in(cx).percent(), 144);
            assert_eq!(e.zoom_out(cx).percent(), 120);
            assert_eq!(e.zoom_reset(cx).percent(), 100);

            assert!(!e.document.is_dirty());
            assert_eq!(e.document.version(), original_version);
            assert_eq!(e.document.len(), original_len);
        });
    }
}
