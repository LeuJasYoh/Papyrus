// Copyright (c) 2026 LeuJasYoh and Papyrus contributors
// SPDX-License-Identifier: MIT

//! Single-file HTML export and optional Pandoc export.
//!
//! Independent MIT implementation for Papyrus. The HTML exporter renders
//! GFM Markdown with Chinese-friendly CSS into one self-contained file: raw
//! HTML from the document is escaped, dangerous link schemes are neutralized,
//! remote images are never fetched, and bounded local raster images are
//! embedded as data URLs (or kept as resolvable relative paths). The Pandoc
//! exporter shells out to the optional `pandoc` program, never overwrites an
//! existing target, and reports a missing program as [`io::ErrorKind::NotFound`]
//! so callers can fall back to the native HTML export.
//!
//! Callers must pass a frozen document snapshot as `source`; this module does
//! not read the document itself. PDF export is handled elsewhere.

pub mod assets;
pub mod css;

use std::collections::HashSet;
use std::fs;
use std::io::{self, Cursor, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
#[cfg(test)]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
#[cfg(test)]
use std::time::{SystemTime, UNIX_EPOCH};
#[cfg(test)]
use std::{fs::OpenOptions, path::PathBuf};

use image::ImageFormat;
use pulldown_cmark::{CowStr, Event, Tag, TagEnd, html};
use resvg::usvg::roxmltree;
use sha2::{Digest, Sha256};

use crate::render_snapshot::{ExportContext, ExportFormat, HtmlDelivery, OffscreenContext};
use crate::vector;

/// Maximum size of a single embedded image (4 MiB).
const MAX_EMBED_BYTES: u64 = 4 * 1024 * 1024;
/// Maximum total embedded image bytes per export (16 MiB).
const MAX_EMBED_TOTAL: u64 = 16 * 1024 * 1024;
/// Maximum number of embedded images per export.
const MAX_EMBED_COUNT: usize = 256;
/// Maximum side of an SVG rasterized for embedding.
pub(crate) const MAX_SVG_EXPORT_SIDE: u32 = 1024;
/// Maximum pixel count of an SVG rasterized for embedding.
pub(crate) const MAX_SVG_EXPORT_PIXELS: u64 = 1024 * 1024;
/// Maximum Pandoc stderr characters kept in failure messages.
const MAX_PANDOC_STDERR: usize = 4096;
/// Export `source` as a single-file HTML document with Chinese CSS.
///
/// `path` is the document's own path, used to resolve relative image links;
/// `None` means an unsaved document, in which case relative image references
/// are kept as-is. GFM tables, strikethrough, task lists and alerts plus
/// footnotes are enabled. Raw HTML in the source is escaped as text, link
/// destinations with dangerous schemes are replaced, remote images become
/// placeholders, and local PNG/JPEG/BMP/SVG images within the embedding
/// budget are inlined as base64 data URLs (SVG is safely rasterized to PNG
/// first). The result never references external styles, scripts, fonts or
/// images.
pub fn html(source: &str, path: Option<&Path>) -> io::Result<String> {
    html_with_options(source, path, &papyrus_config::DialectOptions::default())
}

/// Export `source` as a single-file HTML document consuming the unified
/// [`papyrus_config::DialectOptions`].
pub fn html_with_options(
    source: &str,
    path: Option<&Path>,
    dialect: &papyrus_config::DialectOptions,
) -> io::Result<String> {
    html_with_sidebar(source, path, dialect, false)
}

/// Export `source` as a single-file HTML document with an optional static outline sidebar.
pub fn html_with_sidebar(
    source: &str,
    path: Option<&Path>,
    dialect: &papyrus_config::DialectOptions,
    include_sidebar: bool,
) -> io::Result<String> {
    let (body, toc) = render_html_body_with_toc(source, path, dialect, include_sidebar, true);
    let title = path
        .and_then(|p| p.file_stem())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Papyrus 导出".to_owned());
    Ok(document_with_toc(&title, &body, toc.as_deref()))
}

/// Export using a frozen M5a/M5b [`ExportContext`], returning the rendered HTML string.
///
/// Validates strict font requirements before generating output. For `PlainHtml`,
/// emits unstyled HTML; for styled `Html`, uses M5b's [`html_with_presentation`].
pub fn html_with_context(ctx: &ExportContext) -> io::Result<String> {
    let never = AtomicBool::new(false);
    html_with_presentation(ctx, &never).map(|(html, _)| html)
}

/// Export a single-file HTML document using a frozen [`ExportContext`] with
/// full M5b theme CSS, controlled font aliases, selective/full `@font-face`
/// embedding, offscreen media reuse, and cancellation support.
pub fn html_with_presentation(
    ctx: &ExportContext,
    cancel: &AtomicBool,
) -> io::Result<(String, assets::HtmlExportReport)> {
    ctx.validate()?;
    if cancel.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "export canceled",
        ));
    }
    let title = ctx
        .document_path
        .as_deref()
        .and_then(|p| p.file_stem())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Papyrus 导出".to_owned());

    if ctx.format == ExportFormat::PlainHtml {
        let html = html_without_styles(&ctx.source, ctx.document_path.as_deref(), &ctx.dialect)?;
        let report = assets::HtmlExportReport {
            delivery: HtmlDelivery::SingleFile,
            embed_full_cjk: false,
            html_bytes: html.len(),
            assets_dir_name: None,
            fonts: Vec::new(),
            licenses: Vec::new(),
            image_count: 0,
            code_base64_bytes: 0,
            cjk_base64_bytes: 0,
            diagnostics: ctx.diagnostics.clone(),
        };
        return Ok((html, report));
    }

    let offscreen = ctx.offscreen_context(2.0, None);
    let mut image_sink = ImageSink::InlineDataUrl;
    let (body, toc, image_count) = render_html_body_with_context(
        &ctx.source,
        ctx.document_path.as_deref(),
        &ctx.dialect,
        ctx.html_include_sidebar,
        true,
        Some(&offscreen),
        &mut image_sink,
    );
    if cancel.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "export canceled",
        ));
    }

    let used_code = assets::detect_code_faces_used(&body);
    let prepared = assets::prepare_single_file_fonts(ctx, used_code, cancel)?;
    let stylesheet = css::build_stylesheet(ctx, &prepared.faces, CSS);
    let html = document_with_style_and_licenses(
        &title,
        &body,
        toc.as_deref(),
        &stylesheet,
        &prepared.license_comments,
    );
    let mut diagnostics = ctx.diagnostics.clone();
    diagnostics.extend(prepared.diagnostics);
    let licenses = prepared
        .records
        .iter()
        .filter_map(|r| r.license_relative_path.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let report = assets::HtmlExportReport {
        delivery: HtmlDelivery::SingleFile,
        embed_full_cjk: ctx.presentation.embed_full_cjk,
        html_bytes: html.len(),
        assets_dir_name: None,
        fonts: prepared.records,
        licenses,
        image_count,
        code_base64_bytes: prepared.code_base64_bytes,
        cjk_base64_bytes: prepared.cjk_base64_bytes,
        diagnostics,
    };
    Ok((html, report))
}

/// Export HTML to `target_html` using the frozen [`ExportContext`], supporting
/// `PlainHtml`, Lightweight Single-File, Full CJK Single-File, and Offline
/// Directory (`<stem>.html` + `<stem>.assets/{fonts,licenses,images}`).
///
/// Never overwrites an existing `target_html`. On cancel or error, cleans up
/// only resources newly created by this export job.
pub fn export_html_to_path(
    ctx: &ExportContext,
    target_html: &Path,
    cancel: &AtomicBool,
) -> io::Result<assets::HtmlExportReport> {
    ctx.validate()?;
    if cancel.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "export canceled",
        ));
    }
    if target_html.exists() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("export target already exists: {}", target_html.display()),
        ));
    }

    if ctx.format == ExportFormat::Html && ctx.presentation.html_delivery == HtmlDelivery::Directory
    {
        let title = ctx
            .document_path
            .as_deref()
            .and_then(|p| p.file_stem())
            .or_else(|| target_html.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Papyrus 导出".to_owned());
        let assets_dir_name = assets::assets_dir_name_for_html(target_html)?;
        let encoded_prefix = assets::percent_encode_rel_path(&assets_dir_name);
        let offscreen = ctx.offscreen_context(2.0, None);
        let mut collected_images = Vec::new();
        let mut image_sink = ImageSink::Directory {
            encoded_assets_prefix: &encoded_prefix,
            assets: &mut collected_images,
            seen: HashSet::new(),
        };
        let (body, toc, _img_count) = render_html_body_with_context(
            &ctx.source,
            ctx.document_path.as_deref(),
            &ctx.dialect,
            ctx.html_include_sidebar,
            true,
            Some(&offscreen),
            &mut image_sink,
        );
        return assets::write_directory_bundle(
            ctx,
            target_html,
            &collected_images,
            |font_faces, license_rel_paths, _prefix| {
                let stylesheet = css::build_stylesheet(ctx, font_faces, CSS);
                let license_notes: Vec<String> = license_rel_paths
                    .iter()
                    .map(|rel| format!("Bundled font license: {rel}"))
                    .collect();
                Ok(document_with_style_and_licenses(
                    &title,
                    &body,
                    toc.as_deref(),
                    &stylesheet,
                    &license_notes,
                ))
            },
            cancel,
        );
    }

    let (html, report) = html_with_presentation(ctx, cancel)?;
    if cancel.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "export canceled",
        ));
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target_html)?;
    let write_res = file
        .write_all(html.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(target_html);
        return Err(err);
    }
    Ok(report)
}

/// Export `source` as HTML without embedded theme styles (`HTML (without styles)`).
pub fn html_without_styles(
    source: &str,
    path: Option<&Path>,
    dialect: &papyrus_config::DialectOptions,
) -> io::Result<String> {
    let (body, _) = render_html_body_with_toc(source, path, dialect, false, false);
    let title = path
        .and_then(|p| p.file_stem())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Papyrus 导出".to_owned());
    Ok(format!(
        "<!doctype html>\n<html lang=\"zh-CN\">\n<head>\n<meta charset=\"utf-8\">\n<title>{}</title>\n</head>\n<body>\n{}\n</body>\n</html>\n",
        escape_html(&title),
        body
    ))
}

fn render_html_body_with_toc(
    source: &str,
    path: Option<&Path>,
    dialect: &papyrus_config::DialectOptions,
    include_toc: bool,
    styled: bool,
) -> (String, Option<String>) {
    let mut sink = ImageSink::InlineDataUrl;
    let (body, toc, _) =
        render_html_body_with_context(source, path, dialect, include_toc, styled, None, &mut sink);
    (body, toc)
}

fn render_html_body_with_context(
    source: &str,
    path: Option<&Path>,
    dialect: &papyrus_config::DialectOptions,
    include_toc: bool,
    styled: bool,
    offscreen: Option<&OffscreenContext>,
    image_sink: &mut ImageSink<'_>,
) -> (String, Option<String>, usize) {
    let options = papyrus_markdown::options_from_dialect(dialect);
    let mut budget = EmbedBudget::default();
    let norm = papyrus_markdown::math_input::input(source, options, dialect);
    let parser = crate::rich::export_events(source, &norm, options, dialect);
    let mut events = sanitize_with_context(
        parser,
        path,
        &mut budget,
        dialect,
        styled,
        offscreen,
        image_sink,
    );
    let toc = if include_toc {
        let mut entries: Vec<(u8, String, String)> = Vec::new();
        let mut cur: Option<(u8, String, String)> = None;
        let mut counter = 0usize;
        for ev in &mut events {
            match ev {
                Event::Start(Tag::Heading { level, id, .. }) => {
                    counter += 1;
                    let anchor = id
                        .as_ref()
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| format!("heading-{counter}"));
                    *id = Some(CowStr::from(anchor.clone()));
                    cur = Some((*level as u8, anchor, String::new()));
                }
                Event::End(TagEnd::Heading(_)) => {
                    if let Some((lvl, anchor, title)) = cur.take() {
                        entries.push((lvl, anchor, title.trim().to_string()));
                    }
                }
                Event::Text(t) | Event::Code(t) => {
                    if let Some((_, _, ref mut title)) = cur {
                        title.push_str(t);
                    }
                }
                Event::InlineHtml(raw) => {
                    if let Some((_, _, ref mut title)) = cur
                        && let Some(alt) = extract_img_alt_attr(raw)
                        && !alt.is_empty()
                    {
                        title.push_str(&alt);
                    }
                }
                _ => {}
            }
        }
        if entries.is_empty() {
            None
        } else {
            let mut nav = String::from(
                "<aside class=\"papyrus-toc\" aria-label=\"目录\"><div class=\"papyrus-toc-title\">目录</div><ul>\n",
            );
            for (lvl, anchor, title) in entries {
                let indent = (lvl.saturating_sub(1) as usize) * 12;
                nav.push_str(&format!(
                    "<li style=\"margin-left:{indent}px\"><a href=\"#{}\">{}</a></li>\n",
                    escape_html(&anchor),
                    escape_html(&title)
                ));
            }
            nav.push_str("</ul></aside>\n");
            Some(nav)
        }
    } else {
        None
    };
    let mut body = String::new();
    html::push_html(&mut body, events.into_iter());
    (body, toc, budget.count)
}

