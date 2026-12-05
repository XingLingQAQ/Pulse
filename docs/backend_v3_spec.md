# Pulse v3 Backend Specification (`pulse-core` & `pulse-state`)

请严格遵守 `AGENTS.md` 中的所有工程规范，**仅修改 `crates/pulse-core` 与 `crates/pulse-state`**（不要修改 `pulse-win32`、`pulse-ui`、`pulse-app` 或其他文档）。

## 严格约束
1. **禁止过度防御性编程**：不要编写冗余 fallback、无用抽象层或重复重试循环；正常处理 Windows 真实边界（`ERROR_ACCESS_DENIED`、进程已退出、缓冲区增长）。
2. **运行时零 panic**：禁止在 Win32 / NTSTATUS / UTF-16 解码 / 外部缓冲区切片中使用 `.unwrap()` 或 `.expect()`。
3. **最小化 `unsafe`**：所有 `unsafe` 块必须紧凑局部化，并附带简短 `// SAFETY:` 注释说明不变量。
4. **目标环境**：Rust edition 2024，`x86_64-pc-windows-msvc`，`windows = "0.62"` / `windows-core = "0.62"`。不新增第三方 crate，仅在 `crates/pulse-core/Cargo.toml` 中按需启用 `windows` crate 的官方 features。
5. **向后兼容**：保留 Phase 1–4 已有公开类型与函数签名（可在结构体末尾或通过合理默认值扩展字段，确保现有调用与单测兼容，并更新受影响的已有结构体构造）。
6. **测试安全**：单元测试绝对不要修改本机真实服务状态、注销真实会话或启动外部持久化进程；对系统枚举/解析使用纯函数测试或只读查询测试。

---

## 一、`crates/pulse-core` 增量需求

### 1. `Cargo.toml` 新增 `windows` features
按需启用以下 features：
- `Win32_Graphics_Gdi`
- `Win32_Storage_FileSystem`
- `Win32_System_RemoteDesktop`
- `Win32_System_Services`
- `Win32_UI_Shell`
- `Win32_UI_WindowsAndMessaging`

### 2. 进程扩展元数据与缓存（`pulse-core/src/lib.rs`、`nt.rs`、`process.rs`）
1. **`ProcessSample` 扩展字段**（全部在采集路径中以低开销或按 `(pid, create_time)` 缓存填充）：
   - `pub session_id: u32`（直接来自 `SYSTEM_PROCESS_INFORMATION.session_id`）
   - `pub commit_bytes: u64`（来自 `SYSTEM_PROCESS_INFORMATION.pagefile_usage`）
   - `pub kernel_percent: f32`（内核态 CPU 占比，与 `cpu_percent` 同分母计算并 clamp 到 `[0.0, 100.0]`）
   - `pub user_percent: f32`（用户态 CPU 占比）
   - `pub read_total_bytes: u64`（累计读取字节 `read_transfer_count`）
   - `pub write_total_bytes: u64`（累计写入字节 `write_transfer_count`）
   - `pub create_time: i64`（进程创建时间 FILETIME）
   - `pub exe_path: String`（按 `(pid, create_time)` 在 `SystemCollector` 内缓存，新进程通过 `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` + `QueryFullProcessImageNameW` 获取；无权限或系统进程返回空字符串）
   - `pub file_description: String`（按 `exe_path` 缓存，通过 `GetFileVersionInfoSizeW` + `GetFileVersionInfoW` + `VerQueryValueW` 读取 `\StringFileInfo\<lang-cp>\FileDescription`，失败回退为空字符串）
   - `pub user: String`（按 `(pid, create_time)` 缓存，通过 `OpenProcessToken(TOKEN_QUERY)` + `GetTokenInformation(TokenUser)` + `LookupAccountSidW` 获取用户名，失败返回 `""`）
   - `pub arch: String`（按 `(pid, create_time)` 缓存，通过 `IsWow64Process2` 判断 `"x64"` / `"x86"` / `"ARM64"`，失败默认 `""`）
   - `pub integrity: String`（按 `(pid, create_time)` 缓存，通过 `GetTokenInformation(TokenIntegrityLevel)` 映射为 `"低"` / `"中"` / `"高"` / `"系统"`，失败返回 `""`）
   - 注意：进程退出后从缓存 map 中清理对应 `(pid, create_time)`，避免内存泄漏；`exe_path -> file_description` 可保留适度缓存或随进程集合清理。

