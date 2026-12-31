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

use gpui::px;
use unicode_segmentation::UnicodeSegmentation;

/// Logical grapheme stops from the actual shaped advances. A merged
/// operator is divisible only inside one monospaced run of one style.
#[derive(Default, Clone)]
pub(crate) struct Stops(Rc<[(usize, Pixels)]>);

impl Stops {
    pub(crate) fn new(shape: &ShapedLine, runs: &[TextRun]) -> Self {
        let text = shape.text.as_str();
        let glyphs = shape
            .runs
            .iter()
            .flat_map(|r| r.glyphs.iter().map(|g| (g.index, g.position.x)));
        Self::from_advances(text, shape.width, runs, glyphs.collect())
    }
    fn from_advances(
        text: &str,
        width: Pixels,
        runs: &[TextRun],
        mut glyphs: Vec<(usize, Pixels)>,
    ) -> Self {
        if !glyphs.is_sorted_by_key(|g| g.0) {
            glyphs.sort_by_key(|g| g.0);
        }
        glyphs.dedup_by_key(|g| g.0);
        glyphs.push((text.len(), width));
        let mut stops = Vec::with_capacity(glyphs.len());
        let mut slot = 0;
        let mut styles = runs.iter();
        let mut style = styles.next();
        let mut limit = style.map_or(0, |r| r.len);
        for (byte, _) in text.grapheme_indices(true) {
            while byte >= limit && style.is_some() {
                style = styles.next();
                limit += style.map_or(0, |r| r.len);
            }
            while glyphs[slot].0 < byte {
                slot += 1;
            }
            let (end, mut x) = glyphs[slot];
            if byte != end && slot > 0 {
                let (start, left) = glyphs[slot - 1];
                if let Some(run) = style
                    && run.font.family.as_ref() == "JetBrains Mono"
                    && start >= limit - run.len
                    && end <= limit
                    && x > left
                    && text
                        .get(start..end)
                        .is_some_and(|op| op.bytes().all(|c| c.is_ascii_punctuation()))
                {
                    x = left + (x - left) * ((byte - start) as f32 / (end - start) as f32);
                }
            }
            stops.push((byte, x));
        }
        stops.push((text.len(), width));
        Self(stops.into())
    }
    pub(crate) fn x(&self, byte: usize) -> Pixels {
        let i = self.0.partition_point(|p| p.0 < byte);
        self.0
            .get(i)
            .or_else(|| self.0.last())
            .map_or(px(0.), |p| p.1)
    }
    pub(crate) fn intervals(
        &self,
        range: Range<usize>,
    ) -> impl Iterator<Item = Range<Pixels>> + '_ {
        let i = self.0.partition_point(|p| p.0 < range.start);
        self.0[i..]
            .windows(2)
            .take_while(move |g| g[1].0 <= range.end)
            .filter_map(|g| {
                let (a, b) = (g[0].1, g[1].1);
                (a != b).then_some(a.min(b)..a.max(b))
            })
    }
    pub(crate) fn nearest(&self, x: Pixels) -> usize {
        self.0
            .iter()
            .min_by_key(|p| (p.1 - x).abs())
            .map_or(0, |p| p.0)
    }
}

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
    pub maps: Vec<Stops>,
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
    let stops = Stops::new(&shape, &line.runs);
    let measure = |i| f32::from(stops.x(i));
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
    let maps = if fragments.len() == 1 {
        vec![stops]
    } else {
        fragments
            .iter()
            .zip(&ranges)
            .map(|(part, range)| Stops::new(part, &slice_runs(&line.runs, range.clone())))
            .collect()
    };
    let geometry = Rc::new(Geometry {
        ranges,
        fragments,
        maps,
    });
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
    shape_checked(text, line.font_size, &sliced, w)
}

pub(super) fn shape_checked(
    text: &str,
    size: Pixels,
    styles: &[TextRun],
    w: &Window,
) -> ShapedLine {
    let mut runs = with_keycap_emoji_runs(text, styles);
    let shape = |runs: &[TextRun]| {
        w.text_system()
            .shape_line(text.to_owned().into(), size, runs, None)
    };
    let original = shape(&runs);
    if !runs
        .iter()
        .any(|r| r.font.family.as_ref() == "JetBrains Mono")
    {
        return original;
    }
    let stops = Stops::new(&original, &runs);
    let mut start = 0;
    let mut retry = false;
    for i in 0..runs.len() {
        let run = &runs[i];
        let end = start + run.len;
        if run.font.family.as_ref() == "JetBrains Mono"
            && text.is_char_boundary(start)
            && text.is_char_boundary(end)
        {
            let a = stops.0.partition_point(|p| p.0 < start);
            let b = stops.0.partition_point(|p| p.0 <= end);
            if stops.0[a..b].windows(2).any(|pair| {
                pair[0].1 >= pair[1].1
                    && text.as_bytes()[pair[0].0..pair[1].0]
                        .iter()
                        .all(u8::is_ascii_punctuation)
            }) {
                runs.to_mut()[i].font.features = crate::fonts::operator_features(false);
                retry = true;
            }
        }
        start = end;
    }
    if retry { shape(&runs) } else { original }
}

