//! Pure-Rust multi-language lexical syntax highlighter with cross-line state.
//!
//! Designed for fast, zero-dependency, UTF-8-safe syntax highlighting of fenced
//! code blocks across 30+ programming, markup, data, and shell languages.

use std::ops::Range;

/// Semantic token category mapped to theme syntax palette colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenKind {
    Plain,
    Keyword,
    Type,
    String,
    Number,
    Comment,
    Function,
    Attribute,
    Operator,
    Punctuation,
    Constant,
    Tag,
    Variable,
}

/// A highlighted byte span within a single line (UTF-8 byte offsets).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightSpan {
    pub range: Range<usize>,
    pub kind: TokenKind,
}

/// Recognized language families for syntax highlighting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    Rust,
    C,
    Cpp,
    CSharp,
    Java,
    Kotlin,
    Swift,
    Go,
    Zig,
    Dart,
    JavaScript,
    TypeScript,
    Python,
    Shell,
    PowerShell,
    Json,
    Yaml,
    Toml,
    Ini,
    Html,
    Css,
    Sql,
    Markdown,
    Lua,
    Ruby,
    Php,
    Latex,
    Diff,
    Dockerfile,
    Makefile,
    Plain,
}

impl Language {
    /// Resolves a fenced code block info string (e.g. `"rust"`, `"ts,ignore"`, `"c++"`).
    pub fn from_info(info: &str) -> Self {
        let token = info
            .trim()
            .split(|c: char| c.is_whitespace() || c == ',' || c == '{' || c == ';')
            .next()
            .unwrap_or("")
            .trim_start_matches('.');
        match token.to_ascii_lowercase().as_str() {
            "rs" | "rust" => Self::Rust,
            "c" | "h" => Self::C,
            "cpp" | "c++" | "cc" | "cxx" | "hpp" | "hxx" | "hh" | "objc" | "objective-c" => {
                Self::Cpp
            }
            "cs" | "csharp" | "c#" => Self::CSharp,
            "java" => Self::Java,
            "kt" | "kts" | "kotlin" => Self::Kotlin,
            "swift" => Self::Swift,
            "go" | "golang" => Self::Go,
            "zig" => Self::Zig,
            "dart" => Self::Dart,
            "js" | "javascript" | "mjs" | "cjs" | "jsx" => Self::JavaScript,
            "ts" | "typescript" | "mts" | "cts" | "tsx" => Self::TypeScript,
            "py" | "python" | "py3" | "pyi" => Self::Python,
            "sh" | "bash" | "zsh" | "shell" | "console" | "fish" | "ksh" => Self::Shell,
            "ps1" | "pwsh" | "powershell" | "psm1" | "psd1" | "bat" | "cmd" => Self::PowerShell,
            "json" | "jsonc" | "json5" | "jsonl" => Self::Json,
            "yaml" | "yml" => Self::Yaml,
            "toml" => Self::Toml,
            "ini" | "cfg" | "conf" | "env" | "properties" => Self::Ini,
            "html" | "htm" | "xml" | "svg" | "xhtml" | "vue" | "svelte" | "xaml" => Self::Html,
            "css" | "scss" | "sass" | "less" => Self::Css,
            "sql" | "mysql" | "postgres" | "postgresql" | "sqlite" | "tsql" | "plsql" => Self::Sql,
            "md" | "markdown" | "mdx" => Self::Markdown,
            "lua" => Self::Lua,
            "rb" | "ruby" => Self::Ruby,
            "php" => Self::Php,
            "tex" | "latex" => Self::Latex,
            "diff" | "patch" => Self::Diff,
            "dockerfile" | "docker" => Self::Dockerfile,
            "makefile" | "make" | "mk" | "cmake" => Self::Makefile,
            _ => Self::Plain,
        }
    }
}

/// Cross-line lexer state carried between consecutive lines of a code block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineState {
    #[default]
    Normal,
    BlockCommentC,
    BlockCommentHtml,
    BlockCommentLua,
    TripleDoubleQuote,
    TripleSingleQuote,
    BacktickString,
}

/// Highlights an entire code block and returns token spans for each line.
pub fn highlight_block(info: &str, code: &str) -> Vec<Vec<HighlightSpan>> {
    let lang = Language::from_info(info);
    let mut state = LineState::Normal;
    code.split('\n')
        .map(|raw| {
            let line = raw.strip_suffix('\r').unwrap_or(raw);
            highlight_line(lang, line, &mut state)
        })
        .collect()
}

/// Highlights a single line, updating `state` for multi-line constructs.
pub fn highlight_line(lang: Language, line: &str, state: &mut LineState) -> Vec<HighlightSpan> {
    if line.is_empty() || lang == Language::Plain {
        return Vec::new();
    }
    match lang {
        Language::Diff => highlight_diff_line(line),
        Language::Html => highlight_html_line(line, state),
        Language::Css => highlight_css_line(line, state),
        Language::Json => highlight_json_line(line),
        Language::Yaml => highlight_yaml_line(line),
        Language::Toml | Language::Ini => highlight_toml_ini_line(lang, line, state),
        Language::Markdown => highlight_markdown_line(line),
        Language::Latex => highlight_latex_line(line),
        _ => highlight_code_line(lang, line, state),
    }
}

fn push_span(out: &mut Vec<HighlightSpan>, range: Range<usize>, kind: TokenKind) {
    if range.is_empty() || kind == TokenKind::Plain {
        return;
    }
    if let Some(last) = out.last_mut()
        && last.kind == kind
        && last.range.end == range.start
    {
        last.range.end = range.end;
        return;
    }
    out.push(HighlightSpan { range, kind });
}

