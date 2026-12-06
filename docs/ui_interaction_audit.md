# Pulse UI 与窗口交互只读审查

## 结论与证据范围

**结论：CHANGES REQUIRED。** 当前实现存在窄窗口绘制 panic、关闭窗口后的释放后访问，以及采集线程与 UI 线程互相等待的死锁路径。交互方面，弹层事件隔离、焦点、主窗口与 pill 的 DPI 同步需要优先修复。

审查日期：2026-12-06。审查对象为 `D:\Project\pulse-audit` 当前工作区，HEAD 为 `703aaf3b2efd6ce91ac88496775dd385a6e9377d`，包含审查开始前已有的阶段一修改。行号均指当前工作区文件，不指 HEAD 原始版本。本次覆盖全量实现，不限于阶段一 diff。

本报告采用用户指定的分类：P0 包含崩溃、卡死和资源泄漏；P1 为交互与输入缺陷；P2 为视觉与手感问题。因此，少量启动图标泄漏也列在 P0，但其影响范围与必现崩溃不同，条目中分别说明。

这是静态源码审查。下文“复现路径”是由代码和 API 契约推导的操作步骤，未实际执行。没有编译、运行程序、执行测试、注入故障或操作真实进程；没有进行屏幕截图验收。数值边界、矩形交集和颜色对比度已独立计算。失败注入和时序条件会在对应条目中明确标出。

### 通读清单

| 文件 | 已读范围 | 重点 |
|---|---:|---|
| `crates/pulse-win32/src/lib.rs` | 1–1074 | 主窗口、消息循环、托盘、计时器、IME、剪贴板、销毁 |
| `crates/pulse-win32/src/pill.rs` | 1–422 | pill 创建、拖拽、菜单、DPI、显示与销毁 |
| `crates/pulse-ui/src/lib.rs` | 1–7248 | 全部页面、抽屉、弹层、命中区域、动画及现有测试 |
| `crates/pulse-ui/src/painter.rs` | 1–920 | D2D、DirectWrite、位图、裁剪、资源回收及现有测试 |
| `crates/pulse-ui/src/pill.rs` | 1–126 | pill 绘制与度量格式 |
| `crates/pulse-ui/src/theme.rs` | 1–99 | 明暗主题颜色 |
| `crates/pulse-app/src/main.rs` | 1–2594 | 所有事件分发、线程通知、动作执行与窗口接线 |
| `crates/pulse-app/build.rs` | 1–60 | 图标资源构建；未执行 |
| 三个 crate 的 `Cargo.toml` | 全文 | 依赖、Windows feature 与目标约束 |

另外只读追踪了本仓库 `pulse-state` 的采集器停止路径，以及 `pulse-core` 的窗口标题、服务重启、文件占用、转储和签名校验直接依赖。未访问 `D:\Project\pulse`。

## P0：崩溃、卡死与资源泄漏

### F1：允许的最小窗口宽度会使搜索框布局直接 panic

