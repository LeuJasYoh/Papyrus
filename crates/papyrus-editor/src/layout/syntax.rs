use crate::*;
use preview::{PreviewRow, RowDecor};

impl Editor {
    pub(super) fn apply_code_fence_highlighting(
        &mut self,
        line: &mut PreviewRow,
        at: u64,
        theme: &papyrus_theme::DocumentTheme,
    ) {
        if !matches!(line.decor, RowDecor::CodeFence { .. }) {
            return;
        }
        let is_last_fence = matches!(line.decor, RowDecor::CodeFence { last: true, .. });
        let fence_info: Option<(Range<u64>, String)> =
            self.parsed.as_ref().and_then(|(_, parsed, _)| {
                let block = parsed
                    .blocks
                    .get(parsed.blocks.partition_point(|b| b.source.end <= at))?;
                for ev in &parsed.events[block.events.clone()] {
                    if let pulldown_cmark::Event::Start(pulldown_cmark::Tag::CodeBlock(
                        pulldown_cmark::CodeBlockKind::Fenced(lang),
                    )) = &ev.event
                    {
                        return Some((block.source.clone(), lang.trim().to_string()));
                    }
                }
                None
            });
        let Some((block_range, lang_str)) = fence_info else {
            return;
        };
        if is_last_fence && !lang_str.is_empty() {
            line.code_lang = Some(lang_str.clone());
        }
        let lang = papyrus_typeset::highlight::Language::from_info(&lang_str);
        let is_delim = {
            let t = line.text.trim_start();
            t.starts_with("```") || t.starts_with("~~~")
        };
        if lang == papyrus_typeset::highlight::Language::Plain
            || line.collapsed
            || is_delim
            || line.text.is_empty()
        {
            return;
        }
        let Some(doc_ver) = self.parsed.as_ref().map(|(_, p, _)| p.version) else {
            return;
        };
        let cache_key = (doc_ver, block_range.start, block_range.end);
        if !self.code_highlights.contains_key(&cache_key) {
            if self.code_highlights.len() >= 64
                || self
                    .code_highlights
                    .keys()
                    .next()
                    .is_some_and(|(v, _, _)| *v != doc_ver)
            {
                self.code_highlights.clear();
            }
            if let Some(Ok(block_text)) = self
                .parsed
                .as_ref()
                .map(|(snap, _, _)| snap.read(block_range.clone()))
            {
                let mut state = papyrus_typeset::highlight::LineState::Normal;
                let mut entries = Vec::new();
                let mut offset = block_range.start;
                let mut started = false;
                for raw_part in block_text.split_inclusive('\n') {
                    let clean = raw_part
                        .strip_suffix('\n')
                        .unwrap_or(raw_part)
                        .strip_suffix('\r')
                        .unwrap_or_else(|| raw_part.strip_suffix('\n').unwrap_or(raw_part));
                    let trimmed = clean.trim_start();
                    let is_fence = trimmed.starts_with("```") || trimmed.starts_with("~~~");
                    if !started && is_fence {
                        started = true;
                        entries.push((offset, Vec::new()));
                    } else if is_fence {
                        entries.push((offset, Vec::new()));
                    } else {
                        let spans =
                            papyrus_typeset::highlight::highlight_line(lang, clean, &mut state);
                        entries.push((offset, spans));
                    }
                    offset += raw_part.len() as u64;
                }
                self.code_highlights.insert(cache_key, entries);
            }
        }
        if let Some(entries) = self.code_highlights.get(&cache_key)
            && let Ok(idx) = entries.binary_search_by_key(&at, |(pos, _)| *pos)
        {
            let spans = &entries[idx].1;
            if !spans.is_empty() {
                apply_syntax_highlights(&mut line.runs, line.text.len(), spans, theme);
            }
        }
    }
}

fn syntax_token_color(
    kind: papyrus_typeset::highlight::TokenKind,
    theme: &papyrus_theme::DocumentTheme,
) -> (Hsla, bool) {
    use papyrus_typeset::highlight::TokenKind;
    let p = &theme.syntax;
    match kind {
        TokenKind::Plain => (rgb(theme.text_primary.to_u32_rgb()).into(), false),
        TokenKind::Keyword => (rgb(p.keyword.to_u32_rgb()).into(), false),
        TokenKind::Type => (rgb(p.ty.to_u32_rgb()).into(), false),
        TokenKind::String => (rgb(p.string.to_u32_rgb()).into(), false),
        TokenKind::Number => (rgb(p.number.to_u32_rgb()).into(), false),
        TokenKind::Comment => (rgb(p.comment.to_u32_rgb()).into(), true),
        TokenKind::Function => (rgb(p.function.to_u32_rgb()).into(), false),
        TokenKind::Attribute => (rgb(p.attribute.to_u32_rgb()).into(), false),
        TokenKind::Operator => (rgb(p.operator.to_u32_rgb()).into(), false),
        TokenKind::Punctuation => (rgb(p.punctuation.to_u32_rgb()).into(), false),
        TokenKind::Constant => (rgb(p.constant.to_u32_rgb()).into(), false),
        TokenKind::Tag => (rgb(p.tag.to_u32_rgb()).into(), false),
        TokenKind::Variable => (rgb(p.variable.to_u32_rgb()).into(), false),
    }
}

fn apply_syntax_highlights(
    runs: &mut Vec<TextRun>,
    text_len: usize,
    spans: &[papyrus_typeset::highlight::HighlightSpan],
    theme: &papyrus_theme::DocumentTheme,
) {
    let Some(template) = runs.first().cloned() else {
        return;
    };
    let mut out = Vec::with_capacity(spans.len() * 2 + 1);
    let mut cursor = 0usize;
    for span in spans {
        let start = span.range.start.min(text_len);
        let end = span.range.end.min(text_len);
        if start >= end || start < cursor {
            continue;
        }
        if start > cursor {
            out.push(TextRun {
                len: start - cursor,
                ..template.clone()
            });
        }
        let (color, italic) = syntax_token_color(span.kind, theme);
        let mut run = TextRun {
            len: end - start,
            color,
            ..template.clone()
        };
        if italic {
            run.font.style = FontStyle::Italic;
        }
        out.push(run);
        cursor = end;
    }
    if cursor < text_len {
        out.push(TextRun {
            len: text_len - cursor,
            ..template
        });
    }
    if !out.is_empty() {
        *runs = out;
    }
}
