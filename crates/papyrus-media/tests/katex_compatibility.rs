//! Systematic verification against the KaTeX Support Table:
//! - Accents, delimiters, fractions/roots, Greek, operators, relations, arrows,
//!   logic/sets, fonts/styles/colors/spacing
//! - AMS environments (matrix family, cases/rcases, align/aligned/gather/equation/split/CD)
//! - mhchem chemistry (`\ce`, `\pu`)
//! - Chinese / CJK + math mixing with real Windows fallback glyph metrics
//! - Pathological nesting and resource limit rejection

use papyrus_media::math::{Engine, GlyphMetrics, Style};
use papyrus_media::rich::{Kind, render};
use std::collections::HashMap;

fn assert_renders(category: &str, cases: &[&str]) {
    let mut engine = Engine::default();
    for &expr in cases {
        let img = render(Kind::Display, expr, [20, 20, 20])
            .unwrap_or_else(|| panic!("[{category}] rich::render failed: {expr}"));
        assert!(
            img.width() > 4 && img.height() > 4 && img.pixels().any(|p| p[3] > 128),
            "[{category}] blank raster for: {expr}"
        );
        let scene = engine
            .render(expr, Style::Display)
            .unwrap_or_else(|e| panic!("[{category}] math::Engine failed ({e}): {expr}"));
        assert!(
            scene.width > 0.0 && (scene.height + scene.depth) > 0.0 && !scene.items.is_empty(),
            "[{category}] empty math scene for: {expr}"
        );
    }
}

#[test]
fn katex_accents_delimiters_fractions_and_roots() {
    assert_renders(
        "accents",
        &[
            r"\hat{a} + \widehat{xyz} + \tilde{b} + \widetilde{abc}",
            r"\bar{x} + \overline{AB} + \underline{CD} + \vec{v} + \dot{x} + \ddot{x}",
            r"\overbrace{a+b+c}^{n} + \underbrace{x+y+z}_{m}",
            r"A \xrightarrow[\text{down}]{\text{up}} B \xleftarrow{f} C",
            r"\cancel{x} + \bcancel{y} + \xcancel{z}",
        ],
    );
    assert_renders(
        "delimiters",
        &[
            r"\left(\frac{a}{b}\right) + \left[\sum_{i=1}^n i\right] + \left\{\int_0^1 x\,dx\right\}",
            r"\big( \Big( \bigg( \Bigg( x \Bigg) \bigg) \Big) \big)",
            r"\langle x, y \rangle + \lfloor x \rfloor + \lceil x \rceil + \lvert x \rvert + \lVert x \rVert",
        ],
    );
    assert_renders(
        "fractions_roots",
        &[
            r"\frac{1}{2} + \dfrac{a+b}{c+d} + \tfrac{3}{4} + \cfrac{1}{1+\cfrac{1}{x}}",
            r"\binom{n}{k} + \dbinom{n}{k} + \tbinom{n}{k}",
            r"\sqrt{x} + \sqrt[3]{x^2+y^2} + \sqrt{\frac{a}{b}}",
        ],
    );
}

