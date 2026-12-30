use super::*;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct DocumentFonts {
    pub body: bool,
    pub code: bool,
    pub italic: bool,
    pub bold: bool,
    pub coverage: std::sync::Arc<Vec<u64>>,
}

impl DocumentFonts {
    pub fn apply(&self, theme: &mut papyrus_theme::DocumentTheme) {
        if self.body {
            theme.body_font_family = "LXGW WenKai";
            theme.body_font_fallbacks = &[
                "Microsoft YaHei",
                "SimSun",
                "Segoe UI Symbol",
                "Cambria Math",
                "Segoe UI Emoji",
            ];
        }
        if self.code {
            theme.mono_font_family = "JetBrains Mono";
            theme.mono_font_fallbacks = &[
                "Consolas",
                "Microsoft YaHei",
                "SimSun",
                "Segoe UI Symbol",
                "Segoe UI Emoji",
            ];
        }
    }

    fn covers(&self, text: &str) -> bool {
        text.chars().all(|ch| {
            let i = ch as usize;
            self.coverage
                .get(i / 64)
                .is_some_and(|word| word & (1 << (i % 64)) != 0)
        })
    }

    pub(crate) fn route(&self, row: &mut preview::PreviewRow) {
        if !self.body && !self.code {
            return;
        }
        let mut out: Vec<TextRun> = Vec::new();
        // A syntax or IME span may begin inside a combining sequence. Assign
        // each cluster to its first style without moving document boundaries.
        let mut limits = row.text.grapheme_indices(true).map(|(i, _)| i).peekable();
        let mut run_end = 0;
        let mut end = 0;
        for run in &row.runs {
            let start = end;
            run_end += run.len;
            while limits.next_if(|&i| i < run_end).is_some() {}
            end = limits.peek().copied().unwrap_or(row.text.len());
            if start == end {
                continue;
            }
            let run = &TextRun {
                len: end - start,
                ..run.clone()
            };
            let jb = run.font.family.as_ref() == "JetBrains Mono";
            let wk = run.font.family.as_ref() == "LXGW WenKai";
            if !jb && !wk {
                out.push(run.clone());
                continue;
            }
            let mut font = run.font.clone();
            if wk {
                font.weight = FontWeight::NORMAL;
                font.style = FontStyle::Normal;
            }
            if jb {
                font.features = gpui::FontFeatures(std::sync::Arc::new(vec![
                    ("calt".into(), 0),
                    ("liga".into(), 0),
                    ("clig".into(), 0),
                ]));
                if font.style == FontStyle::Italic && self.italic {
                    font.weight = FontWeight::NORMAL;
                } else {
                    font.style = FontStyle::Normal;
                    font.weight = if self.bold && font.weight == FontWeight::BOLD {
                        FontWeight(558.)
                    } else {
                        FontWeight::NORMAL
                    };
                }
            }
            let text = &row.text[start..end];
            if jb && text.is_ascii() {
                out.push(TextRun {
                    font,
                    ..run.clone()
                });
                continue;
            }
            for cluster in text.graphemes(true) {
                let mut selected = font.clone();
                if cluster.contains(['\u{200d}', '\u{fe0f}', '\u{20e3}'])
                    || cluster
                        .chars()
                        .any(|c| matches!(c, '\u{1f000}'..='\u{1faff}'))
                {
                    selected = gpui::font("Segoe UI Emoji");
                } else if !cluster.is_ascii() || wk {
                    if self.body && self.covers(cluster) {
                        selected.family = "LXGW WenKai".into();
                        selected.style = FontStyle::Normal;
                        selected.weight = FontWeight::NORMAL;
                    } else if wk || cluster.chars().any(|ch| ch as u32 >= 0x2e80) {
                        selected = gpui::font("Microsoft YaHei");
                    }
                }
                if let Some(last) = out.last_mut()
                    && last.font == selected
                    && last.color == run.color
                    && last.background_color == run.background_color
                    && last.underline == run.underline
                    && last.strikethrough == run.strikethrough
                {
                    last.len += cluster.len();
                } else {
                    out.push(TextRun {
                        len: cluster.len(),
                        font: selected,
                        ..run.clone()
                    });
                }
            }
        }
        row.runs = out;
    }
}

impl Editor {
    pub fn install_fonts(&mut self, fonts: DocumentFonts, cx: &mut Context<Self>) {
        self.pending_fonts = Some(fonts);
        self.flush_fonts(cx);
    }

    pub(crate) fn flush_fonts(&mut self, cx: &mut Context<Self>) {
        if self.is_composing() {
            return;
        }
        if let Some(fonts) = self.pending_fonts.take()
            && self.document_fonts != fonts
        {
            let anchor = self.viewport_anchor();
            self.document_fonts = fonts;
            self.shapes = Default::default();
            self.pin = None;
            self.rows.clear();
            for grid in &mut self.grid.0 {
                grid.metrics = None;
            }
            self.align_viewport(anchor, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Bounds, Document, DocumentFonts, Editor, EntityInputHandler, point, px, size};
    use gpui::AppContext;
    use unicode_segmentation::UnicodeSegmentation;

    #[gpui::test]
    fn late_faces_wait_for_composition_and_preserve_source_navigation(
        cx: &mut gpui::TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        cx.update(|w, cx| {
            let raw = "->=>!= === <= :: e\u{301}👨‍👩‍👧‍👦𠮷正文\n\n原文";
            let editor = cx.new(|c| Editor::new(Document::new(raw), c));
            editor.update(cx, |e, c| {
                let area = Bounds::new(point(px(0.), px(0.)), size(px(740.), px(600.)));
                e.set_preview(false, c);
                e.layout_surface(area, w, c);
                let version = e.document.version();
                let at = raw.find("正文").unwrap();
                e.move_to(at as u64, false, w, c);
                e.replace_and_mark_text_in_range(None, "zhong", Some(5..5), w, c);
                let marked = e.marked_text_range(w, c);
                let before = e.theme().mono_font_family;
                let faces = DocumentFonts {
                    code: true,
                    ..Default::default()
                };
                e.install_fonts(faces.clone(), c);
                e.layout_surface(area, w, c);
                assert_eq!(e.theme().mono_font_family, before);
                assert_eq!(e.marked_text_range(w, c), marked);
                assert_eq!(e.document.version(), version);
                e.replace_text_in_range(None, "中", w, c);
                e.layout_surface(area, w, c);
                assert_eq!(e.theme().mono_font_family, "JetBrains Mono");
                e.undo(w, c);
                assert_eq!(e.document.prefix(1024).unwrap(), raw);
                let surface = e.layout_surface(area, w, c);
                let row = &surface.rows[0];
                for i in 0..=raw.find("e\u{301}").unwrap() as u64 {
                    assert_eq!(row.hit(row.x(i)), i);
                }
                for (i, g) in raw.grapheme_indices(true).take_while(|(_, s)| *s != "\n") {
                    e.move_to(i as u64, false, w, c);
                    e.move_horizontal(true, true, w, c);
                    assert_eq!(e.document.read(e.range()).unwrap(), g);
                    let range = e.range();
                    e.install_fonts(Default::default(), c);
                    assert_eq!(range, e.range());
                    e.install_fonts(faces.clone(), c);
                    assert_eq!(range, e.range());
                    e.delete_direction(false, w, c);
                    assert_eq!(
                        e.document.prefix(1024).unwrap(),
                        format!("{}{}", &raw[..i], &raw[i + g.len()..])
                    );
                    e.undo(w, c);
                    assert_eq!(e.document.prefix(1024).unwrap(), raw);
                }
            });
        });
    }
}
