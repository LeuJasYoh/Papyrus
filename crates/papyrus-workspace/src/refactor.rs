//! Cross-file rename/move planning with diff preview, external-change conflict
//! detection, unsaved in-memory tab coordination, and transactional rollback.
//!
//! Pure Rust, zero GPUI dependency.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use papyrus_links::{FolderMove, LinkRewrite, normalize_note_path};

use crate::knowledge::FolderIndex;

/// Per-file diff summary displayed before confirming a cross-file rename/move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiffPreview {
    pub rel_path: String,
    pub is_dirty_in_memory: bool,
    pub edits: Vec<LinkRewrite>,
}

/// Complete preview snapshot captured before applying a rename/move.
#[derive(Debug, Clone, Default)]
pub struct RenamePlanPreview {
    pub old_rel_path: String,
    pub new_rel_path: String,
    pub is_dir: bool,
    pub moves: Vec<FolderMove>,
    pub file_diffs: Vec<FileDiffPreview>,
    pub total_rewrites: usize,
    pub conflicts: Vec<String>,
    /// Exact on-disk bytes of every affected non-dirty file at preview time.
    pub disk_snapshots: HashMap<String, Vec<u8>>,
    /// Exact in-memory text of every affected dirty tab at preview time.
    pub dirty_snapshots: HashMap<String, String>,
}

impl RenamePlanPreview {
    pub fn can_apply(&self) -> bool {
        self.conflicts.is_empty() && !self.old_rel_path.is_empty() && !self.new_rel_path.is_empty()
    }
}

/// Result of a successfully applied cross-file rename/move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefactorOutcome {
    pub old_rel_path: String,
    pub new_rel_path: String,
    pub moved_files: usize,
    pub updated_disk_files: usize,
    /// `(final_rel_path, new_text)` for currently open dirty tabs to apply in memory.
    pub updated_memory_tabs: Vec<(String, String)>,
    pub total_rewrites: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefactorError {
    Validation(String),
    Conflict(Vec<String>),
    IoRolledBack {
        reason: String,
        rolled_back_files: usize,
    },
    IoPartialRollbackFailed {
        reason: String,
        rollback_errors: Vec<String>,
    },
}

impl std::fmt::Display for RefactorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(msg) => write!(f, "校验失败：{msg}"),
            Self::Conflict(items) => {
                write!(f, "检测到冲突（未修改任何文件）：{}", items.join("；"))
            }
            Self::IoRolledBack {
                reason,
                rolled_back_files,
            } => write!(f, "应用失败并已回滚 {rolled_back_files} 个文件：{reason}"),
            Self::IoPartialRollbackFailed {
                reason,
                rollback_errors,
            } => write!(
                f,
                "应用失败且部分回滚失败（{reason}）：{}",
                rollback_errors.join("；")
            ),
        }
    }
}

impl std::error::Error for RefactorError {}

fn join_rel(root: &Path, rel: &str) -> PathBuf {
    let mut full = root.to_path_buf();
    for seg in rel.split('/') {
        if !seg.is_empty() {
            full.push(seg);
        }
    }
    full
}

/// Apply `rewrites` to `original` in reverse byte order after verifying every
/// byte slice still matches `rewrite.before`.
pub fn apply_rewrites_to_text(original: &str, rewrites: &[LinkRewrite]) -> Result<String, String> {
    if rewrites.is_empty() {
        return Ok(original.to_owned());
    }
    let mut ordered: Vec<&LinkRewrite> = rewrites.iter().collect();
    ordered.sort_by(|a, b| b.start.cmp(&a.start).then_with(|| b.end.cmp(&a.end)));

    // Verify bounds, non-overlap, and exact match before mutating.
    let mut prev_start = usize::MAX;
    for rw in &ordered {
        if rw.start > rw.end || rw.end > original.len() {
            return Err(format!(
                "{} 第 {} 行偏移越界（文档长度已变化）",
                rw.source, rw.line
            ));
        }
        if rw.end > prev_start {
            return Err(format!("{} 第 {} 行存在重叠替换范围", rw.source, rw.line));
        }
        if !original.is_char_boundary(rw.start) || !original.is_char_boundary(rw.end) {
            return Err(format!("{} 第 {} 行字符边界不匹配", rw.source, rw.line));
        }
        let actual = &original[rw.start..rw.end];
        if actual != rw.before {
            return Err(format!(
                "{} 第 {} 行内容已变更（预期 {}，实际 {}）",
                rw.source, rw.line, rw.before, actual
            ));
        }
        prev_start = rw.start;
    }

    let mut out = original.to_owned();
    for rw in ordered {
        out.replace_range(rw.start..rw.end, &rw.after);
    }
    Ok(out)
}

