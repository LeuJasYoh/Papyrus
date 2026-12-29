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
    /// Resolves a fenced code block info string (e.g. `"rust"`, `"ts,ignore"`, `"{.rust}"`, `"language-py"`).
    pub fn from_info(info: &str) -> Self {
        let mut trimmed = info.trim();
        if let Some(rest) = trimmed.strip_prefix('{') {
            trimmed = rest.trim_start();
        }
        let mut token = trimmed
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | '{' | '}' | ';'))
            .next()
            .unwrap_or("")
            .trim_start_matches('.');
        let lower_tmp = token.to_ascii_lowercase();
        let stripped = lower_tmp
            .strip_prefix("language-")
            .or_else(|| lower_tmp.strip_prefix("lang-"))
            .unwrap_or(&lower_tmp);
        token = stripped;
        match token {
            "rs" | "rust" => Self::Rust,
            "c" | "h" => Self::C,
            "cpp" | "c++" | "cc" | "cxx" | "hpp" | "hxx" | "hh" | "h++" | "cu" | "cuh" | "ino"
            | "mm" | "objc" | "objective-c" => Self::Cpp,
            "cs" | "csharp" | "c#" => Self::CSharp,
            "java" => Self::Java,
            "kt" | "kts" | "kotlin" => Self::Kotlin,
            "swift" => Self::Swift,
            "go" | "golang" => Self::Go,
            "zig" => Self::Zig,
            "dart" => Self::Dart,
            "js" | "javascript" | "mjs" | "cjs" | "jsx" => Self::JavaScript,
            "ts" | "typescript" | "mts" | "cts" | "tsx" => Self::TypeScript,
            "py" | "python" | "py3" | "python3" | "pyi" | "pyw" => Self::Python,
            "sh" | "bash" | "zsh" | "shell" | "console" | "shellsession" | "fish" | "ksh"
            | "ash" | "dash" | "csh" | "tcsh" => Self::Shell,
            "ps" | "ps1" | "pwsh" | "powershell" | "psm1" | "psd1" | "bat" | "cmd" => {
                Self::PowerShell
            }
            "json" | "jsonc" | "json5" | "jsonl" | "ndjson" | "geojson" => Self::Json,
            "yaml" | "yml" => Self::Yaml,
            "toml" => Self::Toml,
            "ini" | "cfg" | "conf" | "env" | "dotenv" | "dosini" | "properties" => Self::Ini,
            "html" | "htm" | "xml" | "svg" | "xhtml" | "vue" | "svelte" | "xaml" | "plist"
            | "xsl" | "xslt" | "astro" | "razor" | "cshtml" => Self::Html,
            "css" | "scss" | "sass" | "less" | "postcss" | "stylus" => Self::Css,
            "sql" | "mysql" | "postgres" | "postgresql" | "pgsql" | "mariadb" | "sqlite"
            | "tsql" | "plsql" => Self::Sql,
            "md" | "markdown" | "mdx" | "mkd" | "gfm" => Self::Markdown,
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

    /// Canonical language identifier recognized by Pandoc's Skylighting engine.
    pub fn pandoc_name(self) -> Option<&'static str> {
        match self {
            Self::Rust => Some("rust"),
            Self::C => Some("c"),
            Self::Cpp => Some("cpp"),
            Self::CSharp => Some("csharp"),
            Self::Java => Some("java"),
            Self::Kotlin => Some("kotlin"),
            Self::Swift => Some("swift"),
            Self::Go => Some("go"),
            Self::Zig => Some("zig"),
            Self::Dart => Some("dart"),
            Self::JavaScript => Some("javascript"),
            Self::TypeScript => Some("typescript"),
            Self::Python => Some("python"),
            Self::Shell => Some("bash"),
            Self::PowerShell => Some("powershell"),
            Self::Json => Some("json"),
            Self::Yaml => Some("yaml"),
            Self::Toml => Some("toml"),
            Self::Ini => Some("ini"),
            Self::Html => Some("html"),
            Self::Css => Some("css"),
            Self::Sql => Some("sql"),
            Self::Markdown => Some("markdown"),
            Self::Lua => Some("lua"),
            Self::Ruby => Some("ruby"),
            Self::Php => Some("php"),
            Self::Latex => Some("latex"),
            Self::Diff => Some("diff"),
            Self::Dockerfile => Some("dockerfile"),
            Self::Makefile => Some("makefile"),
            Self::Plain => None,
        }
    }
}

