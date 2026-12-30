//! Strict v1 DTOs. Unknown keys and duplicate members fail at the point of input.
use super::Color;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MAX_FILE_BYTES: usize = 256 * 1024;
pub const BUILTINS: [&str; 6] = [
    "github",
    "papyrus-tex-fl",
    "papyrus-tex-nl",
    "papyrus-tex-fd",
    "papyrus-tex-nd",
    "Vellum",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Pattern {
    #[default]
    Plain,
    Dots,
    Ruled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThemeFile {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub modes: Modes,
    pub font_roles: FontRoles,
    #[serde(default)]
    pub typography: Typography,
    #[serde(default)]
    pub strokes: Strokes,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Modes {
    #[serde(
        rename = "Light",
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub light: Option<Variant>,
    #[serde(
        rename = "Dark",
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub dark: Option<Variant>,
}
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Variant {
    pub paper: Paper,
    pub ink: Ink,
    #[serde(default)]
    pub overrides: Overrides,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Paper {
    pub background: Color,
    pub code: Color,
    pub surface: Color,
    #[serde(default)]
    pub pattern: Pattern,
    #[serde(default)]
    pub dots: Dots,
    #[serde(default)]
    pub ruled: Ruled,
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Dots {
    pub spacing_px: f32,
    pub diameter_px: f32,
    pub opacity: f32,
}
impl Default for Dots {
    fn default() -> Self {
        Self {
            spacing_px: 24.0,
            diameter_px: 1.2,
            opacity: 0.08,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Ruled {
    pub opacity: f32,
    pub offset_em: f32,
}
impl Default for Ruled {
    fn default() -> Self {
        Self {
            opacity: 0.05,
            offset_em: 0.18,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Ink {
    pub body: Color,
    pub secondary: Color,
    pub heading: Color,
    pub link: Color,
    pub annotation: Color,
    pub highlight: Color,
    pub rule: Color,
    pub selection: Color,
    pub selection_text: Color,
    pub math: Color,
    pub diagram_line: Color,
    pub diagram_fill: Color,
    pub diagram_text: Color,
    pub syntax_comment: Color,
    pub syntax_keyword: Color,
    pub syntax_string: Color,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Typography {
    pub h1_centered: bool,
    pub table_three_line: bool,
    #[serde(rename = "headingUnderlineH1H2")]
    pub heading_underline_h1_h2: bool,
    pub blockquote_always_bar: bool,
    pub page_frame_border: bool,
    pub code_block_radius_px: f32,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Overrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_item_bg: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_item_fg: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alert_important: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alert_note: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alert_tip: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alert_warning: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blockquote_bg: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blockquote_border: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold_color: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_color: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caret_color: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_block_border: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlight_fg: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inline_code_bg: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta_color: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_frame_border: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub popover_bg: Option<Color>,
    pub syntax: SyntaxOverrides,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub syntax_muted: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_border: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_header_bg: Option<Color>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct SyntaxOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attribute: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub constant: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operator: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub punctuation: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ty: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variable: Option<Color>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FaceRole {
    pub faces: Vec<String>,
    pub size_px: f32,
    pub weight: u16,
    pub line_height: f32,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FontRoles {
    #[serde(default)]
    pub body_font_stack: String,
    #[serde(default)]
    pub mono_font_stack: String,
    pub body: FaceRole,
    pub heading: FaceRole,
    pub code: FaceRole,
    pub annotation: FaceRole,
    pub math_text: FaceRole,
    pub diagram: FaceRole,
    pub code_italic: String,
    pub code_bold: String,
    pub heading_scales: [f32; 6],
    pub paragraph_gap_em: f32,
    pub column_width_px: f32,
    #[serde(default)]
    pub italic_comments: bool,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_ligatures: Option<bool>,
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Strokes {
    pub version: u32,
    pub quote: Stroke,
    pub divider: Stroke,
    pub highlight: Highlight,
    pub table: Stroke,
    pub annotation: Annotation,
}
impl Default for Strokes {
    fn default() -> Self {
        Self {
            version: 1,
            quote: Stroke::default(),
            divider: Stroke::default(),
            highlight: Highlight::default(),
            table: Stroke::default(),
            annotation: Annotation::default(),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Stroke {
    pub width_px: f32,
    pub amplitude_px: f32,
    pub opacity: f32,
}
impl Default for Stroke {
    fn default() -> Self {
        Self {
            width_px: 1.0,
            amplitude_px: 0.0,
            opacity: 0.42,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Highlight {
    pub opacity: f32,
    pub height_em: f32,
    pub overhang_px: f32,
}
impl Default for Highlight {
    fn default() -> Self {
        Self {
            opacity: 0.24,
            height_em: 0.72,
            overhang_px: 0.0,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Annotation {
    pub marker_width_px: f32,
    pub show_marker: bool,
}
impl Default for Annotation {
    fn default() -> Self {
        Self {
            marker_width_px: 2.0,
            show_marker: false,
        }
    }
}

pub fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && !matches!(
            id.to_ascii_uppercase().as_str(),
            "CON" | "PRN" | "NUL" | "AUX" | "CLOCK$" | "CONIN$" | "CONOUT$"
        )
        && !matches!(
            id.to_ascii_uppercase().as_bytes(),
            [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
        )
}

fn range(key: &str, x: f32, lo: f32, hi: f32) -> Result<(), String> {
    if (lo..=hi).contains(&x) {
        Ok(())
    } else {
        Err(format!("{key}: {x} outside {lo}..={hi}"))
    }
}

pub fn user_digest(id: &str) -> Option<&str> {
    id.strip_prefix("user.").filter(|hash| {
        hash.len() == 64
            && hash
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    })
}

pub fn family(face: &str) -> Option<&'static str> {
    Some(match face {
        "system.cjk" => "Microsoft YaHei",
        "system.mono" => "Consolas",
        "system.serif" => "Times New Roman",
        "system.sans" => "Segoe UI",
        "system.symbol" => "Segoe UI Symbol",
        "system.emoji" => "Segoe UI Emoji",
        "system.yaheiUI" => "Microsoft YaHei UI",
        "system.han" => "Source Han Serif SC",
        "system.pingfang" => "PingFang SC",
        "system.arial" => "Arial",
        "system.cascadia" => "Cascadia Mono",
        "wenkai.regular" => "LXGW WenKai",
        "jb.regular" | "jb.bold" | "jb.italic" => "JetBrains Mono",
        _ => return None,
    })
}
impl FontRoles {
    pub fn roles(&self) -> [(&'static str, &FaceRole); 6] {
        [
            ("body", &self.body),
            ("heading", &self.heading),
            ("code", &self.code),
            ("annotation", &self.annotation),
            ("mathText", &self.math_text),
            ("diagram", &self.diagram),
        ]
    }
    pub fn embedded(&self) -> BTreeSet<&str> {
        self.roles()
            .into_iter()
            .flat_map(|(_, r)| &r.faces)
            .chain([&self.code_bold, &self.code_italic])
            .map(String::as_str)
            .filter(|s| !s.starts_with("system.") && user_digest(s).is_none())
            .collect()
    }
    fn validate(&mut self) -> Result<(), String> {
        for (name, stack) in [
            ("bodyFontStack", &self.body_font_stack),
            ("monoFontStack", &self.mono_font_stack),
        ] {
            if stack.len() > 512
                || !stack
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b',' | b'-' | 39))
            {
                return Err(format!("fontRoles.{name}: invalid stack"));
            }
        }
        for (key, r) in [
            ("body", &mut self.body),
            ("heading", &mut self.heading),
            ("code", &mut self.code),
            ("annotation", &mut self.annotation),
            ("mathText", &mut self.math_text),
            ("diagram", &mut self.diagram),
        ] {
            let prefix = format!("fontRoles.{key}");
            range(&format!("{prefix}.sizePx"), r.size_px, 10., 48.)?;
            range(&format!("{prefix}.lineHeight"), r.line_height, 1.15, 2.5)?;
            range(&format!("{prefix}.weight"), r.weight as f32, 1., 1000.)?;
            if !(1..=8).contains(&r.faces.len()) {
                return Err(format!("{prefix}.faces: expected 1..8 entries"));
            }
            let mut seen = BTreeSet::new();
            for (i, id) in r.faces.iter().enumerate() {
                // Only a primary regular face can be imported. Always require a
                // registered fallback for safe mode and declined requests.
                if i == 0
                    && matches!(key, "body" | "code")
                    && r.faces.len() > 1
                    && user_digest(id).is_some()
                {
                    continue;
                }
                if family(id).is_none() {
                    return Err(format!("{prefix}.faces[{i}]: unregistered font {id}"));
                }
            }
            r.faces.retain(|id| seen.insert(id.clone()));
        }
        for (key, id) in [
            ("codeItalic", &self.code_italic),
            ("codeBold", &self.code_bold),
        ] {
            if family(id).is_none() {
                return Err(format!("fontRoles.{key}: unregistered font {id}"));
            }
        }
        for (i, x) in self.heading_scales.iter().enumerate() {
            range(&format!("fontRoles.headingScales[{i}]"), *x, 0.8, 3.)?
        }
        range("fontRoles.columnWidthPx", self.column_width_px, 360., 1600.)?;
        range("fontRoles.paragraphGapEm", self.paragraph_gap_em, 0., 3.)
    }
}

impl ThemeFile {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_FILE_BYTES {
            return Err("file exceeds 256 KiB".into());
        }
        let mut depth = 0;
        let mut string = false;
        let mut escape = false;
        for &b in bytes {
            if escape {
                escape = false;
                continue;
            }
            match b {
                b'\\' if string => escape = true,
                b'"' => string = !string,
                b'{' | b'[' if !string => {
                    depth += 1;
                    if depth > 16 {
                        return Err("JSON depth exceeds 16".into());
                    }
                }
                b'}' | b']' if !string => depth -= 1,
                _ => {}
            }
        }
        let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if value["schemaVersion"] != 1 {
            return Err(format!(
                "schemaVersion: unsupported {}",
                value["schemaVersion"]
            ));
        }
        fn reject_null(value: &serde_json::Value, path: &str) -> Result<(), String> {
            if value.is_null() {
                return Err(format!("{path}: null is not a v1 field value"));
            }
            if let Some(map) = value.as_object() {
                for (k, v) in map {
                    reject_null(v, &format!("{path}.{k}"))?;
                }
            }
            Ok(())
        }
        reject_null(&value, "$")?;
        let mut reader = serde_json::Deserializer::from_slice(bytes);
        let mut file: Self =
            serde_path_to_error::deserialize(&mut reader).map_err(|e| e.to_string())?;
        file.validate()?;
        Ok(file)
    }
    fn validate(&mut self) -> Result<(), String> {
        if self.id.len() > 64 {
            return Err("id: too long".into());
        }
        if !valid_id(&self.id) {
            return Err("id: invalid or reserved".into());
        }
        if self.name.trim().is_empty()
            || self.name.chars().count() > 80
            || self.name.chars().any(char::is_control)
        {
            return Err("name: invalid display name".into());
        }
        if self.modes.dark.is_none() && self.modes.light.is_none() {
            return Err("modes: expected Light or Dark".into());
        }
        for (name, mode) in [("Light", &self.modes.light), ("Dark", &self.modes.dark)] {
            let Some(m) = mode else { continue };
            let p = &m.paper;
            let prefix = format!("modes.{name}");
            for (key, x, lo, hi) in [
                ("dots.spacingPx", p.dots.spacing_px, 12., 96.),
                ("dots.diameterPx", p.dots.diameter_px, 0.5, 3.),
                ("dots.opacity", p.dots.opacity, 0., 0.15),
                ("ruled.opacity", p.ruled.opacity, 0., 0.15),
                ("ruled.offsetEm", p.ruled.offset_em, 0., 0.4),
            ] {
                range(&format!("{prefix}.paper.{key}"), x, lo, hi)?
            }
            if let Some(k) = m.ink.non_rgb() {
                return Err(format!("{prefix}.ink.{k}: expected #RRGGBB"));
            }
            for (k, c) in [
                ("background", p.background),
                ("code", p.code),
                ("surface", p.surface),
            ] {
                if c.a != 255 {
                    return Err(format!("{prefix}.paper.{k}: expected #RRGGBB"));
                }
            }
        }
        range(
            "typography.codeBlockRadiusPx",
            self.typography.code_block_radius_px,
            0.,
            32.,
        )?;
        let s = &self.strokes;
        if s.version != 1 {
            return Err("strokes.version: unsupported".into());
        }
        for (k, st) in [
            ("quote", s.quote),
            ("divider", s.divider),
            ("table", s.table),
        ] {
            range(&format!("strokes.{k}.widthPx"), st.width_px, 0.5, 4.)?;
            range(
                &format!("strokes.{k}.amplitudePx"),
                st.amplitude_px,
                0.,
                if k == "table" { 0. } else { 1. },
            )?;
            range(&format!("strokes.{k}.opacity"), st.opacity, 0., 1.)?;
        }
        range("strokes.highlight.opacity", s.highlight.opacity, 0., 1.)?;
        range(
            "strokes.highlight.heightEm",
            s.highlight.height_em,
            0.3,
            1.1,
        )?;
        range(
            "strokes.highlight.overhangPx",
            s.highlight.overhang_px,
            0.,
            4.,
        )?;
        range(
            "strokes.annotation.markerWidthPx",
            s.annotation.marker_width_px,
            0.5,
            4.,
        )?;
        self.font_roles.validate()
    }
}
impl Ink {
    fn non_rgb(&self) -> Option<&str> {
        [
            ("body", self.body),
            ("secondary", self.secondary),
            ("heading", self.heading),
            ("link", self.link),
            ("annotation", self.annotation),
            ("highlight", self.highlight),
            ("rule", self.rule),
            ("selection", self.selection),
            ("selectionText", self.selection_text),
            ("math", self.math),
            ("diagramLine", self.diagram_line),
            ("diagramFill", self.diagram_fill),
            ("diagramText", self.diagram_text),
            ("syntaxComment", self.syntax_comment),
            ("syntaxKeyword", self.syntax_keyword),
            ("syntaxString", self.syntax_string),
        ]
        .into_iter()
        .find(|(_, c)| c.a != 255)
        .map(|(n, _)| n)
    }
}
