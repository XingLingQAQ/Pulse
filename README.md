# Pulse

极简、原生、低占用的 Windows 任务管理器替代工具（Rust + `windows-rs` + `taffy` + Direct2D / DirectWrite）。

## 核心特性

- **极致轻量**：单文件发布体积 `< 600 KB`（目标 `< 4 MB`）；事件驱动按需重绘，空闲 CPU 接近 `0%`；最小化到系统托盘主动释放 Direct2D 画布以压缩常驻内存。
- **桌面与服务器通吃**：桌面环境优先 Direct2D 硬件加速，无独显 Windows Server / RDP 自动回退 Direct2D 软件光栅，ClearType 锐利中文显示。
- **三栏原生 Win11 标题栏与运行新任务**：左侧页标题 + 实时 CPU/内存胶囊、居中 380px 搜索框（支持 `Ctrl+F` 与中文 IME 候选框跟随）、右侧 `+ 运行新任务` 弹窗（`ShellExecuteW` 支持可选管理员提权）与贴边原生控制按钮。
- **真实应用图标与双击交互**：基于 `SHGetFileInfoW` / `ExtractIconExW` 提取 32-bit RGBA 图标并按路径缓存为 Direct2D 位图；支持双击应用组/父进程展开折叠、双击叶子进程直接打开 360px 专业检查器。
- **普通 / 专业双模式与 4 标签检查器**：
  - **普通模式**：自动聚合同名应用子进程 CPU/内存/磁盘占用，支持按应用/后台/高占用筛选、排序与分组展开查看子进程。
  - **专业模式**：展开 PID 与主监听端口列、PPID 进程树视图与右侧 360px 4 标签检查器（`概览`、`线程`、`句柄/端口`、`模块`），支持命令行复制、打开目录、优先级/CPU 核心亲和性调整、挂起/恢复与结束进程树。
- **完整系统管理视图**：覆盖 `进程`、`性能`（60 秒环形缓冲折线图）、`启动应用`（非破坏性 `StartupApproved` 开关）、`用户`（WTS 会话聚合与断开/注销）、`详细信息`（高密度平铺与架构/描述展示）、`服务`（SCM 服务枚举与启动/停止/重启）、`端口与网络`（IPv4/IPv6 TCP+UDP 秒查定位）及底部 `设置`（浅色/深色主题、采样频率、托盘行为、IFEO 接管 `taskmgr.exe` 与渲染引擎切换）。
- **极简交互与右键菜单**：全视图自定义 Direct2D 悬浮右键菜单（进程/详细信息、服务、启动应用、用户会话、端口与网络）、按需驱动 60fps 微动画（收敛即停、静止接近 `0%` CPU）、平滑滚动与可拖拽细滚动条、自动淡出 Toast 反馈。

## Workspace 结构

| Crate | 职责 |
| :--- | :--- |
| `pulse-core` | Windows 底层采集与控制（`NtQuerySystemInformation`、进程扩展元数据与图标提取、线程/模块/句柄检查、`GetIfTable2`、`GetExtendedTcpTable/UdpTable`、SCM 服务、WTS 会话、启动项、IFEO） |
| `pulse-state` | 共享快照、60 秒定长环形缓冲、普通模式聚合与分组展开、专业模式 PPID 进程树、4 标签抽屉与用户/服务/详细信息视图模型 |
| `pulse-win32` | 无边框圆角窗口、Per-Monitor V2 DPI、双击消息分发、中文 IME 候选框跟随、系统托盘、剪贴板与按需 UAC |
| `pulse-ui` | `taffy` Flexbox 布局、安全 Direct2D/DirectWrite `Painter` 与 D2D 位图图标缓存、纯白/深色极简主题、虚拟滚动列表与折线图 |
| `pulse-app` | 主程序入口 |

## 快捷键

- `Ctrl+F`：聚焦顶部搜索框（支持按进程名、服务名、PID、端口号实时过滤）
- `Up` / `Down`：上下切换选中进程行
- `Enter`：展开/折叠应用组或父进程，或打开右侧专业检查器
- `Delete`：结束当前选中的进程
- `F5`：立即手动刷新当前视图
- `Esc`：依次关闭右键菜单、运行新任务弹窗、清空搜索或收起专业检查器

## 构建与测试

```bash
cargo test --workspace
cargo build --release
```

发布产物位于 `target/release/pulse.exe`。