#[test]
fn katex_greek_operators_relations_and_logic() {
    assert_renders(
        "greek",
        &[
            r"\alpha\beta\gamma\delta\epsilon\varepsilon\zeta\eta\theta\vartheta\iota\kappa\lambda\mu\nu\xi\pi\varpi\rho\varrho\sigma\varsigma\tau\upsilon\phi\varphi\chi\psi\omega",
            r"\Gamma\Delta\Theta\Lambda\Xi\Pi\Sigma\Upsilon\Phi\Psi\Omega",
        ],
    );
    assert_renders(
        "operators",
        &[
            r"\sum_{i=1}^{n} \prod_{j=1}^{m} \coprod_{k=1}^{p} a_{ijk}",
            r"\int_a^b f(x)\,dx + \iint_D dA + \iiint_V dV + \oint_C \vec{F}\cdot d\vec{r}",
            r"\bigcup_{i=1}^n A_i \cap \bigcap_{j=1}^m B_j \oplus \bigoplus_k V_k \otimes \bigotimes_l W_l",
            r"\lim_{x\to 0}\frac{\sin x}{x} = \limsup_{n\to\infty} a_n = \liminf_{n\to\infty} b_n",
            r"\sup_x \inf_y \max(a,b) \min(c,d) \det(A) \gcd(m,n) \Pr(X) \log \ln \exp \operatorname{argmin}_x f(x)",
        ],
    );
    assert_renders(
        "relations_arrows_logic",
        &[
            r"a \le b \ge c \neq d \approx e \equiv f \sim g \simeq h \cong i \propto j",
            r"A \subset B \subseteq C \supset D \supseteq E \quad x \in S \notin T \quad \emptyset \cup \varnothing \setminus \{0\}",
            r"\forall x \exists y\, (\neg P(x) \land Q(y) \lor R(x,y)) \implies (A \iff B)",
            r"x \mapsto f(x) \quad A \to B \leftarrow C \leftrightarrow D \Rightarrow E \Leftarrow F \Leftrightarrow G",
            r"f(x) \mapsfrom x \quad \reflectbox{R} + \mathreflectbox{F} + \frac{\mathreflectbox{a}}{b}",
        ],
    );
}

#[test]
fn katex_mapsfrom_and_reflectbox_render_distinct_mirrored_geometry() {
    let mut engine = Engine::default();
    for expr in [
        r"y \mapsfrom x",
        r"\reflectbox{Papyrus}",
        r"\mathreflectbox{R_1}",
        r"a + \mathreflectbox{\mapsto} + b",
    ] {
        assert!(
            papyrus_media::math::diagnose_syntax(expr).is_none(),
            "diagnose_syntax must accept {expr}"
        );
        let scene = engine
            .render(expr, Style::Display)
            .unwrap_or_else(|e| panic!("Engine failed on {expr}: {e}"));
        assert!(scene.width > 0.0 && !scene.items.is_empty(), "{expr}");
        let img = render(Kind::Display, expr, [20, 20, 20])
            .unwrap_or_else(|| panic!("rich::render failed on {expr}"));
        assert!(img.pixels().any(|p| p[3] > 128), "blank image for {expr}");
    }
    // Horizontally reflected glyphs must produce visibly distinct pixels from unreflected ones.
    let plain_text = render(Kind::Display, r"\text{R}", [20, 20, 20]).unwrap();
    let reflected_text = render(Kind::Display, r"\reflectbox{R}", [20, 20, 20]).unwrap();
    assert_ne!(
        plain_text, reflected_text,
        "\\reflectbox{{R}} must horizontally mirror the rendered pixels"
    );
    let plain_math = render(Kind::Display, r"F", [20, 20, 20]).unwrap();
    let reflected_math = render(Kind::Display, r"\mathreflectbox{F}", [20, 20, 20]).unwrap();
    assert_ne!(
        plain_math, reflected_math,
        "\\mathreflectbox{{F}} must horizontally mirror the rendered pixels"
    );
    let mapsto = render(Kind::Display, r"a \mapsto b", [20, 20, 20]).unwrap();
    let mapsfrom = render(Kind::Display, r"a \mapsfrom b", [20, 20, 20]).unwrap();
    assert_ne!(mapsto, mapsfrom, "\\mapsfrom must differ from \\mapsto");
}

#[test]
fn katex_fonts_styles_colors_and_spacing() {
    assert_renders(
        "fonts_colors_spacing",
        &[
            r"\mathrm{A}\mathbf{B}\mathit{C}\mathsf{D}\mathtt{E}\mathbb{R}\mathcal{L}\mathfrak{g}\boldsymbol{\alpha}\bm{\beta}",
            r"\text{normal }\textbf{bold }\textit{italic }\textrm{roman}",
            r"\textcolor{red}{a} + {\color{blue} b} + \colorbox{yellow}{c} + \boxed{E=mc^2}",
            r"a\,b\;c\:d\!e\quad f\qquad g + \phantom{xyz} + \displaystyle\frac{1}{2} + \textstyle\frac{1}{2} + \scriptstyle\frac{1}{2}",
        ],
    );
}

