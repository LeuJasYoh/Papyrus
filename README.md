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

## TODO

- [x] 工作区索引、文件监听、快速打开与全文搜索。
- [x] 双向链接、反向链接、标签、断链检测与引用管理。
- [ ] 编辑交互、表格操作与图片资源管理。
- [ ] 统一主题、富媒体排版与预览导出视觉风格。
- [ ] 中文 IME、多 DPI 与长期运行稳定性验证（已具备三端公式/图表几何一致性、多 DPI 确定性光栅化及 20 轮多标签内存门禁；待补实体中文 IME 多物理 DPI 截图对照与数小时级长时运行验证）。
- [ ] 数据安全、异常恢复与发行质量验收。

### 待核实风险（先验证再修复）

- [ ] 跨文件引用改写：核实冲突检测与实际写入之间的时间窗口，防止外部修改被意外覆盖并完善事务回滚。
- [ ] 大型工作区并发：结合大工作区实测，核查全文搜索与编辑索引共享读写锁是否导致 UI 阻塞，再决定优化方案。
- [ ] 快捷键冲突：解决 `Ctrl+Shift+F` 与 Windows 微软拼音简繁切换的快捷键冲突。
- [ ] 真实视觉验收：补充真实窗口截图与多主题视觉验收，避免仅依赖程序化测试判断视觉质量。

## 文档

- [架构设计](docs/architecture.md)（模块分层与依赖图，由 `scripts/check_docs.ps1` 自动校验）
- [非 Cargo 资产台账](docs/asset_ledger.md)
