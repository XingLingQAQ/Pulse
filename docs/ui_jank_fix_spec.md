# Pulse UI 卡顿 / 掉帧 / 阻塞全面排查与修复规范 (`ui_jank_fix_spec.md`)

## 1. 工作范围与硬性约束

- **工作目录**：仅限当前独立 worktree `D:\Project\pulse-jank`（分支 `perf/ui-jank-fix`）。严禁触碰 `D:\Project\pulse` 主目录。
- **涉及 crate**：通读 `crates/pulse-win32`、`crates/pulse-ui`、`crates/pulse-app`、`crates/pulse-state`（并核对它们调用的 `crates/pulse-core` 耗时 API）。
- **严控防御性编程**：
  1. **禁止多余兜底分支**：不要为了“以防万一”编写猜测性回退逻辑或重复重试循环。
  2. **禁止无意义抽象/包装层**：不要引入多余的 trait、过度封装的 wrapper struct 或仅转发一次的辅助层。
  3. **禁止新增第三方 crate**：不得修改 `Cargo.toml` / `Cargo.lock` 引入任何新依赖。
  4. **禁止运行时 `.unwrap()` / `.expect()`**：所有外部数据、Win32/NTSTATUS 返回值、UTF-16 解码、数组切片索引必须使用安全边界检查与显式 `Result` 或合理默认值。
  5. **最小化 `unsafe`**：`unsafe` 块必须紧致局部化，并附带简明 `// SAFETY:` 注释说明不变量。
  6. **零告警与体积红线**：最终必须通过 `cargo fmt --all && cargo test --workspace && cargo build --release`，0 warning、全部测试通过、`target/release/pulse.exe` 保持 `< 1 MB`。

---

## 2. 全面排查与修复目标

### 目标 1：切页卡顿（同步 Win32 枚举阻塞 UI 线程）
- 排查切换到「服务」「启动应用」「用户」「性能」「占用与端口（占用猎手）」等页签时，UI 线程是否仍在同步调用 `list_services()`、`list_startup_items()`、`list_user_sessions()`、`load_history()`、端口/句柄枚举等耗时 API。
- **修复要求**：全部移至后台工作线程异步执行，通过消息/就绪通知回传结果并触发局部/按需刷新（带请求代次/页签校验以丢弃过期结果），确保切页瞬间响应（`< 1 ms`）。

### 目标 2：点击进程 / 展开抽屉 / 切抽屉标签卡顿
- 排查点击选中进程、双击打开专业检查器抽屉、切换 `概览` / `环境` / `线程` / `句柄与端口` / `模块` 时，UI 线程是否同步调用 `inspect_process`、`read_peb`、`verify_signature`、`enumerate_threads`、`enumerate_modules`、`enumerate_handles` 等耗时 Win32/NT API。
- **修复要求**：全部改为后台异步查询，回传结果时校验最新选中 PID（与任务代次），丢弃过期结果，绝不阻塞主线程。

### 目标 3：重绘风暴与图标通知风暴
- 排查后台图标加载完成时是否每张图标都发送一次 `WM_APP_ICON_READY` 触发全窗口 `InvalidateRect` 重绘（滚动进入 20 行即连发 20 次全屏重绘）。
  - **修复要求**：改为批量合并通知（如后台攒批或 UI 侧定时/节流合并重绘），避免图标逐个到达引发的重绘风暴。
- 排查 `WM_MOUSEMOVE`、`WM_SIZE`、搜索框输入、悬停高亮等交互是否存在无谓全屏重绘或高频热路径堆分配。
  - **修复要求**：仅在悬停行/状态实际发生变化时才请求重绘；`WM_SIZE` 等路径避免无谓重复布局与分配。

### 目标 4：性能页图表、逻辑核心网格与历史曲线卡顿
- 排查 `draw_performance_tab`、`draw_history_panel` 等绘制路径是否每帧反复创建/销毁 `ID2D1PathGeometry` 或临时 `Vec` 导致悬停/滚动掉帧。
- **修复要求**：针对性轻量化或引入几何/顶点缓冲缓存（仅在数据或尺寸变化时重建，或复用缓冲区），减少每帧 COM 对象创建与堆分配。

### 目标 5：托盘图标与悬浮条冗余刷新
- 排查托盘动态图标是否在每次采样 tick 都无条件重建 `HICON` 并调用 `Shell_NotifyIconW`。
  - **修复要求**：仅在展示数值或样式真正变化时才重建 `HICON` 与更新托盘图标（并确保旧 `HICON` 正确释放无泄漏）。
- 排查悬浮条（Floating Pill）是否每 tick 无条件重绘。
  - **修复要求**：仅在悬浮条可见且显示文本/状态实际发生变化时重绘。

### 目标 6：滚动与列表热路径二次深查
- 全面排查列表滚动、绘制与数据投影热路径是否仍存在每帧 `format!()`、`to_lowercase()`、克隆大 `Vec`/`String` 或全表遍历。
- **修复要求**：消除热路径每帧堆分配与冗余遍历（如预格式化/缓存展示文本、复用临时缓冲区、仅绘制可见窗口切片）。
