//! Native 22-type Mermaid diagram facade backed by [`papyrus_diagram`].
//!
//! Provides unified [`RenderStyle`] theming, diagram font-role measurement,
//! 3-layer parse/layout/paint caching, and SVG generation ([`render_svg_with_style`]).

use crate::render_style::RenderStyle;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub use papyrus_diagram::{
    Color, DeterministicMetrics, Diagram, DiagramError, DiagramFontRole, DiagramPalette,
    DiagramTheme, EdgeLine, FontMetrics, HitRegion, LayoutError, LayoutOptions, Marker, Primitive,
    Rect, Scene, SystemFonts, Theme,
};

/// Maximum accepted Mermaid source size in bytes (64 KiB).
const MAX_SOURCE_BYTES: usize = 65_536;
/// Default canvas width (in CSS pixels) used for inline diagram layout.
pub const DEFAULT_WIDTH: f64 = 700.0;
/// Minimum adaptive canvas width (in CSS pixels) for compact containerless flowcharts.
/// Chosen above `272px` so `visible_width = width - outer_margin * 2 >= 240px` (never triggers narrow mode).
pub const MIN_FLOWCHART_WIDTH: f64 = 280.0;
/// Maximum adaptive canvas width (in CSS pixels) for wide multi-branch flowcharts.
pub const MAX_AUTO_WIDTH: f64 = 1800.0;
/// Engine layout version mixed into the layout cache key.
pub const DIAGRAM_ENGINE_VERSION: u32 = 2;
/// Math metrics version mixed into the layout cache key when diagrams embed formulas.
pub const MATH_METRICS_VERSION: u32 = 1;
const MAX_PARSE_CACHE_ENTRIES: usize = 256;
const MAX_LAYOUT_CACHE_ENTRIES: usize = 256;
const MAX_FONT_BUCKETS: usize = 8;

/// Layer-1 parse cache key: source digest + dialect flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DiagramParseKey {
    pub source_sha256: [u8; 32],
    pub dialect_flags: u32,
}

/// Layer-2 layout cache key: includes `palette_hash` because `Scene` embeds
/// resolved colors directly, ensuring different themes never cross-contaminate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DiagramLayoutKey {
    pub parse: DiagramParseKey,
    pub width_bits: u32,
    pub font_hash: [u8; 32],
    pub engine_version: u32,
    pub math_metrics_version: u32,
    pub palette_hash: [u8; 32],
}

/// Cache telemetry for tests and diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiagramCacheStats {
    pub parse_hits: u64,
    pub parse_misses: u64,
    pub layout_hits: u64,
    pub layout_misses: u64,
    pub parse_entries: usize,
    pub layout_entries: usize,
}

static PARSE_HITS: AtomicU64 = AtomicU64::new(0);
static PARSE_MISSES: AtomicU64 = AtomicU64::new(0);
static LAYOUT_HITS: AtomicU64 = AtomicU64::new(0);
static LAYOUT_MISSES: AtomicU64 = AtomicU64::new(0);

/// Return current layer-1/layer-2 diagram cache statistics.
pub fn cache_stats() -> DiagramCacheStats {
    let parse_entries = parse_cache().lock().map(|g| g.len()).unwrap_or(0);
    let layout_entries = layout_cache().lock().map(|g| g.len()).unwrap_or(0);
    DiagramCacheStats {
        parse_hits: PARSE_HITS.load(Ordering::Relaxed),
        parse_misses: PARSE_MISSES.load(Ordering::Relaxed),
        layout_hits: LAYOUT_HITS.load(Ordering::Relaxed),
        layout_misses: LAYOUT_MISSES.load(Ordering::Relaxed),
        parse_entries,
        layout_entries,
    }
}

