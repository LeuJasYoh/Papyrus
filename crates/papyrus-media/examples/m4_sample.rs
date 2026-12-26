//! Disposable examples for workspace and native rich media verification.
use std::io;

const SAMPLE: &str = r#"# 日常写作

搜索文字，使用不同的标签页。

## 数学

行内公式 $x^2+y^2=z^2$。

$$\frac{a_1+b^2}{\sqrt{x}}$$

$$\begin{pmatrix} a & b \\ c & d \end{pmatrix}$$

## 流程图

```mermaid
flowchart TD
    A[开始] --> B[编辑]
    B --> C[保存]
```

## 时序图

```mermaid
sequenceDiagram
    participant A as 编辑器
    participant B as 磁盘
    A->>B: 保存
    B-->>A: 完成
```

## 类图

```mermaid
classDiagram
    class Document {
        +String text
        +save()
    }
    class Editor
    Document <|-- Editor : 继承
```

## 实体关系图

```mermaid
erDiagram
    CUSTOMER {
        string name PK
        string email
    }
    ORDER {
        int id PK
        string customer_id FK
    }
    CUSTOMER ||--o{ ORDER : 下单
```

## 甘特图

```mermaid
gantt
    title 开发计划
    dateFormat YYYY-MM-DD
    section 阶段
    需求 :done, a1, 2026-12-01, 7d
    实现 :active, a2, after a1, 14d
    发布 :milestone, a3, after a2, 1d
```

## 思维导图

```mermaid
mindmap
  root((Papyrus))
    编辑
      源码
      预览
    媒体
      公式
      图表
```

## 提交图

```mermaid
gitGraph
    commit
    branch develop
    checkout develop
    commit id: "功能"
    checkout main
    merge develop
```

## 饼图

```mermaid
pie showData title 时间分配
    "写作" : 45
    "编码" : 30
    "阅读" : 25
```

## SVG

![渐变曲线](图.svg)

## 表格

| 内容 | 状态 |
| --- | --- |
| 中文页面 | 可编辑 |

结束。
"#;

fn main() -> io::Result<()> {
    let root = std::env::temp_dir().join(format!("papyrus-m4-{}", std::process::id()));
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

#[cfg(test)]
mod tests {
    use super::SAMPLE;
    use papyrus_media::diagram::layout;

    fn mermaid_blocks(markdown: &str) -> Vec<String> {
        let mut blocks = Vec::new();
        let mut current: Option<Vec<&str>> = None;
        for line in markdown.lines() {
            if line.trim() == "```mermaid" && current.is_none() {
                current = Some(Vec::new());
            } else if line.trim() == "```" && current.is_some() {
                blocks.push(current.take().unwrap().join("\n"));
            } else if let Some(lines) = current.as_mut() {
                lines.push(line);
            }
        }
        blocks
    }

    #[test]
    fn sample_contains_all_eight_supported_mermaid_kinds() {
        let blocks = mermaid_blocks(SAMPLE);
        assert_eq!(blocks.len(), 8, "expected eight mermaid examples");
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
}
