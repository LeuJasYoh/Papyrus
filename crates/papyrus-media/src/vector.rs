// Copyright (c) 2026 LeuJasYoh and Papyrus contributors
// SPDX-License-Identifier: MIT

//! Bounded SVG rasterization for thumbnails and inline vector media.
//!
//! Independent MIT implementation for Papyrus. Parsing and rendering use the
//! upstream `resvg`/`usvg`/`tiny-skia` stack; this module adds the safety
//! envelope required by the architecture: input length, node count and
//! depth limits, bounded `<use>` expansion, filter workload caps, and a strict
//! ban on external resources, nested images and dangerous entities.
//!
//! * [`thumbnail`] reads an SVG file under the size limit and rasterizes it.
//! * [`rasterize`] rasterizes in-memory SVG bytes.
//!
//! Both return an `image::RgbaImage` whose bytes are straight-alpha BGRA (R/B
//! swapped, unpremultiplied), matching the raster [`crate::thumbnail`] contract
//! for GPUI. Vector content is scaled to fit the target box and may be
//! upscaled, since SVG is resolution independent.
//!
//! Rejected inputs use [`io::ErrorKind::InvalidInput`]; malformed SVG uses
//! [`io::ErrorKind::InvalidData`]; file I/O errors propagate unchanged.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use image::RgbaImage;
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{self, roxmltree};
use sha2::{Digest, Sha256};

use crate::render_snapshot::{
    ExportDiagnostic, ExportDiagnosticSeverity, OffscreenContext, OffscreenSvgDelivery,
};

/// Maximum accepted SVG input size in bytes (4 MiB).
const MAX_SVG_BYTES: usize = 4 * 1024 * 1024;
/// Maximum XML nodes (elements, text, comments) accepted by the parser.
const MAX_XML_NODES: u32 = 100_000;
/// Maximum source elements before `<use>` expansion.
const MAX_SOURCE_ELEMENTS: usize = 50_000;
/// Maximum element nesting depth in the source document.
const MAX_DEPTH: usize = 128;
/// Maximum `<use>` elements in the source document.
const MAX_USE: usize = 256;
/// Maximum `<marker>` elements in the source document.
const MAX_MARKERS: usize = 64;
/// Conservative budget for the element count after `<use>` expansion.
const MAX_EXPANDED_NODES: u64 = 100_000;
/// Maximum nodes in the converted render tree (including clip/mask subroots).
const MAX_TREE_NODES: usize = 200_000;
/// Maximum nesting depth in the converted render tree.
const MAX_TREE_DEPTH: usize = 128;
/// Maximum total filter primitives across the tree.
const MAX_FILTER_PRIMITIVES: usize = 128;
/// Maximum estimated filter work, in device pixels touched per primitive.
const MAX_FILTER_WORK: f64 = 64_000_000.0;
/// Maximum length of a single path `d` or `points` attribute.
const MAX_PATH_DATA: usize = 128 * 1024;
/// Maximum accepted render target side in pixels (aligned with crate-wide image cap).
pub const MAX_RENDER_SIDE: u32 = 16_384;
/// Maximum accepted render target pixel count (aligned with crate-wide 40M pixel cap).
pub const MAX_RENDER_PIXELS: u64 = 40_000_000;
/// Maximum entries in the keyed offscreen SVG raster cache.
const MAX_OFFSCREEN_RASTER_CACHE: usize = 128;

/// Telemetry for keyed offscreen SVG rasterization cache.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OffscreenCacheStats {
    pub hits: u64,
    pub misses: u64,
    pub entries: usize,
}

static OFFSCREEN_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static OFFSCREEN_CACHE_MISSES: AtomicU64 = AtomicU64::new(0);

fn offscreen_raster_cache() -> &'static Mutex<HashMap<[u8; 32], RgbaImage>> {
    static CACHE: OnceLock<Mutex<HashMap<[u8; 32], RgbaImage>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Return current offscreen SVG rasterization cache hit/miss statistics.
pub fn offscreen_cache_stats() -> OffscreenCacheStats {
    let entries = offscreen_raster_cache()
        .lock()
        .map(|g| g.len())
        .unwrap_or(0);
    OffscreenCacheStats {
        hits: OFFSCREEN_CACHE_HITS.load(Ordering::Relaxed),
        misses: OFFSCREEN_CACHE_MISSES.load(Ordering::Relaxed),
        entries,
    }
}

/// Rasterize the SVG file at `path` into a thumbnail fitting `width` x `height`.
///
/// The file must be a regular, plain-text UTF-8 SVG within the 4 MiB size
/// limit; compressed SVGZ is rejected so decompression cannot amplify the
/// input. See [`rasterize`] for the safety envelope and output format.
pub fn thumbnail(path: &Path, width: u32, height: u32) -> io::Result<RgbaImage> {
    check_target(width, height)?;
    rasterize(&read_svg(path)?, width, height)
}
fn read_svg(path: &Path) -> io::Result<Vec<u8>> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(invalid_input("SVG path is not a regular file"));
    }
    if metadata.len() > MAX_SVG_BYTES as u64 {
        return Err(invalid_input("SVG file exceeds the size limit"));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    fs::File::open(path)?
        .take(MAX_SVG_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_SVG_BYTES {
        return Err(invalid_input("SVG file exceeds the size limit"));
    }
    Ok(bytes)
}

/// Rasterize in-memory SVG `bytes` into an image fitting `width` x `height`.
///
/// The input is bounded (length, XML nodes, source elements, depth, `<use>`
/// count and expansion budget, path data length), parsed with DTD disabled so
/// entity expansion attacks cannot run, and audited for forbidden content:
/// `<image>`, `<script>`, `<foreignObject>`, processing instructions, event
/// handler attributes, non-fragment `href` values and external CSS `url()`
/// references. Image href resolvers are disabled as a second layer. After
/// conversion the render tree is audited again for node count, depth and
/// filter workload before anything is drawn.
///
/// Common paths, curves, gradients, masks, clip paths and internal `<use>`
/// references are supported by the upstream renderer. The returned buffer
/// holds straight-alpha BGRA bytes for GPUI.
pub fn rasterize(bytes: &[u8], width: u32, height: u32) -> io::Result<RgbaImage> {
    prepare_with_options(bytes, width, height, safe_options(), |_, tree, scale| {
        render_tree(tree, width, height, scale)
    })
}

/// Rasterize in-memory SVG `bytes` using an explicit [`OffscreenContext`] (injecting
/// M1 font assets/fontdb, language fallbacks, scale, and target background) with
/// full security auditing and keyed offscreen caching.
///
/// Returns straight-alpha BGRA bytes matching [`rasterize`].
pub fn rasterize_with_context(
    bytes: &[u8],
    width: u32,
    height: u32,
    ctx: &OffscreenContext,
) -> io::Result<RgbaImage> {
    check_target(width, height)?;
    let content_sha: [u8; 32] = Sha256::digest(bytes).into();
    let key = ctx.cache_key(content_sha, width, height);
    if let Ok(guard) = offscreen_raster_cache().lock()
        && let Some(hit) = guard.get(&key)
    {
        OFFSCREEN_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
        return Ok(hit.clone());
    }
    OFFSCREEN_CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
    let options = safe_options_with_fontdb(ctx.fontdb.clone(), &ctx.default_font_family);
    let image = prepare_with_options(bytes, width, height, options, |_, tree, scale| {
        render_tree_with_bg(tree, width, height, scale, ctx.target_background)
    })?;
    if let Ok(mut guard) = offscreen_raster_cache().lock() {
        if guard.len() >= MAX_OFFSCREEN_RASTER_CACHE {
            guard.clear();
        }
        guard.insert(key, image.clone());
    }
    Ok(image)
}

/// Like [`rasterize_with_context`], returning straight-alpha RGBA bytes for export pipelines.
pub fn rasterize_rgba_with_context(
    bytes: &[u8],
    width: u32,
    height: u32,
    ctx: &OffscreenContext,
) -> io::Result<RgbaImage> {
    let mut img = rasterize_with_context(bytes, width, height, ctx)?;
    for p in img.pixels_mut() {
        p.0.swap(0, 2);
    }
    Ok(img)
}

/// Audit and prepare a standalone SVG for offline delivery under `ctx`.
///
/// - When [`OffscreenSvgDelivery::OutlinePaths`] is requested, converts the parsed
///   `usvg::Tree` into a standalone `<svg>` whose `<text>` nodes are flattened into
///   real `<path>` glyph outlines while preserving `<title>` / `<desc>`, geometry,
///   gradients, clip-paths, transforms, opacities, and stroke/fill styles, then
///   re-audits the emitted SVG through the full safety envelope.
/// - When [`OffscreenSvgDelivery::AuthorizedEmbed`] is requested, keeps `<text>`
///   referencing authorized font family names without claiming font binaries are
///   embedded, and enforces `ctx.strict_fonts` against `ctx.fontdb`.
pub fn deliver_standalone_svg(
    bytes: &[u8],
    ctx: &OffscreenContext,
) -> io::Result<(String, Vec<ExportDiagnostic>)> {
    let options = safe_options_with_fontdb(ctx.fontdb.clone(), &ctx.default_font_family);
    prepare_with_options(bytes, 4096, 4096, options, |doc, tree, _scale| {
        let mut diagnostics = Vec::new();
        let (has_text_element, has_non_whitespace_text) = doc_text_stats(doc);

        match ctx.svg_delivery {
            OffscreenSvgDelivery::OutlinePaths => {
                let (outlined, outlined_text_paths) = serialize_outlined_svg(doc, tree);
                if has_non_whitespace_text && outlined_text_paths == 0 {
                    if ctx.strict_fonts {
                        return Err(io::Error::new(
                            io::ErrorKind::NotFound,
                            "严格字体模式中止 SVG 字形路径化：当前字体库无法解析文本字形轮廓",
                        ));
                    }
                    diagnostics.push(ExportDiagnostic {
                        code: "svg_outline_missing_glyphs",
                        severity: ExportDiagnosticSeverity::Warning,
                        message:
                            "SVG 包含非空 <text>，但当前字体库未能生成任何字形轮廓路径（可能缺少对应字体）"
                                .to_owned(),
                    });
                } else if has_text_element && outlined_text_paths > 0 {
                    if ctx.strict_fonts && tree_has_unrendered_non_whitespace_text(tree) {
                        return Err(io::Error::new(
                            io::ErrorKind::NotFound,
                            "严格字体模式中止 SVG 字形路径化：部分 <text> 在当前字体库中缺少字形轮廓",
                        ));
                    }
                    diagnostics.push(ExportDiagnostic {
                        code: "svg_outline_paths_selection",
                        severity: ExportDiagnosticSeverity::Info,
                        message:
                            "SVG 文本已转换为矢量字形路径（<path>）；<title>/<desc> 已保留，文字将不可选中"
                                .to_owned(),
                    });
                }

                // Re-audit the emitted outlined SVG with an empty fontdb to prove
                // it satisfies the full DTD/element/CSS/tree safety envelope and
                // requires no external resources or fonts.
                let verify_opts = safe_options_with_fontdb(
                    Arc::new(usvg::fontdb::Database::new()),
                    &ctx.default_font_family,
                );
                prepare_with_options(outlined.as_bytes(), 4096, 4096, verify_opts, |_, _, _| {
                    Ok(())
                })?;

                Ok((outlined, diagnostics))
            }
            OffscreenSvgDelivery::AuthorizedEmbed => {
                let text = std::str::from_utf8(bytes)
                    .map_err(|_| invalid_input("SVG must be UTF-8 text"))?
                    .to_owned();
                if has_text_element {
                    if ctx.strict_fonts
                        && has_non_whitespace_text
                        && (count_text_outline_paths(tree) == 0
                            || tree_has_unrendered_non_whitespace_text(tree))
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::NotFound,
                            "严格字体模式中止 SVG 交付：当前字体库无法解析部分或全部 <text> 字形",
                        ));
                    }
                    diagnostics.push(ExportDiagnostic {
                        code: "svg_authorized_family_reference",
                        severity: ExportDiagnosticSeverity::Info,
                        message:
                            "独立 SVG 保留 <text> 并仅引用已授权字体族名，未内嵌原始字体二进制文件"
                                .to_owned(),
                    });
                }
                Ok((text, diagnostics))
            }
        }
    })
}

