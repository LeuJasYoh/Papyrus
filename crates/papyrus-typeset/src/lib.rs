//! Papyrus 纯 Rust 排版层：中文断行、表格列宽分配与数学公式盒模型。
//!
//! 设计要点：
//! - 断行以 UAX #14（`unicode-linebreak`）给出的断行机会为基础，再叠加扩展字素簇
//!   （`unicode-segmentation`）、不可拆分原子与行首/行尾禁则约束。
//! - 测量通过调用方注入的 `x`（整段已整形的“字节偏移 → 累计横坐标”）完成，本层不做
//!   整形、不处理页边距与横滚（由编辑器负责）。
//! - 列宽按文档：先分配最小宽，再把剩余空间逐列均分到自然宽上限；超宽时返回最小宽，
//!   借用页边距与表内横滚交由调用方。

pub mod highlight;
pub mod math;
use std::ops::Range;

use unicode_linebreak::{BreakOpportunity, linebreaks};
use unicode_segmentation::UnicodeSegmentation;

/// 将整段文本按可用宽度 `width` 折行，返回连续覆盖所有字节的行区间。
///
/// 约定与保证：
/// - `text` 为段落原文；`x(byte_offset)` 返回整段整形后该字节处的累计横坐标，
///   片段 `[a, b)` 的宽度按 `x(b) - x(a)` 计算（`x` 单调不减）。
/// - `atoms` 是不可拆分的字节区间（行内图片、公式、占位对象等），假定互不重叠且对齐
///   字符边界；任何行边界都不会落在原子内部。比 `width` 更宽的原子独占一行（允许超宽）。
/// - 返回的行首尾相接：第一行从 `0` 开始，最后一行到 `text.len()`，相邻行 `end == next.start`。
///   空串也返回一行 `0..0`。
/// - 断行不拆分扩展字素簇；优先在英文词边界（UAX #14 机会）折行，超长词可按字素应急拆分。
/// - 避禁则：正常断行由 UAX #14 保证；应急拆分额外避开行首/行尾禁则标点，必要时悬挂。
/// - 行尾随行的空格/制表符在测量时悬挂（不计入宽度），但仍保留在该行字节区间内。
pub fn wrap(
    text: &str,
    width: f32,
    atoms: &[Range<usize>],
    x: impl Fn(usize) -> f32,
) -> Vec<Range<usize>> {
    if text.is_empty() {
        return std::iter::once(0..0).collect();
    }
    // 非法宽度按 0 处理；+inf 表示不限制。
    let width = if width.is_nan() || width < 0.0 {
        0.0
    } else {
        width
    };

    // 扩展字素簇边界（字节偏移，升序），末尾补 text.len()。
    let mut bounds: Vec<usize> = text.grapheme_indices(true).map(|(i, _)| i).collect();
    bounds.push(text.len());

    // 规范化原子：裁剪到文本范围、去掉空区间、按起点排序。
    let mut atoms: Vec<Range<usize>> = atoms
        .iter()
        .map(|a| a.start.min(text.len())..a.end.min(text.len()))
        .filter(|a| a.start < a.end)
        .collect();
    atoms.sort_by_key(|a| a.start);

    // 断行机会：UAX #14，且必须落在字素边界上、不在原子内部。bool 表示是否强制断行。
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
    // 文本末尾总是一个强制断行点（unicode-linebreak 已保证，这里兜底）。
    if opps.last().is_none_or(|&(o, _)| o != text.len()) {
        opps.push((text.len(), true));
    }

    // 应急拆分：没有任何可容纳的 UAX #14 机会时（超长词、超宽单字素等）。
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
        let mut best: Option<usize> = None; // 最近一个能容纳下的可选断点
        let mut end: Option<usize> = None;
        for &(off, mandatory) in &opps[first..] {
            let measured = trim_trailing_spaces(text, start, off);
            let w = x(measured) - x(start);
            if mandatory {
                // 强制断行：能放下就在该行收尾；放不下则退回最近的可选断点（或应急）。
                end = if w <= width { Some(off) } else { best };
                break;
            }
            if w <= width {
                best = Some(off);
            } else {
                // x 单调，后续断点只会更宽，无需再看。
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

/// 按文档第五节分配表格列宽。
///
/// 规则：先给每列分配最小宽 `minimum[i]`，再把剩余空间 `available - sum(minimum)`
/// 逐列均分，每列增长到自然宽 `natural[i]` 上限；某列到达上限后，其份额继续均分给
/// 其余未到上限的列（水位填充）。
///
/// 边界：
/// - `available >= sum(natural)`：各列取自然宽，多余空间不再拉伸（由调用方决定对齐）。
/// - `available <= sum(minimum)`：返回最小宽；总和可能超过 `available`，借用页边距与
///   表内横滚由主模型处理。
/// - `natural` 与 `minimum` 长度必须一致；负值/非有限值按 0 兜底。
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
        // 连最小宽都放不下：返回最小宽，超宽交给调用方（页边距/横滚）。
        return widths;
    }

    // 每列距自然宽上限的可增长空间。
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
            // 有列到达上限：扣除其用量，把剩余空间继续均分给其余列。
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

/// 判断字节偏移 `b` 是否严格落在某个原子内部。
fn inside_atom(atoms: &[Range<usize>], b: usize) -> bool {
    atoms.iter().any(|a| a.start < b && b < a.end)
}

/// 悬挂行尾随行的空格/制表符，返回用于测量的收尾偏移（不改动行的字节区间）。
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

/// 行首禁则：不应出现在行首的标点/符号（闭括号、点号、小假名、长音等）。
fn is_no_start(c: char) -> bool {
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
            | '"'
            | '\''
    )
}

/// 行尾禁则：不应出现在行尾的开括号/前引号。
fn is_no_end(c: char) -> bool {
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

    /// 断言各行首尾相接、完整覆盖文本，且边界都是合法字符边界。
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
        // "a " 的随行空格不计宽，宽度 1 也能放下 "a"。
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
        // 每个汉字 3 字节、宽 2；宽度 4 → 每行 2 字。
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
        // 。不能出现在行首；宽度 2 字时 “你” 只能单独成行。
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
        // （不能出现在行尾。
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
        // 宽度仅 1 字：“字。” 放不下两字，但也不把 。孤到下一行行首，整体悬挂成一行。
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
        // 家庭表情（ZWJ 序列）与组合音标必须整体落在某一行内。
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
        // "aa BBBB cc"，原子为 BBBB（3..7）。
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
        // 原子 BIGATOM（3..10）比宽度更宽，应整体独占一行（允许超宽）。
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
        // 英文词不应被从中间拆开（这里每个英文词都能整体放到某行）。
        {
            let w = "mixed";
            let i = t.find(w).unwrap();
            let r = i..i + w.len();
            assert!(lines.iter().any(|l| l.start <= r.start && r.end <= l.end));
        }
    }

    /// 综合不变量：覆盖、字素边界、原子完整、（无原子时）行首禁则。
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
        // 第一列先到自然宽 5，其份额转给第二列。
        approx(&columns(&[5.0, 20.0], &[0.0, 0.0], 15.0), &[5.0, 10.0]);
    }

    #[test]
    fn columns_min_then_grow() {
        // 最小宽 [3,4]，剩余 7 均分 → [6.5,7.5]，均不超过自然宽。
        approx(&columns(&[10.0, 10.0], &[3.0, 4.0], 14.0), &[6.5, 7.5]);
    }

    #[test]
    fn columns_overflow_returns_minimum() {
        // available 小于最小宽总和：返回最小宽，超宽由调用方横滚。
        approx(&columns(&[10.0, 10.0], &[6.0, 6.0], 5.0), &[6.0, 6.0]);
        approx(&columns(&[10.0, 10.0], &[3.0, 4.0], 7.0), &[3.0, 4.0]);
    }

    #[test]
    fn columns_no_headroom() {
        approx(&columns(&[5.0, 5.0], &[5.0, 5.0], 100.0), &[5.0, 5.0]);
        // minimum 大于 natural 时保持 minimum。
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
