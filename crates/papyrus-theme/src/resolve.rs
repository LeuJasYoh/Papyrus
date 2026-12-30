use super::*;
use sha2::{Digest, Sha256};
use std::ops::Deref;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedTheme {
    pub document: DocumentTheme,
    pub name: String,
    pub paper: Paper,
    pub roles: FontRoles,
    pub strokes: Strokes,
    pub ink: Ink,
    pub layout_key: [u8; 32],
    pub paint_key: [u8; 32],
    pub digest: [u8; 32],
    pub generation: u64,
    pub font_generation: u64,
    pub highlight_uses_body: bool,
}

impl ResolvedTheme {
    pub fn bind_imports(&mut self, generation: u64, body: Option<&String>, code: Option<&String>) {
        let document = &mut self.document;
        if let Some(name) = body {
            document.body_font_fallbacks.insert(
                0,
                std::mem::replace(&mut document.body_font_family, name.clone()),
            );
        }
        if let Some(name) = code {
            document.mono_font_fallbacks.insert(
                0,
                std::mem::replace(&mut document.mono_font_family, name.clone()),
            );
        }
        self.font_generation = generation;
        self.layout_key =
            Sha256::digest(serde_json::to_vec(&(self.layout_key, generation, body, code)).unwrap())
                .into();
    }
}

impl Deref for ResolvedTheme {
    type Target = DocumentTheme;
    fn deref(&self) -> &DocumentTheme {
        &self.document
    }
}

fn font_chain(role: &FaceRole) -> (String, Vec<String>) {
    let mut faces = role
        .faces
        .iter()
        .filter_map(|id| family(id))
        .map(String::from);
    (
        faces.next().expect("validated primary face"),
        faces.collect(),
    )
}
fn css_stack(stack: &str, role: &FaceRole, tail: &str) -> String {
    if !stack.is_empty() {
        return stack.into();
    }
    role.faces
        .iter()
        .filter_map(|id| family(id))
        .map(|s| format!("'{s}'"))
        .chain([tail.to_owned()])
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preference {
    pub dark: bool,
    pub pattern: Option<Pattern>,
    pub font_generation: u64,
}

impl ThemeFile {
    pub fn resolve(
        &self,
        pref: Preference,
        digest: [u8; 32],
        generation: u64,
    ) -> Arc<ResolvedTheme> {
        let dark = self.modes.dark.is_some() && (pref.dark || self.modes.light.is_none());
        let m = if dark {
            &self.modes.dark
        } else {
            &self.modes.light
        }
        .as_ref()
        .expect("validated mode");
        let mut paper = m.paper.clone();
        if let Some(pattern) = pref.pattern {
            paper.pattern = pattern;
        }
        let ink = &m.ink;
        let extra = &m.overrides;
        let f = &self.font_roles;
        let t = &self.typography;
        let (body_font_family, body_font_fallbacks) = font_chain(&f.body);
        let (mono_font_family, mono_font_fallbacks) = font_chain(&f.code);
        let overrides = &extra.syntax;
        let syntax = SyntaxPalette {
            comment: ink.syntax_comment,
            keyword: ink.syntax_keyword,
            string: ink.syntax_string,
            attribute: overrides.attribute.unwrap_or(ink.body),
            constant: overrides.constant.unwrap_or(ink.annotation),
            function: overrides.function.unwrap_or(ink.link),
            number: overrides.number.unwrap_or(ink.annotation),
            operator: overrides.operator.unwrap_or(ink.body),
            punctuation: overrides.punctuation.unwrap_or(ink.body),
            tag: overrides.tag.unwrap_or(ink.link),
            ty: overrides.ty.unwrap_or(ink.link),
            variable: overrides.variable.unwrap_or(ink.body),
        };
        let document = DocumentTheme {
            id: self.id.clone(),
            is_dark: dark,
            syntax,
            page_bg: paper.background,
            surface_bg: paper.surface,
            page_frame_border: t
                .page_frame_border
                .then(|| extra.page_frame_border.unwrap_or(ink.rule)),
            text_primary: ink.body,
            text_muted: ink.secondary,
            heading_color: ink.heading,
            link_color: ink.link,
            selection_bg: ink.selection,
            selection_fg: ink.selection_text,
            highlight_bg: ink.highlight,
            hr_color: ink.rule,
            alert_caution: ink.annotation,
            code_block_bg: paper.code,
            writing_column_max_width_px: f.column_width_px,
            base_font_size_px: f.body.size_px,
            line_height: f.body.line_height,
            paragraph_spacing_px: f.paragraph_gap_em * f.body.size_px,
            heading_scales: f.heading_scales,
            h1_centered: t.h1_centered,
            heading_underline_h1_h2: t.heading_underline_h1_h2,
            blockquote_always_bar: t.blockquote_always_bar,
            table_three_line: t.table_three_line,
            code_block_radius_px: t.code_block_radius_px,
            body_font_family,
            body_font_fallbacks,
            mono_font_family,
            mono_font_fallbacks,
            body_font_stack: css_stack(&f.body_font_stack, &f.body, "serif"),
            mono_font_stack: css_stack(&f.mono_font_stack, &f.code, "monospace"),
            active_item_bg: extra.active_item_bg.unwrap_or(ink.selection),
            active_item_fg: extra.active_item_fg.unwrap_or(ink.selection_text),
            alert_important: extra.alert_important.unwrap_or(ink.link),
            alert_note: extra.alert_note.unwrap_or(ink.link),
            alert_tip: extra.alert_tip.unwrap_or(ink.link),
            alert_warning: extra.alert_warning.unwrap_or(ink.annotation),
            blockquote_bg: extra.blockquote_bg.unwrap_or(paper.surface),
            blockquote_border: extra.blockquote_border.unwrap_or(ink.rule),
            bold_color: extra.bold_color.unwrap_or(ink.body),
            border_color: extra.border_color.unwrap_or(ink.rule),
            caret_color: extra.caret_color.unwrap_or(ink.body),
            code_block_border: extra.code_block_border.unwrap_or(ink.rule),
            highlight_fg: extra.highlight_fg.unwrap_or(ink.body),
            inline_code_bg: extra.inline_code_bg.unwrap_or(paper.code),
            meta_color: extra.meta_color.unwrap_or(ink.secondary),
            popover_bg: extra.popover_bg.unwrap_or(paper.surface),
            syntax_muted: extra.syntax_muted.unwrap_or(ink.secondary),
            table_border: extra.table_border.unwrap_or(ink.rule),
            table_header_bg: extra.table_header_bg.unwrap_or(paper.surface),
        };
        let fingerprint = |input: Vec<u8>| -> [u8; 32] { Sha256::digest(input).into() };
        let layout_key = fingerprint(serde_json::to_vec(&(f, t, pref.font_generation)).unwrap());
        let paint_key =
            fingerprint(serde_json::to_vec(&(&document, &paper, ink, &self.strokes)).unwrap());
        let mark = crate::contrast::composite(
            ink.highlight,
            paper.background,
            self.strokes.highlight.opacity,
        );
        let highlight_uses_body = [ink.link, ink.heading, ink.annotation]
            .iter()
            .any(|&color| contrast(color, mark) < 4.5);
        Arc::new(ResolvedTheme {
            paper,
            document,
            name: self.name.clone(),
            roles: f.clone(),
            strokes: self.strokes,
            ink: ink.clone(),
            layout_key,
            paint_key,
            generation,
            digest,
            font_generation: pref.font_generation,
            highlight_uses_body,
        })
    }
}
