# Phase 3 Backend Specification (`pulse-core` & `pulse-state`)

请严格遵守 `AGENTS.md`，只修改 `crates/pulse-core` 和 `crates/pulse-state`（不要修改 `pulse-win32`、`pulse-ui`、`pulse-app` 或其他文档）。

## 严格约束
1. 禁止过度防御性编程、无用抽象或冗余 fallback。
2. 运行时路径禁止 `.unwrap()` / `.expect()`。
3. 不新增第三方依赖，仅使用 `crates/pulse-core/Cargo.toml` 中已启用的 `windows` features。
4. 保持 Phase 1/2 公开类型与方法签名向后兼容。

## `crates/pulse-core` 增量需求

### 1. 监听端口反查（IP Helper API）
导出以下类型：
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PortProtocol {
    Tcp,
    Udp,
}

#[derive(Debug, Clone)]
pub struct ListeningPort {
    pub protocol: PortProtocol,
    pub local_addr: String,
    pub local_port: u16,
    pub pid: u32,
    pub process_name: String,
    pub state: &'static str, // TCP 监听为 "LISTENING"，UDP 为 "BOUND"
}
```
- 在 `SystemSnapshot` 中新增 `pub ports: Vec<ListeningPort>` 字段，在 `SystemCollector::collect()` 中通过 `GetExtendedTcpTable`（`AF_INET` 与 `AF_INET6`，`TCP_TABLE_OWNER_PID_LISTENER`）和 `GetExtendedUdpTable`（`AF_INET` 与 `AF_INET6`，`UDP_TABLE_OWNER_PID`）采集，并复用 `Vec<u8>` scratch buffer。
- 根据本次快照的 `processes` 填充 `process_name`（找不到则 `"PID {pid}"`）。
- 端口按 `(local_port, protocol, pid)` 排序并去重（相同 `(protocol, local_addr, local_port, pid)` 只保留一条）。

### 2. 进程深度详情与控制 API
导出以下类型与函数：
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PriorityClass {
    Idle,
    BelowNormal,
    Normal,
    AboveNormal,
    High,
    Realtime,
}

#[derive(Debug, Clone)]
pub struct ProcessDetail {
    pub pid: u32,
    pub exe_path: String,
    pub command_line: String,
    pub affinity_mask: usize,
    pub system_affinity_mask: usize,
    pub priority_class: PriorityClass,
}

pub fn inspect_process(pid: u32) -> Result<ProcessDetail, CoreError>;
pub fn suspend_process(pid: u32) -> Result<(), CoreError>;
pub fn resume_process(pid: u32) -> Result<(), CoreError>;
pub fn set_process_priority(pid: u32, class: PriorityClass) -> Result<(), CoreError>;
pub fn set_process_affinity(pid: u32, mask: usize) -> Result<(), CoreError>;
pub fn terminate_process_tree(pid: u32, processes: &[ProcessSample]) -> Result<u32, CoreError>;
```
实现要点：
- `inspect_process(pid)`：使用 `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, ...)` 获取 `exe_path`（`QueryFullProcessImageNameW`）、`command_line`（链接 `ntdll` 调用 `NtQueryInformationProcess(handle, 60 /* ProcessCommandLineInformation */, ...)`，失败或权限不足时留空字符串而不让整个 `inspect_process` 失败）、`GetProcessAffinityMask`、`GetPriorityClass`。
- `suspend_process` / `resume_process`：拒绝 PID 0/4/自身（返回 `CoreError::AccessDenied`）；打开 `PROCESS_SUSPEND_RESUME` 后调用 `ntdll` 的 `NtSuspendProcess` / `NtResumeProcess`。
- `set_process_priority`：拒绝 PID 0/4/自身；打开 `PROCESS_SET_INFORMATION` 后调用 `SetPriorityClass`。
- `set_process_affinity`：拒绝 `mask == 0`（返回 `CoreError::Win32(87)`）及 PID 0/4/自身；打开 `PROCESS_SET_INFORMATION` 后调用 `SetProcessAffinityMask`。
- `terminate_process_tree(pid, processes)`：从 `processes` 构建以 `pid` 为根的后代集合（使用 `HashSet` 防环），若包含 PID 0/4/自身则返回 `CoreError::AccessDenied`；按后序先结束子进程再结束根进程，返回成功结束的进程数（已退出的子进程 `NotFound` 可忽略不中断）。

## `crates/pulse-state` 增量需求

1. 在 `AppState` 中新增 `pub tree_view: bool`（默认 `false`）。
2. 在 `ProcessRow` 中新增 `pub primary_port: Option<u16>` 字段：从 `snapshot.ports` 映射每个 PID 的最小监听端口号；`Normal` 模式聚合时保留非空最小端口。
3. 当 `self.mode == ViewMode::Pro && self.tree_view` 时，`visible_rows()` 按 PPID 构建进程树并输出 DFS 顺序（准确设置 `depth: u16`，防环；根节点和每个父节点的子节点均按 `self.sort` 排序；若存在搜索或过滤条件，保留匹配节点及其祖先或保持简洁过滤）。
4. 在 `AppState` 上新增 `pub fn visible_ports(&self) -> Vec<&pulse_core::ListeningPort>`：按 `self.search_query` 过滤（支持端口号子串、进程名大小写不敏感子串、PID 子串）。

## 验收命令
完成后运行 `cargo test -p pulse-core -p pulse-state`，确保所有单测（含端口解析/去重、进程树构建、挂起/恢复、优先级/亲和性边界与实机测试）通过且零 warning。
