# Pulse 多网卡适配 — 开发计划

版本：草案 v1（2026-12-06）
范围：`crates/pulse-core`、`crates/pulse-state`、`crates/pulse-ui`，外加构建环境底座（`C:\rustZ\envs`）

---

## 1. 现状与问题

当前实现（`crates/pulse-core/src/net.rs:40-81`）是"全局聚合 + 单标签"：

| 行为 | 代码位置 | 现状 |
| --- | --- | --- |
| 采集 | `GetIfTable2` 全表遍历 | 每个 tick 一次，遍历全部 `MIB_IF_ROW2` |
| 过滤 | `OperStatus == Up`，排除 `IF_TYPE_SOFTWARE_LOOPBACK(24)`、`IF_TYPE_TUNNEL(131)`、`FilterInterface` 位 | 虚拟网卡（vEthernet / WSL / VMware / USB 共享）**未被排除** |
| 吞吐 | 对全部合格行 `InOctets` / `OutOctets` 求和 | 多网卡时是**合计值**，无归属 |
| 网卡名 | `first_hw.or(first_any)`，即表内首个带 `HardwareInterface` 位的行（`net.rs:77-79`） | 纯展示标签，与流量、默认路由无关；顺序随插拔变化 |
| 状态层 | `net_history` 单条 60 秒环形缓冲（`pulse-state/src/lib.rs:400`） | 只有一条聚合曲线 |
| UI | `网络 · {net_adapter_name}`（`pulse-ui/src/lib.rs:4909`） | 无选择器、无展开列表 |

由此产生 4 个具体缺陷：

1. **无法区分网卡**：双网卡同跑时只能看到合计带宽。
2. **重复计数**：虚拟网卡与底层物理网卡各计一次（单测 `physical_and_virtual_adapters_count_while_filters_are_excluded` 明确把 `vEthernet (Hyper-V)` 计入总量），显示吞吐偏高。
3. **切换瞬态失真**：基线是单一合计数，拔卡/停卡时总和下降，`saturating_sub` 令速率瞬时归零；新接口 Up 且带较大生命周期计数时又会出现一帧尖峰。
4. **文档与实现不一致**：`docs/backend_phase2_spec.md:44` 写"取流量最大或首个活跃网卡"，代码里没有"流量最大"这一步。

---

## 2. 目标与非目标

**目标**

- 按网卡（`InterfaceLuid`）独立采样，输出每张卡的 rx/tx 速率、链路速率、是否默认路由。
- 修复虚拟网卡重复计数，默认口径为"物理网卡合计"，与虚拟网卡分开展示。
- 修复切换瞬态：每张卡独立基线、独立 `elapsed`，新卡首帧为 0 而不是尖峰。
- 支持视图切换：全部 / 仅默认路由 / 指定单卡；选择结果可持久化。
- 保持零新增第三方 crate，release 二进制仍 < 4 MB，1 秒 tick 的开销增量 < 1 ms。

**非目标（本期不做）**

- 不做网卡启停、优先级调整、路由修改等系统写操作（只读监控）。
- 不做按网卡拆分的进程级流量归属——列为可选阶段 P4，因为 TCP EStats 不携带网卡信息，只能靠本地地址反查，成本高且不覆盖 UDP/QUIC。
- 不做有线/无线自动优选或链路聚合，Windows 自身的路由与跃点决定实际出口。

---

## 3. 环境底座：全部落在 `C:\rustZ\envs`

### 3.1 现状核对（已实测）

- `rustc` / `cargo` / `rustup`：**未安装**（`%USERPROFILE%\.cargo`、`.rustup` 均不存在）。
- MSVC 链接器 / Windows SDK：**未安装**（无 `link.exe`、`cl.exe`，无 `Windows Kits`）。
- `C:\rustZ\envs`：已存在，空目录。
- `C:\rustZ\Pulse\target`：不存在（此机从未构建）。
- 网络：`static.rust-lang.org`、`win.rustup.rs`、`static.crates.io` 均 200，无需代理。
- 磁盘：C: 剩余 128.5 GB，充足。
- `git`：`C:\Program Files\Git\cmd\git.exe` 可用；`winget` 可用。

### 3.2 目录布局