fn highlight_diff_line(line: &str) -> Vec<HighlightSpan> {
    let kind = if line.starts_with("+++") || line.starts_with("---") || line.starts_with("diff ") {
        TokenKind::Keyword
    } else if line.starts_with("@@") {
        TokenKind::Attribute
    } else if line.starts_with('+') {
        TokenKind::String
    } else if line.starts_with('-') {
        TokenKind::Tag
    } else {
        TokenKind::Plain
    };
    let mut out = Vec::new();
    push_span(&mut out, 0..line.len(), kind);
    out
}

fn highlight_markdown_line(line: &str) -> Vec<HighlightSpan> {
    let mut out = Vec::new();
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') {
        push_span(&mut out, 0..line.len(), TokenKind::Keyword);
        return out;
    }
    if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
        push_span(&mut out, 0..line.len(), TokenKind::Attribute);
        return out;
    }
    if trimmed.starts_with('>') {
        push_span(&mut out, 0..line.len(), TokenKind::Comment);
        return out;
    }
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            i += 1;
            while i < bytes.len() && bytes[i] != b'`' {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            push_span(&mut out, start..i, TokenKind::String);
        } else if bytes[i] == b'*' || bytes[i] == b'_' || bytes[i] == b'[' || bytes[i] == b']' {
            push_span(&mut out, i..i + 1, TokenKind::Operator);
            i += 1;
        } else {
            i += utf8_char_len(bytes[i]);
        }
    }
    out
}

fn highlight_latex_line(line: &str) -> Vec<HighlightSpan> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                push_span(&mut out, i..bytes.len(), TokenKind::Comment);
                break;
            }
            b'\\' => {
                let start = i;
                i += 1;
                if i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                } else if i < bytes.len() {
                    i += utf8_char_len(bytes[i]);
                }
                push_span(&mut out, start..i, TokenKind::Keyword);
            }
            b'$' => {
                push_span(&mut out, i..i + 1, TokenKind::Attribute);
                i += 1;
            }
            b'{' | b'}' | b'[' | b']' => {
                push_span(&mut out, i..i + 1, TokenKind::Punctuation);
                i += 1;
            }
            b'^' | b'_' | b'&' => {
                push_span(&mut out, i..i + 1, TokenKind::Operator);
                i += 1;
            }
            _ => i += utf8_char_len(bytes[i]),
        }
    }
    out
}

fn highlight_html_line(line: &str, state: &mut LineState) -> Vec<HighlightSpan> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;

    if *state == LineState::BlockCommentHtml {
        if let Some(pos) = line.find("-->") {
            let end = pos + 3;
            push_span(&mut out, 0..end, TokenKind::Comment);
            *state = LineState::Normal;
            i = end;
        } else {
            push_span(&mut out, 0..bytes.len(), TokenKind::Comment);
            return out;
        }
    }

    while i < bytes.len() {
        if line[i..].starts_with("<!--") {
            let start = i;
            if let Some(rel) = line[i + 4..].find("-->") {
                let end = i + 4 + rel + 3;
                push_span(&mut out, start..end, TokenKind::Comment);
                i = end;
            } else {
                push_span(&mut out, start..bytes.len(), TokenKind::Comment);
                *state = LineState::BlockCommentHtml;
                break;
            }
        } else if bytes[i] == b'<' {
            let tag_open = i;
            i += 1;
            if i < bytes.len() && (bytes[i] == b'/' || bytes[i] == b'!' || bytes[i] == b'?') {
                i += 1;
            }
            let name_start = i;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric()
                    || bytes[i] == b'-'
                    || bytes[i] == b'_'
                    || bytes[i] == b':')
            {
                i += 1;
            }
            if i > name_start {
                push_span(&mut out, tag_open..i, TokenKind::Tag);
            } else {
                push_span(&mut out, tag_open..i, TokenKind::Punctuation);
            }
            // Scan attributes inside tag until '>'
            while i < bytes.len() && bytes[i] != b'>' {
                if bytes[i].is_ascii_whitespace() {
                    i += 1;
                } else if bytes[i] == b'"' || bytes[i] == b'\'' {
                    let end = scan_quoted(bytes, i, bytes[i]);
                    push_span(&mut out, i..end, TokenKind::String);
                    i = end;
                } else if bytes[i] == b'=' || bytes[i] == b'/' {
                    push_span(&mut out, i..i + 1, TokenKind::Punctuation);
                    i += 1;
                } else if bytes[i].is_ascii_alphabetic() || bytes[i] == b'@' || bytes[i] == b':' {
                    let attr_start = i;
                    i += 1;
                    while i < bytes.len()
                        && (bytes[i].is_ascii_alphanumeric()
                            || matches!(bytes[i], b'-' | b'_' | b':' | b'.'))
                    {
                        i += 1;
                    }
                    push_span(&mut out, attr_start..i, TokenKind::Attribute);
                } else {
                    i += utf8_char_len(bytes[i]);
                }
            }
            if i < bytes.len() && bytes[i] == b'>' {
                push_span(&mut out, i..i + 1, TokenKind::Tag);
                i += 1;
            }
        } else if bytes[i] == b'&' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'#') {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b';' {
                i += 1;
                push_span(&mut out, start..i, TokenKind::Constant);
            }
        } else {
            i += utf8_char_len(bytes[i]);
        }
    }
    out
}

