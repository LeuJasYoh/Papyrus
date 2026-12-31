use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use super::images::{
    ResolvedImage, base64_encode, encode_flattened_png_on, image_size, resolve_image_with_context,
    resolve_rich_with_context,
};
use super::native::{
    LineSegment, PdfOp, PdfVectorGraphic, TextAnchor, diagram_scene_to_vector_graphic,
    math_scene_to_vector_graphic, parse_hex_rgb,
};
use super::parse::{Block, Inline, Script, Style};
use super::table::layout_table;
use super::text::{
    FontSpec, FormulaImage, Line, Measurer, Piece, escape_xml, tokenize, wrap_code_pieces,
    wrap_pieces,
};
use super::theme::PdfTheme;
use super::{
    BASELINE_FACTOR, CELL_PAD, CODE_LH, CODE_PAD, LIST_INDENT, MAX_IMAGES, MAX_PAGE_ELEMENTS,
    MAX_PAGES, PageSize, QUOTE_INDENT, TABLE_LH, invalid_input,
};
use crate::render_snapshot::OffscreenContext;

/// Horizontal flow context for a block container.
#[derive(Clone)]
pub(super) struct Flow {
    pub(super) x: f32,
    pub(super) width: f32,
    pub(super) color: String,
    /// Optional vertical accent bar drawn at this x for every line (quotes & alerts).
    pub(super) bar_x: Option<f32>,
    pub(super) bar_color: String,
    /// Optional subtle background band drawn behind every line (alerts).
    pub(super) bg_fill: Option<(f32, f32, String)>,
    /// Font scale multiplier (e.g. `0.86` for footnote definitions).
    pub(super) font_scale: f32,
}

pub(super) struct LayoutCtx<'a> {
    pub(super) measurer: &'a mut Measurer,
    pub(super) doc_dir: Option<PathBuf>,
    pub(super) images: usize,
    pub(super) offscreen: Option<OffscreenContext>,
    pub(super) build_svg_body: bool,
    pub(super) native_vector_math: usize,
    pub(super) native_vector_diagrams: usize,
}

enum PreparedBlockMedia {
    Raster(ResolvedImage),
    Vector {
        graphic: Arc<PdfVectorGraphic>,
        natural_w_pt: f32,
        natural_h_pt: f32,
        svg_fallback: Option<String>,
    },
    DisplayMathTags {
        rgba: image::RgbaImage,
        tags: Vec<(String, f32)>,
    },
}

/// Accumulates SVG bodies and native vector `PdfOp`s per page while tracking the vertical cursor.
pub(super) struct Paginator {
    page_size: PageSize,
    theme: PdfTheme,
    pages: Vec<String>,
    body: String,
    op_pages: Vec<Vec<PdfOp>>,
    ops: Vec<PdfOp>,
    pub(super) y: f32,
    elements: usize,
}

impl Paginator {
    pub(super) fn new(page_size: PageSize, theme: PdfTheme) -> Self {
        let margin_top = theme.margin_top;
        Self {
            page_size,
            theme,
            pages: Vec::new(),
            body: String::new(),
            op_pages: Vec::new(),
            ops: Vec::new(),
            y: margin_top,
            elements: 0,
        }
    }

    pub(super) fn theme(&self) -> &PdfTheme {
        &self.theme
    }

    pub(super) fn content_top(&self) -> f32 {
        self.theme.margin_top
    }

    pub(super) fn content_bottom(&self) -> f32 {
        self.page_size.height - self.theme.margin_bottom
    }

    pub(super) fn content_height(&self) -> f32 {
        self.content_bottom() - self.content_top()
    }

    pub(super) fn new_page(&mut self) -> io::Result<()> {
        if self.pages.len() >= MAX_PAGES {
            return Err(invalid_input("page count exceeds the limit"));
        }
        self.pages.push(std::mem::take(&mut self.body));
        self.op_pages.push(std::mem::take(&mut self.ops));
        self.y = self.theme.margin_top;
        self.elements = 0;
        Ok(())
    }

    pub(super) fn ensure_space(&mut self, height: f32) -> io::Result<()> {
        if self.y + height > self.content_bottom() + 0.01 && self.y > self.content_top() + 0.01 {
            self.new_page()?;
        }
        Ok(())
    }

    pub(super) fn emit(&mut self, svg: String) -> io::Result<()> {
        self.elements += 1;
        if self.elements > MAX_PAGE_ELEMENTS {
            return Err(invalid_input("per-page element count exceeds the limit"));
        }
        self.body.push_str(&svg);
        Ok(())
    }

    pub(super) fn rect(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        fill: &str,
    ) -> io::Result<()> {
        self.ops.push(PdfOp::FillRect {
            x,
            y,
            width,
            height,
            rgb: parse_hex_rgb(fill),
        });
        self.emit(format!(
            "<rect x=\"{x:.2}\" y=\"{y:.2}\" width=\"{width:.2}\" height=\"{height:.2}\" fill=\"{fill}\"/>"
        ))
    }

    pub(super) fn stroke_rect_styled(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        stroke: &str,
        stroke_width: f32,
    ) -> io::Result<()> {
        self.ops.push(PdfOp::StrokeRect {
            x,
            y,
            width,
            height,
            rgb: parse_hex_rgb(stroke),
            stroke_width,
        });
        self.emit(format!(
            "<rect x=\"{x:.2}\" y=\"{y:.2}\" width=\"{width:.2}\" height=\"{height:.2}\" \
             fill=\"none\" stroke=\"{stroke}\" stroke-width=\"{stroke_width:.2}\"/>"
        ))
    }

    pub(super) fn line_styled(
        &mut self,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        stroke: &str,
        stroke_width: f32,
    ) -> io::Result<()> {
        self.ops.push(PdfOp::Line {
            x1,
            y1,
            x2,
            y2,
            rgb: parse_hex_rgb(stroke),
            stroke_width,
        });
        self.emit(format!(
            "<line x1=\"{x1:.2}\" y1=\"{y1:.2}\" x2=\"{x2:.2}\" y2=\"{y2:.2}\" \
             stroke=\"{stroke}\" stroke-width=\"{stroke_width:.2}\"/>"
        ))
    }

    pub(super) fn image_png(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        png_base64: &str,
        png_bytes: Arc<Vec<u8>>,
    ) -> io::Result<()> {
        self.ops.push(PdfOp::Image {
            x,
            y,
            width,
            height,
            png_bytes,
        });
        self.emit(format!(
            "<image x=\"{x:.2}\" y=\"{y:.2}\" width=\"{width:.2}\" height=\"{height:.2}\" \
             preserveAspectRatio=\"none\" href=\"data:image/png;base64,{png_base64}\"/>"
        ))
    }

