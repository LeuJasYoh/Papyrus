//! Byte-preserving adaptation of optional math delimiters. Only escaped
//! punctuation in prose can form a pair. Code, links and HTML boundaries
//! interrupt matching. Original source and edit offsets stay unchanged.
use papyrus_config::DialectOptions;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::borrow::Cow;
use std::ops::Range;

pub fn input<'a>(src: &'a str, opts: Options, d: &DialectOptions) -> Cow<'a, str> {
    if !d.enable_legacy_math_delimiters || !(src.contains(r"\[") || src.contains(r"\(")) {
        return Cow::Borrowed(src);
    }
    let mut out = Cow::Borrowed(src);
    let mut opened = None;
    let mut literal = false;
    for (ev, r) in Parser::new_ext(src, opts).into_offset_iter() {
        match ev {
            Event::Start(Tag::CodeBlock(_) | Tag::MetadataBlock(_)) => literal = true,
            Event::End(TagEnd::CodeBlock | TagEnd::MetadataBlock(_)) => literal = false,
            Event::Text(_) if !literal => {
                let i = r.start;
                if i == 0 || src.as_bytes()[i - 1] != b'\\' {
                    continue;
                }
                let ch = src.as_bytes().get(i).copied();
                match (opened, ch) {
                    (None, Some(b'(')) if d.enable_inline_math => opened = Some((i - 1, b')')),
                    (None, Some(b'[')) => opened = Some((i - 1, b']')),
                    (Some((a, end)), Some(c)) if c == end => {
                        opened = None;
                        if i > a + 3 && !src[a + 2..i - 1].contains('$') {
                            let buf = out.to_mut();
                            buf.replace_range(a..a + 2, "$$");
                            buf.replace_range(i - 1..i + 1, "$$");
                        }
                    }
                    _ => {}
                }
                continue;
            }
            Event::SoftBreak if matches!(opened, Some((_, b']'))) => continue,
            _ => {}
        }
        opened = None;
    }
    out
}

pub fn adapt<'a>(src: &'a str, d: &DialectOptions, ev: Event<'a>, r: Range<usize>) -> Event<'a> {
    match ev {
        Event::DisplayMath(body) if src[r.clone()].starts_with(r"\(") => Event::InlineMath(body),
        Event::InlineMath(_) if !d.enable_inline_math => Event::Text((&src[r]).into()),
        Event::InlineMath(body)
            if d.enable_gitlab_math
                && body.starts_with('`')
                && body.ends_with('`')
                && body.len() >= 2 =>
        {
            Event::InlineMath(body[1..body.len() - 1].to_owned().into())
        }
        other => other,
    }
}

/// pulldown can split an unmatched delimiter off ordinary prose (e.g. x^3^).
/// Coalesce only contiguous verbatim slices, never decoded entities or escapes.
/// Keep the secondary scanner's byte budget and avoid allocating joined text.
pub(crate) fn literal_runs<'a>(
    src: &'a str,
    iter: impl Iterator<Item = (Event<'a>, Range<usize>)>,
    enabled: bool,
) -> impl Iterator<Item = (Event<'a>, Range<usize>)> {
    let mut iter = iter.peekable();
    std::iter::from_fn(move || {
        let (event, mut range) = iter.next()?;
        if !enabled
            || !matches!(&event, Event::Text(t) if src.get(range.clone()) == Some(t.as_ref()))
            || src[..range.start].ends_with('\\')
        {
            return Some((event, range));
        }
        let original_end = range.end;
        while let Some((Event::Text(next), r)) = iter.peek() {
            if r.start != range.end
                || r.end - range.start > 32 * 1024
                || src.get(r.clone()) != Some(next.as_ref())
            {
                break;
            }
            range.end = r.end;
            iter.next();
        }
        let event = if original_end != range.end {
            Event::Text(src[range.clone()].into())
        } else {
            event
        };
        Some((event, range))
    })
}

pub fn events<'a>(
    src: &'a str,
    normalized: &'a str,
    opts: Options,
    d: &'a DialectOptions,
) -> impl Iterator<Item = Event<'a>> + 'a {
    events_with_offsets(src, normalized, opts, d).map(|(event, _)| event)
}

/// Keep original byte spans for consumers that need verbatim embedded content.
pub fn events_with_offsets<'a>(
    src: &'a str,
    normalized: &'a str,
    opts: Options,
    d: &'a DialectOptions,
) -> impl Iterator<Item = (Event<'a>, Range<usize>)> + 'a {
    let mut equations = crate::equations::Equations::default();
    let coalesce = d.enable_subscript || d.enable_superscript;
    if crate::equations::document_needs_pass(src) {
        for (idx, (ev, r)) in literal_runs(
            src,
            Parser::new_ext(normalized, opts).into_offset_iter(),
            coalesce,
        )
        .enumerate()
        {
            let adapted = adapt(src, d, ev, r.clone());
            equations.observe_at(idx, &adapted, r.start as u64..r.end as u64);
        }
    }
    let mut idx = 0usize;
    literal_runs(
        src,
        Parser::new_ext(normalized, opts).into_offset_iter(),
        coalesce,
    )
    .map(move |(ev, r)| {
        let cur_idx = idx;
        idx += 1;
        let mut event = adapt(src, d, ev, r.clone());
        if matches!(event, Event::DisplayMath(_) | Event::InlineMath(_)) {
            equations.apply_at(cur_idx, &mut event, &(r.start as u64..r.end as u64));
        }
        (event, r)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delimiters_keep_offsets_and_code() {
        let s = r"中文 \(x^2\) and `\(raw\)`

\[
y
\]

```txt
\(code\)
```";
        let opts = Options::ENABLE_MATH;
        let d = DialectOptions::default();
        let norm = input(s, opts, &d);
        assert_eq!(s.len(), norm.len());
        assert!(norm.contains(r"`\(raw\)`") && norm.contains(r"\(code\)"));
        let e: Vec<_> = events(s, &norm, opts, &d).collect();
        assert!(
            e.iter()
                .any(|v| matches!(v,Event::InlineMath(x) if &**x=="x^2")),
            "{e:?}"
        );
        assert!(
            e.iter()
                .any(|v| matches!(v,Event::DisplayMath(x) if x.trim()=="y"))
        );
    }
}
