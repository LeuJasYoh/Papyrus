//! Native acceptance access for the isolated debug launcher.
use super::*;

impl Editor {
    pub fn probe_adjust(&mut self, op: &str, cx: &mut Context<Self>) {
        match op {
            "sample-rule" => {
                let raw = self.document.prefix(8192).unwrap();
                let mark = raw.find("==重点结论==").unwrap();
                let at = raw[..mark].rfind('\n').map_or(0, |n| n + 1);
                let before = raw[..at].trim_end().rfind('\n').map_or(0, |n| n + 1);
                self.align_viewport(before as f64, cx);
            }
            "sample-select" => {
                let raw = self.document.prefix(8192).unwrap();
                self.anchor = raw.find("重点结论").unwrap() as u64;
                self.caret = self.anchor + "重点结论".len() as u64;
                self.pin = None;
                self.follow_caret = false;
            }
            "sample-notes" => {
                let raw = self.document.prefix(self.document.len()).unwrap();
                self.align_viewport(raw.find("> [!WARNING]").unwrap() as f64, cx);
            }
            "away" => self.scroll_pixels(440.),
            "detail" => self.scroll_pixels(1140.),
            "rewind" => self.scroll_pixels(-1140.),
            "end-sample" => self.scroll_pixels(2410.),
            "reset-sample" => self.scroll_pixels(-2410.),
            "back" => self.scroll_pixels(-440.),
            "page" => self.scroll_pixels(640.),
            "home" => self.scroll_pixels(-640.),
            "fold" => self.set_preview(false, cx),
            "preview" => self.set_preview(true, cx),
            "zoom100" | "zoom125" | "zoom150" | "zoom200" => {
                // Finish any scripted seek before measuring zoom alone.
                self.scroll_pixels(0.);
                self.reflow_row = self.visible_source().or(self.reflow_row);
                self.probe_scale = Some(op[4..].parse::<f32>().unwrap() / 100.);
                self.shapes = Default::default();
                self.grid.0.iter_mut().for_each(|grid| grid.metrics = None);
                self.pin = None;
                self.follow_caret = false;
            }
            "ime" => {
                let raw = self.document.prefix(8192).unwrap();
                let offset = raw.find("OpenType").unwrap() as u64 + 2;
                self.anchor = offset;
                self.caret = offset;
                self.follow_caret = false;
                self.pin = None;
            }
            "select" | "select-band" => {
                let raw = self.document.prefix(8192).unwrap();
                let start = raw.find("OpenType").unwrap() as u64;
                self.anchor = start;
                self.caret = start + 8;
                self.follow_caret = false;
                self.pin = None;
            }
            "clear" => {
                self.anchor = 0;
                self.caret = 0;
                self.follow_caret = false;
            }
            _ => {}
        }
        cx.notify();
    }
    pub fn probe_input(&mut self, step: &str, w: &mut Window, cx: &mut Context<Self>) {
        use gpui::EntityInputHandler;
        match step {
            "compose" => {
                self.probe_adjust("ime", cx);
                self.replace_and_mark_text_in_range(None, "zhong", Some(5..5), w, cx);
                assert!(self.marked_text_range(w, cx).is_some());
                self.follow_caret = false;
            }
            "cancel-ime" => {
                assert!(self.composition.is_some() && self.pending_theme.is_some());
                self.cancel();
                self.follow_caret = false;
                cx.notify();
            }
            _ => unreachable!(),
        }
    }
    pub fn probe_source_y(&self, source: u64) -> Option<f32> {
        let y = self.scrollbar.track.top() - px(4.);
        self.rows
            .iter()
            .find(|r| r.start == source && r.cell.is_none())
            .map(|r| f32::from(r.origin.y - y))
    }
    pub fn probe_anchor(&self) -> Option<(u64, f32)> {
        self.visible_source().map(|(id, y)| (id, f32::from(y)))
    }
    pub fn probe_geometry(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        // Use the real layout and text system with artificial viewport masks.
        // No desktop windows larger than the monitor are created.
        self.set_preview(true, cx);
        self.follow_caret = false;
        let mut reference = [None, None];
        for lines in [20usize, 200, 10000] {
            let body = "观察 ink ==sample==。\n".repeat(lines);
            self.replace_document(Document::new(&body), w, cx);
            self.set_preview(true, cx);
            self.follow_caret = false;
            for (index, height) in [20, 200].into_iter().enumerate() {
                let bounds = Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(1200.), px(52. + height as f32 * self.base_row_height())),
                );
                let state = self.layout_surface(bounds, w, cx);
                let view = state.paper.unwrap();
                let rows = state
                    .rows
                    .iter()
                    .filter(|r| r.origin.y < bounds.bottom())
                    .count();
                let spacing = f64::from(self.snapshot.paper.dots.spacing_px * view.scale);
                let dots = view.dots(spacing).count();
                eprintln!(
                    "BOUNDED lines={lines} height_rows={height} projected_rows={} rows={rows} dots={dots} grid_scratch_bytes=0",
                    state.rows.len()
                );
                assert!(state.rows.len() <= height + 92);
                if lines >= height && lines >= 200 {
                    let expected = *reference[index].get_or_insert((dots, rows));
                    assert_eq!((dots, rows), expected);
                }
            }
        }
    }
    pub fn probe_frame(&self, tag: &str) {
        let cache = self.strokes.borrow();
        let anchor = self.probe_anchor();
        let marks = self.rows.iter().map(|r| r.highlights.len()).sum::<usize>();
        let rules = self
            .rows
            .iter()
            .filter(|r| r.rule && r.cell.is_none())
            .count();
        eprintln!(
            "INK rows={} marks={} eligible={} excluded={} cells={} pending={} zoom={} group={}",
            self.rows.len(),
            marks,
            rules,
            self.rows.len() - rules,
            self.rows.iter().filter(|r| r.cell.is_some()).count(),
            self.pending_theme.is_some(),
            self.zoom_ratio(),
            self.snapshot.id
        );
        assert!(!self.rows.is_empty());
        let expected = match tag {
            "zoom150" | "back150" => Some((1.5, 36.)),
            "zoom200" | "back200" => Some((2., 48.)),
            _ => None,
        };
        if let Some((scale, pitch)) = expected {
            assert_eq!(self.zoom_ratio(), scale);
            assert_eq!(
                self.snapshot.paper.dots.spacing_px * self.zoom_ratio(),
                pitch
            );
        }
        if matches!(
            tag,
            "sample-rule" | "sample-dots" | "sample-select" | "rule150" | "rule200"
        ) {
            assert!(self.rich());
            assert!(self.rows.iter().any(|r| !r.highlights.is_empty()));
            if tag == "sample-select" {
                assert_eq!(self.document.read(self.range()).unwrap(), "重点结论");
            }
        }
        if tag == "select" || tag == "select-band" {
            assert_eq!(self.document.read(self.range()).unwrap(), "OpenType");
        }
        if tag == "main-light" || tag == "main-dark" {
            assert!(self.rich());
            assert!(self.rows.iter().any(|r| r.cell.is_some()));
            for row in &self.rows {
                for pair in row.highlights.windows(2) {
                    assert!(pair[0].end <= pair[1].start);
                }
            }
        }
        if tag.starts_with("main") || tag == "selection" {
            assert!(marks > 0);
            assert!(
                self.rows
                    .iter()
                    .filter(|r| r.origin.y > self.scrollbar.track.top()
                        && r.origin.y < self.scrollbar.track.bottom())
                    .any(|r| !r.highlights.is_empty())
            );
            assert!(
                self.rows
                    .iter()
                    .filter(|r| r.origin.y > self.scrollbar.track.top()
                        && r.origin.y < self.scrollbar.track.bottom())
                    .filter(|r| !r.highlights.is_empty())
                    .count()
                    >= 2
            );
        }

        eprintln!(
            "PROBE {tag} anchor={anchor:?} rich={} preview={} zoom={} doc={} dirty={} version={} cache_hits={} cache_misses={} selected={:?}",
            self.rich(),
            self.is_preview(),
            self.zoom_ratio(),
            self.document.len(),
            self.document.is_dirty(),
            self.document.version(),
            cache.hits,
            cache.misses,
            self.range()
        );
        assert!(
            !self.document.is_dirty() && !self.document.can_undo() && !self.document.can_redo()
        );
    }
}