fn highlight_css_line(line: &str, state: &mut LineState) -> Vec<HighlightSpan> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;

    if *state == LineState::BlockCommentC {
        if let Some(pos) = line.find("*/") {
            let end = pos + 2;
            push_span(&mut out, 0..end, TokenKind::Comment);
            *state = LineState::Normal;
            i = end;
        } else {
            push_span(&mut out, 0..bytes.len(), TokenKind::Comment);
            return out;
        }
    }

    while i < bytes.len() {
        if line[i..].starts_with("/*") {
            let start = i;
            if let Some(rel) = line[i + 2..].find("*/") {
                let end = i + 2 + rel + 2;
                push_span(&mut out, start..end, TokenKind::Comment);
                i = end;
            } else {
                push_span(&mut out, start..bytes.len(), TokenKind::Comment);
                *state = LineState::BlockCommentC;
                break;
            }
        } else if line[i..].starts_with("//") {
            push_span(&mut out, i..bytes.len(), TokenKind::Comment);
            break;
        } else if bytes[i] == b'"' || bytes[i] == b'\'' {
            let end = scan_quoted(bytes, i, bytes[i]);
            push_span(&mut out, i..end, TokenKind::String);
            i = end;
        } else if bytes[i] == b'@' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
                i += 1;
            }
            push_span(&mut out, start..i, TokenKind::Keyword);
        } else if bytes[i] == b'#' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
                i += 1;
            }
            let token = &line[start + 1..i];
            let is_hex = matches!(token.len(), 3 | 4 | 6 | 8)
                && token.bytes().all(|b| b.is_ascii_hexdigit());
            push_span(
                &mut out,
                start..i,
                if is_hex {
                    TokenKind::Number
                } else {
                    TokenKind::Tag
                },
            );
        } else if bytes[i].is_ascii_digit() {
            let start = i;
            i = scan_number(bytes, i);
            while i < bytes.len() && (bytes[i].is_ascii_alphabetic() || bytes[i] == b'%') {
                i += 1;
            }
            push_span(&mut out, start..i, TokenKind::Number);
        } else if bytes[i].is_ascii_alphabetic() || bytes[i] == b'-' || bytes[i] == b'.' {
            let start = i;
            let is_class = bytes[i] == b'.';
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_')
            {
                i += 1;
            }
            let rest = line[i..].trim_start();
            let kind = if is_class {
                TokenKind::Type
            } else if rest.starts_with(':') {
                TokenKind::Attribute
            } else if rest.starts_with('(') {
                TokenKind::Function
            } else {
                TokenKind::Plain
            };
            push_span(&mut out, start..i, kind);
        } else if matches!(bytes[i], b'{' | b'}' | b'(' | b')' | b':' | b';' | b',') {
            push_span(&mut out, i..i + 1, TokenKind::Punctuation);
            i += 1;
        } else {
            i += utf8_char_len(bytes[i]);
        }
    }
    out
}

fn highlight_json_line(line: &str) -> Vec<HighlightSpan> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if line[i..].starts_with("//") {
            push_span(&mut out, i..bytes.len(), TokenKind::Comment);
            break;
        } else if bytes[i] == b'"' {
            let end = scan_quoted(bytes, i, b'"');
            let is_key = line[end..].trim_start().starts_with(':');
            push_span(
                &mut out,
                i..end,
                if is_key {
                    TokenKind::Attribute
                } else {
                    TokenKind::String
                },
            );
            i = end;
        } else if bytes[i].is_ascii_digit()
            || (bytes[i] == b'-' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            let start = i;
            if bytes[i] == b'-' {
                i += 1;
            }
            i = scan_number(bytes, i);
            push_span(&mut out, start..i, TokenKind::Number);
        } else if bytes[i].is_ascii_alphabetic() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            if matches!(&line[start..i], "true" | "false" | "null") {
                push_span(&mut out, start..i, TokenKind::Constant);
            }
        } else if matches!(bytes[i], b'{' | b'}' | b'[' | b']' | b':' | b',') {
            push_span(&mut out, i..i + 1, TokenKind::Punctuation);
            i += 1;
        } else {
            i += utf8_char_len(bytes[i]);
        }
    }
    out
}

fn highlight_yaml_line(line: &str) -> Vec<HighlightSpan> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') {
        push_span(&mut out, 0..bytes.len(), TokenKind::Comment);
        return out;
    }
    if trimmed == "---" || trimmed == "..." {
        push_span(&mut out, 0..bytes.len(), TokenKind::Keyword);
        return out;
    }
    let mut i = 0;
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    if line[i..].starts_with("- ") {
        push_span(&mut out, i..i + 1, TokenKind::Operator);
        i += 2;
    }
    // Key before ':'
    if let Some(colon) = line[i..].find(':') {
        let key_end = i + colon;
        let after = bytes.get(key_end + 1).copied();
        if after.is_none() || after == Some(b' ') || after == Some(b'\t') {
            push_span(&mut out, i..key_end, TokenKind::Attribute);
            push_span(&mut out, key_end..key_end + 1, TokenKind::Punctuation);
            i = key_end + 1;
        }
    }
    while i < bytes.len() {
        if bytes[i] == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
            push_span(&mut out, i..bytes.len(), TokenKind::Comment);
            break;
        } else if bytes[i] == b'"' || bytes[i] == b'\'' {
            let end = scan_quoted(bytes, i, bytes[i]);
            push_span(&mut out, i..end, TokenKind::String);
            i = end;
        } else if bytes[i].is_ascii_digit() {
            let start = i;
            i = scan_number(bytes, i);
            push_span(&mut out, start..i, TokenKind::Number);
        } else if bytes[i].is_ascii_alphabetic() {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if matches!(
                &line[start..i],
                "true" | "false" | "null" | "yes" | "no" | "on" | "off"
            ) {
                push_span(&mut out, start..i, TokenKind::Constant);
            }
        } else {
            i += utf8_char_len(bytes[i]);
        }
    }
    out
}

