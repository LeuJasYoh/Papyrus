use papyrus_config::DialectOptions;
use papyrus_core::Document;
use papyrus_markdown::incremental::prepare_preview;
use std::{hint::black_box, sync::atomic::AtomicBool, time::Instant};

#[test]
#[ignore = "release performance measurement"]
fn single_edit_latency() {
    let cancel = AtomicBool::new(false);
    let d = DialectOptions::default();
    for kib in [10, 250, 300, 1024] {
        for (kind, line) in [
            (
                "plain",
                "Writing text with mixed 中文 and English words.\n\n",
            ),
            (
                "rich",
                "Writing **bold** and [link](file.md) with 中文.\n\n",
            ),
        ] {
            let mut doc = Document::new(&line.repeat(kib * 1024 / line.len()));
            let before = doc.snapshot();
            let (old, prior, _) = prepare_preview(None, &before, &d, &cancel).unwrap();
            let at = before.len() / line.len() as u64 / 2 * line.len() as u64 + 3;
            doc.replace(at..at, "字").unwrap();
            let after = doc.snapshot();
            let mut samples = Vec::new();
            for n in 0..104 {
                let start = Instant::now();
                black_box(
                    prepare_preview(Some((&before, &old, &prior)), &after, &d, &cancel).unwrap(),
                );
                if n >= 4 {
                    samples.push(start.elapsed().as_micros());
                }
            }
            samples.sort_unstable();
            println!(
                "{kind} {kib}KiB p50={} p95={} p99={} us",
                samples[49], samples[94], samples[98]
            );
        }
    }
}
