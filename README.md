<div align="center">
  <img src="assets/velt-icon.svg" width="84" height="84" alt="Velt Icon" />
  <h1>Velt</h1>
  <p>轻快、顺手的原生 Windows 任务管理器，约 1 MB 单文件，开箱即用。</p>
  <p>
    <a href="https://github.com/XingLingQAQ/Velt/releases/latest"><img src="https://img.shields.io/github/v/release/XingLingQAQ/Velt?style=flat-square&color=111827&label=release" alt="Latest Release" /></a>
    <img src="https://img.shields.io/badge/license-MIT-4b5563?style=flat-square" alt="MIT License" />
    <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20%2F%20Server-1d4ed8?style=flat-square" alt="Windows 10/11 / Server" />
    <img src="https://img.shields.io/badge/size-~1%20MB-047857?style=flat-square" alt="~1 MB" />
  </p>
</div>

## 界面预览

| 浅色进程页 | 独立内存清理面板 |
| :---: | :---: |
| ![进程页](docs/showcase/01-processes-light.png) | ![内存清理](docs/showcase/03-memory-cleaner-light.png) |

| 性能监控（CPU / 内存 / GPU） | 文件占用与端口速查 |
| :---: | :---: |
| ![性能页](docs/showcase/02-performance-light.png) | ![占用与端口](docs/showcase/04-hunter-ports-light.png) |

| 深色主题 | 桌面悬浮监控条 |
| :---: | :---: |
| ![深色模式](docs/showcase/05-dark-mode.png) | ![桌面浮窗](docs/showcase/06-floating-pill.png) |

## 下载与安装

