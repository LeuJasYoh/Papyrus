//! Native source editing surface. The document owns all durable text; composition is a view projection.
mod commands;
mod footnotes;
mod ime;
mod input;
mod navigation;
mod paint;
#[cfg(feature = "native-smoke")]
mod paper_probe;
mod parsing;
pub use footnotes::{FootnoteDef, FootnoteHit, FootnoteRef};
use gpui::{prelude::*, *};
use papyrus_core::{Affinity, Document, EditGroup};
use papyrus_markdown::{ParsedDocument, projection::Projection};
use std::ops::Range;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
mod fonts;
pub mod format_ops;
mod grid;
pub use fonts::DocumentFonts;
mod layout;
mod pictures;
mod preview;
mod rich_media;
use unicode_segmentation::UnicodeSegmentation;

/// Process-wide `(current_decoded_bytes, live_asset_count)` held by the image pool.
pub fn image_pool_stats() -> (usize, usize) {
    pictures::pool_stats()
}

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
        WordLeft,
        WordRight,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectWordLeft,
        SelectWordRight,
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
        DeleteWordBackward,
        DeleteWordForward,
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
        PageDown,
        FollowLink
    ]
);

pub fn bind_keys(cx: &mut App) {
    mathglyph::load_fonts(cx);
    cx.bind_keys([
        KeyBinding::new("left", Left, Some("PapyrusEditor")),
        KeyBinding::new("right", Right, Some("PapyrusEditor")),
        KeyBinding::new("ctrl-left", WordLeft, Some("PapyrusEditor")),
        KeyBinding::new("ctrl-right", WordRight, Some("PapyrusEditor")),
        KeyBinding::new("up", Up, Some("PapyrusEditor")),
        KeyBinding::new("down", Down, Some("PapyrusEditor")),
        KeyBinding::new("shift-left", SelectLeft, Some("PapyrusEditor")),
        KeyBinding::new("shift-right", SelectRight, Some("PapyrusEditor")),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, Some("PapyrusEditor")),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, Some("PapyrusEditor")),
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
        KeyBinding::new("ctrl-backspace", DeleteWordBackward, Some("PapyrusEditor")),
        KeyBinding::new("ctrl-delete", DeleteWordForward, Some("PapyrusEditor")),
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
        KeyBinding::new("f12", FollowLink, Some("PapyrusEditor")),
        KeyBinding::new("alt-enter", FollowLink, Some("PapyrusEditor")),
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
    stops: layout::Stops,
    highlights: Vec<Range<Pixels>>,
    rule: bool,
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
        self.origin.x + self.stops.x(index)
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
        self.source_for_display(self.stops.nearest(x - self.origin.x))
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
pub struct ArrowVertical {
    pub up: bool,
}
impl EventEmitter<ArrowVertical> for Editor {}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionAction {
    Up,
    Down,
    Accept,
    Dismiss,
}
pub struct CompletionKey(pub CompletionAction);
impl EventEmitter<CompletionKey> for Editor {}
pub struct LinkFollowRequested {
    pub offset: u64,
}
impl EventEmitter<LinkFollowRequested> for Editor {}
pub struct ZoomChanged(pub papyrus_theme::ViewZoom);
impl EventEmitter<ZoomChanged> for Editor {}
pub struct ContextMenuRequested(pub Point<Pixels>);
impl EventEmitter<ContextMenuRequested> for Editor {}
type CodeHighlightLine = (u64, Vec<papyrus_typeset::highlight::HighlightSpan>);
type CodeHighlightCache = std::collections::HashMap<(u64, u64, u64), Vec<CodeHighlightLine>>;

/// Source-ranged math diagnostic surfaced to the editor UI (combining document-level
/// `papyrus_markdown::MathDiagnostic` and formula-level `papyrus_media::math::diagnose_syntax`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MathDiagnosticEntry {
    pub source: Range<u64>,
    pub message: String,
}

/// Source-ranged spelling issue computed off-thread via Windows `ISpellChecker`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpellingIssueSpan {
    pub range: Range<u64>,
    pub word: String,
    pub suggestions: Vec<String>,
}

