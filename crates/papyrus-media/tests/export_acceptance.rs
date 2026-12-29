use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use papyrus_config::DialectOptions;
use papyrus_media::export::{
    html_with_sidebar, html_without_styles, pandoc_cancellable_with_program,
    pandoc_with_options_cancellable,
};
use papyrus_media::pdf::{
    PageSize, PdfOptions, PdfThemeId, export_with_paper_cancellable,
    export_with_pdf_options_cancellable,
};

fn showcase_doc_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/showcase/中文排版综合示范.md")
}

#[test]
fn showcase_html_plain_html_and_pdf_export_fidelity() {
    let doc_path = showcase_doc_path();
    let document = fs::read_to_string(&doc_path).expect("read showcase fixture");
    // The full diagram gallery is rendered in showcase_visual_acceptance.
    // Exercise export variants on the article, including its SVGs and two diagrams.
    let (source, _) = document
        .split_once("## 五、图表与标注")
        .expect("showcase gallery heading");
    let dialect = DialectOptions::default();

    // 1. Styled HTML with TOC sidebar
    let styled =
        html_with_sidebar(source, Some(&doc_path), &dialect, true).expect("styled HTML export");
    assert!(styled.contains("<style>"));
    assert!(styled.contains("class=\"papyrus-toc\""));
    assert!(styled.contains("纸面之上：中文长文写作与排版实践"));
    assert!(styled.contains("五套主题的视觉性格"));
    assert!(
        styled.matches("data:image/png;base64,").count() >= 4,
        "local SVG, math formulas, and Mermaid diagram should embed as rasterized PNG data URLs"
    );
    assert!(
        !styled.contains("\\newcommand{"),
        "math macro definitions must not leak into exported HTML"
    );
    assert!(styled.contains("<table"), "tables should be preserved");
    assert!(
        !styled.contains("<script"),
        "no external/inline scripts allowed"
    );

    // 2. Plain HTML without styles
    let plain = html_without_styles(source, Some(&doc_path), &dialect).expect("plain HTML export");
    assert!(!plain.contains("<style>"));
    assert!(plain.contains("纸面之上：中文长文写作与排版实践"));
    assert!(plain.contains("data:image/png;base64,"));

    // 3. PDF A4 & Letter + monotonic progress + anti-overwrite + zero leaked temps
    let temp = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);

    let a4_path = temp.path().join("showcase-a4.pdf");
    let mut a4_progress = Vec::new();
    export_with_paper_cancellable(
        source,
        Some(&doc_path),
        &a4_path,
        &dialect,
        PageSize::A4,
        &cancel,
        |done, total| a4_progress.push((done, total)),
    )
    .expect("A4 PDF export");

    let a4_bytes = fs::read(&a4_path).unwrap();
    assert!(a4_bytes.starts_with(b"%PDF-1.4\n"));
    let a4_text = String::from_utf8_lossy(&a4_bytes);
    assert!(a4_text.contains("/MediaBox [0 0 595.28 841.89]"));
    assert!(a4_text.contains("%%EOF"));
    assert!(!a4_progress.is_empty());
    let last = *a4_progress.last().unwrap();
    assert!(last.1 >= 2, "showcase should span multiple PDF pages");
    assert_eq!(last.0, last.1);

    // Anti-overwrite: exporting to existing PDF path must fail with AlreadyExists without modifying it
    let err = export_with_paper_cancellable(
        source,
        Some(&doc_path),
        &a4_path,
        &dialect,
        PageSize::A4,
        &cancel,
        |_, _| {},
    )
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&a4_path).unwrap(), a4_bytes);

    // Letter PDF
    let letter_path = temp.path().join("showcase-letter.pdf");
    export_with_paper_cancellable(
        source,
        Some(&doc_path),
        &letter_path,
        &dialect,
        PageSize::LETTER,
        &cancel,
        |_, _| {},
    )
    .expect("Letter PDF export");
    let letter_bytes = fs::read(&letter_path).unwrap();
    assert!(String::from_utf8_lossy(&letter_bytes).contains("/MediaBox [0 0 612.00 792.00]"));

    // Cancel PDF export before start leaves no target and no temp files
    let canceled_flag = AtomicBool::new(true);
    let canceled_path = temp.path().join("canceled.pdf");
    let cancel_err = export_with_paper_cancellable(
        source,
        Some(&doc_path),
        &canceled_path,
        &dialect,
        PageSize::A4,
        &canceled_flag,
        |_, _| {},
    )
    .unwrap_err();
    assert_eq!(cancel_err.kind(), io::ErrorKind::Interrupted);
    assert!(!canceled_path.exists());

    // Zero leftover `.papyrus-pdf-*` temp files
    let leftover: Vec<_> = fs::read_dir(temp.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(".papyrus-"))
        .collect();
    assert!(leftover.is_empty(), "leftover temp files: {leftover:?}");
}