/// Build a non-destructive diff preview and capture disk/memory snapshots for
/// conflict detection.
pub fn build_rename_preview(
    root: &Path,
    index: &FolderIndex,
    old_rel_raw: &str,
    new_rel_raw: &str,
    update_links: bool,
    dirty_buffers: &HashMap<String, String>,
) -> RenamePlanPreview {
    let mut preview = RenamePlanPreview::default();

    let Some(old_rel) = normalize_note_path(old_rel_raw) else {
        preview.conflicts.push("源路径无效".into());
        return preview;
    };
    preview.old_rel_path = old_rel.clone();

    if new_rel_raw.trim().is_empty() {
        preview.conflicts.push("目标路径不能为空".into());
        return preview;
    }
    let Some(new_rel) = normalize_note_path(new_rel_raw) else {
        preview
            .conflicts
            .push("目标路径非法（不可包含 .. 越界或控制字符）".into());
        return preview;
    };
    preview.new_rel_path = new_rel.clone();

    if old_rel == new_rel {
        preview.conflicts.push("新路径与原路径相同".into());
        return preview;
    }

    let old_abs = join_rel(root, &old_rel);
    let new_abs = join_rel(root, &new_rel);

    let meta = match fs::symlink_metadata(&old_abs) {
        Ok(m) => m,
        Err(err) => {
            preview.conflicts.push(format!("源文件不可访问：{err}"));
            return preview;
        }
    };
    if meta.file_type().is_symlink() {
        preview.conflicts.push("不支持重命名符号链接".into());
        return preview;
    }
    preview.is_dir = meta.is_dir();

    // Case-only rename on Windows (`a.md` -> `A.md`) is allowed; otherwise target must not exist.
    let case_only = old_rel.eq_ignore_ascii_case(&new_rel);
    if !case_only && new_abs.exists() {
        preview.conflicts.push(format!("目标路径已存在：{new_rel}"));
    }
    if preview.is_dir
        && new_rel
            .strip_prefix(&old_rel)
            .is_some_and(|rest| rest.starts_with('/'))
    {
        preview
            .conflicts
            .push("不能将文件夹移动到自身子目录中".into());
    }

    let (moves, rewrites) = if preview.is_dir {
        let plan = index.plan_folder_rename_links(&old_rel, &new_rel);
        (
            plan.moves,
            if update_links {
                plan.rewrites
            } else {
                Vec::new()
            },
        )
    } else {
        let mv = vec![FolderMove {
            old_path: old_rel.clone(),
            new_path: new_rel.clone(),
        }];
        let rws = if update_links {
            index.plan_rename_links(&old_rel, &new_rel)
        } else {
            Vec::new()
        };
        (mv, rws)
    };

    preview.moves = moves;
    preview.total_rewrites = rewrites.len();

    let mut grouped: BTreeMap<String, Vec<LinkRewrite>> = BTreeMap::new();
    for rw in rewrites {
        grouped.entry(rw.source.clone()).or_default().push(rw);
    }

    for (source_rel, edits) in grouped {
        if let Some(mem_text) = dirty_buffers.get(&source_rel) {
            if let Err(err) = apply_rewrites_to_text(mem_text, &edits) {
                preview.conflicts.push(err);
            }
            preview
                .dirty_snapshots
                .insert(source_rel.clone(), mem_text.clone());
            preview.file_diffs.push(FileDiffPreview {
                rel_path: source_rel,
                is_dirty_in_memory: true,
                edits,
            });
        } else {
            let abs = join_rel(root, &source_rel);
            match fs::read(&abs) {
                Ok(bytes) => {
                    let has_bom = bytes.starts_with(&[0xEF, 0xBB, 0xBF]);
                    let body_slice = if has_bom { &bytes[3..] } else { &bytes[..] };
                    match std::str::from_utf8(body_slice) {
                        Ok(text) => {
                            if let Err(err) = apply_rewrites_to_text(text, &edits) {
                                preview.conflicts.push(err);
                            }
                            preview.disk_snapshots.insert(source_rel.clone(), bytes);
                        }
                        Err(_) => {
                            preview.conflicts.push(format!(
                                "{source_rel} 不是 UTF-8 编码，请先以 UTF-8 打开后再更新引用"
                            ));
                        }
                    }
                }
                Err(err) => {
                    preview
                        .conflicts
                        .push(format!("无法读取受影响文件 {source_rel}：{err}"));
                }
            }
            preview.file_diffs.push(FileDiffPreview {
                rel_path: source_rel,
                is_dirty_in_memory: false,
                edits,
            });
        }
    }

    preview
}

