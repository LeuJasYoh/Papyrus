use gpui::{PathBuilder, Pixels, Point, point, px};

/// Scalable delimiter shape. Normal-sized text still uses font shaping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DelimiterGlyph {
    ParenLeft,
    ParenRight,
    BracketLeft,
    BracketRight,
    BraceLeft,
    BraceRight,
    Bar,
    DoubleBar,
    AngleLeft,
    AngleRight,
    FloorLeft,
    FloorRight,
    CeilLeft,
    CeilRight,
}

/// Minimum scale factor for replacing a delimiter glyph with a vector path.
const LARGE_DELIMITER_SCALE: f32 = 1.01;

fn delimiter_glyph(text: &str) -> Option<DelimiterGlyph> {
    Some(match text {
        "(" => DelimiterGlyph::ParenLeft,
        ")" => DelimiterGlyph::ParenRight,
        "[" => DelimiterGlyph::BracketLeft,
        "]" => DelimiterGlyph::BracketRight,
        "{" => DelimiterGlyph::BraceLeft,
        "}" => DelimiterGlyph::BraceRight,
        "|" => DelimiterGlyph::Bar,
        "‖" => DelimiterGlyph::DoubleBar,
        "⟨" => DelimiterGlyph::AngleLeft,
        "⟩" => DelimiterGlyph::AngleRight,
        "⌊" => DelimiterGlyph::FloorLeft,
        "⌋" => DelimiterGlyph::FloorRight,
        "⌈" => DelimiterGlyph::CeilLeft,
        "⌉" => DelimiterGlyph::CeilRight,
        _ => return None,
    })
}

pub(super) fn large_delimiter(text: &str, size: f32, base_size: f32) -> Option<DelimiterGlyph> {
    if !(size.is_finite()
        && base_size.is_finite()
        && size > 0.0
        && base_size > 0.0
        && size > base_size * LARGE_DELIMITER_SCALE)
    {
        return None;
    }
    delimiter_glyph(text)
}

fn mirrored(points: &[(f32, f32)]) -> Vec<(f32, f32)> {
    points.iter().map(|&(x, y)| (1.0 - x, y)).collect()
}

fn cubic_segment(
    from: (f32, f32),
    c1: (f32, f32),
    c2: (f32, f32),
    to: (f32, f32),
) -> Vec<(f32, f32)> {
    const STEPS: usize = 8;
    (1..=STEPS)
        .map(|i| {
            let t = i as f32 / STEPS as f32;
            let u = 1.0 - t;
            (
                u * u * u * from.0
                    + 3.0 * u * u * t * c1.0
                    + 3.0 * u * t * t * c2.0
                    + t * t * t * to.0,
                u * u * u * from.1
                    + 3.0 * u * u * t * c1.1
                    + 3.0 * u * t * t * c2.1
                    + t * t * t * to.1,
            )
        })
        .collect()
}

fn paren_left_polyline() -> Vec<(f32, f32)> {
    const STEPS: usize = 16;
    (0..=STEPS)
        .map(|i| {
            let t = i as f32 / STEPS as f32;
            let x = 0.78 - 0.58 * (std::f32::consts::PI * t).sin();
            (x, 0.02 + 0.96 * t)
        })
        .collect()
}

fn brace_left_polyline() -> Vec<(f32, f32)> {
    let mut points = vec![(0.78, 0.02)];
    let segments = [
        ((0.78, 0.02), (0.55, 0.02), (0.50, 0.10), (0.50, 0.22)),
        ((0.50, 0.22), (0.50, 0.34), (0.46, 0.44), (0.22, 0.50)),
        ((0.22, 0.50), (0.46, 0.56), (0.50, 0.66), (0.50, 0.78)),
        ((0.50, 0.78), (0.50, 0.90), (0.55, 0.98), (0.78, 0.98)),
    ];
    for (from, c1, c2, to) in segments {
        points.extend(cubic_segment(from, c1, c2, to));
    }
    points
}

