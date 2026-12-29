//! Native CJK wrapping, column sizing and math layout.
//! The editor supplies shaped advances and handles margins and scrolling.

pub mod highlight;
pub mod math;
use std::ops::Range;

use unicode_linebreak::{BreakOpportunity, linebreaks};
use unicode_segmentation::UnicodeSegmentation;

/// Partition a paragraph into contiguous UTF-8 byte ranges, including
/// one empty range for empty input. Width is the difference between
/// nondecreasing shaped advances at two byte offsets. Trailing spaces
/// and tabs remain in the range but do not contribute to its width.
///
/// Prefer UAX #14 opportunities. Emergency breaks preserve grapheme clusters,
/// punctuation constraints and indivisible atoms (non-overlapping ranges
/// aligned to character boundaries). An oversized atom may overflow alone.
pub fn wrap(
    text: &str,
    width: f32,
    atoms: &[Range<usize>],
    x: impl Fn(usize) -> f32,
) -> Vec<Range<usize>> {
    if text.is_empty() {
        return std::iter::once(0..0).collect();
    }
    // Treat invalid widths as zero and positive infinity as unbounded.
    let width = if width.is_nan() || width < 0.0 {
        0.0
    } else {
        width
    };

    // Sorted grapheme boundaries including the end of the paragraph.
    let mut bounds: Vec<usize> = text.grapheme_indices(true).map(|(i, _)| i).collect();
    bounds.push(text.len());

    // Clip atoms, remove empty ranges and sort by start.
    let mut atoms: Vec<Range<usize>> = atoms
        .iter()
        .map(|a| a.start.min(text.len())..a.end.min(text.len()))
        .filter(|a| a.start < a.end)
        .collect();
    atoms.sort_by_key(|a| a.start);

    // Only allow UAX #14 breaks at grapheme boundaries outside atoms.
    let legal = |i: usize| {
        i == text.len()
            || (text[i..].chars().next().is_none_or(|c| !is_no_start(c))
                && text[..i].chars().next_back().is_none_or(|c| !is_no_end(c)))
    };
    let mut opps: Vec<(usize, bool)> = Vec::new();
    for (off, kind) in linebreaks(text) {
        if off == 0 || off > text.len() {
            continue;
        }
        if inside_atom(&atoms, off) {
            continue;
        }
        if bounds.binary_search(&off).is_err() {
            continue;
        }
        let mandatory = matches!(kind, BreakOpportunity::Mandatory);
        if !mandatory && !legal(off) {
            continue;
        }
        if let Some(last) = opps.last_mut()
            && last.0 == off
        {
            last.1 |= mandatory;
            continue;
        }
        opps.push((off, mandatory));
    }
    // Always terminate the paragraph with a mandatory break.
    if opps.last().is_none_or(|&(o, _)| o != text.len()) {
        opps.push((text.len(), true));
    }

    // Handle oversized words and clusters.
    // Emergency breaks still respect clusters and punctuation. If even
    // the first legal unit overflows, give it a line of its own.
    let emergency = |start: usize| {
        let mut last = None;
        for &g in &bounds[bounds.partition_point(|&b| b <= start)..] {
            if inside_atom(&atoms, g) || !legal(g) {
                continue;
            }
            if x(g) - x(start) > width {
                return last.unwrap_or(g);
            }
            last = Some(g);
        }
        last.unwrap_or(text.len())
    };
    let mut lines: Vec<Range<usize>> = Vec::new();
    let mut start = 0usize;
    while start < text.len() {
        let first = opps.partition_point(|&(o, _)| o <= start);
        let mut best: Option<usize> = None; // last optional break that fits
        let mut end: Option<usize> = None;
        for &(off, mandatory) in &opps[first..] {
            let measured = trim_trailing_spaces(text, start, off);
            let w = x(measured) - x(start);
            if mandatory {
                // If a mandatory break overflows, use an earlier opportunity.
                end = if w <= width { Some(off) } else { best };
                break;
            }
            if w <= width {
                best = Some(off);
            } else {
                // Monotonic advances rule out all later breaks.
                end = best;
                break;
            }
        }
        let end = end.or(best).unwrap_or_else(|| emergency(start));
        lines.push(start..end);
        start = end;
    }
    lines
}

