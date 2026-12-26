//! Native Mermaid-subset parsing and layout.
//!
//! Independent MIT implementation for Papyrus (architecture design M4 item 1).
//! No third-party dependencies, no reference code: the grammar below was
//! implemented from the public Mermaid language description only.
//!
//! Entry point: [`layout`]. It returns `None` for unsupported syntax, unknown
//! diagram kinds and any limit violation. Statements are never silently
//! dropped: every non-comment statement is either consumed by the parser or
//! the whole diagram is rejected (the caller keeps the editable source).
//!
//! # Output model
//!
//! [`Diagram`] is a flat, renderer-agnostic item list in pixel coordinates
//! (origin top-left, y down). [`Item::Text`] `x`/`y` is the top-left of an
//! approximately 14 px text box; text width is estimated by [`text_width`]
//! (7.5 px per ASCII char, 14 px per non-ASCII char). [`Item::Sector`] angles
//! are radians, measured clockwise from the positive x axis in screen
//! coordinates; pies start at -PI/2 (12 o'clock). The caller draws arrowheads
//! for `Line { arrow: true }`.
//!
//! Rendering approximations forced by the item model (documented, not silent
//! statement drops): dashed/thick edges render as plain lines, all flowchart
//! node shapes render as labelled rectangles, ER crow's-foot cardinality is
//! rendered as text near the line ends, class composition/aggregation render
//! as plain lines, and gantt style tags (`done`, `active`, `crit`) are accepted
//! but not styled.
//!
//! # Supported scope per diagram kind
//!
//! * `flowchart` / `graph` with direction `TD`, `TB` or `LR` (RL/BT rejected).
//!   Nodes: bare id, `id[label]`, `id(label)`, `id((label))`, `id{label}`,
//!   `id([label])`, `id{{label}}`, `id[[label]]`, `id[(label)]`, `id>label]`;
//!   quoted labels `"..."` inside shapes. Edges: `-->`, `---`, `-.->`, `-.-`,
//!   `==>`, `===` (longer dash runs allowed), inline labels `-- text -->`,
//!   `-. text .->`, `== text ==>` and pipe labels `-->|text|`, edge chains
//!   `A --> B --> C`, `;` statement separators, `%%` comments. Rejected:
//!   subgraphs, `style`/`classDef`/`class`/`linkStyle`/`click`, `direction`
//!   statements, `&` fan-out, `o`/`x` edge ends, trapezoids and other shapes,
//!   HTML labels, `%%{init}%%` directives.
//! * `sequenceDiagram`: `participant`/`actor` (with `as` alias), implicit
//!   participants, messages `->>`, `-->>` (response), `->`, `-->`, self
//!   messages, `Note left of/right of/over A[,B]`, bare `autonumber`.
//!   Rejected: activation (`activate`, `+`/`-` shorthand), `loop`/`alt`/`opt`/
//!   `par`/`break`/`critical`/`rect`/`box`, `create`/`destroy`, `-x`/`--x`/
//!   `-)`/`--)` arrows, `autonumber` with arguments, `links`/`properties`.
//!   Participant names are single identifier tokens; aliases may contain
//!   spaces. Message text runs to end of line (`;` is literal text).
//! * `classDiagram`: `class Name` / `class Name { members }` (multi-line or
//!   single-line with `;`), `Name : member` lines, `<<annotation>>` lines,
//!   relations `<|--`, `--|>`, `<|..`, `..|>`, `*--`, `--*`, `o--`, `--o`,
//!   `<--`, `-->`, `<..`, `..>`, `--`, `..` with optional `: label`,
//!   `direction TD|TB|LR`. `~generic~` becomes `<generic>`. Rejected: notes,
//!   cardinality strings, `cssClass`/`style`/`click`/`link`/`callback`.
//! * `erDiagram`: entity blocks `NAME { type name [PK,FK,UK] ["comment"] }`,
//!   bare entity declarations, relations `A ||--o{ B : label` with `--` or
//!   `..`, left cardinalities `|o || }o }|`, right cardinalities `o| o{ |{ ||`.
//!   Rejected: everything else (no attributes inheritance, no aliases).
//! * `gantt`: `title`, `dateFormat YYYY-MM-DD` (the only accepted format, also
//!   the default), `section`, tasks `Name : [tags,] [id,] start, end` where
//!   start is a date or `after <id>` and end is a date or a `Nd`/`Nw` duration;
//!   tags `done`/`active`/`crit`/`milestone` accepted (milestone drawn as a
//!   small square, other tags unstyled). Rejected: `axisFormat`,
//!   `tickInterval`, `weekday`, `excludes`/`includes`, `todayMarker`, other
//!   date formats or duration units.
//! * `mindmap`: indentation tree (spaces, tab = 4 spaces), one root, shapes
//!   `text`, `[text]`, `(text)`, `((text))`, `{{text}}` with optional id
//!   prefix. Rejected: `))bang((`, `)cloud(`, `::icon(...)`, `:::class`,
//!   multiple roots, depth > 16.
//! * `gitGraph`: `commit` (optional `id: "name"` or `id: name`), `branch`,
//!   `checkout`/`switch`, `merge`. Rejected: `type:`/`tag:` attributes,
//!   `cherry-pick`, branch `order:`, orientation variants (`gitGraph TB:`).
//! * `pie`: header `pie [showData] [title text]`, slices `"label" : value`
//!   (finite values in 0..=1e12, total > 0). `showData` appends raw values to
//!   the outside labels. Rejected: everything else.
//!
//! # Limits (any violation returns `None`)
//!
//! Source <= 64 KiB, <= 2048 non-empty lines, <= 256 graph nodes / mindmap
//! nodes / gantt tasks / git commits, <= 1024 graph edges, <= 32 participants
//! / branches / pie slices <= 64, <= 512 sequence events, <= 64 gantt
//! sections, gantt span <= 2000 days, mindmap depth <= 16, labels <= 256
//! chars without control characters, <= 20000 output items, canvas sides
//! <= 50000 px.
//!
//! # Tests
//!
//! The `tests` module below covers every supported kind, the rejection paths
//! (unknown statements, unsupported syntax, limits), cycles, determinism and
//! panic-safety on malformed input. Run with `cargo test -p papyrus-media`.
//! Integration note: the crate root must declare `pub mod diagram;` (kept out
//! of this change because only this file may be touched).

use std::collections::HashMap;

/// Laid-out diagram: canvas size in pixels plus a flat draw list.
#[derive(Debug, Clone, PartialEq)]
pub struct Diagram {
    pub width: f32,
    pub height: f32,
    pub items: Vec<Item>,
}

/// One drawable primitive. Coordinates are pixels, origin top-left, y down.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// Axis-aligned box with a centred label (all node shapes map to this).
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: String,
    },
    /// Straight segment; `arrow` requests an arrowhead at (x2, y2).
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        arrow: bool,
    },
    /// Text box top-left; width is approximately [`text_width`].
    Text { x: f32, y: f32, text: String },
    /// Pie slice; `start`/`end` are radians, clockwise in screen coordinates.
    Sector {
        cx: f32,
        cy: f32,
        r: f32,
        start: f32,
        end: f32,
        label: String,
    },
}

// ---------------------------------------------------------------------------
// Limits
// ---------------------------------------------------------------------------

const MAX_SOURCE_BYTES: usize = 64 * 1024;
const MAX_LINES: usize = 2048;
const MAX_NODES: usize = 256;
const MAX_EDGES: usize = 1024;
const MAX_LABEL_CHARS: usize = 256;
const MAX_ITEMS: usize = 20_000;
const MAX_COORD: f32 = 50_000.0;
const MAX_PARTICIPANTS: usize = 32;
const MAX_SEQ_EVENTS: usize = 512;
const MAX_SLICES: usize = 64;
const MAX_TASKS: usize = 256;
const MAX_SECTIONS: usize = 64;
const MAX_GANTT_DAYS: i64 = 2000;
const MAX_COMMITS: usize = 256;
const MAX_BRANCHES: usize = 32;
const MAX_DEPTH: usize = 16;