pub struct Editor {
    pub document: Document,
    pub path: Option<std::path::PathBuf>,
    snapshot: Arc<papyrus_theme::ResolvedTheme>,
    pending_theme: Option<Arc<papyrus_theme::ResolvedTheme>>,
    rendered: Arc<papyrus_theme::DocumentTheme>,
    pub zoom: papyrus_theme::ViewZoom,
    pub custom_font_size: Option<u8>,
    pub zoom_by_ctrl_wheel: bool,
    wheel_zoom_accum: f32,
    wheel_zoom_at: Option<std::time::Instant>,
    pub indent_size: u8,
    pub align_list_indent: bool,
    pub auto_pair_brackets: bool,
    pub auto_pair_markdown: bool,
    pub emoji_autocomplete: bool,
    pub auto_expand_simple_blocks: bool,
    pub heading_style: papyrus_config::HeadingStyle,
    pub line_wise_copy_cut: bool,
    pub copy_markdown_by_default: bool,
    pub dialect: papyrus_config::DialectOptions,
    spelling_issues: Vec<SpellingIssueSpan>,
    spelling_version: Option<(u64, u64)>,
    grid: grid::Grids,
    document_fonts: DocumentFonts,
    pending_fonts: Option<DocumentFonts>,
    strokes: std::cell::RefCell<paint::strokes::Cache>,
    #[cfg(feature = "native-smoke")]
    probe_scale: Option<f32>,
    reflow_row: Option<(u64, Pixels)>,
    preview_anchor: Option<(u64, Pixels)>,
    paper_tile: std::cell::RefCell<paint::paper::TileCache>,
    paper_origin: paint::paper::ScrollOrigin,
    shapes: layout::ShapeCache,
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
    pub completion_active: bool,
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
    footnote_returns: Vec<footnotes::FootnoteReturnEntry>,
    preview: bool,
    parsed: Option<(papyrus_core::Snapshot, Arc<ParsedDocument>, Arc<Projection>)>,
    parsed_window: Option<Range<u64>>,
    outline_compatible: bool,
    parsing: Option<(u64, u64, Arc<AtomicBool>)>,
    parse_failed: Option<(u64, u64)>,
    code_highlights: CodeHighlightCache,
}

pub struct ThemeSeed(pub Arc<papyrus_theme::ResolvedTheme>);
impl gpui::Global for ThemeSeed {}
fn initial_snapshot(cx: &App) -> Arc<papyrus_theme::ResolvedTheme> {
    if let Some(seed) = cx.try_global::<ThemeSeed>() {
        return seed.0.clone();
    }
    #[cfg(test)]
    {
        test_theme(Default::default())
    }
    #[cfg(not(test))]
    {
        panic!("theme catalog must be validated before constructing an editor")
    }
}
#[cfg(test)]
fn test_theme(id: papyrus_theme::ThemeId) -> Arc<papyrus_theme::ResolvedTheme> {
    static INDEX: std::sync::OnceLock<papyrus_theme::Catalog> = std::sync::OnceLock::new();
    INDEX
        .get_or_init(|| {
            papyrus_theme::Catalog::scan(
                &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes"),
                None,
                |p| std::fs::File::open(p),
            )
            .unwrap()
        })
        .choose(id.id(), Default::default())
}

