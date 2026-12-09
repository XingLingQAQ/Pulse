use velt_core::{
    attach_debugger_for_instance, center_process_window, compute_file_sha256,
    default_minidump_path, empty_working_set_for_instance, inspect_process,
    inspect_process_for_instance, now_unix_secs, resume_thread, run_new_task,
    set_efficiency_mode_for_instance, set_process_affinity_for_instance,
    set_process_io_priority_for_instance, set_process_memory_priority_for_instance,
    set_process_priority_for_instance, suspend_thread, terminate_process_tree,
    toggle_window_topmost, virustotal_file_url, write_minidump_for_instance,
};
use velt_ui::{AffinityPreset, UiAction};
use windows::Win32::Foundation::HWND;

use super::DispatchFlow;
use crate::{
    VeltApp, copy_to_clipboard, open_file_location, post_snapshot_ready, resolve_process_path,
};

pub(crate) fn handle(app: &mut VeltApp, hwnd: HWND, action: &UiAction) -> Option<DispatchFlow> {
    match *action {
        UiAction::SelectProcess(pid, create_time) => {
            app.state.select_process_instance(pid, create_time);
            if let Some(ui) = &mut app.ui {
                ui.reset_drawer_scroll();
            }
            app.refresh_selected_detail();
        }
        UiAction::ToggleWatchProcessPid(pid) => {
            let target = app
                .state
                .latest
                .as_ref()
                .and_then(|s| s.processes.iter().find(|p| p.pid == pid))
                .cloned();
            if let Some(proc_item) = target {
                let watching = app.state.process_watch.toggle_watch(
                    &proc_item.exe_path,
                    &proc_item.name,
                    Some(&proc_item),
                    now_unix_secs(),
                );
                app.save_process_watch();
                if let Some(ui) = &mut app.ui {
                    ui.show_toast(match watching {
                        Ok(true) => format!("已开启进程观察: {}", proc_item.name),
                        Ok(false) => format!("已停止进程观察: {}", proc_item.name),
                        Err(_) => "最多保留 32 个程序的观察记录，已有记录未受影响".to_owned(),
                    });
                }
            }
        }
        UiAction::ToggleExpandPid(pid) => {
            if app.state.tree_view {
                app.state.toggle_tree_node(pid);
            } else if let Some(name) = app
                .state
                .latest
                .as_ref()
                .and_then(|s| s.processes.iter().find(|p| p.pid == pid))
                .map(|p| p.name.clone())
            {
                app.state.toggle_group_expanded(&name);
            }
        }
        UiAction::SetDrawerTab(dt) => {
            app.state.drawer_tab = dt;
            if let Some(ui) = &mut app.ui {
                ui.reset_drawer_scroll();
            }
            app.refresh_selected_detail();
        }
        UiAction::SuspendThread(tid) => {
            let msg = match suspend_thread(tid) {
                Ok(()) => format!("已暂停线程 TID {tid}"),
                Err(e) => format!("暂停线程失败: {e}"),
            };
            if let Some(ui) = &mut app.ui {
                ui.show_toast(msg);
            }
            app.refresh_selected_detail();
        }
        UiAction::ResumeThread(tid) => {
            let msg = match resume_thread(tid) {
                Ok(()) => format!("已恢复线程 TID {tid}"),
                Err(e) => format!("恢复线程失败: {e}"),
            };
            if let Some(ui) = &mut app.ui {
                ui.show_toast(msg);
            }
            app.refresh_selected_detail();
        }
        UiAction::ToggleSuspendSelected => {
            if let Some((pid, created)) = app.state.selected_process {
                app.toggle_suspend_pid(pid, created);
            }
        }
        UiAction::ToggleSuspendPid(pid, created) => {
            app.toggle_suspend_pid(pid, created);
        }
        UiAction::OpenSelectedLocation => {
            if let Some(pid) = app.state.selected_pid() {
                let path = app.process_exe_path(pid);
                app.run_task(move || {
                    let path = resolve_process_path(pid, path);
                    let ok = open_file_location(&path);
                    (if ok {
                        "已在资源管理器中定位"
                    } else {
                        "无法打开进程目录"
                    })
                    .to_owned()
                });
            }
        }
        UiAction::OpenProcessLocationPid(pid) => {
            let path = app.process_exe_path(pid);
            app.run_task(move || {
                let path = resolve_process_path(pid, path);
                let ok = open_file_location(&path);
                (if ok {
                    "已在资源管理器中定位"
                } else {
                    "无法打开进程目录"
                })
                .to_owned()
            });
        }
        UiAction::CopyProcessPathPid(pid) => {
            let path = app.process_exe_path(pid);
            if path.is_empty() {
                if let Some(worker) = &app.copy_path_worker {
                    worker.request(pid);
                }
            } else {
                if let Some(worker) = &app.copy_path_worker {
                    worker.cancel();
                }
                let ok = copy_to_clipboard(hwnd, &path);
                if let Some(ui) = &mut app.ui {
                    ui.show_toast(if ok {
                        "已复制进程路径"
                    } else {
                        "复制失败"
                    });
                }
            }
        }
        UiAction::CopyProcessSha256Pid(pid) => {
            let path = app.process_exe_path(pid);
            let clip_slot = app.pending_clipboard.clone();
            app.run_task(move || {
                let resolved = if !path.is_empty() {
                    path
                } else {
                    inspect_process(pid).map(|d| d.exe_path).unwrap_or_default()
                };
                if resolved.is_empty() {
                    return "无法获取进程可执行文件路径".to_owned();
                }
                match compute_file_sha256(&resolved) {
                    Ok(sha256) => {
                        if let Ok(mut slot) = clip_slot.lock() {
                            *slot = Some(sha256);
                        }
                        "已复制文件 SHA-256".to_owned()
                    }
                    Err(e) => format!("计算 SHA-256 失败: {e}"),
                }
            });
        }
        UiAction::LookupProcessFileHashPid(pid) => {
            let path = app.process_exe_path(pid);
            app.run_task(move || {
                let resolved = if !path.is_empty() {
                    path
                } else {
                    inspect_process(pid).map(|d| d.exe_path).unwrap_or_default()
                };
                if resolved.is_empty() {
                    return "无法获取进程可执行文件路径".to_owned();
                }
                match compute_file_sha256(&resolved) {
                    Ok(sha256) => {
                        let url = virustotal_file_url(&sha256);
                        match run_new_task(&url, false) {
                            Ok(()) => "已在浏览器中打开文件哈希查询".to_owned(),
                            Err(e) => format!("打开浏览器失败: {e}"),
                        }
                    }
                    Err(e) => format!("计算 SHA-256 失败: {e}"),
                }
            });
        }
        UiAction::CopyProcessPid(pid) => {
            let ok = copy_to_clipboard(hwnd, &pid.to_string());
            if let Some(ui) = &mut app.ui {
                ui.show_toast(if ok {
                    format!("已复制 PID {pid}")
                } else {
                    "复制失败".to_owned()
                });
            }
        }
        UiAction::SetEfficiencyModePid(pid, created, enabled) => {
            app.run_task(move || {
                match set_efficiency_mode_for_instance(pid, Some(created), enabled) {
                    Ok(()) => format!(
                        "PID {pid} {}",
                        if enabled {
                            "已开启效率模式"
                        } else {
                            "已关闭效率模式"
                        }
                    ),
                    Err(e) => format!("设置效率模式失败: {e}"),
                }
            });
        }
        UiAction::EmptyWorkingSetPid(pid, created) => {
            app.run_task(
                move || match empty_working_set_for_instance(pid, Some(created)) {
                    Ok(()) => format!("已清理 PID {pid} 闲置工作集"),
                    Err(e) => format!("内存瘦身失败: {e}"),
                },
            );
        }
        UiAction::WriteMinidumpPid(pid, created) => {
            let name = app
                .state
                .latest
                .as_ref()
                .and_then(|s| {
                    s.processes
                        .iter()
                        .find(|p| p.pid == pid && p.create_time == created)
                })
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "process".to_owned());
            if let Some(ui) = &mut app.ui {
                ui.show_toast(format!("正在为 PID {pid} 生成转储..."));
            }
            let toast_slot = app.pending_toast.clone();
            let raw_hwnd = hwnd.0 as isize;
            let spawned = std::thread::Builder::new()
                .name("velt-minidump".into())
                .spawn(Box::new(move || {
                    let path = default_minidump_path(&name, pid);
                    let msg = match write_minidump_for_instance(pid, Some(created), &path) {
                        Ok(()) => format!("已生成转储: {}", path.display()),
                        Err(e) => format!("创建转储失败: {e}"),
                    };
                    if let Ok(mut g) = toast_slot.lock() {
                        *g = Some(msg);
                    }
                    post_snapshot_ready(raw_hwnd);
                }) as Box<dyn FnOnce() + Send>);
            if let Err(error) = spawned
                && let Some(ui) = &mut app.ui
            {
                ui.show_toast(format!("创建转储失败: {error}"));
            }
        }
        UiAction::AnalyzeWaitChain(key) => {
            if app.state.contains_process_instance(key)
                && let Some(worker) = &app.wait_worker
            {
                app.state
                    .select_process_instance(key.pid, key.create_time as i64);
                worker.request(key);
                if let Some(ui) = &mut app.ui {
                    ui.show_toast("正在分析等待链…");
                }
            }
        }
        UiAction::RevealAnomaly(key) => {
            if app.state.reveal_anomaly(key) {
                app.select_tab(velt_ui::ActiveTab::Processes);
                if let Some(ui) = &mut app.ui {
                    ui.drawer_open = true;
                    ui.reset_drawer_scroll();
                    ui.scroll_to_pid(&app.state, key.pid);
                    ui.clear_toast();
                }
                app.refresh_selected_detail();
            } else if let Some(ui) = &mut app.ui {
                ui.show_toast("该进程已退出");
            }
        }
        UiAction::MuteAnomaly(key) => {
            app.state.leak_detector.mute_instance(key);
            app.state.view_rev = app.state.view_rev.wrapping_add(1);
            if let Some(ui) = &mut app.ui {
                ui.dismiss_anomaly_notifications(key);
                ui.show_toast("本次运行不再提醒");
            }
        }
        UiAction::EndSelected => {
            if let Some((pid, created)) = app.state.selected_process {
                if app.is_pid_visible(pid) {
                    app.terminate_pid_with_toast(pid, created);
                } else {
                    app.clear_selection_if_hidden();
                }
            }
        }
        UiAction::EndProcessPid(pid, created) => {
            app.terminate_pid_with_toast(pid, created);
        }
        UiAction::EndTreeSelected => {
            if let (Some((pid, created)), Some(snap)) =
                (app.state.selected_process, app.state.latest.clone())
            {
                if app.is_pid_visible(pid)
                    && snap
                        .processes
                        .iter()
                        .any(|p| p.pid == pid && p.create_time == created)
                {
                    app.run_task(move || match terminate_process_tree(pid, &snap.processes) {
                        Ok(n) => format!("已结束进程树 ({n} 个进程)"),
                        Err(e) => format!("结束进程树失败: {e}"),
                    });
                } else {
                    app.clear_selection_if_hidden();
                }
            }
        }
        UiAction::KillProcessTreePid(pid, created) => {
            if let Some(snap) = app.state.latest.clone().filter(|s| {
                s.processes
                    .iter()
                    .any(|p| p.pid == pid && p.create_time == created)
            }) {
                app.run_task(move || match terminate_process_tree(pid, &snap.processes) {
                    Ok(n) => format!("已结束进程树 ({n} 个进程)"),
                    Err(e) => format!("结束进程树失败: {e}"),
                });
            }
        }
        UiAction::JumpToPpid(ppid) => {
            if app.state.reveal_process(ppid) {
                if let Some(ui) = &mut app.ui {
                    ui.scroll_to_pid(&app.state, ppid);
                }
                app.refresh_selected_detail();
            } else if let Some(ui) = &mut app.ui {
                ui.show_toast(format!("父进程 PID {ppid} 已退出"));
            }
        }
        UiAction::SetPrioritySelected(class) => {
            if let Some((pid, created)) = app.state.selected_process {
                let msg = match set_process_priority_for_instance(pid, Some(created), class) {
                    Ok(()) => {
                        app.detail_request = None;
                        app.refresh_selected_detail();
                        format!("已更新 PID {pid} 优先级")
                    }
                    Err(e) => format!("修改优先级失败: {e}"),
                };
                if let Some(ui) = &mut app.ui {
                    ui.show_toast(msg);
                }
            }
        }
        UiAction::SetProcessPriorityPid(pid, created, class) => {
            let msg = match set_process_priority_for_instance(pid, Some(created), class) {
                Ok(()) => {
                    if app.state.selected_pid() == Some(pid) {
                        app.detail_request = None;
                        app.refresh_selected_detail();
                    }
                    format!("已更新 PID {pid} 优先级")
                }
                Err(e) => format!("修改优先级失败: {e}"),
            };
            if let Some(ui) = &mut app.ui {
                ui.show_toast(msg);
            }
        }
        UiAction::SetIoPrioritySelected(io) => {
            if let Some((pid, created)) = app.state.selected_process {
                let msg = match set_process_io_priority_for_instance(pid, Some(created), io) {
                    Ok(()) => {
                        app.detail_request = None;
                        app.refresh_selected_detail();
                        format!("已将 PID {pid} I/O 优先级设为{}", io.label())
                    }
                    Err(e) => format!("设置 I/O 优先级失败: {e}"),
                };
                if let Some(ui) = &mut app.ui {
                    ui.show_toast(msg);
                }
            }
        }
        UiAction::SetProcessIoPriorityPid(pid, created, io) => {
            let msg = match set_process_io_priority_for_instance(pid, Some(created), io) {
                Ok(()) => {
                    app.detail_request = None;
                    app.refresh_selected_detail();
                    format!("已将 PID {pid} I/O 优先级设为{}", io.label())
                }
                Err(e) => format!("设置 I/O 优先级失败: {e}"),
            };
            if let Some(ui) = &mut app.ui {
                ui.show_toast(msg);
            }
        }
        UiAction::SetMemoryPrioritySelected(level) => {
            if let Some((pid, created)) = app.state.selected_process {
                let msg = match set_process_memory_priority_for_instance(pid, Some(created), level)
                {
                    Ok(()) => {
                        app.detail_request = None;
                        app.refresh_selected_detail();
                        format!("已将 PID {pid} 内存优先级设为 {level}")
                    }
                    Err(e) => format!("设置内存优先级失败: {e}"),
                };
                if let Some(ui) = &mut app.ui {
                    ui.show_toast(msg);
                }
            }
        }
        UiAction::SetProcessMemoryPriorityPid(pid, created, level) => {
            let msg = match set_process_memory_priority_for_instance(pid, Some(created), level) {
                Ok(()) => {
                    app.detail_request = None;
                    app.refresh_selected_detail();
                    format!("已将 PID {pid} 内存优先级设为 {level}")
                }
                Err(e) => format!("设置内存优先级失败: {e}"),
            };
            if let Some(ui) = &mut app.ui {
                ui.show_toast(msg);
            }
        }
        UiAction::AttachDebuggerPid(pid, created) => {
            app.run_task(
                move || match attach_debugger_for_instance(pid, Some(created)) {
                    Ok(()) => format!("已启动调试器附加到 PID {pid}"),
                    Err(velt_core::CoreError::NotFound) => {
                        "进程已退出，或尚未设置调试器".to_owned()
                    }
                    Err(e) => format!("附加调试器失败: {e}"),
                },
            );
        }
        UiAction::ToggleCoreAffinity(core_idx) => {
            if let Some((pid, created)) = app.state.selected_process {
                let cur_mask = app
                    .ui
                    .as_ref()
                    .and_then(|u| u.selected_detail.as_ref())
                    .filter(|d| d.pid == pid)
                    .map(|d| d.affinity_mask)
                    .unwrap_or(0);
                let new_mask = cur_mask ^ (1usize << core_idx);
                let msg = if new_mask == 0 {
                    "至少保留 1 个核心".to_string()
                } else {
                    match set_process_affinity_for_instance(pid, Some(created), new_mask) {
                        Ok(()) => {
                            app.detail_request = None;
                            app.refresh_selected_detail();
                            format!("已更新 PID {pid} 亲和性")
                        }
                        Err(e) => format!("绑核失败: {e}"),
                    }
                };
                if let Some(ui) = &mut app.ui {
                    ui.show_toast(msg);
                }
            }
        }
        UiAction::SetAffinityPreset(preset) => {
            if let Some((pid, created)) = app.state.selected_process {
                let sys_mask = app
                    .ui
                    .as_ref()
                    .and_then(|u| u.selected_detail.as_ref())
                    .filter(|d| d.pid == pid)
                    .map(|d| d.system_affinity_mask)
                    .unwrap_or(0);
                let target_mask = match preset {
                    AffinityPreset::All => sys_mask,
                    AffinityPreset::PCores => sys_mask & 0x0F,
                    AffinityPreset::ECores => sys_mask & !0x0F,
                };
                let target_mask = if target_mask == 0 {
                    sys_mask
                } else {
                    target_mask
                };
                if target_mask != 0 {
                    let msg =
                        match set_process_affinity_for_instance(pid, Some(created), target_mask) {
                            Ok(()) => {
                                app.detail_request = None;
                                app.refresh_selected_detail();
                                format!("已应用 PID {pid} 亲和性预设")
                            }
                            Err(e) => format!("绑核失败: {e}"),
                        };
                    if let Some(ui) = &mut app.ui {
                        ui.show_toast(msg);
                    }
                }
            }
        }
        UiAction::CopyCommandLine => {
            let text = app
                .ui
                .as_ref()
                .and_then(|u| u.selected_detail.as_ref())
                .map(|d| {
                    if !d.command_line.is_empty() {
                        d.command_line.clone()
                    } else {
                        d.exe_path.clone()
                    }
                })
                .unwrap_or_default();
            let msg = if !text.is_empty() && copy_to_clipboard(hwnd, &text) {
                "已复制命令行"
            } else {
                "无可用命令行可复制"
            };
            if let Some(ui) = &mut app.ui {
                ui.show_toast(msg);
            }
        }
        UiAction::CopyProcessCommandLinePid(pid) => {
            let mut text = app
                .state
                .latest
                .as_ref()
                .and_then(|s| s.processes.iter().find(|p| p.pid == pid))
                .map(|p| {
                    if !p.command_line.is_empty() {
                        p.command_line.to_string()
                    } else {
                        p.exe_path.to_string()
                    }
                })
                .unwrap_or_default();
            if text.is_empty()
                && let Ok(detail) = inspect_process(pid)
            {
                text = if !detail.command_line.is_empty() {
                    detail.command_line
                } else {
                    detail.exe_path
                };
            }
            let msg = if !text.is_empty() && copy_to_clipboard(hwnd, &text) {
                "已复制命令行"
            } else {
                "无可用命令行可复制"
            };
            if let Some(ui) = &mut app.ui {
                ui.show_toast(msg);
            }
        }
        UiAction::SetProcessAffinityPresetPid(pid, created, preset) => {
            let cached_mask = app
                .ui
                .as_ref()
                .and_then(|u| u.selected_detail.as_ref())
                .filter(|d| d.pid == pid)
                .map(|d| d.system_affinity_mask)
                .unwrap_or(0);
            app.run_task(move || {
                let sys_mask = if cached_mask != 0 {
                    cached_mask
                } else {
                    inspect_process_for_instance(pid, Some(created))
                        .map(|d| d.system_affinity_mask)
                        .unwrap_or(0)
                };
                if sys_mask == 0 {
                    return format!("无法获取 PID {pid} 亲和性掩码");
                }
                let target_mask = match preset {
                    AffinityPreset::All => sys_mask,
                    AffinityPreset::PCores => sys_mask & 0x0F,
                    AffinityPreset::ECores => sys_mask & !0x0F,
                };
                let target_mask = if target_mask == 0 {
                    sys_mask
                } else {
                    target_mask
                };
                match set_process_affinity_for_instance(pid, Some(created), target_mask) {
                    Ok(()) => format!("已应用 PID {pid} 亲和性预设"),
                    Err(e) => format!("绑核失败: {e}"),
                }
            });
        }
        UiAction::AddProcessRulePid(pid) => {
            let proc_name = app
                .state
                .latest
                .as_ref()
                .and_then(|s| s.processes.iter().find(|p| p.pid == pid))
                .map(|p| p.name.clone())
                .unwrap_or_default();
            app.select_tab(velt_ui::ActiveTab::Settings);
            if let Some(ui) = &mut app.ui {
                ui.reveal_process_rules();
                if !proc_name.is_empty() {
                    ui.rule_input = proc_name.clone();
                    ui.set_focused_input(velt_ui::FocusedInput::RuleInput);
                    ui.show_toast(format!("已为 {proc_name} 预填自动规则，可选择动作后添加"));
                } else {
                    ui.show_toast("请填写进程名并添加自动规则");
                }
            }
        }
        UiAction::ToggleWindowTopmostPid(pid) => {
            app.run_task(move || match toggle_window_topmost(pid) {
                Ok(true) => "已置顶进程窗口".to_owned(),
                Ok(false) => "已取消置顶窗口".to_owned(),
                Err(e) => format!("置顶窗口失败: {e}"),
            });
        }
        UiAction::ToggleLeakFilter => {
            let active = app.state.toggle_leak_filter();
            if let Some(ui) = &mut app.ui {
                ui.reset_scroll();
                if active {
                    ui.show_toast("已筛选资源异常进程");
                }
            }
            app.refresh_selected_detail();
        }
        UiAction::IgnoreAnomalyProgram(key) => {
            let name = app
                .state
                .latest
                .as_ref()
                .and_then(|s| {
                    s.processes
                        .iter()
                        .find(|p| velt_core::ProcessKey::from(*p) == key)
                })
                .filter(|_| app.state.contains_process_instance(key))
                .map(|p| p.name.clone());
            if let Some(name) = name {
                app.state.leak_detector.ignore_process(&name);
                app.state.view_rev = app.state.view_rev.wrapping_add(1);
                {
                    let mut st = app.pill_shared.borrow_mut();
                    if !st
                        .settings
                        .leak_ignored_processes
                        .iter()
                        .any(|n| n.eq_ignore_ascii_case(&name))
                    {
                        st.settings.leak_ignored_processes.push(name.clone());
                        st.save_settings();
                    }
                }
                if let Some(ui) = &mut app.ui {
                    if !ui
                        .leak_ignored_processes
                        .iter()
                        .any(|n| n.eq_ignore_ascii_case(&name))
                    {
                        ui.leak_ignored_processes.push(name.clone());
                    }
                    ui.sync_anomaly_notifications(&app.state.leak_detector);
                    ui.show_toast(format!("已忽略 {name} 的异常提示"));
                }
            }
        }
        UiAction::CopyProcessNamePid(pid) => {
            let name = app
                .state
                .latest
                .as_ref()
                .and_then(|s| s.processes.iter().find(|p| p.pid == pid))
                .map(|p| p.name.clone())
                .unwrap_or_default();
            let ok = !name.is_empty() && copy_to_clipboard(hwnd, &name);
            if let Some(ui) = &mut app.ui {
                ui.show_toast(if ok {
                    format!("已复制名称 {name}")
                } else {
                    "复制失败".to_owned()
                });
            }
        }
        UiAction::CopyProcessRowPid(pid) => {
            let detail = app
                .state
                .visible_process_items()
                .into_iter()
                .find(|item| item.category_header.is_none() && item.row.pid == pid)
                .map(|item| velt_state::format_process_row_detail(&item.row))
                .or_else(|| {
                    app.state
                        .latest
                        .as_ref()
                        .and_then(|s| s.processes.iter().find(|p| p.pid == pid))
                        .map(|p| {
                            velt_state::format_process_row_detail(&velt_state::ProcessRow::from(p))
                        })
                });
            let ok = detail
                .as_deref()
                .is_some_and(|text| copy_to_clipboard(hwnd, text));
            if let Some(ui) = &mut app.ui {
                ui.show_toast(if ok {
                    "已复制进程整行详情"
                } else {
                    "复制失败"
                });
            }
        }
        UiAction::CenterWindowPid(pid) => {
            app.run_task(move || match center_process_window(pid) {
                Ok(()) => "已将窗口拉回屏幕居中".to_owned(),
                Err(e) => format!("居中窗口失败: {e}"),
            });
        }
        _ => return None,
    }
    Some(DispatchFlow::Continue)
}
