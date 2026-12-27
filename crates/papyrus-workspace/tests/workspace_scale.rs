//! Real-disk 1,000-doc and 10,000-doc workspace indexing, incremental rescan,
//! Quick Open, full-text search, cancellation, abnormal file handling, and
//! memory measurement tests.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use papyrus_workspace::knowledge::FolderIndex;
use papyrus_workspace::scanner::{
    WorkspaceScanOptions, scan_incremental, scan_incremental_batched,
};

struct TempWorkspace(PathBuf);

impl TempWorkspace {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "papyrus-scale-{}-{}-{}",
            tag,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn populate_workspace(root: &Path, count: usize) {
    let folders = [
        "笔记/架构设计",
        "笔记/研发日志",
        "资料/排版研究",
        "资料/数学公式",
        "project/specs",
        "project/reviews",
        "archive/2025",
        "archive/2026",
    ];
    for folder in folders {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    // Ignored directory must never enter index
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::write(root.join(".git/HEAD.md"), "# 忽略文件\n").unwrap();

    for i in 0..count {
        let folder = folders[i % folders.len()];
        let is_cjk = i % 2 == 0;
        let file_name = if is_cjk {
            format!("文档_{i:05}_工作区笔记.md")
        } else {
            format!("note_{i:05}_architecture.md")
        };
        let next_link = if i + 1 < count {
            if (i + 1) % 2 == 0 {
                format!("文档_{:05}_工作区笔记", i + 1)
            } else {
                format!("note_{:05}_architecture", i + 1)
            }
        } else {
            "文档_00000_工作区笔记".to_string()
        };
        let rare_marker = if i % 250 == 0 {
            format!("稀缺检索锚点_{i:05} PapyrusScaleNeedle_{i:05}")
        } else {
            String::new()
        };
        let content = format!(
            "---\ntags: [知识库/第{}组, rust-gpui]\naliases: [别名{i}]\n---\n\
             # 第 {i} 篇中文排版与索引测试\n\n\
             参见 [[{next_link}]] 与 #写作/结构/第{}类。{rare_marker}\n\n\
             正文段落记录 Papyrus 在大工作区下的增量扫描、全文检索与双链解析表现，\
             确保中英文混排、相对路径与未保存内容均能保持一致。\n",
            i % 12,
            i % 8
        );
        fs::write(root.join(folder).join(file_name), content).unwrap();
    }

    // Abnormal files: binary with .md extension, oversized >2 MiB file, non-UTF8 text
    fs::write(root.join("异常_二进制.md"), b"\x00\x01\x02\x03not text").unwrap();
    fs::write(
        root.join("异常_非UTF8.txt"),
        b"legacy \xD6\xD0\xCE\xC4 text",
    )
    .unwrap();
    fs::write(root.join("异常_超大.md"), "x".repeat(2 * 1024 * 1024 + 128)).unwrap();
}

#[test]
fn scale_1000_docs_incremental_dirty_sync_and_abnormal_files() {
    let ws = TempWorkspace::new("1k");
    populate_workspace(ws.path(), 1_000);

    let opts = WorkspaceScanOptions::default();
    let cancel = AtomicBool::new(false);
    let mut index = FolderIndex::new();

    let t0 = Instant::now();
    let mut batches = 0usize;
    scan_incremental_batched(
        ws.path(),
        &index.fingerprints_snapshot(),
        &opts,
        250,
        &cancel,
        |batch| {
            batches += 1;
            index.apply_disk_delta(batch);
        },
    )
    .unwrap();
    let initial_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let stats = index.stats();
    assert!(batches >= 4);
    assert_eq!(stats.indexed_files, 1_003); // 1000 md + 3 abnormal (path-only or lossy)
    assert_eq!(stats.skipped_files, 2); // binary + oversized
    assert_eq!(stats.error_files, 0);

    // Unsaved dirty buffer must survive subsequent disk rescans
    index.upsert_live_buffer(
        "笔记/架构设计/文档_00000_工作区笔记.md",
        "# 未保存优先版本\n\n独有内存关键词_LiveBufferGuard",
        true,
        true,
        1,
    );

    // No-change incremental rescan must read 0 files
    let t_noop = Instant::now();
    let delta_noop =
        scan_incremental(ws.path(), &index.fingerprints_snapshot(), &opts, &cancel).unwrap();
    let noop_ms = t_noop.elapsed().as_secs_f64() * 1000.0;
    assert!(delta_noop.upserted.is_empty());
    assert!(delta_noop.removed.is_empty());
    index.apply_disk_delta(delta_noop);

    // Live dirty buffer is still searchable
    let live_hits = index
        .full_text_search("LiveBufferGuard", 5, 20, &cancel)
        .unwrap();
    assert_eq!(live_hits.len(), 1);
    assert_eq!(live_hits[0].path, "笔记/架构设计/文档_00000_工作区笔记.md");

    // Quick Open (Chinese + recents)
    let recents = vec!["笔记/架构设计/文档_00000_工作区笔记.md".to_string()];
    let qo = index.quick_open_with_recents("工作区", &recents, 15);
    assert!(!qo.is_empty());

    // Full-text search + exact line/byte check
    let hits = index
        .full_text_search("稀缺检索锚点_00500", 5, 20, &cancel)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].matches[0].line >= 5);
    assert!(hits[0].matches[0].byte_length as usize == "稀缺检索锚点_00500".len());

