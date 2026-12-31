//! Static rich content shared by live preview and the built-in exporters.
//! Only pixels leave this module. Generated SVG never reaches an HTML sink.
use image::RgbaImage;
use ratex_layout::FallbackGlyphMetrics;
use ratex_svg::{SvgColorSyntax, SvgOptions, render_to_svg_with_color_syntax};
use ratex_types::{Color, MathStyle};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

mod mermaid;

type FallbackMetricsKey = ([u8; 32], u64, char);

static FALLBACK_METRICS_HITS: AtomicU64 = AtomicU64::new(0);
static FALLBACK_METRICS_MISSES: AtomicU64 = AtomicU64::new(0);

fn fallback_metrics_cache() -> &'static Mutex<HashMap<FallbackMetricsKey, FallbackGlyphMetrics>> {
    static CACHE: OnceLock<Mutex<HashMap<FallbackMetricsKey, FallbackGlyphMetrics>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Return `(hits, misses)` telemetry for the context-keyed RaTeX fallback glyph
/// measurement cache.
pub fn math_fallback_cache_stats() -> (u64, u64) {
    (
        FALLBACK_METRICS_HITS.load(Ordering::Relaxed),
        FALLBACK_METRICS_MISSES.load(Ordering::Relaxed),
    )
}

fn fallback_metrics_for(source: &str) -> Option<Arc<HashMap<char, FallbackGlyphMetrics>>> {
    if source.is_ascii() {
        return None;
    }
    let cache = fallback_metrics_cache();
    let mut map = HashMap::new();
    for ch in source.chars() {
        if ch.is_ascii() || map.contains_key(&ch) {
            continue;
        }
        if matches!(ch, '\u{200d}' | '\u{fe0e}' | '\u{fe0f}') {
            map.insert(
                ch,
                FallbackGlyphMetrics {
                    width: 0.0,
                    height: 0.0,
                    depth: 0.0,
                },
            );
            continue;
        }
        let key = ([0u8; 32], u64::MAX, ch);
        let cached = cache.lock().ok().and_then(|g| g.get(&key).copied());
        let metrics = if let Some(hit) = cached {
            FALLBACK_METRICS_HITS.fetch_add(1, Ordering::Relaxed);
            Some(hit)
        } else {
            FALLBACK_METRICS_MISSES.fetch_add(1, Ordering::Relaxed);
            crate::diagram::measure_fallback_glyph_em(ch).map(|m| {
                let fb = FallbackGlyphMetrics {
                    width: m.width,
                    height: m.height,
                    depth: m.depth,
                };
                if let Ok(mut guard) = cache.lock() {
                    if guard.len() >= 4096 {
                        guard.clear();
                    }
                    guard.insert(key, fb);
                }
                fb
            })
        };
        if let Some(fb) = metrics {
            map.insert(ch, fb);
        }
    }
    (!map.is_empty()).then(|| Arc::new(map))
}

fn fallback_metrics_for_context(
    source: &str,
    font_hash: [u8; 32],
    font_generation: u64,
    fontdb: &resvg::usvg::fontdb::Database,
    families: &[String],
    weight: u16,
) -> Option<Arc<HashMap<char, FallbackGlyphMetrics>>> {
    if source.is_ascii() {
        return None;
    }
    let cache = fallback_metrics_cache();
    let mut map = HashMap::new();
    for ch in source.chars() {
        if ch.is_ascii() || map.contains_key(&ch) {
            continue;
        }
        if matches!(ch, '\u{200d}' | '\u{fe0e}' | '\u{fe0f}') {
            map.insert(
                ch,
                FallbackGlyphMetrics {
                    width: 0.0,
                    height: 0.0,
                    depth: 0.0,
                },
            );
            continue;
        }
        let key = (font_hash, font_generation, ch);
        let cached = cache.lock().ok().and_then(|g| g.get(&key).copied());
        let metrics = if let Some(hit) = cached {
            FALLBACK_METRICS_HITS.fetch_add(1, Ordering::Relaxed);
            Some(hit)
        } else {
            FALLBACK_METRICS_MISSES.fetch_add(1, Ordering::Relaxed);
            crate::diagram::measure_fallback_glyph_em_with_fontdb(ch, fontdb, families, weight).map(
                |m| {
                    let fb = FallbackGlyphMetrics {
                        width: m.width,
                        height: m.height,
                        depth: m.depth,
                    };
                    if let Ok(mut guard) = cache.lock() {
                        if guard.len() >= 4096 {
                            guard.clear();
                        }
                        guard.insert(key, fb);
                    }
                    fb
                },
            )
        };
        if let Some(fb) = metrics {
            map.insert(ch, fb);
        }
    }
    (!map.is_empty()).then(|| Arc::new(map))
}

fn svg_font_family_stack(default_family: &str, fallbacks: &[String]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut push_unique = |name: &str| {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return;
        }
        if parts.iter().any(|p| p.eq_ignore_ascii_case(trimmed)) {
            return;
        }
        parts.push(trimmed.to_owned());
    };
    push_unique(default_family);
    for fb in fallbacks {
        push_unique(fb);
    }
    let mut out = String::new();
    for (idx, name) in parts.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        let is_generic = matches!(
            name.to_ascii_lowercase().as_str(),
            "serif" | "sans-serif" | "monospace" | "cursive" | "fantasy" | "system-ui"
        );
        if is_generic {
            out.push_str(name);
        } else {
            out.push('\'');
            out.push_str(&name.replace('\'', ""));
            out.push('\'');
        }
    }
    if !parts.iter().any(|p| p.eq_ignore_ascii_case("sans-serif")) {
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str("sans-serif");
    }
    out
}

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
pub enum Kind {
    Inline,
    Display,
    Mermaid,
    Svg,
    InlineSvg,
}

impl Kind {
    pub(crate) fn export_scale(self) -> f32 {
        match self {
            Self::Svg => 1.0,
            Self::InlineSvg | Self::Mermaid => 0.5,
            Self::Inline | Self::Display => 0.375,
        }
    }
}