### 3. 进程图标提取与按路径缓存（`crates/pulse-core/src/icon.rs`）
在 `pulse-core/src/lib.rs` 导出：
```rust
#[derive(Debug, Clone)]
pub struct IconPixels {
    pub width: u32,
    pub height: u32,
    /// 32-bit RGBA 像素数据（每像素 4 字节 R, G, B, A，长度 = width * height * 4，自顶向下）。
    pub rgba: Vec<u8>,
}

pub struct IconCache { /* 按小写 exe_path 缓存 Option<Arc<IconPixels>> */ }

impl IconCache {
    pub fn new() -> Self;
    pub fn get_or_extract(&mut self, exe_path: &str) -> Option<Arc<IconPixels>>;
}

pub fn extract_exe_icon(exe_path: &str) -> Option<IconPixels>;
```
实现要点：
- 调用 `SHGetFileInfoW`（`SHGFI_ICON | SHGFI_SMALLICON` 或 `SHGFI_LARGEICON`；若失败可回退 `ExtractIconExW` 第 0 个小图标）。
- 使用 `GetIconInfo` 获取 `hbmColor` / `hbmMask`，通过 `CreateCompatibleDC(None)` + `GetDIBits`（`BITMAPINFOHEADER`：`biHeight = -(height as i32)` 自顶向下，`biBitCount = 32`，`biCompression = BI_RGB`）读取 BGRA 像素并转换为 RGBA（注意：Windows `GetDIBits` 返回 B, G, R, A，需交换 B/R 为 R, G, B, A；若所有像素 Alpha 均为 0，说明是无 alpha 通道的旧图标，需结合 `hbmMask` 或置 alpha=255）。
- 严格释放 `DestroyIcon(hicon)`、`DeleteObject(hbmColor)`、`DeleteObject(hbmMask)`、`DeleteDC(hdc)`。
- `IconCache` 按标准化路径（小写）缓存结果，避免每帧/每次重绘重复调用 Shell API。

