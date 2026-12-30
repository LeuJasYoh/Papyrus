//! Pure, GPUI-independent in-place Markdown editing planners (`EditPlan`).
//! Every operation produces an atomic single-step undoable [`EditPlan`] with
//! deterministic post-edit selection and zero `unsafe`.

use papyrus_core::{BytePos, Document, Edit, EditPlan};
use std::ops::Range;

const LINE_SCAN_RADIUS: u64 = 64 * 1024;

/// Locates `(line_start, line_content_end, line_next_start, line_content)` around `pos`
/// using bounded `read_window` so it works identically on Rope and LargeText.
fn line_span(doc: &Document, pos: u64) -> Option<(u64, u64, u64, String)> {
    let len = doc.len();
    let clamped = pos.min(len);
    let win_start = clamped.saturating_sub(LINE_SCAN_RADIUS);
    let win_end = clamped.saturating_add(LINE_SCAN_RADIUS).min(len);
    let (actual, text) = doc.read_window(win_start..win_end).ok()?;
    let rel = (clamped - actual.start) as usize;
    let before = text.get(..rel)?;
    let after = text.get(rel..)?;

    let line_rel_start = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_rel_end = after.find('\n').map(|i| rel + i).unwrap_or(text.len());

    let start = actual.start + line_rel_start as u64;
    let raw_line = &text[line_rel_start..line_rel_end];
    let content = raw_line.strip_suffix('\r').unwrap_or(raw_line);
    let content_end = start + content.len() as u64;
    let next_start = if line_rel_end < text.len() {
        actual.start + line_rel_end as u64 + 1
    } else {
        actual.start + line_rel_end as u64
    };
    Some((start, content_end, next_start, content.to_string()))
}

fn line_bounds(doc: &Document, pos: u64) -> Option<(u64, u64, String)> {
    let (start, end, _, content) = line_span(doc, pos)?;
    Some((start, end, content))
}

fn strip_heading_prefix(line: &str) -> &str {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && line.as_bytes().get(hashes) == Some(&b' ') {
        &line[hashes + 1..]
    } else {
        line
    }
}

fn current_heading_level(line: &str) -> u8 {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && line.as_bytes().get(hashes) == Some(&b' ') {
        hashes as u8
    } else {
        0
    }
}

/// Sets the heading level (`0` = paragraph, `1..=6` = H1..H6) on the caret's line.
pub fn set_heading_level(doc: &Document, caret: u64, level: u8) -> Option<EditPlan> {
    set_heading_level_with_style(doc, caret, level, false, "\n")
}

/// Sets the heading level (`0` = paragraph, `1..=6` = H1..H6) using ATX (`# `) or
/// Setext (`===` for H1, `---` for H2) style.
pub fn set_heading_level_with_style(
    doc: &Document,
    caret: u64,
    level: u8,
    setext: bool,
    newline: &str,
) -> Option<EditPlan> {
    let level = level.min(6);
    let (start, end, next_start, line) = line_span(doc, caret)?;
    let body = strip_heading_prefix(&line);
    // Check if the immediately following line is a Setext underline (`===` or `---`).
    let mut replace_end = end;
    if next_start > end
        && next_start < doc.len()
        && let Some((_, next_end, _, next_line)) = line_span(doc, next_start)
    {
        let t = next_line.trim();
        if !t.is_empty() && (t.bytes().all(|b| b == b'=') || t.bytes().all(|b| b == b'-')) {
            replace_end = next_end;
        }
    }
    let (new_text, next_caret) = if level == 0 {
        let delta = body.len() as i64 - line.len() as i64;
        let c = ((caret as i64 + delta).max(start as i64)) as u64;
        (body.to_string(), c)
    } else if setext && (level == 1 || level == 2) {
        let underline = if level == 1 { "===" } else { "---" };
        let formatted = format!("{body}{newline}{underline}");
        let delta = body.len() as i64 - line.len() as i64;
        let c = ((caret as i64 + delta).max(start as i64)) as u64;
        (formatted, c)
    } else {
        let formatted = format!("{} {body}", "#".repeat(usize::from(level)));
        let delta = formatted.len() as i64 - line.len() as i64;
        let c = ((caret as i64 + delta).max(start as i64)) as u64;
        (formatted, c)
    };
    let existing = doc.read(start..replace_end).ok()?;
    if new_text == existing {
        return None;
    }
    Some(EditPlan {
        base_version: doc.version(),
        edits: vec![Edit {
            range: start..replace_end,
            text: new_text,
        }],
        selection_after: Some((BytePos(next_caret), BytePos(next_caret))),
    })
}

/// Adjusts heading level (`delta = -1` increases importance e.g. H2->H1 or body->H6;
/// `delta = +1` decreases importance e.g. H1->H2 or H6->body).
pub fn adjust_heading_level(doc: &Document, caret: u64, increase: bool) -> Option<EditPlan> {
    let (_, _, line) = line_bounds(doc, caret)?;
    let cur = current_heading_level(&line);
    let target = if increase {
        match cur {
            0 => 6,
            1 => 1,
            n => n - 1,
        }
    } else {
        match cur {
            0 => 0,
            6 => 0,
            n => n + 1,
        }
    };
    set_heading_level(doc, caret, target)
}

/// Toggles a line prefix (e.g. `> `, `- `, `1. `, `- [ ] `) on the current line.
pub fn toggle_line_prefix(doc: &Document, caret: u64, prefix: &str) -> Option<EditPlan> {
    let (start, end, line) = line_bounds(doc, caret)?;
    let indent_len = line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let indent = &line[..indent_len];
    let rest = &line[indent_len..];

    let new_line = if let Some(stripped) = rest.strip_prefix(prefix) {
        format!("{indent}{stripped}")
    } else {
        format!("{indent}{prefix}{rest}")
    };
    let delta = new_line.len() as i64 - line.len() as i64;
    let next_caret = ((caret as i64 + delta).max(start as i64)) as u64;
    Some(EditPlan {
        base_version: doc.version(),
        edits: vec![Edit {
            range: start..end,
            text: new_line,
        }],
        selection_after: Some((BytePos(next_caret), BytePos(next_caret))),
    })
}