fn highlight_toml_ini_line(
    lang: Language,
    line: &str,
    state: &mut LineState,
) -> Vec<HighlightSpan> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let trimmed = line.trim_start();
    if *state == LineState::TripleDoubleQuote {
        if let Some(pos) = line.find("\"\"\"") {
            let end = pos + 3;
            push_span(&mut out, 0..end, TokenKind::String);
            *state = LineState::Normal;
        } else {
            push_span(&mut out, 0..bytes.len(), TokenKind::String);
        }
        return out;
    }
    if trimmed.starts_with('#') || (lang == Language::Ini && trimmed.starts_with(';')) {
        push_span(&mut out, 0..bytes.len(), TokenKind::Comment);
        return out;
    }
    if trimmed.starts_with('[') {
        let start = line.len() - trimmed.len();
        let end = line.find(']').map_or(bytes.len(), |p| p + 1);
        push_span(&mut out, start..end, TokenKind::Type);
        return out;
    }
    let mut i = 0;
    if let Some(eq) = line.find('=') {
        let key_part = line[..eq].trim_end();
        if !key_part.is_empty() {
            let start = key_part.len() - key_part.trim_start().len();
            push_span(&mut out, start..key_part.len(), TokenKind::Attribute);
        }
        push_span(&mut out, eq..eq + 1, TokenKind::Operator);
        i = eq + 1;
    }
    while i < bytes.len() {
        if bytes[i] == b'#' {
            push_span(&mut out, i..bytes.len(), TokenKind::Comment);
            break;
        } else if line[i..].starts_with("\"\"\"") {
            let start = i;
            if let Some(rel) = line[i + 3..].find("\"\"\"") {
                let end = i + 3 + rel + 3;
                push_span(&mut out, start..end, TokenKind::String);
                i = end;
            } else {
                push_span(&mut out, start..bytes.len(), TokenKind::String);
                *state = LineState::TripleDoubleQuote;
                break;
            }
        } else if bytes[i] == b'"' || bytes[i] == b'\'' {
            let end = scan_quoted(bytes, i, bytes[i]);
            push_span(&mut out, i..end, TokenKind::String);
            i = end;
        } else if bytes[i].is_ascii_digit() {
            let start = i;
            i = scan_number(bytes, i);
            push_span(&mut out, start..i, TokenKind::Number);
        } else if bytes[i].is_ascii_alphabetic() {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if matches!(&line[start..i], "true" | "false") {
                push_span(&mut out, start..i, TokenKind::Constant);
            }
        } else {
            i += utf8_char_len(bytes[i]);
        }
    }
    out
}