fn extract_img_alt_attr(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if !trimmed.starts_with("<img ") {
        return None;
    }
    let rest = trimmed.split_once("alt=\"")?.1;
    let end = rest.find('"')?;
    Some(papyrus_markdown::html_block::decode_basic_entities(
        &rest[..end],
    ))
}

/// Export `source` through the external `pandoc` program to `target`.
///
/// `dir` optionally sets the working directory so relative resources resolve
/// against the document. The output format is chosen from the target's
/// extension. An existing target is never overwritten: the check happens
/// before Pandoc runs and publication uses an exclusive create. A missing
/// Pandoc program yields [`io::ErrorKind::NotFound`]; callers should then keep
/// the native HTML export. Temporary files are created next to the target and
/// removed on every exit path.
pub fn pandoc(source: &str, target: &Path, dir: Option<&Path>) -> io::Result<()> {
    let never = AtomicBool::new(false);
    pandoc_cancellable(source, target, dir, &never, Duration::from_secs(120))
}

pub fn pandoc_cancellable(
    source: &str,
    target: &Path,
    dir: Option<&Path>,
    cancel: &AtomicBool,
    timeout: Duration,
) -> io::Result<()> {
    pandoc_cancellable_with_program(source, target, dir, None, cancel, timeout)
}

pub fn pandoc_cancellable_with_program(
    source: &str,
    target: &Path,
    dir: Option<&Path>,
    program: Option<&str>,
    cancel: &AtomicBool,
    timeout: Duration,
) -> io::Result<()> {
    pandoc_with_options_cancellable(
        source,
        target,
        dir,
        program,
        &papyrus_config::DialectOptions::default(),
        cancel,
        timeout,
    )
}

pub fn pandoc_with_options_cancellable(
    source: &str,
    target: &Path,
    dir: Option<&Path>,
    program: Option<&str>,
    dialect: &papyrus_config::DialectOptions,
    cancel: &AtomicBool,
    timeout: Duration,
) -> io::Result<()> {
    if cancel.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "export canceled",
        ));
    }
    let extension = target
        .extension()
        .and_then(|e| e.to_str())
        .ok_or_else(|| invalid_input("export target needs a file extension"))?;
    if extension.is_empty() || !extension.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(invalid_input("unsupported export target extension"));
    }
    let extension_lower = extension.to_ascii_lowercase();
    let format = match extension_lower.as_str() {
        "html" | "htm" | "xhtml" => "html",
        "md" | "markdown" => "markdown",
        "tex" | "latex" => "latex",
        "txt" => "plain",
        other => other,
    };
    if dir.is_some_and(|d| !d.is_dir()) {
        return Err(invalid_input("export resource directory does not exist"));
    }
    // Refuse to overwrite before spawning anything.
    match fs::symlink_metadata(target) {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "export target already exists",
            ));
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    // Absolute paths keep temporary file arguments from looking like options.
    // On Windows, strip the `\\?\` verbatim prefix from standard drive paths so
    // external tools (including Pandoc and shell wrappers) accept the paths.
    let parent = crate::pandoc::strip_windows_verbatim(&fs::canonicalize(parent)?);

    let latex_assets_rel = if format == "latex" {
        let stem = target
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("papyrus");
        let safe_stem: String = stem
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        Some(format!("{safe_stem}_assets"))
    } else {
        None
    };

    let prepared = crate::pandoc::prepare_markdown(
        source,
        format,
        dir,
        dialect,
        &parent,
        latex_assets_rel.as_deref(),
    )?;
    if cancel.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "export canceled",
        ));
    }

    // For LaTeX companion asset directories, verify anti-overwrite before invoking Pandoc.
    let latex_final_assets_dir =
        if let (Some(rel), Some(_)) = (latex_assets_rel.as_deref(), prepared.asset_dir.as_ref()) {
            let dest = parent.join(rel);
            match fs::symlink_metadata(&dest) {
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "export companion asset directory already exists",
                    ));
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => Some(dest),
                Err(err) => return Err(err),
            }
        } else {
            None
        };

    let input_tmp = tempfile::Builder::new()
        .prefix(".papyrus-pandoc-in-")
        .suffix(".md")
        .tempfile_in(&parent)?
        .into_temp_path();
    let output_tmp = tempfile::Builder::new()
        .prefix(".papyrus-pandoc-out-")
        .suffix(&format!(".{extension}"))
        .tempfile_in(&parent)?
        .into_temp_path();
    fs::write(&input_tmp, &prepared.markdown)?;
    let exe = program
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("pandoc");
    let mut command = Command::new(exe);
    command
        .arg("--from=markdown")
        .arg(format!("--to={format}"))
        .arg(format!("--output={}", output_tmp.display()))
        .arg(&*input_tmp);
    if matches!(format, "html" | "latex" | "rtf") {
        command.arg("--standalone");
    }
    let mut resource_paths = Vec::new();
    if let Some(ref asset_dir) = prepared.asset_dir {
        resource_paths.push(
            crate::pandoc::strip_windows_verbatim(asset_dir.path())
                .to_string_lossy()
                .into_owned(),
        );
    }
    if let Some(dir) = dir {
        let clean_dir = fs::canonicalize(dir)
            .map(|p| crate::pandoc::strip_windows_verbatim(&p))
            .unwrap_or_else(|_| dir.to_path_buf());
        resource_paths.push(clean_dir.to_string_lossy().into_owned());
        command.current_dir(dir);
    }
    if !resource_paths.is_empty() {
        let sep = if cfg!(windows) { ";" } else { ":" };
        command.arg(format!("--resource-path={}", resource_paths.join(sep)));
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(map_spawn_error)?;
    #[cfg(windows)]
    let mut job_guard = ProcessTreeGuard::attach(&child);
    let stderr_handle = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut collected = Vec::new();
            let mut buf = [0u8; 4096];
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if collected.len() < MAX_PANDOC_STDERR * 4 {
                    collected.extend_from_slice(&buf[..n]);
                }
            }
            collected
        })
    });
    let started = Instant::now();
    let status = loop {
        if cancel.load(Ordering::Acquire) {
            #[cfg(windows)]
            if let Some(ref g) = job_guard {
                g.terminate();
            }
            let _ = child.kill();
            let _ = child.wait();
            if let Some(h) = stderr_handle {
                let _ = h.join();
            }
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "export canceled",
            ));
        }
        if started.elapsed() > timeout {
            #[cfg(windows)]
            if let Some(ref g) = job_guard {
                g.terminate();
            }
            let _ = child.kill();
            let _ = child.wait();
            if let Some(h) = stderr_handle {
                let _ = h.join();
            }
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "pandoc export timed out",
            ));
        }
        if let Some(status) = child.try_wait()? {
            #[cfg(windows)]
            if let Some(ref mut g) = job_guard {
                g.disarm();
            }
            break status;
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    let stderr_bytes = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr_bytes);
        let tail: String = stderr
            .chars()
            .rev()
            .take(MAX_PANDOC_STDERR)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        return Err(io::Error::other(format!(
            "pandoc failed ({status}): {tail}"
        )));
    }
    if cancel.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "export canceled",
        ));
    }
    if !output_tmp.is_file() || output_tmp.metadata()?.len() == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "pandoc produced no output file",
        ));
    }

    if format == "docx" {
        crate::docx_polish::polish_docx_in_place(
            &output_tmp,
            &prepared.docx_equations,
            &prepared.eq_sentinel_prefix,
        )?;
    } else if format == "latex" {
        crate::pandoc::polish_latex_in_place(&output_tmp)?;
    }
    fs::OpenOptions::new()
        .write(true)
        .open(&output_tmp)?
        .sync_all()?;
    output_tmp.persist_noclobber(target).map_err(|e| e.error)?;

    // Atomically publish LaTeX companion assets directory (`<stem>_assets/`) after `.tex` commits;
    // roll back `.tex` if publishing the companion folder fails (e.g. concurrent creation race).
    if let (Some(dest_dir), Some(temp_dir)) = (latex_final_assets_dir, prepared.asset_dir) {
        let src_dir = temp_dir.keep();
        if let Err(err) = fs::rename(&src_dir, &dest_dir) {
            let _ = fs::remove_dir_all(&src_dir);
            let _ = fs::remove_file(target);
            return Err(err);
        }
    }
    Ok(())
}

#[cfg(windows)]
struct ProcessTreeGuard {
    job: std::os::windows::io::OwnedHandle,
    active: bool,
}

#[cfg(windows)]
impl ProcessTreeGuard {
    fn attach(child: &std::process::Child) -> Option<Self> {
        use std::ffi::c_void;
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn CreateJobObjectW(attrs: *const c_void, name: *const u16) -> *mut c_void;
            fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        }

        // SAFETY: Null attributes and name request an unnamed job. A non-null
        // result is newly owned and closed once by OwnedHandle, even on failure.
        // Both borrowed handles stay alive throughout the assignment call.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let job = OwnedHandle::from_raw_handle(job);
            if AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) == 0 {
                return None;
            }
            Some(Self { job, active: true })
        }
    }

    fn disarm(&mut self) {
        self.active = false;
    }

    fn terminate(&self) {
        use std::ffi::c_void;
        use std::os::windows::io::AsRawHandle;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn TerminateJobObject(job: *mut c_void, exit_code: u32) -> i32;
        }
        // SAFETY: `self.job` is a valid Win32 Job Object handle owned by `self`.
        unsafe {
            let _ = TerminateJobObject(self.job.as_raw_handle(), 1);
        }
    }
}

#[cfg(windows)]
impl Drop for ProcessTreeGuard {
    fn drop(&mut self) {
        if self.active {
            self.terminate();
        }
    }
}

/// Running total of embedded image bytes and count.
#[derive(Default)]
struct EmbedBudget {
    total: u64,
    count: usize,
}

/// Sink controlling whether exported images/rich-media become inline base64 data
/// URLs (Single-File) or content-hashed relative files in `<stem>.assets/images/`
/// (Offline Directory).
enum ImageSink<'a> {
    InlineDataUrl,
    Directory {
        encoded_assets_prefix: &'a str,
        assets: &'a mut Vec<assets::HtmlImageAsset>,
        seen: HashSet<String>,
    },
}

impl ImageSink<'_> {
    fn emit_image(&mut self, bytes: Vec<u8>, mime: &'static str, ext: &'static str) -> String {
        match self {
            Self::InlineDataUrl => format!("data:{mime};base64,{}", base64_encode(&bytes)),
            Self::Directory {
                encoded_assets_prefix,
                assets,
                seen,
            } => {
                let digest = Sha256::digest(&bytes);
                let mut hex = String::with_capacity(32);
                for b in &digest[..16] {
                    hex.push_str(&format!("{b:02x}"));
                }
                let filename = format!("{hex}.{ext}");
                if seen.insert(filename.clone()) {
                    assets.push(assets::HtmlImageAsset {
                        hash_filename: filename.clone(),
                        mime,
                        bytes,
                    });
                }
                format!("{encoded_assets_prefix}/images/{filename}")
            }
        }
    }
}

/// What to do with an image reference found in the source.
enum ImageAction {
    /// Inline as a bounded base64 data URL.
    Embed(String),
    /// Keep the original resolvable path reference.
    Keep,
    /// Replace with a text placeholder (remote or unsafe reference).
    Placeholder,
}

/// URL classification for export safety decisions.
enum UrlKind {
    /// Relative path, fragment or absolute local path (incl. `file:`).
    Local,
    /// `http:`/`https:` (or protocol-relative) reference.
    Http,
    /// `mailto:` reference.
    Mailto,
    /// Any other scheme (`data:`, `javascript:`, unknown, ...).
    Blocked,
}

/// Strict whitelist for safe inline HTML formatting tags with zero attributes.
/// Rejects any tag with attributes (`on*`, `javascript:`, etc.) and any active tag
/// (`<script>`, `<iframe>`, `<style>`, etc.).
fn is_whitelisted_inline_html(raw: &str) -> bool {
    let tag = raw.trim().to_ascii_lowercase();
    if matches!(tag.as_str(), "<br>" | "<br/>" | "<br />") {
        return true;
    }
    tag.strip_prefix('<')
        .and_then(|body| body.strip_suffix('>'))
        .is_some_and(|body| is_static_formatting_tag(body.strip_prefix('/').unwrap_or(body)))
}