    pub(super) fn vector_graphic(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        graphic: Arc<PdfVectorGraphic>,
        svg_fallback_png_base64: Option<&str>,
    ) -> io::Result<()> {
        self.ops.push(PdfOp::VectorGraphic {
            x,
            y,
            width,
            height,
            graphic,
        });
        if let Some(png_base64) = svg_fallback_png_base64 {
            self.emit(format!(
                "<image x=\"{x:.2}\" y=\"{y:.2}\" width=\"{width:.2}\" height=\"{height:.2}\" \
                 preserveAspectRatio=\"none\" href=\"data:image/png;base64,{png_base64}\"/>"
            ))
        } else {
            Ok(())
        }
    }

    pub(super) fn anchored_text(
        &mut self,
        x: f32,
        baseline: f32,
        anchor: TextAnchor,
        font: FontSpec,
        color: &str,
        text: &str,
    ) -> io::Result<()> {
        self.ops.push(PdfOp::AnchoredText {
            x,
            baseline,
            anchor,
            font,
            rgb: parse_hex_rgb(color),
            text: text.to_owned(),
        });
        let anchor_attr = match anchor {
            TextAnchor::Middle => "middle",
            TextAnchor::End => "end",
        };
        self.emit(format!(
            "<text x=\"{x:.2}\" y=\"{baseline:.2}\" text-anchor=\"{anchor_attr}\" \
             font-family=\"{}\" font-size=\"{:.2}\" fill=\"{color}\">{}</text>",
            font.families(),
            font.size,
            escape_xml(text),
        ))
    }

    pub(super) fn text_line(
        &mut self,
        line: &Line,
        x: f32,
        baseline: f32,
        base: FontSpec,
        color: &str,
    ) -> io::Result<()> {
        let mut svg = format!(
            "<text x=\"{x:.2}\" y=\"{baseline:.2}\" font-family=\"{}\" font-size=\"{:.2}\"{}{} \
             fill=\"{color}\" xml:space=\"preserve\">",
            base.families(),
            base.size,
            if base.bold {
                " font-weight=\"bold\""
            } else {
                ""
            },
            if base.italic {
                " font-style=\"italic\""
            } else {
                ""
            },
        );
        let mut i = 0;
        let mut images = String::new();
        let mut segments = Vec::new();
        let mut formulas = line.formulas.iter().peekable();
        while i < line.pieces.len() {
            if let Some((_, offset, img)) = formulas.next_if(|(index, _, _)| *index == i) {
                let left = x + offset;
                let top = if let Some(ref graphic) = img.vector
                    && let Some(base_off) = graphic.baseline_offset
                {
                    let sy = img.height / graphic.height.max(0.001);
                    baseline - base_off * sy
                } else {
                    baseline - base.size * 0.33 - img.height * 0.5
                };
                if !img.png.is_empty() {
                    images.push_str(&format!(
                        r#"<image x="{left:.2}" y="{top:.2}" width="{:.2}" height="{:.2}" href="data:image/png;base64,{}"/>"#,
                        img.width, img.height, img.png
                    ));
                }
                svg.push_str(&format!(
                    r#"<tspan x="{:.2}">&#x200B;</tspan>"#,
                    left + img.width
                ));
                if let Some(ref graphic) = img.vector {
                    segments.push(LineSegment::VectorFormula {
                        offset_x: *offset,
                        top_y: top,
                        width: img.width,
                        height: img.height,
                        graphic: Arc::clone(graphic),
                    });
                } else {
                    segments.push(LineSegment::Formula {
                        offset_x: *offset,
                        top_y: top,
                        width: img.width,
                        height: img.height,
                        png_bytes: Arc::clone(&img.png_bytes),
                    });
                }
                i += 1;
                continue;
            }

            let style = line.pieces[i].1;
            let mut j = i;
            let mut text = String::new();
            while j < line.pieces.len()
                && line.pieces[j].1 == style
                && formulas.peek().is_none_or(|(idx, _, _)| *idx != j)
            {
                text.push_str(&line.pieces[j].0);
                j += 1;
            }
            segments.push(LineSegment::Text {
                text: text.clone(),
                style,
            });
            let spec = base.with_style(style);
            let styled = spec.bold != base.bold
                || spec.italic != base.italic
                || spec.mono != base.mono
                || style.strike
                || style.underline
                || style.highlight
                || style.link
                || style.script.is_some()
                || style.color.is_some();
            if styled {
                svg.push_str("<tspan");
                if spec.bold != base.bold {
                    svg.push_str(if spec.bold {
                        " font-weight=\"bold\""
                    } else {
                        " font-weight=\"normal\""
                    });
                }
                if spec.italic != base.italic {
                    svg.push_str(if spec.italic {
                        " font-style=\"italic\""
                    } else {
                        " font-style=\"normal\""
                    });
                }
                if spec.mono != base.mono {
                    svg.push_str(&format!(" font-family=\"{}\"", spec.families()));
                }
                if let Some(script) = style.script {
                    let shift = match script {
                        Script::Sub => "sub",
                        Script::Super => "super",
                    };
                    svg.push_str(&format!(
                        " font-size=\"{:.2}\" baseline-shift=\"{shift}\"",
                        spec.size
                    ));
                }
                if style.strike && style.underline {
                    svg.push_str(" text-decoration=\"line-through underline\"");
                } else if style.strike {
                    svg.push_str(" text-decoration=\"line-through\"");
                } else if style.underline {
                    svg.push_str(" text-decoration=\"underline\"");
                }
                if let Some([r, g, b]) = style.color {
                    svg.push_str(&format!(" fill=\"#{r:02X}{g:02X}{b:02X}\""));
                } else if style.highlight {
                    let [r, g, b] = self.theme.highlight_fg_rgb;
                    svg.push_str(&format!(" fill=\"#{r:02X}{g:02X}{b:02X}\""));
                } else if style.link {
                    svg.push_str(&format!(" fill=\"{}\"", self.theme.accent_link));
                }
                svg.push('>');
            }
            svg.push_str(&escape_xml(&text));
            if styled {
                svg.push_str("</tspan>");
            }
            i = j;
        }
        svg.push_str("</text>");
        svg.push_str(&images);
        if !segments.is_empty() {
            self.ops.push(PdfOp::TextLine {
                x,
                baseline,
                base,
                rgb: parse_hex_rgb(color),
                bidi_rtl: line.bidi_rtl,
                segments,
            });
        }
        self.emit(svg)
    }