/// Polyline in a unit em box mapped to the final screen bounds.
fn delimiter_polylines(glyph: DelimiterGlyph) -> Vec<Vec<(f32, f32)>> {
    match glyph {
        DelimiterGlyph::ParenLeft => vec![paren_left_polyline()],
        DelimiterGlyph::ParenRight => vec![mirrored(&paren_left_polyline())],
        DelimiterGlyph::BracketLeft => {
            vec![vec![(0.72, 0.03), (0.28, 0.03), (0.28, 0.97), (0.72, 0.97)]]
        }
        DelimiterGlyph::BracketRight => vec![mirrored(&[
            (0.72, 0.03),
            (0.28, 0.03),
            (0.28, 0.97),
            (0.72, 0.97),
        ])],
        DelimiterGlyph::BraceLeft => vec![brace_left_polyline()],
        DelimiterGlyph::BraceRight => vec![mirrored(&brace_left_polyline())],
        DelimiterGlyph::Bar => vec![vec![(0.5, 0.02), (0.5, 0.98)]],
        DelimiterGlyph::DoubleBar => vec![
            vec![(0.38, 0.02), (0.38, 0.98)],
            vec![(0.62, 0.02), (0.62, 0.98)],
        ],
        DelimiterGlyph::AngleLeft => vec![vec![(0.78, 0.02), (0.22, 0.50), (0.78, 0.98)]],
        DelimiterGlyph::AngleRight => vec![mirrored(&[(0.78, 0.02), (0.22, 0.50), (0.78, 0.98)])],
        DelimiterGlyph::FloorLeft => vec![vec![(0.32, 0.02), (0.32, 0.98), (0.78, 0.98)]],
        DelimiterGlyph::FloorRight => {
            vec![mirrored(&[(0.32, 0.02), (0.32, 0.98), (0.78, 0.98)])]
        }
        DelimiterGlyph::CeilLeft => vec![vec![(0.32, 0.98), (0.32, 0.02), (0.78, 0.02)]],
        DelimiterGlyph::CeilRight => {
            vec![mirrored(&[(0.32, 0.98), (0.32, 0.02), (0.78, 0.02)])]
        }
    }
}

pub(super) fn delimiter_path(
    glyph: DelimiterGlyph,
    origin: Point<Pixels>,
    width: Pixels,
    height: Pixels,
    stroke: Pixels,
) -> Option<gpui::Path> {
    let width = f32::from(width);
    let height = f32::from(height);
    if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0) {
        return None;
    }
    let mut path = PathBuilder::stroke(stroke);
    for polyline in delimiter_polylines(glyph) {
        let mut points = polyline.into_iter();
        let start = points.next()?;
        path.move_to(origin + point(px(start.0 * width), px(start.1 * height)));
        for (u, v) in points {
            path.line_to(origin + point(px(u * width), px(v * height)));
        }
    }
    path.build().ok()
}

#[cfg(test)]
mod tests {
    use super::{DelimiterGlyph, delimiter_glyph, delimiter_polylines, large_delimiter};
    use papyrus_typeset::math::{self, MathDraw};

    fn measure_math(text: &str, size: f32) -> f32 {
        text.chars().count() as f32 * size * 0.5
    }

    fn large_delimiters_in(source: &str, base_size: f32) -> Vec<DelimiterGlyph> {
        let layout = math::layout(source, base_size, measure_math).expect("formula must lay out");
        layout
            .draws
            .iter()
            .filter_map(|draw| match draw {
                MathDraw::Text { text, size, .. } => large_delimiter(text, *size, base_size),
                MathDraw::Rule { .. } => None,
            })
            .collect()
    }