/// Cross-line lexer state carried between consecutive lines of a code block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineState {
    #[default]
    Normal,
    BlockCommentC(u8),
    BlockCommentHtml,
    BlockCommentLua,
    BlockCommentPs,
    TripleDoubleQuote(bool),
    TripleSingleQuote(bool),
    BacktickString(bool),
    RustRawString(u8),
    CSharpVerbatimString,
    PsHereStringDouble,
    PsHereStringSingle,
    HtmlTag,
    HtmlScript,
    HtmlStyle,
    YamlBlockScalar(u16),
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
        Language::Json => highlight_json_line(line, state),
        Language::Yaml => highlight_yaml_line(line, state),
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

    if *state == LineState::HtmlScript {
        let lower = line.to_ascii_lowercase();
        if let Some(pos) = lower.find("</script") {
            if pos > 0 {
                let mut js_state = LineState::Normal;
                for sp in highlight_code_line(Language::JavaScript, &line[..pos], &mut js_state) {
                    push_span(&mut out, sp.range, sp.kind);
                }
            }
            *state = LineState::Normal;
            i = pos;
        } else {
            let mut js_state = LineState::Normal;
            return highlight_code_line(Language::JavaScript, line, &mut js_state);
        }
    } else if *state == LineState::HtmlStyle {
        let lower = line.to_ascii_lowercase();
        if let Some(pos) = lower.find("</style") {
            if pos > 0 {
                let mut css_state = LineState::Normal;
                for sp in highlight_css_line(&line[..pos], &mut css_state) {
                    push_span(&mut out, sp.range, sp.kind);
                }
            }
            *state = LineState::Normal;
            i = pos;
        } else {
            let mut css_state = LineState::Normal;
            return highlight_css_line(line, &mut css_state);
        }
    } else if *state == LineState::BlockCommentHtml {
        if let Some(pos) = line.find("-->") {
            let end = pos + 3;
            push_span(&mut out, 0..end, TokenKind::Comment);
            *state = LineState::Normal;
            i = end;
        } else {
            push_span(&mut out, 0..bytes.len(), TokenKind::Comment);
            return out;
        }
    } else if *state == LineState::HtmlTag {
        let closed = scan_html_tag_attrs(bytes, &mut i, &mut out);
        if closed {
            *state = LineState::Normal;
        } else {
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
            let is_closing = i < bytes.len() && bytes[i] == b'/';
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
            let tag_name = line[name_start..i].to_ascii_lowercase();
            if i > name_start {
                push_span(&mut out, tag_open..i, TokenKind::Tag);
            } else {
                push_span(&mut out, tag_open..i, TokenKind::Punctuation);
            }
            let closed = scan_html_tag_attrs(bytes, &mut i, &mut out);
            if !closed {
                *state = LineState::HtmlTag;
                break;
            }
            if !is_closing && !line[tag_open..i].trim_end().ends_with("/>") {
                if tag_name == "script" {
                    let tail = &line[i..];
                    let lower_tail = tail.to_ascii_lowercase();
                    if let Some(rel) = lower_tail.find("</script") {
                        let mut js_state = LineState::Normal;
                        for sp in
                            highlight_code_line(Language::JavaScript, &tail[..rel], &mut js_state)
                        {
                            push_span(&mut out, (i + sp.range.start)..(i + sp.range.end), sp.kind);
                        }
                        i += rel;
                    } else {
                        let mut js_state = LineState::Normal;
                        for sp in highlight_code_line(Language::JavaScript, tail, &mut js_state) {
                            push_span(&mut out, (i + sp.range.start)..(i + sp.range.end), sp.kind);
                        }
                        *state = LineState::HtmlScript;
                        break;
                    }
                } else if tag_name == "style" {
                    let tail = &line[i..];
                    let lower_tail = tail.to_ascii_lowercase();
                    if let Some(rel) = lower_tail.find("</style") {
                        let mut css_state = LineState::Normal;
                        for sp in highlight_css_line(&tail[..rel], &mut css_state) {
                            push_span(&mut out, (i + sp.range.start)..(i + sp.range.end), sp.kind);
                        }
                        i += rel;
                    } else {
                        let mut css_state = LineState::Normal;
                        for sp in highlight_css_line(tail, &mut css_state) {
                            push_span(&mut out, (i + sp.range.start)..(i + sp.range.end), sp.kind);
                        }
                        *state = LineState::HtmlStyle;
                        break;
                    }
                }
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

fn scan_html_tag_attrs(bytes: &[u8], i: &mut usize, out: &mut Vec<HighlightSpan>) -> bool {
    while *i < bytes.len() && bytes[*i] != b'>' {
        if bytes[*i].is_ascii_whitespace() {
            *i += 1;
        } else if bytes[*i] == b'"' || bytes[*i] == b'\'' {
            let end = scan_quoted_mode(bytes, *i, bytes[*i], EscapeMode::None);
            push_span(out, *i..end, TokenKind::String);
            *i = end;
        } else if bytes[*i] == b'=' || bytes[*i] == b'/' {
            push_span(out, *i..*i + 1, TokenKind::Punctuation);
            *i += 1;
        } else if bytes[*i].is_ascii_alphabetic() || bytes[*i] == b'@' || bytes[*i] == b':' {
            let attr_start = *i;
            *i += 1;
            while *i < bytes.len()
                && (bytes[*i].is_ascii_alphanumeric()
                    || matches!(bytes[*i], b'-' | b'_' | b':' | b'.'))
            {
                *i += 1;
            }
            push_span(out, attr_start..*i, TokenKind::Attribute);
        } else {
            *i += utf8_char_len(bytes[*i]);
        }
    }
    if *i < bytes.len() && bytes[*i] == b'>' {
        push_span(out, *i..*i + 1, TokenKind::Tag);
        *i += 1;
        true
    } else {
        false
    }
}

fn highlight_css_line(line: &str, state: &mut LineState) -> Vec<HighlightSpan> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;

    if let LineState::BlockCommentC(_) = *state {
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
                *state = LineState::BlockCommentC(1);
                break;
            }
        } else if line[i..].starts_with("//") && (i == 0 || bytes[i - 1] != b':') {
            push_span(&mut out, i..bytes.len(), TokenKind::Comment);
            break;
        } else if bytes[i] == b'"' || bytes[i] == b'\'' {
            let end = scan_quoted(bytes, i, bytes[i]);
            push_span(&mut out, i..end, TokenKind::String);
            i = end;
        } else if line[i..].len() >= 4
            && line[i..i + 4].eq_ignore_ascii_case("url(")
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
        {
            push_span(&mut out, i..i + 3, TokenKind::Function);
            push_span(&mut out, i + 3..i + 4, TokenKind::Punctuation);
            i += 4;
            let url_start = i;
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let end = scan_quoted(bytes, i, bytes[i]);
                push_span(&mut out, i..end, TokenKind::String);
                i = end;
            } else {
                while i < bytes.len() && bytes[i] != b')' {
                    i += utf8_char_len(bytes[i]);
                }
                push_span(&mut out, url_start..i, TokenKind::String);
            }
        } else if bytes[i] == b'@' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
                i += 1;
            }
            push_span(&mut out, start..i, TokenKind::Keyword);
        } else if bytes[i] == b'$' {
            let start = i;
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_')
            {
                i += 1;
            }
            push_span(&mut out, start..i, TokenKind::Variable);
        } else if bytes[i] == b'!' && line[i..].to_ascii_lowercase().starts_with("!important") {
            push_span(&mut out, i..i + 10, TokenKind::Keyword);
            i += 10;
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
        } else if bytes[i].is_ascii_digit()
            || (bytes[i] == b'-'
                && bytes
                    .get(i + 1)
                    .is_some_and(|&c| c.is_ascii_digit() || c == b'.')
                && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()))
            || (bytes[i] == b'.' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            let start = i;
            if bytes[i] == b'-' {
                i += 1;
            }
            if bytes.get(i) == Some(&b'.') {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
            } else {
                i = scan_number(bytes, i, false);
            }
            while i < bytes.len() && (bytes[i].is_ascii_alphabetic() || bytes[i] == b'%') {
                i += 1;
            }
            push_span(&mut out, start..i, TokenKind::Number);
        } else if line[i..].starts_with("--") {
            let start = i;
            i += 2;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_')
            {
                i += 1;
            }
            push_span(&mut out, start..i, TokenKind::Variable);
        } else if bytes[i] == b':'
            && bytes
                .get(i + 1)
                .is_some_and(|&c| c == b':' || c.is_ascii_alphabetic())
            && !line[..i].contains(':')
        {
            let start = i;
            i += 1;
            if bytes.get(i) == Some(&b':') {
                i += 1;
            }
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
                i += 1;
            }
            push_span(&mut out, start..i, TokenKind::Attribute);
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
            } else if rest.starts_with('{') || rest.starts_with(',') || rest.starts_with('>') {
                TokenKind::Tag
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

fn highlight_json_line(line: &str, state: &mut LineState) -> Vec<HighlightSpan> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    if let LineState::BlockCommentC(_) = *state {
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
        if line[i..].starts_with("//") {
            push_span(&mut out, i..bytes.len(), TokenKind::Comment);
            break;
        } else if line[i..].starts_with("/*") {
            let start = i;
            if let Some(rel) = line[i + 2..].find("*/") {
                let end = i + 2 + rel + 2;
                push_span(&mut out, start..end, TokenKind::Comment);
                i = end;
            } else {
                push_span(&mut out, start..bytes.len(), TokenKind::Comment);
                *state = LineState::BlockCommentC(1);
                break;
            }
        } else if bytes[i] == b'"' || bytes[i] == b'\'' {
            let end = scan_quoted(bytes, i, bytes[i]);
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
            i = scan_number(bytes, i, false);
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

fn highlight_yaml_line(line: &str, state: &mut LineState) -> Vec<HighlightSpan> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let trimmed = line.trim_start();
    let indent = (line.len() - trimmed.len()) as u16;
    if let LineState::YamlBlockScalar(min_indent) = *state {
        if trimmed.is_empty() || indent >= min_indent {
            push_span(&mut out, 0..bytes.len(), TokenKind::String);
            return out;
        }
        *state = LineState::Normal;
    }
    if trimmed.starts_with('#') {
        push_span(&mut out, 0..bytes.len(), TokenKind::Comment);
        return out;
    }
    if trimmed == "---" || trimmed == "..." {
        push_span(&mut out, 0..bytes.len(), TokenKind::Keyword);
        return out;
    }
    let mut i = indent as usize;
    if line[i..].starts_with("- ") {
        push_span(&mut out, i..i + 1, TokenKind::Operator);
        i += 2;
    }
    // Key before ':' only when key is not quoted or contains unquoted ':'
    if i < bytes.len()
        && bytes[i] != b'"'
        && bytes[i] != b'\''
        && let Some(colon) = find_yaml_key_colon(bytes, i)
    {
        push_span(&mut out, i..colon, TokenKind::Attribute);
        push_span(&mut out, colon..colon + 1, TokenKind::Punctuation);
        i = colon + 1;
        let rest_trim = line[i..].trim();
        let block_scalar = matches!(
            rest_trim,
            "|" | "|-" | "|+" | ">" | ">-" | ">+" | "|2" | ">2"
        ) || rest_trim
            .strip_prefix('|')
            .or_else(|| rest_trim.strip_prefix('>'))
            .is_some_and(|r| r.starts_with(" #") || r.starts_with("- #") || r.starts_with("+ #"));
        if block_scalar {
            *state = LineState::YamlBlockScalar(indent.saturating_add(1));
        }
    }
    while i < bytes.len() {
        if bytes[i] == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
            push_span(&mut out, i..bytes.len(), TokenKind::Comment);
            break;
        } else if bytes[i] == b'"' || bytes[i] == b'\'' {
            let mode = if bytes[i] == b'\'' {
                EscapeMode::DoubledQuote
            } else {
                EscapeMode::Backslash
            };
            let end = scan_quoted_mode(bytes, i, bytes[i], mode);
            push_span(&mut out, i..end, TokenKind::String);
            i = end;
        } else if bytes[i] == b'&' || bytes[i] == b'*' {
            let start = i;
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
            {
                i += 1;
            }
            push_span(&mut out, start..i, TokenKind::Variable);
        } else if line[i..].starts_with("!!") {
            let start = i;
            i += 2;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += utf8_char_len(bytes[i]);
            }
            push_span(&mut out, start..i, TokenKind::Type);
        } else if bytes[i] == b'~'
            && (i == 0 || bytes[i - 1].is_ascii_whitespace())
            && bytes.get(i + 1).is_none_or(u8::is_ascii_whitespace)
        {
            push_span(&mut out, i..i + 1, TokenKind::Constant);
            i += 1;
        } else if bytes[i].is_ascii_digit()
            || (bytes[i] == b'-' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            let start = i;
            if bytes[i] == b'-' {
                i += 1;
            }
            i = scan_number(bytes, i, false);
            push_span(&mut out, start..i, TokenKind::Number);
        } else if bytes[i].is_ascii_alphabetic() {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if matches!(
                &line[start..i],
                "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "True" | "False" | "Null"
            ) {
                push_span(&mut out, start..i, TokenKind::Constant);
            }
        } else {
            i += utf8_char_len(bytes[i]);
        }
    }
    out
}