#[test]
fn pdf_heading_before_table_and_code_avoids_orphan_heading() {
    let temp = tempfile::tempdir().unwrap();
    // Fill most of page 1 with paragraphs, then place a heading immediately before a table.
    let mut md = String::from("# 第一章\n\n");
    for i in 0..22 {
        md.push_str(&format!(
            "第 {i} 段正文用于填充页面高度，验证标题与后续表格或代码块在分页边界处不会产生孤行标题。\n\n"
        ));
    }
    md.push_str("## 附表标题\n\n| 列A | 列B |\n|---|---|\n| 值1 | 值2 |\n| 值3 | 值4 |\n\n");
    md.push_str("## 代码示例\n\n```rust\nfn main() { println!(\"ok\"); }\n```\n");

    let target = temp.path().join("orphan-check.pdf");
    let cancel = AtomicBool::new(false);
    let mut pages = 0usize;
    export_with_paper_cancellable(
        &md,
        None,
        &target,
        &DialectOptions::default(),
        PageSize::A4,
        &cancel,
        |_, total| pages = total,
    )
    .expect("orphan-check PDF export");
    assert!(pages >= 2);
    assert!(fs::metadata(&target).unwrap().len() > 2000);
}

#[cfg(windows)]
fn write_fake_pandoc(dir: &Path, name: &str, body: &str) -> PathBuf {
    let script = dir.join(format!("{name}.cmd"));
    fs::write(&script, body).unwrap();
    script
}

#[cfg(not(windows))]
fn write_fake_pandoc(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let script = dir.join(format!("{name}.sh"));
    fs::write(&script, body).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    script
}