/// Cheap syntax-only standalone `<svg>...</svg>` check without a size cap.
pub fn has_standalone_svg_wrapper(source: &str) -> bool {
    let trimmed = source.trim();
    let bytes = trimmed.as_bytes();
    bytes.len() >= 10
        && bytes[..4].eq_ignore_ascii_case(b"<svg")
        && matches!(bytes[4], b' ' | b'\r' | b'\n' | b'\t' | b'>' | b'/')
        && bytes[bytes.len() - 6..].eq_ignore_ascii_case(b"</svg>")
}

/// Cheap block recognition only. The vector parser validates the entire XML
/// document before rendering. Never insert this source as trusted HTML.
pub fn is_standalone_svg(source: &str) -> bool {
    source.trim().len() <= 65_536 && has_standalone_svg_wrapper(source)
}

/// Collects a bounded inline `<svg>...</svg>` snippet from a peekable
/// `pulldown_cmark` event stream starting with the opening `<svg...` event.
/// Returns `(collected_source, is_closed)`.
pub(crate) fn collect_inline_svg<'a, I>(
    first: &str,
    events: &mut std::iter::Peekable<I>,
) -> (String, bool)
where
    I: Iterator<Item = pulldown_cmark::Event<'a>>,
{
    use pulldown_cmark::Event;

    const MAX_INLINE_SVG_BYTES: usize = 65_536;

    let mut svg_buf = first.to_string();
    let trimmed_end = first.trim_end();
    let mut closed = trimmed_end.ends_with("/>")
        || trimmed_end
            .len()
            .checked_sub(6)
            .is_some_and(|start| trimmed_end.as_bytes()[start..].eq_ignore_ascii_case(b"</svg>"));
    let mut svg_depth = usize::from(!closed);

    while svg_depth > 0 {
        match events.peek() {
            Some(Event::InlineHtml(_) | Event::Html(_)) => {
                let Some(Event::InlineHtml(part) | Event::Html(part)) = events.next() else {
                    break;
                };
                if svg_buf.len() + part.len() <= MAX_INLINE_SVG_BYTES {
                    svg_buf.push_str(&part);
                    if papyrus_markdown::html_block::is_svg_html_block(&part)
                        && !part.trim_end().ends_with("/>")
                    {
                        svg_depth += 1;
                    } else if part.trim().eq_ignore_ascii_case("</svg>") {
                        svg_depth = svg_depth.saturating_sub(1);
                        if svg_depth == 0 {
                            closed = true;
                        }
                    }
                } else {
                    svg_buf.push_str(&part);
                    break;
                }
            }
            Some(Event::Text(_)) if svg_buf.len() < MAX_INLINE_SVG_BYTES => {
                if let Some(Event::Text(part)) = events.next() {
                    svg_buf.push_str(&part);
                }
            }
            Some(Event::SoftBreak) if svg_buf.len() < MAX_INLINE_SVG_BYTES => {
                events.next();
                svg_buf.push('\n');
            }
            _ => break,
        }
    }

    (svg_buf, closed)
}

pub fn standalone_svg(source: &str) -> Option<RgbaImage> {
    use crate::export::{MAX_SVG_EXPORT_PIXELS, MAX_SVG_EXPORT_SIDE, rasterize_svg};
    if !is_standalone_svg(source) {
        return None;
    }
    rasterize_svg(
        source.trim().as_bytes(),
        MAX_SVG_EXPORT_SIDE,
        MAX_SVG_EXPORT_PIXELS,
    )
    .ok()
}

/// Rasterizes a standalone `<svg>...</svg>` block at physical `density` (`1.0..=6.0`)
/// and returns both straight-alpha RGBA pixels and the SVG's intrinsic CSS dimensions.
pub fn standalone_svg_at_density(source: &str, density: f32) -> Option<(RgbaImage, (f32, f32))> {
    if !is_standalone_svg(source) {
        return None;
    }
    crate::vector::audited_pixels_with_size(source.trim().as_bytes(), density, 4096, 3072).ok()
}

pub fn fenced(info: &str, dialect: &papyrus_config::DialectOptions) -> Option<Kind> {
    match info.split_whitespace().next()? {
        "svg" if dialect.enable_diagram => Some(Kind::Svg),
        "math" if dialect.enable_gitlab_math => Some(Kind::Display),
        "mermaid" if dialect.enable_diagram => Some(Kind::Mermaid),
        _ => None,
    }
}

/// CommonMark treats a single-line SVG as a paragraph of inline tags.
/// Pass the complete source to the same static renderer as multiline blocks.
/// Also expands cross-event `==...==` highlights (e.g. spanning bold or inline math)
/// into balanced `<mark>` / `</mark>` inline HTML markers when enabled.
pub(crate) fn export_events<'a>(
    source: &'a str,
    normalized: &'a str,
    options: pulldown_cmark::Options,
    dialect: &'a papyrus_config::DialectOptions,
) -> impl Iterator<Item = pulldown_cmark::Event<'a>> + 'a {
    use pulldown_cmark::{Event, Tag, TagEnd};
    let mut events =
        papyrus_markdown::math_input::events_with_offsets(source, normalized, options, dialect);
    let mut collected: Vec<Event<'a>> = Vec::new();
    while let Some((event, range)) = events.next() {
        if matches!(event, Event::Start(Tag::Paragraph))
            && let Some(raw) = source.get(range)
            && has_standalone_svg_wrapper(raw)
            && events
                .find(|(event, _)| matches!(event, Event::End(TagEnd::Paragraph)))
                .is_some()
        {
            collected.push(Event::Start(Tag::HtmlBlock));
            collected.push(Event::Html(raw.into()));
            collected.push(Event::End(TagEnd::HtmlBlock));
            continue;
        }
        collected.push(event);
    }
    if dialect.enable_highlight {
        collected = expand_cross_event_highlights(collected);
    }
    collected.into_iter()
}