fn find_yaml_key_colon(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' | b'#' => return None,
            b':' => {
                let after = bytes.get(i + 1).copied();
                if after.is_none() || after == Some(b' ') || after == Some(b'\t') {
                    return Some(i);
                }
                i += 1;
            }
            _ => i += utf8_char_len(bytes[i]),
        }
    }
    None
}

fn highlight_toml_ini_line(
    lang: Language,
    line: &str,
    state: &mut LineState,
) -> Vec<HighlightSpan> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    match *state {
        LineState::TripleDoubleQuote(raw) => {
            let (end, closed) = scan_triple_quote(bytes, 0, b'"', raw);
            push_span(&mut out, 0..end, TokenKind::String);
            if closed {
                *state = LineState::Normal;
                i = end;
            } else {
                return out;
            }
        }
        LineState::TripleSingleQuote(raw) => {
            let (end, closed) = scan_triple_quote(bytes, 0, b'\'', raw);
            push_span(&mut out, 0..end, TokenKind::String);
            if closed {
                *state = LineState::Normal;
                i = end;
            } else {
                return out;
            }
        }
        _ => {}
    }
    let trimmed = line[i..].trim_start();
    if i == 0 && (trimmed.starts_with('#') || (lang == Language::Ini && trimmed.starts_with(';'))) {
        push_span(&mut out, 0..bytes.len(), TokenKind::Comment);
        return out;
    }
    if i == 0 && trimmed.starts_with('[') {
        let start = line.len() - trimmed.len();
        let is_array = trimmed.starts_with("[[");
        let close_pat = if is_array { "]]" } else { "]" };
        let close_len = close_pat.len();
        if let Some(rel) = line[start + close_len..].find(close_pat) {
            let end = start + close_len + rel + close_len;
            push_span(&mut out, start..end, TokenKind::Type);
            i = end;
        } else {
            push_span(&mut out, start..bytes.len(), TokenKind::Type);
            return out;
        }
    }
    if i == 0
        && let Some(eq) = find_toml_assignment(bytes)
    {
        let key_part = line[..eq].trim_end();
        if !key_part.is_empty() {
            let start = key_part.len() - key_part.trim_start().len();
            push_span(&mut out, start..key_part.len(), TokenKind::Attribute);
        }
        push_span(&mut out, eq..eq + 1, TokenKind::Operator);
        i = eq + 1;
    }
    while i < bytes.len() {
        if bytes[i] == b'#' || (lang == Language::Ini && bytes[i] == b';') {
            push_span(&mut out, i..bytes.len(), TokenKind::Comment);
            break;
        } else if line[i..].starts_with("\"\"\"") {
            let start = i;
            let (end, closed) = scan_triple_quote(bytes, i + 3, b'"', false);
            push_span(&mut out, start..end, TokenKind::String);
            if closed {
                i = end;
            } else {
                *state = LineState::TripleDoubleQuote(false);
                break;
            }
        } else if line[i..].starts_with("'''") {
            let start = i;
            let (end, closed) = scan_triple_quote(bytes, i + 3, b'\'', true);
            push_span(&mut out, start..end, TokenKind::String);
            if closed {
                i = end;
            } else {
                *state = LineState::TripleSingleQuote(true);
                break;
            }
        } else if bytes[i] == b'"' {
            let end = scan_quoted(bytes, i, b'"');
            push_span(&mut out, i..end, TokenKind::String);
            i = end;
        } else if bytes[i] == b'\'' {
            let end = scan_quoted_mode(bytes, i, b'\'', EscapeMode::None);
            push_span(&mut out, i..end, TokenKind::String);
            i = end;
        } else if bytes[i].is_ascii_digit()
            || (bytes[i] == b'-' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            let start = i;
            if bytes[i] == b'-' {
                i += 1;
            }
            i = scan_number(bytes, i, false);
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

fn find_toml_assignment(bytes: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    // Quoted key or bare key before '='; ignore '=' inside array elements like `"a=b",`
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                let mode = if bytes[i] == b'\'' {
                    EscapeMode::None
                } else {
                    EscapeMode::Backslash
                };
                i = scan_quoted_mode(bytes, i, bytes[i], mode);
            }
            b'=' => return Some(i),
            b'#' | b',' | b'[' | b']' | b'{' | b'}' => return None,
            _ => i += utf8_char_len(bytes[i]),
        }
    }
    None
}