fn doc_text_stats(doc: &roxmltree::Document) -> (bool, bool) {
    let mut has_text_element = false;
    let mut has_non_whitespace_text = false;
    for node in doc.descendants() {
        if node.is_element() && node.tag_name().name() == "text" {
            has_text_element = true;
            if node
                .descendants()
                .filter(|d| d.is_text())
                .filter_map(|d| d.text())
                .any(|t| !t.trim().is_empty())
            {
                has_non_whitespace_text = true;
            }
        }
    }
    (has_text_element, has_non_whitespace_text)
}

fn count_visible_paths_in_group(group: &usvg::Group) -> usize {
    let mut count = 0usize;
    for child in group.children() {
        match child {
            usvg::Node::Path(path) => {
                if path.is_visible() && path.data().segments().next().is_some() {
                    count += 1;
                }
            }
            usvg::Node::Group(sub) => {
                count += count_visible_paths_in_group(sub);
            }
            usvg::Node::Text(text) => {
                count += count_visible_paths_in_group(text.flattened());
            }
            usvg::Node::Image(_) => {}
        }
    }
    count
}

fn count_text_outline_paths(tree: &usvg::Tree) -> usize {
    fn walk(group: &usvg::Group) -> usize {
        let mut count = 0usize;
        for child in group.children() {
            match child {
                usvg::Node::Text(text) => {
                    count += count_visible_paths_in_group(text.flattened());
                }
                usvg::Node::Group(sub) => {
                    count += walk(sub);
                }
                usvg::Node::Path(_) | usvg::Node::Image(_) => {}
            }
        }
        count
    }
    walk(tree.root())
}

fn tree_has_unrendered_non_whitespace_text(tree: &usvg::Tree) -> bool {
    fn walk(group: &usvg::Group) -> bool {
        for child in group.children() {
            match child {
                usvg::Node::Text(text) => {
                    let has_non_ws = text.chunks().iter().any(|c| !c.text().trim().is_empty());
                    if has_non_ws && count_visible_paths_in_group(text.flattened()) == 0 {
                        return true;
                    }
                }
                usvg::Node::Group(sub) => {
                    if walk(sub) {
                        return true;
                    }
                }
                usvg::Node::Path(_) | usvg::Node::Image(_) => {}
            }
        }
        false
    }
    walk(tree.root())
}

#[derive(Default)]
struct SvgDefsRegistry {
    linear_ids: HashMap<usize, String>,
    radial_ids: HashMap<usize, String>,
    clip_ids: HashMap<usize, String>,
    defs_buf: String,
    next_linear: usize,
    next_radial: usize,
    next_clip: usize,
}

impl SvgDefsRegistry {
    fn register_linear_gradient(&mut self, lg: &Arc<usvg::LinearGradient>) -> String {
        let key = Arc::as_ptr(lg) as usize;
        if let Some(id) = self.linear_ids.get(&key) {
            return id.clone();
        }
        let id = format!("lg{}", self.next_linear);
        self.next_linear += 1;
        self.linear_ids.insert(key, id.clone());

        use std::fmt::Write as _;
        let _ = write!(
            self.defs_buf,
            "<linearGradient id=\"{id}\" gradientUnits=\"userSpaceOnUse\" x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\"",
            fmt_svg_num(lg.x1()),
            fmt_svg_num(lg.y1()),
            fmt_svg_num(lg.x2()),
            fmt_svg_num(lg.y2()),
        );
        append_gradient_base(lg, &mut self.defs_buf);
        self.defs_buf.push_str("</linearGradient>");
        id
    }

    fn register_radial_gradient(&mut self, rg: &Arc<usvg::RadialGradient>) -> String {
        let key = Arc::as_ptr(rg) as usize;
        if let Some(id) = self.radial_ids.get(&key) {
            return id.clone();
        }
        let id = format!("rg{}", self.next_radial);
        self.next_radial += 1;
        self.radial_ids.insert(key, id.clone());

        use std::fmt::Write as _;
        let _ = write!(
            self.defs_buf,
            "<radialGradient id=\"{id}\" gradientUnits=\"userSpaceOnUse\" cx=\"{}\" cy=\"{}\" r=\"{}\" fx=\"{}\" fy=\"{}\"",
            fmt_svg_num(rg.cx()),
            fmt_svg_num(rg.cy()),
            fmt_svg_num(rg.r().get()),
            fmt_svg_num(rg.fx()),
            fmt_svg_num(rg.fy()),
        );
        append_gradient_base(rg, &mut self.defs_buf);
        self.defs_buf.push_str("</radialGradient>");
        id
    }

    fn register_clip_path(&mut self, clip: &usvg::ClipPath) -> String {
        let key = clip as *const usvg::ClipPath as usize;
        if let Some(id) = self.clip_ids.get(&key) {
            return id.clone();
        }
        let id = format!("cp{}", self.next_clip);
        self.next_clip += 1;
        self.clip_ids.insert(key, id.clone());

        let nested_id = clip
            .clip_path()
            .map(|nested| self.register_clip_path(nested));
        let mut inner = String::new();
        for child in clip.root().children() {
            write_svg_node(child, true, self, &mut inner, None);
        }

        use std::fmt::Write as _;
        let _ = write!(self.defs_buf, "<clipPath id=\"{id}\"");
        if !clip.transform().is_identity() {
            append_transform_attr("transform", clip.transform(), &mut self.defs_buf);
        }
        if let Some(nested) = nested_id {
            let _ = write!(self.defs_buf, " clip-path=\"url(#{nested})\"");
        }
        self.defs_buf.push('>');
        self.defs_buf.push_str(&inner);
        self.defs_buf.push_str("</clipPath>");
        id
    }
}

fn append_gradient_base(base: &usvg::BaseGradient, out: &mut String) {
    use std::fmt::Write as _;
    if !base.transform().is_identity() {
        append_transform_attr("gradientTransform", base.transform(), out);
    }
    match base.spread_method() {
        usvg::SpreadMethod::Pad => {}
        usvg::SpreadMethod::Reflect => out.push_str(" spreadMethod=\"reflect\""),
        usvg::SpreadMethod::Repeat => out.push_str(" spreadMethod=\"repeat\""),
    }
    out.push('>');
    for stop in base.stops() {
        let c = stop.color();
        let _ = write!(
            out,
            "<stop offset=\"{}\" stop-color=\"#{:02x}{:02x}{:02x}\"",
            fmt_svg_num(stop.offset().get()),
            c.red,
            c.green,
            c.blue,
        );
        if stop.opacity().get() < 1.0 {
            let _ = write!(
                out,
                " stop-opacity=\"{}\"",
                fmt_svg_num(stop.opacity().get())
            );
        }
        out.push_str("/>");
    }
}

