//! Independent MIT-licensed Rust fallback for LaTeX-style math.
//!
//! Layout supports grouped symbols, scripts, primes, fractions, indexed roots,
//! matrices, scalable delimiters, operators, functions and spacing commands.
//! The caller measures advances and shapes glyphs. Output coordinates start
//! at the top left of the ink box, with x rightward and y downward.
//! Text uses an em box with 0.8 em ascent and 0.2 em descent.
//!
//! Unsupported syntax, invalid measurements or limits on input, nesting,
//! nodes, matrix dimensions, draw count or geometry produce None so the
//! editor can keep the original source editable.

/// One instruction relative to the top left of the ink box.
#[derive(Clone, Debug, PartialEq)]
pub enum MathDraw {
    /// Text box top at y, baseline at y + 0.8 * size.
    Text {
        text: String,
        x: f32,
        y: f32,
        size: f32,
    },
    /// Solid rectangle for a fraction bar or a radical rule.
    Rule {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    },
}

/// Ink bounds and drawing instructions.
#[derive(Clone, Debug, PartialEq)]
pub struct MathLayout {
    /// Ink width.
    pub width: f32,
    /// Total ascent and descent.
    pub height: f32,
    /// Baseline measured down from the top.
    pub baseline: f32,
    /// Math axis measured down from the top.
    pub axis: f32,
    /// Ordered drawing operations.
    pub draws: Vec<MathDraw>,
}

// Resource limits
const MAX_SOURCE: usize = 64 * 1024;
const MAX_DEPTH: usize = 32;
const MAX_NODES: usize = 8192;
const MAX_DRAWS: usize = 4096;
const MAX_MATRIX_ROWS: usize = 64;
const MAX_MATRIX_COLS: usize = 32;
const MAX_MATRIX_CELLS: usize = 2048;
const MAX_SIZE: f32 = 4096.0;
const MAX_DIM: f32 = 1_000_000.0;

// Layout constants in em units
const ASCENT: f32 = 0.8; // text ascent
const DESCENT: f32 = 0.2; // text descent
const AXIS: f32 = 0.25; // axis height above baseline
const SCRIPT: f32 = 0.7; // first-level script scale
const SCRIPTSCRIPT: f32 = 0.5; // minimum script scale
const RULE: f32 = 0.05; // rule thickness
const FRAC_GAP: f32 = 0.14; // gap to fraction bar
const FRAC_PAD: f32 = 0.10; // horizontal padding
const SQRT_GAP: f32 = 0.10; // gap above radicand
const SQRT_PAD: f32 = 0.08; // right padding
const DELIM_GAP: f32 = 0.06; // delimiter spacing
const MAT_COLSEP: f32 = 0.55; // column spacing
const MAT_ROWSEP: f32 = 0.35; // row spacing
const SCRIPT_KERN: f32 = 0.03; // horizontal script spacing

/// Lay out a formula, returning None for invalid or unsupported input.
///
/// The measurement callback supplies a finite, nonnegative advance.
/// Empty input produces a zero-sized layout.
pub fn layout(source: &str, size: f32, measure: impl Fn(&str, f32) -> f32) -> Option<MathLayout> {
    if !size.is_finite() || size <= 0.0 || size > MAX_SIZE {
        return None;
    }
    if source.len() > MAX_SOURCE {
        return None;
    }
    let expanded = expand_macros(source)?;
    let mut parser = Parser::new(&expanded);
    let row = parser.parse_top_level()?;
    if parser.pos != parser.chars.len() {
        return None;
    }
    let measure_ref: &dyn Fn(&str, f32) -> f32 = &measure;
    let mut ctx = Ctx {
        measure: measure_ref,
        draws_left: MAX_DRAWS,
        script_floor: size * SCRIPTSCRIPT,
    };
    let root = layout_row(&row, size, &mut ctx)?;
    let width = root.width;
    let height = root.ascent + root.descent;
    if !width.is_finite() || !height.is_finite() || width < 0.0 || height < 0.0 {
        return None;
    }
    if width > MAX_DIM || height > MAX_DIM {
        return None;
    }
    let baseline = root.ascent.max(0.0);
    let axis = (baseline - AXIS * size).clamp(0.0, height);
    let mut draws = Vec::with_capacity(root.draws.len());
    for d in root.draws {
        let d = shift_y(d, baseline);
        if !draw_finite(&d) {
            return None;
        }
        draws.push(d);
    }
    Some(MathLayout {
        width,
        height,
        baseline,
        axis,
        draws,
    })
}

fn shift_y(d: MathDraw, dy: f32) -> MathDraw {
    match d {
        MathDraw::Text { text, x, y, size } => MathDraw::Text {
            text,
            x,
            y: y + dy,
            size,
        },
        MathDraw::Rule {
            x,
            y,
            width,
            height,
        } => MathDraw::Rule {
            x,
            y: y + dy,
            width,
            height,
        },
    }
}

fn draw_finite(d: &MathDraw) -> bool {
    match d {
        MathDraw::Text { x, y, size, .. } => x.is_finite() && y.is_finite() && size.is_finite(),
        MathDraw::Rule {
            x,
            y,
            width,
            height,
        } => {
            x.is_finite()
                && y.is_finite()
                && width.is_finite()
                && height.is_finite()
                && *width >= 0.0
                && *height >= 0.0
        }
    }
}

// Parsing

#[derive(Clone, Debug)]
enum Node {
    /// Resolved glyph.
    Sym(String),
    /// Upright function name.
    Func(String),
    /// Braced group.
    Group(Vec<Node>),
    /// Numerator and denominator.
    Frac(Box<Node>, Box<Node>),
    /// Optional index and radicand.
    Sqrt(Option<Box<Node>>, Box<Node>),
    /// Base, subscript and superscript.
    Script(Box<Node>, Option<Box<Node>>, Option<Box<Node>>),
    /// Matrix.
    Matrix(MatrixKind, Vec<Vec<Node>>),
    /// Paired delimiters and body. None denotes an invisible delimiter.
    Delim(Option<String>, Option<String>, Box<Node>),
    /// Overline.
    Overline(Box<Node>),
    /// Underline.
    Underline(Box<Node>),
    /// Accent above the base.
    Accent(&'static str, Box<Node>),
    /// Binomial coefficient.
    Binom(Box<Node>, Box<Node>),
    /// Stacked annotations, arrows or braces.
    Stack {
        base: Box<Node>,
        above: Option<Box<Node>>,
        below: Option<Box<Node>>,
    },
    /// Boxed expression.
    Boxed(Box<Node>),
    /// Cancellation strokes.
    Cancel(Box<Node>, bool, bool),
    /// Invisible box preserving selected dimensions.
    Phantom(Box<Node>, bool, bool),
    /// Explicit spacing in em units.
    Space(f32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MatrixKind {
    Matrix,
    Smallmatrix,
    Pmatrix,
    Bmatrix,
    Vmatrix,
    BmatrixBrace,
    VmatrixDouble,
    Cases,
    Dcases,
    Rcases,
    Aligned,
    Align,
    AlignStar,
    Alignat,
    AlignatStar,
    Split,
    Equation,
    EquationStar,
    Gathered,
    Gather,
    GatherStar,
    Eqnarray,
    EqnarrayStar,
    Multline,
    MultlineStar,
    Array,
    Subarray,
}

impl MatrixKind {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "matrix" => Some(Self::Matrix),
            "smallmatrix" => Some(Self::Smallmatrix),
            "pmatrix" => Some(Self::Pmatrix),
            "bmatrix" => Some(Self::Bmatrix),
            "vmatrix" => Some(Self::Vmatrix),
            "Bmatrix" => Some(Self::BmatrixBrace),
            "Vmatrix" => Some(Self::VmatrixDouble),
            "cases" => Some(Self::Cases),
            "dcases" => Some(Self::Dcases),
            "rcases" => Some(Self::Rcases),
            "aligned" => Some(Self::Aligned),
            "align" => Some(Self::Align),
            "align*" => Some(Self::AlignStar),
            "alignat" => Some(Self::Alignat),
            "alignat*" => Some(Self::AlignatStar),
            "split" => Some(Self::Split),
            "equation" => Some(Self::Equation),
            "equation*" => Some(Self::EquationStar),
            "gathered" => Some(Self::Gathered),
            "gather" => Some(Self::Gather),
            "gather*" => Some(Self::GatherStar),
            "eqnarray" => Some(Self::Eqnarray),
            "eqnarray*" => Some(Self::EqnarrayStar),
            "multline" => Some(Self::Multline),
            "multline*" => Some(Self::MultlineStar),
            "array" => Some(Self::Array),
            "subarray" => Some(Self::Subarray),
            _ => None,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Matrix => "matrix",
            Self::Smallmatrix => "smallmatrix",
            Self::Pmatrix => "pmatrix",
            Self::Bmatrix => "bmatrix",
            Self::Vmatrix => "vmatrix",
            Self::BmatrixBrace => "Bmatrix",
            Self::VmatrixDouble => "Vmatrix",
            Self::Cases => "cases",
            Self::Dcases => "dcases",
            Self::Rcases => "rcases",
            Self::Aligned => "aligned",
            Self::Align => "align",
            Self::AlignStar => "align*",
            Self::Alignat => "alignat",
            Self::AlignatStar => "alignat*",
            Self::Split => "split",
            Self::Equation => "equation",
            Self::EquationStar => "equation*",
            Self::Gathered => "gathered",
            Self::Gather => "gather",
            Self::GatherStar => "gather*",
            Self::Eqnarray => "eqnarray",
            Self::EqnarrayStar => "eqnarray*",
            Self::Multline => "multline",
            Self::MultlineStar => "multline*",
            Self::Array => "array",
            Self::Subarray => "subarray",
        }
    }
    fn takes_preamble_arg(self) -> bool {
        matches!(
            self,
            Self::Array | Self::Subarray | Self::Alignat | Self::AlignatStar
        )
    }
    fn delims(self) -> (Option<&'static str>, Option<&'static str>) {
        match self {
            Self::Matrix
            | Self::Smallmatrix
            | Self::Aligned
            | Self::Align
            | Self::AlignStar
            | Self::Alignat
            | Self::AlignatStar
            | Self::Split
            | Self::Equation
            | Self::EquationStar
            | Self::Gathered
            | Self::Gather
            | Self::GatherStar
            | Self::Eqnarray
            | Self::EqnarrayStar
            | Self::Multline
            | Self::MultlineStar
            | Self::Array
            | Self::Subarray => (None, None),
            Self::Pmatrix => (Some("("), Some(")")),
            Self::Bmatrix => (Some("["), Some("]")),
            Self::Vmatrix => (Some("|"), Some("|")),
            Self::BmatrixBrace => (Some("{"), Some("}")),
            Self::VmatrixDouble => (Some("‖"), Some("‖")),
            Self::Cases | Self::Dcases => (Some("{"), None),
            Self::Rcases => (None, Some("}")),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    Eof,
    Brace,
    Bracket,
    Right,
    Matrix,
    Substack,
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    depth: usize,
    nodes: usize,
}

impl Parser {
    fn new(source: &str) -> Self {
        Self {
            chars: source.chars().collect(),
            pos: 0,
            depth: 0,
            nodes: 0,
        }
    }
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }
    fn bump(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }
    fn skip_ws(&mut self) {
        while let Some(c) = self.peek() {
            if c.is_whitespace() {
                self.pos += 1;
            } else {
                break;
            }
        }
    }
    fn count_node(&mut self) -> Option<()> {
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return None;
        }
        Some(())
    }
    /// Peek at a command without consuming it. Control symbols have one character.
    fn peek_cmd(&self) -> Option<String> {
        if self.chars.get(self.pos) != Some(&'\\') {
            return None;
        }
        let mut i = self.pos + 1;
        let c = *self.chars.get(i)?;
        if c.is_ascii_alphabetic() {
            let start = i;
            while i < self.chars.len() && self.chars[i].is_ascii_alphabetic() {
                i += 1;
            }
            Some(self.chars[start..i].iter().collect())
        } else {
            Some(c.to_string())
        }
    }
    fn consume_cmd(&mut self) -> Option<String> {
        if self.bump() != Some('\\') {
            return None;
        }
        let c = self.bump()?;
        if c.is_ascii_alphabetic() {
            let mut name = String::new();
            name.push(c);
            while let Some(n) = self.peek() {
                if n.is_ascii_alphabetic() {
                    name.push(n);
                    self.pos += 1;
                } else {
                    break;
                }
            }
            Some(name)
        } else {
            Some(c.to_string())
        }
    }
    fn at_stop(&self, stop: Stop) -> bool {
        match stop {
            Stop::Eof => self.peek().is_none() || self.peek_cmd().as_deref() == Some("\\"),
            Stop::Brace => self.peek() == Some('}'),
            Stop::Bracket => self.peek() == Some(']'),
            Stop::Right => self.peek_cmd().as_deref() == Some("right"),
            Stop::Matrix => {
                self.peek() == Some('&')
                    || matches!(self.peek_cmd().as_deref(), Some("\\") | Some("end"))
            }
            Stop::Substack => self.peek() == Some('}') || self.peek_cmd().as_deref() == Some("\\"),
        }
    }

    fn parse_row(&mut self, stop: Stop) -> Option<Vec<Node>> {
        let mut atoms = Vec::new();
        loop {
            self.skip_ws();
            if self.at_stop(stop) {
                break;
            }
            self.peek()?; // unclosed group or environment
            let base = self.parse_base()?;
            let node = self.parse_scripts(base)?;
            atoms.push(node);
        }
        Some(atoms)
    }

    /// Parse one base atom under the recursion and node limits.
    fn parse_base(&mut self) -> Option<Node> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let r = self.parse_base_inner();
        self.depth -= 1;
        r
    }