/// Toggles `- [ ] ` / `* [ ] ` / `+ [ ] ` <-> checked on a task list line.
pub fn toggle_task_status(doc: &Document, caret: u64) -> Option<EditPlan> {
    let (start, end, line) = line_bounds(doc, caret)?;
    let indent_len = line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let indent = &line[..indent_len];
    let rest = &line[indent_len..];
    let new_line = if let Some(after) = rest
        .strip_prefix("- [ ] ")
        .map(|a| ('-', a))
        .or_else(|| rest.strip_prefix("* [ ] ").map(|a| ('*', a)))
        .or_else(|| rest.strip_prefix("+ [ ] ").map(|a| ('+', a)))
    {
        format!("{indent}{} [x] {}", after.0, after.1)
    } else {
        let (bullet, after) = rest
            .strip_prefix("- [x] ")
            .or_else(|| rest.strip_prefix("- [X] "))
            .map(|a| ('-', a))
            .or_else(|| {
                rest.strip_prefix("* [x] ")
                    .or_else(|| rest.strip_prefix("* [X] "))
                    .map(|a| ('*', a))
            })
            .or_else(|| {
                rest.strip_prefix("+ [x] ")
                    .or_else(|| rest.strip_prefix("+ [X] "))
                    .map(|a| ('+', a))
            })?;
        format!("{indent}{bullet} [ ] {after}")
    };
    Some(EditPlan {
        base_version: doc.version(),
        edits: vec![Edit {
            range: start..end,
            text: new_line,
        }],
        selection_after: Some((BytePos(caret), BytePos(caret))),
    })
}

/// Returns true if the line at `caret` is a task list item.
pub fn is_task_list_line(doc: &Document, caret: u64) -> bool {
    let Some((_, _, line)) = line_bounds(doc, caret) else {
        return false;
    };
    let rest = line.trim_start_matches([' ', '\t']);
    [
        "- [ ] ", "- [x] ", "- [X] ", "* [ ] ", "* [x] ", "* [X] ", "+ [ ] ", "+ [x] ", "+ [X] ",
    ]
    .iter()
    .any(|m| rest.starts_with(m))
}

/// Returns true if the line at `caret` is an ordered, unordered, or task list item.
pub fn is_list_line(doc: &Document, caret: u64) -> bool {
    let Some((_, _, line)) = line_bounds(doc, caret) else {
        return false;
    };
    let rest = line.trim_start_matches([' ', '\t']);
    if rest.starts_with("- ") || rest.starts_with("* ") || rest.starts_with("+ ") {
        return true;
    }
    let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    digits > 0
        && matches!(rest.as_bytes().get(digits), Some(b'.' | b')'))
        && rest.as_bytes().get(digits + 1) == Some(&b' ')
}

/// Computes the marker width of a list line (`- ` => 2, `1. ` => 3, `10. ` => 4) for aligned indentation.
fn list_marker_width(line: &str) -> Option<u8> {
    let rest = line.trim_start_matches([' ', '\t']);
    if rest.starts_with("- ") || rest.starts_with("* ") || rest.starts_with("+ ") {
        return Some(2);
    }
    let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0
        && matches!(rest.as_bytes().get(digits), Some(b'.' | b')'))
        && rest.as_bytes().get(digits + 1) == Some(&b' ')
    {
        return Some((digits + 2).min(8) as u8);
    }
    None
}

/// Indents or outdents the current line, optionally aligning to the preceding list item's marker column.
pub fn indent_line_aligned(
    doc: &Document,
    caret: u64,
    indent_size: u8,
    align_list_indent: bool,
    outdent: bool,
) -> Option<EditPlan> {
    let spaces = if align_list_indent {
        let (start, _, line) = line_bounds(doc, caret)?;
        list_marker_width(&line)
            .or_else(|| {
                (start > 0)
                    .then(|| line_bounds(doc, start.saturating_sub(1)))
                    .flatten()
                    .and_then(|(_, _, prev)| list_marker_width(&prev))
            })
            .unwrap_or(indent_size)
    } else {
        indent_size
    };
    indent_line(doc, caret, spaces, outdent)
}

/// Indents or outdents the current line by `indent_size` spaces.
pub fn indent_line(doc: &Document, caret: u64, indent_size: u8, outdent: bool) -> Option<EditPlan> {
    let (start, end, line) = line_bounds(doc, caret)?;
    let spaces = usize::from(indent_size.clamp(1, 8));
    let new_line = if outdent {
        if let Some(stripped) = line.strip_prefix('\t') {
            stripped.to_string()
        } else {
            let leading = line.bytes().take_while(|&b| b == b' ').count();
            let remove = leading.min(spaces);
            if remove == 0 {
                return None;
            }
            line[remove..].to_string()
        }
    } else {
        format!("{}{line}", " ".repeat(spaces))
    };
    let delta = new_line.len() as i64 - line.len() as i64;
    let next_caret = ((caret as i64 + delta).max(start as i64)) as u64;
    Some(EditPlan {
        base_version: doc.version(),
        edits: vec![Edit {
            range: start..end,
            text: new_line,
        }],
        selection_after: Some((BytePos(next_caret), BytePos(next_caret))),
    })
}

/// Wraps or unwraps the active selection with inline delimiters (e.g. `**`/`**`,
/// `<u>`/`</u>`, `` ` ``/`` ` ``, `~~`/`~~`, `==`/`==`, `^`/`^`, `~`/`~`).
pub fn toggle_inline_wrap(
    doc: &Document,
    range: Range<u64>,
    open: &str,
    close: &str,
) -> Option<EditPlan> {
    let open_len = open.len() as u64;
    let close_len = close.len() as u64;
    if range.is_empty() {
        let text = format!("{open}{close}");
        let mid = range.start + open_len;
        return Some(EditPlan {
            base_version: doc.version(),
            edits: vec![Edit { range, text }],
            selection_after: Some((BytePos(mid), BytePos(mid))),
        });
    }

    let selected = doc.read(range.clone()).ok()?;
    // Case 1: Selection itself includes the delimiters -> unwrap.
    if selected.starts_with(open)
        && selected.ends_with(close)
        && selected.len() >= open.len() + close.len()
    {
        let inner = selected[open.len()..selected.len() - close.len()].to_string();
        let new_start = range.start;
        let new_end = new_start + inner.len() as u64;
        return Some(EditPlan {
            base_version: doc.version(),
            edits: vec![Edit { range, text: inner }],
            selection_after: Some((BytePos(new_start), BytePos(new_end))),
        });
    }

    // Case 2: Surrounding bytes immediately outside selection are delimiters -> unwrap.
    // Note: probing `range.start - open_len` or `range.end + close_len` may land inside a
    // neighboring multi-byte UTF-8 character; treat non-boundary errors as "not surrounded"
    // rather than aborting the wrap operation.
    if range.start >= open_len
        && range.end + close_len <= doc.len()
        && let (Ok(before), Ok(after)) = (
            doc.read(range.start - open_len..range.start),
            doc.read(range.end..range.end + close_len),
        )
        && before == open
        && after == close
    {
        let new_start = range.start - open_len;
        let new_end = new_start + selected.len() as u64;
        return Some(EditPlan {
            base_version: doc.version(),
            edits: vec![Edit {
                range: new_start..range.end + close_len,
                text: selected,
            }],
            selection_after: Some((BytePos(new_start), BytePos(new_end))),
        });
    }

    // Case 3: Wrap selection.
    let wrapped = format!("{open}{selected}{close}");
    let sel_start = range.start + open_len;
    let sel_end = sel_start + selected.len() as u64;
    Some(EditPlan {
        base_version: doc.version(),
        edits: vec![Edit {
            range,
            text: wrapped,
        }],
        selection_after: Some((BytePos(sel_start), BytePos(sel_end))),
    })
}