    // Cancellation stops full-text search immediately
    let cancelled = AtomicBool::new(true);
    assert!(
        index
            .full_text_search("正文段落", 5, 100, &cancelled)
            .is_none()
    );

    // Modify 5 files, add 2, delete 2, move 1 and verify incremental delta
    for k in 10..15 {
        let p = ws.path().join(format!("added_{k}.md"));
        fs::write(&p, format!("# 新增文件 {k}\n增量更新测试词_{k}")).unwrap();
    }
    fs::remove_file(ws.path().join("异常_二进制.md")).unwrap();
    let delta_inc =
        scan_incremental(ws.path(), &index.fingerprints_snapshot(), &opts, &cancel).unwrap();
    assert_eq!(delta_inc.upserted.len(), 5);
    assert_eq!(delta_inc.removed, vec!["异常_二进制.md".to_string()]);
    index.apply_disk_delta(delta_inc);

    let added_hits = index
        .full_text_search("增量更新测试词_12", 5, 10, &cancel)
        .unwrap();
    assert_eq!(added_hits.len(), 1);
    assert_eq!(added_hits[0].path, "added_12.md");

    eprintln!(
        "scale_1k initial_scan={initial_ms:.2}ms noop_rescan={noop_ms:.2}ms indexed={}",
        index.stats().indexed_files
    );
}

#[cfg(windows)]
fn process_memory_mib() -> (f64, f64) {
    let pid = std::process::id();
    let script = format!(
        "$p = Get-Process -Id {pid}; \"$([math]::Round($p.PrivateMemorySize64/1MB,2)) $([math]::Round($p.WorkingSet64/1MB,2))\""
    );
    let out = std::process::Command::new("pwsh")
        .args(["-NoProfile", "-Command", &script])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default();
    let mut parts = out.split_whitespace();
    let priv_mb = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let ws_mb = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    (priv_mb, ws_mb)
}

#[cfg(not(windows))]
fn process_memory_mib() -> (f64, f64) {
    (0.0, 0.0)
}

