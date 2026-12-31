//! 22 大 Mermaid 图型共用的统一视觉设计系统（极简现代技术文档风）。
//!
//! 所有图型共享同一套画布表面、卡片边界与微浮层次、连线度量、
//! 6 色协调 OKLCH 点缀色序及浅/深双主题独立对比度调校。

use crate::er::ErKey;
use crate::sequence::FragmentKind;
use crate::{Color, Point, Primitive, Rect, Shape, Style, Theme};

/// 统一画布外圆角（贴合 Papyrus 纸面书卷克制风格）。
pub const CANVAS_RADIUS: f64 = 6.0;
/// 统一画布 1 px 细腻外描边宽度。
pub const CANVAS_BORDER_WIDTH: f64 = 1.0;
/// 统一卡片圆角（克制书卷微圆角，与 `shape::outline` 及表头着色带完全同心一致）。
pub const CARD_RADIUS: f64 = 7.0;
/// 统一卡片描边线宽。
pub const CARD_STROKE_WIDTH: f64 = 1.0;
/// 统一容器（Subgraph / Namespace / Composite / Fragment）描边线宽。
pub const CONTAINER_STROKE_WIDTH: f64 = 1.0;
/// 统一连线转角半径。
pub const EDGE_CORNER_RADIUS: f64 = 4.0;
/// 统一标准连线宽度。
pub const EDGE_WIDTH: f64 = 1.25;
/// 统一粗连线宽度。
pub const EDGE_WIDTH_THICK: f64 = 1.9;
/// 辅助虚线与便签引线宽度。
pub const EDGE_WIDTH_SUBTLE: f64 = 1.0;
/// 卡片内部分隔线宽度。
pub const DIVIDER_WIDTH: f64 = 1.0;
/// 时序图生命线宽度。
pub const LIFELINE_WIDTH: f64 = 1.25;
/// 边标签胶囊水平内边距（正常充裕空间）。
pub const EDGE_LABEL_PAD_X: f64 = 6.0;
/// 极窄短边（如 28 px 节点间隙）无法居中容纳宽胶囊时的紧凑回退内边距。
pub const EDGE_LABEL_PAD_X_COMPACT: f64 = 2.0;

/// 统一 6 色 Papyrus 品牌丝带 OKLCH 色相序列：钴蓝 / 青碧 / 暖橙 / 翠绿 / 靛紫 / 珊瑚红。
pub const ACCENT_HUES: [f64; 6] = [250.0, 180.0, 56.0, 152.0, 282.0, 22.0];

/// 语义点缀色枚举（前三顺位依次对应 Papyrus 品牌丝带：蓝 → 青绿 → 暖橙）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Accent {
    Blue,
    Teal,
    Amber,
    Emerald,
    Indigo,
    Rose,
}

impl Accent {
    pub const ALL: [Self; 6] = [
        Self::Blue,
        Self::Teal,
        Self::Amber,
        Self::Emerald,
        Self::Indigo,
        Self::Rose,
    ];

    pub const fn hue(self) -> f64 {
        match self {
            Self::Blue => ACCENT_HUES[0],
            Self::Teal => ACCENT_HUES[1],
            Self::Amber => ACCENT_HUES[2],
            Self::Emerald => ACCENT_HUES[3],
            Self::Indigo => ACCENT_HUES[4],
            Self::Rose => ACCENT_HUES[5],
        }
    }
}

/// 卡片视觉样式（底色、表头着色带、描边、正文色、分隔线）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardStyle {
    pub fill: Color,
    pub header_fill: Color,
    pub stroke: Color,
    pub text: Color,
    pub divider: Color,
}

/// 胶囊微徽章视觉样式（用于 ER PK/FK/UK 与 Sequence Fragment 角标）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BadgeStyle {
    pub fill: Color,
    pub border: Color,
    pub text: Color,
}

/// 文档主题传入图表引擎的语义色板（零 GPUI 依赖，由 `papyrus-media::RenderStyle` 统一构造）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DiagramPalette {
    pub dark: bool,
    pub paper: Color,
    pub surface: Color,
    pub canvas_border: Color,
    pub diagram_fill: Color,
    pub diagram_line: Color,
    pub diagram_text: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
    pub accent: Color,
    pub annotation: Color,
    pub stroke_version: u32,
}

impl DiagramPalette {
    /// 生成确定性 256-bit 色板指纹，供布局与着色缓存键隔离不同主题。
    pub fn fingerprint(self) -> [u8; 32] {
        let mut h = [
            0xcbf2_9ce4_8422_2325u64,
            0x9e37_79b9_7f4a_7c15u64,
            0xbf58_476d_1ce4_e5b9u64,
            0x94d0_49bb_1331_11ebu64,
        ];
        let mut mix = |byte: u8| {
            for (i, slot) in h.iter_mut().enumerate() {
                *slot ^= u64::from(byte).wrapping_add(i as u64 * 31);
                *slot = slot.wrapping_mul(0x0000_0100_0000_01b3).rotate_left(7);
            }
        };
        mix(u8::from(self.dark));
        for b in self.stroke_version.to_le_bytes() {
            mix(b);
        }
        for c in [
            self.paper,
            self.surface,
            self.canvas_border,
            self.diagram_fill,
            self.diagram_line,
            self.diagram_text,
            self.text_secondary,
            self.text_muted,
            self.accent,
            self.annotation,
        ] {
            for channel in [c.r, c.g, c.b, c.a] {
                let normalized = if channel == 0.0 { 0.0 } else { channel };
                for b in normalized.to_bits().to_le_bytes() {
                    mix(b);
                }
            }
        }
        let mut out = [0u8; 32];
        for (i, word) in h.iter().enumerate() {
            out[i * 8..(i + 1) * 8].copy_from_slice(&word.to_le_bytes());
        }
        out
    }

    pub fn fallback(dark: bool) -> Self {
        let base = DiagramTheme::new(if dark { Theme::Dark } else { Theme::Light });
        Self {
            dark,
            paper: base.canvas_bg,
            surface: base.surface_fill,
            canvas_border: base.canvas_border,
            diagram_fill: base.card_fill,
            diagram_line: base.edge,
            diagram_text: base.text,
            text_secondary: base.text_secondary,
            text_muted: base.text_muted,
            accent: base.accent_ink(Accent::Blue),
            annotation: base.note_stroke,
            stroke_version: 1,
        }
    }
}