fn serialize_outlined_svg(doc: &roxmltree::Document, tree: &usvg::Tree) -> (String, usize) {
    let mut defs = SvgDefsRegistry::default();
    let mut body = String::new();
    let mut outlined_text_paths = 0usize;

    let root = tree.root();
    let root_needs_group =
        !root.transform().is_identity() || root.opacity().get() < 1.0 || root.clip_path().is_some();
    if root_needs_group {
        write_svg_group(
            root,
            false,
            &mut defs,
            &mut body,
            Some(&mut outlined_text_paths),
            false,
        );
    } else {
        for child in root.children() {
            write_svg_node(
                child,
                false,
                &mut defs,
                &mut body,
                Some(&mut outlined_text_paths),
            );
        }
    }

    let size = tree.size();
    let w = fmt_svg_num(size.width());
    let h = fmt_svg_num(size.height());
    let mut out = String::with_capacity(body.len() + defs.defs_buf.len() + 256);
    use std::fmt::Write as _;
    let _ = write!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\">"
    );
    append_metadata(doc, &mut out);
    if !defs.defs_buf.is_empty() {
        out.push_str("<defs>");
        out.push_str(&defs.defs_buf);
        out.push_str("</defs>");
    }
    out.push_str(&body);
    out.push_str("</svg>");
    (out, outlined_text_paths)
}

fn append_metadata(doc: &roxmltree::Document, out: &mut String) {
    for child in doc.root_element().children() {
        if !child.is_element() {
            continue;
        }
        let tag = child.tag_name().name();
        if tag == "title" || tag == "desc" {
            let mut content = String::new();
            for desc in child.descendants() {
                if desc.is_text()
                    && let Some(t) = desc.text()
                {
                    content.push_str(t);
                }
            }
            out.push('<');
            out.push_str(tag);
            out.push('>');
            push_xml_escaped(&content, out);
            out.push_str("</");
            out.push_str(tag);
            out.push('>');
        }
    }
}

fn write_svg_group(
    group: &usvg::Group,
    is_clip_path: bool,
    defs: &mut SvgDefsRegistry,
    out: &mut String,
    mut text_path_counter: Option<&mut usize>,
    inside_text_outline: bool,
) {
    if group.children().is_empty() {
        return;
    }
    let clip_id = group.clip_path().map(|c| defs.register_clip_path(c));
    let has_attrs = !group.transform().is_identity()
        || (!is_clip_path && group.opacity().get() < 1.0)
        || clip_id.is_some();

    if has_attrs {
        out.push_str("<g");
        if !group.transform().is_identity() {
            append_transform_attr("transform", group.transform(), out);
        }
        if !is_clip_path && group.opacity().get() < 1.0 {
            use std::fmt::Write as _;
            let _ = write!(out, " opacity=\"{}\"", fmt_svg_num(group.opacity().get()));
        }
        if let Some(ref id) = clip_id {
            use std::fmt::Write as _;
            let _ = write!(out, " clip-path=\"url(#{id})\"");
        }
        out.push('>');
    }

    for child in group.children() {
        if inside_text_outline {
            write_svg_text_outline_node(
                child,
                is_clip_path,
                defs,
                out,
                text_path_counter.as_deref_mut(),
            );
        } else {
            write_svg_node(
                child,
                is_clip_path,
                defs,
                out,
                text_path_counter.as_deref_mut(),
            );
        }
    }

    if has_attrs {
        out.push_str("</g>");
    }
}

fn write_svg_node(
    node: &usvg::Node,
    is_clip_path: bool,
    defs: &mut SvgDefsRegistry,
    out: &mut String,
    text_path_counter: Option<&mut usize>,
) {
    match node {
        usvg::Node::Group(group) => {
            write_svg_group(group, is_clip_path, defs, out, text_path_counter, false);
        }
        usvg::Node::Path(path) => {
            write_svg_path(path, is_clip_path, defs, out, None);
        }
        usvg::Node::Text(text) => {
            write_svg_group(
                text.flattened(),
                is_clip_path,
                defs,
                out,
                text_path_counter,
                true,
            );
        }
        usvg::Node::Image(_) => {}
    }
}

fn write_svg_text_outline_node(
    node: &usvg::Node,
    is_clip_path: bool,
    defs: &mut SvgDefsRegistry,
    out: &mut String,
    text_path_counter: Option<&mut usize>,
) {
    match node {
        usvg::Node::Group(group) => {
            write_svg_group(group, is_clip_path, defs, out, text_path_counter, true);
        }
        usvg::Node::Path(path) => {
            write_svg_path(path, is_clip_path, defs, out, text_path_counter);
        }
        usvg::Node::Text(text) => {
            write_svg_group(
                text.flattened(),
                is_clip_path,
                defs,
                out,
                text_path_counter,
                true,
            );
        }
        usvg::Node::Image(_) => {}
    }
}

fn write_svg_path(
    path: &usvg::Path,
    is_clip_path: bool,
    defs: &mut SvgDefsRegistry,
    out: &mut String,
    text_path_counter: Option<&mut usize>,
) {
    let d = format_path_data(path.data());
    if d.is_empty() {
        return;
    }

    if path.is_visible()
        && let Some(counter) = text_path_counter
    {
        *counter += 1;
    }

    use std::fmt::Write as _;
    let _ = write!(out, "<path d=\"{d}\"");

    if is_clip_path {
        if path
            .fill()
            .is_some_and(|f| f.rule() == usvg::FillRule::EvenOdd)
        {
            out.push_str(" clip-rule=\"evenodd\"");
        }
    } else {
        if let Some(fill) = path.fill() {
            append_paint_attr("fill", fill.paint(), defs, out);
            if fill.opacity().get() < 1.0 {
                let _ = write!(
                    out,
                    " fill-opacity=\"{}\"",
                    fmt_svg_num(fill.opacity().get())
                );
            }
            if fill.rule() == usvg::FillRule::EvenOdd {
                out.push_str(" fill-rule=\"evenodd\"");
            }
        } else {
            out.push_str(" fill=\"none\"");
        }

        if let Some(stroke) = path.stroke() {
            append_paint_attr("stroke", stroke.paint(), defs, out);
            if stroke.opacity().get() < 1.0 {
                let _ = write!(
                    out,
                    " stroke-opacity=\"{}\"",
                    fmt_svg_num(stroke.opacity().get())
                );
            }
            let _ = write!(
                out,
                " stroke-width=\"{}\"",
                fmt_svg_num(stroke.width().get())
            );
            match stroke.linecap() {
                usvg::LineCap::Butt => {}
                usvg::LineCap::Round => out.push_str(" stroke-linecap=\"round\""),
                usvg::LineCap::Square => out.push_str(" stroke-linecap=\"square\""),
            }
            match stroke.linejoin() {
                usvg::LineJoin::Miter => {}
                usvg::LineJoin::MiterClip => out.push_str(" stroke-linejoin=\"miter-clip\""),
                usvg::LineJoin::Round => out.push_str(" stroke-linejoin=\"round\""),
                usvg::LineJoin::Bevel => out.push_str(" stroke-linejoin=\"bevel\""),
            }
            if (stroke.miterlimit().get() - 4.0).abs() > 1e-4 {
                let _ = write!(
                    out,
                    " stroke-miterlimit=\"{}\"",
                    fmt_svg_num(stroke.miterlimit().get())
                );
            }
            if let Some(dashes) = stroke.dasharray()
                && !dashes.is_empty()
            {
                out.push_str(" stroke-dasharray=\"");
                for (i, dash) in dashes.iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    out.push_str(&fmt_svg_num(*dash));
                }
                out.push('"');
            }
            if stroke.dashoffset().abs() > 1e-4 {
                let _ = write!(
                    out,
                    " stroke-dashoffset=\"{}\"",
                    fmt_svg_num(stroke.dashoffset())
                );
            }
        }

        if path.paint_order() == usvg::PaintOrder::StrokeAndFill {
            out.push_str(" paint-order=\"stroke\"");
        }
        if !path.is_visible() {
            out.push_str(" visibility=\"hidden\"");
        }
    }

    out.push_str("/>");
}

fn append_paint_attr(
    attr: &str,
    paint: &usvg::Paint,
    defs: &mut SvgDefsRegistry,
    out: &mut String,
) {
    use std::fmt::Write as _;
    match paint {
        usvg::Paint::Color(c) => {
            let _ = write!(
                out,
                " {attr}=\"#{:02x}{:02x}{:02x}\"",
                c.red, c.green, c.blue
            );
        }
        usvg::Paint::LinearGradient(lg) => {
            let id = defs.register_linear_gradient(lg);
            let _ = write!(out, " {attr}=\"url(#{id})\"");
        }
        usvg::Paint::RadialGradient(rg) => {
            let id = defs.register_radial_gradient(rg);
            let _ = write!(out, " {attr}=\"url(#{id})\"");
        }
        usvg::Paint::Pattern(_) => {
            let _ = write!(out, " {attr}=\"none\"");
        }
    }
}

fn append_transform_attr(attr: &str, ts: Transform, out: &mut String) {
    use std::fmt::Write as _;
    let _ = write!(
        out,
        " {attr}=\"matrix({} {} {} {} {} {})\"",
        fmt_svg_num(ts.sx),
        fmt_svg_num(ts.ky),
        fmt_svg_num(ts.kx),
        fmt_svg_num(ts.sy),
        fmt_svg_num(ts.tx),
        fmt_svg_num(ts.ty),
    );
}

