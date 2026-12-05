# Phase 1 Backend Specification (`pulse-core` & `pulse-state`)

请严格遵守 `AGENTS.md`，只实现 `crates/pulse-core` 和 `crates/pulse-state`。不要修改 `pulse-win32`、`pulse-ui`、`pulse-app` 或文档。

## 严格约束
1. 禁止过度防御性编程：不要写无意义的 fallback 链、无用的 trait/adapter、重复重试或冗余校验。只处理真实的 Windows 边界（`STATUS_INFO_LENGTH_MISMATCH` 缓冲区扩容、`ERROR_ACCESS_DENIED`、已退出 PID、外部内核缓冲区的 checked 偏移检查）。
2. 运行时路径禁止 `.unwrap()` / `.expect()`。
3. `SystemCollector` 复用 `NtQuerySystemInformation` 的 `Vec<u8>` 缓冲区。
4. `unsafe` 块局部化并附简短 `// SAFETY:` 注释；不要写废话注释。
5. Rust edition 2024，`windows = "0.62"`，不新增第三方依赖。

## `crates/pulse-core/src/lib.rs` 精确公开接口

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessGroup {
    App,
    Background,
    System,
}

#[derive(Debug, Clone)]
pub struct ProcessSample {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub group: ProcessGroup,
    pub cpu_percent: f32,
    pub private_working_set: u64,
    pub disk_bytes_per_sec: u64,
    pub threads: u32,
    pub handles: u32,
    pub priority_base: i32,
    pub is_suspended: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SystemSummary {
    pub total_cpu_percent: f32,
    pub memory_used_bytes: u64,
    pub memory_total_bytes: u64,
    pub process_count: u32,
    pub thread_count: u32,
    pub handle_count: u32,
    pub logical_cpus: u32,
    pub self_private_bytes: u64,
    pub uptime_secs: u64,
}

#[derive(Debug, Clone)]
pub struct SystemSnapshot {
    pub timestamp_ms: u64,
    pub summary: SystemSummary,
    pub processes: Vec<ProcessSample>,
}

#[derive(Debug)]
pub enum CoreError {
    Win32(u32),
    NtStatus(i32),
    AccessDenied,
    NotFound,
}
// impl Display + std::error::Error

pub struct SystemCollector { ... }
impl SystemCollector {
    pub fn new() -> Result<Self, CoreError>;
    pub fn collect(&mut self) -> Result<SystemSnapshot, CoreError>;
}

pub fn terminate_process(pid: u32) -> Result<(), CoreError>;
```

实现要点：
- 链接 `ntdll` 调用 `NtQuerySystemInformation(5, ...)`，精确定义 x64 `#[repr(C)]` `SYSTEM_PROCESS_INFORMATION`（包含 `NextEntryOffset`, `NumberOfThreads`, `WorkingSetPrivateSize`, `UserTime`, `KernelTime`, `ImageName`, `BasePriority`, `UniqueProcessId`, `InheritedFromUniqueProcessId`, `HandleCount`, `ReadTransferCount`, `WriteTransferCount` 等标准字段）。
- `GlobalMemoryStatusEx` 获取总/已用物理内存，`GetTickCount64` 获取运行秒数，`GetSystemInfo` 获取逻辑核心数。
- 基于前后两次采样差值计算每进程 `cpu_percent`（钳制 `0.0..=100.0`）和 `disk_bytes_per_sec`，汇总 `total_cpu_percent`（钳制 `0.0..=100.0`）。
- `self_private_bytes` 填入当前进程自身（`std::process::id()`）的 `private_working_set`。
- `terminate_process(pid)` 拒绝结束 PID 0/4 或自身进程，返回 `CoreError::AccessDenied`；正常情况用 `OpenProcess(PROCESS_TERMINATE, ...)` + `TerminateProcess`。

## `crates/pulse-state/src/lib.rs` 精确公开接口

```rust
use std::sync::Arc;
use pulse_core::{CoreError, ProcessGroup, SystemSnapshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Normal,
    Pro,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessFilter {
    All,
    App,
    Background,
    HighUsage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortColumn {
    Memory,
    Cpu,
    Name,
}

#[derive(Debug, Clone)]
pub struct ProcessRow {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub group: ProcessGroup,
    pub child_count: u32,
    pub depth: u16,
    pub cpu_percent: f32,
    pub memory_bytes: u64,
    pub disk_bytes_per_sec: u64,
    pub threads: u32,
    pub handles: u32,
    pub is_suspended: bool,
}

pub struct RingBuffer<const N: usize> { ... }
impl<const N: usize> RingBuffer<N> {
    pub fn new() -> Self;
    pub fn push(&mut self, value: f32);
    pub fn len(&self) -> usize;
    pub fn is_empty(&self) -> bool;
    pub fn latest(&self) -> f32;
    pub fn to_vec(&self) -> Vec<f32>;
}

#[derive(Clone, Default)]
pub struct SharedSnapshot { ... }
impl SharedSnapshot {
    pub fn new() -> Self;
    pub fn publish(&self, snapshot: SystemSnapshot);
    pub fn load(&self) -> Option<Arc<SystemSnapshot>>;
}

pub struct CollectorLoop { ... }
impl CollectorLoop {
    pub fn start(
        shared: SharedSnapshot,
        interval_ms: u64,
        on_update: Box<dyn Fn() + Send + 'static>,
    ) -> Result<Self, CoreError>;
    pub fn stop(&mut self);
}
// impl Drop for CollectorLoop

pub struct AppState {
    pub mode: ViewMode,
    pub filter: ProcessFilter,
    pub sort: SortColumn,
    pub search_query: String,
    pub paused: bool,
    pub selected_pid: Option<u32>,
    pub cpu_history: RingBuffer<60>,
    pub mem_history: RingBuffer<60>,
    pub latest: Option<Arc<SystemSnapshot>>,
}

impl AppState {
    pub fn new() -> Self;
    pub fn apply_snapshot(&mut self, snapshot: Arc<SystemSnapshot>);
    pub fn visible_rows(&self) -> Vec<ProcessRow>;
}
```

实现要点：
- `Normal` 模式按进程名（忽略大小写）聚合同名进程，`child_count` 为合并数，主 PID 取内存占用最大的。
- `Pro` 模式展示原始进程列表。
- `HighUsage` 过滤：`cpu_percent >= 3.0 || memory_bytes >= 512 * 1024 * 1024`。
- `search_query` 支持按名称（大小写不敏感）或 PID 子串过滤。
- `apply_snapshot` 在 `!paused` 时更新 `latest` 并推入 `cpu_history` / `mem_history`。

## 验收命令
完成后运行 `cargo test -p pulse-core -p pulse-state`，确保所有单测通过且零 warning。