    fn parse_base_inner(&mut self) -> Option<Node> {
        self.skip_ws();
        match self.peek()? {
            '{' => {
                self.bump();
                let row = self.parse_row(Stop::Brace)?;
                if self.bump() != Some('}') {
                    return None;
                }
                self.count_node()?;
                Some(Node::Group(row))
            }
            '\\' => self.parse_command(),
            c => {
                let node = self.parse_symbol(c)?;
                self.count_node()?;
                Some(node)
            }
        }
    }

    fn parse_symbol(&mut self, c: char) -> Option<Node> {
        match c {
            '~' => {
                self.bump();
                Some(Node::Space(0.333))
            }
            _ => {
                let glyph = map_symbol(c)?;
                self.bump();
                Some(Node::Sym(glyph.to_string()))
            }
        }
    }

    fn parse_command(&mut self) -> Option<Node> {
        let name = self.consume_cmd()?;
        let node = match name.as_str() {
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                let num = self.parse_arg()?;
                let den = self.parse_arg()?;
                Node::Frac(Box::new(num), Box::new(den))
            }
            "binom" | "dbinom" | "tbinom" => {
                let top = self.parse_arg()?;
                let bot = self.parse_arg()?;
                Node::Binom(Box::new(top), Box::new(bot))
            }
            "overset" | "stackrel" => {
                let top = self.parse_arg()?;
                let base = self.parse_arg()?;
                Node::Stack {
                    base: Box::new(base),
                    above: Some(Box::new(top)),
                    below: None,
                }
            }
            "underset" => {
                let bot = self.parse_arg()?;
                let base = self.parse_arg()?;
                Node::Stack {
                    base: Box::new(base),
                    above: None,
                    below: Some(Box::new(bot)),
                }
            }
            "overbrace" => {
                let body = self.parse_arg()?;
                Node::Stack {
                    base: Box::new(body),
                    above: Some(Box::new(Node::Sym("⏞".into()))),
                    below: None,
                }
            }
            "underbrace" => {
                let body = self.parse_arg()?;
                Node::Stack {
                    base: Box::new(body),
                    above: None,
                    below: Some(Box::new(Node::Sym("⏟".into()))),
                }
            }
            "xrightarrow" | "xleftarrow" | "xleftrightarrow" => {
                self.skip_ws();
                let below = if self.peek() == Some('[') {
                    self.bump();
                    let r = self.parse_row(Stop::Bracket)?;
                    if self.bump() != Some(']') {
                        return None;
                    }
                    Some(Box::new(Node::Group(r)))
                } else {
                    None
                };
                let above = self.parse_arg()?;
                let arrow = match name.as_str() {
                    "xleftarrow" => "⟵",
                    "xleftrightarrow" => "⟷",
                    _ => "⟶",
                };
                Node::Stack {
                    base: Box::new(Node::Sym(arrow.into())),
                    above: Some(Box::new(above)),
                    below,
                }
            }
            "boxed" => {
                let body = self.parse_arg()?;
                Node::Boxed(Box::new(body))
            }
            "cancel" => Node::Cancel(Box::new(self.parse_arg()?), true, false),
            "bcancel" => Node::Cancel(Box::new(self.parse_arg()?), false, true),
            "xcancel" => Node::Cancel(Box::new(self.parse_arg()?), true, true),
            "phantom" => Node::Phantom(Box::new(self.parse_arg()?), true, true),
            "hphantom" => Node::Phantom(Box::new(self.parse_arg()?), true, false),
            "vphantom" => Node::Phantom(Box::new(self.parse_arg()?), false, true),
            "color" => {
                let _color = self.read_braced_text()?;
                Node::Space(0.0)
            }
            "textcolor" | "colorbox" => {
                let _color = self.read_braced_text()?;
                self.parse_arg()?
            }
            "substack" => {
                self.skip_ws();
                if self.bump() != Some('{') {
                    return None;
                }
                let mut rows = Vec::new();
                loop {
                    let row = self.parse_row(Stop::Substack)?;
                    rows.push(vec![Node::Group(row)]);
                    self.skip_ws();
                    if self.peek() == Some('}') {
                        self.bump();
                        break;
                    }
                    if self.peek_cmd().as_deref() == Some("\\") {
                        self.consume_cmd();
                        continue;
                    }
                    return None;
                }
                Node::Matrix(MatrixKind::Subarray, rows)
            }
            "overline" => {
                let body = self.parse_arg()?;
                Node::Overline(Box::new(body))
            }
            "underline" => {
                let body = self.parse_arg()?;
                Node::Underline(Box::new(body))
            }
            "vec" | "overrightarrow" | "underrightarrow" => {
                let body = self.parse_arg()?;
                Node::Accent("→", Box::new(body))
            }
            "overleftarrow" | "underleftarrow" => {
                let body = self.parse_arg()?;
                Node::Accent("←", Box::new(body))
            }
            "overleftrightarrow" => {
                let body = self.parse_arg()?;
                Node::Accent("↔", Box::new(body))
            }
            "hat" | "widehat" => {
                let body = self.parse_arg()?;
                Node::Accent("^", Box::new(body))
            }
            "check" => {
                let body = self.parse_arg()?;
                Node::Accent("ˇ", Box::new(body))
            }
            "breve" => {
                let body = self.parse_arg()?;
                Node::Accent("˘", Box::new(body))
            }
            "acute" => {
                let body = self.parse_arg()?;
                Node::Accent("´", Box::new(body))
            }
            "grave" => {
                let body = self.parse_arg()?;
                Node::Accent("`", Box::new(body))
            }
            "mathring" => {
                let body = self.parse_arg()?;
                Node::Accent("˚", Box::new(body))
            }
            "bar" => {
                let body = self.parse_arg()?;
                Node::Accent("¯", Box::new(body))
            }
            "tilde" | "widetilde" => {
                let body = self.parse_arg()?;
                Node::Accent("~", Box::new(body))
            }
            "dot" => {
                let body = self.parse_arg()?;
                Node::Accent("˙", Box::new(body))
            }
            "ddot" => {
                let body = self.parse_arg()?;
                Node::Accent("¨", Box::new(body))
            }
            "dddot" => {
                let body = self.parse_arg()?;
                Node::Accent("⃛", Box::new(body))
            }
            "not" => self.parse_not()?,
            "text" | "textrm" | "mathrm" | "mathbf" | "mathit" | "mathsf" | "mathtt"
            | "operatorname" | "textbf" | "textit" | "texttt" | "emph" | "mbox" | "hbox" | "rm"
            | "bf" | "it" => {
                let raw = self.read_braced_text()?;
                Node::Func(raw)
            }
            "boldsymbol" | "bm" | "pmb" => self.parse_arg()?,
            "mathbb" | "Bbb" => {
                let raw = self.read_braced_text()?;
                Node::Sym(map_blackboard_bold(&raw))
            }
            "mathcal" | "mathscr" => {
                let raw = self.read_braced_text()?;
                Node::Sym(map_calligraphic(&raw))
            }
            "mathfrak" => {
                let raw = self.read_braced_text()?;
                Node::Sym(map_fraktur(&raw))
            }
            "pmod" => {
                let arg = self.parse_arg()?;
                Node::Group(vec![
                    Node::Space(0.5),
                    Node::Sym("(".into()),
                    Node::Func("mod".into()),
                    Node::Space(0.3),
                    arg,
                    Node::Sym(")".into()),
                ])
            }
            "pod" => {
                let arg = self.parse_arg()?;
                Node::Group(vec![
                    Node::Space(0.5),
                    Node::Sym("(".into()),
                    arg,
                    Node::Sym(")".into()),
                ])
            }
            "bmod" => Node::Func("mod".into()),
            "tag" => {
                let starred = self.peek() == Some('*');
                if starred {
                    self.bump();
                }
                let raw = self.read_braced_text()?;
                let tag = if starred { raw } else { format!("({raw})") };
                Node::Group(vec![Node::Space(1.0), Node::Func(tag)])
            }
            // Without a document index, preserve the source instead of
            // dropping a label or presenting its key as a resolved number.
            "label" | "ref" | "eqref" => return None,
            "hspace" | "vspace" | "kern" | "mkern" => {
                if self.peek() == Some('*') {
                    self.bump();
                }
                let _ = self.read_braced_text();
                Node::Space(0.5)
            }
            "big" | "Big" | "bigg" | "Bigg" | "bigl" | "bigr" | "Bigl" | "Bigr" | "biggl"
            | "biggr" | "Biggl" | "Biggr" | "middle" => {
                let delim = self.parse_delim_token()?.unwrap_or_default();
                Node::Sym(delim)
            }
            "displaystyle" | "textstyle" | "scriptstyle" | "scriptscriptstyle" | "limits"
            | "nolimits" | "nonumber" | "notag" | "allowbreak" | "mathstrut" => Node::Space(0.0),
            "sqrt" => {
                self.skip_ws();
                let index = if self.peek() == Some('[') {
                    self.bump();
                    let row = self.parse_row(Stop::Bracket)?;
                    if self.bump() != Some(']') {
                        return None;
                    }
                    Some(Box::new(Node::Group(row)))
                } else {
                    None
                };
                let radicand = self.parse_arg()?;
                Node::Sqrt(index, Box::new(radicand))
            }
            "begin" => self.parse_matrix()?,
            "left" => self.parse_delimited()?,
            "," | "thinspace" => Node::Space(3.0 / 18.0),
            ":" | "medspace" => Node::Space(4.0 / 18.0),
            ";" | "thickspace" => Node::Space(5.0 / 18.0),
            "!" | "negthinspace" => Node::Space(-3.0 / 18.0),
            " " => Node::Space(0.333),
            "quad" => Node::Space(1.0),
            "qquad" => Node::Space(2.0),
            "enspace" => Node::Space(0.5),
            "{" => Node::Sym("{".into()),
            "}" => Node::Sym("}".into()),
            "|" => Node::Sym("‖".into()),
            "%" => Node::Sym("%".into()),
            "&" => Node::Sym("&".into()),
            "#" => Node::Sym("#".into()),
            "$" => Node::Sym("$".into()),
            "_" => Node::Sym("_".into()),
            "\\" => return None, // row separator outside a matrix
            "right" | "end" => return None,
            _ => {
                if let Some(glyph) = symbol_command(&name) {
                    Node::Sym(glyph.to_string())
                } else if is_function_name(&name) {
                    Node::Func(name)
                } else {
                    return None; // unsupported command
                }
            }
        };
        self.count_node()?;
        Some(node)
    }

    /// Attach scripts and primes to a base.
    fn parse_scripts(&mut self, base: Node) -> Option<Node> {
        let mut sub: Option<Box<Node>> = None;
        let mut sup: Option<Box<Node>> = None;
        loop {
            self.skip_ws();
            match self.peek() {
                Some('^') => {
                    self.bump();
                    if sup.is_some() {
                        return None; // duplicate superscript
                    }
                    sup = Some(Box::new(self.parse_arg()?));
                }
                Some('_') => {
                    self.bump();
                    if sub.is_some() {
                        return None; // duplicate subscript
                    }
                    sub = Some(Box::new(self.parse_arg()?));
                }
                Some('\'') => {
                    self.bump();
                    if sup.is_some() {
                        return None;
                    }
                    let mut n = 1;
                    while self.peek() == Some('\'') {
                        self.bump();
                        n += 1;
                    }
                    sup = Some(Box::new(Node::Sym("′".repeat(n))));
                }
                _ => break,
            }
        }
        if sub.is_none() && sup.is_none() {
            return Some(base);
        }
        self.count_node()?;
        Some(Node::Script(Box::new(base), sub, sup))
    }

    /// A braced group or a single base atom.
    fn parse_arg(&mut self) -> Option<Node> {
        self.parse_base()
    }

    fn parse_delimited(&mut self) -> Option<Node> {
        let left = self.parse_delim_token()?;
        let body = self.parse_row(Stop::Right)?;
        if self.peek_cmd().as_deref() != Some("right") {
            return None;
        }
        self.consume_cmd();
        let right = self.parse_delim_token()?;
        self.count_node()?;
        Some(Node::Delim(left, right, Box::new(Node::Group(body))))
    }

    fn parse_delim_token(&mut self) -> Option<Option<String>> {
        self.skip_ws();
        match self.peek()? {
            '.' => {
                self.bump();
                Some(None)
            }
            c @ ('(' | ')' | '[' | ']' | '|') => {
                self.bump();
                Some(Some(c.to_string()))
            }
            '\\' => {
                let name = self.consume_cmd()?;
                let glyph = match name.as_str() {
                    "{" => "{",
                    "}" => "}",
                    "langle" => "⟨",
                    "rangle" => "⟩",
                    "lfloor" => "⌊",
                    "rfloor" => "⌋",
                    "lceil" => "⌈",
                    "rceil" => "⌉",
                    "vert" => "|",
                    "Vert" | "|" => "‖",
                    _ => return None,
                };
                Some(Some(glyph.to_string()))
            }
            _ => None,
        }
    }

    fn read_braced_name(&mut self) -> Option<String> {
        self.skip_ws();
        if self.bump() != Some('{') {
            return None;
        }
        let mut name = String::new();
        loop {
            match self.bump()? {
                '}' => break,
                c => name.push(c),
            }
        }
        Some(name)
    }

    fn read_braced_text(&mut self) -> Option<String> {
        self.skip_ws();
        if self.peek() == Some('{') {
            self.bump();
            let mut depth = 1usize;
            let mut out = String::new();
            while depth > 0 {
                match self.bump()? {
                    '{' => {
                        depth += 1;
                        out.push('{');
                    }
                    '}' => {
                        depth -= 1;
                        if depth > 0 {
                            out.push('}');
                        }
                    }
                    c => out.push(c),
                }
            }
            Some(out)
        } else {
            let c = self.bump()?;
            Some(c.to_string())
        }
    }

    fn parse_not(&mut self) -> Option<Node> {
        self.skip_ws();
        match self.peek()? {
            '=' => {
                self.bump();
                Some(Node::Sym("≠".into()))
            }
            '<' => {
                self.bump();
                Some(Node::Sym("≮".into()))
            }
            '>' => {
                self.bump();
                Some(Node::Sym("≯".into()))
            }
            '\\' => {
                let cmd = self.consume_cmd()?;
                let glyph = match cmd.as_str() {
                    "in" => "∉",
                    "leq" | "le" => "≰",
                    "geq" | "ge" => "≱",
                    "equiv" => "≢",
                    "approx" => "≉",
                    "sim" => "≁",
                    "subset" => "⊄",
                    "supset" => "⊅",
                    "subseteq" => "⊈",
                    "supseteq" => "⊉",
                    "parallel" => "∦",
                    "mid" => "∤",
                    _ => return None,
                };
                Some(Node::Sym(glyph.into()))
            }
            _ => None,
        }
    }

    fn parse_top_level(&mut self) -> Option<Vec<Node>> {
        let mut rows: Vec<Vec<Node>> = Vec::new();
        loop {
            let row = self.parse_row(Stop::Eof)?;
            self.skip_ws();
            if self.peek_cmd().as_deref() == Some("\\") {
                self.consume_cmd();
                self.skip_optional_bracket();
                rows.push(vec![Node::Group(row)]);
                if rows.len() >= MAX_MATRIX_ROWS {
                    return None;
                }
                continue;
            }
            if rows.is_empty() {
                return Some(row);
            }
            if !row.is_empty() {
                rows.push(vec![Node::Group(row)]);
            }
            return Some(vec![Node::Matrix(MatrixKind::Gathered, rows)]);
        }
    }

    fn skip_optional_bracket(&mut self) {
        self.skip_ws();
        if self.peek() == Some('[') {
            self.bump();
            while let Some(c) = self.bump() {
                if c == ']' {
                    break;
                }
            }
        }
    }

    fn parse_matrix(&mut self) -> Option<Node> {
        let kind = MatrixKind::from_name(&self.read_braced_name()?)?;
        if kind.takes_preamble_arg() {
            let _ = self.read_braced_text()?;
        }
        let mut rows: Vec<Vec<Node>> = Vec::new();
        let mut cur: Vec<Node> = Vec::new();
        let mut cells = 0usize;
        loop {
            let cell = self.parse_row(Stop::Matrix)?;
            self.count_node()?;
            cells += 1;
            if cells > MAX_MATRIX_CELLS || cur.len() >= MAX_MATRIX_COLS {
                return None;
            }
            cur.push(Node::Group(cell));
            self.skip_ws();
            if self.peek() == Some('&') {
                self.bump();
                continue;
            }
            match self.peek_cmd().as_deref() {
                Some("\\") => {
                    self.consume_cmd();
                    self.skip_optional_bracket();
                    if rows.len() >= MAX_MATRIX_ROWS {
                        return None;
                    }
                    rows.push(std::mem::take(&mut cur));
                }
                Some("end") => {
                    rows.push(std::mem::take(&mut cur));
                    break;
                }
                _ => return None,
            }
        }
        self.consume_cmd(); // end
        let end_name = self.read_braced_name()?;
        if end_name != kind.name() {
            return None;
        }
        // Discard the empty row left by a trailing row separator.
        let trailing_empty = rows.len() > 1
            && rows
                .last()
                .is_some_and(|r| r.len() == 1 && matches!(&r[0], Node::Group(g) if g.is_empty()));
        if trailing_empty {
            rows.pop();
        }
        if rows.len() > MAX_MATRIX_ROWS {
            return None;
        }
        self.count_node()?;
        Some(Node::Matrix(kind, rows))
    }
}