fn mix_color(a: Color, b: Color, t: f64) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color {
        r: a.r * (1.0 - t) + b.r * t,
        g: a.g * (1.0 - t) + b.g * t,
        b: a.b * (1.0 - t) + b.b * t,
        a: a.a * (1.0 - t) + b.a * t,
    }
}

fn ensure_contrast(
    fg: Color,
    bg: Color,
    min_ratio: f64,
    fallback_dark: Color,
    fallback_light: Color,
) -> Color {
    if fg.contrast_ratio(bg) >= min_ratio {
        return fg;
    }
    let dl = fallback_dark.contrast_ratio(bg);
    let ll = fallback_light.contrast_ratio(bg);
    if dl >= ll {
        fallback_dark
    } else {
        fallback_light
    }
}

/// 跨 22 大图型的单一权威设计令牌。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DiagramTheme {
    pub theme: Theme,
    pub dark: bool,
    pub canvas_bg: Color,
    pub canvas_border: Color,
    pub surface_fill: Color,
    pub card_fill: Color,
    pub card_stroke: Color,
    pub card_shadow: Color,
    pub card_header_fill: Color,
    pub divider: Color,
    pub container_fill: Color,
    pub container_stroke: Color,
    pub container_header_fill: Color,
    pub container_title: Color,
    pub text: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
    pub edge: Color,
    pub edge_reply: Color,
    pub edge_label_bg: Color,
    pub edge_label_border: Color,
    pub edge_label_text: Color,
    pub lifeline: Color,
    pub activation_fill: Color,
    pub actor_fill: Color,
    pub actor_icon: Color,
    pub note_fill: Color,
    pub note_stroke: Color,
    pub note_text: Color,
    pub pseudo_ink: Color,
}

impl DiagramTheme {
    pub fn new(theme: Theme) -> Self {
        let dark = theme == Theme::Dark;
        // Papyrus archival paper-and-ink visual language:
        // Quiet warm paper canvas and crisp white/charcoal cards with neutral stone borders;
        // brand ribbon colors (cobalt blue, turquoise, warm orange) act as restrained accents,
        // semantic indicators, and data series rather than flooding cards with blue fill.
        let ink = |light: u32, night: u32| {
            let rgb = if dark { night } else { light };
            Color {
                r: ((rgb >> 16) & 255) as f64 / 255.0,
                g: ((rgb >> 8) & 255) as f64 / 255.0,
                b: (rgb & 255) as f64 / 255.0,
                a: 1.0,
            }
        };
        let paper = ink(0xfaf9f6, 0x222220);
        let surface = ink(0xffffff, 0x2b2b28);
        let text = ink(0x22201d, 0xeae7e1);
        Self {
            theme,
            dark,
            canvas_bg: paper,
            canvas_border: ink(0xe6e2da, 0x383733),
            surface_fill: surface,
            card_fill: surface,
            card_stroke: ink(0xc6c0b6, 0x55524b),
            card_shadow: Color::TRANSPARENT,
            card_header_fill: ink(0xf4f2ed, 0x33322e),
            divider: ink(0xe3dfd7, 0x42403a),
            container_fill: ink(0xf4f2ee, 0x262623),
            container_stroke: ink(0xd5cfc4, 0x45433d),
            container_header_fill: ink(0xece9e2, 0x302f2b),
            container_title: ink(0x2d2925, 0xe6e2da),
            text,
            text_secondary: ink(0x57534c, 0xc0bbb2),
            text_muted: ink(0x6d6860, 0xaba69c),
            edge: ink(0x5b564e, 0x9b968d),
            edge_reply: ink(0x1d7d72, 0x5ec9bc),
            edge_label_bg: surface,
            edge_label_border: ink(0xdcd7ce, 0x4a4842),
            edge_label_text: ink(0x45413b, 0xdcd7ce),
            lifeline: ink(0xc9c3b8, 0x55524c),
            activation_fill: ink(0x3286fe, 0x6eb5ff).with_alpha(if dark { 0.22 } else { 0.16 }),
            actor_fill: ink(0xeef8f6, 0x213533),
            actor_icon: ink(0x138578, 0x55cfc0),
            note_fill: ink(0xfff7eb, 0x362b1f),
            note_stroke: ink(0xd1822b, 0xe99e4e),
            note_text: ink(0x6e4112, 0xfce0ba),
            pseudo_ink: ink(0x2d2925, 0xe6e2da),
        }
    }

