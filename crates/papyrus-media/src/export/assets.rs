// Copyright (c) 2026 LeuJasYoh and Papyrus contributors
// SPDX-License-Identifier: MIT

//! Font asset preparation, OFL license verification, cancellable base64 encoding,
//! and atomic offline directory bundle publication for styled HTML export (M5b).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use super::css::{BODY_FONT_ALIAS, CODE_FONT_ALIAS, CssFontFace};
use crate::render_snapshot::{
    ExportContext, ExportDiagnostic, ExportDiagnosticSeverity, ExportFormat, ExportStyleMode,
    FrozenFontAsset, HtmlDelivery,
};

/// Upper bound on base64-encoded JetBrains Mono code faces in lightweight single-file HTML
/// (`jb.regular` + `jb.italic` + `jb.bold` = 360,300 + 368,112 + 365,464 bytes).
pub const LIGHTWEIGHT_CODE_BASE64_BUDGET: usize = 1_093_876;

/// Exact base64 ASCII byte count of the bundled `LXGWWenKai-Regular.ttf` (25,937,144 raw bytes).
pub const FULL_CJK_BASE64_BYTES: usize = 34_582_860;

/// Combined base64 ASCII byte count of `wenkai.regular` plus all three JetBrains Mono faces.
pub const FULL_SINGLE_FILE_ALL_FONTS_BASE64_BYTES: usize = 35_676_736;

/// User-facing estimated single-file size (in MiB/MB) when full CJK embedding is enabled.
pub const FULL_CJK_ESTIMATED_MB: u32 = 36;

/// Base64 streaming chunk size: largest multiple of 3 within 256 KiB so chunks
/// concatenate seamlessly without mid-stream `=` padding.
const BASE64_CHUNK_BYTES: usize = 256 * 1024 - (256 * 1024) % 3;

const WENKAI_OFL_PATH: &str = "lxgw-wenkai/OFL.txt";
const JETBRAINS_MONO_OFL_PATH: &str = "jetbrains-mono/OFL.txt";

const WENKAI_OFL_TEXT: &str = include_str!("../../../../assets/fonts/lxgw-wenkai/OFL.txt");
const JETBRAINS_MONO_OFL_TEXT: &str =
    include_str!("../../../../assets/fonts/jetbrains-mono/OFL.txt");

static STAGE_NONCE: AtomicU64 = AtomicU64::new(0);

/// Verify and return the embedded SIL Open Font License text for `license_path`
/// against the compiled-in [`crate::font_assets::inventory`] SHA-256 manifest.
///
/// Returns `(relative_license_path_under_licenses_dir, license_text)` on success.
pub fn verified_ofl_license(license_path: &str) -> Option<(&'static str, &'static str)> {
    let (canonical_path, text) = match license_path {
        WENKAI_OFL_PATH => (WENKAI_OFL_PATH, WENKAI_OFL_TEXT),
        JETBRAINS_MONO_OFL_PATH => (JETBRAINS_MONO_OFL_PATH, JETBRAINS_MONO_OFL_TEXT),
        _ => return None,
    };
    let entry = crate::font_assets::inventory()
        .iter()
        .find(|e| e.path == canonical_path)?;
    if text.len() as u64 != entry.bytes {
        return None;
    }
    let digest = sha256_hex(text.as_bytes());
    if digest != entry.sha256 {
        return None;
    }
    Some((canonical_path, text))
}

/// Which monospace code font faces are actually referenced by a rendered HTML body.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CodeFacesUsed {
    pub regular: bool,
    pub italic: bool,
    pub bold: bool,
}

/// Metadata record for a single font asset emitted into an HTML export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlFontRecord {
    pub id: String,
    pub family: String,
    pub postscript: String,
    pub weight: u16,
    pub italic: bool,
    pub sha256: String,
    pub raw_bytes: usize,
    pub base64_bytes: usize,
    pub relative_path: Option<String>,
    pub license_relative_path: Option<String>,
}

/// Content-addressed image asset ready to be written into `<stem>.assets/images/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlImageAsset {
    pub hash_filename: String,
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

/// Structured audit report returned by styled HTML export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlExportReport {
    pub delivery: HtmlDelivery,
    pub embed_full_cjk: bool,
    pub html_bytes: usize,
    pub assets_dir_name: Option<String>,
    pub fonts: Vec<HtmlFontRecord>,
    pub licenses: Vec<String>,
    pub image_count: usize,
    pub code_base64_bytes: usize,
    pub cjk_base64_bytes: usize,
    pub diagnostics: Vec<ExportDiagnostic>,
}

/// Prepared `@font-face` declarations, records, license comments, and diagnostics
/// for single-file HTML export.
#[derive(Debug, Clone, Default)]
pub struct PreparedSingleFileFonts {
    pub faces: Vec<CssFontFace>,
    pub records: Vec<HtmlFontRecord>,
    pub license_comments: Vec<String>,
    pub code_base64_bytes: usize,
    pub cjk_base64_bytes: usize,
    pub diagnostics: Vec<ExportDiagnostic>,
}

