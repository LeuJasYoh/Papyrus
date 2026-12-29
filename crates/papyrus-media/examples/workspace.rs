//! Generate a workspace with local images, equations and diagrams.
use std::{fs, io};

const SAMPLE: &str = include_str!("../../../fixtures/showcase/中文排版综合示范.md");

fn main() -> io::Result<()> {
    let root = std::env::temp_dir().join(format!("papyrus-workspace-{}", std::process::id()));
    fs::create_dir(&root)?;
    fs::create_dir(root.join("笔记"))?;
    fs::write(
        root.join("笔记/第二篇.md"),
        "# 第二篇\n\n独立标签页。\n\n跨行\n搜索。",
    )?;
    fs::write(
        root.join("关联笔记.md"),
        r#"---
title: 关联笔记：本地工作区与双链约定
tags: [写作/工作流, 工程/索引]
aliases: [工作区约定]
---

# 关联笔记

## 本地工作区约定

参见 [[中文排版综合示范]] 与 [[./中文排版综合示范#二、数学公式与文档级宏|查看公式与宏示范]]。
"#,
    )?;
    fs::write(
        root.join("排版管线示意.svg"),
        include_bytes!("../../../fixtures/showcase/排版管线示意.svg"),
    )?;
    let path = root.join("中文排版综合示范.md");
    let article = format!("{SAMPLE}\n参见 [[关联笔记]] 和 [[关联笔记#本地工作区约定]]。\n");
    fs::write(&path, article)?;
    println!("{}", path.display());
    Ok(())
}
