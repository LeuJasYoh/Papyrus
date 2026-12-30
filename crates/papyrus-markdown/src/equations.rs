// SPDX-License-Identifier: MIT
//! Document-scoped math numbering, cross-references, multiline environments,
//! document-level macros, and source-ranged diagnostics.
//!
//! Only derived math payloads change; original delimiters and UTF-8 byte ranges
//! remain intact for editing.

use pulldown_cmark::Event;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// Maximum number of document-level macro definitions tracked per document.
const MAX_DOC_MACROS: usize = 256;
/// Maximum byte length of a single document-level macro definition.
const MAX_MACRO_DEF_BYTES: usize = 2048;

/// Structured diagnostic category emitted during document-scoped math resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MathDiagnosticKind {
    DuplicateLabel { key: String },
    UnresolvedReference { key: String },
    AmbiguousReference { key: String },
    InvalidLabelKey { raw: String },
    MacroLimitExceeded,
}

/// Source-ranged math diagnostic pointing back to UTF-8 byte offsets in the document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MathDiagnostic {
    pub source: Range<u64>,
    pub kind: MathDiagnosticKind,
    pub message: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MacroKind {
    New,
    Renew,
    Provide,
    Def,
    DeclareOp,
}

#[derive(Clone)]
struct MacroDef {
    event_idx: usize,
    name: String,
    kind: MacroKind,
    /// Normalized RaTeX/KaTeX-compatible definition string emitted as a prefix.
    emitted: String,
}

#[derive(Clone)]
struct RowPlan {
    start: usize,
    end: usize,
    label_span: Option<(usize, usize, String)>,
    number: Option<String>,
    has_manual_tag: bool,
}

#[derive(Clone)]
enum EnvPlan {
    Single {
        body_start: usize,
        body_end: usize,
        label_span: Option<(usize, usize, String)>,
        number: Option<String>,
        has_manual_tag: bool,
    },
    MultiRow {
        body_start: usize,
        body_end: usize,
        rows: Vec<RowPlan>,
    },
}

#[derive(Default)]
pub(crate) struct Equations {
    /// `Some(num)` for uniquely defined labels, `None` for duplicated (ambiguous) labels.
    labels: HashMap<String, Option<String>>,
    next: usize,
    macros: Vec<MacroDef>,
    env_plans: HashMap<usize, EnvPlan>,
    diagnostics: Vec<MathDiagnostic>,
    macro_limit_reported: bool,
}

/// Fast pre-filter: whether a document may contain equation labels, references,
/// numbered environments, or document-level macros.
pub(crate) fn document_needs_pass(text: &str) -> bool {
    [
        r"\label{",
        r"\ref{",
        r"\eqref{",
        r"\newcommand",
        r"\renewcommand",
        r"\providecommand",
        r"\DeclareMathOperator",
        r"\def\",
        r"\def ",
        r"\gdef\",
        r"\gdef ",
        r"\begin{equation",
        r"\begin{align",
        r"\begin{gather",
        r"\begin{eqnarray",
        r"\begin{multline",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

/// Fast pre-filter: whether a document contains document-level macro definitions.
pub(crate) fn doc_has_macros(text: &str) -> bool {
    [
        r"\newcommand",
        r"\renewcommand",
        r"\providecommand",
        r"\DeclareMathOperator",
        r"\def\",
        r"\def ",
        r"\gdef\",
        r"\gdef ",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

/// Fast pre-filter: whether a document contains equation labels or numbered environments.
pub(crate) fn doc_has_eq_labels(text: &str) -> bool {
    [
        r"\label{",
        r"\begin{equation",
        r"\begin{align",
        r"\begin{gather",
        r"\begin{eqnarray",
        r"\begin{multline",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

/// Fast pre-filter for incremental reparsing: whether an edit window requires
/// falling back to a full-document pass so numbering or macros stay consistent.
pub(crate) fn window_requires_full_reparse(
    old_window: &str,
    new_window: &str,
    doc_macros: bool,
    doc_labels: bool,
) -> bool {
    let touches_macro_or_eq = |s: &str| {
        [
            r"\label{",
            r"\newcommand",
            r"\renewcommand",
            r"\providecommand",
            r"\DeclareMathOperator",
            r"\def\",
            r"\def ",
            r"\gdef\",
            r"\gdef ",
            r"\begin{equation",
            r"\begin{align",
            r"\begin{gather",
            r"\begin{eqnarray",
            r"\begin{multline",
        ]
        .iter()
        .any(|needle| s.contains(needle))
    };
    if touches_macro_or_eq(old_window) || touches_macro_or_eq(new_window) {
        return true;
    }
    if doc_labels && (new_window.contains(r"\eqref{") || new_window.contains(r"\ref{")) {
        return true;
    }
    doc_macros
        && (new_window.contains('$') || new_window.contains(r"\(") || new_window.contains(r"\["))
}

fn is_valid_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ':' | '.' | '-' | '_'))
}

fn argument<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let value = s.strip_prefix(prefix)?.strip_suffix('}')?;
    is_valid_key(value).then_some(value)
}

fn definition(s: &str) -> Option<(&str, &str, Option<&str>)> {
    let (body, suffix) = s.trim().split_once(r"\label{")?;
    let key = argument(suffix, "")?;
    let body = body.trim_end();
    let (formula, tag) = match body.split_once(r"\tag{") {
        Some((f, t)) => (f.trim_end(), Some(argument(t, "")?)),
        None => (body, None),
    };
    // A trailing label inside an incomplete group or unclosed environment is not a definition.
    let mut brace_depth = 0usize;
    let mut env_depth = 0usize;
    let bytes = formula.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'\\' => {
                if formula[i..].starts_with(r"\begin{")
                    && let Some(close) = find_matching_brace(formula, i + r"\begin".len())
                {
                    let env_name = &formula[i + r"\begin{".len()..close];
                    // Numbered/multiline outer environments handle their own labels and numbering.
                    if classify_outer_env(env_name).is_some() {
                        return None;
                    }
                    env_depth += 1;
                    i = close + 1;
                    continue;
                }
                if formula[i..].starts_with(r"\end{")
                    && let Some(close) = find_matching_brace(formula, i + r"\end".len())
                {
                    env_depth = env_depth.checked_sub(1)?;
                    i = close + 1;
                    continue;
                }
                if i + 1 >= bytes.len() {
                    return None;
                }
                i += 2;
                continue;
            }
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.checked_sub(1)?,
            _ => {}
        }
        i += 1;
    }
    if brace_depth != 0
        || env_depth != 0
        || formula.is_empty()
        || formula.ends_with('\\')
        || [
            r"\tag",
            r"\newcommand",
            r"\renewcommand",
            r"\providecommand",
            r"\DeclareMathOperator",
            r"\def",
            r"\gdef",
        ]
        .iter()
        .any(|p| formula.contains(p))
    {
        return None;
    }
    Some((formula, key, tag))
}