    pub(super) fn finish_with_ops(mut self) -> io::Result<(Vec<String>, Vec<Vec<PdfOp>>)> {
        if !self.body.is_empty() || self.pages.is_empty() {
            if self.pages.len() >= MAX_PAGES {
                return Err(invalid_input("page count exceeds the limit"));
            }
            self.pages.push(self.body);
            self.op_pages.push(self.ops);
        }
        if self.theme.show_page_numbers && self.pages.len() > 1 {
            let total = self.pages.len();
            let cx = self.page_size.width * 0.5;
            let footer_y = self.page_size.height - (self.theme.margin_bottom * 0.45).max(20.0);
            let font = FontSpec {
                size: 8.5,
                bold: false,
                italic: false,
                mono: false,
                serif: self.theme.serif_body,
            };
            let rgb = parse_hex_rgb(&self.theme.footer_color);
            for (idx, (page, ops)) in self.pages.iter_mut().zip(&mut self.op_pages).enumerate() {
                let label = format!("{} / {}", idx + 1, total);
                page.push_str(&format!(
                    "<text x=\"{cx:.2}\" y=\"{footer_y:.2}\" text-anchor=\"middle\" \
                     font-family=\"{}\" font-size=\"{:.2}\" fill=\"{}\">{label}</text>",
                    font.families(),
                    font.size,
                    self.theme.footer_color,
                ));
                ops.push(PdfOp::AnchoredText {
                    x: cx,
                    baseline: footer_y,
                    anchor: TextAnchor::Middle,
                    font,
                    rgb,
                    text: label,
                });
            }
        }
        Ok((self.pages, self.op_pages))
    }
}

/// Draw one wrapped text line, advancing the cursor by `line_height`.
fn draw_line(
    paginator: &mut Paginator,
    flow: &Flow,
    line: &Line,
    base: FontSpec,
    line_height: f32,
) -> io::Result<()> {
    draw_line_aligned(paginator, flow, line, base, line_height, false)
}

fn draw_line_aligned(
    paginator: &mut Paginator,
    flow: &Flow,
    line: &Line,
    base: FontSpec,
    line_height: f32,
    centered: bool,
) -> io::Result<()> {
    let extra = line
        .formulas
        .iter()
        .map(|(_, _, img)| (img.height + 4. - line_height).max(0.))
        .fold(0.0f32, f32::max);
    let line_height = line_height + extra;
    paginator.ensure_space(line_height)?;
    if let Some((bg_x, bg_w, ref bg_color)) = flow.bg_fill {
        paginator.rect(bg_x, paginator.y, bg_w, line_height, bg_color)?;
    }
    if let Some(bar_x) = flow.bar_x {
        paginator.rect(bar_x, paginator.y, 2.8, line_height, &flow.bar_color)?;
    }
    let baseline = paginator.y + base.size * BASELINE_FACTOR + extra * 0.5;
    let draw_x = if centered {
        flow.x + ((flow.width - line.width) * 0.5).max(0.0)
    } else {
        flow.x
    };
    paginator.text_line(line, draw_x, baseline, base, &flow.color)?;
    paginator.y += line_height;
    Ok(())
}

fn draw_container_spacer(paginator: &mut Paginator, flow: &Flow, height: f32) -> io::Result<()> {
    if height <= 0.01 {
        return Ok(());
    }
    if paginator.y + height <= paginator.content_bottom() + 0.01 {
        if let Some((bg_x, bg_w, ref bg_color)) = flow.bg_fill {
            paginator.rect(bg_x, paginator.y, bg_w, height, bg_color)?;
        }
        if let Some(bar_x) = flow.bar_x {
            paginator.rect(bar_x, paginator.y, 2.8, height, &flow.bar_color)?;
        }
    }
    paginator.y += height;
    Ok(())
}

fn fit_pt_box(max_w: f32, max_h: f32, natural_w: f32, natural_h: f32) -> (f32, f32) {
    let nw = natural_w.max(1.0);
    let nh = natural_h.max(1.0);
    let scale = (max_w / nw).min(max_h / nh).min(1.0);
    ((nw * scale).max(1.0), (nh * scale).max(1.0))
}

fn context_math_font_args(
    ctx: &LayoutCtx<'_>,
) -> (Arc<resvg::usvg::fontdb::Database>, Vec<String>, u16) {
    if let Some(ref off) = ctx.offscreen {
        let mut families = Vec::with_capacity(1 + off.language_fallbacks.len());
        if !off.default_font_family.trim().is_empty() {
            families.push(off.default_font_family.clone());
        }
        for fb in &off.language_fallbacks {
            if !fb.trim().is_empty() && !families.iter().any(|f| f == fb) {
                families.push(fb.clone());
            }
        }
        (off.fontdb.clone(), families, off.render_style.font.weight)
    } else {
        (
            ctx.measurer.options().fontdb.clone(),
            vec!["Microsoft YaHei".to_owned()],
            400,
        )
    }
}

fn prepare_block_rich(
    ctx: &mut LayoutCtx<'_>,
    theme: &PdfTheme,
    kind: crate::rich::Kind,
    src: &str,
    font_scale: f32,
) -> io::Result<Option<PreparedBlockMedia>> {
    if ctx.images >= MAX_IMAGES {
        return Ok(None);
    }
    match kind {
        crate::rich::Kind::Display => {
            let split = if let Some(ref off) = ctx.offscreen {
                crate::rich::render_display_math_with_split_tags_with_context(src, off)
            } else {
                crate::rich::render_display_math_with_split_tags(src, [25; 3])
            };
            if let Some((rgba, tags)) = split {
                return Ok(Some(PreparedBlockMedia::DisplayMathTags { rgba, tags }));
            }
            let (fontdb, families, weight) = context_math_font_args(ctx);
            let math_pt = (theme.body_size * font_scale * 1.15).clamp(9.5, 22.0);
            if let Some(graphic) = math_scene_to_vector_graphic(
                src,
                true,
                math_pt,
                theme.math_default_ink,
                fontdb,
                &families,
                weight,
            ) {
                let svg_fallback = if ctx.build_svg_body {
                    resolve_rich_with_context(
                        ctx.images,
                        kind,
                        src,
                        ctx.offscreen.as_ref(),
                        theme.paper_bg_rgb,
                    )?
                    .and_then(|res| match res {
                        ResolvedImage::Loaded { png_base64, .. } => Some(png_base64),
                        ResolvedImage::Placeholder => None,
                    })
                } else {
                    None
                };
                ctx.native_vector_math += 1;
                let natural_w_pt = graphic.width;
                let natural_h_pt = graphic.height;
                return Ok(Some(PreparedBlockMedia::Vector {
                    graphic: Arc::new(graphic),
                    natural_w_pt,
                    natural_h_pt,
                    svg_fallback,
                }));
            }
            Ok(resolve_rich_with_context(
                ctx.images,
                kind,
                src,
                ctx.offscreen.as_ref(),
                theme.paper_bg_rgb,
            )?
            .map(PreparedBlockMedia::Raster))
        }
        crate::rich::Kind::Mermaid => {
            let style = ctx
                .offscreen
                .as_ref()
                .map(|o| o.render_style.clone())
                .unwrap_or_else(|| crate::render_style::RenderStyle::fallback(theme.is_dark));
            if let Some(graphic) = diagram_scene_to_vector_graphic(src, &style) {
                let svg_fallback = if ctx.build_svg_body {
                    resolve_rich_with_context(
                        ctx.images,
                        kind,
                        src,
                        ctx.offscreen.as_ref(),
                        theme.paper_bg_rgb,
                    )?
                    .and_then(|res| match res {
                        ResolvedImage::Loaded { png_base64, .. } => Some(png_base64),
                        ResolvedImage::Placeholder => None,
                    })
                } else {
                    None
                };
                ctx.native_vector_diagrams += 1;
                // Native `papyrus-diagram` scene units are CSS px -> convert 96px to 72pt.
                let natural_w_pt = graphic.width * 0.75;
                let natural_h_pt = graphic.height * 0.75;
                return Ok(Some(PreparedBlockMedia::Vector {
                    graphic: Arc::new(graphic),
                    natural_w_pt,
                    natural_h_pt,
                    svg_fallback,
                }));
            }
            Ok(resolve_rich_with_context(
                ctx.images,
                kind,
                src,
                ctx.offscreen.as_ref(),
                theme.paper_bg_rgb,
            )?
            .map(PreparedBlockMedia::Raster))
        }
        _ => Ok(resolve_rich_with_context(
            ctx.images,
            kind,
            src,
            ctx.offscreen.as_ref(),
            theme.paper_bg_rgb,
        )?
        .map(PreparedBlockMedia::Raster)),
    }
}

