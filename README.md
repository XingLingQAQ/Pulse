<p align="center">
  <img src="assets/pulse-icon.svg" width="96" height="96" alt="Pulse Icon" />
</p>

# Pulse

极简、原生、低占用的 Windows 任务管理器替代工具（Rust + `windows-rs` + `taffy` + Direct2D / DirectWrite）。

## 核心特性

- **极致轻量**：单文件发布体积 `< 1 MB`（目标 `< 4 MB`）；事件驱动按需重绘，空闲 CPU 接近 `0%`；最小化到系统托盘主动释放 Direct2D 画布以压缩常驻内存。
- **桌面与服务器通吃**：桌面环境优先 Direct2D 硬件加速，无独显 Windows Server / RDP 自动回退 Direct2D 软件光栅，ClearType 锐利中文显示。
- **三栏原生 Win11 标题栏与运行新任务**：左侧页标题 + 实时 CPU/内存胶囊、居中 380px 搜索框（支持 `Ctrl+F` 与中文 IME 候选框跟随）、右侧 `+ 运行新任务` 弹窗（`ShellExecuteW` 支持可选管理员提权）与贴边原生控制按钮。
- **真实应用图标与原生级名称/状态**：基于后台异步线程非阻塞提取 32-bit RGBA 应用图标，优选非工具/非隐藏顶层主窗口及 UWP `ApplicationFrameHost` 真实页面标题，并对 Chromium/Edge/Electron/VS Code 无窗口子进程解析 `--type=` 中文角色（`GPU 进程`、`网络服务`、`音频服务`、`渲染进程`等）；新增独立 `状态` 列（`效率模式` / `已挂起` / `无响应`）；支持双击应用组/父进程展开折叠、双击叶子进程直接打开 360px 专业检查器。
- **普通 / 专业双模式与 4 标签检查器**：
  - **普通模式**：自动聚合同名应用子进程 CPU/内存/磁盘占用，支持按应用/后台/高占用筛选、排序与分组展开查看子进程。
  - **专业模式**：展开 PID 与主监听端口列、PPID 进程树视图与右侧 360px 4 标签检查器（`概览`、`线程`、`句柄/端口`、`模块`），支持命令行复制、打开目录、优先级/CPU 核心亲和性调整、挂起/恢复与结束进程树。
- **完整系统管理视图**：覆盖 `进程`、`性能`（60 秒环形缓冲折线图与分段胶囊切换逻辑核心网格）、`启动应用`（非破坏性 `StartupApproved` 开关）、`用户`（WTS 会话聚合与断开/注销）、`详细信息`（高密度平铺与架构/描述展示）、`服务`（SCM 服务枚举与启动/停止/重启）、`占用与端口`（`文件占用` + `端口与网络` 双视图一体化工作台）及底部居中排版的 `设置`（浅色/深色主题、采样频率、托盘行为、IFEO 接管 `taskmgr.exe` 与渲染引擎切换）。
- **极简交互与 60fps 滚动体验**：持久化 Direct2D 笔刷与虚线 `ID2D1StrokeStyle`、DWrite 文本宽度缓存、`D2D1_PRESENT_OPTIONS_IMMEDIATELY` 立即呈现、视图缓存与视口裁剪保证长列表 60fps 丝滑滚动；动画期间按需启用 `timeBeginPeriod(1)` + `10ms` 定时器并基于真实 `dt` 指数衰减插值（收敛即 `KillTimer` + `timeEndPeriod(1)`，静止接近 `0%` CPU）。
- **v4 高级诊断与系统治理**：
  - **一体化「占用与端口」页面**：顶部平滑分段滑块切换 `文件占用` 与 `端口与网络`；支持 `选择文件` / `选择文件夹` 原生对话框、多文件与文件夹全量拖放、多路径/引号解析、目录内文件 + 进程映像 + PEB 工作目录（`cwd`）联合检测及权限不足中文提示；端口视图支持 `:80`/`:443`/`:3000`/`:5173`/`:8080`/`:5432`/`:6379` 常用端口一键过滤与释放，并与 `Ctrl+K` 的 `lock <path>`、`kill :port` 联动。
  - **进程深度取证与治理**：5 标签专业检查器新增 `环境`（PEB 实时读取 CWD 与环境变量）、`WinVerifyTrust` 数字签名与非常规系统目录异常校验、`Wait Chain` 线程等待链/死锁分析、EcoQoS 效率模式、工作集瘦身与 `dbghelp.dll` 内存转储（`.dmp`）。
  - **性能进阶与动态托盘**：CPU 卡片头部内置 `总览 | 逻辑核心 (N)` 原生分段胶囊控件与自适应多列核心网格（支持滚轮平滑滚动）、DXGI/PDH GPU 与显存监控、进程启动/退出 2 秒生命周期短闪、16×16 实时双柱动态托盘图标。
  - **`Ctrl+K` 命令面板与自动规则 (Watchdog)**：支持 `kill :port`、`lock <path>`、`svc start|stop|restart`、`eco`、`trim`、`clean mem`、`clean mem deep`、`flush dns`、`theme`、`elevate` 与模糊跳转；支持本地持久化自动优先级/EcoQoS/内存告警规则。