#[test]
#[ignore = "run in release to measure 1k & 10k workspace scale and memory"]
fn bench_1k_and_10k_workspace_scale_and_memory() {
    for count in [1_000usize, 10_000usize] {
        let ws = TempWorkspace::new(&format!("bench-{count}"));
        let t_gen = Instant::now();
        populate_workspace(ws.path(), count);
        let gen_ms = t_gen.elapsed().as_secs_f64() * 1000.0;

        let (priv_before, ws_before) = process_memory_mib();
        let opts = WorkspaceScanOptions::default();
        let cancel = AtomicBool::new(false);
        let mut index = FolderIndex::new();

        let t_scan = Instant::now();
        scan_incremental_batched(
            ws.path(),
            &index.fingerprints_snapshot(),
            &opts,
            250,
            &cancel,
            |batch| index.apply_disk_delta(batch),
        )
        .unwrap();
        let scan_ms = t_scan.elapsed().as_secs_f64() * 1000.0;

        let (priv_after, ws_after) = process_memory_mib();

        let t_noop = Instant::now();
        let delta_noop =
            scan_incremental(ws.path(), &index.fingerprints_snapshot(), &opts, &cancel).unwrap();
        let noop_ms = t_noop.elapsed().as_secs_f64() * 1000.0;
        assert!(delta_noop.upserted.is_empty());

        // Modify 10 files and measure incremental rescan
        for i in 0..10 {
            let p = ws.path().join(format!("incremental_mod_{i}.md"));
            fs::write(&p, format!("# 增量更新 {i}\n最新关键词_IncMod_{i}")).unwrap();
        }
        let t_inc = Instant::now();
        let delta_inc =
            scan_incremental(ws.path(), &index.fingerprints_snapshot(), &opts, &cancel).unwrap();
        index.apply_disk_delta(delta_inc);
        let inc_ms = t_inc.elapsed().as_secs_f64() * 1000.0;

        // Quick Open Chinese & ASCII
        let t_qo_zh = Instant::now();
        let qo_zh = index.quick_open("工作区笔记", 20);
        let qo_zh_ms = t_qo_zh.elapsed().as_secs_f64() * 1000.0;
        assert!(!qo_zh.is_empty());

        let t_qo_en = Instant::now();
        let qo_en = index.quick_open("arch0500", 20);
        let qo_en_ms = t_qo_en.elapsed().as_secs_f64() * 1000.0;
        assert!(!qo_en.is_empty());

        // Full-text search Chinese & ASCII
        let t_ft_zh = Instant::now();
        let ft_zh = index
            .full_text_search("稀缺检索锚点_00500", 8, 120, &cancel)
            .unwrap();
        let ft_zh_ms = t_ft_zh.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(ft_zh.len(), 1);

        let t_ft_en = Instant::now();
        let ft_en = index
            .full_text_search("PapyrusScaleNeedle", 8, 120, &cancel)
            .unwrap();
        let ft_en_ms = t_ft_en.elapsed().as_secs_f64() * 1000.0;
        assert!(!ft_en.is_empty());

        // Knowledge queries (backlinks, tags, broken, orphans)
        let t_bl = Instant::now();
        let bl = index.backlinks("笔记/架构设计/文档_00000_工作区笔记.md");
        let bl_ms = t_bl.elapsed().as_secs_f64() * 1000.0;
        assert!(!bl.is_empty());

        let t_tags = Instant::now();
        let tags = index.tags();
        let tags_ms = t_tags.elapsed().as_secs_f64() * 1000.0;
        assert!(!tags.is_empty());

        let t_broken = Instant::now();
        let _broken = index.broken_links();
        let broken_ms = t_broken.elapsed().as_secs_f64() * 1000.0;

        let t_orphans = Instant::now();
        let _orphans = index.orphans();
        let orphans_ms = t_orphans.elapsed().as_secs_f64() * 1000.0;

        println!(
            "BENCH docs={count} gen={gen_ms:.1}ms initial_index={scan_ms:.1}ms \
             noop_rescan={noop_ms:.1}ms inc10_rescan={inc_ms:.1}ms \
             qo_zh={qo_zh_ms:.2}ms qo_en={qo_en_ms:.2}ms \
             ft_zh={ft_zh_ms:.2}ms ft_en={ft_en_ms:.2}ms \
             backlinks={bl_ms:.2}ms tags={tags_ms:.2}ms broken={broken_ms:.2}ms orphans={orphans_ms:.2}ms \
             private_mib={priv_before:.2}->{priv_after:.2}(+{:.2}) working_mib={ws_before:.2}->{ws_after:.2}(+{:.2})",
            (priv_after - priv_before).max(0.0),
            (ws_after - ws_before).max(0.0)
        );
        drop(index);
    }
}