- **位置**：`crates/pulse-ui/src/lib.rs`，`PulseUi::draw_header`，1885–1891；`crates/pulse-win32/src/lib.rs`，`WindowConfig::default`，102–105；`run_window`，710–723。
- **证据与影响**：`avail.max(120.0)` 强制保留搜索框宽度，随后调用 `.clamp(min_left, max_right - search_w)`，没有保证上界不小于下界。在 900 DIP 客户区、`palette_w = 66` 时，下界为 482，上界仅为 448.5，必然 panic；更宽的字体测量值只会进一步压缩空间。Rust 的 [`f32::clamp`](https://doc.rust-lang.org/std/primitive.f32.html#method.clamp) 明确规定上下界倒置会 panic。release 配置为 `panic = "abort"`（根 `Cargo.toml:32`），程序直接终止。
- **复现路径**：100% 缩放下启动程序，将窗口拖窄到 900 px。另一个入口是高 DPI 启动：初始 1240×780 被直接作为物理尺寸传给 `CreateWindowExW`，没有按 DPI 放大；若系统保留此尺寸，150% 下实际逻辑宽度仅约 826.7 DIP，也会命中此分支。
- **修复建议**：先按可用宽度决定搜索框是否收缩、折叠或移位，再计算有序边界；初始窗口尺寸也应遵循与最小尺寸相同的 DIP 转换规则。不能仅扩大最小宽度来掩盖错误边界。

### F2：关闭按钮同步销毁应用后，原鼠标回调继续访问已释放的 `self`

- **位置**：`crates/pulse-app/src/main.rs`，`PulseApp::on_mouse_down`，1904–1920；`crates/pulse-win32/src/lib.rs`，`close_window`，329–332；`wnd_proc`，1056–1068。
- **证据与影响**：`WinClose` 调用 `SendMessageW(WM_SYSCOMMAND, SC_CLOSE)`。默认关闭处理同步进入 `WM_DESTROY`，其中 `Box::from_raw(state_ptr)` 释放了包含 `PulseApp` 的 `WindowState`。返回原 `on_mouse_down` 后仍调用 `self.sync_caret_timer` 和 `self.ensure_animating`，构成释放后访问。[SendMessage 的同步调用契约](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendmessage) 与此路径一致。窗口过程在重入期间还重新取得同一对象的 `&mut`，没有借用隔离。
- **复现路径**：正常打开主窗口，点击自绘标题栏的“✕”。具体表现受内存复用影响，可能是访问冲突、堆损坏，也可能暂时看似正常退出。
- **修复建议**：将关闭请求投递到当前回调返回之后执行，确保请求关闭后不再访问应用状态；将窗口状态的最终释放安排在明确的销毁阶段，避免仍有 handler 栈帧持有可变引用时释放对象。仅把 `drop` 从 `WM_DESTROY` 移到同步触发的 `WM_NCDESTROY`，不能解决这个问题。

### F3：UI 线程 `join` 采集器，与采集器读取本进程窗口标题形成死锁

- **位置**：`crates/pulse-app/src/main.rs`，`PulseApp::restart_collector`，308–309；`PulseApp::on_mouse_down`，1621–1626；`crates/pulse-state/src/lib.rs`，`CollectorLoop::stop`，334–339，`Drop::drop`，344–347。
- **证据与影响**：`self.collector = None` 在 UI 线程同步停止并 `join` 旧采集线程。采集线程在 `SystemCollector::collect_with_ports`（`crates/pulse-core/src/lib.rs:314`）调用 `collect_window_titles::enum_cb`，后者仅排除 PID ≤ 4，随后调用 `GetWindowTextW`（`crates/pulse-core/src/process.rs:924–930`）。读取本进程窗口标题会同步发送 `WM_GETTEXT`，见 [GetWindowTextW 契约](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getwindowtextw)。此时 UI 等线程退出，线程等 UI 处理消息，两者无法继续。可见的 pill 也是同一进程窗口。
- **复现路径**：打开设置，在采集进行时切换 0.5 秒、1 秒和 2 秒刷新频率。确定性时序为：采集线程刚进入本进程窗口的 `GetWindowTextW`，UI 线程同时进入 `restart_collector`。退出时销毁 `PulseApp` 也会经过同一个 `join` 路径。
- **修复建议**：用现有采集命令通道更新采样间隔，避免在 UI 回调中销毁并等待采集器；窗口标题采集排除本进程窗口，或改用有明确超时的读取路径。退出流程先发停止请求，保持 UI 消息处理，确认采集停止后再释放窗口状态。

### F4：耗时系统操作直接占用唯一 UI 线程，主窗口与 pill 一同冻结

- **位置**：`crates/pulse-app/src/main.rs`，`PulseApp::on_mouse_down`，1252–1261、1563–1566；`PulseApp::inspect_lock_paths`，528–531、577；`PulseApp::execute_palette_command`，682–686。
- **证据与影响**：服务重启、转储和文件占用扫描均同步执行。`restart_service` 最多在循环里等待 5 秒，并每次 `sleep(100 ms)`（`crates/pulse-core/src/service.rs:373–385`）；目录检测执行同步 `read_dir` 和 Restart Manager 查询（`crates/pulse-core/src/lock.rs:117–143、169–207`）。期间 UI 不返回消息循环，拖动、重绘、关闭和 pill 更新都会停止。慢网络路径可能进一步延长等待。
- **复现路径**：以管理员身份重启一个停机耗时接近或超过 5 秒的服务，立即尝试拖动 Pulse 或操作 pill。文件占用页检查响应缓慢的共享目录，也会阻塞同一消息线程。
- **修复建议**：把这些已知耗时操作放入工作线程，UI 只保存请求标识并接收完成消息；请求进行中显示状态，避免重复提交。错误和完成结果仍回到 UI 线程处理。

### F5：剪贴板读取用固定扫描上限代替实际分配大小，存在越界读取

- **位置**：`crates/pulse-win32/src/lib.rs`，`read_from_clipboard`，376–387；入口为 `crates/pulse-app/src/main.rs`，`PulseApp::on_key_down`，2060–2062。
- **证据与影响**：`GlobalLock` 后直接读取 `*ptr.add(len)`，最多扫描 32,768 个 UTF-16 单元，却未取得 HGLOBAL 的实际字节数。固定上限不能证明这些地址已分配。异常剪贴板提供者交付短且不以 NUL 结束的缓冲区时，会越界读取，可能导致访问冲突。[GetClipboardData 文档](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getclipboarddata) 要求调用方谨慎解析不可信剪贴板数据。
- **复现路径**：失败输入验证条件：其他程序发布 `CF_UNICODETEXT`，其 HGLOBAL 缓冲区内没有终止符；在主搜索框按 `Ctrl+V`。越界是否立即崩溃取决于相邻内存可读性。本次未实际构造该剪贴板数据。
- **修复建议**：用 `GlobalSize / size_of::<u16>()` 限定可读切片，在切片内寻找 NUL；异常长度或无终止符时明确拒绝或只处理界内内容，保证解锁和关闭剪贴板。

### F6：剪贴板写入失败时丢失 HGLOBAL 所有权

- **位置**：`crates/pulse-win32/src/lib.rs`，`copy_to_clipboard`，345–362。
- **证据与影响**：`GlobalAlloc` 成功后，`GlobalLock` 失败分支直接返回；`SetClipboardData` 失败也只关闭剪贴板。两个分支都没有 `GlobalFree`。仅成功提交时才能转移该内存的所有权，失败后每次复制都会留下一个分配块。
- **复现路径**：故障注入条件：分配成功后让 `GlobalLock` 或 `SetClipboardData` 返回失败，反复执行“复制命令行”或“复制路径”。正常成功复制路径不泄漏，本项不声称日常复制必然累积。
- **修复建议**：用一个明确持有所有权的局部守卫管理 HGLOBAL，提交成功后解除守卫；所有提交前的退出路径释放内存。

### F7：窗口创建早期失败时，堆状态及 pill 的 COM 对象没有回收

- **位置**：`crates/pulse-win32/src/pill.rs`，`create_pill_window`，80–101；`crates/pulse-win32/src/lib.rs`，`run_window`，693–723。
- **证据与影响**：两处均先 `Box::into_raw`，随后直接以 `CreateWindowExW(...)?` 传播错误。如果创建在 `WM_CREATE` 绑定状态前失败，窗口过程拿不到指针，销毁路径不能回收它。pill 的 handler 已持有 `FloatingPillView`，因此工厂、字体格式等 COM 包装对象也不会执行析构（`crates/pulse-app/src/main.rs:215–221`）。
- **复现路径**：故障注入条件：D2D/DirectWrite 初始化成功，但 `CreateWindowExW` 在 `WM_CREATE` 前失败；再次开关悬浮条重试。每次失败都可能丢失一个 `PillState` 及其资源。主窗口失败通常紧接进程退出，pill 重试才有持续累积路径。
- **修复建议**：明确区分“调用方仍持有状态”和“窗口已接管状态”；未交接的失败路径由创建者释放，已交接的状态由最终窗口销毁释放。不要在所有 `Err` 上无条件再次 `Box::from_raw`，以免与已执行的销毁回调重复释放。

### F8：资源图标以非共享方式加载后，没有对应 `DestroyIcon`

- **位置**：`crates/pulse-win32/src/lib.rs`，`load_app_icon`，424–438；`add_tray_icon`，448–461；`run_window`，680–691。
- **证据与影响**：成功的 `LoadImageW` 分支未使用 `LR_SHARED`。初始托盘图标加载后只保存在局部 `nid`，后续替换和删除托盘项不会调用 `DestroyIcon`；窗口类大小图标也未纳入清理。这是单次启动有限的句柄遗留，正常运行不会每帧增长。动态 CPU/内存托盘图标的释放路径则是完整的。
- **复现路径**：使用成功嵌入 `assets/pulse.ico` 的构建启动；初始托盘图标被第一轮动态指标图标替换后，原私有 HICON 已失去可释放引用。使用资源/句柄跟踪可核对相应加载与销毁次数。
- **修复建议**：对模块资源图标统一使用适合的共享加载方式，或显式记录私有图标并在替换/注销后释放。必须区分 `LoadIconW` 返回的共享默认图标，不能统一销毁所有返回值；参见 [DestroyIcon 的共享图标约束](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-destroyicon)。

## P1：交互、事件隔离与输入状态

### F9：主窗口跨 DPI 时先用旧比例计算布局，随后只更新画笔 DPI

- **位置**：`crates/pulse-win32/src/lib.rs`，`wnd_proc` 的 `WM_DPICHANGED`，884–899；`crates/pulse-app/src/main.rs`，`PulseApp::on_resize`，875–877，`on_dpi_changed`，883–887；`crates/pulse-ui/src/lib.rs`，`PulseUi::resize`，602–606。
- **证据与影响**：Win32 层先 `SetWindowPos`，同步产生的 `WM_SIZE` 会调用 `on_resize`，但应用层 `self.dpi` 此时仍是旧值。随后 `on_dpi_changed` 只改变画笔比例，没有按新 DPI 重算 `ui.width/height`。命中坐标已按新 DPI 换算，布局尺寸仍按旧比例计算，右侧按钮可能被推出可视区。
- **复现路径**：将正常显示的主窗口从 100% 显示器移到 125% 显示器，停止拖动而不再次改变尺寸。核对右侧标题按钮和内容边界；例如建议物理宽度从 1240 变为 1550 时，逻辑宽度被错误保留为 1550。反方向也会产生尺寸偏小的问题，严重时再触发 F1。
- **修复建议**：先同步应用层 DPI，再应用建议矩形；或在 DPI 回调中读取最终客户区，并用新 DPI 同时刷新逻辑尺寸和渲染目标尺寸。

### F10：pill 调整窗口大小，却没有调整 D2D 后备缓冲区

- **位置**：`crates/pulse-app/src/main.rs`，`AppPillHandler::on_pill_paint`，62–84，`on_pill_dpi_changed`，88–91，`PulseApp::ensure_pill_created`，207–221；`crates/pulse-win32/src/pill.rs`，`pill_wnd_proc`，298–329；`crates/pulse-ui/src/pill.rs`，`FloatingPillView::set_dpi`，27–29。
- **证据与影响**：pill 没有 `WM_SIZE` 处理，也没有把物理尺寸传给 `Painter::resize`。GPU 指标出现时仅改变 HWND 宽度；跨 DPI 时只 `SetDpi`。`Painter::ensure_target` 在已有 target 时立即返回（`painter.rs:279–282`），继续使用旧尺寸位图。D2D 会将旧位图拉伸到新客户区，见 [ID2D1HwndRenderTarget 的呈现规则](https://learn.microsoft.com/en-us/windows/win32/api/d2d1/nn-d2d1-id2d1hwndrendertarget)，导致裁剪、拉伸或模糊。创建时还沿用主窗口 DPI，而不是 pill 所在显示器 DPI。
- **复现路径**：在 100% 显示器显示 pill，待其完成绘制后拖到 200% 显示器；或先显示不带 GPU 的 296 DIP pill，随后采样识别 GPU，将窗口改为 360 DIP。观察右端文字与圆角尺寸。
- **修复建议**：创建后读取 pill 自身 DPI/客户区；统一在 pill 尺寸变化时更新视图 DPI 与 `Painter::resize`，GPU 宽度切换走同一条路径。

### F11：整行选择区域覆盖展开箭头，单击箭头无法展开

- **位置**：`crates/pulse-ui/src/lib.rs`，`PulseUi::draw_process_list`，2261–2273、2446–2449；`hit_test`，1001–1005。
- **证据与影响**：箭头先注册 `ToggleExpandPid`，随后整行注册 `SelectProcess`；`hit_test` 反向遍历，整行先命中并返回。正常浅层树或分组中，箭头完全包含在整行内，其动作无法通过单击触发。
- **复现路径**：普通模式显示同名进程组，或打开进程树，单击“▸”。只改变选择，不展开；双击/Enter 走另一条路径，不能证明箭头正常。
- **修复建议**：先注册行区域，再注册箭头，或为子控件明确赋予更高命中优先级。

### F12：搜索框侵入准星按钮，遮住按钮并截获点击

- **位置**：`crates/pulse-ui/src/lib.rs`，`PulseUi::draw_header`，1812–1814、1885–1892、1923–1925。
- **证据与影响**：新增准星位于 `palette_r` 左侧，但搜索框右边界仍取 `palette_r.x - 12`，没有避开准星。以 1240 DIP、`palette_w = 66` 计算，准星范围为 x=884.5～912.5，搜索框范围为 x=527～907，重叠 22.5 DIP。搜索框后绘制、后注册，优先获得重叠区点击。
- **复现路径**：默认 1240 DIP 宽度，点击命令面板按钮左边的准星中心。进入搜索焦点，无法开始窗口拾取；只剩极窄右侧部分可能可点。
- **修复建议**：搜索框右边界改由准星左侧推导；标题栏所有控件使用同一组按顺序分配的矩形。

### F13：运行弹窗和等待链弹窗的遮罩没有拦截背景点击

- **位置**：`crates/pulse-ui/src/lib.rs`，`PulseUi::draw_run_modal`，6242–6395；`draw_wait_chain_modal`，6397–6494；`draw_outline_btn_inner`，6765、6803；`PulseUi::hit_test`，1001–1007。
- **证据与影响**：两个弹窗仅画遮罩，再添加自身控件命中区域，没有添加全屏事件屏障或清空背景区域。`allow_hover = false` 只关闭悬停颜色，按钮仍注册动作。因此弹窗外、甚至卡片内控件之间的空白，都能命中被遮住的后台控件。运行弹窗关闭动画期间，也继续注册其按钮，没有用 `run_modal_open` 禁用操作。
- **复现路径**：选中一个进程，打开“运行新任务”，点击遮罩后的“结束任务”按钮；后台进程仍会被结束。等待链弹窗打开后点击左侧导航，底层页面仍能切换。这里描述风险，不应拿重要进程实际验证。
- **修复建议**：绘制弹层前建立全屏输入屏障，弹层内部空白也消费事件；仅最上层、仍处于打开状态的弹层注册可执行动作。关闭动画只绘制，不继续响应提交。

### F14：命令面板/等待链漏拦右键、双击，等待链与菜单漏拦键盘动作

- **位置**：`crates/pulse-ui/src/lib.rs`，`PulseUi::double_click_at`，1010–1018，`open_context_menu_at`，1022–1035；`crates/pulse-app/src/main.rs`，`PulseApp::on_key_down`，1964–2058、2099–2125、2200–2274；`on_char`，2281–2344。
- **证据与影响**：双击只检查运行弹窗和右键菜单，右键只检查运行弹窗。命令面板和等待链不会阻止底层 `dbl_regions/rclick_regions` 命中。等待链与右键菜单在键盘分发中只有 Esc 特判，方向键、Enter、Delete 仍能操作背景列表；等待链打开时原输入框也可继续收到字符。
- **复现路径**：在进程列表按 `Ctrl+K`，在面板覆盖的原进程行位置右键，底层进程菜单会出现在面板上方；双击同处可改变底层专业检查器状态。打开等待链后按 Delete，会终止后台选中的进程。右键菜单打开后按方向键改变选择，再按 Delete，还可能操作与菜单标题不同的 PID。
- **修复建议**：在统一事件入口按弹层栈分发左键、右键、双击、键盘和字符；顶层处理完即结束分发。不要在每种输入里维护不同的弹层布尔判断。

### F15：滚轮与滚动条绕过弹层，抽屉边缘滚轮会落到主列表

- **位置**：`crates/pulse-app/src/main.rs`，`PulseApp::on_mouse_down`，950–956，`on_mouse_wheel`，1948–1956；`crates/pulse-ui/src/lib.rs`，`PulseUi::scroll_at`，848–856，`start_scrollbar_drag`，873–877。
- **证据与影响**：滚轮没有检查任何弹层，直接调用 `scroll_at`；滚动条拖拽检测甚至先于 `hit_test`。`scroll_at` 仅在抽屉内部列表矩形内滚抽屉，其余所有位置都滚主列表，未要求光标位于主列表。应用还使用最后一次 `WM_MOUSEMOVE` 的 `hover_pos`，丢弃滚轮消息自带的屏幕坐标。
- **复现路径**：列表有足够行时，打开运行弹窗、命令面板、右键菜单或等待链并滚轮，关闭后底层列表位置已改变。遮罩覆盖主滚动条时仍能直接按住拖动它。在专业抽屉标题、页签或左右留白处滚轮，会滚动左侧进程列表。
- **修复建议**：最上层弹层先消费滚轮和拖拽；按滚轮消息的实际坐标路由，仅命中主列表才滚主列表。抽屉整个面板消费滚轮，再决定是否滚动其内部内容。

### F16：多个输入焦点可以同时为真，Ctrl+F 后字符仍进入旧输入框

- **位置**：`crates/pulse-app/src/main.rs`，`PulseApp::on_key_down`，2089–2093、2109–2116；`on_char`，2293–2338；`crates/pulse-ui/src/lib.rs`，`PulseUi::set_active_tab`，507–517，`has_text_focus`，724–731。
- **证据与影响**：Ctrl+F 只把 `search_focused` 设为真，不清除规则/文件/端口焦点。字符分发却优先检查这些旧焦点。Esc 也没有规则输入焦点分支。通过命令面板切换页面时，`set_active_tab` 不清理输入焦点，因此不可见的旧输入框仍可接收字符并保持光标计时器运行。
- **复现路径**：点击“占用与端口”的文件路径输入框，按 Ctrl+F 后输入文字；标题栏搜索框显示焦点，文字却追加到路径。另一条路径：设置页聚焦规则输入框，Ctrl+K 输入 `tab processes` 并执行，再打字，内容进入已隐藏的规则输入框。
- **修复建议**：用单一焦点枚举记录当前输入目标；切换目标、页面或弹层时统一移交/清理焦点，Esc 清理实际焦点。

### F17：运行弹窗和命令面板中的 Ctrl+V 永远到不了粘贴代码

- **位置**：`crates/pulse-app/src/main.rs`，`PulseApp::on_key_down`，1964–1998、2017–2058、2060–2070。
- **证据与影响**：运行弹窗分支和命令面板分支分别在 1998、2057 行返回。处理 Ctrl+V 的分支在其后，因此其中针对 `run_input` 和 `palette_input` 的代码不可达。对应 `WM_CHAR` 为控制字符，也不会补偿粘贴。
- **复现路径**：复制一段命令，打开“运行新任务”或 Ctrl+K 面板，在输入框按 Ctrl+V，内容不变。
- **修复建议**：在顶层输入目标确定后先处理粘贴，再分派该弹层专用快捷键；复用同一文本插入逻辑。

### F18：IME 只定位主搜索框左端，其余输入框没有候选位置

- **位置**：`crates/pulse-ui/src/lib.rs`，`PulseUi::ime_position`，807–815，`draw_text_with_caret`，776–795；`crates/pulse-win32/src/lib.rs`，`update_ime_candidate_pos`，590–601，`wnd_proc` 的 `WM_IME_STARTCOMPOSITION`，902–907。
- **证据与影响**：`ime_position` 仅检查 `search_focused`，返回固定的 `search_rect.x + 12`，不使用文本末尾/水平滚动后的光标位置。其他四类输入目标均返回 `None`。窗口层仅设置 composition window，未给 candidate window 明确位置，也只在开始组词时更新，输入期间移动窗口/DPI 改变不会更新锚点。
- **复现路径**：在主搜索框已有长文本后输入拼音，候选位置仍以输入框左端为基准；在文件路径、自动规则、命令面板或运行弹窗中开始中文组词，应用未提供该输入框的定位。候选框最终落点受具体 IME 默认行为影响，本次没有运行各 IME 验证。
- **修复建议**：由当前焦点控件返回绘制所用的 caret 矩形，统一做 DIP→客户区物理像素转换；为 composition/candidate 设置位置，并在焦点、文本、窗口移动和 DPI 变化时更新。

### F19：把 UTF-16 `WM_CHAR` 单元当成 Unicode 标量，丢失扩展汉字和 emoji

- **位置**：`crates/pulse-win32/src/lib.rs`，`wnd_proc` 的 `WM_CHAR`，996–999。
- **证据与影响**：`char::from_u32(wparam.0)` 不能接受高/低代理项，两次消息都会返回 `None`。Unicode 窗口的 `WM_CHAR` 可以按 UTF-16 代理对交付补充平面字符，参见 [WM_CHAR 文档](https://learn.microsoft.com/en-us/windows/win32/inputdev/wm-char)。因此 U+FFFF 以上字符无法通过正常输入进入任何自绘文本框。
- **复现路径**：用输入法输入 `𠀀`，或用 Windows emoji 面板输入 `😀`，字符被丢弃；主搜索框通过剪贴板粘贴同一文本则可保留，体现两条输入路径不一致。
- **修复建议**：在窗口输入层缓存待配对的高代理项，正确解码代理对；对孤立代理项明确处理，焦点切换时清理待配对状态。

### F20：主滚动条没有鼠标捕获；pill 丢失捕获后也不结束拖拽

- **位置**：`crates/pulse-app/src/main.rs`，`PulseApp::on_mouse_down`，950–956，`on_mouse_up`，926–929；`crates/pulse-ui/src/lib.rs`，`PulseUi::start_scrollbar_drag`，873–879，`update_hover`，818–822；`crates/pulse-win32/src/pill.rs`，`pill_wnd_proc`，331–394、420。
- **证据与影响**：主滚动条开始拖拽时未 `SetCapture`，只有收到本窗口 `WM_LBUTTONUP` 才复位。鼠标移到窗口外松开后，`scrollbar_dragging` 仍为真，重新进入窗口会继续跟随鼠标。pill 虽然捕获鼠标，但没有处理 `WM_CAPTURECHANGED/WM_CANCELMODE`，捕获被系统或其他窗口拿走后也会留下 `dragging = true`。
- **复现路径**：按住主列表滚动条，移出窗口再松开，移回列表。pill 则在拖动期间切换前台窗口使其失去捕获，再回到 pill 移动鼠标。
- **修复建议**：开始拖拽时捕获鼠标；释放、取消、失去捕获和隐藏时统一结束拖拽。结束状态必须独立于是否最终收到左键抬起。

### F21：列表缩短到一屏内后，旧滚动位置不会归零

- **位置**：`crates/pulse-ui/src/lib.rs`，`PulseUi::draw_scrollbar`，1571–1580；`draw_process_list`，2203–2208；同样影响 `draw_details_tab`、`draw_services_tab`、`draw_users_tab` 和 `draw_hunter_tab`。
- **证据与影响**：当内容不超过一屏时，`draw_scrollbar` 先返回，跳过滚动限位；内容仍超过一屏时，也在列表已经按旧 offset 绘制之后才限位。结果是快照减少行数、展开组收起、窗口增高等路径可留下越界 offset，列表空白且滚动条消失。
- **复现路径**：将一个展开的进程组滚到靠后位置，再通过键盘 Enter 收起该组，使总内容不足一屏；或列表位于底部时大量临时进程退出，剩余行不足一屏。下一轮绘制从旧 `first_idx` 开始，可能没有可见行。
- **修复建议**：在计算可见行之前，按当前内容高度与视口同时 clamp `scroll_offset` 和 `scroll_target`；内容不足一屏时统一设为 0。滚动条绘制不承担状态修正。

### F22：滚动页面没有裁剪绘制与命中区域，内容侵入固定标题栏

- **位置**：`crates/pulse-ui/src/lib.rs`，`PulseUi::draw_settings_tab`，5633–5654、5937–5941、6011；`draw_process_list`，2208–2214、2446–2477；`paint`，1519–1530。
- **证据与影响**：设置页按 `y - scroll_offset` 绘制整个表单，没有 `push_clip(body)`，也没有把控件命中矩形与 body 求交。它又在固定 header 之后绘制，滚动后的表单会覆盖标题栏并优先接收点击。普通列表仅剔除完全不可见行，顶部部分可见行仍可画进列标题，其三个命中区域也保留完整矩形。
- **复现路径**：设置页向下滚约 140 DIP，主题分段按钮移动到顶部标题栏附近并仍可点；在进程列表缓慢滚动，让第一行只剩下半行，可看到行内容越过列标题边界，点击/右键列标题位置可能命中该行。
- **修复建议**：为滚动区域成对设置绘制裁剪；注册 `hit_regions/dbl_regions/rclick_regions/text_input_rects` 时与相同视口求交，跳过空交集。固定标题区域保持独立。

### F23：端口菜单保存列表序号，刷新后可能复制或断开另一条记录

- **位置**：`crates/pulse-ui/src/lib.rs`，`PulseUi::open_context_menu_at`，1302–1336，`draw_hunter_tab`，5614–5620；`crates/pulse-app/src/main.rs`，`PulseApp::on_mouse_down`，1109–1116、1657–1665，`on_snapshot_ready`，2398–2406。
- **证据与影响**：菜单保存的是过滤后列表 `index`。菜单打开期间快照仍更新，执行复制/断开时重新计算列表并按旧 index 取记录，没有核对原地址、端口、协议和 PID。即使菜单标题还是旧端点，动作已经可能指向新端点。
- **复现路径**：对端口列表靠后的 TCP 记录打开菜单，等待排在它前面的监听端点消失并完成一次刷新，然后选“复制本地地址”或“断开此 TCP 连接”。返回的新地址或动作目标可能与菜单标题不同。
- **修复建议**：菜单动作携带稳定端点标识，执行时按原协议/地址/端口/PID 验证；目标消失则关闭菜单或提示已失效。服务和启动项菜单的序号也应在 F5 刷新时失效或改用稳定标识。

### F24：抽屉标题可回退到进程 B，操作按钮仍针对已选进程 A

- **位置**：`crates/pulse-ui/src/lib.rs`，`PulseUi::draw_pro_drawer`，2488–2492、2528–2538、2582–2590；`crates/pulse-app/src/main.rs`，`PulseApp::on_mouse_down`，1174–1185、1304–1306。
- **证据与影响**：选中 PID 不在当前可见列表时，抽屉用 `items.first()` 显示另一行，但没有同步 `state.selected_pid`。挂起、打开目录、结束进程树仍使用原 selected PID。抽屉显示的对象与破坏性动作的对象不一致。
- **复现路径**：专业模式选中 A，在搜索框输入只匹配 B 的查询，使 A 被过滤掉；抽屉标题显示 B。点击“挂起”或“结束进程树”，动作却仍针对 A。无需等待进程退出即可触发。
- **修复建议**：不存在有效可见选择时显示“请选择进程”并禁用动作，或明确更新选择并刷新详情。按钮动作应绑定抽屉实际展示的 PID。

### F25：点击历史曲线固定的始终是最后一个点

- **位置**：`crates/pulse-app/src/main.rs`，`PulseApp::on_mouse_down` 的 `TogglePinHistoryPoint`，1690–1708；`crates/pulse-ui/src/lib.rs`，`PulseUi::draw_history_panel`，4001–4015。
- **证据与影响**：鼠标悬停索引在绘制中计算，点击动作只设置 `Some(cnt - 1)`，不保存点击位置。绘制又优先使用 hover，再使用 pinned，鼠标还在曲线上时看似正常，移开后立刻跳回最新点。
- **复现路径**：历史有多个样本时，悬停并点击曲线中间旧样本，再把鼠标移到图表外。固定内容变为最后一个样本。
- **修复建议**：复用绘制时的横坐标到样本索引计算，点击时保存实际索引或时间戳；固定后使用明确的 hover/固定优先规则。

### F26：最长进程菜单超过最小窗口高度，底部破坏性操作不可见

- **位置**：`crates/pulse-ui/src/lib.rs`，`PulseUi::open_context_menu_at`，1061–1213；`draw_context_menu`，6500–6520、6559–6629。
- **证据与影响**：带子进程且有窗口的目标最多产生 17 个菜单项、4 个分隔。计算高度为 `12 + 28 + 17×30 + 4×7 = 578 DIP`。定位又至少保留顶部 8 DIP，底部到 586 DIP，超过允许的 580 DIP 窗口；菜单没有内部滚动或键盘选择机制。无子进程但有窗口时也达到 548 DIP，稍有额外空间约束就会逼近边界。
- **复现路径**：保持窗口宽度大于 1000 DIP 以避开 F1，高度缩到 580 DIP；右键带子进程且有主窗口的进程，底部“结束进程树”超出客户区，无法完整查看和点击。
- **修复建议**：菜单高度受可用客户区约束，超长菜单提供内部滚动或分组子菜单，并支持键盘导航；定位需同时保证上下边界。

### F27：专业抽屉概览超高后没有滚动，亲和性控件无法访问

- **位置**：`crates/pulse-ui/src/lib.rs`，`PulseUi::draw_drawer_overview`，2761–3022，尤其 2955–3005；`draw_pro_drawer`，2630–2636；`scroll_at`，848–856。
- **证据与影响**：概览固定排入用户信息、资源统计、命令行、优先级和亲和性，未设置 `drawer_viewport/drawer_content_h`。亲和性网格开始前累计约 404 DIP；580 DIP 高窗口中抽屉正文仅约 275.5 DIP，底部控件被裁在窗口外且无法滚到。循环可见性判断检查的是不变的 `y + 25`，没有加 `row_i×30`，也会错误允许后续核心行越界。
- **复现路径**：窗口保持 1240 DIP 宽、580 DIP 高，专业模式选中进程，打开概览。尝试查看/操作核心亲和性；滚轮无法把它滚入可视区，反而滚动主列表。
- **修复建议**：概览与其他抽屉页一样建立独立内容高度、滚动偏移和裁剪；核心行按自身矩形检查可见性。抽屉滚轮归属同时按 F15 修复。

### F28：pill 恢复保存坐标时不校验显示器，断开副屏后可能永久离屏

- **位置**：`crates/pulse-app/src/main.rs`，`AppPillHandler::on_pill_moved`，100–103，`PulseApp::ensure_pill_created`，199–221；`crates/pulse-win32/src/pill.rs`，`create_pill_window`，79–96，`snap_to_monitor_edges`，212–238。
- **证据与影响**：保存坐标以物理像素直接恢复；只有用户拖拽结束才调用屏幕范围限位。创建和显示器配置变化没有把原坐标拉回有效工作区，设置也没有重置位置入口。
- **复现路径**：将 pill 放到副屏并退出，断开副屏后重新启动。旧坐标位于当前虚拟桌面外；反复关闭/开启悬浮条仍复用同一 HWND/保存坐标，不能找回。
- **修复建议**：创建、显示器配置变化和 DPI 改变后，将最终矩形限制到最近显示器工作区；位置无效时使用现有默认位置逻辑。

## P2：视觉与手感

### F29：辅助正文对比度不足，深浅主题都影响实际内容阅读

- **位置**：`crates/pulse-ui/src/theme.rs`，`Theme::light`，52–64，`Theme::dark`，74–86；`crates/pulse-ui/src/lib.rs`，`PulseUi::draw_details_tab`，4601–4610，`draw_drawer_environment`，2749–2754；`crates/pulse-ui/src/painter.rs`，`Painter::new`，174–178。
- **证据与影响**：`text_3` 并非只用于禁用状态，还用于用户名、环境变量值、列标题和路径等正文，字号通常为 11 DIP。按 sRGB 相对亮度计算，浅色 `#9ca3af` 对白色为 2.54:1，对 `#fcfcfd` 为 2.48:1；深色 `#63636e` 对 `#16171a` 为 3.02:1，对 `#191a1e` 为 2.93:1，均低于普通文本 4.5:1 的可读性参考值，见 [WCAG 对比度说明](https://www.w3.org/WAI/WCAG22/Understanding/contrast-minimum.html)。
- **复现路径**：分别切换浅色和深色主题，在详细信息页阅读用户名，或在专业抽屉环境页阅读变量值，尤其在小字号、低亮度屏幕上。
- **修复建议**：实际数据与说明正文使用达到目标对比度的颜色；`text_3` 只用于非关键装饰或真正禁用内容。调整后按真实背景分别计算，不能只修改透明度。

### F30：在 DIP 中取整抹掉半像素偏移，高 DPI 下细线和光标宽度不稳定

- **位置**：`crates/pulse-ui/src/painter.rs`，`Rect::to_d2d`，92–98，`Painter::draw_line`，455–470；`crates/pulse-ui/src/lib.rs`，`PulseUi::draw_text_with_caret`，789–797；`crates/pulse-ui/src/pill.rs`，`FloatingPillView::paint`，59–61。
- **证据与影响**：矩形在逻辑坐标直接 round，pill 的 0.5 DIP 边框偏移被改成整数；光标设置 1.5 DIP 宽，也会因两边分别 round 变成不同实际宽度。125%/150% 下，整数 DIP 仍落在分数物理像素上。直线采用 ALIASED，但宽度仍为 1 DIP，不能保证相同方向的线宽在不同像素相位一致。
- **复现路径**：125% 和 150% 下比较 pill 外框、设置卡片边界、主列表分隔线和输入光标，检查相邻边缘的粗细/模糊差异。本次结论来自坐标转换，尚无渲染截图测量。
- **修复建议**：在物理像素空间对齐后再换回 DIP；分别处理填充边缘与奇数物理像素描边中心，避免通用 `Rect::to_d2d` 无差别取整。

### F31：固定列最小宽度超过可用宽度，专业列表与深层树文本互相覆盖

- **位置**：`crates/pulse-ui/src/lib.rs`，`PulseUi::draw_processes_tab`，1940–1947；`draw_process_list`，2142–2147、2252–2259、2297–2298；`draw_details_tab`，4470–4472。
- **证据与影响**：专业进程列表要求名称至少 100 DIP，加固定列 342 DIP，再加左右 40 DIP，实际至少需要 482 DIP。1000 DIP 宽窗口扣掉侧栏 194 和抽屉 360 后只剩 446 DIP，缺 36 DIP，右侧字段进入抽屉区域。树缩进再随 depth 增长，名称绘制宽度仍强制至少 40 DIP，可越过名称列覆盖 PID/状态。DirectWrite 省略号只能裁文本自身矩形，不能解决列矩形互相重叠。
- **复现路径**：100% 缩放下窗口设为 1000 DIP 宽，进入专业模式，观察内存/端口列右端；在较深父子层级中展开树，观察名称与后续列交叠。此宽度可避开 F1，独立暴露列宽问题。
- **修复建议**：按总宽度预算决定隐藏低优先级列、缩短标题或提供水平滚动；名称列裁剪到其真实边界，并约束树缩进。长文本保留省略号，同时为需要完整值的字段提供查看或复制入口。

### F32：光标与 toast 驱动全窗口重绘，失去焦点也不停闪烁

- **位置**：`crates/pulse-app/src/main.rs`，`PulseApp::on_caret_timer`，2359–2365，`on_timer`，2347–2356；`crates/pulse-win32/src/lib.rs`，`set_caret_timer`，162–168，`invalidate`，297–301；`crates/pulse-ui/src/lib.rs`，`PulseUi::tick_animations`，970–975，`paint`，1490–1568。
- **证据与影响**：光标每 530 ms 调用 `InvalidateRect(hwnd, None, false)`，从清屏到全部列表/图表重新绘制。窗口过程没有接收 `WM_KILLFOCUS/WM_SETFOCUS` 来暂停/恢复文本焦点显示；Alt+Tab 后仍按布尔输入焦点闪烁。toast 110 次保留计数期间持续请求 10 ms 动画计时器，内容未变化也全画布刷新，保留时长还随实际 timer 频率改变。
- **复现路径**：聚焦搜索框后 Alt+Tab，保持 Pulse 可见，光标继续闪烁并重绘；触发任意 toast 后不操作，仍连续产生动画帧。资源开销在软件光栅或复杂性能图表页面更明显。
- **修复建议**：窗口失去焦点时暂停 caret，恢复时重置；光标仅失效其区域，并让绘制路径尊重脏区。toast 用绝对到期时间，静态停留阶段不保持高频动画计时器，只在淡出时启动。


