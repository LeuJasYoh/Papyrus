use super::{Draw, Media, block_bitmap, point_at, shape_weighted};
use crate::*;
use papyrus_media::diagram::{self, Marker, Primitive};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const MAX_DIAGRAM_CACHE_ENTRIES: usize = 256;
type DiagramLayoutMap = HashMap<(String, bool), Arc<diagram::LaidOutDiagram>>;

fn cached_diagram_layout(source: &str, dark: bool) -> Option<Arc<diagram::LaidOutDiagram>> {
    static CACHE: OnceLock<Mutex<DiagramLayoutMap>> = OnceLock::new();
    let mutex = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (source.to_string(), dark);
    if let Ok(guard) = mutex.lock()
        && let Some(hit) = guard.get(&key)
    {
        return Some(hit.clone());
    }
    let theme = if dark {
        diagram::Theme::Dark
    } else {
        diagram::Theme::Light
    };
    let computed = Arc::new(diagram::layout_with_theme(source, theme)?);
    if let Ok(mut guard) = mutex.lock() {
        if guard.len() >= MAX_DIAGRAM_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(key, computed.clone());
    }
    Some(computed)
}

/// Map `papyrus-diagram::HitRegion` rectangles from diagram canvas coordinates
/// into screen `Bounds<Pixels>` and exact document byte offsets inside the
/// fenced Mermaid block.
fn diagram_hit_regions(
    source: &str,
    span: &Range<u64>,
    body_start: u64,
    canvas_origin: Point<Pixels>,
    canvas_size: Size<Pixels>,
    dark: bool,
) -> Vec<(Bounds<Pixels>, u64)> {
    let Some(diagram) = cached_diagram_layout(source, dark) else {
        return Vec::new();
    };
    if !(diagram.width > 0.0
        && diagram.height > 0.0
        && diagram.width.is_finite()
        && diagram.height.is_finite())
    {
        return Vec::new();
    }
    let scale_x = f32::from(canvas_size.width) / diagram.width;
    let scale_y = f32::from(canvas_size.height) / diagram.height;
    let trimmed = source
        .trim_start()
        .trim_start_matches('\u{feff}')
        .trim_start();
    let trim_lead = source.len().saturating_sub(trimmed.len()) as u64;
    let max_offset = span.end.saturating_sub(1).max(span.start);
    let mut hits = Vec::with_capacity(diagram.scene.hit_regions.len());
    for hit in &diagram.scene.hit_regions {
        if hit.source_range.is_empty()
            || !hit.rect.x.is_finite()
            || !hit.rect.y.is_finite()
            || !hit.rect.width.is_finite()
            || !hit.rect.height.is_finite()
            || hit.rect.width <= 0.0
            || hit.rect.height <= 0.0
        {
            continue;
        }
        let target =
            (body_start + trim_lead + hit.source_range.start as u64).clamp(span.start, max_offset);
        let bounds = Bounds::new(
            canvas_origin
                + point(
                    px(hit.rect.x as f32 * scale_x),
                    px(hit.rect.y as f32 * scale_y),
                ),
            size(
                px((hit.rect.width as f32 * scale_x).max(2.0)),
                px((hit.rect.height as f32 * scale_y).max(2.0)),
            ),
        );
        hits.push((bounds, target));
    }
    hits
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn diagram_bitmap(
    source: &str,
    span: Range<u64>,
    body_start: u64,
    origin: Point<Pixels>,
    width: f32,
    img: Arc<RenderImage>,
    dims: Size<Pixels>,
    zoom: f32,
    dark: bool,
) -> Media {
    // `dims` holds the diagram's natural logical CSS size regardless of raster density.
    let mut media = block_bitmap(span, origin, width, img, dims, zoom);
    media.hits = diagram_hit_regions(
        source,
        &media.source,
        body_start,
        media.bounds.origin,
        media.bounds.size,
        dark,
    );
    media
}

fn diagram_rgba(color: diagram::Color) -> Rgba {
    Rgba {
        r: color.r.clamp(0.0, 1.0) as f32,
        g: color.g.clamp(0.0, 1.0) as f32,
        b: color.b.clamp(0.0, 1.0) as f32,
        a: color.a.clamp(0.0, 1.0) as f32,
    }
}

fn push_arrowhead(
    shapes: &mut Vec<Draw>,
    from: (f32, f32),
    to: (f32, f32),
    color: Rgba,
    p: &impl Fn(f32, f32) -> Point<Pixels>,
) {
    let dx = to.0 - from.0;
    let dy = to.1 - from.1;
    let length = (dx * dx + dy * dy).sqrt();
    if length > 1e-3 {
        let ux = dx / length;
        let uy = dy / length;
        let bx = to.0 - 9.0 * ux;
        let by = to.1 - 9.0 * uy;
        let nx = to.0 - 7.2 * ux;
        let ny = to.1 - 7.2 * uy;
        let px_off = -uy * 4.0;
        let py_off = ux * 4.0;
        let mut path = PathBuilder::fill();
        path.move_to(p(to.0, to.1));
        path.line_to(p(bx + px_off, by + py_off));
        path.line_to(p(nx, ny));
        path.line_to(p(bx - px_off, by - py_off));
        path.close();
        if let Ok(built) = path.build() {
            shapes.push(Draw::Path(built, color));
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn mermaid(
    source: &str,
    span: Range<u64>,
    body_start: u64,
    origin: Point<Pixels>,
    width: f32,
    zoom: f32,
    dark: bool,
    w: &Window,
) -> Option<Media> {
    let diagram = cached_diagram_layout(source, dark)?;
    if !(diagram.width > 0.
        && diagram.height > 0.
        && diagram.width.is_finite()
        && diagram.height.is_finite())
    {
        return None;
    }
    let z = zoom.clamp(0.25, 4.0);
    let factor = z.min(width / diagram.width);
    let draw_w = diagram.width * factor;
    let draw_h = diagram.height * factor;
    let canvas_origin = origin + point(px(((width - draw_w) * 0.5).max(0.)), px(10. * z));
    let bounds = Bounds::new(canvas_origin, size(px(draw_w), px(draw_h)));
    let mut shapes = vec![];
    let p = |x: f32, y: f32| point_at(canvas_origin, factor, x, y);

    for primitive in &diagram.items {
        match primitive {
            Primitive::RoundedRect { rect, color, .. }
            | Primitive::LabelBackground { rect, color, .. } => {
                if color.a > 0.001 {
                    let b = Bounds::new(
                        p(rect.x as f32, rect.y as f32),
                        size(
                            px((rect.width as f32 * factor).max(1.)),
                            px((rect.height as f32 * factor).max(1.)),
                        ),
                    );
                    shapes.push(Draw::Rect(b, diagram_rgba(*color)));
                }
            }
            Primitive::GraphShape {
                rect,
                outline,
                details,
                fill,
                stroke,
                stroke_width,
                ..
            } => {
                if fill.a > 0.001 {
                    if outline.len() >= 3 {
                        let mut fill_path = PathBuilder::fill();
                        fill_path.move_to(p(outline[0].x as f32, outline[0].y as f32));
                        for pt in &outline[1..] {
                            fill_path.line_to(p(pt.x as f32, pt.y as f32));
                        }
                        fill_path.close();
                        if let Ok(built) = fill_path.build() {
                            shapes.push(Draw::Path(built, diagram_rgba(*fill)));
                        }
                    } else {
                        let b = Bounds::new(
                            p(rect.x as f32, rect.y as f32),
                            size(
                                px((rect.width as f32 * factor).max(1.)),
                                px((rect.height as f32 * factor).max(1.)),
                            ),
                        );
                        shapes.push(Draw::Rect(b, diagram_rgba(*fill)));
                    }
                }
                if stroke.a > 0.001 && *stroke_width > 0.0 {
                    let sw = ((*stroke_width as f32) * factor).max(0.75);
                    if outline.len() >= 2 {
                        let mut stroke_path = PathBuilder::stroke(px(sw));
                        stroke_path.move_to(p(outline[0].x as f32, outline[0].y as f32));
                        for pt in &outline[1..] {
                            stroke_path.line_to(p(pt.x as f32, pt.y as f32));
                        }
                        stroke_path.close();
                        if let Ok(built) = stroke_path.build() {
                            shapes.push(Draw::Path(built, diagram_rgba(*stroke)));
                        }
                    }
                    for segment in details {
                        if segment.len() >= 2 {
                            let mut detail_path = PathBuilder::stroke(px(sw));
                            detail_path.move_to(p(segment[0].x as f32, segment[0].y as f32));
                            for pt in &segment[1..] {
                                detail_path.line_to(p(pt.x as f32, pt.y as f32));
                            }
                            if let Ok(built) = detail_path.build() {
                                shapes.push(Draw::Path(built, diagram_rgba(*stroke)));
                            }
                        }
                    }
                }
            }
            Primitive::Line {
                from,
                to,
                width: stroke_width,
                color,
            } => {
                if color.a > 0.001 {
                    let sw = ((*stroke_width as f32) * factor).max(0.75);
                    let mut path = PathBuilder::stroke(px(sw));
                    path.move_to(p(from.x as f32, from.y as f32));
                    path.line_to(p(to.x as f32, to.y as f32));
                    if let Ok(built) = path.build() {
                        shapes.push(Draw::Path(built, diagram_rgba(*color)));
                    }
                }
            }
            Primitive::GraphPath {
                points,
                start,
                end,
                color,
                width: stroke_width,
                ..
            } => {
                if color.a > 0.001 && points.len() >= 2 {
                    let sw = ((*stroke_width as f32) * factor).max(0.75);
                    let rgba = diagram_rgba(*color);
                    let mut draw_pts: Vec<(f32, f32)> =
                        points.iter().map(|pt| (pt.x as f32, pt.y as f32)).collect();
                    let start_pull = if *start == Marker::Arrow { 5.5 } else { 0.0 };
                    let end_pull = if *end == Marker::Arrow { 5.5 } else { 0.0 };
                    if draw_pts.len() == 2 && (start_pull > 0.0 || end_pull > 0.0) {
                        let dx = draw_pts[1].0 - draw_pts[0].0;
                        let dy = draw_pts[1].1 - draw_pts[0].1;
                        let len = (dx * dx + dy * dy).sqrt();
                        if len > start_pull + end_pull + 1.0 {
                            let ux = dx / len;
                            let uy = dy / len;
                            draw_pts[0] = (
                                draw_pts[0].0 + ux * start_pull,
                                draw_pts[0].1 + uy * start_pull,
                            );
                            draw_pts[1] =
                                (draw_pts[1].0 - ux * end_pull, draw_pts[1].1 - uy * end_pull);
                        }
                    } else {
                        if start_pull > 0.0 {
                            let dx = draw_pts[1].0 - draw_pts[0].0;
                            let dy = draw_pts[1].1 - draw_pts[0].1;
                            let len = (dx * dx + dy * dy).sqrt();
                            let pull = start_pull.min(len * 0.45);
                            if len > 1e-3 && pull > 0.0 {
                                draw_pts[0] = (
                                    draw_pts[0].0 + dx / len * pull,
                                    draw_pts[0].1 + dy / len * pull,
                                );
                            }
                        }
                        if end_pull > 0.0 {
                            let n = draw_pts.len();
                            let dx = draw_pts[n - 1].0 - draw_pts[n - 2].0;
                            let dy = draw_pts[n - 1].1 - draw_pts[n - 2].1;
                            let len = (dx * dx + dy * dy).sqrt();
                            let pull = end_pull.min(len * 0.45);
                            if len > 1e-3 && pull > 0.0 {
                                draw_pts[n - 1] = (
                                    draw_pts[n - 1].0 - dx / len * pull,
                                    draw_pts[n - 1].1 - dy / len * pull,
                                );
                            }
                        }
                    }
                    let mut path = PathBuilder::stroke(px(sw));
                    path.move_to(p(draw_pts[0].0, draw_pts[0].1));
                    for pt in &draw_pts[1..] {
                        path.line_to(p(pt.0, pt.1));
                    }
                    if let Ok(built) = path.build() {
                        shapes.push(Draw::Path(built, rgba));
                    }
                    if *end != Marker::None {
                        let prev = points[points.len() - 2];
                        let last = points[points.len() - 1];
                        push_arrowhead(
                            &mut shapes,
                            (prev.x as f32, prev.y as f32),
                            (last.x as f32, last.y as f32),
                            rgba,
                            &p,
                        );
                    }
                    if *start != Marker::None {
                        let next = points[1];
                        let first = points[0];
                        push_arrowhead(
                            &mut shapes,
                            (next.x as f32, next.y as f32),
                            (first.x as f32, first.y as f32),
                            rgba,
                            &p,
                        );
                    }
                }
            }
            Primitive::Text(span) => {
                if span.color.a > 0.001 && !span.text.is_empty() {
                    let font_size = ((span.font_size as f32) * factor).max(5.);
                    let line = shape_weighted(
                        w,
                        &span.text,
                        font_size,
                        false,
                        span.font_weight >= 600,
                        diagram_rgba(span.color),
                    );
                    let top_y = span.baseline.y as f32 - span.font_size as f32 * 0.85;
                    shapes.push(Draw::Text(
                        Box::new(line),
                        p(span.baseline.x as f32, top_y),
                        px(font_size * 1.25),
                    ));
                }
            }
        }
    }
    let hits = diagram_hit_regions(source, &span, body_start, bounds.origin, bounds.size, dark);
    Some(Media {
        bounds,
        source: span,
        hits,
        shapes,
    })
}

#[cfg(test)]
mod tests {
    use papyrus_core::Document;
    use papyrus_media::diagram::{self, Primitive};

    #[test]
    fn native_diagram_scene_covers_class_er_and_extended_kinds() {
        let cases = [
            (
                "classDiagram\nclass Animal {\n+int age\n+bark()\n}\n",
                &["Animal", "age", "bark"][..],
            ),
            (
                "erDiagram\nCUSTOMER {\nstring name PK\nstring email\n}\n",
                &["CUSTOMER", "name", "email"][..],
            ),
            (
                "flowchart TD\n  A[Rectangle] --> B{Diamond}\n  B --> C((Circle))\n",
                &["Rectangle", "Diamond", "Circle"][..],
            ),
            (
                "mindmap\nroot((Root))\n  Child A\n    Leaf\n  Child B\n",
                &["Root", "Child A", "Leaf", "Child B"][..],
            ),
            (
                "sequenceDiagram\nparticipant A as Alice\nactor B\nA->>B: hello\nB-->>A: reply",
                &["Alice", "hello", "reply"][..],
            ),
            (
                "gantt\ntitle Plan\ndateFormat YYYY-MM-DD\nsection Build\nTask A :a1, 2024-01-01, 2024-01-10",
                &["Plan", "Task A"][..],
            ),
            (
                "pie title Pets\n\"Dogs\" : 60\n\"Cats\" : 40",
                &["Pets", "Dogs", "Cats"][..],
            ),
            (
                "timeline\n2025 : Alpha\n2026 : Release",
                &["2025", "Alpha", "2026"][..],
            ),
        ];
        for (source, expected_texts) in cases {
            let laid_out =
                diagram::layout(source).unwrap_or_else(|| panic!("layout failed: {source}"));
            assert!(laid_out.width > 0.0 && laid_out.height > 0.0);
            assert!(!laid_out.items.is_empty());
            let rendered_text: String = laid_out
                .items
                .iter()
                .filter_map(|p| match p {
                    Primitive::Text(span) => Some(span.text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            for needle in expected_texts {
                assert!(
                    rendered_text.contains(needle),
                    "missing {needle:?} in rendered scene for {source:?}: {rendered_text:?}"
                );
            }
        }
    }

    #[gpui::test]
    fn mermaid_hit_region_click_jumps_to_node_source_range(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext, Bounds, point, px, size};
        let md = "前文段落\n\n```mermaid\nflowchart TD\n  Start[开始节点] --> End[结束节点]\n```\n\n后文\n";
        let end_node_offset = md.find("End[结束节点]").unwrap() as u64;
        let fence_start = md.find("```mermaid").unwrap() as u64;
        let cx = cx.add_empty_window();
        cx.update(|w, cx| {
            let editor = cx.new(|cx| crate::Editor::new(Document::new(md), cx));
            editor.update(cx, |e, cx| {
                // Keep caret at byte 0 (outside the Mermaid block) so the diagram renders.
                e.request_parse(w, cx);
                let bounds = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.)));
                let state = e.layout_surface(bounds, w, cx);
                let diagram_media = state
                    .media
                    .iter()
                    .find(|m| m.source.start == fence_start)
                    .expect("mermaid media should be laid out");
                assert!(
                    !diagram_media.hits.is_empty(),
                    "mermaid diagram must expose HitRegion click targets"
                );
                // Verify at least one HitRegion targets the second node strictly inside the body
                // (not merely fence_start).
                let target_hit = diagram_media
                    .hits
                    .iter()
                    .find(|(_, offset)| *offset >= end_node_offset)
                    .expect("End node HitRegion must map to its source offset");
                assert!(
                    target_hit.1 > fence_start && target_hit.1 < diagram_media.source.end,
                    "node hit offset {} should lie inside Mermaid block body {:?}",
                    target_hit.1,
                    diagram_media.source
                );
                // Verify Editor::hit resolves a click inside that HitRegion to the node offset.
                e.image_hits = state
                    .media
                    .iter()
                    .flat_map(|m| m.hits.iter().copied())
                    .chain(state.media.iter().map(|m| (m.bounds, m.source.start)))
                    .collect();
                e.rows = state.rows;
                e.rows_version = Some((e.document.version(), e.document.content_id()));
                let center = point(
                    target_hit.0.origin.x + target_hit.0.size.width * 0.5,
                    target_hit.0.origin.y + target_hit.0.size.height * 0.5,
                );
                assert_eq!(e.hit(center), Some(target_hit.1));
            });
        });
    }
}
