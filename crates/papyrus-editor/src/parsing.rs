//! Scheduling, cancellation and publication of snapshot-based previews.
use super::*;

impl Editor {
    // Bounding interval in the latest document across pending transactions.
    pub(super) fn note_change(&mut self, change: &papyrus_core::Change) {
        self.remap_footnote_returns(change);
        if let Some((_, mut dirty)) = change.changed_ranges() {
            if let Some(prev) = self.pending_edits.take() {
                dirty.start = dirty.start.min(change.map.map(prev.start, Affinity::Left));
                dirty.end = dirty.end.max(change.map.map(prev.end, Affinity::Right));
            }
            self.pending_edits = Some(dirty);
        }
    }

    pub(super) fn cancel_parse(&mut self) {
        if let Some((_, _, cancel)) = self.parsing.take() {
            cancel.store(true, Ordering::Release);
        }
    }

    /// Only share complete, current results with the default outline parser.
    pub fn outline_parse(&self) -> Option<Arc<ParsedDocument>> {
        let (_, parsed, _) = self.parsed.as_ref()?;
        (self.outline_compatible
            && self.parsed_window.is_none()
            && parsed.matches(&self.document.snapshot())
            && parsed.options_fingerprint == self.dialect.options_fingerprint())
        .then(|| parsed.clone())
    }