```
C:\rustZ\envs\
├─ rustup\        RUSTUP_HOME —— toolchain 本体与下载缓存
├─ cargo\         CARGO_HOME  —— registry 缓存、cargo\bin\rustc.exe
├─ target\        CARGO_TARGET_DIR —— 全 workspace 构建产物
├─ msvc\          VS Build Tools 目标安装路径（尽量，见 3.5）
├─ downloads\     安装包留档（rustup-init.exe、VS 引导器）
├─ activate.ps1   一次性注入全部变量（含 VsDevCmd）
└─ README.md      版本台账：rustc 版本、MSVC 版本、安装日期
```

对应环境变量：

| 变量 | 值 | 持久化方式 |
| --- | --- | --- |
| `RUSTUP_HOME` | `C:\rustZ\envs\rustup` | 用户级 `setx`，一次 |
| `CARGO_HOME` | `C:\rustZ\envs\cargo` | 用户级 `setx`，一次 |
| `CARGO_TARGET_DIR` | `C:\rustZ\envs\target` | **只在 `activate.ps1` 里设**，不用 `setx`（避免影响其他项目） |
| `Path` | 前置 `C:\rustZ\envs\cargo\bin` | `activate.ps1` |

### 3.3 安装步骤（待执行）

```powershell
# 1) 目录骨架
'rustup','cargo','target','msvc','downloads' |
  ForEach-Object { New-Item -ItemType Directory -Force "C:\rustZ\envs\$_" | Out-Null }

# 2) rustup 离线安装器（不写 PATH，避免污染，全靠 activate.ps1）
Invoke-WebRequest 'https://win.rustup.rs/x86_64' -OutFile 'C:\rustZ\envs\downloads\rustup-init.exe'
$env:RUSTUP_HOME = 'C:\rustZ\envs\rustup'
$env:CARGO_HOME  = 'C:\rustZ\envs\cargo'
& 'C:\rustZ\envs\downloads\rustup-init.exe' -y --no-modify-path --profile minimal --default-toolchain none

# 3) 工具链：最低要求 msvc + rustfmt + clippy
#    edition 2024 要求 rustc >= 1.85；实际版本以安装结果为准，随后写进 rust-toolchain.toml 固定
& 'C:\rustZ\envs\cargo\bin\rustup.exe' toolchain install stable-x86_64-pc-windows-msvc `
    --profile minimal --component rustfmt,clippy

# 4) MSVC 生成工具（项目规定 msvc 目标，必须有 link.exe）
winget install --id Microsoft.VisualStudio.2022.BuildTools `
  --accept-package-agreements --accept-source-agreements `
  --override "--installPath C:\rustZ\envs\msvc --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended --quiet --wait --norestart"
```

### 3.4 激活脚本 `C:\rustZ\envs\activate.ps1`

```powershell
$env:RUSTUP_HOME      = 'C:\rustZ\envs\rustup'
$env:CARGO_HOME       = 'C:\rustZ\envs\cargo'
$env:CARGO_TARGET_DIR = 'C:\rustZ\envs\target'
$env:Path = "C:\rustZ\envs\cargo\bin;$env:Path"

