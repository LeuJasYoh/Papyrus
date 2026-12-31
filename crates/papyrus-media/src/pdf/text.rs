use std::collections::HashMap;
use std::io;
use std::sync::Arc;

use papyrus_typeset::{is_cjk_wide, is_no_end, is_no_start};
use resvg::usvg;
use unicode_segmentation::UnicodeSegmentation;

#[cfg(test)]
use super::BODY_SIZE;
use super::native::{
    FontRegistry, PdfFontBinding, PdfVectorGraphic, is_emoji_cluster, measure_text_width,
};
use super::parse::{Inline, Style};
use super::{
    MAX_MEASUREMENTS, MONO_FAMILIES, SANS_FAMILIES, SERIF_FAMILIES, WIDTH_SAFETY, invalid_input,
};

/// Shared system font database, loaded once per process across `vector` and `pdf`.
pub(super) fn system_fontdb() -> Arc<usvg::fontdb::Database> {
    crate::shared_fontdb()
}

/// Concrete font selection for a run of text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FontSpec {
    pub(super) size: f32,
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) mono: bool,
    pub(super) serif: bool,
}

impl FontSpec {
    #[cfg(test)]
    pub(super) fn body() -> Self {
        Self {
            size: BODY_SIZE,
            bold: false,
            italic: false,
            mono: false,
            serif: false,
        }
    }

    pub(super) fn with_style(self, style: Style) -> Self {
        Self {
            size: if style.script.is_some() {
                self.size * 0.72
            } else {
                self.size
            },
            bold: self.bold || style.bold,
            italic: self.italic || style.italic,
            mono: self.mono || style.code,
            serif: self.serif,
        }
    }

    pub(super) fn families(self) -> &'static str {
        if self.mono {
            MONO_FAMILIES
        } else if self.serif {
            SERIF_FAMILIES
        } else {
            SANS_FAMILIES
        }
    }

    fn key_flags(self) -> u8 {
        u8::from(self.bold)
            | (u8::from(self.italic) << 1)
            | (u8::from(self.mono) << 2)
            | (u8::from(self.serif) << 3)
    }
}

/// Measures text width using the exact same `FontRegistry` dynamic fallback and
/// `rustybuzz` OpenType shaping used by native vector PDF emission, falling back
/// to `usvg` ink-bbox measurement only when no embeddable TrueType font is installed.
pub(super) struct Measurer {
    options: usvg::Options<'static>,
    fonts: Option<FontRegistry<'static>>,
    body_families_css: String,
    mono_families_css: String,
    cache: HashMap<(String, u32, u8), f32>,
    mid_cache: HashMap<(u32, u8), f32>,
    parses: usize,
}

impl Measurer {
    pub(super) fn new(fontdb: Arc<usvg::fontdb::Database>) -> Self {
        Self::new_with_binding(
            fontdb,
            PdfFontBinding::default(),
            "Microsoft YaHei",
            SANS_FAMILIES,
            MONO_FAMILIES,
        )
    }

    pub(super) fn new_with_binding(
        fontdb: Arc<usvg::fontdb::Database>,
        binding: PdfFontBinding,
        default_family: &str,
        body_families_css: &str,
        mono_families_css: &str,
    ) -> Self {
        let fonts = FontRegistry::new_owned_with_binding(Arc::clone(&fontdb), binding);
        let options = usvg::Options {
            fontdb,
            font_family: if default_family.trim().is_empty() {
                "Microsoft YaHei".to_owned()
            } else {
                default_family.to_owned()
            },
            ..usvg::Options::default()
        };
        Self {
            options,
            fonts,
            body_families_css: body_families_css.to_owned(),
            mono_families_css: mono_families_css.to_owned(),
            cache: HashMap::new(),
            mid_cache: HashMap::new(),
            parses: 0,
        }
    }

    fn families_for(&self, spec: FontSpec) -> &str {
        if spec.mono {
            if !self.mono_families_css.is_empty() {
                &self.mono_families_css
            } else {
                spec.families()
            }
        } else if !self.body_families_css.is_empty() {
            &self.body_families_css
        } else {
            spec.families()
        }
    }