fn is_static_formatting_tag(name: &str) -> bool {
    // Links go through Markdown's URL sanitizer. No HTML attributes are copied.
    name != "a" && papyrus_markdown::html_block::is_supported_inline_tag(name)
}

/// Accept only complete, balanced static HTML blocks.
///
/// Only strictly validated structural attributes are reconstructed:
/// - `th`/`td`: numeric `colspan`/`rowspan` (1..=64), `align` (`left`/`center`/`right`), `scope`
/// - `details`: boolean `open`
/// - `ol`: numeric `start`, boolean `reversed`
///
/// Any event handler, `style`, `href`, `src`, active tag, or unknown attribute
/// causes an atomic fallback to escaped source text.
fn static_html_block(mut raw: &str) -> Option<String> {
    let mut stack = Vec::new();
    let mut out = String::new();
    while let Some((text, rest)) = raw.split_once('<') {
        out.push_str(&escape_html(
            &papyrus_markdown::html_block::decode_basic_entities(text),
        ));
        if let Some(after_comment) = rest.strip_prefix("!--") {
            let (_, tail) = after_comment.split_once("-->")?;
            raw = tail;
            continue;
        }
        let (token, tail) = split_tag_end_quote_aware(rest)?;
        raw = tail;
        let trimmed = token.trim();
        let lower_trim = trimmed.to_ascii_lowercase();
        if matches!(
            lower_trim.trim_end_matches('/').trim_end(),
            "hr" | "br" | "wbr"
        ) {
            let void_name = lower_trim.trim_end_matches('/').trim_end();
            out.push('<');
            out.push_str(void_name);
            out.push('>');
            continue;
        }
        if let Some(name) = lower_trim.strip_prefix('/') {
            let name = name.trim();
            if stack.pop()? != name {
                return None;
            }
            out.push_str("</");
            out.push_str(name);
            out.push('>');
            continue;
        }

        let self_closing = trimmed.ends_with('/');
        let inner = trimmed.trim_end_matches('/').trim_end();
        let name_end = inner
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(inner.len());
        let name = inner[..name_end].to_ascii_lowercase();
        let attr_slice = inner[name_end..].trim();

        let is_void = name == "col";
        let allowed_tag = papyrus_markdown::html_block::is_static_block_tag(&name)
            || is_static_formatting_tag(&name)
            || matches!(
                name.as_str(),
                "thead" | "tbody" | "tfoot" | "th" | "td" | "colgroup" | "col"
            );
        if !allowed_tag {
            return None;
        }
        let safe_attrs = sanitize_static_html_attrs(&name, attr_slice)?;
        if !is_void && !self_closing {
            if stack.len() >= 64 {
                return None;
            }
            stack.push(name.clone());
        }
        out.push('<');
        out.push_str(&name);
        out.push_str(&safe_attrs);
        out.push('>');
    }
    out.push_str(&escape_html(
        &papyrus_markdown::html_block::decode_basic_entities(raw),
    ));
    stack.is_empty().then_some(out)
}

/// Strictly whitelist and re-serialize safe structural attributes only.
/// Any attribute outside the tiny static whitelist returns `None`.
fn sanitize_static_html_attrs(tag: &str, attr_slice: &str) -> Option<String> {
    if attr_slice.is_empty() {
        return Some(String::new());
    }
    let bytes = attr_slice.as_bytes();
    let mut i = 0usize;
    let mut out = String::new();
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let k_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let key = attr_slice[k_start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let value = if bytes.get(i) == Some(&b'=') {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                return None;
            }
            if matches!(bytes[i], b'"' | b'\'') {
                let q = bytes[i];
                i += 1;
                let v_start = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                if i >= bytes.len() {
                    return None;
                }
                let v = &attr_slice[v_start..i];
                i += 1;
                Some(v)
            } else {
                let v_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                Some(&attr_slice[v_start..i])
            }
        } else {
            None
        };

        match (tag, key.as_str(), value) {
            ("td" | "th", "colspan" | "rowspan", Some(v)) => {
                let n: u16 = v.trim().parse().ok()?;
                if !(1..=64).contains(&n) {
                    return None;
                }
                out.push_str(&format!(" {key}=\"{n}\""));
            }
            ("td" | "th", "align", Some(v)) => {
                let a = v.trim().to_ascii_lowercase();
                if !matches!(a.as_str(), "left" | "center" | "right") {
                    return None;
                }
                out.push_str(&format!(" align=\"{a}\""));
            }
            ("th", "scope", Some(v)) => {
                let s = v.trim().to_ascii_lowercase();
                if !matches!(s.as_str(), "row" | "col" | "rowgroup" | "colgroup") {
                    return None;
                }
                out.push_str(&format!(" scope=\"{s}\""));
            }
            ("col", "span", Some(v)) => {
                let n: u16 = v.trim().parse().ok()?;
                if !(1..=64).contains(&n) {
                    return None;
                }
                out.push_str(&format!(" span=\"{n}\""));
            }
            ("details", "open", None) => out.push_str(" open"),
            ("details", "open", Some(v)) if v.is_empty() || v.eq_ignore_ascii_case("open") => {
                out.push_str(" open")
            }
            ("ol", "start", Some(v)) => {
                let n: u32 = v.trim().parse().ok()?;
                if n > 999_999 {
                    return None;
                }
                out.push_str(&format!(" start=\"{n}\""));
            }
            ("ol", "reversed", None) => out.push_str(" reversed"),
            ("ol", "reversed", Some(v)) if v.is_empty() || v.eq_ignore_ascii_case("reversed") => {
                out.push_str(" reversed")
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Find the closing `>` of an HTML tag while skipping `>` characters inside quoted attributes.
fn split_tag_end_quote_aware(rest: &str) -> Option<(&str, &str)> {
    let bytes = rest.as_bytes();
    let mut quote: Option<u8> = None;
    for (i, &b) in bytes.iter().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some((&rest[..i], &rest[i + 1..])),
            None => {}
        }
    }
    None
}

/// Detect a standalone opening `<details>` / `<details open>` HTML block (with optional
/// `<summary>...</summary>` on the same block) split across blank lines by CommonMark.
fn standalone_details_open_block(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('<') || trimmed.to_ascii_lowercase().contains("</details") {
        return None;
    }
    let after_lt = trimmed.strip_prefix('<')?;
    let (token, rest) = split_tag_end_quote_aware(after_lt)?;
    let inner = token.trim();
    let name_end = inner
        .find(|c: char| c.is_ascii_whitespace())
        .unwrap_or(inner.len());
    if !inner[..name_end].eq_ignore_ascii_case("details") {
        return None;
    }
    let safe_attrs = sanitize_static_html_attrs("details", inner[name_end..].trim())?;
    let tail_safe = if rest.trim().is_empty() {
        String::new()
    } else {
        static_html_block(rest)?
    };
    Some(format!("<details{safe_attrs}>{tail_safe}\n"))
}

fn is_standalone_details_close_block(raw: &str) -> bool {
    raw.trim().eq_ignore_ascii_case("</details>")
}

fn embedded_rich(
    kind: crate::rich::Kind,
    source: &str,
    budget: &mut EmbedBudget,
    styled: bool,
    offscreen: Option<&OffscreenContext>,
    image_sink: &mut ImageSink<'_>,
) -> Option<Event<'static>> {
    if budget.count >= MAX_EMBED_COUNT || budget.total >= MAX_EMBED_TOTAL {
        return None;
    }
    let (pixels, width) = if let Some(ctx) = offscreen {
        match kind {
            crate::rich::Kind::Mermaid => {
                let (img, logical) = crate::rich::diagram_preview_with_context(source, ctx)?;
                let w = logical.0.ceil().max(1.0) as u32;
                (img, w)
            }
            crate::rich::Kind::Display => {
                let img = crate::rich::math_preview_with_context(source, true, ctx)?;
                let w = (img.width() as f32 * kind.export_scale()).ceil().max(1.0) as u32;
                (img, w)
            }
            crate::rich::Kind::Inline => {
                let img = crate::rich::math_preview_with_context(source, false, ctx)?;
                let w = (img.width() as f32 * kind.export_scale()).ceil().max(1.0) as u32;
                (img, w)
            }
            crate::rich::Kind::Svg | crate::rich::Kind::InlineSvg => {
                let (img, logical) = crate::rich::standalone_svg_with_context(
                    source,
                    MAX_SVG_EXPORT_SIDE,
                    MAX_SVG_EXPORT_SIDE,
                    ctx,
                )
                .ok()?;
                let w = logical.0.ceil().max(1.0) as u32;
                (img, w)
            }
        }
    } else {
        let img = crate::rich::render(kind, source, [25; 3])?;
        let w = (img.width() as f32 * kind.export_scale()).ceil().max(1.0) as u32;
        (img, w)
    };
    let png = encode_png(&pixels).ok()?;
    let bytes = png.len() as u64;
    if bytes > MAX_EMBED_BYTES || budget.total + bytes > MAX_EMBED_TOTAL {
        return None;
    }
    budget.count += 1;
    budget.total += bytes;
    let src = image_sink.emit_image(png, "image/png", "png");
    let alt = if matches!(kind, crate::rich::Kind::Svg | crate::rich::Kind::InlineSvg) {
        "SVG"
    } else {
        source
    };
    let alt = alt
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let class_attr = match kind {
        crate::rich::Kind::Inline | crate::rich::Kind::Display => " class=\"papyrus-math\"",
        crate::rich::Kind::Mermaid => " class=\"papyrus-diagram\"",
        crate::rich::Kind::Svg | crate::rich::Kind::InlineSvg => "",
    };
    let tag = if styled {
        let style = if matches!(
            kind,
            crate::rich::Kind::Inline | crate::rich::Kind::InlineSvg
        ) {
            "vertical-align:middle"
        } else {
            "display:block;margin:auto"
        };
        format!(
            r#"<img{class_attr} alt="{alt}" width="{width}" style="max-width:100%;{style}" src="{src}">"#
        )
    } else {
        format!(r#"<img alt="{alt}" width="{width}" src="{src}">"#)
    };
    Some(Event::InlineHtml(CowStr::from(tag)))
}

fn highlight_code_block_html(info: &str, source: &str) -> Option<String> {
    use papyrus_typeset::highlight::{Language, LineState, highlight_line};
    let lang = Language::from_info(info);
    if lang == Language::Plain {
        return None;
    }
    let class_token = info
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '{' | '}' | ';'))
        .next()
        .unwrap_or("")
        .trim_start_matches('.');
    let mut out = String::with_capacity(source.len() * 2 + 64);
    if class_token.is_empty() {
        out.push_str("<pre><code>");
    } else {
        out.push_str("<pre><code class=\"language-");
        out.push_str(&escape_html(class_token));
        out.push_str("\">");
    }
    let mut state = LineState::Normal;
    let lines: Vec<&str> = source.split('\n').collect();
    let trailing_newline = source.ends_with('\n');
    let count = if trailing_newline {
        lines.len().saturating_sub(1)
    } else {
        lines.len()
    };
    for (idx, raw_line) in lines.iter().take(count).enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let spans = highlight_line(lang, line, &mut state);
        let mut cursor = 0usize;
        for span in spans {
            let start = span.range.start.min(line.len());
            let end = span.range.end.min(line.len());
            if start < cursor
                || start >= end
                || !line.is_char_boundary(start)
                || !line.is_char_boundary(end)
            {
                continue;
            }
            if start > cursor {
                out.push_str(&escape_html(&line[cursor..start]));
            }
            if let Some(cls) = syntax_css_class(span.kind) {
                out.push_str("<span class=\"");
                out.push_str(cls);
                out.push_str("\">");
                out.push_str(&escape_html(&line[start..end]));
                out.push_str("</span>");
            } else {
                out.push_str(&escape_html(&line[start..end]));
            }
            cursor = end;
        }
        if cursor < line.len() {
            out.push_str(&escape_html(&line[cursor..]));
        }
    }
    if trailing_newline {
        out.push('\n');
    }
    out.push_str("</code></pre>\n");
    Some(out)
}

fn syntax_css_class(kind: papyrus_typeset::highlight::TokenKind) -> Option<&'static str> {
    use papyrus_typeset::highlight::TokenKind;
    match kind {
        TokenKind::Plain => None,
        TokenKind::Keyword => Some("hl-kw"),
        TokenKind::Type => Some("hl-ty"),
        TokenKind::String => Some("hl-str"),
        TokenKind::Number => Some("hl-num"),
        TokenKind::Comment => Some("hl-cmt"),
        TokenKind::Function => Some("hl-fn"),
        TokenKind::Attribute => Some("hl-attr"),
        TokenKind::Operator => Some("hl-op"),
        TokenKind::Punctuation => Some("hl-punc"),
        TokenKind::Constant => Some("hl-const"),
        TokenKind::Tag => Some("hl-tag"),
        TokenKind::Variable => Some("hl-var"),
    }
}

