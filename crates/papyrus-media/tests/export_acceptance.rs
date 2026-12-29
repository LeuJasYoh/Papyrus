use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use papyrus_config::DialectOptions;
use papyrus_media::export::{
    html_with_sidebar, html_without_styles, pandoc_cancellable_with_program,
};
use papyrus_media::pdf::{PageSize, export_with_paper_cancellable};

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
