<div align="center">

<p>
  <img src="assets/brand/svg/lockup-badge-color.svg" alt="Papyrus" width="264">
</p>

<p><strong>为中文长文写作而生的 Windows 原生 Markdown 编辑器</strong></p>

<p>纯 Rust 与 GPUI Direct3D 原生绘制 · 零 WebView · 离线专注 · 无遥测</p>

<p>
  <a href="https://github.com/LeuJasYoh/Papyrus/releases/latest"><strong>下载 Windows x64 版</strong></a>
  &nbsp;·&nbsp;
  <a href="fixtures/showcase/中文排版综合示范.md">综合排版示例</a>
  &nbsp;·&nbsp;
  <a href="docs/architecture.md">架构设计</a>
  &nbsp;·&nbsp;
  <a href="docs/asset_ledger.md">资产台账</a>
  &nbsp;·&nbsp;
  <a href="LICENSE">MIT 许可</a>
</p>

</div>

![Papyrus 原生窗口主视觉：前景为 Vellum 浅色点阵纸面、霞鹜文楷长文排版、多标签与本地文件树工作区；后景为 Vellum 深色横线夜读数理推导窗口](docs/assets/hero-showcase.png)

---

## 在排版好的纸面上直接写作

长文写作首先需要一张安静的纸。Papyrus 摒弃了繁杂的悬浮工具条与分屏割裂感，让你直接在排版后的页面上落笔：

- **原文始终是唯一真值**：平时呈现干净的书页版式；当光标移入公式、链接、脚注或行内格式标记时，仅在当前语法区展开 Markdown 源码供就地修改，离开后即刻恢复纸面排版。随时按 `Ctrl+/` 可切换整篇源代码视图，并保持原光标位置与阅读视口锚点。
- **贴合中文书写习惯**：遵循 UAX #14 与中文避头尾禁则断行；深度适配 Windows 中文输入法（IME），预编辑期间保护焦点与候选坐标，未上屏拼音在自动保存或切换标签时绝不污染正文。
- **克制而周全的原件安全**：支持 UTF-8（含或不含 BOM）、UTF-16 LE/BE 与 GBK 编码识别及 LF/CRLF 行尾保留，提供旧编码只读预览；保存采用同目录临时文件刷盘后原子替换。常规模式下每 2 秒检查未保存修改，后台写出带 BLAKE3 校验的本地恢复草稿；磁盘文件被外部程序改动时，保存前会主动提示冲突。

---

## 纸张、墨色与六套内置主题

不同体裁的文稿与不同时段的光线，需要各自恰当的纸墨性格。Papyrus 内置 **Vellum**、**Papyrus TeX**（浅色 / 浅灰 / 深色 / 炭灰）与 **GitHub** 六套排版主题，并随安装包内置 **霞鹜文楷**（`LXGW WenKai`）与 **JetBrains Mono**（Regular / Italic / Bold，支持代码连字）离线字库，开箱即可获得一致的版面质感。

![Papyrus 四款代表性纸面与主题同稿实拍对比：Vellum 浅色点阵、Vellum 深色横线、Papyrus TeX 浅色学术三线表与 GitHub 浅色技术网格](docs/assets/themes-gallery.png)

- **Vellum 书卷手写主题**：内置明暗双模式（宣绒暖白 `#F8F6F0` 与松烟暗色 `#202626`，深色模式自动同步 Windows 原生深色标题栏），支持按主题单独记忆**纯色、24 px 点阵、横线**三种纸纹（可在外观偏好设置中点击「恢复主题默认」清除覆盖）；搭配手绘感细笔触引用竖线、微幅分割线与半透明跨行荧光笔。
- **Papyrus TeX 与 GitHub 主题**：`Papyrus TeX` 采用衬线字体、居中章标题、书页外框与经典学术**三线表**，提供四档日夜对比度；`GitHub` 采用现代无衬线字体、标题分隔线与细框网格表，适合技术说明与工程文档。
- **快速切换与自定义主题包**：在外观偏好设置中可选择固定主题、跟随系统明暗或分别为浅色/深色指定主题；按下 `Ctrl+P` 并输入 `>` 即可通过键盘即时搜索切换主题与纸纹。程序从可执行文件同级 `themes/<id>/theme.json` 读取内置主题；用户可在外观页打开主题目录放入自定义主题包（目录名须与 JSON 内 `id` 一致，修改后点击「重新扫描」；`--safe-mode` 安全模式仅读取内置主题）。
- **受控的本地字体授权**：用户主题可在 `fontRoles.body.faces` 或 `fontRoles.code.faces` 首项声明 `user.<64 位小写 SHA-256>`（其后须保留已登记回退字体），并将可信的静态 Regular TrueType 原件与 SIL OFL 1.1 许可放入本地数据目录 `fonts/<哈希>/original.ttf` 与 `license.txt`。选中主题后点击「授权本地字体」并核对路径与摘要即可在当前进程生效；取消或校验未通过时自动平稳回退。