### 4. 专业检查器深度信息（`crates/pulse-core/src/process.rs`）
在 `pulse-core/src/lib.rs` 导出以下类型与按需查询函数（供专业检查器抽屉使用，不在全量采集循环中调用）：
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadState {
    Initialized,
    Ready,
    Running,
    Standby,
    Terminated,
    Waiting,
    Transition,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct ThreadInfo {
    pub tid: u32,
    pub state: ThreadState,
    pub wait_reason: &'static str,
    pub priority: i32,
    pub base_priority: i32,
    pub kernel_time_100ns: u64,
    pub user_time_100ns: u64,
    pub start_address: usize,
    pub context_switches: u32,
}

#[derive(Debug, Clone)]
pub struct ModuleInfo {
    pub name: String,
    pub path: String,
    pub base_addr: usize,
    pub size_bytes: u32,
}

#[derive(Debug, Clone)]
pub struct ProcessHandleItem {
    pub kind: String,   // 如 "TCP" / "UDP" / "Handle" / "File"
    pub target: String, // 如 "127.0.0.1:9222 (LISTENING)" 或内核句柄描述
    pub handle_value: usize,
}

pub fn inspect_process_threads(pid: u32) -> Result<Vec<ThreadInfo>, CoreError>;
pub fn inspect_process_modules(pid: u32) -> Result<Vec<ModuleInfo>, CoreError>;
pub fn inspect_process_handles(pid: u32, ports: &[ListeningPort]) -> Result<Vec<ProcessHandleItem>, CoreError>;
```
实现要点：
- `inspect_process_threads(pid)`：复用 `nt::query_processes` 获取当前系统快照，定位目标 `pid` 紧随 `SYSTEM_PROCESS_INFORMATION` 后的 `number_of_threads` 条 `SYSTEM_THREAD_INFORMATION` 记录，安全解析（检查切片边界）并映射 `ThreadState` 与常见 `KWAIT_REASON` 名称（如 `UserRequest`, `WrQueue`, `DelayExecution`, `Executive`, `EventPairLow` 等）。若 PID 不存在返回 `CoreError::NotFound`。
- `inspect_process_modules(pid)`：`OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid)`（权限不足返回 `CoreError::AccessDenied`），调用 `EnumProcessModulesEx(..., LIST_MODULES_ALL)`，逐一调用 `GetModuleBaseNameW`、`GetModuleFileNameExW`、`GetModuleInformation`（取 `lpBaseOfDll as usize` 与 `SizeOfImage`）。
- `inspect_process_handles(pid, ports)`：首先将 `ports` 中属于 `pid` 的监听端口转为 `ProcessHandleItem { kind: "TCP"/"UDP", target: format!("{}:{} ({})", p.local_addr, p.local_port, p.state), handle_value: 0 }`；随后可选通过 `NtQuerySystemInformation(64 /* SystemExtendedHandleInformation */)` 安全过滤 `unique_process_id == pid as usize` 的句柄（仅记录 `handle_value`、`object_type_index` 概要，**禁止调用可能阻塞在命名管道上的 `NtQueryObject(ObjectNameInformation)`**，最多返回前 128 条以控制抽屉体积）。

### 5. Windows 服务（SCM）（`crates/pulse-core/src/service.rs`）
在 `pulse-core/src/lib.rs` 导出：
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceStatus {
    Running,
    Stopped,
    Paused,
    StartPending,
    StopPending,
    Other(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceStartType {
    Auto,
    AutoDelayed,
    Manual,
    Disabled,
    Boot,
    System,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct ServiceInfo {
    pub name: String,
    pub display_name: String,
    pub pid: Option<u32>,
    pub status: ServiceStatus,
    pub start_type: ServiceStartType,
    pub description: String,
}

pub fn list_services() -> Result<Vec<ServiceInfo>, CoreError>;
pub fn start_service(name: &str) -> Result<(), CoreError>;
pub fn stop_service(name: &str) -> Result<(), CoreError>;
pub fn restart_service(name: &str) -> Result<(), CoreError>;
```
实现要点：
- `list_services()`：`OpenSCManagerW(None, None, SC_MANAGER_ENUMERATE_SERVICE)` + `EnumServicesStatusExW(SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_STATE_ALL, ...)` 获取服务名、显示名、PID（0 转为 `None`）及状态；对每项按需打开 `OpenServiceW(..., SERVICE_QUERY_CONFIG)` 查询 `QueryServiceConfigW`（获取启动类型；若为 `SERVICE_AUTO_START`，再查 `QueryServiceConfig2W(SERVICE_CONFIG_DELAYED_AUTO_START_INFO)` 区分 `AutoDelayed`）和 `QueryServiceConfig2W(SERVICE_CONFIG_DESCRIPTION)`（获取描述）。单条查询无权限时保留基础信息不中断整体列表。列表按运行状态优先或名称排序。
- `start_service` / `stop_service` / `restart_service`：使用 `OpenSCManagerW(None, None, SC_MANAGER_CONNECT)` + `OpenServiceW`（`SERVICE_START` / `SERVICE_STOP` / `SERVICE_QUERY_STATUS`），分别调用 `StartServiceW` / `ControlService(..., SERVICE_CONTROL_STOP, ...)`，重启先尝试停止（等待短暂轮询直到 `SERVICE_STOPPED`，超时不超过 5 秒）再启动。使用 RAII guard 关闭 `SC_HANDLE`（`CloseServiceHandle`）。

### 6. 用户与会话（WTS）（`crates/pulse-core/src/session.rs`）
在 `pulse-core/src/lib.rs` 导出：
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    Active,
    Connected,
    Disconnected,
    Idle,
    Listen,
    Other(i32),
}

#[derive(Debug, Clone)]
pub struct UserSession {
    pub session_id: u32,
    pub username: String,
    pub domain: String,
    pub session_name: String,
    pub state: SessionState,
}

pub fn list_user_sessions() -> Result<Vec<UserSession>, CoreError>;
pub fn disconnect_session(session_id: u32) -> Result<(), CoreError>;
pub fn logoff_session(session_id: u32) -> Result<(), CoreError>;
```
实现要点：
- `WTSEnumerateSessionsW(WTS_CURRENT_SERVER_HANDLE, ...)` 枚举会话，过滤掉无用户名的系统会话（如 `Services` 空用户名，或保留有实际用户的会话），通过 `WTSQuerySessionInformationW(..., WTSUserName / WTSDomainName)` 读取字符串并确保对所有 WTS 分配调用 `WTSFreeMemory`。
- `disconnect_session(session_id)` 调用 `WTSDisconnectSession(WTS_CURRENT_SERVER_HANDLE, session_id, false)`。
- `logoff_session(session_id)` 调用 `WTSLogoffSession(WTS_CURRENT_SERVER_HANDLE, session_id, false)`。

### 7. 运行新任务（`crates/pulse-core/src/process.rs`）
在 `pulse-core/src/lib.rs` 导出：
```rust
pub fn run_new_task(command: &str, as_admin: bool) -> Result<(), CoreError>;
```
实现要点：
- 提供纯函数 `split_command_and_args(input: &str) -> Option<(String, String)>` 处理带双引号可执行路径与参数（例如 `"C:\Program Files\app.exe" --flag` 或 `notepad.exe readme.txt`）。空输入返回 `CoreError::Win32(ERROR_INVALID_PARAMETER.0)`。
- 调用 `ShellExecuteW(None, if as_admin { w!("runas") } else { w!("open") }, file, args, None, SW_SHOWNORMAL)`；返回值 `<= 32` 映射为对应 `CoreError`（如 `SE_ERR_ACCESSDENIED (5)` -> `CoreError::AccessDenied`，`SE_ERR_FNF (2)` -> `CoreError::NotFound`）。

---

## 二、`crates/pulse-state` 增量需求

### 1. `ProcessRow` 扩展与展开/折叠视图模型
- `ProcessRow` 补齐字段：
  `desc: String`, `exe_path: String`, `user: String`, `session_id: u32`, `arch: String`, `commit_bytes: u64`, `kernel_percent: f32`, `user_percent: f32`, `read_total_bytes: u64`, `write_total_bytes: u64`, `integrity: String`。
- 新增 `DrawerTab`：
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum DrawerTab {
      Overview,
      Threads,
      Handles,
      Modules,
  }
  ```