    fn apply_parse_result(&mut self, snapshot: papyrus_core::Snapshot, result: PreviewResult) {
        let PreviewResult {
            parsed,
            projection,
            mut grids,
            outline_compatible,
        } = result;
        self.pictures
            .set_document_images(self.path.as_deref(), &projection);
        self.outline_compatible = outline_compatible;
        // A local splice preserves IDs even when a table shifts. A full
        // parse can still share an unchanged projected table at the same offset.
        if let Some((_, old, prior)) = &self.parsed {
            for (next, last) in grids.0.iter_mut().zip(&mut self.grid.0) {
                let (i, j) = (next.block_index, last.block_index);
                let same_id = parsed
                    .block_id(i)
                    .is_some_and(|id| Some(id) == old.block_id(j));
                let shared = projection
                    .blocks
                    .get(i)
                    .zip(prior.blocks.get(j))
                    .is_some_and(|(a, b)| Arc::ptr_eq(a, b));
                if (same_id || shared) && next.table.cols() == last.table.cols() {
                    next.metrics = last.metrics.take();
                }
            }
        }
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
            let prefix = &text[..text.floor_char_boundary(max_shift)];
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
                // The byte margin can land inside a CJK character or emoji.
                let min_rel = text.ceil_char_boundary(min_rel);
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
                self.apply_parse_result(
                    snapshot,
                    PreviewResult {
                        parsed,
                        projection,
                        grids,
                        outline_compatible: false,
                    },
                );
            }
            Err(error) => {
                self.parsed_window = None;
                self.status = format!("超大文件局部预览回退源码 · {error}");
            }
        }
    }

    pub(super) fn request_parse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        let previous = self.parsed.as_ref().cloned();

        // A richly structured document can require a full parse after an edit
        // even when its byte size is modest. Keep the last stable projection
        // and the edited source row responsive while complex reparses run on
        // the cancellable worker. Small/simple edits keep the synchronous path.
        let complex_reparse = self.pending_edits.is_some()
            && previous
                .as_ref()
                .is_some_and(|(_, parsed, _)| parsed.blocks.len() > 128);
        if snapshot.len() <= SYNC_PARSE_THRESHOLD && !complex_reparse {
            let never_cancel = AtomicBool::new(false);
            let result = build_preview(&snapshot, previous, &dialect, &never_cancel);
            match result {
                Ok(result) => {
                    self.apply_parse_result(snapshot, result);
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
        let executor = cx.background_executor().clone();
        let timer = executor.clone();
        let task = executor.spawn(async move {
            // Coalesce repeated structural edits before performing expensive
            // work: cancellation is checked again by build_preview.
            if complex_reparse {
                timer.timer(std::time::Duration::from_millis(16)).await;
            }
            let result = build_preview(&snapshot, previous, &dialect, &worker_cancel);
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
                            Ok(result) => {
                                editor.apply_parse_result(snapshot, result);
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
}

struct PreviewResult {
    parsed: ParsedDocument,
    projection: Projection,
    grids: grid::Grids,
    outline_compatible: bool,
}

fn build_preview(
    snapshot: &papyrus_core::Snapshot,
    previous: Option<(papyrus_core::Snapshot, Arc<ParsedDocument>, Arc<Projection>)>,
    dialect: &papyrus_config::DialectOptions,
    cancel: &AtomicBool,
) -> std::io::Result<PreviewResult> {
    let previous = previous
        .as_ref()
        .map(|(before, old, projection)| (before, old.as_ref(), projection.as_ref()));
    let (parsed, projection, source) =
        papyrus_markdown::incremental::prepare_preview(previous, snapshot, dialect, cancel)?;
    if cancel.load(Ordering::Acquire) {
        return Err(std::io::ErrorKind::Interrupted.into());
    }
    let grids = grid::Grids::build_with_dialect(&parsed, &source, dialect);
    let outline_compatible = papyrus_markdown::outline_compatible(&source, dialect);
    Ok(PreviewResult {
        parsed,
        projection,
        grids,
        outline_compatible,
    })
}

#[cfg(test)]
mod tests {
    use super::{Arc, Document, Editor};
    use gpui::AppContext;

    #[gpui::test]
    fn untouched_table_keeps_metrics_until_cell_edit_or_zoom(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|w, cx| {
            let editor = cx.new(|cx| {
                Editor::new(
                    Document::new("text\n\n| a | b |\n|---|---|\n| c | d |\n"),
                    cx,
                )
            });
            editor.update(cx, |e, cx| {
                use gpui::{Bounds, point, px, size};
                let bounds = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.)));
                e.request_parse(w, cx);
                e.layout_surface(bounds, w, cx);
                let ptr = e.grid.0[0].metrics.as_ref().unwrap().natural.as_ptr();
                e.document.replace(2..2, "中").unwrap();
                e.request_parse(w, cx);
                assert_eq!(e.grid.0[0].metrics.as_ref().unwrap().natural.as_ptr(), ptr);
                let at = e.grid.0[0].table.rows[1][0].start;
                e.document.replace(at..at, "changed").unwrap();
                e.request_parse(w, cx);
                assert!(e.grid.0[0].metrics.is_none());
                e.layout_surface(bounds, w, cx);
                assert!(e.grid.0[0].metrics.is_some());
                e.zoom_in(cx);
                assert!(e.grid.0[0].metrics.is_none());
            })
        });
    }

    #[gpui::test]
    fn multibyte_window_margin_does_not_split_text(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|_, cx| {
            let doc = Document::new(&"中文段落\n\n".repeat(9000));
            let editor = cx.new(|cx| Editor::new(doc, cx));
            editor.update(cx, |e, _| {
                let snapshot = e.document.snapshot();
                let dialect = e.dialect.clone();
                // A 32 KiB margin lies inside a three-byte character in this corpus.
                e.request_windowed_parse(snapshot.clone(), &dialect, dialect.options_fingerprint());
                let range = e.parsed_window.clone().unwrap();
                assert!(range.end >= 32 * 1024);
                assert!(snapshot.read(range).is_ok());
            });
        });
    }

    #[gpui::test]
    fn outline_never_uses_a_stale_or_windowed_parse(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|window, cx| {
            let editor = cx.new(|cx| Editor::new(Document::new("# 标题\n\n正文"), cx));
            editor.update(cx, |e, cx| {
                e.request_parse(window, cx);
                let cached = e.outline_parse().unwrap();
                assert!(Arc::ptr_eq(&cached, &e.parsed.as_ref().unwrap().1));
                e.parsed_window = Some(0..e.document.len());
                assert!(e.outline_parse().is_none());
                e.parsed_window = None;
                e.document.replace(2..2, "$x$").unwrap();
                assert!(e.outline_parse().is_none());
                e.request_parse(window, cx);
                assert!(e.outline_parse().is_none());
            });
        });
    }

    #[gpui::test]
    fn cold_tab_drops_image_only_resources(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|w, cx| {
            let editor =
                cx.new(|cx| Editor::new(Document::new("![图](https://example.invalid/a.png)"), cx));
            editor.update(cx, |e, cx| {
                e.request_parse(w, cx);
                e.parsed = None;
                assert!(e.has_warm_caches());
                e.evict_caches(w);
                assert!(!e.has_warm_caches());
                assert!(!e.document.is_dirty());
            });
        });
    }
}