    /// Measure the exact optical midpoint above the baseline `(ink_ascent - ink_descent) / 2`
    /// for `spec` by shaping a representative CJK + Latin cap probe through `usvg`.
    /// Placing `baseline = center_y + optical_mid` centers rendered text ink symmetrically
    /// inside a box regardless of font family, weight, or line-height leading.
    pub(super) fn optical_mid_above_baseline(&mut self, spec: FontSpec) -> io::Result<f32> {
        let key = (spec.size.to_bits(), spec.key_flags());
        if let Some(&mid) = self.mid_cache.get(&key) {
            return Ok(mid);
        }
        if self.parses >= MAX_MEASUREMENTS {
            return Err(invalid_input("text measurement budget exceeded"));
        }
        self.parses += 1;
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1000\" height=\"200\">\
             <text x=\"0\" y=\"100\" font-family=\"{}\" font-size=\"{}\" font-weight=\"{}\" \
             font-style=\"{}\" xml:space=\"preserve\">中文Hg</text></svg>",
            self.families_for(spec),
            spec.size,
            if spec.bold { "bold" } else { "normal" },
            if spec.italic { "italic" } else { "normal" },
        );
        let mid = match usvg::Tree::from_str(&svg, &self.options) {
            Ok(tree) if !tree.root().children().is_empty() => {
                let bbox = tree.root().abs_bounding_box();
                let ink_ascent = (100.0 - bbox.top()).max(0.0);
                let ink_descent = (bbox.bottom() - 100.0).max(0.0);
                if ink_ascent > 0.0 {
                    (ink_ascent - ink_descent) * 0.5
                } else {
                    spec.size * 0.34
                }
            }
            _ => spec.size * 0.34,
        };
        self.mid_cache.insert(key, mid);
        Ok(mid)
    }

    pub(super) fn options(&self) -> &usvg::Options<'static> {
        &self.options
    }

    pub(super) fn has_fonts(&self) -> bool {
        self.fonts.is_some()
    }

    pub(super) fn take_font_registry(&mut self) -> Option<FontRegistry<'static>> {
        self.fonts.take()
    }

    pub(super) fn width(&mut self, text: &str, spec: FontSpec) -> io::Result<f32> {
        if text.is_empty() {
            return Ok(0.0);
        }
        if text
            .chars()
            .all(|c| matches!(c, '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}'))
        {
            return Ok(0.0);
        }

        // Primary path: unified `FontRegistry` + `rustybuzz` shaping matches native PDF
        // advances identically (including dynamic emoji / Ext-B / Indic / Arabic fallback).
        if let Some(fonts) = self.fonts.as_mut() {
            let key = (text.to_string(), spec.size.to_bits(), spec.key_flags());
            if let Some(&width) = self.cache.get(&key) {
                return Ok(width);
            }
            if self.parses >= MAX_MEASUREMENTS {
                return Err(invalid_input("text measurement budget exceeded"));
            }
            self.parses += 1;
            let width = measure_text_width(fonts, text, spec);
            self.cache.insert(key, width);
            return Ok(width);
        }

        // Fallback path if no embeddable TrueType font is available on host.
        let space_adv = if spec.mono {
            spec.size * 0.55
        } else {
            spec.size * 0.30
        };
        if text.contains('\t') {
            let mut total = 0.0f32;
            for (idx, part) in text.split('\t').enumerate() {
                if idx > 0 {
                    total += space_adv * 4.0;
                }
                if !part.is_empty() {
                    total += self.width(part, spec)?;
                }
            }
            return Ok(total);
        }
        let leading_spaces = text
            .chars()
            .take_while(|&c| c == ' ' || c == '\u{00A0}')
            .count();
        let trimmed = text.trim_matches([' ', '\u{00A0}']);
        let trailing_spaces = if trimmed.is_empty() {
            0
        } else {
            text.chars()
                .rev()
                .take_while(|&c| c == ' ' || c == '\u{00A0}')
                .count()
        };
        let edge_space_w = (leading_spaces + trailing_spaces) as f32 * space_adv;
        if trimmed.is_empty() {
            return Ok(edge_space_w);
        }

        let key = (trimmed.to_string(), spec.size.to_bits(), spec.key_flags());
        if let Some(&width) = self.cache.get(&key) {
            return Ok(width + edge_space_w);
        }
        if self.parses >= MAX_MEASUREMENTS {
            return Err(invalid_input("text measurement budget exceeded"));
        }
        self.parses += 1;
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100000\" height=\"200\">\
             <text x=\"0\" y=\"100\" font-family=\"{}\" font-size=\"{}\" font-weight=\"{}\" \
             font-style=\"{}\" xml:space=\"preserve\">{}</text></svg>",
            self.families_for(spec),
            spec.size,
            if spec.bold { "bold" } else { "normal" },
            if spec.italic { "italic" } else { "normal" },
            escape_xml(trimmed),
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
            estimate_width(trimmed, spec.size, spec.mono)
        };
        self.cache.insert(key, width);
        Ok(width + edge_space_w)
    }
}