impl Editor {
    pub fn new(document: Document, cx: &mut Context<Self>) -> Self {
        let snapshot = initial_snapshot(cx);
        let mut initial = snapshot.document.clone();
        DocumentFonts::default().apply(&mut initial);
        Self {
            document,
            path: None,
            rendered: Arc::new(initial),
            snapshot,
            pending_theme: None,
            zoom: papyrus_theme::ViewZoom::default(),
            custom_font_size: None,
            zoom_by_ctrl_wheel: true,
            wheel_zoom_accum: 0.0,
            wheel_zoom_at: None,
            indent_size: 2,
            align_list_indent: false,
            auto_pair_brackets: false,
            auto_pair_markdown: false,
            emoji_autocomplete: false,
            auto_expand_simple_blocks: false,
            heading_style: papyrus_config::HeadingStyle::Atx,
            line_wise_copy_cut: false,
            copy_markdown_by_default: false,
            dialect: papyrus_config::AppSettings::default().dialect,
            spelling_issues: Vec::new(),
            spelling_version: None,
            grid: Default::default(),
            document_fonts: Default::default(),
            pending_fonts: None,
            strokes: Default::default(),
            #[cfg(feature = "native-smoke")]
            probe_scale: None,
            reflow_row: None,
            preview_anchor: None,
            paper_tile: Default::default(),
            paper_origin: Default::default(),
            shapes: Default::default(),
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
            completion_active: false,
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
            footnote_returns: Vec::new(),
            preview: true,
            parsed: None,
            parsed_window: None,
            outline_compatible: false,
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
        self.shapes = Default::default();
        self.code_highlights.clear();
        self.pending_rectangle = None;
        self.preview_anchor = None;
        self.reflow_row = None;
        self.paper_origin = Default::default();
        self.pictures.clear(window);
        self.image_hits.clear();
        self.path = None;
        self.footnote_returns.clear();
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
        self.spelling_issues.clear();
        self.spelling_version = None;
        self.link_target = None;
        self.follow_caret = true;
        self.changed(window, cx);
    }
    pub fn set_preview(&mut self, preview: bool, cx: &mut Context<Self>) {
        if self.preview == preview {
            return;
        }
        self.keep_projection_anchor();
        self.follow_caret = false;
        self.editing_line = None;
        self.preview = preview;
        self.link_target = None;
        self.pin = None;
        self.skip = 0.;
        self.horizontal = px(0.);
        self.rows.clear();
        cx.notify();
    }
    pub fn suspend(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.paper_tile.get_mut().discard(window);
        let was_composing = self.composition.is_some();
        self.cancel();
        self.cancel_parse();
        self.pictures.suspend(window);
        self.rows.clear();
        if was_composing {
            papyrus_platform::cancel_active_ime_composition();
            self.changed(window, cx);
        } else {
            cx.notify();
        }
    }
    /// Cancel any active IME composition without modifying document text,
    /// selection, or undo history, and dismiss the OS IME candidate window.
    pub fn cancel_ime(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.composition.is_some() {
            self.cancel();
            papyrus_platform::cancel_active_ime_composition();
            self.changed(window, cx);
        }
    }
    /// Detach window-scoped GPUI subscriptions and GPU textures before moving
    /// this `Editor` entity into a different `Window`, while preserving the
    /// complete editing session (unsaved document, undo/redo history, caret,
    /// selection, scroll anchor, zoom, preview mode, parsed tree, and table grids).
    pub fn detach_from_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.paper_tile.get_mut().discard(window);
        let was_composing = self.composition.is_some();
        self.cancel();
        self.cancel_parse();
        self.pictures.release_bitmaps(window);
        self.rows.clear();
        self.image_hits.clear();
        self.selecting = false;
        self.scrollbar_drag = None;
        self.focus_subscription = None;
        self.activation = None;
        if was_composing {
            papyrus_platform::cancel_active_ime_composition();
            self.changed(window, cx);
        } else {
            cx.notify();
        }
    }
    /// Current caret/selection range in UTF-8 byte offsets `(anchor, caret)`.
    pub fn selection_offsets(&self) -> (u64, u64) {
        (self.anchor, self.caret)
    }
    /// Current scroll anchor `(top_byte_offset, pixel_skip)`.
    pub fn scroll_anchor(&self) -> (u64, f32) {
        (self.top, self.skip)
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
        self.shapes = Default::default();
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
            || !self.shapes.is_empty()
            || self.pictures.has_resources()
    }