fn format_path_data(path: &usvg::tiny_skia_path::Path) -> String {
    use std::fmt::Write as _;
    use usvg::tiny_skia_path::PathSegment;

    let mut d = String::new();
    for seg in path.segments() {
        if !d.is_empty() {
            d.push(' ');
        }
        match seg {
            PathSegment::MoveTo(p) => {
                let _ = write!(d, "M{} {}", fmt_svg_num(p.x), fmt_svg_num(p.y));
            }
            PathSegment::LineTo(p) => {
                let _ = write!(d, "L{} {}", fmt_svg_num(p.x), fmt_svg_num(p.y));
            }
            PathSegment::QuadTo(p1, p) => {
                let _ = write!(
                    d,
                    "Q{} {} {} {}",
                    fmt_svg_num(p1.x),
                    fmt_svg_num(p1.y),
                    fmt_svg_num(p.x),
                    fmt_svg_num(p.y)
                );
            }
            PathSegment::CubicTo(p1, p2, p) => {
                let _ = write!(
                    d,
                    "C{} {} {} {} {} {}",
                    fmt_svg_num(p1.x),
                    fmt_svg_num(p1.y),
                    fmt_svg_num(p2.x),
                    fmt_svg_num(p2.y),
                    fmt_svg_num(p.x),
                    fmt_svg_num(p.y)
                );
            }
            PathSegment::Close => {
                d.push('Z');
            }
        }
    }
    d
}

fn fmt_svg_num(v: f32) -> String {
    if !v.is_finite() || v.abs() < 1e-6 {
        return "0".to_owned();
    }
    let s = format!("{v:.4}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" || trimmed.is_empty() {
        "0".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn push_xml_escaped(text: &str, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
}

fn prepare<T>(
    bytes: &[u8],
    width: u32,
    height: u32,
    render: impl FnOnce(&roxmltree::Document, &usvg::Tree, f32) -> io::Result<T>,
) -> io::Result<T> {
    prepare_with_options(bytes, width, height, safe_options(), render)
}

fn prepare_with_options<T>(
    bytes: &[u8],
    width: u32,
    height: u32,
    options: usvg::Options<'static>,
    render: impl FnOnce(&roxmltree::Document, &usvg::Tree, f32) -> io::Result<T>,
) -> io::Result<T> {
    check_target(width, height)?;
    if bytes.is_empty() {
        return Err(invalid_input("SVG input is empty"));
    }
    if bytes.len() > MAX_SVG_BYTES {
        return Err(invalid_input("SVG input exceeds the size limit"));
    }
    if bytes.starts_with(&[0x1f, 0x8b]) {
        return Err(invalid_input("compressed SVGZ input is not accepted"));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| invalid_input("SVG must be UTF-8 text"))?;

    // Parse with DTD disabled: usvg's own entry point allows DTD and would
    // expand internal entities, so we parse strictly ourselves and hand the
    // document to usvg afterwards.
    let doc = roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: MAX_XML_NODES,
            ..Default::default()
        },
    )
    .map_err(map_xml_error)?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        return Err(invalid_input("root element is not <svg>"));
    }

    audit_source(&doc)?;
    let tree = usvg::Tree::from_xmltree(&doc, &options).map_err(map_usvg_error)?;
    let scale = fit_scale(tree.size(), width, height);
    audit_tree(&tree, scale)?;
    render(&doc, &tree, scale)
}

/// Editor requests in SVG user coordinates. Text y is the alphabetic baseline.
#[derive(Debug)]
pub enum Primitive {
    Rect {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: u32,
    },
    Line {
        start: (f32, f32),
        end: (f32, f32),
        stroke: f32,
        color: u32,
    },
    Text {
        x: f32,
        y: f32,
        size: f32,
        color: u32,
        text: String,
    },
}
#[derive(Debug)]
pub struct Scene {
    pub width: f32,
    pub height: f32,
    pub items: Vec<Primitive>,
}
pub enum Preview {
    Native(Scene),
    Bitmap(RgbaImage),
}

/// Keep composite effects together. A single unsupported attribute sends the
/// entire audited scene to resvg, preserving compositing and document order.
pub fn preview(path: &Path, width: u32, height: u32) -> io::Result<Preview> {
    prepare(&read_svg(path)?, width, height, |doc, tree, scale| {
        if let Some(scene) = simple_scene(doc.root_element(), scale) {
            Ok(Preview::Native(scene))
        } else {
            render_tree(tree, width, height, scale).map(Preview::Bitmap)
        }
    })
}

/// Like [`preview`], injecting the caller's [`OffscreenContext`] font library and
/// background settings. When the context supplies a custom `fontdb` and the SVG
/// contains `<text>`, rasterizes through `resvg` so bundled fonts render accurately.
pub fn preview_with_context(
    path: &Path,
    width: u32,
    height: u32,
    ctx: &OffscreenContext,
) -> io::Result<Preview> {
    let bytes = read_svg(path)?;
    let options = safe_options_with_fontdb(ctx.fontdb.clone(), &ctx.default_font_family);
    prepare_with_options(&bytes, width, height, options, |doc, tree, scale| {
        let has_text = doc
            .descendants()
            .any(|n| n.is_element() && n.tag_name().name() == "text");
        if !(ctx.has_custom_fontdb && has_text)
            && ctx.target_background.is_none()
            && let Some(scene) = simple_scene(doc.root_element(), scale)
        {
            Ok(Preview::Native(scene))
        } else {
            render_tree_with_bg(tree, width, height, scale, ctx.target_background)
                .map(Preview::Bitmap)
        }
    })
}

/// Like [`preview_at_density`], injecting an explicit [`OffscreenContext`].
pub fn preview_at_density_with_context(
    path: &Path,
    width: u32,
    height: u32,
    density: f32,
    ctx: &OffscreenContext,
) -> io::Result<(Preview, (f32, f32))> {
    let bytes = read_svg(path)?;
    let options = safe_options_with_fontdb(ctx.fontdb.clone(), &ctx.default_font_family);
    prepare_with_options(&bytes, width, height, options, |doc, tree, fit| {
        let logical = (tree.size().width().max(1.0), tree.size().height().max(1.0));
        let has_text = doc
            .descendants()
            .any(|n| n.is_element() && n.tag_name().name() == "text");
        if !(ctx.has_custom_fontdb && has_text)
            && ctx.target_background.is_none()
            && let Some(scene) = simple_scene(doc.root_element(), fit)
        {
            Ok((Preview::Native(scene), logical))
        } else {
            let eff_density = if density.is_finite() && density > 0.0 {
                density
            } else {
                ctx.scale
            };
            let scale = fit.min(eff_density.clamp(1.0, 6.0));
            audit_tree(tree, scale)?;
            render_tree_with_bg(tree, width, height, scale, ctx.target_background)
                .map(|bmp| (Preview::Bitmap(bmp), logical))
        }
    })
}

/// Like [`preview`], but caps bitmap rasterization at `density` (clamped to `1..=6`)
/// and returns the SVG's intrinsic CSS dimensions `(width, height)` separately so small
/// `.svg` icons stay crisp without being blown up to the max bounding box.
pub fn preview_at_density(
    path: &Path,
    width: u32,
    height: u32,
    density: f32,
) -> io::Result<(Preview, (f32, f32))> {
    prepare(&read_svg(path)?, width, height, |doc, tree, fit| {
        let logical = (tree.size().width().max(1.0), tree.size().height().max(1.0));
        if let Some(scene) = simple_scene(doc.root_element(), fit) {
            Ok((Preview::Native(scene), logical))
        } else {
            let scale = fit.min(density.clamp(1.0, 6.0));
            audit_tree(tree, scale)?;
            render_tree(tree, width, height, scale).map(|bmp| (Preview::Bitmap(bmp), logical))
        }
    })
}
fn simple_scene(root: roxmltree::Node, scale: f32) -> Option<Scene> {
    fn attrs(n: roxmltree::Node, keys: &[&str]) -> bool {
        n.attributes()
            .all(|a| a.namespace().is_none() && keys.contains(&a.name()))
    }
    fn num(n: roxmltree::Node, key: &str, default: f32) -> Option<f32> {
        let v = n
            .attribute(key)
            .map_or(Some(default), |v| v.parse::<f32>().ok())?;
        (v.abs() <= 100000.).then_some(v)
    }
    fn paint(v: &str) -> Option<u32> {
        let hex = v.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(hex, 16).ok()
    }
    if !attrs(root, &["width", "height"]) {
        return None;
    }
    let width = num(root, "width", 0.)?;
    let height = num(root, "height", 0.)?;
    if width <= 0. || height <= 0. {
        return None;
    }
    let mut items = Vec::new();
    for n in root.children().filter(roxmltree::Node::is_element) {
        if items.len() >= 512
            || n.children().any(|c| c.is_element())
            || n.tag_name().namespace() != root.tag_name().namespace()
        {
            return None;
        }
        let x = num(n, "x", 0.)?;
        let y = num(n, "y", 0.)?;
        let fill = || paint(n.attribute("fill").unwrap_or("#000000"));
        let item = match n.tag_name().name() {
            "rect" if attrs(n, &["x", "y", "width", "height", "fill"]) => {
                let w = num(n, "width", 0.)?;
                let h = num(n, "height", 0.)?;
                if w <= 0. || h <= 0. {
                    return None;
                }
                Primitive::Rect {
                    x,
                    y,
                    width: w,
                    height: h,
                    color: fill()?,
                }
            }
            "line" if attrs(n, &["x1", "x2", "y1", "y2", "stroke", "stroke-width"]) => {
                let stroke = num(n, "stroke-width", 1.)?;
                if stroke <= 0. || stroke * scale > 128. {
                    return None;
                }
                Primitive::Line {
                    start: (num(n, "x1", 0.)?, num(n, "y1", 0.)?),
                    end: (num(n, "x2", 0.)?, num(n, "y2", 0.)?),
                    stroke,
                    color: paint(n.attribute("stroke")?)?,
                }
            }
            "text" if attrs(n, &["x", "y", "font-size", "fill"]) => {
                let size = num(n, "font-size", 16.)?;
                let text = n.text()?;
                if n.children().count() != 1
                    || !(1.0..=256.).contains(&(size * scale))
                    || text.len() > 1024
                    || text.contains(['\n', '\r', '\t'])
                    || text.contains("  ")
                    || text.trim() != text
                {
                    return None;
                }
                Primitive::Text {
                    x,
                    y,
                    size,
                    color: fill()?,
                    text: text.into(),
                }
            }
            _ => return None,
        };
        items.push(item);
    }
    (!items.is_empty() && scale <= 100.).then_some(Scene {
        width,
        height,
        items,
    })
}