fn highlight_code_line(lang: Language, line: &str, state: &mut LineState) -> Vec<HighlightSpan> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;

    // Resume multi-line states from previous lines.
    match *state {
        LineState::BlockCommentC => {
            if let Some(pos) = line.find("*/") {
                let end = pos + 2;
                push_span(&mut out, 0..end, TokenKind::Comment);
                *state = LineState::Normal;
                i = end;
            } else {
                push_span(&mut out, 0..bytes.len(), TokenKind::Comment);
                return out;
            }
        }
        LineState::BlockCommentLua => {
            if let Some(pos) = line.find("]]") {
                let end = pos + 2;
                push_span(&mut out, 0..end, TokenKind::Comment);
                *state = LineState::Normal;
                i = end;
            } else {
                push_span(&mut out, 0..bytes.len(), TokenKind::Comment);
                return out;
            }
        }
        LineState::TripleDoubleQuote => {
            if let Some(pos) = line.find("\"\"\"") {
                let end = pos + 3;
                push_span(&mut out, 0..end, TokenKind::String);
                *state = LineState::Normal;
                i = end;
            } else {
                push_span(&mut out, 0..bytes.len(), TokenKind::String);
                return out;
            }
        }
        LineState::TripleSingleQuote => {
            if let Some(pos) = line.find("'''") {
                let end = pos + 3;
                push_span(&mut out, 0..end, TokenKind::String);
                *state = LineState::Normal;
                i = end;
            } else {
                push_span(&mut out, 0..bytes.len(), TokenKind::String);
                return out;
            }
        }
        LineState::BacktickString => {
            let end = scan_backtick_continuation(bytes, 0);
            push_span(&mut out, 0..end, TokenKind::String);
            if end < bytes.len() || bytes.last() == Some(&b'`') {
                *state = LineState::Normal;
            }
            i = end;
        }
        LineState::Normal | LineState::BlockCommentHtml => {}
    }

    let hash_comment = matches!(
        lang,
        Language::Python
            | Language::Shell
            | Language::PowerShell
            | Language::Ruby
            | Language::Dockerfile
            | Language::Makefile
    );
    let slash_comment = !matches!(
        lang,
        Language::Python
            | Language::Shell
            | Language::PowerShell
            | Language::Sql
            | Language::Lua
            | Language::Ruby
            | Language::Dockerfile
            | Language::Makefile
    );
    let dash_comment = matches!(lang, Language::Sql | Language::Lua);

    // Preprocessor / attribute line prefix in C/C++ (`#include`, `#define`, ...).
    if matches!(lang, Language::C | Language::Cpp) && i == 0 {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') {
            let start = line.len() - trimmed.len();
            let mut end = start + 1;
            while end < bytes.len() && bytes[end].is_ascii_whitespace() {
                end += 1;
            }
            while end < bytes.len() && bytes[end].is_ascii_alphabetic() {
                end += 1;
            }
            push_span(&mut out, start..end, TokenKind::Attribute);
            i = end;
        }
    }

    // Rust outer/inner attribute `#[...]` / `#![...]`.
    if lang == Language::Rust && i == 0 {
        let trimmed = line.trim_start();
        if trimmed.starts_with("#[") || trimmed.starts_with("#![") {
            let start = line.len() - trimmed.len();
            push_span(&mut out, start..bytes.len(), TokenKind::Attribute);
            return out;
        }
    }

    let mut prev_ident: Option<&str> = None;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }

        // Comments
        if slash_comment && line[i..].starts_with("//") {
            push_span(&mut out, i..bytes.len(), TokenKind::Comment);
            break;
        }
        if slash_comment && line[i..].starts_with("/*") {
            let start = i;
            if let Some(rel) = line[i + 2..].find("*/") {
                let end = i + 2 + rel + 2;
                push_span(&mut out, start..end, TokenKind::Comment);
                i = end;
                continue;
            }
            push_span(&mut out, start..bytes.len(), TokenKind::Comment);
            *state = LineState::BlockCommentC;
            break;
        }
        if hash_comment && b == b'#' {
            push_span(&mut out, i..bytes.len(), TokenKind::Comment);
            break;
        }
        if lang == Language::Lua && line[i..].starts_with("--[[") {
            let start = i;
            if let Some(rel) = line[i + 4..].find("]]") {
                let end = i + 4 + rel + 2;
                push_span(&mut out, start..end, TokenKind::Comment);
                i = end;
                continue;
            }
            push_span(&mut out, start..bytes.len(), TokenKind::Comment);
            *state = LineState::BlockCommentLua;
            break;
        }
        if dash_comment && line[i..].starts_with("--") {
            push_span(&mut out, i..bytes.len(), TokenKind::Comment);
            break;
        }
        if lang == Language::Sql && line[i..].starts_with("/*") {
            let start = i;
            if let Some(rel) = line[i + 2..].find("*/") {
                let end = i + 2 + rel + 2;
                push_span(&mut out, start..end, TokenKind::Comment);
                i = end;
                continue;
            }
            push_span(&mut out, start..bytes.len(), TokenKind::Comment);
            *state = LineState::BlockCommentC;
            break;
        }

        // Decorators / annotations `@name`
        if b == b'@'
            && matches!(
                lang,
                Language::Python
                    | Language::Java
                    | Language::Kotlin
                    | Language::TypeScript
                    | Language::JavaScript
                    | Language::Swift
                    | Language::Dart
                    | Language::Zig
            )
        {
            let start = i;
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.')
            {
                i += 1;
            }
            push_span(&mut out, start..i, TokenKind::Attribute);
            prev_ident = None;
            continue;
        }

        // Shell / PowerShell / PHP variables `$foo`
        if b == b'$'
            && matches!(
                lang,
                Language::Shell | Language::PowerShell | Language::Php | Language::Makefile
            )
        {
            let start = i;
            i += 1;
            if i < bytes.len() && bytes[i] == b'{' {
                while i < bytes.len() && bytes[i] != b'}' {
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
            } else {
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
            }
            push_span(&mut out, start..i, TokenKind::Variable);
            prev_ident = None;
            continue;
        }

        // Triple-quoted strings (Python / Kotlin / Swift / Dart)
        if matches!(
            lang,
            Language::Python | Language::Kotlin | Language::Swift | Language::Dart
        ) && (line[i..].starts_with("\"\"\"") || line[i..].starts_with("'''"))
        {
            let quote = &line[i..i + 3];
            let start = i;
            if let Some(rel) = line[i + 3..].find(quote) {
                let end = i + 3 + rel + 3;
                push_span(&mut out, start..end, TokenKind::String);
                i = end;
            } else {
                push_span(&mut out, start..bytes.len(), TokenKind::String);
                *state = if quote == "\"\"\"" {
                    LineState::TripleDoubleQuote
                } else {
                    LineState::TripleSingleQuote
                };
                break;
            }
            prev_ident = None;
            continue;
        }

        // Backtick template/raw strings (JS/TS/Go/Shell)
        if b == b'`'
            && matches!(
                lang,
                Language::JavaScript | Language::TypeScript | Language::Go | Language::Shell
            )
        {
            let start = i;
            let end = scan_backtick_continuation(bytes, i + 1);
            push_span(&mut out, start..end, TokenKind::String);
            if end == bytes.len() && bytes.last() != Some(&b'`') {
                *state = LineState::BacktickString;
            }
            i = end;
            prev_ident = None;
            continue;
        }

        // Double-quoted strings
        if b == b'"' {
            let end = scan_quoted(bytes, i, b'"');
            push_span(&mut out, i..end, TokenKind::String);
            i = end;
            prev_ident = None;
            continue;
        }

        // Single-quoted strings or Rust lifetimes (`'a`, `'static`)
        if b == b'\'' {
            if lang == Language::Rust {
                // Distinguish Rust lifetime `'a` / `'static` from char literal `'x'` / `'\n'`.
                let is_char_lit = (i + 2 < bytes.len() && bytes[i + 2] == b'\'')
                    || (i + 1 < bytes.len() && bytes[i + 1] == b'\\');
                if !is_char_lit
                    && i + 1 < bytes.len()
                    && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_')
                {
                    let start = i;
                    i += 1;
                    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_')
                    {
                        i += 1;
                    }
                    push_span(&mut out, start..i, TokenKind::Attribute);
                    prev_ident = None;
                    continue;
                }
            }
            let end = scan_quoted(bytes, i, b'\'');
            push_span(&mut out, i..end, TokenKind::String);
            i = end;
            prev_ident = None;
            continue;
        }

        // Numbers
        if b.is_ascii_digit() {
            let start = i;
            i = scan_number(bytes, i);
            push_span(&mut out, start..i, TokenKind::Number);
            prev_ident = None;
            continue;
        }

        // Identifiers, keywords, types, functions, macros
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &line[start..i];
            // Rust macro invocation `foo!`
            if lang == Language::Rust && bytes.get(i) == Some(&b'!') {
                push_span(&mut out, start..i + 1, TokenKind::Attribute);
                i += 1;
                prev_ident = None;
                continue;
            }
            let kind = classify_word(lang, word, prev_ident, &line[i..]);
            push_span(&mut out, start..i, kind);
            prev_ident = Some(word);
            continue;
        }

        // Operators and punctuation
        if matches!(
            b,
            b'+' | b'-'
                | b'*'
                | b'/'
                | b'%'
                | b'='
                | b'!'
                | b'<'
                | b'>'
                | b'&'
                | b'|'
                | b'^'
                | b'~'
                | b'?'
        ) {
            push_span(&mut out, i..i + 1, TokenKind::Operator);
            i += 1;
            prev_ident = None;
        } else if matches!(
            b,
            b'{' | b'}' | b'(' | b')' | b'[' | b']' | b',' | b';' | b':' | b'.'
        ) {
            push_span(&mut out, i..i + 1, TokenKind::Punctuation);
            i += 1;
            if b != b'.' && b != b':' {
                prev_ident = None;
            }
        } else {
            i += utf8_char_len(b);
            prev_ident = None;
        }
    }

    out
}