const MARGIN: f32 = 20.0;
const NODE_GAP: f32 = 40.0;
const LAYER_GAP: f32 = 64.0;
const TEXT_HEIGHT: f32 = 16.0;

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Parse and lay out a Mermaid-subset diagram. Returns `None` for unsupported
/// syntax, unknown diagram kinds and limit violations; never drops statements
/// silently and never panics on malformed input.
pub fn layout(source: &str) -> Option<Diagram> {
    if source.len() > MAX_SOURCE_BYTES {
        return None;
    }
    let lines = collect_lines(source)?;
    let first = lines.first()?;
    let kind = first.split_whitespace().next()?;
    match kind {
        "flowchart" | "graph" => {
            let statements = split_all(&lines);
            flowchart(&statements[0], &statements[1..])
        }
        "sequenceDiagram" => {
            if first.trim_end_matches(';').trim() != "sequenceDiagram" {
                return None;
            }
            sequence(&lines[1..])
        }
        "classDiagram" => {
            let statements = split_all(&lines);
            if statements[0] != "classDiagram" {
                return None;
            }
            class_diagram(&statements[1..])
        }
        "erDiagram" => {
            let statements = split_all(&lines);
            if statements[0] != "erDiagram" {
                return None;
            }
            er_diagram(&statements[1..])
        }
        "gantt" => {
            let statements = split_all(&lines);
            if statements[0] != "gantt" {
                return None;
            }
            gantt(&statements[1..])
        }
        "mindmap" => {
            if first != "mindmap" {
                return None;
            }
            mindmap(source)
        }
        "gitGraph" => {
            let statements = split_all(&lines);
            if statements[0] != "gitGraph" {
                return None;
            }
            git_graph(&statements[1..])
        }
        "pie" => {
            let statements = split_all(&lines);
            pie(&statements[0], &statements[1..])
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// Approximate rendered width of `s` at a 14 px font.
fn text_width(s: &str) -> f32 {
    s.chars()
        .map(|c| if c.is_ascii() { 7.5 } else { 14.0 })
        .sum()
}

fn ok_label(s: &str) -> bool {
    s.chars().count() <= MAX_LABEL_CHARS && !s.chars().any(char::is_control)
}

fn is_ident(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn skip_ws(s: &str, mut pos: usize) -> usize {
    while pos < s.len() && s.as_bytes()[pos].is_ascii_whitespace() {
        pos += 1;
    }
    pos
}

fn unquote(s: &str) -> &str {
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

/// Strip a `%%` comment that starts outside double quotes.
fn strip_comment(line: &str) -> &str {
    let mut in_quote = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' => in_quote = !in_quote,
            '%' if !in_quote && line[i..].starts_with("%%") => return &line[..i],
            _ => {}
        }
    }
    line
}

/// Non-empty, comment-stripped, trimmed lines. `%%{...}%%` directives are
/// rejected because they change rendering semantics this subset lacks.
fn collect_lines(source: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for line in source.lines() {
        if line.trim_start().starts_with("%%{") {
            return None;
        }
        let code = strip_comment(line).trim();
        if code.is_empty() {
            continue;
        }
        if out.len() >= MAX_LINES {
            return None;
        }
        out.push(code.to_string());
    }
    Some(out)
}

/// Split one line into `;`-separated statements outside quotes and brackets.
fn split_statements(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth: i32 = 0;
    let mut in_quote = false;
    let mut start = 0;
    for (i, c) in line.char_indices() {
        match c {
            '"' => in_quote = !in_quote,
            '(' | '[' | '{' if !in_quote => depth += 1,
            ')' | ']' | '}' if !in_quote => depth = (depth - 1).max(0),
            ';' if !in_quote && depth == 0 => {
                let piece = line[start..i].trim();
                if !piece.is_empty() {
                    out.push(piece.to_string());
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    let piece = line[start..].trim();
    if !piece.is_empty() {
        out.push(piece.to_string());
    }
    out
}

fn split_all(lines: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for line in lines {
        out.extend(split_statements(line));
    }
    out
}

/// Shift all items so the bounding box starts at `MARGIN` and return the
/// canvas. Enforces item-count and coordinate limits.
fn finish(mut items: Vec<Item>) -> Option<Diagram> {
    if items.len() > MAX_ITEMS {
        return None;
    }
    if items.is_empty() {
        return Some(Diagram {
            width: 2.0 * MARGIN,
            height: 2.0 * MARGIN,
            items,
        });
    }
    let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
    let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for item in &items {
        let (x0, y0, x1, y1) = match item {
            Item::Rect { x, y, w, h, .. } => (*x, *y, x + w, y + h),
            Item::Line { x1, y1, x2, y2, .. } => {
                (x1.min(*x2), y1.min(*y2), x1.max(*x2), y1.max(*y2))
            }
            Item::Text { x, y, text } => (*x, *y, x + text_width(text).max(1.0), y + TEXT_HEIGHT),
            Item::Sector { cx, cy, r, .. } => (cx - r, cy - r, cx + r, cy + r),
        };
        min_x = min_x.min(x0);
        min_y = min_y.min(y0);
        max_x = max_x.max(x1);
        max_y = max_y.max(y1);
    }
    let (dx, dy) = (MARGIN - min_x, MARGIN - min_y);
    for item in &mut items {
        match item {
            Item::Rect { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
            Item::Line { x1, y1, x2, y2, .. } => {
                *x1 += dx;
                *y1 += dy;
                *x2 += dx;
                *y2 += dy;
            }
            Item::Text { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
            Item::Sector { cx, cy, .. } => {
                *cx += dx;
                *cy += dy;
            }
        }
    }
    let width = max_x - min_x + 2.0 * MARGIN;
    let height = max_y - min_y + 2.0 * MARGIN;
    if !width.is_finite()
        || !height.is_finite()
        || width <= 0.0
        || height <= 0.0
        || width > MAX_COORD
        || height > MAX_COORD
    {
        return None;
    }
    Some(Diagram {
        width,
        height,
        items,
    })
}

// ---------------------------------------------------------------------------
// Shared layered graph layout (flowchart / classDiagram / erDiagram)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Box,
    Circle,
    Diamond,
}

struct GNode {
    label: String,
    extra: Vec<String>,
    shape: Shape,
    w: f32,
    h: f32,
}

struct GEdge {
    a: usize,
    b: usize,
    arrow: bool,
    /// Draw the arrowhead at `a` instead of `b` (class inheritance points at
    /// the parent while layering still places the parent above the child).
    flip: bool,
    label: String,
}

#[derive(Default)]
struct Graph {
    nodes: Vec<GNode>,
    index: HashMap<String, usize>,
    edges: Vec<GEdge>,
}

impl Graph {
    fn intern(&mut self, id: &str, label: Option<&str>, shape: Shape) -> Option<usize> {
        if let Some(&idx) = self.index.get(id) {
            if let Some(label) = label {
                self.nodes[idx].label = label.to_string();
                self.nodes[idx].shape = shape;
            }
            return Some(idx);
        }
        if self.nodes.len() >= MAX_NODES {
            return None;
        }
        let idx = self.nodes.len();
        self.nodes.push(GNode {
            label: label.unwrap_or(id).to_string(),
            extra: Vec::new(),
            shape,
            w: 0.0,
            h: 0.0,
        });
        self.index.insert(id.to_string(), idx);
        Some(idx)
    }

    fn edge(&mut self, a: usize, b: usize, arrow: bool, flip: bool, label: &str) -> Option<()> {
        if self.edges.len() >= MAX_EDGES {
            return None;
        }
        self.edges.push(GEdge {
            a,
            b,
            arrow,
            flip,
            label: label.to_string(),
        });
        Some(())
    }
}

/// Size flowchart nodes from their labels and shapes.
fn measure_flow(g: &mut Graph) {
    for node in &mut g.nodes {
        let tw = text_width(&node.label);
        match node.shape {
            Shape::Circle => {
                let side = (tw + 24.0).max(48.0);
                node.w = side;
                node.h = side;
            }
            Shape::Diamond => {
                node.w = tw + 48.0;
                node.h = 60.0;
            }
            Shape::Box => {
                node.w = (tw + 24.0).max(56.0);
                node.h = 36.0;
            }
        }
    }
}

/// Size class/ER boxes: header row plus one text row per member/attribute.
fn measure_boxes(g: &mut Graph) {
    for node in &mut g.nodes {
        let mut w = (text_width(&node.label) + 24.0).max(96.0);
        for line in &node.extra {
            w = w.max(text_width(line) + 24.0);
        }
        node.w = w;
        node.h = if node.extra.is_empty() {
            36.0
        } else {
            32.0 + node.extra.len() as f32 * 20.0 + 10.0
        };
    }
}

/// Longest-path layering (Kahn; cycle members get a best-effort layer) plus
/// barycentre ordering. Returns top-left positions; `horizontal` selects LR.
fn graph_layout(g: &Graph, horizontal: bool) -> Option<Vec<(f32, f32)>> {
    let n = g.nodes.len();
    if n == 0 {
        return Some(Vec::new());
    }
    let mut indeg = vec![0usize; n];
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut succs: Vec<Vec<usize>> = vec![Vec::new(); n];
    for e in &g.edges {
        if e.a != e.b {
            indeg[e.b] += 1;
            preds[e.b].push(e.a);
            succs[e.a].push(e.b);
        }
    }
    let mut layer = vec![0usize; n];
    let mut done = vec![false; n];
    let mut queue: Vec<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
    let mut qi = 0;
    while qi < queue.len() {
        let u = queue[qi];
        qi += 1;
        done[u] = true;
        for &v in &succs[u] {
            layer[v] = layer[v].max(layer[u] + 1);
            indeg[v] -= 1;
            if indeg[v] == 0 {
                queue.push(v);
            }
        }
    }
    // Cycle members never reach in-degree zero; place them after their
    // already-placed predecessors so every edge still gets a finite line.
    for u in 0..n {
        if !done[u] {
            let mut l = 0;
            for &p in &preds[u] {
                if done[p] {
                    l = l.max(layer[p] + 1);
                }
            }
            layer[u] = l;
            done[u] = true;
        }
    }
    let layer_count = layer.iter().copied().max().unwrap_or(0) + 1;
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); layer_count];
    for u in 0..n {
        layers[layer[u]].push(u);
    }
    let mut order = vec![0usize; n];
    let bary = |u: usize, relatives: &[Vec<usize>], order: &[usize]| -> f64 {
        let rel = &relatives[u];
        if rel.is_empty() {
            return order[u] as f64;
        }
        rel.iter().map(|&p| order[p] as f64).sum::<f64>() / rel.len() as f64
    };
    for (l, members) in layers.iter_mut().enumerate() {
        if l > 0 {
            members.sort_by(|&a, &b| {
                bary(a, &preds, &order)
                    .partial_cmp(&bary(b, &preds, &order))
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(a.cmp(&b))
            });
        }
        for (i, &u) in members.iter().enumerate() {
            order[u] = i;
        }
    }
    for l in (0..layer_count).rev() {
        if l + 1 < layer_count {
            layers[l].sort_by(|&a, &b| {
                bary(a, &succs, &order)
                    .partial_cmp(&bary(b, &succs, &order))
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(a.cmp(&b))
            });
            for (i, &u) in layers[l].iter().enumerate() {
                order[u] = i;
            }
        }
    }
    // Primary axis = layer direction, secondary axis = order within layer.
    let primary = |u: usize| -> f32 {
        if horizontal {
            g.nodes[u].w
        } else {
            g.nodes[u].h
        }
    };
    let secondary = |u: usize| -> f32 {
        if horizontal {
            g.nodes[u].h
        } else {
            g.nodes[u].w
        }
    };
    let mut band = vec![0.0f32; layer_count];
    let mut span = vec![0.0f32; layer_count];
    for (l, members) in layers.iter().enumerate() {
        band[l] = members.iter().map(|&u| primary(u)).fold(0.0, f32::max);
        span[l] = members.iter().map(|&u| secondary(u)).sum::<f32>()
            + NODE_GAP * members.len().saturating_sub(1) as f32;
    }
    let canvas_secondary = span.iter().copied().fold(0.0, f32::max);
    let mut positions = vec![(0.0f32, 0.0f32); n];
    let mut cursor = MARGIN;
    for (l, members) in layers.iter().enumerate() {
        let mut cross = MARGIN + (canvas_secondary - span[l]) / 2.0;
        for &u in members {
            let p = cursor + (band[l] - primary(u)) / 2.0;
            positions[u] = if horizontal { (p, cross) } else { (cross, p) };
            cross += secondary(u) + NODE_GAP;
        }
        cursor += band[l] + LAYER_GAP;
    }
    Some(positions)
}

/// Point where the ray from a rect centre towards `toward` exits the rect.
fn border_point(center: (f32, f32), w: f32, h: f32, toward: (f32, f32)) -> (f32, f32) {
    let dx = toward.0 - center.0;
    let dy = toward.1 - center.1;
    if dx == 0.0 && dy == 0.0 {
        return (center.0 + w / 2.0, center.1);
    }
    let tx = if dx != 0.0 {
        (w / 2.0) / dx.abs()
    } else {
        f32::INFINITY
    };
    let ty = if dy != 0.0 {
        (h / 2.0) / dy.abs()
    } else {
        f32::INFINITY
    };
    let t = tx.min(ty);
    (center.0 + dx * t, center.1 + dy * t)
}

fn node_center(g: &Graph, pos: &[(f32, f32)], u: usize) -> (f32, f32) {
    (pos[u].0 + g.nodes[u].w / 2.0, pos[u].1 + g.nodes[u].h / 2.0)
}

fn edge_points(g: &Graph, pos: &[(f32, f32)], e: &GEdge) -> ((f32, f32), (f32, f32)) {
    let ca = node_center(g, pos, e.a);
    let cb = node_center(g, pos, e.b);
    (
        border_point(ca, g.nodes[e.a].w, g.nodes[e.a].h, cb),
        border_point(cb, g.nodes[e.b].w, g.nodes[e.b].h, ca),
    )
}

/// Emit one graph edge (self loops become a small three-segment loop).
fn push_graph_edge(items: &mut Vec<Item>, g: &Graph, pos: &[(f32, f32)], e: &GEdge) {
    if e.a == e.b {
        let (x, y) = pos[e.a];
        let (w, h) = (g.nodes[e.a].w, g.nodes[e.a].h);
        let cy = y + h / 2.0;
        let x0 = x + w;
        items.push(Item::Line {
            x1: x0,
            y1: cy - 8.0,
            x2: x0 + 34.0,
            y2: cy - 8.0,
            arrow: false,
        });
        items.push(Item::Line {
            x1: x0 + 34.0,
            y1: cy - 8.0,
            x2: x0 + 34.0,
            y2: cy + 8.0,
            arrow: false,
        });
        items.push(Item::Line {
            x1: x0 + 34.0,
            y1: cy + 8.0,
            x2: x0,
            y2: cy + 8.0,
            arrow: e.arrow,
        });
        if !e.label.is_empty() {
            items.push(Item::Text {
                x: x0 + 40.0,
                y: cy - 8.0,
                text: e.label.clone(),
            });
        }
        return;
    }
    let (p1, p2) = edge_points(g, pos, e);
    let (from, to) = if e.flip { (p2, p1) } else { (p1, p2) };
    items.push(Item::Line {
        x1: from.0,
        y1: from.1,
        x2: to.0,
        y2: to.1,
        arrow: e.arrow,
    });
    if !e.label.is_empty() {
        let tw = text_width(&e.label);
        items.push(Item::Text {
            x: (p1.0 + p2.0) / 2.0 - tw / 2.0,
            y: (p1.1 + p2.1) / 2.0 - 18.0,
            text: e.label.clone(),
        });
    }
}

/// Emit class/ER box internals: header separator and member text rows.
fn push_box_extras(items: &mut Vec<Item>, g: &Graph, pos: &[(f32, f32)]) {
    for (u, node) in g.nodes.iter().enumerate() {
        if node.extra.is_empty() {
            continue;
        }
        let (x, y) = pos[u];
        items.push(Item::Line {
            x1: x,
            y1: y + 32.0,
            x2: x + node.w,
            y2: y + 32.0,
            arrow: false,
        });
        for (i, line) in node.extra.iter().enumerate() {
            items.push(Item::Text {
                x: x + 10.0,
                y: y + 32.0 + i as f32 * 20.0 + 4.0,
                text: line.clone(),
            });
        }
    }
}

// ---------------------------------------------------------------------------
// flowchart / graph
// ---------------------------------------------------------------------------

const FLOW_SHAPES: [(&str, &str); 9] = [
    ("((", "))"),
    ("([", "])"),
    ("[[", "]]"),
    ("[(", ")]"),
    ("{{", "}}"),
    ("[", "]"),
    ("(", ")"),
    ("{", "}"),
    (">", "]"),
];

const FLOW_RESERVED: [&str; 12] = [
    "subgraph",
    "end",
    "style",
    "classDef",
    "class",
    "click",
    "linkStyle",
    "direction",
    "accTitle",
    "accDescr",
    "call",
    "hyperlink",
];

fn flowchart(header: &str, statements: &[String]) -> Option<Diagram> {
    let mut words = header.split_whitespace();
    let kind = words.next()?;
    if kind != "flowchart" && kind != "graph" {
        return None;
    }
    let horizontal = match words.next()? {
        "TD" | "TB" => false,
        "LR" => true,
        _ => return None,
    };
    if words.next().is_some() {
        return None;
    }
    let mut g = Graph::default();
    for stmt in statements {
        flowchart_statement(stmt, &mut g)?;
    }
    measure_flow(&mut g);
    let pos = graph_layout(&g, horizontal)?;
    let mut items = Vec::new();
    for (u, node) in g.nodes.iter().enumerate() {
        items.push(Item::Rect {
            x: pos[u].0,
            y: pos[u].1,
            w: node.w,
            h: node.h,
            label: node.label.clone(),
        });
    }
    for e in &g.edges {
        push_graph_edge(&mut items, &g, &pos, e);
    }
    finish(items)
}

fn flowchart_statement(stmt: &str, g: &mut Graph) -> Option<()> {
    let first_word = stmt.split_whitespace().next()?;
    if FLOW_RESERVED.contains(&first_word) {
        return None;
    }
    let (mut idx, mut pos) = flow_node_ref(stmt, 0, g)?;
    loop {
        pos = skip_ws(stmt, pos);
        if pos == stmt.len() {
            return Some(());
        }
        let (arrow, mut label, next) = flow_edge_op(stmt, pos)?;
        let next = skip_ws(stmt, next);
        if stmt[next..].starts_with('|') {
            let (pipe, after) = flow_pipe_label(stmt, next)?;
            if !label.is_empty() {
                return None; // two labels on one edge
            }
            label = pipe;
            pos = after;
        } else {
            pos = next;
        }
        let (target, after) = flow_node_ref(stmt, pos, g)?;
        g.edge(idx, target, arrow, false, &label)?;
        idx = target;
        pos = after;
    }
}

/// Parse `id` optionally followed by a shape; register/refresh the node.
fn flow_node_ref(s: &str, start: usize, g: &mut Graph) -> Option<(usize, usize)> {
    let pos = skip_ws(s, start);
    let id_end = s[pos..]
        .char_indices()
        .find(|(_, c)| !(c.is_alphanumeric() || *c == '_'))
        .map(|(i, _)| pos + i)
        .unwrap_or(s.len());
    if id_end == pos {
        return None;
    }
    let id = &s[pos..id_end];
    let rest = &s[id_end..];
    for (open, close) in FLOW_SHAPES {
        if let Some(inner) = rest.strip_prefix(open) {
            let end = inner.find(close)?;
            let raw = inner[..end].trim();
            // Mermaid's parallelogram/trapezoid forms are written with `/` or
            // `\` just inside the brackets (`[/text/]`, `[\text\]`). Those
            // shapes are outside this subset and must be rejected rather than
            // read as a plain square label containing slashes.
            if open == "["
                && !raw.starts_with('"')
                && (raw.starts_with('/')
                    || raw.starts_with('\\')
                    || raw.ends_with('/')
                    || raw.ends_with('\\'))
            {
                return None;
            }
            let label = unquote(raw);
            if !ok_label(label) {
                return None;
            }
            let shape = match open {
                "((" => Shape::Circle,
                "{" | "{{" => Shape::Diamond,
                _ => Shape::Box,
            };
            let idx = g.intern(id, Some(label), shape)?;
            return Some((idx, id_end + open.len() + end + close.len()));
        }
    }
    let idx = g.intern(id, None, Shape::Box)?;
    Some((idx, id_end))
}

/// Find an inline edge terminator: `marker`, a run of `run_char`, then either
/// `arrow_suffix` (arrow) or the plain form. Returns (label_end, arrow, end).
fn inline_edge_end(
    r: &str,
    marker: &str,
    run_char: char,
    arrow_suffix: &str,
    plain_suffix: &str,
) -> Option<(usize, bool, usize)> {
    let mut search = 0;
    while search < r.len() {
        let rel = r[search..].find(marker)?;
        let i = search + rel;
        let tail = &r[i + marker.len()..];
        let n = tail.chars().take_while(|&c| c == run_char).count();
        let after = &tail[n..];
        if !arrow_suffix.is_empty() && after.starts_with(arrow_suffix) {
            return Some((i, true, i + marker.len() + n + arrow_suffix.len()));
        }
        if plain_suffix.is_empty() {
            if n >= 1 {
                return Some((i, false, i + marker.len() + n));
            }
        } else if after.starts_with(plain_suffix) {
            return Some((i, false, i + marker.len() + n + plain_suffix.len()));
        }
        search = i + marker.len();
    }
    None
}

/// Parse one flowchart edge operator at `pos`; returns (arrow, label, end).
fn flow_edge_op(s: &str, pos: usize) -> Option<(bool, String, usize)> {
    let rest = &s[pos..];
    if rest.starts_with("-.->") {
        return Some((true, String::new(), pos + 4));
    }
    if rest.starts_with("-.-") {
        return Some((false, String::new(), pos + 3));
    }
    if rest.starts_with("-->") {
        return Some((true, String::new(), pos + 3));
    }
    if rest.starts_with("==>") {
        return Some((true, String::new(), pos + 3));
    }
    if rest.starts_with("---") {
        let n = rest.chars().take_while(|&c| c == '-').count();
        if rest[n..].starts_with('>') {
            return Some((true, String::new(), pos + n + 1));
        }
        return Some((false, String::new(), pos + n));
    }
    if rest.starts_with("===") {
        let n = rest.chars().take_while(|&c| c == '=').count();
        if rest[n..].starts_with('>') {
            return Some((true, String::new(), pos + n + 1));
        }
        return Some((false, String::new(), pos + n));
    }
    let inline = |prefix: &str,
                  marker: &str,
                  run: char,
                  arrow_suffix: &str,
                  plain: &str|
     -> Option<(bool, String, usize)> {
        let r = rest.strip_prefix(prefix)?;
        let (i, arrow, end) = inline_edge_end(r, marker, run, arrow_suffix, plain)?;
        let label = r[..i].trim();
        if !ok_label(label) {
            return None;
        }
        Some((arrow, label.to_string(), pos + prefix.len() + end))
    };
    if rest.starts_with("-.") {
        return inline("-.", ".", '.', "->", "-");
    }
    if rest.starts_with("--") {
        return inline("--", "--", '-', ">", "");
    }
    if rest.starts_with("==") {
        return inline("==", "==", '=', ">", "");
    }
    None
}

fn flow_pipe_label(s: &str, pos: usize) -> Option<(String, usize)> {
    let inner = s[pos..].strip_prefix('|')?;
    let end = inner.find('|')?;
    let label = inner[..end].trim();
    if !ok_label(label) {
        return None;
    }
    Some((label.to_string(), pos + 1 + end + 1))
}

// ---------------------------------------------------------------------------
// sequenceDiagram
// ---------------------------------------------------------------------------

enum SeqEvent {
    Message {
        from: usize,
        to: usize,
        text: String,
        arrow: bool,
    },
    Note {
        kind: NoteKind,
        targets: Vec<usize>,
        text: String,
    },
}

#[derive(Clone, Copy)]
enum NoteKind {
    Left,
    Right,
    Over,
}

struct Participant {
    display: String,
}

fn sequence(lines: &[String]) -> Option<Diagram> {
    let mut participants: Vec<Participant> = Vec::new();
    let mut names: HashMap<String, usize> = HashMap::new();
    let mut events: Vec<SeqEvent> = Vec::new();
    let mut autonumber = false;

    let intern = |name: &str,
                  display: Option<&str>,
                  participants: &mut Vec<Participant>,
                  names: &mut HashMap<String, usize>|
     -> Option<usize> {
        if let Some(&idx) = names.get(name) {
            return Some(idx);
        }
        if participants.len() >= MAX_PARTICIPANTS {
            return None;
        }
        let idx = participants.len();
        participants.push(Participant {
            display: display.unwrap_or(name).to_string(),
        });
        names.insert(name.to_string(), idx);
        Some(idx)
    };

    for line in lines {
        if events.len() >= MAX_SEQ_EVENTS {
            return None;
        }
        let mut words = line.splitn(2, char::is_whitespace);
        let keyword = words.next()?;
        let rest = words.next().unwrap_or("").trim();
        match keyword {
            "participant" | "actor" => {
                let (name, display) = match rest.split_once(" as ") {
                    Some((name, display)) => (name.trim(), Some(display.trim())),
                    None => (rest, None),
                };
                if !is_ident(name) {
                    return None;
                }
                if let Some(display) = display
                    && (display.is_empty() || !ok_label(display))
                {
                    return None;
                }
                if names.contains_key(name) {
                    return None; // duplicate declaration
                }
                intern(name, display, &mut participants, &mut names)?;
            }
            "autonumber" => {
                if !rest.is_empty() {
                    return None;
                }
                autonumber = true;
            }
            _ if keyword.eq_ignore_ascii_case("note") => {
                let (head, text) = rest.split_once(':')?;
                let head = head.trim();
                // Lowercase only the direction keywords; participant names
                // keep their case so `Note over A,B` references A and B.
                let (dir, tail) = head.split_once(' ')?;
                let tail = tail.trim();
                let (kind, targets) = match dir.to_lowercase().as_str() {
                    "left" | "right" => {
                        if !tail.to_lowercase().starts_with("of ") {
                            return None;
                        }
                        let kind = if dir.eq_ignore_ascii_case("left") {
                            NoteKind::Left
                        } else {
                            NoteKind::Right
                        };
                        (kind, vec![tail[3..].trim()])
                    }
                    "over" => (NoteKind::Over, tail.split(',').map(str::trim).collect()),
                    _ => return None,
                };
                if targets.is_empty() || targets.len() > 2 || !targets.iter().all(|t| is_ident(t)) {
                    return None;
                }
                let text = text.trim();
                if !ok_label(text) {
                    return None;
                }
                let mut resolved = Vec::new();
                for t in targets {
                    resolved.push(intern(t, None, &mut participants, &mut names)?);
                }
                events.push(SeqEvent::Note {
                    kind,
                    targets: resolved,
                    text: text.to_string(),
                });
            }
            _ => {
                // Message: FROM <op> TO : text. Longest op wins at a position.
                const OPS: [(&str, bool); 4] =
                    [("-->>", true), ("->>", true), ("-->", false), ("->", false)];
                let mut found = None;
                'outer: for (i, _) in line.char_indices() {
                    for (op, arrow) in OPS {
                        if line[i..].starts_with(op) {
                            found = Some((i, op.len(), arrow));
                            break 'outer;
                        }
                    }
                }
                let (i, op_len, arrow) = found?;
                let from = line[..i].trim();
                let after = &line[i + op_len..];
                let colon = after.find(':')?;
                let to = after[..colon].trim();
                let text = after[colon + 1..].trim();
                if !is_ident(from) || !is_ident(to) || !ok_label(text) {
                    return None;
                }
                let from = intern(from, None, &mut participants, &mut names)?;
                let to = intern(to, None, &mut participants, &mut names)?;
                events.push(SeqEvent::Message {
                    from,
                    to,
                    text: text.to_string(),
                    arrow,
                });
            }
        }
    }
    if participants.is_empty() {
        return None;
    }

    // Column pitch: wide enough for boxes, message texts and self loops.
    let box_w = |p: &Participant| (text_width(&p.display) + 24.0).max(80.0);
    let mut pitch: f32 = 120.0;
    for p in &participants {
        pitch = pitch.max(box_w(p) + 48.0);
    }
    for event in &events {
        match event {
            SeqEvent::Message { from, to, text, .. } => {
                let tw = text_width(text);
                if from == to {
                    pitch = pitch.max(tw + 80.0);
                } else {
                    let span = from.abs_diff(*to) as f32;
                    pitch = pitch.max((tw + 48.0) / span);
                }
            }
            SeqEvent::Note {
                kind: NoteKind::Over,
                targets,
                text,
            } => {
                let span = if targets.len() == 2 {
                    targets[0].abs_diff(targets[1]) as f32
                } else {
                    1.0
                };
                pitch = pitch.max((text_width(text) + 48.0) / span);
            }
            _ => {}
        }
    }
    let cx = |i: usize| i as f32 * pitch + pitch / 2.0;

    let mut items = Vec::new();
    for (i, p) in participants.iter().enumerate() {
        let w = box_w(p);
        items.push(Item::Rect {
            x: cx(i) - w / 2.0,
            y: 0.0,
            w,
            h: 32.0,
            label: p.display.clone(),
        });
    }
    let mut y = 72.0;
    let mut number = 0usize;
    for event in &events {
        match event {
            SeqEvent::Message {
                from,
                to,
                text,
                arrow,
            } => {
                let text = if autonumber {
                    number += 1;
                    format!("{number} {text}")
                } else {
                    text.clone()
                };
                let tw = text_width(&text);
                if from == to {
                    let x = cx(*from);
                    items.push(Item::Line {
                        x1: x,
                        y1: y - 6.0,
                        x2: x + 44.0,
                        y2: y - 6.0,
                        arrow: false,
                    });
                    items.push(Item::Line {
                        x1: x + 44.0,
                        y1: y - 6.0,
                        x2: x + 44.0,
                        y2: y + 14.0,
                        arrow: false,
                    });
                    items.push(Item::Line {
                        x1: x + 44.0,
                        y1: y + 14.0,
                        x2: x,
                        y2: y + 14.0,
                        arrow: *arrow,
                    });
                    items.push(Item::Text {
                        x: x + 4.0,
                        y: y - 24.0,
                        text,
                    });
                    y += 46.0;
                } else {
                    let (x1, x2) = (cx(*from), cx(*to));
                    items.push(Item::Line {
                        x1,
                        y1: y,
                        x2,
                        y2: y,
                        arrow: *arrow,
                    });
                    items.push(Item::Text {
                        x: (x1 + x2) / 2.0 - tw / 2.0,
                        y: y - 18.0,
                        text,
                    });
                    y += 40.0;
                }
            }
            SeqEvent::Note {
                kind,
                targets,
                text,
            } => {
                let w = text_width(text) + 16.0;
                let x = match kind {
                    NoteKind::Left => cx(targets[0]) - w - 12.0,
                    NoteKind::Right => cx(targets[0]) + 12.0,
                    NoteKind::Over => {
                        let center = if targets.len() == 2 {
                            (cx(targets[0]) + cx(targets[1])) / 2.0
                        } else {
                            cx(targets[0])
                        };
                        center - w / 2.0
                    }
                };
                items.push(Item::Rect {
                    x,
                    y,
                    w,
                    h: 24.0,
                    label: text.clone(),
                });
                y += 36.0;
            }
        }
    }
    let bottom = y + 10.0;
    for i in 0..participants.len() {
        items.push(Item::Line {
            x1: cx(i),
            y1: 32.0,
            x2: cx(i),
            y2: bottom,
            arrow: false,
        });
    }
    finish(items)
}

// ---------------------------------------------------------------------------
// classDiagram
// ---------------------------------------------------------------------------

const CLASS_OPS: [&str; 14] = [
    "<|--", "--|>", "<|..", "..|>", "*--", "--*", "o--", "--o", "<--", "-->", "<..", "..>", "--",
    "..",
];

fn find_class_op(s: &str) -> Option<(usize, &'static str)> {
    let mut best: Option<(usize, &'static str)> = None;
    for op in CLASS_OPS {
        if let Some(i) = s.find(op) {
            let better = match best {
                None => true,
                Some((bi, bo)) => i < bi || (i == bi && op.len() > bo.len()),
            };
            if better {
                best = Some((i, op));
            }
        }
    }
    best
}

/// Mermaid writes generics as `List~int~`; render them as `List<int>`.
fn generics(s: &str) -> String {
    let mut out = String::new();
    let mut open = true;
    for c in s.chars() {
        if c == '~' {
            out.push(if open { '<' } else { '>' });
            open = !open;
        } else {
            out.push(c);
        }
    }
    out
}

fn class_diagram(statements: &[String]) -> Option<Diagram> {
    let mut g = Graph::default();
    let mut horizontal = false;
    let mut block: Option<usize> = None;
    for stmt in statements {
        if let Some(owner) = block {
            if stmt == "}" {
                block = None;
                continue;
            }
            if stmt.starts_with("<<") && stmt.ends_with(">>") && stmt.len() >= 4 {
                if !ok_label(stmt) {
                    return None;
                }
                g.nodes[owner].extra.push(stmt.clone());
                continue;
            }
            if !ok_label(stmt) || stmt.contains('{') || stmt.contains('}') {
                return None;
            }
            g.nodes[owner].extra.push(generics(stmt));
            continue;
        }
        if let Some(rest) = stmt.strip_prefix("class ") {
            let rest = rest.trim();
            let (name, tail) = match rest.find('{') {
                Some(i) => (rest[..i].trim(), rest[i..].trim()),
                None => (rest, ""),
            };
            if !is_ident(name) {
                return None;
            }
            let idx = g.intern(name, None, Shape::Box)?;
            if tail.is_empty() {
                continue;
            }
            if tail == "{" {
                block = Some(idx);
                continue;
            }
            // Single-line block: `class X { a; b }`.
            let inner = tail.strip_prefix('{')?.strip_suffix('}')?;
            for member in inner.split(';') {
                let member = member.trim();
                if member.is_empty() {
                    continue;
                }
                if !ok_label(member) || member.contains('{') || member.contains('}') {
                    return None;
                }
                g.nodes[idx].extra.push(generics(member));
            }
            continue;
        }
        if let Some(rest) = stmt.strip_prefix("direction ") {
            horizontal = match rest.trim() {
                "TD" | "TB" => false,
                "LR" => true,
                _ => return None,
            };
            continue;
        }
        let (head, label) = match stmt.split_once(':') {
            Some((head, label)) => (head, label.trim()),
            None => (stmt.as_str(), ""),
        };
        if let Some((i, op)) = find_class_op(head) {
            let left = head[..i].trim();
            let right = head[i + op.len()..].trim();
            if !is_ident(left) || !is_ident(right) || !ok_label(label) {
                return None;
            }
            let a = g.intern(left, None, Shape::Box)?;
            let b = g.intern(right, None, Shape::Box)?;
            // Layout edges point parent -> child so parents sit above/left;
            // `flip` moves the arrowhead back onto the parent side.
            let (arrow, flip) = match op {
                "<|--" | "<|.." | "<--" | "<.." => (true, true),
                "--|>" | "..|>" | "-->" | "..>" => (true, false),
                _ => (false, false),
            };
            g.edge(a, b, arrow, flip, label)?;
            continue;
        }
        // Member line: `Name : member`.
        let name = head.trim();
        if is_ident(name) && stmt.contains(':') {
            if !ok_label(label) {
                return None;
            }
            let idx = g.intern(name, None, Shape::Box)?;
            g.nodes[idx].extra.push(generics(label));
            continue;
        }
        return None;
    }
    if block.is_some() {
        return None; // unclosed class block
    }
    measure_boxes(&mut g);
    let pos = graph_layout(&g, horizontal)?;
    let mut items = Vec::new();
    for (u, node) in g.nodes.iter().enumerate() {
        items.push(Item::Rect {
            x: pos[u].0,
            y: pos[u].1,
            w: node.w,
            h: node.h,
            label: node.label.clone(),
        });
    }
    push_box_extras(&mut items, &g, &pos);
    for e in &g.edges {
        push_graph_edge(&mut items, &g, &pos, e);
    }
    finish(items)
}

// ---------------------------------------------------------------------------
// erDiagram
// ---------------------------------------------------------------------------

const ER_LEFT_CARDS: [&str; 4] = ["|o", "||", "}o", "}|"];
const ER_RIGHT_CARDS: [&str; 4] = ["o|", "o{", "|{", "||"];

fn er_diagram(statements: &[String]) -> Option<Diagram> {
    let mut g = Graph::default();
    let mut cards: Vec<(String, String)> = Vec::new();
    let mut block: Option<usize> = None;
    for stmt in statements {
        if let Some(owner) = block {
            if stmt == "}" {
                block = None;
                continue;
            }
            let line = er_attribute(stmt)?;
            g.nodes[owner].extra.push(line);
            continue;
        }
        if stmt.ends_with('{') {
            let name = stmt[..stmt.len() - 1].trim();
            if !is_ident(name) {
                return None;
            }
            let idx = g.intern(name, None, Shape::Box)?;
            block = Some(idx);
            continue;
        }
        if let Some((rel, label)) = stmt.split_once(':') {
            let label = label.trim();
            if !ok_label(label) {
                return None;
            }
            let (i, sep_len) = find_er_separator(rel)?;
            let left = rel[..i].trim();
            let right = rel[i + sep_len..].trim();
            if left.len() < 3 || right.len() < 3 {
                return None;
            }
            if !left.is_char_boundary(left.len() - 2) || !right.is_char_boundary(2) {
                return None;
            }
            let lcard = &left[left.len() - 2..];
            let lname = left[..left.len() - 2].trim();
            let rcard = &right[..2];
            let rname = right[2..].trim();
            if !ER_LEFT_CARDS.contains(&lcard)
                || !ER_RIGHT_CARDS.contains(&rcard)
                || !is_ident(lname)
                || !is_ident(rname)
            {
                return None;
            }
            let a = g.intern(lname, None, Shape::Box)?;
            let b = g.intern(rname, None, Shape::Box)?;
            g.edge(a, b, false, false, label)?;
            cards.push((lcard.to_string(), rcard.to_string()));
            continue;
        }
        if is_ident(stmt) {
            g.intern(stmt, None, Shape::Box)?;
            continue;
        }
        return None;
    }
    if block.is_some() {
        return None; // unclosed entity block
    }
    measure_boxes(&mut g);
    let pos = graph_layout(&g, false)?;
    let mut items = Vec::new();
    for (u, node) in g.nodes.iter().enumerate() {
        items.push(Item::Rect {
            x: pos[u].0,
            y: pos[u].1,
            w: node.w,
            h: node.h,
            label: node.label.clone(),
        });
    }
    push_box_extras(&mut items, &g, &pos);
    for (e, (lcard, rcard)) in g.edges.iter().zip(cards.iter()) {
        let (p1, p2) = edge_points(&g, &pos, e);
        items.push(Item::Line {
            x1: p1.0,
            y1: p1.1,
            x2: p2.0,
            y2: p2.1,
            arrow: false,
        });
        // Crow's feet are not representable; show cardinality as text.
        let near = |t: f32| (p1.0 + (p2.0 - p1.0) * t, p1.1 + (p2.1 - p1.1) * t - 10.0);
        let (lx, ly) = near(0.12);
        items.push(Item::Text {
            x: lx,
            y: ly,
            text: lcard.clone(),
        });
        let (rx, ry) = near(0.88);
        items.push(Item::Text {
            x: rx - text_width(rcard),
            y: ry,
            text: rcard.clone(),
        });
        if !e.label.is_empty() {
            let tw = text_width(&e.label);
            items.push(Item::Text {
                x: (p1.0 + p2.0) / 2.0 - tw / 2.0,
                y: (p1.1 + p2.1) / 2.0 - 18.0,
                text: e.label.clone(),
            });
        }
    }
    finish(items)
}

/// Find the single `--` or `..` separator in an ER relationship.
fn find_er_separator(rel: &str) -> Option<(usize, usize)> {
    let dash = rel.find("--");
    let dot = rel.find("..");
    let (i, len) = match (dash, dot) {
        (Some(d), Some(t)) => {
            if d < t {
                (d, 2)
            } else {
                (t, 2)
            }
        }
        (Some(d), None) => (d, 2),
        (None, Some(t)) => (t, 2),
        (None, None) => return None,
    };
    // Only one separator is allowed.
    let rest = &rel[i + len..];
    if rest.contains("--") || rest.contains("..") {
        return None;
    }
    Some((i, len))
}

/// Parse `type name [PK,FK,UK] ["comment"]` into a display line.
fn er_attribute(stmt: &str) -> Option<String> {
    let mut words = stmt.split_whitespace();
    let ty = words.next()?;
    let name = words.next()?;
    if !is_ident(ty) || !is_ident(name) {
        return None;
    }
    let mut keys: Vec<&str> = Vec::new();
    let mut comment: Option<String> = None;
    let tail: Vec<&str> = words.collect();
    let mut i = 0;
    while i < tail.len() {
        let token = tail[i];
        if token.starts_with('"') {
            let joined = tail[i..].join(" ");
            if !joined.ends_with('"') || joined.len() < 2 {
                return None;
            }
            let inner = &joined[1..joined.len() - 1];
            if !ok_label(inner) {
                return None;
            }
            comment = Some(inner.to_string());
            break;
        }
        for key in token.split(',') {
            if !matches!(key, "PK" | "FK" | "UK") {
                return None;
            }
            keys.push(key);
        }
        i += 1;
    }
    let mut line = format!("{} {}", generics(ty), name);
    if !keys.is_empty() {
        line.push_str(&format!(" [{}]", keys.join(",")));
    }
    if let Some(comment) = comment {
        line.push_str(&format!(" \"{comment}\""));
    }
    if !ok_label(&line) {
        return None;
    }
    Some(line)
}

// ---------------------------------------------------------------------------
// gantt
// ---------------------------------------------------------------------------

/// Days since 1970-01-01 from a civil date (Howard Hinnant's algorithm,
/// reimplemented from the published formula; no dependency).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn parse_date(s: &str) -> Option<i64> {
    if s.len() != 10 || !s.is_ascii() {
        return None;
    }
    let b = s.as_bytes();
    if b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    if !b
        .iter()
        .enumerate()
        .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    {
        return None;
    }
    let y: i64 = s[0..4].parse().ok()?;
    let m: i64 = s[5..7].parse().ok()?;
    let d: i64 = s[8..10].parse().ok()?;
    if !(1..=12).contains(&m) {
        return None;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let dim = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => return None,
    };
    if !(1..=dim).contains(&d) {
        return None;
    }
    Some(days_from_civil(y, m, d))
}

fn format_date(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

fn parse_duration(s: &str) -> Option<i64> {
    let (num, unit) = s.split_at(s.len().checked_sub(1)?);
    let n: i64 = num.parse().ok()?;
    if !(1..=MAX_GANTT_DAYS).contains(&n) {
        return None;
    }
    match unit {
        "d" => Some(n),
        "w" => Some(n * 7),
        _ => None,
    }
}

struct GanttTask {
    name: String,
    section: usize,
    start: i64,
    end: i64,
    milestone: bool,
}

fn gantt(statements: &[String]) -> Option<Diagram> {
    let mut title: Option<String> = None;
    let mut sections: Vec<String> = Vec::new();
    let mut tasks: Vec<GanttTask> = Vec::new();
    let mut ends_by_id: HashMap<String, i64> = HashMap::new();
    let mut current_section: Option<usize> = None;
    let mut date_format_seen = false;

    for stmt in statements {
        if let Some(rest) = stmt.strip_prefix("title ") {
            let rest = rest.trim();
            if title.is_some() || rest.is_empty() || !ok_label(rest) {
                return None;
            }
            title = Some(rest.to_string());
            continue;
        }
        if let Some(rest) = stmt.strip_prefix("dateFormat ") {
            if date_format_seen || rest.trim() != "YYYY-MM-DD" {
                return None;
            }
            date_format_seen = true;
            continue;
        }
        if let Some(rest) = stmt.strip_prefix("section ") {
            let rest = rest.trim();
            if rest.is_empty() || !ok_label(rest) || sections.len() >= MAX_SECTIONS {
                return None;
            }
            current_section = Some(sections.len());
            sections.push(rest.to_string());
            continue;
        }
        let (name, spec) = stmt.split_once(':')?;
        let name = name.trim();
        if name.is_empty() || !ok_label(name) || tasks.len() >= MAX_TASKS {
            return None;
        }
        let parts: Vec<&str> = spec.split(',').map(str::trim).collect();
        let mut milestone = false;
        let mut seen_tags: Vec<&str> = Vec::new();
        let mut id: Option<&str> = None;
        let mut i = 0;
        while i < parts.len() {
            let p = parts[i];
            if matches!(p, "done" | "active" | "crit" | "milestone") {
                if seen_tags.contains(&p) {
                    return None;
                }
                seen_tags.push(p);
                if p == "milestone" {
                    milestone = true;
                }
                i += 1;
                continue;
            }
            if parse_date(p).is_some() || p.starts_with("after ") || parse_duration(p).is_some() {
                break;
            }
            if id.is_none() && is_ident(p) {
                id = Some(p);
                i += 1;
                continue;
            }
            return None;
        }
        let start_spec = parts.get(i)?;
        let end_spec = parts.get(i + 1)?;
        if parts.len() > i + 2 {
            return None;
        }
        let start = if let Some(d) = parse_date(start_spec) {
            d
        } else {
            let dep = start_spec.strip_prefix("after ")?.trim();
            if !is_ident(dep) {
                return None;
            }
            *ends_by_id.get(dep)?
        };
        let end = if let Some(d) = parse_date(end_spec) {
            d
        } else {
            let n = parse_duration(end_spec)?;
            start + n
        };
        if end < start || end - start > MAX_GANTT_DAYS {
            return None;
        }
        if let Some(id) = id {
            if ends_by_id.contains_key(id) {
                return None;
            }
            ends_by_id.insert(id.to_string(), end);
        }
        let section = match current_section {
            Some(s) => s,
            None => {
                if sections.is_empty() {
                    sections.push(String::new());
                }
                0
            }
        };
        tasks.push(GanttTask {
            name: name.to_string(),
            section,
            start,
            end,
            milestone,
        });
    }
    if tasks.is_empty() {
        return None;
    }
    let min_day = tasks.iter().map(|t| t.start).min().unwrap();
    let max_day = tasks.iter().map(|t| t.end).max().unwrap();
    if max_day - min_day > MAX_GANTT_DAYS {
        return None;
    }

    const PPD: f32 = 18.0; // pixels per day
    let mut left_w: f32 = 120.0;
    for t in &tasks {
        left_w = left_w.max(text_width(&t.name) + 16.0);
    }
    for s in &sections {
        left_w = left_w.max(text_width(s) + 16.0);
    }
    let x0 = left_w + 24.0;
    let mut items = Vec::new();
    let mut y = 0.0;
    if let Some(title) = &title {
        items.push(Item::Text {
            x: 0.0,
            y,
            text: title.clone(),
        });
        y += 28.0;
    }
    // Date axis: baseline plus first/last date labels.
    let axis_y = y + 14.0;
    let span_w = (max_day - min_day) as f32 * PPD;
    items.push(Item::Line {
        x1: x0,
        y1: axis_y,
        x2: x0 + span_w,
        y2: axis_y,
        arrow: false,
    });
    items.push(Item::Text {
        x: x0,
        y: axis_y - 16.0,
        text: format_date(min_day),
    });
    let last = format_date(max_day);
    items.push(Item::Text {
        x: x0 + span_w - text_width(&last),
        y: axis_y - 16.0,
        text: last,
    });
    y = axis_y + 12.0;
    let mut last_section: Option<usize> = None;
    for t in &tasks {
        if last_section != Some(t.section) {
            let name = &sections[t.section];
            if !name.is_empty() {
                items.push(Item::Text {
                    x: 0.0,
                    y,
                    text: name.clone(),
                });
                y += 24.0;
            }
            last_section = Some(t.section);
        }
        items.push(Item::Text {
            x: 0.0,
            y: y + 2.0,
            text: t.name.clone(),
        });
        let bx = x0 + (t.start - min_day) as f32 * PPD;
        if t.milestone {
            items.push(Item::Rect {
                x: bx - 6.0,
                y: y + 3.0,
                w: 12.0,
                h: 12.0,
                label: String::new(),
            });
        } else {
            let days = (t.end - t.start).max(1);
            items.push(Item::Rect {
                x: bx,
                y,
                w: days as f32 * PPD,
                h: 18.0,
                label: String::new(),
            });
        }
        y += 26.0;
    }
    finish(items)
}

// ---------------------------------------------------------------------------
// mindmap
// ---------------------------------------------------------------------------

struct MNode {
    label: String,
    depth: usize,
    children: Vec<usize>,
    w: f32,
    h: f32,
}

fn mindmap_shape(text: &str) -> Option<(String, Shape)> {
    if text.contains("::") || text.starts_with("))") || text.starts_with(")(") {
        return None;
    }
    let shaped = |body: &str| -> Option<(String, Shape)> {
        let (open, close, shape) =
            if body.starts_with("((") && body.ends_with("))") && body.len() >= 4 {
                ("((", "))", Shape::Circle)
            } else if body.starts_with("{{") && body.ends_with("}}") && body.len() >= 4 {
                ("{{", "}}", Shape::Box)
            } else if body.starts_with('[') && body.ends_with(']') && body.len() >= 2 {
                ("[", "]", Shape::Box)
            } else if body.starts_with('(') && body.ends_with(')') && body.len() >= 2 {
                ("(", ")", Shape::Box)
            } else {
                return None;
            };
        let inner = unquote(body[open.len()..body.len() - close.len()].trim());
        if !ok_label(inner) {
            return None;
        }
        Some((inner.to_string(), shape))
    };
    if let Some(result) = shaped(text) {
        return Some(result);
    }
    // Optional id prefix before a shape, e.g. `root((mindmap))`.
    if let Some(i) = text.find(['(', '[', '{']) {
        let prefix = &text[..i];
        if is_ident(prefix)
            && let Some(result) = shaped(&text[i..])
        {
            return Some(result);
        }
        return None;
    }
    if !ok_label(text) {
        return None;
    }
    Some((text.to_string(), Shape::Box))
}

fn mindmap(source: &str) -> Option<Diagram> {
    let mut nodes: Vec<MNode> = Vec::new();
    // Stack of (indent, node index).
    let mut stack: Vec<(usize, usize)> = Vec::new();
    let mut header_seen = false;
    for line in source.lines() {
        if line.trim_start().starts_with("%%{") {
            return None;
        }
        let code = strip_comment(line);
        if code.trim().is_empty() {
            continue;
        }
        if !header_seen {
            if code.trim() != "mindmap" {
                return None;
            }
            header_seen = true;
            continue;
        }
        if nodes.len() >= MAX_NODES {
            return None;
        }
        let indent: usize = code
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .map(|c| if c == '\t' { 4 } else { 1 })
            .sum();
        let text = code.trim();
        let (label, shape) = mindmap_shape(text)?;
        let depth = if stack.is_empty() {
            if !nodes.is_empty() {
                return None; // second root
            }
            0
        } else {
            while let Some(&(top_indent, _)) = stack.last() {
                if top_indent >= indent {
                    stack.pop();
                } else {
                    break;
                }
            }
            if stack.is_empty() {
                return None; // second root
            }
            let parent = stack.last().unwrap().1;
            let depth = nodes[parent].depth + 1;
            if depth > MAX_DEPTH {
                return None;
            }
            let index = nodes.len();
            nodes[parent].children.push(index);
            depth
        };
        let tw = text_width(&label);
        let (w, h) = if shape == Shape::Circle {
            let side = (tw + 24.0).max(48.0);
            (side, side)
        } else {
            ((tw + 24.0).max(48.0), 32.0)
        };
        nodes.push(MNode {
            label,
            depth,
            children: Vec::new(),
            w,
            h,
        });
        stack.push((indent, nodes.len() - 1));
    }
    if nodes.is_empty() {
        return None;
    }

    const HGAP: f32 = 56.0;
    const VGAP: f32 = 16.0;
    let max_depth = nodes.iter().map(|n| n.depth).max().unwrap_or(0);
    let mut col_w = vec![0.0f32; max_depth + 1];
    for n in &nodes {
        col_w[n.depth] = col_w[n.depth].max(n.w);
    }
    let mut col_x = vec![0.0f32; max_depth + 1];
    let mut acc = 0.0;
    for d in 0..=max_depth {
        col_x[d] = acc;
        acc += col_w[d] + HGAP;
    }
    // Subtree heights (children always have larger indices than parents).
    let mut sub_h = vec![0.0f32; nodes.len()];
    for u in (0..nodes.len()).rev() {
        let child_sum: f32 = nodes[u].children.iter().map(|&c| sub_h[c]).sum();
        sub_h[u] = (nodes[u].h + VGAP).max(child_sum);
    }
    let mut centers = vec![(0.0f32, 0.0f32); nodes.len()];
    fn place(
        u: usize,
        y0: f32,
        nodes: &[MNode],
        sub_h: &[f32],
        col_x: &[f32],
        centers: &mut [(f32, f32)],
    ) {
        let block = sub_h[u];
        let cy = y0 + block / 2.0;
        centers[u] = (col_x[nodes[u].depth], cy);
        let child_sum: f32 = nodes[u].children.iter().map(|&c| sub_h[c]).sum();
        let mut child_y = y0 + (block - child_sum) / 2.0;
        for &c in &nodes[u].children {
            place(c, child_y, nodes, sub_h, col_x, centers);
            child_y += sub_h[c];
        }
    }
    place(0, 0.0, &nodes, &sub_h, &col_x, &mut centers);

    let mut items = Vec::new();
    for (u, n) in nodes.iter().enumerate() {
        let (x, cy) = centers[u];
        items.push(Item::Rect {
            x,
            y: cy - n.h / 2.0,
            w: n.w,
            h: n.h,
            label: n.label.clone(),
        });
        for &c in &n.children {
            let (cx, ccy) = centers[c];
            items.push(Item::Line {
                x1: x + n.w,
                y1: cy,
                x2: cx,
                y2: ccy,
                arrow: false,
            });
        }
    }
    finish(items)
}

// ---------------------------------------------------------------------------
// gitGraph
// ---------------------------------------------------------------------------

struct GitCommit {
    branch: usize,
    step: usize,
    id: String,
    parents: Vec<usize>,
}

struct GitBranch {
    name: String,
    lane: usize,
    point: Option<usize>,
    head: Option<usize>,
}

fn git_graph(statements: &[String]) -> Option<Diagram> {
    let mut branches: Vec<GitBranch> = vec![GitBranch {
        name: "main".to_string(),
        lane: 0,
        point: None,
        head: None,
    }];
    let mut branch_index: HashMap<String, usize> = HashMap::new();
    branch_index.insert("main".to_string(), 0);
    let mut commits: Vec<GitCommit> = Vec::new();
    let mut commit_ids: HashMap<String, ()> = HashMap::new();
    let mut current = 0usize;

    for stmt in statements {
        let mut words = stmt.split_whitespace();
        let keyword = words.next()?;
        let rest: Vec<&str> = words.collect();
        match keyword {
            "commit" => {
                if commits.len() >= MAX_COMMITS {
                    return None;
                }
                let id = if rest.is_empty() {
                    format!("c{}", commits.len() + 1)
                } else if rest.len() == 2 && rest[0] == "id:" {
                    let raw = rest[1];
                    let id = if raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2 {
                        &raw[1..raw.len() - 1]
                    } else {
                        raw
                    };
                    if !ok_label(id) || id.is_empty() {
                        return None;
                    }
                    id.to_string()
                } else {
                    return None; // type:/tag: and other attributes unsupported
                };
                if commit_ids.contains_key(&id) {
                    return None;
                }
                commit_ids.insert(id.clone(), ());
                let branch = &branches[current];
                let mut parents = Vec::new();
                if let Some(head) = branch.head {
                    parents.push(head);
                } else if let Some(point) = branch.point {
                    parents.push(point);
                }
                let step = commits.len();
                commits.push(GitCommit {
                    branch: current,
                    step,
                    id,
                    parents,
                });
                branches[current].head = Some(commits.len() - 1);
            }
            "branch" => {
                if rest.len() != 1 || !is_ident(rest[0]) || branches.len() >= MAX_BRANCHES {
                    return None;
                }
                let name = rest[0];
                if branch_index.contains_key(name) {
                    return None;
                }
                branch_index.insert(name.to_string(), branches.len());
                branches.push(GitBranch {
                    name: name.to_string(),
                    lane: branches.len(),
                    point: branches[current].head,
                    head: None,
                });
            }
            "checkout" | "switch" => {
                if rest.len() != 1 {
                    return None;
                }
                current = *branch_index.get(rest[0])?;
            }
            "merge" => {
                if rest.len() != 1 || commits.len() >= MAX_COMMITS {
                    return None;
                }
                let source = *branch_index.get(rest[0])?;
                if source == current {
                    return None;
                }
                let source_head = branches[source].head?;
                let id = format!("c{}", commits.len() + 1);
                if commit_ids.contains_key(&id) {
                    return None;
                }
                commit_ids.insert(id.clone(), ());
                let mut parents = Vec::new();
                if let Some(head) = branches[current].head {
                    parents.push(head);
                }
                parents.push(source_head);
                let step = commits.len();
                commits.push(GitCommit {
                    branch: current,
                    step,
                    id,
                    parents,
                });
                branches[current].head = Some(commits.len() - 1);
            }
            _ => return None,
        }
    }
    if commits.is_empty() {
        return None;
    }

    let x_of = |step: usize| 140.0 + step as f32 * 64.0;
    let y_of = |lane: usize| lane as f32 * 72.0;
    let mut items = Vec::new();
    for branch in &branches {
        items.push(Item::Text {
            x: 0.0,
            y: y_of(branch.lane) - 8.0,
            text: branch.name.clone(),
        });
    }
    for commit in &commits {
        let x = x_of(commit.step);
        let y = y_of(branches[commit.branch].lane);
        for &p in &commit.parents {
            let px = x_of(commits[p].step);
            let py = y_of(branches[commits[p].branch].lane);
            items.push(Item::Line {
                x1: px,
                y1: py,
                x2: x,
                y2: y,
                arrow: false,
            });
        }
        items.push(Item::Rect {
            x: x - 9.0,
            y: y - 9.0,
            w: 18.0,
            h: 18.0,
            label: String::new(),
        });
        let tw = text_width(&commit.id);
        items.push(Item::Text {
            x: x - tw / 2.0,
            y: y + 12.0,
            text: commit.id.clone(),
        });
    }
    finish(items)
}

// ---------------------------------------------------------------------------
// pie
// ---------------------------------------------------------------------------

fn pie(header: &str, statements: &[String]) -> Option<Diagram> {
    let mut rest = header.strip_prefix("pie")?.trim();
    let mut show_data = false;
    if rest == "showData" || rest.starts_with("showData ") {
        show_data = true;
        rest = rest["showData".len()..].trim();
    }
    let mut title: Option<String> = None;
    if !rest.is_empty() {
        let t = rest.strip_prefix("title")?;
        if !t.is_empty() && !t.starts_with(char::is_whitespace) {
            return None;
        }
        let t = t.trim();
        if t.is_empty() || !ok_label(t) {
            return None;
        }
        title = Some(t.to_string());
    }
    let mut slices: Vec<(String, f64)> = Vec::new();
    for stmt in statements {
        if slices.len() >= MAX_SLICES {
            return None;
        }
        let inner = stmt.strip_prefix('"')?;
        let end = inner.find('"')?;
        let label = &inner[..end];
        if label.is_empty() || !ok_label(label) {
            return None;
        }
        let value = inner[end + 1..].trim().strip_prefix(':')?.trim();
        let value: f64 = value.parse().ok()?;
        if !value.is_finite() || value < 0.0 || value > 1e12 {
            return None;
        }
        slices.push((label.to_string(), value));
    }
    let total: f64 = slices.iter().map(|(_, v)| v).sum();
    if slices.is_empty() || total <= 0.0 || !total.is_finite() {
        return None;
    }

    let r: f32 = 120.0;
    let (cx, cy) = (160.0, 160.0);
    let mut items = Vec::new();
    if let Some(title) = &title {
        items.push(Item::Text {
            x: cx - text_width(title) / 2.0,
            y: 0.0,
            text: title.clone(),
        });
    }
    let tau = 2.0 * std::f64::consts::PI;
    let mut acc = 0.0f64;
    for (label, value) in &slices {
        let start = -std::f64::consts::FRAC_PI_2 + tau * acc / total;
        acc += value;
        let end = -std::f64::consts::FRAC_PI_2 + tau * acc / total;
        items.push(Item::Sector {
            cx,
            cy,
            r,
            start: start as f32,
            end: end as f32,
            label: label.clone(),
        });
        let pct = value / total * 100.0;
        let display = if show_data {
            format!("{label}: {value} ({pct:.1}%)")
        } else {
            format!("{label} ({pct:.1}%)")
        };
        let mid = (start + end) / 2.0;
        let (cos, sin) = (mid.cos(), mid.sin());
        let mut lx = cx + cos as f32 * (r + 18.0);
        let ly = cy + sin as f32 * (r + 18.0) - 8.0;
        let tw = text_width(&display);
        if cos < -0.1 {
            lx -= tw;
        } else if cos.abs() <= 0.1 {
            lx -= tw / 2.0;
        }
        items.push(Item::Text {
            x: lx,
            y: ly,
            text: display,
        });
    }
    finish(items)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn rects(d: &Diagram) -> Vec<&Item> {
        d.items
            .iter()
            .filter(|i| matches!(i, Item::Rect { .. }))
            .collect()
    }

    fn lines(d: &Diagram) -> Vec<&Item> {
        d.items
            .iter()
            .filter(|i| matches!(i, Item::Line { .. }))
            .collect()
    }

    fn texts(d: &Diagram) -> Vec<&Item> {
        d.items
            .iter()
            .filter(|i| matches!(i, Item::Text { .. }))
            .collect()
    }

    fn rect_by_label<'a>(d: &'a Diagram, label: &str) -> &'a Item {
        rects(d)
            .into_iter()
            .find(|i| matches!(i, Item::Rect { label: l, .. } if l == label))
            .unwrap_or_else(|| panic!("missing rect {label}"))
    }

    fn rect_xy(d: &Diagram, label: &str) -> (f32, f32) {
        match rect_by_label(d, label) {
            Item::Rect { x, y, .. } => (*x, *y),
            _ => unreachable!(),
        }
    }

    fn has_text(d: &Diagram, text: &str) -> bool {
        texts(d)
            .iter()
            .any(|i| matches!(i, Item::Text { text: t, .. } if t == text))
    }

    fn canvas_ok(d: &Diagram) {
        assert!(d.width > 0.0 && d.height > 0.0);
        assert!(d.width.is_finite() && d.height.is_finite());
        assert!(d.width <= MAX_COORD && d.height <= MAX_COORD);
        for item in &d.items {
            match item {
                Item::Rect { x, y, w, h, .. } => {
                    assert!(*x >= 0.0 && *y >= 0.0 && *w > 0.0 && *h > 0.0);
                    assert!(x + w <= d.width && y + h <= d.height);
                }
                Item::Line { x1, y1, x2, y2, .. } => {
                    for v in [x1, y1, x2, y2] {
                        assert!(v.is_finite() && *v >= 0.0);
                    }
                }
                Item::Text { x, y, text } => {
                    assert!(*x >= 0.0 && *y >= 0.0);
                    assert!(x + text_width(text) <= d.width + 0.01);
                    assert!(y + TEXT_HEIGHT <= d.height + 0.01);
                }
                Item::Sector {
                    cx,
                    cy,
                    r,
                    start,
                    end,
                    ..
                } => {
                    assert!(*r > 0.0 && end > start);
                    assert!(cx - r >= 0.0 && cy - r >= 0.0);
                    assert!(cx + r <= d.width && cy + r <= d.height);
                }
            }
        }
    }

    // -- flowchart ----------------------------------------------------------

    #[test]
    fn flowchart_td_basic() {
        let d = layout("flowchart TD\nA[Start] --> B[End]").unwrap();
        canvas_ok(&d);
        assert_eq!(rects(&d).len(), 2);
        let centre = |label: &str| match rect_by_label(&d, label) {
            Item::Rect { x, y, w, h, .. } => (x + w / 2.0, y + h / 2.0),
            _ => unreachable!(),
        };
        let (ax, ay) = centre("Start");
        let (bx, by) = centre("End");
        assert!(by > ay, "TD layers must go down");
        assert!((ax - bx).abs() < 0.01, "single chain stays centred");
        let arrow_lines: Vec<_> = lines(&d)
            .into_iter()
            .filter(|i| matches!(i, Item::Line { arrow: true, .. }))
            .collect();
        assert_eq!(arrow_lines.len(), 1);
    }

    #[test]
    fn flowchart_lr_basic() {
        let d = layout("graph LR\nA --> B --> C").unwrap();
        canvas_ok(&d);
        let (ax, _) = rect_xy(&d, "A");
        let (bx, _) = rect_xy(&d, "B");
        let (cx, _) = rect_xy(&d, "C");
        assert!(ax < bx && bx < cx, "LR layers must go right");
        assert_eq!(rects(&d).len(), 3);
        assert_eq!(lines(&d).len(), 2);
    }

    #[test]
    fn flowchart_shapes_all_parse() {
        let src = "flowchart TD\nA[rect]\nB(round)\nC((circle))\nD{diamond}\n\
                   E([stadium])\nF{{hex}}\nG[[sub]]\nH[(cyl)]\nI>asym]\nJ[\"quoted\"]";
        let d = layout(src).unwrap();
        canvas_ok(&d);
        assert_eq!(rects(&d).len(), 10);
        for label in [
            "rect", "round", "circle", "diamond", "stadium", "hex", "sub", "cyl", "asym", "quoted",
        ] {
            rect_by_label(&d, label);
        }
        // Circle is square, diamond is taller than a plain box.
        match rect_by_label(&d, "circle") {
            Item::Rect { w, h, .. } => assert_eq!(w, h),
            _ => unreachable!(),
        }
    }

    #[test]
    fn flowchart_edge_styles_and_labels() {
        let src = "flowchart LR\nA -->|yes| B\nA -- no --> C\nA -.-> D\nA -.- E\nA ==> F\nA === G";
        let d = layout(src).unwrap();
        canvas_ok(&d);
        assert_eq!(lines(&d).len(), 6);
        let arrows = lines(&d)
            .into_iter()
            .filter(|i| matches!(i, Item::Line { arrow: true, .. }))
            .count();
        assert_eq!(arrows, 4); // -->, -.->, ==> and -- no -->
        assert!(has_text(&d, "yes"));
        assert!(has_text(&d, "no"));
    }

    #[test]
    fn flowchart_long_dashes_and_chains() {
        let d = layout("flowchart TD\nA ----> B ---- C\nA == text ==> D").unwrap();
        canvas_ok(&d);
        assert_eq!(rects(&d).len(), 4);
        assert!(has_text(&d, "text"));
    }

    #[test]
    fn flowchart_semicolons_and_comments() {
        let d =
            layout("flowchart TD\nA --> B; B --> C %% trailing comment\n%% whole line\n").unwrap();
        assert_eq!(rects(&d).len(), 3);
        assert_eq!(lines(&d).len(), 2);
        // Semicolon inside a label is preserved.
        let d = layout("flowchart TD\nA[a;b] --> C").unwrap();
        rect_by_label(&d, "a;b");
    }

    #[test]
    fn flowchart_self_loop_and_cycle_terminate() {
        let d = layout("flowchart TD\nA --> A\nB --> C\nC --> B").unwrap();
        canvas_ok(&d);
        assert_eq!(rects(&d).len(), 3);
        assert!(lines(&d).len() >= 4); // 3 self-loop segments + 2 cycle edges
    }

    #[test]
    fn flowchart_rejects_unsupported() {
        for src in [
            "flowchart RL\nA --> B",
            "flowchart BT\nA --> B",
            "flowchart TD\nsubgraph one\nA --> B\nend",
            "flowchart TD\nstyle A fill:#f9f",
            "flowchart TD\nclassDef foo fill:#f00",
            "flowchart TD\nA --> B\ndirection LR",
            "flowchart TD\nA --> B & C",
            "flowchart TD\nA ---o B",
            "flowchart TD\nA[/trap/]",
            "flowchart TD\nA --> B\nthis is garbage",
            "flowchart TD\nA -->|a|-->|b| B",
            "flowchart",
            "flowchart TD extra",
        ] {
            assert!(layout(src).is_none(), "should reject: {src}");
        }
    }

    #[test]
    fn flowchart_limits() {
        // Too many nodes.
        let mut src = String::from("flowchart TD\n");
        for i in 0..300 {
            src.push_str(&format!("n{i}\n"));
        }
        assert!(layout(&src).is_none());
        // Label too long.
        let long = "x".repeat(300);
        assert!(layout(&format!("flowchart TD\nA[{long}]")).is_none());
        // Source too large.
        let big = format!("flowchart TD\n%% {}", "x".repeat(MAX_SOURCE_BYTES));
        assert!(layout(&big).is_none());
        // Too many lines.
        let mut many = String::from("flowchart TD\n");
        for _ in 0..MAX_LINES + 1 {
            many.push_str("A\n");
        }
        assert!(layout(&many).is_none());
    }

    #[test]
    fn flowchart_empty_is_ok() {
        let d = layout("flowchart TD").unwrap();
        assert!(d.items.is_empty());
        assert!(d.width > 0.0 && d.height > 0.0);
    }

    // -- sequenceDiagram ----------------------------------------------------

    #[test]
    fn sequence_basic() {
        let src = "sequenceDiagram\nparticipant A as Alice\nactor B\nA->>B: hello\nB-->>A: reply\nA->B: plain";
        let d = layout(src).unwrap();
        canvas_ok(&d);
        rect_by_label(&d, "Alice");
        rect_by_label(&d, "B");
        // 2 participant boxes + 3 message lines + 2 lifelines.
        assert_eq!(rects(&d).len(), 2);
        assert_eq!(lines(&d).len(), 5);
        let arrows = lines(&d)
            .into_iter()
            .filter(|i| matches!(i, Item::Line { arrow: true, .. }))
            .count();
        assert_eq!(arrows, 2); // ->> and -->>
        assert!(has_text(&d, "hello"));
        assert!(has_text(&d, "reply"));
    }

    #[test]
    fn sequence_implicit_participants_and_order() {
        let d = layout("sequenceDiagram\nX->>Y: one\nparticipant Z\nY->>Z: two").unwrap();
        let xs: Vec<f32> = ["X", "Y", "Z"].iter().map(|l| rect_xy(&d, l).0).collect();
        assert!(xs[0] < xs[1] && xs[1] < xs[2]);
    }

    #[test]
    fn sequence_self_message_and_notes() {
        let src = "sequenceDiagram\nA->>A: think\nNote over A: note\nNote right of A: right\nNote left of A: left";
        let d = layout(src).unwrap();
        canvas_ok(&d);
        assert!(has_text(&d, "think"));
        for label in ["note", "right", "left"] {
            rect_by_label(&d, label);
        }
        // 1 participant box + 3 note boxes; notes must not create participants.
        assert_eq!(rects(&d).len(), 4);
        // Self message = 3 segments, plus lifeline.
        assert_eq!(lines(&d).len(), 4);
    }

    #[test]
    fn sequence_note_over_pair_and_autonumber() {
        let src = "sequenceDiagram\nautonumber\nA->>B: one\nNote over A,B: shared\nB->>A: two";
        let d = layout(src).unwrap();
        rect_by_label(&d, "shared");
        assert!(has_text(&d, "1 one"));
        assert!(has_text(&d, "2 two"));
        // 2 participant boxes + 1 note box; `Note over A,B` reuses A and B.
        assert_eq!(rects(&d).len(), 3);
    }

    #[test]
    fn sequence_message_text_keeps_semicolons() {
        let d = layout("sequenceDiagram\nA->>B: hello; world").unwrap();
        assert!(has_text(&d, "hello; world"));
    }

    #[test]
    fn sequence_rejects_unsupported() {
        for src in [
            "sequenceDiagram\nloop forever\nA->>B: x\nend",
            "sequenceDiagram\nactivate A\nA->>B: x",
            "sequenceDiagram\nA->>+B: x",
            "sequenceDiagram\nA-xB: x",
            "sequenceDiagram\nA-)B: x",
            "sequenceDiagram\nautonumber 5",
            "sequenceDiagram\nalt choice\nA->>B: x\nend",
            "sequenceDiagram\nA->>B: x\nunknown statement",
            "sequenceDiagram\nparticipant A\nparticipant A",
            "sequenceDiagram",
        ] {
            assert!(layout(src).is_none(), "should reject: {src}");
        }
    }

    #[test]
    fn sequence_participant_limit() {
        let mut src = String::from("sequenceDiagram\n");
        for i in 0..MAX_PARTICIPANTS + 1 {
            src.push_str(&format!("participant p{i}\n"));
        }
        assert!(layout(&src).is_none());
    }

    // -- classDiagram -------------------------------------------------------

    #[test]
    fn class_basic() {
        let src = "classDiagram\nclass Animal {\n+int age\n+bark()\n}\nAnimal : +sleep()\n\
                   class Dog\nAnimal <|-- Dog : extends\nDog *-- Bone\nDog --> Toy : plays";
        let d = layout(src).unwrap();
        canvas_ok(&d);
        rect_by_label(&d, "Animal");
        rect_by_label(&d, "Dog");
        rect_by_label(&d, "Bone");
        rect_by_label(&d, "Toy");
        assert!(has_text(&d, "+int age"));
        assert!(has_text(&d, "+bark()"));
        assert!(has_text(&d, "+sleep()"));
        assert!(has_text(&d, "extends"));
        assert!(has_text(&d, "plays"));
        // Inheritance arrow points from Dog to Animal.
        let (_ax, ay) = rect_xy(&d, "Animal");
        let (_dx, dy) = rect_xy(&d, "Dog");
        assert!(dy > ay, "Dog below Animal in TB");
        let inheritance = lines(&d)
            .into_iter()
            .filter(|i| matches!(i, Item::Line { arrow: true, y2, .. } if *y2 < dy))
            .count();
        assert!(inheritance >= 1);
    }

    #[test]
    fn class_single_line_block_and_generics() {
        let d = layout("classDiagram\nclass Box { +List~int~ items; +size() }").unwrap();
        assert!(has_text(&d, "+List<int> items"));
        assert!(has_text(&d, "+size()"));
    }

    #[test]
    fn class_direction_lr() {
        let d = layout("classDiagram\ndirection LR\nA --> B").unwrap();
        let (ax, _) = rect_xy(&d, "A");
        let (bx, _) = rect_xy(&d, "B");
        assert!(ax < bx);
    }

    #[test]
    fn class_rejects_unsupported() {
        for src in [
            "classDiagram\nnote for A \"hi\"",
            "classDiagram\nA \"1\" -- \"*\" B",
            "classDiagram\nclass A {",
            "classDiagram\ncssClass \"A\" foo",
            "classDiagram\nA --> B\nbogus line here",
        ] {
            assert!(layout(src).is_none(), "should reject: {src}");
        }
    }

    // -- erDiagram ----------------------------------------------------------

    #[test]
    fn er_basic() {
        let src = "erDiagram\nCUSTOMER {\nstring name\nstring email PK\n}\n\
                   CUSTOMER ||--o{ ORDER : places\nORDER ||--|{ LINE_ITEM : contains";
        let d = layout(src).unwrap();
        canvas_ok(&d);
        rect_by_label(&d, "CUSTOMER");
        rect_by_label(&d, "ORDER");
        rect_by_label(&d, "LINE_ITEM");
        assert!(has_text(&d, "string name"));
        assert!(has_text(&d, "string email [PK]"));
        assert!(has_text(&d, "places"));
        assert!(has_text(&d, "contains"));
        assert!(has_text(&d, "||"));
        assert!(has_text(&d, "o{"));
        assert!(has_text(&d, "|{"));
        // ER relations never carry arrowheads.
        assert!(
            lines(&d)
                .iter()
                .all(|i| matches!(i, Item::Line { arrow: false, .. }))
        );
    }

    #[test]
    fn er_dotted_and_bare_entity() {
        let d = layout("erDiagram\nA\nA |o..o{ B : maybe").unwrap();
        rect_by_label(&d, "A");
        rect_by_label(&d, "B");
        assert!(has_text(&d, "maybe"));
    }

    #[test]
    fn er_rejects_bad_cardinality_and_syntax() {
        for src in [
            "erDiagram\nA ||--xx B : bad",
            "erDiagram\nA -- B : missing",
            "erDiagram\nA ||--o{ B",
            "erDiagram\nA {\nstring\n}",
            "erDiagram\nA {\nstring name XX\n}",
            "erDiagram\nA {",
        ] {
            assert!(layout(src).is_none(), "should reject: {src}");
        }
    }

    // -- gantt --------------------------------------------------------------

    #[test]
    fn gantt_basic() {
        let src = "gantt\ntitle Plan\ndateFormat YYYY-MM-DD\nsection Build\n\
                   Task A :a1, 2024-01-01, 2024-01-10\n\
                   Task B :after a1, 3d\n\
                   section Ship\n\
                   Milestone :milestone, m1, 2024-01-20, 0d";
        // 0d is rejected (duration >= 1); use a date end for the milestone.
        let src = src.replace("2024-01-20, 0d", "2024-01-20, 2024-01-20");
        let d = layout(&src).unwrap();
        canvas_ok(&d);
        assert!(has_text(&d, "Plan"));
        assert!(has_text(&d, "Build"));
        assert!(has_text(&d, "Ship"));
        assert!(has_text(&d, "Task A"));
        assert!(has_text(&d, "Task B"));
        assert!(has_text(&d, "2024-01-01"));
        // 2 task bars + 1 milestone square.
        assert_eq!(rects(&d).len(), 3);
        // Task B starts where Task A ends (after semantics).
        let bars: Vec<(f32, f32)> = rects(&d)
            .into_iter()
            .filter_map(|i| match i {
                Item::Rect { x, w, h, .. } if *h == 18.0 => Some((*x, *w)),
                _ => None,
            })
            .collect();
        assert_eq!(bars.len(), 2);
        assert!((bars[0].0 + bars[0].1 - bars[1].0).abs() < 0.01);
    }

    #[test]
    fn gantt_week_duration_and_default_format() {
        let d = layout("gantt\nT :2024-03-01, 2w").unwrap();
        match rects(&d)[0] {
            Item::Rect { w, .. } => assert_eq!(*w, 14.0 * 18.0),
            _ => unreachable!(),
        }
    }

    #[test]
    fn gantt_rejects_bad_input() {
        for src in [
            "gantt\ndateFormat DD/MM/YYYY\nT :2024-01-01, 2024-01-02",
            "gantt\naxisFormat %m\nT :2024-01-01, 2024-01-02",
            "gantt\nT :2024-02-30, 2024-03-01",
            "gantt\nT :2024-13-01, 2024-01-02",
            "gantt\nT :2024-01-05, 2024-01-01",
            "gantt\nT :after missing, 2d",
            "gantt\nT :2024-01-01, 3h",
            "gantt\nT :2024-01-01",
            "gantt\ntickInterval 1week\nT :2024-01-01, 2d",
            "gantt",
        ] {
            assert!(layout(src).is_none(), "should reject: {src}");
        }
    }

    #[test]
    fn gantt_date_math_roundtrip() {
        for days in [0i64, 1, 31, 365, 19723, -1, -365] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
        assert_eq!(parse_date("1970-01-01"), Some(0));
        assert_eq!(parse_date("2024-02-29"), Some(days_from_civil(2024, 2, 29)));
        assert_eq!(parse_date("2023-02-29"), None);
        assert_eq!(format_date(0), "1970-01-01");
    }

    // -- mindmap ------------------------------------------------------------

    #[test]
    fn mindmap_basic() {
        let src = "mindmap\nroot((Root))\n  Child A\n    Leaf\n  Child B\n";
        let d = layout(src).unwrap();
        canvas_ok(&d);
        assert_eq!(rects(&d).len(), 4);
        assert_eq!(lines(&d).len(), 3);
        let (rx, _) = rect_xy(&d, "Root");
        let (ax, _) = rect_xy(&d, "Child A");
        let (lx, _) = rect_xy(&d, "Leaf");
        assert!(rx < ax && ax < lx);
        // Root is vertically between its children.
        let (_, ry) = rect_xy(&d, "Root");
        let (_, ay) = rect_xy(&d, "Child A");
        let (_, by) = rect_xy(&d, "Child B");
        assert!(ry > ay && ry < by);
    }

    #[test]
    fn mindmap_shapes_and_id_prefix() {
        let src = "mindmap\nroot((R))\n  a[Square]\n  b(Round)\n  c{{Hex}}\n  plain text";
        let d = layout(src).unwrap();
        for label in ["R", "Square", "Round", "Hex", "plain text"] {
            rect_by_label(&d, label);
        }
    }

    #[test]
    fn mindmap_rejects_bad_trees() {
        for src in [
            "mindmap\nRoot\nSecond root",
            "mindmap\nRoot\n  A\n::icon(fa fa-book)",
            "mindmap\nRoot\n  ))bang((",
            "mindmap",
        ] {
            assert!(layout(src).is_none(), "should reject: {src}");
        }
    }

    // -- gitGraph -----------------------------------------------------------

    #[test]
    fn gitgraph_basic() {
        let src = "gitGraph\ncommit\ncommit id: \"base\"\nbranch dev\ncheckout dev\n\
                   commit\ncommit\ncheckout main\nmerge dev\ncommit";
        let d = layout(src).unwrap();
        canvas_ok(&d);
        // 6 commits (2 main + 2 dev + 1 merge + 1 final).
        let boxes: Vec<_> = rects(&d)
            .into_iter()
            .filter(|i| matches!(i, Item::Rect { w, h, .. } if *w == 18.0 && *h == 18.0))
            .collect();
        assert_eq!(boxes.len(), 6);
        assert!(has_text(&d, "base"));
        assert!(has_text(&d, "main"));
        assert!(has_text(&d, "dev"));
        // dev commits sit on a different lane than main.
        assert!(lines(&d).len() >= 6);
    }

    #[test]
    fn gitgraph_switch_alias() {
        let d = layout("gitGraph\ncommit\nbranch b\nswitch b\ncommit").unwrap();
        assert_eq!(rects(&d).len(), 2);
    }

    #[test]
    fn gitgraph_rejects_unsupported() {
        for src in [
            "gitGraph\ncheckout nope",
            "gitGraph\ncommit\nmerge main",
            "gitGraph\ncommit type: HIGHLIGHT",
            "gitGraph\ncommit tag: \"v1\"",
            "gitGraph\ncherry-pick id: \"x\"",
            "gitGraph\nbranch b order: 2",
            "gitGraph TB:\ncommit",
            "gitGraph",
            "gitGraph\ncommit id: \"x\"\ncommit id: \"x\"",
        ] {
            assert!(layout(src).is_none(), "should reject: {src}");
        }
    }

    // -- pie ----------------------------------------------------------------

    #[test]
    fn pie_basic_angles_and_labels() {
        let d = layout("pie title Pets\n\"Dogs\" : 50\n\"Cats\" : 30\n\"Birds\" : 20").unwrap();
        canvas_ok(&d);
        let sectors: Vec<_> = d
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Sector {
                    start, end, label, ..
                } => Some((*start, *end, label.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(sectors.len(), 3);
        let first = -std::f32::consts::FRAC_PI_2;
        assert!((sectors[0].0 - first).abs() < 1e-4);
        let sweep: f32 = sectors.iter().map(|(s, e, _)| e - s).sum();
        assert!((sweep - 2.0 * std::f32::consts::PI).abs() < 1e-3);
        // Contiguous slices.
        for w in sectors.windows(2) {
            assert!((w[0].1 - w[1].0).abs() < 1e-4);
        }
        assert!(has_text(&d, "Pets"));
        assert!(texts(&d).iter().any(|i| matches!(i, Item::Text { text, .. } if text.contains("Dogs") && text.contains("50.0%"))));
    }

    #[test]
    fn pie_show_data() {
        let d = layout("pie showData\n\"A\" : 1\n\"B\" : 3").unwrap();
        assert!(
            texts(&d)
                .iter()
                .any(|i| matches!(i, Item::Text { text, .. } if text.contains("A: 1")))
        );
        assert!(
            texts(&d)
                .iter()
                .any(|i| matches!(i, Item::Text { text, .. } if text.contains("25.0%")))
        );
    }

    #[test]
    fn pie_rejects_bad_values() {
        for src in [
            "pie\n\"A\" : 0\n\"B\" : 0",
            "pie\n\"A\" : -1",
            "pie\n\"A\" : abc",
            "pie\nA : 1",
            "pie\n\"A\" : 1e30",
            "pie",
            "pie bogus\n\"A\" : 1",
        ] {
            assert!(layout(src).is_none(), "should reject: {src}");
        }
    }

    // -- dispatch, limits, robustness ---------------------------------------

    #[test]
    fn unknown_kind_and_directives_rejected() {
        for src in [
            "",
            "   \n%% only comments",
            "sankey\nA,B,1",
            "journey\nsection X",
            "flowchart TD\n%%{init: {'theme':'dark'}}%%\nA --> B",
            "---\ntitle: x\n---\nflowchart TD\nA --> B",
        ] {
            assert!(layout(src).is_none(), "should reject: {src}");
        }
    }

    #[test]
    fn determinism() {
        let src = "flowchart TD\nA[Start] --> B{Check}\nB -->|yes| C[Done]\nB -->|no| A";
        let a = layout(src).unwrap();
        let b = layout(src).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn cjk_labels_are_wider() {
        let ascii = layout("flowchart TD\nA[abcd]").unwrap();
        let cjk = layout("flowchart TD\nA[中文字符]").unwrap();
        let wa = match rect_by_label(&ascii, "abcd") {
            Item::Rect { w, .. } => *w,
            _ => unreachable!(),
        };
        let wc = match rect_by_label(&cjk, "中文字符") {
            Item::Rect { w, .. } => *w,
            _ => unreachable!(),
        };
        assert!(wc > wa);
    }

    #[test]
    fn malformed_inputs_never_panic() {
        let cases = [
            "flowchart TD\nA[",
            "flowchart TD\nA(((",
            "flowchart TD\n-->",
            "flowchart TD\nA-->",
            "flowchart TD\nA -->|",
            "flowchart TD\nA -. text",
            "flowchart TD\n\x00\x01",
            "sequenceDiagram\nA->>",
            "sequenceDiagram\nNote over",
            "sequenceDiagram\nNote over A,B,C: x",
            "classDiagram\nA <|--",
            "classDiagram\n:::",
            "erDiagram\nA ||--",
            "erDiagram\n名||--o{ B : x",
            "erDiagram\nA ||--o{ 名名 : x",
            "erDiagram\nA ||..--o{ B : x",
            "gantt\nT :",
            "gantt\nT :a,",
            "gantt\nT :after,2d",
            "mindmap\n  ",
            "mindmap\nroot\n\t\tdeep",
            "gitGraph\ncommit id:",
            "gitGraph\nmerge",
            "pie\n\"\" : 1",
            "pie\n\"A\" :",
            "pie\n\"A\" : 1\n\"B\" : 2;\"C\" : 3",
            "flowchart LR\nA[中文] --> B[日本語]",
        ];
        for src in cases {
            let _ = layout(src); // must not panic; Some or None both fine
        }
    }

    #[test]
    fn edge_limit() {
        let mut src = String::from("flowchart TD\nA\n");
        for _ in 0..MAX_EDGES + 1 {
            src.push_str("A --> A\n");
        }
        assert!(layout(&src).is_none());
    }
}
