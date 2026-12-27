# 数学公式兼容性与复测

2026-12-27 · Windows · 首轮抽样

[KaTeX 支持表](https://katex.org/docs/support_table.html)用于选择命令与环境。[MathJax 编号说明](https://docs.mathjax.org/en/latest/input/tex/eqnumbers.html)用于定义跨公式引用、前向引用和动态更新的目标。KaTeX 支持表将 `\eqref` 列为不支持。

## 管线与测量

锁文件中的 mathglyph 0.1.0 和导出共用 [RaTeX](https://github.com/erweixin/RaTeX) 0.1.16 的解析与布局。mathglyph 按原文和行内/块级模式缓存布局，预览使用 GPUI 绘制，失败后可尝试自研盒模型。HTML 和 PDF 经 RaTeX SVG、usvg 和 resvg 生成静态图像。数学字体许可见[资产台账](asset_ledger.md)。

RaTeX 将 SVG 的宽高写作 pt，usvg 默认每英寸 96 像素。原先设为 48 的字号实际生成 64 px/em，导致导出公式偏大。现只对数学图像乘以 72/96，目标为 48 px/em。超出图像预算仍会缩小。修正不改变编辑器中的原文或布局缓存。

## 导出前的图像检查

运行 `cargo test --locked -p papyrus-media --test math_render`。样本和断言见 [math_render.rs](../crates/papyrus-media/tests/math_render.rs)。另用 `cargo test --locked -p papyrus-media --lib rich::tests` 检查颜色、字重、数组列对齐和算子上下限。

| 范围 | 当前证据 | 尚待验证 |
| --- | --- | --- |
| 分数、大型算子、根式、重音、自动定界符 | 行内与块级高度对比、变体像素差异 | 基线、极长公式、不同缩放下的细线 |
| matrix、aligned、align、gather、cases、CD | 双行高度和上下两半的非透明像素。白底抽查可见分段括号、CD 箭头与标签 | 任意行列的对齐精度、跨页 |
| equation、align、gather、手动 tag | 白底抽查可见编号。各次独立渲染均从 1 起，手动 tag 紧邻公式 | 全文连续编号、编号靠右排版 |
| 单式 newcommand | 宏展开与显式平方像素相同，下一式未继承 | 文档级宏与撤销后的依赖失效 |
| ce、pu、中文 text | 白底抽查可辨水分子的下标、千克单位和中文。此机使用 Noto Sans SC | 复杂反应式、缺字场景、不同系统字体 |
| label、ref、eqref | 单公式引擎拒绝未解析引用，文档层支持下述子集 | 文档范围的目标解析、跳转、重复标签诊断 |
| 残缺分式、超长输入、过多花括号 | 触发回退信号 | 精确的原文错误范围与交互提示 |

这些抽查只覆盖静态图像生成环节。尚需在编辑器、两种 HTML 和最终 PDF 中独立检查版式、光标、颜色与回退。原文字节范围与代码隔离另见 `cargo test -p papyrus-markdown --locked math_input`。

自研回退盒模型也拒绝排版尚未解析的标签和引用，避免隐藏标签或将标签名显示成编号。普通 `\tag{A}` 绘制为 (A)，`\tag*{A}` 绘制为 A。用 `cargo test --locked -p papyrus-typeset --lib tags_preserve_star` 检查这条路径。

## 文档级依赖

普通文档先按顺序收集显示公式末尾的标签，再替换数学事件的排版内容。原文和字节范围不变。下例中的前向引用显示为 (1)，手动编号引用显示为 A.1。

~~~markdown
见 $\eqref{energy}$ 和 $\ref{manual}$。

$$E=mc^2\label{energy}$$

$$a=b\tag{A.1}\label{manual}$$
~~~

仅带标签、未指定编号的简单显示公式计入自动序列。键限 128 字节的字母、数字、冒号、点、短横线和下划线。手动标签采用相同字符限制。普通数学表达式中可混用多个引用。任一引用缺失或重复时保留整个表达式。未定义、重复键和局部视口保留未解析输入。暂未支持普通正文中的引用命令、完整 TeX 校验、跳转、多行环境的标签、跨公式宏和手动编号冲突诊断。

修改显示公式沿用完整解析，重建编号。改动含引用的段落且文档有标签时也重新解析全文。其他普通段落沿用局部重解析。导出仅在出现标签标记时增加收集遍历。运行 `cargo test --locked -p papyrus-markdown equations` 检查前向引用、插入和删除后的编号、重复标签、代码隔离和局部视口。