fn parse_cache() -> &'static Mutex<HashMap<DiagramParseKey, Arc<Diagram>>> {
    static CACHE: OnceLock<Mutex<HashMap<DiagramParseKey, Arc<Diagram>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn layout_cache() -> &'static Mutex<HashMap<DiagramLayoutKey, Arc<Scene>>> {
    static CACHE: OnceLock<Mutex<HashMap<DiagramLayoutKey, Arc<Scene>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn normalize_f64(v: f64) -> f64 {
    if !v.is_finite() || v == 0.0 { 0.0 } else { v }
}

fn source_parse_key(trimmed: &str, dialect_flags: u32) -> DiagramParseKey {
    let source_sha256: [u8; 32] = Sha256::digest(trimmed.as_bytes()).into();
    DiagramParseKey {
        source_sha256,
        dialect_flags,
    }
}

fn cached_parse(trimmed: &str, dialect_flags: u32) -> Option<(DiagramParseKey, Arc<Diagram>)> {
    let key = source_parse_key(trimmed, dialect_flags);
    if let Ok(guard) = parse_cache().lock()
        && let Some(hit) = guard.get(&key)
    {
        PARSE_HITS.fetch_add(1, Ordering::Relaxed);
        return Some((key, hit.clone()));
    }
    PARSE_MISSES.fetch_add(1, Ordering::Relaxed);
    let parsed = Arc::new(papyrus_diagram::parse_diagram(trimmed).ok()?);
    if let Ok(mut guard) = parse_cache().lock() {
        if guard.len() >= MAX_PARSE_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(key, parsed.clone());
    }
    Some((key, parsed))
}

fn cached_layout_for_style(
    parse_key: DiagramParseKey,
    parsed: &Diagram,
    width: f64,
    style: &RenderStyle,
    math_metrics_version: u32,
) -> Option<Arc<Scene>> {
    let key = DiagramLayoutKey {
        parse: parse_key,
        width_bits: (normalize_f64(width) as f32).to_bits(),
        font_hash: style.font_hash,
        engine_version: DIAGRAM_ENGINE_VERSION,
        math_metrics_version,
        palette_hash: style.palette_hash,
    };
    if let Ok(guard) = layout_cache().lock()
        && let Some(hit) = guard.get(&key)
    {
        LAYOUT_HITS.fetch_add(1, Ordering::Relaxed);
        return Some(hit.clone());
    }
    LAYOUT_MISSES.fetch_add(1, Ordering::Relaxed);
    let options = LayoutOptions {
        width,
        theme: if style.dark {
            Theme::Dark
        } else {
            Theme::Light
        },
        palette: Some(style.palette),
        ..Default::default()
    };
    let scene = Arc::new(layout_with_font_spec(parsed, &options, &style.font)?);
    if let Ok(mut guard) = layout_cache().lock() {
        if guard.len() >= MAX_LAYOUT_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(key, scene.clone());
    }
    Some(scene)
}

/// Laid-out Mermaid diagram with canvas dimensions and vector primitives.
#[derive(Debug, Clone, PartialEq)]
pub struct LaidOutDiagram {
    pub width: f32,
    pub height: f32,
    pub items: Vec<Primitive>,
    pub scene: Scene,
}

fn shared_fonts() -> &'static Mutex<Option<SystemFonts>> {
    static FONTS: OnceLock<Mutex<Option<SystemFonts>>> = OnceLock::new();
    FONTS.get_or_init(|| Mutex::new(SystemFonts::new().ok()))
}

fn role_fonts_cache() -> &'static Mutex<HashMap<[u8; 32], SystemFonts>> {
    static CACHE: OnceLock<Mutex<HashMap<[u8; 32], SystemFonts>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn with_font_spec<R>(
    spec: &crate::render_style::DiagramFontSpec,
    f: impl FnOnce(&mut dyn FontMetrics) -> R,
) -> R {
    let uses_custom_role = !spec.primary_family.is_empty()
        || !spec.fallbacks.is_empty()
        || !spec.extra_fonts.is_empty()
        || spec.weight >= 100;
    if uses_custom_role {
        let key = spec.hash();
        if let Ok(mut guard) = role_fonts_cache().lock() {
            if !guard.contains_key(&key)
                && let Ok(fonts) = SystemFonts::from_role(&spec.to_diagram_role())
            {
                if guard.len() >= MAX_FONT_BUCKETS {
                    guard.clear();
                }
                guard.insert(key, fonts);
            }
            if let Some(fonts) = guard.get_mut(&key) {
                return f(fonts);
            }
        }
    }
    if let Ok(mut guard) = shared_fonts().lock()
        && let Some(fonts) = guard.as_mut()
    {
        return f(fonts);
    }
    let mut fallback = DeterministicMetrics;
    f(&mut fallback)
}

