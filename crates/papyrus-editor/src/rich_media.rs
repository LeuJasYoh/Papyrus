mod delimiters;
mod detect;
mod diagram;
mod math;

use super::*;
use papyrus_media::math as rich_math;

#[cfg(test)]
#[allow(unused_imports)]
pub(super) use detect::block_media;
pub(super) use detect::{
    BlockMedia, block_media_with_body, block_media_with_options, raw_svg_block,
};
pub(super) use diagram::{diagram_bitmap, mermaid, render_style as diagram_render_style};
#[allow(unused_imports)]
pub(super) use math::{
    MathContext, MathFontKey, diagnose_formula_span, diagnostic_card, formula, formula_at,
    formula_preview_card, layout_math_scene, macro_definition_badge, macro_env_hash, theme_rgba,
};

pub(super) struct Media {
    pub bounds: Bounds<Pixels>,
    pub source: Range<u64>,
    pub hits: Vec<(Bounds<Pixels>, u64)>,
    pub(super) shapes: Vec<Draw>,
}

pub(super) enum Draw {
    MathScene(
        Arc<rich_math::Scene>,
        Point<Pixels>,
        Pixels,
        Rgba,
        math::MathFontKey,
    ),
    Diagram(Bounds<Pixels>, Arc<RenderImage>),
    Text(Box<ShapedLine>, Point<Pixels>, Pixels),
    SharedText(Arc<ShapedLine>, Point<Pixels>, Pixels),
    Rect(Bounds<Pixels>, Rgba),
    Path(gpui::Path, Rgba),
}

impl Media {
    pub fn paint(&self, w: &mut Window, cx: &mut App) {
        for item in &self.shapes {
            match item {
                Draw::MathScene(scene, origin, fs, ink, font_key) => {
                    math::paint_math_scene(scene, *origin, *fs, *ink, font_key, w)
                }
                Draw::Diagram(bounds, image) => {
                    let _ = w.paint_image(
                        *bounds,
                        *bounds,
                        Default::default(),
                        image.clone(),
                        0,
                        false,
                    );
                }
                Draw::Text(line, origin, h) => {
                    let _ = line.paint(*origin, *h, TextAlign::Left, None, w, cx);
                }
                Draw::SharedText(line, origin, h) => {
                    let _ = line.paint(*origin, *h, TextAlign::Left, None, w, cx);
                }
                Draw::Rect(bounds, color) => w.paint_quad(fill(*bounds, *color)),
                Draw::Path(path, color) => w.paint_path(path.clone(), *color),
            }
        }
    }
}

pub(super) fn inline_bitmap(
    span: Range<u64>,
    bounds: Bounds<Pixels>,
    img: Arc<RenderImage>,
) -> Media {
    Media {
        bounds,
        source: span,
        hits: Vec::new(),
        shapes: vec![Draw::Diagram(bounds, img)],
    }
}

pub(super) fn block_bitmap(
    span: Range<u64>,
    origin: Point<Pixels>,
    width: f32,
    img: Arc<RenderImage>,
    dims: Size<Pixels>,
    zoom: f32,
) -> Media {
    let z = zoom.clamp(0.25, 4.0);
    let k = z.min(width / f32::from(dims.width).max(1.));
    let bounds = Bounds::new(
        origin + point(px((width - f32::from(dims.width) * k) * 0.5), px(10. * z)),
        size(dims.width * k, dims.height * k),
    );
    Media {
        bounds,
        source: span,
        hits: Vec::new(),
        shapes: vec![Draw::Diagram(bounds, img)],
    }
}

fn shape_weighted(
    w: &Window,
    text: &str,
    size: f32,
    math: bool,
    bold: bool,
    color: Rgba,
) -> ShapedLine {
    let mut font = w.text_style().font();
    if math {
        font.family = "Cambria Math".into();
        font.fallbacks = Some(FontFallbacks::from_fonts(vec![
            "Times New Roman".into(),
            "Source Han Serif SC".into(),
            "Microsoft YaHei".into(),
        ]));
    }
    if bold {
        font.weight = FontWeight::SEMIBOLD;
    }
    w.text_system().shape_line(
        text.to_owned().into(),
        px(size),
        &[TextRun {
            len: text.len(),
            font,
            color: color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }],
        None,
    )
}

fn shape(w: &Window, text: &str, size: f32, math: bool, color: Rgba) -> ShapedLine {
    shape_weighted(w, text, size, math, false, color)
}

fn point_at(origin: Point<Pixels>, factor: f32, x: f32, y: f32) -> Point<Pixels> {
    origin + point(px(x * factor), px(y * factor))
}