fn alert_title(kind: pulldown_cmark::BlockQuoteKind) -> &'static str {
    use pulldown_cmark::BlockQuoteKind;
    match kind {
        BlockQuoteKind::Note => "Note",
        BlockQuoteKind::Tip => "Tip",
        BlockQuoteKind::Important => "Important",
        BlockQuoteKind::Warning => "Warning",
        BlockQuoteKind::Caution => "Caution",
    }
}

/// Rewrite the event stream so untrusted content cannot become active HTML,
/// while permitting whitelisted inline formatting tags (`<u>`, `<mark>`, `<sub>`,
/// `<sup>`, `<br>`) and dialect extensions (`==highlight==`, `~sub~`, `~~del~~`).
fn sanitize_with_context<'a>(
    parser: impl Iterator<Item = Event<'a>>,
    document: Option<&Path>,
    budget: &mut EmbedBudget,
    dialect: &papyrus_config::DialectOptions,
    styled: bool,
    offscreen: Option<&OffscreenContext>,
    image_sink: &mut ImageSink<'_>,
) -> Vec<Event<'static>> {
    let mut parser = parser.peekable();
    let mut out = Vec::new();
    let mut code_depth = 0usize;
    let mut inside_link = false;
    let mut metadata = false;
    let mut open_details_indices: Vec<(usize, String)> = Vec::new();
    let mut fn_numbers: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut fn_ref_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let mut next_fn = 0usize;
    let mut active_fn_def: Option<String> = None;
    let mut first_h1_title: Option<String> = None;
    // Collect events up front if needed? We check first H1 lazily via metadata index.
    let mut pending_meta_idx: Option<(usize, String)> = None;
    while let Some(event) = parser.next() {
        match event {
            Event::InlineMath(src) => {
                out.push(
                    dialect
                        .enable_inline_math
                        .then(|| {
                            embedded_rich(
                                crate::rich::Kind::Inline,
                                &src,
                                budget,
                                styled,
                                offscreen,
                                image_sink,
                            )
                        })
                        .flatten()
                        .unwrap_or_else(|| Event::Text(format!("${src}$").into())),
                );
            }
            Event::DisplayMath(src) => {
                if papyrus_markdown::macro_only_names(&src).is_some() {
                    continue;
                }
                out.push(
                    embedded_rich(
                        crate::rich::Kind::Display,
                        &src,
                        budget,
                        styled,
                        offscreen,
                        image_sink,
                    )
                    .unwrap_or_else(|| Event::Text(format!("$${src}$$").into())),
                );
            }
            Event::Start(Tag::CodeBlock(pulldown_cmark::CodeBlockKind::Fenced(info)))
                if crate::rich::fenced(&info, dialect).is_some() =>
            {
                let kind = crate::rich::fenced(&info, dialect).unwrap();
                let mut source = String::new();
                for part in parser.by_ref() {
                    match part {
                        Event::Text(text) => source.push_str(&text),
                        Event::End(TagEnd::CodeBlock) => break,
                        _ => {}
                    }
                }
                if let Some(image) =
                    embedded_rich(kind, &source, budget, styled, offscreen, image_sink)
                {
                    out.push(image)
                } else {
                    out.push(Event::Start(Tag::CodeBlock(
                        pulldown_cmark::CodeBlockKind::Fenced(info.into_static()),
                    )));
                    out.push(Event::Text(source.into()));
                    out.push(Event::End(TagEnd::CodeBlock));
                }
            }
            Event::Start(Tag::CodeBlock(pulldown_cmark::CodeBlockKind::Fenced(info))) if styled => {
                let mut source = String::new();
                for part in parser.by_ref() {
                    match part {
                        Event::Text(text) => source.push_str(&text),
                        Event::End(TagEnd::CodeBlock) => break,
                        _ => {}
                    }
                }
                if let Some(highlighted) = highlight_code_block_html(&info, &source) {
                    out.push(Event::Html(highlighted.into()));
                } else {
                    out.push(Event::Start(Tag::CodeBlock(
                        pulldown_cmark::CodeBlockKind::Fenced(info.into_static()),
                    )));
                    out.push(Event::Text(source.into()));
                    out.push(Event::End(TagEnd::CodeBlock));
                }
            }
            Event::Start(Tag::HtmlBlock) => {
                let mut raw = String::new();
                for part in parser.by_ref() {
                    match part {
                        Event::Html(line) | Event::Text(line) => raw.push_str(&line),
                        Event::End(TagEnd::HtmlBlock) => break,
                        _ => {}
                    }
                }
                if crate::rich::is_standalone_svg(&raw)
                    && let Some(image) = embedded_rich(
                        crate::rich::Kind::Svg,
                        &raw,
                        budget,
                        styled,
                        offscreen,
                        image_sink,
                    )
                {
                    out.push(image);
                    continue;
                }
                if let Some(open_html) = standalone_details_open_block(&raw) {
                    let idx = out.len();
                    open_details_indices.push((idx, raw));
                    out.push(Event::Html(open_html.into()));
                    continue;
                }
                if is_standalone_details_close_block(&raw) && !open_details_indices.is_empty() {
                    open_details_indices.pop();
                    out.push(Event::Html("</details>\n".into()));
                    continue;
                }
                let safe = static_html_block(&raw)
                    .unwrap_or_else(|| format!("<pre>{}</pre>", escape_html(&raw)));
                out.push(Event::Html(safe.into()));
            }
            Event::Html(raw) => {
                out.push(Event::Text(raw.into_static()));
            }
            // Inline HTML: rasterize safe inline `<svg>...</svg>` snippets, allow strict
            // attribute-free formatting whitelist, and escape everything else.
            Event::InlineHtml(raw) => {
                if papyrus_markdown::html_block::is_svg_html_block(&raw) {
                    let (svg_buf, closed) = crate::rich::collect_inline_svg(&raw, &mut parser);
                    if closed
                        && crate::rich::is_standalone_svg(&svg_buf)
                        && let Some(image) = embedded_rich(
                            crate::rich::Kind::InlineSvg,
                            &svg_buf,
                            budget,
                            styled,
                            offscreen,
                            image_sink,
                        )
                    {
                        out.push(image);
                    } else {
                        out.push(Event::Text(svg_buf.into()));
                    }
                } else if is_whitelisted_inline_html(&raw) {
                    out.push(Event::InlineHtml(raw.into_static()));
                } else {
                    out.push(Event::Text(raw.into_static()));
                }
            }
            Event::Start(Tag::BlockQuote(Some(kind))) => {
                out.push(Event::Start(Tag::BlockQuote(Some(kind))));
                out.push(Event::Html(
                    format!(
                        "<p class=\"markdown-alert-title\">{}</p>\n",
                        alert_title(kind)
                    )
                    .into(),
                ));
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                code_depth += 1;
                out.push(Event::Start(Tag::CodeBlock(kind.into_static())));
            }
            Event::End(TagEnd::CodeBlock) => {
                code_depth = code_depth.saturating_sub(1);
                out.push(Event::End(TagEnd::CodeBlock));
            }
            // Styled HTML presents frontmatter as a restrained metadata bar (dropping duplicate title
            // when it matches the leading H1); Plain HTML preserves escaped `<pre>` text.
            Event::Start(Tag::MetadataBlock(_)) => {
                metadata = true;
                if styled {
                    let mut raw_meta = String::new();
                    for part in parser.by_ref() {
                        match part {
                            Event::Text(t) => raw_meta.push_str(&t),
                            Event::End(TagEnd::MetadataBlock(_)) => break,
                            _ => {}
                        }
                    }
                    metadata = false;
                    let idx = out.len();
                    pending_meta_idx = Some((idx, raw_meta.clone()));
                    out.push(Event::Html(
                        format_styled_frontmatter(&raw_meta, None).into(),
                    ));
                } else {
                    out.push(Event::Html("<pre>".into()));
                }
            }
            Event::End(TagEnd::MetadataBlock(_)) => {
                metadata = false;
                out.push(Event::Html("</pre>\n".into()));
            }
            Event::FootnoteReference(label) => {
                let key = label.into_string();
                let num = *fn_numbers.entry(key.clone()).or_insert_with(|| {
                    next_fn += 1;
                    next_fn
                });
                let occ = {
                    let c = fn_ref_counts.entry(key.clone()).or_insert(0);
                    *c += 1;
                    *c
                };
                let slug = fn_anchor_slug(&key);
                out.push(Event::InlineHtml(
                    format!(
                        "<sup class=\"footnote-reference\" id=\"fnref-{slug}-{occ}\"><a href=\"#fn-{slug}\">{num}</a></sup>"
                    )
                    .into(),
                ));
            }
            Event::Start(Tag::FootnoteDefinition(label)) => {
                let key = label.into_string();
                let num = *fn_numbers.entry(key.clone()).or_insert_with(|| {
                    next_fn += 1;
                    next_fn
                });
                let slug = fn_anchor_slug(&key);
                active_fn_def = Some(slug.clone());
                out.push(Event::Html(
                    format!(
                        "<div class=\"footnote-definition\" id=\"fn-{slug}\"><sup class=\"footnote-definition-label\">{num}</sup>"
                    )
                    .into(),
                ));
            }
            Event::End(TagEnd::FootnoteDefinition) => {
                if let Some(slug) = active_fn_def.take() {
                    out.push(Event::Html(
                        format!(
                            " <a class=\"footnote-backref\" href=\"#fnref-{slug}-1\" aria-label=\"返回正文\">↩</a></div>\n"
                        )
                        .into(),
                    ));
                } else {
                    out.push(Event::Html("</div>\n".into()));
                }
            }
            // Do not forward arbitrary heading attributes.
            Event::Start(Tag::Heading { level, id, .. }) => {
                if level == pulldown_cmark::HeadingLevel::H1 && first_h1_title.is_none() {
                    first_h1_title = Some(String::new());
                }
                out.push(Event::Start(Tag::Heading {
                    level,
                    id: id.map(CowStr::into_static),
                    classes: Vec::new(),
                    attrs: Vec::new(),
                }));
            }
            Event::End(TagEnd::Heading(pulldown_cmark::HeadingLevel::H1)) => {
                if let (Some(h1), Some((meta_idx, raw_meta))) =
                    (first_h1_title.as_deref(), pending_meta_idx.take())
                {
                    let trimmed = h1.trim();
                    if !trimmed.is_empty() {
                        out[meta_idx] =
                            Event::Html(format_styled_frontmatter(&raw_meta, Some(trimmed)).into());
                    }
                }
                out.push(Event::End(TagEnd::Heading(
                    pulldown_cmark::HeadingLevel::H1,
                )));
            }
            Event::Text(text) if code_depth == 0 && !metadata => {
                let mut combined = text.into_string();
                while let Some(Event::Text(_)) = parser.peek() {
                    if let Some(Event::Text(more)) = parser.next() {
                        combined.push_str(&more);
                    }
                }
                if pending_meta_idx.is_some()
                    && let Some(ref mut h1) = first_h1_title
                {
                    h1.push_str(&combined);
                }
                expand_inline_text_ext(combined.into(), dialect, inside_link, &mut out);
            }
            Event::End(TagEnd::Link) => {
                inside_link = false;
                out.push(Event::End(TagEnd::Link));
            }
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                inside_link = true;
                let dest = sanitize_link_dest(&dest_url);
                out.push(Event::Start(Tag::Link {
                    link_type,
                    dest_url: CowStr::from(dest),
                    title: title.into_static(),
                    id: id.into_static(),
                }));
            }
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                let alt = collect_alt(&mut parser);
                let (dest, keep_tag) =
                    match resolve_image(&dest_url, document, budget, offscreen, image_sink) {
                        ImageAction::Embed(data_url) => (CowStr::from(data_url), true),
                        ImageAction::Keep => (dest_url.into_static(), true),
                        ImageAction::Placeholder => (CowStr::from(String::new()), false),
                    };
                if keep_tag {
                    out.push(Event::Start(Tag::Image {
                        link_type,
                        dest_url: dest,
                        title: title.into_static(),
                        id: id.into_static(),
                    }));
                    out.push(Event::Text(CowStr::from(alt)));
                    out.push(Event::End(TagEnd::Image));
                } else {
                    out.push(Event::Text(CowStr::from(format!("[图片: {alt}]"))));
                }
            }
            other => out.push(other.into_static()),
        }
    }
    // Any unclosed split `<details>` block falls back atomically to escaped text.
    for (idx, raw) in open_details_indices {
        out[idx] = Event::Html(format!("<pre>{}</pre>", escape_html(&raw)).into());
    }
    out
}

fn fn_anchor_slug(label: &str) -> String {
    let mut s = String::with_capacity(label.len());
    for ch in label.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
            s.push(ch.to_ascii_lowercase());
        } else {
            s.push_str(&format!("u{:x}", ch as u32));
        }
    }
    if s.is_empty() { "note".to_owned() } else { s }
}