fn expand_cross_event_highlights<'a>(
    events: Vec<pulldown_cmark::Event<'a>>,
) -> Vec<pulldown_cmark::Event<'a>> {
    use pulldown_cmark::{CowStr, Event, Tag, TagEnd};
    use std::collections::BTreeMap;

    // Coalesce adjacent Event::Text nodes outside code blocks so delimiters like `==`
    // split across parser chunks are seen intact.
    let mut merged: Vec<Event<'a>> = Vec::with_capacity(events.len());
    let mut code_depth = 0usize;
    for ev in events {
        match &ev {
            Event::Start(Tag::CodeBlock(_)) => {
                code_depth += 1;
                merged.push(ev);
                continue;
            }
            Event::End(TagEnd::CodeBlock) => {
                code_depth = code_depth.saturating_sub(1);
                merged.push(ev);
                continue;
            }
            _ => {}
        }
        if code_depth == 0
            && let Event::Text(next) = ev
        {
            if let Some(Event::Text(prev)) = merged.last_mut() {
                let mut combined = String::with_capacity(prev.len() + next.len());
                combined.push_str(prev.as_ref());
                combined.push_str(next.as_ref());
                *prev = CowStr::Boxed(combined.into_boxed_str());
            } else {
                merged.push(Event::Text(next));
            }
            continue;
        }
        merged.push(ev);
    }

    let mut texts: Vec<Option<&str>> = Vec::with_capacity(merged.len());
    let mut breaks: Vec<bool> = Vec::with_capacity(merged.len());
    let mut in_code = 0usize;
    for ev in &merged {
        match ev {
            Event::Start(Tag::CodeBlock(_)) => {
                in_code += 1;
                texts.push(None);
                breaks.push(true);
            }
            Event::End(TagEnd::CodeBlock) => {
                in_code = in_code.saturating_sub(1);
                texts.push(None);
                breaks.push(true);
            }
            Event::Text(s) if in_code == 0 => {
                texts.push(Some(s.as_ref()));
                breaks.push(false);
            }
            Event::Start(
                Tag::Paragraph
                | Tag::Heading { .. }
                | Tag::BlockQuote(_)
                | Tag::List(_)
                | Tag::Item
                | Tag::Table(_)
                | Tag::TableHead
                | Tag::TableRow
                | Tag::TableCell
                | Tag::FootnoteDefinition(_)
                | Tag::HtmlBlock
                | Tag::MetadataBlock(_),
            )
            | Event::End(
                TagEnd::Paragraph
                | TagEnd::Heading(_)
                | TagEnd::BlockQuote(_)
                | TagEnd::List(_)
                | TagEnd::Item
                | TagEnd::Table
                | TagEnd::TableHead
                | TagEnd::TableRow
                | TagEnd::TableCell
                | TagEnd::FootnoteDefinition
                | TagEnd::HtmlBlock
                | TagEnd::MetadataBlock(_),
            )
            | Event::Rule => {
                texts.push(None);
                breaks.push(true);
            }
            _ => {
                texts.push(None);
                breaks.push(false);
            }
        }
    }

    let pairs = papyrus_markdown::dialect_scan::find_cross_event_highlight_pairs(&texts, &breaks);
    if pairs.is_empty() {
        return merged;
    }

    // Map each affected event index to sorted byte markers: (byte_pos, is_open).
    let mut markers: BTreeMap<usize, Vec<(usize, bool)>> = BTreeMap::new();
    for (oi, ob, ci, cb) in pairs {
        markers.entry(oi).or_default().push((ob, true));
        markers.entry(ci).or_default().push((cb, false));
    }
    for list in markers.values_mut() {
        list.sort_by_key(|(pos, _)| *pos);
    }

    let mut out: Vec<Event<'a>> = Vec::with_capacity(merged.len() + markers.len() * 3);
    for (idx, ev) in merged.into_iter().enumerate() {
        if let Some(ev_markers) = markers.get(&idx)
            && let Event::Text(text) = ev
        {
            let raw = text.as_ref();
            let mut cursor = 0usize;
            for &(pos, is_open) in ev_markers {
                if pos > cursor {
                    out.push(Event::Text(CowStr::Boxed(
                        raw[cursor..pos].to_owned().into_boxed_str(),
                    )));
                }
                out.push(Event::InlineHtml(if is_open {
                    CowStr::Borrowed("<mark>")
                } else {
                    CowStr::Borrowed("</mark>")
                }));
                cursor = pos + 2;
            }
            if cursor < raw.len() {
                out.push(Event::Text(CowStr::Boxed(
                    raw[cursor..].to_owned().into_boxed_str(),
                )));
            }
            continue;
        }
        out.push(ev);
    }
    out
}

pub(crate) fn math_svg_inline_rgba(source: &str, default_ink: [f32; 4]) -> Option<String> {
    math_svg_rgba(source, false, default_ink)
}

/// Render a LaTeX formula directly to standalone SVG using `resolve_math_color`
/// so default foreground items inherit `default_ink` (including alpha) while
/// explicit author colors (including `\textcolor{black}`, nested `\color` scopes,
/// and alpha hex colors) stay untouched without global post-processing.
pub fn math_svg_rgba(source: &str, display: bool, default_ink: [f32; 4]) -> Option<String> {
    // Count active groups, environments and prefixes before entering RaTeX.
    // A wide matrix can contain thousands of independent shallow groups.
    crate::math::check_source(source).ok()?;
    let prepared = crate::math::katex_ext::preprocess(source).ok()?;
    let nodes = ratex_parser::parse(&prepared.source).ok()?;
    let base_options = ratex_layout::LayoutOptions {
        style: if display {
            MathStyle::Display
        } else {
            MathStyle::Text
        },
        color: Color::BLACK,
        ..Default::default()
    };
    let alt_options = base_options.with_color(crate::math::ALT_PROBE_COLOR);
    let fallback = fallback_metrics_for(source);
    let root = if let Some(ref fb) = fallback {
        ratex_layout::layout_with_fallback_metrics(&nodes, &base_options, Arc::clone(fb))
    } else {
        ratex_layout::layout(&nodes, &base_options)
    };
    ratex_layout::validate_layout(&root).ok()?;
    let mut list = ratex_layout::to_display_list(&root);
    let anchors = crate::math::katex_ext::extract_anchors(&mut list, prepared.reflect_boxes.len());
    if !list.width.is_finite()
        || !list.height.is_finite()
        || !list.depth.is_finite()
        || list.width.abs() > 4096.0
        || list.height.abs() > 4096.0
        || list.depth.abs() > 4096.0
    {
        return None;
    }
    if (list.items.is_empty() && anchors.is_empty()) || list.items.len() > crate::math::MAX_ITEMS {
        return None;
    }
    let alt_root = if let Some(ref fb) = fallback {
        ratex_layout::layout_with_fallback_metrics(&nodes, &alt_options, Arc::clone(fb))
    } else {
        ratex_layout::layout(&nodes, &alt_options)
    };
    ratex_layout::validate_layout(&alt_root).ok()?;
    let mut alt_list = ratex_layout::to_display_list(&alt_root);
    let alt_anchors =
        crate::math::katex_ext::extract_anchors(&mut alt_list, prepared.reflect_boxes.len());
    crate::math::resolve_display_list_colors(&mut list, &alt_list, default_ink).ok()?;

    let opts = SvgOptions {
        embed_glyphs: true,
        font_size: 48.,
        padding: 3.,
        ..Default::default()
    };
    let outer_svg = render_to_svg_with_color_syntax(&list, &opts, SvgColorSyntax::Rgb);
    crate::math::katex_ext::splice_reflected_svgs(
        outer_svg,
        &prepared.reflect_boxes,
        &anchors,
        &alt_anchors,
        &base_options,
        default_ink,
        fallback.as_ref(),
        48.0,
        3.0,
    )
}

