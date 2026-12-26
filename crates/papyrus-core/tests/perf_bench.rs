//! Reproducible performance benchmarks for `papyrus-core` Piece Table.
//! Run with: `cargo test --release -p papyrus-core --test perf_bench -- --ignored --nocapture`

use papyrus_core::{Document, RangeSource};
use std::io;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

struct MemSource {
    data: Vec<u8>,
}

impl RangeSource for MemSource {
    fn len(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<usize> {
        let start = offset as usize;
        if start >= self.data.len() {
            return Ok(0);
        }
        let end = (start + buffer.len()).min(self.data.len());
        let n = end - start;
        buffer[..n].copy_from_slice(&self.data[start..end]);
        Ok(n)
    }
}

fn percentile_us(samples: &mut [u128], p: f64) -> f64 {
    samples.sort_unstable();
    let idx = (((samples.len() - 1) as f64) * p).round() as usize;
    samples[idx.min(samples.len() - 1)] as f64 / 1000.0
}

#[test]
#[ignore]
fn bench_large_piece_table_edits_and_reads() {
    // Fixed 40 MiB UTF-8 Markdown corpus (> 32 MiB LARGE_THRESHOLD).
    let para = "## 章节标题\n\n这是一段用于大文件基准测试的混合 Markdown 段落，包含 **粗体**、`code` 与 English words。\n\n";
    let mut data = Vec::with_capacity(40 * 1024 * 1024 + para.len());
    while data.len() < 40 * 1024 * 1024 {
        data.extend_from_slice(para.as_bytes());
    }
    let total_bytes = data.len() as u64;
    let source = Arc::new(MemSource { data });

    let t0 = Instant::now();
    let mut doc = Document::from_large(source).expect("open large doc");
    let open_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t_idx = Instant::now();
    let index = doc
        .snapshot()
        .index(&AtomicBool::new(false))
        .expect("index large doc");
    doc.accept_index(&index).expect("accept index");
    let index_ms = t_idx.elapsed().as_secs_f64() * 1000.0;

    // 1. Sequential typing (2,000 single-character inserts at midpoint).
    let mut cursor = total_bytes / 2;
    while doc.read(cursor..cursor + 1).is_err() {
        cursor += 1;
    }
    let mut seq_samples = Vec::with_capacity(2_000);
    let t_seq = Instant::now();
    for i in 0..2_000u64 {
        let ch = if i % 10 == 0 { "中" } else { "a" };
        let s = Instant::now();
        doc.replace(cursor..cursor, ch).expect("seq insert");
        seq_samples.push(s.elapsed().as_nanos());
        cursor += ch.len() as u64;
    }
    let seq_total_ms = t_seq.elapsed().as_secs_f64() * 1000.0;

    // 2. Scattered edits (1,000 edits across the 40 MiB document).
    let mut scatter_samples = Vec::with_capacity(1_000);
    let stride = (doc.len() / 1_050).max(128);
    let t_scat = Instant::now();
    for i in 0..1_000u64 {
        let mut pos = (i * stride) % (doc.len() - 64);
        while doc.read(pos..pos + 1).is_err() {
            pos += 1;
        }
        let s = Instant::now();
        doc.replace(pos..pos, "x").expect("scatter insert");
        scatter_samples.push(s.elapsed().as_nanos());
    }
    let scatter_total_ms = t_scat.elapsed().as_secs_f64() * 1000.0;

    // 3. Random window reads (2,000 x 256 B) after heavy fragmentation.
    let mut read_samples = Vec::with_capacity(2_000);
    let snap = doc.snapshot();
    for i in 0..2_000u64 {
        let pos = (i * 19_997) % (snap.len() - 512);
        let s = Instant::now();
        let _ = snap.read_window(pos..pos + 256).expect("read window");
        read_samples.push(s.elapsed().as_nanos());
    }

    // 4. Random byte_to_utf16 lookups (1,000) after heavy fragmentation.
    let mut utf16_samples = Vec::with_capacity(1_000);
    for i in 0..1_000u64 {
        let mut pos = (i * 39_989) % (snap.len() - 64);
        while snap.read(pos..pos + 1).is_err() {
            pos += 1;
        }
        let s = Instant::now();
        let _ = snap.byte_to_utf16(pos).expect("byte_to_utf16");
        utf16_samples.push(s.elapsed().as_nanos());
    }

    println!("=== CORE PIECE TABLE BENCH (40 MiB) ===");
    println!("open_ms={open_ms:.3} index_ms={index_ms:.3}");
    println!(
        "seq_insert_2000: total={seq_total_ms:.2}ms p50={:.2}us p95={:.2}us p99={:.2}us",
        percentile_us(&mut seq_samples, 0.50),
        percentile_us(&mut seq_samples, 0.95),
        percentile_us(&mut seq_samples, 0.99),
    );
    println!(
        "scatter_insert_1000: total={scatter_total_ms:.2}ms p50={:.2}us p95={:.2}us p99={:.2}us",
        percentile_us(&mut scatter_samples, 0.50),
        percentile_us(&mut scatter_samples, 0.95),
        percentile_us(&mut scatter_samples, 0.99),
    );
    println!(
        "random_read_2000: p50={:.2}us p95={:.2}us p99={:.2}us",
        percentile_us(&mut read_samples, 0.50),
        percentile_us(&mut read_samples, 0.95),
        percentile_us(&mut read_samples, 0.99),
    );
    println!(
        "byte_to_utf16_1000: p50={:.2}us p95={:.2}us p99={:.2}us",
        percentile_us(&mut utf16_samples, 0.50),
        percentile_us(&mut utf16_samples, 0.95),
        percentile_us(&mut utf16_samples, 0.99),
    );
}