#[test]
fn marker_geometry_does_not_fill_visual_gaps_or_code_boundaries() {
    let map = Stops(
        vec![
            (0, px(0.)),
            (1, px(8.)),
            (2, px(16.)),
            (3, px(40.)),
            (4, px(32.)),
            (5, px(24.)),
        ]
        .into(),
    );
    let bands = crate::paint::paper::bands(&[6..8, 9..11], &(6..11), &map);
    assert_eq!(bands, [px(0.)..px(16.), px(24.)..px(40.)]);
    let split = crate::paint::paper::bands(std::slice::from_ref(&(3..10)), &(6..8), &map);
    assert_eq!(split, [px(0.)..px(16.)]);
    assert!(crate::paint::paper::bands(std::slice::from_ref(&(99..100)), &(6..8), &map).is_empty());
}

#[test]
fn visual_union_merges_late_bridges_and_keeps_holes() {
    let make = |points: &[f32]| {
        Stops(
            points
                .iter()
                .enumerate()
                .map(|(byte, &x)| (byte, px(x)))
                .collect::<Vec<_>>()
                .into(),
        )
    };
    let marks = [0..1, 2..3, 4..5];
    let map = make(&[0., 10., 20., 30., 8., 22.]);
    let spans = crate::paint::paper::bands(&marks, &(0..5), &map);
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0], px(0.)..px(30.));
    let scrambled = make(&[62., 50., 0., 10., 20., 10., 43., 32.]);
    let separate = crate::paint::paper::bands(&[0..1, 2..3, 4..5, 6..7], &(0..7), &scrambled);
    assert_eq!(
        separate,
        [px(0.)..px(20.), px(32.)..px(43.), px(50.)..px(62.)]
    );
}

#[test]
fn merged_stops_are_local_to_a_single_style_and_never_split_unicode() {
    let mut run = TextRun {
        font: gpui::font("JetBrains Mono"),
        len: 3,
        ..Default::default()
    };
    let stops = Stops::from_advances(
        "===",
        px(27.),
        std::slice::from_ref(&run),
        vec![(0, px(0.))],
    );
    for i in 0..=3 {
        assert_eq!(stops.x(i), px(9. * i as f32));
        assert_eq!(stops.nearest(stops.x(i)), i);
    }
    let split = Stops::from_advances(
        "===",
        px(27.),
        &[
            TextRun {
                len: 1,
                ..run.clone()
            },
            TextRun {
                len: 2,
                ..run.clone()
            },
        ],
        vec![(0, px(0.))],
    );
    assert_eq!(split.x(1), px(27.));
    for text in ["e\u{301}", "👨‍👩‍👧‍👦", "1️⃣", "אב", "\u{fffc}"] {
        run.len = text.len();
        let map =
            Stops::from_advances(text, px(24.), std::slice::from_ref(&run), vec![(0, px(0.))]);
        assert_eq!(map.0.len(), text.graphemes(true).count() + 1);
        assert!(map.0.iter().all(|v| v.1 == px(0.) || v.1 == px(24.)));
    }
}