/// Measure a single line using the same cached OpenType font role as native
/// `papyrus-diagram` layout (reused by Merman's host line measurer).
pub(crate) fn measure_line_with_spec(
    spec: &crate::render_style::DiagramFontSpec,
    text: &str,
    size_px: f64,
    weight: u16,
) -> papyrus_diagram::Measurement {
    with_font_spec(spec, |fonts| fonts.measure(text, size_px, weight))
}

fn layout_with_font_spec(
    parsed: &Diagram,
    options: &LayoutOptions,
    spec: &crate::render_style::DiagramFontSpec,
) -> Option<Scene> {
    let uses_custom_role = !spec.primary_family.is_empty()
        || !spec.fallbacks.is_empty()
        || !spec.extra_fonts.is_empty()
        || spec.weight >= 100;
    if uses_custom_role {
        let key = spec.hash();
        if let Ok(mut guard) = role_fonts_cache().lock() {
            if !guard.contains_key(&key)
                && let Ok(fonts) = SystemFonts::from_role(&spec.to_diagram_role())
            {
                if guard.len() >= MAX_FONT_BUCKETS {
                    guard.clear();
                }
                guard.insert(key, fonts);
            }
            if let Some(fonts) = guard.get_mut(&key) {
                return papyrus_diagram::layout_diagram(parsed, options, fonts).ok();
            }
        }
    }
    if let Ok(mut guard) = shared_fonts().lock()
        && let Some(fonts) = guard.as_mut()
    {
        return papyrus_diagram::layout_diagram(parsed, options, fonts).ok();
    }
    let mut fallback = DeterministicMetrics;
    papyrus_diagram::layout_diagram(parsed, options, &mut fallback).ok()
}

/// Parse and lay out `source` with the given canvas width and unified [`RenderStyle`].
pub fn layout_scene_with_style(source: &str, width: f64, style: &RenderStyle) -> Option<Scene> {
    let trimmed = source.trim().trim_start_matches('\u{feff}').trim_start();
    if trimmed.is_empty() || trimmed.len() > MAX_SOURCE_BYTES {
        return None;
    }
    let (parse_key, parsed) = cached_parse(trimmed, 0)?;
    let math_ver = if trimmed.contains("$$") {
        MATH_METRICS_VERSION
    } else {
        0
    };
    cached_layout_for_style(parse_key, &parsed, width, style, math_ver)
        .map(|scene| (*scene).clone())
}

/// Parse and lay out `source` with the given canvas width and color theme.
pub fn layout_scene(source: &str, width: f64, theme: Theme) -> Option<Scene> {
    let style = RenderStyle::fallback(theme == Theme::Dark);
    layout_scene_with_style(source, width, &style)
}

/// Parse and lay out `source` at an adaptive canvas width using a unified [`RenderStyle`].
pub fn layout_scene_auto_with_style(source: &str, style: &RenderStyle) -> Option<Scene> {
    let trimmed = source.trim().trim_start_matches('\u{feff}').trim_start();
    if trimmed.is_empty() || trimmed.len() > MAX_SOURCE_BYTES {
        return None;
    }
    let (parse_key, parsed) = cached_parse(trimmed, 0)?;
    let min_width = match parsed.as_ref() {
        Diagram::Graph(graph) if graph.containers.is_empty() => MIN_FLOWCHART_WIDTH,
        _ => DEFAULT_WIDTH,
    };
    let width = with_font_spec(&style.font, |fonts| {
        match parsed.as_ref() {
            Diagram::Graph(_) => {
                // `natural_width` takes `&mut impl FontMetrics`, so match directly.
                let mut probe = NaturalWidthProbe(fonts);
                papyrus_diagram::natural_width(&parsed, min_width, MAX_AUTO_WIDTH, &mut probe)
            }
            _ => min_width,
        }
    });
    let math_ver = if trimmed.contains("$$") {
        MATH_METRICS_VERSION
    } else {
        0
    };
    cached_layout_for_style(parse_key, &parsed, width, style, math_ver)
        .map(|scene| (*scene).clone())
}

