use crate::Color;

pub fn composite(top: Color, base: Color, opacity: f32) -> Color {
    let a = opacity.clamp(0., 1.) * top.a as f32 / 255.;
    let channel = |x: u8, y: u8| (x as f32 * a + y as f32 * (1. - a)).round() as u8;
    Color::rgb(
        channel(top.r, base.r),
        channel(top.g, base.g),
        channel(top.b, base.b),
    )
}
fn luminance(c: Color) -> f64 {
    let linear = |v: u8| {
        let v = v as f64 / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
}
pub fn contrast(ink: Color, background: Color) -> f64 {
    let a = luminance(composite(ink, background, 1.));
    let b = luminance(background);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}
