# 日常写作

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