/// Start at each column's minimum and distribute spare width equally
/// among columns below their natural size. Never stretch past natural
/// widths or shrink below minima. The caller handles any overflow.
///
/// The two input slices must have equal length. Negative and non-finite
/// measurements count as zero.
pub fn columns(natural: &[f32], minimum: &[f32], available: f32) -> Vec<f32> {
    assert_eq!(
        natural.len(),
        minimum.len(),
        "natural 与 minimum 的列数必须一致"
    );
    let n = natural.len();
    let mut widths: Vec<f32> = minimum
        .iter()
        .map(|&m| if m.is_finite() { m.max(0.0) } else { 0.0 })
        .collect();
    if n == 0 {
        return widths;
    }
    let total_min: f32 = widths.iter().sum();
    let mut remaining = if available.is_finite() {
        available - total_min
    } else {
        0.0
    };
    if remaining <= 0.0 {
        // Keep minimum widths and let the caller handle overflow.
        return widths;
    }

    // Remaining capacity up to natural width.
    let mut headroom: Vec<f32> = natural
        .iter()
        .zip(&widths)
        .map(|(&nat, &min)| {
            let nat = if nat.is_finite() { nat } else { min };
            (nat - min).max(0.0)
        })
        .collect();
    let mut active: Vec<usize> = (0..n).filter(|&i| headroom[i] > 0.0).collect();

    const EPS: f32 = 1e-4;
    while remaining > EPS && !active.is_empty() {
        let share = remaining / active.len() as f32;
        let mut used = 0.0f32;
        let mut capped_any = false;
        for &i in &active {
            if headroom[i] <= share {
                widths[i] += headroom[i];
                used += headroom[i];
                headroom[i] = 0.0;
                capped_any = true;
            }
        }
        if capped_any {
            // Redistribute the shares of saturated columns.
            remaining -= used;
            active.retain(|&i| headroom[i] > 0.0);
        } else {
            for &i in &active {
                widths[i] += share;
                headroom[i] -= share;
            }
            remaining = 0.0;
        }
    }
    widths
}

/// Test whether b lies strictly inside an atom.
fn inside_atom(atoms: &[Range<usize>], b: usize) -> bool {
    atoms.iter().any(|a| a.start < b && b < a.end)
}

/// Exclude trailing whitespace from measurement only.
fn trim_trailing_spaces(text: &str, start: usize, end: usize) -> usize {
    let mut e = end;
    while e > start {
        match text[..e].chars().next_back() {
            Some(c @ (' ' | '\t')) => e -= c.len_utf8(),
            _ => break,
        }
    }
    e
}

/// Full-width CJK ideograph / punctuation check shared across editor and PDF exporters.
pub fn is_cjk_wide(c: char) -> bool {
    let u = c as u32;
    (0x2E80..=0x9FFF).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
        || (0xFE30..=0xFE4F).contains(&u)
        || (0x3000..=0x30FF).contains(&u)
        || (0xFF00..=0xFFEF).contains(&u)
        || (0x20000..=0x2FA1F).contains(&u)
}