fn highlight_code_line(lang: Language, line: &str, state: &mut LineState) -> Vec<HighlightSpan> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    let nested_c_comments = matches!(lang, Language::Rust | Language::Swift | Language::Kotlin);

    // Resume multi-line states from previous lines.
    match *state {
        LineState::BlockCommentC(depth) => {
            let (end, rem_depth) = scan_block_comment_c(bytes, 0, depth, nested_c_comments);
            push_span(&mut out, 0..end, TokenKind::Comment);
            if rem_depth == 0 {
                *state = LineState::Normal;
                i = end;
            } else {
                *state = LineState::BlockCommentC(rem_depth);
                return out;
            }
        }
        LineState::BlockCommentPs => {
            if let Some(pos) = line.find("#>") {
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
        LineState::TripleDoubleQuote(raw) => {
            let (end, closed) = scan_triple_quote(bytes, 0, b'"', raw);
            push_span(&mut out, 0..end, TokenKind::String);
            if closed {
                *state = LineState::Normal;
                i = end;
            } else {
                return out;
            }
        }
        LineState::TripleSingleQuote(raw) => {
            let (end, closed) = scan_triple_quote(bytes, 0, b'\'', raw);
            push_span(&mut out, 0..end, TokenKind::String);
            if closed {
                *state = LineState::Normal;
                i = end;
            } else {
                return out;
            }
        }
        LineState::BacktickString(raw) => {
            let (end, closed) = scan_backtick_continuation(bytes, 0, raw);
            push_span(&mut out, 0..end, TokenKind::String);
            if closed {
                *state = LineState::Normal;
                i = end;
            } else {
                return out;
            }
        }
        LineState::RustRawString(hashes) => {
            let (end, closed) = scan_rust_raw_continuation(bytes, 0, hashes);
            push_span(&mut out, 0..end, TokenKind::String);
            if closed {
                *state = LineState::Normal;
                i = end;
            } else {
                return out;
            }
        }
        LineState::CSharpVerbatimString => {
            let (end, closed) = scan_doubled_quote_multiline(bytes, 0, b'"');
            push_span(&mut out, 0..end, TokenKind::String);
            if closed {
                *state = LineState::Normal;
                i = end;
            } else {
                return out;
            }
        }
        LineState::PsHereStringDouble => {
            if line.starts_with("\"@") {
                push_span(&mut out, 0..2, TokenKind::String);
                *state = LineState::Normal;
                i = 2;
            } else {
                push_span(&mut out, 0..bytes.len(), TokenKind::String);
                return out;
            }
        }
        LineState::PsHereStringSingle => {
            if line.starts_with("'@") {
                push_span(&mut out, 0..2, TokenKind::String);
                *state = LineState::Normal;
                i = 2;
            } else {
                push_span(&mut out, 0..bytes.len(), TokenKind::String);
                return out;
            }
        }
        LineState::Normal
        | LineState::BlockCommentHtml
        | LineState::HtmlTag
        | LineState::HtmlScript
        | LineState::HtmlStyle
        | LineState::YamlBlockScalar(_) => {}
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

    // Preprocessor line prefix in C/C++/C# (`#include`, `#define`, `#region`, `#nullable`, ...).
    if matches!(lang, Language::C | Language::Cpp | Language::CSharp) && i == 0 {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') {
            let start = line.len() - trimmed.len();
            let mut end = start + 1;
            while end < bytes.len() && bytes[end].is_ascii_whitespace() {
                end += 1;
            }
            let dir_start = end;
            while end < bytes.len() && bytes[end].is_ascii_alphabetic() {
                end += 1;
            }
            let directive = &line[dir_start..end];
            push_span(&mut out, start..end, TokenKind::Attribute);
            i = end;
            // Highlight `<header.h>` after `#include` as String.
            if matches!(lang, Language::C | Language::Cpp) && directive == "include" {
                let rest = &line[i..];
                let ws = rest.len() - rest.trim_start().len();
                let angle_start = i + ws;
                if bytes.get(angle_start) == Some(&b'<')
                    && let Some(rel_end) = line[angle_start + 1..].find('>')
                {
                    let angle_end = angle_start + 1 + rel_end + 1;
                    push_span(&mut out, angle_start..angle_end, TokenKind::String);
                    i = angle_end;
                }
            }
        }
    }

    let mut prev_ident: Option<&str> = None;
    let mut prev_allows_regex = true;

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
        if (slash_comment || lang == Language::Sql) && line[i..].starts_with("/*") {
            let start = i;
            let (end, rem_depth) = scan_block_comment_c(bytes, i + 2, 1, nested_c_comments);
            push_span(&mut out, start..end, TokenKind::Comment);
            if rem_depth == 0 {
                i = end;
                continue;
            }
            *state = LineState::BlockCommentC(rem_depth);
            break;
        }
        if lang == Language::PowerShell && line[i..].starts_with("<#") {
            let start = i;
            if let Some(rel) = line[i + 2..].find("#>") {
                let end = i + 2 + rel + 2;
                push_span(&mut out, start..end, TokenKind::Comment);
                i = end;
                continue;
            }
            push_span(&mut out, start..bytes.len(), TokenKind::Comment);
            *state = LineState::BlockCommentPs;
            break;
        }
        if hash_comment && b == b'#' {
            let valid_hash_comment = if lang == Language::Shell {
                i == 0 || matches!(bytes[i - 1], b' ' | b'\t' | b';' | b'|' | b'&' | b'(')
            } else {
                true
            };
            if valid_hash_comment {
                push_span(&mut out, i..bytes.len(), TokenKind::Comment);
                break;
            }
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

        // Rust balanced outer/inner attributes `#[...]` / `#![...]`
        if lang == Language::Rust && (line[i..].starts_with("#[") || line[i..].starts_with("#![")) {
            let start = i;
            let mut cursor = i + if line[i..].starts_with("#![") { 3 } else { 2 };
            let mut depth = 1usize;
            while cursor < bytes.len() && depth > 0 {
                match bytes[cursor] {
                    b'"' => cursor = scan_quoted(bytes, cursor, b'"'),
                    b'[' => {
                        depth += 1;
                        cursor += 1;
                    }
                    b']' => {
                        depth -= 1;
                        cursor += 1;
                    }
                    _ => cursor += utf8_char_len(bytes[cursor]),
                }
            }
            push_span(&mut out, start..cursor, TokenKind::Attribute);
            i = cursor;
            prev_ident = None;
            continue;
        }

        // PowerShell here-strings `@"` / `@'` at EOL
        if lang == Language::PowerShell
            && (line[i..].starts_with("@\"") || line[i..].starts_with("@'"))
            && line[i + 2..].trim().is_empty()
        {
            push_span(&mut out, i..bytes.len(), TokenKind::String);
            *state = if bytes[i + 1] == b'"' {
                LineState::PsHereStringDouble
            } else {
                LineState::PsHereStringSingle
            };
            break;
        }

        // PowerShell `-Parameter` / `-eq` operators
        if lang == Language::PowerShell
            && b == b'-'
            && (i == 0 || bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b'(')
            && bytes.get(i + 1).is_some_and(u8::is_ascii_alphabetic)
        {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let lower = line[start..i].to_ascii_lowercase();
            let kind = if matches!(
                lower.as_str(),
                "-eq"
                    | "-ne"
                    | "-lt"
                    | "-le"
                    | "-gt"
                    | "-ge"
                    | "-like"
                    | "-notlike"
                    | "-match"
                    | "-notmatch"
                    | "-contains"
                    | "-in"
                    | "-and"
                    | "-or"
                    | "-not"
                    | "-is"
                    | "-as"
                    | "-replace"
                    | "-split"
                    | "-join"
            ) {
                TokenKind::Operator
            } else {
                TokenKind::Attribute
            };
            push_span(&mut out, start..i, kind);
            prev_ident = None;
            continue;
        }

        // C# verbatim / interpolated-verbatim strings `@"..."`, `$@"..."`, `@$"..."`
        if lang == Language::CSharp
            && (line[i..].starts_with("@\"")
                || line[i..].starts_with("$@\"")
                || line[i..].starts_with("@$\""))
        {
            let start = i;
            let quote_pos = line[i..].find('"').map(|p| i + p).unwrap_or(i);
            let (end, closed) = scan_doubled_quote_multiline(bytes, quote_pos + 1, b'"');
            push_span(&mut out, start..end, TokenKind::String);
            if closed {
                i = end;
            } else {
                *state = LineState::CSharpVerbatimString;
                break;
            }
            prev_ident = None;
            prev_allows_regex = false;
            continue;
        }
        if lang == Language::CSharp && line[i..].starts_with("$\"") {
            let end = scan_quoted(bytes, i + 1, b'"');
            push_span(&mut out, i..end, TokenKind::String);
            i = end;
            prev_ident = None;
            continue;
        }
        // C# `[Attribute]` on its own bracket prefix
        if lang == Language::CSharp
            && b == b'['
            && line[..i].trim().is_empty()
            && bytes.get(i + 1).is_some_and(u8::is_ascii_alphabetic)
            && let Some(rel) = line[i + 1..].find(']')
        {
            let end = i + 1 + rel + 1;
            push_span(&mut out, i..end, TokenKind::Attribute);
            i = end;
            prev_ident = None;
            continue;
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
                    i += utf8_char_len(bytes[i]);
                }
                if i < bytes.len() {
                    i += 1;
                }
            } else if i < bytes.len() && matches!(bytes[i], b'?' | b'#' | b'@' | b'*' | b'$' | b'!')
            {
                i += 1;
            } else {
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b':')
                {
                    i += 1;
                }
            }
            push_span(&mut out, start..i, TokenKind::Variable);
            prev_ident = None;
            continue;
        }

        // Rust raw/byte/c strings (`r"..."`, `r#"..."#`, `br#"..."#`, `cr#"..."#`, `b"..."`, `c"..."`)
        if lang == Language::Rust
            && let Some((end, closed_or_hashes)) = try_scan_rust_prefixed_string(bytes, i)
        {
            push_span(&mut out, i..end, TokenKind::String);
            if let Some(hashes) = closed_or_hashes {
                *state = LineState::RustRawString(hashes);
                break;
            }
            i = end;
            prev_ident = None;
            prev_allows_regex = false;
            continue;
        }

        // C++ raw strings `R"delim(...)delim"` and string prefixes `u8"..."`, `L"..."`, `u"..."`, `U"..."`
        if matches!(lang, Language::C | Language::Cpp)
            && let Some(end) = try_scan_c_prefixed_string(bytes, line, i, lang == Language::Cpp)
        {
            push_span(&mut out, i..end, TokenKind::String);
            i = end;
            prev_ident = None;
            continue;
        }

        // Python string prefixes (`f`, `r`, `b`, `u`, `rf`, `fr`, `rb`, `br`, case-insensitive)
        if lang == Language::Python
            && let Some((prefix_len, is_raw)) = python_string_prefix(bytes, i)
        {
            let qpos = i + prefix_len;
            if line[qpos..].starts_with("\"\"\"") || line[qpos..].starts_with("'''") {
                let qbyte = bytes[qpos];
                let (end, closed) = scan_triple_quote(bytes, qpos + 3, qbyte, is_raw);
                push_span(&mut out, i..end, TokenKind::String);
                if closed {
                    i = end;
                } else {
                    *state = if qbyte == b'"' {
                        LineState::TripleDoubleQuote(is_raw)
                    } else {
                        LineState::TripleSingleQuote(is_raw)
                    };
                    break;
                }
            } else {
                let mode = if is_raw {
                    EscapeMode::None
                } else {
                    EscapeMode::Backslash
                };
                let end = scan_quoted_mode(bytes, qpos, bytes[qpos], mode);
                push_span(&mut out, i..end, TokenKind::String);
                i = end;
            }
            prev_ident = None;
            continue;
        }

        // Triple-quoted strings (Python / Java 15+ / C# 11+ / Kotlin / Swift / Dart)
        if matches!(
            lang,
            Language::Python
                | Language::Java
                | Language::CSharp
                | Language::Kotlin
                | Language::Swift
                | Language::Dart
        ) && (line[i..].starts_with("\"\"\"")
            || (matches!(lang, Language::Python | Language::Dart) && line[i..].starts_with("'''")))
        {
            let qbyte = bytes[i];
            let raw = matches!(lang, Language::CSharp);
            let (end, closed) = scan_triple_quote(bytes, i + 3, qbyte, raw);
            push_span(&mut out, i..end, TokenKind::String);
            if closed {
                i = end;
            } else {
                *state = if qbyte == b'"' {
                    LineState::TripleDoubleQuote(raw)
                } else {
                    LineState::TripleSingleQuote(raw)
                };
                break;
            }
            prev_ident = None;
            prev_allows_regex = false;
            continue;
        }

        // Backtick template/raw strings (JS/TS/Go/Shell)
        if b == b'`'
            && matches!(
                lang,
                Language::JavaScript | Language::TypeScript | Language::Go | Language::Shell
            )
        {
            let raw = lang == Language::Go;
            let start = i;
            let (end, closed) = scan_backtick_continuation(bytes, i + 1, raw);
            push_span(&mut out, start..end, TokenKind::String);
            if !closed {
                *state = LineState::BacktickString(raw);
                break;
            }
            i = end;
            prev_ident = None;
            prev_allows_regex = false;
            continue;
        }

        // JS/TS regex literal `/pattern/flags`
        if b == b'/'
            && matches!(lang, Language::JavaScript | Language::TypeScript)
            && prev_allows_regex
            && let Some(end) = try_scan_js_regex(bytes, i)
        {
            push_span(&mut out, i..end, TokenKind::String);
            i = end;
            prev_ident = None;
            prev_allows_regex = false;
            continue;
        }

        // Double-quoted strings
        if b == b'"' {
            let mode = if lang == Language::PowerShell {
                EscapeMode::Backtick
            } else {
                EscapeMode::Backslash
            };
            let end = scan_quoted_mode(bytes, i, b'"', mode);
            push_span(&mut out, i..end, TokenKind::String);
            i = end;
            prev_ident = None;
            prev_allows_regex = false;
            continue;
        }

        // Single-quoted strings or Rust lifetimes (`'a`, `'static`)
        if b == b'\'' {
            if lang == Language::Rust {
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
            let mode = match lang {
                Language::Sql | Language::PowerShell => EscapeMode::DoubledQuote,
                Language::Shell => EscapeMode::None,
                _ => EscapeMode::Backslash,
            };
            let end = scan_quoted_mode(bytes, i, b'\'', mode);
            push_span(&mut out, i..end, TokenKind::String);
            i = end;
            prev_ident = None;
            prev_allows_regex = false;
            continue;
        }

        // Numbers (C++14 supports `'` digit separators)
        if b.is_ascii_digit() {
            let start = i;
            i = scan_number(bytes, i, lang == Language::Cpp);
            push_span(&mut out, start..i, TokenKind::Number);
            prev_ident = None;
            prev_allows_regex = false;
            continue;
        }

        // Identifiers, keywords, types, functions, macros
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric()
                    || bytes[i] == b'_'
                    || (lang == Language::PowerShell
                        && bytes[i] == b'-'
                        && bytes.get(i + 1).is_some_and(u8::is_ascii_alphabetic)))
            {
                i += 1;
            }
            let word = &line[start..i];
            // Rust macro invocation `foo!` (exclude `x!=0`)
            if lang == Language::Rust
                && bytes.get(i) == Some(&b'!')
                && bytes.get(i + 1) != Some(&b'=')
            {
                push_span(&mut out, start..i + 1, TokenKind::Attribute);
                i += 1;
                prev_ident = None;
                prev_allows_regex = false;
                continue;
            }
            let kind = if lang == Language::PowerShell && word.contains('-') {
                TokenKind::Function
            } else {
                classify_word(lang, word, prev_ident, &line[i..])
            };
            push_span(&mut out, start..i, kind);
            prev_allows_regex = matches!(
                word,
                "return" | "case" | "throw" | "typeof" | "void" | "delete" | "in" | "of" | "new"
            );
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
            prev_allows_regex = true;
        } else if matches!(
            b,
            b'{' | b'}' | b'(' | b')' | b'[' | b']' | b',' | b';' | b':' | b'.'
        ) {
            push_span(&mut out, i..i + 1, TokenKind::Punctuation);
            i += 1;
            if b != b'.' && b != b':' {
                prev_ident = None;
            }
            prev_allows_regex = matches!(b, b'{' | b'(' | b'[' | b',' | b';' | b':');
        } else {
            i += utf8_char_len(b);
            prev_ident = None;
            prev_allows_regex = false;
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
    if matches!(word, "self" | "Self" | "this" | "super" | "cls")
        && !matches!(
            lang,
            Language::Sql | Language::Shell | Language::PowerShell | Language::Dockerfile
        )
    {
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
        && !matches!(lang, Language::Sql | Language::Shell | Language::Dockerfile)
        && word
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        && word.bytes().any(|b| b.is_ascii_uppercase())
    {
        return TokenKind::Constant;
    }
    if word.as_bytes()[0].is_ascii_uppercase()
        && word.bytes().any(|b| b.is_ascii_lowercase())
        && !matches!(
            lang,
            Language::Sql | Language::Shell | Language::PowerShell | Language::Dockerfile
        )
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
                | "gen"
                | "if"
                | "impl"
                | "in"
                | "let"
                | "loop"
                | "macro_rules"
                | "match"
                | "mod"
                | "move"
                | "mut"
                | "pub"
                | "raw"
                | "ref"
                | "return"
                | "static"
                | "struct"
                | "trait"
                | "try"
                | "type"
                | "union"
                | "unsafe"
                | "use"
                | "where"
                | "while"
        ),
        Language::C => matches!(
            word,
            "alignas"
                | "alignof"
                | "auto"
                | "break"
                | "case"
                | "const"
                | "continue"
                | "default"
                | "do"
                | "else"
                | "enum"
                | "extern"
                | "for"
                | "goto"
                | "if"
                | "inline"
                | "register"
                | "restrict"
                | "return"
                | "sizeof"
                | "static"
                | "static_assert"
                | "struct"
                | "switch"
                | "thread_local"
                | "typedef"
                | "union"
                | "volatile"
                | "while"
                | "_Atomic"
                | "_Bool"
                | "_Generic"
                | "_Static_assert"
        ),
        Language::Cpp => matches!(
            word,
            "alignas"
                | "alignof"
                | "auto"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "co_await"
                | "co_return"
                | "co_yield"
                | "concept"
                | "const"
                | "const_cast"
                | "consteval"
                | "constexpr"
                | "constinit"
                | "continue"
                | "decltype"
                | "default"
                | "delete"
                | "do"
                | "dynamic_cast"
                | "else"
                | "enum"
                | "explicit"
                | "extern"
                | "final"
                | "for"
                | "friend"
                | "goto"
                | "if"
                | "inline"
                | "mutable"
                | "namespace"
                | "new"
                | "noexcept"
                | "operator"
                | "override"
                | "private"
                | "protected"
                | "public"
                | "reinterpret_cast"
                | "requires"
                | "return"
                | "sizeof"
                | "static"
                | "static_assert"
                | "static_cast"
                | "struct"
                | "switch"
                | "template"
                | "thread_local"
                | "throw"
                | "try"
                | "typedef"
                | "typeid"
                | "typename"
                | "union"
                | "using"
                | "virtual"
                | "volatile"
                | "while"
        ),
        Language::JavaScript | Language::TypeScript => matches!(
            word,
            "abstract"
                | "as"
                | "asserts"
                | "async"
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
                | "get"
                | "if"
                | "implements"
                | "import"
                | "in"
                | "infer"
                | "instanceof"
                | "interface"
                | "is"
                | "keyof"
                | "let"
                | "module"
                | "namespace"
                | "new"
                | "of"
                | "override"
                | "private"
                | "protected"
                | "public"
                | "readonly"
                | "return"
                | "satisfies"
                | "set"
                | "static"
                | "switch"
                | "throw"
                | "try"
                | "type"
                | "typeof"
                | "using"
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
                | "case"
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
                | "type"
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
        Language::Java => matches!(
            word,
            "abstract"
                | "assert"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "continue"
                | "default"
                | "do"
                | "else"
                | "enum"
                | "extends"
                | "final"
                | "finally"
                | "for"
                | "if"
                | "implements"
                | "import"
                | "instanceof"
                | "interface"
                | "native"
                | "new"
                | "package"
                | "permits"
                | "private"
                | "protected"
                | "public"
                | "record"
                | "return"
                | "sealed"
                | "static"
                | "strictfp"
                | "switch"
                | "synchronized"
                | "throw"
                | "throws"
                | "transient"
                | "try"
                | "var"
                | "void"
                | "volatile"
                | "while"
                | "yield"
        ),
        Language::CSharp => matches!(
            word,
            "abstract"
                | "as"
                | "async"
                | "await"
                | "base"
                | "break"
                | "case"
                | "catch"
                | "checked"
                | "class"
                | "const"
                | "continue"
                | "default"
                | "delegate"
                | "do"
                | "dynamic"
                | "else"
                | "enum"
                | "event"
                | "explicit"
                | "extern"
                | "finally"
                | "fixed"
                | "for"
                | "foreach"
                | "get"
                | "goto"
                | "if"
                | "implicit"
                | "in"
                | "init"
                | "interface"
                | "internal"
                | "is"
                | "lock"
                | "nameof"
                | "namespace"
                | "new"
                | "operator"
                | "out"
                | "override"
                | "params"
                | "partial"
                | "private"
                | "protected"
                | "public"
                | "readonly"
                | "record"
                | "ref"
                | "required"
                | "return"
                | "scoped"
                | "sealed"
                | "set"
                | "sizeof"
                | "stackalloc"
                | "static"
                | "struct"
                | "switch"
                | "throw"
                | "try"
                | "typeof"
                | "unchecked"
                | "unsafe"
                | "using"
                | "var"
                | "virtual"
                | "void"
                | "volatile"
                | "when"
                | "where"
                | "while"
                | "with"
                | "yield"
        ),
        Language::Kotlin | Language::Swift | Language::Dart => matches!(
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
                | "new"
                | "object"
                | "override"
                | "package"
                | "private"
                | "protected"
                | "protocol"
                | "public"
                | "return"
                | "sealed"
                | "static"
                | "struct"
                | "switch"
                | "throw"
                | "throws"
                | "try"
                | "val"
                | "var"
                | "void"
                | "when"
                | "where"
                | "while"
        ),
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
                | "readonly"
                | "declare"
                | "unset"
                | "source"
                | "eval"
                | "exec"
                | "trap"
                | "shift"
                | "printf"
                | "read"
                | "select"
                | "param"
                | "begin"
                | "process"
                | "end"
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
                | "FULL"
                | "CROSS"
                | "NATURAL"
                | "OUTER"
                | "ON"
                | "USING"
                | "AS"
                | "AND"
                | "OR"
                | "NOT"
                | "IN"
                | "IS"
                | "EXISTS"
                | "LIKE"
                | "ILIKE"
                | "BETWEEN"
                | "ORDER"
                | "BY"
                | "GROUP"
                | "HAVING"
                | "LIMIT"
                | "OFFSET"
                | "DISTINCT"
                | "UNION"
                | "INTERSECT"
                | "EXCEPT"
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
                | "CHECK"
                | "CONSTRAINT"
                | "CASCADE"
                | "DEFAULT"
                | "BEGIN"
                | "COMMIT"
                | "ROLLBACK"
                | "TRANSACTION"
                | "WITH"
                | "RECURSIVE"
                | "OVER"
                | "PARTITION"
                | "WINDOW"
                | "RETURNING"
                | "CONFLICT"
                | "DO"
                | "NOTHING"
                | "COALESCE"
                | "CAST"
                | "IF"
                | "REPLACE"
                | "MERGE"
                | "TRUNCATE"
                | "EXPLAIN"
                | "SCHEMA"
                | "DATABASE"
                | "TRIGGER"
                | "PROCEDURE"
                | "FUNCTION"
                | "RETURNS"
                | "DECLARE"
                | "GRANT"
                | "REVOKE"
                | "AUTOINCREMENT"
                | "AUTO_INCREMENT"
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
                | "complex64"
                | "complex128"
                | "comparable"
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
        Language::Java => matches!(
            word,
            "int"
                | "long"
                | "short"
                | "byte"
                | "float"
                | "double"
                | "boolean"
                | "char"
                | "String"
                | "Object"
                | "void"
        ),
        Language::CSharp => matches!(
            word,
            "int"
                | "uint"
                | "long"
                | "ulong"
                | "short"
                | "ushort"
                | "byte"
                | "sbyte"
                | "nint"
                | "nuint"
                | "float"
                | "double"
                | "decimal"
                | "bool"
                | "char"
                | "string"
                | "object"
                | "void"
        ),
        Language::Kotlin | Language::Dart => matches!(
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
                | "num"
        ),
        Language::Sql => matches!(
            word.to_ascii_uppercase().as_str(),
            "INT"
                | "INTEGER"
                | "BIGINT"
                | "SMALLINT"
                | "SERIAL"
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
                | "DATETIME"
                | "TIMESTAMP"
                | "INTERVAL"
                | "UUID"
                | "BLOB"
                | "JSON"
                | "JSONB"
        ),
        _ => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EscapeMode {
    Backslash,
    Backtick,
    DoubledQuote,
    None,
}

fn scan_quoted(bytes: &[u8], start: usize, quote: u8) -> usize {
    scan_quoted_mode(bytes, start, quote, EscapeMode::Backslash)
}

fn scan_quoted_mode(bytes: &[u8], start: usize, quote: u8, mode: EscapeMode) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        match mode {
            EscapeMode::Backslash if bytes[i] == b'\\' && i + 1 < bytes.len() => {
                i = (i + 1 + utf8_char_len(bytes[i + 1])).min(bytes.len());
            }
            EscapeMode::Backtick if bytes[i] == b'`' && i + 1 < bytes.len() => {
                i = (i + 1 + utf8_char_len(bytes[i + 1])).min(bytes.len());
            }
            EscapeMode::DoubledQuote if bytes[i] == quote && bytes.get(i + 1) == Some(&quote) => {
                i += 2;
            }
            _ if bytes[i] == quote => return i + 1,
            _ => i += utf8_char_len(bytes[i]),
        }
    }
    bytes.len()
}