# 注入 MSVC 环境（vswhere 定位，兼容自定义安装路径）
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
if (Test-Path $vswhere) {
  $vs = & $vswhere -latest -products * `
        -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
  if ($vs) {
    cmd /c "`"$vs\Common7\Tools\VsDevCmd.bat`" -arch=amd64 -host_arch=amd64 >nul && set" |
      ForEach-Object { if ($_ -match '^(.*?)=(.*)$') { Set-Item "env:$($matches[1])" $matches[2] } }
  }
}
```

### 3.5 必须说清的一条限制

**MSVC 与 Windows SDK 无法 100% 强制搬进 `C:\rustZ\envs`。** Build Tools 本体支持 `--installPath`，但 Windows SDK 与部分共享组件（.NET、VC 运行库）由各自安装器决定落点，通常会写回 `C:\Program Files (x86)\Windows Kits`。

两条路：

- **推荐**：接受 SDK 在默认位置，`envs\msvc` 只装 IDE/编译器本体；`activate.ps1` 用 `VsDevCmd.bat` 注入真实路径，脚本体不写死。
- **不推荐**：改用 `llvm-mingw` + `x86_64-pc-windows-gnu` 做到 100% 隔离。会偏离 `AGENTS.md` 规定的 msvc 目标，`windows` crate 的导入库与调试信息行为都会变，且 release 体积不好控。

### 3.6 验证与磁盘预算

```powershell
. C:\rustZ\envs\activate.ps1
rustc -Vv                      # 期望 host: x86_64-pc-windows-msvc
cargo -V
Test-Path C:\rustZ\Pulse\target   # 期望 False —— 产物全在 envs\target
```

预算：toolchain + registry 约 2 GB（随 crate 缓存增长到 5 GB），`envs\target` debug 约 2–3 GB，Build Tools 约 4–6 GB。合计预留 15 GB，C: 现有 128.5 GB 够用。

### 3.7 仓库侧配套

新增 `rust-toolchain.toml`（会改变其他贡献者的行为，属预期）：

```toml
[toolchain]
channel  = "stable"          # 安装后回填为具体版本号，例如 1.9x.0
components = ["rustfmt", "clippy"]
targets  = ["x86_64-pc-windows-msvc"]
profile  = "minimal"
```

`Cargo.toml` 不改；`target` 已在 `.gitignore` 中。

---

## 4. 代码开发计划

### P0 基线固化（0.5 天）

- 用新环境跑通 `cargo build --workspace` 与 `cargo test --workspace`，记录 release 体积基线。
- 记录 `GetIfTable2` + `EStats` 单次耗时（临时 `Instant` 打点，不入库），作为后续性能对照。
- 产出：`docs/multi_nic_baseline.md`（体积、tick 耗时、单测数量）。

### P1 core：按网卡采样（1.5 天）

改动集中在 `crates/pulse-core/src/net.rs`，不新增文件依赖。

关键设计——**每卡独立基线与独立 `elapsed`**，这是修掉瞬态失真的核心：

```rust
struct AdapterBaseline { rx: u64, tx: u64, at: Instant }

pub(super) struct AdapterSample {
    luid: u64,            // InterfaceLuid.Value
    index: u32,           // InterfaceIndex
    description: String,  // MIB_IF_ROW2.Description，驱动描述
    alias: String,        // MIB_IF_ROW2.Alias，"以太网" / "WLAN"
    mac: [u8; 8],         // PhysicalAddress，用于跨重启指纹匹配
    kind: AdapterKind,    // Physical | Virtual | Tunnel | Loopback
    oper_up: bool,
    is_default_route: bool,
    rx_bps: u64,          // 本卡速率
    tx_bps: u64,
    link_speed_bps: u64,  // Receive/TransmitLinkSpeed 取大者
}
```

- 名称一次取两个字段：`Alias`（用户友好名）优先，空则退 `Description`。这两个字段都在 `MIB_IF_ROW2` 里，**不需要 `GetAdaptersAddresses`、不需要新增 API**。
- 虚拟网卡判定：`HardwareInterface` 位为 0，或 `Type` 属于虚拟类型，或 `Description` 命中已知虚拟前缀（`vEthernet`、`WSL`、`VMware`、`VirtualBox`、`Hyper-V`、`TAP-Windows`），或带 `EndPointInterface` 位 → 标 `Virtual`。物理判定反过来必须以 `HardwareInterface == 1` 为准，不再用"首个"。
- 默认路由：`GetIpForwardTable2(AF_INET)` 中取 `0.0.0.0/0` 且 `NextHop` 非零、`RouteMetric + InterfaceMetric` 最小的一条，其 `InterfaceLuid` 即主网卡。**若 `windows 0.62` 未导出该函数**，退化为 `GetBestInterfaceEx(1.1.1.1)`；两者都不可行时退化为"物理网卡中 rx+tx 最大者"，并在代码注释标明这是启发式。
- 保留聚合字段做兼容：`NetSample { total_rx_bps, total_tx_bps, primary, adapters }`，`total_*` 默认只合计 `Physical`（口径修正），`adapters` 全量。
- 实现要点：`GetIfTable2` 的表按 `InterfaceLuid` 索引；每 tick 结束后清理已消失 LUID 的基线，避免泄漏（表内 LUID 数量通常 < 20）。
- 新增 `AdapterKind` 到 `pulse-core`，`SystemSummary` 增加 `adapters: Vec<AdapterSample>`；`net_adapter_name` 保留（= 主网卡别名），避免 UI 大面积改动。

单测（追加到 `net/tests.rs`）：per-card 速率、LUID 消失后基线清理、新卡首帧为 0、虚拟卡不计入 `total_*`、默认路由挑选、计数器回绕、`Alias` 为空时退化、表为空。

### P2 state：多卡视图与历史（0.5 天）

`crates/pulse-state/src/lib.rs`：

```rust
pub struct AdapterView {
    pub key: AdapterKey,        // mac + alias 指纹
    pub alias: String,
    pub kind: AdapterKind,
    pub rx_mbps: f32,
    pub tx_mbps: f32,
    pub is_default: bool,
    pub history: RingBuffer<60>, // 该卡 rx+tx 的 60 秒曲线
}