/// Detect which JetBrains Mono faces (`regular`, `italic`, `bold`) are needed by `html_body`.
///
/// - `regular`: body contains `<code>`, `<pre>`, or `<kbd>`.
/// - `italic`: body contains `class="hl-cmt"`, or `<em>`/`<i>` inside `<code>`/`<pre>`/`<kbd>`,
///   or `<code>`/`<pre>`/`<kbd>` inside `<em>`/`<i>`.
/// - `bold`: body contains `class="hl-kw"`, or `<strong>`/`<b>` inside `<code>`/`<pre>`/`<kbd>`,
///   or `<code>`/`<pre>`/`<kbd>` inside `<strong>`/`<b>`/`<h1>`..`<h6>`.
pub fn detect_code_faces_used(html_body: &str) -> CodeFacesUsed {
    let mut used = CodeFacesUsed::default();
    let mut code_depth: usize = 0;
    let mut em_depth: usize = 0;
    let mut strong_depth: usize = 0;

    let mut rest = html_body;
    while let Some((_, after_lt)) = rest.split_once('<') {
        if let Some(after_comment) = after_lt.strip_prefix("!--") {
            if let Some((_, tail)) = after_comment.split_once("-->") {
                rest = tail;
                continue;
            }
            break;
        }
        let Some((token, tail)) = split_tag_end(after_lt) else {
            break;
        };
        rest = tail;

        let trimmed = token.trim();
        if trimmed.is_empty() || trimmed.starts_with('!') || trimmed.starts_with('?') {
            continue;
        }

        if let Some(closing) = trimmed.strip_prefix('/') {
            let name = closing
                .trim()
                .split(|c: char| c.is_ascii_whitespace())
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            match name.as_str() {
                "code" | "pre" | "kbd" => code_depth = code_depth.saturating_sub(1),
                "em" | "i" => em_depth = em_depth.saturating_sub(1),
                "strong" | "b" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    strong_depth = strong_depth.saturating_sub(1);
                }
                _ => {}
            }
            continue;
        }

        let self_closing = trimmed.ends_with('/');
        let inner = trimmed.trim_end_matches('/').trim_end();
        let name_end = inner
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(inner.len());
        let name = inner[..name_end].to_ascii_lowercase();
        let attrs = inner[name_end..].trim();

        if has_html_class(attrs, "hl-cmt") {
            used.italic = true;
        }
        if has_html_class(attrs, "hl-kw") {
            used.bold = true;
        }

        match name.as_str() {
            "code" | "pre" | "kbd" => {
                used.regular = true;
                if em_depth > 0 {
                    used.italic = true;
                }
                if strong_depth > 0 {
                    used.bold = true;
                }
                if !self_closing {
                    code_depth += 1;
                }
            }
            "em" | "i" => {
                if code_depth > 0 {
                    used.italic = true;
                }
                if !self_closing {
                    em_depth += 1;
                }
            }
            "strong" | "b" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                if code_depth > 0 {
                    used.bold = true;
                }
                if !self_closing {
                    strong_depth += 1;
                }
            }
            _ => {}
        }
    }

    used
}

fn split_tag_end(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    for (i, &b) in bytes.iter().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some((&s[..i], &s[i + 1..])),
            None => {}
        }
    }
    None
}

fn has_html_class(attrs: &str, target_class: &str) -> bool {
    if attrs.is_empty() {
        return false;
    }
    let bytes = attrs.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let key_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let key = &attrs[key_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let value = if bytes.get(i) == Some(&b'=') {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            if matches!(bytes[i], b'"' | b'\'') {
                let q = bytes[i];
                i += 1;
                let v_start = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                let v = &attrs[v_start..i];
                if i < bytes.len() {
                    i += 1;
                }
                Some(v)
            } else {
                let v_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                Some(&attrs[v_start..i])
            }
        } else {
            None
        };
        if key.eq_ignore_ascii_case("class")
            && let Some(class_list) = value
            && class_list
                .split_ascii_whitespace()
                .any(|tok| tok == target_class)
        {
            return true;
        }
    }
    false
}

/// Encode `data` using RFC 4648 standard Base64 in 256 KiB-bounded multiple-of-3 chunks,
/// polling `cancel` before every chunk.
pub fn base64_encode_cancellable(data: &[u8], cancel: &AtomicBool) -> io::Result<String> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    check_canceled(cancel)?;
    if data.is_empty() {
        return Ok(String::new());
    }

    let out_len = data.len().div_ceil(3).saturating_mul(4);
    let mut out = Vec::with_capacity(out_len);

    for chunk in data.chunks(BASE64_CHUNK_BYTES) {
        check_canceled(cancel)?;
        let (triples, remainder) = chunk.as_chunks::<3>();
        for tri in triples {
            let n = ((tri[0] as u32) << 16) | ((tri[1] as u32) << 8) | (tri[2] as u32);
            out.push(TABLE[((n >> 18) & 0x3F) as usize]);
            out.push(TABLE[((n >> 12) & 0x3F) as usize]);
            out.push(TABLE[((n >> 6) & 0x3F) as usize]);
            out.push(TABLE[(n & 0x3F) as usize]);
        }
        match remainder {
            [] => {}
            [a] => {
                let n = (*a as u32) << 16;
                out.push(TABLE[((n >> 18) & 0x3F) as usize]);
                out.push(TABLE[((n >> 12) & 0x3F) as usize]);
                out.push(b'=');
                out.push(b'=');
            }
            [a, b] => {
                let n = ((*a as u32) << 16) | ((*b as u32) << 8);
                out.push(TABLE[((n >> 18) & 0x3F) as usize]);
                out.push(TABLE[((n >> 12) & 0x3F) as usize]);
                out.push(TABLE[((n >> 6) & 0x3F) as usize]);
                out.push(b'=');
            }
            _ => unreachable!("chunks_exact(3) remainder has at most 2 bytes"),
        }
    }

    Ok(String::from_utf8(out).expect("RFC 4648 base64 is always valid ASCII"))
}

/// Percent-encode every byte outside RFC 3986 unreserved (`A-Z`, `a-z`, `0-9`, `-`, `_`, `.`, `~`)
/// and `/` so spaces, CJK characters, `#`, `?`, `%`, and quotes are safe relative URLs.
pub fn percent_encode_rel_path(rel: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(rel.len());
    for &b in rel.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

/// Compute the companion directory name `<stem>.assets` for `target_html`.
pub fn assets_dir_name_for_html(target_html: &Path) -> io::Result<String> {
    let stem = target_html
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "HTML export target must have a non-empty UTF-8 file stem",
            )
        })?;
    Ok(format!("{stem}.assets"))
}