struct NaturalWidthProbe<'a>(&'a mut dyn FontMetrics);

impl FontMetrics for NaturalWidthProbe<'_> {
    fn measure(&mut self, text: &str, size: f64, weight: u16) -> papyrus_diagram::Measurement {
        self.0.measure(text, size, weight)
    }
    fn measure_code(&mut self, text: &str, size: f64) -> papyrus_diagram::Measurement {
        self.0.measure_code(text, size)
    }
    fn used_fonts(&self) -> Vec<papyrus_diagram::FontInfo> {
        self.0.used_fonts()
    }
    fn reference_fonts_available(&self) -> bool {
        self.0.reference_fonts_available()
    }
}

/// Parse and lay out `source` at an adaptive canvas width so compact flowcharts avoid
/// excessive dead margins and wide DAG flowcharts spread naturally instead of collapsing.
pub fn layout_scene_auto(source: &str, theme: Theme) -> Option<Scene> {
    let style = RenderStyle::fallback(theme == Theme::Dark);
    layout_scene_auto_with_style(source, &style)
}

/// Lay out `source` at an adaptive width in light theme.
pub fn layout(source: &str) -> Option<LaidOutDiagram> {
    layout_with_theme(source, Theme::Light)
}

/// Lay out `source` at an adaptive width using the unified [`RenderStyle`].
pub fn layout_with_style(source: &str, style: &RenderStyle) -> Option<LaidOutDiagram> {
    let scene = layout_scene_auto_with_style(source, style)?;
    if scene.primitives.is_empty() {
        return None;
    }
    Some(LaidOutDiagram {
        width: scene.width as f32,
        height: scene.height as f32,
        items: scene.primitives.clone(),
        scene,
    })
}

/// Lay out `source` at an adaptive width using the requested color [`Theme`].
pub fn layout_with_theme(source: &str, theme: Theme) -> Option<LaidOutDiagram> {
    let style = RenderStyle::fallback(theme == Theme::Dark);
    layout_with_style(source, &style)
}

/// Measure a single non-KaTeX character (e.g. CJK) in `em` units using the shared
/// system font metrics database, for RaTeX fallback glyph layout.
pub fn measure_fallback_glyph_em(ch: char) -> Option<crate::math::GlyphMetrics> {
    let mut buf = [0u8; 4];
    let text = ch.encode_utf8(&mut buf);
    let mut guard = shared_fonts().lock().ok()?;
    let fonts = guard.as_mut()?;
    let m = fonts.measure(text, 1.0, 400);
    if !m.width.is_finite() || !m.ascent.is_finite() || !m.descent.is_finite() || m.width <= 0.0 {
        return None;
    }
    Some(crate::math::GlyphMetrics {
        width: m.width,
        height: m.ascent.max(0.0),
        depth: m.descent.max(0.0),
    })
}

