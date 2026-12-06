<div align="center">
  <img src="assets/pulse-icon.svg" width="84" height="84" alt="Pulse Icon" />
  <h1>Pulse</h1>
  <p>不到 1 MB 的原生 Windows 任务管理器，Rust + Direct2D 实现，开箱即用。</p>
  <p>
    <img src="https://img.shields.io/badge/version-v0.1.20-111827?style=flat-square" alt="v0.1.20" />
    <img src="https://img.shields.io/badge/license-MIT-4b5563?style=flat-square" alt="MIT License" />
    <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20%2F%20Server-1d4ed8?style=flat-square" alt="Windows 10/11 / Server" />
    <img src="https://img.shields.io/badge/lang-Rust-b45309?style=flat-square" alt="Rust" />
    <img src="https://img.shields.io/badge/binary-%3C%201%20MB-047857?style=flat-square" alt="< 1 MB" />
  </p>
</div>

## 为什么选择我们

- **点开就用，不拖系统后腿**：Windows 自带任务管理器越来越重，冷启动常常要等接近两秒；Pulse 是不到 1 MB 的单文件程序，无安装向导、零外部运行库依赖，实测冷启动中位数 **146.8 ms**，最小化后总工作集仅 **7.85 MB**。
- **把常用排障工具收在一个窗口里**：不用再为了查文件被谁锁住、查哪个进程占了 `:3000` 端口、或者顺手清一下内存而反复切多个第三方工具。
- **日常够简，专业够深**：默认模式按应用聚合展示，界面干净克制；需要深入排查时一键切到专业模式，直接看 PPID 进程树、线程等待链、数字签名、模块与环境变量，也能随时用 `Ctrl+K` 命令面板快速执行操作。
- **桌面与无显卡服务器通吃**：默认采用 Direct2D 硬件加速，在无独立显卡的 Windows Server 或远程桌面（RDP）环境下会自动回退到 Direct2D 软件光栅渲染，依然保持 ClearType 清晰字体与流畅响应。

## 界面实机截图

| 浅色进程页 | 独立内存清理面板 |
| :---: | :---: |
| ![进程页](docs/showcase/01-processes-light.png) | ![内存清理](docs/showcase/03-memory-cleaner-light.png) |

| 浅色性能监控（CPU / 内存 / GPU） | 占用与端口速查 |
| :---: | :---: |
| ![性能页](docs/showcase/02-performance-light.png) | ![占用与端口](docs/showcase/04-hunter-ports-light.png) |

| 暗黑主题（电光蓝强调色） | 桌面悬浮监控条 |
| :---: | :---: |
| ![暗黑模式](docs/showcase/05-dark-mode.png) | ![桌面浮窗](docs/showcase/06-floating-pill.png) |

## 核心功能

- **进程与检查器**：普通模式按应用聚合占用，专业模式展开 PID、主监听端口与 PPID 进程树。右侧检查器支持概览、线程、句柄/端口、模块、环境变量，支持识别 Chromium/Edge/VS Code 子进程角色、校验数字签名、分析线程等待链（Wait Chain）、调节优先级与 CPU 亲和性、开启效率模式（EcoQoS）以及导出 `.dmp` 内存转储。
- **性能与 7 天历史回溯**：实时查看 CPU（总览与逻辑核心网格）、内存、磁盘、网络与 GPU/显存曲线。网络页按网卡逐张采样，支持下拉切换「全部 / 仅物理 / 单张网卡」，并可在单卡波形与多卡叠加之间切换。后台以轻量二进制环形文件记录最多 7 天历史，支持在 24 小时和 7 天视图中悬停查看当时最忙的前 3 个进程。
- **内存清理**：独立面板展示物理内存、提交内存和系统缓存占用。支持温和与深度两级清理（工作集、备用列表、物理页合并、系统缓存、已修改页落盘），可按内存阈值或定时自动清理，清理时跳过自身和系统关键进程。
- **文件/文件夹占用与端口**：支持选择文件、选择目录或直接拖放进来，查清哪个进程锁住了文件或把工作目录停在里面。端口视图支持按 `:80`、`:3000`、`:8080` 等常用端口快速过滤，也支持单独断开某条 TCP 连接而不杀进程，或一键刷新 DNS 缓存。
- **服务、启动项与用户**：查看和启停 Windows 服务，开关开机启动项，查看当前登录会话并执行断开或注销，查看高密度进程详细信息。
- **桌面浮窗与任务栏停靠**：独立的置顶监控条，提供极简胶囊、双行卡片（带快捷清理按钮）和 24px 微标条三种样式，可调透明度、自选显示项、全屏自动隐藏，也支持直接停靠到系统托盘左侧。
- **十字准星与 `Ctrl+K`**：按住标题栏的十字准星拖到任意桌面窗口上松手，就能直接定位对应进程；按 `Ctrl+K` 可直接用命令执行 `kill :port`、`lock <path>`、`svc start|stop|restart`、`clean mem`、`flush dns` 等操作。
- **关闭询问与三态策略**：点击关闭按钮时默认弹出确认框，可选择最小化到托盘或直接退出，也可勾选记住选择或随时在设置页切换「每次询问 / 最小化到托盘 / 直接退出」。

