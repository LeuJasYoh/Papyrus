use serde::Serialize;

/// 已解析的 sRGB（含透明度），平台无需解释主题或 CSS。
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Color {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Color {
    pub const TRANSPARENT: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };

    pub const fn with_alpha(self, a: f64) -> Self {
        Self { a, ..self }
    }

    pub fn relative_luminance(self) -> f64 {
        let linear = |v: f64| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(self.r) + 0.7152 * linear(self.g) + 0.0722 * linear(self.b)
    }

    pub fn contrast_ratio(self, other: Self) -> f64 {
        let a = self.relative_luminance();
        let b = other.relative_luminance();
        let (hi, lo) = if a >= b { (a, b) } else { (b, a) };
        (hi + 0.05) / (lo + 0.05)
    }

    pub fn oklch(l: f64, c: f64, hue: f64) -> Self {
        let a = c * hue.to_radians().cos();
        let b = c * hue.to_radians().sin();
        let ll = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
        let mm = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
        let ss = (l - 0.0894841775 * a - 1.2914855480 * b).powi(3);
        fn gamma(v: f64) -> f64 {
            (if v <= 0.0031308 {
                12.92 * v
            } else {
                1.055 * v.powf(1.0 / 2.4) - 0.055
            })
            .clamp(0.0, 1.0)
        }
        Self {
            r: gamma(4.0767416621 * ll - 3.3077115913 * mm + 0.2309699292 * ss),
            g: gamma(-1.2684380046 * ll + 2.6097574011 * mm - 0.3413193965 * ss),
            b: gamma(-0.0041960863 * ll - 0.7034186147 * mm + 1.707614701 * ss),
            a: 1.0,
        }
    }

    pub fn parse_css(value: &str) -> Option<Self> {
        let raw = value.trim();
        if raw.is_empty() {
            return None;
        }
        if let Some(hex) = raw.strip_prefix('#') {
            return parse_hex(hex);
        }
        let lower = raw.to_ascii_lowercase();
        if let Some(inner) = lower
            .strip_prefix("rgba(")
            .or_else(|| lower.strip_prefix("rgb("))
            .and_then(|s| s.strip_suffix(')'))
        {
            return parse_rgb_fn(inner);
        }
        if let Some(inner) = lower
            .strip_prefix("hsla(")
            .or_else(|| lower.strip_prefix("hsl("))
            .and_then(|s| s.strip_suffix(')'))
        {
            return parse_hsl_fn(inner);
        }
        parse_named_css(&lower)
    }

    pub fn hue(self) -> f64 {
        let linear = |v: f64| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        let [r, g, b] = [linear(self.r), linear(self.g), linear(self.b)];
        let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
        let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
        let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
        let a = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
        let b = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
        b.atan2(a).to_degrees().rem_euclid(360.0).round()
    }

    /// Opaque CSS hex for SVG paint and Mermaid theme variables.
    pub fn svg(self) -> String {
        format!(
            "#{:02x}{:02x}{:02x}",
            (self.r * 255.0).round() as u8,
            (self.g * 255.0).round() as u8,
            (self.b * 255.0).round() as u8
        )
    }
}

fn parse_hex(hex: &str) -> Option<Color> {
    let bytes = hex.as_bytes();
    let hex_digit = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    let pair = |hi: u8, lo: u8| -> Option<f64> {
        Some(f64::from(
            ((hex_digit(hi)? << 4) | hex_digit(lo)?) as f32 / 255.0_f32,
        ))
    };
    let single = |d: u8| -> Option<f64> {
        let v = hex_digit(d)?;
        Some(f64::from(((v << 4) | v) as f32 / 255.0_f32))
    };
    match bytes.len() {
        3 => Some(Color {
            r: single(bytes[0])?,
            g: single(bytes[1])?,
            b: single(bytes[2])?,
            a: 1.0,
        }),
        4 => Some(Color {
            r: single(bytes[0])?,
            g: single(bytes[1])?,
            b: single(bytes[2])?,
            a: single(bytes[3])?,
        }),
        6 => Some(Color {
            r: pair(bytes[0], bytes[1])?,
            g: pair(bytes[2], bytes[3])?,
            b: pair(bytes[4], bytes[5])?,
            a: 1.0,
        }),
        8 => Some(Color {
            r: pair(bytes[0], bytes[1])?,
            g: pair(bytes[2], bytes[3])?,
            b: pair(bytes[4], bytes[5])?,
            a: pair(bytes[6], bytes[7])?,
        }),
        _ => None,
    }
}

fn parse_alpha(token: &str) -> Option<f64> {
    let t = token.trim();
    let v = if let Some(pct) = t.strip_suffix('%') {
        pct.trim().parse::<f64>().ok()? / 100.0
    } else {
        t.parse::<f64>().ok()?
    };
    v.is_finite().then_some(v.clamp(0.0, 1.0))
}