#[cfg(test)]
#[test]
fn native_text_and_geometry_preserve_order_and_fallback() {
    let xml = r##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="80"><rect width="200" height="80" fill="#123456"/><line x2="99" y2="22" stroke="#ffffff"/><text x="10" y="30">中文</text></svg>"##;
    let parse = |s: &str| {
        prepare(s.as_bytes(), 400, 160, |doc, _, scale| {
            Ok(simple_scene(doc.root_element(), scale))
        })
        .unwrap()
    };
    let scene = parse(xml).unwrap();
    assert!(
        matches!(scene.items.as_slice(),[Primitive::Rect{color:0x123456,..},Primitive::Line{..},Primitive::Text{text,..}] if text=="中文")
    );
    assert!(parse(&xml.replace("<rect ", "<rect rx=\"5\" ")).is_none());
}
/// Validate the requested render target before any work happens, including
/// explicit integer-overflow guards on pixel count and RGBA buffer byte size.
fn check_target(width: u32, height: u32) -> io::Result<()> {
    if width == 0 || height == 0 {
        return Err(invalid_input("render target size must be positive"));
    }
    if width > MAX_RENDER_SIDE || height > MAX_RENDER_SIDE {
        return Err(invalid_input("render target side exceeds the limit"));
    }
    let pixels = u64::from(width)
        .checked_mul(u64::from(height))
        .ok_or_else(|| invalid_input("render target pixel count overflows"))?;
    if pixels > MAX_RENDER_PIXELS {
        return Err(invalid_input("render target pixel count exceeds the limit"));
    }
    let bytes = pixels
        .checked_mul(4)
        .ok_or_else(|| invalid_input("render target byte size overflows"))?;
    if usize::try_from(bytes).is_err() {
        return Err(invalid_input(
            "render target byte size exceeds addressable memory",
        ));
    }
    Ok(())
}

/// Static audit of the parsed source document: depth, counts, forbidden
/// elements/attributes and a conservative `<use>` expansion budget.
fn audit_source(doc: &roxmltree::Document) -> io::Result<()> {
    let mut elements = 0usize;
    let mut uses = 0usize;
    let mut markers = 0usize;
    let mut depths: HashMap<roxmltree::NodeId, usize> = HashMap::new();
    let mut ids: HashMap<&str, roxmltree::NodeId> = HashMap::new();

    for node in doc.descendants() {
        if node.is_pi() {
            // xml-stylesheet and friends can point at external resources.
            return Err(invalid_input("processing instructions are not accepted"));
        }
        if !node.is_element() {
            continue;
        }
        elements += 1;
        if elements > MAX_SOURCE_ELEMENTS {
            return Err(invalid_input("SVG source element count exceeds the limit"));
        }
        let depth = match node.parent() {
            Some(parent) if parent.is_element() => {
                depths.get(&parent.id()).copied().unwrap_or(0) + 1
            }
            _ => 1,
        };
        if depth > MAX_DEPTH {
            return Err(invalid_input("SVG nesting depth exceeds the limit"));
        }
        depths.insert(node.id(), depth);

        let name = node.tag_name().name();
        match name {
            // Nested raster/SVG images and active content are forbidden.
            "image" | "script" | "foreignObject" => {
                return Err(invalid_input("forbidden SVG element"));
            }
            "use" => {
                uses += 1;
                if uses > MAX_USE {
                    return Err(invalid_input("SVG <use> count exceeds the limit"));
                }
            }
            "marker" => {
                markers += 1;
                if markers > MAX_MARKERS {
                    return Err(invalid_input("SVG <marker> count exceeds the limit"));
                }
            }
            _ => {}
        }
        if let Some(id) = node.attribute("id") {
            ids.entry(id).or_insert(node.id());
        }
        for attr in node.attributes() {
            let attr_name = attr.name();
            let value = attr.value();
            if attr_name == "href" {
                // Only internal fragment references may remain; this covers
                // use, feImage, gradients, patterns and textPath alike.
                if !value.starts_with('#') {
                    return Err(invalid_input("external SVG resource reference"));
                }
            } else if attr_name == "d" || attr_name == "points" {
                if value.len() > MAX_PATH_DATA {
                    return Err(invalid_input("SVG path data exceeds the limit"));
                }
            } else if attr_name.len() > 2
                && attr_name.starts_with("on")
                && attr_name.as_bytes()[2].is_ascii_alphabetic()
            {
                return Err(invalid_input("event handler attributes are not accepted"));
            }
            if contains_external_css(value) {
                return Err(invalid_input("external CSS resource reference"));
            }
        }
        if name == "style" {
            for child in node.children() {
                if child.text().is_some_and(contains_external_css) {
                    return Err(invalid_input("external CSS resource reference"));
                }
            }
        }
    }

    check_use_expansion(doc, &ids)
}

/// Reject CSS constructs that could reach external resources or run code.
/// Only `url(#fragment)` paint/filter references are allowed.
fn contains_external_css(css: &str) -> bool {
    let lower = css.to_ascii_lowercase();
    if lower.contains("@import") || lower.contains("expression(") || lower.contains("image-set(") {
        return true;
    }
    let mut rest = lower.as_str();
    while let Some(pos) = rest.find("url(") {
        rest = &rest[pos + 4..];
        let trimmed = rest.trim_start_matches([' ', '\t', '\n', '\r', '\u{c}', '"', '\'']);
        if !trimmed.starts_with('#') {
            return true;
        }
    }
    false
}

/// Bound `<use>` expansion before usvg performs it.
///
/// Computes the expanded element count with memoization and cycle detection:
/// a `<use>` contributes the expanded size of its fragment target, any other
/// element contributes one plus its children. Unresolved references count as
/// one (they render nothing). Recursive references and budgets are rejected.
fn check_use_expansion(
    doc: &roxmltree::Document,
    ids: &HashMap<&str, roxmltree::NodeId>,
) -> io::Result<()> {
    fn expanded(
        doc: &roxmltree::Document,
        ids: &HashMap<&str, roxmltree::NodeId>,
        memo: &mut HashMap<roxmltree::NodeId, u64>,
        visiting: &mut HashSet<roxmltree::NodeId>,
        node: roxmltree::Node,
    ) -> io::Result<u64> {
        if let Some(&value) = memo.get(&node.id()) {
            return Ok(value);
        }
        if !visiting.insert(node.id()) {
            return Err(invalid_input("recursive SVG <use> reference"));
        }
        let total = if node.tag_name().name() == "use" {
            match node
                .attribute("href")
                .and_then(|href| href.strip_prefix('#'))
                .and_then(|id| ids.get(id))
                .and_then(|&id| doc.get_node(id))
            {
                Some(target) => expanded(doc, ids, memo, visiting, target)?,
                None => 1,
            }
        } else {
            let mut total = 1u64;
            for child in node.children() {
                if child.is_element() {
                    total = total.saturating_add(expanded(doc, ids, memo, visiting, child)?);
                    if total > MAX_EXPANDED_NODES {
                        return Err(invalid_input("SVG <use> expansion exceeds the node budget"));
                    }
                }
            }
            total
        };
        if total > MAX_EXPANDED_NODES {
            return Err(invalid_input("SVG <use> expansion exceeds the node budget"));
        }
        visiting.remove(&node.id());
        memo.insert(node.id(), total);
        Ok(total)
    }

    let mut memo = HashMap::new();
    let mut visiting = HashSet::new();
    expanded(doc, ids, &mut memo, &mut visiting, doc.root_element())?;
    Ok(())
}

/// usvg options with every external-resource channel closed.
// Only the two in-process generators call this. All image resolvers
// are disabled. External SVG inputs must still pass prepare/audit_source.
pub(crate) fn generated_pixels_with_size(
    svg: &str,
    density: f32,
) -> Option<(RgbaImage, (f32, f32))> {
    generated_pixels_with_size_and_fontdb(svg, density, crate::shared_fontdb(), "Microsoft YaHei")
}