/// Resolve a literal character to a supported glyph.
fn map_symbol(c: char) -> Option<char> {
    match c {
        '-' => Some('−'),
        '*' => Some('∗'),
        _ => {
            if is_supported_symbol(c) {
                Some(c)
            } else {
                None
            }
        }
    }
}

fn map_blackboard_bold(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'C' => 'ℂ',
            'H' => 'ℍ',
            'N' => 'ℕ',
            'P' => 'ℙ',
            'Q' => 'ℚ',
            'R' => 'ℝ',
            'Z' => 'ℤ',
            'A'..='Z' => char::from_u32(0x1D538 + (c as u32 - 'A' as u32)).unwrap_or(c),
            other => other,
        })
        .collect()
}

fn is_supported_symbol(c: char) -> bool {
    if c.is_ascii_alphanumeric() || c.is_alphabetic() {
        return true;
    }
    if matches!(
        c,
        '+' | '='
            | '<'
            | '>'
            | '/'
            | ','
            | ';'
            | ':'
            | '!'
            | '?'
            | '@'
            | '.'
            | '('
            | ')'
            | '['
            | ']'
            | '|'
            | '%'
            | '#'
            | '$'
    ) {
        return true;
    }
    let u = c as u32;
    // Greek, operators, arrows, technical symbols, primes and ellipses.
    (0x0370..=0x03FF).contains(&u)
        || (0x2200..=0x22FF).contains(&u)
        || (0x2190..=0x21FF).contains(&u)
        || (0x2300..=0x23FF).contains(&u)
        || (0x27C0..=0x27EF).contains(&u)
        || (0x2032..=0x2037).contains(&u)
        || u == 0x2026
        || matches!(c, '±' | '×' | '÷' | '·' | '¬' | '°')
}