/// Inserts a Markdown hyperlink (`[text](url)`) or image (`![alt](path)`).
pub fn insert_link_or_image(doc: &Document, range: Range<u64>, is_image: bool) -> Option<EditPlan> {
    let selected = if range.is_empty() {
        String::new()
    } else {
        doc.read(range.clone()).ok()?
    };
    let bang = if is_image { "!" } else { "" };
    let text = format!("{bang}[{selected}]()");
    let caret = if selected.is_empty() {
        range.start + bang.len() as u64 + 1
    } else {
        range.start + bang.len() as u64 + 1 + selected.len() as u64 + 2
    };
    Some(EditPlan {
        base_version: doc.version(),
        edits: vec![Edit { range, text }],
        selection_after: Some((BytePos(caret), BytePos(caret))),
    })
}

/// Inserts a fenced block (code fence or `$$` math block) wrapping selection.
pub fn insert_fenced_block(
    doc: &Document,
    range: Range<u64>,
    fence: &str,
    newline: &str,
) -> Option<EditPlan> {
    let selected = if range.is_empty() {
        String::new()
    } else {
        doc.read(range.clone()).ok()?
    };
    let text = format!("{fence}{newline}{selected}{newline}{fence}");
    let caret = range.start + fence.len() as u64 + newline.len() as u64 + selected.len() as u64;
    Some(EditPlan {
        base_version: doc.version(),
        edits: vec![Edit { range, text }],
        selection_after: Some((BytePos(caret), BytePos(caret))),
    })
}

/// Inserts a GFM table with `cols` columns and `rows` data rows (default 3x4).
pub fn insert_table(
    doc: &Document,
    caret: u64,
    cols: usize,
    data_rows: usize,
    newline: &str,
) -> EditPlan {
    let cols = cols.clamp(1, 20);
    let data_rows = data_rows.clamp(1, 50);
    let mut out = String::new();
    // Header row
    out.push('|');
    for c in 1..=cols {
        out.push_str(&format!(" 列{c} |"));
    }
    out.push_str(newline);
    // Separator row
    out.push('|');
    for _ in 0..cols {
        out.push_str(" --- |");
    }
    for _ in 0..data_rows {
        out.push_str(newline);
        out.push('|');
        for _ in 0..cols {
            out.push_str("  |");
        }
    }
    let first_cell_caret = caret + 2;
    EditPlan {
        base_version: doc.version(),
        edits: vec![Edit {
            range: caret..caret,
            text: out,
        }],
        selection_after: Some((BytePos(first_cell_caret), BytePos(first_cell_caret))),
    }
}

/// Inserts a horizontal rule `---`.
pub fn insert_hr(doc: &Document, caret: u64, newline: &str) -> EditPlan {
    let text = format!("{newline}---{newline}");
    let next = caret + text.len() as u64;
    EditPlan {
        base_version: doc.version(),
        edits: vec![Edit {
            range: caret..caret,
            text,
        }],
        selection_after: Some((BytePos(next), BytePos(next))),
    }
}