前往 **[GitHub Releases](https://github.com/XingLingQAQ/Velt/releases/latest)** 下载最新版本，支持 **Windows 10 / Windows 11（x64 与 ARM64）** 及 Windows Server：

- **安装版（推荐）**：下载 `*-setup.exe`，提供简洁的安装向导、开始菜单快捷方式与标准系统卸载入口，并支持自动检查更新。
- **绿色免安装版**：下载 `*-x64.exe` 或 `*-arm64.exe`，单文件体积约 **1.0 MB**，无需安装任何运行库，双击即可直接运行。
- **权限说明**：Velt 默认以**普通用户权限**直接运行，启动不弹管理员提示；仅在需要结束受保护的系统进程或开启「替换系统任务管理器」等操作时，才会按需请求管理员权限。

## 为什么选择 Velt

- **打开即用，常驻省心**：原生编译单文件，冷启动快、后台常驻内存低，最小化到托盘后自动收缩界面缓存，日常挂在后台几乎感受不到负担。
- **常用排障收在一个窗口里**：查进程、看硬件性能、找文件被谁占用、查端口冲突、顺手清内存，不用在多个工具之间来回切换。
- **日常清爽，排查够细**：默认按应用分组展示，干净直观；需要深入定位时一键展开进程树、线程、句柄、模块与数字签名，也能按 `Ctrl+K` 直接输入命令操作。
- **兼容桌面与远程服务器**：支持硬件加速渲染，在没有独立显卡的服务器或远程桌面环境下也会自动平滑切换，字体清晰、响应流畅。

## 主要功能

- **进程管理与详情检查**：支持按应用分组与专业列表切换，可查看父子进程层级、浏览器/编辑器子进程用途、数字签名、打开的文件与环境变量；支持**按住 `Ctrl` 暂时冻结列表**方便点选，也支持从标题栏拖出**十字准星**直接定位任意桌面窗口对应的进程。可随时调整优先级、开启省电效率模式或导出转储文件。
- **性能监控与 7 天历史**：实时查看 CPU（总览与分核曲线）、内存、多块独立 GPU 与显存、多块硬盘的健康状态与温度、多网卡实时速率；后台自动记录最近 7 天趋势，在 24 小时和 7 天视图中悬停即可看到当时占用最高的前 3 个进程。
- **一键内存清理与全局热键**：直观展示物理内存与缓存占用，提供温和与深度两级清理（自动跳过系统关键进程）；支持**按内存阈值或定时自动清理**，也可在设置中绑定**全局快捷键**（如 `Ctrl+Alt+M`）随时清理。
- **文件占用与端口释放**：选择或直接拖入文件/文件夹，立刻查出哪个程序锁住了它；端口页支持按 `:80`、`:3000`、`:8080` 等常用端口快速筛选，支持不结束进程直接断开单条网络连接，以及一键刷新 DNS 缓存。
- **桌面浮窗与任务栏停靠**：提供极简胶囊、双行卡片（带快捷清理按钮）和紧凑微标条三种置顶监控样式，可自选显示指标、调节透明度、开启鼠标穿透或全屏自动隐藏；支持直接停靠到 **Windows 11 任务栏左侧或右侧**。
- **服务、启动项与用户会话**：直接管理 Windows 服务启停、开关开机自启项、查看当前登录会话，并支持**开机静默自启到托盘**。
- **个性化主题与异常提醒**：内置浅色、深色与**跟随系统自动切换**三种模式，提供多套预设与**自定义强调色**；内置资源异常监控，进程内存持续异常上涨或触发自定义规则时会及时提醒。

## 性能实测对比

以下单文件体积基于当前版本实测；启动耗时、内存与 CPU 占用数据采集自 Windows Server 2025（Intel Xeon Gold 6148 16 核 / 15.62 GB 内存）同机同负载基准测试，详细测试口径见 [实机基准报告](docs/showcase/BENCHMARK.md)：

| 对比项 | Velt | Windows 原生任务管理器 |
| :--- | :---: | :---: |
| **单文件体积** | **约 1.0 MB**（x64 1.00 MB / ARM64 883 KB，无外部依赖） | 5.30 MB |
| **冷启动耗时（3 次中位数）** | **146.8 ms** | 1935.9 ms |
| **开窗稳态专用内存 / 总工作集** | **28.25 MB / 61.50 MB** | 53.70 MB / 128.29 MB |
| **最小化 5 秒后总工作集** | **7.85 MB** | 144.69 MB |
| **静置 10 秒 CPU 均值** | **1.36%** | 5.14% |

## 常用快捷键与命令行

| 快捷键 / 参数 | 说明 |
| :--- | :--- |
| `Ctrl+K` | 打开或关闭命令面板（支持 `kill :端口`、`lock <路径>`、`clean mem`、`flush dns` 等） |
| `Ctrl+F` | 聚焦顶部搜索框（支持搜进程名、`:端口` 或直接输入路径查占用） |
| 按住 `Ctrl` | 暂时冻结进程列表刷新，避免列表跳动影响点选 |
| `Up` / `Down` | 上下切换选中项 |
| `Enter` | 展开或折叠应用分组，或打开右侧详情检查器 |
| `Delete` | 结束当前选中的进程 |
| `Ctrl+C` / `Ctrl+Shift+C` | 复制选中进程名称 / 完整路径 |
| `F5` | 立即手动刷新当前视图 |
| `Esc` | 关闭当前弹窗/菜单、清空搜索或收起详情面板 |
| 全局内存清理热键 | 可在「设置」中自由绑定（例如 `Ctrl+Alt+M`），在任意界面一键清理内存 |
| `velt.exe --recover-taskmgr` | 若曾开启替换系统任务管理器，运行此命令可一键恢复 Windows 原生任务管理器 |

更多使用技巧、数据存储位置与排障方式，请查阅 **[使用说明](docs/user-guide.md)**。

## 参与贡献与源码构建

如果你希望自行编译、提交改进或了解项目代码规范，请阅读 **[贡献指南](CONTRIBUTING.md)**。

```bash
# 本地开发运行
cargo run -p velt-app

# 运行全量测试
cargo test --workspace

# 编译发布版本（输出至 target/release/velt.exe）
cargo build --release
```

欢迎通过 GitHub **Issue** 反馈问题与建议，或直接提交 **Pull Request**。

## 社区交流

- [LINUX DO](https://linux.do) — 欢迎交流反馈与使用心得

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。