/// Prepare single-file `@font-face` data URLs, audit records, OFL license notices,
/// and diagnostics according to the frozen [`ExportContext`] policy.
pub fn prepare_single_file_fonts(
    ctx: &ExportContext,
    used_code: CodeFacesUsed,
    cancel: &AtomicBool,
) -> io::Result<PreparedSingleFileFonts> {
    ctx.validate()?;
    check_canceled(cancel)?;

    if ctx.format != ExportFormat::Html
        || matches!(
            ctx.presentation.style,
            ExportStyleMode::ExistingPreset { .. }
        )
    {
        return Ok(PreparedSingleFileFonts::default());
    }

    let mut prepared = PreparedSingleFileFonts::default();
    let mut seen_licenses: BTreeSet<&'static str> = BTreeSet::new();

    if ctx.presentation.embed_full_cjk {
        let wenkai = ctx
            .fonts
            .assets
            .iter()
            .find(|a| a.id == "wenkai.regular")
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "完整离线单文件 HTML 需要捆绑字体资产 `wenkai.regular`，但当前快照中不可用",
                )
            })?;
        let (lic_rel, lic_text) = require_verified_ofl(wenkai)?;
        let b64 = base64_encode_cancellable(&wenkai.bytes, cancel)?;
        let b64_len = b64.len();
        prepared.cjk_base64_bytes = b64_len;
        prepared.faces.push(CssFontFace {
            family_alias: BODY_FONT_ALIAS.to_owned(),
            weight: 400,
            style: "normal",
            src_url: format!("data:font/ttf;base64,{b64}"),
        });
        prepared.records.push(HtmlFontRecord {
            id: wenkai.id.clone(),
            family: wenkai.family.clone(),
            postscript: wenkai.postscript.clone(),
            weight: wenkai.weight,
            italic: wenkai.italic,
            sha256: wenkai.sha256.clone(),
            raw_bytes: wenkai.bytes.len(),
            base64_bytes: b64_len,
            relative_path: None,
            license_relative_path: None,
        });
        if seen_licenses.insert(lic_rel) {
            prepared
                .license_comments
                .push(format_license_comment(lic_rel, lic_text));
        }
    } else {
        prepared.diagnostics.push(ExportDiagnostic {
            code: "html_lightweight_cjk_fallback",
            severity: ExportDiagnosticSeverity::Info,
            message: "轻量单文件 HTML 未内嵌完整中文字体（LXGW WenKai）；未安装本地霞鹜文楷的系统将回退至 Microsoft YaHei / SimSun，字形与换行可能存在轻微差异。".to_owned(),
        });
    }

    let code_targets: [(&str, bool, u16, &'static str); 3] = [
        ("jb.regular", used_code.regular, 400, "normal"),
        ("jb.italic", used_code.italic, 400, "italic"),
        ("jb.bold", used_code.bold, 700, "normal"),
    ];

    for (id, needed, css_weight, css_style) in code_targets {
        if !needed {
            continue;
        }
        let Some(asset) = ctx.fonts.assets.iter().find(|a| a.id == id) else {
            continue;
        };
        let (lic_rel, lic_text) = require_verified_ofl(asset)?;
        let b64 = base64_encode_cancellable(&asset.bytes, cancel)?;
        let b64_len = b64.len();
        prepared.code_base64_bytes = prepared.code_base64_bytes.saturating_add(b64_len);
        if prepared.code_base64_bytes > LIGHTWEIGHT_CODE_BASE64_BUDGET {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "单文件 HTML 代码字体 base64 体积（{} B）超出预算上限（{} B）",
                    prepared.code_base64_bytes, LIGHTWEIGHT_CODE_BASE64_BUDGET
                ),
            ));
        }
        prepared.faces.push(CssFontFace {
            family_alias: CODE_FONT_ALIAS.to_owned(),
            weight: css_weight,
            style: css_style,
            src_url: format!("data:font/ttf;base64,{b64}"),
        });
        prepared.records.push(HtmlFontRecord {
            id: asset.id.clone(),
            family: asset.family.clone(),
            postscript: asset.postscript.clone(),
            weight: asset.weight,
            italic: asset.italic,
            sha256: asset.sha256.clone(),
            raw_bytes: asset.bytes.len(),
            base64_bytes: b64_len,
            relative_path: None,
            license_relative_path: None,
        });
        if seen_licenses.insert(lic_rel) {
            prepared
                .license_comments
                .push(format_license_comment(lic_rel, lic_text));
        }
    }

    Ok(prepared)
}

