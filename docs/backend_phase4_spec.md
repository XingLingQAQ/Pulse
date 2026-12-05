# Phase 4 Backend Specification (`pulse-core`)

请严格遵守 `AGENTS.md`，只修改 `crates/pulse-core`（不要修改 `pulse-state`、`pulse-win32`、`pulse-ui`、`pulse-app` 或其他文档）。

## 严格约束
1. 禁止过度防御性编程、无用抽象或冗余 fallback。
2. 运行时路径禁止 `.unwrap()` / `.expect()`。
3. 不新增第三方依赖，仅使用 `crates/pulse-core/Cargo.toml` 中已启用的 `windows` features。
4. 保持 Phase 1–3 所有公开类型与方法签名向后兼容。

## `crates/pulse-core` 增量需求

### 1. 开机启动项管理（`crates/pulse-core/src/startup.rs`）
在 `crates/pulse-core/src/lib.rs` 导出：
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupSource {
    RegistryCurrentUser,
    RegistryLocalMachine,
    StartupFolder,
}

#[derive(Debug, Clone)]
pub struct StartupItem {
    pub id: String,
    pub name: String,
    pub command: String,
    pub source: StartupSource,
    pub enabled: bool,
}

pub fn list_startup_items() -> Result<Vec<StartupItem>, CoreError>;
pub fn set_startup_enabled(item: &StartupItem, enabled: bool) -> Result<(), CoreError>;
```

实现要点：
- 读取 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 与 `HKLM\Software\Microsoft\Windows\CurrentVersion\Run` 下的 `REG_SZ` / `REG_EXPAND_SZ` 值。
- 对每个注册表 Run 项，读取对应的 Windows 标准状态键 `Explorer\StartupApproved\Run`（HKCU / HKLM 对应）：若存在 `REG_BINARY` 且首字节为奇数（如 `0x03` / `0x01`），则 `enabled = false`，否则（不存在或首字节为偶数如 `0x02`）`enabled = true`。
- 读取 `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Startup` 下的常规文件（排除 `desktop.ini`），并以 `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\StartupFolder` 判断 `enabled`。
- 列表按 `(name.to_lowercase(), id)` 排序。
- `set_startup_enabled(item, enabled)`：非破坏性地向对应的 `StartupApproved\Run` 或 `StartupApproved\StartupFolder` 写入 12 字节 `REG_BINARY`（启用 `[0x02, 0, ...]`，禁用 `[0x03, 0, ...]`）；权限不足返回 `CoreError::AccessDenied`。
- 单元测试必须使用独立的临时注册表测试子键或纯解析函数，**绝对不要修改本机真实用户的 `Run` 或 `StartupApproved` 项**。

### 2. IFEO 接管 / 还原 `taskmgr.exe` 与提权检测（`crates/pulse-core/src/ifeo.rs`）
在 `crates/pulse-core/src/lib.rs` 导出：
```rust
pub fn is_elevated() -> bool;
pub fn is_taskmgr_replaced() -> bool;
pub fn set_taskmgr_replacement(enable: bool) -> Result<(), CoreError>;
```

实现要点：
- `is_elevated()`：调用 `OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY)` + `GetTokenInformation(TokenElevation)` 判断当前进程是否已管理员提权（失败返回 `false`）。
- `is_taskmgr_replaced()`：读取 `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe` 下的 `Debugger`（`REG_SZ`），去除首尾空白和外层双引号后，与 `std::env::current_exe()` 做大小写不敏感比较。
- `set_taskmgr_replacement(enable)`：
  - `enable == true`：创建/打开上述 IFEO 键（`KEY_SET_VALUE`），将 `std::env::current_exe()` 路径写入 `Debugger`（`REG_SZ`）。
  - `enable == false`：打开键并删除 `Debugger` 值；若键或值本就不存在，直接返回 `Ok(())`。
  - 权限不足返回 `CoreError::AccessDenied`。
- 单元测试**绝对不要修改本机真实的 `HKLM\...\taskmgr.exe` IFEO 键**，只测试路径规范化/匹配逻辑和 `is_elevated()` / `is_taskmgr_replaced()` 只读调用。

## 验收命令
完成后运行 `cargo test -p pulse-core -p pulse-state`，确保所有单测通过且零 warning。
