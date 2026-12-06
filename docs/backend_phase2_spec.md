# Phase 2 Backend Specification (`pulse-core` & `pulse-state`)

请严格遵守 `AGENTS.md`，只修改 `crates/pulse-core` 和 `crates/pulse-state`（不要修改 `pulse-win32`、`pulse-ui`、`pulse-app` 或其他文档）。

## 严格约束
1. 禁止过度防御性编程、无用抽象或冗余 fallback。
2. 运行时路径禁止 `.unwrap()` / `.expect()`。
3. 不新增第三方依赖，仅使用 `crates/pulse-core/Cargo.toml` 中已启用的 `windows` features。
4. 保持 Phase 1 所有公开类型与方法签名向后兼容。

## `crates/pulse-core` 增量需求

在 `SystemSummary` 中新增以下公开字段（保留原有字段不变）：
```rust
pub struct SystemSummary {
    pub total_cpu_percent: f32,
    pub memory_used_bytes: u64,
    pub memory_total_bytes: u64,
    pub memory_committed_bytes: u64,
    pub memory_commit_limit_bytes: u64,
    pub disk_total_bytes_per_sec: u64,
    pub net_rx_bytes_per_sec: u64,
    pub net_tx_bytes_per_sec: u64,
    pub cpu_name: String,
    pub cpu_mhz: u32,
    pub net_adapter_name: String,
    pub process_count: u32,
    pub thread_count: u32,
    pub handle_count: u32,
    pub logical_cpus: u32,
    pub self_private_bytes: u64,
    pub uptime_secs: u64,
}
```

实现要点：
1. **CPU 型号与主频**：在 `SystemCollector::new()` 中一次性从注册表 `HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0` 读取 `ProcessorNameString`（trim 空白，读不到则 `"CPU"`）和 `~MHz`（读不到则 `0`），避免每次 `collect()` 重复查注册表。
2. **已提交内存**：由 `GlobalMemoryStatusEx` 直接计算 `memory_commit_limit_bytes = memory.ullTotalPageFile`，`memory_committed_bytes = memory.ullTotalPageFile.saturating_sub(memory.ullAvailPageFile)`。
3. **总磁盘吞吐**：`disk_total_bytes_per_sec` 为本次快照中所有进程 `disk_bytes_per_sec` 的饱和求和。
4. **系统级实时网络吞吐与网卡名**：
   - 使用 `GetIfTable2` / `FreeMibTable`（`Win32::NetworkManagement::IpHelper`）遍历 `MIB_IF_ROW2`。
   - 过滤掉软件环回（`IF_TYPE_SOFTWARE_LOOPBACK = 24`）、隧道（`IF_TYPE_TUNNEL = 131`）与非 `IfOperStatusUp` 的网卡，以及过滤器/虚拟子接口（`InterfaceAndOperStatusFlags` 中的 `HardwareInterface` 为 true，或无硬件网卡时退化为非环回非隧道 Up 网卡）。
   - 逐张网卡按 `InterfaceIndex` 维护独立基线，输出 `AdapterSample`（名称取 `MIB_IF_ROW2.Alias`，为空时退回 `Description`；`HardwareInterface` 位为 0 或命中 `vEthernet` / `virtual` / `wsl` / `Hyper-V` 等名字特征时标记为虚拟网卡；用 `GetBestInterfaceEx` 标记默认路由网卡）。
   - 系统合计 = 所有合格网卡增量之和，与上次采样做 `saturating_sub` 差值并除以 `elapsed_secs` 得到 `net_rx_bytes_per_sec` 和 `net_tx_bytes_per_sec`；首次采样与新增网卡首帧均为 `0`，不会出现生命周期计数造成的尖峰。

## `crates/pulse-state` 增量需求

在 `AppState` 中新增两个 60 秒历史环形缓冲字段（保留原有字段不变）：
```rust
pub disk_history: RingBuffer<60>, // 单位：MB/s
pub net_history: RingBuffer<60>,  // 单位：MB/s (rx + tx)
```
- `AppState::new()` 中初始化这两个 `RingBuffer`。
- `AppState::apply_snapshot()` 在 `!self.paused` 时同步向 `disk_history` 推入 `summary.disk_total_bytes_per_sec as f32 / (1024.0 * 1024.0)`，向 `net_history` 推入 `(summary.net_rx_bytes_per_sec.saturating_add(summary.net_tx_bytes_per_sec)) as f32 / (1024.0 * 1024.0)`。

## 验收命令
完成后运行 `cargo test -p pulse-core -p pulse-state`，确保所有单测（含新增网络/CPU信息/历史缓冲测试）通过且零 warning。