    #[test]
    fn matrix_delimiters_use_vector_path_classification() {
        let cases = [
            (
                r"\begin{pmatrix}a&b\\c&d\end{pmatrix}",
                vec![DelimiterGlyph::ParenLeft, DelimiterGlyph::ParenRight],
            ),
            (
                r"\begin{bmatrix}a\\b\end{bmatrix}",
                vec![DelimiterGlyph::BracketLeft, DelimiterGlyph::BracketRight],
            ),
            (
                r"\begin{vmatrix}a\\b\end{vmatrix}",
                vec![DelimiterGlyph::Bar, DelimiterGlyph::Bar],
            ),
            (
                r"\begin{Bmatrix}a\\b\end{Bmatrix}",
                vec![DelimiterGlyph::BraceLeft, DelimiterGlyph::BraceRight],
            ),
            (
                r"\begin{Vmatrix}a\\b\end{Vmatrix}",
                vec![DelimiterGlyph::DoubleBar, DelimiterGlyph::DoubleBar],
            ),
        ];
        for (source, expected) in cases {
            assert_eq!(
                large_delimiters_in(source, 20.0),
                expected,
                "matrix delimiters for {source}"
            );
        }
        let layout = math::layout(r"\begin{pmatrix}a&b\\c&d\end{pmatrix}", 20.0, measure_math)
            .expect("matrix must lay out");
        for cell in ["a", "b", "c", "d"] {
            assert!(
                layout
                    .draws
                    .iter()
                    .any(|draw| matches!(draw, MathDraw::Text { text, .. } if text == cell)),
                "cell {cell} must remain text"
            );
        }
    }

    #[test]
    fn left_right_delimiters_use_vector_path_classification() {
        let cases = [
            (
                r"\left[\frac{a}{b}\right]",
                vec![DelimiterGlyph::BracketLeft, DelimiterGlyph::BracketRight],
            ),
            (
                r"\left\langle\frac{a}{b}\right\rangle",
                vec![DelimiterGlyph::AngleLeft, DelimiterGlyph::AngleRight],
            ),
            (
                r"\left\lfloor\frac{a}{b}\right\rceil",
                vec![DelimiterGlyph::FloorLeft, DelimiterGlyph::CeilRight],
            ),
            (r"\left.\frac{a}{b}\right|", vec![DelimiterGlyph::Bar]),
        ];
        for (source, expected) in cases {
            assert_eq!(
                large_delimiters_in(source, 20.0),
                expected,
                "\\left/\\right delimiters for {source}"
            );
        }
        let plain = math::layout("(a+b)", 20.0, measure_math).expect("plain formula must lay out");
        assert!(plain.draws.iter().all(|draw| match draw {
            MathDraw::Text { text, size, .. } => large_delimiter(text, *size, 20.0).is_none(),
            MathDraw::Rule { .. } => true,
        }));
    }

    #[test]
    fn delimiter_polylines_stay_in_unit_box_and_span_height() {
        let glyphs = [
            "(", ")", "[", "]", "{", "}", "|", "‖", "⟨", "⟩", "⌊", "⌋", "⌈", "⌉",
        ];
        for text in glyphs {
            let glyph = delimiter_glyph(text).unwrap_or_else(|| panic!("missing {text}"));
            let polylines = delimiter_polylines(glyph);
            assert!(!polylines.is_empty(), "{text}");
            let mut min_y = f32::INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            for polyline in &polylines {
                assert!(polyline.len() >= 2, "{text} polyline too short");
                for &(x, y) in polyline {
                    assert!((0.0..=1.0).contains(&x), "{text} x={x}");
                    assert!((0.0..=1.0).contains(&y), "{text} y={y}");
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
            assert!(
                min_y <= 0.05 && max_y >= 0.95,
                "{text} must span delimiter height: {min_y}..{max_y}"
            );
        }
        assert!(delimiter_glyph("x").is_none());
        assert!(delimiter_glyph("()").is_none());
        assert!(large_delimiter("(", 20.0, 20.0).is_none());
        assert!(large_delimiter("(", 20.5, 20.0).is_some());
    }
}
