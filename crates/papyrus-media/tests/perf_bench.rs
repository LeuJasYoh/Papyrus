//! Reproducible performance benchmarks for `papyrus-media` fontdb & PDF export.
//! Run with: `cargo test --release -p papyrus-media --test perf_bench -- --ignored --nocapture`

use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[test]
#[ignore]
fn bench_media_fontdb_and_pdf_export() {
    // 1. Measure vector::rasterize (triggers vector fontdb load) followed by pdf::export
    //    (before unification, pdf::export loads a SECOND full system fontdb!).
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="60">
        <rect width="200" height="60" fill="#f0f4f8"/>
        <text x="12" y="36" font-size="16" fill="#1f2328">Papyrus 中文测试</text>
    </svg>"##;

    let t_svg = Instant::now();
    let _ = papyrus_media::vector::rasterize(svg.as_bytes(), 200, 60).expect("rasterize svg");
    let svg_first_ms = t_svg.elapsed().as_secs_f64() * 1000.0;

    // 2. Fixed multi-page Markdown document (~15 pages) for PDF export benchmark.
    let mut md = String::from("# Papyrus PDF 性能基准测试\n\n");
    for i in 0..220 {
        md.push_str(&format!(
            "## 第 {} 节\n\n这是一段包含 **加粗**、*斜体*、`inline_code` 与英文混排的基准段落，用于测量 PDF 分页光栅化与流式写入的内存峰值与耗时。\n\n",
            i + 1
        ));
    }

    let tmp_dir = std::env::temp_dir().join(format!(
        "papyrus-media-bench-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&tmp_dir).expect("create bench temp dir");
    let pdf_path = tmp_dir.join("bench.pdf");

    let t_pdf = Instant::now();
    papyrus_media::pdf::export(&md, None, &pdf_path).expect("export pdf");
    let pdf_ms = t_pdf.elapsed().as_secs_f64() * 1000.0;
    let pdf_bytes = std::fs::metadata(&pdf_path).map(|m| m.len()).unwrap_or(0);

    let _ = std::fs::remove_dir_all(&tmp_dir);

    println!("=== MEDIA FONTDB & PDF BENCH ===");
    println!("svg_first_raster_ms={svg_first_ms:.2}");
    println!("pdf_export_ms={pdf_ms:.2} pdf_bytes={pdf_bytes}");
}