fn classify_word(lang: Language, word: &str, prev_ident: Option<&str>, rest: &str) -> TokenKind {
    if is_keyword(lang, word) {
        return TokenKind::Keyword;
    }
    if is_constant(lang, word) {
        return TokenKind::Constant;
    }
    if is_builtin_type(lang, word) {
        return TokenKind::Type;
    }
    if matches!(word, "self" | "Self" | "this" | "super" | "cls") {
        return TokenKind::Variable;
    }
    if prev_ident.is_some_and(|p| matches!(p, "fn" | "def" | "function" | "func" | "sub")) {
        return TokenKind::Function;
    }
    if prev_ident.is_some_and(|p| {
        matches!(
            p,
            "struct" | "enum" | "trait" | "class" | "interface" | "type" | "impl" | "record"
        )
    }) {
        return TokenKind::Type;
    }
    let trimmed_rest = rest.trim_start();
    if trimmed_rest.starts_with('(') {
        return TokenKind::Function;
    }
    if word.len() >= 2
        && word
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        && word.bytes().any(|b| b.is_ascii_uppercase())
    {
        return TokenKind::Constant;
    }
    if word.as_bytes()[0].is_ascii_uppercase()
        && word.bytes().any(|b| b.is_ascii_lowercase())
        && !matches!(lang, Language::Sql | Language::Shell | Language::Dockerfile)
    {
        return TokenKind::Type;
    }
    TokenKind::Plain
}

