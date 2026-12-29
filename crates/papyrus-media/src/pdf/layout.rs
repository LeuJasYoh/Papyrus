use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use super::images::{
    ResolvedImage, base64_encode, encode_flattened_png, image_size, resolve_image, resolve_rich,
};
use super::parse::{Block, Inline, Script, Style};
use super::table::layout_table;
use super::text::{
    FontSpec, FormulaImage, Line, Measurer, Piece, escape_xml, tokenize, wrap_pieces,
};
use super::{
    BASELINE_FACTOR, BODY_LH, BODY_SIZE, CELL_PAD, CODE_BG, CODE_LH, CODE_PAD, CODE_SIZE,
    CONTENT_TOP, HEADING_SIZES, LIST_INDENT, MAX_IMAGES, MAX_PAGE_ELEMENTS, MAX_PAGES, PageSize,
    QUOTE_INDENT, TABLE_LH, invalid_input,
};

/// Horizontal flow context for a block container.
#[derive(Clone, Copy)]
pub(super) struct Flow {
    pub(super) x: f32,
    pub(super) width: f32,
    pub(super) color: &'static str,
    /// Optional quote bar drawn at this x for every text line.
    pub(super) bar_x: Option<f32>,
}

pub(super) struct LayoutCtx<'a> {
    pub(super) measurer: &'a mut Measurer,
    pub(super) doc_dir: Option<PathBuf>,
    pub(super) images: usize,
}

/// Accumulates SVG bodies per page and tracks the vertical cursor.
pub(super) struct Paginator {
    page_size: PageSize,
    pages: Vec<String>,
    body: String,
    pub(super) y: f32,
    elements: usize,
}

impl Paginator {
    pub(super) fn new(page_size: PageSize) -> Self {
        Self {
            page_size,
            pages: Vec::new(),
            body: String::new(),
            y: CONTENT_TOP,
            elements: 0,
        }
    }

    pub(super) fn content_bottom(&self) -> f32 {
        self.page_size.content_bottom()
    }

    pub(super) fn content_height(&self) -> f32 {
        self.page_size.content_height()
    }

    pub(super) fn new_page(&mut self) -> io::Result<()> {
        if self.pages.len() >= MAX_PAGES {
            return Err(invalid_input("page count exceeds the limit"));
        }
        self.pages.push(std::mem::take(&mut self.body));
        self.y = CONTENT_TOP;
        self.elements = 0;
        Ok(())
    }

