//! Generate a workspace with local images, equations and diagrams.
use std::io;

const SAMPLE: &str = include_str!("../../../assets/fixtures/workspace.md");

fn main() -> io::Result<()> {
    let root = std::env::temp_dir().join(format!("papyrus-workspace-{}", std::process::id()));
    std::fs::create_dir(&root)?;
    std::fs::create_dir(root.join("笔记"))?;
    std::fs::write(
        root.join("笔记/第二篇.md"),
        "# 第二篇\n\n独立标签页。\n\n跨行\n搜索。",
    )?;
    std::fs::write(
        root.join("图.svg"),
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="240" height="100"><defs><linearGradient id="a"><stop stop-color="#365d79"/><stop offset="1" stop-color="#a9c4ae"/></linearGradient></defs><rect width="240" height="100" rx="8" fill="url(#a)"/><path fill="none" stroke="#fff" stroke-width="3" d="M20 70 Q70 10 120 52 T220 25"/></svg>"##,
    )?;
    let path = root.join("第一篇.md");
    std::fs::write(&path, SAMPLE)?;
    println!("{}", path.display());
    Ok(())
}