/// Render a LaTeX formula directly to standalone SVG using the frozen
/// [`OffscreenContext`]'s `fontdb`, `font_hash`, `font_generation`, font
/// family stack, and weight so non-ASCII fallback glyph measurement and
/// `<text>` rendering (including `\text{...}` and `\reflectbox{...}`) stay
/// isolated to the frozen font context.
pub fn math_svg_rgba_with_context(
    source: &str,
    display: bool,
    default_ink: [f32; 4],
    ctx: &crate::render_snapshot::OffscreenContext,
) -> Option<String> {
    crate::math::check_source(source).ok()?;
    let prepared = crate::math::katex_ext::preprocess(source).ok()?;
    let nodes = ratex_parser::parse(&prepared.source).ok()?;
    let base_options = ratex_layout::LayoutOptions {
        style: if display {
            MathStyle::Display
        } else {
            MathStyle::Text
        },
        color: Color::BLACK,
        ..Default::default()
    };
    let alt_options = base_options.with_color(crate::math::ALT_PROBE_COLOR);
    let mut families = Vec::with_capacity(1 + ctx.language_fallbacks.len());
    if !ctx.default_font_family.trim().is_empty() {
        families.push(ctx.default_font_family.clone());
    }
    for fb in &ctx.language_fallbacks {
        if !fb.trim().is_empty() && !families.iter().any(|f| f == fb) {
            families.push(fb.clone());
        }
    }
    let weight = ctx.render_style.font.weight;
    let fallback = fallback_metrics_for_context(
        source,
        ctx.font_hash,
        ctx.font_generation,
        &ctx.fontdb,
        &families,
        weight,
    );
    let root = if let Some(ref fb) = fallback {
        ratex_layout::layout_with_fallback_metrics(&nodes, &base_options, Arc::clone(fb))
    } else {
        ratex_layout::layout(&nodes, &base_options)
    };
    ratex_layout::validate_layout(&root).ok()?;
    let mut list = ratex_layout::to_display_list(&root);
    let anchors = crate::math::katex_ext::extract_anchors(&mut list, prepared.reflect_boxes.len());
    if !list.width.is_finite()
        || !list.height.is_finite()
        || !list.depth.is_finite()
        || list.width.abs() > 4096.0
        || list.height.abs() > 4096.0
        || list.depth.abs() > 4096.0
    {
        return None;
    }
    if (list.items.is_empty() && anchors.is_empty()) || list.items.len() > crate::math::MAX_ITEMS {
        return None;
    }
    let alt_root = if let Some(ref fb) = fallback {
        ratex_layout::layout_with_fallback_metrics(&nodes, &alt_options, Arc::clone(fb))
    } else {
        ratex_layout::layout(&nodes, &alt_options)
    };
    ratex_layout::validate_layout(&alt_root).ok()?;
    let mut alt_list = ratex_layout::to_display_list(&alt_root);
    let alt_anchors =
        crate::math::katex_ext::extract_anchors(&mut alt_list, prepared.reflect_boxes.len());
    crate::math::resolve_display_list_colors(&mut list, &alt_list, default_ink).ok()?;

    let opts = SvgOptions {
        embed_glyphs: true,
        font_size: 48.,
        padding: 3.,
        ..Default::default()
    };
    let family_stack = svg_font_family_stack(&ctx.default_font_family, &ctx.language_fallbacks);
    let outer_svg = crate::math::katex_ext::render_display_list_svg_with_fallback_font(
        &list,
        &opts,
        &family_stack,
        weight,
    );
    crate::math::katex_ext::splice_reflected_svgs_with_fallback_font(
        outer_svg,
        &prepared.reflect_boxes,
        &anchors,
        &alt_anchors,
        &base_options,
        default_ink,
        fallback.as_ref(),
        48.0,
        3.0,
        Some((&family_stack, weight)),
    )
}

/// Preview follows the document's unified [`RenderStyle`] unless the author selected a diagram theme.
pub fn diagram_preview_with_style(
    source: &str,
    style: &crate::render_style::RenderStyle,
    density: f32,
) -> Option<(RgbaImage, (f32, f32))> {
    let source = source.trim().trim_start_matches('\u{feff}').trim_start();
    if source.is_empty() || source.len() > 65536 {
        return None;
    }
    let rendered = mermaid::render_with_style(source, style)?;
    let fontdb = crate::vector::fontdb_with_blobs(style.font_hash, &style.font.extra_fonts);
    crate::vector::generated_pixels_with_size_and_fontdb(
        &rendered.svg,
        density,
        fontdb,
        &style.font.primary_family,
    )
}