fn mapped_path(plan: &RenamePlanPreview, rel: &str) -> String {
    if !plan.is_dir && rel == plan.old_rel_path {
        return plan.new_rel_path.clone();
    }
    if plan.is_dir
        && let Some(rest) = rel.strip_prefix(&plan.old_rel_path)
        && rest.starts_with('/')
    {
        return format!("{}{}", plan.new_rel_path, rest);
    }
    rel.to_owned()
}

/// Execute a verified [`RenamePlanPreview`] atomically with pre-flight conflict
/// checks and automatic rollback on any mid-flight I/O error.
pub fn execute_rename_plan<W, M>(
    root: &Path,
    plan: &RenamePlanPreview,
    current_dirty: &HashMap<String, String>,
    move_exclusive: M,
    atomic_writer: W,
) -> Result<RefactorOutcome, RefactorError>
where
    M: Fn(&Path, &Path) -> io::Result<()>,
    W: Fn(&Path, &[u8], &[u8]) -> io::Result<()>,
{
    if !plan.can_apply() {
        return Err(RefactorError::Validation(plan.conflicts.join("；")));
    }

    let old_abs = join_rel(root, &plan.old_rel_path);
    let new_abs = join_rel(root, &plan.new_rel_path);
    let case_only = plan.old_rel_path.eq_ignore_ascii_case(&plan.new_rel_path);

    // 1. Conflict detection before touching disk.
    let mut conflicts = Vec::new();
    if !old_abs.exists() {
        conflicts.push(format!("源路径已不存在：{}", plan.old_rel_path));
    }
    if !case_only && new_abs.exists() {
        conflicts.push(format!("目标路径已被占用：{}", plan.new_rel_path));
    }

    let mut prepared_disk: Vec<(String, PathBuf, Vec<u8>, Vec<u8>)> = Vec::new();
    let mut prepared_memory: Vec<(String, String)> = Vec::new();

    for diff in &plan.file_diffs {
        if diff.is_dirty_in_memory {
            let Some(expected) = plan.dirty_snapshots.get(&diff.rel_path) else {
                conflicts.push(format!("缺少内存快照：{}", diff.rel_path));
                continue;
            };
            let Some(current) = current_dirty.get(&diff.rel_path) else {
                conflicts.push(format!("未保存标签已关闭或保存：{}", diff.rel_path));
                continue;
            };
            if current != expected {
                conflicts.push(format!("内存文档在预览后发生修改：{}", diff.rel_path));
                continue;
            }
            match apply_rewrites_to_text(current, &diff.edits) {
                Ok(next_text) => {
                    prepared_memory.push((mapped_path(plan, &diff.rel_path), next_text));
                }
                Err(err) => conflicts.push(err),
            }
        } else {
            if current_dirty.contains_key(&diff.rel_path) {
                conflicts.push(format!(
                    "{} 在预览后出现了未保存修改，请重新预览",
                    diff.rel_path
                ));
                continue;
            }
            let Some(expected_bytes) = plan.disk_snapshots.get(&diff.rel_path) else {
                conflicts.push(format!("缺少磁盘快照：{}", diff.rel_path));
                continue;
            };
            let current_abs = join_rel(root, &diff.rel_path);
            match fs::read(&current_abs) {
                Ok(now_bytes) if &now_bytes == expected_bytes => {
                    let has_bom = now_bytes.starts_with(&[0xEF, 0xBB, 0xBF]);
                    let body = if has_bom {
                        &now_bytes[3..]
                    } else {
                        &now_bytes[..]
                    };
                    match std::str::from_utf8(body)
                        .map_err(|e| format!("{} UTF-8 校验失败：{e}", diff.rel_path))
                        .and_then(|t| apply_rewrites_to_text(t, &diff.edits))
                    {
                        Ok(updated_text) => {
                            let mut next_bytes = Vec::with_capacity(updated_text.len() + 3);
                            if has_bom {
                                next_bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
                            }
                            next_bytes.extend_from_slice(updated_text.as_bytes());
                            let final_rel = mapped_path(plan, &diff.rel_path);
                            let final_abs = join_rel(root, &final_rel);
                            prepared_disk.push((final_rel, final_abs, now_bytes, next_bytes));
                        }
                        Err(err) => conflicts.push(err),
                    }
                }
                Ok(_) => {
                    conflicts.push(format!("磁盘文件在预览后被外部修改：{}", diff.rel_path));
                }
                Err(err) => {
                    conflicts.push(format!("无法读取 {}：{err}", diff.rel_path));
                }
            }
        }
    }

    if !conflicts.is_empty() {
        return Err(RefactorError::Conflict(conflicts));
    }

    // 2. Ensure target parent directory exists and move/rename source.
    if let Some(parent) = new_abs.parent()
        && let Err(err) = fs::create_dir_all(parent)
    {
        return Err(RefactorError::IoRolledBack {
            reason: format!("无法创建目标目录：{err}"),
            rolled_back_files: 0,
        });
    }
    if let Err(err) = move_exclusive(&old_abs, &new_abs) {
        return Err(RefactorError::IoRolledBack {
            reason: format!("重命名失败：{err}"),
            rolled_back_files: 0,
        });
    }

    // 3. Apply atomic writes to every affected disk file, tracking backups for rollback.
    let mut written: Vec<(PathBuf, Vec<u8>, Vec<u8>)> = Vec::with_capacity(prepared_disk.len());
    for (_rel, abs, orig_bytes, next_bytes) in prepared_disk {
        if let Err(err) = atomic_writer(&abs, &orig_bytes, &next_bytes) {
            let reason = format!("写入 {} 失败：{err}", abs.display());
            let mut rollback_errors = Vec::new();
            let mut rolled_back = 0usize;
            for (prev_path, prev_bytes, published) in written.into_iter().rev() {
                match atomic_writer(&prev_path, &published, &prev_bytes) {
                    Ok(()) => rolled_back += 1,
                    Err(rb_err) => {
                        rollback_errors.push(format!("恢复 {} 失败：{rb_err}", prev_path.display()))
                    }
                }
            }
            if let Err(mv_err) = move_exclusive(&new_abs, &old_abs) {
                rollback_errors.push(format!(
                    "回滚 {} 到 {} 失败：{mv_err}",
                    new_abs.display(),
                    old_abs.display()
                ));
            } else {
                rolled_back += 1;
            }
            if rollback_errors.is_empty() {
                return Err(RefactorError::IoRolledBack {
                    reason,
                    rolled_back_files: rolled_back,
                });
            }
            return Err(RefactorError::IoPartialRollbackFailed {
                reason,
                rollback_errors,
            });
        }
        written.push((abs, orig_bytes, next_bytes));
    }

    Ok(RefactorOutcome {
        old_rel_path: plan.old_rel_path.clone(),
        new_rel_path: plan.new_rel_path.clone(),
        moved_files: plan.moves.len().max(1),
        updated_disk_files: written.len(),
        updated_memory_tabs: prepared_memory,
        total_rewrites: plan.total_rewrites,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            let p = std::env::temp_dir().join(format!(
                "papyrus-refactor-{}-{}-{}",
                tag,
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&p).unwrap();
            Self(p)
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

    fn move_exclusive(from: &Path, to: &Path) -> io::Result<()> {
        if to.try_exists()? {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        fs::rename(from, to)
    }
    fn simple_writer(path: &Path, expected: &[u8], bytes: &[u8]) -> io::Result<()> {
        if fs::read(path)? != expected {
            return Err(io::Error::other("external edit"));
        }
        fs::write(path, bytes)
    }

    #[test]
    fn chinese_move_rewrites_relative_and_same_name_and_preserves_dirty_tab() {
        let dir = TempDir::new("move");
        let root = dir.path();
        fs::create_dir_all(root.join("笔记/旧目录")).unwrap();
        fs::create_dir_all(root.join("其他")).unwrap();

        let target_text = "# 目标文档\n\n相对引用 [[./同伴]]\n";
        let peer_text = "# 同伴\n\n指向 [[./目标]] 与 [[笔记/旧目录/目标#章节|别名]]\n";
        let dirty_text = "# 未保存引用\n\n正在编辑中的 [[笔记/旧目录/目标]] 尚未保存\n";

        fs::write(root.join("笔记/旧目录/目标.md"), target_text).unwrap();
        fs::write(root.join("笔记/旧目录/同伴.md"), peer_text).unwrap();
        fs::write(root.join("其他/未保存.md"), "# 磁盘旧版\n").unwrap();

        let mut idx = FolderIndex::new();
        idx.upsert_markdown("笔记/旧目录/目标.md", target_text);
        idx.upsert_markdown("笔记/旧目录/同伴.md", peer_text);
        idx.upsert_live_buffer("其他/未保存.md", dirty_text, true, true, 1);

        let mut dirty = HashMap::new();
        dirty.insert("其他/未保存.md".to_string(), dirty_text.to_string());

        let preview = build_rename_preview(
            root,
            &idx,
            "笔记/旧目录/目标.md",
            "归档/新目标.md",
            true,
            &dirty,
        );
        assert!(preview.can_apply(), "conflicts: {:?}", preview.conflicts);
        assert_eq!(preview.file_diffs.len(), 3);
        assert!(preview.total_rewrites >= 4);

        let outcome =
            execute_rename_plan(root, &preview, &dirty, move_exclusive, simple_writer).unwrap();
        assert_eq!(outcome.updated_disk_files, 2);
        assert_eq!(outcome.updated_memory_tabs.len(), 1);
        assert_eq!(outcome.updated_memory_tabs[0].0, "其他/未保存.md");
        assert!(outcome.updated_memory_tabs[0].1.contains("[[归档/新目标]]"));
        // Dirty tab's disk file must NOT be touched directly!
        assert_eq!(
            fs::read_to_string(root.join("其他/未保存.md")).unwrap(),
            "# 磁盘旧版\n"
        );
        // Moved file exists at new path with updated internal relative link
        assert!(!root.join("笔记/旧目录/目标.md").exists());
        let moved = fs::read_to_string(root.join("归档/新目标.md")).unwrap();
        assert!(moved.contains("[[../笔记/旧目录/同伴]]"));
        // Peer file updated both relative and explicit links
        let peer = fs::read_to_string(root.join("笔记/旧目录/同伴.md")).unwrap();
        assert!(peer.contains("[[../../归档/新目标]]"));
        assert!(peer.contains("[[归档/新目标#章节|别名]]"));
    }

    #[test]
    fn external_conflict_aborts_without_modifying_any_file() {
        let dir = TempDir::new("conflict");
        let root = dir.path();
        fs::write(root.join("a.md"), "# A\n").unwrap();
        fs::write(root.join("ref.md"), "Link to [[a]]\n").unwrap();

        let mut idx = FolderIndex::new();
        idx.upsert_markdown("a.md", "# A\n");
        idx.upsert_markdown("ref.md", "Link to [[a]]\n");

        let dirty = HashMap::new();
        let preview = build_rename_preview(root, &idx, "a.md", "b.md", true, &dirty);
        assert!(preview.can_apply());

        // Simulate external edit after preview
        fs::write(root.join("ref.md"), "Externally edited [[a]]!\n").unwrap();

        let err =
            execute_rename_plan(root, &preview, &dirty, move_exclusive, simple_writer).unwrap_err();
        assert!(matches!(err, RefactorError::Conflict(_)));
        assert!(root.join("a.md").exists());
        assert!(!root.join("b.md").exists());
        assert_eq!(
            fs::read_to_string(root.join("ref.md")).unwrap(),
            "Externally edited [[a]]!\n"
        );
    }

    #[test]
    fn mid_flight_io_failure_rolls_back_all_writes_and_rename() {
        let dir = TempDir::new("rollback");
        let root = dir.path();
        fs::write(root.join("a.md"), "# A\n").unwrap();
        fs::write(root.join("r1.md"), "First [[a]]\n").unwrap();
        fs::write(root.join("r2.md"), "Second [[a]]\n").unwrap();

        let mut idx = FolderIndex::new();
        idx.upsert_markdown("a.md", "# A\n");
        idx.upsert_markdown("r1.md", "First [[a]]\n");
        idx.upsert_markdown("r2.md", "Second [[a]]\n");

        let dirty = HashMap::new();
        let preview = build_rename_preview(root, &idx, "a.md", "b.md", true, &dirty);
        assert!(preview.can_apply());
        assert_eq!(preview.file_diffs.len(), 2);

        let writes = AtomicUsize::new(0);
        let err = execute_rename_plan(
            root,
            &preview,
            &dirty,
            move_exclusive,
            |path, expected, bytes| {
                let n = writes.fetch_add(1, Ordering::SeqCst);
                if n == 1 {
                    return Err(io::Error::other("simulated disk full on 2nd write"));
                }
                simple_writer(path, expected, bytes)
            },
        )
        .unwrap_err();

        match err {
            RefactorError::IoRolledBack {
                rolled_back_files, ..
            } => assert_eq!(rolled_back_files, 2), // r1.md restored + a.md renamed back
            other => panic!("expected IoRolledBack, got {other:?}"),
        }
        assert!(root.join("a.md").exists());
        assert!(!root.join("b.md").exists());
        assert_eq!(
            fs::read_to_string(root.join("r1.md")).unwrap(),
            "First [[a]]\n"
        );
        assert_eq!(
            fs::read_to_string(root.join("r2.md")).unwrap(),
            "Second [[a]]\n"
        );
    }

    #[test]
    fn concurrent_writes_survive_forward_update_and_rollback() {
        for rollback in [false, true] {
            let dir = TempDir::new("interleaved");
            let root = dir.path();
            let mut idx = FolderIndex::new();
            for (path, text) in [("a.md", "original"), ("r1.md", "[[a]]"), ("r2.md", "[[a]]")] {
                fs::write(root.join(path), text).unwrap();
                idx.upsert_markdown(path, text);
            }
            let dirty = HashMap::new();
            let plan = build_rename_preview(root, &idx, "a.md", "b.md", true, &dirty);
            let first = root.join(&plan.file_diffs[0].rel_path);
            let second = root.join(&plan.file_diffs[1].rel_path);
            let n = std::cell::Cell::new(0);
            let err =
                execute_rename_plan(root, &plan, &dirty, move_exclusive, |p, expected, bytes| {
                    let i = n.get();
                    n.set(i + 1);
                    if i == 0 && !rollback {
                        fs::write(&second, "external")?;
                    }
                    if i == 1 && rollback {
                        fs::write(&first, "external")?;
                        fs::write(root.join("a.md"), "new occupant")?;
                        return Err(io::Error::other("disk full"));
                    }
                    simple_writer(p, expected, bytes)
                })
                .unwrap_err();
            if rollback {
                assert!(matches!(err, RefactorError::IoPartialRollbackFailed { .. }));
                assert!(err.to_string().contains(&first.display().to_string()));
                assert!(err.to_string().contains("a.md"));
                assert_eq!(
                    fs::read_to_string(root.join("a.md")).unwrap(),
                    "new occupant"
                );
                assert_eq!(fs::read_to_string(root.join("b.md")).unwrap(), "original");
                assert_eq!(fs::read_to_string(first).unwrap(), "external");
            } else {
                assert!(matches!(err, RefactorError::IoRolledBack { .. }));
                assert_eq!(fs::read_to_string(root.join("a.md")).unwrap(), "original");
                assert_eq!(fs::read_to_string(first).unwrap(), "[[a]]");
                assert_eq!(fs::read_to_string(second).unwrap(), "external");
            }
        }
    }
}