pub adapters: Vec<AdapterView>,   // 上限 32，按 (物理优先, 默认路由优先, 速率降序) 排序
pub net_scope: NetScope,          // All | PhysicalOnly(默认) | Adapter(AdapterKey)
```

- 卡消失时保留 3 个 tick 再从列表移除，避免插拔闪烁。
- 切换 `net_scope` 不清空历史；单卡模式读该卡的 `history`。
- `AdapterKey` 用 MAC + alias 指纹而非 LUID：LUID 跨重启不稳定，重启后靠指纹重新绑定，绑定失败则回落到默认口径。

### P3 UI：展开与选择（1.5 天）

- 网络卡片标题：`网络 · {主网卡别名}`，速率显示当前统计口径的合计。
- 点击标题展开逐卡列表：别名、`rx / tx` 速率、链路速率（`1 Gbps`）、`默认网关` 徽标；虚拟卡置灰并注明"不计入合计"。
- 曲线跟随 `net_scope`：单卡模式画该卡，`PhysicalOnly` 画物理合计。
- 设置项"统计范围"三选一，写入注册表 `HKCU\Software\Pulse\Network`（`Gather` 键，值 `all|physical|<mac>`），沿用现有设置读写路径，不引 serde。
- 空态：无可用网卡时显示 `—`，不可 panic。

### P4（可选）进程级按网卡归属（2 天）

`net.rs:101-357` 的 EStats 只拿到连接四元组，没有出接口信息。可行路径：`GetExtendedTcpTable` 的本地地址 + `GetAdaptersAddresses` 的地址前缀 → 把连接映射到 LUID，再聚合 per-PID。

限制必须写进 UI 说明：仅 TCP（不含 UDP/QUIC），同一进程跨卡时会被拆分。收益不确定，建议先做完 P0–P3 再评估。

### P5 测试、性能与文档（1 天）

- 手工矩阵：仅 Wi-Fi / Wi-Fi+有线同跑 / VPN 拨入（隧道应被排除）/ WSL 启动（虚拟卡不应计入）/ USB 网卡热插拔 / 休眠唤醒 / 断网重连。
- 性能：1 秒 tick 下 `GetIfTable2` + 路由表查询合计 < 1 ms；内存增量 < 50 KB（32 卡上限）；release 体积仍 < 4 MB。
- 文档：更新 `docs/backend_phase2_spec.md`（把"首个或流量最大"改为与实现一致的措辞）、`docs/user-guide.md` 网络章节、`README.md` 功能列表。
- 版本：`0.1.20` → `0.2.0`（口径变化属语义变更，需在 changelog 明确"系统吞吐默认不再包含虚拟网卡，数值会变小"）。

**验收命令（每次提交前）**

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -W clippy::undocumented_unsafe_blocks -D warnings
cargo test --workspace
cargo build --release --workspace
(Get-Item C:\rustZ\envs\target\release\pulse.exe).Length / 1MB   # 期望 < 4
```

---

## 5. 风险与取舍