- **v5 系统治理、悬浮监控与历史回溯**：
  - **Mem Reduct 级原生内存清理**：动态申请 `SeProfileSingleProcessPrivilege` / `SeIncreaseQuotaPrivilege`，支持「温和」（工作集 + 低优先级备用列表 + 物理页合并去重）与「深度」（含全量备用列表 + 系统文件缓存 + 已修改页落盘）两级清理、Toast 战果播报，以及 Watchdog 物理内存自动温和清理阈值（关闭 / 80% / 85% / 90%，5 分钟冷却）。
  - **极简桌面悬浮占用条 (Floating Monitor Pill)**：独立无边框置顶 Direct2D 圆角小窗（`WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`），单行等宽防抖显示 `CPU · MEM · 网速 (· GPU)`，支持拖拽贴边吸附、双击呼出/隐藏主窗口、右键快捷菜单、前台全屏自动隐藏与设置/托盘一键开关。
  - **十字准星查窗口、窗口控制与网络治理**：顶部标题栏十字准星按住拖拽到桌面任意窗口松手即锁定对应进程并打开专业检查器；带顶层窗口进程支持右键「置顶 / 取消置顶窗口」与「拉回屏幕居中」；端口列表支持右键「断开此 TCP 连接」（`SetTcpEntry` 不杀进程）与一键 `DnsFlushResolverCache` 刷新 DNS 缓存。
  - **轻量历史回溯与 TaskMgr 安全恢复**：零重依赖二进制环形记录器（`%APPDATA%\Pulse\history.bin`，最多 7 天 / 10,080 条），性能页提供 `24 小时 | 7 天` 双曲线回溯与悬停/点击查看当时 Top 3 繁忙进程；支持 `pulse.exe --recover-taskmgr` 一键安全恢复原生任务管理器，并在 IFEO 接管初始化异常时自动回退拉起 `taskmgr.exe`。
- **v6 权限、自定义 Direct2D 菜单、浮窗重塑与独立「内存清理」面板**：
  - **默认管理员权限清单**：`crates/pulse-app/pulse.manifest` 通过 `RT_MANIFEST` 编译嵌入 `pulse.exe`（`requireAdministrator` + Per-Monitor V2 DPI + Win10/11 兼容），测试集仍可免 UAC 直接跑通；设置页清晰展示「当前权限：管理员（已提权）」状态。
  - **自定义 Direct2D 托盘/浮窗右键菜单**：彻底替换原生 `TrackPopupMenu`，独立圆角无边框 D2D 悬浮菜单窗口（带实时 `CPU · MEM` 状态头、勾选态、`IDC_HAND` 悬停高亮、失焦/`Esc` 即时关闭、显示器 `rcWork` 边界钳制）。
  - **桌面浮窗 3 套样式与透明度调节**：支持 `极简胶囊 (Compact)`、`双行卡片 (Card)`（含悬停快捷「清理」微按钮）与 `24px 微标条 (Micro)`，搭配 `100% / 92% / 82% / 72%` 分层透明度、分项指标开关及三段状态色指示点（正常强调色 / `>75%` 琥珀 / `>90%` 珊瑚红）。
  - **全局视觉自定义**：支持 `极简纯白 / 曜石深黑` 主题、4 套强调色（`纯黑白 / 电光蓝 / 翡翠绿 / 博朗朱橙`）、3 档列表行密度（`28px / 34px / 40px`）与 `95% / 100% / 110%` DirectWrite 实时字号缩放，全部持久化至 `settings.json`。
  - **独立 Mem Reduct 风格「内存清理」面板**：侧边栏独立入口，基于 `GetPerformanceInfo` 实时展示物理内存、提交内存与系统缓存/内核池三栏全景，配 6 项可勾选清理区域矩阵、快捷预设胶囊、阈值/定时自动清理策略与最近清理日志；清理进程工作集时自动跳过 Pulse 自身与系统 PID 并全入口异步执行，彻底避免界面换出卡顿。
  - **零延迟滚轮、任务栏停靠浮窗与真实 TCP EStats 进程网速**：`WM_MOUSEWHEEL` 改为与拖动滚动条一致的零延迟即时滚动（支持触控板小刻度）；浮窗支持「固定到任务栏显示」（自动停靠系统托盘左侧并随屏幕/任务栏变化重对齐）；全部表格表头列标题水平居中；系统级网络兼容物理与活动虚拟网卡（仅排除 Loopback、Tunnel 与 Filter 驱动），并通过原生 `GetExtendedTcpTable` + `SetPerTcpConnectionEStats` / `GetPerTcpConnectionEStats` 实时点亮每进程「网络」速率列。

## Workspace 结构

| Crate | 职责 |
| :--- | :--- |
| `pulse-core` | Windows 底层采集与控制（`NtQuerySystemInformation`、进程扩展元数据与图标提取、线程/模块/句柄检查、`GetIfTable2`、`GetExtendedTcpTable/UdpTable`、SCM 服务、WTS 会话、启动项、IFEO） |
| `pulse-state` | 共享快照、60 秒定长环形缓冲、普通模式聚合与分组展开、专业模式 PPID 进程树、4 标签抽屉与用户/服务/详细信息视图模型 |
| `pulse-win32` | 无边框圆角窗口、Per-Monitor V2 DPI、双击消息分发、中文 IME 候选框跟随、系统托盘、剪贴板与按需 UAC |
| `pulse-ui` | `taffy` Flexbox 布局、安全 Direct2D/DirectWrite `Painter` 与 D2D 位图图标缓存、纯白/深色极简主题、虚拟滚动列表与折线图 |
| `pulse-app` | 主程序入口 |

## 快捷键

- `Ctrl+K`：打开 / 关闭居中悬浮命令面板
- `Ctrl+F`：聚焦顶部搜索框（支持进程名、服务名、`:端口`、文件路径查占用）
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