    pub(super) fn ensure_space(&mut self, height: f32) -> io::Result<()> {
        if self.y + height > self.content_bottom() + 0.01 && self.y > CONTENT_TOP + 0.01 {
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
        self.emit(format!(
            "<rect x=\"{x:.2}\" y=\"{y:.2}\" width=\"{width:.2}\" height=\"{height:.2}\" fill=\"{fill}\"/>"
        ))
    }

    pub(super) fn stroke_rect(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    ) -> io::Result<()> {
        self.emit(format!(
            "<rect x=\"{x:.2}\" y=\"{y:.2}\" width=\"{width:.2}\" height=\"{height:.2}\" \
             fill=\"none\" stroke=\"#BDBDBD\" stroke-width=\"0.7\"/>"
        ))
    }

    pub(super) fn line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32) -> io::Result<()> {
        self.emit(format!(
            "<line x1=\"{x1:.2}\" y1=\"{y1:.2}\" x2=\"{x2:.2}\" y2=\"{y2:.2}\" \
             stroke=\"#BDBDBD\" stroke-width=\"0.7\"/>"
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
        let mut formulas = line.formulas.iter().peekable();
        while i < line.pieces.len() {
            if let Some((_, offset, img)) = formulas.next_if(|(index, _, _)| *index == i) {
                let left = x + offset;
                let top = baseline - base.size * 0.33 - img.height * 0.5;
                images.push_str(&format!(
                    r#"<image x="{left:.2}" y="{top:.2}" width="{:.2}" height="{:.2}" href="data:image/png;base64,{}"/>"#,
                    img.width, img.height, img.png
                ));
                svg.push_str(&format!(
                    r#"<tspan x="{:.2}">&#x200B;</tspan>"#,
                    left + img.width
                ));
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
            let spec = base.with_style(style);
            let styled = spec.bold != base.bold
                || spec.italic != base.italic
                || spec.mono != base.mono
                || style.strike
                || style.underline
                || style.highlight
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
                if let Some(color) = style.color {
                    svg.push_str(&format!(" fill=\"{color}\""));
                } else if style.highlight {
                    svg.push_str(" fill=\"#854D0E\"");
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
        self.emit(svg)
    }

    pub(super) fn finish(mut self) -> io::Result<Vec<String>> {
        if !self.body.is_empty() || self.pages.is_empty() {
            if self.pages.len() >= MAX_PAGES {
                return Err(invalid_input("page count exceeds the limit"));
            }
            self.pages.push(self.body);
        }
        Ok(self.pages)
    }
}

/// Draw one wrapped text line, advancing the cursor by `line_height`.
fn draw_line(
    paginator: &mut Paginator,
    flow: Flow,
    line: &Line,
    base: FontSpec,
    line_height: f32,
) -> io::Result<()> {
    let extra = line
        .formulas
        .iter()
        .map(|(_, _, img)| (img.height + 4. - line_height).max(0.))
        .fold(0.0f32, f32::max);
    let line_height = line_height + extra;
    paginator.ensure_space(line_height)?;
    if let Some(bar_x) = flow.bar_x {
        paginator.rect(bar_x, paginator.y, 3.0, line_height, "#C9C9C9")?;
    }
    let baseline = paginator.y + base.size * BASELINE_FACTOR + extra * 0.5;
    paginator.text_line(line, flow.x, baseline, base, flow.color)?;
    paginator.y += line_height;
    Ok(())
}

pub(super) fn layout_blocks(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: Flow,
    blocks: &[Block],
) -> io::Result<()> {
    // Keep at most one decoded standalone image for the next paragraph.
    let mut pending = None;
    for (index, block) in blocks.iter().enumerate() {
        match block {
            Block::Heading { level, inlines } => {
                let size = HEADING_SIZES[usize::from(level.saturating_sub(1)).min(5)];
                let base = FontSpec {
                    size,
                    bold: true,
                    italic: false,
                    mono: false,
                };
                let line_height = size * 1.35;
                if paginator.y > CONTENT_TOP + 0.01 {
                    paginator.y += if *level <= 2 { 14.0 } else { 10.0 };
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
                let heading_pieces =
                    tokenize_with_inline_math(&inlines, ctx, base, flow.width, line_height * 1.4)?;
                let lines = wrap_pieces(&heading_pieces, base, flow.width, ctx.measurer)?;
                let reserve = match blocks.get(index + 1) {
                    Some(Block::Paragraph(items)) => {
                        pending = match items.as_slice() {
                            [Inline::Rich(kind, src)] if *kind != crate::rich::Kind::Inline => {
                                resolve_rich(ctx.images, *kind, src)?
                            }
                            [Inline::Image { dest, .. }] => {
                                Some(resolve_image(ctx.doc_dir.as_deref(), dest)?)
                            }
                            _ => None,
                        };
                        6.0 + match &pending {
                            Some(ResolvedImage::Loaded { width, height, .. }) => {
                                image_size(flow.width, paginator.content_height(), *width, *height)
                                    .1
                            }
                            _ => BODY_LH,
                        }
                    }
                    Some(Block::Table { .. }) => 6.0 + TABLE_LH * 2.0 + CELL_PAD * 4.0 + 4.0,
                    Some(Block::Code { .. }) => 6.0 + CODE_PAD * 2.0 + CODE_LH + 6.0,
                    Some(Block::Heading {
                        level: next_level, ..
                    }) => {
                        let next_sz =
                            HEADING_SIZES[usize::from(next_level.saturating_sub(1)).min(5)];
                        6.0 + 10.0 + next_sz * 1.35 + 6.0 + BODY_LH
                    }
                    Some(_) => 6.0 + BODY_LH,
                    None => 0.0,
                };
                let needed = lines.len() as f32 * line_height + reserve;
                if needed <= paginator.content_height() {
                    paginator.ensure_space(needed)?;
                }
                for line in &lines {
                    draw_line(paginator, flow, line, base, line_height)?;
                }
                paginator.y += 6.0;
            }
            Block::Paragraph(inlines) => {
                if let (Some(image), [item]) = (pending.take(), inlines.as_slice()) {
                    let (dest, alt) = match item {
                        Inline::Image { dest, alt } => (dest.as_str(), alt.as_str()),
                        Inline::Rich(_, src) => ("", src.as_str()),
                        _ => unreachable!("only standalone media are prepared ahead"),
                    };
                    place_resolved(paginator, ctx, flow, image, dest, alt)?;
                } else {
                    layout_paragraph(paginator, ctx, flow, inlines)?;
                }
                paginator.y += 6.0;
            }
            Block::Code { lang, text } => {
                if paginator.y > CONTENT_TOP + 0.01 {
                    paginator.y += 4.0;
                }
                let base = FontSpec {
                    size: CODE_SIZE,
                    bold: false,
                    italic: false,
                    mono: true,
                };
                let inner_width = (flow.width - 2.0 * CODE_PAD).max(8.0);
                let hl_lang =
                    papyrus_typeset::highlight::Language::from_info(lang.as_deref().unwrap_or(""));
                let mut hl_state = papyrus_typeset::highlight::LineState::Normal;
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
                        highlighted_code_pieces(hl_lang, &source_line, &mut hl_state)
                    };
                    let lines = wrap_pieces(&pieces, base, inner_width, ctx.measurer)?;
                    if lines.is_empty() {
                        paginator.ensure_space(CODE_LH)?;
                        paginator.rect(flow.x, paginator.y, flow.width, CODE_LH, CODE_BG)?;
                        paginator.y += CODE_LH;
                    }
                    for line in &lines {
                        paginator.ensure_space(CODE_LH)?;
                        paginator.rect(flow.x, paginator.y, flow.width, CODE_LH, CODE_BG)?;
                        let baseline = paginator.y + CODE_SIZE * BASELINE_FACTOR;
                        paginator.text_line(line, flow.x + CODE_PAD, baseline, base, "#1F1F1F")?;
                        paginator.y += CODE_LH;
                    }
                }
                paginator.y += 6.0;
            }
            Block::List {
                ordered,
                start,
                items,
            } => {
                let base = FontSpec::body();
                for (index, item) in items.iter().enumerate() {
                    let marker = if *ordered {
                        format!("{}.", start.saturating_add(index as u64))
                    } else {
                        "\u{2022}".to_string()
                    };
                    let item_min_space =
                        first_item_min_height(item).min(paginator.content_height());
                    paginator.ensure_space(item_min_space)?;
                    let marker_line = Line {
                        pieces: vec![(marker, Style::default())],
                        formulas: vec![],
                        width: 0.0,
                    };
                    let baseline = paginator.y + BODY_SIZE * BASELINE_FACTOR;
                    paginator.text_line(&marker_line, flow.x, baseline, base, flow.color)?;
                    let item_flow = Flow {
                        x: flow.x + LIST_INDENT,
                        width: (flow.width - LIST_INDENT).max(40.0),
                        ..flow
                    };
                    layout_blocks(paginator, ctx, item_flow, item)?;
                    paginator.y += 3.0;
                }
                paginator.y += 3.0;
            }
            Block::Quote(inner) => {
                let quote_flow = Flow {
                    x: flow.x + QUOTE_INDENT,
                    width: (flow.width - QUOTE_INDENT).max(40.0),
                    color: "#575757",
                    bar_x: Some(flow.x),
                };
                layout_blocks(paginator, ctx, quote_flow, inner)?;
                paginator.y += 4.0;
            }
            Block::Table {
                aligns,
                header_rows,
                grid,
            } => {
                layout_table(paginator, ctx, flow, aligns, *header_rows, grid)?;
            }
            Block::Rule => {
                paginator.ensure_space(14.0)?;
                let y = paginator.y + 7.0;
                paginator.line(flow.x, y, flow.x + flow.width, y)?;
                paginator.y += 14.0;
            }
        }
    }
    Ok(())
}

/// Expand tabs to four spaces and strip control chars that are invalid in XML.
fn expand_code_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for c in line.chars() {
        if c == '\t' {
            out.push_str("    ");
        } else if !c.is_control() {
            out.push(c);
        }
    }
    out
}

/// Tokenize a single code block line with `papyrus-typeset::highlight` into
/// colored PDF pieces aligned with Papyrus's light syntax palette.
fn highlighted_code_pieces(
    lang: papyrus_typeset::highlight::Language,
    line: &str,
    state: &mut papyrus_typeset::highlight::LineState,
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
            color: syntax_token_hex(span.kind),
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

fn syntax_token_hex(kind: papyrus_typeset::highlight::TokenKind) -> Option<&'static str> {
    use papyrus_typeset::highlight::TokenKind;
    match kind {
        TokenKind::Plain => None,
        TokenKind::Keyword => Some("#CF222E"),
        TokenKind::Type => Some("#953800"),
        TokenKind::String => Some("#0A3069"),
        TokenKind::Number => Some("#0550AE"),
        TokenKind::Comment => Some("#6E7781"),
        TokenKind::Function => Some("#8250DF"),
        TokenKind::Attribute => Some("#116329"),
        TokenKind::Operator => Some("#CF222E"),
        TokenKind::Punctuation => Some("#57606A"),
        TokenKind::Constant => Some("#0550AE"),
        TokenKind::Tag => Some("#116329"),
        TokenKind::Variable => Some("#953800"),
    }
}

/// Lay out a paragraph, placing inline images as standalone centered blocks.
fn layout_paragraph(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: Flow,
    inlines: &[Inline],
) -> io::Result<()> {
    let base = FontSpec::body();
    let mut run: Vec<Inline> = Vec::new();
    for inline in inlines {
        match inline {
            Inline::Rich(crate::rich::Kind::Inline | crate::rich::Kind::InlineSvg, _) => {
                run.push(inline.clone())
            }
            Inline::Rich(kind, src) => {
                if let Some(image) = resolve_rich(ctx.images, *kind, src)? {
                    flush_paragraph_run(paginator, ctx, flow, &run, base)?;
                    run.clear();
                    place_resolved(paginator, ctx, flow, image, "", src)?;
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

fn first_item_min_height(item: &[Block]) -> f32 {
    match item.first() {
        Some(Block::Heading { level, .. }) => {
            HEADING_SIZES[usize::from(level.saturating_sub(1)).min(5)] * 1.35 + 6.0
        }
        Some(Block::Code { .. }) => CODE_LH + 4.0,
        Some(Block::Table { .. }) => TABLE_LH * 2.0 + 4.0,
        Some(Block::List { items, .. }) => items
            .first()
            .map_or(BODY_LH, |inner| first_item_min_height(inner)),
        Some(Block::Quote(inner)) => first_item_min_height(inner),
        _ => BODY_LH,
    }
}

pub(super) fn tokenize_with_inline_math(
    run: &[Inline],
    ctx: &mut LayoutCtx<'_>,
    base: FontSpec,
    max_width: f32,
    max_height: f32,
) -> io::Result<Vec<Piece>> {
    let mut pieces = Vec::new();
    let mut start = 0;
    for (i, item) in run.iter().enumerate() {
        if let Inline::Rich(
            kind @ (crate::rich::Kind::Inline | crate::rich::Kind::InlineSvg),
            source,
        ) = item
            && ctx.images < MAX_IMAGES
            && let Some(image) = crate::rich::render(*kind, source, [25; 3])
        {
            pieces.extend(tokenize(&run[start..i]));
            let target_scale = if *kind == crate::rich::Kind::Inline {
                base.size / 48.
            } else {
                (base.size * 1.35 / image.height().max(1) as f32).min(0.75)
            };
            let scale = target_scale
                .min(max_width / image.width().max(1) as f32)
                .min(max_height / image.height().max(1) as f32);
            pieces.push(Piece::Formula(Arc::new(FormulaImage {
                width: image.width() as f32 * scale,
                height: image.height() as f32 * scale,
                png: base64_encode(&encode_flattened_png(&image)?),
            })));
            start = i + 1;
            ctx.images += 1;
        }
    }
    pieces.extend(tokenize(&run[start..]));
    Ok(pieces)
}

fn flush_paragraph_run(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: Flow,
    run: &[Inline],
    base: FontSpec,
) -> io::Result<()> {
    if run.is_empty() {
        return Ok(());
    }
    let pieces =
        tokenize_with_inline_math(run, ctx, base, flow.width, paginator.content_height() - 8.)?;
    let lines = wrap_pieces(&pieces, base, flow.width, ctx.measurer)?;
    for line in &lines {
        draw_line(paginator, flow, line, base, BODY_LH)?;
    }
    Ok(())
}

fn place_image(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: Flow,
    dest: &str,
    alt: &str,
) -> io::Result<()> {
    let image = resolve_image(ctx.doc_dir.as_deref(), dest)?;
    place_resolved(paginator, ctx, flow, image, dest, alt)
}

fn place_resolved(
    paginator: &mut Paginator,
    ctx: &mut LayoutCtx<'_>,
    flow: Flow,
    image: ResolvedImage,
    dest: &str,
    alt: &str,
) -> io::Result<()> {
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
            let base = FontSpec::body();
            let lines = wrap_pieces(&tokenize(&inlines), base, flow.width, ctx.measurer)?;
            for line in &lines {
                draw_line(paginator, flow, line, base, BODY_LH)?;
            }
            paginator.y += 4.0;
            Ok(())
        }
        ResolvedImage::Loaded {
            png_base64,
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
            paginator.emit(format!(
                "<image x=\"{x:.2}\" y=\"{:.2}\" width=\"{draw_w:.2}\" height=\"{draw_h:.2}\" \
                 preserveAspectRatio=\"none\" href=\"data:image/png;base64,{png_base64}\"/>",
                paginator.y,
            ))?;
            paginator.y += draw_h + 8.0;
            Ok(())
        }
    }
}
