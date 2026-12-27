# Mermaid 静态渲染基线

2026-12-27 · Windows · M7.4 首轮

对照 [Mermaid 13 语法目录](https://mermaid.js.org/intro/)、[数学标签](https://mermaid.js.org/config/math.html)、[配置优先级](https://mermaid.js.org/config/configuration.html)和[主题](https://mermaid.js.org/config/theming.html)。锁定 [Merman 0.14.0](https://docs.rs/merman/0.14.0/merman/)，本轮没有升级引擎。Merman 声明的图种覆盖范围不能直接当成 Papyrus 验收结果。

## 可复测的范围

运行 `cargo test --locked -p papyrus-media --test mermaid`。样本在 [mermaid.rs](../crates/papyrus-media/tests/mermaid.rs)。要逐张检查位图，可将环境变量 `PAPYRUS_MERMAID_SNAPSHOTS` 指向已有的空目录再执行测试。默认不写文件。

下表每种图各有一个主样本，共 23 种。检查从图表正文到 RGBA 位图的完整路径，包括 Merman 解析与布局、SVG 生成、resvg 栅格化、尺寸上限与可见像素下限。八类工作区样本的 `workspace_sample` 单独验证内置回退布局。二者都未验证 Windows 窗口滚动、光标或导出分页。

| 图种 | 本轮样本覆盖 | 尚需验证 |
| --- | --- | --- |
| Flowchart、Sequence | 中文子图、带文字的连线、条件节点、参与者别名、循环 | 多层嵌套、密集连线、中文长标题 |
| Class、State、ER | 继承和方法、开始与结束状态、基数关系 | 泛型、复合状态、属性列表 |
| Gantt、Pie、Mindmap、GitGraph | 任务依赖、比例、三级树、分支合并 | 长日期轴、密集图例、深树、多分支 |
| Timeline、Journey、XY、Quadrant、Sankey | 时间点、分工与评分、柱图、坐标、流量 | 长标签、负值、循环与极值 |
| Block、Architecture、Kanban、Radar、Treemap | 列布局、服务连接、两栏、三轴、面积层级 | 图标、复杂分组、多系列 |
| C4、Requirement、ZenUML、Packet | 上下文关系、需求属性、方法调用、字段范围 | 跨层边界、需求追踪、嵌套调用、跨行位域 |

## 位图抽查

在 Windows 上，23 类主样本均通过尺寸与像素检查。另目视检查了中文子图、时序图、ZenUML、架构图、看板以及深色流程图。子图内的「输入」「合法」及连线文字「读取」可见。架构图中服务器与数据库使用不同图标。深色流程图可以读到两个节点的中文标签。抽查没有覆盖全部图种的边界裁剪和连线交叠。

## 节点公式

原配置对 `A["$$x^2$$"]` 返回缺少 Math 能力。单独打开数学功能后，Auto 又请求 ParitySvg。现在含 `$$` 的图表使用 NativeCompact、经典外观、SVG 文字与线性连线。普通图表继续由 Auto 选择路径。启用 `math-mhchem` 复用锁文件已有的 RaTeX 0.1.16、roxmltree 和 skrifa。新增依赖边对应的 crate 均提供 MIT 许可。未启用浏览器或 HTML 标签渲染。

测试比较分式与斜线表达式的节点高度。目视检查流程图节点中的 x²、上下分式和 H₂O，分别可见上标、分数线和下标。公式标签在其他图种、带样式节点、混合段落和超长输入中的表现待逐项验证。

## 配置和限制

只接受首行开始的如下四行配置，或单行旧式 `%%{init: {'theme': 'dark'}}%%`。配置值限定为 `default`、`dark`、`forest`、`neutral`、`base`。实现按白名单重建配置。多字段、额外指令、未知主题、安全策略和自定义 CSS 都会使此路径返回失败。

```text
---
config:
  theme: dark
---
```

输入最多 64 KiB、1,024 行、512 处 `->`。含公式时另限 128 处 `$$` 与 256 个左花括号。这些是快速筛查，无法精确计量图的复杂度。生成 SVG 最多 4 MiB，栅格化上限 4,096 × 3,072，外部图片解析关闭。此路径只交付像素，不执行脚本及点击回调。原生预览按文档主题明暗分别缓存位图。深色页面默认采用 dark，显式主题优先。两种 HTML 与 PDF 采用独立的浅色纸面默认值。首次异步布局的高度变化、不同 DPI、跨页输出和发行体积仍需实测。

[返回渲染兼容表](compatibility.md)