fn scan_doubled_quote_multiline(bytes: &[u8], mut i: usize, quote: u8) -> (usize, bool) {
    while i < bytes.len() {
        if bytes[i] == quote {
            if bytes.get(i + 1) == Some(&quote) {
                i += 2;
            } else {
                return (i + 1, true);
            }
        } else {
            i += utf8_char_len(bytes[i]);
        }
    }
    (bytes.len(), false)
}

fn scan_backtick_continuation(bytes: &[u8], mut i: usize, raw: bool) -> (usize, bool) {
    while i < bytes.len() {
        if !raw && bytes[i] == b'\\' && i + 1 < bytes.len() {
            i = (i + 1 + utf8_char_len(bytes[i + 1])).min(bytes.len());
        } else if bytes[i] == b'`' {
            return (i + 1, true);
        } else {
            i += utf8_char_len(bytes[i]);
        }
    }
    (bytes.len(), false)
}

fn scan_triple_quote(bytes: &[u8], mut i: usize, quote: u8, raw: bool) -> (usize, bool) {
    while i < bytes.len() {
        if !raw && bytes[i] == b'\\' && i + 1 < bytes.len() {
            i = (i + 1 + utf8_char_len(bytes[i + 1])).min(bytes.len());
        } else if i + 2 < bytes.len()
            && bytes[i] == quote
            && bytes[i + 1] == quote
            && bytes[i + 2] == quote
        {
            return (i + 3, true);
        } else {
            i += utf8_char_len(bytes[i]);
        }
    }
    (bytes.len(), false)
}