/// Conservative fallback advance estimate used when shaping yields nothing.
fn estimate_width(text: &str, size: f32, mono: bool) -> f32 {
    text.chars()
        .map(|c| {
            if is_cjk_wide(c) {
                size
            } else if c == ' ' {
                if mono { size * 0.55 } else { size * 0.30 }
            } else {
                size * 0.55
            }
        })
        .sum()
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
// Unified CJK Kinsoku Tokenization & Wrapping
// ---------------------------------------------------------------------------

/// A wrappable piece: styled text, inline formula (native vector or PNG), or forced break.
pub(super) struct FormulaImage {
    pub(super) png: String,
    pub(super) png_bytes: Arc<Vec<u8>>,
    pub(super) vector: Option<Arc<PdfVectorGraphic>>,
    pub(super) width: f32,
    pub(super) height: f32,
}

pub(super) enum Piece {
    Formula(Arc<FormulaImage>),
    Text { text: String, style: Style },
    Break,
}

/// Split inlines into wrap tokens honoring `papyrus-typeset` CJK kinsoku rules:
/// - Opening punctuation (`is_no_end`) stays glued to the following token.
/// - Closing punctuation (`is_no_start`) stays glued to the preceding token.
/// - CJK ideographs break cleanly between characters; Latin words, numbers,
///   units, color codes, and hyphenated tokens remain cohesive.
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

fn is_breakable_emoji_grapheme(g: &str) -> bool {
    if is_emoji_cluster(g) {
        return true;
    }
    let Some(first) = g.chars().next() else {
        return false;
    };
    let u = first as u32;
    g.contains('\u{FE0E}') || (0x2600..=0x27BF).contains(&u)
}

fn tokenize_text(pieces: &mut Vec<Piece>, text: &str, style: Style) {
    let mut word = String::new();
    for g in text.graphemes(true) {
        if g == "\r" {
            continue;
        }
        if g == "\n" || g == "\r\n" {
            flush_word(pieces, &mut word, style);
            pieces.push(Piece::Break);
        } else if g == " " {
            flush_word(pieces, &mut word, style);
            match pieces.last_mut() {
                Some(Piece::Text {
                    text: last,
                    style: last_style,
                }) if *last_style == style && !last.ends_with('\t') => last.push(' '),
                _ => pieces.push(Piece::Text {
                    text: " ".to_string(),
                    style,
                }),
            }
        } else if g == "\t" {
            flush_word(pieces, &mut word, style);
            pieces.push(Piece::Text {
                text: "\t".to_string(),
                style,
            });
        } else if g.chars().count() == 1 {
            let c = g.chars().next().unwrap();
            if is_cjk_wide(c)
                || is_breakable_emoji_grapheme(g)
                || (is_no_end(c) && !matches!(c, '"' | '\''))
                || (is_no_start(c) && !matches!(c, '"' | '\'' | '.' | ':' | '-'))
            {
                flush_word(pieces, &mut word, style);
                pieces.push(Piece::Text {
                    text: g.to_string(),
                    style,
                });
            } else {
                // Preserves NBSP (U+00A0), ZWSP (U+200B), and word characters verbatim.
                word.push_str(g);
            }
        } else if is_breakable_emoji_grapheme(g) {
            // Keep multi-scalar emoji clusters (ZWJ, skin-tone, flag, VS, keycap)
            // intact as standalone indivisible grapheme tokens so narrow columns wrap
            // between clusters without ever splitting inside a cluster.
            flush_word(pieces, &mut word, style);
            pieces.push(Piece::Text {
                text: g.to_string(),
                style,
            });
        } else {
            // Combining-mark graphemes (e.g. `e\u{301}`, `a\u{308}\u{301}`) stay attached to the word.
            word.push_str(g);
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

/// Returns `true` when `piece` cannot start a new line (closing punctuation per
/// `papyrus_typeset::is_no_start`, or pure whitespace).
fn piece_forbids_break_before(piece: &Piece) -> bool {
    match piece {
        Piece::Text { text, .. } => {
            let trimmed = text.trim_end_matches(' ');
            if trimmed.is_empty() {
                return true;
            }
            let first = trimmed.chars().next().unwrap();
            // Do not treat ASCII straight quotes as unconditional no-start when starting a quoted word.
            !matches!(first, '"' | '\'') && is_no_start(first)
        }
        Piece::Formula(_) | Piece::Break => false,
    }
}

/// Returns `true` when `piece` cannot end a line (opening punctuation per
/// `papyrus_typeset::is_no_end`).
fn piece_forbids_break_after(piece: &Piece) -> bool {
    match piece {
        Piece::Text { text, .. } => {
            let trimmed = text.trim_end_matches(' ');
            let Some(last) = trimmed.chars().next_back() else {
                return false;
            };
            !matches!(last, '"' | '\'') && is_no_end(last)
        }
        Piece::Formula(_) | Piece::Break => false,
    }
}

/// Group pieces into contiguous indivisible clusters that respect CJK kinsoku
/// (`is_no_start` / `is_no_end`) even across inline style boundaries (e.g.
/// `**加粗**。` or `` `code`） ``) and keep short parenthetical Latin phrases
/// (`（Segoe UI）`, `(100%)`) intact whenever reasonable.
fn group_kinsoku_clusters(pieces: &[Piece]) -> Vec<std::ops::Range<usize>> {
    let mut clusters: Vec<std::ops::Range<usize>> = Vec::new();
    let n = pieces.len();
    let mut i = 0usize;
    while i < n {
        if matches!(pieces[i], Piece::Break) {
            clusters.push(i..i + 1);
            i += 1;
            continue;
        }
        let start = i;
        let mut end = i + 1;
        while end < n && !matches!(pieces[end], Piece::Break) {
            if piece_forbids_break_after(&pieces[end - 1])
                || piece_forbids_break_before(&pieces[end])
            {
                end += 1;
                continue;
            }
            // Keep short parenthetical ASCII/Latin expressions like `（Segoe UI）` or `(A4)` cohesive
            // as one cluster if their total character length is modest (<= 16 chars) and no slash/comma inside.
            if is_open_paren_piece(&pieces[start])
                && let Some(close_end) = find_short_paren_close(pieces, start)
                && end < close_end
            {
                end = close_end;
                continue;
            }
            break;
        }
        clusters.push(start..end);
        i = end;
    }
    clusters
}

fn is_open_paren_piece(piece: &Piece) -> bool {
    matches!(piece, Piece::Text { text, .. } if matches!(text.trim(), "（" | "("))
}

fn find_short_paren_close(pieces: &[Piece], start: usize) -> Option<usize> {
    let mut chars = 0usize;
    for (idx, p) in pieces.iter().enumerate().skip(start + 1) {
        match p {
            Piece::Break | Piece::Formula(_) => return None,
            Piece::Text { text, .. } => {
                if text.contains('/') || text.contains('、') || text.contains('，') {
                    return None;
                }
                chars += text.chars().count();
                if chars > 18 {
                    return None;
                }
                let trimmed = text.trim_end_matches(' ');
                if trimmed.ends_with('）') || trimmed.ends_with(')') {
                    return Some(idx + 1);
                }
            }
        }
    }
    None
}

/// A laid-out line: styled segments and their summed measured width.
#[derive(Default, Clone)]
pub(super) struct Line {
    // (empty piece index, horizontal advance at its start, image)
    pub(super) formulas: Vec<(usize, f32, Arc<FormulaImage>)>,
    pub(super) pieces: Vec<(String, Style)>,
    pub(super) width: f32,
    /// Paragraph-level UAX #9 base direction inherited by every wrapped visual
    /// line of the same paragraph (`Some(true)` = RTL, `Some(false)` = LTR).
    pub(super) bidi_rtl: Option<bool>,
}

impl Line {
    fn new() -> Self {
        Self::default()
    }

    /// Approximate display grapheme count of non-whitespace content on this line.
    fn content_char_count(&self) -> usize {
        self.pieces
            .iter()
            .map(|(s, _)| {
                s.graphemes(true)
                    .filter(|g| !g.chars().all(char::is_whitespace))
                    .count()
            })
            .sum::<usize>()
            + self.formulas.len() * 3
    }

    fn is_empty_content(&self) -> bool {
        self.pieces.is_empty() && self.formulas.is_empty()
    }
}

/// Greedy wrap with unified CJK kinsoku rules and width safety factor; over-wide
/// tokens are hard-split by character so no line can overflow the content box.
pub(super) fn wrap_pieces(
    pieces: &[Piece],
    base: FontSpec,
    available: f32,
    measurer: &mut Measurer,
) -> io::Result<Vec<Line>> {
    wrap_pieces_inner(pieces, base, available, measurer, !base.mono)
}

/// Wrap code lines while preserving leading indentation spaces verbatim.
pub(super) fn wrap_code_pieces(
    pieces: &[Piece],
    base: FontSpec,
    available: f32,
    measurer: &mut Measurer,
) -> io::Result<Vec<Line>> {
    wrap_pieces_inner(pieces, base, available, measurer, false)
}

fn measure_piece(piece: &Piece, base: FontSpec, measurer: &mut Measurer) -> io::Result<f32> {
    match piece {
        Piece::Formula(img) => Ok(img.width),
        Piece::Text { text, style } => measurer.width(text, base.with_style(*style)),
        Piece::Break => Ok(0.0),
    }
}

fn wrap_pieces_inner(
    pieces: &[Piece],
    base: FontSpec,
    available: f32,
    measurer: &mut Measurer,
    prose_mode: bool,
) -> io::Result<Vec<Line>> {
    let available = available.max(8.0);
    let clusters = if prose_mode {
        group_kinsoku_clusters(pieces)
    } else {
        (0..pieces.len()).map(|i| i..i + 1).collect()
    };

    let mut lines: Vec<Line> = Vec::new();
    let mut current = Line::new();

    for cluster in clusters {
        if cluster.len() == 1 && matches!(pieces[cluster.start], Piece::Break) {
            lines.push(std::mem::take(&mut current));
            continue;
        }
        // Measure total width of the indivisible cluster.
        let mut cluster_w = 0.0f32;
        for idx in cluster.clone() {
            cluster_w += measure_piece(&pieces[idx], base, measurer)?;
        }

        // Measure cluster width excluding trailing spaces (trailing spaces may hang at EOL).
        let trimmed_cluster_w = if prose_mode {
            measure_cluster_trimmed(&pieces[cluster.clone()], base, measurer)?
        } else {
            cluster_w
        };

        if trimmed_cluster_w * WIDTH_SAFETY > available {
            if !current.is_empty_content() {
                lines.push(std::mem::take(&mut current));
            }
            // Cluster itself is wider than a full line -> fall back piece-by-piece with hard_split.
            for idx in cluster {
                append_piece_with_hard_split(
                    &pieces[idx],
                    base,
                    available,
                    measurer,
                    &mut lines,
                    &mut current,
                    prose_mode,
                )?;
            }
        } else if (current.width + trimmed_cluster_w) * WIDTH_SAFETY <= available
            || current.is_empty_content()
        {
            append_cluster_to_line(&pieces[cluster], base, measurer, &mut current, prose_mode)?;
        } else {
            trim_line_trailing_space(&mut current, base, measurer)?;
            lines.push(std::mem::take(&mut current));
            append_cluster_to_line(&pieces[cluster], base, measurer, &mut current, prose_mode)?;
        }
    }
    if !current.is_empty_content() {
        if prose_mode {
            trim_line_trailing_space(&mut current, base, measurer)?;
        }
        lines.push(current);
    }

    if prose_mode {
        rebalance_widow_tail(&mut lines, base, available, measurer)?;
    }

    // Preserve UAX #9 paragraph base direction across all wrapped visual lines so
    // an LTR paragraph wrapping onto an inline RTL word does not invert that line.
    let mut para_text = String::new();
    for piece in pieces {
        if let Piece::Text { text, .. } = piece {
            para_text.push_str(text);
        }
    }
    let para_bidi_rtl = unicode_bidi::BidiInfo::new(&para_text, None)
        .paragraphs
        .first()
        .map(|p| p.level.is_rtl());
    for line in &mut lines {
        line.bidi_rtl = para_bidi_rtl;
    }

    Ok(lines)
}

fn measure_cluster_trimmed(
    cluster: &[Piece],
    base: FontSpec,
    measurer: &mut Measurer,
) -> io::Result<f32> {
    let mut total = 0.0f32;
    for (idx, p) in cluster.iter().enumerate() {
        let is_last = idx + 1 == cluster.len();
        match p {
            Piece::Formula(img) => total += img.width,
            Piece::Text { text, style } => {
                let s = if is_last {
                    text.trim_end_matches(' ')
                } else {
                    text.as_str()
                };
                total += measurer.width(s, base.with_style(*style))?;
            }
            Piece::Break => {}
        }
    }
    Ok(total)
}

fn append_cluster_to_line(
    cluster: &[Piece],
    base: FontSpec,
    measurer: &mut Measurer,
    line: &mut Line,
    prose_mode: bool,
) -> io::Result<()> {
    for p in cluster {
        match p {
            Piece::Formula(img) => {
                line.formulas
                    .push((line.pieces.len(), line.width, img.clone()));
                line.pieces.push((String::new(), Style::default()));
                line.width += img.width;
            }
            Piece::Text { text, style } => {
                let text_slice = if prose_mode && line.is_empty_content() {
                    text.trim_start_matches(' ')
                } else {
                    text.as_str()
                };
                if text_slice.is_empty() {
                    continue;
                }
                let w = measurer.width(text_slice, base.with_style(*style))?;
                line.pieces.push((text_slice.to_string(), *style));
                line.width += w;
            }
            Piece::Break => {}
        }
    }
    Ok(())
}

fn trim_line_trailing_space(
    line: &mut Line,
    base: FontSpec,
    measurer: &mut Measurer,
) -> io::Result<()> {
    while let Some((last_text, style)) = line.pieces.last_mut() {
        if last_text.is_empty() {
            // Formula placeholder slot.
            break;
        }
        let trimmed = last_text.trim_end_matches(' ');
        if trimmed.len() == last_text.len() {
            break;
        }
        let removed_w = measurer.width(last_text, base.with_style(*style))?
            - measurer.width(trimmed, base.with_style(*style))?;
        last_text.truncate(trimmed.len());
        line.width = (line.width - removed_w).max(0.0);
        if last_text.is_empty() {
            line.pieces.pop();
        } else {
            break;
        }
    }
    Ok(())
}

fn append_piece_with_hard_split(
    piece: &Piece,
    base: FontSpec,
    available: f32,
    measurer: &mut Measurer,
    lines: &mut Vec<Line>,
    current: &mut Line,
    prose_mode: bool,
) -> io::Result<()> {
    match piece {
        Piece::Formula(img) => {
            if !current.is_empty_content() && (current.width + img.width) * WIDTH_SAFETY > available
            {
                lines.push(std::mem::take(current));
            }
            current
                .formulas
                .push((current.pieces.len(), current.width, img.clone()));
            current.pieces.push((String::new(), Style::default()));
            current.width += img.width;
            Ok(())
        }
        Piece::Break => {
            lines.push(std::mem::take(current));
            Ok(())
        }
        Piece::Text { text, style } => {
            let text_slice = if prose_mode && current.is_empty_content() {
                text.trim_start_matches(' ')
            } else {
                text.as_str()
            };
            if text_slice.is_empty() {
                return Ok(());
            }
            let spec = base.with_style(*style);
            let width = measurer.width(text_slice, spec)?;
            if width * WIDTH_SAFETY <= available {
                if !current.is_empty_content() && (current.width + width) * WIDTH_SAFETY > available
                {
                    if prose_mode {
                        trim_line_trailing_space(current, base, measurer)?;
                    }
                    lines.push(std::mem::take(current));
                }
                current.pieces.push((text_slice.to_string(), *style));
                current.width += width;
                Ok(())
            } else {
                hard_split(
                    text_slice, *style, base, available, measurer, lines, current,
                )
            }
        }
    }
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
    for g in text.graphemes(true) {
        let piece = g.to_string();
        let width = measurer.width(&piece, spec)?;
        let forbid_start = g
            .chars()
            .next()
            .is_some_and(|c| !matches!(c, '"' | '\'') && is_no_start(c));
        if !current.is_empty_content()
            && !forbid_start
            && (current.width + width) * WIDTH_SAFETY > available
        {
            lines.push(std::mem::take(current));
        }
        current.pieces.push((piece, style));
        current.width += width;
    }
    Ok(())
}

/// Prevent a prose paragraph from ending with a lonely 1–2 character/punctuation
/// stub on its final line by pulling one clean trailing piece down from the
/// penultimate line when both lines remain legally broken and within `available`.
fn rebalance_widow_tail(
    lines: &mut [Line],
    base: FontSpec,
    available: f32,
    measurer: &mut Measurer,
) -> io::Result<()> {
    let len = lines.len();
    if len < 2 {
        return Ok(());
    }
    let last_chars = lines[len - 1].content_char_count();
    if last_chars == 0 || last_chars > 2 || !lines[len - 1].formulas.is_empty() {
        return Ok(());
    }
    let prev = &lines[len - 2];
    let min_safe_idx = prev
        .formulas
        .iter()
        .map(|(idx, _, _)| idx + 1)
        .max()
        .unwrap_or(1);
    if prev.pieces.len() < 4 || prev.content_char_count() < 6 || prev.pieces.len() <= min_safe_idx {
        return Ok(());
    }
    // Find the last index in `prev.pieces` we can cleanly detach without leaving
    // an `is_no_end` char at the end of `prev`, starting `last` with `is_no_start`,
    // or crossing an inline formula index.
    let mut split_at = prev.pieces.len() - 1;
    while split_at > min_safe_idx {
        let moving_first = prev.pieces[split_at].0.chars().next();
        let stayed_last = prev.pieces[split_at - 1]
            .0
            .trim_end_matches(' ')
            .chars()
            .next_back();
        let bad_start = moving_first.is_some_and(|c| !matches!(c, '"' | '\'') && is_no_start(c));
        let bad_end = stayed_last.is_some_and(|c| !matches!(c, '"' | '\'') && is_no_end(c));
        if !bad_start && !bad_end {
            break;
        }
        split_at -= 1;
    }
    if split_at <= min_safe_idx || prev.pieces.len() - split_at > 3 {
        return Ok(());
    }
    let mut moved_w = 0.0f32;
    for (t, st) in &prev.pieces[split_at..] {
        moved_w += measurer.width(t, base.with_style(*st))?;
    }
    if (moved_w + lines[len - 1].width) * WIDTH_SAFETY > available {
        return Ok(());
    }
    let moved: Vec<(String, Style)> = lines[len - 2].pieces.drain(split_at..).collect();
    lines[len - 2].width = (lines[len - 2].width - moved_w).max(0.0);
    trim_line_trailing_space(&mut lines[len - 2], base, measurer)?;
    let mut new_last_pieces = moved;
    new_last_pieces.append(&mut lines[len - 1].pieces);
    lines[len - 1].pieces = new_last_pieces;
    lines[len - 1].width += moved_w;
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
        // Verify CJK kinsoku: no wrapped line starts with closing punctuation or ends with opening punctuation.
        for line in &lines[1..] {
            let line_str: String = line.pieces.iter().map(|(s, _)| s.as_str()).collect();
            if let Some(first) = line_str.trim_start().chars().next() {
                assert!(
                    !is_no_start(first),
                    "kinsoku violation: line starts with '{first}' in {line_str:?}"
                );
            }
        }
        for line in &lines[..lines.len() - 1] {
            let line_str: String = line.pieces.iter().map(|(s, _)| s.as_str()).collect();
            if let Some(last) = line_str.trim_end().chars().next_back() {
                assert!(
                    !is_no_end(last),
                    "kinsoku violation: line ends with '{last}' in {line_str:?}"
                );
            }
        }
    }

    #[test]
    fn kinsoku_prevents_orphan_closing_paren_and_colon_in_mixed_text() {
        let mut measurer = Measurer::new(system_fontdb());
        let samples = [
            "现代无衬线（Segoe UI）",
            "书卷衬线（思源宋体 / Times）",
            "（即时预览中会收纳为安静的宏提示条，导出时自动隐藏，不干扰正文阅读）：",
            "以下多语言代码段用于验证编辑器、含样式 HTML、PDF 与 Pandoc 导出的语法高亮与别名映射：",
            "查找分布在相邻两行的“跨行”和“搜索”。",
        ];
        for text in samples {
            let inlines = [Inline::Text {
                text: text.to_string(),
                style: Style::default(),
            }];
            for width in [85.0, 100.0, 115.0, 140.0, 220.0, 440.0] {
                let lines =
                    wrap_pieces(&tokenize(&inlines), FontSpec::body(), width, &mut measurer)
                        .expect("wrap");
                for line in &lines[1..] {
                    let s: String = line.pieces.iter().map(|(t, _)| t.as_str()).collect();
                    if let Some(first) = s.trim_start().chars().next() {
                        assert!(
                            !is_no_start(first),
                            "width={width} line started with forbidden '{first}' in {s:?} (input={text:?})"
                        );
                    }
                }
                for line in &lines[..lines.len().saturating_sub(1)] {
                    let s: String = line.pieces.iter().map(|(t, _)| t.as_str()).collect();
                    if let Some(last) = s.trim_end().chars().next_back() {
                        assert!(
                            !is_no_end(last),
                            "width={width} line ended with forbidden '{last}' in {s:?} (input={text:?})"
                        );
                    }
                }
            }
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

    #[test]
    fn narrow_column_wrap_never_splits_combining_emoji_or_collapses_nbsp_tab() {
        let mut measurer = Measurer::new(system_fontdb());
        let text = "e\u{0301}a\u{0308}\u{0301}👨\u{200D}👩\u{200D}👧\u{200D}👦👍🏽🇨🇳✈\u{FE0E}✈\u{FE0F}1\u{FE0F}\u{20E3}X\u{00A0}Y\tZ";
        let expected_clusters: Vec<&str> = text.graphemes(true).collect();
        let inlines = [Inline::Text {
            text: text.to_string(),
            style: Style::default(),
        }];
        for avail in [8.0, 14.0, 24.0, 48.0] {
            let lines = wrap_pieces(&tokenize(&inlines), FontSpec::body(), avail, &mut measurer)
                .expect("narrow wrap");
            assert!(lines.len() >= 2, "must wrap at avail={avail}");
            let mut got_clusters: Vec<String> = Vec::new();
            for line in &lines {
                let s: String = line.pieces.iter().map(|(t, _)| t.as_str()).collect();
                // Verify each wrapped line starts and ends on whole grapheme cluster boundaries
                // (never slicing inside combining marks, ZWJ, skin-tone, flags, VS, or keycaps).
                for g in s.graphemes(true) {
                    got_clusters.push(g.to_owned());
                }
            }
            let got_refs: Vec<&str> = got_clusters.iter().map(String::as_str).collect();
            assert_eq!(
                got_refs, expected_clusters,
                "narrow wrap at avail={avail} altered or split grapheme clusters"
            );
        }
    }
}
