//! Document find-and-replace engine with case sensitivity, whole-word matching,
//! regex support (explicit syntax errors, never silent), 5000 match cap, and
//! atomic single-step-undo `EditPlan` generation for Replace All. 100% safe Rust.

use papyrus_core::{Document, Edit, EditPlan};
use regex::{RegexBuilder, escape};
use std::io;
use std::ops::Range;

pub const MAX_DRAWER_MATCHES: usize = 5000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResult {
    pub matches: Vec<Range<u64>>,
    pub capped: bool,
}

/// Finds all non-overlapping matches in `text` up to [`MAX_DRAWER_MATCHES`].
/// Invalid regex syntax returns an explicit `InvalidInput` error.
pub fn find_matches(text: &str, query: &str, opts: SearchOptions) -> io::Result<SearchResult> {
    if query.is_empty() {
        return Ok(SearchResult {
            matches: Vec::new(),
            capped: false,
        });
    }
    let mut pattern = if opts.regex {
        query.to_string()
    } else {
        escape(query)
    };
    if opts.whole_word {
        pattern = format!(r"\b(?:{pattern})\b");
    }
    let re = RegexBuilder::new(&pattern)
        .case_insensitive(!opts.case_sensitive)
        .crlf(true)
        .size_limit(2 * 1024 * 1024)
        .nest_limit(64)
        .build()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("正则表达式错误: {e}")))?;

    let bytes = text.as_bytes();
    let is_crlf_interior = |pos: usize| {
        pos > 0 && bytes.get(pos - 1) == Some(&b'\r') && bytes.get(pos) == Some(&b'\n')
    };

    let mut matches = Vec::new();
    let mut capped = false;
    for m in re.find_iter(text) {
        if is_crlf_interior(m.start()) || is_crlf_interior(m.end()) {
            continue;
        }
        if matches.len() >= MAX_DRAWER_MATCHES {
            capped = true;
            break;
        }
        matches.push(m.start() as u64..m.end() as u64);
    }
    Ok(SearchResult { matches, capped })
}