/// Write an offline directory bundle (`<stem>.html` + `<stem>.assets/{fonts,licenses,images}`)
/// using private staging, SHA-256 verification, exclusive HTML creation, and selective rollback
/// that preserves any pre-existing user files or shared assets.
pub fn write_directory_bundle<F>(
    ctx: &ExportContext,
    target_html: &Path,
    images: &[HtmlImageAsset],
    render_html: F,
    cancel: &AtomicBool,
) -> io::Result<HtmlExportReport>
where
    F: FnOnce(&[CssFontFace], &[String], &str) -> io::Result<String>,
{
    ctx.validate()?;
    check_canceled(cancel)?;

    // Refuse to overwrite an existing HTML target before staging anything.
    match fs::symlink_metadata(target_html) {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "HTML export target already exists",
            ));
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }

    let assets_dir_name = assets_dir_name_for_html(target_html)?;
    let parent = target_html
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let assets_root = parent.join(&assets_dir_name);
    let encoded_prefix = percent_encode_rel_path(&assets_dir_name);

    // Collect bundled fonts & OFL licenses for styled HTML modes.
    let mut faces: Vec<CssFontFace> = Vec::new();
    let mut records: Vec<HtmlFontRecord> = Vec::new();
    let mut licenses: Vec<String> = Vec::new();
    let mut staged_items: Vec<StagedFile<'_>> = Vec::new();
    let mut seen_licenses: BTreeSet<&'static str> = BTreeSet::new();

    if ctx.format == ExportFormat::Html
        && matches!(
            ctx.presentation.style,
            ExportStyleMode::FollowDocument | ExportStyleMode::PrintLight
        )
    {
        let bundle_order: [(&str, &'static str, u16, &'static str); 4] = [
            ("wenkai.regular", BODY_FONT_ALIAS, 400, "normal"),
            ("jb.regular", CODE_FONT_ALIAS, 400, "normal"),
            ("jb.italic", CODE_FONT_ALIAS, 400, "italic"),
            ("jb.bold", CODE_FONT_ALIAS, 700, "normal"),
        ];

        for (id, family_alias, css_weight, css_style) in bundle_order {
            let Some(asset) = ctx.fonts.assets.iter().find(|a| a.id == id) else {
                continue;
            };
            let actual_sha = sha256_hex(&asset.bytes);
            if actual_sha != asset.sha256 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("字体资产 `{}` SHA-256 校验不匹配", asset.id),
                ));
            }
            let (lic_rel, lic_text) = require_verified_ofl(asset)?;
            let font_rel = format!("fonts/{}.ttf", asset.sha256);
            let license_rel = format!("licenses/{lic_rel}");

            faces.push(CssFontFace {
                family_alias: family_alias.to_owned(),
                weight: css_weight,
                style: css_style,
                src_url: format!("{encoded_prefix}/{font_rel}"),
            });
            records.push(HtmlFontRecord {
                id: asset.id.clone(),
                family: asset.family.clone(),
                postscript: asset.postscript.clone(),
                weight: asset.weight,
                italic: asset.italic,
                sha256: asset.sha256.clone(),
                raw_bytes: asset.bytes.len(),
                base64_bytes: 0,
                relative_path: Some(font_rel.clone()),
                license_relative_path: Some(license_rel.clone()),
            });
            staged_items.push(StagedFile {
                rel_path: font_rel,
                expected_sha256: asset.sha256.clone(),
                bytes: asset.bytes.as_slice(),
            });
            if seen_licenses.insert(lic_rel) {
                let lic_sha = sha256_hex(lic_text.as_bytes());
                licenses.push(license_rel.clone());
                staged_items.push(StagedFile {
                    rel_path: license_rel,
                    expected_sha256: lic_sha,
                    bytes: lic_text.as_bytes(),
                });
            }
        }
    }

    // Validate and deduplicate images.
    let mut unique_images: BTreeMap<&str, (&[u8], String)> = BTreeMap::new();
    for img in images {
        validate_single_segment_filename(&img.hash_filename)?;
        let digest = sha256_hex(&img.bytes);
        if let Some((_, existing_digest)) = unique_images.get(img.hash_filename.as_str()) {
            if existing_digest != &digest {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("重复的图片资产名 `{}` 内容摘要冲突", img.hash_filename),
                ));
            }
            continue;
        }
        unique_images.insert(img.hash_filename.as_str(), (img.bytes.as_slice(), digest));
    }
    for (filename, (bytes, digest)) in &unique_images {
        staged_items.push(StagedFile {
            rel_path: format!("images/{filename}"),
            expected_sha256: digest.clone(),
            bytes,
        });
    }

    // Stage all assets in a private sibling directory cleaned up on every exit path.
    let staging = StagingDirGuard::create_in(parent)?;
    for item in &staged_items {
        check_canceled(cancel)?;
        let staged_path = join_rel_path(staging.path(), &item.rel_path);
        if let Some(p) = staged_path.parent() {
            fs::create_dir_all(p)?;
        }
        write_and_verify_file(&staged_path, item.bytes, &item.expected_sha256)?;
    }

    check_canceled(cancel)?;
    let html_content = render_html(&faces, &licenses, &encoded_prefix)?;
    check_canceled(cancel)?;

    // Publish staged assets into `<stem>.assets/` with selective rollback tracking.
    let mut rollback = PublishRollback::default();
    let published_assets_dir = if !staged_items.is_empty() {
        for item in &staged_items {
            check_canceled(cancel)?;
            let staged_path = join_rel_path(staging.path(), &item.rel_path);
            let dest_path = join_rel_path(&assets_root, &item.rel_path);
            publish_staged_file(
                &staged_path,
                &dest_path,
                item.bytes,
                &item.expected_sha256,
                &mut rollback,
            )?;
        }
        Some(assets_dir_name)
    } else {
        None
    };

    check_canceled(cancel)?;

    // Write final HTML LAST via exclusive create (`create_new`) so an existing file is
    // never clobbered and partial HTML is removed on any write/sync/cancel error.
    let mut html_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target_html)?;
    rollback.record_file(target_html.to_path_buf());
    let write_result = html_file
        .write_all(html_content.as_bytes())
        .and_then(|()| html_file.sync_all());
    // Close the handle before any potential Windows rollback unlink.
    drop(html_file);
    write_result?;
    check_canceled(cancel)?;

    rollback.commit();

    Ok(HtmlExportReport {
        delivery: HtmlDelivery::Directory,
        embed_full_cjk: false,
        html_bytes: html_content.len(),
        assets_dir_name: published_assets_dir,
        fonts: records,
        licenses,
        image_count: unique_images.len(),
        code_base64_bytes: 0,
        cjk_base64_bytes: 0,
        diagnostics: ctx.diagnostics.clone(),
    })
}

struct StagedFile<'a> {
    rel_path: String,
    expected_sha256: String,
    bytes: &'a [u8],
}

struct StagingDirGuard {
    path: PathBuf,
}

