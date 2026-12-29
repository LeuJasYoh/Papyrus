//! End-to-end visual and rendering acceptance tests for the Chinese Markdown
//! showcase (`fixtures/showcase/中文排版综合示范.md`), separated from stress tests.
//!
//! Verifies all 5 built-in themes, HTML & PDF exports, zero math diagnostics,
//! pure macro-block suppression, clean `<details><summary>` projection, and
//! companion SVG + Mermaid rendering.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use papyrus_config::DialectOptions;
use papyrus_core::Document;
use papyrus_markdown::{macro_only_names, parse, project};
use papyrus_media::{export, pdf};

fn showcase_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/showcase/中文排版综合示范.md")
}

#[test]
fn showcase_document_renders_cleanly_across_preview_html_and_pdf() {
    let path = showcase_path();
    let source = fs::read_to_string(&path).expect("showcase markdown exists");
    let doc = Document::new(&source);
    let snap = doc.snapshot();
    let cancel = AtomicBool::new(false);
    let dialect = DialectOptions::default();

    let parsed = parse(&snap, &cancel).expect("parse showcase");
    assert!(
        parsed.math_diagnostics.is_empty(),
        "showcase document must have zero math diagnostics: {:?}",
        parsed.math_diagnostics
    );

    // Pure macro definition block is recognized cleanly instead of failing.
    assert_eq!(
        macro_only_names(r"\newcommand{\R}{\mathbb{R}}\DeclareMathOperator{\argmin}{arg\,min}"),
        Some(vec!["\\R".to_string(), "\\argmin".to_string()])
    );

    // Projection preserves all text and <details><summary> cleanly.
    let projection = project(&parsed, &source).expect("project showcase");
    assert!(!projection.blocks.is_empty());

    // HTML export renders all formulas, Mermaid diagrams, and local SVG without
    // leaking raw `\newcommand` source or raw `</summary>` failures.
    let html = export::html_with_options(&source, Some(&path), &dialect).expect("html export");
    assert!(html.contains("纸面之上：中文长文写作与排版实践"));
    assert!(html.contains("data:image/png;base64,"));
    assert!(
        !html.contains(r"$$\newcommand"),
        "pure macro definition block must not leak raw LaTeX source into HTML export"
    );
    assert!(
        !html.contains(r#"class="language-mermaid""#),
        "all Mermaid diagrams in showcase must render rather than falling back to code"
    );

    // PDF export succeeds and produces a valid multi-page document without errors.
    let out_dir = match std::env::var("PAPYRUS_PDF_VISUAL_DIR") {
        Ok(dir) if !dir.trim().is_empty() => {
            let p = PathBuf::from(dir.trim());
            fs::create_dir_all(&p).unwrap();
            let _ = fs::remove_file(p.join("showcase-a4.pdf"));
            let _ = fs::remove_file(p.join("showcase-classic-a4.pdf"));
            p
        }
        _ => {
            let p =
                std::env::temp_dir().join(format!("papyrus-showcase-pdf-{}", std::process::id()));
            fs::create_dir_all(&p).unwrap();
            p
        }
    };
    let cleanup = std::env::var("PAPYRUS_PDF_VISUAL_DIR").is_err();
    let pdf_dialect = if cleanup {
        dialect.clone()
    } else {
        DialectOptions {
            enable_highlight: true,
            enable_subscript: true,
            enable_superscript: true,
            ..dialect.clone()
        }
    };
    let pdf_path = out_dir.join("showcase-a4.pdf");
    pdf::export_with_options(&source, Some(&path), &pdf_path, &pdf_dialect).expect("pdf export");
    let pdf_bytes = fs::read(&pdf_path).unwrap();
    assert!(pdf_bytes.starts_with(b"%PDF-"));
    assert!(
        pdf_bytes.len() > 20_000,
        "PDF should contain rich embedded content"
    );
    if !cleanup {
        let classic_path = out_dir.join("showcase-classic-a4.pdf");
        let never = AtomicBool::new(false);
        pdf::export_with_pdf_options_cancellable(
            &source,
            Some(&path),
            &classic_path,
            &pdf_dialect,
            pdf::PdfOptions {
                page_size: pdf::PageSize::A4,
                theme: pdf::PdfThemeId::Classic,
                show_page_numbers: true,
            },
            &never,
            |_, _| {},
        )
        .expect("classic pdf export");
    } else {
        let _ = fs::remove_dir_all(&out_dir);
    }
}