/// Smart Enter for live preview editing:
/// - Inside fenced code blocks: inserts newline preserving current line indentation.
/// - Task lists / unordered lists / ordered lists: continues item (task items always
///   continue unchecked `- [ ] `) or exits the list on an empty item.
/// - Blockquotes (`> `): continues quote on non-empty lines, unwraps one `> ` level on empty.
/// - Headings (`# `): starts a new separated paragraph below (`\n\n`).
/// - Normal non-empty paragraphs: inserts `\n\n` so a single Enter starts a new visual
///   paragraph cleanly (while `Shift+Enter` inserts a single `\n` soft break).
pub fn smart_preview_enter(
    doc: &Document,
    caret: u64,
    newline: &str,
    in_code_block: bool,
) -> Option<EditPlan> {
    let (start, end, line) = line_bounds(doc, caret)?;
    let rel = (caret.saturating_sub(start) as usize).min(line.len());

    if in_code_block {
        let indent_len = line
            .bytes()
            .take_while(|&b| b == b' ' || b == b'\t')
            .count();
        let indent = &line[..indent_len.min(rel)];
        let insert = format!("{newline}{indent}");
        let next = caret + insert.len() as u64;
        return Some(EditPlan {
            base_version: doc.version(),
            edits: vec![Edit {
                range: caret..caret,
                text: insert,
            }],
            selection_after: Some((BytePos(next), BytePos(next))),
        });
    }

    if let Some(plan) = smart_list_enter(doc, caret, newline) {
        return Some(plan);
    }

    // `$$` + Enter -> expands into a multi-line display math block.
    if caret == end && line.trim() == "$$" {
        let insert = format!("{newline}{newline}$$");
        let mid = caret + newline.len() as u64;
        return Some(EditPlan {
            base_version: doc.version(),
            edits: vec![Edit {
                range: caret..caret,
                text: insert,
            }],
            selection_after: Some((BytePos(mid), BytePos(mid))),
        });
    }

    // ```` ```lang ```` + Enter -> expands into a fenced code block.
    if caret == end {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```")
            && !rest.contains('`')
        {
            let indent = &line[..line.len() - trimmed.len()];
            let insert = format!("{newline}{indent}{newline}{indent}```");
            let mid = caret + newline.len() as u64 + indent.len() as u64;
            return Some(EditPlan {
                base_version: doc.version(),
                edits: vec![Edit {
                    range: caret..caret,
                    text: insert,
                }],
                selection_after: Some((BytePos(mid), BytePos(mid))),
            });
        }
    }

    // Blockquote continuation / double-Enter exit.
    let indent_len = line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let indent = &line[..indent_len];
    let rest = &line[indent_len..];
    if rest.starts_with('>') {
        let mut prefix_end = 0usize;
        let bytes = rest.as_bytes();
        while prefix_end < bytes.len() && bytes[prefix_end] == b'>' {
            prefix_end += 1;
            if prefix_end < bytes.len() && bytes[prefix_end] == b' ' {
                prefix_end += 1;
            }
        }
        let quote_prefix = &rest[..prefix_end];
        let content = &rest[prefix_end..];
        if content.trim().is_empty() && caret == end {
            // Strip one `> ` level to exit one blockquote nesting level.
            let stripped = quote_prefix
                .strip_suffix("> ")
                .or_else(|| quote_prefix.strip_suffix('>'))
                .unwrap_or("");
            let new_line = format!("{indent}{stripped}");
            let next = start + new_line.len() as u64;
            return Some(EditPlan {
                base_version: doc.version(),
                edits: vec![Edit {
                    range: start..end,
                    text: new_line,
                }],
                selection_after: Some((BytePos(next), BytePos(next))),
            });
        }
        if rel >= indent_len + prefix_end {
            let insert = format!("{newline}{indent}{quote_prefix}");
            let next = caret + insert.len() as u64;
            return Some(EditPlan {
                base_version: doc.version(),
                edits: vec![Edit {
                    range: caret..caret,
                    text: insert,
                }],
                selection_after: Some((BytePos(next), BytePos(next))),
            });
        }
    }

    // Heading: Enter at end starts a fresh paragraph below; Enter at start inserts paragraph above.
    let h_level = current_heading_level(&line);
    if h_level > 0 {
        let content_start = start + u64::from(h_level) + 1;
        if caret <= content_start {
            let insert = format!("{newline}{newline}");
            let next = start + insert.len() as u64 + u64::from(h_level) + 1;
            return Some(EditPlan {
                base_version: doc.version(),
                edits: vec![Edit {
                    range: start..start,
                    text: insert,
                }],
                selection_after: Some((BytePos(next), BytePos(next))),
            });
        }
        let insert = format!("{newline}{newline}");
        let next = caret + insert.len() as u64;
        return Some(EditPlan {
            base_version: doc.version(),
            edits: vec![Edit {
                range: caret..caret,
                text: insert,
            }],
            selection_after: Some((BytePos(next), BytePos(next))),
        });
    }

    // Normal non-empty paragraph: single Enter creates a separated paragraph (`\n\n`).
    if !line.trim().is_empty() {
        let insert = format!("{newline}{newline}");
        let next = caret + insert.len() as u64;
        return Some(EditPlan {
            base_version: doc.version(),
            edits: vec![Edit {
                range: caret..caret,
                text: insert,
            }],
            selection_after: Some((BytePos(next), BytePos(next))),
        });
    }

    None
}

/// Smart Backspace at visual offset 0 of a block in preview mode:
/// - Heading (`# |Title`) -> downgrades to normal paragraph (`|Title`)
/// - Task item (`- [ ] |item`) -> strips checkbox to plain list item (`- |item`)
/// - List item (`- |item`, `1. |item`) -> strips list marker to normal paragraph
/// - Blockquote (`> |quote`) -> strips one `> ` nesting level
/// - Paragraph after a folded `\n\n` blank line -> removes the full `\n\n` separator
///   so Backspace seamlessly rejoins the previous paragraph in one step.
pub fn smart_preview_backspace(
    doc: &Document,
    caret: u64,
    in_code_block: bool,
) -> Option<EditPlan> {
    if in_code_block || caret == 0 {
        return None;
    }
    let (start, _end, line) = line_bounds(doc, caret)?;

    // 1. Heading at visual offset 0 (`# |Title`)
    let h_level = current_heading_level(&line);
    if h_level > 0 {
        let prefix_len = u64::from(h_level) + 1;
        if caret == start + prefix_len {
            return Some(EditPlan {
                base_version: doc.version(),
                edits: vec![Edit {
                    range: start..start + prefix_len,
                    text: String::new(),
                }],
                selection_after: Some((BytePos(start), BytePos(start))),
            });
        }
    }

    let indent_len = line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let rest = &line[indent_len..];
    let rest_start = start + indent_len as u64;

    // 2. Task list item at visual offset 0 (`- [ ] |item` -> `- |item`)
    for marker in [
        "- [ ] ", "- [x] ", "- [X] ", "* [ ] ", "* [x] ", "* [X] ", "+ [ ] ", "+ [x] ", "+ [X] ",
    ] {
        if rest.starts_with(marker) && caret == rest_start + marker.len() as u64 {
            let remove_start = rest_start + 2; // keep `- `
            let remove_end = rest_start + marker.len() as u64;
            return Some(EditPlan {
                base_version: doc.version(),
                edits: vec![Edit {
                    range: remove_start..remove_end,
                    text: String::new(),
                }],
                selection_after: Some((BytePos(remove_start), BytePos(remove_start))),
            });
        }
    }

    // 3. Unordered list item (`- |item`, `* |item`, `+ |item`) -> strip marker
    for marker in ["- ", "* ", "+ "] {
        if rest.starts_with(marker) && caret == rest_start + marker.len() as u64 {
            return Some(EditPlan {
                base_version: doc.version(),
                edits: vec![Edit {
                    range: start..rest_start + marker.len() as u64,
                    text: String::new(),
                }],
                selection_after: Some((BytePos(start), BytePos(start))),
            });
        }
    }

    // 4. Ordered list item (`1. |item` or `1) |item`) -> strip marker
    let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len > 0
        && let Some(delim) = rest.as_bytes().get(digits_len).copied()
        && (delim == b'.' || delim == b')')
        && rest.as_bytes().get(digits_len + 1) == Some(&b' ')
    {
        let marker_len = (digits_len + 2) as u64;
        if caret == rest_start + marker_len {
            return Some(EditPlan {
                base_version: doc.version(),
                edits: vec![Edit {
                    range: start..rest_start + marker_len,
                    text: String::new(),
                }],
                selection_after: Some((BytePos(start), BytePos(start))),
            });
        }
    }

    // 5. Blockquote (`> |text` or `> > |text`) -> strip one `> ` level
    if rest.starts_with('>') {
        let mut prefix_end = 0usize;
        let bytes = rest.as_bytes();
        while prefix_end < bytes.len() && bytes[prefix_end] == b'>' {
            prefix_end += 1;
            if prefix_end < bytes.len() && bytes[prefix_end] == b' ' {
                prefix_end += 1;
            }
        }
        if caret == rest_start + prefix_end as u64 {
            let remove_len = if rest[..prefix_end].ends_with("> ") {
                2u64
            } else {
                1u64
            };
            let remove_start = caret - remove_len;
            return Some(EditPlan {
                base_version: doc.version(),
                edits: vec![Edit {
                    range: remove_start..caret,
                    text: String::new(),
                }],
                selection_after: Some((BytePos(remove_start), BytePos(remove_start))),
            });
        }
    }

    // 6. Paragraph at line start preceded by a folded `\n\n` or `\r\n\r\n` separator
    if caret == start {
        let win_start = start.saturating_sub(4);
        if let Ok((actual, prev_win)) = doc.read_window(win_start..start)
            && let Some(prev) = prev_win.get(..(start - actual.start) as usize)
        {
            let sep_len = if prev.ends_with("\r\n\r\n") {
                4u64
            } else if prev.ends_with("\n\n") {
                2u64
            } else {
                0u64
            };
            if sep_len > 0 {
                let join_pos = start - sep_len;
                return Some(EditPlan {
                    base_version: doc.version(),
                    edits: vec![Edit {
                        range: join_pos..start,
                        text: String::new(),
                    }],
                    selection_after: Some((BytePos(join_pos), BytePos(join_pos))),
                });
            }
        }
    }

    None
}

