//! Native editor footnote navigation: click a footnote reference (`[^label]`) to
//! jump to its definition (`[^label]:`), and click the definition label (or invoke
//! return / `FollowLink`) to return to the originating reference position.
//!
//! Works across all themes (Vellum, GitHub, Papyrus TeX), multiple references to
//! the same footnote, Chinese/Unicode labels, folded blocks, and theme switches,
//! without ever modifying the Markdown source document.

use super::*;
use pulldown_cmark::{Event, Tag};

const MAX_FOOTNOTE_RETURN_STACK: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub(super) struct FootnoteReturnEntry {
    pub(super) label: String,
    pub(super) origin_caret: u64,
    pub(super) origin_anchor: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FootnoteRef {
    pub label: String,
    pub source: Range<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FootnoteDef {
    pub label: String,
    pub marker: Range<u64>,
    pub block: Range<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FootnoteHit {
    Reference(FootnoteRef),
    Definition(FootnoteDef),
}

fn labels_match(a: &str, b: &str) -> bool {
    a == b || a.to_lowercase() == b.to_lowercase()
}

pub fn collect_footnotes(
    parsed: &ParsedDocument,
    document: &Document,
) -> (Vec<FootnoteRef>, Vec<FootnoteDef>) {
    let mut refs = Vec::new();
    let mut defs = Vec::new();
    let doc_len = document.len();

    for ev in &parsed.events {
        match &ev.event {
            Event::FootnoteReference(label) => {
                refs.push(FootnoteRef {
                    label: label.to_string(),
                    source: ev.source.clone(),
                });
            }
            Event::Start(Tag::FootnoteDefinition(label)) => {
                let start = ev.source.start.min(doc_len);
                let block_end = ev.source.end.min(doc_len);
                // Compute the exact UTF-8-safe source byte span of `[^label]:` (+ optional space).
                let expected = format!("[^{label}]:");
                let base_end = (start + expected.len() as u64).min(block_end);
                let marker_end =
                    if document.read(start..base_end).ok().as_deref() == Some(&expected) {
                        let plus_space = (base_end + 1).min(block_end);
                        if plus_space > base_end
                            && document.read(base_end..plus_space).ok().as_deref() == Some(" ")
                        {
                            plus_space
                        } else {
                            base_end
                        }
                    } else {
                        // Fallback: read the full footnote block prefix (always valid UTF-8 boundaries).
                        document
                            .read(start..block_end)
                            .ok()
                            .and_then(|raw| {
                                raw.find("]:").map(|idx| {
                                    let mut len = idx + 2;
                                    if raw.as_bytes().get(len) == Some(&b' ') {
                                        len += 1;
                                    }
                                    (start + len as u64).min(block_end)
                                })
                            })
                            .unwrap_or(base_end)
                    };
                defs.push(FootnoteDef {
                    label: label.to_string(),
                    marker: start..marker_end,
                    block: start..block_end,
                });
            }
            _ => {}
        }
    }

    (refs, defs)
}

fn find_definition<'a>(defs: &'a [FootnoteDef], label: &str) -> Option<&'a FootnoteDef> {
    defs.iter()
        .find(|d| d.label == label)
        .or_else(|| defs.iter().find(|d| labels_match(&d.label, label)))
}

fn find_first_reference<'a>(refs: &'a [FootnoteRef], label: &str) -> Option<&'a FootnoteRef> {
    refs.iter()
        .find(|r| r.label == label)
        .or_else(|| refs.iter().find(|r| labels_match(&r.label, label)))
}

pub fn footnote_at_offset(
    parsed: &ParsedDocument,
    document: &Document,
    offset: u64,
) -> Option<FootnoteHit> {
    let (refs, defs) = collect_footnotes(parsed, document);
    if let Some(r) = refs
        .into_iter()
        .find(|r| r.source.start <= offset && offset <= r.source.end)
    {
        return Some(FootnoteHit::Reference(r));
    }
    if let Some(d) = defs
        .into_iter()
        .find(|d| d.marker.start <= offset && offset <= d.marker.end)
    {
        return Some(FootnoteHit::Definition(d));
    }
    None
}