pub(super) fn layout_blocks(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: &Flow,
    blocks: &[Block],
) -> io::Result<()> {
    let theme = paginator.theme().clone();
    let body_lh = theme.body_lh * flow.font_scale;
    // Keep at most one prepared standalone media item for the next paragraph.
    let mut pending: Option<PreparedBlockMedia> = None;
    for (index, block) in blocks.iter().enumerate() {
        match block {
            Block::MetaHeader { title, meta_line } => {
                if let Some(title_text) = title {
                    let size = theme.heading_sizes[0];
                    let base = FontSpec {
                        size,
                        bold: true,
                        italic: false,
                        mono: false,
                        serif: theme.serif_body,
                    };
                    let lh = size * 1.35;
                    let inlines = [Inline::Text {
                        text: title_text.clone(),
                        style: Style::default(),
                    }];
                    let lines = wrap_pieces(&tokenize(&inlines), base, flow.width, ctx.measurer)?;
                    let heading_flow = Flow {
                        color: theme.heading_color.clone(),
                        ..flow.clone()
                    };
                    for line in &lines {
                        draw_line_aligned(
                            paginator,
                            &heading_flow,
                            line,
                            base,
                            lh,
                            theme.h1_centered && flow.bar_x.is_none(),
                        )?;
                    }
                    paginator.y += 4.0;
                }
                if let Some(meta) = meta_line {
                    let size = (theme.body_size * 0.88).max(8.5);
                    let base = FontSpec {
                        size,
                        bold: false,
                        italic: false,
                        mono: false,
                        serif: theme.serif_body,
                    };
                    let lh = size * 1.5;
                    let inlines = [Inline::Text {
                        text: meta.clone(),
                        style: Style::default(),
                    }];
                    let lines = wrap_pieces(&tokenize(&inlines), base, flow.width, ctx.measurer)?;
                    let meta_flow = Flow {
                        color: theme.muted_color.clone(),
                        ..flow.clone()
                    };
                    for line in &lines {
                        draw_line(paginator, &meta_flow, line, base, lh)?;
                    }
                    paginator.y += 6.0;
                }
            }
            Block::Heading { level, inlines } => {
                let size = theme.heading_sizes[usize::from(level.saturating_sub(1)).min(5)]
                    * flow.font_scale;
                let base = FontSpec {
                    size,
                    bold: true,
                    italic: false,
                    mono: false,
                    serif: theme.serif_body,
                };
                let line_height = size * 1.35;
                if paginator.y > paginator.content_top() + 0.01 {
                    paginator.y += match *level {
                        1 => 18.0,
                        2 => 16.0,
                        3 => 12.0,
                        _ => 9.0,
                    };
                }
                // Images inside headings degrade to their alt text.
                let inlines: Vec<Inline> = inlines
                    .iter()
                    .map(|inline| match inline {
                        Inline::Image { alt, .. } => Inline::Text {
                            text: format!("[{alt}]"),
                            style: Style::default(),
                        },
                        other => other.clone(),
                    })
                    .collect();
                let heading_pieces = tokenize_with_inline_math(
                    &inlines,
                    ctx,
                    &theme,
                    base,
                    flow.width,
                    line_height * 1.4,
                )?;
                let lines = wrap_pieces(&heading_pieces, base, flow.width, ctx.measurer)?;
                let after_gap = match *level {
                    1 => 9.0,
                    2 => 7.5,
                    _ => 5.5,
                };
                let reserve = match blocks.get(index + 1) {
                    Some(Block::Paragraph(items)) => {
                        pending = match items.as_slice() {
                            [Inline::Rich(kind, src)]
                                if !matches!(
                                    *kind,
                                    crate::rich::Kind::Inline | crate::rich::Kind::InlineSvg
                                ) =>
                            {
                                prepare_block_rich(ctx, &theme, *kind, src, flow.font_scale)?
                            }
                            [Inline::Image { dest, .. }] => {
                                Some(PreparedBlockMedia::Raster(resolve_image_with_context(
                                    ctx.doc_dir.as_deref(),
                                    dest,
                                    ctx.offscreen.as_ref(),
                                    theme.paper_bg_rgb,
                                )?))
                            }
                            _ => None,
                        };
                        after_gap
                            + match &pending {
                                Some(PreparedBlockMedia::Raster(ResolvedImage::Loaded {
                                    width,
                                    height,
                                    ..
                                })) => {
                                    image_size(
                                        flow.width,
                                        paginator.content_height(),
                                        *width,
                                        *height,
                                    )
                                    .1
                                }
                                Some(PreparedBlockMedia::Vector {
                                    natural_w_pt,
                                    natural_h_pt,
                                    ..
                                }) => {
                                    fit_pt_box(
                                        flow.width,
                                        paginator.content_height(),
                                        *natural_w_pt,
                                        *natural_h_pt,
                                    )
                                    .1
                                }
                                Some(PreparedBlockMedia::DisplayMathTags { rgba, .. }) => {
                                    let scale = crate::rich::Kind::Display.export_scale();
                                    let sw = (rgba.width() as f32 * scale).ceil().max(1.0) as u32;
                                    let sh = (rgba.height() as f32 * scale).ceil().max(1.0) as u32;
                                    image_size(flow.width, paginator.content_height(), sw, sh).1
                                }
                                _ => body_lh * 2.0,
                            }
                    }
                    Some(Block::Table { .. }) => after_gap + TABLE_LH * 2.5 + CELL_PAD * 4.0 + 4.0,
                    Some(Block::Code { .. }) => after_gap + CODE_PAD * 2.0 + CODE_LH * 2.0 + 6.0,
                    Some(Block::Heading {
                        level: next_level, ..
                    }) => {
                        let next_sz =
                            theme.heading_sizes[usize::from(next_level.saturating_sub(1)).min(5)];
                        after_gap + 12.0 + next_sz * 1.35 + 6.0 + body_lh
                    }
                    Some(_) => after_gap + body_lh * 1.5,
                    None => 0.0,
                };
                let needed = lines.len() as f32 * line_height + reserve;
                if needed <= paginator.content_height() {
                    paginator.ensure_space(needed)?;
                }
                let heading_flow = Flow {
                    color: theme.heading_color.clone(),
                    ..flow.clone()
                };
                let center_h1 = *level == 1 && theme.h1_centered && flow.bar_x.is_none();
                for line in &lines {
                    draw_line_aligned(
                        paginator,
                        &heading_flow,
                        line,
                        base,
                        line_height,
                        center_h1,
                    )?;
                }
                // Subtle typographic hairline below H1 and H2 (when enabled by theme and top-level).
                if *level <= 2 && flow.bar_x.is_none() && theme.heading_underline_h1_h2 {
                    let rule_y = paginator.y + 2.5;
                    paginator.line_styled(
                        flow.x,
                        rule_y,
                        flow.x + flow.width,
                        rule_y,
                        &theme.heading_rule_color,
                        if *level == 1 { 0.85 } else { 0.5 },
                    )?;
                }
                paginator.y += after_gap;
            }
            Block::Paragraph(inlines) => {
                if let (Some(media), [item]) = (pending.take(), inlines.as_slice()) {
                    let (dest, alt) = match item {
                        Inline::Image { dest, alt } => (dest.as_str(), alt.as_str()),
                        Inline::Rich(_, src) => ("", src.as_str()),
                        _ => unreachable!("only standalone media are prepared ahead"),
                    };
                    place_prepared_media(paginator, ctx, flow, media, dest, alt)?;
                } else {
                    layout_paragraph(paginator, ctx, flow, inlines)?;
                }
                draw_container_spacer(paginator, flow, theme.para_gap * flow.font_scale)?;
            }
            Block::Code { lang, text } => {
                if paginator.y > paginator.content_top() + 0.01 {
                    paginator.y += 4.0;
                }
                let code_size = theme.code_size * flow.font_scale;
                let code_lh = theme.code_lh * flow.font_scale;
                let base = FontSpec {
                    size: code_size,
                    bold: false,
                    italic: false,
                    mono: true,
                    serif: false,
                };
                let inner_width = (flow.width - 2.0 * theme.code_pad_x).max(8.0);
                let hl_lang =
                    papyrus_typeset::highlight::Language::from_info(lang.as_deref().unwrap_or(""));
                let mut hl_state = papyrus_typeset::highlight::LineState::Normal;
                let mut rendered_lines: Vec<Option<Line>> = Vec::new();
                for raw_line in text.trim_end_matches('\n').split('\n') {
                    let source_line = expand_code_line(raw_line);
                    let pieces = if source_line.is_empty() {
                        Vec::new()
                    } else if hl_lang == papyrus_typeset::highlight::Language::Plain {
                        vec![Piece::Text {
                            text: source_line,
                            style: Style::default(),
                        }]
                    } else {
                        highlighted_code_pieces(hl_lang, &source_line, &mut hl_state, &theme)
                    };
                    let wrapped = wrap_code_pieces(&pieces, base, inner_width, ctx.measurer)?;
                    if wrapped.is_empty() {
                        rendered_lines.push(None);
                    } else {
                        rendered_lines.extend(wrapped.into_iter().map(Some));
                    }
                }
                // Keep short code blocks intact on one page; otherwise keep at least 2 lines before breaking.
                let total_h = rendered_lines.len().max(1) as f32 * code_lh + 2.0 * theme.code_pad_y;
                if total_h <= paginator.content_height() {
                    paginator.ensure_space(total_h)?;
                } else {
                    paginator.ensure_space(code_lh * 2.0 + theme.code_pad_y)?;
                }

                // Draw code block in clean contiguous page chunks with subtle border and vertical padding.
                let mut cursor = 0usize;
                let total = rendered_lines.len();
                while cursor < total {
                    let pad_top = if cursor == 0 { theme.code_pad_y } else { 3.0 };
                    paginator.ensure_space(pad_top + code_lh + 3.0)?;
                    let avail =
                        paginator.content_bottom() - paginator.y - pad_top - theme.code_pad_y;
                    let fit = ((avail / code_lh).floor() as usize).max(1);
                    let take = fit.min(total - cursor);
                    let pad_bot = if cursor + take >= total {
                        theme.code_pad_y
                    } else {
                        3.0
                    };
                    let box_top = paginator.y;
                    let box_h = pad_top + take as f32 * code_lh + pad_bot;
                    paginator.rect(flow.x, box_top, flow.width, box_h, &theme.code_bg)?;
                    paginator.stroke_rect_styled(
                        flow.x,
                        box_top,
                        flow.width,
                        box_h,
                        &theme.code_border,
                        0.55,
                    )?;
                    paginator.y += pad_top;
                    for slot in &rendered_lines[cursor..cursor + take] {
                        if let Some(line) = slot {
                            let baseline = paginator.y + code_size * BASELINE_FACTOR;
                            paginator.text_line(
                                line,
                                flow.x + theme.code_pad_x,
                                baseline,
                                base,
                                &theme.body_color,
                            )?;
                        }
                        paginator.y += code_lh;
                    }
                    paginator.y += pad_bot;
                    cursor += take;
                }
                paginator.y += 8.0;
            }
            Block::List {
                ordered,
                start,
                items,
            } => {
                let base = FontSpec {
                    size: theme.body_size * flow.font_scale,
                    bold: false,
                    italic: false,
                    mono: false,
                    serif: theme.serif_body,
                };
                for (index, item) in items.iter().enumerate() {
                    let marker = if *ordered {
                        format!("{}.", start.saturating_add(index as u64))
                    } else {
                        "\u{2022}".to_string()
                    };
                    let item_min_space =
                        first_item_min_height(item, &theme).min(paginator.content_height());
                    paginator.ensure_space(item_min_space)?;
                    let marker_line = Line {
                        pieces: vec![(marker, Style::default())],
                        formulas: vec![],
                        width: 0.0,
                        bidi_rtl: None,
                    };
                    let baseline = paginator.y + base.size * BASELINE_FACTOR;
                    paginator.text_line(
                        &marker_line,
                        flow.x,
                        baseline,
                        base,
                        &theme.muted_color,
                    )?;
                    let item_flow = Flow {
                        x: flow.x + LIST_INDENT,
                        width: (flow.width - LIST_INDENT).max(40.0),
                        ..flow.clone()
                    };
                    layout_blocks(paginator, ctx, &item_flow, item)?;
                    paginator.y += 2.0;
                }
                paginator.y += 4.0;
            }
            Block::Quote(inner) => {
                if paginator.y > paginator.content_top() + 0.01 {
                    paginator.y += 3.0;
                }
                let quote_flow = Flow {
                    x: flow.x + QUOTE_INDENT,
                    width: (flow.width - QUOTE_INDENT).max(40.0),
                    color: theme.quote_color.clone(),
                    bar_x: Some(flow.x),
                    bar_color: theme.quote_bar.clone(),
                    bg_fill: flow.bg_fill.clone(),
                    font_scale: flow.font_scale * 0.96,
                };
                draw_container_spacer(paginator, &quote_flow, 2.0)?;
                layout_blocks(paginator, ctx, &quote_flow, inner)?;
                paginator.y += 5.0;
            }
            Block::Alert {
                kind,
                blocks: inner,
            } => {
                if paginator.y > paginator.content_top() + 0.01 {
                    paginator.y += 4.0;
                }
                let (label, accent, tint) = theme.alert_style(*kind);
                let title_size = theme.body_size * flow.font_scale * 0.96;
                let title_lh = title_size * 1.45;
                // Keep alert header together with at least 2 body lines.
                paginator.ensure_space(title_lh + body_lh * 2.0 + 10.0)?;
                let alert_flow = Flow {
                    x: flow.x + QUOTE_INDENT,
                    width: (flow.width - QUOTE_INDENT - 8.0).max(40.0),
                    color: theme.body_color.clone(),
                    bar_x: Some(flow.x),
                    bar_color: accent.clone(),
                    bg_fill: Some((flow.x, flow.width, tint)),
                    font_scale: flow.font_scale * 0.96,
                };
                draw_container_spacer(paginator, &alert_flow, 5.0)?;
                let title_font = FontSpec {
                    size: title_size,
                    bold: true,
                    italic: false,
                    mono: false,
                    serif: theme.serif_body,
                };
                let title_line = Line {
                    pieces: vec![(label.to_string(), Style::default())],
                    formulas: vec![],
                    width: 0.0,
                    bidi_rtl: None,
                };
                let title_flow = Flow {
                    color: accent,
                    ..alert_flow.clone()
                };
                draw_line(paginator, &title_flow, &title_line, title_font, title_lh)?;
                draw_container_spacer(paginator, &alert_flow, 2.0)?;
                layout_blocks(paginator, ctx, &alert_flow, inner)?;
                paginator.y += 6.0;
            }
            Block::Table {
                aligns,
                header_rows,
                grid,
            } => {
                layout_table(paginator, ctx, flow, aligns, *header_rows, grid)?;
            }
            Block::Footnotes(entries) => {
                if entries.is_empty() {
                    continue;
                }
                if paginator.y > paginator.content_top() + 0.01 {
                    paginator.y += 12.0;
                }
                let fn_scale = 0.86;
                let fn_size = (theme.body_size * fn_scale).max(8.5);
                let fn_lh = theme.body_lh * fn_scale;
                paginator.ensure_space(14.0 + fn_lh * 2.0)?;
                // Crisp short book-style footnote separator rule (35% of text width).
                let rule_w = (flow.width * 0.35).min(160.0);
                paginator.line_styled(
                    flow.x,
                    paginator.y,
                    flow.x + rule_w,
                    paginator.y,
                    &theme.rule_color,
                    0.75,
                )?;
                paginator.y += 10.0;
                let num_font = FontSpec {
                    size: fn_size,
                    bold: true,
                    italic: false,
                    mono: false,
                    serif: theme.serif_body,
                };
                let num_indent = 18.0;
                for (num, body) in entries {
                    paginator.ensure_space(fn_lh * 1.5)?;
                    let num_line = Line {
                        pieces: vec![(format!("{num}."), Style::default())],
                        formulas: vec![],
                        width: 0.0,
                        bidi_rtl: None,
                    };
                    let baseline = paginator.y + fn_size * BASELINE_FACTOR;
                    paginator.text_line(
                        &num_line,
                        flow.x,
                        baseline,
                        num_font,
                        &theme.accent_link,
                    )?;
                    let fn_flow = Flow {
                        x: flow.x + num_indent,
                        width: (flow.width - num_indent).max(40.0),
                        color: theme.muted_color.clone(),
                        bar_x: None,
                        bar_color: theme.quote_bar.clone(),
                        bg_fill: None,
                        font_scale: fn_scale,
                    };
                    layout_blocks(paginator, ctx, &fn_flow, body)?;
                }
            }
            Block::Rule => {
                paginator.ensure_space(16.0)?;
                let y = paginator.y + 8.0;
                paginator.line_styled(flow.x, y, flow.x + flow.width, y, &theme.rule_color, 0.7)?;
                paginator.y += 16.0;
            }
        }
    }
    Ok(())
}