    /// 由文档语义色板构造 `DiagramTheme`：完整映射纸色、节点填充、线条、文字与徽章角色，
    /// 并保证默认图表标签在画布与节点底色上对比度 ≥ 4.5:1。
    pub fn from_palette(palette: DiagramPalette) -> Self {
        let dark = palette.dark;
        let theme = if dark { Theme::Dark } else { Theme::Light };
        let light_ink = Color {
            r: 0.945,
            g: 0.945,
            b: 0.925,
            a: 1.0,
        };
        let dark_ink = Color {
            r: 0.12,
            g: 0.13,
            b: 0.13,
            a: 1.0,
        };
        let canvas_bg = palette.paper;
        // 保证节点填充与纸面存在可辨层次，避免透明/同色导致节点轮廓融入背景。
        let card_fill = if palette.diagram_fill.contrast_ratio(canvas_bg) < 1.04
            && (palette.diagram_fill.relative_luminance() - canvas_bg.relative_luminance()).abs()
                < 0.015
        {
            if dark {
                mix_color(canvas_bg, light_ink, 0.08)
            } else {
                mix_color(canvas_bg, dark_ink, 0.04)
            }
        } else {
            palette.diagram_fill
        };
        let surface_fill = if palette.surface.contrast_ratio(canvas_bg) < 1.02 {
            card_fill
        } else {
            palette.surface
        };
        let canvas_border = if palette.canvas_border.contrast_ratio(canvas_bg) < 1.08 {
            mix_color(
                canvas_bg,
                palette.diagram_line,
                if dark { 0.24 } else { 0.20 },
            )
        } else {
            palette.canvas_border
        };
        // 默认文字在画布与节点填充上同时满足 ≥ 4.5:1 对比度。
        let mut text = ensure_contrast(palette.diagram_text, card_fill, 4.5, dark_ink, light_ink);
        if text.contrast_ratio(canvas_bg) < 4.5 {
            text = ensure_contrast(text, canvas_bg, 4.5, dark_ink, light_ink);
        }
        let text_secondary = ensure_contrast(
            mix_color(text, canvas_bg, 0.26),
            card_fill,
            4.5,
            text,
            light_ink,
        );
        let text_muted = ensure_contrast(
            palette.text_muted,
            canvas_bg,
            4.5,
            text_secondary,
            light_ink,
        );
        // 边线与箭头取 diagramLine；卡片描边轻度与背景协调，保证结构清晰不刺眼。
        let edge = ensure_contrast(
            palette.diagram_line,
            canvas_bg,
            2.6,
            mix_color(palette.diagram_line, dark_ink, 0.35),
            mix_color(palette.diagram_line, light_ink, 0.35),
        );
        let card_stroke = mix_color(edge, card_fill, if dark { 0.38 } else { 0.42 });
        let divider = mix_color(canvas_border, card_fill, 0.35);
        let container_fill = mix_color(canvas_bg, surface_fill, 0.72);
        let container_stroke = mix_color(canvas_border, edge, 0.35);
        let container_header_fill =
            mix_color(container_fill, card_stroke, if dark { 0.16 } else { 0.12 });
        let card_header_fill = mix_color(card_fill, edge, if dark { 0.10 } else { 0.08 });
        let edge_label_bg = mix_color(canvas_bg, card_fill, 0.65);
        let edge_label_border = mix_color(card_stroke, canvas_bg, 0.35);
        let edge_label_text = ensure_contrast(text, edge_label_bg, 4.5, dark_ink, light_ink);
        let lifeline = mix_color(canvas_bg, edge, 0.45);
        let note_fill = mix_color(
            surface_fill,
            palette.annotation,
            if dark { 0.18 } else { 0.10 },
        );
        let note_stroke = ensure_contrast(
            palette.annotation,
            canvas_bg,
            2.6,
            mix_color(palette.annotation, dark_ink, 0.25),
            mix_color(palette.annotation, light_ink, 0.25),
        );
        let note_text = ensure_contrast(
            mix_color(text, palette.annotation, 0.15),
            note_fill,
            4.5,
            dark_ink,
            light_ink,
        );
        let actor_fill = mix_color(card_fill, palette.accent, if dark { 0.18 } else { 0.10 });
        let actor_icon = ensure_contrast(
            palette.accent,
            actor_fill,
            3.0,
            mix_color(palette.accent, dark_ink, 0.25),
            mix_color(palette.accent, light_ink, 0.25),
        );
        Self {
            theme,
            dark,
            canvas_bg,
            canvas_border,
            surface_fill,
            card_fill,
            card_stroke,
            card_shadow: Color::TRANSPARENT,
            card_header_fill,
            divider,
            container_fill,
            container_stroke,
            container_header_fill,
            container_title: ensure_contrast(text, container_header_fill, 4.5, dark_ink, light_ink),
            text,
            text_secondary,
            text_muted,
            edge,
            edge_reply: actor_icon,
            edge_label_bg,
            edge_label_border,
            edge_label_text,
            lifeline,
            activation_fill: palette.accent.with_alpha(if dark { 0.24 } else { 0.16 }),
            actor_fill,
            actor_icon,
            note_fill,
            note_stroke,
            note_text,
            pseudo_ink: text,
        }
    }

    pub fn tone(self, day_l: f64, night_l: f64, chroma: f64, hue: f64) -> Color {
        Color::oklch(if self.dark { night_l } else { day_l }, chroma, hue)
    }

    /// 强调色文字 / 一级分支标题色（浅/深独立调校，保证可读对比度）。
    pub fn accent_ink(self, accent: Accent) -> Color {
        self.title_for_hue(accent.hue())
    }

    /// 按色相生成标题强调色（Mindmap 分支头与自定义根色相共用）。
    pub fn title_for_hue(self, hue: f64) -> Color {
        // 琥珀色相在浅色下略微压低明度以避免发黄发浅。
        let warm = (hue - 66.0).abs().min(360.0 - (hue - 66.0).abs()) < 26.0;
        let l = if self.dark {
            if warm { 0.79 } else { 0.77 }
        } else if warm {
            0.46
        } else {
            0.47
        };
        let c = if self.dark { 0.098 } else { 0.115 };
        Color::oklch(l, c, hue)
    }

    /// Mindmap 缩进引导竖线色。
    pub fn guide_for_hue(self, hue: f64) -> Color {
        Color::oklch(
            if self.dark { 0.39 } else { 0.855 },
            if self.dark { 0.045 } else { 0.038 },
            hue,
        )
    }

    /// Mindmap 根节点底部分隔线色（自定义根色相时同步着色）。
    pub fn rule_for_hue(self, hue: f64) -> Color {
        Color::oklch(
            if self.dark { 0.48 } else { 0.76 },
            if self.dark { 0.08 } else { 0.085 },
            hue,
        )
    }

    /// 语义形状的极克制宣纸淡彩填充与品牌色描边（保留辨识度而不喧宾夺主）。
    pub fn semantic_tint(self, accent: Accent) -> (Color, Color) {
        match accent {
            Accent::Amber => return (self.note_fill, self.note_stroke),
            Accent::Teal => return (self.actor_fill, self.actor_icon),
            _ => {}
        }
        let hue = accent.hue();
        let fill = Color::oklch(
            if self.dark { 0.285 } else { 0.974 },
            if self.dark { 0.028 } else { 0.016 },
            hue,
        );
        let stroke = Color::oklch(
            if self.dark { 0.69 } else { 0.57 },
            if self.dark { 0.098 } else { 0.095 },
            hue,
        );
        (fill, stroke)
    }

