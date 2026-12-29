use std::collections::HashMap;
use std::io;
use std::sync::Arc;

use resvg::usvg;

use super::parse::{Inline, Style};
use super::{
    BODY_SIZE, MAX_MEASUREMENTS, MONO_FAMILIES, SANS_FAMILIES, WIDTH_SAFETY, invalid_input,
};

/// Shared system font database, loaded once per process across `vector` and `pdf`.
pub(super) fn system_fontdb() -> Arc<usvg::fontdb::Database> {
    crate::shared_fontdb()
}

/// Concrete font selection for a run of text.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct FontSpec {
    pub(super) size: f32,
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) mono: bool,
}

impl FontSpec {
    pub(super) fn body() -> Self {
        Self {
            size: BODY_SIZE,
            bold: false,
            italic: false,
            mono: false,
        }
    }

    pub(super) fn with_style(self, style: Style) -> Self {
        Self {
            size: if style.script.is_some() {
                self.size * 0.75
            } else {
                self.size
            },
            bold: self.bold || style.bold,
            italic: self.italic || style.italic,
            mono: self.mono || style.code,
        }
    }

    pub(super) fn families(self) -> &'static str {
        if self.mono {
            MONO_FAMILIES
        } else {
            SANS_FAMILIES
        }
    }

    fn key_flags(self) -> u8 {
        u8::from(self.bold) | (u8::from(self.italic) << 1) | (u8::from(self.mono) << 2)
    }
}

/// Measures text by letting `usvg` shape it into paths and reading the ink
/// bounding box — the same shaping used for final rendering. Results are
/// cached; a conservative per-character estimate is used when no font could
/// be resolved, so layout always makes progress.
pub(super) struct Measurer {
    options: usvg::Options<'static>,
    cache: HashMap<(String, u32, u8), f32>,
    parses: usize,
}

impl Measurer {
    pub(super) fn new(fontdb: Arc<usvg::fontdb::Database>) -> Self {
        let options = usvg::Options {
            fontdb,
            font_family: "Microsoft YaHei".to_string(),
            ..usvg::Options::default()
        };
        Self {
            options,
            cache: HashMap::new(),
            parses: 0,
        }
    }

    pub(super) fn options(&self) -> &usvg::Options<'static> {
        &self.options
    }

    pub(super) fn width(&mut self, text: &str, spec: FontSpec) -> io::Result<f32> {
        if text.is_empty() {
            return Ok(0.0);
        }
        let key = (text.to_string(), spec.size.to_bits(), spec.key_flags());
        if let Some(&width) = self.cache.get(&key) {
            return Ok(width);
        }
        if self.parses >= MAX_MEASUREMENTS {
            return Err(invalid_input("text measurement budget exceeded"));
        }
        self.parses += 1;
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100000\" height=\"200\">\
             <text x=\"0\" y=\"100\" font-family=\"{}\" font-size=\"{}\" font-weight=\"{}\" \
             font-style=\"{}\" xml:space=\"preserve\">{}</text></svg>",
            spec.families(),
            spec.size,
            if spec.bold { "bold" } else { "normal" },
            if spec.italic { "italic" } else { "normal" },
            escape_xml(text),
        );
        let measured = match usvg::Tree::from_str(&svg, &self.options) {
            Ok(tree) if !tree.root().children().is_empty() => {
                tree.root().abs_bounding_box().width()
            }
            _ => 0.0,
        };
        let width = if measured > 0.0 {
            measured
        } else {
            estimate_width(text, spec.size, spec.mono)
        };
        self.cache.insert(key, width);
        Ok(width)
    }
}

/// Conservative fallback advance estimate used when shaping yields nothing.
fn estimate_width(text: &str, size: f32, mono: bool) -> f32 {
    text.chars()
        .map(|c| {
            if is_wide(c) {
                size
            } else if c == ' ' {
                if mono { size * 0.55 } else { size * 0.3 }
            } else {
                size * 0.55
            }
        })
        .sum()
}

/// Full-width/CJK characters that occupy one em and may break anywhere.
fn is_wide(c: char) -> bool {
    let u = c as u32;
    (0x2E80..=0x9FFF).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
        || (0xFE30..=0xFE4F).contains(&u)
        || (0x3000..=0x30FF).contains(&u)
        || (0xFF00..=0xFFEF).contains(&u)
        || (0x20000..=0x2FA1F).contains(&u)
}

pub(super) fn escape_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Wrapping
// ---------------------------------------------------------------------------

/// A wrappable piece: styled text or a forced line break.
pub(super) struct FormulaImage {
    pub(super) png: String,
    pub(super) width: f32,
    pub(super) height: f32,
}

pub(super) enum Piece {
    Formula(Arc<FormulaImage>),
    Text { text: String, style: Style },
    Break,
}

/// Split inlines into wrap tokens: one per CJK character, one per Latin word,
/// with spaces attached to the preceding token.
pub(super) fn tokenize(inlines: &[Inline]) -> Vec<Piece> {
    let mut pieces: Vec<Piece> = Vec::new();
    for inline in inlines {
        match inline {
            Inline::Rich(_, src) => tokenize_text(&mut pieces, src, Style::default()),
            Inline::Break => pieces.push(Piece::Break),
            Inline::Image { alt, .. } => {
                pieces.push(Piece::Text {
                    text: format!("[{alt}]"),
                    style: Style::default(),
                });
            }
            Inline::Text { text, style } => tokenize_text(&mut pieces, text, *style),
        }
    }
    pieces
}