/// Strip control chars that are invalid in XML while preserving literal `\t` tabs
/// so native PDF copy semantics retain tab characters verbatim.
fn expand_code_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for c in line.chars() {
        if c == '\t' || !c.is_control() {
            out.push(c);
        }
    }
    out
}

/// Tokenize a single code block line with `papyrus-typeset::highlight` into
/// colored PDF pieces aligned with the active theme's syntax palette.
fn highlighted_code_pieces(
    lang: papyrus_typeset::highlight::Language,
    line: &str,
    state: &mut papyrus_typeset::highlight::LineState,
    theme: &PdfTheme,
) -> Vec<Piece> {
    use papyrus_typeset::highlight::{TokenKind, highlight_line};
    let spans = highlight_line(lang, line, state);
    if spans.is_empty() {
        return vec![Piece::Text {
            text: line.to_string(),
            style: Style::default(),
        }];
    }
    let mut pieces = Vec::new();
    let mut cursor = 0usize;
    for span in spans {
        let start = span.range.start.min(line.len());
        let end = span.range.end.min(line.len());
        if start < cursor
            || start >= end
            || !line.is_char_boundary(start)
            || !line.is_char_boundary(end)
        {
            continue;
        }
        if start > cursor {
            pieces.push(Piece::Text {
                text: line[cursor..start].to_string(),
                style: Style::default(),
            });
        }
        let style = Style {
            italic: span.kind == TokenKind::Comment,
            color: theme.syntax_token_rgb(span.kind),
            ..Style::default()
        };
        pieces.push(Piece::Text {
            text: line[start..end].to_string(),
            style,
        });
        cursor = end;
    }
    if cursor < line.len() {
        pieces.push(Piece::Text {
            text: line[cursor..].to_string(),
            style: Style::default(),
        });
    }
    pieces
}