fn scan_block_comment_c(bytes: &[u8], mut i: usize, mut depth: u8, nested: bool) -> (usize, u8) {
    while i < bytes.len() {
        if nested && i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            depth = depth.saturating_add(1);
            i += 2;
        } else if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
            depth = depth.saturating_sub(1);
            i += 2;
            if depth == 0 {
                return (i, 0);
            }
        } else {
            i += utf8_char_len(bytes[i]);
        }
    }
    (bytes.len(), depth)
}

fn scan_rust_raw_continuation(bytes: &[u8], mut i: usize, hashes: u8) -> (usize, bool) {
    let need = usize::from(hashes);
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let mut h = 0usize;
            while h < need && bytes.get(i + 1 + h) == Some(&b'#') {
                h += 1;
            }
            if h == need {
                return (i + 1 + need, true);
            }
            i += 1;
        } else {
            i += utf8_char_len(bytes[i]);
        }
    }
    (bytes.len(), false)
}

/// Matches Rust `r#*"..."#*`, `br#*"..."#*`, `cr#*"..."#*`, `b"..."`, `b'a'`, `c"..."`.
/// Returns `Some((end, Some(open_hashes)))` if raw string continues onto next line,
/// or `Some((end, None))` if closed on this line.
fn try_scan_rust_prefixed_string(bytes: &[u8], start: usize) -> Option<(usize, Option<u8>)> {
    let mut i = start;
    match bytes.get(i).copied()? {
        b'b' | b'c' => match bytes.get(i + 1).copied() {
            Some(b'"') => return Some((scan_quoted(bytes, i + 1, b'"'), None)),
            Some(b'\'') if bytes[i] == b'b' => {
                return Some((scan_quoted(bytes, i + 1, b'\''), None));
            }
            Some(b'r') => i += 1,
            _ => return None,
        },
        b'r' => {}
        _ => return None,
    }
    // `bytes[i] == b'r'`
    let mut j = i + 1;
    let mut hashes = 0u8;
    while bytes.get(j) == Some(&b'#') && hashes < 250 {
        hashes += 1;
        j += 1;
    }
    if bytes.get(j) != Some(&b'"') {
        return None;
    }
    let (end, closed) = scan_rust_raw_continuation(bytes, j + 1, hashes);
    Some((end, (!closed).then_some(hashes)))
}

