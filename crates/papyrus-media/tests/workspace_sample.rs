use papyrus_media::{
    diagram::layout,
    rich::{self, Kind},
};
use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};

const SAMPLE: &str = include_str!("../../../assets/fixtures/workspace.md");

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
fn workspace_diagrams_have_nonempty_layouts() {
    let blocks = mermaid_blocks(SAMPLE);
    let expected = [
        "flowchart",
        "sequenceDiagram",
        "classDiagram",
        "erDiagram",
        "gantt",
        "mindmap",
        "gitGraph",
        "pie",
    ];
    let mut kinds = Vec::new();
    for block in &blocks {
        let diagram = layout(block).unwrap_or_else(|| panic!("failed to parse:\n{block}"));
        assert!(!diagram.items.is_empty());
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