impl Editor {
    fn parsed_for_footnotes(&self) -> Option<Arc<ParsedDocument>> {
        if let Some((snap, parsed, _)) = &self.parsed
            && snap.version() == self.document.version()
            && snap.content_id() == self.document.content_id()
        {
            return Some(Arc::clone(parsed));
        }
        if self.document.len() <= SYNC_PARSE_THRESHOLD {
            let snap = self.document.snapshot();
            let cancel = AtomicBool::new(false);
            if let Ok((parsed, _, _)) =
                papyrus_markdown::incremental::prepare_preview(None, &snap, &self.dialect, &cancel)
            {
                return Some(Arc::new(parsed));
            }
        }
        self.parsed.as_ref().map(|(_, p, _)| Arc::clone(p))
    }

    pub(super) fn remap_footnote_returns(&mut self, change: &papyrus_core::Change) {
        let len = self.document.len();
        for entry in &mut self.footnote_returns {
            entry.origin_caret = change.map.map(entry.origin_caret, Affinity::Left).min(len);
            let mapped_anchor = change
                .map
                .map(
                    (entry.origin_anchor.max(0.0) as u64).min(len),
                    Affinity::Left,
                )
                .min(len);
            entry.origin_anchor = mapped_anchor as f64;
        }
    }

    /// Number of saved origin entries currently on the footnote return stack.
    pub fn footnote_return_depth(&self) -> usize {
        self.footnote_returns.len()
    }

    /// Collect all parsed footnote references and definitions in the active document.
    pub fn footnotes(&self) -> (Vec<FootnoteRef>, Vec<FootnoteDef>) {
        let Some(parsed) = self.parsed_for_footnotes() else {
            return (Vec::new(), Vec::new());
        };
        collect_footnotes(&parsed, &self.document)
    }

    /// Return the rendered pixel center of the footnote reference or definition marker
    /// overlapping `offset` in the current viewport rows, if visible.
    pub fn footnote_marker_center(&self, offset: u64) -> Option<Point<Pixels>> {
        let parsed = self.parsed_for_footnotes()?;
        let span = match footnote_at_offset(&parsed, &self.document, offset)? {
            FootnoteHit::Reference(r) => r.source,
            FootnoteHit::Definition(d) => d.marker,
        };
        for row in &self.rows {
            if span.end <= row.start || span.start > row.end {
                continue;
            }
            let x0 = row.x(span.start.max(row.start));
            let x1 = row.x(span.end.min(row.end));
            let cx = (x0 + x1) * 0.5;
            let cy = row.origin.y + row.height * 0.5;
            return Some(point(cx, cy));
        }
        None
    }

    /// Follow a footnote reference (`[^label]` -> `[^label]:`) or return from a footnote
    /// definition (`[^label]:` -> origin reference) at `offset`.
    ///
    /// Returns `true` when navigation occurred (never mutating the document).
    pub fn follow_footnote_at(
        &mut self,
        offset: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.single_line {
            return false;
        }
        let Some(parsed) = self.parsed_for_footnotes() else {
            return false;
        };
        let (refs, defs) = collect_footnotes(&parsed, &self.document);
        let hit = if let Some(r) = refs
            .iter()
            .find(|r| r.source.start <= offset && offset <= r.source.end)
        {
            FootnoteHit::Reference(r.clone())
        } else if let Some(d) = defs
            .iter()
            .find(|d| d.marker.start <= offset && offset <= d.marker.end)
        {
            FootnoteHit::Definition(d.clone())
        } else {
            return false;
        };

        match hit {
            FootnoteHit::Reference(r) => {
                let Some(def) = find_definition(&defs, &r.label) else {
                    return false;
                };
                let origin_anchor = self.viewport_anchor();
                if self.footnote_returns.len() >= MAX_FOOTNOTE_RETURN_STACK {
                    self.footnote_returns.remove(0);
                }
                self.footnote_returns.push(FootnoteReturnEntry {
                    label: r.label.clone(),
                    origin_caret: r.source.start,
                    origin_anchor,
                });
                self.move_to(def.marker.start, false, window, cx);
                self.align_viewport(def.marker.start as f64, cx);
                self.status = format!("已跳转至脚注 [^{}]（点击编号返回）", r.label);
                cx.notify();
                true
            }
            FootnoteHit::Definition(d) => {
                let target = if let Some(pos) = self
                    .footnote_returns
                    .iter()
                    .rposition(|entry| labels_match(&entry.label, &d.label))
                {
                    let entry = self.footnote_returns.remove(pos);
                    Some((entry.origin_caret, entry.origin_anchor))
                } else {
                    find_first_reference(&refs, &d.label)
                        .map(|r| (r.source.start, r.source.start as f64))
                };
                let Some((origin_caret, origin_anchor)) = target else {
                    return false;
                };
                self.move_to(origin_caret, false, window, cx);
                self.align_viewport(origin_anchor, cx);
                self.status = format!("已返回脚注 [^{}] 引用处", d.label);
                cx.notify();
                true
            }
        }
    }

