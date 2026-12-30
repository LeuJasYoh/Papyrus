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
        let mut end = 0;
        for run in &row.runs {
            let start = end;
            end += run.len;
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
