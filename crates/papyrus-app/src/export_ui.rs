use super::*;
use std::io::{self, Write};
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

#[derive(Clone, Copy)]
pub(super) enum Format {
    Html,
    PlainHtml,
    Pdf,
    Pandoc,
}
impl Format {
    fn extension(self) -> &'static str {
        match self {
            Self::Html | Self::PlainHtml => "html",
            Self::Pdf => "pdf",
            Self::Pandoc => "docx",
        }
    }
    fn label_for_path(self, path: &std::path::Path) -> String {
        match self {
            Self::Html => "HTML".into(),
            Self::PlainHtml => "无样式 HTML".into(),
            Self::Pdf => "PDF".into(),
            Self::Pandoc => {
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_uppercase())
                    .filter(|e| !e.is_empty());
                match ext.as_deref() {
                    Some("TEX") | Some("LATEX") => "LaTeX (Pandoc)".into(),
                    Some(other) => format!("{other} (Pandoc)"),
                    None => "DOCX (Pandoc)".into(),
                }
            }
        }
    }
}
impl Papyrus {
    pub(super) fn cancel_export(&mut self) {
        if let Some(cancel) = self.export_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
    }

    pub(super) fn export_to(&mut self, format: Format, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.export_cancel.is_some() {
            self.status = "已有导出任务正在进行，可点击状态栏“取消导出”".into();
            cx.notify();
            return;
        }
        let snap = self.editor.read(cx).document.snapshot();
        if snap.is_large() || snap.len() > 32 * 1024 * 1024 {
            self.status = "导出仅支持不超过 32 MiB 的内存文档".into();
            cx.notify();
            return;
        }
        let document = self.file.path().map(PathBuf::from);
        let folder = document
            .as_ref()
            .and_then(|p| p.parent())
            .map(PathBuf::from)
            .unwrap_or_else(default_save_directory);
        let stem = document
            .as_ref()
            .and_then(|p| p.file_stem())
            .and_then(|p| p.to_str())
            .unwrap_or("Untitled");
        let suggestion = match format {
            Format::PlainHtml => format!("{stem}-plain.html"),
            _ => format!("{stem}.{}", format.extension()),
        };
        let dialect = self.settings.dialect.clone();
        let export_settings = self.settings.export.clone();
        let answer = cx.prompt_for_new_path(&folder, Some(&suggestion));
        self.busy = true;
        cx.spawn_in(w, async move |view, cx| {
            let path = answer.await;
            let Ok(Ok(Some(path))) = path else {
                let _ = cx.update(|_, cx| {
                    view.update(cx, |this, cx| {
                        this.busy = false;
                        this.status = match path {
                            Ok(Err(e)) => format!("导出对话框失败 · {e}"),
                            Err(e) => format!("导出对话框中断 · {e}"),
                            _ => "已取消导出".into(),
                        };
                        cx.notify()
                    })
                });
                return;
            };
            let cancel = Arc::new(AtomicBool::new(false));
            let done_pages = Arc::new(AtomicUsize::new(0));
            let total_pages = Arc::new(AtomicUsize::new(0));
            let format_label = format.label_for_path(&path);
            let installed = cx
                .update(|_, cx| {
                    view.update(cx, |this, cx| {
                        // Release `busy` immediately once the frozen snapshot starts exporting
                        // in the background so the user can keep editing without interruption.
                        this.busy = false;
                        this.export_cancel = Some(cancel.clone());
                        this.status = format!("正在导出 {format_label}…");
                        cx.notify();
                    })
                })
                .is_ok();
            if !installed {
                return;
            }
            let version = snap.version();
            let worker_cancel = cancel.clone();
            let worker_done = done_pages.clone();
            let worker_total = total_pages.clone();
            let export_path = path.clone();
            let open_location = export_settings.open_export_location;
            let task = cx.background_executor().spawn(async move {
                if worker_cancel.load(Ordering::Acquire) {
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "export canceled",
                    ));
                }
                let text = snap.read(0..snap.len())?;
                if worker_cancel.load(Ordering::Acquire) {
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "export canceled",
                    ));
                }
                match format {
                    Format::Html => {
                        let html = papyrus_media::export::html_with_sidebar(
                            &text,
                            document.as_deref(),
                            &dialect,
                            export_settings.html_include_sidebar,
                        )?;
                        if worker_cancel.load(Ordering::Acquire) {
                            return Err(io::Error::new(
                                io::ErrorKind::Interrupted,
                                "export canceled",
                            ));
                        }
                        exclusive_write(&path, html.as_bytes())
                    }
                    Format::PlainHtml => {
                        let html = papyrus_media::export::html_without_styles(
                            &text,
                            document.as_deref(),
                            &dialect,
                        )?;
                        if worker_cancel.load(Ordering::Acquire) {
                            return Err(io::Error::new(
                                io::ErrorKind::Interrupted,
                                "export canceled",
                            ));
                        }
                        exclusive_write(&path, html.as_bytes())
                    }
                    Format::Pdf => papyrus_media::pdf::export_with_pdf_options_cancellable(
                        &text,
                        document.as_deref(),
                        &path,
                        &dialect,
                        pdf_options_from_settings(&export_settings),
                        &worker_cancel,
                        |done, total| {
                            worker_done.store(done, Ordering::Release);
                            worker_total.store(total, Ordering::Release);
                        },
                    ),
                    Format::Pandoc => papyrus_media::export::pandoc_with_options_cancellable(
                        &text,
                        &path,
                        document.as_deref().and_then(|p| p.parent()),
                        Some(export_settings.pandoc_path.as_str()),
                        &dialect,
                        &worker_cancel,
                        Duration::from_secs(120),
                    ),
                }
            });

            // Poll export progress while the background job runs.
            let poll_cancel = cancel.clone();
            let poll_done = done_pages.clone();
            let poll_total = total_pages.clone();
            let poll_view = view.clone();
            let poll_bg = cx.background_executor().clone();
            let poll_label = format_label.clone();
            cx.spawn(async move |cx| {
                loop {
                    poll_bg.timer(Duration::from_millis(120)).await;
                    let active = cx
                        .update(|_, cx| {
                            poll_view.update(cx, |this, cx| {
                                if !this
                                    .export_cancel
                                    .as_ref()
                                    .is_some_and(|cur| Arc::ptr_eq(cur, &poll_cancel))
                                {
                                    return false;
                                }
                                let total = poll_total.load(Ordering::Acquire);
                                if total > 0 {
                                    let done = poll_done.load(Ordering::Acquire);
                                    let next =
                                        format!("正在导出 {poll_label} · {done} / {total} 页…");
                                    if this.status != next {
                                        this.status = next;
                                        cx.notify();
                                    }
                                }
                                true
                            })
                        })
                        .ok()
                        .and_then(Result::ok)
                        .unwrap_or(false);
                    if !active {
                        break;
                    }
                }
            })
            .detach();

            let result = task.await;
            let _ = cx.update(|_, cx| {
                view.update(cx, |this, cx| {
                    if this
                        .export_cancel
                        .as_ref()
                        .is_some_and(|cur| Arc::ptr_eq(cur, &cancel))
                    {
                        this.export_cancel = None;
                    }
                    this.status = match result {
                        Ok(()) => {
                            if open_location {
                                let _ =
                                    papyrus_platform::trash::reveal_in_file_manager(&export_path);
                            }
                            format!("已导出 {format_label}（文档版本 {version}）")
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => "已取消导出".into(),
                        Err(e) => format!("导出失败 · {e}"),
                    };
                    cx.notify()
                })
            });
        })
        .detach();
        cx.notify();
    }
}
fn pdf_options_from_settings(
    export: &papyrus_config::ExportSettings,
) -> papyrus_media::pdf::PdfOptions {
    papyrus_media::pdf::PdfOptions {
        page_size: papyrus_media::pdf::PageSize::from_name(&export.pdf_paper),
        theme: papyrus_media::pdf::PdfThemeId::from_name(&export.pdf_theme),
        show_page_numbers: export.pdf_show_page_numbers,
    }
}

