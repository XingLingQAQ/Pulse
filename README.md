# Pulse

极简、原生、低占用的 Windows 任务管理器替代工具（Rust + `windows-rs` + `taffy` + Direct2D / DirectWrite）。

## 核心特性

- **极致轻量**：单文件发布体积 `< 600 KB`（目标 `< 4 MB`）；事件驱动按需重绘，空闲 CPU 接近 `0%`；最小化到系统托盘主动释放 Direct2D 画布以压缩常驻内存。
- **桌面与服务器通吃**：桌面环境优先 Direct2D 硬件加速，无独显 Windows Server / RDP 自动回退 Direct2D 软件光栅，ClearType 锐利中文显示。
- **普通 / 专业双模式**：
  - **普通模式**：自动聚合同名应用子进程 CPU/内存/磁盘占用，支持全部分组/高占用筛选、排序与 `Ctrl+F` 实时搜索（支持中文 IME 候选框跟随）。
  - **专业模式**：展开 PID 与主监听端口列、PPID 进程树视图与右侧极简详情抽屉（完整命令行一键复制、CPU 核心亲和性矩阵、挂起/恢复、优先级切换、结束进程树）。
- **性能页**：CPU / 内存 / 磁盘 / 网络 60 秒定长环形缓冲实时单色面积折线图与硬件概览。
- **端口与网络页**：基于 IP Helper API（IPv4/IPv6 TCP + UDP）按端口号秒查进程，支持一键定位或结束任务。
- **启动项与系统接管**：非破坏性管理 `HKCU\Run` / `HKLM\Run` 与启动目录（兼容 Windows `StartupApproved`）；支持 IFEO 一键接管 / 还原 `taskmgr.exe` 与按需 UAC 提权。

## Workspace 结构

| Crate | 职责 |
| :--- | :--- |
| `pulse-core` | Windows 底层采集与控制（`NtQuerySystemInformation`、`GetIfTable2`、`GetExtendedTcpTable/UdpTable`、进程详情与控制、启动项、IFEO） |
| `pulse-state` | 共享快照、60 秒定长环形缓冲、普通模式聚合、专业模式 PPID 进程树与端口过滤 |
| `pulse-win32` | 无边框圆角窗口、Per-Monitor V2 DPI、中文 IME 候选框跟随、系统托盘、剪贴板与按需 UAC |
| `pulse-ui` | `taffy` Flexbox 布局、安全 Direct2D/DirectWrite `Painter`、纯白/深色极简主题、虚拟滚动列表与折线图 |
| `pulse-app` | 主程序入口 |

## 快捷键

- `Ctrl+F`：聚焦顶部搜索框（支持按进程名、PID、端口号实时过滤）
- `Esc`：清空搜索并退出焦点

## 构建与测试

```bash
cargo test --workspace
cargo build --release
```

发布产物位于 `target/release/pulse.exe`。