#[test]
fn katex_ams_environments() {
    assert_renders(
        "ams_environments",
        &[
            r"\begin{matrix}a & b \\ c & d\end{matrix}",
            r"\begin{pmatrix}1 & 0 \\ 0 & 1\end{pmatrix}",
            r"\begin{bmatrix}a & b \\ c & d\end{bmatrix}",
            r"\begin{Bmatrix}a & b \\ c & d\end{Bmatrix}",
            r"\begin{vmatrix}a & b \\ c & d\end{vmatrix}",
            r"\begin{Vmatrix}a & b \\ c & d\end{Vmatrix}",
            r"\begin{smallmatrix}a & b \\ c & d\end{smallmatrix}",
            r"\begin{cases} x^2 & x \ge 0 \\ -x & x < 0 \end{cases}",
            r"\begin{rcases} a &= b \\ c &= d \end{rcases} \Rightarrow e",
            r"\begin{aligned} a &= b + c \\ &= d + e \end{aligned}",
            r"\begin{align} x + y &= 1 \\ x - y &= 3 \end{align}",
            r"\begin{align*} x + y &= 1 \\ x - y &= 3 \end{align*}",
            r"\begin{alignedat}{2} a &= b &\quad c &= d \\ e &= f &\quad g &= h \end{alignedat}",
            r"\begin{gather} a = b \\ c = d \end{gather}",
            r"\begin{gather*} a = b \\ c = d \end{gather*}",
            r"\begin{gathered} a = b \\ c = d \end{gathered}",
            r"\begin{equation} E = mc^2 \end{equation}",
            r"\begin{equation*} E = mc^2 \end{equation*}",
            r"\begin{equation}\begin{split} a &= b + c \\ &= d \end{split}\end{equation}",
            r"\begin{array}{l|c:r} a & b & c \\ \hline d & e & f \end{array}",
            r"\begin{CD} A @>f>> B \\ @VVgV @VVhV \\ C @>>k> D \end{CD}",
        ],
    );
}

#[test]
fn mhchem_chemistry_and_physical_units() {
    assert_renders(
        "mhchem",
        &[
            r"\ce{H2O}",
            r"\ce{CO2 + C -> 2 CO}",
            r"\ce{SO4^2- + Ba^2+ -> BaSO4 v}",
            r"\ce{A <=>[+H2O][-H2O] B}",
            r"\ce{^{227}_{90}Th+}",
            r"\ce{Fe^{II}Fe^{III}2O4}",
            r"\ce{Zn^2+ <=>[\ce{+ 2OH-}][\ce{+ 2H+}] $\underset{\text{amphoteres Hydroxid}}{\ce{Zn(OH)2 v}}$}",
            r"\pu{123 kJ mol-1}",
            r"\pu{9.81 m/s^2}",
            r"\pu{25 °C}",
        ],
    );
}

#[test]
fn cjk_math_mixing_uses_fallback_metrics_and_renders_distinct_glyphs() {
    let cases = [
        r"\text{总能量 } E = mc^2",
        r"\frac{\text{位移}}{\text{时间}} = \text{速度}",
        r"\begin{cases}\text{正数} & x > 0 \\ \text{零} & x = 0 \\ \text{负数} & x < 0\end{cases}",
        r"\underbrace{a+b+c}_{\text{三项之和}} = S_{\text{总}}",
    ];
    assert_renders("cjk_math", &cases);

    // Verify fallback metrics meaningfully expand CJK advance width vs narrow Latin text.
    let short_zh = render(Kind::Display, r"\text{一}", [0; 3]).unwrap();
    let long_zh = render(Kind::Display, r"\text{一二三四五}", [0; 3]).unwrap();
    assert!(
        long_zh.width() > short_zh.width() * 3,
        "CJK fallback advance width failed: {} vs {}",
        long_zh.width(),
        short_zh.width()
    );

    // Verify Engine reports missing_metrics before registration and clears them after.
    let mut engine = Engine::default();
    let before = engine.render(r"\text{中文}x", Style::Display).unwrap();
    assert!(before.missing_metrics.contains(&('中' as u32)));
    assert!(before.missing_metrics.contains(&('文' as u32)));
    let mut provided = HashMap::new();
    provided.insert(
        '中',
        GlyphMetrics {
            width: 1.0,
            height: 0.85,
            depth: 0.15,
        },
    );
    provided.insert(
        '文',
        GlyphMetrics {
            width: 1.0,
            height: 0.85,
            depth: 0.15,
        },
    );
    engine.set_metrics(provided).unwrap();
    let after = engine.render(r"\text{中文}x", Style::Display).unwrap();
    assert!(after.missing_metrics.is_empty());
}

