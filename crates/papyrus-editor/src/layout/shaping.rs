//! Reuse glyphs and line breaks only. Positions, source maps, hit targets,
//! decorations and selections are recomputed against the current snapshot.
use super::{
    Inline, Pixels, PreviewRow, Range, ShapedLine, TextRun, Window, slice_runs,
    with_keycap_emoji_runs,
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    rc::Rc,
};

const SLOTS: usize = 128;

#[derive(Default)]
pub(crate) struct ShapeCache {
    slots: Vec<Option<Entry>>,
}

impl ShapeCache {
    pub(crate) fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

struct Entry {
    text: String,
    runs: Vec<TextRun>,
    font_size: Pixels,
    width: f32,
    scale: f32,
    breaks: bool,
    geometry: Rc<Geometry>,
}

pub(super) struct Geometry {
    pub ranges: Vec<Range<usize>>,
    pub fragments: Vec<ShapedLine>,
}

pub(super) fn geometry(
    line: &PreviewRow,
    wrap_width: f32,
    breaks: bool,
    inline: &[Inline],
    w: &Window,
    cache: Option<&mut ShapeCache>,
) -> Rc<Geometry> {
    // Keep transient composition, formula boxes and pathological rows out.
    let slot = cache
        .filter(|_| inline.is_empty() && line.text.len() <= 1024 && line.runs.len() <= 16)
        .map(|cache| {
            let mut hash = DefaultHasher::new();
            line.text.hash(&mut hash);
            if cache.slots.is_empty() {
                cache.slots.resize_with(SLOTS, || None);
            }
            &mut cache.slots[hash.finish() as usize % SLOTS]
        });
    if let Some(Some(entry)) = slot.as_deref()
        && entry.text == line.text
        && entry.font_size == line.font_size
        && entry.width == wrap_width
        && entry.scale == w.scale_factor()
        && entry.breaks == breaks
        && entry.runs == line.runs
    {
        return entry.geometry.clone();
    }
    let shape = line.shape(w);
    // GPUI x_for_index scans from the beginning. Build this lookup once
    // per paragraph so wrapping a long line does not become quadratic.
    let glyphs: Vec<_> = shape.runs.iter().flat_map(|r| r.glyphs.iter()).collect();
    let measure = |i: usize| {
        f32::from(
            glyphs
                .get(glyphs.partition_point(|g| g.index < i))
                .map_or(shape.width, |g| g.position.x),
        )
    };
    let mut ranges = vec![];
    let mut start = 0;
    for stop in line
        .text
        .match_indices("<br>")
        .filter(|_| breaks)
        .map(|(i, _)| i)
        .chain(std::iter::once(line.text.len()))
    {
        let segment = &line.text[start..stop];
        let atoms = line
            .atoms()
            .into_iter()
            .chain(inline.iter().map(|i| i.display.clone()))
            .filter(|a| a.start >= start && a.end <= stop)
            .map(|a| a.start - start..a.end - start)
            .collect::<Vec<_>>();
        for part in papyrus_typeset::wrap(segment, wrap_width, &atoms, |i| measure(start + i)) {
            ranges.push(start + part.start..start + part.end);
        }
        start = stop + 4;
    }

    // A very long paragraph can produce thousands of fragments. In that
    // case shape directly into the visible rows without a second full vector.
    let fragments = if ranges.len() == 1 && ranges[0].len() == line.text.len() {
        vec![shape]
    } else if slot.is_some() && ranges.len() <= 4 {
        ranges
            .iter()
            .map(|range| shape_fragment(line, range, w))
            .collect()
    } else {
        Vec::new()
    };
    let geometry = Rc::new(Geometry { ranges, fragments });
    if let Some(slot) = slot
        && !geometry.fragments.is_empty()
    {
        *slot = Some(Entry {
            text: line.text.clone(),
            runs: line.runs.clone(),
            font_size: line.font_size,
            width: wrap_width,
            scale: w.scale_factor(),
            breaks,
            geometry: geometry.clone(),
        });
    }
    geometry
}

pub(super) fn shape_fragment(line: &PreviewRow, range: &Range<usize>, w: &Window) -> ShapedLine {
    let text = &line.text[range.clone()];
    let sliced = slice_runs(&line.runs, range.clone());
    let runs = with_keycap_emoji_runs(text, &sliced);
    w.text_system()
        .shape_line(text.to_string().into(), line.font_size, &runs, None)
}

#[gpui::test]
fn cache_key_preserves_text_style_width_and_breaks(cx: &mut gpui::TestAppContext) {
    let cx = cx.add_empty_window();
    cx.update(|w, _| {
        let mut cache = ShapeCache::default();
        let mut line = super::plain("中文文字<br>second".into(), &TextRun::default(), 16., 24.);
        let first = geometry(&line, 400., true, &[], w, Some(&mut cache));
        let hit = geometry(&line, 400., true, &[], w, Some(&mut cache));
        assert!(Rc::ptr_eq(&first, &hit));
        assert_eq!(hit.ranges.len(), 2);
        let literal = geometry(&line, 400., false, &[], w, Some(&mut cache));
        assert_eq!(literal.ranges.len(), 1);
        let narrow = geometry(&line, 70., false, &[], w, Some(&mut cache));
        assert!(!Rc::ptr_eq(&literal, &narrow));
        line.runs[0].font.weight = gpui::FontWeight::BOLD;
        let bold = geometry(&line, 70., false, &[], w, Some(&mut cache));
        assert!(!Rc::ptr_eq(&bold, &narrow));
        let uncached = geometry(&line, 70., false, &[], w, None);
        assert_eq!(bold.ranges, uncached.ranges);
        assert_eq!(bold.fragments.len(), uncached.ranges.len());
        for (a, range) in bold.fragments.iter().zip(&uncached.ranges) {
            let b = shape_fragment(&line, range, w);
            assert_eq!(a.text, b.text);
            assert_eq!(a.width, b.width);
        }
        let long = super::plain("中文段落".repeat(120), &TextRun::default(), 16., 24.);
        let wrapped = geometry(&long, 48., false, &[], w, Some(&mut cache));
        assert!(wrapped.ranges.len() > 4 && wrapped.fragments.is_empty());
    });
}

#[gpui::test]
fn keycap_emoji_routes_to_emoji_font_without_missing_box(cx: &mut gpui::TestAppContext) {
    let cx = cx.add_empty_window();
    cx.update(|w, _| {
        let mut run = TextRun::default();
        run.font.family = "Times New Roman".into();
        let line = super::plain("A 1\u{FE0F}\u{20E3} B".into(), &run, 16., 24.);
        let routed = with_keycap_emoji_runs(&line.text, &line.runs);
        assert_eq!(routed.len(), 3);
        assert_eq!(routed[1].font.family.as_ref(), "Segoe UI Emoji");
        let shaped = line.shape(w);
        assert!(!shaped.runs.is_empty());
        // Verify the keycap cluster shaped with non-zero glyph IDs.
        let kc_start = "A ".len();
        let kc_end = kc_start + "1\u{FE0F}\u{20E3}".len();
        let kc_glyphs: Vec<_> = shaped
            .runs
            .iter()
            .flat_map(|r| r.glyphs.iter())
            .filter(|g| g.index >= kc_start && g.index < kc_end)
            .collect();
        assert!(!kc_glyphs.is_empty(), "keycap emoji should emit glyphs");
        assert!(
            kc_glyphs.iter().all(|g| g.id.0 != 0),
            "keycap emoji should not produce .notdef box: {kc_glyphs:?}"
        );

        // Even when a style boundary splits `'1'` from `'\u{FE0F}\u{20E3}'`, the
        // keycap sequence coalesces into a single emoji run of matching total length.
        let split_text = "A 1\u{FE0F}\u{20E3} B";
        let split_runs = vec![
            TextRun {
                len: "A 1".len(),
                ..run.clone()
            },
            TextRun {
                len: "\u{FE0F}\u{20E3} B".len(),
                ..run.clone()
            },
        ];
        let coalesced = with_keycap_emoji_runs(split_text, &split_runs);
        assert_eq!(
            coalesced.iter().map(|r| r.len).sum::<usize>(),
            split_text.len()
        );
        assert_eq!(coalesced.len(), 3);
        assert_eq!(coalesced[1].len, "1\u{FE0F}\u{20E3}".len());
        assert_eq!(coalesced[1].font.family.as_ref(), "Segoe UI Emoji");
    });
}

#[gpui::test]
fn document_fonts_route_clusters_without_changing_offsets(cx: &mut gpui::TestAppContext) {
    use unicode_segmentation::UnicodeSegmentation;
    let cx = cx.add_empty_window();
    cx.update(|w, _| {
        let mut coverage = vec![0u64; 1024];
        let cp = '墨' as usize;
        coverage[cp / 64] |= 1 << (cp % 64);
        let roles = crate::DocumentFonts {
            body: true,
            code: true,
            bold: true,
            italic: true,
            coverage: coverage.into(),
        };
        let sample = "->=>!= === <= :: 墨e\u{301}👨‍👩‍👧‍👦𠮷";
        let mut run = TextRun::default();
        run.font.family = "JetBrains Mono".into();
        let mut line = super::plain(sample.into(), &run, 15., 24.);
        let old = line.text.clone();
        roles.route(&mut line);
        assert_eq!(line.text, old);
        let mut cursor = 0;
        let stops: Vec<_> = sample
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .chain([sample.len()])
            .collect();
        for item in &line.runs {
            cursor += item.len;
            assert!(stops.contains(&cursor));
        }
        assert_eq!(cursor, sample.len());
        assert_eq!(line.runs[1].font.family.as_ref(), "LXGW WenKai");
        assert!(
            line.runs
                .iter()
                .any(|r| r.font.family.as_ref() == "Segoe UI Emoji")
        );
        let mut split = super::plain("e\u{301}x".into(), &run, 15., 24.);
        split.runs[0].len = 1;
        split.runs.push(TextRun {
            len: 3,
            ..run.clone()
        });
        roles.route(&mut split);
        assert_eq!(split.runs[0].len, 3);
        assert_eq!(split.runs.iter().map(|r| r.len).sum::<usize>(), 4);
        let shape = line.shape(w);
        for (i, _) in sample.char_indices().take_while(|(_, c)| c.is_ascii()) {
            assert_eq!(shape.closest_index_for_x(shape.x_for_index(i)), i);
        }
    });
}