fn split_css_args(inner: &str) -> Vec<&str> {
    if inner.contains(',') {
        inner
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect()
    } else {
        inner
            .split(|c: char| c.is_ascii_whitespace() || c == '/')
            .filter(|s| !s.is_empty())
            .collect()
    }
}

fn parse_rgb_fn(inner: &str) -> Option<Color> {
    let parts = split_css_args(inner);
    if parts.len() != 3 && parts.len() != 4 {
        return None;
    }
    let channel = |s: &str| -> Option<f64> {
        let v = if let Some(pct) = s.strip_suffix('%') {
            pct.trim().parse::<f64>().ok()? / 100.0
        } else {
            s.parse::<f64>().ok()? / 255.0
        };
        v.is_finite().then_some(v.clamp(0.0, 1.0))
    };
    let r = channel(parts[0])?;
    let g = channel(parts[1])?;
    let b = channel(parts[2])?;
    let a = if parts.len() == 4 {
        parse_alpha(parts[3])?
    } else {
        1.0
    };
    Some(Color { r, g, b, a })
}

fn parse_hsl_fn(inner: &str) -> Option<Color> {
    let parts = split_css_args(inner);
    if parts.len() != 3 && parts.len() != 4 {
        return None;
    }
    let hue_raw = parts[0];
    let h_deg = if let Some(v) = hue_raw.strip_suffix("deg") {
        v.trim().parse::<f64>().ok()?
    } else if let Some(v) = hue_raw.strip_suffix("turn") {
        v.trim().parse::<f64>().ok()? * 360.0
    } else if let Some(v) = hue_raw.strip_suffix("rad") {
        v.trim().parse::<f64>().ok()?.to_degrees()
    } else if let Some(v) = hue_raw.strip_suffix("grad") {
        v.trim().parse::<f64>().ok()? * 0.9
    } else {
        hue_raw.parse::<f64>().ok()?
    };
    let s = parts[1].strip_suffix('%')?.trim().parse::<f64>().ok()? / 100.0;
    let l = parts[2].strip_suffix('%')?.trim().parse::<f64>().ok()? / 100.0;
    if !h_deg.is_finite() || !s.is_finite() || !l.is_finite() {
        return None;
    }
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    let h = h_deg.rem_euclid(360.0) / 360.0;
    let a = if parts.len() == 4 {
        parse_alpha(parts[3])?
    } else {
        1.0
    };
    let hue2rgb = |p: f64, q: f64, mut t: f64| -> f64 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    let (r, g, b) = if s == 0.0 {
        (l, l, l)
    } else {
        let q = if l < 0.5 {
            l * (1.0 + s)
        } else {
            l + s - l * s
        };
        let p = 2.0 * l - q;
        (
            hue2rgb(p, q, h + 1.0 / 3.0),
            hue2rgb(p, q, h),
            hue2rgb(p, q, h - 1.0 / 3.0),
        )
    };
    Some(Color { r, g, b, a })
}

fn rgb_u8(r: u8, g: u8, b: u8) -> Color {
    Color {
        r: f64::from(r) / 255.0,
        g: f64::from(g) / 255.0,
        b: f64::from(b) / 255.0,
        a: 1.0,
    }
}

