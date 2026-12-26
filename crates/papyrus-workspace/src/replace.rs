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
        .size_limit(2 * 1024 * 1024)
        .nest_limit(64)
        .build()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("正则表达式错误: {e}")))?;

    let mut matches = Vec::new();
    let mut capped = false;
    for m in re.find_iter(text) {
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
}
