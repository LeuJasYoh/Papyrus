use super::*;
use papyrus_media::diagram::DiagramPalette;
use papyrus_media::render_snapshot::{
    ExportColor, ExportContext, ExportContextParams, ExportFontRoleSpec, ExportFormat,
    ExportInkSpec, ExportOverrides, ExportPaperPattern, ExportPaperSpec, ExportPresentation,
    ExportStyleMode, ExportThemeSnapshot, ExportTypographySpec, FrozenFontBundle,
    diagram_font_spec_from_frozen, is_legacy_theme_id,
};
use papyrus_media::render_style::{RenderStyle, color_from_rgb_u8};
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
    fn to_export_format(self) -> ExportFormat {
        match self {
            Self::Html => ExportFormat::Html,
            Self::PlainHtml => ExportFormat::PlainHtml,
            Self::Pdf => ExportFormat::Pdf,
            Self::Pandoc => ExportFormat::Pandoc,
        }
    }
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
        let export_format = format.to_export_format();
        let presentation = ExportPresentation::resolve(
            export_format,
            &ExportOverrides::default(),
            &export_settings,
            &self.active_theme.id,
        );
        let theme_catalog = cx
            .try_global::<theme_catalog::Themes>()
            .map(|t| t.index.clone());
        let frozen_resolved_theme =
            resolve_export_theme(&self.active_theme, theme_catalog.as_deref(), &presentation);
        let font_catalog = cx.default_global::<font_loader::Service>().catalog.clone();
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(PathBuf::from));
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
            let content_id = snap.content_id();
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
                let required_fonts =
                    required_font_ids_for_export(export_format, &presentation, &frozen_resolved_theme);
                let frozen_fonts = Arc::new(if required_fonts.is_empty() {
                    FrozenFontBundle::system_only(frozen_resolved_theme.font_generation)
                } else if let Some(ref root) = exe_dir {
                    FrozenFontBundle::from_catalog(
                        root,
                        &font_catalog,
                        &required_fonts,
                        frozen_resolved_theme.font_generation,
                        true,
                    )
                } else {
                    FrozenFontBundle::from_assets(
                        Vec::new(),
                        required_fonts,
                        vec![papyrus_media::render_snapshot::ExportDiagnostic {
                            code: "missing_exe_dir",
                            severity: papyrus_media::render_snapshot::ExportDiagnosticSeverity::Warning,
                            message: "无法定位安装目录，非严格模式将使用系统回退字体".to_owned(),
                        }],
                        frozen_resolved_theme.font_generation,
                        true,
                    )
                });
                let apply_paper_pattern = match export_format {
                    ExportFormat::Pdf => presentation.paper_pattern,
                    ExportFormat::Html => true,
                    ExportFormat::PlainHtml | ExportFormat::Pandoc => false,
                };
                let frozen_theme =
                    freeze_theme_snapshot(&frozen_resolved_theme, &frozen_fonts, apply_paper_pattern);
                let export_ctx = ExportContext::new(ExportContextParams {
                    document_version: version,
                    content_id,
                    source: Arc::<str>::from(text),
                    document_path: document.clone(),
                    dialect: dialect.clone(),
                    format: export_format,
                    presentation: presentation.clone(),
                    export_settings: export_settings.clone(),
                    theme: frozen_theme,
                    fonts: frozen_fonts,
                    extra_diagnostics: Vec::new(),
                });
                let had_font_fallback = !export_ctx.fonts.missing_asset_ids.is_empty();
                match format {
                    Format::Html | Format::PlainHtml => {
                        let html = papyrus_media::export::html_with_context(&export_ctx)?;
                        if worker_cancel.load(Ordering::Acquire) {
                            return Err(io::Error::new(
                                io::ErrorKind::Interrupted,
                                "export canceled",
                            ));
                        }
                        exclusive_write(&path, html.as_bytes())?;
                    }
                    Format::Pdf => papyrus_media::pdf::export_with_context_cancellable(
                        &export_ctx,
                        &path,
                        &worker_cancel,
                        |done, total| {
                            worker_done.store(done, Ordering::Release);
                            worker_total.store(total, Ordering::Release);
                        },
                    )?,
                    Format::Pandoc => papyrus_media::export::pandoc_with_options_cancellable(
                        &export_ctx.source,
                        &path,
                        export_ctx.document_path.as_deref().and_then(|p| p.parent()),
                        export_ctx.pandoc_path.as_deref(),
                        &export_ctx.dialect,
                        &worker_cancel,
                        Duration::from_secs(120),
                    )?,
                }
                Ok::<bool, io::Error>(had_font_fallback)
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
                        Ok(had_fallback) => {
                            if open_location {
                                let _ =
                                    papyrus_platform::trash::reveal_in_file_manager(&export_path);
                            }
                            if had_fallback {
                                format!("已导出 {format_label}（文档版本 {version}；缺失字体已安全回退）")
                            } else {
                                format!("已导出 {format_label}（文档版本 {version}）")
                            }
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
fn resolve_export_theme(
    active_theme: &Arc<ResolvedTheme>,
    catalog: Option<&papyrus_theme::Catalog>,
    presentation: &ExportPresentation,
) -> Arc<ResolvedTheme> {
    if presentation.style == ExportStyleMode::PrintLight
        && active_theme.is_dark
        && let Some(index) = catalog
    {
        return index.choose(
            &active_theme.id,
            papyrus_theme::Preference {
                dark: false,
                pattern: Some(if presentation.paper_pattern {
                    active_theme.paper.pattern
                } else {
                    papyrus_theme::Pattern::Plain
                }),
                font_generation: active_theme.font_generation,
            },
        );
    }
    active_theme.clone()
}

fn required_font_ids_for_export(
    format: ExportFormat,
    presentation: &ExportPresentation,
    theme: &ResolvedTheme,
) -> Vec<String> {
    match format {
        ExportFormat::PlainHtml | ExportFormat::Pandoc => Vec::new(),
        ExportFormat::Html | ExportFormat::Pdf => match presentation.style {
            ExportStyleMode::ExistingPreset { .. } => Vec::new(),
            ExportStyleMode::FollowDocument | ExportStyleMode::PrintLight => theme
                .roles
                .embedded()
                .into_iter()
                .map(str::to_owned)
                .collect(),
        },
    }
}

fn export_color(c: papyrus_theme::Color) -> ExportColor {
    ExportColor::rgba(c.r, c.g, c.b, c.a)
}

fn freeze_role(
    role_name: &'static str,
    face_role: &papyrus_theme::FaceRole,
    css_stack: String,
) -> ExportFontRoleSpec {
    let mut families = Vec::new();
    for id in &face_role.faces {
        if let Some(fam) = papyrus_theme::family(id)
            && !families.iter().any(|existing: &String| existing == fam)
        {
            families.push(fam.to_owned());
        }
    }
    ExportFontRoleSpec {
        role: role_name,
        face_ids: face_role.faces.clone(),
        families,
        size_px: face_role.size_px,
        weight: face_role.weight,
        line_height: face_role.line_height,
        css_stack,
    }
}

fn freeze_theme_snapshot(
    resolved: &ResolvedTheme,
    fonts: &FrozenFontBundle,
    apply_paper_pattern: bool,
) -> Arc<ExportThemeSnapshot> {
    let pattern = if apply_paper_pattern {
        match resolved.paper.pattern {
            papyrus_theme::Pattern::Plain => ExportPaperPattern::Plain,
            papyrus_theme::Pattern::Dots => ExportPaperPattern::Dots,
            papyrus_theme::Pattern::Ruled => ExportPaperPattern::Ruled,
        }
    } else {
        ExportPaperPattern::Plain
    };
    let (pattern_opacity, spacing_px, dot_radius_px, rule_width_px) = match pattern {
        ExportPaperPattern::Plain => (0.0, resolved.paper.dots.spacing_px, 0.0, 0.0),
        ExportPaperPattern::Dots => (
            resolved.paper.dots.opacity,
            resolved.paper.dots.spacing_px,
            resolved.paper.dots.diameter_px * 0.5,
            0.0,
        ),
        ExportPaperPattern::Ruled => (
            resolved.paper.ruled.opacity,
            resolved.document.base_font_size_px * resolved.document.line_height,
            0.0,
            0.75,
        ),
    };
    let body_role = freeze_role(
        "body",
        &resolved.roles.body,
        resolved.document.body_font_stack.clone(),
    );
    let code_role = freeze_role(
        "code",
        &resolved.roles.code,
        resolved.document.mono_font_stack.clone(),
    );
    let diagram_role = freeze_role(
        "diagram",
        &resolved.roles.diagram,
        resolved.document.body_font_stack.clone(),
    );
    let to_diag_rgb = |c: papyrus_theme::Color| color_from_rgb_u8(c.r, c.g, c.b, c.a);
    let palette = DiagramPalette {
        dark: resolved.is_dark,
        paper: to_diag_rgb(resolved.paper.background),
        surface: to_diag_rgb(resolved.paper.surface),
        canvas_border: to_diag_rgb(resolved.document.border_color),
        diagram_fill: to_diag_rgb(resolved.ink.diagram_fill),
        diagram_line: to_diag_rgb(resolved.ink.diagram_line),
        diagram_text: to_diag_rgb(resolved.ink.diagram_text),
        text_secondary: to_diag_rgb(resolved.ink.secondary),
        text_muted: to_diag_rgb(resolved.ink.secondary),
        accent: to_diag_rgb(resolved.ink.heading),
        annotation: to_diag_rgb(resolved.ink.annotation),
        stroke_version: resolved.strokes.version,
    };
    let diagram_font = diagram_font_spec_from_frozen(&diagram_role, fonts);
    let diagram_style = RenderStyle::new(resolved.is_dark, &resolved.id, palette, diagram_font);
    let math_ink = export_color(resolved.ink.math);
    let body_ink = export_color(resolved.ink.body);

    Arc::new(ExportThemeSnapshot {
        id: resolved.id.clone(),
        name: resolved.name.clone(),
        is_dark: resolved.is_dark,
        is_legacy_preset: is_legacy_theme_id(&resolved.id),
        paper: ExportPaperSpec {
            background: export_color(resolved.paper.background),
            surface: export_color(resolved.paper.surface),
            code: export_color(resolved.paper.code),
            pattern,
            pattern_color: export_color(resolved.ink.rule),
            pattern_opacity,
            spacing_px,
            dot_radius_px,
            rule_width_px,
            margin_line_x_px: None,
            margin_line_color: None,
            margin_line_opacity: 0.0,
        },
        ink: ExportInkSpec {
            body: body_ink,
            heading: export_color(resolved.ink.heading),
            secondary: export_color(resolved.ink.secondary),
            link: export_color(resolved.ink.link),
            rule: export_color(resolved.ink.rule),
            highlight: export_color(resolved.ink.highlight),
            highlight_opacity: resolved.strokes.highlight.opacity,
            selection: export_color(resolved.ink.selection),
            selection_text: export_color(resolved.ink.selection_text),
            annotation: export_color(resolved.ink.annotation),
            math: math_ink,
            diagram_fill: export_color(resolved.ink.diagram_fill),
            diagram_line: export_color(resolved.ink.diagram_line),
            diagram_text: export_color(resolved.ink.diagram_text),
            syntax_comment: export_color(resolved.ink.syntax_comment),
            syntax_keyword: export_color(resolved.ink.syntax_keyword),
            syntax_string: export_color(resolved.ink.syntax_string),
        },
        typography: ExportTypographySpec {
            column_width_px: resolved.document.writing_column_max_width_px,
            paragraph_gap_em: resolved.roles.paragraph_gap_em,
            heading_scales: resolved.document.heading_scales,
            h1_centered: resolved.document.h1_centered,
            heading_underline_h1_h2: resolved.document.heading_underline_h1_h2,
            blockquote_always_bar: resolved.document.blockquote_always_bar,
            table_three_line: resolved.document.table_three_line,
            code_block_radius_px: resolved.document.code_block_radius_px,
            page_frame_border: resolved.document.page_frame_border.map(export_color),
            highlight_uses_body: resolved.highlight_uses_body,
        },
        body_role,
        code_role,
        diagram_role,
        layout_key: resolved.layout_key,
        paint_key: resolved.paint_key,
        theme_digest: resolved.digest,
        theme_generation: resolved.generation,
        font_generation: resolved.font_generation,
        diagram_style,
        math_default_ink: math_ink.to_rgba_f32(),
        inline_math_default_ink: body_ink.to_rgba_f32(),
    })
}

#[cfg(test)]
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

    #[test]
    fn vellum_dark_print_light_resolves_light_and_controls_paper_pattern() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let catalog = papyrus_theme::Catalog::scan(&repo_root.join("themes"), None, |p| {
            std::fs::File::open(p)
        })
        .unwrap();
        let dark_dots = catalog.choose(
            "Vellum",
            papyrus_theme::Preference {
                dark: true,
                pattern: Some(papyrus_theme::Pattern::Dots),
                font_generation: 3,
            },
        );
        assert!(dark_dots.is_dark);
        assert_eq!(dark_dots.paper.pattern, papyrus_theme::Pattern::Dots);

        let export_settings = papyrus_config::ExportSettings::default();
        let pdf_pres = ExportPresentation::resolve(
            ExportFormat::Pdf,
            &ExportOverrides::default(),
            &export_settings,
            &dark_dots.id,
        );
        assert_eq!(pdf_pres.style, ExportStyleMode::PrintLight);
        assert!(!pdf_pres.paper_pattern);

        let resolved_pdf = resolve_export_theme(&dark_dots, Some(&catalog), &pdf_pres);
        assert!(
            !resolved_pdf.is_dark,
            "Vellum PDF default must resolve Light"
        );
        let fonts = Arc::new(FrozenFontBundle::system_only(resolved_pdf.font_generation));
        let frozen_pdf = freeze_theme_snapshot(&resolved_pdf, &fonts, pdf_pres.paper_pattern);
        assert!(!frozen_pdf.is_dark);
        assert_eq!(frozen_pdf.paper.pattern, ExportPaperPattern::Plain);

        // Explicit paper_pattern = true preserves the active theme's Dots pattern.
        let pdf_pattern_pres = ExportPresentation::resolve(
            ExportFormat::Pdf,
            &ExportOverrides {
                paper_pattern: Some(true),
                ..Default::default()
            },
            &export_settings,
            &dark_dots.id,
        );
        let resolved_dots = resolve_export_theme(&dark_dots, Some(&catalog), &pdf_pattern_pres);
        let frozen_dots =
            freeze_theme_snapshot(&resolved_dots, &fonts, pdf_pattern_pres.paper_pattern);
        assert!(!frozen_dots.is_dark);
        assert_eq!(frozen_dots.paper.pattern, ExportPaperPattern::Dots);

        // Styled HTML on Vellum defaults to FollowDocument and keeps Dark mode.
        let html_pres = ExportPresentation::resolve(
            ExportFormat::Html,
            &ExportOverrides::default(),
            &export_settings,
            &dark_dots.id,
        );
        assert_eq!(html_pres.style, ExportStyleMode::FollowDocument);
        let resolved_html = resolve_export_theme(&dark_dots, Some(&catalog), &html_pres);
        assert!(resolved_html.is_dark);
    }

    #[test]
    fn frozen_export_context_is_immutable_after_source_and_theme_mutations() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let catalog = papyrus_theme::Catalog::scan(&repo_root.join("themes"), None, |p| {
            std::fs::File::open(p)
        })
        .unwrap();
        let mut active_theme = catalog.choose(
            "Vellum",
            papyrus_theme::Preference {
                dark: true,
                pattern: Some(papyrus_theme::Pattern::Plain),
                font_generation: 1,
            },
        );
        let mut settings = papyrus_config::ExportSettings::default();
        let mut live_doc = "# 原始冻结标题\n\n第一版内容。".to_owned();

        let presentation = ExportPresentation::resolve(
            ExportFormat::Html,
            &ExportOverrides::default(),
            &settings,
            &active_theme.id,
        );
        let fonts = Arc::new(FrozenFontBundle::system_only(1));
        let frozen_theme = freeze_theme_snapshot(&active_theme, &fonts, true);
        let ctx = ExportContext::new(ExportContextParams {
            document_version: 7,
            content_id: 42,
            source: Arc::<str>::from(live_doc.as_str()),
            document_path: None,
            dialect: papyrus_config::DialectOptions::default(),
            format: ExportFormat::Html,
            presentation,
            export_settings: settings.clone(),
            theme: frozen_theme,
            fonts,
            extra_diagnostics: Vec::new(),
        });
        let frozen_hash = ctx.snapshot_hash;

        // Simulate user editing the document, switching theme, and changing export prefs mid-export.
        live_doc.push_str("\n\n导出开始后新增的段落，不应出现在冻结导出中。");
        active_theme = catalog.choose("github", papyrus_theme::Preference::default());
        settings.html_include_sidebar = true;
        settings.strict_fonts = true;

        assert_eq!(active_theme.id, "github");
        assert_eq!(ctx.theme.id, "Vellum");
        assert!(ctx.theme.is_dark);
        assert_eq!(ctx.document_version, 7);
        assert_eq!(ctx.snapshot_hash, frozen_hash);
        let html = papyrus_media::export::html_with_context(&ctx).unwrap();
        assert!(html.contains("原始冻结标题"));
        assert!(!html.contains("导出开始后新增的段落"));
    }
}