/// Allocate table column widths using natural widths, readable minima, and
/// content wrapping weights so short columns never waste dead whitespace while
/// prose columns starve and wrap excessively.
///
/// All input slices must have equal length. Non-finite or negative values clamp to zero.
pub fn optimize_table_columns(
    natural: &[f32],
    minimum: &[f32],
    weights: &[f32],
    available: f32,
) -> Vec<f32> {
    assert_eq!(
        natural.len(),
        minimum.len(),
        "natural 与 minimum 的列数必须一致"
    );
    assert_eq!(
        natural.len(),
        weights.len(),
        "natural 与 weights 的列数必须一致"
    );
    let n = natural.len();
    if n == 0 {
        return Vec::new();
    }
    let avail = if available.is_finite() {
        available.max(0.0)
    } else {
        0.0
    };
    let nat: Vec<f32> = natural
        .iter()
        .map(|&v| if v.is_finite() { v.max(0.0) } else { 0.0 })
        .collect();
    let mut floor: Vec<f32> = minimum
        .iter()
        .zip(&nat)
        .map(|(&m, &nv)| {
            let m = if m.is_finite() { m.max(0.0) } else { 0.0 };
            m.min(nv.max(m.min(24.0)))
        })
        .collect();
    let sum_nat: f32 = nat.iter().sum();
    if sum_nat <= avail {
        // Every column fits cleanly on one line. If the table already occupies
        // most of the printable width, gently expand to align cleanly with margins.
        if sum_nat > 0.0 && sum_nat >= avail * 0.72 {
            let extra = avail - sum_nat;
            return nat.iter().map(|&v| v + extra * (v / sum_nat)).collect();
        }
        return nat;
    }

    let sum_floor: f32 = floor.iter().sum();
    if sum_floor >= avail && sum_floor > 0.0 {
        let scale = avail / sum_floor;
        for w in &mut floor {
            *w *= scale;
        }
        return floor;
    }

    let mut widths = floor;
    let mut remaining = avail - sum_floor;
    let mut headroom: Vec<f32> = nat
        .iter()
        .zip(&widths)
        .map(|(&nv, &fv)| (nv - fv).max(0.0))
        .collect();
    let w_norm: Vec<f32> = weights
        .iter()
        .zip(&headroom)
        .map(|(&wt, &hr)| {
            let base = if wt.is_finite() && wt > 0.0 { wt } else { 1.0 };
            base * hr.max(1.0).sqrt()
        })
        .collect();

    const EPS: f32 = 1e-3;
    let mut active: Vec<usize> = (0..n).filter(|&i| headroom[i] > EPS).collect();
    while remaining > EPS && !active.is_empty() {
        let total_weight: f32 = active.iter().map(|&i| w_norm[i]).sum();
        if total_weight <= EPS {
            break;
        }
        let mut used = 0.0f32;
        let mut capped_any = false;
        for &i in &active {
            let share = remaining * (w_norm[i] / total_weight);
            if headroom[i] <= share {
                widths[i] += headroom[i];
                used += headroom[i];
                headroom[i] = 0.0;
                capped_any = true;
            }
        }
        if capped_any {
            remaining -= used;
            active.retain(|&i| headroom[i] > EPS);
        } else {
            for &i in &active {
                let share = remaining * (w_norm[i] / total_weight);
                widths[i] += share;
                headroom[i] -= share;
            }
            remaining = 0.0;
        }
    }
    widths
}

/// Characters prohibited at line start, including CJK/Western closing punctuation and small kana.
pub fn is_no_start(c: char) -> bool {
    matches!(
        c,
        '。' | '，'
            | '、'
            | '．'
            | '：'
            | '；'
            | '！'
            | '？'
            | '）'
            | '」'
            | '』'
            | '】'
            | '〉'
            | '》'
            | '〕'
            | '〗'
            | '〙'
            | '〛'
            | '｝'
            | '］'
            | '｠'
            | '〟'
            | '〞'
            | '〻'
            | 'ゝ'
            | 'ゞ'
            | 'ヽ'
            | 'ヾ'
            | '…'
            | '‥'
            | '—'
            | '–'
            | '―'
            | '‐'
            | '‑'
            | '～'
            | '〜'
            | '・'
            | '･'
            | 'ー'
            | 'ぁ'
            | 'ぃ'
            | 'ぅ'
            | 'ぇ'
            | 'ぉ'
            | 'っ'
            | 'ゃ'
            | 'ゅ'
            | 'ょ'
            | 'ゎ'
            | 'ヵ'
            | 'ヶ'
            | 'ｧ'
            | 'ｨ'
            | 'ｩ'
            | 'ｪ'
            | 'ｫ'
            | 'ｯ'
            | 'ｬ'
            | 'ｭ'
            | 'ｮ'
            | '｡'
            | '､'
            | ')'
            | ']'
            | '}'
            | '»'
            | '›'
            | '”'
            | '’'
            | ','
            | '.'
            | ':'
            | ';'
            | '!'
            | '?'
            | '%'
            | '‰'
            | '"'
            | '\''
    )
}