/// Exercise the registered DirectWrite faces, not the headless test backend.
#[cfg(feature = "native-smoke")]
impl crate::Editor {
    fn probe_bidi_markers(&mut self, w: &mut Window, cx: &mut gpui::Context<Self>) {
        let text = "中文 אבג middle e\u{301} مرحبا 42 ABC שלום 末";
        self.replace_document(crate::Document::new(text), w, cx);
        self.set_preview(false, cx);
        let state = self.layout_surface(
            gpui::Bounds::new(gpui::point(px(0.), px(0.)), gpui::size(px(1050.), px(320.))),
            w,
            cx,
        );
        let row = &state.rows[0];
        assert_eq!(row.shape.text.as_str(), text);
        let span = |s: &str| {
            let a = text.find(s).unwrap();
            a..a + s.len()
        };
        let marks = [span("אבג"), span("مرحبا"), span("שלום")];
        let visual = crate::paint::paper::bands(&marks, &(0..text.len()), &row.stops);
        assert_eq!(visual.len(), 3);
        for label in ["middle", "ABC", "中文", "末"] {
            let gap = span(label);
            let x = (row.stops.x(gap.start) + row.stops.x(gap.end)) * 0.5;
            assert!(
                visual.iter().all(|region| !region.contains(&x)),
                "unexpected coverage of {label}"
            );
        }
        for logical in &marks {
            for (byte, _) in text[logical.clone()].grapheme_indices(true) {
                let at = logical.start + byte;
                let x = row.stops.x(at);
                let index = row.hit(row.x(at as u64));
                assert_eq!(index, at as u64);
                assert!(visual.iter().any(|span| span.start <= x && x <= span.end));
            }
        }
        let start = marks[0].start as u64;
        let end = marks[2].end as u64;
        for (a, b) in [(start, end), (end, start)] {
            self.move_to(a, false, w, cx);
            self.move_to(b, true, w, cx);
            assert_eq!(
                self.document
                    .read(self.effective_copy_range().unwrap())
                    .unwrap(),
                &text[start as usize..end as usize]
            );
        }
        assert_eq!(self.document.prefix(512).unwrap(), text);
        assert_eq!(self.document.version(), 0);
        assert!(!self.document.can_undo() && !self.document.is_dirty());
        eprintln!(
            "BIDI GPUI bytes={} glyphs={} ranges={marks:?} visual={visual:?} gaps=4 hit=ok select=both source=ok",
            text.len(),
            row.shape.runs.iter().map(|r| r.glyphs.len()).sum::<usize>()
        );
    }

