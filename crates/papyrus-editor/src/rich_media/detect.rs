use papyrus_markdown::ParsedDocument;
use pulldown_cmark::{CodeBlockKind, Event, Tag, TagEnd};
use std::ops::Range;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BlockMedia {
    Math(String),
    Mermaid(String),
    Svg(String),
}

/// Read the original XML so Markdown entity decoding and emphasis never
/// change text inside SVG. Only consider a complete top-level source block.
pub(crate) fn raw_svg_block(
    parsed: &ParsedDocument,
    at: u64,
    read: impl FnOnce(Range<u64>) -> Option<String>,
) -> Option<(Range<u64>, u64, BlockMedia)> {
    let block = parsed
        .blocks
        .get(parsed.blocks.partition_point(|b| b.source.end <= at))?;
    if block.source.start != at
        || block.source.end - block.source.start > 65_536
        || !matches!(
            block.kind,
            papyrus_markdown::BlockKind::Container(TagEnd::HtmlBlock | TagEnd::Paragraph)
        )
    {
        return None;
    }
    let events = parsed.events.get(block.events.clone())?;
    if !matches!(events.get(1).map(|event| &event.event),
        Some(Event::Html(tag) | Event::InlineHtml(tag)) if tag.trim_start().starts_with("<svg"))
    {
        return None;
    }
    let raw = read(block.source.clone())?;
    papyrus_media::rich::is_standalone_svg(&raw)
        .then(|| (block.source.clone(), at, BlockMedia::Svg(raw)))
}

#[cfg(test)]
pub(crate) fn block_media(parsed: &ParsedDocument, at: u64) -> Option<(Range<u64>, BlockMedia)> {
    block_media_with_options(parsed, at, &Default::default())
}

pub(crate) fn block_media_with_options(
    parsed: &ParsedDocument,
    at: u64,
    dialect: &papyrus_config::DialectOptions,
) -> Option<(Range<u64>, BlockMedia)> {
    block_media_with_body(parsed, at, dialect).map(|(span, _, media)| (span, media))
}

