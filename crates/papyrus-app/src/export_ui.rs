use super::*;
use std::io::{self, Write};

#[derive(Clone, Copy)]
pub(super) enum Format {
    Html,
    Pdf,
    Pandoc,
}
impl Format {
    fn extension(self) -> &'static str {
        match self {
            Self::Html => "html",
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
            self.status = "导出仅支持 32 MiB 以下的内存文档".into();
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
        let suggestion = format!("{stem}.{}", format.extension());
        let dialect = self.settings.dialect.clone();
        let answer = cx.prompt_for_new_path(&folder, Some(&suggestion));
        self.busy = true;
        cx.spawn_in(w, async move |view, cx| {
            let path = answer.await;
            let Ok(Ok(Some(path))) = path else {
                let _ = cx.update(|_, cx| {
                    view.update(cx, |this, cx| {
                        this.busy = false;
                        cx.notify()
                    })
                });
                return;
            };
            let version = snap.version();
            let task = cx.background_executor().spawn(async move {
                let text = snap.read(0..snap.len())?;
                match format {
                    Format::Html => {
                        let html = papyrus_media::export::html_with_options(
                            &text,
                            document.as_deref(),
                            &dialect,
                        )?;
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
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    let result = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    if result.is_err() {
        let _ = std::fs::remove_file(path);
    }
    result
}
