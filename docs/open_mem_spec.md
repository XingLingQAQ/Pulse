# Pulse 打开窗口期内存占用深度优化规格

目标：在不破坏现有功能、渲染正确性与测试的前提下，显著降低 `pulse.exe` 在窗口打开并可见运行期间的 `PrivateMemorySize64` 与 `WorkingSet64`。

## 硬性约束

1. **禁止防御性编程**：严禁多余兜底分支、无意义包装层/trait/builder、新增第三方 crate、运行时 `.unwrap()` / `.expect()`。
2. **保持编译与测试**：所有改动必须通过 `cargo fmt --all`、`cargo test --workspace`、`cargo build --release`（0 warning）。
3. **只修改本 worktree (`D:\Project\pulse-audit`)**。

## 优化项

### 1. 消除多份重复快照与非当前页缓存驻留

- **按页签释放非活跃页签缓存**：在 `PulseUi`（`crates/pulse-ui/src/lib.rs`）切换 `active_tab` 时，清空并收缩非当前页签的大型派生列表与原始数据缓存（例如切离 `Details` 时清空 `cached_details` 与 `detail_cache_key`；切离 `Services` 时清空 `services`、`cached_svc_indices`、`svc_cache_key`；切离 `Ports` 时清空 `cached_ports`、`port_cache_key`；切离 `Users` 时清空 `sessions`、`cached_users`、`user_cache_key`；切离 `Startup` 时清空 `startups`；切离 `Processes` 且非 `Details` 时按需收缩 `cached_proc_items` 与 `proc_cache_key`）。
- **避免多处持有重复快照副本**：检查 `CollectorLoop`、`SharedSnapshot`、`AppState`、`PulseUi` 之间的数据流，避免无意义的整表克隆与旧快照滞留（例如 `SharedSnapshot` / `AppState` 不额外保留多余历史进程列表副本；`PulseUi` 仅派生当前可见页签的数据）。

### 2. 按需采集而非后台盲扫全量

- **延迟初始化非当前页系统列表**：`PulseApp::on_create`（`crates/pulse-app/src/main.rs`）启动时不再预先调用 `list_user_sessions()` 和 `list_services()`，改为在切换到 `Services` / `Users` / `Startup` 页签或按 F5 / 执行相关命令时按需采集。
- **端口与连接按需采集**：检查 `SystemCollector::collect()` 中监听端口（`list_listening_ports` / `ports`）的采集时机；当当前不在 `Ports` / `Hunter` 页签且不需要端口派生时，避免每轮后台采样无条件全量扫描并驻留端口数组（需保持 `pulse-core` / `pulse-state` 公开 API 与现有单元测试兼容）。

### 3. 收敛热缓冲与 D2D 位图缓存

- **`nt.rs` 查询缓冲区峰值回缩**：为 `NtQuerySystemInformation` 复用的 scratch `Vec<u8>` 设定回缩阈值——当 `capacity()` 显著大于当前实际 `returned` 大小（例如 `capacity > 512 * 1024 && returned * 2 < capacity`）时，在保留合理余量（如 `returned + returned / 4`）的前提下 `shrink_to`，避免启动或峰值后永久占用大块堆内存。
- **`Painter` 位图缓存上限收敛**：将 `crates/pulse-ui/src/painter.rs` 中可见窗口期的 D2D `bitmap_cache` 上限从 `256` 收敛为 `128`（同步更新对应单元测试）。
- **`ProcessSample` / `ProcessRow` 紧凑度**：检查 `ProcessSample` 和 `ProcessRow` 字段排列与类型（如小枚举/标志位合并、`Arc<str>` 复用、`Vec` 容量按需收缩），减少单行内存占用与克隆开销。