/// Map a command name to a glyph.
fn symbol_command(name: &str) -> Option<&'static str> {
    Some(match name {
        // Lowercase Greek
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" => "ε",
        "varepsilon" => "ϵ",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" => "θ",
        "vartheta" => "ϑ",
        "iota" => "ι",
        "kappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "omicron" => "ο",
        "pi" => "π",
        "varpi" => "ϖ",
        "rho" => "ρ",
        "varrho" => "ϱ",
        "sigma" => "σ",
        "varsigma" => "ς",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" => "ϕ",
        "varphi" => "φ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        // Uppercase Greek
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Upsilon" => "Υ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        "Alpha" => "Α",
        "Beta" => "Β",
        "Epsilon" => "Ε",
        "Zeta" => "Ζ",
        "Eta" => "Η",
        "Iota" => "Ι",
        "Kappa" => "Κ",
        "Mu" => "Μ",
        "Nu" => "Ν",
        "Omicron" => "Ο",
        "Rho" => "Ρ",
        "Tau" => "Τ",
        "Chi" => "Χ",
        // Operators and relations
        "times" => "×",
        "div" => "÷",
        "pm" => "±",
        "mp" => "∓",
        "cdot" => "·",
        "ast" => "∗",
        "star" => "⋆",
        "circ" => "∘",
        "bullet" => "•",
        "leq" | "le" => "≤",
        "geq" | "ge" => "≥",
        "neq" | "ne" => "≠",
        "equiv" => "≡",
        "approx" => "≈",
        "sim" => "∼",
        "simeq" => "≃",
        "cong" => "≅",
        "propto" => "∝",
        "ll" => "≪",
        "gg" => "≫",
        "subset" => "⊂",
        "supset" => "⊃",
        "subseteq" => "⊆",
        "supseteq" => "⊇",
        "in" => "∈",
        "notin" => "∉",
        "ni" => "∋",
        "cup" => "∪",
        "cap" => "∩",
        "setminus" => "∖",
        "land" | "wedge" => "∧",
        "lor" | "vee" => "∨",
        "neg" | "lnot" => "¬",
        "oplus" => "⊕",
        "otimes" => "⊗",
        "ominus" => "⊖",
        "odot" => "⊙",
        // Large operators
        "sum" => "∑",
        "prod" => "∏",
        "coprod" => "∐",
        "int" => "∫",
        "iint" => "∬",
        "iiint" => "∭",
        "oint" => "∮",
        "bigcup" => "⋃",
        "bigcap" => "⋂",
        "bigoplus" => "⨁",
        "bigotimes" => "⨂",
        // Arrows
        "to" | "rightarrow" => "→",
        "leftarrow" => "←",
        "leftrightarrow" => "↔",
        "Rightarrow" => "⇒",
        "Leftarrow" => "⇐",
        "Leftrightarrow" => "⇔",
        "implies" => "⇒",
        "iff" => "⇔",
        "mapsto" => "↦",
        "mapsfrom" => "↤",
        "longrightarrow" => "⟶",
        "longleftarrow" => "⟵",
        // _misc
        "infty" => "∞",
        "partial" => "∂",
        "nabla" => "∇",
        "forall" => "∀",
        "exists" => "∃",
        "nexists" => "∄",
        "emptyset" | "varnothing" => "∅",
        "ldots" | "dots" => "…",
        "cdots" => "⋯",
        "vdots" => "⋮",
        "ddots" => "⋱",
        "prime" => "′",
        "angle" => "∠",
        "perp" => "⊥",
        "parallel" => "∥",
        "mid" => "∣",
        "langle" => "⟨",
        "rangle" => "⟩",
        "lfloor" => "⌊",
        "rfloor" => "⌋",
        "lceil" => "⌈",
        "rceil" => "⌉",
        "lbrace" => "{",
        "rbrace" => "}",
        "lbrack" => "[",
        "rbrack" => "]",
        "vert" => "|",
        "Vert" => "‖",
        "backslash" => "\\",
        "hbar" => "ℏ",
        "ell" => "ℓ",
        "Re" => "ℜ",
        "Im" => "ℑ",
        "aleph" => "ℵ",
        "wp" => "℘",
        "degree" => "°",
        "top" => "⊤",
        "bot" => "⊥",
        "vdash" => "⊢",
        "dashv" => "⊣",
        "models" => "⊨",
        "therefore" => "∴",
        "because" => "∵",
        // Extended arrows and mappings
        "uparrow" => "↑",
        "downarrow" => "↓",
        "updownarrow" => "↕",
        "Uparrow" => "⇑",
        "Downarrow" => "⇓",
        "Updownarrow" => "⇕",
        "nearrow" => "↗",
        "searrow" => "↘",
        "swarrow" => "↙",
        "nwarrow" => "↖",
        "hookrightarrow" => "↪",
        "hookleftarrow" => "↩",
        "rightharpoonup" => "⇀",
        "rightharpoondown" => "⇁",
        "leftharpoonup" => "↼",
        "leftharpoondown" => "↽",
        "rightleftharpoons" => "⇌",
        "leftrightharpoons" => "⇋",
        "twoheadrightarrow" => "↠",
        "twoheadleftarrow" => "↞",
        "rightrightarrows" => "⇉",
        "leftleftarrows" => "⇇",
        "curvearrowleft" => "↶",
        "curvearrowright" => "↷",
        "circlearrowleft" => "↺",
        "circlearrowright" => "↻",
        "leadsto" | "rightsquigarrow" => "⇝",
        "longmapsto" => "⟼",
        "longmapsfrom" => "⟻",
        "Longrightarrow" => "⟹",
        "Longleftarrow" => "⟸",
        "Longleftrightarrow" => "⟺",
        "longleftrightarrow" => "⟷",
        "gets" => "←",
        // Relations, sets and logic
        "leqslant" => "⩽",
        "geqslant" => "⩾",
        "leqq" => "≦",
        "geqq" => "≧",
        "lesssim" => "≲",
        "gtrsim" => "≳",
        "prec" => "≺",
        "succ" => "≻",
        "preceq" => "⪯",
        "succeq" => "⪰",
        "subsetneq" => "⊊",
        "supsetneq" => "⊋",
        "nsubseteq" => "⊈",
        "nsupseteq" => "⊉",
        "sqsubset" => "⊏",
        "sqsupset" => "⊐",
        "sqsubseteq" => "⊑",
        "sqsupseteq" => "⊒",
        "sqcap" => "⊓",
        "sqcup" => "⊔",
        "uplus" => "⊎",
        "triangleleft" => "◁",
        "triangleright" => "▷",
        "trianglelefteq" => "⊴",
        "trianglerighteq" => "⊵",
        "bowtie" => "⋈",
        "vDash" => "⊨",
        "Vdash" => "⊩",
        "Vvdash" => "⊪",
        "nvdash" => "⊬",
        "nvDash" => "⊭",
        "smile" => "⌣",
        "frown" => "⌢",
        "asymp" => "≍",
        "doteq" => "≐",
        "triangleq" => "≜",
        "circeq" => "≗",
        "bumpeq" => "≏",
        "Bumpeq" => "≎",
        "eqsim" => "≂",
        "fallingdotseq" => "≒",
        "risingdotseq" => "≓",
        "between" => "≬",
        "pitchfork" => "⋔",
        "varpropto" => "∝",
        "backsim" => "∽",
        "backsimeq" => "⋍",
        "shortmid" => "∣",
        "shortparallel" => "∥",
        "nmid" => "∤",
        "nparallel" => "∦",
        "nsim" => "≁",
        "ncong" => "≇",
        "nless" => "≮",
        "ngtr" => "≯",
        "nleq" => "≰",
        "ngeq" => "≱",
        "lneq" => "⪇",
        "gneq" => "⪈",
        "lneqq" => "≨",
        "gneqq" => "≩",
        "smallsetminus" => "∖",
        "coloneq" | "coloneqq" => "≔",
        "eqcolon" | "eqqcolon" => "≕",
        // Calculus and large operators
        "iiiint" => "⨌",
        "idotsint" => "∫⋯∫",
        "oiint" => "∯",
        "oiiint" => "∰",
        "bigvee" => "⋁",
        "bigwedge" => "⋀",
        "bigodot" => "⨀",
        "biguplus" => "⨄",
        "bigsqcup" => "⨆",
        "smallint" => "∫",
        // Geometry, Hebrew and miscellaneous symbols
        "beth" => "ℶ",
        "gimel" => "ℷ",
        "daleth" => "ℸ",
        "imath" => "ı",
        "jmath" => "ȷ",
        "eth" => "ð",
        "hslash" => "ℏ",
        "mho" => "℧",
        "Finv" => "Ⅎ",
        "Game" => "⅁",
        "complement" => "∁",
        "surd" => "√",
        "flat" => "♭",
        "natural" => "♮",
        "sharp" => "♯",
        "clubsuit" => "♣",
        "diamondsuit" => "♢",
        "heartsuit" => "♡",
        "spadesuit" => "♠",
        "dagger" => "†",
        "ddagger" => "‡",
        "S" => "§",
        "P" => "¶",
        "copyright" => "©",
        "pounds" => "£",
        "yen" => "¥",
        "checkmark" => "✓",
        "diamond" | "Diamond" | "lozenge" => "◊",
        "blacklozenge" => "⧫",
        "square" | "Box" => "□",
        "blacksquare" => "■",
        "triangle" | "bigtriangleup" => "△",
        "bigtriangledown" => "▽",
        "blacktriangle" => "▲",
        "blacktriangledown" => "▼",
        "bigcirc" => "◯",
        "wr" => "≀",
        "amalg" => "⨿",
        "cdotp" | "centerdot" => "·",
        "ldotp" => ".",
        "colon" => ":",
        "iddots" => "⋰",
        "measuredangle" => "∡",
        "sphericalangle" => "∢",
        "backprime" => "‵",
        "diagup" => "╱",
        "diagdown" => "╲",
        "barwedge" => "⊼",
        "veebar" => "⊻",
        "doublebarwedge" => "⩞",
        "Cap" => "⋒",
        "Cup" => "⋓",
        "ltimes" => "⋉",
        "rtimes" => "⋊",
        "leftthreetimes" => "⋋",
        "rightthreetimes" => "⋌",
        "curlywedge" => "⋏",
        "curlyvee" => "⋎",
        "circledast" => "⊛",
        "circledcirc" => "⊚",
        "circleddash" => "⊝",
        "boxplus" => "⊞",
        "boxminus" => "⊟",
        "boxtimes" => "⊠",
        "boxdot" => "⊡",
        "dotplus" => "∔",
        "divideontimes" => "⋇",
        "intercal" => "⊺",
        _ => return None,
    })
}

fn map_calligraphic(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'A' => '𝒜',
            'B' => 'ℬ',
            'C' => '𝒞',
            'D' => '𝒟',
            'E' => 'ℰ',
            'F' => 'ℱ',
            'G' => '𝒢',
            'H' => 'ℋ',
            'I' => 'ℐ',
            'J' => '𝒥',
            'K' => '𝒦',
            'L' => 'ℒ',
            'M' => 'ℳ',
            'N' => '𝒩',
            'O' => '𝒪',
            'P' => '𝒫',
            'Q' => '𝒬',
            'R' => 'ℛ',
            'S' => '𝒮',
            'T' => '𝒯',
            'U' => '𝒰',
            'V' => '𝒱',
            'W' => '𝒲',
            'X' => '𝒳',
            'Y' => '𝒴',
            'Z' => '𝒵',
            other => other,
        })
        .collect()
}

fn map_fraktur(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'A' => '𝔄',
            'B' => '𝔅',
            'C' => 'ℭ',
            'D' => '𝔇',
            'E' => '𝔈',
            'F' => '𝔉',
            'G' => '𝔊',
            'H' => 'ℌ',
            'I' => 'ℑ',
            'J' => '𝔍',
            'K' => '𝔎',
            'L' => '𝔏',
            'M' => '𝔐',
            'N' => '𝔑',
            'O' => '𝔒',
            'P' => '𝔓',
            'Q' => '𝔔',
            'R' => 'ℜ',
            'S' => '𝔖',
            'T' => '𝔗',
            'U' => '𝔘',
            'V' => '𝔙',
            'W' => '𝔚',
            'X' => '𝔛',
            'Y' => '𝔜',
            'Z' => 'ℨ',
            other => other,
        })
        .collect()
}

fn is_function_name(name: &str) -> bool {
    matches!(
        name,
        "sin"
            | "cos"
            | "tan"
            | "cot"
            | "sec"
            | "csc"
            | "arcsin"
            | "arccos"
            | "arctan"
            | "arccot"
            | "arcsec"
            | "arccsc"
            | "sinh"
            | "cosh"
            | "tanh"
            | "coth"
            | "sech"
            | "csch"
            | "arsinh"
            | "arcosh"
            | "artanh"
            | "log"
            | "ln"
            | "lg"
            | "exp"
            | "lim"
            | "limsup"
            | "liminf"
            | "varlimsup"
            | "varliminf"
            | "projlim"
            | "injlim"
            | "varprojlim"
            | "varinjlim"
            | "min"
            | "max"
            | "sup"
            | "inf"
            | "det"
            | "dim"
            | "ker"
            | "deg"
            | "gcd"
            | "lcm"
            | "arg"
            | "hom"
            | "Pr"
            | "rank"
            | "tr"
            | "trace"
            | "span"
            | "sgn"
            | "sign"
            | "diag"
            | "argmin"
            | "argmax"
            | "cov"
            | "var"
            | "Corr"
            | "mod"
    )
}

// Layout

/// Internal coordinates use y = 0 at the baseline, negative upward.
#[derive(Default)]
struct MBox {
    width: f32,
    ascent: f32,
    descent: f32,
    draws: Vec<MathDraw>,
}

impl MBox {
    fn height(&self) -> f32 {
        self.ascent + self.descent
    }
}

struct Ctx<'a> {
    measure: &'a dyn Fn(&str, f32) -> f32,
    draws_left: usize,
    script_floor: f32,
}