#[test]
fn pathological_math_nesting_and_limits_are_rejected_safely() {
    let nested_sqrt = format!("{}x", "\\sqrt ".repeat(140));
    let nested_matrix = format!(
        "{}x{}",
        "\\begin{matrix}".repeat(130),
        "\\end{matrix}".repeat(130)
    );
    for bad in [
        nested_sqrt.as_str(),
        nested_matrix.as_str(),
        r"\frac{",
        &"x".repeat(8193),
        &"{}".repeat(257),
    ] {
        assert!(
            render(Kind::Display, bad, [0; 3]).is_none(),
            "must reject: {}",
            &bad[..bad.len().min(48)]
        );
    }
}

#[test]
fn document_level_macros_and_multiline_numbered_equations_render_end_to_end() {
    let dialect = papyrus_config::DialectOptions {
        enable_inline_math: true,
        ..Default::default()
    };
    let md = r#"$$\newcommand{\R}{\mathbb{R}}\newcommand{\norm}[1]{\left\|#1\right\|}\DeclareMathOperator{\argmin}{arg\,min}$$

见公式 $\eqref{eq1}$、$\eqref{row1}$、$\eqref{row2}$ 与 $\ref{g1}$。

$$\begin{equation}
E = mc^2 \label{eq1}
\end{equation}$$

$$\begin{align}
x &\in \R^n \label{row1} \\
\norm{x} &= 1 \notag \\
x^* &= \argmin_x f(x) \label{row2}
\end{align}$$

$$\begin{gather}
u = v \tag{G.1}\label{g1}
\end{gather}$$

$$\renewcommand{\R}{\mathbf{R}}$$

重定义后：$y \in \R$。
"#;
    let html = papyrus_media::export::html_with_options(md, None, &dialect).unwrap();
    // Every resolved formula & reference must render as an embedded PNG image, not raw LaTeX text.
    assert!(
        !html.contains(r"\eqref{eq1}")
            && !html.contains(r"\eqref{row1}")
            && !html.contains(r"\eqref{row2}")
            && !html.contains(r"\ref{g1}"),
        "unresolved equation references leaked into HTML:\n{html}"
    );
    assert!(
        !html.contains(r"\label{eq1}")
            && !html.contains(r"\label{row1}")
            && !html.contains(r"\label{row2}")
            && !html.contains(r"\label{g1}"),
        "raw labels leaked into HTML:\n{html}"
    );
    assert!(
        !html.contains(r"$y \in \R$"),
        "redefined document-level macro failed to render in HTML:\n{html}"
    );
    let img_count = html.matches("data:image/png;base64,").count();
    assert!(
        img_count >= 8,
        "expected >= 8 rendered formula images in HTML, got {img_count}\n{html}"
    );

    let pages = papyrus_media::pdf::layout_page_svgs(md, None, &dialect).unwrap();
    let joined = pages.join("\n");
    assert!(
        !joined.contains(r"\eqref{") && !joined.contains(r"\label{"),
        "raw eqref/label leaked into PDF"
    );
    assert!(
        joined.matches("data:image/png;base64,").count() >= 8,
        "expected >= 8 rendered formula images in PDF"
    );
}
