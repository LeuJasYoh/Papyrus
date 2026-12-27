# Papyrus

Windows 优先、以中文写作为重点的原生 Markdown 编辑器——纯 Rust + GPUI、零 WebView、原文唯一真值、离线纯净（MIT 许可）。

## 核心特性

- **即时预览与源码双模式**：同一份原文即时切换，光标进入语法区就地展开编辑，离开后恢复排版。
- **原生富媒体排版**：纯 Rust 中文断行、表格与三线表、LaTeX 数学公式（GPUI 原生绘制 + RaTeX 安全防护）、23 类 Mermaid 图表（原生 22 类引擎 + 含公式图双轨支持）、SVG 与本地/远程图片缓存。
- **数据与文件安全**：Rope / 磁盘 Piece Table 双态内核、编码与行尾（LF/CRLF）无损往返、同目录原子替换保存、草稿恢复与外部变更冲突检测。
- **原生桌面与多格式导出**：多标签、独立多窗口、文件树与大纲、查找替换、快速打开、双链/全文索引内核、5 套内置主题，以及内置 HTML / PDF 与 Pandoc 导出。

## 构建与验证

环境要求：Windows 10/11 x86_64、Rust 2024 edition 工具链、MSVC Build Tools、PowerShell 7+。

```powershell
cargo fmt --all -- --check
cargo check --workspace --locked
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
pwsh -NoProfile -File scripts/check_assets.ps1
pwsh -NoProfile -File scripts/check_docs.ps1
pwsh -NoProfile -File scripts/test_quality_gates.ps1
cargo run --locked -p papyrus-app
```

按需性能与原生窗口采样见 [scripts/measure_m7.ps1](scripts/measure_m7.ps1)。

## TODO · M7.4 渲染完备性

- [x] 建立首批 100 组嵌套行内投影检查，修复 PDF 紧凑项与脚注正文缺失。
- [x] 扩充 CommonMark 和 GFM 组合，逐页核对复杂表格、长列表与脚注（补齐 PDF 行内 `==高亮==`、标题/表格单元格行内公式渲染与列表项跨页防孤立标记，通过 `commonmark_gfm_parity` 跨输出回归）。
- [x] 对照 KaTeX 验证数学命令、AMS 环境、mhchem 化学公式和中文混排（接入 Windows 真实字体 `FallbackGlyphMetrics` 与嵌套深度预检，通过 `katex_compatibility` 全矩阵验证）。
- [x] 扩展带标签公式的编号与引用，补齐多行环境、文档级宏和错误定位（支持 `equation`/`align`/`gather`/`eqnarray`/`multline`、`\notag`/`\tag`、文档级 `\newcommand`/`\renewcommand`/`\providecommand`/`\DeclareMathOperator`/`\def` 增量失效及源码范围诊断 `MathDiagnostic` / `diagnose_syntax`）。
- [x] 在首批 23 类 Mermaid 样本基础上验证复杂布局、主题和多图种节点公式（22 类原生 `papyrus-diagram` + `merman` 双轨互补、5 套主题预设视觉区分，并实现纯矢量 RaTeX SVG 内嵌使多图种 `$$` 节点公式支持明暗主题，通过 `mermaid_complex` 验证）。
- [x] 优化 250 KiB 富文本同步重解析耗时并补充 Release 原生窗口采样（通过富文本块级增量窗口、零拷贝 `Rope` 块读取与 `diff_with_str`、`Arc` 共享块体 `O(1)` 偏移平移与 `O(1)` 宏/标签脏标记，将 Release 250 KiB 富文本降至 P50 `2.15 ms` / P95 `3.81 ms`、1 MiB 富文本降至 P50 `10.05 ms` / P95 `11.57 ms`；同步完成 Release 原生窗口 60 Hz 帧回调 `p50=16.71 ms / p95=17.30 ms`、输入延迟 `p50=2 µs / p95=6 µs` 及 20 轮多标签切换内存门禁）。
- [x] 补齐实时预览公式层的中文/非 KaTeX 缺字度量（接入 `papyrus-media::math::Engine` 与 GPUI/Windows 真实 `FallbackGlyphMetrics`，实现实时预览、HTML 与 PDF 三端一致的公式排版几何与显式颜色）。
- [x] 将 `MathDiagnostic` / `diagnose_syntax` 错误定位与 `papyrus-diagram::HitRegion` 节点回跳源码接入编辑器 UI（含红线标注、浮动诊断卡点击跳错、状态栏提示与 Mermaid 节点点击直达对应源码行）。
- [ ] 为即时预览、HTML 和 PDF 建立视觉回归测试，覆盖中文输入法与多种 DPI（已完成三端公式/图表几何一致性与 100%/125%/150%/200% 多 DPI 确定性光栅化回归 `visual_dpi_regression`，以及 Release 原生窗口 5 套主题 × 4 档缩放、IME 预编辑/上屏/取消与候选窗锚点矩形校验；**剩余缺口**：实体 Windows 中文输入法候选窗在多物理系统 DPI 切换下的像素级人工截图对照，以及数小时级长时多标签运行内存压测）。
- [ ] （后续规划）将已并入 `papyrus-workspace::FolderIndex` 的 `papyrus-links`（双链/反链/标签）与 `papyrus-search`（增量全文索引）接入 `papyrus-app` 界面。

## 文档

- [架构设计](docs/architecture.md)（模块分层与依赖图，由 `scripts/check_docs.ps1` 自动校验）
- [非 Cargo 资产台账](docs/asset_ledger.md)
