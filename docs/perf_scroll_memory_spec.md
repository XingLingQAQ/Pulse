# Pulse 列表滚动流畅度与内存占用专项优化规范

## 严禁防御性编程与过度设计（硬性约束）

1. **严禁防御性编程堆砌**：禁止多余的兜底分支、禁止无意义的包装层或空抽象、禁止把简单逻辑拆成过度设计的 trait/builder。
2. **零新增依赖**：禁止引入任何新的第三方 crate。
3. **零运行时 panic**：禁止运行时 `.unwrap()` / `.expect()`。
4. **最小化 `unsafe`**：仅在 Win32 / D2D FFI 必要处使用 `unsafe`，且必须附简短 `// SAFETY:` 注释说明不变量。
5. **克制、精准、可验证**：只改与本规范目标直接相关的代码，保持 `AGENTS.md` 既有架构边界。

---

## 目标一：列表滚动流畅度极限优化

涉及 crate / 文件：`crates/pulse-ui/src/painter.rs`、`crates/pulse-ui/src/lib.rs`、`crates/pulse-win32/src/lib.rs`

1. **消除热路径每帧 UTF-16 堆分配**：
   - 在 `Painter` 内部新增持久化缓冲区 `utf16_buf: RefCell<Vec<u16>>`（按需预留合理初始容量）。
   - `draw_text` 与 `measure_text_width` 复用 `utf16_buf`（`buf.clear(); buf.extend(text.encode_utf16());`），实现 **0 次堆分配**，消除每帧 `encode_utf16().collect::<Vec<u16>>()`。
2. **消除可见行绘制中的高频 `format!()` 分配**：
   - 在列表渲染热路径（`crates/pulse-ui/src/lib.rs`）复用持久化格式化缓冲区（`fmt_buf: String` + `std::fmt::Write`），减少每帧数百次临时 `String` 分配。
3. **轴对齐绘制关闭不必要抗锯齿**：
   - 对 `fill_rect` / 轴对齐 `draw_line` 等纯色轴对齐绘制按需切换 `D2D1_ANTIALIAS_MODE_ALIASED`（大幅降低软件光栅化与 RDP 场景逐帧耗时），圆角矩形与曲线等非轴对齐图形保持 `D2D1_ANTIALIAS_MODE_PER_PRIMITIVE`。
4. **零容量抖动**：
   - 确认 `hitboxes` / `rclick_regions` / `text_input_rects` 每帧仅 `.clear()` 复用已有容量，不重新分配。

---

## 目标二：内存占用深度压缩

涉及 crate / 文件：`crates/pulse-core`、`crates/pulse-state`、`crates/pulse-ui`、`crates/pulse-app`、`crates/pulse-win32`

1. **缓存淘汰防泄漏**：
   - `ProcessMetaCache`（或进程元数据缓存）：按当前活跃 PID 列表定期/每轮清理已退出进程条目。
   - `IconCache`：设置合理上限（如 256 条），超限时淘汰旧条目（简单 FIFO / LRU / 清理不活跃路径即可，勿过度抽象）。
   - `text_width_cache`：设置合理容量上限（如 2048 条），超限时清理/淘汰，防止长时间运行无限增长。
   - `Painter` 位图缓存（图标等 D2D 位图缓存）：设置合理上限或随 `IconCache` 同步淘汰。
2. **重复字符串共享**：
   - 对跨大量同类子进程（如 Chrome / Edge / VS Code）高度重复的 `exe_path`、`description`、`username` 采用轻量字符串驻留或 `Arc<str>` 共享，显著降低快照与 `ProcessRow` 内存占用。
3. **最小化 / 隐藏到托盘深度瘦身**：
   - 最小化或隐藏到托盘释放 D2D `RenderTarget` 时，一并清空 D2D 位图缓存、`text_width_cache`，收缩临时缓冲区（如 `utf16_buf` / `fmt_buf` 适度收缩），并对当前进程自身调用一次 `EmptyWorkingSet`（`GetCurrentProcess()`），将后台常驻工作集压低至 `3–6 MB` 区间。

---

## 验收标准

- 在 `D:\Project\pulse-perf` 执行：
  `cargo fmt --all && cargo test --workspace && cargo build --release`
- 0 compiler warnings，全部单元测试通过，release 体积 `< 1 MB`。
- 不要修改 `D:\Project\pulse` 主目录，不要执行 `git commit`（由人工审查 `git diff` 后提交）。