    /// Flowchart 默认语义节点配色：起止胶囊/圆/云用淡蓝、判断菱形/六边形用淡琥珀、
    /// 数据库圆柱用淡青绿、文档/切角卡用淡靛紫、梯形/手动输入用淡翠绿、延迟用淡玫红、
    /// 注释用便签暖底、纯文字无底无框。
    pub fn flowchart_semantic_node(self, shape: Shape) -> (Color, Color) {
        match shape {
            Shape::Stadium | Shape::Circle | Shape::DoubleCircle | Shape::Cloud => {
                self.semantic_tint(Accent::Blue)
            }
            Shape::Diamond | Shape::Hexagon => self.semantic_tint(Accent::Amber),
            Shape::Cylinder => self.semantic_tint(Accent::Teal),
            Shape::Document | Shape::NotchedRectangle => self.semantic_tint(Accent::Indigo),
            Shape::Trapezoid | Shape::TrapezoidReverse | Shape::ManualInput => {
                self.semantic_tint(Accent::Emerald)
            }
            Shape::Delay => self.semantic_tint(Accent::Rose),
            Shape::Comment => (self.note_fill, self.note_stroke),
            Shape::Text => (Color::TRANSPARENT, Color::TRANSPARENT),
            _ => (self.card_fill, self.card_stroke),
        }
    }

    /// 按自定义 `classDef`/`style` 调和 Flowchart 节点颜色：
    /// 保留用户色相；浅色下尊重显式 CSS 并保证文本对比度，深色下自动调和亮底色以融入暗色画布。
    pub fn flowchart_node_colors(self, shape: Shape, style: &Style) -> (Color, Color, Color) {
        let (default_fill, default_stroke) = self.flowchart_semantic_node(shape);
        let raw_fill = style.fill.as_deref().and_then(Color::parse_css);
        let raw_stroke = style.stroke.as_deref().and_then(Color::parse_css);
        let raw_text = style.color.as_deref().and_then(Color::parse_css);

        let fill = match raw_fill {
            Some(c) if self.dark && c.a >= 0.15 && c.relative_luminance() > 0.35 => {
                Color::oklch(0.285, 0.044, c.hue()).with_alpha(c.a)
            }
            Some(c) => c,
            None => default_fill,
        };
        let stroke = match raw_stroke {
            Some(c) if self.dark && c.a >= 0.15 && c.relative_luminance() < 0.18 => {
                Color::oklch(0.60, 0.095, c.hue()).with_alpha(c.a)
            }
            Some(c) => c,
            None => raw_fill.map_or(default_stroke, |c| {
                Color::oklch(if self.dark { 0.56 } else { 0.66 }, 0.085, c.hue())
            }),
        };
        let text = match raw_text {
            Some(c) if !self.dark => c,
            Some(c) => {
                if fill.a >= 0.15 && c.contrast_ratio(fill) >= 4.5 {
                    c
                } else {
                    self.contrast_text(fill)
                }
            }
            None => {
                if raw_fill.is_some() && fill.a >= 0.15 && self.text.contrast_ratio(fill) < 4.5 {
                    self.contrast_text(fill)
                } else {
                    self.text
                }
            }
        };
        (fill, stroke, text)
    }

    /// Flowchart Subgraph 容器配色（支持 `style`/`classDef` 覆盖并保证标题可读）。
    pub fn flowchart_container_colors(self, style: &Style) -> (Color, Color, Color) {
        self.flowchart_container_colors_at_depth(style, 0)
    }

    /// 按嵌套深度微调 Flowchart Subgraph 表面填充与描边对比度（深度 0 与原单层配色逐字节一致）。
    pub fn flowchart_container_colors_at_depth(
        self,
        style: &Style,
        depth: usize,
    ) -> (Color, Color, Color) {
        let raw_fill = style.fill.as_deref().and_then(Color::parse_css);
        let raw_stroke = style.stroke.as_deref().and_then(Color::parse_css);
        let raw_text = style.color.as_deref().and_then(Color::parse_css);

        let default_fill = if depth == 0 {
            self.container_fill
        } else {
            let step = (depth.min(6)) as f64;
            if self.dark {
                Color::oklch((0.235 + step * 0.020).min(0.35), 0.005, 80.0)
            } else {
                Color::oklch((0.958 - step * 0.018).max(0.875), 0.006, 80.0)
            }
        };
        let default_stroke = if depth == 0 {
            self.container_stroke
        } else {
            let step = (depth.min(6)) as f64;
            if self.dark {
                Color::oklch((0.365 + step * 0.030).min(0.55), 0.008, 80.0)
            } else {
                Color::oklch((0.835 - step * 0.032).max(0.66), 0.010, 80.0)
            }
        };

        let fill = match raw_fill {
            Some(c) if self.dark && c.a >= 0.15 && c.relative_luminance() > 0.35 => {
                Color::oklch(0.235, 0.026, c.hue()).with_alpha(c.a)
            }
            Some(c) => c,
            None => default_fill,
        };
        let stroke = match raw_stroke {
            Some(c) if self.dark && c.a >= 0.15 && c.relative_luminance() < 0.18 => {
                Color::oklch(0.54, 0.075, c.hue()).with_alpha(c.a)
            }
            Some(c) => c,
            None => default_stroke,
        };
        let title = match raw_text {
            Some(c) if !self.dark => c,
            Some(c) => {
                if fill.a >= 0.15 && c.contrast_ratio(fill) >= 4.5 {
                    c
                } else {
                    self.contrast_text(fill)
                }
            }
            None => {
                if raw_fill.is_some() && fill.a >= 0.15 {
                    if self.container_title.contrast_ratio(fill) >= 4.5 {
                        self.container_title
                    } else {
                        self.contrast_text(fill)
                    }
                } else {
                    self.container_title
                }
            }
        };
        (fill, stroke, title)
    }

    /// 按嵌套深度微调 Flowchart Subgraph 表头带填充色（深度 0 与 `container_header_fill` 一致）。
    pub fn container_header_fill_at_depth(self, depth: usize) -> Color {
        if depth == 0 {
            return self.container_header_fill;
        }
        let step = (depth.min(6)) as f64;
        if self.dark {
            Color::oklch((0.265 + step * 0.022).min(0.39), 0.007, 80.0)
        } else {
            Color::oklch((0.935 - step * 0.020).max(0.845), 0.008, 80.0)
        }
    }

