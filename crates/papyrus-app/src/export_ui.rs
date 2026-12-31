use super::*;
use papyrus_config::{ExportSettings, ExportStyleSetting, HtmlDeliveryMode};
use papyrus_media::diagram::DiagramPalette;
use papyrus_media::export::assets::{
    FULL_CJK_BASE64_BYTES, FULL_CJK_ESTIMATED_MB, LIGHTWEIGHT_CODE_BASE64_BUDGET,
};
use papyrus_media::render_snapshot::{
    ExportColor, ExportContext, ExportContextParams, ExportDiagnosticSeverity, ExportFontRoleSpec,
    ExportFormat, ExportInkSpec, ExportOverrides, ExportPaperPattern, ExportPaperSpec,
    ExportPresentation, ExportStyleMode, ExportThemeSnapshot, ExportTypographySpec,
    FrozenFontBundle, HtmlDelivery, diagram_font_spec_from_frozen, is_legacy_theme_id,
};
use papyrus_media::render_style::{RenderStyle, color_from_rgb_u8};
use std::io;
#[cfg(test)]
use std::io::Write;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ExportRunOptions {
    pub overrides: ExportOverrides,
    pub use_theme_default_style: bool,
    pub include_sidebar: Option<bool>,
    pub pdf_paper: Option<String>,
    pub pdf_show_page_numbers: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LastExport {
    pub format: Format,
    pub options: ExportRunOptions,
}

impl LastExport {
    pub(super) fn plain(format: Format) -> Self {
        Self {
            format,
            options: ExportRunOptions::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ExportDialogState {
    pub format: Format,
    pub style: Option<ExportStyleMode>,
    pub html_delivery: HtmlDelivery,
    pub embed_full_cjk: bool,
    pub paper_pattern: bool,
    pub strict_fonts: bool,
    pub include_sidebar: bool,
    pub pdf_paper: String,
    pub pdf_show_page_numbers: bool,
}

impl ExportDialogState {
    pub(super) fn for_format(format: Format, saved: &ExportSettings) -> Self {
        Self {
            format,
            style: style_from_setting_for_format(format, saved),
            html_delivery: saved.html_delivery.into(),
            // Always require explicit opt-in per styled single-file HTML export.
            embed_full_cjk: false,
            paper_pattern: saved.pdf_paper_pattern,
            strict_fonts: saved.strict_fonts,
            include_sidebar: saved.html_include_sidebar,
            pdf_paper: if saved.pdf_paper.eq_ignore_ascii_case("Letter") {
                "Letter".into()
            } else {
                "A4".into()
            },
            pdf_show_page_numbers: saved.pdf_show_page_numbers,
        }
    }

    pub(super) fn set_format(&mut self, format: Format, saved: &ExportSettings) {
        if self.format != format {
            self.format = format;
            self.style = style_from_setting_for_format(format, saved);
        }
        // Switching format always clears the per-export full CJK opt-in.
        self.embed_full_cjk = false;
    }

    pub(super) fn set_html_delivery(&mut self, delivery: HtmlDelivery) {
        self.html_delivery = delivery;
        if delivery == HtmlDelivery::Directory {
            self.embed_full_cjk = false;
        }
    }

    pub(super) fn set_style(&mut self, style: Option<ExportStyleMode>) {
        if matches!(style, Some(ExportStyleMode::ExistingPreset { .. })) {
            self.embed_full_cjk = false;
        }
        self.style = style;
    }

    pub(super) fn shows_full_cjk_option(&self) -> bool {
        self.format == Format::Html
            && self.html_delivery == HtmlDelivery::SingleFile
            && !matches!(self.style, Some(ExportStyleMode::ExistingPreset { .. }))
    }

    pub(super) fn to_overrides(&self) -> ExportOverrides {
        match self.format {
            Format::Html => ExportOverrides {
                style: self.style.clone(),
                html_delivery: Some(self.html_delivery),
                embed_full_cjk: Some(self.shows_full_cjk_option() && self.embed_full_cjk),
                paper_pattern: None,
                strict_fonts: Some(self.strict_fonts),
            },
            Format::Pdf => ExportOverrides {
                style: self.style.clone(),
                html_delivery: None,
                embed_full_cjk: Some(false),
                paper_pattern: Some(self.paper_pattern),
                strict_fonts: Some(self.strict_fonts),
            },
            Format::PlainHtml | Format::Pandoc => ExportOverrides::default(),
        }
    }

    pub(super) fn to_run_options(&self) -> ExportRunOptions {
        match self.format {
            Format::Html => ExportRunOptions {
                overrides: self.to_overrides(),
                use_theme_default_style: self.style.is_none(),
                include_sidebar: Some(self.include_sidebar),
                pdf_paper: None,
                pdf_show_page_numbers: None,
            },
            Format::Pdf => ExportRunOptions {
                overrides: self.to_overrides(),
                use_theme_default_style: self.style.is_none(),
                include_sidebar: None,
                pdf_paper: Some(self.pdf_paper.clone()),
                pdf_show_page_numbers: Some(self.pdf_show_page_numbers),
            },
            Format::PlainHtml | Format::Pandoc => ExportRunOptions::default(),
        }
    }
}

fn style_from_setting_for_format(
    format: Format,
    saved: &ExportSettings,
) -> Option<ExportStyleMode> {
    let setting = match format {
        Format::Html => &saved.html_style,
        Format::Pdf => &saved.pdf_style,
        Format::PlainHtml | Format::Pandoc => return None,
    };
    match setting {
        ExportStyleSetting::ThemeDefault => None,
        ExportStyleSetting::FollowDocument => Some(ExportStyleMode::FollowDocument),
        ExportStyleSetting::PrintLight => Some(ExportStyleMode::PrintLight),
        ExportStyleSetting::ExistingPreset { preset } => Some(ExportStyleMode::ExistingPreset {
            preset: preset.trim().to_owned(),
        }),
    }
}

fn apply_run_options_to_export_settings(
    saved: &ExportSettings,
    format: Format,
    options: &ExportRunOptions,
) -> ExportSettings {
    let mut effective = saved.clone();
    if let Some(strict) = options.overrides.strict_fonts {
        effective.strict_fonts = strict;
    }
    match format {
        Format::Html => {
            if options.use_theme_default_style {
                effective.html_style = ExportStyleSetting::ThemeDefault;
            }
            if let Some(delivery) = options.overrides.html_delivery {
                effective.html_delivery = match delivery {
                    HtmlDelivery::SingleFile => HtmlDeliveryMode::SingleFile,
                    HtmlDelivery::Directory => HtmlDeliveryMode::Directory,
                };
            }
            if let Some(embed_cjk) = options.overrides.embed_full_cjk {
                effective.html_embed_full_cjk = embed_cjk;
            }
            if let Some(sidebar) = options.include_sidebar {
                effective.html_include_sidebar = sidebar;
            }
        }
        Format::Pdf => {
            if options.use_theme_default_style {
                effective.pdf_style = ExportStyleSetting::ThemeDefault;
            }
            if let Some(pattern) = options.overrides.paper_pattern {
                effective.pdf_paper_pattern = pattern;
            }
            if let Some(ref paper) = options.pdf_paper {
                effective.pdf_paper = paper.clone();
            }
            if let Some(show_nums) = options.pdf_show_page_numbers {
                effective.pdf_show_page_numbers = show_nums;
            }
        }
        Format::PlainHtml | Format::Pandoc => {}
    }
    effective
}

struct ExportOutcome {
    had_font_fallback: bool,
    html_mode_label: Option<&'static str>,
}

fn format_with_commas(n: usize) -> String {
    let digits = n.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

impl Papyrus {
    pub(super) fn cancel_export(&mut self) {
        if let Some(cancel) = self.export_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
    }

    pub(super) fn open_export_dialog(&mut self, format: Format, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.export_cancel.is_some() {
            self.status = "已有导出任务正在进行，可点击状态栏“取消导出”".into();
            cx.notify();
            return;
        }
        self.open_menu = None;
        self.context_menu_pos = None;
        self.export_dialog = Some(ExportDialogState::for_format(format, &self.settings.export));
        cx.notify();
    }

    pub(super) fn close_export_dialog(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.export_dialog = None;
        self.editor.read(cx).focus_handle(cx).focus(w, cx);
        cx.notify();
    }

    pub(super) fn export_dialog_overlay(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let dialog = self.export_dialog.as_ref()?.clone();
        let theme = self.active_theme.clone();
        let bg = rgb(theme.popover_bg.to_u32_rgb());
        let surface_bg = rgb(theme.surface_bg.to_u32_rgb());
        let border = rgb(theme.border_color.to_u32_rgb());
        let fg = rgb(theme.text_primary.to_u32_rgb());
        let muted = rgb(theme.text_muted.to_u32_rgb());
        let hover_bg = rgb(theme.active_item_bg.to_u32_rgb());
        let hover_fg = rgb(theme.active_item_fg.to_u32_rgb());
        let accent = rgb(theme.link_color.to_u32_rgb());
        let accent_fg = rgb(if theme.is_dark {
            theme.page_bg.to_u32_rgb()
        } else {
            theme.popover_bg.to_u32_rgb()
        });

        type DialogClickHandler = Box<dyn Fn(&mut Papyrus, &mut Window, &mut Context<Papyrus>)>;

        let choice_btn =
            |id: &'static str, label: &'static str, active: bool, on_click: DialogClickHandler| {
                div()
                    .id(id)
                    .px_3()
                    .py(px(5.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if active { accent } else { border })
                    .bg(if active { accent } else { surface_bg })
                    .text_color(if active { accent_fg } else { fg })
                    .text_xs()
                    .cursor_pointer()
                    .when(!active, |d| {
                        d.hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                    })
                    .child(label)
                    .on_click(cx.listener(move |this, _, w, c| on_click(this, w, c)))
                    .into_any_element()
            };

        let check_item =
            |id: &'static str, label: String, checked: bool, on_click: DialogClickHandler| {
                div()
                    .id(id)
                    .flex()
                    .items_start()
                    .gap_2()
                    .py(px(3.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, w, c| on_click(this, w, c)))
                    .child(
                        div()
                            .mt(px(1.))
                            .w(px(14.))
                            .h(px(14.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(3.))
                            .border_1()
                            .border_color(if checked { accent } else { border })
                            .bg(if checked { accent } else { surface_bg })
                            .text_color(accent_fg)
                            .text_xs()
                            .child(if checked { "✓" } else { "" }),
                    )
                    .child(div().flex_1().text_xs().text_color(fg).child(label))
                    .into_any_element()
            };

        let format_tabs = div()
            .flex()
            .items_center()
            .gap_2()
            .child(choice_btn(
                "export-fmt-html",
                "HTML",
                dialog.format == Format::Html,
                Box::new(|this, _, c| {
                    if let Some(ref mut dlg) = this.export_dialog {
                        dlg.set_format(Format::Html, &this.settings.export);
                        c.notify();
                    }
                }),
            ))
            .child(choice_btn(
                "export-fmt-pdf",
                "PDF",
                dialog.format == Format::Pdf,
                Box::new(|this, _, c| {
                    if let Some(ref mut dlg) = this.export_dialog {
                        dlg.set_format(Format::Pdf, &this.settings.export);
                        c.notify();
                    }
                }),
            ));

        let body_section = match dialog.format {
            Format::Html => {
                let full_cjk_label = format!(
                    "内嵌完整离线中文字体（约增加 {} MB，字体 Base64 增量 {} 字节，其他资源另计）",
                    FULL_CJK_ESTIMATED_MB,
                    format_with_commas(FULL_CJK_BASE64_BYTES),
                );
                let lightweight_note = format!(
                    "轻量单文件仅按需内联 JetBrains Mono（≤ {} 字节 Base64）；无本机文楷时将回退至系统字体，字形与换行可能略有差异。",
                    format_with_commas(LIGHTWEIGHT_CODE_BASE64_BUDGET),
                );
                let shows_cjk = dialog.shows_full_cjk_option();
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(div().text_xs().text_color(muted).child("HTML 样式"))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(choice_btn(
                                        "export-html-style-default",
                                        "采用主题默认",
                                        dialog.style.is_none(),
                                        Box::new(|this, _, c| {
                                            if let Some(ref mut dlg) = this.export_dialog {
                                                dlg.set_style(None);
                                                c.notify();
                                            }
                                        }),
                                    ))
                                    .child(choice_btn(
                                        "export-html-style-follow",
                                        "跟随文档主题",
                                        dialog.style == Some(ExportStyleMode::FollowDocument),
                                        Box::new(|this, _, c| {
                                            if let Some(ref mut dlg) = this.export_dialog {
                                                dlg.set_style(Some(
                                                    ExportStyleMode::FollowDocument,
                                                ));
                                                c.notify();
                                            }
                                        }),
                                    ))
                                    .child(choice_btn(
                                        "export-html-style-light",
                                        "浅色打印",
                                        dialog.style == Some(ExportStyleMode::PrintLight),
                                        Box::new(|this, _, c| {
                                            if let Some(ref mut dlg) = this.export_dialog {
                                                dlg.set_style(Some(ExportStyleMode::PrintLight));
                                                c.notify();
                                            }
                                        }),
                                    ))
                                    .child(choice_btn(
                                        "export-html-style-legacy",
                                        "沿用旧样式",
                                        matches!(
                                            dialog.style,
                                            Some(ExportStyleMode::ExistingPreset { .. })
                                        ),
                                        Box::new(|this, _, c| {
                                            if let Some(ref mut dlg) = this.export_dialog {
                                                dlg.set_style(Some(
                                                    ExportStyleMode::ExistingPreset {
                                                        preset: "papyrus-html".into(),
                                                    },
                                                ));
                                                c.notify();
                                            }
                                        }),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(div().text_xs().text_color(muted).child("交付方式"))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1p5()
                                    .child(choice_btn(
                                        "export-html-delivery-single",
                                        "轻量单文件（默认，不内嵌完整文楷）",
                                        dialog.html_delivery == HtmlDelivery::SingleFile,
                                        Box::new(|this, _, c| {
                                            if let Some(ref mut dlg) = this.export_dialog {
                                                dlg.set_html_delivery(HtmlDelivery::SingleFile);
                                                c.notify();
                                            }
                                        }),
                                    ))
                                    .child(choice_btn(
                                        "export-html-delivery-dir",
                                        "离线目录（doc.html + doc.assets/ 含四款完整字体与许可）",
                                        dialog.html_delivery == HtmlDelivery::Directory,
                                        Box::new(|this, _, c| {
                                            if let Some(ref mut dlg) = this.export_dialog {
                                                dlg.set_html_delivery(HtmlDelivery::Directory);
                                                c.notify();
                                            }
                                        }),
                                    )),
                            ),
                    )
                    .when(shows_cjk, |d| {
                        d.child(
                            div()
                                .p_2p5()
                                .rounded(px(4.))
                                .border_1()
                                .border_color(border)
                                .bg(surface_bg)
                                .flex()
                                .flex_col()
                                .gap_1p5()
                                .child(check_item(
                                    "export-html-full-cjk",
                                    full_cjk_label,
                                    dialog.embed_full_cjk,
                                    Box::new(|this, _, c| {
                                        if let Some(ref mut dlg) = this.export_dialog {
                                            dlg.embed_full_cjk = !dlg.embed_full_cjk;
                                            c.notify();
                                        }
                                    }),
                                ))
                                .when(!dialog.embed_full_cjk, |d| {
                                    d.child(
                                        div()
                                            .pl(px(22.))
                                            .text_xs()
                                            .text_color(muted)
                                            .child(lightweight_note),
                                    )
                                }),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(check_item(
                                "export-html-sidebar",
                                "保留大纲侧边栏".into(),
                                dialog.include_sidebar,
                                Box::new(|this, _, c| {
                                    if let Some(ref mut dlg) = this.export_dialog {
                                        dlg.include_sidebar = !dlg.include_sidebar;
                                        c.notify();
                                    }
                                }),
                            ))
                            .child(check_item(
                                "export-html-strict-fonts",
                                "严格字体模式（缺失所需字体资产时中止导出）".into(),
                                dialog.strict_fonts,
                                Box::new(|this, _, c| {
                                    if let Some(ref mut dlg) = this.export_dialog {
                                        dlg.strict_fonts = !dlg.strict_fonts;
                                        c.notify();
                                    }
                                }),
                            )),
                    )
                    .into_any_element()
            }
            Format::Pdf => {
                let is_classic_preset = matches!(
                    &dialog.style,
                    Some(ExportStyleMode::ExistingPreset { preset })
                        if matches!(
                            papyrus_media::pdf::PdfThemeId::from_name(preset),
                            papyrus_media::pdf::PdfThemeId::Classic
                        )
                );
                let is_technical_preset =
                    matches!(&dialog.style, Some(ExportStyleMode::ExistingPreset { .. }))
                        && !is_classic_preset;
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(div().text_xs().text_color(muted).child("打印样式"))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(choice_btn(
                                        "export-pdf-style-default",
                                        "采用主题默认",
                                        dialog.style.is_none(),
                                        Box::new(|this, _, c| {
                                            if let Some(ref mut dlg) = this.export_dialog {
                                                dlg.set_style(None);
                                                c.notify();
                                            }
                                        }),
                                    ))
                                    .child(choice_btn(
                                        "export-pdf-style-light",
                                        "浅色打印",
                                        dialog.style == Some(ExportStyleMode::PrintLight),
                                        Box::new(|this, _, c| {
                                            if let Some(ref mut dlg) = this.export_dialog {
                                                dlg.set_style(Some(ExportStyleMode::PrintLight));
                                                c.notify();
                                            }
                                        }),
                                    ))
                                    .child(choice_btn(
                                        "export-pdf-style-follow",
                                        "跟随文档明暗",
                                        dialog.style == Some(ExportStyleMode::FollowDocument),
                                        Box::new(|this, _, c| {
                                            if let Some(ref mut dlg) = this.export_dialog {
                                                dlg.set_style(Some(
                                                    ExportStyleMode::FollowDocument,
                                                ));
                                                c.notify();
                                            }
                                        }),
                                    ))
                                    .child(choice_btn(
                                        "export-pdf-style-technical",
                                        "技术文档（旧预设）",
                                        is_technical_preset,
                                        Box::new(|this, _, c| {
                                            if let Some(ref mut dlg) = this.export_dialog {
                                                dlg.set_style(Some(
                                                    ExportStyleMode::ExistingPreset {
                                                        preset: "technical".into(),
                                                    },
                                                ));
                                                c.notify();
                                            }
                                        }),
                                    ))
                                    .child(choice_btn(
                                        "export-pdf-style-classic",
                                        "书卷学术（旧预设）",
                                        is_classic_preset,
                                        Box::new(|this, _, c| {
                                            if let Some(ref mut dlg) = this.export_dialog {
                                                dlg.set_style(Some(
                                                    ExportStyleMode::ExistingPreset {
                                                        preset: "classic".into(),
                                                    },
                                                ));
                                                c.notify();
                                            }
                                        }),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(div().text_xs().text_color(muted).child("页面大小"))
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(choice_btn(
                                        "export-pdf-paper-a4",
                                        "A4",
                                        !dialog.pdf_paper.eq_ignore_ascii_case("Letter"),
                                        Box::new(|this, _, c| {
                                            if let Some(ref mut dlg) = this.export_dialog {
                                                dlg.pdf_paper = "A4".into();
                                                c.notify();
                                            }
                                        }),
                                    ))
                                    .child(choice_btn(
                                        "export-pdf-paper-letter",
                                        "US Letter",
                                        dialog.pdf_paper.eq_ignore_ascii_case("Letter"),
                                        Box::new(|this, _, c| {
                                            if let Some(ref mut dlg) = this.export_dialog {
                                                dlg.pdf_paper = "Letter".into();
                                                c.notify();
                                            }
                                        }),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(check_item(
                                "export-pdf-pattern",
                                "保留点阵/横线纸纹（默认关闭）".into(),
                                dialog.paper_pattern,
                                Box::new(|this, _, c| {
                                    if let Some(ref mut dlg) = this.export_dialog {
                                        dlg.paper_pattern = !dlg.paper_pattern;
                                        c.notify();
                                    }
                                }),
                            ))
                            .child(check_item(
                                "export-pdf-page-nums",
                                "页脚显示页码".into(),
                                dialog.pdf_show_page_numbers,
                                Box::new(|this, _, c| {
                                    if let Some(ref mut dlg) = this.export_dialog {
                                        dlg.pdf_show_page_numbers = !dlg.pdf_show_page_numbers;
                                        c.notify();
                                    }
                                }),
                            ))
                            .child(check_item(
                                "export-pdf-strict-fonts",
                                "严格字体模式（缺失所需字体资产时中止导出）".into(),
                                dialog.strict_fonts,
                                Box::new(|this, _, c| {
                                    if let Some(ref mut dlg) = this.export_dialog {
                                        dlg.strict_fonts = !dlg.strict_fonts;
                                        c.notify();
                                    }
                                }),
                            )),
                    )
                    .into_any_element()
            }
            Format::PlainHtml | Format::Pandoc => div().into_any_element(),
        };

        Some(
            div()
                .id("export-modal-backdrop")
                .key_context("ExportModal")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::rgba(0x00000044))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, w, c| {
                        this.close_export_dialog(w, c);
                    }),
                )
                .child(
                    div()
                        .id("export-modal")
                        .w(px(520.))
                        .p_5()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .rounded_md()
                        .bg(bg)
                        .text_color(fg)
                        .border_1()
                        .border_color(border)
                        .shadow_lg()
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .child("导出选项"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(muted)
                                                .child(format!("当前主题：{}", theme.name)),
                                        ),
                                )
                                .child(format_tabs),
                        )
                        .child(div().w_full().h(px(1.)).bg(border))
                        .child(body_section)
                        .child(div().w_full().h(px(1.)).bg(border))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .child("仅本次导出生效，不修改偏好设置"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .id("export-modal-cancel")
                                                .px_3()
                                                .py(px(5.))
                                                .rounded(px(4.))
                                                .border_1()
                                                .border_color(border)
                                                .bg(surface_bg)
                                                .text_xs()
                                                .text_color(fg)
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                                .child("取消")
                                                .on_click(cx.listener(|this, _, w, c| {
                                                    this.close_export_dialog(w, c);
                                                })),
                                        )
                                        .child(
                                            div()
                                                .id("export-modal-confirm")
                                                .px_4()
                                                .py(px(5.))
                                                .rounded(px(4.))
                                                .bg(accent)
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(accent_fg)
                                                .cursor_pointer()
                                                .child("导出…")
                                                .on_click(cx.listener(|this, _, w, c| {
                                                    if let Some(dlg) = this.export_dialog.take() {
                                                        let fmt = dlg.format;
                                                        let opts = dlg.to_run_options();
                                                        this.last_export = Some(LastExport {
                                                            format: fmt,
                                                            options: opts.clone(),
                                                        });
                                                        this.editor
                                                            .read(c)
                                                            .focus_handle(c)
                                                            .focus(w, c);
                                                        this.export_to_with_overrides(
                                                            fmt, opts, w, c,
                                                        );
                                                    }
                                                })),
                                        ),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn export_to(&mut self, format: Format, w: &mut Window, cx: &mut Context<Self>) {
        self.export_to_with_overrides(format, ExportRunOptions::default(), w, cx);
    }

    #[cfg(feature = "native-smoke")]
    pub(super) fn export_dialog_confirm_to_path(
        &mut self,
        path: PathBuf,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dlg) = self.export_dialog.take() else {
            return false;
        };
        let fmt = dlg.format;
        let opts = dlg.to_run_options();
        self.last_export = Some(LastExport {
            format: fmt,
            options: opts.clone(),
        });
        self.editor.read(cx).focus_handle(cx).focus(w, cx);
        self.start_export_to_path(fmt, opts, path, false, w, cx)
    }

    pub(super) fn export_to_with_overrides(
        &mut self,
        format: Format,
        options: ExportRunOptions,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        let answer = cx.prompt_for_new_path(&folder, Some(&suggestion));
        let frozen_plan = self.prepare_frozen_export_plan(format, &options, snap, document, cx);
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
            let _ = cx.update(|w, cx| {
                view.update(cx, |this, cx| {
                    this.busy = false;
                    this.launch_frozen_export_plan(frozen_plan, path, true, w, cx);
                })
            });
        })
        .detach();
        cx.notify();
    }

    #[cfg(feature = "native-smoke")]
    fn start_export_to_path(
        &mut self,
        format: Format,
        options: ExportRunOptions,
        path: PathBuf,
        allow_reveal: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.busy || self.export_cancel.is_some() {
            return false;
        }
        let snap = self.editor.read(cx).document.snapshot();
        if snap.is_large() || snap.len() > 32 * 1024 * 1024 {
            self.status = "导出仅支持不超过 32 MiB 的内存文档".into();
            cx.notify();
            return false;
        }
        let document = self.file.path().map(PathBuf::from);
        let plan = self.prepare_frozen_export_plan(format, &options, snap, document, cx);
        self.launch_frozen_export_plan(plan, path, allow_reveal, w, cx);
        true
    }

    fn prepare_frozen_export_plan(
        &self,
        format: Format,
        options: &ExportRunOptions,
        snap: papyrus_core::Snapshot,
        document: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> FrozenExportPlan {
        let dialect = self.settings.dialect.clone();
        let export_settings =
            apply_run_options_to_export_settings(&self.settings.export, format, options);
        let export_format = format.to_export_format();
        let presentation = ExportPresentation::resolve(
            export_format,
            &options.overrides,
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
        FrozenExportPlan {
            format,
            export_format,
            snap,
            document,
            dialect,
            export_settings,
            presentation,
            frozen_resolved_theme,
            font_catalog,
            exe_dir,
        }
    }

    fn launch_frozen_export_plan(
        &mut self,
        plan: FrozenExportPlan,
        path: PathBuf,
        allow_reveal: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let FrozenExportPlan {
            format,
            export_format,
            snap,
            document,
            dialect,
            export_settings,
            presentation,
            frozen_resolved_theme,
            font_catalog,
            exe_dir,
        } = plan;
        let cancel = Arc::new(AtomicBool::new(false));
        let done_pages = Arc::new(AtomicUsize::new(0));
        let total_pages = Arc::new(AtomicUsize::new(0));
        let format_label = format.label_for_path(&path);
        self.export_cancel = Some(cancel.clone());
        self.status = format!("正在导出 {format_label}…");
        cx.notify();
        cx.spawn_in(w, async move |view, cx| {
            let version = snap.version();
            let content_id = snap.content_id();
            let worker_cancel = cancel.clone();
            let worker_done = done_pages.clone();
            let worker_total = total_pages.clone();
            let export_path = path.clone();
            let open_location = allow_reveal && export_settings.open_export_location;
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
                let required_fonts = required_font_ids_for_export(
                    export_format,
                    &presentation,
                    &frozen_resolved_theme,
                );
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
                            severity: ExportDiagnosticSeverity::Warning,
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
                let frozen_theme = freeze_theme_snapshot(
                    &frozen_resolved_theme,
                    &frozen_fonts,
                    apply_paper_pattern,
                );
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
                let mut had_font_fallback = !export_ctx.fonts.missing_asset_ids.is_empty();
                let mut html_mode_label = None;
                match format {
                    Format::Html | Format::PlainHtml => {
                        let report = papyrus_media::export::export_html_to_path(
                            &export_ctx,
                            &path,
                            &worker_cancel,
                        )?;
                        if report.diagnostics.iter().any(|d| {
                            d.severity == ExportDiagnosticSeverity::Warning
                                && d.code.contains("font")
                        }) {
                            had_font_fallback = true;
                        }
                        if format == Format::Html {
                            html_mode_label = Some(match report.delivery {
                                HtmlDelivery::Directory => "离线目录",
                                HtmlDelivery::SingleFile if report.embed_full_cjk => {
                                    "完整离线字体单文件"
                                }
                                HtmlDelivery::SingleFile => "轻量单文件",
                            });
                        }
                    }
                    Format::Pdf => {
                        let report = papyrus_media::pdf::export_with_context_report_cancellable(
                            &export_ctx,
                            &path,
                            &worker_cancel,
                            |done, total| {
                                worker_done.store(done, Ordering::Release);
                                worker_total.store(total, Ordering::Release);
                            },
                        )?;
                        if report.diagnostics.iter().any(|d| {
                            d.severity == ExportDiagnosticSeverity::Warning
                                && (d.code.contains("font") || d.code.contains("glyph"))
                        }) {
                            had_font_fallback = true;
                        }
                    }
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
                Ok::<ExportOutcome, io::Error>(ExportOutcome {
                    had_font_fallback,
                    html_mode_label,
                })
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
                        Ok(outcome) => {
                            if open_location {
                                let _ =
                                    papyrus_platform::trash::reveal_in_file_manager(&export_path);
                            }
                            let fallback_suffix = if outcome.had_font_fallback {
                                "；缺失字体已安全回退"
                            } else {
                                ""
                            };
                            if let Some(mode_label) = outcome.html_mode_label {
                                format!(
                                    "已导出 {format_label}（{mode_label} · 文档版本 {version}{fallback_suffix}）"
                                )
                            } else {
                                format!(
                                    "已导出 {format_label}（文档版本 {version}{fallback_suffix}）"
                                )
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
    }
}

struct FrozenExportPlan {
    format: Format,
    export_format: ExportFormat,
    snap: papyrus_core::Snapshot,
    document: Option<PathBuf>,
    dialect: papyrus_config::DialectOptions,
    export_settings: ExportSettings,
    presentation: ExportPresentation,
    frozen_resolved_theme: Arc<ResolvedTheme>,
    font_catalog: Arc<papyrus_media::font_assets::Catalog>,
    exe_dir: Option<PathBuf>,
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
        ExportFormat::Html => match presentation.style {
            ExportStyleMode::ExistingPreset { .. } => Vec::new(),
            ExportStyleMode::FollowDocument | ExportStyleMode::PrintLight => {
                match presentation.html_delivery {
                    HtmlDelivery::Directory => theme
                        .roles
                        .embedded()
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                    HtmlDelivery::SingleFile if presentation.embed_full_cjk => theme
                        .roles
                        .embedded()
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                    HtmlDelivery::SingleFile => theme
                        .roles
                        .embedded()
                        .into_iter()
                        .filter(|id| *id != "wenkai.regular")
                        .map(str::to_owned)
                        .collect(),
                }
            }
        },
        ExportFormat::Pdf => match presentation.style {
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

#[cfg(test)]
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
    fn export_dialog_state_initializes_per_format_with_full_cjk_default_off() {
        // Even if saved setting was turned on, the per-export dialog must never auto-check it.
        let saved = ExportSettings {
            html_embed_full_cjk: true,
            html_delivery: HtmlDeliveryMode::SingleFile,
            html_include_sidebar: true,
            pdf_paper: "Letter".into(),
            pdf_paper_pattern: true,
            pdf_show_page_numbers: false,
            strict_fonts: true,
            ..Default::default()
        };

        let html_dlg = ExportDialogState::for_format(Format::Html, &saved);
        assert_eq!(html_dlg.format, Format::Html);
        assert!(!html_dlg.embed_full_cjk);
        assert!(html_dlg.shows_full_cjk_option());
        assert_eq!(html_dlg.html_delivery, HtmlDelivery::SingleFile);
        assert!(html_dlg.include_sidebar);
        assert!(html_dlg.strict_fonts);

        let pdf_dlg = ExportDialogState::for_format(Format::Pdf, &saved);
        assert_eq!(pdf_dlg.format, Format::Pdf);
        assert!(!pdf_dlg.embed_full_cjk);
        assert!(!pdf_dlg.shows_full_cjk_option());
        assert!(pdf_dlg.paper_pattern);
        assert_eq!(pdf_dlg.pdf_paper, "Letter");
        assert!(!pdf_dlg.pdf_show_page_numbers);
        assert!(pdf_dlg.strict_fonts);
    }

    #[test]
    fn export_dialog_clears_embed_full_cjk_on_format_delivery_and_preset_switches() {
        let saved = ExportSettings::default();
        let mut dlg = ExportDialogState::for_format(Format::Html, &saved);
        assert!(!dlg.embed_full_cjk);

        // Switching format Html -> Pdf -> Html clears embed_full_cjk.
        dlg.embed_full_cjk = true;
        dlg.set_format(Format::Pdf, &saved);
        assert!(!dlg.embed_full_cjk);
        assert!(!dlg.shows_full_cjk_option());
        dlg.set_format(Format::Html, &saved);
        assert!(!dlg.embed_full_cjk);
        assert!(dlg.shows_full_cjk_option());

        // Switching delivery SingleFile -> Directory -> SingleFile clears embed_full_cjk.
        dlg.embed_full_cjk = true;
        dlg.set_html_delivery(HtmlDelivery::Directory);
        assert!(!dlg.embed_full_cjk);
        assert!(!dlg.shows_full_cjk_option());
        dlg.set_html_delivery(HtmlDelivery::SingleFile);
        assert!(!dlg.embed_full_cjk);
        assert!(dlg.shows_full_cjk_option());

        // Switching style to ExistingPreset clears embed_full_cjk and hides the option.
        dlg.embed_full_cjk = true;
        dlg.set_style(Some(ExportStyleMode::ExistingPreset {
            preset: "papyrus-html".into(),
        }));
        assert!(!dlg.embed_full_cjk);
        assert!(!dlg.shows_full_cjk_option());
    }

    #[test]
    fn export_dialog_overrides_saved_preferences_without_mutating_settings() {
        let saved = ExportSettings {
            html_style: ExportStyleSetting::PrintLight,
            html_delivery: HtmlDeliveryMode::Directory,
            html_include_sidebar: false,
            strict_fonts: false,
            pdf_style: ExportStyleSetting::PrintLight,
            pdf_paper: "A4".into(),
            pdf_paper_pattern: false,
            pdf_show_page_numbers: true,
            ..Default::default()
        };
        let saved_snapshot = saved.clone();

        // HTML dialog overrides saved prefs cleanly.
        let mut html_dlg = ExportDialogState::for_format(Format::Html, &saved);
        html_dlg.set_style(None); // Override PrintLight back to ThemeDefault (Vellum -> FollowDocument)
        html_dlg.set_html_delivery(HtmlDelivery::SingleFile);
        html_dlg.embed_full_cjk = true;
        html_dlg.include_sidebar = true;
        html_dlg.strict_fonts = true;

        let html_run = html_dlg.to_run_options();
        let html_effective = apply_run_options_to_export_settings(&saved, Format::Html, &html_run);
        let html_pres = ExportPresentation::resolve(
            ExportFormat::Html,
            &html_run.overrides,
            &html_effective,
            "Vellum",
        );
        assert_eq!(html_pres.style, ExportStyleMode::FollowDocument);
        assert_eq!(html_pres.html_delivery, HtmlDelivery::SingleFile);
        assert!(html_pres.embed_full_cjk);
        assert!(html_pres.strict_fonts);
        assert!(html_effective.html_include_sidebar);

        // PDF dialog overrides saved prefs cleanly.
        let mut pdf_dlg = ExportDialogState::for_format(Format::Pdf, &saved);
        pdf_dlg.set_style(Some(ExportStyleMode::FollowDocument));
        pdf_dlg.paper_pattern = true;
        pdf_dlg.pdf_paper = "Letter".into();
        pdf_dlg.pdf_show_page_numbers = false;
        pdf_dlg.strict_fonts = true;

        let pdf_run = pdf_dlg.to_run_options();
        let pdf_effective = apply_run_options_to_export_settings(&saved, Format::Pdf, &pdf_run);
        let pdf_pres = ExportPresentation::resolve(
            ExportFormat::Pdf,
            &pdf_run.overrides,
            &pdf_effective,
            "Vellum",
        );
        assert_eq!(pdf_pres.style, ExportStyleMode::FollowDocument);
        assert!(pdf_pres.paper_pattern);
        assert!(pdf_pres.strict_fonts);
        assert_eq!(pdf_effective.pdf_paper, "Letter");
        assert!(!pdf_effective.pdf_show_page_numbers);

        // Saved preferences remain completely untouched.
        assert_eq!(saved, saved_snapshot);
    }

    #[test]
    fn required_font_ids_omits_wenkai_in_lightweight_single_file_only() {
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
        let vellum = catalog.choose("Vellum", papyrus_theme::Preference::default());
        let saved = ExportSettings::default();

        // Lightweight Single-File HTML: omits wenkai.regular, keeps JetBrains Mono faces.
        let light_pres = ExportPresentation::resolve(
            ExportFormat::Html,
            &ExportOverrides {
                html_delivery: Some(HtmlDelivery::SingleFile),
                embed_full_cjk: Some(false),
                ..Default::default()
            },
            &saved,
            &vellum.id,
        );
        let light_ids = required_font_ids_for_export(ExportFormat::Html, &light_pres, &vellum);
        assert!(!light_ids.iter().any(|id| id == "wenkai.regular"));
        assert!(light_ids.iter().any(|id| id == "jb.regular"));
        assert!(light_ids.iter().any(|id| id == "jb.italic"));
        assert!(light_ids.iter().any(|id| id == "jb.bold"));

        // Offline Directory HTML: includes wenkai.regular and all JetBrains Mono faces.
        let dir_pres = ExportPresentation::resolve(
            ExportFormat::Html,
            &ExportOverrides {
                html_delivery: Some(HtmlDelivery::Directory),
                embed_full_cjk: Some(false),
                ..Default::default()
            },
            &saved,
            &vellum.id,
        );
        let dir_ids = required_font_ids_for_export(ExportFormat::Html, &dir_pres, &vellum);
        assert!(dir_ids.iter().any(|id| id == "wenkai.regular"));
        assert!(dir_ids.iter().any(|id| id == "jb.regular"));
        assert!(dir_ids.iter().any(|id| id == "jb.italic"));
        assert!(dir_ids.iter().any(|id| id == "jb.bold"));

        // Full CJK Single-File HTML: includes wenkai.regular and all JetBrains Mono faces.
        let full_pres = ExportPresentation::resolve(
            ExportFormat::Html,
            &ExportOverrides {
                html_delivery: Some(HtmlDelivery::SingleFile),
                embed_full_cjk: Some(true),
                ..Default::default()
            },
            &saved,
            &vellum.id,
        );
        let full_ids = required_font_ids_for_export(ExportFormat::Html, &full_pres, &vellum);
        assert!(full_ids.iter().any(|id| id == "wenkai.regular"));
        assert_eq!(full_ids.len(), dir_ids.len());

        // Legacy preset / PlainHtml / Pandoc: zero font I/O.
        let legacy_pres = ExportPresentation::resolve(
            ExportFormat::Html,
            &ExportOverrides {
                style: Some(ExportStyleMode::ExistingPreset {
                    preset: "papyrus-html".into(),
                }),
                ..Default::default()
            },
            &saved,
            &vellum.id,
        );
        assert!(required_font_ids_for_export(ExportFormat::Html, &legacy_pres, &vellum).is_empty());
        assert!(
            required_font_ids_for_export(ExportFormat::PlainHtml, &light_pres, &vellum).is_empty()
        );
        assert!(
            required_font_ids_for_export(ExportFormat::Pandoc, &light_pres, &vellum).is_empty()
        );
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
