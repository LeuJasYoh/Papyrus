# Papyrus

Papyrus 是一款用于中文写作的 Windows Markdown 编辑器。你可以直接在排版后的页面上写作，把光标移入公式或链接就能编辑源码。也可以切换到源码模式，查看整篇文档的 Markdown。

- **排版**　支持中文断行、表格、数学公式、Mermaid 图表、图片、SVG 和部分静态 HTML。
- **管理**　用文件树、大纲和全文搜索查找内容，用双向链接和标签整理笔记。
- **保存**　支持自动保存和草稿恢复。磁盘文件被其他程序修改后，保存前会提示冲突。
- **导出**　内置 HTML 和 PDF 导出。导出 DOCX 需要 [Pandoc](https://pandoc.org/)，可在偏好设置中指定 `pandoc.exe` 路径。

[下载 Windows x64 版](https://github.com/LeuJasYoh/Papyrus/releases/latest) · [综合示例](fixtures/showcase/中文排版综合示范.md) · [MIT 许可](LICENSE)

## 开发架构

Papyrus 使用 Rust 和 GPUI 绘制原生界面，不依赖 WebView。编辑、排版和内置导出可离线使用，应用不收集遥测数据。

Markdown 原文是编辑和保存的依据。解析器记录每个元素在原文中的位置，编辑器据此显示排版结果，并将修改写回对应的源码范围。

| 模块 | 职责 |
| --- | --- |
| `papyrus-core`、`papyrus-markdown` | 文本缓冲、撤销与重做、Markdown 解析和源码位置映射 |
| `papyrus-typeset`、`papyrus-diagram`、`papyrus-media` | 中文排版、RaTeX 公式、Mermaid、图片和导出 |
| `papyrus-vfs`、`papyrus-platform`、`papyrus-workspace` | 文件读写、Windows 集成、目录监听和索引 |
| `papyrus-editor`、`papyrus-app` | 编辑交互、窗口、菜单和偏好设置 |

完整的模块依赖图和数据目录见[架构设计](docs/architecture.md)。字体、图标等资源的来源与许可见[资产台账](docs/asset_ledger.md)。

## 构建与验证

在 Windows 10/11 x64 上安装 MSVC Build Tools、支持 Rust 2024 Edition 的工具链和 PowerShell 7 或更高版本。

在仓库根目录启动开发版。

```powershell
pwsh -NoProfile -File scripts/stage_assets.ps1 -Destination target/debug
cargo run --locked -p papyrus-app
```

打开[综合示例](fixtures/showcase/中文排版综合示范.md)检查排版和导出。要验证跨文件跳转、反链和重命名，可运行 `cargo run --locked -p papyrus-media --example workspace`，打开命令输出的临时工作区。

提交前在同一目录运行以下检查。

```powershell
cargo fmt --all -- --check
cargo check --workspace --locked
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
pwsh -NoProfile -File scripts/check_assets.ps1
pwsh -NoProfile -File scripts/check_docs.ps1
pwsh -NoProfile -File scripts/test_quality_gates.ps1
```

性能采样使用 [measure_m7.ps1](scripts/measure_m7.ps1)，默认采用 `perf` 配置。正式发行使用 [package_release.ps1](scripts/package_release.ps1)，版本号取自根目录 `Cargo.toml` 的 `[workspace.package].version`。

可用 `pwsh -NoProfile -File scripts/measure_frame_budget.ps1` 进行独立于屏幕刷新等待的 120 Hz 帧工作预算测试：使用真实 GPUI 场景及 Direct3D 渲染回读，常规滚动、编辑、结构编辑、缩放和标签排序各采样 120 次，P95 目标为 8.33 ms。该指标不等同于显示器实际呈现帧率；正式版仍跟随显示刷新节奏，空闲按需重绘。

## 文档主题

外观偏好中的「主题」支持选择 Vellum、跟随界面或单独指定浅色和深色。纸张可按主题记忆纯色、点阵、横线，点击「恢复主题默认」清除该项覆盖。Vellum 主题（v1）已可用，内置霞鹜文楷与 JetBrains Mono（Regular/Italic/Bold），支持点阵/横线纸纹、引用与分割线细笔触、跨行荧光笔，以及脚注参考与定义双向点击跳转和离线 HTML/PDF 导出。快捷打开中输入 `>` 可以搜索主题操作。

程序从可执行文件同级 `themes/<id>/theme.json` 读取内置主题。用户主题可在外观页打开主题目录后添加，目录名与 JSON 的 `id` 须一致，修改后点击「重新扫描」。安全模式只读内置主题。安装目录缺失全部有效内置包时，请用安装包修复，开发版可在仓库根执行 `pwsh -NoProfile -File scripts/stage_assets.ps1 -Destination target/debug`。

用户主题可在 `fontRoles.body.faces` 或 `fontRoles.code.faces` 首项填写 `user.<64 位小写 SHA-256>`，后面必须保留已登记的回退字体。将可信的静态 Regular TrueType 原件与 SIL OFL 1.1 许可放在本地数据目录 `fonts/<哈希>/original.ttf` 和 `license.txt`。选中该主题后点击“授权本地字体”，核对提示中的目录和摘要。授权仅在当前进程生效，取消或校验失败时继续使用回退字体。

## TODO

- [x] **优先专项：降低文档加载、预览与长期编辑的内存占用。**
  - 建立空白页、普通 Markdown、综合富媒体文档、多标签及反复打开/关闭的实际工作集、私有内存和峰值基线；定位字体回退、图片/SVG/Mermaid、公式、布局与 GPU 资源的占用。
  - 优先优化隐式工作区：单文件打开不应自动将父目录递归扫描到的所有文件全文常驻内存；区分普通文件浏览、显式工作区与按需全文搜索，控制全局字节预算及跨窗口重复索引，同时保留双链、快速打开与未保存缓冲检索正确性。
  - 按实测热点消除重复字体/资源与无界缓存，建立按字节计量、可回收的缓存预算；验证内存稳定性、释放行为，确保排版、缩放清晰度、编辑响应和导出保真不退化。
- [x] **优先专项：默认窗口复用、单实例协调与原生浏览器式标签页交互。**
  - 建立同用户、同安装/配置隔离域的 Windows 本地单实例协调机制（兼容便携版、安全模式、`PAPYRUS_CONFIG_DIR`/`PAPYRUS_DATA_DIR` 与显式新窗口），双击关联或命令行打开默认复用已有窗口标签并按规范化路径跨窗口去重，仅安全复用空且未修改标签。
  - 构建独立可维护的原生标签拖拽状态机：支持同窗口自由排序与边缘自动滚动、一次按住鼠标连续拖出分离并自由定位、跨窗口靠近自然吸附让位与脱离、单标签窗口移动合并及合并后自动关闭、Esc/异常无损取消回滚。
  - 实现安全的跨窗口编辑会话迁移（完整保留未保存文本、版本、撤销/重做、光标选区、滚动锚点、缩放、文件身份/编码/行尾、草稿锁、保存冲突检测与工作区脏覆盖层），并修正标签栏“+”按钮居中对齐与多主题/多缩放视觉一致性。
- [x] 补齐 KaTeX 的 `\mapsfrom`、`\mathreflectbox` 和 `\reflectbox`，验证编辑器与导出结果。
- [x] 让 Pandoc 导出的 DOCX 显示 Mermaid 图表。
- [x] 在 PDF 中保留 HTML 表格的跨行、跨列边框。
- [x] **优先完善 Mermaid 流程图的布局语义与视觉效果（覆盖 GitHub、Papyrus TeX、Vellum 等主题）。**
  - [x] 修正普通 `flowchart`/`graph` 的自动树形卡片化：简单链式及树状流程图默认保留独立节点、有向连线和箭头，遵循声明的布局方向；仅显式 `mindmap` 等相应语法采用树形布局。
  - [x] 改善受影响图表的形状（含圆柱体与子例程内边距）、箭头尖端回退裁剪、紧凑自然宽度与间距，保留用户显式样式及命中交互，并通过典型线性、分支、合流、环路、子图、长中文、公式节点的原生窗口与 SVG/HTML/PDF 真实产物回归验收。
  - [x] M4b：统一 `papyrus-diagram` 与 `merman` 两条管线的 `RenderStyle` 主题配色、图表字体角色测量（含 Merman OpenType 宿主测量接入与启动期文楷字体发布门控）与三层缓存（含回退 `Circle`/`Cross` 标记与虚线修复；`zenuml` 固定单色色板在深色纸面使用独立底衬并输出诊断）。
  - [x] M5a：建立冻结导出契约（`ExportPresentation`、`ExportContext`、`FrozenFontBundle`、历史 `technical` 预设迁移、严格字库回退校验）与 SVG/Mermaid/公式离屏上下文复用（`rasterize_with_context`、`preview_with_context`、`deliver_standalone_svg` 真实矢量树字形路径化、冻结公式字体测量与键控缓存）。
  - [x] M5b：完善离线 HTML 导出（消费冻结主题快照生成安全 CSS 变量、受控字体别名、`@font-face`、点阵/横线纸纹与打印去纹；支持离线目录、轻量单文件与显式勾选的完整单文件三种交付，接入本次导出选项弹层、原子暂存回滚、中文/空格路径搬迁与离线浏览器真实验收）。
  - [x] M5c：完成原生矢量 PDF 导出（消费冻结主题快照与 96px→72pt 排版换算，支持 Vellum 默认浅色无纹打印、显式深色全页铺底、共享 `/PatBg` 点阵/横线纸纹表单对象与受控半透明荧光笔 `/ExtGState`；绑定随包 OFL 字体资产与 `fsType`/授权审计，复用 `subsetter`/`GlyphRemapper`/CID 子集化与 `/ToUnicode`/`/ActualText` 映射，优先使用 RaTeX/`papyrus-diagram` 原生矢量路径并完成全矩阵 PDF 字体对象检查与 PyMuPDF/`pypdf` 双提取器真实验收）。
  - [x] M6：完成 Vellum v1 全矩阵跨端验收（F00–F02、T01–T03、E01–E03、R01、X01–X03），补齐并实测原生脚注双向点击返回、导出选项弹层端到端交互、跨事件高亮与 PDF 折行 Bidi 基方向修复，以及 120 帧纸纹/笔触 CPU 开销实测。
- [ ] 排查关闭窗口后异步焦点回调偶发的 `window not found`。

### 后续验收与低优先级改进

- [x] 在偏好设置的「通用」中选择记住窗口位置和大小，或重置为默认大小并居中。
- [x] 新增手写字主题，提供具有手写风格的中文与西文字体、纸张与墨色配色，兼顾阅读舒适性及离线字体回退（Vellum v1 已可用）。
- [ ] 在原生窗口中断保存，核对磁盘原件、未保存标签、临时副本和跨文件改名回滚后的索引。
- [x] 在 Pandoc 导出期间强制终止进程，核对目标文件和临时文件清理情况。
- [ ] 复测大型工作区搜索与编辑、长文档持续运行，以及跨不同 DPI 显示器的中文输入。
