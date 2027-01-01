# Papyrus 架构设计

Papyrus 是一款 Windows 优先、以中文写作为重点的原生 Markdown 编辑器，全栈采用 Rust + GPUI，零 WebView，离线运行（不内置 AI 协作或遥测）。

## 一、核心原则

1. **原文即唯一真值**：结构化编辑均通过纯 Rust 事务落回原文，再由增量解析投影驱动视图更新。
2. **数据安全优先**：大文件按需索引、编码与行尾无损往返、同目录临时文件原子替换、未保存关闭三键保护与外部变更冲突检测。常规模式每两秒检查未保存文档，后台原子写入带 BLAKE3 校验的本地明文草稿。启动和偏好设置均可恢复为独立未保存副本。
3. **零 WebView 原生管线**：文字整形、中文断行、数学公式、Mermaid 图表与 SVG 光栅化均以原生 Rust 实现，经 GPUI Direct3D 管线呈现。
4. **严格分层解耦**：所有核心逻辑置于零 GPUI 依赖的纯 Rust crate 中，UI 与平台集成收口在 `papyrus-editor`、`papyrus-app` 与 `papyrus-platform`。

## 二、模块分层与依赖方向

工作区包含 15 个无环分层 crate（依赖边由 `scripts/check_docs.ps1` 与 `Cargo.toml` 强制对齐）：

```mermaid
flowchart TD
    App[papyrus-app] --> Editor[papyrus-editor]
    App --> Workspace[papyrus-workspace]
    App --> VFS[papyrus-vfs]
    App --> Core[papyrus-core]
    App --> Media[papyrus-media]
    App --> Config[papyrus-config]
    App --> Commands[papyrus-commands]
    App --> Theme[papyrus-theme]
    App --> Platform[papyrus-platform]
    Workspace --> MD[papyrus-markdown]
    Workspace --> Core
    Workspace --> Links[papyrus-links]
    Workspace --> Search[papyrus-search]
    VFS --> Platform
    VFS --> Core
    Editor --> Core
    Editor --> Typeset[papyrus-typeset]
    Editor --> MD
    Editor --> Media
    Editor --> Theme
    Editor --> Config
    Editor --> Platform
    Config --> Platform
    Media --> Diagram[papyrus-diagram]
    Media --> MD
    Media --> Typeset
    Media --> Config
    MD --> Core
    MD --> Config
    Commands --> Config
```

### 纯逻辑层（零 GPUI 依赖）

- `papyrus-core`：Rope（常规文件）与磁盘 Piece Table（大文件）双态缓冲、UTF-8/UTF-16 坐标、字素簇边界、事务 `PositionMap`、撤销重做与保存点。
- `papyrus-platform`：Windows 文件身份校验、原子写入、系统区域探测、Win32 `CF_HTML` 剪贴板、WinHTTP 远程图片抓取、目录变化监听、同配置隔离域单实例 Named Pipe 协调、多窗口拖拽坐标/捕获/Z 序命中、回收站删除、D3D11 预检与系统拼写检查（FFI 与 COM 资源均由 RAII 守卫管理）。
- `papyrus-vfs`：编码探测、行尾（LF/CRLF）保留、大文件边界与原子替换保存。
- `papyrus-config`：强类型 `AppSettings`、版本迁移、`SettingsReducer` 与统一 `DialectOptions`。
- `papyrus-commands`：强类型 `CommandId`、双语 i18n `MsgKey`、菜单元数据、快捷键归一化与浮层栈管理。
- `papyrus-theme`：与 UI 框架解耦的语义排版主题、磁盘主题包的严格 v1 校验、模式解析、只读布局与绘制快照与离散缩放 `ViewZoom`。
- `papyrus-markdown`：基于 `pulldown-cmark` 的全量与增量解析、视图投影（含静态 HTML 表格跨行跨列与 SVG 原文保真）、表格模型、公式宏/编号与方言扩展。
- `papyrus-typeset`：UAX #14 + 禁则中文断行、表格列宽分配、代码高亮与数学公式回退盒模型。
- `papyrus-diagram`：纯 Rust 原生 22 类 Mermaid 解析、自适应布局、平台无关 `Scene` / `HitRegion` 与 SVG 生成。
- `papyrus-links`：内存态双链图谱（`[[双链]]`、`![[内嵌]]`、反链、层级 `#标签`、Frontmatter、断链/孤立笔记与重命名改链规划）。
- `papyrus-search`：零重依赖增量全文检索与快速打开模糊索引。
- `papyrus-media`：双轨 Mermaid 渲染（Papyrus 纸墨视觉语言；常规 22 类优先 `papyrus-diagram`，含 `$$` 公式图与未支持图型路由至 Merman）、RaTeX 安全公式管线（含 `\mapsfrom`/`\reflectbox`/`\mathreflectbox` 扩展）、独立与行内 SVG 光栅化、图片解码、代码语法高亮导出及 HTML / 原生矢量 PDF（TrueType 子集 CIDFont 与 `/ToUnicode` 可选可搜文字、技术与书卷打印主题、合并网格表）/ Pandoc 导出（含 DOCX 列宽与排版精修、LaTeX 配套资源与 XeLaTeX/Tectonic 可编译预处理及隔离临时资源清理）。
- `papyrus-workspace`：目录枚举、文档大纲、文档内查找替换与元数据轻量常驻 + 流式按需全文检索的 `FolderIndex`（整合 `papyrus-links` 与 `papyrus-search`）。

### UI 与桌面应用层（GPUI `=0.3.14`）

- `papyrus-editor`：自定义 GPUI 编辑表面、变高视口布局、同步/后台/视口解析、中文 IME 预编辑与焦点保护、原生公式与图表绘制、视口优先有界图片缓存与结构化编辑计划。
- `papyrus-app`：原生桌面壳、顶栏与动态右键菜单、跨窗口共享工作区注册表、默认窗口复用与去重路由、原生连续浏览器式标签页拖拽与无损跨窗口会话迁移、文件树与大纲侧栏、查找替换、快速打开与原生偏好设置面板。

## 三、存储与配置契约

默认采用**同目录便携收纳**，全部配置、状态、草稿、缓存与日志存放在程序同目录的 `data/` 下，不污染用户文档目录与系统目录：

- `<exe_dir>\data\settings.json`：偏好设置、快捷键与主题（原子替换 + `.bak` 轮换）
- `<exe_dir>\data\state\`：会话与窗口状态
- `<exe_dir>\data\drafts\`：未保存草稿与校验元数据
- `<exe_dir>\data\cache\`：远程图片磁盘缓存
- `<exe_dir>\data\logs\`：滚动运行日志
- `<exe_dir>\documents\`：新建文档默认保存与导出目录

程序目录不可写时自动回退至 `%APPDATA%\Papyrus\`、`%LOCALAPPDATA%\Papyrus\` 与 `%USERPROFILE%\Documents\Papyrus\`，支持通过 `PAPYRUS_CONFIG_DIR` / `PAPYRUS_DATA_DIR` 重定向。