| 风险 | 影响 | 处理 |
| --- | --- | --- |
| 统计口径改变 | 用户看到"网速变小" | 默认口径修正 + changelog + 设置项可恢复"全部" |
| LUID 跨重启不稳定 | 指定单卡失效 | 用 MAC+alias 指纹，绑定失败回落默认 |
| 虚拟网卡识别靠启发式 | 漏判 / 误判 | `HardwareInterface` 为主，前缀列表为辅，漏判时仅影响是否计入合计，不影响逐卡显示 |
| `GetIpForwardTable2` 可能未导出 | 无法定位主卡 | 三级退化：路由表 → `GetBestInterfaceEx` → 最大流量启发式 |
| MSVC 无法完全搬入 envs | 与"全部放 envs"诉求有偏差 | 见 3.5，脚本用 `vswhere` 动态注入，不写死路径 |
| Wi-Fi Direct 虚拟适配器 | 可能抢占主卡标签 | P1 中把 `Microsoft Wi-Fi Direct Virtual Adapter`、`Microsoft Hosted Network Virtual Adapter` 列入虚拟前缀 |

---

## 6. 工期与交付物

| 阶段 | 内容 | 人日 |
| --- | --- | --- |
| E | 环境底座（`envs` 布局 + 工具链 + MSVC + 激活脚本） | 0.5 |
| P0 | 基线构建与测量 | 0.5 |
| P1 | core 按卡采样 | 1.5 |
| P2 | state 多卡视图 | 0.5 |
| P3 | UI 展开与选择 | 1.5 |
| P5 | 测试、性能、文档、版本 | 1.0 |
| — | 合计 | 5.5 |
| P4 | 进程级归属（可选） | +2.0 |

交付物：`docs/multi_nic_plan.md`（本文）、`docs/multi_nic_baseline.md`、`rust-toolchain.toml`、`C:\rustZ\envs\activate.ps1`、三个 crate 的代码与单测、更新后的用户文档。

---

## 7. 需要你拍板的三个决策

1. **默认统计口径**：修成"仅物理网卡"（数字会变小，但准确），还是沿用"全部接口合计"（保持连续性）？我建议前者。
2. **是否要"指定单卡"持久化**：只做即时切换（简单），还是把选择写注册表跨重启记忆（多约 0.2 天）？
3. **P4 进程级按网卡归属**：本期做，还是先交付 P0–P3、留到下一版？我建议后者。

---

## 8. 网络页 UI 设计（下拉切换 · 单卡 / 多卡）

### 8.1 页面结构

沿用现有 `draw_performance_tab` 的左卡右图布局，只改右半边：

```
┌──────────────────────────────────────────────────────────────────────────┐
│ 网络 · [Realtek 2.5GbE ▾]                              [单卡|多卡] [刷新 DNS]│
│ 60 秒定长环形缓冲 · 按需局部重绘                     0.1 MB/s              │
├──────────────────────────────────────────────────────────────────────────┤
│   ┌──────────────────────────────────────────────────────────────┐       │
│   │   曲线区：单卡=单条面积图；多卡=多色折线叠加（≤5 条）          │       │
│   └──────────────────────────────────────────────────────────────┘       │
│                                                                          │
│  接收 0.05      发送 0.07      60s 峰值 1.00      链路速率 2.5 Gbps        │
│  ─────          ─────          ─────              ─────                  │
│                                                                          │
│  ┌──────────────────────────────────────────────────────────────┐        │
│  │ ● 全部网卡（合计）                              0.12 MB/s  ✓  │        │
│  │ ● WLAN              默认                        0.05/0.07     │        │
│  │ ● Realtek 2.5GbE                                0.00/0.00     │        │
│  │ ○ vEthernet (WSL)   虚拟                        0.00/0.00     │        │
│  └──────────────────────────────────────────────────────────────┘        │
└──────────────────────────────────────────────────────────────────────────┘
```

### 8.2 标题下拉：切换网卡

- 触发区：标题文本 + `▾`，可点区域宽度 = 文本宽 + 16，上限 360；hover 时加 `t.hover` 圆角底。标题文本用 **`MIB_IF_ROW2.Alias`**（"WLAN" / "以太网"）而不是 `Description`——现在截图里的 "Realtek Gaming 2.5GbE Family Controller" 太长，也不是用户认知里的网卡名。
- 面板：宽 300，行高 30，圆角 10，投影沿用现有菜单样式（复用 `menu.rs` 的绘制方式）。
- 内容分三组：
  1. `全部网卡（合计）`
  2. `仅物理网卡（合计）`
  3. 分隔线 + 每张卡：色点、别名、徽标（`默认` / `虚拟`）、右侧实时 `↓/↑` 速率
