// SPDX-License-Identifier: MIT
//! Document scope for simple labelled display equations. Only derived math
//! payloads change. The original delimiters and byte ranges remain editable.
use pulldown_cmark::Event;
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Equations {
    labels: HashMap<String, Option<String>>,
    next: usize,
}

fn argument<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let value = s.strip_prefix(prefix)?.strip_suffix('}')?;
    (!value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ':' | '.' | '-' | '_')))
    .then_some(value)
}

fn definition(s: &str) -> Option<(&str, &str, Option<&str>)> {
    let (body, suffix) = s.trim().split_once(r"\label{")?;
    let key = argument(suffix, "")?;
    let body = body.trim_end();
    let (formula, tag) = match body.split_once(r"\tag{") {
        Some((f, t)) => (f.trim_end(), Some(argument(t, "")?)),
        None => (body, None),
    };
    // A trailing label inside an incomplete group is not a definition.
    let mut depth = 0usize;
    let mut chars = formula.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                chars.next()?;
            }
            '{' => depth += 1,
            '}' => depth = depth.checked_sub(1)?,
            _ => {}
        }
    }
    if depth != 0
        || formula.is_empty()
        || formula.ends_with('\\')
        || [
            r"\begin",
            r"\tag",
            r"\newcommand",
            r"\def",
            "%",
            r"\\",
            r"\ref",
            r"\eqref",
        ]
        .iter()
        .any(|p| formula.contains(p))
    {
        return None;
    }
    Some((formula, key, tag))
}

impl Equations {
    pub(crate) fn observe(&mut self, event: &Event<'_>) {
        if let Event::DisplayMath(s) = event
            && let Some((_, key, manual)) = definition(s)
        {
            let number = manual.map(str::to_owned).unwrap_or_else(|| {
                self.next += 1;
                self.next.to_string()
            });
            self.labels
                .entry(key.to_owned())
                .and_modify(|v| *v = None)
                .or_insert(Some(number));
        }
    }

    fn resolve(&self, event: &Event<'_>) -> Option<String> {
        let text = match event {
            Event::DisplayMath(s) => {
                if let Some((formula, key, _)) = definition(s) {
                    let n = self.labels.get(key)?.as_ref()?;
                    return Some(format!(r"{formula}\qquad\tag{{{n}}}"));
                }
                s.trim()
            }
            Event::InlineMath(s) => s.trim(),
            _ => return None,
        };
        if text.contains(r"\ref{") || text.contains(r"\eqref{") {
            return self.references(text);
        }
        None
    }

    fn references(&self, text: &str) -> Option<String> {
        let mut rest = text;
        let mut result = String::new();
        while let Some((before, command)) = rest.split_once('\\') {
            result.push_str(before);
            if command.starts_with('\\') || command.starts_with('%') {
                return None;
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
            let n = self.labels.get(key)?.as_ref()?;
            let label = if command.starts_with("eqref") {
                format!("({n})")
            } else {
                n.clone()
            };
            result.push_str(&format!(r"\text{{{label}}}"));
            rest = tail;
        }
        result.push_str(rest);
        Some(result)
    }

    pub(crate) fn apply(&self, event: &mut Event<'_>) {
        if let Some(value) = self.resolve(event)
            && let Event::InlineMath(s) | Event::DisplayMath(s) = event
        {
            *s = value.into();
        }
    }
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
    fn incomplete_groups_and_multiline_environments_are_not_targets() {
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
            eq.references(r"x+\ref{a}=\eqref{a}").unwrap(),
            r"x+\text{1}=\text{(1)}"
        );
        assert!(eq.references(r"\ref{a}+\ref{missing}").is_none());
    }

    #[test]
    fn ambiguous_labels_and_code_are_never_resolved() {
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
    }
}
