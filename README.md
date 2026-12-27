# Papyrus

Windows 优先、以中文写作为重点的原生 Markdown 编辑器（Rust + GPUI，零 WebView，原文唯一真值，MIT 许可）。

## 核心特性

- **即时预览与源码双模式**：同一份 Markdown 原文上即时切换所见即所得预览与源码模式，光标进入语法区时就地展开编辑，离开后恢复排版。
- **原生富媒体与排版**：纯 Rust 中文断行、三线表与普通表格、LaTeX 行内/块级数学公式及悬浮预览卡、Mermaid 图表、SVG 与远程/本地图片二级缓存。
- **可靠的数据与文件安全**：Rope / 磁盘 Piece Table 双态内核、编码自动探测与行尾保留、同目录原子安全替换、自动保存与草稿恢复、外部修改冲突检测与回收站删除。
- **现代桌面体验**：多标签与独立多窗口、文件树与大纲侧栏、文档内查找替换、快速打开、7 类原生偏好设置、离散缩放与 5 套内置主题（`GitHub` 与 4 套带纸面边框的 `Papyrus TeX` 亮/暗预设）。
- **多格式导出**：内置 HTML / 无样式 HTML / PDF 导出，可调用本机 Pandoc 导出 DOCX。各格式的支持范围见[渲染兼容表](docs/compatibility.md)。

## 目录结构

- `crates/`：Papyrus Rust 工作区（12 个 crate）
  - `papyrus-core`：Rope / 磁盘 Piece Table 双态文本内核、UTF-8/UTF-16 坐标、事务、位置映射与撤销重做
  - `papyrus-platform`：Windows 原生文件身份校验、Win32 `CF_HTML` 剪贴板桥接、WinHTTP 远程图片池化抓取、回收站删除与系统拼写检查
  - `papyrus-vfs`：编码探测、行尾保留与同目录原子安全保存
  - `papyrus-config`：强类型 `AppSettings`、版本迁移、`SettingsReducer` 与统一 `DialectOptions`
  - `papyrus-commands`：强类型 `CommandId`、多语言 `MsgKey`、菜单元数据、快捷键归一化与浮层管理
  - `papyrus-theme`：零 GPUI 依赖的语义主题模型、5 套内置预设与离散缩放计算
  - `papyrus-markdown`：基于 `pulldown-cmark` 的全量/局部增量解析、视图投影、方言扩展与表格模型
  - `papyrus-typeset`：纯 Rust 中文断行、表格列宽分配与数学公式盒模型
  - `papyrus-media`：Mermaid 图表、SVG 光栅化、图片解码缓存及 HTML/PDF/Pandoc 导出
  - `papyrus-workspace`：工作区文件树、实时目录监听、大纲提取、快速打开与全文搜索
  - `papyrus-editor`：GPUI 自定义编辑视图、变高布局、平滑滚动、中文 IME 与就地格式化
  - `papyrus-app`：原生桌面应用入口、7 组顶栏菜单、动态右键菜单、多标签、多窗口与偏好设置面板
- `assets/brand/`：Papyrus 自有原创品牌图标与标识资产（MIT，清单见 [docs/asset_ledger.md](docs/asset_ledger.md)）
- `docs/`：架构设计、路线图与资产台账
- `scripts/`：仓库资产与合规校验脚本

## 构建与验证

环境要求：Windows 10/11 x86_64、Rust 2024 edition 工具链、MSVC Build Tools。

```powershell
cargo fmt --all -- --check
cargo check --workspace --locked
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
pwsh -NoProfile -File scripts/check_assets.ps1
pwsh -NoProfile -File scripts/check_docs.ps1
cargo run --locked -p papyrus-app
```

## 测试样本

在临时目录生成可直接打开的 Markdown 文件，命令会输出文件路径。前者包含多个文档、本地 SVG 和图表，后者用于检查长表格、代码块和大量段落的滚动表现。

```powershell
cargo run --locked -p papyrus-media --example workspace
cargo run --locked -p papyrus-media --example scroll_stress
```

日常回归使用 `cargo test --workspace --locked`。大文件、性能和原生窗口测试按需运行，详见[性能测量](docs/performance.md)。

## TODO · M7.4 渲染完备性

- [x] 建立首批 100 组嵌套行内投影检查，修复 PDF 紧凑项与脚注正文缺失。
- [ ] 扩充 CommonMark 和 GFM 组合，逐页核对复杂表格、长列表与脚注。
- [ ] 对照 KaTeX 验证数学命令、AMS 环境、mhchem 化学公式和中文混排。
- [ ] 扩展带标签公式的编号与引用，补齐多行环境、文档级宏和错误定位。
- [ ] 在首批 23 类 Mermaid 样本基础上验证复杂布局、主题和多图种节点公式。
- [ ] 为即时预览、HTML 和 PDF 建立视觉回归测试，覆盖中文输入法与多种 DPI。

详见[发展路线图](docs/roadmap.md)。当前支持范围见[渲染兼容表](docs/compatibility.md)。

## 文档导航

- [架构设计](docs/architecture.md)
- [路线图与后续规划](docs/roadmap.md)
- [非 Cargo 资产台账](docs/asset_ledger.md)
- [渲染兼容表与回归检查](docs/compatibility.md)
