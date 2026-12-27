//! Bounded O(n) inline secondary scanner for Markdown extensions not natively
//! covered (or ambiguously handled) by `pulldown-cmark 0.13.0`:
//! - `~~strikethrough~~` vs `~subscript~` (`~` family unified handling)
//! - `==highlight==`
//! - bare `http://` / `https://` autolinks (outside existing links/code)
//! - common `:shortcode:` emoji lookup (original MIT table, zero third-party data)
//!
//! Operates strictly on ordinary `Event::Text` slices with exact byte offsets,
//! naturally skipping code blocks, inline code, math, and link destinations.

use papyrus_config::DialectOptions;
use std::ops::Range;

/// Hard per-text-slice scan cap to guarantee bounded latency on pathological lines.
const MAX_SCAN_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineExtKind {
    Strikethrough,
    Subscript,
    Superscript,
    Highlight,
    AutoLink,
    Emoji(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineExtMatch {
    pub kind: InlineExtKind,
    /// Full match range relative to the input text slice (including delimiters).
    pub full: Range<usize>,
    /// Inner visible content range relative to the input text slice.
    pub inner: Range<usize>,
}

/// Scans a plain `Text` slice for enabled inline extensions without allocating
/// modified copies of the source (0-byte source-truth invariant).
pub fn scan_text_extensions(
    text: &str,
    options: &DialectOptions,
    inside_link: bool,
) -> Vec<InlineExtMatch> {
    if text.len() > MAX_SCAN_BYTES || text.is_empty() {
        return Vec::new();
    }
    let bytes = text.as_bytes();
    let mut matches = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        // Respect backslash escapes.
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }

        // 1. `~` family: `~~del~~` takes strict precedence over `~sub~`.
        if bytes[i] == b'~' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'~' {
                if let Some(close) = find_closing_pair(text, i + 2, "~~")
                    && close > i + 2
                {
                    matches.push(InlineExtMatch {
                        kind: InlineExtKind::Strikethrough,
                        full: i..close + 2,
                        inner: i + 2..close,
                    });
                    i = close + 2;
                    continue;
                }
            } else if options.enable_subscript
                && let Some(close) = find_closing_single(text, i + 1, b'~')
                && close > i + 1
                && !text[i + 1..close].contains(char::is_whitespace)
            {
                matches.push(InlineExtMatch {
                    kind: InlineExtKind::Subscript,
                    full: i..close + 1,
                    inner: i + 1..close,
                });
                i = close + 1;
                continue;
            }
        }

        // 1b. `^superscript^`
        if options.enable_superscript
            && bytes[i] == b'^'
            && let Some(close) = find_closing_single(text, i + 1, b'^')
            && close > i + 1
            && !text[i + 1..close].contains(char::is_whitespace)
        {
            matches.push(InlineExtMatch {
                kind: InlineExtKind::Superscript,
                full: i..close + 1,
                inner: i + 1..close,
            });
            i = close + 1;
            continue;
        }

        // 2. `==highlight==` (flanking check: opening cannot be followed by space,
        // closing cannot be preceded by space).
        if options.enable_highlight
            && bytes[i] == b'='
            && i + 2 < bytes.len()
            && bytes[i + 1] == b'='
            && !bytes[i + 2].is_ascii_whitespace()
            && let Some(close) = find_closing_pair(text, i + 2, "==")
            && close > i + 2
            && !bytes[close - 1].is_ascii_whitespace()
        {
            matches.push(InlineExtMatch {
                kind: InlineExtKind::Highlight,
                full: i..close + 2,
                inner: i + 2..close,
            });
            i = close + 2;
            continue;
        }

        // 3. Bare HTTP/HTTPS autolink (never nested inside an existing link).
        if options.enable_auto_link
            && !inside_link
            && bytes[i] == b'h'
            && (text[i..].starts_with("https://") || text[i..].starts_with("http://"))
        {
            let start = i;
            let host = i + if text[i..].starts_with("https://") {
                8
            } else {
                7
            };
            let mut end = host;
            let mut parens = 0usize;
            for ch in text[host..].chars() {
                match ch {
                    '(' => parens += 1,
                    ')' if parens > 0 => parens -= 1,
                    ')' | ']' | '<' | '>' | '"' | '\'' | '。' | '，' | '；' | '！' | '？'
                    | '：' | '、' | '）' | '】' | '》' | '”' | '’' => break,
                    _ if ch.is_whitespace() => break,
                    _ => {}
                }
                end += ch.len_utf8();
            }
            while end > host && matches!(bytes[end - 1], b'.' | b',' | b';' | b':' | b'!' | b'?') {
                end -= 1;
            }
            if end > host {
                matches.push(InlineExtMatch {
                    kind: InlineExtKind::AutoLink,
                    full: start..end,
                    inner: start..end,
                });
                i = end;
                continue;
            }
        }

        // 4. Emoji `:shortcode:`
        if bytes[i] == b':'
            && let Some(rel_end) = text[i + 1..].find(':')
        {
            let end = i + 1 + rel_end;
            let code = &text[i + 1..end];
            if !code.is_empty()
                && code.len() <= 24
                && code
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'+')
                && let Some(emoji) = lookup_emoji_shortcode(code)
            {
                matches.push(InlineExtMatch {
                    kind: InlineExtKind::Emoji(emoji),
                    full: i..end + 1,
                    inner: i + 1..end,
                });
                i = end + 1;
                continue;
            }
        }

        // All delimiters are ASCII. Slice the string only after matching one,
        // even when a backslash skipped the first byte of a multibyte character.
        i += 1;
    }

    matches
}