fn is_keyword(lang: Language, word: &str) -> bool {
    match lang {
        Language::Rust => matches!(
            word,
            "as" | "async"
                | "await"
                | "break"
                | "const"
                | "continue"
                | "crate"
                | "dyn"
                | "else"
                | "enum"
                | "extern"
                | "fn"
                | "for"
                | "if"
                | "impl"
                | "in"
                | "let"
                | "loop"
                | "match"
                | "mod"
                | "move"
                | "mut"
                | "pub"
                | "ref"
                | "return"
                | "static"
                | "struct"
                | "trait"
                | "type"
                | "unsafe"
                | "use"
                | "where"
                | "while"
        ),
        Language::C | Language::Cpp => matches!(
            word,
            "auto"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "constexpr"
                | "continue"
                | "default"
                | "delete"
                | "do"
                | "else"
                | "enum"
                | "explicit"
                | "extern"
                | "for"
                | "friend"
                | "goto"
                | "if"
                | "inline"
                | "namespace"
                | "new"
                | "noexcept"
                | "operator"
                | "override"
                | "private"
                | "protected"
                | "public"
                | "return"
                | "sizeof"
                | "static"
                | "struct"
                | "switch"
                | "template"
                | "throw"
                | "try"
                | "typedef"
                | "typename"
                | "union"
                | "using"
                | "virtual"
                | "volatile"
                | "while"
        ),
        Language::JavaScript | Language::TypeScript => matches!(
            word,
            "as" | "async"
                | "await"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "continue"
                | "debugger"
                | "declare"
                | "default"
                | "delete"
                | "do"
                | "else"
                | "enum"
                | "export"
                | "extends"
                | "finally"
                | "for"
                | "from"
                | "function"
                | "if"
                | "implements"
                | "import"
                | "in"
                | "instanceof"
                | "interface"
                | "keyof"
                | "let"
                | "new"
                | "of"
                | "private"
                | "protected"
                | "public"
                | "readonly"
                | "return"
                | "static"
                | "switch"
                | "throw"
                | "try"
                | "type"
                | "typeof"
                | "var"
                | "void"
                | "while"
                | "yield"
        ),
        Language::Python => matches!(
            word,
            "and"
                | "as"
                | "assert"
                | "async"
                | "await"
                | "break"
                | "class"
                | "continue"
                | "def"
                | "del"
                | "elif"
                | "else"
                | "except"
                | "finally"
                | "for"
                | "from"
                | "global"
                | "if"
                | "import"
                | "in"
                | "is"
                | "lambda"
                | "match"
                | "nonlocal"
                | "not"
                | "or"
                | "pass"
                | "raise"
                | "return"
                | "try"
                | "while"
                | "with"
                | "yield"
        ),
        Language::Go => matches!(
            word,
            "break"
                | "case"
                | "chan"
                | "const"
                | "continue"
                | "default"
                | "defer"
                | "else"
                | "fallthrough"
                | "for"
                | "func"
                | "go"
                | "goto"
                | "if"
                | "import"
                | "interface"
                | "map"
                | "package"
                | "range"
                | "return"
                | "select"
                | "struct"
                | "switch"
                | "type"
                | "var"
        ),
        Language::Java | Language::CSharp | Language::Kotlin | Language::Swift | Language::Dart => {
            matches!(
                word,
                "abstract"
                    | "as"
                    | "async"
                    | "await"
                    | "break"
                    | "case"
                    | "catch"
                    | "class"
                    | "const"
                    | "continue"
                    | "default"
                    | "do"
                    | "else"
                    | "enum"
                    | "extends"
                    | "final"
                    | "finally"
                    | "for"
                    | "fun"
                    | "func"
                    | "guard"
                    | "if"
                    | "implements"
                    | "import"
                    | "in"
                    | "interface"
                    | "is"
                    | "let"
                    | "namespace"
                    | "new"
                    | "object"
                    | "override"
                    | "package"
                    | "private"
                    | "protected"
                    | "protocol"
                    | "public"
                    | "record"
                    | "return"
                    | "sealed"
                    | "static"
                    | "struct"
                    | "switch"
                    | "throw"
                    | "throws"
                    | "try"
                    | "using"
                    | "val"
                    | "var"
                    | "void"
                    | "when"
                    | "where"
                    | "while"
            )
        }
        Language::Zig => matches!(
            word,
            "and"
                | "asm"
                | "break"
                | "catch"
                | "comptime"
                | "const"
                | "continue"
                | "defer"
                | "else"
                | "enum"
                | "errdefer"
                | "error"
                | "export"
                | "extern"
                | "fn"
                | "for"
                | "if"
                | "inline"
                | "or"
                | "orelse"
                | "pub"
                | "return"
                | "struct"
                | "switch"
                | "test"
                | "try"
                | "union"
                | "var"
                | "while"
        ),
        Language::Shell | Language::PowerShell => matches!(
            word.to_ascii_lowercase().as_str(),
            "if" | "then"
                | "else"
                | "elif"
                | "elseif"
                | "fi"
                | "for"
                | "foreach"
                | "in"
                | "do"
                | "done"
                | "while"
                | "until"
                | "case"
                | "esac"
                | "switch"
                | "function"
                | "return"
                | "local"
                | "export"
                | "param"
                | "try"
                | "catch"
                | "finally"
                | "throw"
                | "break"
                | "continue"
                | "exit"
                | "echo"
                | "set"
        ),
        Language::Sql => matches!(
            word.to_ascii_uppercase().as_str(),
            "SELECT"
                | "FROM"
                | "WHERE"
                | "INSERT"
                | "INTO"
                | "VALUES"
                | "UPDATE"
                | "SET"
                | "DELETE"
                | "CREATE"
                | "TABLE"
                | "INDEX"
                | "VIEW"
                | "DROP"
                | "ALTER"
                | "ADD"
                | "JOIN"
                | "INNER"
                | "LEFT"
                | "RIGHT"
                | "OUTER"
                | "ON"
                | "AS"
                | "AND"
                | "OR"
                | "NOT"
                | "IN"
                | "IS"
                | "LIKE"
                | "BETWEEN"
                | "ORDER"
                | "BY"
                | "GROUP"
                | "HAVING"
                | "LIMIT"
                | "OFFSET"
                | "DISTINCT"
                | "UNION"
                | "ALL"
                | "CASE"
                | "WHEN"
                | "THEN"
                | "ELSE"
                | "END"
                | "PRIMARY"
                | "KEY"
                | "FOREIGN"
                | "REFERENCES"
                | "UNIQUE"
                | "DEFAULT"
                | "BEGIN"
                | "COMMIT"
                | "ROLLBACK"
                | "WITH"
                | "ASC"
                | "DESC"
        ),
        Language::Lua => matches!(
            word,
            "and"
                | "break"
                | "do"
                | "else"
                | "elseif"
                | "end"
                | "for"
                | "function"
                | "goto"
                | "if"
                | "in"
                | "local"
                | "not"
                | "or"
                | "repeat"
                | "return"
                | "then"
                | "until"
                | "while"
        ),
        Language::Ruby => matches!(
            word,
            "alias"
                | "and"
                | "begin"
                | "break"
                | "case"
                | "class"
                | "def"
                | "do"
                | "else"
                | "elsif"
                | "end"
                | "ensure"
                | "for"
                | "if"
                | "in"
                | "module"
                | "next"
                | "not"
                | "or"
                | "redo"
                | "rescue"
                | "retry"
                | "return"
                | "then"
                | "unless"
                | "until"
                | "when"
                | "while"
                | "yield"
        ),
        Language::Php => matches!(
            word,
            "abstract"
                | "as"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "continue"
                | "default"
                | "do"
                | "echo"
                | "else"
                | "elseif"
                | "extends"
                | "final"
                | "finally"
                | "fn"
                | "for"
                | "foreach"
                | "function"
                | "if"
                | "implements"
                | "interface"
                | "match"
                | "namespace"
                | "new"
                | "private"
                | "protected"
                | "public"
                | "return"
                | "static"
                | "switch"
                | "throw"
                | "trait"
                | "try"
                | "use"
                | "while"
                | "yield"
        ),
        Language::Dockerfile => matches!(
            word.to_ascii_uppercase().as_str(),
            "FROM"
                | "RUN"
                | "CMD"
                | "LABEL"
                | "EXPOSE"
                | "ENV"
                | "ADD"
                | "COPY"
                | "ENTRYPOINT"
                | "VOLUME"
                | "USER"
                | "WORKDIR"
                | "ARG"
                | "HEALTHCHECK"
                | "SHELL"
                | "AS"
        ),
        Language::Makefile => matches!(
            word,
            "ifeq"
                | "ifneq"
                | "ifdef"
                | "ifndef"
                | "else"
                | "endif"
                | "include"
                | "export"
                | "define"
                | "endef"
                | "project"
                | "add_executable"
                | "add_library"
                | "target_link_libraries"
                | "set"
                | "if"
                | "elseif"
        ),
        _ => false,
    }
}

fn is_constant(lang: Language, word: &str) -> bool {
    match lang {
        Language::Python => matches!(word, "True" | "False" | "None"),
        Language::Sql => matches!(
            word.to_ascii_uppercase().as_str(),
            "NULL" | "TRUE" | "FALSE"
        ),
        Language::Rust => matches!(word, "true" | "false" | "Some" | "None" | "Ok" | "Err"),
        Language::Go | Language::Lua | Language::Ruby | Language::Swift => {
            matches!(word, "true" | "false" | "nil" | "iota")
        }
        _ => matches!(
            word,
            "true" | "false" | "null" | "nullptr" | "NULL" | "undefined" | "NaN" | "Infinity"
        ),
    }
}

