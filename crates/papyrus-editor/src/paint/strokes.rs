//! Cached control points live in block-local logical coordinates.
//! Translation and ink are intentionally absent from the key.
use super::*;
use papyrus_theme::ResolvedTheme;
use std::collections::BTreeMap;

const LIMIT: usize = 512;
#[derive(Clone, Copy, Ord, PartialOrd, PartialEq, Eq)]
struct Key {
    anchor: u64,
    version: u32,
    level: u8,
    segment: i64,
    step: u32,
    deviation: u32,
    dpi: u32,
}
#[derive(Clone, Copy)]
struct Cubic {
    from: f32,
    to: f32,
    tick: u64,
}
#[derive(Default)]
pub(crate) struct Cache {
    entries: BTreeMap<Key, Cubic>,
    tick: u64,
    pub hits: usize,
    pub misses: usize,
}

fn displacement(seed: u64, index: i64, amp: f32) -> f32 {
    let mut x = seed.wrapping_add((index as u64).wrapping_mul(0x9e3779b97f4a7c15));
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    let t = ((x ^ (x >> 31)) >> 40) as f32 / 16777215.;
    (2. * t - 1.) * amp
}

impl Cache {
    fn controls(&mut self, key: Key) -> Cubic {
        self.tick += 1;
        if let Some(curve) = self.entries.get_mut(&key) {
            self.hits += 1;
            curve.tick = self.tick;
            return *curve;
        }
        self.misses += 1;
        let seed = key.anchor ^ (u64::from(key.version) << 40) ^ (u64::from(key.level) << 56);
        let amp = f32::from_bits(key.deviation);
        let curve = Cubic {
            from: displacement(seed, key.segment, amp),
            to: displacement(seed, key.segment + 1, amp),
            tick: self.tick,
        };
        if self.entries.len() >= LIMIT {
            // Evict a batch rather than scanning all 512 entries on every miss.
            let cutoff = self.tick.saturating_sub((LIMIT * 3 / 4) as u64);
            self.entries.retain(|_, entry| entry.tick > cutoff);
        }
        self.entries.insert(key, curve);
        curve
    }

    pub(super) fn draw(
        &mut self,
        window: &mut Window,
        region: Region,
        theme: &ResolvedTheme,
        scale: f32,
    ) {
        let Region {
            bounds,
            offset,
            anchor,
            depth,
        } = region;
        let vertical = depth > 0;
        let style = if vertical {
            theme.strokes.quote
        } else {
            theme.strokes.divider
        };
        let color = if vertical {
            theme.document.blockquote_border
        } else {
            theme.ink.rule
        };
        let width = px(style.width_px * scale);
        let amp = (style.amplitude_px * scale).min(0.35);
        let step = 80. * scale;
        let dpi = window.scale_factor();
        let viewport = window.content_mask().bounds;
        let rect = bounds.intersect(&viewport);
        if rect.size.width <= px(0.) || rect.size.height <= px(0.) {
            return;
        }
        let (a, b) = if vertical {
            (rect.top() - bounds.top(), rect.bottom() - bounds.top())
        } else {
            (rect.left() - bounds.left(), rect.right() - bounds.left())
        };
        let step64 = f64::from(step);
        let local = offset.rem_euclid(step64);
        let first = ((offset + f64::from(f32::from(a))) / step64).floor() as i64;
        let last = ((offset + f64::from(f32::from(b))) / step64).ceil() as i64;
        let mut path = PathBuilder::stroke(width);
        for i in first..last {
            let curve = self.controls(Key {
                anchor,
                version: theme.strokes.version,
                level: depth,
                segment: i,
                step: step.to_bits(),
                deviation: amp.to_bits(),
                dpi: dpi.to_bits(),
            });
            let start = (i - (offset / step64).floor() as i64) as f32 * step - local as f32;
            let xy = |along: f32, normal: f32| {
                if vertical {
                    point(
                        bounds.left() + width * 0.5 + px(amp + normal),
                        bounds.top() + px(along),
                    )
                } else {
                    point(
                        bounds.left() + px(along),
                        bounds.top() + bounds.size.height * 0.5 + px(normal),
                    )
                }
            };
            if i == first {
                path.move_to(xy(start, curve.from));
            }
            path.cubic_bezier_to(
                xy(start + step, curve.to),
                xy(start + step / 3., curve.from),
                xy(start + step * 2. / 3., curve.to),
            );
        }
        if let Ok(path) = path.build() {
            window.with_content_mask(Some(ContentMask { bounds: rect }), |window| {
                window.paint_path(path, super::paper::tint(color, style.opacity))
            });
        }
    }
}
pub(super) struct Region {
    pub bounds: Bounds<Pixels>,
    pub offset: f64,
    pub anchor: u64,
    pub depth: u8,
}

#[cfg(test)]
#[core::prelude::v1::test]
fn segments_are_continuous_deterministic_and_bounded() {
    let mut cache = Cache::default();
    let mut key = Key {
        anchor: 17,
        version: 1,
        level: 1,
        segment: 0,
        step: 80f32.to_bits(),
        deviation: 0.35f32.to_bits(),
        dpi: 1.25f32.to_bits(),
    };
    let first = cache.controls(key);
    for i in 0..1024 {
        key.segment = i;
        let a = cache.controls(key);
        let b = cache.controls(Key {
            segment: i + 1,
            ..key
        });
        assert_eq!(a.to, b.from);
        assert!(a.from.abs() <= 0.35 && a.to.abs() <= 0.35);
    }
    assert!((LIMIT * 3 / 4..=LIMIT).contains(&cache.entries.len()));
    assert!(cache.hits >= 1024);
    key.segment = 0;
    assert_eq!(cache.controls(key).to, first.to);
    assert_ne!(cache.controls(Key { level: 2, ..key }).to, first.to);
    assert!(LIMIT * std::mem::size_of::<(Key, Cubic)>() < 8 * 1024 * 1024);
}