impl Ctx<'_> {
    fn text(&mut self, s: &str, size: f32) -> Option<MBox> {
        let w = (self.measure)(s, size);
        if !w.is_finite() || w < 0.0 {
            return None;
        }
        if self.draws_left == 0 {
            return None;
        }
        self.draws_left -= 1;
        Some(MBox {
            width: w,
            ascent: ASCENT * size,
            descent: DESCENT * size,
            draws: vec![MathDraw::Text {
                text: s.to_string(),
                x: 0.0,
                y: -ASCENT * size,
                size,
            }],
        })
    }
    /// Solid rule centered on the baseline.
    fn rule(&mut self, w: f32, h: f32) -> Option<MBox> {
        if !w.is_finite() || !h.is_finite() || w < 0.0 || h < 0.0 {
            return None;
        }
        if self.draws_left == 0 {
            return None;
        }
        self.draws_left -= 1;
        Some(MBox {
            width: w,
            ascent: h / 2.0,
            descent: h / 2.0,
            draws: vec![MathDraw::Rule {
                x: 0.0,
                y: -h / 2.0,
                width: w,
                height: h,
            }],
        })
    }
}

/// Place a child at x with its baseline offset by `by` from the parent baseline.
fn place(parent: &mut MBox, child: MBox, x: f32, by: f32) {
    parent.ascent = parent.ascent.max(child.ascent - by);
    parent.descent = parent.descent.max(child.descent + by);
    for d in child.draws {
        parent.draws.push(shift_xy(d, x, by));
    }
}