/// Lay out a paragraph, placing standalone media as centered blocks and keeping
/// inline math + inline SVG seamlessly within the text flow.
fn layout_paragraph(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: &Flow,
    inlines: &[Inline],
) -> io::Result<()> {
    let theme = paginator.theme().clone();
    let base = FontSpec {
        size: theme.body_size * flow.font_scale,
        bold: false,
        italic: false,
        mono: false,
        serif: theme.serif_body,
    };
    let mut run: Vec<Inline> = Vec::new();
    for inline in inlines {
        match inline {
            Inline::Rich(crate::rich::Kind::Inline | crate::rich::Kind::InlineSvg, _) => {
                run.push(inline.clone())
            }
            Inline::Rich(kind, src) => {
                if let Some(media) = prepare_block_rich(ctx, &theme, *kind, src, flow.font_scale)? {
                    flush_paragraph_run(paginator, ctx, flow, &run, base)?;
                    run.clear();
                    place_prepared_media(paginator, ctx, flow, media, "", src)?;
                } else {
                    run.push(inline.clone());
                }
            }
            Inline::Image { dest, alt } => {
                flush_paragraph_run(paginator, ctx, flow, &run, base)?;
                run.clear();
                place_image(paginator, ctx, flow, dest, alt)?;
            }
            other => run.push(other.clone()),
        }
    }
    flush_paragraph_run(paginator, ctx, flow, &run, base)
}