/// Exits a fenced code block (`Ctrl+Enter`) by inserting a new paragraph right after
/// `block_end` and placing the caret in it.
pub fn exit_code_block(doc: &Document, block_end: u64, newline: &str) -> EditPlan {
    let at = block_end.min(doc.len());
    let has_trailing_nl = at > 0 && doc.read(at - 1..at).ok().as_deref() == Some("\n");
    let insert = if has_trailing_nl {
        newline.to_string()
    } else {
        format!("{newline}{newline}")
    };
    let next = at + insert.len() as u64;
    EditPlan {
        base_version: doc.version(),
        edits: vec![Edit {
            range: at..at,
            text: insert,
        }],
        selection_after: Some((BytePos(next), BytePos(next))),
    }
}

/// Smart Enter for lists and task lists:
/// - On a non-empty list/task item, inserts a newline plus the next item prefix
///   (incrementing ordered list numbers; task lists continue with `- [ ] `).
/// - On an empty list/task item (second Enter), removes the empty marker to exit
///   the list in a single undoable step.
pub fn smart_list_enter(doc: &Document, caret: u64, newline: &str) -> Option<EditPlan> {
    let (start, end, line) = line_bounds(doc, caret)?;
    let rel = (caret.saturating_sub(start) as usize).min(line.len());
    let indent_len = line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let indent = &line[..indent_len];
    let rest = &line[indent_len..];

    // Task list: `- [ ] `, `- [x] `, `- [X] `, `* [ ] `, `+ [ ] `
    for marker in [
        "- [ ] ", "- [x] ", "- [X] ", "* [ ] ", "* [x] ", "* [X] ", "+ [ ] ", "+ [x] ", "+ [X] ",
    ] {
        if let Some(content) = rest.strip_prefix(marker) {
            if content.trim().is_empty() && caret == end {
                return Some(EditPlan {
                    base_version: doc.version(),
                    edits: vec![Edit {
                        range: start..end,
                        text: String::new(),
                    }],
                    selection_after: Some((BytePos(start), BytePos(start))),
                });
            }
            if rel < indent_len + marker.len() {
                return None;
            }
            let bullet = &marker[..1];
            let insert = format!("{newline}{indent}{bullet} [ ] ");
            let next = caret + insert.len() as u64;
            return Some(EditPlan {
                base_version: doc.version(),
                edits: vec![Edit {
                    range: caret..caret,
                    text: insert,
                }],
                selection_after: Some((BytePos(next), BytePos(next))),
            });
        }
    }

    // Unordered list: `- `, `* `, `+ `
    for marker in ["- ", "* ", "+ "] {
        if let Some(content) = rest.strip_prefix(marker) {
            if content.trim().is_empty() && caret == end {
                return Some(EditPlan {
                    base_version: doc.version(),
                    edits: vec![Edit {
                        range: start..end,
                        text: String::new(),
                    }],
                    selection_after: Some((BytePos(start), BytePos(start))),
                });
            }
            if rel < indent_len + marker.len() {
                return None;
            }
            let insert = format!("{newline}{indent}{marker}");
            let next = caret + insert.len() as u64;
            return Some(EditPlan {
                base_version: doc.version(),
                edits: vec![Edit {
                    range: caret..caret,
                    text: insert,
                }],
                selection_after: Some((BytePos(next), BytePos(next))),
            });
        }
    }

    // Ordered list: `1. ` or `1) `
    let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len > 0
        && let Some(delim) = rest.as_bytes().get(digits_len).copied()
        && (delim == b'.' || delim == b')')
        && rest.as_bytes().get(digits_len + 1) == Some(&b' ')
    {
        let num = rest[..digits_len].parse::<u64>().ok()?;
        let content = &rest[digits_len + 2..];
        if content.trim().is_empty() && caret == end {
            return Some(EditPlan {
                base_version: doc.version(),
                edits: vec![Edit {
                    range: start..end,
                    text: String::new(),
                }],
                selection_after: Some((BytePos(start), BytePos(start))),
            });
        }
        if rel < indent_len + digits_len + 2 {
            return None;
        }
        let delim_ch = delim as char;
        let insert = format!("{newline}{indent}{}{delim_ch} ", num.saturating_add(1));
        let next = caret + insert.len() as u64;
        return Some(EditPlan {
            base_version: doc.version(),
            edits: vec![Edit {
                range: caret..caret,
                text: insert,
            }],
            selection_after: Some((BytePos(next), BytePos(next))),
        });
    }

    None
}