pub(crate) fn block_media_with_body(
    parsed: &ParsedDocument,
    at: u64,
    dialect: &papyrus_config::DialectOptions,
) -> Option<(Range<u64>, u64, BlockMedia)> {
    let block = parsed
        .blocks
        .get(parsed.blocks.partition_point(|b| b.source.end <= at))?;
    if block.source.start > at {
        return None;
    }
    let events = parsed.events.get(block.events.clone())?;
    if let Some(first) = events.first()
        && let Event::DisplayMath(math) = &first.event
    {
        let body_start = (first.source.start + 2).min(first.source.end);
        return Some((
            block.source.clone(),
            body_start,
            BlockMedia::Math(math.to_string()),
        ));
    }
    if let Some(Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(lang)))) =
        events.first().map(|e| &e.event)
        && let Some(kind) = papyrus_media::rich::fenced(lang, dialect)
    {
        if kind == papyrus_media::rich::Kind::Svg && block.source.end - block.source.start > 65_536
        {
            return None;
        }
        let mut source = String::new();
        let mut body_start = None;
        for e in events {
            if let Event::Text(text) = &e.event {
                if body_start.is_none() {
                    body_start = Some(e.source.start);
                }
                source.push_str(text);
            }
        }
        let body_start = body_start.unwrap_or(block.source.start);
        return Some((
            block.source.clone(),
            body_start,
            match kind {
                papyrus_media::rich::Kind::Mermaid => BlockMedia::Mermaid(source),
                papyrus_media::rich::Kind::Svg => {
                    if !papyrus_media::rich::is_standalone_svg(&source) {
                        return None;
                    }
                    BlockMedia::Svg(source)
                }
                _ => BlockMedia::Math(source),
            },
        ));
    }
    // pulldown-cmark emits display math inside a Paragraph, so a paragraph
    // that consists of exactly one formula arrives as
    // [Start(Paragraph), DisplayMath, End(Paragraph)]. Only that exact shape
    // is promoted to a block formula; mixed content and nested containers stay
    // on the projection path.
    if block.kind == papyrus_markdown::BlockKind::Container(TagEnd::Paragraph)
        && let [start, math, end] = events
        && matches!(&start.event, Event::Start(Tag::Paragraph))
        && let Event::DisplayMath(body) = &math.event
        && matches!(&end.event, Event::End(TagEnd::Paragraph))
    {
        let body_start = (math.source.start + 2).min(math.source.end);
        return Some((
            block.source.clone(),
            body_start,
            BlockMedia::Math(body.to_string()),
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{BlockMedia, block_media};
    use papyrus_core::Document;
    use papyrus_markdown::{BlockKind, ParsedDocument};
    use pulldown_cmark::{Event, TagEnd};
    use std::sync::atomic::AtomicBool;

    fn with_math(text: &str) -> ParsedDocument {
        let snapshot = Document::new(text).snapshot();
        papyrus_markdown::parse_with_math(&snapshot, &AtomicBool::new(false)).unwrap()
    }

    fn without_math(text: &str) -> ParsedDocument {
        let snapshot = Document::new(text).snapshot();
        papyrus_markdown::parse(&snapshot, &AtomicBool::new(false)).unwrap()
    }

    fn has_display_math(parsed: &ParsedDocument) -> bool {
        parsed
            .events
            .iter()
            .any(|e| matches!(&e.event, Event::DisplayMath(_)))
    }

    #[test]
    fn single_line_display_math_paragraph_is_rendered_as_math() {
        let text = "前文\n\n$$x^2 + y^2 = z^2$$\n\n后文\n";
        let parsed = with_math(text);
        let start = text.find("$$").unwrap() as u64;
        let end = start + "$$x^2 + y^2 = z^2$$\n".len() as u64;
        let span = start..end;
        let block = parsed
            .blocks
            .iter()
            .find(|b| b.source.start == start)
            .unwrap();
        assert_eq!(block.kind, BlockKind::Container(TagEnd::Paragraph));
        assert_eq!(
            block.source, span,
            "the span must cover the whole paragraph"
        );
        let expected = Some((span.clone(), BlockMedia::Math("x^2 + y^2 = z^2".into())));
        for at in [start, start + 1, start + 4, end - 1] {
            assert_eq!(block_media(&parsed, at), expected, "at {at}");
        }
        assert_eq!(
            block_media(&parsed, end),
            None,
            "the next block is not the formula"
        );
        let after = text.find("后文").unwrap() as u64;
        assert_eq!(block_media(&parsed, after), None);
        let crlf = "$$a+b$$\r\n";
        assert_eq!(
            block_media(&with_math(crlf), 0),
            Some((0..crlf.len() as u64, BlockMedia::Math("a+b".into())))
        );
    }

    #[test]
    fn multi_line_display_math_paragraph_is_rendered_as_math() {
        let formula = "$$\n\\frac{1}{2}\n$$\n";
        let text = format!("前文\n\n{formula}\n后文\n");
        let parsed = with_math(&text);
        let start = text.find("$$").unwrap() as u64;
        let span = start..start + formula.len() as u64;
        let block = parsed
            .blocks
            .iter()
            .find(|b| b.source.start == start)
            .unwrap();
        assert_eq!(block.kind, BlockKind::Container(TagEnd::Paragraph));
        assert_eq!(block.source, span);
        let expected = Some((span.clone(), BlockMedia::Math("\n\\frac{1}{2}\n".into())));
        for at in [start, start + 1, start + 3, span.end - 1] {
            assert_eq!(block_media(&parsed, at), expected, "at {at}");
        }
        assert_eq!(block_media(&parsed, span.end), None);
    }

    #[test]
    fn multi_line_matrix_with_standalone_equals_is_detected_as_block_math() {
        let formula = concat!(
            "$$\n",
            "\\begin{pmatrix}\n",
            "\\cos\\theta & -\\sin\\theta \\\\\n",
            "\\sin\\theta & \\cos\\theta\n",
            "\\end{pmatrix}\n",
            "\\begin{pmatrix}x\\\\y\\end{pmatrix}\n",
            "=\n",
            "\\begin{pmatrix}x'\\\\y'\\end{pmatrix}\n",
            "$$\n",
        );
        let text = format!("前文\n\n{formula}\nSetext 标题\n===\n");
        let parsed = with_math(&text);
        let start = text.find("$$").unwrap() as u64;
        let span = start..start + formula.len() as u64;
        let block = parsed
            .blocks
            .iter()
            .find(|b| b.source.start == start)
            .expect("math paragraph block");
        assert_eq!(block.kind, BlockKind::Container(TagEnd::Paragraph));
        assert_eq!(block.source, span);
        let expected_body = &formula[2..formula.len() - 3];
        let expected = Some((span.clone(), BlockMedia::Math(expected_body.to_owned())));
        for at in [start, text.find("\n=\n").unwrap() as u64 + 1, span.end - 1] {
            assert_eq!(block_media(&parsed, at), expected, "at {at}");
        }
        let heading_pos = text.find("Setext 标题").unwrap() as u64;
        assert_eq!(block_media(&parsed, heading_pos), None);
    }

    #[test]
    fn paragraph_with_inline_math_is_not_a_block_formula() {
        let text = "普通段落，含行内 $x^2$ 与中文。\n";
        let parsed = with_math(text);
        assert!(
            parsed
                .events
                .iter()
                .any(|e| matches!(&e.event, Event::InlineMath(_)))
        );
        assert!(!has_display_math(&parsed));
        for at in 0..text.len() as u64 {
            assert_eq!(block_media(&parsed, at), None, "at {at}");
        }
    }

    #[test]
    fn paragraph_mixing_text_and_display_math_is_not_a_block_formula() {
        let text = "文字 $$x$$ 文字\n";
        let parsed = with_math(text);
        assert!(
            has_display_math(&parsed),
            "DisplayMath is emitted inside the mixed paragraph"
        );
        assert_eq!(
            parsed.blocks[0].kind,
            BlockKind::Container(TagEnd::Paragraph)
        );
        assert_eq!(parsed.blocks[0].source, 0..text.len() as u64);
        assert!(parsed.blocks[0].events.len() > 3);
        for at in 0..text.len() as u64 {
            assert_eq!(block_media(&parsed, at), None, "at {at}");
        }
        let two = with_math("$$a$$ $$b$$\n");
        assert!(has_display_math(&two));
        for at in 0.."$$a$$ $$b$$\n".len() as u64 {
            assert_eq!(block_media(&two, at), None, "two formulas at {at}");
        }
    }

    #[test]
    fn display_math_in_quotes_or_lists_is_not_a_block_formula() {
        for text in [
            "> $$x$$\n",
            "> 引用\n>\n> $$x$$\n",
            "- $$x$$\n",
            "1. $$x$$\n",
        ] {
            let parsed = with_math(text);
            assert!(has_display_math(&parsed), "{text:?}");
            for at in 0..text.len() as u64 {
                let media = block_media(&parsed, at);
                assert!(
                    !matches!(media, Some((_, BlockMedia::Math(_)))),
                    "{text:?} at {at}: {media:?}"
                );
            }
        }
    }

    #[test]
    fn mermaid_fenced_block_is_still_a_diagram() {
        let text = "```mermaid\nflowchart TD\n  A --> B\n```\n\n后文\n";
        let parsed = with_math(text);
        let span = 0..text.find("\n\n后文").unwrap() as u64;
        let expected = Some((
            span.clone(),
            BlockMedia::Mermaid("flowchart TD\n  A --> B\n".into()),
        ));
        assert_eq!(block_media(&parsed, 0), expected);
        assert_eq!(block_media(&parsed, span.end - 1), expected);
        let after = text.find("后文").unwrap() as u64;
        assert_eq!(block_media(&parsed, after), None);
    }

    #[test]
    fn display_math_delimiters_without_enabled_math_are_plain_text() {
        for text in ["$$x^2$$\n", "$$\n\\frac{1}{2}\n$$\n"] {
            let parsed = without_math(text);
            assert!(
                !parsed
                    .events
                    .iter()
                    .any(|e| matches!(&e.event, Event::DisplayMath(_) | Event::InlineMath(_))),
                "{text:?} must not produce math events when math is disabled"
            );
            assert!(
                parsed
                    .events
                    .iter()
                    .any(|e| matches!(&e.event, Event::Text(t) if t.contains("$$"))),
                "{text:?} must remain plain text"
            );
            for at in 0..text.len() as u64 {
                assert_eq!(block_media(&parsed, at), None, "{text:?} at {at}");
            }
        }
    }
}