    pub fn is_composing(&self) -> bool {
        self.composition.is_some()
    }
    pub fn is_in_table(&self) -> bool {
        self.active_grid().is_some()
    }
    pub fn is_in_code_block(&self) -> bool {
        self.code_block_at(self.caret).is_some()
    }
    pub fn is_in_list(&self) -> bool {
        format_ops::is_list_line(&self.document, self.caret)
    }
    pub fn is_in_task_list(&self) -> bool {
        format_ops::is_task_list_line(&self.document, self.caret)
    }
    pub fn is_on_link(&self) -> bool {
        let Some((_, _, proj)) = &self.parsed else {
            return false;
        };
        let pos = self.caret;
        let idx = proj.blocks.partition_point(|b| b.source.end <= pos);
        proj.blocks.get(idx).is_some_and(|b| {
            b.links()
                .any(|l| !l.is_image && l.source.start <= pos && pos <= l.source.end)
        })
    }
    pub fn is_on_image(&self) -> bool {
        let Some((_, _, proj)) = &self.parsed else {
            return false;
        };
        let pos = self.caret;
        let idx = proj.blocks.partition_point(|b| b.source.end <= pos);
        proj.blocks.get(idx).is_some_and(|b| {
            b.links()
                .any(|l| l.is_image && l.source.start <= pos && pos <= l.source.end)
        })
    }
    pub fn set_spelling_issues(
        &mut self,
        version: (u64, u64),
        issues: Vec<SpellingIssueSpan>,
        cx: &mut Context<Self>,
    ) {
        self.spelling_version = Some(version);
        self.spelling_issues = issues;
        cx.notify();
    }
    pub fn clear_spelling_issues(&mut self, cx: &mut Context<Self>) {
        if !self.spelling_issues.is_empty() || self.spelling_version.is_some() {
            self.spelling_issues.clear();
            self.spelling_version = None;
            cx.notify();
        }
    }
    pub fn spelling_issues(&self) -> &[SpellingIssueSpan] {
        if self.spelling_version == Some((self.document.version(), self.document.content_id())) {
            &self.spelling_issues
        } else {
            &[]
        }
    }
    pub fn spelling_issue_at_caret(&self) -> Option<&SpellingIssueSpan> {
        let pos = self.caret;
        self.spelling_issues()
            .iter()
            .find(|issue| issue.range.start <= pos && pos <= issue.range.end)
    }
    pub fn replace_spelling_issue(
        &mut self,
        range: Range<u64>,
        replacement: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> std::io::Result<()> {
        let end = range.start + replacement.len() as u64;
        self.replace_range_undoable(range, replacement, end, window, cx)
    }
    pub fn caret_offset(&self) -> u64 {
        self.caret
    }

    pub fn caret_window_bounds(&self) -> Option<Bounds<Pixels>> {
        let row = self
            .rows
            .iter()
            .rfind(|row| self.caret >= row.start && self.caret <= row.end)?;
        Some(row.caret_rect(self.caret))
    }

    /// Replace a UTF-8 byte range as a single undoable transaction and place the
    /// caret at `next_caret`.
    pub fn replace_range_undoable(
        &mut self,
        range: Range<u64>,
        replacement: &str,
        next_caret: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> std::io::Result<()> {
        let plan = papyrus_core::EditPlan {
            base_version: self.document.version(),
            edits: vec![papyrus_core::Edit {
                range,
                text: replacement.to_owned(),
            }],
            selection_after: Some((
                papyrus_core::BytePos(next_caret),
                papyrus_core::BytePos(next_caret),
            )),
        };
        self.apply_edit_plan(plan, window, cx)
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
        self.reflow_row = None;
        self.link_target = Some(pos.clamp(0., self.document.len() as f64));
        self.pin = None;
        self.follow_caret = false;
        cx.notify();
    }
    #[cfg(feature = "native-smoke")]
    pub fn visible_row_anchor(&self) -> Option<(u64, f32)> {
        self.visible_source()
            .map(|(start, dy)| (start, f32::from(dy)))
    }
    pub fn reveal(&mut self, range: Range<u64>, window: &mut Window, cx: &mut Context<Self>) {
        if self.document.read(range.clone()).is_err() {
            return;
        }
        self.move_to(range.start, false, window, cx);
        self.move_to(range.end, true, window, cx);
        self.focus.focus(window, cx);
    }

    /// Collect all document-level (`MathDiagnostic`) and formula-level (`diagnose_syntax`)
    /// math diagnostics in source order.
    pub fn math_diagnostics(&self) -> Vec<MathDiagnosticEntry> {
        self.math_diagnostics_in(None)
    }

    // The status bar only needs the formula containing the caret. Do not parse
    // every formula in the document on every scroll, redraw or tab-drag frame.
    fn math_diagnostics_in(&self, caret: Option<u64>) -> Vec<MathDiagnosticEntry> {
        let overlaps =
            |range: &Range<u64>| caret.is_none_or(|at| range.start <= at && at <= range.end);
        let Some((_, parsed, _)) = &self.parsed else {
            return Vec::new();
        };
        let mut out: Vec<MathDiagnosticEntry> = parsed
            .math_diagnostics
            .iter()
            .filter(|d| overlaps(&d.source))
            .map(|d| MathDiagnosticEntry {
                source: d.source.clone(),
                message: d.message.clone(),
            })
            .collect();
        for block in &parsed.blocks {
            if !overlaps(&block.source) {
                continue;
            }
            if let Some((span, body_start, rich_media::BlockMedia::Math(src))) =
                rich_media::block_media_with_body(parsed, block.source.start, &self.dialect)
            {
                if let Some(diag) = rich_media::diagnose_formula_span(&src, body_start, span) {
                    out.push(diag);
                }
                continue;
            }
            for ev in &parsed.events[block.events.clone()] {
                if !overlaps(&ev.source) {
                    continue;
                }
                match &ev.event {
                    pulldown_cmark::Event::InlineMath(src)
                    | pulldown_cmark::Event::DisplayMath(src) => {
                        let delim = if matches!(ev.event, pulldown_cmark::Event::DisplayMath(_)) {
                            2u64
                        } else {
                            let prefix = self
                                .document
                                .read(ev.source.start..(ev.source.start + 2).min(ev.source.end))
                                .ok();
                            if prefix
                                .as_deref()
                                .is_some_and(|p| p == r"\(" || p == "$`" || p == "$$")
                            {
                                2u64
                            } else {
                                1u64
                            }
                        };
                        let body_start = (ev.source.start + delim).min(ev.source.end);
                        if let Some(diag) =
                            rich_media::diagnose_formula_span(src, body_start, ev.source.clone())
                        {
                            out.push(diag);
                        }
                    }
                    _ => {}
                }
            }
        }
        out.sort_by_key(|d| (d.source.start, d.source.end));
        out
    }

    /// Return the first math diagnostic overlapping the current caret, if any.
    pub fn math_diagnostic_at_caret(&self) -> Option<MathDiagnosticEntry> {
        let caret = self.caret;
        self.math_diagnostics_in(Some(caret))
            .into_iter()
            .find(|d| d.source.start <= caret && caret <= d.source.end)
    }

    /// Jump the caret to the next math diagnostic after the current caret (wrapping around).
    pub fn jump_to_next_math_diagnostic(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let diags = self.math_diagnostics();
        if diags.is_empty() {
            return false;
        }
        let target = diags
            .iter()
            .find(|d| d.source.start > self.caret)
            .unwrap_or(&diags[0]);
        self.reveal(target.source.clone(), window, cx);
        self.status = format!("公式诊断：{}", target.message);
        cx.notify();
        true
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
        self.footnote_returns.clear();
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
        let anchor = self.viewport_anchor();
        self.keep_projection_anchor();
        self.cancel();
        self.preview = !self.preview;
        self.pin = None;
        self.skip = 0.;
        self.link_target = Some(anchor);
        self.follow_caret = false;
        self.rows.clear();
        self.horizontal = px(0.);
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub fn theme(&self) -> Arc<papyrus_theme::DocumentTheme> {
        self.rendered.clone()
    }
    pub fn snapshot(&self) -> &Arc<papyrus_theme::ResolvedTheme> {
        &self.snapshot
    }
    pub fn install_snapshot(
        &mut self,
        theme: Arc<papyrus_theme::ResolvedTheme>,
        fonts: DocumentFonts,
        cx: &mut Context<Self>,
    ) {
        self.pending_theme = Some(theme);
        self.install_fonts(fonts, cx);
    }

    fn zoom_ratio(&self) -> f32 {
        #[cfg(feature = "native-smoke")]
        if let Some(f) = self.probe_scale {
            return f;
        }
        self.zoom.factor()
    }
    pub fn effective_font_size_px(&self) -> f32 {
        #[cfg(feature = "native-smoke")]
        if let Some(scale) = self.probe_scale {
            return scale
                * papyrus_theme::ViewZoom::default()
                    .effective_font_size_px(self.theme().base_font_size_px, self.custom_font_size);
        }
        self.zoom
            .effective_font_size_px(self.theme().base_font_size_px, self.custom_font_size)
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

    fn keep_projection_anchor(&mut self) {
        // Expanding a media block can expose source lines above the first
        // visible text. Keep the original baseline while that row stays put.
        let current = self.visible_source().or(self.reflow_row);
        self.reflow_row = if self.preview {
            self.preview_anchor = current;
            current
        } else {
            self.preview_anchor
                .take()
                .filter(|(at, dy)| {
                    let top = self.scrollbar.track.top() - px(4.);
                    self.rows
                        .iter()
                        .any(|r| r.start == *at && (r.origin.y - top - *dy).abs() <= px(1.))
                })
                .or(current)
        };
    }
    fn visible_source(&self) -> Option<(u64, Pixels)> {
        let y = self.scrollbar.track.top() - px(4.);
        if !self.scrollbar.scrollable || self.composition.is_some() {
            return None;
        }
        // A folded display object may cover many source lines. The object
        // has no editable text baseline. Use the first visible text row.
        self.rows
            .iter()
            .find(|r| {
                r.cell.is_none()
                    && !r.shape.text.is_empty()
                    && r.origin.y + r.height > y
                    && r.origin.y < y + px(self.viewport)
            })
            .map(|r| (r.start, r.origin.y - y))
    }

    pub fn set_zoom(&mut self, zoom: papyrus_theme::ViewZoom, cx: &mut Context<Self>) {
        if self.zoom != zoom {
            self.reflow_row = self.visible_source().or(self.reflow_row);
            let old_factor = self.zoom.factor();
            let new_factor = zoom.factor();
            let anchor = self.viewport_anchor();
            self.zoom = zoom;
            self.pin = None;
            if old_factor > 0. {
                let ratio = new_factor / old_factor;
                self.skip *= ratio;
                self.horizontal = px(f32::from(self.horizontal) * ratio);
                if let Some((start, scroll)) = self.table_scroll {
                    self.table_scroll = Some((start, scroll * ratio));
                }
            }
            if anchor > 0.0 {
                self.align_viewport(anchor, cx);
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
    /// Snaps `pos` to a valid document edit boundary (`<= len`, UTF-8 char
    /// boundary, and never splitting a `\r\n` pair).
    fn clamp_edit_pos(&self, pos: u64) -> u64 {
        let len = self.document.len();
        let p = pos.min(len);
        if p == 0 || p == len {
            return p;
        }
        let win_start = p.saturating_sub(4);
        let win_end = (p + 4).min(len);
        let Ok((actual, text)) = self.document.read_window(win_start..win_end) else {
            return 0;
        };
        let mut rel = (p - actual.start) as usize;
        if rel > text.len() {
            rel = text.len();
        }
        while rel > 0 && !text.is_char_boundary(rel) {
            rel -= 1;
        }
        if rel > 0
            && text.as_bytes().get(rel - 1) == Some(&b'\r')
            && text.as_bytes().get(rel) == Some(&b'\n')
        {
            rel -= 1;
        }
        actual.start + rel as u64
    }
    fn move_to(&mut self, at: u64, extend: bool, window: &Window, cx: &mut Context<Self>) {
        self.cancel();
        self.pin = None;
        self.document.break_undo_group();
        self.caret = self.clamp_edit_pos(at);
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
        self.preview_anchor = None;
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
                for link in block.links() {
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
                let next = self.clamp_edit_pos(next);
                self.preview_anchor = None;
                self.top = self.clamp_edit_pos(change.map.map(self.top, Affinity::Left));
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
    /// Ensures a background preview has caught up to the current edited document.
    #[cfg(feature = "native-smoke")]
    pub fn probe_parse_is_current(&self) -> bool {
        self.parsed.as_ref().is_some_and(|(_, parsed, _)| {
            parsed.version == self.document.version()
                && parsed.content_id == self.document.content_id()
        })
    }

    /// Drives the real scroll path for the opt-in native frame-work benchmark.
    #[cfg(feature = "native-smoke")]
    pub fn probe_scroll_pixels(&mut self, delta_y: f32, cx: &mut Context<Self>) {
        self.scroll_pixels(delta_y);
        cx.notify();
    }

    fn scroll_pixels(&mut self, delta_y: f32) {
        self.preview_anchor = None;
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
    paper: Option<paint::paper::View>,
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
fn strip_inline_markdown_markers(input: &str) -> String {
    let mut s = input.to_string();
    for token in ["**", "__", "~~", "==", "<u>", "</u>", "`", "*", "_"] {
        s = s.replace(token, "");
    }
    s
}

#[cfg(test)]
mod m6_tests;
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
            e.install_snapshot(
                crate::test_theme(papyrus_theme::ThemeId::PapyrusTexFd),
                Default::default(),
                cx,
            );
            assert_eq!(e.theme().id, papyrus_theme::ThemeId::PapyrusTexFd.id());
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