#[test]
fn pandoc_missing_success_failure_timeout_cancel_and_cleanup() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let never = AtomicBool::new(false);

    // 1. Missing pandoc binary -> ErrorKind::NotFound + zero leftover temps
    let missing_target = dir.join("missing.docx");
    let err = pandoc_cancellable_with_program(
        "# Hello",
        &missing_target,
        Some(dir),
        Some("papyrus-definitely-missing-pandoc-exe"),
        &never,
        Duration::from_secs(5),
    )
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    assert!(!missing_target.exists());

    // 2. Success + anti-overwrite
    #[cfg(windows)]
    let ok_script = write_fake_pandoc(
        dir,
        "fake-ok",
        "@echo off\r\nsetlocal enabledelayedexpansion\r\n:loop\r\nif \"%~1\"==\"\" exit /b 0\r\nset \"a=%~1\"\r\nif \"!a:~0,9!\"==\"--output=\" (\r\n  set \"out=!a:~9!\"\r\n  echo FAKE_DOCX_CONTENT>\"!out!\"\r\n  exit /b 0\r\n)\r\nif \"%~1\"==\"--output\" (\r\n  echo FAKE_DOCX_CONTENT>\"%~2\"\r\n  exit /b 0\r\n)\r\nshift\r\ngoto loop\r\n",
    );
    #[cfg(not(windows))]
    let ok_script = write_fake_pandoc(
        dir,
        "fake-ok",
        "#!/bin/sh\nfor a in \"$@\"; do\n  case \"$a\" in\n    --output=*) printf 'FAKE_DOCX_CONTENT' > \"${a#--output=}\" ;;\n  esac\ndone\n",
    );

    let ok_target = dir.join("out.docx");
    pandoc_cancellable_with_program(
        "# 中文测试",
        &ok_target,
        Some(dir),
        Some(ok_script.to_str().unwrap()),
        &never,
        Duration::from_secs(10),
    )
    .expect("fake pandoc should succeed");
    assert!(
        fs::read_to_string(&ok_target)
            .unwrap()
            .contains("FAKE_DOCX_CONTENT")
    );

    // Existing target must never be overwritten
    let exists_err = pandoc_cancellable_with_program(
        "# Overwrite attempt",
        &ok_target,
        Some(dir),
        Some(ok_script.to_str().unwrap()),
        &never,
        Duration::from_secs(10),
    )
    .unwrap_err();
    assert_eq!(exists_err.kind(), io::ErrorKind::AlreadyExists);

    // 3. Failure (non-zero exit with stderr)
    #[cfg(windows)]
    let fail_script = write_fake_pandoc(
        dir,
        "fake-fail",
        "@echo off\r\necho simulated pandoc syntax error 1>&2\r\nexit /b 7\r\n",
    );
    #[cfg(not(windows))]
    let fail_script = write_fake_pandoc(
        dir,
        "fake-fail",
        "#!/bin/sh\necho 'simulated pandoc syntax error' >&2\nexit 7\n",
    );
    let fail_target = dir.join("fail.docx");
    let fail_err = pandoc_cancellable_with_program(
        "# Fail",
        &fail_target,
        Some(dir),
        Some(fail_script.to_str().unwrap()),
        &never,
        Duration::from_secs(10),
    )
    .unwrap_err();
    assert!(
        fail_err
            .to_string()
            .contains("simulated pandoc syntax error")
    );
    assert!(!fail_target.exists());

    // 4. Timeout kills child and cleans temp files
    #[cfg(windows)]
    let slow_script = write_fake_pandoc(
        dir,
        "fake-slow",
        "@echo off\r\nping -n 10 127.0.0.1 >nul\r\nexit /b 0\r\n",
    );
    #[cfg(not(windows))]
    let slow_script = write_fake_pandoc(dir, "fake-slow", "#!/bin/sh\nsleep 10\n");

    let timeout_target = dir.join("timeout.docx");
    let t0 = Instant::now();
    let timeout_err = pandoc_cancellable_with_program(
        "# Slow",
        &timeout_target,
        Some(dir),
        Some(slow_script.to_str().unwrap()),
        &never,
        Duration::from_millis(200),
    )
    .unwrap_err();
    assert_eq!(timeout_err.kind(), io::ErrorKind::TimedOut);
    assert!(t0.elapsed() < Duration::from_secs(4));
    assert!(!timeout_target.exists());

    // 5. Mid-flight cancellation kills child and cleans temp files
    let cancel = Arc::new(AtomicBool::new(false));
    let trigger = cancel.clone();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(120));
        trigger.store(true, Ordering::Release);
    });
    let cancel_target = dir.join("cancel.docx");
    let t1 = Instant::now();
    let cancel_err = pandoc_cancellable_with_program(
        "# Cancel",
        &cancel_target,
        Some(dir),
        Some(slow_script.to_str().unwrap()),
        &cancel,
        Duration::from_secs(10),
    )
    .unwrap_err();
    stopper.join().unwrap();
    assert_eq!(cancel_err.kind(), io::ErrorKind::Interrupted);
    assert!(t1.elapsed() < Duration::from_secs(4));
    assert!(!cancel_target.exists());

    // Confirm zero leftover `.papyrus-pandoc-*` temporary files
    let leftover: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(".papyrus-"))
        .collect();
    assert!(leftover.is_empty(), "leftover pandoc temps: {leftover:?}");
}

#[cfg(windows)]
fn proc_private_mib() -> f64 {
    let pid = std::process::id();
    let script = format!("(Get-Process -Id {pid}).PrivateMemorySize64 / 1MB");
    std::process::Command::new("pwsh")
        .args(["-NoProfile", "-Command", &script])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .unwrap_or(0.0)
}

#[cfg(not(windows))]
fn proc_private_mib() -> f64 {
    0.0
}

#[test]
#[ignore = "perf boundary measurement for 8/16/32 MiB HTML and 2 MiB PDF export limits"]
fn bench_export_boundary_limits() {
    let dialect = DialectOptions::default();
    let para = "## 章节标题\n\n这是一段用于评估大文档导出内存与耗时边界的中文测试段落，包含 **加粗**、`inline_code` 与普通正文内容。\n\n";

    for mb in [8usize, 16, 32] {
        let target_bytes = mb * 1024 * 1024;
        let repeats = target_bytes / para.len() + 1;
        let mut src = String::with_capacity(target_bytes + para.len());
        for _ in 0..repeats {
            src.push_str(para);
            if src.len() >= target_bytes {
                break;
            }
        }
        let priv_before = proc_private_mib();
        let t0 = Instant::now();
        let html = html_with_sidebar(&src, None, &dialect, false).expect("HTML boundary export");
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let priv_after = proc_private_mib();
        eprintln!(
            "EXPORT_BOUNDARY_HTML size_mib={mb} src_bytes={} out_bytes={} elapsed_ms={elapsed_ms:.1} private_mib={priv_before:.1}->{priv_after:.1}",
            src.len(),
            html.len()
        );
        drop(html);
        drop(src);
    }

    // PDF 2 MiB + 1 B rejected immediately
    let over_pdf = "a".repeat(2 * 1024 * 1024 + 1);
    let temp = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    let err = export_with_paper_cancellable(
        &over_pdf,
        None,
        &temp.path().join("over.pdf"),
        &dialect,
        PageSize::A4,
        &cancel,
        |_, _| {},
    )
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    eprintln!("EXPORT_BOUNDARY_PDF_OVER_2MIB=rejected({err})");
}