/// Measure a single non-KaTeX character (e.g. CJK) in `em` units purely from the
/// supplied `fontdb` without consulting global system fonts. Returns `None` when
/// `fontdb` has no face containing `ch`.
pub(crate) fn measure_fallback_glyph_em_with_fontdb(
    ch: char,
    fontdb: &resvg::usvg::fontdb::Database,
    families: &[String],
    weight: u16,
) -> Option<crate::math::GlyphMetrics> {
    use resvg::usvg::fontdb;

    let measure_face = |id: fontdb::ID| -> Option<crate::math::GlyphMetrics> {
        fontdb
            .with_face_data(id, |data, index| {
                let face = ttf_parser::Face::parse(data, index).ok()?;
                let gid = face.glyph_index(ch)?;
                if gid.0 == 0 {
                    return None;
                }
                let upm = f64::from(face.units_per_em());
                if !upm.is_finite() || upm <= 0.0 {
                    return None;
                }
                let hor_advance = face.glyph_hor_advance(gid)?;
                let width = f64::from(hor_advance) / upm;
                let (height, depth) = if let Some(bb) = face.glyph_bounding_box(gid) {
                    (
                        (f64::from(bb.y_max) / upm).max(0.0),
                        (-f64::from(bb.y_min) / upm).max(0.0),
                    )
                } else {
                    (
                        (f64::from(face.ascender()) / upm).max(0.0),
                        (-f64::from(face.descender()) / upm).max(0.0),
                    )
                };
                if !width.is_finite() || !height.is_finite() || !depth.is_finite() || width <= 0.0 {
                    return None;
                }
                Some(crate::math::GlyphMetrics {
                    width,
                    height,
                    depth,
                })
            })
            .flatten()
    };

    let req_weight = fontdb::Weight(if weight >= 100 { weight } else { 400 });
    let mut tried: Vec<fontdb::ID> = Vec::new();
    for fam in families {
        let trimmed = fam.trim();
        if trimmed.is_empty() {
            continue;
        }
        let query = fontdb::Query {
            families: &[fontdb::Family::Name(trimmed)],
            weight: req_weight,
            ..Default::default()
        };
        if let Some(id) = fontdb.query(&query)
            && !tried.contains(&id)
        {
            tried.push(id);
            if let Some(metrics) = measure_face(id) {
                return Some(metrics);
            }
        }
    }

    let mut remaining: Vec<(u16, fontdb::ID)> = fontdb
        .faces()
        .filter(|face| !tried.contains(&face.id))
        .map(|face| (face.weight.0.abs_diff(req_weight.0), face.id))
        .collect();
    remaining.sort_by_key(|(diff, _)| *diff);
    for (_, id) in remaining {
        if let Some(metrics) = measure_face(id) {
            return Some(metrics);
        }
    }
    None
}

/// Parse, lay out at adaptive natural width with [`RenderStyle`], and render to static SVG.
pub fn render_svg_auto_with_style(source: &str, style: &RenderStyle) -> Option<String> {
    let scene = layout_scene_auto_with_style(source, style)?;
    if !scene.width.is_finite()
        || !scene.height.is_finite()
        || scene.width <= 0.0
        || scene.height <= 0.0
        || scene.width > 4096.0
        || scene.height > 4096.0
    {
        return None;
    }
    Some(scene.to_svg())
}

/// Parse, lay out at adaptive natural width, and render `source` to static SVG.
pub fn render_svg_auto(source: &str, theme: Theme) -> Option<String> {
    let style = RenderStyle::fallback(theme == Theme::Dark);
    render_svg_auto_with_style(source, &style)
}

/// Parse, lay out with [`RenderStyle`], and render `source` directly to static SVG.
pub fn render_svg_with_style(source: &str, width: f64, style: &RenderStyle) -> Option<String> {
    let scene = layout_scene_with_style(source, width, style)?;
    if !scene.width.is_finite()
        || !scene.height.is_finite()
        || scene.width <= 0.0
        || scene.height <= 0.0
        || scene.width > 4096.0
        || scene.height > 4096.0
    {
        return None;
    }
    Some(scene.to_svg())
}

/// Parse, lay out, and render `source` directly to static SVG using `papyrus-diagram`.
pub fn render_svg(source: &str, width: f64, theme: Theme) -> Option<String> {
    let style = RenderStyle::fallback(theme == Theme::Dark);
    render_svg_with_style(source, width, &style)
}

struct EmbeddedMath {
    token: String,
    expr: String,
    width_em: f64,
    height_em: f64,
    depth_em: f64,
}

