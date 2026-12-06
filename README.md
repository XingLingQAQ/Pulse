<div align="center">
  <img src="assets/pulse-icon.svg" width="84" height="84" alt="Pulse Icon" />
  <h1>Pulse</h1>
  <p>不到 1 MB 的原生 Windows 任务管理器，Rust + Direct2D 实现，不套浏览器。</p>
  <p>
    <img src="https://img.shields.io/badge/version-v0.1.0-111827?style=flat-square" alt="v0.1.0" />
    <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20%2F%20Server-1d4ed8?style=flat-square" alt="Windows 10/11 / Server" />
    <img src="https://img.shields.io/badge/lang-Rust-b45309?style=flat-square" alt="Rust" />
    <img src="https://img.shields.io/badge/binary-%3C%201%20MB-047857?style=flat-square" alt="< 1 MB" />
  </p>
</div>

## 为什么写 Pulse

Windows 11 自带的任务管理器越来越重，切个标签页常常要等一下；而用 Electron 或 WebView 套壳做的系统工具，自己先吃掉一两百 MB 内存，实在有点本末倒置。

写 Pulse 就是想要一个点开就用、后台挂托盘只占几 MB、顺手把查文件占用、查端口、清内存这些常用排障工具都收在一起的单文件程序。没有安装向导，也不依赖外部运行库。

## 能做什么

- **进程与详情**：普通模式按应用自动聚合占用，专业模式展开 PID、主监听端口和 PPID 进程树。右侧检查器可看概览、线程、句柄/端口、模块、环境变量，支持识别 Chromium/Edge/VS Code 子进程角色、校验数字签名、分析线程等待链（Wait Chain）、调节优先级与 CPU 亲和性、开启效率模式（EcoQoS）以及导出 `.dmp` 内存转储。
- **性能与历史回溯**：实时查看 CPU（总览与逻辑核心网格）、内存、磁盘、网络与 GPU/显存曲线。后台以轻量二进制环形文件记录最多 7 天历史，支持在 24 小时和 7 天视图中悬停查看当时最忙的前 3 个进程。
- **内存清理**：独立面板展示物理内存、提交内存和系统缓存占用。支持温和与深度两级清理（工作集、备用列表、物理页合并、系统缓存、已修改页落盘），可按内存阈值或定时自动清理，清理时跳过自身和系统关键进程。
- **文件/文件夹占用与端口**：支持选择文件、选择目录或直接拖放进来，一次查清哪个进程锁住了文件或把工作目录停在里面。端口视图支持按 `:80`、`:3000`、`:8080` 等常用端口快速过滤，也支持单独断开某条 TCP 连接而不杀进程，或一键刷新 DNS 缓存。
- **服务、启动项与用户**：查看和启停 Windows 服务，开关开机启动项，查看当前登录会话并执行断开或注销，查看高密度进程详细信息。
- **桌面浮窗与任务栏停靠**：独立的置顶监控条，提供极简胶囊、双行卡片（带快捷清理按钮）和 24px 微标条三种样式，可调透明度、自选显示项、全屏自动隐藏，也支持直接停靠到系统托盘左侧。
- **十字准星与 `Ctrl+K`**：按住标题栏的十字准星拖到任意桌面窗口上松手，就能直接定位对应进程；按 `Ctrl+K` 可直接用命令执行 `kill :port`、`lock <path>`、`svc start|stop|restart`、`clean mem`、`flush dns` 等操作。
- **关闭询问与默认管理员**：默认以管理员权限启动以便查看和清理系统级资源；点击关闭按钮时默认弹出确认框，可选择最小化到托盘（主动释放画布省内存）或直接退出，也可勾选记住选择或随时在设置页切回三态策略（每次询问 / 最小化到托盘 / 直接退出）。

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

## 体积与内存参考（v0.1.0）

- **发布体积**：单文件 `pulse.exe` 约 905 KB（`< 1 MB`），零外置运行库。
- **内存占用**：最小化到系统托盘并释放 Direct2D 画布后，专用工作集约 5 MB 左右；打开主窗口正常刷新时视列表规模与图标缓存而定。
- **兼容性**：桌面环境默认使用 Direct2D 硬件加速，在无独立显卡的 Windows Server 或远程桌面（RDP）环境下会自动回退到 Direct2D 软件光栅渲染。

## 自行编译

需要 Windows 10/11（`x86_64-pc-windows-msvc`）、Rust 工具链（Edition 2024）以及 Windows SDK（用于 `rc.exe` 嵌入图标与清单）。

```bash
cargo test --workspace
cargo build --release
```

编译完成后的单文件位于 `target/release/pulse.exe`。