    /// Class / ER 实体卡片视觉样式（统一表头着色带与纯净纸白正文区，支持 `classDef` 主题调和）。
    pub fn uml_card(self, style: Option<&Style>) -> CardStyle {
        let Some(style) = style else {
            return CardStyle {
                fill: self.surface_fill,
                header_fill: self.card_header_fill,
                stroke: self.card_stroke,
                text: self.text,
                divider: self.divider,
            };
        };
        let fill_hue = style
            .fill
            .as_deref()
            .and_then(Color::parse_css)
            .map(Color::hue);
        let stroke_hue = style
            .stroke
            .as_deref()
            .and_then(Color::parse_css)
            .map(Color::hue)
            .or(fill_hue);
        let text_hue = style
            .color
            .as_deref()
            .and_then(Color::parse_css)
            .map(Color::hue);

        let fill = fill_hue.map_or(self.surface_fill, |h| {
            Color::oklch(
                if self.dark { 0.258 } else { 0.986 },
                if self.dark { 0.022 } else { 0.012 },
                h,
            )
        });
        let header_fill = fill_hue.map_or(self.card_header_fill, |h| {
            Color::oklch(
                if self.dark { 0.302 } else { 0.946 },
                if self.dark { 0.036 } else { 0.028 },
                h,
            )
        });
        let stroke = stroke_hue.map_or(self.card_stroke, |h| {
            Color::oklch(
                if self.dark { 0.50 } else { 0.72 },
                if self.dark { 0.072 } else { 0.068 },
                h,
            )
        });
        let divider = stroke_hue.map_or(self.divider, |h| {
            Color::oklch(
                if self.dark { 0.38 } else { 0.85 },
                if self.dark { 0.038 } else { 0.032 },
                h,
            )
        });
        let text = text_hue.map_or(self.text, |h| {
            Color::oklch(
                if self.dark { 0.92 } else { 0.24 },
                if self.dark { 0.032 } else { 0.048 },
                h,
            )
        });
        CardStyle {
            fill,
            header_fill,
            stroke,
            text,
            divider,
        }
    }

    /// State 普通状态 / 复合状态卡片视觉样式。
    pub fn state_card(self, composite: bool, style: Option<&Style>) -> CardStyle {
        if !composite {
            return self.uml_card(style);
        }
        let Some(style) = style else {
            return CardStyle {
                fill: self.container_fill,
                header_fill: self.container_header_fill,
                stroke: self.container_stroke,
                text: self.text,
                divider: self.divider,
            };
        };
        let fill_hue = style
            .fill
            .as_deref()
            .and_then(Color::parse_css)
            .map(Color::hue);
        let stroke_hue = style
            .stroke
            .as_deref()
            .and_then(Color::parse_css)
            .map(Color::hue)
            .or(fill_hue);
        let text_hue = style
            .color
            .as_deref()
            .and_then(Color::parse_css)
            .map(Color::hue);

        let fill = fill_hue.map_or(self.container_fill, |h| {
            Color::oklch(
                if self.dark { 0.232 } else { 0.964 },
                if self.dark { 0.020 } else { 0.015 },
                h,
            )
        });
        let header_fill = fill_hue.map_or(self.container_header_fill, |h| {
            Color::oklch(
                if self.dark { 0.274 } else { 0.934 },
                if self.dark { 0.030 } else { 0.026 },
                h,
            )
        });
        let stroke = stroke_hue.map_or(self.container_stroke, |h| {
            Color::oklch(
                if self.dark { 0.48 } else { 0.74 },
                if self.dark { 0.065 } else { 0.058 },
                h,
            )
        });
        let divider = stroke_hue.map_or(self.divider, |h| {
            Color::oklch(
                if self.dark { 0.37 } else { 0.85 },
                if self.dark { 0.032 } else { 0.028 },
                h,
            )
        });
        let text = text_hue.map_or(self.text, |h| {
            Color::oklch(
                if self.dark { 0.92 } else { 0.24 },
                if self.dark { 0.032 } else { 0.048 },
                h,
            )
        });
        CardStyle {
            fill,
            header_fill,
            stroke,
            text,
            divider,
        }
    }

    /// 协调强调色微徽章配色。
    pub fn badge(self, accent: Accent) -> BadgeStyle {
        let hue = accent.hue();
        let warm = accent == Accent::Amber;
        BadgeStyle {
            fill: Color::oklch(
                if self.dark { 0.312 } else { 0.936 },
                if self.dark { 0.046 } else { 0.036 },
                hue,
            ),
            border: Color::oklch(
                if self.dark { 0.44 } else { 0.835 },
                if self.dark { 0.062 } else { 0.056 },
                hue,
            ),
            text: Color::oklch(
                if self.dark {
                    if warm { 0.84 } else { 0.83 }
                } else if warm {
                    0.41
                } else {
                    0.42
                },
                if self.dark { 0.095 } else { 0.115 },
                hue,
            ),
        }
    }

    /// ER 图 `PK` / `FK` / `UK` 键列微徽章配色。
    pub fn er_key_badge(self, key: ErKey) -> BadgeStyle {
        match key {
            ErKey::Primary => self.badge(Accent::Blue),
            ErKey::Foreign => self.badge(Accent::Teal),
            ErKey::Unique => self.badge(Accent::Indigo),
        }
    }

    /// Sequence 控制块左上角微角标配色。
    pub fn fragment_badge(self, kind: FragmentKind) -> BadgeStyle {
        match kind {
            FragmentKind::Alt | FragmentKind::Opt | FragmentKind::Rect => self.badge(Accent::Blue),
            FragmentKind::Loop => self.badge(Accent::Teal),
            FragmentKind::Par => self.badge(Accent::Indigo),
            FragmentKind::Critical => self.badge(Accent::Amber),
            FragmentKind::Break => self.badge(Accent::Rose),
        }
    }