pub(crate) fn generated_pixels_with_size_and_fontdb(
    svg: &str,
    density: f32,
    fontdb: std::sync::Arc<usvg::fontdb::Database>,
    default_family: &str,
) -> Option<(RgbaImage, (f32, f32))> {
    generated_pixels_with_size_fontdb_and_bg(svg, density, fontdb, default_family, None)
}

pub(crate) fn generated_pixels_with_size_fontdb_and_bg(
    svg: &str,
    density: f32,
    fontdb: std::sync::Arc<usvg::fontdb::Database>,
    default_family: &str,
    target_background: Option<[u8; 4]>,
) -> Option<(RgbaImage, (f32, f32))> {
    if svg.len() > MAX_SVG_BYTES {
        return None;
    }
    let options = usvg::Options {
        resources_dir: None,
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        fontdb,
        font_family: if default_family.is_empty() {
            "Microsoft YaHei".to_owned()
        } else {
            default_family.to_owned()
        },
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_str(svg, &options).ok()?;
    let logical = (tree.size().width().max(1.0), tree.size().height().max(1.0));
    let scale = fit_scale(tree.size(), 4096, 3072).min(density.clamp(0.1, 6.0));
    audit_tree(&tree, scale).ok()?;
    let mut image = render_tree_with_bg(&tree, 4096, 3072, scale, target_background).ok()?;
    for p in image.pixels_mut() {
        p.0.swap(0, 2);
    }
    Some((image, logical))
}

/// Build or reuse a keyed `fontdb::Database` containing system fonts plus the
/// active theme's bundled font blobs so `resvg` renders matching glyphs.
pub(crate) fn fontdb_with_blobs(
    font_hash: [u8; 32],
    blobs: &[crate::render_style::DiagramFontBlob],
) -> std::sync::Arc<usvg::fontdb::Database> {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    if blobs.is_empty() {
        return crate::shared_fontdb();
    }
    static CACHE: OnceLock<Mutex<HashMap<[u8; 32], Arc<usvg::fontdb::Database>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(&font_hash)
    {
        return hit.clone();
    }
    let mut db = usvg::fontdb::Database::new();
    db.load_system_fonts();
    for blob in blobs {
        db.load_font_source(usvg::fontdb::Source::Binary(blob.bytes.clone()));
    }
    db.set_sans_serif_family("Microsoft YaHei");
    db.set_serif_family("SimSun");
    db.set_monospace_family("Consolas");
    let arc = Arc::new(db);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 8 {
            guard.clear();
        }
        guard.insert(font_hash, arc.clone());
    }
    arc
}

pub(crate) fn generated_pixels(svg: &str, density: f32) -> Option<RgbaImage> {
    generated_pixels_with_size(svg, density).map(|(img, _)| img)
}

/// Full XML/DTD/element/CSS-audited SVG rasterization at `density` (clamped to `1..=6`),
/// returning straight-alpha RGBA pixels alongside the SVG's intrinsic CSS dimensions.
pub(crate) fn audited_pixels_with_size(
    bytes: &[u8],
    density: f32,
    max_w: u32,
    max_h: u32,
) -> io::Result<(RgbaImage, (f32, f32))> {
    prepare(bytes, max_w, max_h, |_, tree, fit| {
        let logical = (tree.size().width().max(1.0), tree.size().height().max(1.0));
        let scale = fit.min(density.clamp(1.0, 6.0));
        audit_tree(tree, scale)?;
        let mut image = render_tree(tree, max_w, max_h, scale)?;
        for p in image.pixels_mut() {
            p.0.swap(0, 2);
        }
        Ok((image, logical))
    })
}

pub(crate) fn audited_pixels_with_size_and_context(
    bytes: &[u8],
    density: f32,
    max_w: u32,
    max_h: u32,
    ctx: &OffscreenContext,
) -> io::Result<(RgbaImage, (f32, f32))> {
    let options = safe_options_with_fontdb(ctx.fontdb.clone(), &ctx.default_font_family);
    prepare_with_options(bytes, max_w, max_h, options, |_, tree, fit| {
        let logical = (tree.size().width().max(1.0), tree.size().height().max(1.0));
        let scale = fit.min(density.clamp(1.0, 6.0));
        audit_tree(tree, scale)?;
        let mut image = render_tree_with_bg(tree, max_w, max_h, scale, ctx.target_background)?;
        for p in image.pixels_mut() {
            p.0.swap(0, 2);
        }
        Ok((image, logical))
    })
}

fn safe_options() -> usvg::Options<'static> {
    safe_options_with_fontdb(crate::shared_fontdb(), "Microsoft YaHei")
}

fn safe_options_with_fontdb(
    fontdb: Arc<usvg::fontdb::Database>,
    default_family: &str,
) -> usvg::Options<'static> {
    usvg::Options {
        resources_dir: None,
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        fontdb,
        // Chinese-friendly default for SVG <text> without explicit font-family.
        font_family: if default_family.trim().is_empty() {
            "Microsoft YaHei".to_owned()
        } else {
            default_family.to_owned()
        },
        ..usvg::Options::default()
    }
}

/// Uniform scale that fits the tree size into the target box.
fn fit_scale(size: usvg::Size, width: u32, height: u32) -> f32 {
    (width as f32 / size.width()).min(height as f32 / size.height())
}

/// Audit the converted render tree: node count, depth and filter workload.
/// `scale` is the device scale used for rendering, so filter regions can be
/// estimated in output pixels. Subroots (clip paths, masks, feImage) are
/// included in the walk.
fn audit_tree(tree: &usvg::Tree, scale: f32) -> io::Result<()> {
    let mut nodes = 0usize;
    let mut primitives = 0usize;
    let mut filter_work = 0.0f64;
    let mut stack: Vec<(&usvg::Group, usize)> = vec![(tree.root(), 1)];
    while let Some((group, depth)) = stack.pop() {
        if depth > MAX_TREE_DEPTH {
            return Err(invalid_input("SVG render tree depth exceeds the limit"));
        }
        nodes += 1;
        if nodes > MAX_TREE_NODES {
            return Err(invalid_input(
                "SVG render tree node count exceeds the limit",
            ));
        }
        if !group.filters().is_empty() {
            let mut group_primitives = 0usize;
            for filter in group.filters() {
                group_primitives += filter.primitives().len();
            }
            primitives += group_primitives;
            if primitives > MAX_FILTER_PRIMITIVES {
                return Err(invalid_input(
                    "SVG filter primitive count exceeds the limit",
                ));
            }
            // The layer bbox already includes filter regions, in canvas units.
            let bbox = group.abs_layer_bounding_box();
            let area = f64::from(bbox.width())
                * f64::from(scale)
                * f64::from(bbox.height())
                * f64::from(scale);
            filter_work += area * group_primitives as f64;
            if filter_work > MAX_FILTER_WORK {
                return Err(invalid_input("SVG filter workload exceeds the limit"));
            }
        }
        for child in group.children() {
            match child {
                usvg::Node::Group(sub) => stack.push((sub.as_ref(), depth + 1)),
                // <image> is rejected in the source audit; this is a second
                // layer against nested images reaching the renderer.
                usvg::Node::Image(_) => {
                    return Err(invalid_input("nested image in SVG render tree"));
                }
                usvg::Node::Path(_) | usvg::Node::Text(_) => {
                    nodes += 1;
                    if nodes > MAX_TREE_NODES {
                        return Err(invalid_input(
                            "SVG render tree node count exceeds the limit",
                        ));
                    }
                }
            }
            // Equivalent to `usvg::Node::subroots` in usvg 0.46 (see
            // `tree/mod.rs`): its closure cannot let tree references escape,
            // so push the same subroots directly with an explicit lifetime.
            push_subroots(child, depth + 1, &mut stack);
        }
    }
    Ok(())
}

/// Push every direct subroot owned by `node` onto the audit stack at `depth`.
///
/// This mirrors `usvg::Node::subroots` (usvg 0.46) exactly: a group's clip
/// path (and nested clip of that clip), mask (and nested mask), and every
/// `feImage` primitive; a path's fill and stroke pattern roots; an embedded
/// SVG image's root; and a text node's flattened group. Only direct subroots
/// are collected here; the walk stays iterative and the depth check on each
/// popped group bounds it.
fn push_subroots<'a>(
    node: &'a usvg::Node,
    depth: usize,
    stack: &mut Vec<(&'a usvg::Group, usize)>,
) {
    match node {
        usvg::Node::Group(group) => {
            if let Some(clip) = group.clip_path() {
                stack.push((clip.root(), depth));
                if let Some(nested) = clip.clip_path() {
                    stack.push((nested.root(), depth));
                }
            }
            if let Some(mask) = group.mask() {
                stack.push((mask.root(), depth));
                if let Some(nested) = mask.mask() {
                    stack.push((nested.root(), depth));
                }
            }
            for filter in group.filters() {
                for primitive in filter.primitives() {
                    if let usvg::filter::Kind::Image(image) = primitive.kind() {
                        stack.push((image.root(), depth));
                    }
                }
            }
        }
        usvg::Node::Path(path) => {
            if let Some(usvg::Paint::Pattern(pattern)) = path.fill().map(|fill| fill.paint()) {
                stack.push((pattern.root(), depth));
            }
            if let Some(usvg::Paint::Pattern(pattern)) = path.stroke().map(|stroke| stroke.paint())
            {
                stack.push((pattern.root(), depth));
            }
        }
        usvg::Node::Image(image) => {
            if let usvg::ImageKind::SVG(tree) = image.kind() {
                stack.push((tree.root(), depth));
            }
        }
        usvg::Node::Text(text) => stack.push((text.flattened(), depth)),
    }
}