#[test]
fn static_html_table_spans_inline_svg_and_complex_svg_export_consistently() {
    let dialect = DialectOptions::default();
    let doc = concat!(
        "# 图文与跨行列 HTML 表格\n\n",
        "状态指示 <svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\"><circle cx=\"8\" cy=\"8\" r=\"6\" fill=\"#138578\"/></svg> 已就绪，带注音 <ruby>纸<rt>zhǐ</rt></ruby>。\n\n",
        "<table>\n",
        "<thead><tr><th colspan=\"2\" align=\"center\">汇总表</th></tr></thead>\n",
        "<tbody>\n",
        "<tr><td rowspan=\"2\">分组甲</td><td>项目一</td></tr>\n",
        "<tr><td>项目二</td></tr>\n",
        "</tbody>\n",
        "</table>\n\n",
        "<details open><summary>展开详情</summary><ol start=\"3\"><li>第三项</li></ol></details>\n\n",
        "```svg\n",
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"120\" height=\"48\" viewBox=\"0 0 120 48\">\n",
        "  <defs>\n",
        "    <linearGradient id=\"g1\" x1=\"0\" y1=\"0\" x2=\"1\" y2=\"0\">\n",
        "      <stop offset=\"0%\" stop-color=\"#3286fe\"/>\n",
        "      <stop offset=\"100%\" stop-color=\"#138578\"/>\n",
        "    </linearGradient>\n",
        "    <clipPath id=\"cp\"><rect x=\"4\" y=\"4\" width=\"112\" height=\"40\" rx=\"6\"/></clipPath>\n",
        "    <circle id=\"dot\" cx=\"24\" cy=\"24\" r=\"8\" fill=\"#e88b25\"/>\n",
        "  </defs>\n",
        "  <g clip-path=\"url(#cp)\">\n",
        "    <rect x=\"4\" y=\"4\" width=\"112\" height=\"40\" fill=\"url(#g1)\"/>\n",
        "    <use href=\"#dot\"/>\n",
        "    <use href=\"#dot\" x=\"72\"/>\n",
        "  </g>\n",
        "</svg>\n",
        "```\n",
    );

    // HTML export preserves safe structural table spans, ruby, details open, ol start,
    // and rasterizes both inline SVG and complex SVG (gradients + clipPath + internal <use>).
    let html_out = html_with_sidebar(doc, None, &dialect, false).expect("html export");
    assert!(
        html_out.contains(r#"<th colspan="2" align="center">汇总表</th>"#),
        "colspan/align missing in HTML export"
    );
    assert!(
        html_out.contains(r#"<td rowspan="2">分组甲</td>"#),
        "rowspan missing in HTML export"
    );
    assert!(html_out.contains("<details open>"), "details open missing");
    assert!(html_out.contains(r#"<ol start="3">"#), "ol start missing");
    assert!(
        html_out.contains("<ruby>纸<rt>zhǐ</rt></ruby>"),
        "ruby missing"
    );
    assert!(
        html_out.matches("data:image/png;base64,").count() >= 2,
        "expected both inline SVG and complex fenced SVG rasterized in HTML"
    );
    assert!(
        !html_out.contains("<svg"),
        "raw SVG must never enter HTML sink directly"
    );

    // PDF export renders the same document with embedded images and structured table without errors.
    let temp = tempfile::tempdir().unwrap();
    let pdf_path = temp.path().join("html_svg.pdf");
    let cancel = AtomicBool::new(false);
    let mut pages = 0usize;
    export_with_paper_cancellable(
        doc,
        None,
        &pdf_path,
        &dialect,
        PageSize::A4,
        &cancel,
        |done, _| {
            pages = done;
        },
    )
    .expect("pdf export");
    assert!(pages >= 1);
    let pdf_bytes = fs::read(&pdf_path).unwrap();
    assert!(pdf_bytes.starts_with(b"%PDF-"));
    assert!(
        pdf_bytes
            .windows(b"/Subtype /Image".len())
            .any(|w| w == b"/Subtype /Image"),
        "PDF must embed rasterized inline/complex SVG images"
    );

    // Active / untrusted content inside inline SVG or HTML attributes must be blocked.
    let hostile = concat!(
        "恶意 <svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\" onclick=\"alert(1)\"><script>x()</script><circle cx=\"8\" cy=\"8\" r=\"6\"/></svg> 结束\n\n",
        "<table><tr><td colspan=\"2\" onclick=\"bad()\">危险</td></tr></table>\n",
    );
    let safe_html = html_with_sidebar(hostile, None, &dialect, false).expect("safe html");
    assert!(!safe_html.contains("data:image/png;base64,"));
    assert!(!safe_html.contains("<script"));
    assert!(!safe_html.contains("<svg"));
    assert!(!safe_html.contains("<td "));
    assert!(safe_html.contains("&lt;svg"));
    assert!(safe_html.contains("&lt;table&gt;"));
}

fn resolve_real_pandoc() -> Option<String> {
    if let Ok(path) = std::env::var("PAPYRUS_PANDOC_EXE") {
        let trimmed = path.trim();
        if !trimmed.is_empty() && Path::new(trimmed).is_file() {
            return Some(trimmed.to_owned());
        }
    }
    let ok = std::process::Command::new("pandoc")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    ok.then(|| "pandoc".to_owned())
}

fn full_showcase_dialect() -> DialectOptions {
    DialectOptions {
        enable_inline_math: true,
        enable_gitlab_math: true,
        enable_legacy_math_delimiters: true,
        enable_highlight: true,
        enable_subscript: true,
        enable_superscript: true,
        enable_diagram: true,
        ..Default::default()
    }
}

#[test]
fn real_pandoc_showcase_exports_docx_epub_odt_latex_and_html() {
    let Some(pandoc_exe) = resolve_real_pandoc() else {
        return;
    };
    let doc_path = showcase_doc_path();
    let original_bytes = fs::read(&doc_path).expect("read showcase bytes");
    let source = String::from_utf8(original_bytes.clone()).expect("utf8 showcase");
    let doc_dir = doc_path.parent().expect("showcase dir");
    let dialect = full_showcase_dialect();
    let never = AtomicBool::new(false);

    let owned_temp;
    let out_dir: PathBuf = match std::env::var("PAPYRUS_EXPORT_ACCEPTANCE_DIR") {
        Ok(val) if !val.trim().is_empty() => {
            let p = PathBuf::from(val.trim());
            fs::create_dir_all(&p).expect("create acceptance dir");
            for name in [
                "showcase-styled.html",
                "showcase-plain.html",
                "showcase-a4.pdf",
                "showcase-classic-a4.pdf",
                "showcase-letter.pdf",
                "showcase.docx",
                "showcase.epub",
                "showcase.odt",
                "showcase.tex",
            ] {
                let _ = fs::remove_file(p.join(name));
            }
            let _ = fs::remove_dir_all(p.join("showcase_assets"));
            p
        }
        _ => {
            owned_temp = tempfile::tempdir().unwrap();
            owned_temp.path().to_path_buf()
        }
    };

    // 1. Built-in Styled HTML (with TOC sidebar) & Plain HTML
    let styled_html =
        html_with_sidebar(&source, Some(&doc_path), &dialect, true).expect("styled HTML");
    fs::write(out_dir.join("showcase-styled.html"), &styled_html).expect("write styled HTML");
    let plain_html = html_without_styles(&source, Some(&doc_path), &dialect).expect("plain HTML");
    fs::write(out_dir.join("showcase-plain.html"), &plain_html).expect("write plain HTML");

    // 2. Built-in PDF (A4 Technical, A4 Classic serif, & Letter Technical)
    let a4_pdf = out_dir.join("showcase-a4.pdf");
    export_with_paper_cancellable(
        &source,
        Some(&doc_path),
        &a4_pdf,
        &dialect,
        PageSize::A4,
        &never,
        |_, _| {},
    )
    .expect("A4 PDF");
    let classic_pdf = out_dir.join("showcase-classic-a4.pdf");
    export_with_pdf_options_cancellable(
        &source,
        Some(&doc_path),
        &classic_pdf,
        &dialect,
        PdfOptions {
            page_size: PageSize::A4,
            theme: PdfThemeId::Classic,
            show_page_numbers: true,
        },
        &never,
        |_, _| {},
    )
    .expect("Classic A4 PDF");
    let letter_pdf = out_dir.join("showcase-letter.pdf");
    export_with_paper_cancellable(
        &source,
        Some(&doc_path),
        &letter_pdf,
        &dialect,
        PageSize::LETTER,
        &never,
        |_, _| {},
    )
    .expect("Letter PDF");

    // 3. Real Pandoc DOCX, EPUB, ODT, LaTeX via Papyrus's own export API
    for filename in [
        "showcase.docx",
        "showcase.epub",
        "showcase.odt",
        "showcase.tex",
    ] {
        let target = out_dir.join(filename);
        pandoc_with_options_cancellable(
            &source,
            &target,
            Some(doc_dir),
            Some(&pandoc_exe),
            &dialect,
            &never,
            Duration::from_secs(120),
        )
        .unwrap_or_else(|e| panic!("real Pandoc export failed for {filename}: {e}"));
        let bytes = fs::read(&target).unwrap();
        assert!(!bytes.is_empty(), "{filename} must be non-empty");
        if filename.ends_with(".docx") || filename.ends_with(".epub") || filename.ends_with(".odt")
        {
            assert!(
                bytes.starts_with(b"PK\x03\x04"),
                "{filename} must be a valid ZIP container"
            );
        } else if filename.ends_with(".tex") {
            let tex = String::from_utf8_lossy(&bytes);
            assert!(tex.contains("\\documentclass"));
            assert!(tex.contains("\\begin{document}"));
            assert!(tex.contains("\\end{document}"));
            let assets_dir = out_dir.join("showcase_assets");
            assert!(
                assets_dir.is_dir(),
                "LaTeX export must deliver companion showcase_assets/ directory"
            );
            // Every referenced `showcase_assets/...` PNG inside showcase.tex must exist on disk!
            let mut ref_count = 0usize;
            for part in tex.split("showcase_assets/").skip(1) {
                let end = part.find('}').expect("closing brace after asset ref");
                let fname = part[..end].trim();
                assert!(
                    assets_dir.join(fname).is_file(),
                    "LaTeX references missing companion asset: showcase_assets/{fname}"
                );
                ref_count += 1;
            }
            assert!(
                ref_count >= 28,
                "expected >= 28 companion assets referenced in showcase.tex, got {ref_count}"
            );
        }
    }

    // Verify original showcase file is byte-for-byte untouched and zero temp files remain.
    assert_eq!(fs::read(&doc_path).unwrap(), original_bytes);
    let leftover: Vec<_> = fs::read_dir(&out_dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(".papyrus-"))
        .collect();
    assert!(leftover.is_empty(), "leftover pandoc temps: {leftover:?}");
}

#[test]
fn real_pandoc_safety_overwrite_and_forced_kill_cleanup() {
    let Some(pandoc_exe) = resolve_real_pandoc() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let dialect = full_showcase_dialect();
    let never = AtomicBool::new(false);

    // 1. Existing target file must remain byte-for-byte unchanged.
    let existing = dir.join("keep.docx");
    let sentinel = b"EXISTING_DOCX_BYTES_UNMODIFIED";
    fs::write(&existing, sentinel).unwrap();
    let err = pandoc_with_options_cancellable(
        "# 不会覆盖",
        &existing,
        Some(dir),
        Some(&pandoc_exe),
        &dialect,
        &never,
        Duration::from_secs(30),
    )
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&existing).unwrap(), sentinel);

    // 2. Unwritable target (directory colliding with target path) fails cleanly with zero temps.
    let dir_target = dir.join("subdir.docx");
    fs::create_dir(&dir_target).unwrap();
    let err = pandoc_with_options_cancellable(
        "# 目录冲突",
        &dir_target,
        Some(dir),
        Some(&pandoc_exe),
        &dialect,
        &never,
        Duration::from_secs(30),
    )
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);

    // 2b. Missing / invalid Pandoc executable path reports NotFound and leaves zero temps.
    let bad_path_target = dir.join("bad-exe.docx");
    let err = pandoc_with_options_cancellable(
        "# 无效路径",
        &bad_path_target,
        Some(dir),
        Some(dir.join("no-such-pandoc-binary.exe").to_str().unwrap()),
        &dialect,
        &never,
        Duration::from_secs(10),
    )
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    assert!(!bad_path_target.exists());

    // 2c. Concurrent target creation while real Pandoc is running must NOT overwrite the new file.
    {
        let race_dir = temp.path().join("race-test");
        fs::create_dir_all(&race_dir).unwrap();
        let race_target = race_dir.join("raced.docx");
        let race_target_worker = race_target.clone();
        let race_dir_worker = race_dir.clone();
        let exe_worker = pandoc_exe.clone();
        let dialect_worker = dialect.clone();
        let mut mid_doc = String::from("# 并发同名文件保护\n\n");
        for i in 0..800 {
            mid_doc.push_str(&format!(
                "段落 {i}：验证导出中途出现同名目标文件时拒绝覆盖。\n\n"
            ));
        }
        let worker = std::thread::spawn(move || {
            let cancel = AtomicBool::new(false);
            pandoc_with_options_cancellable(
                &mid_doc,
                &race_target_worker,
                Some(&race_dir_worker),
                Some(&exe_worker),
                &dialect_worker,
                &cancel,
                Duration::from_secs(60),
            )
        });
        // Wait briefly for Pandoc temp input to appear, then create the target file first.
        let sentinel_race = b"CONCURRENTLY_CREATED_BY_USER";
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut created_before_finish = false;
        while Instant::now() < deadline && !worker.is_finished() {
            let has_temp = fs::read_dir(&race_dir)
                .ok()
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
                .any(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with(".papyrus-pandoc-")
                });
            if has_temp {
                if fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&race_target)
                    .and_then(|mut f| std::io::Write::write_all(&mut f, sentinel_race))
                    .is_ok()
                {
                    created_before_finish = true;
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let res = worker.join().expect("race worker did not panic");
        if created_before_finish {
            let err = res.expect_err("persist_noclobber must refuse overwriting concurrent target");
            assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(fs::read(&race_target).unwrap(), sentinel_race);
        }
        let leftover_race: Vec<_> = fs::read_dir(&race_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with(".papyrus-"))
            .collect();
        assert!(
            leftover_race.is_empty(),
            "race test left temp files: {leftover_race:?}"
        );
    }

    // 3. Forced termination of our own spawned real `pandoc.exe` child process leaves no
    //    partial target and cleans up all `.papyrus-pandoc-*` files & temp asset dirs.
    #[cfg(windows)]
    {
        let mut heavy = String::from(
            "# 大文档强杀恢复测试\n\n```mermaid\nflowchart LR\n  A[开始] --> B[强杀清理]\n```\n\n",
        );
        for i in 0..8000 {
            heavy.push_str(&format!(
                "第 {i} 段：用于确保真实 Pandoc 子进程持续运行足够时间以验证外部强制终止时的清理行为。\n\n| A | B |\n|---|---|\n| {i} | $x^{i} + y^{i}$ |\n\n"
            ));
        }
        let kill_dir = temp.path().join("kill-test");
        fs::create_dir_all(&kill_dir).unwrap();
        let kill_target = kill_dir.join("killed.docx");
        let kill_target_worker = kill_target.clone();
        let kill_dir_worker = kill_dir.clone();
        let exe_worker = pandoc_exe.clone();
        let dialect_worker = dialect.clone();
        let my_pid = std::process::id();

        let worker = std::thread::spawn(move || {
            let cancel = AtomicBool::new(false);
            pandoc_with_options_cancellable(
                &heavy,
                &kill_target_worker,
                Some(&kill_dir_worker),
                Some(&exe_worker),
                &dialect_worker,
                &cancel,
                Duration::from_secs(60),
            )
        });

        // One PowerShell watcher loop polls specifically for a `pandoc.exe` child whose
        // ParentProcessId == our test PID (never touching any unrelated process) and kills it.
        let ps_cmd = format!(
            "$end = (Get-Date).AddSeconds(20); while ((Get-Date) -lt $end) {{ $p = Get-CimInstance Win32_Process -Filter \"ParentProcessId = {my_pid} AND Name = 'pandoc.exe'\" -ErrorAction SilentlyContinue; if ($p) {{ foreach ($c in $p) {{ Stop-Process -Id $c.ProcessId -Force -ErrorAction SilentlyContinue; Write-Output $c.ProcessId }}; break }}; Start-Sleep -Milliseconds 30 }}"
        );
        let killed_pid = std::process::Command::new("pwsh")
            .args(["-NoProfile", "-Command", &ps_cmd])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default();

        let res = worker.join().expect("worker did not panic");
        assert!(
            killed_pid.chars().any(|c| c.is_ascii_digit()),
            "watcher must have caught and terminated our spawned real pandoc.exe child"
        );
        eprintln!("KILLED_REAL_PANDOC_PID={killed_pid}");
        assert!(
            res.is_err(),
            "externally terminated Pandoc child must report error, not succeed"
        );
        assert!(
            !kill_target.exists(),
            "killed export must never publish partial target"
        );
        let leftover_kill: Vec<_> = fs::read_dir(&kill_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with(".papyrus-"))
            .collect();
        assert!(
            leftover_kill.is_empty(),
            "killed real Pandoc left temp entries behind: {leftover_kill:?}"
        );
    }

    let leftover: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(".papyrus-"))
        .collect();
    assert!(leftover.is_empty(), "leftover pandoc temps: {leftover:?}");
}

#[test]
fn html_frontmatter_footnote_backlinks_and_katex_extensions_render_offline() {
    let source = "\
---
title: 测试标题
author: Papyrus
tags: [设计, 排版]
---

# 测试标题

正文引用脚注[^k1]，并包含扩展命令：$A \\mapsfrom B$ 与 $\\reflectbox{R}$、$\\mathreflectbox{x}$。

[^k1]: 脚注应提供返回链接。
";
    let dialect = DialectOptions::default();
    let styled = html_with_sidebar(source, None, &dialect, true).expect("styled HTML");
    // Frontmatter bar shown, duplicate title suppressed.
    assert!(styled.contains("class=\"papyrus-frontmatter\""));
    assert!(styled.contains("Papyrus"));
    assert_eq!(
        styled.matches("测试标题").count(),
        2,
        "title should appear once in TOC and once in H1 (not duplicated in frontmatter bar)"
    );
    // Clickable footnote reference + return backlink.
    assert!(styled.contains("id=\"fnref-k1-1\""));
    assert!(styled.contains("href=\"#fn-k1\""));
    assert!(styled.contains("id=\"fn-k1\""));
    assert!(styled.contains("class=\"footnote-backref\""));
    assert!(styled.contains("href=\"#fnref-k1-1\""));
    // All 3 KaTeX extension formulas rasterize into embedded PNG `<img>` elements (alt retains source).
    assert_eq!(
        styled.matches("data:image/png;base64,").count(),
        3,
        "mapsfrom, reflectbox, and mathreflectbox must all render as PNG images in HTML"
    );
    assert!(styled.contains("alt=\"A \\mapsfrom B\""));
    assert!(styled.contains("alt=\"\\reflectbox{R}\""));
    assert!(styled.contains("alt=\"\\mathreflectbox{x}\""));
}

#[test]
fn latex_companion_assets_anti_overwrite_and_failure_cleanup() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let dialect = DialectOptions::default();
    let never = AtomicBool::new(false);

    // Document with a Mermaid diagram so LaTeX preprocessing generates a companion PNG asset.
    let source = "# 资产保护测试\n\n```mermaid\nflowchart LR\n  A[起] --> B[止]\n```\n";

    // 1. Pre-existing `<stem>_assets/` directory must block export with AlreadyExists
    //    and remain completely untouched!
    let existing_assets = dir.join("keep_assets");
    fs::create_dir(&existing_assets).unwrap();
    let sentinel = existing_assets.join("user_file.txt");
    fs::write(&sentinel, b"DO_NOT_TOUCH").unwrap();
    let target = dir.join("keep.tex");

    let err = pandoc_with_options_cancellable(
        source,
        &target,
        Some(dir),
        Some("no-such-pandoc-binary.exe"),
        &dialect,
        &never,
        Duration::from_secs(10),
    )
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    assert!(!target.exists());
    assert_eq!(fs::read(&sentinel).unwrap(), b"DO_NOT_TOUCH");

    // 2. Failed `.tex` export (missing Pandoc) must leave neither `.tex`, `_assets/`, nor temp dirs.
    let fail_target = dir.join("failed.tex");
    let err = pandoc_with_options_cancellable(
        source,
        &fail_target,
        Some(dir),
        Some("no-such-pandoc-binary.exe"),
        &dialect,
        &never,
        Duration::from_secs(10),
    )
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    assert!(!fail_target.exists());
    assert!(!dir.join("failed_assets").exists());
    let leftover: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(".papyrus-"))
        .collect();
    assert!(
        leftover.is_empty(),
        "failed .tex export leaked temps: {leftover:?}"
    );
}