    pub fn probe_operators(&mut self, w: &mut Window, cx: &mut gpui::Context<Self>) {
        use gpui::{EntityInputHandler, FontStyle, px};
        let ops = "-> => != === <= :: !== >= ...";
        let mut run = TextRun {
            font: gpui::font("JetBrains Mono"),
            len: ops.len(),
            ..Default::default()
        };
        for scale in [1., 1.25, 1.5, 2.] {
            let mut signatures = Vec::new();
            for state in [None, Some(false), Some(true)] {
                run.font.features = state
                    .map(crate::fonts::operator_features)
                    .unwrap_or_default();
                let size = px(15. * scale);
                let shape =
                    w.text_system()
                        .shape_line(ops.into(), size, std::slice::from_ref(&run), None);
                let id = w.text_system().resolve_font(&run.font);
                let actual = w.text_system().get_font_for_id(id).unwrap();
                assert_eq!(actual.family.as_ref(), run.font.family.as_ref());
                for r in &shape.runs {
                    let face = w.text_system().get_font_for_id(r.font_id).unwrap();
                    eprintln!(
                        "resolve mode={state:?} expected={id:?} physical={:?} family={} style={:?}",
                        r.font_id, face.family, face.style
                    );
                    assert_eq!(face.family, actual.family);
                    assert_eq!(face.style, actual.style);
                    assert_eq!(face.weight, actual.weight);
                }
                let glyphs: Vec<_> = shape
                    .runs
                    .iter()
                    .flat_map(|r| r.glyphs.iter().map(|g| (g.index, g.id.0)))
                    .collect();
                let stops = Stops::new(&shape, std::slice::from_ref(&run));
                for i in 0..=ops.len() {
                    let x = stops.x(i);
                    assert_eq!(stops.nearest(x), i);
                    if i > 0 {
                        assert!(x > stops.x(i - 1));
                    }
                }
                eprintln!(
                    "operators scale={scale} mode={state:?} font={id:?} glyphs={glyphs:?} stops={}",
                    ops.len() + 1
                );
                signatures.push(glyphs);
            }
            eprintln!("default_equals_calt_on={}", signatures[0] == signatures[2]);
            assert_ne!(signatures[1], signatures[2], "no contextual substitutions");
            let mut line = super::plain(ops.into(), &run, 15. * scale, 24. * scale);
            let g = geometry(
                &line,
                f32::from(line.shape(w).width) * 0.19,
                true,
                &[],
                w,
                None,
            );
            assert!(g.ranges.len() > 1);
            for range in &g.ranges {
                let part = shape_fragment(&line, range, w);
                let map = Stops::new(&part, &slice_runs(&line.runs, range.clone()));
                for i in 0..=range.len() {
                    assert_eq!(map.nearest(map.x(i)), i);
                }
            }
            line.runs[0].font.style = FontStyle::Italic;
            let italic = line.shape(w);
            let expected = w.text_system().resolve_font(&line.runs[0].font);
            for r in &italic.runs {
                let face = w.text_system().get_font_for_id(r.font_id).unwrap();
                assert_eq!(face.family, line.runs[0].font.family);
                assert_eq!(face.style, FontStyle::Italic);
            }
            assert_ne!(expected, w.text_system().resolve_font(&run.font));
            eprintln!(
                "italic_probe scale={scale} font={expected:?} rows={}",
                g.ranges.len()
            );
        }
        self.probe_bidi_markers(w, cx);
        let raw = "x === y -> z\t中文 e\u{301} 👩‍💻 אבג";
        self.replace_document(crate::Document::new(raw), w, cx);
        self.set_preview(false, cx);
        let surface = self.layout_surface(
            gpui::Bounds::new(gpui::point(px(0.), px(0.)), gpui::size(px(840.), px(360.))),
            w,
            cx,
        );
        let row = &surface.rows[0];
        for i in 0..=12 {
            assert_eq!(row.hit(row.x(i)), i);
        }
        for (byte, _) in raw
            .grapheme_indices(true)
            .take_while(|(_, g)| !g.starts_with('א'))
        {
            let offset = byte as u64;
            assert_eq!(row.hit(row.x(offset)), offset, "failed at {offset}");
        }
        for grapheme in ["e\u{301}", "👩‍💻", "中", "\t"] {
            let a = raw.find(grapheme).unwrap() as u64;
            let b = a + grapheme.len() as u64;
            self.move_to(a, false, w, cx);
            self.move_horizontal(true, false, w, cx);
            assert_eq!(self.caret, b);
            self.move_horizontal(false, true, w, cx);
            assert_eq!(self.range(), a..b);
            assert_eq!(self.document.read(self.range()).unwrap(), grapheme);
        }
        self.move_to(2, false, w, cx);
        for edge in 3..=5 {
            self.move_horizontal(true, true, w, cx);
            assert_eq!(self.range(), 2..edge);
            assert_eq!(
                self.document
                    .read(self.effective_copy_range().unwrap())
                    .unwrap(),
                "=".repeat((edge - 2) as usize)
            );
        }
        let anchor = row.hit(row.x(2));
        let edge = row.hit(row.x(4));
        self.move_to(anchor, false, w, cx);
        self.move_to(edge, true, w, cx);
        assert_eq!(
            self.document
                .read(self.effective_copy_range().unwrap())
                .unwrap(),
            "=="
        );
        self.move_to(edge, false, w, cx);
        self.move_to(anchor, true, w, cx);
        assert_eq!(self.range(), 2..4);
        self.move_to(3, false, w, cx);
        for forward in [false, true] {
            self.delete_direction(forward, w, cx);
            assert_eq!(
                self.document.prefix(512).unwrap(),
                raw.replacen("===", "==", 1)
            );
            self.undo(w, cx);
            assert_eq!(self.document.prefix(512).unwrap(), raw);
            self.redo(w, cx);
            assert_eq!(
                self.document.prefix(512).unwrap(),
                raw.replacen("===", "==", 1)
            );
            self.undo(w, cx);
            assert_eq!(self.document.prefix(512).unwrap(), raw);
            self.move_to(3, false, w, cx);
        }
        self.replace_and_mark_text_in_range(None, "ni", Some(2..2), w, cx);
        assert!(self.marked_text_range(w, cx).is_some());
        self.replace_text_in_range(None, "你", w, cx);
        assert_eq!(
            self.document.prefix(512).unwrap(),
            raw.replacen("===", "=你==", 1)
        );
        self.undo(w, cx);
        assert_eq!(self.document.prefix(512).unwrap(), raw);
        eprintln!(
            "operator_edit shift_arrow=ok grapheme_navigation=ok hit=ok selection=both redo=ok copy_range=ok backspace=ok delete=ok ime=ok undo=ok"
        );
    }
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
        let theme = crate::test_theme(papyrus_theme::ThemeId::Github);
        roles.route(&mut line, &theme.roles);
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
        roles.route(&mut split, &theme.roles);
        assert_eq!(split.runs[0].len, 3);
        assert_eq!(split.runs.iter().map(|r| r.len).sum::<usize>(), 4);
        let shape = line.shape(w);
        for (i, _) in sample.char_indices().take_while(|(_, c)| c.is_ascii()) {
            assert_eq!(shape.closest_index_for_x(shape.x_for_index(i)), i);
        }
    });
}