/// Moves the current line up or down by swapping it with its neighbor line.
pub fn move_line(doc: &Document, caret: u64, up: bool, newline: &str) -> Option<EditPlan> {
    let (cur_start, _, cur_next, _) = line_span(doc, caret)?;
    let (a_start, b_start, b_end_raw) = if up {
        if cur_start == 0 {
            return None;
        }
        let (prev_start, _, _, _) = line_span(doc, cur_start.saturating_sub(1))?;
        (prev_start, cur_start, cur_next)
    } else {
        if cur_next >= doc.len() {
            return None;
        }
        let (next_start, _, next_next, _) = line_span(doc, cur_next)?;
        (cur_start, next_start, next_next)
    };
    let a_raw = doc.read(a_start..b_start).ok()?;
    let b_raw = doc.read(b_start..b_end_raw).ok()?;
    let a_text = a_raw.trim_end_matches(['\r', '\n']);
    let b_text = b_raw.trim_end_matches(['\r', '\n']);
    let b_trailing = &b_raw[b_text.len()..];
    let sep = if a_raw.len() > a_text.len() {
        &a_raw[a_text.len()..]
    } else {
        newline
    };
    let swapped = format!("{b_text}{sep}{a_text}{b_trailing}");
    let offset_in_cur = caret.saturating_sub(if up { b_start } else { a_start });
    let new_caret = if up {
        a_start + offset_in_cur.min(b_text.len() as u64)
    } else {
        a_start + b_text.len() as u64 + sep.len() as u64 + offset_in_cur.min(a_text.len() as u64)
    };
    Some(EditPlan {
        base_version: doc.version(),
        edits: vec![Edit {
            range: a_start..b_end_raw,
            text: swapped,
        }],
        selection_after: Some((BytePos(new_caret), BytePos(new_caret))),
    })
}

/// Returns the byte range of the current line (`Ctrl+L`).
pub fn select_line_range(doc: &Document, caret: u64) -> Option<Range<u64>> {
    let (start, end, _) = line_bounds(doc, caret)?;
    Some(start..end)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Space,
    Word,
    Cjk,
    Punct,
}

fn is_cjk_ideograph_or_kana(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2FA1F
    )
}