/// Render YAML frontmatter cleanly as a restrained metadata bar in Styled HTML,
/// suppressing `title:` when it duplicates the document's leading H1.
fn format_styled_frontmatter(raw: &str, h1_title: Option<&str>) -> String {
    let mut items = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((key, val)) = trimmed.split_once(':') {
            let k = key.trim();
            let v = val.trim().trim_matches('"').trim_matches('\'').trim();
            if k.eq_ignore_ascii_case("title")
                && let Some(h1) = h1_title
                && v.eq_ignore_ascii_case(h1.trim())
            {
                continue;
            }
            if !v.is_empty() {
                items.push(format!(
                    "<span class=\"papyrus-meta-item\">{}: {}</span>",
                    escape_html(k),
                    escape_html(v)
                ));
            }
        }
    }
    if items.is_empty() {
        String::new()
    } else {
        format!(
            "<aside class=\"papyrus-frontmatter\" aria-label=\"文档元信息\">{}</aside>\n",
            items.join("")
        )
    }
}

/// Flatten the inline content of an image into its alt text, consuming events
/// up to and including the matching `End(Image)`.
fn collect_alt<'a>(iter: &mut impl Iterator<Item = Event<'a>>) -> String {
    let mut alt = String::new();
    let mut depth = 0usize;
    for event in iter.by_ref() {
        match event {
            Event::Start(Tag::Image { .. }) => depth += 1,
            Event::End(TagEnd::Image) if depth == 0 => break,
            Event::End(TagEnd::Image) => depth -= 1,
            Event::InlineMath(src) => alt.push_str(&format!("${src}$")),
            Event::DisplayMath(src) => alt.push_str(&format!("$${src}$$")),
            Event::FootnoteReference(label) => alt.push_str(&format!("[^{label}]")),
            Event::Text(text) | Event::Code(text) => alt.push_str(&text),
            Event::Html(raw) | Event::InlineHtml(raw) => alt.push_str(&raw),
            Event::SoftBreak | Event::HardBreak => alt.push(' '),
            _ => {}
        }
    }
    alt
}

/// Strip ASCII control characters (browsers ignore them in URLs) and trim.
fn clean_url(url: &str) -> String {
    url.chars()
        .filter(|c| !c.is_ascii_control())
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Classify a URL without fetching anything.
fn classify(url: &str) -> UrlKind {
    let cleaned = clean_url(url);
    if cleaned.starts_with("//") {
        return UrlKind::Http;
    }
    // Explicit network shares are external resources, not local files.
    if cleaned.starts_with("\\\\") && !cleaned.starts_with("\\\\?\\") {
        return UrlKind::Blocked;
    }
    if cleaned.starts_with("\\\\?\\UNC\\") {
        return UrlKind::Blocked;
    }
    if let Some(colon) = cleaned.find(':') {
        let scheme = &cleaned[..colon];
        let scheme_like = !scheme.is_empty()
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        if scheme_like {
            // A single letter before ':' is a Windows drive, not a scheme.
            let drive_letter = scheme.len() == 1 && scheme.as_bytes()[0].is_ascii_alphabetic();
            if drive_letter {
                return UrlKind::Local;
            }
            return match scheme.to_ascii_lowercase().as_str() {
                "http" | "https" => UrlKind::Http,
                "mailto" => UrlKind::Mailto,
                "file" => {
                    // file:///path and file:C:/path are local; file://host/…
                    // addresses a network share.
                    let rest = &cleaned[colon + 1..];
                    let rest = rest.strip_prefix("//").unwrap_or(rest);
                    let local = rest.starts_with('/')
                        || (rest.len() >= 2
                            && rest.as_bytes()[1] == b':'
                            && rest.as_bytes()[0].is_ascii_alphabetic());
                    if local {
                        UrlKind::Local
                    } else {
                        UrlKind::Blocked
                    }
                }
                _ => UrlKind::Blocked,
            };
        }
    }
    UrlKind::Local
}

/// Links may navigate to http/https/mailto and local paths, but never run code.
fn sanitize_link_dest(dest: &str) -> String {
    let cleaned = clean_url(dest);
    match classify(&cleaned) {
        UrlKind::Local | UrlKind::Http | UrlKind::Mailto => cleaned,
        UrlKind::Blocked => "#".to_owned(),
    }
}

/// Returns `true` when `cleaned` is an absolute local path or `file:` URL
/// (never safe to leak verbatim into exported HTML or read outside `doc_dir`).
fn is_absolute_or_parent_escape(cleaned: &str) -> bool {
    let lower = cleaned.to_ascii_lowercase();
    if lower.starts_with("file:") || cleaned.starts_with('/') || cleaned.starts_with('\\') {
        return true;
    }
    let bytes = cleaned.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return true;
    }
    Path::new(cleaned).components().any(|c| {
        matches!(
            c,
            std::path::Component::Prefix(_)
                | std::path::Component::RootDir
                | std::path::Component::ParentDir
        )
    })
}

/// Decide how an image reference is exported. Only local, bounded raster/SVG
/// images strictly contained within the document's directory are embedded;
/// absolute paths and parent-directory escapes become placeholders so neither
/// arbitrary host files nor local machine paths/usernames can ever leak.
fn resolve_image(
    dest: &str,
    document: Option<&Path>,
    budget: &mut EmbedBudget,
    offscreen: Option<&OffscreenContext>,
    image_sink: &mut ImageSink<'_>,
) -> ImageAction {
    if !matches!(classify(dest), UrlKind::Local) {
        return ImageAction::Placeholder;
    }
    let cleaned = clean_url(dest);
    let decoded = percent_decode(&cleaned);
    if is_absolute_or_parent_escape(&cleaned) || is_absolute_or_parent_escape(&decoded) {
        return ImageAction::Placeholder;
    }
    let Some(document) = document else {
        return ImageAction::Keep;
    };
    if budget.count >= MAX_EMBED_COUNT {
        return ImageAction::Keep;
    }
    let base = document
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let canonical_base = fs::canonicalize(base).ok();
    for candidate in [cleaned.as_str(), decoded.as_str()] {
        if candidate.is_empty() {
            continue;
        }
        let full = base.join(candidate);
        let Ok(canonical_full) = fs::canonicalize(&full) else {
            continue;
        };
        if let Some(ref cbase) = canonical_base
            && !canonical_full.starts_with(cbase)
        {
            return ImageAction::Placeholder;
        }
        let Ok(metadata) = fs::metadata(&canonical_full) else {
            continue;
        };
        if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_EMBED_BYTES {
            return ImageAction::Keep;
        }
        if budget.total + metadata.len() > MAX_EMBED_TOTAL {
            return ImageAction::Keep;
        }
        let Ok(file) = fs::File::open(&canonical_full) else {
            return ImageAction::Keep;
        };
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        if file
            .take(MAX_EMBED_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
        {
            return ImageAction::Keep;
        }
        if bytes.is_empty() || bytes.len() as u64 > MAX_EMBED_BYTES {
            return ImageAction::Keep;
        }
        let raster_meta = match image::guess_format(&bytes) {
            Ok(ImageFormat::Png) => Some(("image/png", "png")),
            Ok(ImageFormat::Jpeg) => Some(("image/jpeg", "jpg")),
            Ok(ImageFormat::Bmp) => Some(("image/bmp", "bmp")),
            _ => None,
        };
        if let Some((mime, ext)) = raster_meta {
            budget.total += bytes.len() as u64;
            budget.count += 1;
            return ImageAction::Embed(image_sink.emit_image(bytes, mime, ext));
        }
        if !looks_like_svg(candidate, &bytes) {
            return ImageAction::Keep;
        }
        let Ok(rgba) = rasterize_svg_with_context(
            &bytes,
            MAX_SVG_EXPORT_SIDE,
            MAX_SVG_EXPORT_PIXELS,
            offscreen,
        ) else {
            return ImageAction::Keep;
        };
        let Ok(png) = encode_png(&rgba) else {
            return ImageAction::Keep;
        };
        let png_len = png.len() as u64;
        if png.is_empty() || png_len > MAX_EMBED_BYTES || budget.total + png_len > MAX_EMBED_TOTAL {
            return ImageAction::Keep;
        }
        budget.total += png_len;
        budget.count += 1;
        return ImageAction::Embed(image_sink.emit_image(png, "image/png", "png"));
    }
    ImageAction::Keep
}

/// Check whether a local image reference/content should be treated as SVG.
pub(crate) fn looks_like_svg(dest: &str, bytes: &[u8]) -> bool {
    if Path::new(dest)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
    {
        return true;
    }
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let mut start = 0;
    while start < bytes.len() && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    let head = &bytes[start..];
    head.starts_with(b"<svg")
        || head.starts_with(b"<?xml")
        || head.starts_with(b"<!DOCTYPE")
        || head.starts_with(b"<!--")
}

/// Rasterize SVG bytes through the bounded `vector` safety envelope and
/// return straight-alpha RGBA pixels ready for PNG encoding.
pub(crate) fn rasterize_svg(
    bytes: &[u8],
    max_side: u32,
    max_pixels: u64,
) -> io::Result<image::RgbaImage> {
    rasterize_svg_with_context(bytes, max_side, max_pixels, None)
}

fn rasterize_svg_with_context(
    bytes: &[u8],
    max_side: u32,
    max_pixels: u64,
    offscreen: Option<&OffscreenContext>,
) -> io::Result<image::RgbaImage> {
    if max_side == 0 || max_pixels == 0 {
        return Err(invalid_input("SVG export limits must be positive"));
    }
    let (natural_w, natural_h) = svg_intrinsic_size(bytes).unwrap_or((300.0, 150.0));
    let natural_w = f64::from(natural_w);
    let natural_h = f64::from(natural_h);
    let side_cap = f64::from(max_side);
    let mut scale = 1.0_f64;
    if natural_w > side_cap {
        scale = scale.min(side_cap / natural_w);
    }
    if natural_h > side_cap {
        scale = scale.min(side_cap / natural_h);
    }
    let pixel_cap = max_pixels as f64;
    let area = natural_w * natural_h;
    if area * scale * scale > pixel_cap {
        scale = scale.min((pixel_cap / area).sqrt());
    }
    let mut target_w = (natural_w * scale).round().clamp(1.0, side_cap) as u32;
    let mut target_h = (natural_h * scale).round().clamp(1.0, side_cap) as u32;
    let product = u64::from(target_w).saturating_mul(u64::from(target_h));
    if product > max_pixels {
        let factor = (max_pixels as f64 / product as f64).sqrt().min(0.999_999);
        target_w = ((f64::from(target_w) * factor).floor() as u32).max(1);
        target_h = ((f64::from(target_h) * factor).floor() as u32).max(1);
    }

    let raster = if let Some(ctx) = offscreen {
        vector::rasterize_with_context(bytes, target_w, target_h, ctx)?
    } else {
        vector::rasterize(bytes, target_w, target_h)?
    };
    let (width, height) = raster.dimensions();
    if width == 0 || height == 0 || u64::from(width).saturating_mul(u64::from(height)) > max_pixels
    {
        return Err(invalid_input("rendered SVG exceeds the resource limit"));
    }
    // `vector::rasterize*` returns straight-alpha BGRA for GPUI; restore RGBA.
    let mut data = raster.into_raw();
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    image::RgbaImage::from_raw(width, height, data)
        .ok_or_else(|| io::Error::other("SVG raster buffer size mismatch"))
}

/// Encode straight-alpha RGBA pixels as PNG bytes.
fn encode_png(image: &image::RgbaImage) -> io::Result<Vec<u8>> {
    let mut cursor = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image.clone())
        .write_to(&mut cursor, ImageFormat::Png)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok(cursor.into_inner())
}

/// Read intrinsic SVG dimensions without trusting or expanding entities.
fn svg_intrinsic_size(bytes: &[u8]) -> Option<(f32, f32)> {
    let text = std::str::from_utf8(bytes).ok()?;
    let doc = roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 4096,
            ..Default::default()
        },
    )
    .ok()?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        return None;
    }
    let width = root.attribute("width").and_then(parse_svg_length);
    let height = root.attribute("height").and_then(parse_svg_length);
    let view_box = root.attribute("viewBox").and_then(parse_view_box);
    let size = match (width, height, view_box) {
        (Some(w), Some(h), _) => Some((w, h)),
        (Some(w), None, Some((vw, vh))) if vw > 0.0 => Some((w, w * vh / vw)),
        (None, Some(h), Some((vw, vh))) if vh > 0.0 => Some((h * vw / vh, h)),
        (None, None, Some((vw, vh))) => Some((vw, vh)),
        _ => None,
    };
    size.filter(|(w, h)| w.is_finite() && h.is_finite() && *w > 0.0 && *h > 0.0)
}