/// Builds a single atomic [`EditPlan`] replacing all matches in `doc` so
/// Replace All can be undone in one `Ctrl+Z`.
pub fn replace_all_plan(
    doc: &Document,
    query: &str,
    replacement: &str,
    opts: SearchOptions,
) -> io::Result<Option<(EditPlan, usize)>> {
    if doc.is_large() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "大文件暂不支持一键全部替换",
        ));
    }
    let text = doc.read(0..doc.len())?;
    let found = find_matches(&text, query, opts)?;
    if found.matches.is_empty() {
        return Ok(None);
    }
    let count = found.matches.len();
    let edits: Vec<Edit> = found
        .matches
        .into_iter()
        .map(|range| Edit {
            range,
            text: replacement.to_string(),
        })
        .collect();
    Ok(Some((
        EditPlan {
            base_version: doc.version(),
            edits,
            selection_after: None,
        },
        count,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_whole_word_and_regex_error_behave_explicitly() {
        let text = "Cat cat caterpillar CAT";
        let res = find_matches(
            text,
            "cat",
            SearchOptions {
                case_sensitive: false,
                whole_word: true,
                regex: false,
            },
        )
        .unwrap();
        assert_eq!(res.matches.len(), 3);

        let res_cs = find_matches(
            text,
            "cat",
            SearchOptions {
                case_sensitive: true,
                whole_word: true,
                regex: false,
            },
        )
        .unwrap();
        assert_eq!(res_cs.matches.len(), 1);

        // Invalid regex produces explicit error, never silent empty result.
        let err = find_matches(
            text,
            "[unclosed",
            SearchOptions {
                regex: true,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn replace_all_is_single_step_undoable() {
        let mut doc = Document::new("foo bar foo baz foo");
        let (plan, count) = replace_all_plan(&doc, "foo", "qux", SearchOptions::default())
            .unwrap()
            .unwrap();
        assert_eq!(count, 3);
        doc.apply_plan(plan).unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "qux bar qux baz qux");

        // One single undo restores all 3 occurrences.
        doc.undo().unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "foo bar foo baz foo");
    }

    #[test]
    fn unicode_case_fold_adjacent_multiline_and_exact_scalar_replace() {
        // Case-folding byte-length changes: Ⱥ (2B) <-> ⱥ (3B), K (1B) <-> K (3B), ẞ (3B) <-> ß (2B)
        let mut doc = Document::new("ȺⱥȺ KKk ẞß SS İ i\u{307}");
        let ci = SearchOptions {
            case_sensitive: false,
            whole_word: false,
            regex: false,
        };
        let (plan, count) = replace_all_plan(&doc, "ⱥ", "𠮷", ci).unwrap().unwrap();
        assert_eq!(count, 3);
        doc.apply_plan(plan).unwrap();
        assert_eq!(
            doc.read(0..doc.len()).unwrap(),
            "𠮷𠮷𠮷 KKk ẞß SS İ i\u{307}"
        );
        doc.undo().unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "ȺⱥȺ KKk ẞß SS İ i\u{307}");

        let (plan, count) = replace_all_plan(&doc, "k", "X", ci).unwrap().unwrap();
        assert_eq!(count, 3);
        doc.apply_plan(plan).unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "ȺⱥȺ XXX ẞß SS İ i\u{307}");
        doc.undo().unwrap();

        let (plan, count) = replace_all_plan(&doc, "ß", "ss", ci).unwrap().unwrap();
        assert_eq!(count, 2);
        doc.apply_plan(plan).unwrap();
        assert_eq!(
            doc.read(0..doc.len()).unwrap(),
            "ȺⱥȺ KKk ssss SS İ i\u{307}"
        );
        doc.undo().unwrap();

        // Exact scalar semantics: never normalize NFC <-> NFD, never widen to delete combining mark.
        let mut comb = Document::new("é|e\u{301}|a\u{308}\u{301}");
        let res_nfc = find_matches(&comb.read(0..comb.len()).unwrap(), "é", ci).unwrap();
        assert_eq!(res_nfc.matches, vec![0..2]);
        let res_nfd = find_matches(&comb.read(0..comb.len()).unwrap(), "e\u{301}", ci).unwrap();
        assert_eq!(res_nfd.matches, vec![3..6]);
        let (plan, count) = replace_all_plan(&comb, "e", "o", ci).unwrap().unwrap();
        assert_eq!(count, 1);
        comb.apply_plan(plan).unwrap();
        assert_eq!(
            comb.read(0..comb.len()).unwrap(),
            "é|o\u{301}|a\u{308}\u{301}"
        );
        comb.undo().unwrap();
        assert_eq!(
            comb.read(0..comb.len()).unwrap(),
            "é|e\u{301}|a\u{308}\u{301}"
        );

        // Replace-single + subsequent search keeps exact offsets without drift across emoji/supplementary.
        let mut multi = Document::new("姓名 𠮷野 🥰\n👨‍👩‍👧‍👦 👍🏽 🇨🇳\n𠮷野 🥰");
        let text = multi.read(0..multi.len()).unwrap();
        let hits = find_matches(&text, "𠮷野 🥰", ci).unwrap();
        assert_eq!(hits.matches.len(), 2);
        multi.replace(hits.matches[0].clone(), "𠀀𪚥").unwrap();
        let after = multi.read(0..multi.len()).unwrap();
        let remaining = find_matches(&after, "𠮷野 🥰", ci).unwrap();
        assert_eq!(remaining.matches.len(), 1);
        assert_eq!(
            &after[remaining.matches[0].start as usize..remaining.matches[0].end as usize],
            "𠮷野 🥰"
        );

        // Multiline hit across CRLF.
        let mut crlf = Document::new("𠮷野\r\n👨‍👩‍👧‍👦\r\n𠮷野\r\n👨‍👩‍👧‍👦");
        let (plan, count) = replace_all_plan(&crlf, "𠮷野\r\n👨‍👩‍👧‍👦", "1️⃣", ci)
            .unwrap()
            .unwrap();
        assert_eq!(count, 2);
        crlf.apply_plan(plan).unwrap();
        assert_eq!(crlf.read(0..crlf.len()).unwrap(), "1️⃣\r\n1️⃣");
        crlf.undo().unwrap();
        assert_eq!(
            crlf.read(0..crlf.len()).unwrap(),
            "𠮷野\r\n👨‍👩‍👧‍👦\r\n𠮷野\r\n👨‍👩‍👧‍👦"
        );
    }

    #[test]
    fn regex_replace_all_never_splits_crlf_edit_boundaries() {
        let mut doc = Document::new("第一行𠮷\r\n第二行🥰\r\n第三行");
        let re_opts = SearchOptions {
            case_sensitive: false,
            whole_word: false,
            regex: true,
        };
        // `(?m)$` on CRLF must anchor before `\r\n`, never between `\r` and `\n`.
        let (plan, count) = replace_all_plan(&doc, "(?m)$", "!", re_opts)
            .unwrap()
            .unwrap();
        assert_eq!(count, 3);
        doc.apply_plan(plan).unwrap();
        assert_eq!(
            doc.read(0..doc.len()).unwrap(),
            "第一行𠮷!\r\n第二行🥰!\r\n第三行!"
        );
        doc.undo().unwrap();

        // Zero-width regex matches (e.g. `z*`) must not emit an edit between `\r` and `\n`.
        let (plan, _) = replace_all_plan(&doc, "z*", "|", re_opts).unwrap().unwrap();
        doc.apply_plan(plan).unwrap();
        let replaced = doc.read(0..doc.len()).unwrap();
        assert!(!replaced.contains("\r|\n"), "split CRLF: {replaced:?}");
    }
}
