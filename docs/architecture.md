# Papyrus 架构设计

Papyrus 是一款 Windows 优先、以中文写作为重点的原生 Markdown 编辑器。用户在同一份 Markdown 原文上即时切换即时预览与源码模式，光标进入语法区时就地编辑，离开后恢复排版。全栈采用 Rust + GPUI，零 WebView，所有自研代码以 MIT 许可发布。

## 一、核心原则

1. **原文即唯一真值**：所有结构化编辑（格式化、表格、列表续写、替换）均经纯 Rust 编辑计划器生成原子文本事务落回原文，再由增量解析投影驱动视图更新。
2. **数据安全优先**：大文件按需索引、编码与行尾无损往返、同目录临时文件原子替换、未保存关闭三键保护、自动保存与草稿恢复、外部文件变更冲突检测。
3. **零 WebView 原生管线**：文字整形、中文断行、数学公式盒模型、Mermaid 图表与 SVG 光栅化均以原生 Rust 实现，经 GPUI Direct3D 渲染管线输出。
4. **核心逻辑与 UI 解耦**：配置、命令、主题、解析、排版、媒体与工作区逻辑均置于零 GPUI 依赖的纯 Rust crate 中，便于单元测试与跨端演进。

## 二、模块分层与依赖方向

工作区包含 12 个无环分层 crate：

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
    Media --> MD
    Media --> Config
    MD --> Core
    MD --> Config
    Commands --> Config
```

### 纯逻辑层（零 GPUI 依赖）

- `papyrus-core`：Rope（小中文件）与磁盘 Piece Table（大文件）双态文本缓冲、UTF-8/UTF-16 坐标转换、字素簇边界、事务 `PositionMap`、撤销重做与保存点。
- `papyrus-platform`：Windows 文件身份校验、Win32 `CF_HTML` + `CF_UNICODETEXT` 原子剪贴板桥接、WinHTTP HTTP/2 远程图片抓取、回收站删除（`IFileOperation`）与原生 `ISpellChecker` 拼写检查。
- `papyrus-vfs`：字符集探测、行尾（LF/CRLF）保留、大文件安全边界与原子替换保存。
- `papyrus-config`：强类型 `AppSettings`、版本迁移、`SettingsReducer` 字段联动与统一 `DialectOptions`。
- `papyrus-commands`：强类型 `CommandId`、语义化 i18n `MsgKey`、菜单元数据、Windows `Shift` 组合键归一化与浮层栈管理。
- `papyrus-theme`：与 UI 框架解耦的 `Color`、`DocumentTheme` 语义排版骨架、5 套内置预设（`GitHub` 与 4 套 `Papyrus TeX` 亮/暗预设，含可选纸面外框）及离散缩放 `ViewZoom`（57%–298%）。
- `papyrus-markdown`：基于 `pulldown-cmark` 的全量与局部增量解析、视图投影、表格结构模型、GFM Alerts、脚注、高亮、上下标、数学块与内联 HTML 白名单净化。
- `papyrus-typeset`：UAX #14 + 禁则中文断行、表格列宽分配、LaTeX 数学公式盒模型（上下标、分数、根号、矩阵、大型算子与符号）。
- `papyrus-media`：Merman 静态图表渲染与内置子集回退（含 gitGraph）、RaTeX 导出、SVG 光栅化、二级图片缓存、HTML/PDF 导出与 Pandoc 集成。
- `papyrus-workspace`：文件树、`ReadDirectoryChangesW` 目录监听、文档大纲、快速打开模糊匹配与全文搜索。

### UI 与桌面应用层（GPUI `=0.3.14`）

- `papyrus-editor`：自定义 GPUI 编辑表面、变高视口布局与 overscan 预渲染、像素级平滑滚动、同步与后台解析、IME 局部布局、mathglyph 公式绘制、行级延迟提交与就地数学悬浮预览卡、中文 IME 预编辑与焦点保护、`EditPlan` 结构化编辑。
- `papyrus-app`：原生桌面壳、7 组顶栏菜单、动态上下文菜单、多标签栏、独立多窗口与单实例 IPC、两页签侧栏（文件树/列表 + 大纲）、查找替换抽屉、快速打开浮层、7 类原生偏好设置面板与状态栏缩放浮层。

## 三、编辑与渲染

- 预编辑保存在编辑器中。布局复用未与预编辑或待解析变更相交的完整块。后续块通过字节偏移映射还原图片、表格、公式和光标的显示位置。预编辑涉及单个单元格时保留表格布局。跨格或跨块的编辑可局部显示源码。
- 普通内存文档不超过 256 KiB 时同步解析，更大时由后台任务解析。磁盘大文件或达到 32 MiB 的文档单独使用视口窗口。后台结果通过任务标识、文档版本与内容身份校验后提交。编辑命令仍要求当前版本。
- 编辑器使用 mathglyph 的 GPUI 绘制接口，内置盒模型作为回退。Merman 在图片任务队列后台运行，生成的位图与图片共用缓存。导出使用 RaTeX 和 Merman 生成静态图像，禁用 SVG 外部图片加载。详见[兼容表](compatibility.md)。

## 四、存储与配置契约

默认采用**同目录便携收纳**，所有配置、状态与缓存均整洁地存放在程序同目录的 `data/` 下，不在系统目录遗留多余文件：

- `<exe_dir>\data\settings.json`：偏好设置、自定义快捷键、主题与默认缩放；写入采用原子替换并轮换 `.bak`，损坏文件自动重命名备份后回退默认。
- `<exe_dir>\data\state\`：会话与窗口状态
- `<exe_dir>\data\drafts\`：未保存草稿与元数据
- `<exe_dir>\data\cache\`：远程图片磁盘缓存
- `<exe_dir>\data\logs\`：本地滚动运行日志
- `<exe_dir>\data\updates\`：更新下载暂存
- `<exe_dir>\documents\`：新建文档的默认保存与导出目录

仅当程序所在目录不可写（例如被放入只读系统目录）时，才自动回退到 `%APPDATA%\Papyrus\`、`%LOCALAPPDATA%\Papyrus\` 与 `%USERPROFILE%\Documents\Papyrus\`；测试与高级场景也支持通过 `PAPYRUS_CONFIG_DIR` / `PAPYRUS_DATA_DIR` 环境变量重定向目录。