fn exclusive_write(path: &std::path::Path, bytes: &[u8]) -> io::Result<()> {
    papyrus_platform::atomic_write(path, false, |f| f.write_all(bytes), || Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn html_never_replaces_an_existing_name_or_alias() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let source = dir.join("source.md");
        let link = dir.join("alias.html");
        let target = dir.join("other.html");
        exclusive_write(&source, b"source").unwrap();
        std::fs::hard_link(&source, &link).unwrap();
        std::fs::write(&target, b"external").unwrap();
        for path in [&source, &link, &target] {
            assert!(exclusive_write(path, b"export").is_err());
        }
        #[cfg(windows)]
        assert!(exclusive_write(&dir.join("SOURCE.MD"), b"export").is_err());
        assert_eq!(std::fs::read(&source).unwrap(), b"source");
        assert_eq!(std::fs::read(&target).unwrap(), b"external");
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 3);
    }

    #[test]
    fn export_settings_wire_pdf_paper_theme_and_page_numbers() {
        let mut settings = papyrus_config::ExportSettings::default();
        let def = pdf_options_from_settings(&settings);
        assert_eq!(def.page_size, papyrus_media::pdf::PageSize::A4);
        assert_eq!(def.theme, papyrus_media::pdf::PdfThemeId::Technical);
        assert!(def.show_page_numbers);

        settings.pdf_paper = "Letter".into();
        settings.pdf_theme = "classic".into();
        settings.pdf_show_page_numbers = false;
        let custom = pdf_options_from_settings(&settings);
        assert_eq!(custom.page_size, papyrus_media::pdf::PageSize::LETTER);
        assert_eq!(custom.theme, papyrus_media::pdf::PdfThemeId::Classic);
        assert!(!custom.show_page_numbers);
    }
}