fn grapheme_class(g: &str) -> CharClass {
    let Some(ch) = g.chars().next() else {
        return CharClass::Punct;
    };
    if ch.is_whitespace() {
        CharClass::Space
    } else if g.contains('\u{20E3}') || g.contains('\u{200D}') {
        // Keycap sequences (e.g. `1️⃣`) and ZWJ emoji clusters are standalone symbols.
        CharClass::Punct
    } else if is_cjk_ideograph_or_kana(ch) {
        CharClass::Cjk
    } else if ch.is_alphanumeric() || ch == '_' {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}

/// Returns the word range around `caret` for double-click selection, respecting
/// extended grapheme clusters, Unicode words, BMP/supplementary CJK runs, and Emoji.
pub fn word_range_at(doc: &Document, caret: u64) -> Option<Range<u64>> {
    use unicode_segmentation::UnicodeSegmentation;
    let (start, _end, line) = line_bounds(doc, caret)?;
    if line.is_empty() {
        return Some(start..start);
    }
    let rel = (caret.saturating_sub(start) as usize).min(line.len());
    let clusters: Vec<(usize, usize, CharClass)> = line
        .grapheme_indices(true)
        .map(|(i, g)| (i, i + g.len(), grapheme_class(g)))
        .collect();
    if clusters.is_empty() {
        return Some(start..start);
    }
    let idx = clusters
        .iter()
        .position(|&(s, e, _)| rel >= s && rel < e)
        .unwrap_or(clusters.len() - 1);
    let cls = clusters[idx].2;
    let mut lo = idx;
    while lo > 0 && clusters[lo - 1].2 == cls {
        lo -= 1;
    }
    let mut hi = idx;
    while hi + 1 < clusters.len() && clusters[hi + 1].2 == cls {
        hi += 1;
    }
    Some(start + clusters[lo].0 as u64..start + clusters[hi].1 as u64)
}

/// Computes the next or previous word boundary from `caret` (`Ctrl+Left` / `Ctrl+Right`),
/// preserving extended grapheme clusters across combining marks, multi-scalar emoji, and
/// repeated Regional Indicator flags without splitting at fixed byte windows.
pub fn word_step(doc: &Document, caret: u64, forward: bool) -> u64 {
    const MAX_GRAPHEMES: usize = 256;
    let len = doc.len();
    let clamped = caret.min(len);
    if forward {
        if clamped >= len {
            return len;
        }
        let Ok(first_end) = doc.next_grapheme(clamped) else {
            return clamped;
        };
        if first_end <= clamped {
            return clamped;
        }
        let Ok(first_g) = doc.read(clamped..first_end) else {
            return first_end;
        };
        if first_g.starts_with('\r') || first_g.starts_with('\n') {
            return first_end;
        }
        let mut pos = first_end;
        let mut cur_class = grapheme_class(&first_g);
        let mut steps = 1usize;
        if cur_class == CharClass::Space {
            while pos < len && steps < MAX_GRAPHEMES {
                let Ok(next) = doc.next_grapheme(pos) else {
                    break;
                };
                if next <= pos {
                    break;
                }
                let Ok(g) = doc.read(pos..next) else {
                    break;
                };
                if g.starts_with('\r') || g.starts_with('\n') {
                    return pos;
                }
                let cls = grapheme_class(&g);
                if cls != CharClass::Space {
                    cur_class = cls;
                    pos = next;
                    steps += 1;
                    break;
                }
                pos = next;
                steps += 1;
            }
            if cur_class == CharClass::Space {
                return pos;
            }
        }
        while pos < len && steps < MAX_GRAPHEMES {
            let Ok(next) = doc.next_grapheme(pos) else {
                break;
            };
            if next <= pos {
                break;
            }
            let Ok(g) = doc.read(pos..next) else {
                break;
            };
            if g.starts_with('\r') || g.starts_with('\n') || grapheme_class(&g) != cur_class {
                break;
            }
            pos = next;
            steps += 1;
        }
        pos.min(len)
    } else {
        if clamped == 0 {
            return 0;
        }
        let Ok(first_start) = doc.previous_grapheme(clamped) else {
            return clamped;
        };
        if first_start >= clamped {
            return clamped;
        }
        let Ok(first_g) = doc.read(first_start..clamped) else {
            return first_start;
        };
        if first_g.starts_with('\n') || first_g.starts_with('\r') {
            return first_start;
        }
        let mut pos = first_start;
        let mut cur_class = grapheme_class(&first_g);
        let mut steps = 1usize;
        if cur_class == CharClass::Space {
            while pos > 0 && steps < MAX_GRAPHEMES {
                let Ok(prev) = doc.previous_grapheme(pos) else {
                    break;
                };
                if prev >= pos {
                    break;
                }
                let Ok(g) = doc.read(prev..pos) else {
                    break;
                };
                if g.starts_with('\n') || g.starts_with('\r') {
                    return pos;
                }
                let cls = grapheme_class(&g);
                if cls != CharClass::Space {
                    cur_class = cls;
                    pos = prev;
                    steps += 1;
                    break;
                }
                pos = prev;
                steps += 1;
            }
            if cur_class == CharClass::Space {
                return pos;
            }
        }
        while pos > 0 && steps < MAX_GRAPHEMES {
            let Ok(prev) = doc.previous_grapheme(pos) else {
                break;
            };
            if prev >= pos {
                break;
            }
            let Ok(g) = doc.read(prev..pos) else {
                break;
            };
            if g.starts_with('\n') || g.starts_with('\r') || grapheme_class(&g) != cur_class {
                break;
            }
            pos = prev;
            steps += 1;
        }
        pos
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heading_levels_and_adjust_single_step_undo() {
        let mut doc = Document::new("标题测试");
        let plan = set_heading_level(&doc, 0, 2).unwrap();
        doc.apply_plan(plan).unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "## 标题测试");

        let plan = adjust_heading_level(&doc, 3, true).unwrap();
        doc.apply_plan(plan).unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "# 标题测试");

        let plan = set_heading_level(&doc, 2, 0).unwrap();
        doc.apply_plan(plan).unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "标题测试");

        doc.undo().unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "# 标题测试");
    }

    #[test]
    fn inline_wrap_toggles_both_selected_and_surrounding_delimiters() {
        let mut doc = Document::new("hello world");
        let plan = toggle_inline_wrap(&doc, 6..11, "**", "**").unwrap();
        let (_, sel) = doc.apply_plan(plan).unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "hello **world**");
        let (a, b) = sel.unwrap();
        assert_eq!(doc.read(a.0..b.0).unwrap(), "world");

        // Toggling again with inner selection unwraps surrounding `**`.
        let plan2 = toggle_inline_wrap(&doc, a.0..b.0, "**", "**").unwrap();
        doc.apply_plan(plan2).unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "hello world");

        // Underline `<u>...</u>` toggle roundtrip.
        let plan3 = toggle_inline_wrap(&doc, 0..5, "<u>", "</u>").unwrap();
        doc.apply_plan(plan3).unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "<u>hello</u> world");
    }

    #[test]
    fn smart_list_enter_continues_and_double_enter_exits_in_one_undo() {
        let mut doc = Document::new("1. 第一项");
        let end = doc.len();
        let plan = smart_list_enter(&doc, end, "\n").unwrap();
        let (_, sel) = doc.apply_plan(plan).unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "1. 第一项\n2. ");

        // Second Enter on empty `2. ` exits the list.
        let caret = sel.unwrap().1.0;
        let exit_plan = smart_list_enter(&doc, caret, "\n").unwrap();
        doc.apply_plan(exit_plan).unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "1. 第一项\n");

        // Single undo restores `2. `.
        doc.undo().unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "1. 第一项\n2. ");
    }

    #[test]
    fn task_list_continue_and_toggle_status() {
        let mut doc = Document::new("- [x] 完成任务");
        let plan = smart_list_enter(&doc, doc.len(), "\n").unwrap();
        doc.apply_plan(plan).unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "- [x] 完成任务\n- [ ] ");

        let toggle = toggle_task_status(&doc, 2).unwrap();
        doc.apply_plan(toggle).unwrap();
        assert!(
            doc.read(0..doc.len())
                .unwrap()
                .starts_with("- [ ] 完成任务")
        );
    }

    #[test]
    fn move_line_up_and_down_swaps_cleanly() {
        let mut doc = Document::new("第一行\n第二行\n第三行");
        let pos = "第一行\n".len() as u64;
        let up = move_line(&doc, pos, true, "\n").unwrap();
        doc.apply_plan(up).unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "第二行\n第一行\n第三行");

        let down = move_line(&doc, 0, false, "\n").unwrap();
        doc.apply_plan(down).unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "第一行\n第二行\n第三行");
    }

    #[test]
    fn insert_table_creates_valid_gfm_grid() {
        let mut doc = Document::new("");
        let plan = insert_table(&doc, 0, 3, 2, "\n");
        doc.apply_plan(plan).unwrap();
        let text = doc.read(0..doc.len()).unwrap();
        assert_eq!(text.lines().count(), 4);
        assert!(text.starts_with("| 列1 | 列2 | 列3 |"));
    }

    #[test]
    fn smart_enter_and_backspace_handle_block_transitions() {
        // Paragraph single-Enter creates separated paragraph, Backspace at 0 rejoins it.
        let mut doc = Document::new("第一段");
        let plan = smart_preview_enter(&doc, doc.len(), "\n", false).unwrap();
        let (_, sel) = doc.apply_plan(plan).unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "第一段\n\n");
        let join = smart_preview_backspace(&doc, sel.unwrap().1.0, false).unwrap();
        doc.apply_plan(join).unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "第一段");

        // Heading Backspace at visual 0 downgrades cleanly to paragraph.
        let mut hdoc = Document::new("## 章节");
        let down = smart_preview_backspace(&hdoc, 3, false).unwrap();
        hdoc.apply_plan(down).unwrap();
        assert_eq!(hdoc.read(0..hdoc.len()).unwrap(), "章节");

        // Task item Backspace at visual 0 strips checkbox first, then bullet.
        let mut tdoc = Document::new("- [ ] 待办");
        let step1 = smart_preview_backspace(&tdoc, 6, false).unwrap();
        let (_, sel1) = tdoc.apply_plan(step1).unwrap();
        assert_eq!(tdoc.read(0..tdoc.len()).unwrap(), "- 待办");
        let step2 = smart_preview_backspace(&tdoc, sel1.unwrap().1.0, false).unwrap();
        tdoc.apply_plan(step2).unwrap();
        assert_eq!(tdoc.read(0..tdoc.len()).unwrap(), "待办");

        // Blockquote Enter continues, second Enter exits.
        let mut qdoc = Document::new("> 引用内容");
        let q1 = smart_preview_enter(&qdoc, qdoc.len(), "\n", false).unwrap();
        let (_, qsel) = qdoc.apply_plan(q1).unwrap();
        assert_eq!(qdoc.read(0..qdoc.len()).unwrap(), "> 引用内容\n> ");
        let q2 = smart_preview_enter(&qdoc, qsel.unwrap().1.0, "\n", false).unwrap();
        qdoc.apply_plan(q2).unwrap();
        assert_eq!(qdoc.read(0..qdoc.len()).unwrap(), "> 引用内容\n");

        // Code block Enter preserves indentation.
        let mut cdoc = Document::new("    let x = 1;");
        let c1 = smart_preview_enter(&cdoc, cdoc.len(), "\n", true).unwrap();
        cdoc.apply_plan(c1).unwrap();
        assert_eq!(cdoc.read(0..cdoc.len()).unwrap(), "    let x = 1;\n    ");

        // `$$` + Enter expands into a multi-line display math block with caret on middle line.
        let mut mdoc = Document::new("$$");
        let m1 = smart_preview_enter(&mdoc, mdoc.len(), "\n", false).unwrap();
        let (_, msel) = mdoc.apply_plan(m1).unwrap();
        assert_eq!(mdoc.read(0..mdoc.len()).unwrap(), "$$\n\n$$");
        assert_eq!(msel.unwrap().1.0, 3);
    }

    #[test]
    fn word_selection_and_word_step_handle_cjk_ascii_and_emoji() {
        let doc = Document::new("hello 中文测试 😀 world_123");
        let r_hello = word_range_at(&doc, 2).unwrap();
        assert_eq!(doc.read(r_hello).unwrap(), "hello");

        let zh_pos = "hello ".len() as u64 + 3;
        let r_zh = word_range_at(&doc, zh_pos).unwrap();
        assert_eq!(doc.read(r_zh).unwrap(), "中文测试");

        let s1 = word_step(&doc, 0, true);
        assert_eq!(doc.read(0..s1).unwrap(), "hello");
        let s2 = word_step(&doc, s1, true);
        assert_eq!(doc.read(s1..s2).unwrap(), " 中文测试");
        let back = word_step(&doc, doc.len(), false);
        assert_eq!(doc.read(back..doc.len()).unwrap(), "world_123");
    }

    #[test]
    fn inline_wrap_succeeds_adjacent_to_multibyte_and_supplementary_chars() {
        let mut doc = Document::new("𠮷hello𠮷 中文world🥰");
        let start = "𠮷".len() as u64;
        let end = start + "hello".len() as u64;
        let plan = toggle_inline_wrap(&doc, start..end, "**", "**").expect("must wrap next to 𠮷");
        let (_, sel) = doc.apply_plan(plan).unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "𠮷**hello**𠮷 中文world🥰");
        let (a, b) = sel.unwrap();
        assert_eq!(doc.read(a.0..b.0).unwrap(), "hello");

        // Unwrap surrounding `**` still works next to 𠮷.
        let unwrap = toggle_inline_wrap(&doc, a.0..b.0, "**", "**").expect("must unwrap");
        doc.apply_plan(unwrap).unwrap();
        assert_eq!(doc.read(0..doc.len()).unwrap(), "𠮷hello𠮷 中文world🥰");

        // Multi-byte tag delimiters `<u>...</u>` next to CJK and emoji.
        let w_start = "𠮷hello𠮷 中文".len() as u64;
        let w_end = w_start + "world".len() as u64;
        let u_plan = toggle_inline_wrap(&doc, w_start..w_end, "<u>", "</u>")
            .expect("must wrap <u> next to CJK/emoji");
        doc.apply_plan(u_plan).unwrap();
        assert_eq!(
            doc.read(0..doc.len()).unwrap(),
            "𠮷hello𠮷 中文<u>world</u>🥰"
        );
    }

    #[test]
    fn word_ops_respect_grapheme_clusters_and_supplementary_cjk() {
        // Combining marks must never be split by word_step or word_range_at.
        let comb = Document::new("café cafe\u{301} a\u{308}\u{301} 1️⃣");
        let s1 = word_step(&comb, 0, true);
        assert_eq!(comb.read(0..s1).unwrap(), "café");
        let s2 = word_step(&comb, s1, true);
        assert_eq!(comb.read(s1..s2).unwrap(), " cafe\u{301}");
        let s3 = word_step(&comb, s2, true);
        assert_eq!(comb.read(s2..s3).unwrap(), " a\u{308}\u{301}");
        let s4 = word_step(&comb, s3, true);
        assert_eq!(comb.read(s3..s4).unwrap(), " 1️⃣");

        // Backward word_step also respects grapheme clusters.
        let b1 = word_step(&comb, comb.len(), false);
        assert_eq!(comb.read(b1..comb.len()).unwrap(), "1️⃣");
        let b2 = word_step(&comb, b1, false);
        assert_eq!(comb.read(b2..b1).unwrap(), "a\u{308}\u{301} ");

        // Double-click word_range_at never splits combining marks or keycaps.
        let nfd_pos = "café ".len() as u64 + 2;
        assert_eq!(
            comb.read(word_range_at(&comb, nfd_pos).unwrap()).unwrap(),
            "cafe\u{301}"
        );
        let keycap_pos = comb.len() - "1️⃣".len() as u64;
        assert_eq!(
            comb.read(word_range_at(&comb, keycap_pos).unwrap())
                .unwrap(),
            "1️⃣"
        );

        // Supplementary CJK Extension B (`𠮷`, `𠀀`, `𪚥`) belongs to Cjk class with BMP CJK.
        let cjk = Document::new("姓名 𠮷野 𠀀𪚥 🥰 👨‍👩‍👧‍👦");
        let yoshino = "姓名 ".len() as u64;
        assert_eq!(
            cjk.read(word_range_at(&cjk, yoshino).unwrap()).unwrap(),
            "𠮷野"
        );
        let ext_b = "姓名 𠮷野 ".len() as u64;
        assert_eq!(
            cjk.read(word_range_at(&cjk, ext_b).unwrap()).unwrap(),
            "𠀀𪚥"
        );
    }
}
