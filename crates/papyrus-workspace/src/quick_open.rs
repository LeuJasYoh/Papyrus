//! Pure MIT fuzzy matcher and ranker for Quick Open (`Ctrl+P`).
//! 100% safe Rust. Supports ASCII case-insensitive subsequence matching,
//! path-separator/prefix bonus, and CJK characters.

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickOpenCandidate {
    pub path: PathBuf,
    pub display: String,
    pub score: i32,
}

/// Scores `query` against `haystack` (filename + relative path). Returns `None`
/// if not all query characters appear in order.
pub fn fuzzy_score(query: &str, haystack: &str) -> Option<i32> {
    let q = query.trim();
    if q.is_empty() {
        return Some(0);
    }
    let q_chars: Vec<char> = q.chars().flat_map(char::to_lowercase).collect();
    let h_chars: Vec<char> = haystack.chars().flat_map(char::to_lowercase).collect();
    if q_chars.len() > h_chars.len() {
        return None;
    }

    let mut qi = 0usize;
    let mut score: i32 = 0;
    let mut consecutive: i32 = 0;
    let mut prev_matched = false;

    for (hi, &hc) in h_chars.iter().enumerate() {
        if qi < q_chars.len() && hc == q_chars[qi] {
            score += 10;
            if prev_matched {
                consecutive += 1;
                score += consecutive * 6;
            } else {
                consecutive = 0;
            }
            // Boundary bonus: start of string or right after separator.
            if hi == 0 || matches!(h_chars[hi - 1], '/' | '\\' | '-' | '_' | ' ' | '.') {
                score += 18;
            }
            prev_matched = true;
            qi += 1;
        } else {
            prev_matched = false;
            consecutive = 0;
        }
    }

    if qi == q_chars.len() {
        // Mild preference for shorter paths on equal match quality.
        Some(score - (h_chars.len() as i32 / 8))
    } else {
        None
    }
}

/// Ranks candidates for `#papyrus-quick-open` (empty query returns up to `limit`
/// items in original recency order).
pub fn rank_candidates(
    query: &str,
    items: &[(PathBuf, String)],
    limit: usize,
) -> Vec<QuickOpenCandidate> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return items
            .iter()
            .take(limit)
            .map(|(path, display)| QuickOpenCandidate {
                path: path.clone(),
                display: display.clone(),
                score: 0,
            })
            .collect();
    }
    let mut ranked: Vec<QuickOpenCandidate> = items
        .iter()
        .filter_map(|(path, display)| {
            let score = fuzzy_score(trimmed, display)?;
            Some(QuickOpenCandidate {
                path: path.clone(),
                display: display.clone(),
                score,
            })
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.display.cmp(&b.display))
    });
    ranked.truncate(limit);
    ranked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_ranks_prefix_and_cjk_matches_highest() {
        let items = vec![
            (
                PathBuf::from("docs/notes_archive.md"),
                "docs/notes_archive.md".into(),
            ),
            (PathBuf::from("notes.md"), "notes.md".into()),
            (PathBuf::from("写作交互.md"), "写作交互.md".into()),
        ];
        let r = rank_candidates("notes", &items, 12);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].display, "notes.md");

        let r_cjk = rank_candidates("写作", &items, 12);
        assert_eq!(r_cjk.len(), 1);
        assert_eq!(r_cjk[0].display, "写作交互.md");
    }
}
