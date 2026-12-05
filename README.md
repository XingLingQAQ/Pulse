# Pulse

极简、原生、低占用的 Windows 任务管理器替代工具（Rust + `windows-rs` + `taffy` + Direct2D / DirectWrite）。

## 设计目标

- **单文件体积**：`< 4 MB`
- **内存占用**：窗口打开 `10–25 MB`，最小化到托盘主动释放 D2D 画布后 `3–6 MB`
- **渲染策略**：桌面优先 Direct2D 硬件加速；无独显 Windows Server / RDP 自动回退软件光栅；事件驱动按需重绘
- **双模式体验**：「普通模式」清爽直觉、自动聚合子进程；一键切换「专业模式」展开进程树、端口反查、句柄解锁与 P/E 核亲和性控制

## Workspace 结构

| Crate | 职责 |
| :--- | :--- |
| `pulse-core` | Windows 底层采集与进程控制（`NtQuerySystemInformation`、CPU/内存、结束进程等） |
| `pulse-state` | 双缓冲快照、60 秒定长环形缓冲、普通模式聚合与专业模式进程树 |
| `pulse-win32` | 无边框圆角窗口、多屏 DPI、中文 IME 跟随、系统托盘与 IFEO 接管 |
| `pulse-ui` | `taffy` Flexbox 布局、安全 Direct2D/DirectWrite `Painter`、纯白/深色极简主题 |
| `pulse-app` | 主程序入口 |

## 构建与运行

```bash
cargo build --release
cargo run -p pulse-app
```