fn tokenize_text(pieces: &mut Vec<Piece>, text: &str, style: Style) {
    let mut word = String::new();
    for c in text.chars() {
        if c == '\r' {
            continue;
        }
        if c == '\n' {
            flush_word(pieces, &mut word, style);
            pieces.push(Piece::Break);
        } else if c.is_whitespace() {
            flush_word(pieces, &mut word, style);
            match pieces.last_mut() {
                Some(Piece::Text { text, .. }) => text.push(' '),
                _ => pieces.push(Piece::Text {
                    text: " ".to_string(),
                    style,
                }),
            }
        } else if is_wide(c) {
            flush_word(pieces, &mut word, style);
            pieces.push(Piece::Text {
                text: c.to_string(),
                style,
            });
        } else {
            word.push(c);
        }
    }
    flush_word(pieces, &mut word, style);
}

fn flush_word(pieces: &mut Vec<Piece>, word: &mut String, style: Style) {
    if !word.is_empty() {
        pieces.push(Piece::Text {
            text: std::mem::take(word),
            style,
        });
    }
}

/// A laid-out line: styled segments and their summed measured width.
#[derive(Default)]
pub(super) struct Line {
    // (empty piece index, horizontal advance at its start, image)
    pub(super) formulas: Vec<(usize, f32, Arc<FormulaImage>)>,
    pub(super) pieces: Vec<(String, Style)>,
    pub(super) width: f32,
}

impl Line {
    fn new() -> Self {
        Self::default()
    }
}

/// Greedy wrap with a width safety factor; over-wide tokens are hard-split
/// by character so no line can overflow the content box.
pub(super) fn wrap_pieces(
    pieces: &[Piece],
    base: FontSpec,
    available: f32,
    measurer: &mut Measurer,
) -> io::Result<Vec<Line>> {
    let available = available.max(8.0);
    let mut lines: Vec<Line> = Vec::new();
    let mut current = Line::new();
    for piece in pieces {
        match piece {
            Piece::Formula(img) => {
                if !current.pieces.is_empty() && current.width + img.width > available {
                    lines.push(std::mem::take(&mut current));
                }
                current
                    .formulas
                    .push((current.pieces.len(), current.width, img.clone()));
                current.pieces.push((String::new(), Style::default()));
                current.width += img.width;
            }
            Piece::Break => lines.push(std::mem::take(&mut current)),
            Piece::Text { text, style } => {
                let spec = base.with_style(*style);
                let width = measurer.width(text, spec)?;
                if width * WIDTH_SAFETY > available {
                    if !current.pieces.is_empty() {
                        lines.push(std::mem::take(&mut current));
                    }
                    hard_split(
                        text,
                        *style,
                        base,
                        available,
                        measurer,
                        &mut lines,
                        &mut current,
                    )?;
                } else if (current.width + width) * WIDTH_SAFETY <= available
                    || current.pieces.is_empty()
                {
                    current.pieces.push((text.clone(), *style));
                    current.width += width;
                } else {
                    lines.push(std::mem::take(&mut current));
                    current.pieces.push((text.clone(), *style));
                    current.width = width;
                }
            }
        }
    }
    if !current.pieces.is_empty() {
        lines.push(current);
    }
    Ok(lines)
}

fn hard_split(
    text: &str,
    style: Style,
    base: FontSpec,
    available: f32,
    measurer: &mut Measurer,
    lines: &mut Vec<Line>,
    current: &mut Line,
) -> io::Result<()> {
    let spec = base.with_style(style);
    for c in text.chars() {
        let piece = c.to_string();
        let width = measurer.width(&piece, spec)?;
        if !current.pieces.is_empty() && (current.width + width) * WIDTH_SAFETY > available {
            lines.push(std::mem::take(current));
        }
        current.pieces.push((piece, style));
        current.width += width;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapping_respects_width_and_splits_cjk() {
        let mut measurer = Measurer::new(system_fontdb());
        let text = "这是一段很长的中文文本，用来验证折行是否能够在内容宽度之内进行，\
                    并且混合了 English words and punctuation.";
        let inlines = [Inline::Text {
            text: text.to_string(),
            style: Style::default(),
        }];
        let available = 200.0;
        let lines = wrap_pieces(
            &tokenize(&inlines),
            FontSpec::body(),
            available,
            &mut measurer,
        )
        .expect("wrap");
        assert!(lines.len() > 1, "long text must wrap");
        for line in &lines {
            assert!(
                line.width <= available,
                "line width {} exceeds {available}",
                line.width
            );
            assert!(!line.pieces.is_empty());
        }
    }

    #[test]
    fn hard_split_handles_unbreakable_tokens() {
        let mut measurer = Measurer::new(system_fontdb());
        let long_word = "x".repeat(500);
        let inlines = [Inline::Text {
            text: long_word,
            style: Style::default(),
        }];
        let lines =
            wrap_pieces(&tokenize(&inlines), FontSpec::body(), 100.0, &mut measurer).expect("wrap");
        assert!(lines.len() > 1);
        for line in &lines {
            assert!(line.width <= 100.0);
        }
    }
}