/// Preview a Mermaid diagram using an explicit [`OffscreenContext`] (reusing M1 fontdb,
/// M4a/M4b colors & font roles, scale, and target background) with keyed offscreen caching.
pub fn diagram_preview_with_context(
    source: &str,
    ctx: &crate::render_snapshot::OffscreenContext,
) -> Option<(RgbaImage, (f32, f32))> {
    use sha2::{Digest, Sha256};

    let source = source.trim().trim_start_matches('\u{feff}').trim_start();
    if source.is_empty() || source.len() > 65536 {
        return None;
    }
    type DiagramOffscreenEntry = (RgbaImage, (f32, f32));
    type DiagramOffscreenCache = HashMap<[u8; 32], DiagramOffscreenEntry>;
    static CACHE: OnceLock<Mutex<DiagramOffscreenCache>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let content_sha: [u8; 32] = Sha256::digest(source.as_bytes()).into();
    let key = ctx.cache_key(content_sha, 4096, 3072);
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(&key)
    {
        return Some(hit.clone());
    }
    let rendered = mermaid::render_with_style(source, &ctx.render_style)?;
    let default_family = if !ctx.render_style.font.primary_family.is_empty() {
        ctx.render_style.font.primary_family.as_str()
    } else {
        ctx.default_font_family.as_str()
    };
    let result = crate::vector::generated_pixels_with_size_fontdb_and_bg(
        &rendered.svg,
        ctx.scale,
        ctx.fontdb.clone(),
        default_family,
        ctx.target_background,
    )?;
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 128 {
            guard.clear();
        }
        guard.insert(key, result.clone());
    }
    Some(result)
}

/// Render a LaTeX formula offscreen using the frozen [`OffscreenContext`]'s M4a math
/// default ink (`math_default_ink` for display, `inline_math_default_ink` for inline)
/// and M1 `fontdb` without mutating explicit author colors or alpha.
pub fn math_preview_with_context(
    source: &str,
    display: bool,
    ctx: &crate::render_snapshot::OffscreenContext,
) -> Option<RgbaImage> {
    let source = source.trim();
    if source.is_empty() || source.len() > 65536 {
        return None;
    }
    let ink = if display {
        ctx.math_default_ink
    } else {
        ctx.inline_math_default_ink
    };
    let svg = math_svg_rgba_with_context(source, display, ink, ctx)?;
    let density = (72.0 / 96.0) * (ctx.scale / 2.0).clamp(0.5, 4.0);
    crate::vector::generated_pixels_with_size_fontdb_and_bg(
        &svg,
        density,
        ctx.fontdb.clone(),
        &ctx.default_font_family,
        ctx.target_background,
    )
    .map(|(img, _)| img)
}

/// Rasterize a standalone `<svg>...</svg>` block offscreen using [`OffscreenContext`].
pub fn standalone_svg_with_context(
    source: &str,
    max_w: u32,
    max_h: u32,
    ctx: &crate::render_snapshot::OffscreenContext,
) -> std::io::Result<(RgbaImage, (f32, f32))> {
    if !is_standalone_svg(source) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a valid standalone <svg> block",
        ));
    }
    crate::vector::audited_pixels_with_size_and_context(
        source.trim().as_bytes(),
        ctx.scale,
        max_w,
        max_h,
        ctx,
    )
}

/// Render a Mermaid diagram to SVG with pipeline metadata and diagnostics under [`RenderStyle`].
pub fn diagram_svg_with_style(
    source: &str,
    style: &crate::render_style::RenderStyle,
) -> Option<crate::render_style::DiagramRenderOutput> {
    let source = source.trim().trim_start_matches('\u{feff}').trim_start();
    if source.is_empty() || source.len() > 65536 {
        return None;
    }
    mermaid::render_with_style(source, style)
}

/// Number of OpenType line-measurement calls performed by Merman's host measurer.
pub fn merman_measure_calls() -> usize {
    mermaid::merman_measure_calls()
}

/// Preview follows the paper colour unless the author selected a theme.
pub fn diagram_preview(source: &str, dark: bool) -> Option<RgbaImage> {
    diagram_preview_at_density(source, dark, 2.0).map(|(img, _)| img)
}

/// Preview Mermaid diagram rasterized at physical `density` (`1.0..=6.0`), returning
/// both straight-alpha RGBA pixels and the diagram's natural logical CSS dimensions.
pub fn diagram_preview_at_density(
    source: &str,
    dark: bool,
    density: f32,
) -> Option<(RgbaImage, (f32, f32))> {
    let style = crate::render_style::RenderStyle::fallback(dark);
    diagram_preview_with_style(source, &style, density)
}

/// RGBA at 48 pixels per em for math or twice natural size for diagrams.
pub fn render(kind: Kind, source: &str, ink: [u8; 3]) -> Option<RgbaImage> {
    let [r, g, b] = ink.map(|v| f32::from(v) / 255.0);
    render_rgba(kind, source, [r, g, b, 1.0])
}

/// RGBA rasterization accepting full floating-point RGBA default ink (`0.0..=1.0`).
pub fn render_rgba(kind: Kind, source: &str, ink: [f32; 4]) -> Option<RgbaImage> {
    let source = source.trim();
    if source.is_empty() || source.len() > 65536 {
        return None;
    }
    let svg = match kind {
        Kind::Svg | Kind::InlineSvg => return standalone_svg(source),
        Kind::Mermaid => return diagram_preview(source, false),
        _ => math_svg_rgba(source, kind == Kind::Display, ink)?,
    };
    // RaTeX emits SVG width and height in points. Undo usvg's conversion
    // from 72 pt/in to 96 px/in so the exporters really get 48 px/em.
    let density = 72. / 96.;
    crate::vector::generated_pixels(&svg, density)
}

/// Render a display math equation for PDF layout with any top-level `\tag{...}`
/// labels separated out alongside their exact vertical center fraction (`0.0..=1.0`)
/// within the rendered image so PDF can center the pure formula and place equation
/// numbers flush-right at the page margin.
pub(crate) fn render_display_math_with_split_tags(
    source: &str,
    ink: [u8; 3],
) -> Option<(RgbaImage, Vec<(String, f32)>)> {
    let [r, g, b] = ink.map(|v| f32::from(v) / 255.);
    render_display_math_with_split_tags_inner(source, [r, g, b, 1.0], None)
}

pub(crate) fn render_display_math_with_split_tags_with_context(
    source: &str,
    ctx: &crate::render_snapshot::OffscreenContext,
) -> Option<(RgbaImage, Vec<(String, f32)>)> {
    render_display_math_with_split_tags_inner(source, ctx.math_default_ink, Some(ctx))
}