fn first_item_min_height(item: &[Block], theme: &PdfTheme) -> f32 {
    match item.first() {
        Some(Block::Heading { level, .. }) => {
            theme.heading_sizes[usize::from(level.saturating_sub(1)).min(5)] * 1.35 + 6.0
        }
        Some(Block::Code { .. }) => theme.code_lh + 6.0,
        Some(Block::Table { .. }) => theme.table_lh * 2.0 + theme.table_pad_y * 4.0 + 4.0,
        Some(Block::List { items, .. }) => items
            .first()
            .map_or(theme.body_lh, |inner| first_item_min_height(inner, theme)),
        Some(Block::Quote(inner)) | Some(Block::Alert { blocks: inner, .. }) => {
            first_item_min_height(inner, theme)
        }
        _ => theme.body_lh,
    }
}

pub(super) fn tokenize_with_inline_math(
    run: &[Inline],
    ctx: &mut LayoutCtx<'_>,
    theme: &PdfTheme,
    base: FontSpec,
    max_width: f32,
    max_height: f32,
) -> io::Result<Vec<Piece>> {
    let mut pieces = Vec::new();
    let mut start = 0;
    for (i, item) in run.iter().enumerate() {
        let Inline::Rich(kind @ (crate::rich::Kind::Inline | crate::rich::Kind::InlineSvg), source) =
            item
        else {
            continue;
        };
        if ctx.images >= MAX_IMAGES {
            continue;
        }
        if *kind == crate::rich::Kind::Inline {
            let (fontdb, families, weight) = context_math_font_args(ctx);
            if let Some(graphic) = math_scene_to_vector_graphic(
                source,
                false,
                base.size,
                theme.inline_math_default_ink,
                fontdb,
                &families,
                weight,
            ) {
                pieces.extend(tokenize(&run[start..i]));
                let (draw_w, draw_h) =
                    fit_pt_box(max_width, max_height, graphic.width, graphic.height);
                let (png, png_bytes) = if ctx.build_svg_body {
                    let img_opt = if let Some(ref off) = ctx.offscreen {
                        crate::rich::math_preview_with_context(source, false, off)
                    } else {
                        crate::rich::render(*kind, source, [25; 3])
                    };
                    if let Some(img) = img_opt {
                        let bytes = encode_flattened_png_on(&img, theme.paper_bg_rgb)?;
                        let b64 = base64_encode(&bytes);
                        (b64, Arc::new(bytes))
                    } else {
                        (String::new(), Arc::new(Vec::new()))
                    }
                } else {
                    (String::new(), Arc::new(Vec::new()))
                };
                pieces.push(Piece::Formula(Arc::new(FormulaImage {
                    width: draw_w,
                    height: draw_h,
                    png,
                    png_bytes,
                    vector: Some(Arc::new(graphic)),
                })));
                start = i + 1;
                ctx.images += 1;
                ctx.native_vector_math += 1;
                continue;
            }
        }
        let img_opt = match (kind, ctx.offscreen.as_ref()) {
            (crate::rich::Kind::Inline, Some(off)) => {
                crate::rich::math_preview_with_context(source, false, off)
            }
            (crate::rich::Kind::InlineSvg, Some(off)) => crate::rich::standalone_svg_with_context(
                source,
                crate::export::MAX_SVG_EXPORT_SIDE.min(super::MAX_IMAGE_SIDE),
                crate::export::MAX_SVG_EXPORT_SIDE.min(super::MAX_IMAGE_SIDE),
                off,
            )
            .ok()
            .map(|(img, _)| img),
            _ => crate::rich::render(*kind, source, [25; 3]),
        };
        if let Some(image) = img_opt {
            pieces.extend(tokenize(&run[start..i]));
            let target_scale = if *kind == crate::rich::Kind::Inline {
                base.size / 48.
            } else {
                (base.size * 1.35 / image.height().max(1) as f32).min(0.75)
            };
            let scale = target_scale
                .min(max_width / image.width().max(1) as f32)
                .min(max_height / image.height().max(1) as f32);
            let png_bytes = encode_flattened_png_on(&image, theme.paper_bg_rgb)?;
            let png = base64_encode(&png_bytes);
            pieces.push(Piece::Formula(Arc::new(FormulaImage {
                width: image.width() as f32 * scale,
                height: image.height() as f32 * scale,
                png,
                png_bytes: Arc::new(png_bytes),
                vector: None,
            })));
            start = i + 1;
            ctx.images += 1;
        }
    }
    pieces.extend(tokenize(&run[start..]));
    Ok(pieces)
}

fn line_total_height(line: &Line, base_lh: f32) -> f32 {
    let extra = line
        .formulas
        .iter()
        .map(|(_, _, img)| (img.height + 4. - base_lh).max(0.))
        .fold(0.0f32, f32::max);
    base_lh + extra
}

