# 打开窗口期内存优化验收记录

2026-12-06，Windows x64，工作目录 `D:\Project\pulse-audit`。

规格中的代码优化已落实。格式化和 release 构建通过，编译器警告为 0。全工作区共 127 项单元测试，125 项通过，2 项原有测试受 Restart Manager 错误阻塞。**全部测试通过和可见窗口内存下降幅度尚未完成验收。**

## 数据只保留在需要它的位置

- `PulseUi::set_active_tab` 释放非活跃页的原始列表、派生列表和缓存键。绘制入口也处理直接修改公开 `active_tab` 的调用。线程、句柄、模块、文件占用结果和性能历史副本随所属页释放。
- 仅进程页生成 `ProcessListItem`。详细信息页和端口页缓存快照索引，每项为 8 字节，不再复制整行及其字符串。非进程页的进程徽标直接显示快照进程总数。
- 应用通过 `SharedSnapshot::take` 消费新快照，发布槽不再持有已消费的数据。`AppState` 保留当前快照；生命周期提示仍只保存退出行，期限为 2 秒。原有 `load()` 行为保持兼容。
- `ProcessSample` 和 `ProcessRow` 的公开字段类型保持兼容。名称、窗口标题收紧字符串容量；窗口标题从临时表移入快照。进程树构建移动行，避免整行克隆；过滤和折叠后的行列表收紧容量。路径、描述和用户名继续共享 `Arc<str>`。

## 切页和查询触发采集

启动不再预读服务、用户会话或性能历史副本。服务、会话、启动项在切到对应页、F5 或相关操作后刷新；命令面板切页使用同一入口。刷新服务和会话时同时失效派生缓存。

`collect()` 和 `CollectorLoop::start()` 保留包含端口的原有行为。应用使用新增的按需入口，默认不采集端口。需求变化会唤醒采集线程，无需等待采样间隔。

端口页、进程页 Pro 模式的端口列、进程搜索和详细信息页的冒号端口搜索需要端口表。退出这些场景后释放端口查询缓冲和当前快照端口数组。端口结束命令及句柄查询直接采集最新端口，避免首次进入时依赖旧快照。

## 热缓冲按阈值回缩

NT 查询缓冲在容量超过 512 KiB，且实际返回数据不足容量一半时回缩。保留返回长度的 25% 余量，最小长度为 64 KiB。回缩发生在解析之后：NT 字符串指针指向原缓冲，解析前重分配会使指针失效。

`Painter` 位图缓存从 256 项降为 128 项。单测覆盖第 129 项插入时淘汰最旧条目，以及资源释放后的重建。

## 验证结果和剩余阻塞

执行了 `cargo fmt --all`、`cargo test --workspace` 和 `cargo build --release`。随后用 `cargo test --workspace --no-fail-fast` 跑完所有 crate，结果如下。

| 检查 | 结果 |
| --- | --- |
| 格式化、差异空白检查 | 通过 |
| `pulse-core` | 85 项通过，2 项失败 |
| `pulse-state` | 33 项全部通过 |
| `pulse-ui` | 7 项全部通过 |
| 其他 crate 和文档测试 | 通过，无测试用例 |
| release 构建 | 通过，0 编译器警告 |
| `target/release/pulse.exe` | 901,632 字节，低于 4 MB |

新增测试覆盖端口采集启停、停用后缓冲释放、手动刷新唤醒、快照所有权交接、NT 回缩后继续采集，以及软件渲染下八个页签往返绘制和缓存重建。

失败项均位于未修改的 `crates/pulse-core/src/lock.rs`：

- `find_file_lockers_handles_directory_without_access_denied`
- `find_file_lockers_queries_open_temp_file_without_panic`

临时诊断确认 `RmStartSession` 返回 `Win32(29)`，诊断代码随后移除。该 API 允许返回系统错误；错误 29 表示写入失败，参见 [Microsoft 的 RmStartSession 文档](https://learn.microsoft.com/en-us/windows/win32/api/restartmanager/nf-restartmanager-rmstartsession)。改动前源码已从当前工作区的 `HEAD` 导出到 `target/open-mem-baseline`，使用独立的 `target/open-mem-baseline-build` 构建，复现了同样两个失败。没有跳过测试或放宽断言。

测试环境维护者需先恢复 Restart Manager 会话创建，再运行 `cargo test --workspace`。本次未修改系统设置。

Computer Use 原生管道不可用，返回 `os error 2`。软件渲染回归已通过，但最终窗口截图和可见运行期间的 `PrivateMemorySize64`、`WorkingSet64` 对照尚未取得。桌面验证环境恢复后需补验这两项，当前没有可报告的内存下降百分比。
