//! Only the worker enumerates directories. Coalesce requests and never publish
//! a result for a previous folder or expansion state.
use super::*;
use papyrus_platform::directory_watch::DirectoryWatch;
use std::{collections::HashSet, time::Instant};

#[derive(Default)]
pub(super) struct TreeState {
    expanded: HashSet<PathBuf>,
    running: bool,
    queued: bool,
    watch: Option<DirectoryWatch>,
    last_scan: Option<Instant>,
}

impl TreeState {
    fn due(&mut self) -> bool {
        if self.running {
            return false;
        }
        let Some(watch) = self.watch.as_mut() else {
            return true;
        };
        match watch.changed() {
            Ok(true) => true,
            Ok(false) => self
                .last_scan
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(30)),
            Err(_) => {
                self.watch = None;
                true
            }
        }
    }

    pub(super) fn reset(&mut self) {
        self.watch = None;
        self.last_scan = None;
        self.expanded.clear();
    }
}

fn scan(
    path: &Path,
    depth: usize,
    expanded: &HashSet<PathBuf>,
    show_hidden: bool,
    include_all: bool,
    custom_patterns: &[String],
    out: &mut Vec<(usize, Entry)>,
) {
    if depth > 8 || out.len() >= 1500 {
        return;
    }
    if let Ok(entries) =
        papyrus_workspace::directory_with_filter(path, show_hidden, include_all, custom_patterns)
    {
        for e in entries {
            let child = (e.directory && expanded.contains(&e.path)).then(|| e.path.clone());
            out.push((depth, e));
            if let Some(child) = child {
                scan(
                    &child,
                    depth + 1,
                    expanded,
                    show_hidden,
                    include_all,
                    custom_patterns,
                    out,
                )
            }
            if out.len() >= 1500 {
                break;
            }
        }
    }
}

impl Papyrus {
    pub(crate) fn poll_tree(&mut self, cx: &mut Context<Self>) {
        if !self.sidebar.visible || self.sidebar.tab != SidebarTab::Files {
            self.sidebar.tree.watch = None;
        } else if self.sidebar.tree.due() {
            self.rescan(cx);
        }
    }

    pub(crate) fn rescan(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.sidebar.folder.clone() else {
            return;
        };
        let tree = &mut self.sidebar.tree;
        if tree.running {
            tree.queued = true;
            return;
        }
        tree.running = true;
        let expanded = tree.expanded.clone();
        let show_hidden = self.settings.show_hidden_files;
        let include_all =
            self.settings.tree_file_filter_mode == papyrus_config::FileFilterMode::All;
        let custom_patterns =
            if self.settings.tree_file_filter_mode == papyrus_config::FileFilterMode::Custom {
                self.settings.tree_file_filter_patterns.clone()
            } else {
                Vec::new()
            };
        let worker = cx.background_executor().spawn(async move {
            // Establish the next watch before taking the snapshot. A failed
            // registration falls back to the regular workspace heartbeat.
            let watch = DirectoryWatch::open(&folder).ok();
            let mut entries = Vec::new();
            scan(
                &folder,
                0,
                &expanded,
                show_hidden,
                include_all,
                &custom_patterns,
                &mut entries,
            );
            (folder, entries, watch)
        });
        cx.spawn(async move |view, cx| {
            let (folder, entries, watch) = worker.await;
            let _ = view.update(cx, |app, cx| {
                let tree = &mut app.sidebar.tree;
                tree.running = false;
                if std::mem::take(&mut tree.queued) {
                    app.rescan(cx);
                    return;
                }
                if app.sidebar.folder.as_ref() != Some(&folder) {
                    return;
                }
                tree.last_scan = Some(Instant::now());
                tree.watch = watch;
                tree.expanded = entries
                    .windows(2)
                    .filter(|p| p[1].0 > p[0].0)
                    .map(|p| p[0].1.path.clone())
                    .collect();
                if entries != app.sidebar.entries {
                    app.sidebar.entries = entries;
                    if app.quick_open.open {
                        app.refresh_quick_open(cx);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn tree_click(
        &mut self,
        path: PathBuf,
        folder: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !folder {
            self.open_path(path, w, cx);
            return;
        }
        let Some((depth, _)) = self
            .sidebar
            .entries
            .iter()
            .find(|(_, entry)| entry.path == path)
        else {
            return;
        };
        if *depth >= 8 {
            self.status = "已达到目录深度上限".into();
            cx.notify();
            return;
        }
        let expanded = &mut self.sidebar.tree.expanded;
        if !expanded.insert(path.clone()) {
            expanded.retain(|p| !p.starts_with(&path));
        }
        self.rescan(cx);
    }
}

#[cfg(all(test, windows))]
#[test]
fn quiet_tree_skips_enumeration_until_reconciliation() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut tree = TreeState {
        watch: Some(DirectoryWatch::open(&root).unwrap()),
        last_scan: Some(Instant::now()),
        ..Default::default()
    };
    assert!(!tree.due());
    tree.last_scan = Some(Instant::now() - Duration::from_secs(31));
    assert!(tree.due());
    tree.running = true;
    assert!(!tree.due());
    tree.running = false;
    tree.reset();
    assert!(tree.due());
}