/// Render the audited tree and convert premultiplied RGBA to straight BGRA.
fn render_tree(tree: &usvg::Tree, width: u32, height: u32, scale: f32) -> io::Result<RgbaImage> {
    render_tree_with_bg(tree, width, height, scale, None)
}

/// Render the audited tree, optionally compositing over `target_background` (`[r, g, b, a]`),
/// and convert premultiplied RGBA to straight BGRA.
fn render_tree_with_bg(
    tree: &usvg::Tree,
    width: u32,
    height: u32,
    scale: f32,
    target_background: Option<[u8; 4]>,
) -> io::Result<RgbaImage> {
    let size = tree.size();
    let out_width = ((size.width() * scale).round() as u32).clamp(1, width);
    let out_height = ((size.height() * scale).round() as u32).clamp(1, height);
    check_target(out_width, out_height)?;
    let mut pixmap = Pixmap::new(out_width, out_height)
        .ok_or_else(|| invalid_input("render target allocation failed"))?;
    if let Some([r, g, b, a]) = target_background
        && a > 0
    {
        pixmap.fill(resvg::tiny_skia::Color::from_rgba8(r, g, b, a));
    }
    resvg::render(
        tree,
        Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );

    let mut data = pixmap.data().to_vec();
    for pixel in data.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        if alpha > 0 && alpha < 255 {
            for channel in &mut pixel[..3] {
                *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
        pixel.swap(0, 2);
    }
    RgbaImage::from_raw(out_width, out_height, data)
        .ok_or_else(|| io::Error::other("render buffer size mismatch"))
}

fn map_xml_error(err: roxmltree::Error) -> io::Error {
    match err {
        roxmltree::Error::NodesLimitReached => {
            invalid_input("SVG XML node count exceeds the limit")
        }
        _ => io::Error::new(io::ErrorKind::InvalidData, err),
    }
}

fn map_usvg_error(err: usvg::Error) -> io::Error {
    match err {
        usvg::Error::ElementsLimitReached => invalid_input("SVG element count exceeds the limit"),
        usvg::Error::NotAnUtf8Str | usvg::Error::MalformedGZip | usvg::Error::InvalidSize => {
            invalid_input("SVG has no valid size or encoding")
        }
        usvg::Error::ParsingFailed(inner) => io::Error::new(io::ErrorKind::InvalidData, inner),
    }
}

fn invalid_input(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    /// Unique temp directory removed on drop; never touches the repository.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "papyrus-vector-{tag}-{}-{nanos}-{sequence}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            TempDir(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const SVG_NS: &str = "http://www.w3.org/2000/svg";

    fn svg(body: &str) -> String {
        format!("<svg xmlns=\"{SVG_NS}\" width=\"100\" height=\"100\">{body}</svg>")
    }

    fn raster(body: &str, width: u32, height: u32) -> io::Result<RgbaImage> {
        rasterize(svg(body).as_bytes(), width, height)
    }

    fn expect_invalid_input(result: io::Result<RgbaImage>) {
        let err = result.expect_err("expected rejection");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{err}");
    }

    #[test]
    fn rasterize_red_rect_is_bgra() {
        let output =
            raster("<rect width='100' height='100' fill='red'/>", 100, 100).expect("red rect");
        assert_eq!(output.dimensions(), (100, 100));
        assert_eq!(&output.as_raw()[0..4], &[0, 0, 255, 255]);
    }

    #[test]
    fn rasterize_fits_box_proportionally() {
        let body = "<rect width='200' height='100' fill='#00ff00'/>";
        let source = format!("<svg xmlns=\"{SVG_NS}\" width=\"200\" height=\"100\">{body}</svg>");
        let output = rasterize(source.as_bytes(), 50, 50).expect("fit");
        assert_eq!(output.dimensions(), (50, 25));
        // Green stays green after the R/B swap.
        assert_eq!(&output.as_raw()[0..4], &[0, 255, 0, 255]);
    }

    #[test]
    fn rasterize_upscales_vector_content() {
        let body = "<rect width='10' height='10' fill='blue'/>";
        let source = format!("<svg xmlns=\"{SVG_NS}\" width=\"10\" height=\"10\">{body}</svg>");
        let output = rasterize(source.as_bytes(), 40, 40).expect("upscale");
        assert_eq!(output.dimensions(), (40, 40));
        assert_eq!(&output.as_raw()[0..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn rasterize_curves_gradients_and_masks() {
        let body = r##"
            <defs>
                <linearGradient id="g" x1="0" y1="0" x2="1" y2="0">
                    <stop offset="0" stop-color="#ff0000"/>
                    <stop offset="1" stop-color="#0000ff"/>
                </linearGradient>
                <mask id="m">
                    <rect width="100" height="100" fill="#ffffff"/>
                    <circle cx="50" cy="50" r="20" fill="#000000"/>
                </mask>
            </defs>
            <path d="M10 80 C 40 10, 60 10, 90 80 Z" fill="url(#g)" mask="url(#m)"/>
        "##;
        let output = raster(body, 100, 100).expect("gradient mask curve");
        assert_eq!(output.dimensions(), (100, 100));
        assert!(output.pixels().any(|p| p[3] > 0), "some visible ink");
        // The masked-out center hole stays transparent.
        assert_eq!(output.get_pixel(50, 50)[3], 0);
    }

    #[test]
    fn rasterize_internal_use_renders() {
        let body = r##"
            <defs><rect id="r" width="100" height="100" fill="#ff0000"/></defs>
            <use href="#r"/>
        "##;
        let output = raster(body, 100, 100).expect("internal use");
        assert_eq!(&output.as_raw()[0..4], &[0, 0, 255, 255]);
    }

    #[test]
    fn rasterize_text_with_chinese_content() {
        let body = "<text x=\"5\" y=\"50\" font-size=\"20\">中文测试</text>";
        let output = raster(body, 100, 100).expect("text svg");
        assert_eq!(output.dimensions(), (100, 100));
    }

    #[test]
    fn rejects_zero_and_oversized_targets() {
        let source = svg("<rect width=\"10\" height=\"10\"/>");
        let cases = [
            (0, 10),
            (10, 0),
            (MAX_RENDER_SIDE + 1, 1),
            (1, MAX_RENDER_SIDE + 1),
        ];
        for (width, height) in cases {
            expect_invalid_input(rasterize(source.as_bytes(), width, height));
        }
        expect_invalid_input(rasterize(source.as_bytes(), 8192, 8192));
    }

    #[test]
    fn rejects_empty_non_utf8_and_svgz() {
        expect_invalid_input(rasterize(b"", 10, 10));
        expect_invalid_input(rasterize(&[0xff, 0xfe, 0x00], 10, 10));
        expect_invalid_input(rasterize(&[0x1f, 0x8b, 0x08, 0x00], 10, 10));
    }

    #[test]
    fn rejects_oversized_input() {
        let mut bytes = svg("<rect width=\"10\" height=\"10\"/>").into_bytes();
        bytes.resize(MAX_SVG_BYTES + 1, b' ');
        expect_invalid_input(rasterize(&bytes, 10, 10));
    }

    #[test]
    fn rejects_doctype_and_entities() {
        let billion = r#"<!DOCTYPE svg [
            <!ENTITY a "aaaaaaaaaa">
            <!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;">
            <!ENTITY c "&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;">
        ]><svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><text>&c;</text></svg>"#;
        let err = rasterize(billion.as_bytes(), 10, 10).expect_err("doctype");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let external = r#"<!DOCTYPE svg [<!ENTITY x SYSTEM "file:///secret.txt">]><svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><text>&x;</text></svg>"#;
        assert!(rasterize(external.as_bytes(), 10, 10).is_err());
    }

    #[test]
    fn rejects_nested_images_and_active_content() {
        expect_invalid_input(raster(
            "<image href='data:image/png;base64,AAAA' width='10' height='10'/>",
            10,
            10,
        ));
        expect_invalid_input(raster("<script>alert(1)</script>", 10, 10));
        let foreign = "<foreignObject><body xmlns='http://www.w3.org/1999/xhtml'/></foreignObject>";
        expect_invalid_input(raster(foreign, 10, 10));
    }

    #[test]
    fn rejects_external_references() {
        expect_invalid_input(raster("<use href='https://example.com/x.svg#a'/>", 10, 10));
        expect_invalid_input(raster("<use href='file:///secret.svg#a'/>", 10, 10));
        let feimage = "<filter id='f'><feImage href='http://example.com/x.png'/></filter>";
        let body = format!("{feimage}<rect width='10' height='10' filter='url(#f)'/>");
        expect_invalid_input(raster(&body, 10, 10));
        let style = "<rect width='10' height='10' style='fill:url(http://example.com/p)'/>";
        expect_invalid_input(raster(style, 10, 10));
        expect_invalid_input(raster("<style>@import url(evil.css);</style>", 10, 10));
        let onload = "<rect width='10' height='10' onload='alert(1)'/>";
        expect_invalid_input(raster(onload, 10, 10));
    }

    #[test]
    fn rejects_processing_instructions() {
        let source = format!(
            "<?xml-stylesheet href=\"evil.css\"?><svg xmlns=\"{SVG_NS}\" width=\"10\" height=\"10\"/>"
        );
        expect_invalid_input(rasterize(source.as_bytes(), 10, 10));
    }

    #[test]
    fn rejects_excessive_depth() {
        let mut body = String::new();
        for _ in 0..(MAX_DEPTH + 10) {
            body.push_str("<g>");
        }
        body.push_str("<rect width=\"1\" height=\"1\"/>");
        for _ in 0..(MAX_DEPTH + 10) {
            body.push_str("</g>");
        }
        expect_invalid_input(raster(&body, 10, 10));
    }

    #[test]
    fn rejects_excessive_source_elements() {
        let body = "<x/>".repeat(MAX_SOURCE_ELEMENTS + 1);
        expect_invalid_input(raster(&body, 10, 10));
    }

    #[test]
    fn rejects_use_expansion_bomb() {
        let mut body = String::from("<defs><g id=\"big\">");
        for _ in 0..600 {
            body.push_str("<rect width=\"1\" height=\"1\"/>");
        }
        body.push_str("</g></defs>");
        for _ in 0..200 {
            body.push_str("<use href=\"#big\"/>");
        }
        expect_invalid_input(raster(&body, 10, 10));
    }

    #[test]
    fn rejects_recursive_use() {
        expect_invalid_input(raster(
            "<use id=\"a\" href=\"#b\"/><use id=\"b\" href=\"#a\"/>",
            10,
            10,
        ));
        expect_invalid_input(raster("<g id=\"g\"><use href=\"#g\"/></g>", 10, 10));
    }

    #[test]
    fn rejects_excessive_path_data() {
        let d = format!("M0 0{}", "L1 1".repeat(MAX_PATH_DATA / 4 + 1));
        let body = format!("<path d=\"{d}\"/>");
        expect_invalid_input(raster(&body, 10, 10));
    }

    #[test]
    fn rejects_filter_primitive_flood() {
        let mut body = String::from("<filter id=\"f\">");
        for _ in 0..(MAX_FILTER_PRIMITIVES + 1) {
            body.push_str("<feGaussianBlur stdDeviation=\"1\"/>");
        }
        body.push_str("</filter><rect width=\"100\" height=\"100\" filter=\"url(#f)\"/>");
        expect_invalid_input(raster(&body, 100, 100));
    }

    #[test]
    fn rejects_filter_region_work_bomb() {
        let body = r##"
            <filter id="f" x="-5000%" y="-5000%" width="10000%" height="10000%">
                <feGaussianBlur stdDeviation="2"/>
            </filter>
            <rect width="100" height="100" filter="url(#f)"/>
        "##;
        expect_invalid_input(raster(body, 1000, 1000));
    }

    #[test]
    fn small_filter_still_renders() {
        let body = r##"
            <filter id="f"><feGaussianBlur stdDeviation="2"/></filter>
            <rect width="100" height="100" fill="#ff0000" filter="url(#f)"/>
        "##;
        let output = raster(body, 100, 100).expect("small blur");
        assert!(output.pixels().any(|p| p[3] > 0));
    }

    #[test]
    fn thumbnail_reads_file_and_checks_limits() {
        let temp = TempDir::new("file");
        let path = temp.path().join("in.svg");
        let source = svg("<rect width='100' height='100' fill='red'/>");
        fs::write(&path, source).expect("write svg");
        let output = thumbnail(&path, 50, 50).expect("file thumbnail");
        assert_eq!(output.dimensions(), (50, 50));
        assert_eq!(&output.as_raw()[0..4], &[0, 0, 255, 255]);

        let err = thumbnail(&temp.path().join("absent.svg"), 10, 10).expect_err("missing");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        expect_invalid_input(thumbnail(temp.path(), 10, 10));

        let big = temp.path().join("big.svg");
        let file = fs::File::create(&big).expect("create sparse file");
        file.set_len(MAX_SVG_BYTES as u64 + 1).expect("extend");
        drop(file);
        expect_invalid_input(thumbnail(&big, 10, 10));
    }

    #[test]
    fn css_checks_allow_fragments_only() {
        assert!(!contains_external_css("fill:url(#grad)"));
        assert!(!contains_external_css("fill: url( '#grad' )"));
        assert!(!contains_external_css("filter:url(#f)"));
        assert!(contains_external_css("fill:url(http://evil/x)"));
        assert!(contains_external_css(
            "fill:url('data:image/png;base64,AA')"
        ));
        assert!(contains_external_css("@import 'evil.css';"));
        assert!(contains_external_css("background:image-set(url(a.png) 1x)"));
    }

    #[test]
    fn deliver_standalone_svg_outline_paths_flattens_text_and_renders_with_empty_fontdb() {
        let source = r##"<svg xmlns="http://www.w3.org/2000/svg" width="240" height="80" viewBox="0 0 240 80">
            <title>Outline &amp; Metadata</title>
            <desc>Preserved &lt;desc&gt; text</desc>
            <rect x="4" y="4" width="232" height="72" fill="#f5f0e6" fill-opacity="0.8" stroke="#224466" stroke-width="2" stroke-opacity="0.9"/>
            <text x="20" y="52" font-size="28" fill="#1a1a1a">Papyrus</text>
        </svg>"##;

        let mut ctx = OffscreenContext::fallback(false);
        ctx.svg_delivery = OffscreenSvgDelivery::OutlinePaths;

        let (outlined, diags) =
            deliver_standalone_svg(source.as_bytes(), &ctx).expect("outline svg delivery");

        assert!(
            !outlined.contains("<text"),
            "outlined SVG must contain zero <text> elements: {outlined}"
        );
        assert!(
            outlined.contains("<path d=\""),
            "outlined SVG must contain <path d=\"...\"> outlines: {outlined}"
        );
        assert!(outlined.contains("<title>Outline &amp; Metadata</title>"));
        assert!(outlined.contains("<desc>Preserved &lt;desc&gt; text</desc>"));
        assert!(outlined.contains("width=\"240\""));
        assert!(outlined.contains("height=\"80\""));
        assert!(outlined.contains("viewBox=\"0 0 240 80\""));
        assert!(outlined.contains("fill=\"#f5f0e6\""));
        assert!(outlined.contains("fill-opacity=\"0.8\""));
        assert!(outlined.contains("stroke=\"#224466\""));
        assert!(outlined.contains("stroke-width=\"2\""));
        assert!(outlined.contains("stroke-opacity=\"0.9\""));
        assert!(diags.iter().any(|d| d.code == "svg_outline_paths_selection"
            && d.severity == ExportDiagnosticSeverity::Info));

        // Re-rasterizing with a completely empty fontdb must pass security audit
        // and still produce visible ink from the outlined glyph paths.
        let mut empty_ctx = OffscreenContext::fallback(false);
        empty_ctx.fontdb = Arc::new(usvg::fontdb::Database::new());
        empty_ctx.has_custom_fontdb = true;
        let rendered = rasterize_with_context(outlined.as_bytes(), 240, 80, &empty_ctx)
            .expect("outlined SVG must pass rasterize_with_context audit");
        let dark_glyph_pixels = rendered
            .pixels()
            .filter(|p| p[3] > 128 && p[0] < 60 && p[1] < 60 && p[2] < 60)
            .count();
        assert!(
            dark_glyph_pixels > 50,
            "outlined glyph paths must render visible dark pixels even with empty fontdb, got {dark_glyph_pixels}"
        );
    }

    #[test]
    fn deliver_standalone_svg_strict_fonts_rejects_missing_glyphs_in_empty_fontdb() {
        let source = r##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="40">
            <text x="10" y="28" font-size="20">MissingFont</text>
        </svg>"##;

        let mut empty_ctx = OffscreenContext::fallback(false);
        empty_ctx.fontdb = Arc::new(usvg::fontdb::Database::new());
        empty_ctx.has_custom_fontdb = true;

        // OutlinePaths with strict_fonts = false emits warning diagnostic.
        empty_ctx.svg_delivery = OffscreenSvgDelivery::OutlinePaths;
        empty_ctx.strict_fonts = false;
        let (outlined, diags) =
            deliver_standalone_svg(source.as_bytes(), &empty_ctx).expect("non-strict outline");
        assert!(!outlined.contains("<text"));
        assert!(diags.iter().any(|d| d.code == "svg_outline_missing_glyphs"
            && d.severity == ExportDiagnosticSeverity::Warning));

        // OutlinePaths with strict_fonts = true fails cleanly with NotFound.
        empty_ctx.strict_fonts = true;
        let err = deliver_standalone_svg(source.as_bytes(), &empty_ctx)
            .expect_err("strict outline must fail on missing glyphs");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);

        // AuthorizedEmbed with strict_fonts = true also fails cleanly with NotFound.
        empty_ctx.svg_delivery = OffscreenSvgDelivery::AuthorizedEmbed;
        let err = deliver_standalone_svg(source.as_bytes(), &empty_ctx)
            .expect_err("strict authorized embed must fail on missing glyphs");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);

        // AuthorizedEmbed with strict_fonts = false emits honest family-reference diagnostic.
        empty_ctx.strict_fonts = false;
        let (delivered, diags) = deliver_standalone_svg(source.as_bytes(), &empty_ctx)
            .expect("non-strict authorized embed");
        assert!(delivered.contains("<text"));
        assert!(
            diags
                .iter()
                .any(|d| d.code == "svg_authorized_family_reference"
                    && d.severity == ExportDiagnosticSeverity::Info)
        );
    }
}