fn try_scan_c_prefixed_string(
    bytes: &[u8],
    line: &str,
    start: usize,
    is_cpp: bool,
) -> Option<usize> {
    if is_cpp && line[start..].starts_with("R\"") {
        let delim_start = start + 2;
        if let Some(rel_paren) = line[delim_start..].find('(')
            && rel_paren <= 16
        {
            let delim = &line[delim_start..delim_start + rel_paren];
            let body_start = delim_start + rel_paren + 1;
            let close = format!("){delim}\"");
            if let Some(rel_end) = line[body_start..].find(&close) {
                return Some(body_start + rel_end + close.len());
            }
            return Some(bytes.len());
        }
    }
    let prefix_len = if line[start..].starts_with("u8\"") || line[start..].starts_with("u8'") {
        2
    } else if matches!(bytes.get(start), Some(b'L' | b'u' | b'U'))
        && matches!(bytes.get(start + 1), Some(b'"' | b'\''))
    {
        1
    } else {
        return None;
    };
    let q = bytes[start + prefix_len];
    Some(scan_quoted(bytes, start + prefix_len, q))
}

fn python_string_prefix(bytes: &[u8], start: usize) -> Option<(usize, bool)> {
    let b0 = bytes.get(start).copied()?.to_ascii_lowercase();
    if !matches!(b0, b'r' | b'f' | b'b' | b'u') {
        return None;
    }
    if matches!(bytes.get(start + 1), Some(b'"' | b'\'')) {
        return Some((1, b0 == b'r'));
    }
    let b1 = bytes.get(start + 1).copied()?.to_ascii_lowercase();
    let valid_pair = matches!(
        (b0, b1),
        (b'r', b'f') | (b'f', b'r') | (b'r', b'b') | (b'b', b'r')
    );
    if valid_pair && matches!(bytes.get(start + 2), Some(b'"' | b'\'')) {
        return Some((2, true));
    }
    None
}

fn try_scan_js_regex(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'/') {
        return None;
    }
    let next = bytes.get(start + 1).copied()?;
    if next == b'/' || next == b'*' || next == b' ' {
        return None;
    }
    let mut i = start + 1;
    let mut in_class = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if i + 1 < bytes.len() => {
                i = (i + 1 + utf8_char_len(bytes[i + 1])).min(bytes.len());
            }
            b'[' => {
                in_class = true;
                i += 1;
            }
            b']' => {
                in_class = false;
                i += 1;
            }
            b'/' if !in_class => {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    i += 1;
                }
                return Some(i);
            }
            _ => i += utf8_char_len(bytes[i]),
        }
    }
    None
}