- `AppState` 新增字段（`AppState::new()` 初始化默认值）：
  - `pub drawer_tab: DrawerTab`（默认 `DrawerTab::Overview`）
  - `pub expanded_groups: HashSet<String>`（普通模式下记录已展开的应用组名小写 key）
  - `pub collapsed_tree_pids: HashSet<u32>`（进程树模式下记录已折叠的父节点 PID）
  - 提供切换方法：`pub fn toggle_group_expanded(&mut self, name: &str)`、`pub fn toggle_tree_node(&mut self, pid: u32)`。
- 新增 `ProcessListItem` 供 UI 渲染带缩进的子行：
  ```rust
  #[derive(Debug, Clone)]
  pub struct ProcessListItem {
      pub row: ProcessRow,
      pub is_group_child: bool,
      pub has_children: bool,
      pub is_expanded: bool,
  }
  ```
  提供 `pub fn visible_process_items(&self) -> Vec<ProcessListItem>`：
  - 保留原有 `visible_rows(&self) -> Vec<ProcessRow>` 向后兼容。
  - 在 `Normal` 模式下，当某个聚合组的 `child_count > 1` 且 `expanded_groups` 包含该组名小写时，紧跟在该聚合行之后插入属于该进程名的单个进程子行（`is_group_child = true`，按当前排序规则排序）。
  - 在 `Pro` + `tree_view` 模式下，标明 `has_children` / `is_expanded`，当父节点在 `collapsed_tree_pids` 中时跳过其子树。

### 2. 用户 / 服务 / 详细信息视图模型
- `AppState` 提供以下只读视图查询方法：
  1. **详细信息**：`pub fn visible_detail_rows(&self) -> Vec<ProcessRow>` — 始终返回不聚合、非树的平铺个体进程列表，应用 `search_query`（匹配名称、描述、用户名、PID）与当前 `sort` 排序。
  2. **用户会话聚合**：
     ```rust
     #[derive(Debug, Clone)]
     pub struct UserSessionRow {
         pub session_id: u32,
         pub username: String,
         pub domain: String,
         pub session_name: String,
         pub state: SessionState,
         pub cpu_percent: f32,
         pub memory_bytes: u64,
         pub process_count: u32,
     }
     ```
     `pub fn aggregate_user_sessions(&self, sessions: &[UserSession]) -> Vec<UserSessionRow>`：结合 `self.latest` 中各进程的 `session_id`，汇总每个会话的 `cpu_percent`、`memory_bytes`、`process_count`，并按 `search_query` 过滤用户名/会话名。
  3. **服务过滤**：
     `pub fn visible_services<'a>(&self, services: &'a [ServiceInfo]) -> Vec<&'a ServiceInfo>`：按 `search_query` 匹配服务名、显示名、描述或 PID。

---

## 三、验收标准
1. 在 `crates/pulse-core` 与 `crates/pulse-state` 中补齐清晰的单元测试（覆盖图标/RGBA 转换或缓存、命令行拆分、线程/模块/句柄结构、服务与会话过滤聚合、应用组展开折叠、`DrawerTab` 状态等）。
2. 运行 `cargo fmt --check`（或 `cargo fmt -p pulse-core -p pulse-state`）及 `cargo test -p pulse-core -p pulse-state`，确保 **0 warning、所有测试通过**。