impl StagingDirGuard {
    fn create_in(parent: &Path) -> io::Result<Self> {
        let pid = std::process::id();
        for _ in 0..128 {
            let seq = STAGE_NONCE.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let candidate = parent.join(format!(".papyrus-html-stage-{pid}-{nanos}-{seq}"));
            match fs::create_dir(&candidate) {
                Ok(()) => return Ok(Self { path: candidate }),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "failed to allocate unique HTML export staging directory",
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Selective rollback guard: removes ONLY files and empty directories created by this job.
#[derive(Default)]
struct PublishRollback {
    newly_created_files: Vec<PathBuf>,
    newly_created_dirs: Vec<PathBuf>,
    committed: bool,
}

impl PublishRollback {
    fn record_file(&mut self, path: PathBuf) {
        self.newly_created_files.push(path);
    }

    fn record_dir(&mut self, path: PathBuf) {
        self.newly_created_dirs.push(path);
    }

    fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for PublishRollback {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        for file in self.newly_created_files.iter().rev() {
            let _ = fs::remove_file(file);
        }
        // Only remove empty directories that this job created; never touch pre-existing dirs/files.
        for dir in self.newly_created_dirs.iter().rev() {
            let _ = fs::remove_dir(dir);
        }
    }
}

fn ensure_dir_tracked(dir: &Path, rollback: &mut PublishRollback) -> io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    let mut missing = Vec::new();
    let mut cursor = Some(dir);
    while let Some(path) = cursor {
        if path.exists() {
            if !path.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!(
                        "destination path `{}` already exists as a non-directory",
                        path.display()
                    ),
                ));
            }
            break;
        }
        missing.push(path.to_path_buf());
        cursor = path.parent().filter(|p| !p.as_os_str().is_empty());
    }
    for path in missing.into_iter().rev() {
        match fs::create_dir(&path) {
            Ok(()) => rollback.record_dir(path),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists && path.is_dir() => {}
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

fn publish_staged_file(
    staged_path: &Path,
    dest_path: &Path,
    bytes: &[u8],
    expected_sha256: &str,
    rollback: &mut PublishRollback,
) -> io::Result<()> {
    if let Some(parent) = dest_path.parent() {
        ensure_dir_tracked(parent, rollback)?;
    }

    // If destination already exists, never overwrite or delete it and never add it to rollback.
    match fs::symlink_metadata(dest_path) {
        Ok(meta) => {
            if meta.is_file() && file_sha256_hex(dest_path)? == expected_sha256 {
                return Ok(());
            }
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "destination asset `{}` already exists with different content",
                    dest_path.display()
                ),
            ));
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }

    // Try atomic hard-link first (never overwrites); fall back to exclusive create + write.
    match fs::hard_link(staged_path, dest_path) {
        Ok(()) => {
            rollback.record_file(dest_path.to_path_buf());
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            if fs::symlink_metadata(dest_path).is_ok_and(|m| m.is_file())
                && file_sha256_hex(dest_path)? == expected_sha256
            {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!(
                        "destination asset `{}` appeared concurrently with different content",
                        dest_path.display()
                    ),
                ))
            }
        }
        Err(_) => {
            let mut file = match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dest_path)
            {
                Ok(f) => f,
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    if fs::symlink_metadata(dest_path).is_ok_and(|m| m.is_file())
                        && file_sha256_hex(dest_path)? == expected_sha256
                    {
                        return Ok(());
                    }
                    return Err(err);
                }
                Err(err) => return Err(err),
            };
            rollback.record_file(dest_path.to_path_buf());
            let write_res = file.write_all(bytes).and_then(|()| file.sync_all());
            drop(file);
            write_res?;
            if file_sha256_hex(dest_path)? != expected_sha256 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "published asset `{}` failed SHA-256 verification",
                        dest_path.display()
                    ),
                ));
            }
            Ok(())
        }
    }
}

fn write_and_verify_file(path: &Path, bytes: &[u8], expected_sha256: &str) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    let actual = file_sha256_hex(path)?;
    if actual != expected_sha256 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "staged asset `{}` failed SHA-256 verification",
                path.display()
            ),
        ));
    }
    Ok(())
}

fn file_sha256_hex(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn require_verified_ofl(asset: &FrozenFontAsset) -> io::Result<(&'static str, &'static str)> {
    let Some(path) = asset.license_path.as_deref() else {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("字体资产 `{}` 缺少 OFL 许可声明，禁止分发或内嵌", asset.id),
        ));
    };
    verified_ofl_license(path).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "字体资产 `{}` 的 OFL 许可文件 `{path}` 未通过校验",
                asset.id
            ),
        )
    })
}

fn format_license_comment(lic_rel: &str, lic_text: &str) -> String {
    let safe_text = lic_text.replace("*/", "* /").replace("-->", "-- >");
    format!("Bundled Font License ({lic_rel})\n{safe_text}")
}

fn validate_single_segment_filename(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
        || name.contains("..")
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid image asset filename: `{name}`"),
        ));
    }
    Ok(())
}

fn join_rel_path(root: &Path, rel: &str) -> PathBuf {
    let mut out = root.to_path_buf();
    for segment in rel.split('/') {
        out.push(segment);
    }
    out
}