/// Find the matching `}` for an opening `{` at `open_idx`, respecting `\` escapes.
fn find_matching_brace(s: &str, open_idx: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.get(open_idx) != Some(&b'{') {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i += 2;
                continue;
            }
            b'{' => depth += 1,
            b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn skip_ws(s: &str, mut i: usize) -> usize {
    let bytes = s.as_bytes();
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// Read a TeX control sequence name starting at `\` (returns `(name_without_backslash, next_idx)`).
fn parse_cs_name(s: &str, backslash_idx: usize) -> Option<(&str, usize)> {
    let bytes = s.as_bytes();
    if bytes.get(backslash_idx) != Some(&b'\\') {
        return None;
    }
    let start = backslash_idx + 1;
    let first = *bytes.get(start)?;
    if first.is_ascii_alphabetic() {
        let mut end = start + 1;
        while end < bytes.len() && bytes[end].is_ascii_alphabetic() {
            end += 1;
        }
        Some((&s[start..end], end))
    } else {
        None
    }
}

/// Parse all top-level macro definitions inside `s`, returning `(definitions, spans_to_strip)`.
fn extract_macros(s: &str, event_idx: usize) -> (Vec<MacroDef>, Vec<Range<usize>>) {
    let mut defs = Vec::new();
    let mut spans = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut brace_depth = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'{' {
            brace_depth += 1;
            i += 1;
            continue;
        }
        if bytes[i] == b'}' {
            brace_depth = brace_depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if brace_depth == 0
            && bytes[i] == b'\\'
            && let Some((cmd, after_cmd)) = parse_cs_name(s, i)
            && let Some((def, end)) = parse_one_macro(s, i, cmd, after_cmd, event_idx)
        {
            if def.emitted.len() <= MAX_MACRO_DEF_BYTES {
                defs.push(def);
                spans.push(i..end);
            }
            i = end;
            continue;
        }
        if bytes[i] == b'\\' {
            i += 2;
        } else {
            i += 1;
        }
    }
    (defs, spans)
}

fn parse_one_macro(
    s: &str,
    start: usize,
    cmd: &str,
    after_cmd: usize,
    event_idx: usize,
) -> Option<(MacroDef, usize)> {
    let bytes = s.as_bytes();
    let kind = match cmd {
        "newcommand" => MacroKind::New,
        "renewcommand" => MacroKind::Renew,
        "providecommand" => MacroKind::Provide,
        "DeclareMathOperator" => MacroKind::DeclareOp,
        "def" | "gdef" => MacroKind::Def,
        _ => return None,
    };
    let mut pos = after_cmd;
    let starred = matches!(
        kind,
        MacroKind::New | MacroKind::Renew | MacroKind::Provide | MacroKind::DeclareOp
    ) && bytes.get(pos) == Some(&b'*');
    if starred {
        pos += 1;
    }
    pos = skip_ws(s, pos);

    match kind {
        MacroKind::New | MacroKind::Renew | MacroKind::Provide => {
            let name = if bytes.get(pos) == Some(&b'{') {
                let close = find_matching_brace(s, pos)?;
                let inner = s[pos + 1..close].trim();
                let (cs, cs_end) = parse_cs_name(inner, 0)?;
                if cs_end != inner.len() {
                    return None;
                }
                pos = close + 1;
                cs.to_owned()
            } else {
                let (cs, cs_end) = parse_cs_name(s, pos)?;
                pos = cs_end;
                cs.to_owned()
            };
            // Optional [nargs] (and optional [default] ignored by RaTeX if present).
            let mut nargs_spec = String::new();
            for idx in 0..2 {
                let next = skip_ws(s, pos);
                if bytes.get(next) == Some(&b'[') {
                    let rel_end = s[next + 1..].find(']')?;
                    if idx == 0 {
                        let count = s[next + 1..next + 1 + rel_end].trim();
                        if !count.is_empty() && count.bytes().all(|b| b.is_ascii_digit()) {
                            nargs_spec = format!("[{count}]");
                        }
                    }
                    pos = next + 1 + rel_end + 1;
                } else {
                    break;
                }
            }
            pos = skip_ws(s, pos);
            let close = find_matching_brace(s, pos)?;
            let body = &s[pos + 1..close];
            let end = close + 1;
            // Use `\providecommand` as the emitted carrier: RaTeX accepts it for both
            // brand-new and redefined commands without throwing exists/missing errors.
            let emitted = format!(r"\providecommand{{\{name}}}{nargs_spec}{{{body}}}");
            Some((
                MacroDef {
                    event_idx,
                    name,
                    kind,
                    emitted,
                },
                end,
            ))
        }
        MacroKind::DeclareOp => {
            let close_name = find_matching_brace(s, pos)?;
            let inner = s[pos + 1..close_name].trim();
            let (cs, cs_end) = parse_cs_name(inner, 0)?;
            if cs_end != inner.len() {
                return None;
            }
            pos = skip_ws(s, close_name + 1);
            let close_body = find_matching_brace(s, pos)?;
            let body = &s[pos + 1..close_body];
            let end = close_body + 1;
            let op_cmd = if starred {
                r"\operatorname*"
            } else {
                r"\operatorname"
            };
            let emitted = format!(r"\providecommand{{\{cs}}}{{{op_cmd}{{{body}}}}}");
            Some((
                MacroDef {
                    event_idx,
                    name: cs.to_owned(),
                    kind,
                    emitted,
                },
                end,
            ))
        }
        MacroKind::Def => {
            let (cs, mut cur) = parse_cs_name(s, pos)?;
            // Scan optional parameter pattern (#1#2...) until `{`
            while cur < bytes.len() && bytes[cur] != b'{' {
                if bytes[cur] == b'\n' || bytes[cur] == b'}' {
                    return None;
                }
                cur += 1;
            }
            let close = find_matching_brace(s, cur)?;
            let end = close + 1;
            let emitted = if cmd == "gdef" {
                format!(r"\def{}", &s[after_cmd..end])
            } else {
                s[start..end].to_owned()
            };
            Some((
                MacroDef {
                    event_idx,
                    name: cs.to_owned(),
                    kind,
                    emitted,
                },
                end,
            ))
        }
    }
}

/// If `s` consists solely of valid LaTeX macro definitions (`\newcommand`,
/// `\renewcommand`, `\providecommand`, `\DeclareMathOperator`, `\def`), returns
/// their formatted macro names (e.g. `["\\R", "\\argmin"]`) so live preview can
/// display a quiet macro indicator and exporters can omit empty macro blocks.
pub fn macro_only_names(s: &str) -> Option<Vec<String>> {
    let (defs, spans) = extract_macros(s, 0);
    if is_macro_only(s, &spans) {
        Some(defs.into_iter().map(|d| format!("\\{}", d.name)).collect())
    } else {
        None
    }
}

fn is_macro_only(s: &str, spans: &[Range<usize>]) -> bool {
    if spans.is_empty() {
        return false;
    }
    let mut cur = 0usize;
    for span in spans {
        if !s[cur..span.start].trim().is_empty() {
            return false;
        }
        cur = span.end;
    }
    s[cur..].trim().is_empty()
}

fn collect_referenced_cs(s: &str, out: &mut HashSet<String>) {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            if let Some((name, end)) = parse_cs_name(s, i) {
                out.insert(name.to_owned());
                i = end;
            } else {
                i += 2;
            }
        } else {
            i += 1;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NumberedEnv {
    Single { starred: bool },
    MultiRow { starred: bool },
}

fn classify_outer_env(name: &str) -> Option<NumberedEnv> {
    match name {
        "equation" | "multline" => Some(NumberedEnv::Single { starred: false }),
        "equation*" | "multline*" => Some(NumberedEnv::Single { starred: true }),
        "align" | "gather" | "eqnarray" | "alignat" => {
            Some(NumberedEnv::MultiRow { starred: false })
        }
        "align*" | "gather*" | "eqnarray*" | "alignat*" => {
            Some(NumberedEnv::MultiRow { starred: true })
        }
        _ => None,
    }
}

/// If `s` (trimmed) is a single top-level `\begin{env}...\end{env}` block,
/// returns `(env_name, kind, body_start_in_s, body_end_in_s)`.
fn parse_outer_env(s: &str) -> Option<(&str, NumberedEnv, usize, usize)> {
    let trimmed_start = s.len() - s.trim_start().len();
    let trimmed_end = s.trim_end().len();
    let slice = &s[trimmed_start..trimmed_end];
    let rest = slice.strip_prefix(r"\begin{")?;
    let env_end = rest.find('}')?;
    let env_name = &rest[..env_end];
    let kind = classify_outer_env(env_name)?;
    let end_marker = format!(r"\end{{{env_name}}}");
    if !slice.ends_with(&end_marker) {
        return None;
    }
    let mut body_start = trimmed_start + r"\begin{".len() + env_end + 1;
    // `alignat` / `alignat*` take a required column count `{n}` right after `\begin{alignat}`.
    if env_name.starts_with("alignat") {
        let next = skip_ws(s, body_start);
        if let Some(close) = find_matching_brace(s, next) {
            body_start = close + 1;
        }
    }
    let body_end = trimmed_end - end_marker.len();
    if body_start > body_end {
        return None;
    }
    // Verify the opening `\begin{env}` matches the final `\end{env}` (no sibling outer envs).
    let body = &s[body_start..body_end];
    let mut depth = 1usize;
    let bytes = body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            if body[i..].starts_with(r"\begin{")
                && let Some(close) = find_matching_brace(body, i + r"\begin".len())
            {
                depth += 1;
                i = close + 1;
                continue;
            }
            if body[i..].starts_with(r"\end{")
                && let Some(close) = find_matching_brace(body, i + r"\end".len())
            {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return None;
                }
                i = close + 1;
                continue;
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    if depth != 1 {
        return None;
    }
    Some((env_name, kind, body_start, body_end))
}

/// Split an environment body into top-level rows separated by `\\` (respecting
/// brace groups and nested `\begin{...}...\end{...}`). Returns byte ranges
/// relative to `body` for each row's content (excluding the trailing `\\[...]`).
fn split_top_level_rows(body: &str) -> Vec<Range<usize>> {
    let bytes = body.as_bytes();
    let mut rows = Vec::new();
    let mut row_start = 0usize;
    let mut brace_depth = 0usize;
    let mut env_depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'{' {
            brace_depth += 1;
            i += 1;
            continue;
        }
        if bytes[i] == b'}' {
            brace_depth = brace_depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if bytes[i] == b'\\' {
            if body[i..].starts_with(r"\begin{")
                && let Some(close) = find_matching_brace(body, i + r"\begin".len())
            {
                env_depth += 1;
                i = close + 1;
                continue;
            }
            if body[i..].starts_with(r"\end{")
                && let Some(close) = find_matching_brace(body, i + r"\end".len())
            {
                env_depth = env_depth.saturating_sub(1);
                i = close + 1;
                continue;
            }
            if brace_depth == 0 && env_depth == 0 && bytes.get(i + 1) == Some(&b'\\') {
                rows.push(row_start..i);
                let mut next = i + 2;
                if bytes.get(next) == Some(&b'*') {
                    next += 1;
                }
                let ws_next = skip_ws(body, next);
                if bytes.get(ws_next) == Some(&b'[')
                    && let Some(rel) = body[ws_next + 1..].find(']')
                {
                    next = ws_next + 1 + rel + 1;
                }
                row_start = next;
                i = next;
                continue;
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    rows.push(row_start..bytes.len());
    rows
}

struct RowMeta {
    label: Option<(usize, usize, String)>,
    invalid_label: Option<(usize, usize, String)>,
    manual_tag: Option<String>,
    notag: bool,
    has_math_content: bool,
}

/// Inspect a single top-level row (or single-equation body) for `\label`, `\tag`, `\notag`/`\nonumber`.
fn scan_row_meta(row: &str) -> RowMeta {
    let bytes = row.as_bytes();
    let mut i = 0usize;
    let mut brace_depth = 0usize;
    let mut env_depth = 0usize;
    let mut label = None;
    let mut invalid_label = None;
    let mut manual_tag = None;
    let mut notag = false;
    let mut stripped_len = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'%' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'{' {
            brace_depth += 1;
            i += 1;
            continue;
        }
        if bytes[i] == b'}' {
            brace_depth = brace_depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if bytes[i] == b'\\' {
            if row[i..].starts_with(r"\begin{")
                && let Some(close) = find_matching_brace(row, i + r"\begin".len())
            {
                env_depth += 1;
                i = close + 1;
                continue;
            }
            if row[i..].starts_with(r"\end{")
                && let Some(close) = find_matching_brace(row, i + r"\end".len())
            {
                env_depth = env_depth.saturating_sub(1);
                i = close + 1;
                continue;
            }
            if brace_depth == 0
                && env_depth == 0
                && let Some((cmd, after_cmd)) = parse_cs_name(row, i)
            {
                if cmd == "notag" || cmd == "nonumber" {
                    notag = true;
                    stripped_len += after_cmd - i;
                    i = after_cmd;
                    continue;
                }
                if cmd == "label"
                    && bytes.get(after_cmd) == Some(&b'{')
                    && let Some(close) = find_matching_brace(row, after_cmd)
                {
                    let raw_key = &row[after_cmd + 1..close];
                    if is_valid_key(raw_key) {
                        label = Some((i, close + 1, raw_key.to_owned()));
                    } else {
                        invalid_label = Some((i, close + 1, raw_key.to_owned()));
                    }
                    stripped_len += close + 1 - i;
                    i = close + 1;
                    continue;
                }
                if cmd == "tag" {
                    let mut p = after_cmd;
                    if bytes.get(p) == Some(&b'*') {
                        p += 1;
                    }
                    if bytes.get(p) == Some(&b'{')
                        && let Some(close) = find_matching_brace(row, p)
                    {
                        let raw_tag = row[p + 1..close].trim();
                        if !raw_tag.is_empty() && raw_tag.len() <= 128 {
                            manual_tag = Some(raw_tag.to_owned());
                        }
                        stripped_len += close + 1 - i;
                        i = close + 1;
                        continue;
                    }
                }
            }
            i += 2;
            continue;
        }
        i += 1;
    }

    let non_ws_len = row.bytes().filter(|b| !b.is_ascii_whitespace()).count();
    let has_math_content = non_ws_len > stripped_len;
    RowMeta {
        label,
        invalid_label,
        manual_tag,
        notag,
        has_math_content,
    }
}

/// Rewrite a row slice by stripping its `\label{...}` and injecting `\tag{N}` when needed.
fn rewrite_row(
    row: &str,
    plan: &RowPlan,
    labels: &HashMap<String, Option<String>>,
) -> Option<String> {
    if let Some((_, _, key)) = &plan.label_span
        && labels.get(key).is_some_and(Option::is_none)
    {
        // Duplicate label: keep untouched so the ambiguity stays visible.
        return None;
    }
    let mut out = if let Some((l_start, l_end, _)) = &plan.label_span {
        let mut s = String::with_capacity(row.len());
        s.push_str(&row[..*l_start]);
        s.push_str(&row[*l_end..]);
        s
    } else {
        row.to_owned()
    };
    if let Some(num) = &plan.number
        && !plan.has_manual_tag
    {
        let trimmed_len = out.trim_end().len();
        let trailing = out[trimmed_len..].to_owned();
        out.truncate(trimmed_len);
        out.push_str(&format!(r"\tag{{{num}}}"));
        out.push_str(&trailing);
    }
    Some(out)
}

impl Equations {
    #[cfg(test)]
    pub(crate) fn observe(&mut self, event: &Event<'_>) {
        let idx = self.env_plans.len() + self.macros.len();
        self.observe_at(idx, event, 0..0);
    }

    pub(crate) fn observe_at(&mut self, event_idx: usize, event: &Event<'_>, source: Range<u64>) {
        let text = match event {
            Event::DisplayMath(s) | Event::InlineMath(s) => s.as_ref(),
            _ => return,
        };

        // 1. Collect document-level macros.
        let (defs, _spans) = extract_macros(text, event_idx);
        for def in defs {
            if self.macros.len() < MAX_DOC_MACROS {
                self.macros.push(def);
            } else if !self.macro_limit_reported {
                self.macro_limit_reported = true;
                self.diagnostics.push(MathDiagnostic {
                    source: source.clone(),
                    kind: MathDiagnosticKind::MacroLimitExceeded,
                    message: format!("document macro count exceeds limit ({MAX_DOC_MACROS})"),
                });
            }
        }

        let Event::DisplayMath(s) = event else {
            return;
        };

        // 2. Simple display equations (`formula\label{key}` / `formula\tag{T}\label{key}`).
        if let Some((_, key, manual)) = definition(s) {
            let number = manual.map(str::to_owned).unwrap_or_else(|| {
                self.next += 1;
                self.next.to_string()
            });
            self.register_label(key, number, source);
            return;
        }

        // 3. Numbered / multiline environments (`equation`, `align`, `gather`, `eqnarray`, `multline`).
        if let Some((_, env_kind, body_start, body_end)) = parse_outer_env(s) {
            let body = &s[body_start..body_end];
            match env_kind {
                NumberedEnv::Single { starred } => {
                    let meta = scan_row_meta(body);
                    if let Some((_, _, raw)) = meta.invalid_label {
                        self.diagnostics.push(MathDiagnostic {
                            source: source.clone(),
                            kind: MathDiagnosticKind::InvalidLabelKey { raw: raw.clone() },
                            message: format!("invalid equation label key `{raw}`"),
                        });
                    }
                    let number = if meta.notag {
                        None
                    } else if let Some(manual) = meta.manual_tag.clone() {
                        Some(manual)
                    } else if !starred && meta.has_math_content {
                        self.next += 1;
                        Some(self.next.to_string())
                    } else {
                        None
                    };
                    if let (Some((_, _, key)), Some(num)) = (&meta.label, &number) {
                        self.register_label(key, num.clone(), source);
                    }
                    self.env_plans.insert(
                        event_idx,
                        EnvPlan::Single {
                            body_start,
                            body_end,
                            label_span: meta.label,
                            number,
                            has_manual_tag: meta.manual_tag.is_some(),
                        },
                    );
                }
                NumberedEnv::MultiRow { starred } => {
                    let row_ranges = split_top_level_rows(body);
                    let mut row_plans = Vec::with_capacity(row_ranges.len());
                    for range in row_ranges {
                        let row_slice = &body[range.clone()];
                        let meta = scan_row_meta(row_slice);
                        if let Some((_, _, raw)) = meta.invalid_label {
                            self.diagnostics.push(MathDiagnostic {
                                source: source.clone(),
                                kind: MathDiagnosticKind::InvalidLabelKey { raw: raw.clone() },
                                message: format!("invalid equation label key `{raw}`"),
                            });
                        }
                        let number = if meta.notag {
                            None
                        } else if let Some(manual) = meta.manual_tag.clone() {
                            Some(manual)
                        } else if !starred && meta.has_math_content {
                            self.next += 1;
                            Some(self.next.to_string())
                        } else {
                            None
                        };
                        if let (Some((_, _, key)), Some(num)) = (&meta.label, &number) {
                            self.register_label(key, num.clone(), source.clone());
                        }
                        row_plans.push(RowPlan {
                            start: range.start,
                            end: range.end,
                            label_span: meta.label,
                            number,
                            has_manual_tag: meta.manual_tag.is_some(),
                        });
                    }
                    self.env_plans.insert(
                        event_idx,
                        EnvPlan::MultiRow {
                            body_start,
                            body_end,
                            rows: row_plans,
                        },
                    );
                }
            }
        }
    }

    fn register_label(&mut self, key: &str, number: String, source: Range<u64>) {
        if let Some(existing) = self.labels.get_mut(key) {
            *existing = None;
            self.diagnostics.push(MathDiagnostic {
                source,
                kind: MathDiagnosticKind::DuplicateLabel {
                    key: key.to_owned(),
                },
                message: format!("duplicate equation label `{key}`"),
            });
        } else {
            self.labels.insert(key.to_owned(), Some(number));
        }
    }

    fn active_macro_prefix(&self, event_idx: usize, formula: &str) -> String {
        if self.macros.is_empty() {
            return String::new();
        }
        // Check if this event itself defines macros locally.
        let (local_defs, local_spans) = extract_macros(formula, event_idx);
        if is_macro_only(formula, &local_spans) {
            return String::new();
        }
        let local_names: HashSet<String> = local_defs.into_iter().map(|d| d.name).collect();

        // Build active macro map for definitions strictly preceding `event_idx`.
        let mut active_idx: HashMap<&str, usize> = HashMap::new();
        for (i, def) in self.macros.iter().enumerate() {
            if def.event_idx >= event_idx {
                break;
            }
            match def.kind {
                MacroKind::Provide => {
                    active_idx.entry(def.name.as_str()).or_insert(i);
                }
                MacroKind::New | MacroKind::Renew | MacroKind::Def | MacroKind::DeclareOp => {
                    active_idx.insert(def.name.as_str(), i);
                }
            }
        }
        if active_idx.is_empty() {
            return String::new();
        }

        // Collect directly referenced control sequences and expand transitively.
        let mut queue = HashSet::new();
        collect_referenced_cs(formula, &mut queue);
        for local in &local_names {
            queue.remove(local);
        }

        let mut needed_indices: HashSet<usize> = HashSet::new();
        let mut frontier: Vec<String> = queue.into_iter().collect();
        while let Some(name) = frontier.pop() {
            if let Some(&idx) = active_idx.get(name.as_str())
                && needed_indices.insert(idx)
            {
                let mut inner = HashSet::new();
                collect_referenced_cs(&self.macros[idx].emitted, &mut inner);
                inner.remove(&self.macros[idx].name);
                for dep in inner {
                    if !local_names.contains(&dep) {
                        frontier.push(dep);
                    }
                }
            }
        }
        if needed_indices.is_empty() {
            return String::new();
        }

        // Emit needed definitions in original declaration order.
        let mut ordered: Vec<usize> = needed_indices.into_iter().collect();
        ordered.sort_unstable();
        let mut prefix = String::new();
        for idx in ordered {
            prefix.push_str(&self.macros[idx].emitted);
        }
        prefix
    }

    fn references(
        &mut self,
        text: &str,
        source: &Range<u64>,
        record_diags: bool,
    ) -> Option<String> {
        let mut rest = text;
        let mut result = String::new();
        let mut failed = false;
        while let Some((before, command)) = rest.split_once('\\') {
            result.push_str(before);
            if command.starts_with('%') {
                return None;
            }
            if let Some(stripped) = command.strip_prefix('\\') {
                // Keep `\\` line breaks inside multiline environments, while still
                // keeping single-line raw escape rejection consistent when unlabelled.
                result.push_str(r"\\");
                rest = stripped;
                continue;
            }
            let Some((key, tail)) = command
                .strip_prefix("eqref{")
                .or_else(|| command.strip_prefix("ref{"))
                .and_then(|body| body.split_once('}'))
            else {
                result.push('\\');
                rest = command;
                continue;
            };
            match self.labels.get(key) {
                Some(Some(n)) => {
                    let label = if command.starts_with("eqref") {
                        format!("({n})")
                    } else {
                        n.clone()
                    };
                    result.push_str(&format!(r"\text{{{label}}}"));
                }
                Some(None) => {
                    failed = true;
                    if record_diags {
                        self.diagnostics.push(MathDiagnostic {
                            source: source.clone(),
                            kind: MathDiagnosticKind::AmbiguousReference {
                                key: key.to_owned(),
                            },
                            message: format!("ambiguous reference to duplicated label `{key}`"),
                        });
                    }
                }
                None => {
                    failed = true;
                    if record_diags {
                        self.diagnostics.push(MathDiagnostic {
                            source: source.clone(),
                            kind: MathDiagnosticKind::UnresolvedReference {
                                key: key.to_owned(),
                            },
                            message: format!("unresolved reference to equation label `{key}`"),
                        });
                    }
                }
            }
            rest = tail;
        }
        if failed {
            return None;
        }
        result.push_str(rest);
        Some(result)
    }

    fn resolve_at(
        &mut self,
        event_idx: usize,
        event: &Event<'_>,
        source: &Range<u64>,
    ) -> Option<String> {
        let mut rewritten: Option<String> = None;

        match event {
            Event::DisplayMath(s) => {
                if let Some((formula, key, _)) = definition(s) {
                    if let Some(Some(n)) = self.labels.get(key).cloned() {
                        let resolved_formula =
                            if formula.contains(r"\ref{") || formula.contains(r"\eqref{") {
                                self.references(formula, source, true)
                                    .unwrap_or_else(|| formula.to_owned())
                            } else {
                                formula.to_owned()
                            };
                        rewritten = Some(format!(r"{resolved_formula}\qquad\tag{{{n}}}"));
                    }
                } else if let Some(plan) = self.env_plans.get(&event_idx).cloned() {
                    match plan {
                        EnvPlan::Single {
                            body_start,
                            body_end,
                            label_span,
                            number,
                            has_manual_tag,
                        } => {
                            let body = &s[body_start..body_end];
                            let row_plan = RowPlan {
                                start: 0,
                                end: body.len(),
                                label_span,
                                number,
                                has_manual_tag,
                            };
                            if let Some(new_body) = rewrite_row(body, &row_plan, &self.labels) {
                                let new_body = if new_body.contains(r"\ref{")
                                    || new_body.contains(r"\eqref{")
                                {
                                    self.references(&new_body, source, true).unwrap_or(new_body)
                                } else {
                                    new_body
                                };
                                let mut full = String::with_capacity(s.len() + 16);
                                full.push_str(&s[..body_start]);
                                full.push_str(&new_body);
                                full.push_str(&s[body_end..]);
                                rewritten = Some(full);
                            }
                        }
                        EnvPlan::MultiRow {
                            body_start,
                            body_end,
                            rows,
                        } => {
                            let body = &s[body_start..body_end];
                            let mut rebuilt = String::with_capacity(body.len() + rows.len() * 12);
                            let mut cur = 0usize;
                            let mut ok = true;
                            for row_plan in &rows {
                                rebuilt.push_str(&body[cur..row_plan.start]);
                                let slice = &body[row_plan.start..row_plan.end];
                                if let Some(rw) = rewrite_row(slice, row_plan, &self.labels) {
                                    rebuilt.push_str(&rw);
                                } else {
                                    ok = false;
                                    break;
                                }
                                cur = row_plan.end;
                            }
                            if ok {
                                rebuilt.push_str(&body[cur..]);
                                let rebuilt =
                                    if rebuilt.contains(r"\ref{") || rebuilt.contains(r"\eqref{") {
                                        self.references(&rebuilt, source, true).unwrap_or(rebuilt)
                                    } else {
                                        rebuilt
                                    };
                                let mut full = String::with_capacity(s.len() + 32);
                                full.push_str(&s[..body_start]);
                                full.push_str(&rebuilt);
                                full.push_str(&s[body_end..]);
                                rewritten = Some(full);
                            }
                        }
                    }
                } else {
                    let trimmed = s.trim();
                    if trimmed.contains(r"\ref{") || trimmed.contains(r"\eqref{") {
                        rewritten = self.references(trimmed, source, true);
                    }
                }
            }
            Event::InlineMath(s) => {
                let trimmed = s.trim();
                if trimmed.contains(r"\ref{") || trimmed.contains(r"\eqref{") {
                    rewritten = self.references(trimmed, source, true);
                }
            }
            _ => return None,
        }

        let current_text = match (&rewritten, event) {
            (Some(rw), _) => rw.as_str(),
            (None, Event::DisplayMath(s) | Event::InlineMath(s)) => s.as_ref(),
            _ => return None,
        };
        let normalized_macros = if current_text.contains(r"\DeclareMathOperator")
            || current_text.contains(r"\newcommand")
            || current_text.contains(r"\renewcommand")
        {
            let (defs, spans) = extract_macros(current_text, event_idx);
            let pairs: Vec<_> = defs
                .into_iter()
                .zip(spans)
                .filter(|(d, _)| {
                    matches!(
                        d.kind,
                        MacroKind::New | MacroKind::Renew | MacroKind::DeclareOp
                    )
                })
                .collect();
            if pairs.is_empty() {
                None
            } else {
                let mut rebuilt = String::with_capacity(current_text.len() + 32);
                let mut cur = 0usize;
                for (def, span) in pairs {
                    rebuilt.push_str(&current_text[cur..span.start]);
                    rebuilt.push_str(&def.emitted);
                    cur = span.end;
                }
                rebuilt.push_str(&current_text[cur..]);
                Some(rebuilt)
            }
        } else {
            None
        };
        let effective = normalized_macros.as_deref().unwrap_or(current_text);
        let prefix = self.active_macro_prefix(event_idx, effective);
        if !prefix.is_empty() {
            Some(format!("{prefix}{effective}"))
        } else {
            normalized_macros.or(rewritten)
        }
    }

    pub(crate) fn apply_at(
        &mut self,
        event_idx: usize,
        event: &mut Event<'_>,
        source: &Range<u64>,
    ) {
        if let Some(value) = self.resolve_at(event_idx, event, source)
            && let Event::InlineMath(s) | Event::DisplayMath(s) = event
        {
            *s = value.into();
        }
    }

    pub(crate) fn into_diagnostics(self) -> Vec<MathDiagnostic> {
        self.diagnostics
    }
}

/// Structured display-equation row extracted from an already-expanded `DisplayMath`
/// payload (with `\tag{...}` / `\tag*{...}` already injected by [`Equations`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaggedEquationRow {
    /// Row LaTeX with `\tag{...}`, `\tag*{...}`, `\notag`, `\nonumber`, and any
    /// immediately preceding `\qquad` stripped so Pandoc can convert it cleanly to OMML.
    pub latex: String,
    /// For `align`/`alignat` rows with a single top-level `&`, holds `(lhs, rhs)` split
    /// outside braces and nested environments so Word can align `=` cleanly across rows.
    pub aligned_split: Option<(String, String)>,
    /// Display equation label to place flush-right (e.g. `"(1)"` for `\tag{1}` or `"*"` for `\tag*{*}`).
    pub tag: Option<String>,
}

/// Structured representation of a tagged display equation block (single equation or
/// multi-row AMS environment) for exporters whose native math model lacks `\tag{...}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaggedDisplayEquation {
    pub rows: Vec<TaggedEquationRow>,
    /// True when every row has an `aligned_split` (`align`/`alignat` with 1 top-level `&`).
    pub is_aligned: bool,
}

/// Parse an expanded display-math body (after any leading `\providecommand` macros have
/// been hoisted) into cleaned rows plus their exact right-aligned tag labels.
/// Returns `None` when the block carries no `\tag`/`\tag*` on any row.
pub fn split_tagged_display_equation(body: &str) -> Option<TaggedDisplayEquation> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some((env_name, _kind, body_start, body_end)) = parse_outer_env(trimmed) {
        let env_body = &trimmed[body_start..body_end];
        let is_align_env = matches!(env_name, "align" | "align*" | "alignat" | "alignat*");
        let raw_rows = split_top_level_rows(env_body);
        let mut rows = Vec::new();
        for range in raw_rows {
            let slice = &env_body[range];
            if slice.trim().is_empty() {
                continue;
            }
            let (cleaned, tag) = strip_top_level_tag_and_notag(slice);
            if cleaned.is_empty() && tag.is_none() {
                continue;
            }
            let aligned_split = if is_align_env {
                split_single_top_level_amp(&cleaned)
            } else {
                None
            };
            rows.push(TaggedEquationRow {
                latex: cleaned,
                aligned_split,
                tag,
            });
        }
        if rows.is_empty() || rows.iter().all(|r| r.tag.is_none()) {
            return None;
        }
        let is_aligned = is_align_env && rows.iter().all(|r| r.aligned_split.is_some());
        return Some(TaggedDisplayEquation { rows, is_aligned });
    }

    let (cleaned, tag) = strip_top_level_tag_and_notag(trimmed);
    let tag = tag?;
    if cleaned.is_empty() {
        return None;
    }
    Some(TaggedDisplayEquation {
        rows: vec![TaggedEquationRow {
            latex: cleaned,
            aligned_split: None,
            tag: Some(tag),
        }],
        is_aligned: false,
    })
}

fn strip_top_level_tag_and_notag(row: &str) -> (String, Option<String>) {
    let bytes = row.as_bytes();
    let mut i = 0usize;
    let mut brace_depth = 0usize;
    let mut env_depth = 0usize;
    let mut spans_to_remove: Vec<Range<usize>> = Vec::new();
    let mut found_tag: Option<String> = None;

    while i < bytes.len() {
        if bytes[i] == b'%' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'{' {
            brace_depth += 1;
            i += 1;
            continue;
        }
        if bytes[i] == b'}' {
            brace_depth = brace_depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if bytes[i] == b'\\' {
            if row[i..].starts_with(r"\begin{")
                && let Some(close) = find_matching_brace(row, i + r"\begin".len())
            {
                env_depth += 1;
                i = close + 1;
                continue;
            }
            if row[i..].starts_with(r"\end{")
                && let Some(close) = find_matching_brace(row, i + r"\end".len())
            {
                env_depth = env_depth.saturating_sub(1);
                i = close + 1;
                continue;
            }
            if brace_depth == 0
                && env_depth == 0
                && let Some((cmd, after_cmd)) = parse_cs_name(row, i)
            {
                if cmd == "notag" || cmd == "nonumber" {
                    spans_to_remove.push(i..after_cmd);
                    i = after_cmd;
                    continue;
                }
                if cmd == "tag" {
                    let mut p = after_cmd;
                    let starred = bytes.get(p) == Some(&b'*');
                    if starred {
                        p += 1;
                    }
                    if bytes.get(p) == Some(&b'{')
                        && let Some(close) = find_matching_brace(row, p)
                    {
                        let raw_tag = row[p + 1..close].trim();
                        if !raw_tag.is_empty() && raw_tag.len() <= 128 && found_tag.is_none() {
                            found_tag = Some(if starred {
                                raw_tag.to_owned()
                            } else {
                                format!("({raw_tag})")
                            });
                        }
                        // Also strip any `\qquad` injected directly before `\tag` by Papyrus.
                        let mut span_start = i;
                        let before = row[..i].trim_end();
                        if let Some(stripped) = before.strip_suffix(r"\qquad") {
                            span_start = stripped.len();
                        }
                        spans_to_remove.push(span_start..close + 1);
                        i = close + 1;
                        continue;
                    }
                }
            }
            i += 2;
            continue;
        }
        i += 1;
    }

    if spans_to_remove.is_empty() {
        return (row.trim().to_owned(), found_tag);
    }
    let mut out = String::with_capacity(row.len());
    let mut cursor = 0usize;
    for r in spans_to_remove {
        if r.start >= cursor && r.end <= row.len() {
            out.push_str(&row[cursor..r.start]);
            cursor = r.end;
        }
    }
    out.push_str(&row[cursor..]);
    (out.trim().to_owned(), found_tag)
}

fn split_single_top_level_amp(row: &str) -> Option<(String, String)> {
    let bytes = row.as_bytes();
    let mut i = 0usize;
    let mut brace_depth = 0usize;
    let mut env_depth = 0usize;
    let mut amp_pos: Option<usize> = None;

    while i < bytes.len() {
        if bytes[i] == b'%' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'{' {
            brace_depth += 1;
            i += 1;
            continue;
        }
        if bytes[i] == b'}' {
            brace_depth = brace_depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if bytes[i] == b'\\' {
            if row[i..].starts_with(r"\begin{")
                && let Some(close) = find_matching_brace(row, i + r"\begin".len())
            {
                env_depth += 1;
                i = close + 1;
                continue;
            }
            if row[i..].starts_with(r"\end{")
                && let Some(close) = find_matching_brace(row, i + r"\end".len())
            {
                env_depth = env_depth.saturating_sub(1);
                i = close + 1;
                continue;
            }
            i += 2;
            continue;
        }
        if bytes[i] == b'&' && brace_depth == 0 && env_depth == 0 {
            if amp_pos.is_some() {
                return None; // >= 2 top-level `&`
            }
            amp_pos = Some(i);
        }
        i += 1;
    }

    let pos = amp_pos?;
    Some((
        row[..pos].trim().to_owned(),
        row[pos + 1..].trim().to_owned(),
    ))
}

/// Resolve all uniquely-defined document-scoped equation labels (`key -> number`)
/// from `source` using the exact same parser and numbering pass as [`Equations`].
/// Duplicated (ambiguous) labels are omitted so callers never resolve ambiguous references.
pub fn collect_document_labels(
    source: &str,
    options: pulldown_cmark::Options,
    dialect: &papyrus_config::DialectOptions,
) -> HashMap<String, String> {
    if !doc_has_eq_labels(source) {
        return HashMap::new();
    }
    let normalized = crate::math_input::input(source, options, dialect);
    let coalesce = dialect.enable_subscript || dialect.enable_superscript;
    let mut equations = Equations::default();
    for (idx, (ev, r)) in crate::math_input::literal_runs(
        source,
        pulldown_cmark::Parser::new_ext(&normalized, options).into_offset_iter(),
        coalesce,
    )
    .enumerate()
    {
        let adapted = crate::math_input::adapt(source, dialect, ev, r.clone());
        equations.observe_at(idx, &adapted, r.start as u64..r.end as u64);
    }
    equations
        .labels
        .into_iter()
        .filter_map(|(k, v)| v.map(|n| (k, n)))
        .collect()
}

/// Replace bare `\eqref{key}` -> `(N)` and `\ref{key}` -> `N` in plain prose text
/// using uniquely-defined `labels`. Escaped `\\` sequences and unknown/ambiguous
/// keys are preserved verbatim. Returns `None` when nothing changed.
pub fn resolve_prose_equation_refs(text: &str, labels: &HashMap<String, String>) -> Option<String> {
    if labels.is_empty() || (!text.contains(r"\eqref{") && !text.contains(r"\ref{")) {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut changed = false;
    while let Some((before, after_bs)) = rest.split_once('\\') {
        out.push_str(before);
        if let Some(stripped) = after_bs.strip_prefix('\\') {
            out.push_str(r"\\");
            rest = stripped;
            continue;
        }
        let parsed = after_bs
            .strip_prefix("eqref{")
            .map(|b| (true, b))
            .or_else(|| after_bs.strip_prefix("ref{").map(|b| (false, b)));
        if let Some((is_eqref, body)) = parsed
            && let Some((key, tail)) = body.split_once('}')
            && is_valid_key(key)
            && let Some(num) = labels.get(key)
        {
            if is_eqref {
                out.push('(');
                out.push_str(num);
                out.push(')');
            } else {
                out.push_str(num);
            }
            changed = true;
            rest = tail;
            continue;
        }
        out.push('\\');
        rest = after_bs;
    }
    if !changed {
        return None;
    }
    out.push_str(rest);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{incremental::prepare_preview, parse_and_project_window};
    use papyrus_core::Document;
    use std::sync::atomic::AtomicBool;

    fn payloads(parsed: &crate::ParsedDocument) -> Vec<&str> {
        parsed
            .events
            .iter()
            .filter_map(|e| match &e.event {
                Event::InlineMath(s) | Event::DisplayMath(s) => Some(s.as_ref()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn forward_refs_renumber_after_insert_and_restore() {
        let d = papyrus_config::DialectOptions {
            enable_inline_math: true,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let src = r"见 $\eqref{b}$ 和 $\ref{a}$

$$x\tag{A.1}\label{a}$$

$$y\label{b}$$";
        let mut doc = Document::new(src);
        let before = doc.snapshot();
        let (parsed, proj, _) = prepare_preview(None, &before, &d, &cancel).unwrap();
        assert_eq!(
            payloads(&parsed),
            [
                r"\text{(1)}",
                r"\text{A.1}",
                r"x\qquad\tag{A.1}",
                r"y\qquad\tag{1}"
            ]
        );
        let prefix = "$$z\\label{z}$$\n\n";
        doc.replace(0..0, prefix).unwrap();
        let after = doc.snapshot();
        let (changed, view, text) =
            prepare_preview(Some((&before, &parsed, &proj)), &after, &d, &cancel).unwrap();
        assert_eq!(payloads(&changed)[1], r"\text{(2)}");
        let (window, _, _) =
            parse_and_project_window(&after, prefix.len() as u64..text.len() as u64, &d, &cancel)
                .unwrap();
        assert_eq!(payloads(&window)[0], r"\eqref{b}");
        doc.replace(0..prefix.len() as u64, "").unwrap();
        let (restored, _, raw) = prepare_preview(
            Some((&after, &changed, &view)),
            &doc.snapshot(),
            &d,
            &cancel,
        )
        .unwrap();
        assert_eq!(payloads(&parsed), payloads(&restored));
        assert_eq!(raw, src);
    }

    #[test]
    fn incomplete_groups_and_outer_env_labels_are_not_simple_targets() {
        for input in [
            r"\frac{a}{b\label{bad}",
            r"x}\label{bad}",
            r"\begin{align}x\end{align}\label{bad}",
        ] {
            assert!(definition(input).is_none());
        }
    }

    #[test]
    fn mixed_references_preserve_unresolved_input() {
        let mut eq = Equations::default();
        eq.observe(&Event::DisplayMath(r"x\label{a}".into()));
        assert_eq!(
            eq.references(r"x+\ref{a}=\eqref{a}", &(0..0), false)
                .unwrap(),
            r"x+\text{1}=\text{(1)}"
        );
        assert!(
            eq.references(r"\ref{a}+\ref{missing}", &(0..0), false)
                .is_none()
        );
    }

    #[test]
    fn ambiguous_labels_and_code_are_never_resolved_and_emit_diagnostics() {
        let d = papyrus_config::DialectOptions {
            enable_inline_math: true,
            ..Default::default()
        };
        let src = "~~~tex\n$$v\\label{k}$$\n~~~\n\n$$x\\label{a}$$\n\n$$y\\label{a}$$\n\n$\\ref{k}$ $\\eqref{a}$";
        let (p, _, _) = prepare_preview(
            None,
            &Document::new(src).snapshot(),
            &d,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            payloads(&p),
            [r"x\label{a}", r"y\label{a}", r"\ref{k}", r"\eqref{a}"]
        );
        assert!(p.math_diagnostics.iter().any(|diag| matches!(
            &diag.kind,
            MathDiagnosticKind::DuplicateLabel { key } if key == "a"
        )));
        assert!(p.math_diagnostics.iter().any(|diag| matches!(
            &diag.kind,
            MathDiagnosticKind::UnresolvedReference { key } if key == "k"
        )));
        assert!(p.math_diagnostics.iter().any(|diag| matches!(
            &diag.kind,
            MathDiagnosticKind::AmbiguousReference { key } if key == "a"
        )));
    }

    #[test]
    fn multiline_align_gather_and_equation_number_and_cross_reference() {
        let d = papyrus_config::DialectOptions {
            enable_inline_math: true,
            ..Default::default()
        };
        let src = r"引用 $\eqref{eq1}$、$\eqref{row1}$、$\eqref{row3}$ 与 $\ref{g1}$。

$$\begin{equation}
E = mc^2 \label{eq1}
\end{equation}$$

$$\begin{align}
a &= b + c \label{row1} \\
  &= d + e \notag \\
f &= g + \begin{pmatrix}1 & 0 \\ 0 & 1\end{pmatrix} \label{row3}
\end{align}$$

$$\begin{gather}
u = v \tag{G.1}\label{g1}
\end{gather}$$";
        let (p, _, _) = prepare_preview(
            None,
            &Document::new(src).snapshot(),
            &d,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(p.math_diagnostics.is_empty(), "{:?}", p.math_diagnostics);
        let list = payloads(&p);
        assert_eq!(list[0], r"\text{(1)}");
        assert_eq!(list[1], r"\text{(2)}");
        assert_eq!(list[2], r"\text{(3)}");
        assert_eq!(list[3], r"\text{G.1}");
        assert!(list[4].contains(r"\tag{1}") && !list[4].contains(r"\label{eq1}"));
        assert!(list[5].contains(r"\tag{2}") && list[5].contains(r"\tag{3}"));
        assert!(!list[5].contains(r"\label{row1}") && !list[5].contains(r"\label{row3}"));
        assert!(list[6].contains(r"\tag{G.1}") && !list[6].contains(r"\label{g1}"));
    }

    #[test]
    fn document_level_macros_propagate_redefine_and_invalidate_on_edit() {
        let d = papyrus_config::DialectOptions {
            enable_inline_math: true,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let src = r"$$\newcommand{\R}{\mathbb{R}}\newcommand{\norm}[1]{\left\|#1\right\|}\DeclareMathOperator{\argmin}{arg\,min}$$

向量 $x \in \R^n$ 满足 $\norm{x} = 1$，最优解 $\argmin_x f(x)$。

$$\renewcommand{\R}{\mathbf{R}}$$

重定义后：$y \in \R$。";
        let mut doc = Document::new(src);
        let snap1 = doc.snapshot();
        let (p1, proj1, _) = prepare_preview(None, &snap1, &d, &cancel).unwrap();
        let list1 = payloads(&p1);
        assert!(list1[1].starts_with(r"\providecommand{\R}{\mathbb{R}}"));
        assert!(list1[2].starts_with(r"\providecommand{\norm}[1]{\left\|#1\right\|}"));
        assert!(list1[3].starts_with(r"\providecommand{\argmin}{\operatorname{arg\,min}}"));
        assert!(list1[5].starts_with(r"\providecommand{\R}{\mathbf{R}}"));

        // Editing the macro definition must trigger full reparse and update dependents.
        let pos = src.find(r"\mathbb{R}").unwrap() as u64;
        doc.replace(pos..pos + r"\mathbb{R}".len() as u64, r"\mathcal{R}")
            .unwrap();
        let snap2 = doc.snapshot();
        let (p2, _, _) = prepare_preview(Some((&snap1, &p1, &proj1)), &snap2, &d, &cancel).unwrap();
        assert!(payloads(&p2)[1].starts_with(r"\providecommand{\R}{\mathcal{R}}"));
    }

    #[test]
    fn split_tagged_display_equation_extracts_single_and_multiline_align_tags() {
        let single = r"\text{系统总能量 } E = \sqrt{(mc^2)^2 + (pc)^2} \qquad\tag{1}";
        let parsed = split_tagged_display_equation(single).expect("tagged single");
        assert!(!parsed.is_aligned);
        assert_eq!(parsed.rows.len(), 1);
        assert_eq!(parsed.rows[0].tag.as_deref(), Some("(1)"));
        assert!(!parsed.rows[0].latex.contains(r"\qquad"));
        assert!(!parsed.rows[0].latex.contains(r"\tag"));

        let align = r"\begin{align}
f(x) &= x^2 + \begin{pmatrix}1 & 0 \\ 0 & 1\end{pmatrix} \tag{2} \\
     &= g(x) \notag \\
h(x) &= y \tag*{A.1}
\end{align}";
        let parsed_align = split_tagged_display_equation(align).expect("tagged align");
        assert!(parsed_align.is_aligned);
        assert_eq!(parsed_align.rows.len(), 3);
        assert_eq!(parsed_align.rows[0].tag.as_deref(), Some("(2)"));
        assert_eq!(
            parsed_align.rows[0].aligned_split.as_ref().unwrap().0,
            "f(x)"
        );
        assert!(
            parsed_align.rows[0]
                .aligned_split
                .as_ref()
                .unwrap()
                .1
                .contains(r"\begin{pmatrix}1 & 0 \\ 0 & 1\end{pmatrix}")
        );
        assert_eq!(parsed_align.rows[1].tag, None);
        assert_eq!(parsed_align.rows[1].aligned_split.as_ref().unwrap().0, "");
        assert_eq!(parsed_align.rows[2].tag.as_deref(), Some("A.1"));

        // Untagged display math returns None so exporters keep standard centered OMML.
        assert_eq!(split_tagged_display_equation("E = mc^2"), None);
    }

    #[test]
    fn collect_document_labels_and_resolve_prose_refs() {
        let d = papyrus_config::DialectOptions {
            enable_inline_math: true,
            ..Default::default()
        };
        let opts = crate::options_from_dialect(&d);
        let src = concat!(
            "前文保留\n",
            "$$E=mc^2 \\label{einstein}$$\n",
            "$$a=b \\label{dup}$$\n",
            "$$c=d \\label{dup}$$\n",
            "后文保留，参见 \\eqref{einstein}、\\ref{einstein}、\\eqref{dup}、\\eqref{missing}。\n",
        );
        let labels = collect_document_labels(src, opts, &d);
        assert_eq!(labels.get("einstein").map(String::as_str), Some("1"));
        assert!(!labels.contains_key("dup"));

        let prose =
            r"后文保留，参见 \eqref{einstein}、\ref{einstein}、\eqref{dup}、\\eqref{einstein}。";
        let resolved = resolve_prose_equation_refs(prose, &labels).expect("should resolve");
        assert_eq!(
            resolved,
            r"后文保留，参见 (1)、1、\eqref{dup}、\\eqref{einstein}。"
        );
        assert_eq!(resolve_prose_equation_refs("无引用", &labels), None);
    }
}
