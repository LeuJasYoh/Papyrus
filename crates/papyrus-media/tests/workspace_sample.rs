use papyrus_media::{
    diagram::layout,
    rich::{self, Kind},
};
use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};

const SAMPLE: &str = include_str!("../../../fixtures/showcase/中文排版综合示范.md");

fn mermaid_blocks(markdown: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut events = Parser::new(markdown);
    while let Some(event) = events.next() {
        let Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) = event else {
            continue;
        };
        if rich::fenced(&info, &Default::default()) != Some(Kind::Mermaid) {
            continue;
        }
        let mut block = String::new();
        for event in events.by_ref() {
            match event {
                Event::Text(text) => block.push_str(&text),
                Event::End(TagEnd::CodeBlock) => break,
                _ => {}
            }
        }
        blocks.push(block);
    }
    blocks
}

#[test]
fn showcase_diagrams_have_nonempty_layouts() {
    let blocks = mermaid_blocks(SAMPLE);
    let expected = [
        "flowchart",
        "sequenceDiagram",
        "flowchart",
        "sequenceDiagram",
        "classDiagram",
        "erDiagram",
        "gantt",
        "mindmap",
        "gitGraph",
        "pie",
        "flowchart",
        "zenuml",
        "stateDiagram-v2",
        "timeline",
        "quadrantChart",
        "xychart-beta",
        "journey",
        "kanban",
        "radar-beta",
        "sankey-beta",
        "treemap-beta",
        "packet-beta",
        "block-beta",
        "requirementDiagram",
        "architecture-beta",
        "C4Context",
    ];
    let mut kinds = Vec::new();
    for block in &blocks {
        if block.starts_with("zenuml") || block.contains("$$") {
            let pixels = rich::render(Kind::Mermaid, block, [25; 3])
                .unwrap_or_else(|| panic!("failed to render:\n{block}"));
            assert!(pixels.pixels().any(|pixel| pixel[3] > 0));
        } else {
            let diagram = layout(block).unwrap_or_else(|| panic!("failed to parse:\n{block}"));
            assert!(!diagram.items.is_empty());
        }
        kinds.push(
            block
                .lines()
                .next()
                .unwrap()
                .split_whitespace()
                .next()
                .unwrap(),
        );
    }
    assert_eq!(kinds, expected);
}