fn render_display_math_with_split_tags_inner(
    source: &str,
    default_ink: [f32; 4],
    offscreen: Option<&crate::render_snapshot::OffscreenContext>,
) -> Option<(RgbaImage, Vec<(String, f32)>)> {
    let trimmed = source.trim();
    if trimmed.is_empty() || trimmed.len() > 65536 || !trimmed.contains(r"\tag{") {
        return None;
    }
    let (stripped, tag_labels) = strip_equation_tags_with_sentinels(trimmed)?;
    if tag_labels.is_empty() {
        return None;
    }
    crate::math::check_source(&stripped).ok()?;
    let prepared = crate::math::katex_ext::preprocess(&stripped).ok()?;
    let nodes = ratex_parser::parse(&prepared.source).ok()?;
    let base_options = ratex_layout::LayoutOptions {
        style: MathStyle::Display,
        color: Color::BLACK,
        ..Default::default()
    };
    let alt_options = base_options.with_color(crate::math::ALT_PROBE_COLOR);
    let fallback = if let Some(ctx) = offscreen {
        let mut families = Vec::with_capacity(1 + ctx.language_fallbacks.len());
        if !ctx.default_font_family.trim().is_empty() {
            families.push(ctx.default_font_family.clone());
        }
        for fb in &ctx.language_fallbacks {
            if !fb.trim().is_empty() && !families.iter().any(|f| f == fb) {
                families.push(fb.clone());
            }
        }
        fallback_metrics_for_context(
            &stripped,
            ctx.font_hash,
            ctx.font_generation,
            &ctx.fontdb,
            &families,
            ctx.render_style.font.weight,
        )
    } else {
        fallback_metrics_for(&stripped)
    };
    let root = if let Some(ref fb) = fallback {
        ratex_layout::layout_with_fallback_metrics(&nodes, &base_options, Arc::clone(fb))
    } else {
        ratex_layout::layout(&nodes, &base_options)
    };
    ratex_layout::validate_layout(&root).ok()?;
    let mut list = ratex_layout::to_display_list(&root);
    let is_tag_sentinel = |item: &ratex_types::DisplayItem| match item {
        ratex_types::DisplayItem::Line {
            x,
            y,
            width,
            thickness,
            ..
        } if *width <= 0.005 && (*thickness - 0.0017).abs() < 0.0005 && x.is_finite() => Some(*y),
        ratex_types::DisplayItem::Rect {
            y, width, height, ..
        } if *width <= 0.005 && (*height - 0.0017).abs() < 0.0005 => Some(*y),
        _ => None,
    };
    // Extract our tag sentinel y-coordinates (distinct 0.0017em thickness) before removing them.
    let mut tag_ys: Vec<f64> = Vec::with_capacity(tag_labels.len());
    list.items.retain(|item| {
        if let Some(y) = is_tag_sentinel(item) {
            tag_ys.push(y);
            false
        } else {
            true
        }
    });
    if tag_ys.len() != tag_labels.len() {
        return None;
    }
    let anchors = crate::math::katex_ext::extract_anchors(&mut list, prepared.reflect_boxes.len());
    if !list.width.is_finite()
        || !list.height.is_finite()
        || !list.depth.is_finite()
        || list.width.abs() > 4096.0
        || list.height.abs() > 4096.0
        || list.depth.abs() > 4096.0
        || (list.items.is_empty() && anchors.is_empty())
        || list.items.len() > crate::math::MAX_ITEMS
    {
        return None;
    }
    let alt_root = if let Some(ref fb) = fallback {
        ratex_layout::layout_with_fallback_metrics(&nodes, &alt_options, Arc::clone(fb))
    } else {
        ratex_layout::layout(&nodes, &alt_options)
    };
    ratex_layout::validate_layout(&alt_root).ok()?;
    let mut alt_list = ratex_layout::to_display_list(&alt_root);
    alt_list
        .items
        .retain(|item| is_tag_sentinel(item).is_none());
    let alt_anchors =
        crate::math::katex_ext::extract_anchors(&mut alt_list, prepared.reflect_boxes.len());
    crate::math::resolve_display_list_colors(&mut list, &alt_list, default_ink).ok()?;

    let font_size = 48.0f64;
    let padding = 3.0f64;
    let total_px_h = ((list.height + list.depth) * font_size + 2.0 * padding).max(1.0);
    let mut positioned = Vec::with_capacity(tag_labels.len());
    for (label, y_em) in tag_labels.into_iter().zip(tag_ys) {
        // In RaTeX's display list, `y_em` is measured downward from the top of the box
        // (`0.0` at top, `list.height` at baseline, `list.height + list.depth` at bottom).
        // Subtract ~0.25em to align with the math axis center.
        let y_px = (y_em - 0.25) * font_size + padding;
        let frac = (y_px / total_px_h).clamp(0.05, 0.95) as f32;
        positioned.push((label, frac));
    }
    let opts = SvgOptions {
        embed_glyphs: true,
        font_size,
        padding,
        ..Default::default()
    };
    let (svg, img) = if let Some(ctx) = offscreen {
        let family_stack = svg_font_family_stack(&ctx.default_font_family, &ctx.language_fallbacks);
        let weight = ctx.render_style.font.weight;
        let outer_svg = crate::math::katex_ext::render_display_list_svg_with_fallback_font(
            &list,
            &opts,
            &family_stack,
            weight,
        );
        let svg = crate::math::katex_ext::splice_reflected_svgs_with_fallback_font(
            outer_svg,
            &prepared.reflect_boxes,
            &anchors,
            &alt_anchors,
            &base_options,
            default_ink,
            fallback.as_ref(),
            font_size,
            padding,
            Some((&family_stack, weight)),
        )?;
        let (img, _) = crate::vector::generated_pixels_with_size_fontdb_and_bg(
            &svg,
            72. / 96.,
            ctx.fontdb.clone(),
            &ctx.default_font_family,
            ctx.target_background,
        )?;
        (svg, img)
    } else {
        let outer_svg = render_to_svg_with_color_syntax(&list, &opts, SvgColorSyntax::Rgb);
        let svg = crate::math::katex_ext::splice_reflected_svgs(
            outer_svg,
            &prepared.reflect_boxes,
            &anchors,
            &alt_anchors,
            &base_options,
            default_ink,
            fallback.as_ref(),
            font_size,
            padding,
        )?;
        let img = crate::vector::generated_pixels(&svg, 72. / 96.)?;
        (svg, img)
    };
    let _ = svg;
    Some((img, positioned))
}

