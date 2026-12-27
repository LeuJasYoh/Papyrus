# 即时预览与导出兼容表

2026-12-27 · Windows · Rust + GPUI

分项证据见 [Markdown 与 GFM](markdown-compatibility.md)、[数学排版](math-compatibility.md) 和 [Mermaid](mermaid-compatibility.md)。测试区分解析、原文映射、图像生成、最终导出和原生交互。

| 语法 | 即时预览 | 内置 HTML 与 PDF |
| --- | --- | --- |
| 行内 `$…$`、`\(…\)` | mathglyph，按“内联公式”开关控制 | 正文中按行内图像放置 |
| 独立 `$$…$$`、`\[…\]` | 独立公式块，关闭行内公式不影响块级公式 | 静态公式图像 |
| `math` 围栏、GitLab 行内反引号 | GitLab 选项开启时识别 | 共用分隔符处理 |
| `mermaid` 围栏 | Merman 后台布局，等待或失败时尝试旧版内置渲染器 | 静态图像，失败时保留文本 |
| 表格、标题、列表与引用内的复杂嵌套 | 仅部分支持，块媒体以顶层为主 | PDF 标题和表格可能保留公式文本 |

公式以 RaTeX 0.1.16 为基础。样例覆盖颜色、字重、算子上下限和数组列对齐。简单显示公式可用尾部标签自动编号，引用限独立数学表达式。多行环境及跨公式宏仍有限制。预览保留自研排版作为回退。公式过长或过于复杂时，导出可能保留文本。

图表以 Merman 0.14.0 为基础。样例覆盖 RL、BT、子图、状态图、时序循环和条件分支。静态预览不执行脚本或点击回调。仅接受限定形式的主题配置。其他初始化指令、前置配置或超过资源限制的图表可能回退。首次布局完成时尺寸可能改变。导出只嵌入生成的 PNG，不插入用户提供的活动 SVG。

两种 HTML 导出共用当前方言配置与嵌入预算。PDF 使用独立分页与图片预算。Pandoc 为外部转换器，不复用内置图像管线。语法识别不等于版面完全相同。

## 回归检查

- `cargo test -p papyrus-editor --locked stable_layout` 覆盖中文拼写、取消、上屏、单元格、后续图片命中位置及后台解析等待。
- `cargo test -p papyrus-markdown --locked math_input` 检查原文跨度和代码隔离。
- `cargo test -p papyrus-media --locked rich::tests` 检查公式和图表绘制。`export::tests` 覆盖 HTML 与方言选项，`pdf::tests` 覆盖 PDF 分页、标题和媒体导出。
- `cargo test -p papyrus-media --locked --test workspace_sample` 从工作区样本中提取 Mermaid 围栏，验证八类图表的布局。
- `cargo test -p papyrus-app --locked --lib ime_preedit` 检查预编辑与上屏。原生窗口测试还检查菜单打开和关闭期间的焦点、预编辑取消后的原文与修改状态。
- 真机复测时在图片下方输入拼音，取消后再次输入并选字。固定缩放且未换行时，已加载图片、分隔线和正文应保持原位。再测文首插入、撤销重做、窗口失焦和跨行替换。

[架构](architecture.md) · [路线图](roadmap.md)