fn find_closing_pair(text: &str, from: usize, delim: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let d = delim.as_bytes();
    let mut j = from;
    while j + d.len() <= bytes.len() {
        if bytes[j] == b'\\' && j + 1 < bytes.len() {
            j += 2;
            continue;
        }
        if &bytes[j..j + d.len()] == d {
            return Some(j);
        }
        j += 1;
    }
    None
}

fn find_closing_single(text: &str, from: usize, ch: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut j = from;
    while j < bytes.len() {
        if bytes[j] == b'\\' && j + 1 < bytes.len() {
            j += 2;
            continue;
        }
        if bytes[j] == ch {
            // Do not match a `~~` double tilde as a single subscript close.
            if j + 1 < bytes.len() && bytes[j + 1] == ch {
                return None;
            }
            return Some(j);
        }
        j += 1;
    }
    None
}

/// Curated MIT emoji shortcode lookup table (no third-party proprietary data).
pub fn lookup_emoji_shortcode(code: &str) -> Option<&'static str> {
    Some(match code {
        "smile" => "😄",
        "grin" => "😁",
        "joy" => "😂",
        "wink" => "😉",
        "heart" => "❤️",
        "star" => "⭐",
        "fire" => "🔥",
        "rocket" => "🚀",
        "sparkles" => "✨",
        "tada" => "🎉",
        "thumbsup" | "+1" => "👍",
        "thumbsdown" | "-1" => "👎",
        "check" | "white_check_mark" => "✅",
        "x" | "cross_mark" => "❌",
        "warning" => "⚠️",
        "bulb" => "💡",
        "memo" => "📝",
        "book" => "📖",
        "link" => "🔗",
        "pin" | "pushpin" => "📌",
        "bug" => "🐛",
        "zap" => "⚡",
        "eyes" => "👀",
        "thinking" => "🤔",
        "clap" => "👏",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilde_family_never_misclassifies_single_tilde_as_strikethrough() {
        let mut opts = DialectOptions {
            enable_subscript: false,
            ..Default::default()
        };
        let m = scan_text_extensions("H~2~O and ~~deleted~~", &opts, false);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].kind, InlineExtKind::Strikethrough);
        assert_eq!(&"H~2~O and ~~deleted~~"[m[0].inner.clone()], "deleted");

        opts.enable_subscript = true;
        let m2 = scan_text_extensions("H~2~O and ~~deleted~~", &opts, false);
        assert_eq!(m2.len(), 2);
        assert_eq!(m2[0].kind, InlineExtKind::Subscript);
        assert_eq!(&"H~2~O and ~~deleted~~"[m2[0].inner.clone()], "2");
        assert_eq!(m2[1].kind, InlineExtKind::Strikethrough);
    }

    #[test]
    fn highlight_respects_toggle_and_backslash_escape() {
        let mut opts = DialectOptions::default();
        assert!(scan_text_extensions("==key==", &opts, false).is_empty());

        opts.enable_highlight = true;
        let m = scan_text_extensions(r"\==no== and ==yes==", &opts, false);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].kind, InlineExtKind::Highlight);
        assert_eq!(&r"\==no== and ==yes=="[m[0].inner.clone()], "yes");
    }

    #[test]
    fn bare_url_autolink_respects_inside_link_and_toggle() {
        let mut opts = DialectOptions::default();
        let text = "visit https://example.com/docs.";
        let m = scan_text_extensions(text, &opts, false);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].kind, InlineExtKind::AutoLink);
        assert_eq!(&text[m[0].full.clone()], "https://example.com/docs");

        // Never double-link inside an existing Markdown link.
        assert!(scan_text_extensions(text, &opts, true).is_empty());

        opts.enable_auto_link = false;
        assert!(scan_text_extensions(text, &opts, false).is_empty());
    }

    #[test]
    fn autolinks_end_before_chinese_prose_and_balance_parentheses() {
        let text = "参考（https://example.org/条目_(甲)），另见 http://x。下一句";
        let found = scan_text_extensions(text, &DialectOptions::default(), false);
        let links: Vec<_> = found.into_iter().map(|m| &text[m.full]).collect();
        assert_eq!(links, ["https://example.org/条目_(甲)", "http://x"]);
    }

    #[test]
    fn escaped_multibyte_characters_preserve_extension_offsets() {
        let text = r"\中\😀 ==文字==";
        let options = DialectOptions {
            enable_highlight: true,
            enable_auto_link: true,
            ..Default::default()
        };
        let matches = scan_text_extensions(text, &options, false);
        assert_eq!(matches.len(), 1);
        assert_eq!(&text[matches[0].inner.clone()], "文字");
    }

    #[test]
    fn emoji_shortcodes_resolve_cleanly() {
        let opts = DialectOptions::default();
        let m = scan_text_extensions("ship :rocket: now :unknown_code:", &opts, false);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].kind, InlineExtKind::Emoji("🚀"));
    }
}