/// Parse an SVG length attribute in CSS pixels; percentages and unknown
/// units fall back to the viewBox or default size.
fn parse_svg_length(value: &str) -> Option<f32> {
    let value = value.trim().to_ascii_lowercase();
    if value.is_empty() || value.ends_with('%') {
        return None;
    }
    let units = [
        ("px", 1.0_f32),
        ("pt", 96.0 / 72.0),
        ("pc", 16.0),
        ("in", 96.0),
        ("cm", 96.0 / 2.54),
        ("mm", 96.0 / 25.4),
        ("em", 16.0),
        ("ex", 8.0),
    ];
    let mut parsed = None;
    for &(suffix, factor) in &units {
        if let Some(number) = value.strip_suffix(suffix) {
            parsed = Some((number, factor));
            break;
        }
    }
    let (number, factor) = parsed.unwrap_or((value.as_str(), 1.0));
    let number: f32 = number.trim().parse().ok()?;
    let length = number * factor;
    (length.is_finite() && length > 0.0).then_some(length)
}

/// Parse the `viewBox` width/height (exact four-number form only).
fn parse_view_box(value: &str) -> Option<(f32, f32)> {
    let mut parts = value
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|part| !part.is_empty());
    let _x = parts.next()?.parse::<f32>().ok()?;
    let _y = parts.next()?.parse::<f32>().ok()?;
    let width = parts.next()?.parse::<f32>().ok()?;
    let height = parts.next()?.parse::<f32>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    (width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0)
        .then_some((width, height))
}

