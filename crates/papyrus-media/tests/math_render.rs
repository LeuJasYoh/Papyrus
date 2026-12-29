// SPDX-License-Identifier: MIT
//! Exercise the actual RaTeX -> SVG -> RGBA path used by both exporters.
use image::RgbaImage;
use papyrus_media::rich::{Kind, render};

fn pixels(kind: Kind, source: &str) -> RgbaImage {
    let image = render(kind, source, [0; 3]).unwrap_or_else(|| panic!("{source}"));
    assert!(image.pixels().any(|p| p[3] > 128), "{source}");
    image
}

fn display(source: &str) -> RgbaImage {
    pixels(Kind::Display, source)
}

#[test]
fn math_scale_matches_exporters() {
    for kind in [Kind::Inline, Kind::Display] {
        let square = pixels(kind, r"\rule{1em}{1em}");
        // 48 pixels of ink and 3 pixels of padding on each side.
        assert_eq!(square.dimensions(), (54, 54));
        assert_eq!(square.pixels().filter(|p| p[3] > 128).count(), 48 * 48);
    }
}

#[test]
fn display_style_and_multiline_geometry() {
    for s in [r"\sum_{i=1}^n i", r"\frac{1}{2}"] {
        assert!(
            display(s).height() > pixels(Kind::Inline, s).height(),
            "{s}"
        );
    }
    let row = display("a=b");
    for s in [
        r"\begin{aligned}a&=b\\c&=d\end{aligned}",
        r"\begin{align}a&=b\\c&=d\end{align}",
        r"\begin{gather}a=b\\c=d\end{gather}",
        r"\begin{cases}x&x>0\\0&x=0\end{cases}",
        r"\begin{matrix}a&b\\c&d\end{matrix}",
        r"\begin{CD}A @>f>> B\\ @VVV @VVV\\ C @>>g> D\end{CD}",
    ] {
        let image = display(s);
        assert!(image.height() > 2 * row.height(), "{s}");
        for half in 0..2 {
            let mut rows = image
                .rows()
                .skip(half * image.height() as usize / 2)
                .take(image.height() as usize / 2);
            assert!(rows.any(|mut r| r.any(|p| p[3] > 128)), "{s}");
        }
    }
    assert!(display(r"\begin{equation}a=b\end{equation}").width() > row.width());
    assert!(display(r"x\tag{3}").width() > display("x").width());
}

#[test]
fn macro_is_local_and_expansion_matches_literal_pixels() {
    assert_eq!(display(r"\newcommand{\sq}[1]{#1^2}\sq{x}"), display("x^2"));
    assert!(render(Kind::Display, r"\sq{x}", [0; 3]).is_none());
}

#[test]
fn notation_changes_leave_distinct_ink() {
    for (a, b) in [
        (r"\ce{H2O}", r"\ce{H2S}"),
        (r"\pu{1.5 kg}", r"\pu{1.5 mg}"),
        (r"\text{中文}x", r"\text{数学}x"),
        (r"\sqrt{x}", r"\sqrt[3]{x}"),
        (r"\vec{\alpha}", r"\hat{\alpha}"),
        (r"\left(\frac ab\right)", r"(\frac ab)"),
    ] {
        assert!(display(a) != display(b), "{a}");
    }
}

#[test]
fn long_shallow_formulas_render_in_preview_and_export() {
    use papyrus_media::math::{Style, diagnose_syntax, layout};
    let row = [r"\frac{\mathrm{a}}{\mathrm{b}}"; 12].join("&");
    let matrix = format!(
        r"\begin{{matrix}}{}\end{{matrix}}",
        vec![row; 48].join(r"\\")
    );
    assert!(matrix.len() > 16_384);
    for source in [matrix, "{x}".repeat(300)] {
        assert!(diagnose_syntax(&source).is_none());
        let scene = layout(&source, Style::Display, &Default::default()).unwrap();
        assert!(!scene.items.is_empty());
        display(&source);
    }
}

#[test]
fn oversized_unicode_source_reports_a_sliceable_range() {
    use papyrus_media::math::{MAX_SOURCE_BYTES, diagnose_syntax};
    let source = "汉".repeat(MAX_SOURCE_BYTES / 3 + 1);
    let diagnostic = diagnose_syntax(&source).unwrap();
    assert_eq!(&source[diagnostic.range.unwrap()], "汉");
    assert!(render(Kind::Display, &source, [0; 3]).is_none());
}

#[test]
fn complex_matrices_nested_fractions_delimiters_and_macros_export_cleanly() {
    use papyrus_media::export::html;
    // Deep continued fraction (12 nested \cfrac levels) + multi-layer delimiters
    let mut cfrac = "x".to_owned();
    for k in (1..=12).rev() {
        cfrac = format!(r"\cfrac{{1}}{{{k} + {cfrac}}}");
    }
    let nested_delims = r"\left[\left(\left\{\sum_{k=1}^{n}\left|\frac{a_k}{b_k}\right|^2\right\}^{\frac{1}{2}}\right)\right]";
    let commented =
        "\\begin{aligned}\na &= b + c % { comment brace\n\\\\ d &= e + f\n\\end{aligned}";
    for expr in [&cfrac, nested_delims, commented] {
        display(expr);
    }

    // Document-scoped \gdef and labeled matrix with \eqref in HTML export
    let doc = concat!(
        "$$\n\\gdef\\R{\\mathbb{R}}\n$$\n\n",
        "$$\nM = \\begin{pmatrix} 1 & 0 \\\\ 0 & 1 \\end{pmatrix} \\in \\R^{2 \\times 2} \\label{eq:id}\n$$\n\n",
        "见公式 $\\eqref{eq:id}$ 与 $\\R^n$。\n",
    );
    let out = html(doc, None).expect("html export");
    assert!(
        out.contains("data:image/png;base64,"),
        "expected rasterized math in HTML export"
    );
    assert!(
        !out.contains(r"\gdef"),
        "macro-only block must not leak into HTML export"
    );
    assert!(
        !out.contains(r"\eqref{eq:id}"),
        "equation reference must resolve in HTML export"
    );
}

#[test]
fn unresolved_references_errors_and_limits_signal_text_fallback() {
    for s in [
        r"x\label{a}",
        r"\eqref{a}",
        r"\ref{a}",
        r"\frac{",
        &"x".repeat(8193),
        &"{}".repeat(257),
    ] {
        assert!(render(Kind::Display, s, [0; 3]).is_none(), "{s}");
    }
}