---

## 数理推导、原生图表与结构化表达

无需联网加载任何外部渲染脚本，理工推导、架构图表与矢量插图均由纯 Rust 原生管线在本地直接绘制：

![Papyrus 结构化表达实拍：左侧展示文档级数学宏折叠、自动编号对齐方程组、mhchem 可逆化学反应式与内嵌公式表格；右侧展示纯 Rust 纸墨风 Mermaid 流程图、JetBrains Mono 代码语法高亮与正文直写内联 SVG](docs/assets/expressive-typesetting.png)

- **数学与化学公式**：基于纯 Rust RaTeX 引擎与 KaTeX 扩展（含 `\mapsfrom`、`\reflectbox`、`\mathreflectbox`），支持 `$...$`、多行 `$$...$$`、`\(...\)`、`\[...\]` 定界符；支持文档级宏定义（`\newcommand`、`\DeclareMathOperator` 等，预览态自动收纳为静谧提示条，导出不残留源码）、`equation` / `align` 自动编号与 `\eqref` 交叉引用，以及 `\ce{...}` 化学反应式与可逆平衡箭头。
- **22 类原生纸墨风 Mermaid 图表**：自研 `papyrus-diagram` 引擎原生解析并布局流程图（`flowchart` / `graph`）、时序图、状态图、类图、ER 图、甘特图、思维导图、Git 分支图、饼图、时间线、象限图、XY 柱线图、旅程图、看板、雷达图、桑基图、树图、报文位图、块图、需求图、架构图与 C4 等 22 类图表，配色与字号自动贴合当前纸面主题；含 `$$` 公式节点或 `zenuml` 等特殊图型自动路由至离线 Merman 渲染器。
- **矢量插图、复杂表格与双向脚注**：支持在正文中直接书写行内 `<svg>`、独立 `<svg>` 块与 ` ```svg ` 代码围栏；支持 GFM 表格与带 `rowspan` / `colspan` 跨行跨列合并的受控 HTML `<table>`（自动屏蔽 `<script>` 等主动脚本）；支持多语言代码块语法高亮、五类 GFM 提示框（`[!NOTE]` / `[!TIP]` / `[!IMPORTANT]` / `[!WARNING]` / `[!CAUTION]`）、`<details>` 折叠附注、`==高亮==`、上下标，以及脚注引用与定义之间的双向点击往返。

---

## 多窗口标签流转与本地文件夹整理

Papyrus 不绑架你的文件结构——任何普通本地文件夹都是你的写作空间，所有内容始终以标准 `.md` 文件保存在磁盘上。

- **单实例协调与浏览器式标签拖拽**：在同一配置域内，双击关联文件或命令行打开文档默认复用已有窗口标签，并按规范化路径跨窗口自动去重（仅复用空白未修改标签，绝不覆盖未保存草稿）。标签栏支持同窗口自由拖拽排序与边缘自动滚动、按住鼠标直接拖出独立成窗、靠近其他窗口标签栏自然吸附让位与合并（按 `Esc` 可随时取消回滚）；跨窗口迁移完整保留未保存文本、撤销/重做历史、光标选区、滚动锚点、视图缩放与草稿锁。
- **本地双链、标签与流式搜索**：侧栏集成了**文件树、可折叠大纲、全文搜索与知识面板**。支持 `[[双链]]`、`[[文档#标题|别名]]`、`![[内嵌]]`、层级 `#标签` 与 YAML / TOML Frontmatter；实时统计反向链接与断链提醒。在工作区重命名文档时，先预览受影响的双链引用再按事务原子更新。
- **默认同目录便携收纳**：若程序所在目录可写，所有配置（`data/settings.json`）、窗口会话（`data/state/`）、恢复草稿（`data/drafts/`）、远程图片缓存（`data/cache/`）与运行日志（`data/logs/`）均收纳于程序同级 `data/` 下，不向个人文档或注册表散落杂项；安装于只读目录时自动回退至 `%APPDATA%\Papyrus` 与 `%LOCALAPPDATA%\Papyrus`，亦可通过 `PAPYRUS_CONFIG_DIR` 与 `PAPYRUS_DATA_DIR` 指定独立隔离目录。

---

## 冻结快照与多格式离线导出

发起导出的瞬间，Papyrus 会将当前文本快照、主题配色与字库绑定冻结为不可变上下文——即便导出途中继续打字或切换夜间主题，导出产物也不会受到任何干扰，且默认拒绝覆盖已存在的同名无关文件。

![同一篇《纸与墨的秩序》在 Papyrus 原生编辑器、内置离线 HTML 导出与内置原生矢量 PDF 导出中的同源版式对比](docs/assets/export-comparison.png)

| 导出格式 | 引擎依赖 | 版式、字体与富媒体能力 | 适用场景 |
| :--- | :--- | :--- | :--- |
| **HTML（有样式）** | 内置离线 | 完整保留当前主题配色、点阵/横线纸纹（打印自动去纹）、公式、原生图表与代码高亮；可选**轻量单文件**、**完整离线字体单文件**（内嵌文楷）或**离线目录包**（附 `.assets/` 与字体许可），支持附带静态目录侧栏 | 离线归档、网页发布、跨设备原貌分享 |
| **HTML（无样式）** | 内置离线 | 输出纯净语义化 HTML 结构与安全转义文本，不附带主题样式表 | 粘贴至内容管理系统或接入自定义站点模板 |
| **原生矢量 PDF** | 内置离线 | 纯 Rust 直出 PDF 1.4：嵌入子集化 TrueType `CIDFont` 与 `/ToUnicode` 映射，**正文可真实选中、搜索与复制**；优先保留公式与图表原生矢量路径，支持跨页表头、跨行跨列合并表边框、A4 / Letter 纸张、页码、浅色打印及可选纸纹 | 学术提交、高保真打印、正式文档分发 |
| **DOCX（Pandoc）** | 外部 [Pandoc](https://pandoc.org/) | 自动将 Mermaid 图表与富媒体预处理为高清插图，精修 Word 表格边框、列宽、单元格边距与编号公式，在隔离临时目录完成后自动清理（可在偏好设置中指定 `pandoc.exe` 路径） | 出版社审校、办公协作与 Word 二次编辑 |

---

## 轻量与渲染性能实测

全栈纯 Rust + GPUI Direct3D 架构省去了浏览器内核的多进程常驻开销；同时通过「工作区元数据与正文解耦」与「视口优先有界图片缓存」，让大目录与多图长文在长期编辑下依然保持克制的资源占用。

![Papyrus 120 Hz 软件帧工作预算 P95 实测与正式版工作集内存占用图表](docs/assets/performance-budget.svg)

- **面向 120 Hz 的帧工作预算设计**：使用 [`scripts/measure_frame_budget.ps1`](scripts/measure_frame_budget.ps1)（`perf` 配置，真实 GPUI 场景加 Direct3D 渲染回读，脱离屏幕垂直同步等待独立计量单帧 CPU+GPU 工作耗时），对常规滚动、文本编辑、结构化编辑、视图缩放与标签排序五类场景各采样 120 次，两轮实测 P95 均低于 `8.33 ms` 目标线（第二轮落在 **`6.42–7.19 ms`**）。
- **日常刷新节奏与静态功耗**：正式安装版在 60 Hz 显示器上连续滚动实测约 **`57.9 FPS`**（P95 显示间隔 `17.23 ms`）。正常运行时严格跟随显示器刷新节奏，停止输入与滚动后按需静止，空闲时不持续空转渲染。
- **有界的工作集内存**：Windows x64 正式版空白窗口工作集约 **`70.5 MiB`**；在包含大量文件的父目录中直接打开单篇普通文档约 **`72.6 MiB`**（仅浅层扫描同级文件，全文检索按需流式读取，不将整个目录全文常驻内存）；打开包含 51 张图片的初始图文文档约 **`83.8 MiB`**。

> **测量口径与边界说明**：帧工作预算反映软件单帧排版与 GPU 绘制能力达标，不等同于已在 120 Hz 物理显示器上完成满帧呈现验收；第三方系统监控历史采样曾记录日常编辑期间 Papyrus CPU 峰值 `1.3%`、GPU 最高记录值 `2.9%`（因外部进程采样时间窗覆盖不完整，仅供定性参考）。所有性能对比均须在相同构建配置下进行。

---

## 安装、启动与常用快捷键

### 下载与安装

- **系统要求**：Windows 10 / Windows 11 x64（支持 Direct3D 11.1 的显卡或核显）。
- **安装版（推荐）**：前往 [**GitHub Releases**](https://github.com/LeuJasYoh/Papyrus/releases/latest) 下载最新的 `Papyrus-Setup-<版本>-x64.exe`。采用当前用户级安装，无需管理员权限（无 UAC 弹窗），可选关联 `.md` / `.markdown` 专用文档图标、资源管理器右键新建 Markdown 文档，并自动创建常规启动与「安全模式」快捷方式。
- **命令行启动**：
  ```powershell
  papyrus.exe 笔记.md                     # 默认复用已有窗口并在新标签打开（自动跨窗口去重）
  papyrus.exe D:\书稿文件夹               # 作为显式工作区文件夹打开并展开文件树侧栏
  papyrus.exe --new-window 草稿.md        # 强制在独立新窗口中打开
  papyrus.exe --safe-mode                 # 安全模式（仅加载默认设置与内置主题，跳过会话恢复）
  ```

### 高频快捷键速查

所有快捷键均可在 `偏好设置 -> 快捷键`（`Ctrl+,`）中按个人习惯重新绑定或恢复默认：

| 操作 | 默认快捷键 | 操作 | 默认快捷键 |
| :--- | :--- | :--- | :--- |
| 切换源代码 / 即时预览 | `Ctrl+/` | 快速打开文件（输入 `>` 搜主题） | `Ctrl+P` |
| 显示 / 隐藏侧边栏 | `Ctrl+Shift+L` | 侧栏：大纲 / 文章 / 文件树 | `Ctrl+Shift+1` / `2` / `3` |
| 工作区全文搜索 | `Ctrl+Shift+F` | 文档内查找 / 替换 | `Ctrl+F` / `Ctrl+H` |
| 新建标签 / 新建窗口 | `Ctrl+N` / `Ctrl+Shift+N` | 关闭标签 / 恢复刚关闭标签 | `Ctrl+W` / `Ctrl+Shift+T` |
| 放大 / 缩小 / 100% 视图 | `Ctrl+Shift+=` / `-` / `0` | 使用上一次设置快速导出 | `Ctrl+Shift+E` |
| 插入公式块 / 代码块 / 表格 | `Ctrl+Shift+M` / `Ctrl+Shift+K` / `Ctrl+T` | 打开偏好设置 | `Ctrl+,` |

---

## 工程架构与本地构建

Papyrus 全栈由 **15 个无环分层的 Rust crate** 组成：所有核心文本缓冲、增量解析、中文排版、公式图表渲染、全文检索、双链图谱与文件事务均位于**零 GPUI 依赖**的纯逻辑层；UI 与平台集成严格收口在 `papyrus-editor`、`papyrus-app` 与 `papyrus-platform`。

| 模块分层 | 核心 Crate | 职责概述 |
| :--- | :--- | :--- |
| **文本与语法核心** | `papyrus-core`、`papyrus-markdown`、`papyrus-config` | Rope / 大文件 Piece Table 双态缓冲、位置映射与撤销栈、`pulldown-cmark` 增量解析投影、强类型设置与恢复草稿 |
| **排版、图表与导出** | `papyrus-typeset`、`papyrus-diagram`、`papyrus-media`、`papyrus-theme` | UAX #14 中文禁则断行、22 类纯 Rust Mermaid 布局、RaTeX 公式与 `\ce` 化学式、SVG 光栅化、v1 主题校验、离线 HTML / 原生矢量 PDF / Pandoc 导出 |
| **文件系统与知识索引** | `papyrus-vfs`、`papyrus-platform`、`papyrus-links`、`papyrus-search`、`papyrus-workspace` | 编码探测与原子替换、Win32 单实例 IPC / 剪贴板 / 拼写检查 / 回收站、双链与重命名改链规划、流式全文搜索与多窗口共享文件夹索引 |
| **原生界面与桌面壳** | `papyrus-commands`、`papyrus-editor`、`papyrus-app` | 双语命令与快捷键目录、自定义 GPUI 变高视口编辑表面与中文 IME 保护、连续浏览器式标签拖拽、侧栏、导出弹层与偏好设置 |

完整的 crate 依赖拓扑图（由门禁脚本与 `Cargo.toml` 自动强制对齐）及本地数据契约见 [**架构设计**](docs/architecture.md)；自有品牌标识、随包 OFL 字体与展示图片的 SHA-256 清单及许可归属见 [**资产台账**](docs/asset_ledger.md)。

### 开发环境与启动

在 Windows 10/11 x64 上准备 **MSVC Build Tools**、支持 **Rust 2024 Edition** 的稳定版工具链以及 **PowerShell 7+**。

在仓库根目录暂存运行时字体与主题资产并启动开发版：

```powershell
pwsh -NoProfile -File scripts/stage_assets.ps1 -Destination target/debug
cargo run --locked -p papyrus-app
```

可打开 [`fixtures/showcase/中文排版综合示范.md`](fixtures/showcase/中文排版综合示范.md) 检查排版与导出；若需验证跨文件双链跳转、反向链接与重命名改链预览，可运行以下命令生成临时演示工作区并在应用中打开其输出目录：

```powershell
cargo run --locked -p papyrus-media --example workspace
```

### 质量门禁与性能采样

当前工作区包含 **1054 项自动化测试**。每次提交前须在仓库根目录完整通过以下七项工程门禁：

```powershell
cargo fmt --all -- --check
cargo check --workspace --locked
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
pwsh -NoProfile -File scripts/check_assets.ps1
pwsh -NoProfile -File scripts/check_docs.ps1
pwsh -NoProfile -File scripts/test_quality_gates.ps1
```

- **性能采样**：使用 [`scripts/measure_m7.ps1`](scripts/measure_m7.ps1)（默认采用 `perf` 配置）采集启动、滚动与内存指标；使用 [`scripts/measure_frame_budget.ps1`](scripts/measure_frame_budget.ps1) 执行 120 Hz 软件帧工作预算回归测试。
- **正式打包**：仅在制作正式发行版时通过 [`scripts/package_release.ps1`](scripts/package_release.ps1) 构建硬化版二进制与 Inno Setup 安装包（fat LTO、单代码生成单元、静态 CRT、调试符号剥离、本机路径前缀重映射与严格白名单暂存），版本号唯一取自根目录 `Cargo.toml` 的 `[workspace.package].version`。

### 待办与后续验证（TODO）

- [ ] 排查关闭窗口后异步焦点回调偶发的 `window not found` 日志。
- [ ] 在原生窗口实测中断保存场景，复核磁盘原件、未保存标签、临时副本及跨文件改名回滚后的索引一致性。
- [ ] 持续复测超大型工作区搜索与编辑、超长文档长时间运行稳定性，以及跨不同 DPI 显示器切换时的中文输入体验。

---

## 许可与合规

Papyrus 自研源代码、原创主题包与品牌图形采用 [**MIT 许可**](LICENSE) 开源（使用 Papyrus 品牌名称与徽标时不应暗示获得官方背书，详见 [`assets/brand/NOTICE.txt`](assets/brand/NOTICE.txt)）。随应用分发的霞鹜文楷、JetBrains Mono 与 KaTeX 数学字体均遵循各自的 **SIL Open Font License 1.1**，完整版权与许可声明见 [**资产台账**](docs/asset_ledger.md) 及发行包内的 `THIRD_PARTY_NOTICES.txt`。