/// Minimal percent decoding for local file lookups (`%20` etc.).
fn percent_decode(text: &str) -> String {
    fn hex(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }
    fn escaped_byte(bytes: &[u8], i: usize) -> Option<u8> {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let high = hex(bytes[i + 1])?;
            let low = hex(bytes[i + 2])?;
            return Some(high * 16 + low);
        }
        None
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if let Some(byte) = escaped_byte(bytes, i) {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 encoding with padding (RFC 4648).
fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(BASE64_ALPHABET[(triple >> 18) as usize & 63] as char);
        out.push(BASE64_ALPHABET[(triple >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            BASE64_ALPHABET[(triple >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            BASE64_ALPHABET[triple as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Escape text for HTML bodies and attributes.
fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Chinese-friendly stylesheet; no external fonts, styles or scripts.
const CSS: &str = "\
:root { color-scheme: light; }
* { box-sizing: border-box; }
body {
  margin: 0;
  background: #ffffff;
  color: #1f2328;
  font-family: \"Microsoft YaHei\", \"微软雅黑\", \"PingFang SC\", \"Noto Sans CJK SC\",
    \"Source Han Sans SC\", \"Segoe UI\", sans-serif;
  font-size: 16px;
  line-height: 1.8;
  overflow-x: clip;
}
main.markdown-body {
  max-width: 840px; width: 100%; min-width: 0; margin: 0 auto;
  padding: 32px 24px 64px; overflow-wrap: anywhere;
}
h1, h2, h3, h4, h5, h6 { line-height: 1.4; margin: 1.6em 0 0.8em; font-weight: 600; }
h1 { font-size: 1.9em; border-bottom: 1px solid #d0d7de; padding-bottom: 0.3em; }
h2 { font-size: 1.5em; border-bottom: 1px solid #d0d7de; padding-bottom: 0.3em; }
h3 { font-size: 1.25em; }
p { margin: 0.8em 0; }
a { color: #0969da; text-decoration: none; }
a:hover { text-decoration: underline; }
img { max-width: 100%; height: auto; }
ul, ol { padding-left: 2em; margin: 0.8em 0; }
li { margin: 0.25em 0; }
li > input[type=\"checkbox\"] { margin-right: 0.4em; vertical-align: middle; }
blockquote {
  margin: 1em 0; padding: 0.2em 1em;
  border-left: 4px solid #d0d7de; color: #57606a;
}
blockquote.markdown-alert-note { border-left-color: #0969da; }
blockquote.markdown-alert-tip { border-left-color: #1a7f37; }
blockquote.markdown-alert-important { border-left-color: #8250df; }
blockquote.markdown-alert-warning { border-left-color: #9a6700; }
blockquote.markdown-alert-caution { border-left-color: #cf222e; }
.markdown-alert-title { font-weight: 600; margin: 0.2em 0 0.3em; font-size: 0.92em; letter-spacing: 0.02em; }
blockquote.markdown-alert-note .markdown-alert-title { color: #0969da; }
blockquote.markdown-alert-tip .markdown-alert-title { color: #1a7f37; }
blockquote.markdown-alert-important .markdown-alert-title { color: #8250df; }
blockquote.markdown-alert-warning .markdown-alert-title { color: #9a6700; }
blockquote.markdown-alert-caution .markdown-alert-title { color: #cf222e; }
kbd {
  display: inline-block; padding: 0.1em 0.45em; font-size: 0.85em;
  font-family: Consolas, \"Courier New\", monospace; line-height: 1.25;
  color: #1f2328; background: #f6f8fa; border: 1px solid #d0d7de;
  border-bottom-color: #afb8c1; border-radius: 4px; box-shadow: inset 0 -1px 0 #afb8c1;
}
details {
  margin: 0.9em 0; padding: 0.6em 1em; border: 1px solid #d0d7de;
  border-radius: 6px; background: #fafbfc;
}
details > summary { cursor: pointer; font-weight: 600; color: #1f2328; }
code {
  font-family: Consolas, \"Courier New\", monospace;
  font-size: 0.9em; background: #f6f8fa;
  padding: 0.15em 0.35em; border-radius: 4px;
}
pre {
  background: #f6f8fa; padding: 12px 16px;
  border-radius: 6px; overflow-x: auto; line-height: 1.6;
}
pre code { background: none; padding: 0; font-size: 0.85em; }
.hl-kw { color: #cf222e; }
.hl-ty { color: #953800; }
.hl-str { color: #0a3069; }
.hl-num { color: #0550ae; }
.hl-cmt { color: #6e7781; font-style: italic; }
.hl-fn { color: #8250df; }
.hl-attr { color: #116329; }
.hl-op { color: #cf222e; }
.hl-punc { color: #57606a; }
.hl-const { color: #0550ae; }
.hl-tag { color: #116329; }
.hl-var { color: #953800; }
table { border-collapse: collapse; margin: 1em 0; max-width: 100%; display: block; overflow-x: auto; }
th, td { border: 1px solid #d0d7de; padding: 6px 12px; vertical-align: middle; }
th { background: #f6f8fa; font-weight: 600; }
table:not(:has([rowspan])) tbody tr:nth-child(2n) td { background: #fafbfc; }
hr { border: none; border-top: 1px solid #d0d7de; margin: 2em 0; }
del { color: #57606a; }
.footnote-definition {
  font-size: 0.9em; color: #57606a; margin: 0.5em 0;
  padding-top: 0.4em; border-top: 1px solid #eaeef2;
}
.footnote-definition p { display: inline; margin: 0; }
.footnote-definition-label { font-weight: 600; color: #0969da; margin-right: 0.4em; }
.footnote-backref { margin-left: 0.35em; font-size: 0.85em; text-decoration: none; color: #0969da; }
sup.footnote-reference a { text-decoration: none; padding: 0 0.12em; }
aside.papyrus-frontmatter {
  display: flex; flex-wrap: wrap; gap: 6px 16px;
  font-size: 0.86em; color: #57606a;
  padding: 8px 12px; margin: 0 0 1.4em;
  background: #f8f9fb; border-left: 3px solid #cbd5e1; border-radius: 4px;
}
.papyrus-meta-item strong { color: #334155; font-weight: 600; }
.papyrus-layout { display: flex; align-items: flex-start; max-width: 1180px; margin: 0 auto; }
aside.papyrus-toc {
  width: 240px; flex: 0 0 240px; position: sticky; top: 0; max-height: 100vh; overflow-y: auto;
  padding: 28px 16px; border-right: 1px solid #e5e7eb; font-size: 0.88em; line-height: 1.5;
}
aside.papyrus-toc .papyrus-toc-title { font-weight: 600; margin-bottom: 10px; color: #57606a; }
aside.papyrus-toc ul { list-style: none; padding-left: 0; margin: 0; }
aside.papyrus-toc li { margin: 4px 0; }
@media (max-width: 900px) {
  .papyrus-layout { display: block; }
  aside.papyrus-toc { width: auto; position: static; max-height: none; border-right: none; border-bottom: 1px solid #e5e7eb; }
}
@media (max-width: 640px) {
  body { font-size: 15px; line-height: 1.75; }
  main.markdown-body { padding: 20px 14px 48px; max-width: 100%; }
  img { max-width: 100% !important; height: auto !important; }
  pre { padding: 10px 12px; max-width: 100%; }
  th, td { padding: 5px 8px; }
}
@media print {
  aside.papyrus-toc { display: none; }
  body { color: #000; }
  main.markdown-body { max-width: none; padding: 0; }
  a { color: #000; text-decoration: underline; }
  pre, blockquote { break-inside: avoid; }
}
";

/// Assemble the final single-file document with optional outline sidebar.
fn document_with_toc(title: &str, body: &str, toc: Option<&str>) -> String {
    document_with_style_and_licenses(title, body, toc, CSS, &[])
}

fn document_with_style_and_licenses(
    title: &str,
    body: &str,
    toc: Option<&str>,
    stylesheet: &str,
    license_comments: &[String],
) -> String {
    let inner = if let Some(toc_html) = toc {
        format!(
            "<div class=\"papyrus-layout\">\n{toc_html}<main class=\"markdown-body\">\n{body}\n</main>\n</div>"
        )
    } else {
        format!("<main class=\"markdown-body\">\n{body}\n</main>")
    };
    let license_block = if license_comments.is_empty() {
        String::new()
    } else {
        let joined = license_comments
            .iter()
            .map(|c| c.replace("--", "- -"))
            .collect::<Vec<_>>()
            .join("\n---\n");
        format!("<!--\n{joined}\n-->\n")
    };
    format!(
        "<!DOCTYPE html>\n\
         <html lang=\"zh-CN\">\n\
         <head>\n\
         <meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"generator\" content=\"Papyrus\">\n\
         <title>{}</title>\n\
         {license_block}\
         <style>\n{stylesheet}</style>\n\
         </head>\n\
         <body>\n\
         {inner}\n\
         </body>\n\
         </html>\n",
        escape_html(title)
    )
}

fn map_spawn_error(err: io::Error) -> io::Error {
    if err.kind() == io::ErrorKind::NotFound {
        io::Error::new(
            io::ErrorKind::NotFound,
            "pandoc executable not found; install Pandoc or use the native HTML export",
        )
    } else {
        err
    }
}

fn invalid_input(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn expand_inline_text_ext(
    text: CowStr<'static>,
    dialect: &papyrus_config::DialectOptions,
    inside_link: bool,
    out: &mut Vec<Event<'static>>,
) {
    let text = strip_wiki_links_for_html(text);
    use papyrus_markdown::dialect_scan::{InlineExtKind as Kind, scan_text_extensions};
    let matches = scan_text_extensions(&text, dialect, inside_link);
    if matches.is_empty() {
        out.push(Event::Text(text));
        return;
    }
    let mut cursor = 0;
    for m in matches {
        if cursor < m.full.start {
            out.push(Event::Text(text[cursor..m.full.start].to_owned().into()));
        }
        cursor = m.full.end;
        let inner = &text[m.inner];
        let (open, close) = match m.kind {
            Kind::Emoji(glyph) => {
                out.push(Event::Text(glyph.into()));
                continue;
            }
            Kind::AutoLink => {
                out.push(Event::Start(Tag::Link {
                    link_type: pulldown_cmark::LinkType::Autolink,
                    dest_url: sanitize_link_dest(inner).into(),
                    title: "".into(),
                    id: "".into(),
                }));
                out.push(Event::Text(inner.to_owned().into()));
                out.push(Event::End(TagEnd::Link));
                continue;
            }
            Kind::Highlight => ("<mark>", "</mark>"),
            Kind::Strikethrough => ("<del>", "</del>"),
            Kind::Subscript => ("<sub>", "</sub>"),
            Kind::Superscript => ("<sup>", "</sup>"),
        };
        out.push(Event::InlineHtml(open.into()));
        out.push(Event::Text(inner.to_owned().into()));
        out.push(Event::InlineHtml(close.into()));
    }
    if cursor < text.len() {
        out.push(Event::Text(text[cursor..].to_owned().into()));
    }
}

/// Convert `[[target#heading|alias]]` wiki-links in plain text to readable text.
fn strip_wiki_links_for_html(text: CowStr<'static>) -> CowStr<'static> {
    if !text.contains("[[") {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_ref();
    let mut changed = false;
    while let Some(open) = rest.find("[[") {
        if open > 0 && rest.as_bytes()[open - 1] == b'!' {
            out.push_str(&rest[..open + 2]);
            rest = &rest[open + 2..];
            continue;
        }
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("]]") else {
            break;
        };
        let inner = &after_open[..close];
        if inner.is_empty() || inner.contains('\n') || inner.contains('[') {
            out.push_str(&rest[..open + 2]);
            rest = after_open;
            continue;
        }
        out.push_str(&rest[..open]);
        let display = match inner.split_once('|') {
            Some((_, alias)) if !alias.trim().is_empty() => alias.trim(),
            Some((target, _)) => target.trim(),
            None => inner.trim(),
        };
        out.push_str(display);
        rest = &after_open[close + 2..];
        changed = true;
    }
    if !changed {
        return text;
    }
    out.push_str(rest);
    out.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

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
                "papyrus-export-{tag}-{}-{nanos}-{sequence}",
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

    fn encode_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba(rgba));
        let mut cursor = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut cursor, ImageFormat::Png)
            .expect("encode png");
        cursor.into_inner()
    }

    /// Independent base64 decoder used only to verify embedded payloads.
    fn base64_decode(text: &str) -> Vec<u8> {
        fn value(byte: u8) -> u32 {
            match byte {
                b'A'..=b'Z' => u32::from(byte - b'A'),
                b'a'..=b'z' => u32::from(byte - b'a') + 26,
                b'0'..=b'9' => u32::from(byte - b'0') + 52,
                b'+' => 62,
                b'/' => 63,
                _ => 0,
            }
        }
        let bytes: Vec<u8> = text.bytes().filter(|b| *b != b'=').collect();
        let mut out = Vec::new();
        for chunk in bytes.chunks(4) {
            let mut acc = 0u32;
            for (i, byte) in chunk.iter().enumerate() {
                acc |= value(*byte) << (18 - 6 * i);
            }
            out.push((acc >> 16) as u8);
            if chunk.len() > 2 {
                out.push((acc >> 8) as u8);
            }
            if chunk.len() > 3 {
                out.push(acc as u8);
            }
        }
        out
    }

    fn embedded_payload(html: &str) -> Option<Vec<u8>> {
        let start = html.find("base64,")? + 7;
        let end = html[start..].find('"')? + start;
        Some(base64_decode(&html[start..end]))
    }

    #[test]
    fn standalone_svg_is_static_and_preserves_surrounding_markdown() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="12"><rect width="24" height="12" fill="#3286fe"/></svg>"##;
        for block in [
            svg.to_owned(),
            svg.replace("><", ">\n<"),
            format!("```svg\n{svg}\n```"),
        ] {
            let result = html(&format!("前文\n\n{block}\n\n**后文**"), None).unwrap();
            let bytes = embedded_payload(&result).expect("static SVG");
            let image = image::load_from_memory(&bytes).unwrap().to_rgba8();
            assert_eq!(image.dimensions(), (24, 12));
            assert_eq!(image.get_pixel(5, 5).0, [50, 134, 254, 255]);
            assert!(result.contains("前文") && result.contains("<strong>后文</strong>"));
            assert!(!result.contains("<svg"));
        }
        let rejected = html(&svg.replace("<rect", "<script>bad()</script><rect"), None).unwrap();
        assert!(!rejected.contains("<script>bad") && !rejected.contains("data:image/png"));
    }

    #[test]
    fn html_structure_uses_chinese_css() {
        let out = html("# 标题\n\n正文段落。", None).expect("html");
        assert!(out.starts_with("<!DOCTYPE html>"));
        assert!(out.contains("lang=\"zh-CN\""));
        assert!(out.contains("charset=\"utf-8\""));
        assert!(out.contains("Microsoft YaHei"));
        assert!(out.contains("<h1>标题</h1>"));
        assert!(out.contains("<p>正文段落。</p>"));
        assert!(!out.contains("http://"), "no external resources: {out}");
        assert!(!out.contains("https://"), "no external resources: {out}");
    }

    #[test]
    fn html_supports_gfm() {
        let source = "| 甲 | 乙 |\n| --- | --- |\n| 1 | 2 |\n\n~~删除~~\n\n- [x] 完成\n- [ ] 待办\n\n> [!NOTE]\n> 提示\n\n脚注[^1]。\n\n[^1]: 说明";
        let out = html(source, None).expect("gfm");
        assert!(out.contains("<table>"));
        assert!(out.contains("<th>甲</th>"));
        assert!(out.contains("<del>删除</del>"));
        assert!(out.contains("checked=\"\""));
        assert!(out.contains("markdown-alert-note"));
        assert!(out.contains("footnote-definition"));
    }

    #[test]
    fn labelled_displays_and_forward_refs_render_in_both_exports() {
        let opts = papyrus_config::DialectOptions {
            enable_inline_math: true,
            ..Default::default()
        };
        let src = r"见 $\eqref{energy}$ 和 $\ref{missing}$

$$E=mc^2\label{energy}$$";
        for body in [
            html_with_options(src, None, &opts).unwrap(),
            html_without_styles(src, None, &opts).unwrap(),
        ] {
            assert_eq!(body.matches("data:image/png;base64,").count(), 2);
            assert!(body.contains(r#"alt="\text{(1)}""#));
            assert!(body.contains(r#"alt="E=mc^2\qquad\tag{1}""#));
            assert!(body.contains(r"$\ref{missing}$"));
        }
    }

    #[test]
    fn shared_dialect_and_safe_blocks_in_both_exports() {
        let opts = papyrus_config::DialectOptions {
            enable_subscript: true,
            enable_highlight: true,
            enable_auto_link: true,
            ..Default::default()
        };
        let source = "---\ntitle: <unsafe>\n---\n\n# 目标 {#dest onclick=bad}\n\n> - ~~**旧**~~ H~2~O ==新== :rocket: <kbd>K</kbd>\n\n[https://example.org](#dest) https://example.net\n\n<details>\n<summary>数据</summary>\n<table><tr><td>甲<br>乙</td></tr></table>\n</details>\n\n<div onclick=bad>拒绝</div>\n\n![前![内](x) $x$ 后](https://example.org/i)尾";
        for body in [
            html_with_options(source, None, &opts).unwrap(),
            html_without_styles(source, None, &opts).unwrap(),
        ] {
            for expected in [
                "title: &lt;unsafe&gt;",
                r#"<h1 id="dest">目标</h1>"#,
                "<del><strong>旧</strong></del>",
                "H<sub>2</sub>O",
                "<mark>新</mark>",
                "🚀",
                "<kbd>K</kbd>",
                "<summary>数据</summary>",
                "<td>甲<br>乙</td>",
                "&lt;div onclick=bad&gt;",
                "前内 $x$ 后]尾",
            ] {
                assert!(body.contains(expected), "{expected} in {body}");
            }
            assert_eq!(body.matches("<a href=").count(), 2);
            assert!(!body.contains("<div onclick"));
        }
    }

    #[test]
    fn html_escapes_raw_html() {
        let out = html(
            "<script>alert(\"x\")</script>\n\n行内 <img src=x onerror=alert(1)> 与 <b>粗体</b>",
            None,
        )
        .expect("escape");
        assert!(!out.contains("<script"), "script must be escaped");
        assert!(!out.contains("<img src=x"), "img must be escaped");
        assert!(out.contains("&lt;script&gt;"));
        assert!(out.contains("<b>粗体</b>"));
        assert!(out.contains("&lt;img"));
    }

    #[test]
    fn semantic_html_keeps_balanced_structure_and_escapes_untrusted_blocks() {
        let raw = "<ARTICLE><h2>题目</h2><blockquote><ol><li>甲</li><li>乙</li></ol></blockquote><dl><dt>词</dt><dd>义</dd></dl></ARTICLE>";
        let out = html(raw, None).unwrap();
        assert!(out.contains(&raw.to_ascii_lowercase()), "{out}");
        let inline = html(
            "例 <i>斜体</i> <samp>输出</samp> <q>引用</q> <dfn>定义</dfn>",
            None,
        )
        .unwrap();
        assert!(inline.contains("<i>斜体</i> <samp>输出</samp> <q>引用</q> <dfn>定义</dfn>"));
        for invalid in [
            "<article onclick=bad>事件</article>",
            "<section><script>bad()</script></section>",
            "<ol><li>甲</ol>",
            "<p><b style='color:red'>属性</b></p>",
        ] {
            assert!(static_html_block(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn html_blocks_dangerous_link_schemes() {
        let out = html(
            "[a](javascript:alert(1)) [b](JaVaScRiPt:alert(2)) [c](data:text/html,<script>) [d](vbscript:x)",
            None,
        )
        .expect("links");
        assert!(!out.to_ascii_lowercase().contains("javascript:"));
        assert!(!out.to_ascii_lowercase().contains("vbscript:"));
        assert!(!out.contains("data:text/html"));
        assert!(out.contains("href=\"#\""));
    }

    #[test]
    fn html_keeps_safe_links() {
        let out = html(
            "[相对](notes/other.md) [片段](#sec) [站点](https://example.com) <john@example.org>",
            None,
        )
        .expect("links");
        assert!(out.contains("href=\"notes/other.md\""));
        assert!(out.contains("href=\"#sec\""));
        assert!(out.contains("href=\"https://example.com\""));
        assert!(out.contains("mailto:john@example.org"));
    }

    #[test]
    fn html_remote_images_become_placeholders() {
        let out = html(
            "![猫](https://example.com/cat.png) ![狗](//example.com/dog.png) ![鼠](data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=)",
            None,
        )
        .expect("images");
        assert!(!out.contains("https://example.com/cat.png"));
        assert!(!out.contains("<img"));
        assert!(out.contains("[图片: 猫]"));
        assert!(out.contains("[图片: 狗]"));
        assert!(out.contains("[图片: 鼠]"));
    }

    #[test]
    fn html_embeds_local_png() {
        let temp = TempDir::new("embed");
        let bytes = encode_png(4, 4, [255, 0, 0, 255]);
        fs::write(temp.path().join("pic.png"), &bytes).expect("write png");
        let document = temp.path().join("doc.md");
        let out = html("![图](pic.png)", Some(&document)).expect("embed");
        assert!(out.contains("data:image/png;base64,"));
        assert_eq!(embedded_payload(&out).expect("payload"), bytes);
    }

    #[test]
    fn html_embeds_local_svg_as_png() {
        let temp = TempDir::new("svg-embed");
        let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\">\
                   <rect width=\"8\" height=\"8\" fill=\"#ff0000\"/></svg>";
        fs::write(temp.path().join("pic.svg"), svg).expect("write svg");
        let document = temp.path().join("doc.md");
        let out = html("![矢量](pic.svg)", Some(&document)).expect("embed svg");
        assert!(out.contains("data:image/png;base64,"));
        assert!(out.contains("alt=\"矢量\""));
        assert!(!out.contains("src=\"pic.svg\""));
        let payload = embedded_payload(&out).expect("payload");
        assert!(payload.starts_with(b"\x89PNG\r\n\x1a\n"));
        let decoded = image::load_from_memory(&payload)
            .expect("decode png")
            .to_rgba8();
        assert_eq!(decoded.dimensions(), (8, 8));
        assert_eq!(decoded.get_pixel(0, 0).0, [255, 0, 0, 255]);
    }

    #[test]
    fn html_failed_svg_keeps_reference_and_alt() {
        let temp = TempDir::new("svg-fail");
        let document = temp.path().join("doc.md");
        fs::write(
            temp.path().join("unsafe.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\">\
             <script>alert(1)</script></svg>",
        )
        .expect("write unsafe svg");
        fs::write(temp.path().join("malformed.svg"), "<svg").expect("write malformed svg");
        let out = html(
            "![坏图](unsafe.svg)\n\n![坏图2](malformed.svg)",
            Some(&document),
        )
        .expect("fallback");
        assert!(out.contains("src=\"unsafe.svg\""));
        assert!(out.contains("alt=\"坏图\""));
        assert!(out.contains("src=\"malformed.svg\""));
        assert!(out.contains("alt=\"坏图2\""));
        assert!(!out.contains("data:image/png;base64,"));
    }

    #[test]
    fn html_svg_render_is_bounded() {
        let temp = TempDir::new("svg-bounded");
        let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100000\" height=\"50000\">\
                   <rect width=\"100000\" height=\"50000\" fill=\"#00ff00\"/></svg>";
        fs::write(temp.path().join("huge.svg"), svg).expect("write svg");
        let document = temp.path().join("doc.md");
        let out = html("![大](huge.svg)", Some(&document)).expect("bounded svg");
        let payload = embedded_payload(&out).expect("payload");
        let decoded = image::load_from_memory(&payload)
            .expect("decode png")
            .to_rgba8();
        let (width, height) = decoded.dimensions();
        assert!(width <= MAX_SVG_EXPORT_SIDE && height <= MAX_SVG_EXPORT_SIDE);
        assert!(u64::from(width) * u64::from(height) <= MAX_SVG_EXPORT_PIXELS);
        assert_eq!(decoded.get_pixel(0, 0).0, [0, 255, 0, 255]);
    }

    #[test]
    fn html_oversized_svg_is_not_embedded() {
        let temp = TempDir::new("svg-big");
        let path = temp.path().join("big.svg");
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .expect("create svg");
        file.set_len(MAX_EMBED_BYTES + 1).expect("extend");
        drop(file);
        let document = temp.path().join("doc.md");
        let out = html("![大](big.svg)", Some(&document)).expect("keep");
        assert!(out.contains("src=\"big.svg\""));
        assert!(!out.contains("data:image/png;base64,"));
    }

    #[test]
    fn html_embeds_percent_encoded_path() {
        let temp = TempDir::new("encoded");
        let bytes = encode_png(2, 2, [0, 255, 0, 255]);
        fs::write(temp.path().join("my pic.png"), &bytes).expect("write png");
        let document = temp.path().join("doc.md");
        let out = html("![图](my%20pic.png)", Some(&document)).expect("embed");
        assert!(out.contains("data:image/png;base64,"));
        assert_eq!(embedded_payload(&out).expect("payload"), bytes);
    }

    #[test]
    fn html_missing_local_image_keeps_path() {
        let temp = TempDir::new("missing");
        let document = temp.path().join("doc.md");
        let out = html("![图](absent.png)", Some(&document)).expect("keep");
        assert!(out.contains("src=\"absent.png\""));
        assert!(!out.contains("data:image"));
    }

    #[test]
    fn html_without_document_path_keeps_relative() {
        let out = html("![图](pic.png)", None).expect("keep");
        assert!(out.contains("src=\"pic.png\""));
        assert!(!out.contains("data:image"));
    }

    #[test]
    fn html_oversized_image_is_not_embedded() {
        let temp = TempDir::new("big");
        let path = temp.path().join("big.png");
        fs::write(&path, encode_png(1, 1, [0, 0, 0, 255])).expect("write header");
        let file = OpenOptions::new().write(true).open(&path).expect("open");
        file.set_len(MAX_EMBED_BYTES + 1).expect("extend");
        drop(file);
        let document = temp.path().join("doc.md");
        let out = html("![图](big.png)", Some(&document)).expect("keep");
        assert!(out.contains("src=\"big.png\""));
        assert!(!out.contains("data:image"));
    }

    #[test]
    fn html_embed_budget_is_bounded() {
        let temp = TempDir::new("budget");
        let mut source = String::new();
        for i in 0..5 {
            let path = temp.path().join(format!("img{i}.png"));
            fs::write(&path, encode_png(1, 1, [0, 0, 0, 255])).expect("write header");
            let file = OpenOptions::new().write(true).open(&path).expect("open");
            file.set_len(MAX_EMBED_BYTES).expect("extend");
            drop(file);
            source.push_str(&format!("![图{i}](img{i}.png)\n\n"));
        }
        let document = temp.path().join("doc.md");
        let out = html(&source, Some(&document)).expect("budget");
        assert_eq!(out.matches("data:image/png;base64,").count(), 4);
        assert!(out.contains("src=\"img4.png\""), "fifth image keeps path");
    }

    #[test]
    fn html_escapes_title() {
        let temp = TempDir::new("title");
        let document = temp.path().join("a&b.md");
        let out = html("正文", Some(&document)).expect("title");
        assert!(out.contains("<title>a&amp;b</title>"));
    }

    #[test]
    fn base64_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        let data: Vec<u8> = (0..=255u8).collect();
        assert_eq!(base64_decode(&base64_encode(&data)), data);
    }

    #[test]
    fn url_classification() {
        assert!(matches!(classify("pic.png"), UrlKind::Local));
        assert!(matches!(classify("../pic.png"), UrlKind::Local));
        assert!(matches!(classify("#frag"), UrlKind::Local));
        assert!(matches!(classify("C:\\pics\\a.png"), UrlKind::Local));
        assert!(matches!(classify("file:///c:/a.png"), UrlKind::Local));
        assert!(matches!(classify("file:c:/a.png"), UrlKind::Local));
        assert!(matches!(
            classify("\\\\server\\share\\a.png"),
            UrlKind::Blocked
        ));
        assert!(matches!(
            classify("file://server/share/a.png"),
            UrlKind::Blocked
        ));
        assert!(matches!(classify("https://x/y"), UrlKind::Http));
        assert!(matches!(classify("//x/y"), UrlKind::Http));
        assert!(matches!(classify("mailto:a@b.c"), UrlKind::Mailto));
        assert!(matches!(classify("javascript:x"), UrlKind::Blocked));
        assert!(matches!(
            classify("data:image/png;base64,AA"),
            UrlKind::Blocked
        ));
        assert!(matches!(classify("java\tscript:x"), UrlKind::Blocked));
    }

    #[test]
    fn pandoc_refuses_existing_target() {
        let temp = TempDir::new("pandoc-exists");
        let target = temp.path().join("out.html");
        fs::write(&target, "keep").expect("write target");
        let err = pandoc("# 你好", &target, None).expect_err("must refuse");
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&target).expect("read"), "keep");
        assert_eq!(fs::read_dir(temp.path()).expect("dir").count(), 1);
    }

    #[test]
    fn pandoc_rejects_unsafe_extensions() {
        let temp = TempDir::new("pandoc-ext");
        let err = pandoc("x", &temp.path().join("out.--lua-filter=evil"), None)
            .expect_err("injection extension");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let err = pandoc("x", &temp.path().join("out"), None).expect_err("no extension");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(fs::read_dir(temp.path()).expect("dir").count(), 0);
    }

    #[test]
    fn pandoc_rejects_missing_resource_dir() {
        let temp = TempDir::new("pandoc-dir");
        let err = pandoc(
            "x",
            &temp.path().join("out.html"),
            Some(&temp.path().join("absent")),
        )
        .expect_err("missing dir");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn pandoc_exports_or_reports_missing_program() {
        let temp = TempDir::new("pandoc-run");
        let target = temp.path().join("out.html");
        match pandoc("# 你好\n\n世界", &target, Some(temp.path())) {
            Ok(()) => {
                let content = fs::read_to_string(&target).expect("read export");
                assert!(content.contains("你好"));
                // No temporary files remain.
                assert_eq!(fs::read_dir(temp.path()).expect("dir").count(), 1);
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                assert!(!target.exists(), "no partial target without pandoc");
                assert_eq!(fs::read_dir(temp.path()).expect("dir").count(), 0);
            }
            Err(err) => panic!("unexpected pandoc failure: {err}"),
        }
    }

    #[test]
    fn underline_inline_html_exports_cleanly_while_xss_is_escaped() {
        let md = "<u>下划线</u> <mark>高亮</mark> <u onclick=\"alert(1)\">坏</u> <script>evil()</script> <img src=x onerror=alert(1)>";
        let out = html(md, None).expect("html export");
        assert!(out.contains("<u>下划线</u>"));
        assert!(out.contains("<mark>高亮</mark>"));
        assert!(!out.contains("<u onclick"));
        assert!(!out.contains("<script>"));
        assert!(!out.contains("<img "));
        assert!(out.contains("&lt;img "));
    }

    #[test]
    fn highlight_and_tilde_family_respect_dialect_options() {
        let mut opts = papyrus_config::DialectOptions::default();
        let out_off = html_with_options("==key== H~2~O ~~del~~", None, &opts).unwrap();
        assert!(!out_off.contains("<mark>"));
        assert!(!out_off.contains("<sub>"));
        assert!(out_off.contains("<del>del</del>"));

        opts.enable_highlight = true;
        opts.enable_subscript = true;
        let out_on = html_with_options("==key== H~2~O ~~del~~", None, &opts).unwrap();
        assert!(out_on.contains("<mark>key</mark>"));
        assert!(out_on.contains("H<sub>2</sub>O"));
        assert!(out_on.contains("<del>del</del>"));
    }

    #[test]
    fn html_without_styles_omits_style_block() {
        let opts = papyrus_config::DialectOptions::default();
        let plain = html_without_styles("# Title\n\n<u>text</u>", None, &opts).unwrap();
        assert!(!plain.contains("<style>"));
        assert!(plain.contains("<u>text</u>"));
    }

    #[test]
    fn pandoc_cancellable_aborts_cleanly_without_leaving_temp_files() {
        let temp = TempDir::new("pandoc-cancel");
        let target = temp.path().join("canceled.docx");
        let cancel = AtomicBool::new(true);
        let err = pandoc_cancellable("# 你好", &target, None, &cancel, Duration::from_secs(5))
            .expect_err("canceled export must return Interrupted");
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert!(!target.exists());
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }

    #[test]
    fn html_with_sidebar_builds_toc_and_pdf_supports_letter_paper() {
        let opts = papyrus_config::DialectOptions::default();
        let src = "# 第一章\n\n正文\n\n## 第二节\n\n内容";
        let with_toc = html_with_sidebar(src, None, &opts, true).unwrap();
        assert!(with_toc.contains("<aside class=\"papyrus-toc\""));
        assert!(with_toc.contains("href=\"#heading-1\""));
        assert!(with_toc.contains("id=\"heading-1\""));
        assert!(with_toc.contains("第一章") && with_toc.contains("第二节"));

        let without_toc = html_with_sidebar(src, None, &opts, false).unwrap();
        assert!(!without_toc.contains("<aside class=\"papyrus-toc\""));

        let temp = TempDir::new("pdf-letter");
        let target = temp.path().join("letter.pdf");
        let never = AtomicBool::new(false);
        crate::pdf::export_with_paper_cancellable(
            src,
            None,
            &target,
            &opts,
            crate::pdf::PageSize::from_name("Letter"),
            &never,
            |_, _| {},
        )
        .unwrap();
        let bytes = fs::read(&target).unwrap();
        let raw = String::from_utf8_lossy(&bytes);
        assert!(raw.contains("/MediaBox [0 0 612.00 792.00]"));
    }

    #[test]
    fn html_blocks_parent_traversal_and_absolute_local_image_leaks() {
        let temp = TempDir::new("traversal");
        let docs = temp.path().join("docs");
        fs::create_dir_all(&docs).unwrap();
        let secret = temp.path().join("secret.png");
        fs::write(&secret, encode_png(2, 2, [255, 0, 0, 255])).unwrap();
        let document = docs.join("note.md");
        let abs = secret.to_string_lossy().replace('\\', "/");
        let src = format!(
            "![父目录](../secret.png)\n\n![绝对路径]({abs})\n\n![文件协议](file:///{abs})\n"
        );
        let out = html(&src, Some(&document)).unwrap();
        assert!(!out.contains("data:image/png;base64,"));
        assert!(!out.contains("secret.png"));
        assert!(!out.contains(&abs));
        assert!(out.contains("[图片: 父目录]"));
        assert!(out.contains("[图片: 绝对路径]"));
        assert!(out.contains("[图片: 文件协议]"));
    }

    #[test]
    fn styled_html_highlights_code_while_plain_html_stays_uncolored() {
        let src =
            "```ts\n// comment\nconst count: number = 42;\n```\n\n```unknown\n<raw> & text\n```\n";
        let opts = papyrus_config::DialectOptions::default();
        let styled = html_with_options(src, None, &opts).unwrap();
        assert!(styled.contains("<span class=\"hl-cmt\">// comment</span>"));
        assert!(styled.contains("<span class=\"hl-kw\">const</span>"));
        assert!(styled.contains("<span class=\"hl-num\">42</span>"));
        assert!(styled.contains("&lt;raw&gt; &amp; text"));
        assert!(!styled.contains("<raw>"));

        let plain = html_without_styles(src, None, &opts).unwrap();
        assert!(!plain.contains("hl-kw"));
        assert!(!plain.contains("style=\""));
        assert!(plain.contains("const count: number = 42;"));
        assert!(plain.contains("&lt;raw&gt; &amp; text"));
    }

    #[test]
    fn html_supports_multiline_details_alert_titles_and_wikilinks() {
        let src = "> [!WARNING]\n> 注意事项\n\n<details>\n<summary>折叠标题</summary>\n\n内部段落与 [[guide/intro|指南链接]]。\n\n</details>\n";
        let out = html(src, None).unwrap();
        assert!(out.contains("<p class=\"markdown-alert-title\">Warning</p>"));
        assert!(out.contains("<details>") && out.contains("<summary>折叠标题</summary>"));
        assert!(out.contains("</details>"));
        assert!(out.contains("指南链接") && !out.contains("[[guide/intro"));
    }
}