fn shift_xy(d: MathDraw, dx: f32, dy: f32) -> MathDraw {
    match d {
        MathDraw::Text { text, x, y, size } => MathDraw::Text {
            text,
            x: x + dx,
            y: y + dy,
            size,
        },
        MathDraw::Rule {
            x,
            y,
            width,
            height,
        } => MathDraw::Rule {
            x: x + dx,
            y: y + dy,
            width,
            height,
        },
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Ord,
    Op,
    Bin,
    Rel,
    Open,
    Close,
    Punct,
    Inner,
}

impl Class {
    fn idx(self) -> usize {
        match self {
            Self::Ord => 0,
            Self::Op => 1,
            Self::Bin => 2,
            Self::Rel => 3,
            Self::Open => 4,
            Self::Close => 5,
            Self::Punct => 6,
            Self::Inner => 7,
        }
    }
}

/// TeX spacing in mu (1/18 em), indexed by left and right classes.
const SPACING: [[u8; 8]; 8] = [
    [0, 3, 4, 5, 0, 0, 0, 3], // Ord
    [3, 3, 0, 5, 0, 0, 0, 3], // Op
    [4, 4, 4, 0, 4, 0, 0, 4], // Bin
    [5, 5, 0, 0, 5, 0, 0, 5], // Rel
    [0, 0, 0, 0, 0, 0, 0, 0], // Open
    [0, 3, 4, 5, 0, 0, 0, 3], // Close
    [3, 3, 0, 3, 3, 3, 3, 3], // Punct
    [3, 3, 4, 5, 3, 0, 3, 3], // Inner
];

fn spacing_mu(a: Class, b: Class) -> u8 {
    SPACING[a.idx()][b.idx()]
}

fn class_of(node: &Node) -> Class {
    match node {
        Node::Sym(s) => classify_glyph(s),
        Node::Func(_) => Class::Op,
        Node::Group(_) => Class::Ord,
        Node::Frac(_, _) => Class::Inner,
        Node::Sqrt(_, _) => Class::Ord,
        Node::Script(base, _, _) => class_of(base),
        Node::Matrix(_, _) => Class::Inner,
        Node::Delim(_, _, _) => Class::Inner,
        Node::Overline(_) | Node::Underline(_) | Node::Accent(_, _) => Class::Ord,
        Node::Binom(_, _) => Class::Inner,
        Node::Stack { base, .. } => class_of(base),
        Node::Boxed(_) | Node::Cancel(_, _, _) | Node::Phantom(_, _, _) => Class::Ord,
        Node::Space(_) => Class::Ord,
    }
}

fn classify_glyph(s: &str) -> Class {
    let c = match s.chars().next() {
        Some(c) => c,
        None => return Class::Ord,
    };
    match c {
        '+' | '−' | '±' | '∓' | '×' | '÷' | '·' | '∗' | '∘' | '⊕' | '⊗' | '⊖' | '⊙' | '∪' | '∩'
        | '∧' | '∨' | '∖' | '⋆' | '•' => Class::Bin,
        '=' | '<' | '>' | '≤' | '≥' | '≠' | '≈' | '≡' | '∼' | '≃' | '≅' | '∝' | '∈' | '∉' | '∋'
        | '⊂' | '⊃' | '⊆' | '⊇' | '→' | '←' | '↔' | '⇒' | '⇐' | '⇔' | '↦' | '⟶' | '⟵' | '∣'
        | '⊥' | '∥' | '≪' | '≫' | '⊢' | '⊣' | '⊨' | '∴' | '∵' => Class::Rel,
        '(' | '[' | '{' | '⟨' | '⌊' | '⌈' => Class::Open,
        ')' | ']' | '}' | '⟩' | '⌋' | '⌉' => Class::Close,
        ',' | ';' => Class::Punct,
        '…' | '⋯' | '⋮' | '⋱' => Class::Inner,
        '∑' | '∏' | '∐' | '∫' | '∬' | '∭' | '∮' | '⋃' | '⋂' | '⨁' | '⨂' => {
            Class::Op
        }
        _ => Class::Ord,
    }
}

/// Reclassify binary operators at boundaries or after Bin, Rel, Open or Punct.
fn reclassify(mut classes: Vec<Class>) -> Vec<Class> {
    let n = classes.len();
    for i in 0..n {
        if classes[i] != Class::Bin {
            continue;
        }
        let prev = if i == 0 { None } else { Some(classes[i - 1]) };
        let force = i == n - 1
            || match prev {
                None => true,
                Some(p) => matches!(p, Class::Bin | Class::Rel | Class::Open | Class::Punct),
            };
        if force {
            classes[i] = Class::Ord;
        }
    }
    classes
}

fn is_space(node: &Node) -> bool {
    matches!(node, Node::Space(_))
}

fn layout_row(atoms: &[Node], size: f32, ctx: &mut Ctx) -> Option<MBox> {
    let classes: Vec<Class> = atoms
        .iter()
        .filter(|a| !is_space(a))
        .map(class_of)
        .collect();
    let eff = reclassify(classes);
    let mut out = MBox::default();
    let mut x = 0.0f32;
    let mut prev: Option<Class> = None;
    let mut ei = 0usize;
    for atom in atoms {
        if let Node::Space(em) = atom {
            x += em * size;
            x = x.max(0.0);
            continue;
        }
        let cls = eff[ei];
        ei += 1;
        if let Some(p) = prev {
            x += (spacing_mu(p, cls) as f32 / 18.0) * size;
        }
        let b = layout_node(atom, size, ctx)?;
        let width = b.width;
        place(&mut out, b, x, 0.0);
        x += width;
        prev = Some(cls);
    }
    out.width = x.max(0.0);
    Some(out)
}

fn layout_node(node: &Node, size: f32, ctx: &mut Ctx) -> Option<MBox> {
    match node {
        Node::Sym(s) => ctx.text(s, size),
        Node::Func(s) => ctx.text(s, size),
        Node::Group(row) => layout_row(row, size, ctx),
        Node::Space(em) => Some(MBox {
            width: (em * size).max(0.0),
            ..MBox::default()
        }),
        Node::Frac(n, d) => layout_frac(n, d, size, ctx),
        Node::Sqrt(i, r) => layout_sqrt(i.as_deref(), r, size, ctx),
        Node::Script(b, sub, sup) => layout_script(b, sub.as_deref(), sup.as_deref(), size, ctx),
        Node::Matrix(kind, rows) => layout_matrix(*kind, rows, size, ctx),
        Node::Delim(l, r, body) => layout_delim(l.as_deref(), r.as_deref(), body, size, ctx),
        Node::Overline(body) => layout_overline(body, size, ctx),
        Node::Underline(body) => layout_underline(body, size, ctx),
        Node::Accent(glyph, body) => layout_accent(glyph, body, size, ctx),
        Node::Binom(top, bot) => layout_binom(top, bot, size, ctx),
        Node::Stack { base, above, below } => {
            layout_stack(base, above.as_deref(), below.as_deref(), size, ctx)
        }
        Node::Boxed(body) => layout_boxed(body, size, ctx),
        Node::Cancel(body, fwd, back) => layout_cancel(body, *fwd, *back, size, ctx),
        Node::Phantom(body, keep_w, keep_h) => layout_phantom(body, *keep_w, *keep_h, size, ctx),
    }
}

fn layout_stack(
    base: &Node,
    above: Option<&Node>,
    below: Option<&Node>,
    size: f32,
    ctx: &mut Ctx,
) -> Option<MBox> {
    let base_box = layout_node(base, size, ctx)?;
    let script_size = (size * SCRIPT).max(ctx.script_floor);
    let above_box = match above {
        Some(a) => Some(layout_node(a, script_size, ctx)?),
        None => None,
    };
    let below_box = match below {
        Some(b) => Some(layout_node(b, script_size, ctx)?),
        None => None,
    };
    let w = base_box
        .width
        .max(above_box.as_ref().map_or(0.0, |b| b.width))
        .max(below_box.as_ref().map_or(0.0, |b| b.width));
    let gap = 0.08 * size;
    let mut out = MBox {
        width: w,
        ..MBox::default()
    };
    let base_ascent = base_box.ascent;
    let base_descent = base_box.descent;
    let base_x = (w - base_box.width) * 0.5;
    place(&mut out, base_box, base_x, 0.0);
    if let Some(ab) = above_box {
        let ax = (w - ab.width) * 0.5;
        let ay = -(base_ascent + gap + ab.descent);
        place(&mut out, ab, ax, ay);
    }
    if let Some(bb) = below_box {
        let bx = (w - bb.width) * 0.5;
        let by = base_descent + gap + bb.ascent;
        place(&mut out, bb, bx, by);
    }
    Some(out)
}

fn layout_boxed(body: &Node, size: f32, ctx: &mut Ctx) -> Option<MBox> {
    let inner = layout_node(body, size, ctx)?;
    let pad = 0.16 * size;
    let t = RULE * size;
    let w = inner.width + 2.0 * (pad + t);
    let top = -(inner.ascent + pad + t);
    let bot = inner.descent + pad + t;
    let h = bot - top;
    let mut out = MBox {
        width: w,
        ascent: -top,
        descent: bot,
        draws: Vec::new(),
    };
    place(&mut out, inner, pad + t, 0.0);
    let top_rule = ctx.rule(w, t)?;
    place(&mut out, top_rule, 0.0, top + t * 0.5);
    let bot_rule = ctx.rule(w, t)?;
    place(&mut out, bot_rule, 0.0, bot - t * 0.5);
    let left_rule = ctx.rule(t, h)?;
    place(&mut out, left_rule, 0.0, (top + bot) * 0.5);
    let right_rule = ctx.rule(t, h)?;
    place(&mut out, right_rule, w - t, (top + bot) * 0.5);
    Some(out)
}

fn layout_cancel(body: &Node, fwd: bool, back: bool, size: f32, ctx: &mut Ctx) -> Option<MBox> {
    let inner = layout_node(body, size, ctx)?;
    let w = inner.width;
    let top = -inner.ascent;
    let bot = inner.descent;
    let t = RULE * size;
    let mut out = MBox {
        width: w,
        ..MBox::default()
    };
    place(&mut out, inner, 0.0, 0.0);
    let steps = ((w.max(bot - top) / (t * 1.1)).ceil() as usize).clamp(6, 28);
    let seg_w = (w / steps as f32).max(t) * 1.45;
    let seg_h = (((bot - top) / steps as f32) * 0.85).max(t);
    if fwd {
        for s in 0..steps {
            let frac = (s as f32 + 0.5) / steps as f32;
            let x = (s as f32 / steps as f32) * w;
            let y = bot + (top - bot) * frac;
            if let Some(r) = ctx.rule(seg_w, seg_h) {
                place(&mut out, r, x, y);
            }
        }
    }
    if back {
        for s in 0..steps {
            let frac = (s as f32 + 0.5) / steps as f32;
            let x = (s as f32 / steps as f32) * w;
            let y = top + (bot - top) * frac;
            if let Some(r) = ctx.rule(seg_w, seg_h) {
                place(&mut out, r, x, y);
            }
        }
    }
    Some(out)
}

fn layout_phantom(
    body: &Node,
    keep_w: bool,
    keep_h: bool,
    size: f32,
    ctx: &mut Ctx,
) -> Option<MBox> {
    let inner = layout_node(body, size, ctx)?;
    Some(MBox {
        width: if keep_w { inner.width } else { 0.0 },
        ascent: if keep_h { inner.ascent } else { 0.0 },
        descent: if keep_h { inner.descent } else { 0.0 },
        draws: Vec::new(),
    })
}

fn layout_overline(body: &Node, size: f32, ctx: &mut Ctx) -> Option<MBox> {
    let inner = layout_node(body, size, ctx)?;
    let t = RULE * size;
    let gap = 0.12 * size;
    let w = inner.width;
    let rule_y = -(inner.ascent + gap + t / 2.0);
    let mut out = MBox {
        width: w,
        ..MBox::default()
    };
    place(&mut out, inner, 0.0, 0.0);
    let rule = ctx.rule(w, t)?;
    place(&mut out, rule, 0.0, rule_y);
    out.ascent = out.ascent.max(-rule_y + t / 2.0 + 0.04 * size);
    Some(out)
}

fn layout_underline(body: &Node, size: f32, ctx: &mut Ctx) -> Option<MBox> {
    let inner = layout_node(body, size, ctx)?;
    let t = RULE * size;
    let gap = 0.12 * size;
    let w = inner.width;
    let rule_y = inner.descent + gap + t / 2.0;
    let mut out = MBox {
        width: w,
        ..MBox::default()
    };
    place(&mut out, inner, 0.0, 0.0);
    let rule = ctx.rule(w, t)?;
    place(&mut out, rule, 0.0, rule_y);
    out.descent = out.descent.max(rule_y + t / 2.0 + 0.04 * size);
    Some(out)
}

fn layout_accent(glyph: &str, body: &Node, size: f32, ctx: &mut Ctx) -> Option<MBox> {
    let inner = layout_node(body, size, ctx)?;
    let accent_size = (size * 0.65).max(ctx.script_floor);
    let accent = ctx.text(glyph, accent_size)?;
    let w = inner.width.max(accent.width);
    let inner_x = (w - inner.width) * 0.5;
    let accent_x = (w - accent.width) * 0.5;
    let accent_by = -(inner.ascent + 0.04 * size);
    let mut out = MBox {
        width: w,
        ..MBox::default()
    };
    place(&mut out, inner, inner_x, 0.0);
    place(&mut out, accent, accent_x, accent_by);
    Some(out)
}

fn layout_binom(top: &Node, bot: &Node, size: f32, ctx: &mut Ctx) -> Option<MBox> {
    let tb = layout_node(top, size, ctx)?;
    let bb = layout_node(bot, size, ctx)?;
    let a = AXIS * size;
    let gap = FRAC_GAP * size;
    let pad = FRAC_PAD * size;
    let w = tb.width.max(bb.width) + 2.0 * pad;
    let top_by = -(a + gap + tb.descent);
    let bot_by = -a + gap + bb.ascent;
    let mut stack = MBox {
        width: w,
        ..MBox::default()
    };
    let tx = (w - tb.width) / 2.0;
    let bx = (w - bb.width) / 2.0;
    place(&mut stack, tb, tx, top_by);
    place(&mut stack, bb, bx, bot_by);
    let delim_size = (stack.ascent + stack.descent).max(size);
    let open = ctx.text("(", delim_size)?;
    let close = ctx.text(")", delim_size)?;
    let dgap = DELIM_GAP * size;
    let total_w = open.width + dgap + stack.width + dgap + close.width;
    let mut out = MBox {
        width: total_w,
        ..MBox::default()
    };
    let delim_by = ((stack.descent - stack.ascent) / 2.0) + (ASCENT - DESCENT) * delim_size * 0.5
        - AXIS * size;
    let ox = open.width;
    place(&mut out, open, 0.0, delim_by);
    place(&mut out, stack, ox + dgap, 0.0);
    place(&mut out, close, ox + dgap + w + dgap, delim_by);
    Some(out)
}

fn layout_frac(n: &Node, d: &Node, size: f32, ctx: &mut Ctx) -> Option<MBox> {
    let nb = layout_node(n, size, ctx)?;
    let db = layout_node(d, size, ctx)?;
    let t = RULE * size;
    let a = AXIS * size;
    let gap = FRAC_GAP * size;
    let pad = FRAC_PAD * size;
    let w = nb.width.max(db.width) + 2.0 * pad;
    let num_by = -(a + t / 2.0 + gap + nb.descent);
    let den_by = -a + t / 2.0 + gap + db.ascent;
    let mut out = MBox {
        width: w,
        ..MBox::default()
    };
    let nx = (w - nb.width) / 2.0;
    place(&mut out, nb, nx, num_by);
    let dx = (w - db.width) / 2.0;
    place(&mut out, db, dx, den_by);
    let bar = ctx.rule(w, t)?;
    place(&mut out, bar, 0.0, -a);
    Some(out)
}

fn layout_sqrt(index: Option<&Node>, radicand: &Node, size: f32, ctx: &mut Ctx) -> Option<MBox> {
    let rad = layout_node(radicand, size, ctx)?;
    let t = RULE * size;
    let g = SQRT_GAP * size;
    let gs = rad.height() + t + g + 0.12 * size;
    let radical = ctx.text("√", gs)?;
    let rw = radical.width;
    let rad_x = rw;
    // The radicand baseline is zero. The bar starts at -rad.ascent - g - t.
    let overline_top = -rad.ascent - g - t;
    let mut out = MBox::default();
    let rad_width = rad.width;
    let rad_ascent = rad.ascent;
    let rad_descent = rad.descent;
    place(&mut out, rad, rad_x, 0.0);
    let radical_by = overline_top + ASCENT * gs;
    place(&mut out, radical, 0.0, radical_by);
    let x0 = rw - 0.12 * gs;
    let overline = ctx.rule((rad_x + rad_width + 0.06 * size) - x0, t)?;
    place(&mut out, overline, x0, overline_top + t / 2.0);
    out.width = rad_x + rad_width + SQRT_PAD * size;
    out.ascent = out.ascent.max(rad_ascent + g + t);
    out.descent = out.descent.max(rad_descent + 0.12 * size);
    if let Some(idx) = index {
        let ib = layout_node(idx, (size * SCRIPTSCRIPT).max(ctx.script_floor), ctx)?;
        let dx = ib.width * 0.65;
        let dy = ib.height() * 0.30;
        let mut shifted = MBox::default();
        let out_width = out.width;
        let inner_asc = out.ascent;
        place(&mut shifted, out, dx, dy);
        let idx_by = dy - 0.2 * inner_asc;
        place(&mut shifted, ib, 0.0, idx_by);
        shifted.width = dx + out_width;
        return Some(shifted);
    }
    Some(out)
}

fn layout_script(
    base: &Node,
    sub: Option<&Node>,
    sup: Option<&Node>,
    size: f32,
    ctx: &mut Ctx,
) -> Option<MBox> {
    let base_box = layout_node(base, size, ctx)?;
    let ss = (size * SCRIPT).max(ctx.script_floor);
    let sup_box = match sup {
        Some(s) => Some(layout_node(s, ss, ctx)?),
        None => None,
    };
    let sub_box = match sub {
        Some(s) => Some(layout_node(s, ss, ctx)?),
        None => None,
    };
    let kern = SCRIPT_KERN * size;
    let sx = base_box.width + kern;
    let mut sup_shift = 0.0f32; // superscript rise
    if sup_box.is_some() {
        sup_shift = (base_box.ascent - 0.25 * ss).max(0.4 * ss);
    }
    let mut sub_shift = 0.0f32; // subscript drop
    if sub_box.is_some() {
        sub_shift = (base_box.descent + 0.2 * ss).max(0.25 * ss);
    }
    if let (Some(sb), Some(db)) = (&sup_box, &sub_box) {
        let sup_bottom = sup_shift - sb.descent;
        let sub_top = sub_shift - db.ascent;
        let clearance = sup_bottom - sub_top;
        let need = 0.15 * ss;
        if clearance < need {
            let delta = (need - clearance) / 2.0;
            sup_shift += delta;
            sub_shift += delta;
        }
    }
    let mut out = base_box;
    let mut sw = 0.0f32;
    if let Some(sb) = sup_box {
        sw = sw.max(sb.width);
        place(&mut out, sb, sx, -sup_shift);
    }
    if let Some(db) = sub_box {
        sw = sw.max(db.width);
        place(&mut out, db, sx, sub_shift);
    }
    out.width = sx + sw;
    Some(out)
}

fn layout_matrix(kind: MatrixKind, rows: &[Vec<Node>], size: f32, ctx: &mut Ctx) -> Option<MBox> {
    let mut cell_boxes: Vec<Vec<MBox>> = Vec::with_capacity(rows.len());
    for row in rows {
        let mut r = Vec::with_capacity(row.len());
        for cell in row {
            r.push(layout_node(cell, size, ctx)?);
        }
        cell_boxes.push(r);
    }
    let ncols = cell_boxes.iter().map(|r| r.len()).max().unwrap_or(0);
    if ncols == 0 || cell_boxes.is_empty() {
        return Some(MBox::default());
    }
    let mut colw = vec![0.0f32; ncols];
    let mut rowasc = vec![0.0f32; cell_boxes.len()];
    let mut rowdesc = vec![0.0f32; cell_boxes.len()];
    for (ri, row) in cell_boxes.iter().enumerate() {
        for (ci, cell) in row.iter().enumerate() {
            colw[ci] = colw[ci].max(cell.width);
            rowasc[ri] = rowasc[ri].max(cell.ascent);
            rowdesc[ri] = rowdesc[ri].max(cell.descent);
        }
    }
    let colsep = MAT_COLSEP * size;
    let rowsep = MAT_ROWSEP * size;
    let bodyw: f32 = colw.iter().sum::<f32>() + colsep * (ncols as f32 - 1.0);
    let rowh: Vec<f32> = rowasc.iter().zip(&rowdesc).map(|(a, d)| a + d).collect();
    let bodyh: f32 = rowh.iter().sum::<f32>() + rowsep * (cell_boxes.len() as f32 - 1.0);
    let a = AXIS * size;
    let baseline_from_top = bodyh / 2.0 + a;
    let mut body = MBox {
        width: bodyw,
        ..MBox::default()
    };
    let mut ytop = 0.0f32;
    for (ri, row) in cell_boxes.into_iter().enumerate() {
        let mut xcol = 0.0f32;
        for (ci, cell) in row.into_iter().enumerate() {
            let cx = xcol + (colw[ci] - cell.width) / 2.0;
            let by = (ytop + rowasc[ri]) - baseline_from_top;
            place(&mut body, cell, cx, by);
            xcol += colw[ci] + colsep;
        }
        ytop += rowh[ri] + rowsep;
    }
    if body.draws.is_empty() {
        body.ascent = 0.0;
        body.descent = 0.0;
    }
    let (lg, rg) = kind.delims();
    if lg.is_none() && rg.is_none() {
        return Some(body);
    }
    let ds = bodyh.max(size);
    let gap = DELIM_GAP * size;
    let delim_by = -a + 0.3 * ds;
    let mut out = MBox::default();
    let mut x = 0.0f32;
    if let Some(l) = lg {
        let lb = ctx.text(l, ds)?;
        let width = lb.width;
        place(&mut out, lb, x, delim_by);
        x += width + gap;
    }
    place(&mut out, body, x, 0.0);
    x += bodyw;
    if let Some(r) = rg {
        x += gap;
        let rb = ctx.text(r, ds)?;
        let width = rb.width;
        place(&mut out, rb, x, delim_by);
        x += width;
    }
    out.width = x;
    Some(out)
}

fn layout_delim(
    left: Option<&str>,
    right: Option<&str>,
    body: &Node,
    size: f32,
    ctx: &mut Ctx,
) -> Option<MBox> {
    let body_box = layout_node(body, size, ctx)?;
    let ds = body_box.height().max(size);
    let gap = DELIM_GAP * size;
    let a = AXIS * size;
    let delim_by = -a + 0.3 * ds;
    let mut out = MBox::default();
    let mut x = 0.0f32;
    if let Some(l) = left {
        let lb = ctx.text(l, ds)?;
        let width = lb.width;
        place(&mut out, lb, x, delim_by);
        x += width + gap;
    }
    let bw = body_box.width;
    place(&mut out, body_box, x, 0.0);
    x += bw;
    if let Some(r) = right {
        x += gap;
        let rb = ctx.text(r, ds)?;
        let width = rb.width;
        place(&mut out, rb, x, delim_by);
        x += width;
    }
    out.width = x;
    Some(out)
}

// Tests

/// Bounded macro pre-expander for `\newcommand`, `\renewcommand`, and `\def`.
fn expand_macros(source: &str) -> Option<String> {
    if !source.contains("\\newcommand")
        && !source.contains("\\renewcommand")
        && !source.contains("\\def")
    {
        return Some(source.to_string());
    }
    #[derive(Clone)]
    struct MacroDef {
        argc: usize,
        body: String,
    }
    const MAX_MACROS: usize = 32;
    const MAX_EXPANSIONS: usize = 128;
    const MAX_EXPANDED_BYTES: usize = 16 * 1024;

    let mut macros: std::collections::HashMap<String, MacroDef> = std::collections::HashMap::new();
    let chars: Vec<char> = source.chars().collect();
    let mut pos = 0usize;
    let mut stripped = String::with_capacity(source.len());

    let skip_ws = |p: &mut usize| {
        while *p < chars.len() && chars[*p].is_whitespace() {
            *p += 1;
        }
    };
    let read_group = |p: &mut usize| -> Option<String> {
        skip_ws(p);
        if chars.get(*p) != Some(&'{') {
            return None;
        }
        *p += 1;
        let mut depth = 1usize;
        let mut out = String::new();
        while *p < chars.len() && depth > 0 {
            let c = chars[*p];
            *p += 1;
            match c {
                '{' => {
                    depth += 1;
                    out.push('{');
                }
                '}' => {
                    depth -= 1;
                    if depth > 0 {
                        out.push('}');
                    }
                }
                _ => out.push(c),
            }
        }
        if depth == 0 { Some(out) } else { None }
    };

    while pos < chars.len() {
        if chars[pos] == '\\' {
            let cmd_start = pos + 1;
            let mut cmd_end = cmd_start;
            while cmd_end < chars.len() && chars[cmd_end].is_ascii_alphabetic() {
                cmd_end += 1;
            }
            let cmd: String = chars[cmd_start..cmd_end].iter().collect();
            if matches!(cmd.as_str(), "newcommand" | "renewcommand") {
                pos = cmd_end;
                if chars.get(pos) == Some(&'*') {
                    pos += 1;
                }
                let raw_name = if chars.get(pos) == Some(&'{') {
                    read_group(&mut pos)?
                } else {
                    skip_ws(&mut pos);
                    if chars.get(pos) != Some(&'\\') {
                        return None;
                    }
                    pos += 1;
                    let s = pos;
                    while pos < chars.len() && chars[pos].is_ascii_alphabetic() {
                        pos += 1;
                    }
                    format!("\\{}", chars[s..pos].iter().collect::<String>())
                };
                let name = raw_name.trim().trim_start_matches('\\').to_string();
                if name.is_empty() || macros.len() >= MAX_MACROS {
                    return None;
                }
                skip_ws(&mut pos);
                let mut argc = 0usize;
                if chars.get(pos) == Some(&'[') {
                    pos += 1;
                    let mut num = String::new();
                    while pos < chars.len() && chars[pos] != ']' {
                        num.push(chars[pos]);
                        pos += 1;
                    }
                    if chars.get(pos) != Some(&']') {
                        return None;
                    }
                    pos += 1;
                    argc = num.trim().parse::<usize>().ok()?.min(9);
                }
                let body = read_group(&mut pos)?;
                macros.insert(name, MacroDef { argc, body });
                continue;
            }
            if cmd == "def" {
                pos = cmd_end;
                skip_ws(&mut pos);
                if chars.get(pos) != Some(&'\\') {
                    return None;
                }
                pos += 1;
                let s = pos;
                while pos < chars.len() && chars[pos].is_ascii_alphabetic() {
                    pos += 1;
                }
                let name: String = chars[s..pos].iter().collect();
                if name.is_empty() || macros.len() >= MAX_MACROS {
                    return None;
                }
                let body = read_group(&mut pos)?;
                macros.insert(name, MacroDef { argc: 0, body });
                continue;
            }
        }
        stripped.push(chars[pos]);
        pos += 1;
    }

    if macros.is_empty() {
        return Some(stripped);
    }

    let mut current = stripped;
    let mut expansions = 0usize;
    loop {
        let mut changed = false;
        let cur: Vec<char> = current.chars().collect();
        let mut i = 0usize;
        let mut next = String::with_capacity(current.len());
        while i < cur.len() {
            if cur[i] == '\\' {
                let s = i + 1;
                let mut e = s;
                while e < cur.len() && cur[e].is_ascii_alphabetic() {
                    e += 1;
                }
                let name: String = cur[s..e].iter().collect();
                if let Some(def) = macros.get(&name) {
                    expansions += 1;
                    if expansions > MAX_EXPANSIONS {
                        return None;
                    }
                    i = e;
                    let mut args = Vec::with_capacity(def.argc);
                    for _ in 0..def.argc {
                        while i < cur.len() && cur[i].is_whitespace() {
                            i += 1;
                        }
                        if cur.get(i) == Some(&'{') {
                            i += 1;
                            let mut depth = 1usize;
                            let mut arg = String::new();
                            while i < cur.len() && depth > 0 {
                                let c = cur[i];
                                i += 1;
                                match c {
                                    '{' => {
                                        depth += 1;
                                        arg.push('{');
                                    }
                                    '}' => {
                                        depth -= 1;
                                        if depth > 0 {
                                            arg.push('}');
                                        }
                                    }
                                    _ => arg.push(c),
                                }
                            }
                            if depth != 0 {
                                return None;
                            }
                            args.push(arg);
                        } else if i < cur.len() {
                            args.push(cur[i].to_string());
                            i += 1;
                        } else {
                            return None;
                        }
                    }
                    let mut replaced = def.body.clone();
                    for (idx, val) in args.iter().enumerate() {
                        replaced = replaced.replace(&format!("#{}", idx + 1), val);
                    }
                    next.push_str(&replaced);
                    if next.len() > MAX_EXPANDED_BYTES {
                        return None;
                    }
                    changed = true;
                    continue;
                }
            }
            next.push(cur[i]);
            i += 1;
        }
        current = next;
        if !changed {
            break;
        }
    }
    Some(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fixed advance of 0.5 em per character.
    fn m(s: &str, size: f32) -> f32 {
        s.chars().count() as f32 * size * 0.5
    }

    fn lay(s: &str) -> Option<MathLayout> {
        layout(s, 20.0, m)
    }

    fn texts(l: &MathLayout) -> Vec<&MathDraw> {
        l.draws
            .iter()
            .filter(|d| matches!(d, MathDraw::Text { .. }))
            .collect()
    }
    fn rules(l: &MathLayout) -> Vec<&MathDraw> {
        l.draws
            .iter()
            .filter(|d| matches!(d, MathDraw::Rule { .. }))
            .collect()
    }
    fn has_text(l: &MathLayout, t: &str) -> bool {
        l.draws
            .iter()
            .any(|d| matches!(d, MathDraw::Text { text, .. } if text == t))
    }
    fn approx(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-3, "{a} != {b}");
    }
    fn assert_geom(l: &MathLayout) {
        assert!(l.width.is_finite() && l.width >= 0.0);
        assert!(l.height.is_finite() && l.height >= 0.0);
        assert!(l.baseline >= 0.0 && l.baseline <= l.height);
        assert!(l.axis >= 0.0 && l.axis <= l.height);
        for d in &l.draws {
            assert!(draw_finite(d));
        }
    }

    #[test]
    fn empty_is_zero_layout() {
        let l = lay("").unwrap();
        approx(l.width, 0.0);
        approx(l.height, 0.0);
        assert!(l.draws.is_empty());
        let l = lay("   ").unwrap();
        assert!(l.draws.is_empty());
    }

    #[test]
    fn single_letter_box() {
        let l = lay("x").unwrap();
        assert_geom(&l);
        approx(l.width, 10.0); // 1 char * 20 * 0.5
        approx(l.height, 20.0); // ascent 16 + descent 4
        approx(l.baseline, 16.0);
        assert_eq!(texts(&l).len(), 1);
        match &l.draws[0] {
            MathDraw::Text { text, x, y, size } => {
                assert_eq!(text, "x");
                approx(*x, 0.0);
                approx(*y, 0.0); // top of formula
                approx(*size, 20.0);
            }
            _ => panic!("expected text"),
        }
    }

    #[test]
    fn greek_commands_and_unicode() {
        let l = lay(r"\alpha+\beta").unwrap();
        assert_geom(&l);
        assert!(has_text(&l, "α"));
        assert!(has_text(&l, "β"));
        assert!(has_text(&l, "+"));
        let u = lay("αβ").unwrap();
        assert!(has_text(&u, "α"));
        assert!(has_text(&u, "β"));
        let up = lay(r"\Gamma\Delta\Omega").unwrap();
        assert!(has_text(&up, "Γ"));
        assert!(has_text(&up, "Ω"));
    }

    #[test]
    fn operators_mapped() {
        let l = lay(r"a\times b\leq c").unwrap();
        assert!(has_text(&l, "×"));
        assert!(has_text(&l, "≤"));
        let minus = lay("-").unwrap();
        assert!(has_text(&minus, "−"));
    }

    #[test]
    fn superscript_smaller_and_higher() {
        let base = lay("x").unwrap();
        let l = lay("x^2").unwrap();
        assert_geom(&l);
        assert!(l.width > base.width);
        assert_eq!(texts(&l).len(), 2);
        let mut sizes: Vec<f32> = Vec::new();
        let mut ys: Vec<f32> = Vec::new();
        for d in &l.draws {
            if let MathDraw::Text { size, y, .. } = d {
                sizes.push(*size);
                ys.push(*y);
            }
        }
        assert!(sizes.iter().any(|&s| (s - 14.0).abs() < 1e-3)); // 0.7*20
        // Superscripts extend above the base.
        assert!(ys[1] < ys[0]);
    }

    #[test]
    fn subscript_lower() {
        let l = lay("x_i").unwrap();
        assert_geom(&l);
        let ys: Vec<f32> = l
            .draws
            .iter()
            .filter_map(|d| match d {
                MathDraw::Text { y, .. } => Some(*y),
                _ => None,
            })
            .collect();
        assert!(ys[1] > ys[0]); // subscript sits lower
    }

    #[test]
    fn both_scripts() {
        let l = lay("x_i^2").unwrap();
        assert_geom(&l);
        assert_eq!(texts(&l).len(), 3);
    }

    #[test]
    fn prime_is_superscript() {
        let l = lay("x'").unwrap();
        assert!(has_text(&l, "′"));
        let l2 = lay("x''").unwrap();
        assert!(has_text(&l2, "′′"));
    }

    #[test]
    fn fraction_has_rule_and_taller() {
        let l = lay(r"\frac{a}{b}").unwrap();
        assert_geom(&l);
        assert!(l.height > 20.0);
        assert_eq!(rules(&l).len(), 1);
        assert!(has_text(&l, "a"));
        assert!(has_text(&l, "b"));
        // The fraction bar sits on the math axis.
        assert!(l.baseline > 0.0 && l.baseline < l.height);
    }

    #[test]
    fn fraction_single_token_args() {
        let l = lay(r"\frac12").unwrap();
        assert!(has_text(&l, "1"));
        assert!(has_text(&l, "2"));
        assert_eq!(rules(&l).len(), 1);
    }

    #[test]
    fn nested_fraction() {
        let l = lay(r"\frac{\frac{a}{b}}{c}").unwrap();
        assert_geom(&l);
        assert_eq!(rules(&l).len(), 2);
    }

    #[test]
    fn sqrt_has_radical_and_overline() {
        let l = lay(r"\sqrt{x}").unwrap();
        assert_geom(&l);
        assert!(has_text(&l, "√"));
        assert!(has_text(&l, "x"));
        assert_eq!(rules(&l).len(), 1);
        assert!(l.height > 20.0);
    }

    #[test]
    fn nth_root() {
        let l = lay(r"\sqrt[3]{x}").unwrap();
        assert_geom(&l);
        assert!(has_text(&l, "√"));
        assert!(has_text(&l, "3"));
        assert_eq!(rules(&l).len(), 1);
    }

    #[test]
    fn matrix_plain() {
        let l = lay(r"\begin{matrix}a&b\\c&d\end{matrix}").unwrap();
        assert_geom(&l);
        assert_eq!(texts(&l).len(), 4);
        assert!(rules(&l).is_empty());
        assert!(l.height > 20.0);
    }

    #[test]
    fn pmatrix_has_parens() {
        let l = lay(r"\begin{pmatrix}a&b\\c&d\end{pmatrix}").unwrap();
        assert_geom(&l);
        assert!(has_text(&l, "("));
        assert!(has_text(&l, ")"));
    }

    #[test]
    fn bmatrix_has_brackets() {
        let l = lay(r"\begin{bmatrix}a\\b\end{bmatrix}").unwrap();
        assert!(has_text(&l, "["));
        assert!(has_text(&l, "]"));
    }

    #[test]
    fn matrix_ragged_and_empty() {
        let l = lay(r"\begin{matrix}a&b&c\\d\end{matrix}").unwrap();
        assert_geom(&l);
        assert_eq!(texts(&l).len(), 4);
        let e = lay(r"\begin{matrix}\end{matrix}").unwrap();
        assert_geom(&e);
    }

    #[test]
    fn grouping() {
        let a = lay("ab").unwrap();
        let g = lay("{ab}").unwrap();
        approx(a.width, g.width);
    }

    #[test]
    fn left_right_scales_delimiter() {
        let l = lay(r"\left(\frac{a}{b}\right)").unwrap();
        assert_geom(&l);
        assert!(has_text(&l, "("));
        assert!(has_text(&l, ")"));
        // Delimiters must grow to cover the fraction.
        let delim_size = l
            .draws
            .iter()
            .find_map(|d| match d {
                MathDraw::Text { text, size, .. } if text == "(" => Some(*size),
                _ => None,
            })
            .unwrap();
        assert!(delim_size > 20.0);
    }

    #[test]
    fn left_invisible_right() {
        let l = lay(r"\left.\frac{a}{b}\right|").unwrap();
        assert_geom(&l);
        assert!(has_text(&l, "|"));
        assert!(!has_text(&l, "("));
    }

    #[test]
    fn function_names() {
        let l = lay(r"\sin x").unwrap();
        assert!(has_text(&l, "sin"));
        assert!(has_text(&l, "x"));
    }

    #[test]
    fn spacing_commands_and_whitespace() {
        let ab = lay("ab").unwrap();
        let sp = lay("a b").unwrap();
        approx(ab.width, sp.width); // ignore whitespace
        let quad = lay(r"a\quad b").unwrap();
        assert!(quad.width > ab.width);
        let thin = lay(r"a\,b").unwrap();
        assert!(thin.width > ab.width);
    }

    #[test]
    fn operator_spacing_wider_than_juxtaposition() {
        let ab = lay("ab").unwrap();
        let apb = lay("a+b").unwrap();
        assert!(apb.width > ab.width);
    }

    #[test]
    fn escaped_symbols() {
        let l = lay(r"\{a\}").unwrap();
        assert!(has_text(&l, "{"));
        assert!(has_text(&l, "}"));
    }

    #[test]
    fn unsupported_command_returns_none() {
        assert!(lay(r"\foo").is_none());
        assert!(lay(r"\unknowncmd{x}").is_none());
    }

    #[test]
    fn tags_preserve_star_and_unresolved_references_require_source_fallback() {
        assert!(has_text(&lay(r"x\tag{A}").unwrap(), "(A)"));
        assert!(has_text(&lay(r"x\tag*{A}").unwrap(), "A"));
        for source in [r"x\label{eq:a}", r"\ref{eq:a}", r"\eqref{eq:a}"] {
            assert!(lay(source).is_none(), "{source}");
        }
    }

    #[test]
    fn extended_latex_commands_and_cjk_render() {
        assert!(has_text(&lay(r"\not=").unwrap(), "≠"));
        assert!(has_text(&lay(r"\not\in").unwrap(), "∉"));
        let ov = lay(r"\overline{a + b + c}").unwrap();
        assert_geom(&ov);
        assert_eq!(rules(&ov).len(), 1);
        let vec_a = lay(r"\vec{a}").unwrap();
        assert_geom(&vec_a);
        assert!(has_text(&vec_a, "→"));
        assert!(has_text(&lay(r"\hat{x}").unwrap(), "^"));
        assert!(has_text(&lay(r"\mathbb{R}").unwrap(), "ℝ"));
        assert!(has_text(&lay(r"\text{hi}").unwrap(), "hi"));
        let cjk_frac = lay(r"\frac{分子}{分母}").unwrap();
        assert_geom(&cjk_frac);
        assert_eq!(rules(&cjk_frac).len(), 1);
        let cases = lay(r"\begin{cases} x & x > 0 \\ -x & x \le 0 \end{cases}").unwrap();
        assert_geom(&cases);
        assert!(has_text(&cases, "{"));
        let binom = lay(r"\binom{n}{k}").unwrap();
        assert_geom(&binom);
        assert!(has_text(&binom, "("));
    }

    #[test]
    fn syntax_errors_return_none() {
        assert!(lay("{a").is_none()); // unclosed group
        assert!(lay("a}").is_none()); // extra closing brace
        assert!(lay("x^2^3").is_none()); // duplicate superscript
        assert!(lay("x_1_2").is_none()); // duplicate subscript
        assert!(lay("^2").is_none()); // missing base
        assert!(lay(r"\frac{a}").is_none()); // missing denominator
        assert!(lay(r"\left(a\right)").is_some());
        assert!(lay(r"\left(a").is_none()); // missing right delimiter
        assert!(lay(r"\begin{matrix}a\end{pmatrix}").is_none()); // mismatched environment
        assert!(lay(r"\begin{unknown}a\end{unknown}").is_none());
    }

    #[test]
    fn bad_size_returns_none() {
        assert!(layout("x", 0.0, m).is_none());
        assert!(layout("x", -1.0, m).is_none());
        assert!(layout("x", f32::NAN, m).is_none());
        assert!(layout("x", f32::INFINITY, m).is_none());
        assert!(layout("x", 1e9, m).is_none());
    }

    #[test]
    fn bad_measure_returns_none() {
        assert!(layout("x", 20.0, |_, _| f32::NAN).is_none());
        assert!(layout("x", 20.0, |_, _| -1.0).is_none());
        assert!(layout("x", 20.0, |_, _| f32::INFINITY).is_none());
    }

    #[test]
    fn source_length_limit() {
        let long = "a".repeat(MAX_SOURCE + 1);
        assert!(layout(&long, 20.0, m).is_none());
        let ok = "a".repeat(100);
        assert!(layout(&ok, 20.0, m).is_some());
    }

    #[test]
    fn depth_limit() {
        let mut s = String::new();
        for _ in 0..(MAX_DEPTH + 2) {
            s.push('{');
        }
        s.push('x');
        for _ in 0..(MAX_DEPTH + 2) {
            s.push('}');
        }
        assert!(layout(&s, 20.0, m).is_none());
    }

    #[test]
    fn draw_budget_limit() {
        let many = "a".repeat(MAX_DRAWS + 10);
        assert!(layout(&many, 20.0, m).is_none());
    }

    #[test]
    fn matrix_column_limit() {
        let mut s = String::from(r"\begin{matrix}");
        for i in 0..(MAX_MATRIX_COLS + 1) {
            if i > 0 {
                s.push('&');
            }
            s.push('a');
        }
        s.push_str(r"\end{matrix}");
        assert!(layout(&s, 20.0, m).is_none());
    }

    #[test]
    fn axis_and_baseline_within_box() {
        for s in [
            "x",
            r"\frac{a}{b}",
            r"\sqrt{x}",
            r"\begin{pmatrix}a&b\\c&d\end{pmatrix}",
            r"\left(\frac{a}{b}\right)",
            "x_i^2",
        ] {
            let l = lay(s).unwrap();
            assert_geom(&l);
        }
    }

    #[test]
    fn text_y_is_top_and_rules_below() {
        let l = lay(r"\frac{a}{b}").unwrap();
        // Every text box must fit vertically inside the layout.
        for d in &l.draws {
            if let MathDraw::Text { y, size, .. } = d {
                assert!(*y >= -1e-3);
                assert!(*y + *size <= l.height + 1e-3);
            }
        }
    }

    #[test]
    fn scale_invariance() {
        let a = layout(r"\frac{a}{b}", 20.0, m).unwrap();
        let b = layout(r"\frac{a}{b}", 40.0, m).unwrap();
        approx(b.width, a.width * 2.0);
        approx(b.height, a.height * 2.0);
        approx(b.baseline, a.baseline * 2.0);
    }

    #[test]
    fn extended_latex_environments_macros_and_commands_layout() {
        for expr in [
            r"\begin{array}{cc} a & b \\ c & d \end{array}",
            r"\begin{smallmatrix} 1 & 2 \\ 3 & 4 \end{smallmatrix}",
            r"\begin{equation*} E = mc^2 \tag{1} \end{equation*}",
            r"\overset{\text{def}}{=} \underset{n\to\infty}{\lim} x_n",
            r"A \xrightarrow[g]{f} B \xleftarrow{h} C",
            r"\boxed{\cancel{x} + \bcancel{y} + \xcancel{z}}",
            r"\overbrace{a + b + c}^{n} + \underbrace{x + y}_{m}",
            r"\sum_{\substack{i=1 \\ i \neq j}}^{n} \mathcal{L}(\mathfrak{g}) \pmod{p}",
            r"\newcommand{\R}{\mathbb{R}} \newcommand{\norm}[1]{\left\| #1 \right\|} \norm{x} \in \R^n",
            r"a = 1 \\ b = 2",
        ] {
            let l = lay(expr).unwrap_or_else(|| panic!("failed to layout: {expr}"));
            assert_geom(&l);
        }
    }
}