fn check_canceled(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "export canceled",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use papyrus_config::{DialectOptions, ExportSettings};

    use crate::render_snapshot::{
        ExportContextParams, ExportPresentation, ExportThemeSnapshot, FrozenFontBundle,
    };

    fn make_mock_font(
        id: &str,
        family: &str,
        weight: u16,
        italic: bool,
        license_path: Option<&str>,
        bytes: Vec<u8>,
    ) -> FrozenFontAsset {
        let sha256 = sha256_hex(&bytes);
        FrozenFontAsset {
            id: id.to_owned(),
            family: family.to_owned(),
            postscript: format!("{family}-{id}"),
            weight,
            italic,
            face_index: 0,
            sha256,
            license_path: license_path.map(str::to_owned),
            bytes: Arc::new(bytes),
        }
    }

    fn make_context(
        style: ExportStyleMode,
        delivery: HtmlDelivery,
        embed_full_cjk: bool,
        assets: Vec<FrozenFontAsset>,
    ) -> ExportContext {
        let mut fonts = FrozenFontBundle::system_only(1);
        fonts.assets = assets;
        ExportContext::new(ExportContextParams {
            document_version: 1,
            content_id: 1,
            source: Arc::from("# Hello\n\n`code`\n"),
            document_path: None,
            dialect: DialectOptions::default(),
            format: ExportFormat::Html,
            presentation: ExportPresentation {
                style,
                html_delivery: delivery,
                embed_full_cjk,
                paper_pattern: false,
                strict_fonts: false,
            },
            export_settings: ExportSettings::default(),
            theme: Arc::new(ExportThemeSnapshot::fallback(false)),
            fonts: Arc::new(fonts),
            extra_diagnostics: Vec::new(),
        })
    }

    #[test]
    fn verified_ofl_license_matches_manifest_digests() {
        let (wk_path, wk_text) =
            verified_ofl_license("lxgw-wenkai/OFL.txt").expect("wenkai OFL valid");
        assert_eq!(wk_path, "lxgw-wenkai/OFL.txt");
        assert_eq!(wk_text.len(), 5265);
        assert!(wk_text.contains("SIL OPEN FONT LICENSE"));

        let (jb_path, jb_text) =
            verified_ofl_license("jetbrains-mono/OFL.txt").expect("jetbrains OFL valid");
        assert_eq!(jb_path, "jetbrains-mono/OFL.txt");
        assert_eq!(jb_text.len(), 4492);
        assert!(jb_text.contains("SIL OPEN FONT LICENSE"));

        assert!(verified_ofl_license("unknown/OFL.txt").is_none());
        assert!(verified_ofl_license("../lxgw-wenkai/OFL.txt").is_none());
    }

    #[test]
    fn detect_code_faces_used_covers_all_combinations() {
        assert_eq!(
            detect_code_faces_used(
                "<p>Plain <b>bold</b> <i>italic</i> <br><img src=\"a.png\"></p>"
            ),
            CodeFacesUsed::default()
        );
        assert_eq!(
            detect_code_faces_used("<!-- <code>ignored</code> --><p>text</p>"),
            CodeFacesUsed::default()
        );
        assert_eq!(
            detect_code_faces_used("<p>Use <kbd>Ctrl</kbd> + <code>C</code></p>"),
            CodeFacesUsed {
                regular: true,
                italic: false,
                bold: false,
            }
        );
        assert_eq!(
            detect_code_faces_used("<p><em><code>italic_code</code></em></p>"),
            CodeFacesUsed {
                regular: true,
                italic: true,
                bold: false,
            }
        );
        assert_eq!(
            detect_code_faces_used("<pre><code><em>inner</em></code></pre>"),
            CodeFacesUsed {
                regular: true,
                italic: true,
                bold: false,
            }
        );
        assert_eq!(
            detect_code_faces_used("<h2>Heading with <code>inline</code></h2>"),
            CodeFacesUsed {
                regular: true,
                italic: false,
                bold: true,
            }
        );
        assert_eq!(
            detect_code_faces_used(
                "<pre><code><span class=\"hl-kw\">fn</span> <span class=\"hl-cmt\">// cmt</span></code></pre>"
            ),
            CodeFacesUsed {
                regular: true,
                italic: true,
                bold: true,
            }
        );
    }

    #[test]
    fn base64_encode_cancellable_matches_rfc4648_and_chunks() {
        let never = AtomicBool::new(false);
        let vectors = [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ];
        for (input, expected) in vectors {
            let encoded = base64_encode_cancellable(input.as_bytes(), &never).unwrap();
            assert_eq!(encoded, expected);
        }

        // Multi-chunk input must not contain mid-stream padding.
        let large = vec![0xABu8; BASE64_CHUNK_BYTES * 2 + 17];
        let encoded = base64_encode_cancellable(&large, &never).unwrap();
        assert_eq!(encoded.len(), large.len().div_ceil(3) * 4);
        assert!(!encoded[..encoded.len() - 2].contains('='));

        let canceled = AtomicBool::new(true);
        let err = base64_encode_cancellable(b"hello", &canceled).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn percent_encode_rel_path_preserves_slashes_and_encodes_specials() {
        assert_eq!(
            percent_encode_rel_path("doc.assets/fonts/abc_123-4.ttf"),
            "doc.assets/fonts/abc_123-4.ttf"
        );
        assert_eq!(
            percent_encode_rel_path("中文 文档 #1?.assets/a%20'b'"),
            "%E4%B8%AD%E6%96%87%20%E6%96%87%E6%A1%A3%20%231%3F.assets/a%2520%27b%27"
        );
    }

    #[test]
    fn assets_dir_name_for_html_extracts_stem_and_rejects_empty() {
        assert_eq!(
            assets_dir_name_for_html(Path::new("D:/docs/我的笔记.html")).unwrap(),
            "我的笔记.assets"
        );
        assert_eq!(
            assets_dir_name_for_html(Path::new("report final.html")).unwrap(),
            "report final.assets"
        );
        let err = assets_dir_name_for_html(Path::new("")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn prepare_single_file_fonts_lightweight_omits_wenkai_and_embeds_only_used_code() {
        let assets = vec![
            make_mock_font(
                "wenkai.regular",
                "LXGW WenKai",
                400,
                false,
                Some("lxgw-wenkai/OFL.txt"),
                vec![1, 2, 3, 4],
            ),
            make_mock_font(
                "jb.regular",
                "JetBrains Mono",
                400,
                false,
                Some("jetbrains-mono/OFL.txt"),
                vec![10; 120],
            ),
            make_mock_font(
                "jb.italic",
                "JetBrains Mono",
                400,
                true,
                Some("jetbrains-mono/OFL.txt"),
                vec![20; 120],
            ),
            make_mock_font(
                "jb.bold",
                "JetBrains Mono",
                558,
                false,
                Some("jetbrains-mono/OFL.txt"),
                vec![30; 120],
            ),
        ];
        let ctx = make_context(
            ExportStyleMode::FollowDocument,
            HtmlDelivery::SingleFile,
            false,
            assets,
        );
        let never = AtomicBool::new(false);
        let used = CodeFacesUsed {
            regular: true,
            italic: false,
            bold: true,
        };
        let prepared = prepare_single_file_fonts(&ctx, used, &never).unwrap();

        assert_eq!(prepared.cjk_base64_bytes, 0);
        assert!(prepared.code_base64_bytes > 0);
        assert!(prepared.code_base64_bytes <= LIGHTWEIGHT_CODE_BASE64_BUDGET);
        assert_eq!(prepared.records.len(), 2);
        assert_eq!(prepared.records[0].id, "jb.regular");
        assert_eq!(prepared.records[1].id, "jb.bold");
        assert_eq!(prepared.faces.len(), 2);
        assert_eq!(prepared.faces[0].family_alias, CODE_FONT_ALIAS);
        assert_eq!(prepared.faces[0].weight, 400);
        assert_eq!(prepared.faces[0].style, "normal");
        assert_eq!(prepared.faces[1].family_alias, CODE_FONT_ALIAS);
        assert_eq!(prepared.faces[1].weight, 700);
        assert_eq!(prepared.faces[1].style, "normal");
        assert_eq!(prepared.license_comments.len(), 1);
        assert!(
            prepared
                .diagnostics
                .iter()
                .any(|d| d.code == "html_lightweight_cjk_fallback"
                    && d.severity == ExportDiagnosticSeverity::Info)
        );
    }

    #[test]
    fn prepare_single_file_fonts_full_cjk_requires_wenkai_and_valid_license() {
        let never = AtomicBool::new(false);

        // Missing wenkai.regular -> NotFound (never silent fallback).
        let missing_ctx = make_context(
            ExportStyleMode::FollowDocument,
            HtmlDelivery::SingleFile,
            true,
            Vec::new(),
        );
        let err =
            prepare_single_file_fonts(&missing_ctx, CodeFacesUsed::default(), &never).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);

        // Invalid license -> PermissionDenied.
        let bad_lic_ctx = make_context(
            ExportStyleMode::FollowDocument,
            HtmlDelivery::SingleFile,
            true,
            vec![make_mock_font(
                "wenkai.regular",
                "LXGW WenKai",
                400,
                false,
                Some("untrusted/OFL.txt"),
                vec![7; 30],
            )],
        );
        let err =
            prepare_single_file_fonts(&bad_lic_ctx, CodeFacesUsed::default(), &never).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        // Valid wenkai.regular -> succeeds with BODY_FONT_ALIAS and OFL comment.
        let ok_ctx = make_context(
            ExportStyleMode::FollowDocument,
            HtmlDelivery::SingleFile,
            true,
            vec![make_mock_font(
                "wenkai.regular",
                "LXGW WenKai",
                400,
                false,
                Some("lxgw-wenkai/OFL.txt"),
                vec![9; 30],
            )],
        );
        let prepared =
            prepare_single_file_fonts(&ok_ctx, CodeFacesUsed::default(), &never).unwrap();
        assert_eq!(prepared.faces.len(), 1);
        assert_eq!(prepared.faces[0].family_alias, BODY_FONT_ALIAS);
        assert_eq!(prepared.faces[0].weight, 400);
        assert_eq!(prepared.faces[0].style, "normal");
        assert!(
            prepared.faces[0]
                .src_url
                .starts_with("data:font/ttf;base64,")
        );
        assert_eq!(prepared.cjk_base64_bytes, 40);
        assert_eq!(prepared.license_comments.len(), 1);
        assert!(prepared.diagnostics.is_empty());
    }

    #[test]
    fn prepare_single_file_fonts_existing_preset_embeds_nothing() {
        let ctx = make_context(
            ExportStyleMode::ExistingPreset {
                preset: "papyrus-html".to_owned(),
            },
            HtmlDelivery::SingleFile,
            true,
            Vec::new(),
        );
        let never = AtomicBool::new(false);
        let prepared = prepare_single_file_fonts(
            &ctx,
            CodeFacesUsed {
                regular: true,
                italic: true,
                bold: true,
            },
            &never,
        )
        .unwrap();
        assert!(prepared.faces.is_empty());
        assert!(prepared.records.is_empty());
        assert!(prepared.diagnostics.is_empty());
    }

    #[test]
    fn write_directory_bundle_writes_hashed_assets_licenses_and_html() {
        let tmp = tempfile::tempdir().unwrap();
        let target_html = tmp.path().join("中文 笔记.html");
        let wk = make_mock_font(
            "wenkai.regular",
            "LXGW WenKai",
            400,
            false,
            Some("lxgw-wenkai/OFL.txt"),
            b"fake-wenkai-ttf-bytes".to_vec(),
        );
        let jb = make_mock_font(
            "jb.bold",
            "JetBrains Mono",
            558,
            false,
            Some("jetbrains-mono/OFL.txt"),
            b"fake-jb-bold-ttf-bytes".to_vec(),
        );
        let wk_sha = wk.sha256.clone();
        let jb_sha = jb.sha256.clone();

        let ctx = make_context(
            ExportStyleMode::FollowDocument,
            HtmlDelivery::Directory,
            false,
            vec![wk, jb],
        );
        let images = vec![HtmlImageAsset {
            hash_filename: "deadbeef.png".to_owned(),
            mime: "image/png",
            bytes: b"png-bytes".to_vec(),
        }];
        let never = AtomicBool::new(false);

        let report = write_directory_bundle(
            &ctx,
            &target_html,
            &images,
            |faces, licenses, prefix| {
                assert_eq!(faces.len(), 2);
                assert_eq!(faces[0].family_alias, BODY_FONT_ALIAS);
                assert_eq!(faces[0].src_url, format!("{prefix}/fonts/{wk_sha}.ttf"));
                assert_eq!(faces[1].family_alias, CODE_FONT_ALIAS);
                assert_eq!(faces[1].weight, 700);
                assert_eq!(faces[1].src_url, format!("{prefix}/fonts/{jb_sha}.ttf"));
                assert_eq!(
                    licenses,
                    &[
                        "licenses/lxgw-wenkai/OFL.txt".to_owned(),
                        "licenses/jetbrains-mono/OFL.txt".to_owned(),
                    ]
                );
                Ok(format!("<!doctype html><!-- {prefix} -->"))
            },
            &never,
        )
        .unwrap();

        assert_eq!(report.delivery, HtmlDelivery::Directory);
        assert_eq!(report.assets_dir_name.as_deref(), Some("中文 笔记.assets"));
        assert_eq!(report.fonts.len(), 2);
        assert_eq!(report.licenses.len(), 2);
        assert_eq!(report.image_count, 1);
        assert!(target_html.is_file());

        let assets_dir = tmp.path().join("中文 笔记.assets");
        assert!(
            assets_dir
                .join("fonts")
                .join(format!("{wk_sha}.ttf"))
                .is_file()
        );
        assert!(
            assets_dir
                .join("fonts")
                .join(format!("{jb_sha}.ttf"))
                .is_file()
        );
        assert!(assets_dir.join("licenses/lxgw-wenkai/OFL.txt").is_file());
        assert!(assets_dir.join("licenses/jetbrains-mono/OFL.txt").is_file());
        assert!(assets_dir.join("images/deadbeef.png").is_file());

        // No leftover staging directory.
        let stage_leftovers: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".papyrus-html-stage-")
            })
            .collect();
        assert!(stage_leftovers.is_empty());

        // Second export to the same HTML target must fail with AlreadyExists without overwriting.
        let err = write_directory_bundle(
            &ctx,
            &target_html,
            &images,
            |_, _, _| Ok("overwrite".to_owned()),
            &never,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    }

    #[test]
    fn write_directory_bundle_rollback_preserves_preexisting_files_and_cleans_new_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let target_html = tmp.path().join("doc.html");
        let assets_dir = tmp.path().join("doc.assets");
        let fonts_dir = assets_dir.join("fonts");
        fs::create_dir_all(&fonts_dir).unwrap();

        // Pre-existing unrelated user file and pre-existing identical font file.
        let user_file = assets_dir.join("keep-me.txt");
        fs::write(&user_file, b"important user file").unwrap();

        let wk_bytes = b"shared-wenkai-bytes".to_vec();
        let wk = make_mock_font(
            "wenkai.regular",
            "LXGW WenKai",
            400,
            false,
            Some("lxgw-wenkai/OFL.txt"),
            wk_bytes.clone(),
        );
        let shared_font_path = fonts_dir.join(format!("{}.ttf", wk.sha256));
        fs::write(&shared_font_path, &wk_bytes).unwrap();

        let jb = make_mock_font(
            "jb.regular",
            "JetBrains Mono",
            400,
            false,
            Some("jetbrains-mono/OFL.txt"),
            b"new-jb-bytes".to_vec(),
        );
        let new_jb_path = fonts_dir.join(format!("{}.ttf", jb.sha256));

        let ctx = make_context(
            ExportStyleMode::FollowDocument,
            HtmlDelivery::Directory,
            false,
            vec![wk, jb],
        );

        // Cancel inside `render_html` after staging; then also test rollback after asset publish
        // by cancelling right before HTML commit via a second test case below.
        let cancel = AtomicBool::new(false);
        let err = write_directory_bundle(
            &ctx,
            &target_html,
            &[],
            |_, _, _| {
                cancel.store(true, Ordering::Release);
                Ok("<html></html>".to_owned())
            },
            &cancel,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert!(!target_html.exists());
        assert!(!new_jb_path.exists());
        assert!(shared_font_path.is_file());
        assert_eq!(fs::read(&user_file).unwrap(), b"important user file");

        // Now trigger failure AFTER assets are published by colliding on target_html concurrently.
        let never = AtomicBool::new(false);
        let err = write_directory_bundle(
            &ctx,
            &target_html,
            &[HtmlImageAsset {
                hash_filename: "img1.png".to_owned(),
                mime: "image/png",
                bytes: b"img-bytes".to_vec(),
            }],
            |_, _, _| {
                // Simulate concurrent creation of target_html right before commit.
                fs::write(&target_html, b"preexisting-race").unwrap();
                Ok("<html>new</html>".to_owned())
            },
            &never,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        // Concurrent target_html untouched; newly created jb font & image rolled back;
        // pre-existing shared font and user file preserved!
        assert_eq!(fs::read(&target_html).unwrap(), b"preexisting-race");
        assert!(!new_jb_path.exists());
        assert!(!assets_dir.join("images/img1.png").exists());
        assert!(!assets_dir.join("images").exists());
        assert!(shared_font_path.is_file());
        assert_eq!(fs::read(&user_file).unwrap(), b"important user file");
    }

    #[test]
    fn write_directory_bundle_rejects_path_traversal_in_image_filename() {
        let tmp = tempfile::tempdir().unwrap();
        let target_html = tmp.path().join("doc.html");
        let ctx = make_context(
            ExportStyleMode::FollowDocument,
            HtmlDelivery::Directory,
            false,
            Vec::new(),
        );
        let never = AtomicBool::new(false);
        let err = write_directory_bundle(
            &ctx,
            &target_html,
            &[HtmlImageAsset {
                hash_filename: "../escape.png".to_owned(),
                mime: "image/png",
                bytes: b"bad".to_vec(),
            }],
            |_, _, _| Ok("<html/>".to_owned()),
            &never,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }
}