/// Lay out wrapped paragraph lines with typographic orphan & widow protection:
/// - Never leave a single first line (orphan) alone at the bottom of a page.
/// - Never strand a single final line (widow) alone at the top of the next page.
fn flush_paragraph_run(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: &Flow,
    run: &[Inline],
    base: FontSpec,
) -> io::Result<()> {
    if run.is_empty() {
        return Ok(());
    }
    let theme = paginator.theme().clone();
    let base_lh = theme.body_lh * flow.font_scale;
    let pieces = tokenize_with_inline_math(
        run,
        ctx,
        &theme,
        base,
        flow.width,
        paginator.content_height() - 8.,
    )?;
    let lines = wrap_pieces(&pieces, base, flow.width, ctx.measurer)?;
    if lines.is_empty() {
        return Ok(());
    }
    let heights: Vec<f32> = lines
        .iter()
        .map(|l| line_total_height(l, base_lh))
        .collect();
    let n = lines.len();

    // Orphan check: if we have >= 2 lines and cannot fit at least the first 2 lines on this page
    // (or all 2-3 lines of a short paragraph), start cleanly on the next page.
    let min_keep_start = if n <= 3 { n } else { 2 };
    let need_start: f32 = heights[..min_keep_start].iter().sum();
    if need_start <= paginator.content_height() {
        paginator.ensure_space(need_start)?;
    }

    let mut i = 0usize;
    while i < n {
        // Widow check: when 2 lines remain (`n - i == 2`), keep them together if both fit on a fresh page.
        if n - i == 2 {
            let pair_h = heights[i] + heights[i + 1];
            if paginator.y + pair_h > paginator.content_bottom() + 0.01
                && paginator.y > paginator.content_top() + 0.01
                && pair_h <= paginator.content_height()
            {
                paginator.new_page()?;
            }
        }
        draw_line(paginator, flow, &lines[i], base, base_lh)?;
        i += 1;
    }
    Ok(())
}

fn place_image(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: &Flow,
    dest: &str,
    alt: &str,
) -> io::Result<()> {
    let bg_rgb = paginator.theme().paper_bg_rgb;
    let image =
        resolve_image_with_context(ctx.doc_dir.as_deref(), dest, ctx.offscreen.as_ref(), bg_rgb)?;
    place_resolved(paginator, ctx, flow, image, dest, alt)
}

fn place_prepared_media(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: &Flow,
    media: PreparedBlockMedia,
    dest: &str,
    alt: &str,
) -> io::Result<()> {
    match media {
        PreparedBlockMedia::Raster(image) => place_resolved(paginator, ctx, flow, image, dest, alt),
        PreparedBlockMedia::DisplayMathTags { rgba, tags } => {
            place_display_math_with_tags(paginator, ctx, flow, &rgba, &tags)
        }
        PreparedBlockMedia::Vector {
            graphic,
            natural_w_pt,
            natural_h_pt,
            svg_fallback,
        } => {
            ctx.images += 1;
            if ctx.images > MAX_IMAGES {
                return Err(invalid_input("rendered image count exceeds the limit"));
            }
            let (draw_w, draw_h) = fit_pt_box(
                flow.width,
                paginator.content_height(),
                natural_w_pt,
                natural_h_pt,
            );
            paginator.ensure_space(draw_h)?;
            let x = flow.x + ((flow.width - draw_w) / 2.0).max(0.0);
            paginator.vector_graphic(
                x,
                paginator.y,
                draw_w,
                draw_h,
                graphic,
                svg_fallback.as_deref(),
            )?;
            paginator.y += draw_h + 10.0;
            Ok(())
        }
    }
}

fn place_resolved(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: &Flow,
    image: ResolvedImage,
    dest: &str,
    alt: &str,
) -> io::Result<()> {
    let theme = paginator.theme().clone();
    match image {
        ResolvedImage::Placeholder => {
            let label = if alt.trim().is_empty() { dest } else { alt };
            let inlines = [Inline::Text {
                text: format!("[image: {label}]"),
                style: Style {
                    italic: true,
                    ..Style::default()
                },
            }];
            let base = FontSpec {
                size: theme.body_size * flow.font_scale,
                bold: false,
                italic: false,
                mono: false,
                serif: theme.serif_body,
            };
            let lines = wrap_pieces(&tokenize(&inlines), base, flow.width, ctx.measurer)?;
            for line in &lines {
                draw_line(paginator, flow, line, base, theme.body_lh * flow.font_scale)?;
            }
            paginator.y += 4.0;
            Ok(())
        }
        ResolvedImage::Loaded {
            png_base64,
            png_bytes,
            width,
            height,
        } => {
            ctx.images += 1;
            if ctx.images > MAX_IMAGES {
                return Err(invalid_input("rendered image count exceeds the limit"));
            }
            let (draw_w, draw_h) =
                image_size(flow.width, paginator.content_height(), width, height);
            paginator.ensure_space(draw_h)?;
            let x = flow.x + ((flow.width - draw_w) / 2.0).max(0.0);
            paginator.image_png(x, paginator.y, draw_w, draw_h, &png_base64, png_bytes)?;
            paginator.y += draw_h + 10.0;
            Ok(())
        }
    }
}

/// Place a numbered display equation with the formula centered on the writing column
/// and its equation number(s) `(1)`, `(2)`, … aligned flush-right at the right margin.
fn place_display_math_with_tags(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: &Flow,
    rgba: &image::RgbaImage,
    tags: &[(String, f32)],
) -> io::Result<()> {
    ctx.images += 1;
    if ctx.images > MAX_IMAGES {
        return Err(invalid_input("rendered image count exceeds the limit"));
    }
    let theme = paginator.theme().clone();
    let tag_font = FontSpec {
        size: theme.body_size * flow.font_scale,
        bold: false,
        italic: false,
        mono: false,
        serif: theme.serif_body,
    };
    let mut max_tag_w = 0.0f32;
    for (label, _) in tags {
        max_tag_w = max_tag_w.max(ctx.measurer.width(label, tag_font)?);
    }
    let tag_mid = ctx.measurer.optical_mid_above_baseline(tag_font)?;
    let tag_reserve = max_tag_w + 14.0;
    let scale = crate::rich::Kind::Display.export_scale();
    let scaled_w = (rgba.width() as f32 * scale).ceil().max(1.0) as u32;
    let scaled_h = (rgba.height() as f32 * scale).ceil().max(1.0) as u32;
    let max_formula_w = (flow.width - tag_reserve).max(40.0);
    let (draw_w, draw_h) = image_size(
        max_formula_w,
        paginator.content_height(),
        scaled_w,
        scaled_h,
    );
    paginator.ensure_space(draw_h)?;

    let img_y = paginator.y;
    let centered_x = flow.x + ((flow.width - draw_w) * 0.5).max(0.0);
    let max_x = (flow.x + flow.width - tag_reserve - draw_w).max(flow.x);
    let x = centered_x.min(max_x);
    let png_bytes = encode_flattened_png_on(rgba, theme.paper_bg_rgb)?;
    let png_base64 = base64_encode(&png_bytes);
    paginator.image_png(x, img_y, draw_w, draw_h, &png_base64, Arc::new(png_bytes))?;

    let tag_x = flow.x + flow.width;
    for (label, y_frac) in tags {
        let baseline = img_y + draw_h * y_frac + tag_mid;
        paginator.anchored_text(
            tag_x,
            baseline,
            TextAnchor::End,
            tag_font,
            &theme.body_color,
            label,
        )?;
    }
    paginator.y += draw_h + 10.0;
    Ok(())
}