/// Replace each `\tag{...}` (and any immediately preceding `\qquad`) in a display formula
/// with a tiny zero-width vertical sentinel `\rule{0.001em}{0.0017em}` so RaTeX lays out
/// the pure equation while recording the exact vertical coordinate of every tagged row.
fn strip_equation_tags_with_sentinels(source: &str) -> Option<(String, Vec<String>)> {
    let mut out = String::with_capacity(source.len());
    let mut labels = Vec::new();
    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if source[i..].starts_with(r"\tag*{") || source[i..].starts_with(r"\tag{") {
            let starred = source[i..].starts_with(r"\tag*{");
            let open_brace = i + if starred { 5 } else { 4 };
            let mut depth = 0usize;
            let mut j = open_brace;
            let mut close = None;
            while j < bytes.len() {
                match bytes[j] {
                    b'\\' if j + 1 < bytes.len() => j += 2,
                    b'{' => {
                        depth += 1;
                        j += 1;
                    }
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(j);
                            break;
                        }
                        j += 1;
                    }
                    _ => j += 1,
                }
            }
            let close = close?;
            let raw_label = source[open_brace + 1..close].trim();
            if raw_label.is_empty() || raw_label.contains('\\') {
                return None;
            }
            // Trim trailing `\qquad` spacer that `equations.rs` inserts before `\tag{...}`.
            let trimmed_end = out.trim_end();
            if let Some(before_qquad) = trimmed_end.strip_suffix(r"\qquad") {
                out.truncate(before_qquad.len());
            }
            let formatted = if starred {
                raw_label.to_owned()
            } else {
                format!("({raw_label})")
            };
            labels.push(formatted);
            out.push_str(r"\rule{0.001em}{0.0017em}");
            i = close + 1;
            continue;
        }
        let ch = source[i..].chars().next()?;
        out.push(ch);
        i += ch.len_utf8();
    }
    if labels.is_empty() {
        return None;
    }
    // Star unstarred numbered AMS outer environments (`align` -> `align*`, etc.) so
    // RaTeX does not synthesize duplicate `(1)`, `(2)` auto-numbers after `\tag{...}`
    // has been extracted for flush-right PDF margin placement.
    let starred = star_numbered_math_envs(&out);
    Some((starred, labels))
}