fn is_builtin_type(lang: Language, word: &str) -> bool {
    match lang {
        Language::Rust => matches!(
            word,
            "bool"
                | "char"
                | "str"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "isize"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
                | "f32"
                | "f64"
                | "String"
                | "Vec"
                | "Option"
                | "Result"
                | "Box"
                | "Arc"
                | "Rc"
        ),
        Language::C | Language::Cpp => matches!(
            word,
            "void"
                | "bool"
                | "char"
                | "short"
                | "int"
                | "long"
                | "float"
                | "double"
                | "signed"
                | "unsigned"
                | "size_t"
                | "uint8_t"
                | "uint16_t"
                | "uint32_t"
                | "uint64_t"
                | "int8_t"
                | "int16_t"
                | "int32_t"
                | "int64_t"
                | "string"
                | "vector"
                | "map"
        ),
        Language::Go => matches!(
            word,
            "bool"
                | "byte"
                | "rune"
                | "string"
                | "error"
                | "any"
                | "int"
                | "int8"
                | "int16"
                | "int32"
                | "int64"
                | "uint"
                | "uint8"
                | "uint16"
                | "uint32"
                | "uint64"
                | "uintptr"
                | "float32"
                | "float64"
        ),
        Language::TypeScript | Language::JavaScript => matches!(
            word,
            "string"
                | "number"
                | "boolean"
                | "any"
                | "unknown"
                | "never"
                | "bigint"
                | "symbol"
                | "object"
        ),
        Language::Python => matches!(
            word,
            "int" | "float" | "str" | "bool" | "bytes" | "list" | "dict" | "set" | "tuple"
        ),
        Language::Java | Language::CSharp | Language::Kotlin | Language::Dart => matches!(
            word,
            "int"
                | "long"
                | "short"
                | "byte"
                | "float"
                | "double"
                | "boolean"
                | "bool"
                | "char"
                | "string"
                | "String"
                | "void"
                | "object"
                | "decimal"
        ),
        Language::Sql => matches!(
            word.to_ascii_uppercase().as_str(),
            "INT"
                | "INTEGER"
                | "BIGINT"
                | "SMALLINT"
                | "VARCHAR"
                | "CHAR"
                | "TEXT"
                | "BOOLEAN"
                | "BOOL"
                | "FLOAT"
                | "DOUBLE"
                | "DECIMAL"
                | "NUMERIC"
                | "DATE"
                | "TIMESTAMP"
                | "BLOB"
                | "JSON"
                | "JSONB"
        ),
        _ => false,
    }
}

fn scan_quoted(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
        } else if bytes[i] == quote {
            return i + 1;
        } else {
            i += utf8_char_len(bytes[i]);
        }
    }
    bytes.len()
}

fn scan_backtick_continuation(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
        } else if bytes[i] == b'`' {
            return i + 1;
        } else {
            i += utf8_char_len(bytes[i]);
        }
    }
    bytes.len()
}

fn scan_number(bytes: &[u8], mut i: usize) -> usize {
    if bytes.get(i) == Some(&b'0')
        && matches!(
            bytes.get(i + 1),
            Some(b'x' | b'X' | b'b' | b'B' | b'o' | b'O')
        )
    {
        i += 2;
        while i < bytes.len() && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
            i += 1;
        }
    } else {
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
            i += 1;
        }
        if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                i += 1;
            }
        }
        if matches!(bytes.get(i), Some(b'e' | b'E')) {
            i += 1;
            if matches!(bytes.get(i), Some(b'+' | b'-')) {
                i += 1;
            }
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                i += 1;
            }
        }
    }
    // Optional type suffix like `u32`, `f64`, `usize`, `LL`.
    while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
        i += 1;
    }
    i
}

#[inline]
fn utf8_char_len(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first < 0xE0 {
        2
    } else if first < 0xF0 {
        3
    } else {
        4
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_aliases_resolve_cleanly() {
        assert_eq!(Language::from_info("rust"), Language::Rust);
        assert_eq!(Language::from_info("rs,no_run"), Language::Rust);
        assert_eq!(Language::from_info("tsx"), Language::TypeScript);
        assert_eq!(Language::from_info("C++"), Language::Cpp);
        assert_eq!(Language::from_info("pwsh"), Language::PowerShell);
        assert_eq!(Language::from_info("unknown_lang"), Language::Plain);
    }

    #[test]
    fn rust_highlighting_covers_keywords_types_strings_and_comments() {
        let code = "pub fn greet(name: &str) -> String {\n    /* multi\n       comment */\n    format!(\"hi {}\", name) // end\n}";
        let lines = highlight_block("rust", code);
        assert_eq!(lines.len(), 5);
        assert!(lines[0].iter().any(|s| s.kind == TokenKind::Keyword));
        assert!(lines[0].iter().any(|s| s.kind == TokenKind::Function));
        assert!(lines[0].iter().any(|s| s.kind == TokenKind::Type));
        assert_eq!(lines[1][0].kind, TokenKind::Comment);
        assert_eq!(lines[2][0].kind, TokenKind::Comment);
        assert!(lines[3].iter().any(|s| s.kind == TokenKind::Attribute));
        assert!(lines[3].iter().any(|s| s.kind == TokenKind::String));
        assert!(lines[3].iter().any(|s| s.kind == TokenKind::Comment));
    }

    #[test]
    fn utf8_and_multiline_python_strings_stay_on_char_boundaries() {
        let code = "msg = \"\"\"你好\n世界\"\"\"\nx = 42 # 注释";
        let lines = highlight_block("python", code);
        assert_eq!(lines.len(), 3);
        for (raw, spans) in code.split('\n').zip(&lines) {
            for span in spans {
                assert!(raw.is_char_boundary(span.range.start));
                assert!(raw.is_char_boundary(span.range.end));
                assert!(span.range.start < span.range.end);
            }
        }
        assert!(lines[1].iter().any(|s| s.kind == TokenKind::String));
        assert!(lines[2].iter().any(|s| s.kind == TokenKind::Number));
        assert!(lines[2].iter().any(|s| s.kind == TokenKind::Comment));
    }
}