## 与 Windows 原生任务管理器实机对比

在 Windows Server 2025 Datacenter（Intel Xeon Gold 6148 16C / 15.62 GB RAM）同机同负载下实测，详细方法见 [实机基准报告](docs/showcase/BENCHMARK.md)：

| 对比项 | Pulse v0.1.0 | Windows 原生 Taskmgr.exe |
| :--- | :---: | :---: |
| **单文件体积** | **905.5 KB**（零外部依赖） | 5.30 MB |
| **冷启动耗时（3 次中位数）** | **146.8 ms** | 1935.9 ms |
| **开窗稳态专用内存 / 总工作集** | **28.25 MB / 61.50 MB** | 53.70 MB / 128.29 MB |
| **最小化 5 秒后总工作集** | **7.85 MB** | 144.69 MB |
| **静置 10 秒 CPU 均值** | **1.36%** | 5.14% |

## 常用快捷键与命令行参数

| 快捷键 / 参数 | 说明 |
| :--- | :--- |
| `Ctrl+K` | 打开或关闭命令面板 |
| `Ctrl+F` | 聚焦顶部搜索框（支持进程名、`:端口`、路径查占用） |
| `Up` / `Down` | 上下切换选中行 |
| `Enter` | 展开或折叠应用组，或打开右侧检查器 |
| `Delete` | 结束当前选中的进程 |
| `F5` | 立即手动刷新当前视图 |
| `Esc` | 关闭当前弹窗/菜单、清空搜索或收起检查器 |
| `pulse.exe --recover-taskmgr` | 若曾启用接管系统任务管理器（IFEO），运行此命令可一键恢复原生 `taskmgr.exe` |

更细的设置项和排障说明见 [使用说明](docs/user-guide.md)。

## 开发与构建指南

### 环境要求

- **操作系统**：Windows 10 / Windows 11 / Windows Server（`x86_64-pc-windows-msvc`）
- **Rust 工具链**：支持 Rust Edition 2024 的较新版本（`rustup update stable`）
- **Windows SDK**：安装 Visual Studio Build Tools（MSVC C++ 生成工具与 Windows 10/11 SDK，提供 `rc.exe` 用于编译资源与清单）

### Workspace 目录结构

| Crate | 职责说明 |
| :--- | :--- |
| `crates/pulse-core` | Windows 系统遥测与底层控制（`NtQuerySystemInformation`、CPU/内存/GPU/网络采样、进程与服务控制、内存清理、文件占用与端口查询），纯后端无 UI 依赖 |
| `crates/pulse-state` | 快照状态管理、60 秒固定容量环形缓冲、应用聚合与 PPID 进程树构建、过滤与排序逻辑 |
| `crates/pulse-win32` | 无边框圆角 Win32 主窗口、Per-Monitor V2 DPI 适配、托盘图标与悬浮窗窗口、IME 候选框定位、IFEO 与按需提权 |
| `crates/pulse-ui` | 基于 `taffy` Flexbox 布局与 Direct2D / DirectWrite 绘制管线（硬件优先 + 软件光栅自动回退）、浅/暗双主题、虚拟化列表与图表 |
| `crates/pulse-app` | 二进制入口，负责串联 `pulse-win32`、`pulse-ui`、`pulse-state` 与 `pulse-core` |

### 本地开发、测试与发布构建

```bash
# 本地开发运行（Debug 模式不嵌入 UAC 清单，免弹窗直接调试）
cargo run -p pulse-app

# 运行全量单元测试（同样无需提权）
cargo test --workspace

# 编译 Release 单文件（仅 Release 构建会自动嵌入 pulse.manifest 管理员权限清单）
cargo build --release
```

Release 编译产物位于 `target/release/pulse.exe`。

### 参与贡献

欢迎通过 GitHub **Issue** 反馈 Bug、兼容性问题或提出功能建议，也欢迎直接提交 **Pull Request**：
- 提交代码前请先运行 `cargo fmt --all` 与 `cargo test --workspace`，确保格式统一且测试全部通过；
- 尽量保持核心 Crate 边界清晰，避免引入不必要的第三方依赖，确保单文件体积可控。

## 友链 / 社区交流

- [LINUX DO](https://linux.do) — 欢迎在社区交流反馈与使用心得

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。
