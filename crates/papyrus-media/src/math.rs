//! 公式排版适配层；公开场景和错误不暴露排版库的类型。
use ratex_layout::{
    FallbackGlyphMetrics, LayoutOptions, layout_with_fallback_metrics, to_display_list,
    validate_layout,
};
use ratex_types::{
    color::Color as RaColor,
    display_item::{DisplayItem, DisplayList},
    math_style::MathStyle,
    path_command::PathCommand,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    fmt,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

mod katex_cmap;
pub(crate) mod katex_ext;

/// 正文公式的统一 em 倍数，供宿主和表格列宽共同使用。
pub const TYPOGRAPHY_SCALE: f64 = 1.21;
/// 数学度量与排版引擎契约版本（RaTeX 0.1.16 + Papyrus KaTeX 扩展）。
pub const MATH_METRICS_VERSION: u32 = 1;
/// 第二遍颜色来源探测色；显式颜色在两遍中保持不变，默认前景色随探测色变化。
pub(crate) const ALT_PROBE_COLOR: RaColor = RaColor::rgb(0.25, 0.5, 0.75);

pub const MAX_SOURCE_BYTES: usize = 64 * 1024;
pub const MAX_ITEMS: usize = 32_768;
const MAX_COMMANDS: usize = 131_072;
const MAX_CACHE_BYTES: usize = 16 * 1024 * 1024;
const MAX_GEOMETRY_EM: f64 = 4096.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Style {
    Display,
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphMetrics {
    pub width: f64,
    pub height: f64,
    pub depth: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MathColorSpace {
    Srgb,
}

/// Color-independent geometry cache key shared across Light/Dark themes when
/// source, macro environment, display mode, math metrics version, font
/// generation, fallback text family, and effective size all match.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MathGeometryKey {
    pub source: String,
    pub macro_env_hash: u64,
    pub style: Style,
    pub metrics_version: u32,
    pub font_generation: u64,
    pub text_font_family: String,
    pub effective_size_tenths: u32,
}

/// Paint/pre-colored/bitmap cache key layered on top of [`MathGeometryKey`].
/// Separates themes, ink roles, target backgrounds, color spaces, and HiDPI
/// pixel ratios so concurrent windows in different themes never contaminate
/// one another.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MathPaintKey {
    pub geometry: MathGeometryKey,
    pub paint_hash: [u8; 32],
    pub default_ink_rgba: [u8; 4],
    pub target_bg_rgba: [u8; 4],
    pub color_space: MathColorSpace,
    pub pixel_scale_pct: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Color {
    pub foreground: bool,
    pub rgba: [f32; 4],
}

/// Resolve a math item's color against the theme's default ink RGBA (`0.0..=1.0`).
///
/// - When `c.foreground` is true, returns `default_ink` RGB with alpha multiplied
///   by `c.rgba[3]`.
/// - When `c.foreground` is false (explicit author color, including explicit
///   `\textcolor{black}` or `\color{#000000}`), preserves `c.rgba` verbatim.
pub fn resolve_math_color(c: &Color, default_ink: [f32; 4]) -> [f32; 4] {
    let clamp01 = |v: f32| {
        if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            1.0
        }
    };
    if c.foreground {
        [
            clamp01(default_ink[0]),
            clamp01(default_ink[1]),
            clamp01(default_ink[2]),
            clamp01(default_ink[3]) * clamp01(c.rgba[3]),
        ]
    } else {
        [
            clamp01(c.rgba[0]),
            clamp01(c.rgba[1]),
            clamp01(c.rgba[2]),
            clamp01(c.rgba[3]),
        ]
    }
}

fn relative_luminance(rgb: [f32; 3]) -> f32 {
    let lin = |c: f32| {
        let c = c.clamp(0.0, 1.0);
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(rgb[0]) + 0.7152 * lin(rgb[1]) + 0.0722 * lin(rgb[2])
}

/// Count explicit-color items (such as `\textcolor{black}` on dark paper) whose
/// composited contrast against `bg_rgb` falls below `min_contrast` (e.g. `3.0`).
/// Foreground items are skipped because they adapt automatically to `default_ink`.
pub fn explicit_color_low_contrast_count(
    scene: &Scene,
    bg_rgb: [u8; 3],
    min_contrast: f32,
) -> usize {
    let bg = bg_rgb.map(|c| f32::from(c) / 255.0);
    let bg_lum = relative_luminance(bg);
    scene
        .items
        .iter()
        .filter(|item| {
            let color = match item {
                Item::Glyph { color, .. }
                | Item::Line { color, .. }
                | Item::Rect { color, .. }
                | Item::Path { color, .. } => color,
            };
            if color.foreground {
                return false;
            }
            let a = color.rgba[3].clamp(0.0, 1.0);
            let comp = [
                color.rgba[0].clamp(0.0, 1.0) * a + bg[0] * (1.0 - a),
                color.rgba[1].clamp(0.0, 1.0) * a + bg[1] * (1.0 - a),
                color.rgba[2].clamp(0.0, 1.0) * a + bg[2] * (1.0 - a),
            ];
            let lum = relative_luminance(comp);
            let (hi, lo) = if lum >= bg_lum {
                (lum, bg_lum)
            } else {
                (bg_lum, lum)
            };
            ((hi + 0.05) / (lo + 0.05)) < min_contrast
        })
        .count()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum Command {
    MoveTo {
        x: f64,
        y: f64,
    },
    LineTo {
        x: f64,
        y: f64,
    },
    CubicTo {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        x: f64,
        y: f64,
    },
    QuadTo {
        x1: f64,
        y1: f64,
        x: f64,
        y: f64,
    },
    Close,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum Item {
    Glyph {
        x: f64,
        y: f64,
        scale: f64,
        font: String,
        codepoint: u32,
        fallback: bool,
        color: Color,
    },
    Line {
        x: f64,
        y: f64,
        width: f64,
        thickness: f64,
        dashed: bool,
        color: Color,
    },
    Rect {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        color: Color,
    },
    Path {
        x: f64,
        y: f64,
        commands: Vec<Command>,
        fill: bool,
        color: Color,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    pub width: f64,
    pub height: f64,
    pub depth: f64,
    pub items: Vec<Item>,
    pub missing_metrics: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MathSyntaxDiagnostic {
    pub range: Option<std::ops::Range<usize>>,
    pub message: String,
}

/// Validate a single LaTeX formula and return a source-ranged syntax/resource
/// diagnostic when invalid, or `None` when parseable and within limits.
pub fn diagnose_syntax(source: &str) -> Option<MathSyntaxDiagnostic> {
    if source.len() > MAX_SOURCE_BYTES {
        return Some(MathSyntaxDiagnostic {
            range: Some(source.floor_char_boundary(MAX_SOURCE_BYTES)..source.len()),
            message: format!("Formula source exceeds {MAX_SOURCE_BYTES} bytes"),
        });
    }
    if let Err(err) = check_nesting_depth(source) {
        return Some(MathSyntaxDiagnostic {
            range: None,
            message: err.to_string(),
        });
    }
    let prepared = match katex_ext::preprocess(source) {
        Ok(p) => p,
        Err(err) => {
            return Some(MathSyntaxDiagnostic {
                range: None,
                message: err.to_string(),
            });
        }
    };
    match ratex_parser::parse(&prepared.source) {
        Ok(_) => None,
        Err(err) => Some(MathSyntaxDiagnostic {
            range: err.loc.map(|loc| loc.start..loc.end),
            message: err.message,
        }),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    Parse(String),
    ResourceLimit(String),
    Panic(String),
    InvalidLayout(String),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(s) | Self::ResourceLimit(s) | Self::Panic(s) | Self::InvalidLayout(s) => {
                f.write_str(s)
            }
        }
    }
}
impl std::error::Error for Error {}

fn finite(values: &[f64]) -> Result<(), Error> {
    if values.iter().any(|value| !value.is_finite()) {
        Err(Error::InvalidLayout("Non-finite formula geometry".into()))
    } else if values.iter().any(|value| value.abs() > MAX_GEOMETRY_EM) {
        Err(Error::ResourceLimit(
            "Formula resource limit exceeded: geometry is above 4096 em".into(),
        ))
    } else {
        Ok(())
    }
}

fn is_resource_limit(message: &str) -> bool {
    message == "Layout resource limit exceeded"
        || message.starts_with("Macro expansion resource limit exceeded")
}

fn layout_error(error: impl fmt::Display) -> Error {
    let message = error.to_string();
    if is_resource_limit(&message) {
        Error::ResourceLimit(message)
    } else {
        Error::InvalidLayout(message)
    }
}
pub(crate) fn item_color(item: &DisplayItem) -> RaColor {
    match item {
        DisplayItem::GlyphPath { color, .. }
        | DisplayItem::Line { color, .. }
        | DisplayItem::Rect { color, .. }
        | DisplayItem::Path { color, .. } => *color,
    }
}

pub(crate) fn set_item_color(item: &mut DisplayItem, next: RaColor) {
    match item {
        DisplayItem::GlyphPath { color, .. }
        | DisplayItem::Line { color, .. }
        | DisplayItem::Rect { color, .. }
        | DisplayItem::Path { color, .. } => *color = next,
    }
}

/// Resolve every `DisplayItem` in `primary` against `default_ink` by comparing
/// with the alternate-default pass `alternate`. Foreground items follow
/// `default_ink` (preserving alpha); explicit author colors (including explicit
/// `\textcolor{black}` and nested `\color` scopes) remain untouched.
pub(crate) fn resolve_display_list_colors(
    primary: &mut DisplayList,
    alternate: &DisplayList,
    default_ink: [f32; 4],
) -> Result<(), Error> {
    if primary.items.len() != alternate.items.len() {
        return Err(Error::InvalidLayout(
            "Color changed formula geometry".into(),
        ));
    }
    for (item, other) in primary.items.iter_mut().zip(&alternate.items) {
        let c = item_color(item);
        let math_color = Color {
            foreground: c != item_color(other),
            rgba: [c.r, c.g, c.b, c.a],
        };
        if !math_color
            .rgba
            .iter()
            .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
        {
            return Err(Error::InvalidLayout("Invalid formula color".into()));
        }
        let resolved = resolve_math_color(&math_color, default_ink);
        set_item_color(
            item,
            RaColor::new(resolved[0], resolved[1], resolved[2], resolved[3]),
        );
    }
    Ok(())
}
fn convert_command(command: PathCommand) -> Result<Command, Error> {
    Ok(match command {
        PathCommand::MoveTo { x, y } => {
            finite(&[x, y])?;
            Command::MoveTo { x, y }
        }
        PathCommand::LineTo { x, y } => {
            finite(&[x, y])?;
            Command::LineTo { x, y }
        }
        PathCommand::CubicTo {
            x1,
            y1,
            x2,
            y2,
            x,
            y,
        } => {
            finite(&[x1, y1, x2, y2, x, y])?;
            Command::CubicTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            }
        }
        PathCommand::QuadTo { x1, y1, x, y } => {
            finite(&[x1, y1, x, y])?;
            Command::QuadTo { x1, y1, x, y }
        }
        PathCommand::Close => Command::Close,
    })
}

/// Returns `true` when `(font, char_code)` is not covered by embedded KaTeX
/// math fonts and must be resolved via fallback text fonts (e.g. CJK).
pub(crate) fn is_fallback_glyph(font: &str, char_code: u32) -> bool {
    let id = ratex_font::FontId::parse(font).filter(|id| {
        !matches!(
            id,
            ratex_font::FontId::CjkRegular
                | ratex_font::FontId::CjkFallback
                | ratex_font::FontId::EmojiFallback
        )
    });
    let katex_codepoint = id.map(|id| ratex_font::katex_ttf_glyph_char(id, char_code) as u32);
    let has_katex_glyph = id
        .zip(katex_codepoint)
        .is_some_and(|(id, codepoint)| katex_cmap::contains(id.as_str(), codepoint));
    !has_katex_glyph
}

/// 每式独立捕获 unwind；输入深度另设上限，避免耗尽原生线程栈。
pub fn layout(
    source: &str,
    style: Style,
    metrics: &HashMap<char, GlyphMetrics>,
) -> Result<Scene, Error> {
    layout_with_fontdb(source, style, metrics, crate::shared_fontdb())
}

/// Like [`layout`], resolving reflected fallback text outlines purely from `fontdb`.
pub fn layout_with_fontdb(
    source: &str,
    style: Style,
    metrics: &HashMap<char, GlyphMetrics>,
    fontdb: Arc<resvg::usvg::fontdb::Database>,
) -> Result<Scene, Error> {
    catch_unwind(AssertUnwindSafe(|| {
        layout_inner(source, style, metrics, fontdb)
    }))
    .unwrap_or_else(|panic| {
        let message = panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_else(|| "Formula engine panicked".into());
        Err(Error::Panic(message))
    })
}

pub(crate) fn check_source(source: &str) -> Result<(), Error> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(Error::ResourceLimit(format!(
            "Formula source exceeds {MAX_SOURCE_BYTES} bytes"
        )));
    }
    check_nesting_depth(source)
}

pub fn check_nesting_depth(source: &str) -> Result<(), Error> {
    let bytes = source.as_bytes();
    let mut index = 0usize;
    let mut brace_depth = 0usize;
    let mut env_depth = 0usize;
    let mut delim_depth = 0usize;
    let mut prefix_chain = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'%' {
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            prefix_chain = 0;
            continue;
        }
        if byte == b'\\' {
            index += 1;
            if index >= bytes.len() {
                break;
            }
            if bytes[index].is_ascii_alphabetic() {
                let start = index;
                while index < bytes.len() && bytes[index].is_ascii_alphabetic() {
                    index += 1;
                }
                let cmd = &source[start..index];
                match cmd {
                    "begin" => env_depth += 1,
                    "end" => env_depth = env_depth.saturating_sub(1),
                    "left" => delim_depth += 1,
                    "right" => delim_depth = delim_depth.saturating_sub(1),
                    "sqrt" | "frac" | "dfrac" | "tfrac" | "cfrac" | "binom" | "overline"
                    | "underline" | "widehat" | "widetilde" | "vec" | "dot" | "ddot" | "hat"
                    | "bar" | "tilde" | "text" | "mathbf" | "mathrm" | "mathit" | "mathcal"
                    | "mathbb" | "operatorname" => {
                        prefix_chain += 1;
                    }
                    _ => prefix_chain = 0,
                }
                if brace_depth + env_depth + delim_depth + prefix_chain > 128 {
                    return Err(Error::ResourceLimit(
                        "Formula nesting exceeds 128 levels".into(),
                    ));
                }
                continue;
            }
            index += 1;
            continue;
        }
        if byte == b'{' {
            brace_depth += 1;
            prefix_chain = 0;
        } else if byte == b'}' {
            brace_depth = brace_depth.saturating_sub(1);
            prefix_chain = 0;
        } else if !byte.is_ascii_whitespace() {
            prefix_chain = 0;
        }
        if brace_depth + env_depth + delim_depth + prefix_chain > 128 {
            return Err(Error::ResourceLimit(
                "Formula nesting exceeds 128 levels".into(),
            ));
        }
        index += 1;
    }
    Ok(())
}

fn validate_and_build_fallback(
    metrics: &HashMap<char, GlyphMetrics>,
) -> Result<Arc<HashMap<char, FallbackGlyphMetrics>>, Error> {
    for metric in metrics.values() {
        finite(&[metric.width, metric.height, metric.depth])?;
        if metric.width < 0.0 || metric.height < 0.0 || metric.depth < 0.0 {
            return Err(Error::InvalidLayout("Negative fallback metrics".into()));
        }
    }
    let mut fallback: HashMap<_, _> = metrics
        .iter()
        .map(|(ch, m)| {
            (
                *ch,
                FallbackGlyphMetrics {
                    width: m.width,
                    height: m.height,
                    depth: m.depth,
                },
            )
        })
        .collect();
    // 不绘制的连接符和变体选择符也必须在排版阶段按零宽处理。
    for ch in ['\u{200d}', '\u{fe0e}', '\u{fe0f}'] {
        fallback.insert(
            ch,
            FallbackGlyphMetrics {
                width: 0.0,
                height: 0.0,
                depth: 0.0,
            },
        );
    }
    Ok(Arc::new(fallback))
}

fn layout_inner(
    source: &str,
    style: Style,
    metrics: &HashMap<char, GlyphMetrics>,
    fontdb: Arc<resvg::usvg::fontdb::Database>,
) -> Result<Scene, Error> {
    let fallback = validate_and_build_fallback(metrics)?;
    layout_with_fallback_and_fontdb(source, style, metrics, fallback, fontdb)
}

fn layout_with_fallback_and_fontdb(
    source: &str,
    style: Style,
    metrics: &HashMap<char, GlyphMetrics>,
    fallback: Arc<HashMap<char, FallbackGlyphMetrics>>,
    fontdb: Arc<resvg::usvg::fontdb::Database>,
) -> Result<Scene, Error> {
    check_source(source)?;
    let prepared = katex_ext::preprocess(source)?;
    let ast = ratex_parser::parse(&prepared.source).map_err(|e| {
        if e.message == "Recursion limit exceeded"
            || e.message.starts_with("Too many expansions")
            || is_resource_limit(&e.message)
        {
            Error::ResourceLimit(e.to_string())
        } else {
            Error::Parse(e.to_string())
        }
    })?;
    let options = LayoutOptions::default().with_style(match style {
        Style::Display => MathStyle::Display,
        Style::Text => MathStyle::Text,
    });
    let tree = layout_with_fallback_metrics(&ast, &options, Arc::clone(&fallback));
    validate_layout(&tree).map_err(layout_error)?;
    let mut display = to_display_list(&tree);
    let reflect_anchors = katex_ext::extract_anchors(&mut display, prepared.reflect_boxes.len());
    finite(&[display.width, display.height, display.depth])?;
    if display.width < 0.0 || display.height < 0.0 || display.depth < 0.0 {
        return Err(Error::InvalidLayout("Negative formula dimensions".into()));
    }
    if display.items.len() > MAX_ITEMS {
        return Err(Error::ResourceLimit(
            "Formula exceeds 32768 drawing items".into(),
        ));
    }
    // 默认色不同、显式颜色不变：不用猜颜色值，也不误改用户指定的 black。
    let alternate = layout_with_fallback_metrics(
        &ast,
        &options.with_color(ALT_PROBE_COLOR),
        Arc::clone(&fallback),
    );
    validate_layout(&alternate).map_err(layout_error)?;
    let mut alternate = to_display_list(&alternate);
    let alt_reflect_anchors =
        katex_ext::extract_anchors(&mut alternate, prepared.reflect_boxes.len());
    if display.items.len() != alternate.items.len()
        || reflect_anchors.len() != alt_reflect_anchors.len()
    {
        return Err(Error::InvalidLayout(
            "Color changed formula geometry".into(),
        ));
    }
    let mut items = Vec::with_capacity(display.items.len());
    let mut missing = BTreeSet::new();
    let mut command_count = 0;
    for (item, other) in display.items.into_iter().zip(alternate.items) {
        let c = item_color(&item);
        let color = Color {
            foreground: c != item_color(&other),
            rgba: [c.r, c.g, c.b, c.a],
        };
        if !color
            .rgba
            .iter()
            .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
        {
            return Err(Error::InvalidLayout("Invalid formula color".into()));
        }
        items.push(match item {
            DisplayItem::GlyphPath {
                x,
                y,
                scale,
                font,
                char_code,
                ..
            } => {
                finite(&[x, y, scale])?;
                if scale <= 0.0 {
                    return Err(Error::InvalidLayout("Invalid glyph scale".into()));
                }
                if matches!(char_code, 0x200d | 0xfe0e | 0xfe0f) {
                    continue;
                }
                let id = ratex_font::FontId::parse(&font).filter(|id| {
                    !matches!(
                        id,
                        ratex_font::FontId::CjkRegular
                            | ratex_font::FontId::CjkFallback
                            | ratex_font::FontId::EmojiFallback
                    )
                });
                let ch = char::from_u32(char_code)
                    .ok_or_else(|| Error::InvalidLayout("Invalid glyph codepoint".into()))?;
                let katex_codepoint =
                    id.map(|id| ratex_font::katex_ttf_glyph_char(id, char_code) as u32);
                let has_katex_glyph = id
                    .zip(katex_codepoint)
                    .is_some_and(|(id, codepoint)| katex_cmap::contains(id.as_str(), codepoint));
                let fallback = !has_katex_glyph;
                let codepoint = if fallback {
                    char_code
                } else {
                    katex_codepoint.unwrap()
                };
                if fallback && !metrics.contains_key(&ch) {
                    missing.insert(char_code);
                }
                Item::Glyph {
                    x,
                    y,
                    scale,
                    font,
                    codepoint,
                    fallback,
                    color,
                }
            }
            DisplayItem::Line {
                x,
                y,
                width,
                thickness,
                dashed,
                ..
            } => {
                finite(&[x, y, width, thickness])?;
                if width < 0.0 || thickness < 0.0 {
                    return Err(Error::InvalidLayout("Negative line dimensions".into()));
                }
                Item::Line {
                    x,
                    y,
                    width,
                    thickness,
                    dashed,
                    color,
                }
            }
            DisplayItem::Rect {
                x,
                y,
                width,
                height,
                ..
            } => {
                finite(&[x, y, width, height])?;
                if width < 0.0 || height < 0.0 {
                    return Err(Error::InvalidLayout("Negative rectangle dimensions".into()));
                }
                Item::Rect {
                    x,
                    y,
                    width,
                    height,
                    color,
                }
            }
            DisplayItem::Path {
                x,
                y,
                commands,
                fill,
                ..
            } => {
                finite(&[x, y])?;
                command_count += commands.len();
                if command_count > MAX_COMMANDS {
                    return Err(Error::ResourceLimit(
                        "Formula exceeds 131072 path commands".into(),
                    ));
                }
                Item::Path {
                    x,
                    y,
                    commands: commands
                        .into_iter()
                        .map(convert_command)
                        .collect::<Result<_, _>>()?,
                    fill,
                    color,
                }
            }
        });
    }
    if !reflect_anchors.is_empty() {
        let reflected = katex_ext::build_reflected_scene_items(
            &prepared.reflect_boxes,
            &reflect_anchors,
            &alt_reflect_anchors,
            &options,
            &fallback,
            fontdb,
        )?;
        items.extend(reflected);
    }
    Ok(Scene {
        width: display.width,
        height: display.height,
        depth: display.depth,
        items,
        missing_metrics: missing.into_iter().collect(),
    })
}

/// 宿主度量改变时使场景失效；有界缓存不随打开笔记次数增长。
#[derive(Default)]
pub struct Engine {
    metrics: HashMap<char, GlyphMetrics>,
    fallback: Option<Arc<HashMap<char, FallbackGlyphMetrics>>>,
    cache: VecDeque<(String, u64, Style, Arc<Scene>, usize)>,
    cached_bytes: usize,
}
impl Engine {
    pub fn set_metrics(
        &mut self,
        values: impl IntoIterator<Item = (char, GlyphMetrics)>,
    ) -> Result<(), Error> {
        let values: Vec<_> = values.into_iter().collect();
        for (_, m) in &values {
            finite(&[m.width, m.height, m.depth])?;
            if m.width < 0.0 || m.height < 0.0 || m.depth < 0.0 {
                return Err(Error::InvalidLayout("Negative fallback metrics".into()));
            }
        }
        let mut changed = false;
        for (ch, m) in values {
            if self.metrics.get(&ch) != Some(&m) {
                self.metrics.insert(ch, m);
                changed = true;
            }
        }
        if changed {
            self.fallback = None;
            self.cache.clear();
            self.cached_bytes = 0;
        }
        Ok(())
    }
    pub fn render(&mut self, source: &str, style: Style) -> Result<Arc<Scene>, Error> {
        self.render_with_macro_env(source, 0, style)
    }
    pub fn render_with_fontdb(
        &mut self,
        source: &str,
        style: Style,
        fontdb: Arc<resvg::usvg::fontdb::Database>,
    ) -> Result<Arc<Scene>, Error> {
        self.render_with_macro_env_and_fontdb(source, 0, style, fontdb)
    }
    pub fn render_with_macro_env(
        &mut self,
        source: &str,
        macro_env_hash: u64,
        style: Style,
    ) -> Result<Arc<Scene>, Error> {
        self.render_with_macro_env_and_fontdb(source, macro_env_hash, style, crate::shared_fontdb())
    }
    pub fn render_with_macro_env_and_fontdb(
        &mut self,
        source: &str,
        macro_env_hash: u64,
        style: Style,
        fontdb: Arc<resvg::usvg::fontdb::Database>,
    ) -> Result<Arc<Scene>, Error> {
        let uses_shared = Arc::ptr_eq(&fontdb, &crate::shared_fontdb());
        if uses_shared
            && let Some(index) = self
                .cache
                .iter()
                .position(|(s, env, t, _, _)| s == source && *env == macro_env_hash && *t == style)
        {
            let entry = self.cache.remove(index).unwrap();
            let scene = Arc::clone(&entry.3);
            self.cache.push_back(entry);
            return Ok(scene);
        }
        let fallback = match &self.fallback {
            Some(cached) => Arc::clone(cached),
            None => {
                let built = validate_and_build_fallback(&self.metrics)?;
                self.fallback = Some(Arc::clone(&built));
                built
            }
        };
        let scene = Arc::new(
            catch_unwind(AssertUnwindSafe(|| {
                layout_with_fallback_and_fontdb(source, style, &self.metrics, fallback, fontdb)
            }))
            .unwrap_or_else(|panic| {
                let message = panic
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_else(|| "Formula engine panicked".into());
                Err(Error::Panic(message))
            })?,
        );
        if !uses_shared {
            return Ok(scene);
        }
        let bytes = source.len()
            + scene.items.len() * std::mem::size_of::<Item>()
            + scene.missing_metrics.len() * 4
            + scene
                .items
                .iter()
                .map(|item| match item {
                    Item::Glyph { font, .. } => font.len(),
                    Item::Path { commands, .. } => commands.len() * std::mem::size_of::<Command>(),
                    _ => 0,
                })
                .sum::<usize>();
        if bytes > MAX_CACHE_BYTES {
            return Ok(scene);
        }
        while self.cache.len() >= 128 || self.cached_bytes + bytes > MAX_CACHE_BYTES {
            if let Some((_, _, _, _, old)) = self.cache.pop_front() {
                self.cached_bytes -= old;
            } else {
                break;
            }
        }
        self.cached_bytes += bytes;
        self.cache.push_back((
            source.into(),
            macro_env_hash,
            style,
            Arc::clone(&scene),
            bytes,
        ));
        Ok(scene)
    }
}

#[cfg(test)]
mod error_tests {
    use super::*;

    #[test]
    fn layout_resource_errors_match_engine_messages_exactly() {
        for message in [
            "Layout resource limit exceeded",
            "Macro expansion resource limit exceeded: too many nodes",
        ] {
            assert!(matches!(layout_error(message), Error::ResourceLimit(_)));
        }
        for message in [
            "Invalid color: resource limit",
            "Layout resource limit exceeded in an invalid label",
            "layout resource limit exceeded",
        ] {
            assert!(
                matches!(layout_error(message), Error::InvalidLayout(_)),
                "{message}"
            );
        }
    }

    #[test]
    fn deep_non_brace_latex_nesting_is_rejected_without_stack_overflow() {
        let nested_sqrt = format!("{}x", "\\sqrt ".repeat(140));
        assert!(matches!(
            layout(&nested_sqrt, Style::Display, &HashMap::new()),
            Err(Error::ResourceLimit(_))
        ));
        let nested_begin = format!(
            "{}x{}",
            "\\begin{matrix}".repeat(130),
            "\\end{matrix}".repeat(130)
        );
        assert!(matches!(
            layout(&nested_begin, Style::Display, &HashMap::new()),
            Err(Error::ResourceLimit(_))
        ));
        let sequential = (0..150).map(|_| "\\sqrt{x}").collect::<Vec<_>>().join("+");
        assert!(layout(&sequential, Style::Display, &HashMap::new()).is_ok());
    }

    #[test]
    fn resolve_math_color_distinguishes_foreground_explicit_black_and_alpha() {
        let dark_ink = [0.87, 0.875, 0.835, 0.9];
        let fg = Color {
            foreground: true,
            rgba: [0.0, 0.0, 0.0, 0.5],
        };
        let resolved_fg = resolve_math_color(&fg, dark_ink);
        assert!((resolved_fg[0] - dark_ink[0]).abs() < 1e-6);
        assert!((resolved_fg[1] - dark_ink[1]).abs() < 1e-6);
        assert!((resolved_fg[2] - dark_ink[2]).abs() < 1e-6);
        assert!((resolved_fg[3] - 0.45).abs() < 1e-6);

        let explicit_black = Color {
            foreground: false,
            rgba: [0.0, 0.0, 0.0, 1.0],
        };
        assert_eq!(
            resolve_math_color(&explicit_black, dark_ink),
            [0.0, 0.0, 0.0, 1.0]
        );

        let semi_red = Color {
            foreground: false,
            rgba: [1.0, 0.0, 0.0, 0.5],
        };
        assert_eq!(
            resolve_math_color(&semi_red, dark_ink),
            [1.0, 0.0, 0.0, 0.5]
        );
    }

    #[test]
    fn color_origin_tracks_all_display_items_nested_scopes_mhchem_and_cjk() {
        let empty = HashMap::new();

        // 1. Default formula: Glyph + Line (fraction bar & vinculum) all foreground.
        let nested_rad = layout(r"\sqrt{1+\frac{x}{y}}", Style::Display, &empty).unwrap();
        assert!(
            nested_rad
                .items
                .iter()
                .any(|i| matches!(i, Item::Line { .. }))
        );
        assert!(nested_rad.items.iter().all(|i| match i {
            Item::Glyph { color, .. }
            | Item::Line { color, .. }
            | Item::Rect { color, .. }
            | Item::Path { color, .. } => color.foreground,
        }));

        // 2. Explicit black stays non-foreground and triggers dark-paper low-contrast hint.
        let explicit_black = layout(r"\textcolor{black}{z}", Style::Display, &empty).unwrap();
        assert!(!explicit_black.items.is_empty());
        assert!(explicit_black.items.iter().all(|i| match i {
            Item::Glyph { color, .. } => !color.foreground && color.rgba == [0.0, 0.0, 0.0, 1.0],
            _ => false,
        }));
        assert!(explicit_color_low_contrast_count(&explicit_black, [0x20, 0x26, 0x26], 3.0) > 0);
        assert_eq!(
            explicit_color_low_contrast_count(&explicit_black, [0xF8, 0xF6, 0xF0], 3.0),
            0
        );
        assert_eq!(
            explicit_color_low_contrast_count(&nested_rad, [0x20, 0x26, 0x26], 3.0),
            0
        );

        // 3. Red subexpression + nested blue + default tail.
        let scoped = layout(
            r"a + {\color{red} b + {\color{blue} c} + d} + e",
            Style::Text,
            &empty,
        )
        .unwrap();
        let glyph_color = |ch: char| {
            scoped
                .items
                .iter()
                .find_map(|i| match i {
                    Item::Glyph {
                        codepoint, color, ..
                    } if *codepoint == ch as u32 => Some(color.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing glyph {ch}"))
        };
        assert!(glyph_color('a').foreground);
        assert!(!glyph_color('b').foreground && glyph_color('b').rgba[0] > 0.9);
        assert!(!glyph_color('c').foreground && glyph_color('c').rgba[2] > 0.9);
        assert!(!glyph_color('d').foreground && glyph_color('d').rgba[0] > 0.9);
        assert!(glyph_color('e').foreground);

        // 4. Rect items (\fbox default border vs \fcolorbox explicit border/bg + default inner).
        let fbox = layout(r"\fbox{x}", Style::Display, &empty).unwrap();
        assert!(
            fbox.items
                .iter()
                .any(|i| matches!(i, Item::Rect { color, .. } if color.foreground)),
            "\\fbox border Rect must remain foreground"
        );
        let fcolorbox = layout(r"\fcolorbox{red}{yellow}{x}", Style::Display, &empty).unwrap();
        assert!(
            fcolorbox
                .items
                .iter()
                .any(|i| matches!(i, Item::Rect { color, .. } if !color.foreground && color.rgba[0] > 0.9)),
            "\\fcolorbox border/bg Rect must remain explicit"
        );
        assert!(
            fcolorbox
                .items
                .iter()
                .any(|i| matches!(i, Item::Glyph { codepoint, color, .. } if *codepoint == 'x' as u32 && color.foreground)),
            "\\fcolorbox inner text must remain foreground"
        );

        // 5. Matrix with nested radical, integral, stretchy parens, and explicit black `z`.
        let matrix = layout(
            r"\begin{pmatrix}\frac{a_{i^2}}{\sqrt{1+\frac{x}{y}}} & \int_0^1 x^2\,dx \\ \left(\sum_{k=1}^n k\right) & \textcolor{black}{z}\end{pmatrix}",
            Style::Display,
            &empty,
        )
        .unwrap();
        assert!(
            matrix
                .items
                .iter()
                .any(|i| matches!(i, Item::Path { color, .. } if color.foreground)),
            "matrix stretchy delimiters (Path) must track foreground"
        );
        assert!(
            matrix
                .items
                .iter()
                .any(|i| matches!(i, Item::Line { color, .. } if color.foreground)),
            "matrix fraction/radical rules (Line) must track foreground"
        );
        assert!(
            matrix.items.iter().any(|i| matches!(
                i,
                Item::Glyph { codepoint, color, .. }
                    if *codepoint == 'z' as u32 && !color.foreground && color.rgba == [0.0, 0.0, 0.0, 1.0]
            )),
            "explicit black z inside matrix must remain non-foreground black"
        );

        // 6. mhchem (\ce) default, equilibrium arrows, and explicit color.
        let chem = layout(r"\ce{2H2 + O2 -> 2H2O}", Style::Display, &empty).unwrap();
        assert!(!chem.items.is_empty());
        assert!(chem.items.iter().all(|i| match i {
            Item::Glyph { color, .. }
            | Item::Line { color, .. }
            | Item::Rect { color, .. }
            | Item::Path { color, .. } => color.foreground,
        }));
        let chem_eq = layout(r"\ce{H2O <=> H+ + OH-}", Style::Display, &empty).unwrap();
        assert!(!chem_eq.items.is_empty());
        assert!(chem_eq.items.iter().all(|i| match i {
            Item::Glyph { color, .. }
            | Item::Line { color, .. }
            | Item::Rect { color, .. }
            | Item::Path { color, .. } => color.foreground,
        }));
        let chem_colored =
            layout(r"\textcolor{red}{\ce{CO2}} + \ce{H2O}", Style::Text, &empty).unwrap();
        assert!(chem_colored.items.iter().any(|i| matches!(
            i,
            Item::Glyph { color, .. } if !color.foreground && color.rgba[0] > 0.9
        )));
        assert!(chem_colored.items.iter().any(|i| matches!(
            i,
            Item::Glyph { color, .. } if color.foreground
        )));

        // 7. Chinese fallback text.
        let cjk = layout(r"\text{中文说明}+z", Style::Text, &empty).unwrap();
        assert!(cjk.items.iter().any(|i| matches!(
            i,
            Item::Glyph { fallback: true, codepoint, color, .. }
                if *codepoint == '中' as u32 && color.foreground
        )));

        // 8. Alpha preservation.
        let alpha = layout(r"\textcolor{#ff000080}{x} + y", Style::Text, &empty).unwrap();
        assert!(alpha.items.iter().any(|i| matches!(
            i,
            Item::Glyph { codepoint, color, .. }
                if *codepoint == 'x' as u32 && !color.foreground && (color.rgba[3] - 128.0 / 255.0).abs() < 0.02
        )));
        assert!(alpha.items.iter().any(|i| matches!(
            i,
            Item::Glyph { codepoint, color, .. }
                if *codepoint == 'y' as u32 && color.foreground
        )));

        // 9. Reflected boxes never guess foreground from RGB.
        let refl_default = layout(r"\reflectbox{A}", Style::Display, &empty).unwrap();
        assert!(
            refl_default
                .items
                .iter()
                .any(|i| matches!(i, Item::Path { color, .. } if color.foreground))
        );
        let refl_black = layout(
            r"\mathreflectbox{\textcolor{black}{x}}",
            Style::Display,
            &empty,
        )
        .unwrap();
        assert!(!refl_black.items.is_empty());
        assert!(
            refl_black
                .items
                .iter()
                .all(|i| matches!(i, Item::Path { color, .. } if !color.foreground && color.rgba[0] == 0.0 && color.rgba[1] == 0.0 && color.rgba[2] == 0.0)),
            "explicit black inside \\mathreflectbox must NOT be guessed as foreground"
        );
        let refl_outer_red =
            layout(r"\textcolor{red}{\reflectbox{A}}", Style::Display, &empty).unwrap();
        assert!(
            refl_outer_red
                .items
                .iter()
                .all(|i| matches!(i, Item::Path { color, .. } if !color.foreground && color.rgba[0] > 0.9)),
            "outer \\textcolor{{red}} must propagate into \\reflectbox"
        );
        let refl_mixed = layout(
            r"\mathreflectbox{\textcolor{black}{x} + y}",
            Style::Display,
            &empty,
        )
        .unwrap();
        assert!(
            refl_mixed
                .items
                .iter()
                .any(|i| matches!(i, Item::Path { color, .. } if !color.foreground)),
            "mixed \\mathreflectbox must keep explicit black non-foreground"
        );
        assert!(
            refl_mixed
                .items
                .iter()
                .any(|i| matches!(i, Item::Path { color, .. } if color.foreground)),
            "mixed \\mathreflectbox must keep default tail foreground"
        );
    }

    #[test]
    fn render_with_fontdb_reflectbox_cjk_uses_custom_fontdb_without_system_leak() {
        let wenkai_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/fonts/lxgw-wenkai/LXGWWenKai-Regular.ttf");
        let bytes = std::fs::read(&wenkai_path).expect("read bundled LXGW WenKai");
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_font_data(bytes);
        db.set_sans_serif_family("LXGW WenKai");
        let wenkai_db = Arc::new(db);
        let empty_db = Arc::new(resvg::usvg::fontdb::Database::new());

        let mut engine = Engine::default();
        for expr in [r"\reflectbox{中文}", r"\reflectbox{\text{中文}}"] {
            let scene = engine
                .render_with_fontdb(expr, Style::Display, Arc::clone(&wenkai_db))
                .expect("render reflected CJK with isolated WenKai fontdb");
            assert!(
                scene
                    .items
                    .iter()
                    .any(|item| matches!(item, Item::Path { .. })),
                "{expr} must produce mirrored Path outlines from bundled WenKai"
            );

            let empty_scene = engine
                .render_with_fontdb(expr, Style::Display, Arc::clone(&empty_db))
                .expect("render reflected CJK with empty fontdb");
            assert!(
                empty_scene
                    .items
                    .iter()
                    .all(|item| !matches!(item, Item::Path { .. })),
                "{expr} with empty fontdb must not leak system font outlines"
            );
        }
    }
}