    /// 根据背景明度挑选高对比度前景文字色（深色饱和品牌色优先清透亮白，浅色底使用深墨）。
    pub fn contrast_text(self, background: Color) -> Color {
        if background.a < 0.15 {
            return self.text;
        }
        let dark_ink = Color::oklch(0.18, 0.014, 255.0);
        let light_ink = Color::oklch(0.975, 0.004, 255.0);
        let light_ratio = light_ink.contrast_ratio(background);
        let dark_ratio = dark_ink.contrast_ratio(background);
        if background.relative_luminance() <= 0.30 && light_ratio >= 4.2 {
            light_ink
        } else if dark_ratio >= light_ratio {
            dark_ink
        } else {
            light_ink
        }
    }

    /// 绘制统一画布底板：1 px 细腻外描边 + 统一圆角表面色（两层同心 `RoundedRect`）。
    pub fn push_canvas(self, primitives: &mut Vec<Primitive>, width: f64, height: f64) {
        let outer_r = CANVAS_RADIUS.min(width / 2.0).min(height / 2.0);
        primitives.push(Primitive::RoundedRect {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width,
                height,
            },
            radius: outer_r,
            color: self.canvas_border,
        });
        let inset = CANVAS_BORDER_WIDTH;
        if width > inset * 2.0 && height > inset * 2.0 {
            let inner_w = width - inset * 2.0;
            let inner_h = height - inset * 2.0;
            let inner_r = (CANVAS_RADIUS - inset)
                .max(0.0)
                .min(inner_w / 2.0)
                .min(inner_h / 2.0);
            primitives.push(Primitive::RoundedRect {
                rect: Rect {
                    x: inset,
                    y: inset,
                    width: inner_w,
                    height: inner_h,
                },
                radius: inner_r,
                color: self.canvas_bg,
            });
        }
    }

    /// 插入统一画布底板至 `primitives` 开头（供先排布后补背景的布局使用）。
    pub fn prepend_canvas(self, primitives: &mut Vec<Primitive>, width: f64, height: f64) {
        let mut canvas = Vec::with_capacity(2);
        self.push_canvas(&mut canvas, width, height);
        primitives.splice(0..0, canvas);
    }

    /// 识别画布底板图元（用于 Flowchart Subgraph 合成时剔除子场景画布但不误删卡片微影/胶囊）。
    pub fn is_canvas_primitive(primitive: &Primitive, scene_width: f64, scene_height: f64) -> bool {
        matches!(
            primitive,
            Primitive::RoundedRect { rect, .. }
                if rect.x <= CANVAS_BORDER_WIDTH + 0.01
                    && rect.y <= CANVAS_BORDER_WIDTH + 0.01
                    && rect.width >= scene_width - CANVAS_BORDER_WIDTH * 2.0 - 0.5
                    && rect.height >= scene_height - CANVAS_BORDER_WIDTH * 2.0 - 0.5
        )
    }

    /// Papyrus 采用平实、克制的纸面书卷风格，不绘制浮雕卡片阴影。
    pub fn push_card_shadow(self, _primitives: &mut Vec<Primitive>, _rect: Rect, _shape: Shape) {}

    /// 在卡片顶部内侧绘制与圆角贴合的表头着色带与分隔细线（不使用 `Shape::Container`）。
    pub fn push_card_header_band(
        primitives: &mut Vec<Primitive>,
        card_rect: Rect,
        header_height: f64,
        fill: Color,
        divider: Color,
    ) {
        let inset = 0.65;
        let band_w = (card_rect.width - inset * 2.0).max(0.0);
        let band_h = (header_height - inset).max(0.0);
        if band_w > 2.0 && band_h > 2.0 {
            let band_rect = Rect {
                x: card_rect.x + inset,
                y: card_rect.y + inset,
                width: band_w,
                height: band_h,
            };
            let radius = (CARD_RADIUS - inset).max(0.0).min(band_w / 2.0).min(band_h);
            // 使用非标准形状（Subroutine）以保留跨 FFI 线协议的顶部双圆角自定义轮廓，且绝不误用 Shape::Container。
            primitives.push(Primitive::GraphShape {
                rect: band_rect,
                shape: Shape::Subroutine,
                outline: top_rounded_rect_outline(band_rect, radius),
                details: Vec::new(),
                fill,
                stroke: Color::TRANSPARENT,
                stroke_width: 0.0,
            });
        }
        primitives.push(Primitive::Line {
            from: Point {
                x: card_rect.x + inset,
                y: card_rect.y + header_height,
            },
            to: Point {
                x: card_rect.x + card_rect.width - inset,
                y: card_rect.y + header_height,
            },
            width: DIVIDER_WIDTH,
            color: divider,
        });
    }

    /// 绘制带柔和底色与微细描边的圆角胶囊边标签（保留透明 `LabelBackground` 以兼容点击命中）。
    pub fn push_edge_label_pill(self, primitives: &mut Vec<Primitive>, edge_id: usize, rect: Rect) {
        let radius = if rect.height <= 26.0 {
            (rect.height / 2.0).min(rect.width / 2.0)
        } else {
            8.0_f64.min(rect.height / 2.0).min(rect.width / 2.0)
        };
        push_bordered_pill(
            primitives,
            rect,
            radius,
            self.edge_label_bg,
            self.edge_label_border,
            0.85,
        );
        primitives.push(Primitive::LabelBackground {
            edge_id,
            rect,
            color: Color::TRANSPARENT,
        });
    }

    /// 绘制与画布底色柔和融合的无外框圆角光晕边标签（保留透明 `LabelBackground` 以兼容点击命中）。
    ///
    /// 供流程图样条曲线边使用：干净打断底下经过的样条线段，不绘制描边外框，
    /// 浅色/深色主题下 `edge_label_text` 对光晕底对比度均远超 5.5。
    pub fn push_edge_label_halo(self, primitives: &mut Vec<Primitive>, edge_id: usize, rect: Rect) {
        let radius = 6.0_f64.min(rect.width / 2.0).min(rect.height / 2.0);
        primitives.push(Primitive::RoundedRect {
            rect,
            radius,
            color: self.canvas_bg,
        });
        primitives.push(Primitive::LabelBackground {
            edge_id,
            rect,
            color: Color::TRANSPARENT,
        });
    }

    /// 绘制圆角胶囊微徽章（用于 ER PK/FK/UK 与 Sequence Fragment 角标）。
    pub fn push_badge(primitives: &mut Vec<Primitive>, rect: Rect, radius: f64, style: BadgeStyle) {
        let radius = radius.min(rect.width / 2.0).min(rect.height / 2.0);
        push_bordered_pill(primitives, rect, radius, style.fill, style.border, 0.8);
    }

    /// 图表系列协调强调色（用于 `pie` 扇区、`quadrantChart` 数据点等）。
    /// 前 3 项直接对应 Papyrus 品牌丝带（钴蓝 → 青绿 → 暖橙），超出 6 项平滑步进色相与明度。
    pub fn chart_series_color(self, index: usize) -> Color {
        let base_idx = index % ACCENT_HUES.len();
        let cycle = index / ACCENT_HUES.len();
        let base_hue = ACCENT_HUES[base_idx];
        let hue = (base_hue + (cycle as f64) * 23.0).rem_euclid(360.0);
        let warm = (hue - 56.0).abs().min(360.0 - (hue - 56.0).abs()) < 26.0;
        let base_l: f64 = if self.dark {
            if warm { 0.72 } else { 0.64 }
        } else if warm {
            0.66
        } else {
            0.52
        };
        let step_l = match cycle % 3 {
            0 => 0.0,
            1 => {
                if self.dark {
                    -0.09
                } else {
                    0.09
                }
            }
            _ => {
                if self.dark {
                    0.08
                } else {
                    -0.08
                }
            }
        };
        let l = (base_l + step_l).clamp(0.44, 0.78);
        let c = if self.dark { 0.122 } else { 0.132 };
        Color::oklch(l, c, hue)
    }

    /// 四象限极克制低饱和微底色：0=Q1(右上淡翠绿)、1=Q2(左上淡蓝)、2=Q3(左下淡中性灰)、3=Q4(右下淡琥珀)。
    pub fn quadrant_fill(self, quadrant_index: usize) -> Color {
        match quadrant_index {
            0 => Color::oklch(
                if self.dark { 0.228 } else { 0.968 },
                if self.dark { 0.022 } else { 0.016 },
                Accent::Emerald.hue(),
            ),
            1 => Color::oklch(
                if self.dark { 0.230 } else { 0.968 },
                if self.dark { 0.024 } else { 0.018 },
                Accent::Blue.hue(),
            ),
            2 => Color::oklch(
                if self.dark { 0.214 } else { 0.966 },
                if self.dark { 0.008 } else { 0.005 },
                255.0,
            ),
            _ => Color::oklch(
                if self.dark { 0.232 } else { 0.972 },
                if self.dark { 0.022 } else { 0.018 },
                Accent::Amber.hue(),
            ),
        }
    }

    /// 甘特图任务条配色（返回 `(fill, stroke, text)`），清晰区分 `crit` / `active` / `done` / `default`。
    pub fn gantt_bar_colors(
        self,
        accent: Accent,
        active: bool,
        done: bool,
        crit: bool,
    ) -> (Color, Color, Color) {
        let (fill, stroke) = if crit && done {
            (
                Color::oklch(
                    if self.dark { 0.34 } else { 0.84 },
                    if self.dark { 0.058 } else { 0.055 },
                    Accent::Rose.hue(),
                ),
                Color::oklch(
                    if self.dark { 0.50 } else { 0.68 },
                    0.08,
                    Accent::Rose.hue(),
                ),
            )
        } else if crit {
            (
                Color::oklch(
                    if self.dark { 0.61 } else { 0.54 },
                    if self.dark { 0.145 } else { 0.165 },
                    Accent::Rose.hue(),
                ),
                Color::oklch(
                    if self.dark { 0.72 } else { 0.45 },
                    if self.dark { 0.14 } else { 0.16 },
                    Accent::Rose.hue(),
                ),
            )
        } else if active {
            (
                Color::oklch(
                    if self.dark { 0.63 } else { 0.56 },
                    if self.dark { 0.135 } else { 0.145 },
                    Accent::Blue.hue(),
                ),
                Color::oklch(
                    if self.dark { 0.74 } else { 0.47 },
                    if self.dark { 0.13 } else { 0.14 },
                    Accent::Blue.hue(),
                ),
            )
        } else if done {
            (
                Color::oklch(
                    if self.dark { 0.32 } else { 0.875 },
                    if self.dark { 0.014 } else { 0.012 },
                    255.0,
                ),
                Color::oklch(
                    if self.dark { 0.44 } else { 0.76 },
                    if self.dark { 0.018 } else { 0.016 },
                    255.0,
                ),
            )
        } else {
            let hue = accent.hue();
            let warm = accent == Accent::Amber;
            (
                Color::oklch(
                    if self.dark {
                        if warm { 0.68 } else { 0.60 }
                    } else if warm {
                        0.68
                    } else {
                        0.51
                    },
                    if self.dark { 0.112 } else { 0.125 },
                    hue,
                ),
                Color::oklch(
                    if self.dark { 0.74 } else { 0.43 },
                    if self.dark { 0.112 } else { 0.125 },
                    hue,
                ),
            )
        };
        let text = self.contrast_text(fill);
        (fill, stroke, text)
    }

    /// 用户旅程分值（`0..=5`）对应的语义点缀色：高分翠绿、中分琥珀、低分玫红。
    pub fn journey_score_accent(score: f64) -> Accent {
        if score >= 4.0 {
            Accent::Emerald
        } else if score >= 2.5 {
            Accent::Amber
        } else {
            Accent::Rose
        }
    }

    /// 用户旅程分值对应的主点缀实心色（用于迷你分值条与情绪曲线点）。
    pub fn journey_score_color(self, score: f64) -> Color {
        let accent = Self::journey_score_accent(score);
        let hue = accent.hue();
        let warm = accent == Accent::Amber;
        let l = if self.dark {
            if warm { 0.72 } else { 0.66 }
        } else if warm {
            0.66
        } else {
            0.54
        };
        let c = if self.dark { 0.125 } else { 0.138 };
        Color::oklch(l, c, hue)
    }

    /// 中性微徽章配色（用于看板 Low/Very Low 优先级、ticket 胶囊等）。
    pub fn neutral_badge(self) -> BadgeStyle {
        BadgeStyle {
            fill: self.container_header_fill,
            border: self.container_stroke,
            text: self.text_secondary,
        }
    }

    /// 柔和书卷分组容器配色（用于看板列表头带、矩形树图分组容器等）：返回 `(fill, header_fill, stroke)`。
    pub fn accent_container(self, accent: Accent) -> (Color, Color, Color) {
        let hue = accent.hue();
        let fill = Color::oklch(
            if self.dark { 0.238 } else { 0.968 },
            if self.dark { 0.010 } else { 0.008 },
            hue,
        );
        let header_fill = Color::oklch(
            if self.dark { 0.275 } else { 0.948 },
            if self.dark { 0.022 } else { 0.018 },
            hue,
        );
        let stroke = Color::oklch(
            if self.dark { 0.42 } else { 0.82 },
            if self.dark { 0.042 } else { 0.038 },
            hue,
        );
        (fill, header_fill, stroke)
    }

    /// 矩形树图叶子块宣纸淡彩配色（按同组序号微调明度，克制清透不泛蓝）：返回 `(fill, stroke)`。
    pub fn treemap_leaf_colors(self, accent: Accent, index: usize) -> (Color, Color) {
        let hue = accent.hue();
        let step = (index % 4) as f64;
        let fill = Color::oklch(
            if self.dark {
                0.275 + step * 0.014
            } else {
                0.958 - step * 0.012
            },
            if self.dark { 0.026 } else { 0.020 },
            hue,
        );
        let stroke = Color::oklch(
            if self.dark { 0.44 } else { 0.79 },
            if self.dark { 0.048 } else { 0.044 },
            hue,
        );
        (fill, stroke)
    }

    /// 协调点缀色卡片样式（用于需求卡片、C4 内部系统/容器/组件卡等）：纸白正文 + 轻柔书卷表头带。
    pub fn accent_card(self, accent: Accent) -> CardStyle {
        let hue = accent.hue();
        CardStyle {
            fill: self.surface_fill,
            header_fill: Color::oklch(
                if self.dark { 0.285 } else { 0.962 },
                if self.dark { 0.022 } else { 0.015 },
                hue,
            ),
            stroke: Color::oklch(
                if self.dark { 0.44 } else { 0.79 },
                if self.dark { 0.048 } else { 0.042 },
                hue,
            ),
            text: self.text,
            divider: Color::oklch(
                if self.dark { 0.36 } else { 0.88 },
                if self.dark { 0.022 } else { 0.018 },
                hue,
            ),
        }
    }

    /// 克制中性灰阶卡片样式（用于 C4 外部系统 `*_Ext` 与通用中性卡）。
    pub fn neutral_card(self) -> CardStyle {
        CardStyle {
            fill: self.container_fill,
            header_fill: self.container_header_fill,
            stroke: self.container_stroke,
            text: self.text,
            divider: self.divider,
        }
    }
}