fn star_numbered_math_envs(src: &str) -> String {
    let mut out = src.to_owned();
    for env in ["align", "gather", "equation", "multline", "eqnarray"] {
        let begin = format!("\\begin{{{env}}}");
        let end = format!("\\end{{{env}}}");
        if out.contains(&begin) && out.contains(&end) {
            out = out
                .replace(&begin, &format!("\\begin{{{env}*}}"))
                .replace(&end, &format!("\\end{{{env}*}}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extended_grammar_produces_real_pixels() {
        for src in [
            "flowchart RL\nA --> B",
            "flowchart BT\nsubgraph S\n A --> B\nend",
            "stateDiagram-v2\n[*] --> Ready\nReady --> [*]",
            "sequenceDiagram\nloop retry\nA->>B: ping\nend",
            "sequenceDiagram\nalt valid\nA->>B: ok\nelse bad\nB->>A: retry\nend",
        ] {
            let img = render(Kind::Mermaid, src, [0; 3]).unwrap_or_else(|| panic!("{src}"));
            assert!(img.pixels().any(|p| p[3] > 0), "{src}");
        }
    }
    #[test]
    fn layout_respects_math_semantics() {
        let math = |s| render(Kind::Display, s, [0; 3]).unwrap();
        assert!(
            math(r"\textcolor{red}{x}")
                .pixels()
                .any(|p| p[0] > 180 && p[1] < 60 && p[3] > 128)
        );
        for (a, b) in [
            (r"\sum\limits_{i=1}^n", r"\sum\nolimits_{i=1}^n"),
            (r"\mathbf{x}", r"\mathrm{x}"),
            (
                r"\begin{array}{lr}a&b\\aaa&bbb\end{array}",
                r"\begin{array}{rl}a&b\\aaa&bbb\end{array}",
            ),
        ] {
            assert!(math(a) != math(b), "{a}");
        }
    }

    #[test]
    fn math_svg_and_diagram_embedded_math_respect_default_ink_explicit_black_and_alpha() {
        let dark_vellum = [
            0xDE as f32 / 255.0,
            0xDF as f32 / 255.0,
            0xD5 as f32 / 255.0,
            1.0,
        ];
        let svg = math_svg_rgba(
            r"a + \textcolor{red}{b} + \textcolor{black}{c} + \textcolor{#0000ff80}{d} + \reflectbox{E}",
            true,
            dark_vellum,
        )
        .expect("math svg");
        // Default foreground items (`a`, `+`, `\reflectbox{E}`) receive dark Vellum ink rgb(222,223,213).
        assert!(
            svg.contains("rgb(222,223,213)"),
            "missing default ink in svg: {svg}"
        );
        // Explicit red and explicit black remain intact (no global replacement on serialized SVG).
        assert!(
            svg.contains("rgb(255,0,0)"),
            "missing explicit red in svg: {svg}"
        );
        assert!(
            svg.contains("rgb(0,0,0)"),
            "missing explicit black in svg: {svg}"
        );
        // Explicit alpha is preserved via SVG opacity attribute.
        assert!(
            svg.contains("rgb(0,0,255)") && svg.contains("fill-opacity=\"0.5"),
            "missing alpha in svg: {svg}"
        );

        // Outer explicit color propagates into spliced reflected SVG without mutating explicit black.
        let refl_svg = math_svg_rgba(
            r"\textcolor{red}{\mathreflectbox{x + \textcolor{black}{y}}}",
            true,
            dark_vellum,
        )
        .expect("reflected svg");
        assert!(refl_svg.contains("rgb(255,0,0)"), "{refl_svg}");
        assert!(refl_svg.contains("rgb(0,0,0)"), "{refl_svg}");
        assert!(!refl_svg.contains("rgb(222,223,213)"), "{refl_svg}");

        // Diagram embedded math (`diagram::render_svg_with_math`) passes theme text color cleanly
        // without clobbering explicit red/black or alpha.
        let diag_svg = crate::diagram::render_svg_with_math(
            "flowchart LR\nA[\"$$a + \\textcolor{red}{b} + \\textcolor{black}{c} + \\textcolor{#00ff0080}{d}$$\"] --> B[Done]",
            crate::diagram::DEFAULT_WIDTH,
            crate::diagram::Theme::Dark,
        )
        .expect("diagram svg with math");
        assert!(
            diag_svg.contains("rgb(255,0,0)"),
            "missing explicit red in diagram math"
        );
        assert!(
            diag_svg.contains("rgb(0,0,0)"),
            "missing explicit black in diagram math"
        );
        assert!(
            diag_svg.contains("rgb(0,255,0)") && diag_svg.contains("fill-opacity=\"0.5"),
            "missing alpha in diagram math"
        );
        // Dark diagram text color (non-black) must appear on default foreground math glyphs.
        let dark_palette = papyrus_diagram::DiagramTheme::new(crate::diagram::Theme::Dark);
        let expected_rgb = format!(
            "rgb({},{},{})",
            (dark_palette.text.r * 255.0).round() as u8,
            (dark_palette.text.g * 255.0).round() as u8,
            (dark_palette.text.b * 255.0).round() as u8,
        );
        assert!(
            diag_svg.contains(&expected_rgb),
            "expected dark diagram text ink {expected_rgb} in embedded math SVG"
        );
    }

    #[test]
    fn math_svg_and_preview_with_context_isolate_cjk_fontdb_and_keyed_cache() {
        let wenkai_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/fonts/lxgw-wenkai/LXGWWenKai-Regular.ttf");
        let bytes = std::fs::read(&wenkai_path).expect("read bundled LXGW WenKai");
        let mut wenkai_db = resvg::usvg::fontdb::Database::new();
        wenkai_db.load_font_data(bytes);
        wenkai_db.set_sans_serif_family("LXGW WenKai");
        wenkai_db.set_serif_family("LXGW WenKai");

        let mut ctx_wenkai = crate::render_snapshot::OffscreenContext::fallback(false);
        ctx_wenkai.fontdb = Arc::new(wenkai_db);
        ctx_wenkai.font_hash = [0xA1; 32];
        ctx_wenkai.font_generation = 101;
        ctx_wenkai.default_font_family = "LXGW WenKai".to_owned();
        ctx_wenkai.language_fallbacks = Vec::new();
        ctx_wenkai.has_custom_fontdb = true;

        let mut ctx_empty = ctx_wenkai.clone();
        ctx_empty.fontdb = Arc::new(resvg::usvg::fontdb::Database::new());
        ctx_empty.font_hash = [0xB2; 32];
        ctx_empty.font_generation = 101;

        let ink = [0.1, 0.2, 0.3, 1.0];
        let svg_text = math_svg_rgba_with_context(r"\text{中文说明}", true, ink, &ctx_wenkai)
            .expect("wenkai math svg");
        assert!(
            svg_text.contains("<text ") && svg_text.contains("'LXGW WenKai'"),
            "expected WenKai <text> fallback in svg: {svg_text}"
        );

        let img_text = math_preview_with_context(r"\text{中文说明}", true, &ctx_wenkai)
            .expect("wenkai preview");
        assert!(
            img_text.pixels().any(|p| p[3] > 0),
            "isolated WenKai fontdb must render non-empty pixels for \\text{{中文说明}}"
        );

        let img_refl = math_preview_with_context(r"\reflectbox{中文}", true, &ctx_wenkai)
            .expect("wenkai reflectbox preview");
        assert!(
            img_refl.pixels().any(|p| p[3] > 0),
            "isolated WenKai fontdb must render non-empty pixels for \\reflectbox{{中文}}"
        );

        let img_empty_text = math_preview_with_context(r"\text{中文说明}", true, &ctx_empty)
            .expect("empty fontdb preview");
        assert!(
            img_empty_text.pixels().all(|p| p[3] == 0),
            "empty fontdb must render 0 pixels for \\text{{中文说明}} (no system font leak)"
        );

        let img_empty_refl = math_preview_with_context(r"\reflectbox{中文}", true, &ctx_empty)
            .expect("empty fontdb reflectbox preview");
        assert!(
            img_empty_refl.pixels().all(|p| p[3] == 0),
            "empty fontdb must render 0 pixels for \\reflectbox{{中文}} (no system font leak)"
        );

        // Verify keyed cache isolation across font_generation and font_hash.
        let mut ctx_gen1 = ctx_wenkai.clone();
        ctx_gen1.font_hash = [0xC3; 32];
        ctx_gen1.font_generation = 7001;
        let (hits0, misses0) = math_fallback_cache_stats();
        let _ = math_svg_rgba_with_context(r"\text{测试}", true, ink, &ctx_gen1).unwrap();
        let (hits1, misses1) = math_fallback_cache_stats();
        assert!(
            misses1 >= misses0 + 2,
            "first call must miss for 2 CJK chars"
        );

        let _ = math_svg_rgba_with_context(r"\text{测试}", true, ink, &ctx_gen1).unwrap();
        let (hits2, misses2) = math_fallback_cache_stats();
        assert!(hits2 >= hits1 + 2, "repeat with same hash+gen must hit");
        assert_eq!(misses2, misses1);

        let mut ctx_gen2 = ctx_gen1.clone();
        ctx_gen2.font_generation = 7002;
        let _ = math_svg_rgba_with_context(r"\text{测试}", true, ink, &ctx_gen2).unwrap();
        let (_, misses3) = math_fallback_cache_stats();
        assert!(
            misses3 >= misses2 + 2,
            "bumping font_generation must miss instead of reusing stale metrics"
        );
        let _ = hits0;
    }
}