- 选中态：左侧 2px accent 竖条 + `✓`；虚拟卡文字用 `t.text_3`。
- 关闭：再次点触发器 / 点面板外 / `Esc`。面板最后 push 命中区（现有 `hit_test` 逆序取首个，天然置顶）。
- 排序稳定：默认路由 → 物理 → 虚拟，同级按别名，避免每秒跳动。

### 8.3 单卡 / 多卡模式

- 标题行右侧分段控件，宽 96、高 26，两段 `单卡` `多卡`，选中段 `accent_soft` 底。
- **单卡模式**（默认）：保持现在的单条面积图 + 4 个指标格；指标格改为 `接收 / 发送 / 60s 峰值 / 链路速率`（把没信息量的"采集方式 IP Helper"换掉）。列表组件作为选择器常驻。
- **多卡模式**：叠加多色折线（不填充），指标格改为 `总接收 / 总发送 / 60s 峰值 / 在线网卡数`。列表组件变成图例：色块与曲线颜色一一对应，点击某行 = 切回单卡并聚焦该卡。
- 两种模式共用同一套列表组件与命中区，只改绘制语义，不写两套代码。

### 8.4 多卡曲线绘制规则

- 最多同时绘制 **5 条**（超出时列表注明"另有 N 张未绘制"），排序同上，保证颜色在 tick 间不跳。
- 固定 6 色调色板，按排序索引取色：accent / 绿 / 琥珀 / 紫 / 青 / 红，明暗主题各一套。
- Y 轴上限 = 参与绘制的曲线峰值最大值 × 1.2（下限 0.5 MB/s），与单卡一致，避免多卡时被压扁。
- 虚拟网卡默认不进曲线（Hyper-V/WSL 的复制流量会把物理卡压平），手动选中时才进。
- 单卡模式不画其它卡的幽灵线，保持信息干净。

### 8.5 数据与状态

```rust
// pulse-core
pub struct AdapterSample { luid, index, name, description, mac, kind, is_default_route,
                           link_speed_bps, rx_bytes_per_sec, tx_bytes_per_sec }

// pulse-state
pub enum NetScope { All, Physical, Adapter(u64) }   // 监控口径
pub enum NetMode  { Single, Multi }                 // 展示模式（放 AppState）

pub net_scope: NetScope,
pub net_mode: NetMode,
pub net_history: RingBuffer<60>,                        // 全部合计
pub net_physical_history: RingBuffer<60>,               // 仅物理合计
pub net_adapter_history: HashMap<u64, RingBuffer<60>>,  // 每卡独立
```

- 切卡**不清空**历史：每卡独立环形缓冲，`net_series()` 按当前 scope 返回对应引用交给图表。
- 卡消失后缓冲保留 30 个 tick 再回收，避免插拔把曲线抹掉。
- **这里的"切换"只切换监控口径，不改 Windows 默认路由**。要真正换出口得写 `SetIpInterfaceEntry` 调整跃点，属于系统写操作，按项目"只读监控"原则不做；README 与 tooltip 需写明，免得用户误以为能改出口。

### 8.6 性能与实现要点

- 多曲线复用现有几何缓存：每个 slot 按 `(revision, rect, max)` 缓存一条 `ID2D1PathGeometry`；5 条线 = 一帧 5 条 geometry，60 点 × 5 = 300 顶点，重建 < 0.2 ms。
- 列表行绘制零分配：复用 `self.fmt_buf`，行数上限 6，不做滚动条。
- 下拉面板只在打开时绘制，关闭时零绘制、零命中区。
- 新增 `UiAction::ToggleNetMenu`、`UiAction::ToggleNetMode`、`UiAction::SelectNetScope(NetScope)`，在 `pulse-app/src/main.rs` 的 action 分发里改状态并 `ensure_animating`。

### 8.7 UI 验收

- 双网卡同跑：单卡切到 WLAN，曲线只反映 WLAN；切回"全部"立刻恢复合计。
- 多卡模式：两条曲线颜色稳定；插拔 USB 网卡后颜色不串台。
- WSL 启动：`vEthernet (WSL)` 出现在列表并标"虚拟"，但不进多卡曲线、不计入"仅物理"口径。
- 1280×720 最小窗口：列表最多 4 行 + "另有 N 张"，无裁切重叠。