pub(crate) fn push_bordered_pill(
    primitives: &mut Vec<Primitive>,
    rect: Rect,
    radius: f64,
    fill: Color,
    border: Color,
    border_width: f64,
) {
    let radius = radius.max(0.0).min(rect.width / 2.0).min(rect.height / 2.0);
    primitives.push(Primitive::RoundedRect {
        rect,
        radius,
        color: border,
    });
    if rect.width > border_width * 2.0 && rect.height > border_width * 2.0 {
        let inner_w = rect.width - border_width * 2.0;
        let inner_h = rect.height - border_width * 2.0;
        let inner_r = (radius - border_width)
            .max(0.0)
            .min(inner_w / 2.0)
            .min(inner_h / 2.0);
        primitives.push(Primitive::RoundedRect {
            rect: Rect {
                x: rect.x + border_width,
                y: rect.y + border_width,
                width: inner_w,
                height: inner_h,
            },
            radius: inner_r,
            color: fill,
        });
    }
}

/// 顶部双圆角、底部平直的多边形轮廓，用于贴合卡片圆角的表头着色带。
pub fn top_rounded_rect_outline(r: Rect, radius: f64) -> Vec<Point> {
    let (x, y, w, h) = (r.x, r.y, r.width, r.height);
    let radius = radius.max(0.0).min(w / 2.0).min(h);
    let mut points = Vec::with_capacity(28);
    // 左上圆角（180° -> 270°）
    for step in 0..=12 {
        let theta = (180.0 + step as f64 * 7.5).to_radians();
        points.push(Point {
            x: x + radius + radius * theta.cos(),
            y: y + radius + radius * theta.sin(),
        });
    }
    // 右上圆角（270° -> 360°）
    for step in 0..=12 {
        let theta = (-90.0 + step as f64 * 7.5).to_radians();
        points.push(Point {
            x: x + w - radius + radius * theta.cos(),
            y: y + radius + radius * theta.sin(),
        });
    }
    // 底部直角
    points.push(Point { x: x + w, y: y + h });
    points.push(Point { x, y: y + h });
    points
}

/// 顶部平直、底部双圆角的多边形轮廓，用于 `xychart-beta` 负值柱体。
pub fn bottom_rounded_rect_outline(r: Rect, radius: f64) -> Vec<Point> {
    let (x, y, w, h) = (r.x, r.y, r.width, r.height);
    let radius = radius.max(0.0).min(w / 2.0).min(h);
    let mut points = Vec::with_capacity(28);
    // 顶部直角
    points.push(Point { x, y });
    points.push(Point { x: x + w, y });
    // 右下圆角（0° -> 90°）
    for step in 0..=12 {
        let theta = (step as f64 * 7.5).to_radians();
        points.push(Point {
            x: x + w - radius + radius * theta.cos(),
            y: y + h - radius + radius * theta.sin(),
        });
    }
    // 左下圆角（90° -> 180°）
    for step in 0..=12 {
        let theta = (90.0 + step as f64 * 7.5).to_radians();
        points.push(Point {
            x: x + radius + radius * theta.cos(),
            y: y + h - radius + radius * theta.sin(),
        });
    }
    points
}
