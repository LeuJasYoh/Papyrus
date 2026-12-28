use super::*;
use std::io::{self, Write};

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
}
impl Papyrus {
    pub(super) fn export_to(&mut self, format: Format, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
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
            let _ = cx.update(|_, cx| {
                view.update(cx, |this, cx| {
                    this.status = "正在导出…".into();
                    cx.notify();
                })
            });
            let version = snap.version();
            let task = cx.background_executor().spawn(async move {
                let text = snap.read(0..snap.len())?;
                match format {
                    Format::Html | Format::PlainHtml => {
                        let render = match format {
                            Format::PlainHtml => papyrus_media::export::html_without_styles,
                            _ => papyrus_media::export::html_with_options,
                        };
                        let html = render(&text, document.as_deref(), &dialect)?;
                        exclusive_write(&path, html.as_bytes())
                    }
                    Format::Pdf => papyrus_media::pdf::export_with_options(
                        &text,
                        document.as_deref(),
                        &path,
                        &dialect,
                    ),
                    Format::Pandoc => papyrus_media::export::pandoc(
                        &text,
                        &path,
                        document.as_deref().and_then(|p| p.parent()),
                    ),
                }
            });
            let result = task.await;
            let _ = cx.update(|_, cx| {
                view.update(cx, |this, cx| {
                    this.busy = false;
                    this.status = match result {
                        Ok(()) => format!("已导出文档版本 {version}"),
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
}