fn scan_number(bytes: &[u8], mut i: usize, cpp_sep: bool) -> usize {
    let is_sep = |b: u8| b == b'_' || (cpp_sep && b == b'\'');
    if bytes.get(i) == Some(&b'0')
        && matches!(
            bytes.get(i + 1),
            Some(b'x' | b'X' | b'b' | b'B' | b'o' | b'O')
        )
    {
        i += 2;
        while i < bytes.len() && (bytes[i].is_ascii_hexdigit() || is_sep(bytes[i])) {
            i += 1;
        }
    } else {
        while i < bytes.len() && (bytes[i].is_ascii_digit() || is_sep(bytes[i])) {
            i += 1;
        }
        if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || is_sep(bytes[i])) {
                i += 1;
            }
        }
        if matches!(bytes.get(i), Some(b'e' | b'E')) {
            i += 1;
            if matches!(bytes.get(i), Some(b'+' | b'-')) {
                i += 1;
            }
            while i < bytes.len() && (bytes[i].is_ascii_digit() || is_sep(bytes[i])) {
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

    fn assert_spans_valid(info: &str, code: &str) -> Vec<Vec<HighlightSpan>> {
        let lines = highlight_block(info, code);
        let raw_lines: Vec<&str> = code
            .split('\n')
            .map(|l| l.strip_suffix('\r').unwrap_or(l))
            .collect();
        assert_eq!(lines.len(), raw_lines.len());
        for (raw, spans) in raw_lines.iter().zip(&lines) {
            let mut prev_end = 0;
            for sp in spans {
                assert!(raw.is_char_boundary(sp.range.start), "{info}: {raw:?}");
                assert!(raw.is_char_boundary(sp.range.end), "{info}: {raw:?}");
                assert!(sp.range.start < sp.range.end, "{info}: empty span");
                assert!(sp.range.start >= prev_end, "{info}: overlapping span");
                prev_end = sp.range.end;
            }
        }
        lines
    }

    #[test]
    fn extended_aliases_and_pandoc_names_resolve_cleanly() {
        assert_eq!(Language::from_info("{.rust .numberLines}"), Language::Rust);
        assert_eq!(Language::from_info("language-ts"), Language::TypeScript);
        assert_eq!(Language::from_info("python3"), Language::Python);
        assert_eq!(Language::from_info("shellsession"), Language::Shell);
        assert_eq!(Language::from_info("ps"), Language::PowerShell);
        assert_eq!(Language::from_info("pgsql"), Language::Sql);
        assert_eq!(Language::Rust.pandoc_name(), Some("rust"));
        assert_eq!(Language::PowerShell.pandoc_name(), Some("powershell"));
        assert_eq!(Language::Plain.pandoc_name(), None);
    }

    #[test]
    fn core_language_families_handle_tricky_multiline_and_utf8_constructs() {
        // Rust raw strings, nested block comments, balanced attribute, != not macro
        let rust = "#[inline] pub fn f(x: i32) -> &'static str {\n    /* outer /* inner */ still */\n    let s = r#\"你好\n\"世界\"\"#;\n    if x!=0 { s } else { \"\\🦀\" }\n}";
        let r = assert_spans_valid("rust", rust);
        assert!(r[0].iter().any(|s| s.kind == TokenKind::Attribute
            && &rust.lines().next().unwrap()[s.range.clone()] == "#[inline]"));
        assert!(r[0].iter().any(|s| s.kind == TokenKind::Keyword
            && &rust.lines().next().unwrap()[s.range.clone()] == "pub"));
        assert_eq!(r[1][0].kind, TokenKind::Comment);
        assert!(r[3].iter().any(|s| s.kind == TokenKind::String));
        assert!(!r[4].iter().any(|s| s.kind == TokenKind::Attribute));

        // JS/TS EOL backtick + regex
        let ts = "const sql = `\n  SELECT 1\n`;\nconst re = /^https?:\\/\\//gi;";
        let t = assert_spans_valid("ts", ts);
        assert!(t[1].iter().any(|s| s.kind == TokenKind::String));
        assert!(t[3].iter().any(|s| s.kind == TokenKind::String));

        // C++14 digit separators + #include <vector> + raw string
        let cpp = "#include <vector>\nint n = 1'000'000;\nauto s = R\"(raw \"text\")\";";
        let c = assert_spans_valid("cpp", cpp);
        assert!(c[0].iter().any(|s| s.kind == TokenKind::String));
        assert!(c[1].iter().any(|s| s.kind == TokenKind::Number
            && &cpp.lines().nth(1).unwrap()[s.range.clone()] == "1'000'000"));
        assert!(c[2].iter().any(|s| s.kind == TokenKind::String));

        // C# verbatim string & Java text block
        let cs = "var p = @\"C:\\Users\\demo\\\";\nvar q = \"\"\"\nhello\n\"\"\";";
        let csharp = assert_spans_valid("csharp", cs);
        assert!(csharp[0].iter().any(|s| s.kind == TokenKind::String));
        assert!(csharp[2].iter().any(|s| s.kind == TokenKind::String));

        // Go raw backtick ending with backslash
        let go = "p := `C:\\path\\`\nx := 42";
        let g = assert_spans_valid("go", go);
        assert!(g[1].iter().any(|s| s.kind == TokenKind::Number));

        // HTML with embedded style & script + multiline tag
        let html = "<div\n  class=\"box\"><style>.a { color: #ff0; url(https://x.y/a.png); }</style><script>const k = 1 < 2;</script></div>";
        let h = assert_spans_valid("html", html);
        assert!(h[1].iter().any(|s| s.kind == TokenKind::Attribute));
        assert!(h[1].iter().any(|s| s.kind == TokenKind::Keyword));

        // PowerShell block comment, backtick escape, cmdlet & param
        let ps = "<# block\ncomment #>\nGet-ChildItem -Path \"C:\\Users\\`\"demo`\"\"";
        let p = assert_spans_valid("pwsh", ps);
        assert_eq!(p[0][0].kind, TokenKind::Comment);
        assert_eq!(p[1][0].kind, TokenKind::Comment);
        assert!(p[2].iter().any(|s| s.kind == TokenKind::Function));
        assert!(p[2].iter().any(|s| s.kind == TokenKind::Attribute));

        // Shell `#` inside token is not comment; raw single quote
        let sh = "echo foo#bar 'C:\\' # real comment";
        let s = assert_spans_valid("bash", sh);
        assert!(
            s[0].iter()
                .any(|sp| sp.kind == TokenKind::Comment
                    && sh[sp.range.clone()].starts_with("# real"))
        );

        // SQL doubled quote without backslash escape; no ALL_CAPS constant bleed
        let sql = "SELECT USER_ID FROM ORDERS WHERE p = 'C:\\' AND name = 'O''Brien'";
        let q = assert_spans_valid("sql", sql);
        assert!(q[0].iter().any(|sp| sp.kind == TokenKind::Keyword));
        assert!(!q[0].iter().any(|sp| sp.kind == TokenKind::Constant));

        // JSONC block comment, YAML block scalar, TOML [[array]] & '''...'''
        let j = assert_spans_valid("jsonc", "/* cmt\n*/ {\"a\": 1}");
        assert_eq!(j[0][0].kind, TokenKind::Comment);
        let y = assert_spans_valid("yaml", "note: |\n  hello: world\nnext: -42");
        assert_eq!(y[1][0].kind, TokenKind::String);
        assert!(y[2].iter().any(|sp| sp.kind == TokenKind::Number));
        let tm = assert_spans_valid(
            "toml",
            "[[items]] # trailing\npath = 'C:\\Users\\'\nbody = '''\nline\n'''",
        );
        assert!(tm[0].iter().any(|sp| sp.kind == TokenKind::Comment));
        assert!(tm[3].iter().any(|sp| sp.kind == TokenKind::String));
    }
}
