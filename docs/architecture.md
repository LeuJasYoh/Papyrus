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

### M7.4 渲染语义

预览与内置导出复用 `papyrus-markdown` 的方言选项、相邻字面文本合并及数学事件适配。`equations.rs` 按文档收集简单显示公式的标签，替换派生的数学排版输入，保留源范围。窗口切片没有全局编号上下文，跳过解析标签。显示公式的编辑和依赖跨块标签的引用编辑走完整解析。其他可局部重解析的段落继续复用旧块。

`papyrus-media` 对图表只接受受限的主题头。带数学的节点使用 Merman 原生静态 SVG 路径。HTML 与 PDF 最终都只嵌入位图。PDF 分页在标题后预读至多一份独立媒体，测量和落页复用同一份数据。

### M7 维护边界

- 编辑器的 `parsing.rs` 决定同步、后台或视口解析，`papyrus-markdown::incremental::prepare_preview` 负责普通文档的重解析、完整回退与投影。新快照的原文在同一任务内共享，完成后释放。取消信号直接传播。局部重解析仍会读取旧原文并验证结构。投影按块复用，仍需遍历整个块序列。
- `ime.rs` 负责预编辑与 UTF-16 映射，`input.rs` 绑定键鼠事件，`paint.rs` 消费布局结果。表格布局归入 `layout/table.rs`。原文事务与字节位置映射由 `papyrus-core` 的 `transaction.rs` 定义。
- 应用层的 `file_ops.rs` 和 `save.rs` 分管装载与保存，`workspace_ui/tabs.rs` 管理标签，`workspace_ui/watcher.rs` 处理外部修改，`workspace_ui/tree.rs` 合并扫描请求。文件树只在后台枚举，切换目录或展开状态后丢弃过期结果。
- Windows 目录名称变化通知由 `papyrus-platform` 封装。文件页可见时，每 850 毫秒检查信号，安静目录约每 30 秒核对一次，通知不可用时回退到周期扫描。当前文档的磁盘状态检查和保存前冲突校验独立执行。大纲按需生成，只复用同版本、完整且语法兼容的解析结果。

### M7.3 缓存与失效条件

1. 投影以 `Arc<ProjectedBlock>` 保存。旧快照身份、方言指纹及投影版本一致时，按块序号和距末尾的块数寻找候选。块类型、原文字节、相对事件范围及事件内容都必须一致。位置不变时共享旧块，位置变化时复制并平移全局 UTF-8 范围，显示坐标保持块内相对值。引用目标等全局语义变化会使比较失败，回到正常投影。
2. 文字缓存只保存字形和换行范围。每个编辑器最多 128 个槽，哈希只用于定位，命中时比较全文本、样式运行、字号、有效宽度、缩放比例和换行模式。超过 1024 字节、16 个样式运行或 4 个折行片段时不保留结果。IME 预编辑和带内联公式盒的行绕过缓存。命中测试、选区、原文边界及坐标始终按当前布局计算。
3. 表格可在同序号、列数相同且解析块 ID 延续或投影块共享时带入自然列宽和最小列宽。实际分配仍使用当前可用宽度。字体、字号、缩放、DPI 和主题变化会使测量结果失效。
4. `pictures/pool.rs` 以弱引用登记图片和图表，后台任务对同一资源共用一次初始化。路径相同的本地文件还需匹配文件身份、长度和修改时间等元数据。新请求发现文件变化时建立新一代，最后一个使用者释放后清理登记。GPU 图集由各窗口单独管理。
5. 活动编辑器位图预算保持 128 MiB，后台标签降至 32 MiB。进程按去重后的位图缓存字节采用 192 MiB 软预算，达到 144 MiB 暂停推测性预取，超额时优先淘汰当前缓存内的离屏位图。可见图像优先。该预算不覆盖解码临时缓冲、矢量场景、GPU 副本和进程其他分配。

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