/// Opening punctuation prohibited at line end.
pub fn is_no_end(c: char) -> bool {
    matches!(
        c,
        '（' | '「'
            | '『'
            | '【'
            | '〈'
            | '《'
            | '〔'
            | '〖'
            | '〘'
            | '〚'
            | '｛'
            | '［'
            | '｟'
            | '〝'
            | '('
            | '['
            | '{'
            | '«'
            | '‹'
            | '“'
            | '‘'
            | '"'
            | '\''
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verify contiguous coverage and character boundaries.
    fn assert_contiguous(text: &str, lines: &[Range<usize>]) {
        assert!(!lines.is_empty(), "至少应有一行");
        assert_eq!(lines[0].start, 0);
        assert_eq!(lines.last().unwrap().end, text.len());
        for w in lines.windows(2) {
            assert_eq!(w[0].end, w[1].start, "行必须首尾相接");
        }
        for l in lines {
            assert!(l.start <= l.end);
            assert!(text.is_char_boundary(l.start));
            assert!(text.is_char_boundary(l.end));
        }
    }

    fn slices<'a>(text: &'a str, lines: &[Range<usize>]) -> Vec<&'a str> {
        lines.iter().map(|l| &text[l.clone()]).collect()
    }

    #[test]
    fn empty_text_is_one_line() {
        assert_eq!(wrap("", 100.0, &[], |_| 0.0), vec![0..0]);
    }

    #[test]
    fn short_text_single_line() {
        let t = "hello";
        let lines = wrap(t, 100.0, &[], |b| b as f32);
        assert_eq!(lines, vec![0..5]);
    }

    #[test]
    fn ascii_wraps_at_word_boundaries() {
        let t = "aaa bbb ccc";
        let lines = wrap(t, 7.0, &[], |b| b as f32);
        assert_contiguous(t, &lines);
        assert_eq!(slices(t, &lines), vec!["aaa bbb ", "ccc"]);
    }

    #[test]
    fn trailing_spaces_hang() {
        // A trailing space does not count against the width.
        let t = "a b";
        let lines = wrap(t, 1.0, &[], |b| b as f32);
        assert_contiguous(t, &lines);
        assert_eq!(lines, vec![0..2, 2..3]);
    }

    #[test]
    fn long_word_is_split_by_grapheme() {
        let t = "abcdefghij";
        let lines = wrap(t, 3.0, &[], |b| b as f32);
        assert_contiguous(t, &lines);
        assert_eq!(slices(t, &lines), vec!["abc", "def", "ghi", "j"]);
    }

    #[test]
    fn zero_width_splits_each_grapheme() {
        let t = "abc";
        let lines = wrap(t, 0.0, &[], |b| b as f32);
        assert_contiguous(t, &lines);
        assert_eq!(slices(t, &lines), vec!["a", "b", "c"]);
    }

    #[test]
    fn cjk_breaks_between_chars() {
        // Each CJK character occupies three bytes and two width units.
        let t = "一二三四五六七八九十";
        let x = |b: usize| (b / 3) as f32 * 2.0;
        let lines = wrap(t, 4.0, &[], x);
        assert_contiguous(t, &lines);
        assert_eq!(lines.len(), 5);
        for l in &lines {
            assert_eq!(l.end - l.start, 6);
        }
    }

    #[test]
    fn kinsoku_no_line_starts_with_closing_punct() {
        // A full stop cannot begin a line.
        let t = "你好。世界";
        let x = |b: usize| (b / 3) as f32 * 2.0;
        let lines = wrap(t, 4.0, &[], x);
        assert_contiguous(t, &lines);
        for l in &lines[1..] {
            let c = t[l.start..].chars().next().unwrap();
            assert!(!is_no_start(c), "行首出现禁则标点: {c}");
        }
        assert_eq!(slices(t, &lines), vec!["你", "好。", "世界"]);
    }

    #[test]
    fn kinsoku_no_line_ends_with_opening_punct() {
        // An opening parenthesis cannot end a line.
        let t = "甲乙（丙丁戊己";
        let x = |b: usize| (b / 3) as f32 * 2.0;
        let lines = wrap(t, 4.0, &[], x);
        assert_contiguous(t, &lines);
        for l in &lines {
            let c = t[l.start..l.end].chars().next_back().unwrap();
            assert!(!is_no_end(c), "行尾出现开括号: {c}");
        }
    }

    #[test]
    fn degenerate_width_hangs_closing_punct() {
        // Hang the full stop to keep it with the preceding character.
        let t = "字。";
        let x = |b: usize| (b / 3) as f32 * 2.0;
        let lines = wrap(t, 2.0, &[], x);
        assert_contiguous(t, &lines);
        assert_eq!(slices(t, &lines), vec!["字。"]);
    }

    #[test]
    fn grapheme_clusters_are_never_split() {
        let t = "ab👨‍👩‍👧cd e\u{0301}f🇨🇳g";
        let x = |b: usize| b as f32;
        let lines = wrap(t, 5.0, &[], x);
        assert_contiguous(t, &lines);
        let bounds: Vec<usize> = text_bounds(t);
        for l in &lines {
            assert!(bounds.contains(&l.start), "行首不在字素边界");
            assert!(bounds.contains(&l.end), "行尾不在字素边界");
        }
        // Keep ZWJ sequences and combining marks intact.
        for g in ["👨‍👩‍👧", "e\u{0301}", "🇨🇳"] {
            let (i, _) = t.grapheme_indices(true).find(|(_, s)| *s == g).unwrap();
            let r = i..i + g.len();
            assert!(
                lines.iter().any(|l| l.start <= r.start && r.end <= l.end),
                "字素簇被拆分: {g:?}"
            );
        }
    }

    fn text_bounds(t: &str) -> Vec<usize> {
        let mut b: Vec<usize> = t.grapheme_indices(true).map(|(i, _)| i).collect();
        b.push(t.len());
        b
    }

    #[test]
    fn atom_is_not_split() {
        // The middle word is an atom at bytes 3..7.
        let t = "aa BBBB cc";
        let atom = 3..7;
        let lines = wrap(t, 6.0, std::slice::from_ref(&atom), |b| b as f32);
        assert_contiguous(t, &lines);
        for l in &lines {
            assert!(
                !(l.start > atom.start && l.start < atom.end),
                "行首落在原子内"
            );
            assert!(!(l.end > atom.start && l.end < atom.end), "行尾落在原子内");
        }
        assert!(
            lines
                .iter()
                .any(|l| l.start <= atom.start && atom.end <= l.end)
        );
    }

    #[test]
    fn wide_atom_gets_own_line() {
        // An oversized atom occupies one line without splitting.
        let t = "aa BIGATOM cc";
        let atom = 3..10;
        let lines = wrap(t, 4.0, std::slice::from_ref(&atom), |b| b as f32);
        assert_contiguous(t, &lines);
        assert!(lines.iter().any(|l| l == &atom));
    }

    #[test]
    fn atom_at_start_wider_than_width() {
        let t = "ATOM rest";
        let atom = 0..4;
        let lines = wrap(t, 2.0, std::slice::from_ref(&atom), |b| b as f32);
        assert_contiguous(t, &lines);
        assert_eq!(lines[0], atom);
    }

    #[test]
    fn mandatory_newlines() {
        let x = |b: usize| b as f32;
        assert_eq!(
            slices("a\nb", &wrap("a\nb", 100.0, &[], x)),
            vec!["a\n", "b"]
        );
        assert_eq!(
            slices("a\n\nb", &wrap("a\n\nb", 100.0, &[], x)),
            vec!["a\n", "\n", "b"]
        );
        assert_eq!(wrap("\n", 100.0, &[], x), vec![0..1]);
    }

    #[test]
    fn mixed_cjk_and_english() {
        let t = "中文 mixed 英文内容";
        let x = |b: usize| b as f32;
        let lines = wrap(t, 8.0, &[], x);
        assert_contiguous(t, &lines);
        // Words that fit must stay intact.
        {
            let w = "mixed";
            let i = t.find(w).unwrap();
            let r = i..i + w.len();
            assert!(lines.iter().any(|l| l.start <= r.start && r.end <= l.end));
        }
    }

    /// Check coverage, grapheme boundaries, atoms and line-start punctuation.
    fn check_invariants(t: &str, width: f32, atoms: &[Range<usize>], x: impl Fn(usize) -> f32) {
        let lines = wrap(t, width, atoms, x);
        assert_contiguous(t, &lines);
        let bounds = text_bounds(t);
        for l in &lines {
            assert!(bounds.contains(&l.start));
            assert!(bounds.contains(&l.end));
            for a in atoms {
                assert!(!(l.start > a.start && l.start < a.end));
                assert!(!(l.end > a.start && l.end < a.end));
            }
        }
        if atoms.is_empty() {
            for l in &lines[1..] {
                if let Some(c) = t[l.start..].chars().next() {
                    assert!(!is_no_start(c), "行首禁则被违反: {c}");
                }
            }
        }
    }

    #[test]
    fn invariants_across_widths() {
        let samples = [
            "纯中文段落，包含标点。还有问号？以及感叹号！",
            "The quick brown fox jumps over the lazy dog.",
            "中英混排 mixed content 与标点，测试。",
            "ab👨‍👩‍👧cd e\u{0301}f🇨🇳g",
            "（开头）与【括号】以及「引号」的内容。",
            "supercalifragilisticexpialidocious",
        ];
        for t in samples {
            for w in [0.0, 1.0, 2.0, 4.0, 8.0, 16.0, 64.0, 1000.0] {
                check_invariants(t, w, &[], |b| b as f32);
            }
        }
    }

    // ---- columns ----

    fn approx(a: &[f32], b: &[f32]) {
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(b) {
            assert!((x - y).abs() < 1e-3, "{a:?} != {b:?}");
        }
    }

    #[test]
    fn columns_empty() {
        assert_eq!(columns(&[], &[], 100.0), Vec::<f32>::new());
    }

    #[test]
    fn columns_enough_space_uses_natural() {
        approx(
            &columns(&[10.0, 20.0, 30.0], &[5.0, 5.0, 5.0], 100.0),
            &[10.0, 20.0, 30.0],
        );
    }

    #[test]
    fn columns_equal_share() {
        approx(&columns(&[10.0, 10.0], &[0.0, 0.0], 10.0), &[5.0, 5.0]);
        approx(
            &columns(&[10.0, 10.0, 10.0], &[0.0, 0.0, 0.0], 10.0),
            &[10.0 / 3.0, 10.0 / 3.0, 10.0 / 3.0],
        );
    }

    #[test]
    fn columns_waterfill_redistributes_after_cap() {
        // The first column saturates at five.
        approx(&columns(&[5.0, 20.0], &[0.0, 0.0], 15.0), &[5.0, 10.0]);
    }

    #[test]
    fn columns_min_then_grow() {
        // Split seven spare units equally between the two columns.
        approx(&columns(&[10.0, 10.0], &[3.0, 4.0], 14.0), &[6.5, 7.5]);
    }

    #[test]
    fn columns_overflow_returns_minimum() {
        // The caller handles horizontal overflow.
        approx(&columns(&[10.0, 10.0], &[6.0, 6.0], 5.0), &[6.0, 6.0]);
        approx(&columns(&[10.0, 10.0], &[3.0, 4.0], 7.0), &[3.0, 4.0]);
    }

    #[test]
    fn columns_no_headroom() {
        approx(&columns(&[5.0, 5.0], &[5.0, 5.0], 100.0), &[5.0, 5.0]);
        // A minimum takes precedence over a smaller natural width.
        approx(&columns(&[5.0], &[8.0], 100.0), &[8.0]);
    }

    #[test]
    fn columns_sum_matches_available_when_between() {
        let nat = [8.0, 12.0, 20.0, 6.0];
        let min = [2.0, 3.0, 5.0, 1.0];
        let avail = 30.0; // sum(min)=11, sum(nat)=46
        let w = columns(&nat, &min, avail);
        let sum: f32 = w.iter().sum();
        assert!((sum - avail).abs() < 1e-2, "sum={sum}");
        for i in 0..nat.len() {
            assert!(w[i] >= min[i] - 1e-3);
            assert!(w[i] <= nat[i] + 1e-3);
        }
    }
}