    /// Pop the most recent footnote return entry and restore the origin reference & viewport.
    pub fn return_from_footnote(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(entry) = self.footnote_returns.pop() else {
            return false;
        };
        self.move_to(entry.origin_caret, false, window, cx);
        self.align_viewport(entry.origin_anchor, cx);
        self.status = format!("已返回脚注 [^{}] 引用处", entry.label);
        cx.notify();
        true
    }

    /// Hit-test rendered footnote markers (`[^label]` or `[^label]:` + vermilion definition
    /// marker) in preview mode and trigger footnote jump/return on exact pixel hit.
    pub fn click_footnote_at_position(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_preview() || self.single_line {
            return false;
        }
        let Some(parsed) = self.parsed_for_footnotes() else {
            return false;
        };
        let (refs, defs) = collect_footnotes(&parsed, &self.document);
        if refs.is_empty() && defs.is_empty() {
            return false;
        }
        let z = self.zoom_ratio();
        let pad_x = px(2.5 * z);
        let marker_gutter = px(14. * z);

        let mut target_offset = None;
        for row in &self.rows {
            if position.y < row.origin.y || position.y > row.origin.y + row.height {
                continue;
            }
            for r in &refs {
                if r.source.end <= row.start || r.source.start > row.end {
                    continue;
                }
                let left = row.x(r.source.start.max(row.start)) - pad_x;
                let right = row.x(r.source.end.min(row.end)) + pad_x;
                if position.x >= left && position.x <= right {
                    target_offset = Some(r.source.start);
                    break;
                }
            }
            if target_offset.is_some() {
                break;
            }
            for d in &defs {
                if d.marker.end <= row.start || d.marker.start > row.end {
                    continue;
                }
                let left = (row.x(d.marker.start.max(row.start)) - marker_gutter)
                    .min(row.origin.x - marker_gutter);
                let right = row.x(d.marker.end.min(row.end)) + pad_x;
                if position.x >= left && position.x <= right {
                    target_offset = Some(d.marker.start);
                    break;
                }
            }
            if target_offset.is_some() {
                break;
            }
        }

        if let Some(offset) = target_offset {
            self.follow_footnote_at(offset, window, cx)
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AtomicBool, Bounds, Document, DocumentFonts, Editor, collect_footnotes, footnote_at_offset,
        point, px, size, test_theme,
    };

    #[test]
    fn collect_footnotes_handles_multiple_refs_chinese_labels_and_excludes_code() {
        let source = concat!(
            "首段引用[^注释一]与代码 `[^注释一]`，以及第二个引用[^1]。\n\n",
            "```\n[^注释一]\n[^1]: not a definition\n```\n\n",
            "后段再次引用[^注释一]。\n\n",
            "[^注释一]: 这是中文脚注说明，包含 **加粗** 内容。\n\n",
            "[^1]: 编号脚注说明。\n",
        );
        let doc = Document::new(source);
        let snap = doc.snapshot();
        let cancel = AtomicBool::new(false);
        let dialect = papyrus_config::DialectOptions::default();
        let (parsed, _, _) =
            papyrus_markdown::incremental::prepare_preview(None, &snap, &dialect, &cancel).unwrap();

        let (refs, defs) = collect_footnotes(&parsed, &doc);
        assert_eq!(
            refs.len(),
            3,
            "only real footnote refs (not code) must match"
        );
        assert_eq!(refs[0].label, "注释一");
        assert_eq!(refs[1].label, "1");
        assert_eq!(refs[2].label, "注释一");
        assert_ne!(refs[0].source.start, refs[2].source.start);

        assert_eq!(defs.len(), 2, "only real footnote defs must match");
        assert_eq!(defs[0].label, "注释一");
        assert_eq!(doc.read(defs[0].marker.clone()).unwrap(), "[^注释一]: ");
        assert_eq!(defs[1].label, "1");
        assert_eq!(doc.read(defs[1].marker.clone()).unwrap(), "[^1]: ");

        // Verify literal inline code `[^注释一]` is NOT a footnote hit.
        let code_pos = source.find("`[^注释一]`").unwrap() as u64 + 2;
        assert!(
            footnote_at_offset(&parsed, &doc, code_pos).is_none(),
            "inline code literal must not resolve as a footnote"
        );
    }

    #[gpui::test]
    fn footnote_jump_and_return_preserves_multi_ref_chinese_theme_and_folding(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut source = String::from("# 脚注原生交互测试\n\n");
        source.push_str("第一处引用[^注释一]与另一脚注[^2]。\n\n");
        for i in 1..=40 {
            source.push_str(&format!(
                "中间第 {i} 段占位正文，确保脚注定义位于远端视口之外。\n\n"
            ));
        }
        source.push_str("第二处同名引用[^注释一]位于文档后半段。\n\n");
        for i in 41..=60 {
            source.push_str(&format!("后半段第 {i} 段正文。\n\n"));
        }
        source.push_str("[^注释一]: 中文脚注定义正文，含 `code` 与 **强调**。\n\n");
        source.push_str("[^2]: 第二条脚注定义。\n");

        let (editor, cx) = cx.add_window_view(|_w, cx| Editor::new(Document::new(&source), cx));
        let ref1 = source.find("[^注释一]").unwrap() as u64;
        let ref2 = source.rfind("[^注释一]").unwrap();
        // `rfind` hits the definition `[^注释一]:`, so take the second reference before it.
        let def_zh = ref2 as u64;
        let ref_zh_second = source[..ref2].rfind("[^注释一]").unwrap() as u64;
        let ref_two = source.find("[^2]").unwrap() as u64;
        let def_two = source.rfind("[^2]:").unwrap() as u64;

        cx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                // 1. Jump from SECOND reference of `[^注释一]` -> definition `[^注释一]:`
                assert!(e.follow_footnote_at(ref_zh_second, window, cx));
                assert_eq!(e.caret_offset(), def_zh);
                assert_eq!(e.footnote_return_depth(), 1);
                assert!(!e.document.is_dirty());

                // 2. Switch theme & toggle preview/source (folding) while on definition.
                let dark = test_theme(papyrus_theme::ThemeId::PapyrusTexFd);
                e.install_snapshot(dark, DocumentFonts::default(), cx);
                e.toggle_preview(window, cx);
                assert!(!e.is_preview());
                e.toggle_preview(window, cx);
                assert!(e.is_preview());

                // 3. Return from definition `[^注释一]:` -> MUST return to SECOND reference (not first!).
                assert!(e.follow_footnote_at(def_zh, window, cx));
                assert_eq!(e.caret_offset(), ref_zh_second);
                assert_eq!(e.footnote_return_depth(), 0);
                assert!(!e.document.is_dirty());

                // 4. Jump from FIRST reference of `[^注释一]` -> definition -> return to FIRST reference.
                assert!(e.follow_footnote_at(ref1, window, cx));
                assert_eq!(e.caret_offset(), def_zh);
                assert!(e.follow_footnote_at(def_zh, window, cx));
                assert_eq!(e.caret_offset(), ref1);

                // 5. Direct click on `[^2]:` definition without prior stack falls back to `[^2]` ref.
                assert!(e.follow_footnote_at(def_two, window, cx));
                assert_eq!(e.caret_offset(), ref_two);

                // Source bytes remain 100% unchanged and clean.
                assert_eq!(e.document.read(0..e.document.len()).unwrap(), source);
                assert!(!e.document.is_dirty());
                assert!(!e.document.can_undo());
            });
        });
    }

    #[gpui::test]
    fn footnote_pixel_click_jumps_to_definition_and_returns_to_origin_without_false_margin_hits(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut source = String::from("# 像素点击脚注测试\n\n");
        source.push_str("正文段落中的中文脚注引用[^注释甲]，请点击该编号。\n\n");
        for i in 1..=35 {
            source.push_str(&format!("填充第 {i} 行正文以将脚注推至下方。\n\n"));
        }
        source.push_str("[^注释甲]: 这是底部脚注定义，点击此处编号应返回原引用。\n");

        let (editor, cx) = cx.add_window_view(|_w, cx| Editor::new(Document::new(&source), cx));
        let ref_pos = source.find("[^注释甲]").unwrap() as u64;
        let def_pos = source.rfind("[^注释甲]:").unwrap() as u64;
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(1000.), px(700.)));

        cx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                // Render initial viewport so `e.rows` has real shaped pixel bounds.
                let paint = e.layout_surface(bounds, window, cx);
                e.rows = paint.rows;

                // Clicking far right blank margin on the footnote line must NOT trigger a jump.
                let ref_center = e
                    .footnote_marker_center(ref_pos)
                    .expect("visible footnote reference center");
                let far_margin = point(px(950.), ref_center.y);
                assert!(
                    !e.click_footnote_at_position(far_margin, window, cx),
                    "clicking blank right margin must not falsely jump"
                );

                // Clicking exact rendered pixel center of `[^注释甲]` jumps to definition!
                assert!(e.click_footnote_at_position(ref_center, window, cx));
                assert_eq!(e.caret_offset(), def_pos);
                assert_eq!(e.footnote_return_depth(), 1);

                // Re-layout viewport at definition so definition row has real pixel bounds.
                let paint_def = e.layout_surface(bounds, window, cx);
                e.rows = paint_def.rows;
                let def_center = e
                    .footnote_marker_center(def_pos)
                    .expect("visible footnote definition center");

                // Clicking exact rendered pixel center of `[^注释甲]:` returns to exact origin!
                assert!(e.click_footnote_at_position(def_center, window, cx));
                assert_eq!(e.caret_offset(), ref_pos);
                assert_eq!(e.footnote_return_depth(), 0);
                assert!(!e.document.is_dirty());
                assert_eq!(e.document.read(0..e.document.len()).unwrap(), source);
            });
        });
    }

    #[gpui::test]
    fn footnote_return_stack_remaps_after_edits_before_origin(cx: &mut gpui::TestAppContext) {
        let source = concat!("# 标题\n\n", "参考[^a]正文。\n\n", "[^a]: 定义内容。\n",);
        let (editor, cx) = cx.add_window_view(|_w, cx| Editor::new(Document::new(source), cx));
        let ref_pos = source.find("[^a]").unwrap() as u64;
        let def_pos = source.rfind("[^a]:").unwrap() as u64;

        cx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                assert!(e.follow_footnote_at(ref_pos, window, cx));
                assert_eq!(e.caret_offset(), def_pos);
                assert_eq!(e.footnote_return_depth(), 1);

                // Insert prefix before the reference; return stack must remap via Change::map.
                let prefix = "新增前缀";
                e.replace_range_undoable(0..0, prefix, prefix.len() as u64, window, cx)
                    .unwrap();
                assert!(e.return_from_footnote(window, cx));
                assert_eq!(e.caret_offset(), ref_pos + prefix.len() as u64);
                assert_eq!(e.footnote_return_depth(), 0);
            });
        });
    }
}