fn parse_named_css(name: &str) -> Option<Color> {
    let hex: u32 = match name {
        "transparent" => return Some(Color::TRANSPARENT),
        "black" => 0x000000,
        "white" => 0xffffff,
        "red" => 0xff0000,
        "green" => 0x008000,
        "blue" => 0x0000ff,
        "yellow" => 0xffff00,
        "cyan" | "aqua" => 0x00ffff,
        "magenta" | "fuchsia" => 0xff00ff,
        "gray" | "grey" => 0x808080,
        "silver" => 0xc0c0c0,
        "maroon" => 0x800000,
        "olive" => 0x808000,
        "lime" => 0x00ff00,
        "teal" => 0x008080,
        "navy" => 0x000080,
        "purple" => 0x800080,
        "orange" => 0xffa500,
        "pink" => 0xffc0cb,
        "brown" => 0xa52a2a,
        "gold" => 0xffd700,
        "coral" => 0xff7f50,
        "crimson" => 0xdc143c,
        "indigo" => 0x4b0082,
        "violet" => 0xee82ee,
        "plum" => 0xdda0dd,
        "khaki" => 0xf0e68c,
        "beige" => 0xf5f5dc,
        "ivory" => 0xfffff0,
        "linen" => 0xfaf0e6,
        "wheat" => 0xf5deb3,
        "tan" => 0xd2b48c,
        "salmon" => 0xfa8072,
        "tomato" => 0xff6347,
        "orchid" => 0xda70d6,
        "turquoise" => 0x40e0d0,
        "chocolate" => 0xd2691e,
        "firebrick" => 0xb22222,
        "sienna" => 0xa0522d,
        "peru" => 0xcd853f,
        "bisque" => 0xffe4c4,
        "azure" => 0xf0ffff,
        "snow" => 0xfffafa,
        "lavender" => 0xe6e6fa,
        "thistle" => 0xd8bfd8,
        "honeydew" => 0xf0fff0,
        "mintcream" => 0xf5fffa,
        "aliceblue" => 0xf0f8ff,
        "ghostwhite" => 0xf8f8ff,
        "whitesmoke" => 0xf5f5f5,
        "seashell" => 0xfff5ee,
        "oldlace" => 0xfdf5e6,
        "floralwhite" => 0xfffaf0,
        "cornsilk" => 0xfff8dc,
        "lemonchiffon" => 0xfffacd,
        "papayawhip" => 0xffefd5,
        "moccasin" => 0xffe4b5,
        "peachpuff" => 0xffdab9,
        "mistyrose" => 0xffe4e1,
        "lavenderblush" => 0xfff0f5,
        "gainsboro" => 0xdcdcdc,
        "lightgray" | "lightgrey" => 0xd3d3d3,
        "darkgray" | "darkgrey" => 0xa9a9a9,
        "dimgray" | "dimgrey" => 0x696969,
        "slategray" | "slategrey" => 0x708090,
        "lightslategray" | "lightslategrey" => 0x778899,
        "darkslategray" | "darkslategrey" => 0x2f4f4f,
        "lightblue" => 0xadd8e6,
        "skyblue" => 0x87ceeb,
        "lightskyblue" => 0x87cefa,
        "deepskyblue" => 0x00bfff,
        "dodgerblue" => 0x1e90ff,
        "cornflowerblue" => 0x6495ed,
        "steelblue" => 0x4682b4,
        "royalblue" => 0x4169e1,
        "mediumblue" => 0x0000cd,
        "darkblue" => 0x00008b,
        "midnightblue" => 0x191970,
        "powderblue" => 0xb0e0e6,
        "cadetblue" => 0x5f9ea0,
        "lightsteelblue" => 0xb0c4de,
        "lightgreen" => 0x90ee90,
        "palegreen" => 0x98fb98,
        "darkseagreen" => 0x8fbc8f,
        "mediumseagreen" => 0x3cb371,
        "seagreen" => 0x2e8b57,
        "forestgreen" => 0x228b22,
        "darkgreen" => 0x006400,
        "limegreen" => 0x32cd32,
        "yellowgreen" => 0x9acd32,
        "olivedrab" => 0x6b8e23,
        "darkolivegreen" => 0x556b2f,
        "springgreen" => 0x00ff7f,
        "mediumspringgreen" => 0x00fa9a,
        "aquamarine" => 0x7fffd4,
        "mediumaquamarine" => 0x66cdaa,
        "lightseagreen" => 0x20b2aa,
        "darkcyan" => 0x008b8b,
        "lightcyan" => 0xe0ffff,
        "paleturquoise" => 0xafeeee,
        "darkturquoise" => 0x00ced1,
        "mediumturquoise" => 0x48d1cc,
        "lightyellow" => 0xffffe0,
        "palegoldenrod" => 0xeee8aa,
        "goldenrod" => 0xdaa520,
        "darkgoldenrod" => 0xb8860b,
        "darkorange" => 0xff8c00,
        "orangered" => 0xff4500,
        "lightsalmon" => 0xffa07a,
        "darksalmon" => 0xe9967a,
        "lightcoral" => 0xf08080,
        "indianred" => 0xcd5c5c,
        "darkred" => 0x8b0000,
        "lightpink" => 0xffb6c1,
        "hotpink" => 0xff69b4,
        "deeppink" => 0xff1493,
        "palevioletred" => 0xdb7093,
        "mediumvioletred" => 0xc71585,
        "mediumorchid" => 0xba55d3,
        "darkorchid" => 0x9932cc,
        "darkviolet" => 0x9400d3,
        "blueviolet" => 0x8a2be2,
        "mediumpurple" => 0x9370db,
        "rebeccapurple" => 0x663399,
        "slateblue" => 0x6a5acd,
        "darkslateblue" => 0x483d8b,
        "mediumslateblue" => 0x7b68ee,
        "darkmagenta" => 0x8b008b,
        "rosybrown" => 0xbc8f8f,
        "sandybrown" => 0xf4a460,
        "burlywood" => 0xdeb887,
        "navajowhite" => 0xffdead,
        "blanchedalmond" => 0xffebcd,
        "antiquewhite" => 0xfaebd7,
        "saddlebrown" => 0x8b4513,
        "chartreuse" => 0x7fff00,
        "lawngreen" => 0x7cfc00,
        "greenyellow" => 0xadff2f,
        _ => return None,
    };
    Some(rgb_u8(
        ((hex >> 16) & 0xff) as u8,
        ((hex >> 8) & 0xff) as u8,
        (hex & 0xff) as u8,
    ))
}