/// Extract `$$...$$` spans from a Mermaid diagram, lay out the diagram via
/// `papyrus-diagram` using width-matched ASCII tokens and [`RenderStyle`], and
/// splice pure vector RaTeX SVG paths directly into the emitted SVG.
pub fn render_svg_with_math_and_style(
    source: &str,
    width: f64,
    style: &RenderStyle,
) -> Option<String> {
    if !source.contains("$$") {
        return render_svg_with_style(source, width, style);
    }
    let mut substituted = String::with_capacity(source.len());
    let mut embeds: Vec<EmbeddedMath> = Vec::new();
    let mut rest = source;
    while let Some(open) = rest.find("$$") {
        substituted.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("$$") else {
            substituted.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let expr = after_open[..close].trim();
        if embeds.len() < 64
            && !expr.is_empty()
            && let Some((w_em, h_em, d_em)) = measure_ratex_em(expr)
        {
            let idx = embeds.len();
            // Reserve horizontal box width matching RaTeX's em advance (approx 0.56 em/ASCII char).
            let target_chars = ((w_em / 0.56).ceil() as usize).clamp(4, 48);
            let prefix = format!("PMATH{idx}Q");
            let mut token = prefix.clone();
            while token.len() < target_chars {
                token.push('x');
            }
            substituted.push_str(&token);
            embeds.push(EmbeddedMath {
                token,
                expr: expr.to_owned(),
                width_em: w_em,
                height_em: h_em,
                depth_em: d_em,
            });
        } else {
            substituted.push_str(&rest[open..open + 2 + close + 2]);
        }
        rest = &after_open[close + 2..];
    }
    substituted.push_str(rest);

    if embeds.is_empty() {
        return render_svg_with_style(source, width, style);
    }
    let scene = layout_scene_with_style(&substituted, width, style)?;
    if !scene.width.is_finite()
        || !scene.height.is_finite()
        || scene.width <= 0.0
        || scene.height <= 0.0
        || scene.width > 4096.0
        || scene.height > 4096.0
    {
        return None;
    }

    let raw_svg = scene.to_svg();
    let text_spans: Vec<&papyrus_diagram::TextSpan> = scene
        .primitives
        .iter()
        .filter_map(|p| match p {
            Primitive::Text(span) if span.width > 0.0 => Some(span),
            _ => None,
        })
        .collect();

    let mut out = String::with_capacity(raw_svg.len() + embeds.len() * 1024);
    let mut span_idx = 0usize;
    for line in raw_svg.lines() {
        if line.starts_with("<text ") && line.ends_with("</text>") {
            let span = text_spans.get(span_idx).copied();
            span_idx += 1;
            if let Some(span) = span
                && let Some(replaced) = replace_math_tokens_in_text_line(span, &embeds)
            {
                out.push_str(&replaced);
                out.push('\n');
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    Some(out)
}

/// Extract `$$...$$` spans from a Mermaid diagram, lay out using `papyrus-diagram`,
/// and splice pure vector RaTeX SVG paths directly into the emitted SVG.
pub fn render_svg_with_math(source: &str, width: f64, theme: Theme) -> Option<String> {
    let style = RenderStyle::fallback(theme == Theme::Dark);
    render_svg_with_math_and_style(source, width, &style)
}

fn measure_ratex_em(expr: &str) -> Option<(f64, f64, f64)> {
    crate::math::check_source(expr).ok()?;
    let prepared = crate::math::katex_ext::preprocess(expr).ok()?;
    let nodes = ratex_parser::parse(&prepared.source).ok()?;
    let options = ratex_layout::LayoutOptions {
        style: ratex_types::MathStyle::Text,
        ..Default::default()
    };
    let root = ratex_layout::layout(&nodes, &options);
    ratex_layout::validate_layout(&root).ok()?;
    let mut list = ratex_layout::to_display_list(&root);
    let _ = crate::math::katex_ext::extract_anchors(&mut list, prepared.reflect_boxes.len());
    if (list.items.is_empty() && prepared.reflect_boxes.is_empty())
        || list.items.len() > 8192
        || !list.width.is_finite()
        || !list.height.is_finite()
        || !list.depth.is_finite()
        || list.width <= 0.0
        || (list.height + list.depth) <= 0.0
    {
        return None;
    }
    Some((list.width, list.height, list.depth))
}

fn ratex_inline_svg_body(expr: &str, color: Color) -> Option<(f64, f64, String)> {
    let default_ink = [
        color.r.clamp(0.0, 1.0) as f32,
        color.g.clamp(0.0, 1.0) as f32,
        color.b.clamp(0.0, 1.0) as f32,
        color.a.clamp(0.0, 1.0) as f32,
    ];
    let svg = crate::rich::math_svg_inline_rgba(expr, default_ink)?;
    let start_body = svg.find('>')? + 1;
    let end_body = svg.rfind("</svg>")?;
    let vb_marker = "viewBox=\"0 0 ";
    let vb_start = svg.find(vb_marker)? + vb_marker.len();
    let vb_end = svg[vb_start..].find('"')? + vb_start;
    let mut dims = svg[vb_start..vb_end].split_whitespace();
    let vb_w: f64 = dims.next()?.parse().ok()?;
    let vb_h: f64 = dims.next()?.parse().ok()?;
    if !(vb_w > 0.0 && vb_h > 0.0 && vb_w.is_finite() && vb_h.is_finite()) {
        return None;
    }
    Some((vb_w, vb_h, svg[start_body..end_body].to_owned()))
}

fn escape_svg_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn replace_math_tokens_in_text_line(
    span: &papyrus_diagram::TextSpan,
    embeds: &[EmbeddedMath],
) -> Option<String> {
    // Check whether this span contains any placeholder token.
    let mut matches: Vec<(usize, usize, &EmbeddedMath)> = Vec::new();
    for embed in embeds {
        let mut offset = 0usize;
        while let Some(rel) = span.text[offset..].find(&embed.token) {
            let start = offset + rel;
            let end = start + embed.token.len();
            matches.push((start, end, embed));
            offset = end;
        }
    }
    if matches.is_empty() {
        return None;
    }
    matches.sort_by_key(|m| m.0);

    let total_chars = span.text.chars().count().max(1) as f64;
    let fill = format!(
        "#{:02x}{:02x}{:02x}",
        (span.color.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (span.color.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (span.color.b.clamp(0.0, 1.0) * 255.0).round() as u8,
    );
    let mut out = String::new();
    let mut cursor = 0usize;

    for (start, end, embed) in matches {
        if start < cursor {
            continue;
        }
        if start > cursor {
            let prefix = &span.text[cursor..start];
            let frac_x = span.text[..cursor].chars().count() as f64 / total_chars;
            let px = span.baseline.x + span.width * frac_x;
            out.push_str(&format!(
                "<text x=\"{px:.3}\" y=\"{:.3}\" font-family=\"{}\" font-size=\"{:.3}\" font-weight=\"{}\" fill=\"{fill}\" xml:space=\"preserve\">{}</text>",
                span.baseline.y,
                escape_svg_text(&span.font_family),
                span.font_size,
                span.font_weight,
                escape_svg_text(prefix)
            ));
        }
        if let Some((vb_w, vb_h, body)) = ratex_inline_svg_body(&embed.expr, span.color) {
            let frac_start = span.text[..start].chars().count() as f64 / total_chars;
            let frac_len = span.text[start..end].chars().count() as f64 / total_chars;
            let slot_x = span.baseline.x + span.width * frac_start;
            let slot_w = (span.width * frac_len).max(span.font_size);
            let target_h = (embed.height_em + embed.depth_em) * span.font_size;
            let target_w = embed.width_em * span.font_size;
            let scale = (target_h / vb_h)
                .min(slot_w / vb_w)
                .min((span.font_size * 1.9) / vb_h)
                .max(0.05);
            let draw_w = vb_w * scale;
            let draw_h = vb_h * scale;
            let draw_x = slot_x + ((slot_w - draw_w) * 0.5).max(0.0);
            let center_y = span.baseline.y - span.font_size * 0.34;
            let draw_y = center_y - draw_h * 0.5;
            let _ = target_w;
            out.push_str(&format!(
                "<g transform=\"translate({draw_x:.3} {draw_y:.3}) scale({scale:.6})\">{body}</g>"
            ));
        }
        cursor = end;
    }

    if cursor < span.text.len() {
        let suffix = &span.text[cursor..];
        let frac_x = span.text[..cursor].chars().count() as f64 / total_chars;
        let px = span.baseline.x + span.width * frac_x;
        out.push_str(&format!(
            "<text x=\"{px:.3}\" y=\"{:.3}\" font-family=\"{}\" font-size=\"{:.3}\" font-weight=\"{}\" fill=\"{fill}\" xml:space=\"preserve\">{}</text>",
            span.baseline.y,
            escape_svg_text(&span.font_family),
            span.font_size,
            span.font_weight,
            escape_svg_text(suffix)
        ));
    }

    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_all_core_and_extended_mermaid_types() {
        for sample in [
            "flowchart TB\nA[输入] --> B[输出]",
            "sequenceDiagram\nA->>B: ping\nB-->>A: pong",
            "classDiagram\nAnimal <|-- Dog",
            "stateDiagram-v2\n[*] --> Ready\nReady --> [*]",
            "erDiagram\nUSER ||--o{ ORDER : places",
            "pie showData\n\"A\" : 3\n\"B\" : 7",
            "mindmap\n  root((Papyrus))\n    Edit\n    Export",
            "timeline\n2025 : Alpha\n2026 : Release",
            "kanban\n  todo[Todo]\n    t1[Write]",
            "packet-beta\n0-7: \"Type\"\n8-31: \"Payload\"",
        ] {
            let laid_out = layout(sample).unwrap_or_else(|| panic!("layout failed: {sample}"));
            assert!(laid_out.width > 0.0 && laid_out.height > 0.0);
            assert!(!laid_out.items.is_empty());
            let svg = render_svg(sample, DEFAULT_WIDTH, Theme::Light)
                .unwrap_or_else(|| panic!("svg failed: {sample}"));
            assert!(svg.contains("<svg"));
        }
    }

    #[test]
    fn rejects_empty_oversized_and_unsupported() {
        assert!(layout("").is_none());
        assert!(layout(&"A\n".repeat(40_000)).is_none());
        assert!(layout("zenuml\nA->B.call()").is_none());
    }

    #[test]
    fn measure_fallback_glyph_em_with_fontdb_is_isolated_from_system_fonts() {
        let empty = resvg::usvg::fontdb::Database::new();
        assert!(
            measure_fallback_glyph_em_with_fontdb('中', &empty, &["LXGW WenKai".to_owned()], 400)
                .is_none(),
            "empty fontdb must never leak system font metrics"
        );

        let wenkai_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/fonts/lxgw-wenkai/LXGWWenKai-Regular.ttf");
        let bytes = std::fs::read(&wenkai_path).expect("read bundled LXGW WenKai");
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_font_data(bytes.clone());

        let m = measure_fallback_glyph_em_with_fontdb('中', &db, &["LXGW WenKai".to_owned()], 400)
            .expect("bundled WenKai must measure CJK glyph");
        let face = ttf_parser::Face::parse(&bytes, 0).expect("parse WenKai");
        let gid = face.glyph_index('中').expect("glyph index");
        let upm = f64::from(face.units_per_em());
        let expected_w = f64::from(face.glyph_hor_advance(gid).expect("advance")) / upm;
        assert!((m.width - expected_w).abs() < 1e-6);
        assert!(m.height > 0.0 && m.height < 2.0);
        assert!(m.depth >= 0.0 && m.depth < 1.0);
    }
}
