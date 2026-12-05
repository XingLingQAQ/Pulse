#![windows_subsystem = "windows"]

use pulse_core::{
    CoreError, PriorityClass, inspect_process, is_taskmgr_replaced, list_startup_items,
    resume_process, set_process_affinity, set_process_priority, set_startup_enabled,
    set_taskmgr_replacement, suspend_process, terminate_process, terminate_process_tree,
};
use pulse_state::{AppState, CollectorLoop, SharedSnapshot, SortColumn, ViewMode};
use pulse_ui::{ActiveTab, PulseUi, UiAction};
use pulse_win32::{
    WindowConfig, WindowHandler, close_window, copy_to_clipboard, hide_to_tray, invalidate,
    post_snapshot_ready, relaunch_elevated, run_window, toggle_maximize_window,
};
use windows::Win32::Foundation::HWND;

struct PulseApp {
    state: AppState,
    shared: SharedSnapshot,
    collector: Option<CollectorLoop>,
    ui: Option<PulseUi>,
    dpi: u32,
}

impl PulseApp {
    fn new() -> Self {
        Self {
            state: AppState::new(),
            shared: SharedSnapshot::new(),
            collector: None,
            ui: None,
            dpi: 96,
        }
    }

    fn refresh_selected_detail(&mut self) {
        if self.state.mode != ViewMode::Pro {
            return;
        }
        let pid = self
            .state
            .selected_pid
            .or_else(|| self.state.visible_rows().first().map(|r| r.pid));
        if let (Some(pid), Some(ui)) = (pid, &mut self.ui) {
            self.state.selected_pid = Some(pid);
            ui.selected_detail = inspect_process(pid).ok();
        }
    }
}

impl WindowHandler for PulseApp {
    fn on_create(&mut self, hwnd: HWND, dpi: u32) {
        self.dpi = dpi;
        if let Ok(mut ui) = PulseUi::new(dpi) {
            ui.ifeo_enabled = is_taskmgr_replaced();
            self.ui = Some(ui);
        }
        let raw_hwnd = hwnd.0 as isize;
        let shared = self.shared.clone();
        if let Ok(loop_handle) = CollectorLoop::start(
            shared,
            1000,
            Box::new(move || post_snapshot_ready(raw_hwnd)),
        ) {
            self.collector = Some(loop_handle);
        }
    }

    fn on_paint(&mut self, hwnd: HWND) {
        if let Some(ui) = &mut self.ui {
            ui.paint(hwnd, &self.state);
        }
    }

    fn on_resize(&mut self, hwnd: HWND, width: u32, height: u32) {
        if let Some(ui) = &mut self.ui {
            ui.resize(width, height, self.dpi);
        }
        invalidate(hwnd);
    }

    fn on_dpi_changed(&mut self, hwnd: HWND, dpi: u32) {
        self.dpi = dpi;
        if let Some(ui) = &mut self.ui {
            ui.set_dpi(dpi);
        }
        invalidate(hwnd);
    }

    fn on_mouse_move(&mut self, hwnd: HWND, x: f32, y: f32) {
        if let Some(ui) = &mut self.ui {
            ui.hover_pos = (x, y);
        }
        invalidate(hwnd);
    }

    fn on_mouse_down(&mut self, hwnd: HWND, x: f32, y: f32) {
        let action = match &self.ui {
            Some(ui) => ui.hit_test(x, y),
            None => UiAction::None,
        };

        if let Some(ui) = &mut self.ui {
            ui.search_focused = action == UiAction::FocusSearch;
            ui.status_toast = None;
        }

        match action {
            UiAction::None => {}
            UiAction::SelectTab(tab) => {
                if let Some(ui) = &mut self.ui {
                    ui.active_tab = tab;
                    ui.scroll_offset = 0.0;
                    if tab == ActiveTab::Startup {
                        if let Ok(items) = list_startup_items() {
                            ui.startups = items;
                        }
                    }
                }
            }
            UiAction::SelectMetric(metric) => {
                if let Some(ui) = &mut self.ui {
                    ui.active_metric = metric;
                }
            }
            UiAction::SetMode(mode) => {
                self.state.mode = mode;
                self.refresh_selected_detail();
            }
            UiAction::SetFilter(filter) => {
                self.state.filter = filter;
                if let Some(ui) = &mut self.ui {
                    ui.scroll_offset = 0.0;
                }
            }
            UiAction::ToggleTreeView => {
                self.state.tree_view = !self.state.tree_view;
            }
            UiAction::ToggleSuspendSelected => {
                if let Some(pid) = self.state.selected_pid {
                    let suspended = self
                        .state
                        .latest
                        .as_ref()
                        .and_then(|s| s.processes.iter().find(|p| p.pid == pid))
                        .is_some_and(|p| p.is_suspended);
                    let res = if suspended {
                        resume_process(pid)
                    } else {
                        suspend_process(pid)
                    };
                    let msg = match res {
                        Ok(()) => {
                            if suspended {
                                format!("已恢复 PID {pid}")
                            } else {
                                format!("已挂起 PID {pid}")
                            }
                        }
                        Err(e) => format!("操作失败: {e}"),
                    };
                    if let Some(ui) = &mut self.ui {
                        ui.status_toast = Some(msg);
                    }
                }
            }
            UiAction::CycleSort => {
                self.state.sort = match self.state.sort {
                    SortColumn::Memory => SortColumn::Cpu,
                    SortColumn::Cpu => SortColumn::Name,
                    SortColumn::Name => SortColumn::Memory,
                };
            }
            UiAction::TogglePause => {
                self.state.paused = !self.state.paused;
            }
            UiAction::ToggleTheme => {
                if let Some(ui) = &mut self.ui {
                    ui.theme.toggle();
                }
            }
            UiAction::ToggleRenderMode => {
                if let Some(ui) = &mut self.ui {
                    ui.toggle_software_render();
                }
            }
            UiAction::ToggleIfeo => {
                let target = self.ui.as_ref().is_some_and(|u| !u.ifeo_enabled);
                let msg = match set_taskmgr_replacement(target) {
                    Ok(()) => {
                        if let Some(ui) = &mut self.ui {
                            ui.ifeo_enabled = is_taskmgr_replaced();
                        }
                        if target {
                            "已接管系统任务管理器 (IFEO)".to_string()
                        } else {
                            "已还原 Windows 原生任务管理器".to_string()
                        }
                    }
                    Err(CoreError::AccessDenied) => {
                        if relaunch_elevated() {
                            "需要管理员权限，已请求 UAC 提权".to_string()
                        } else {
                            "需要管理员权限才能修改 IFEO".to_string()
                        }
                    }
                    Err(e) => format!("IFEO 操作失败: {e}"),
                };
                if let Some(ui) = &mut self.ui {
                    ui.status_toast = Some(msg);
                }
            }
            UiAction::ToggleStartup(idx) => {
                let item = self.ui.as_ref().and_then(|u| u.startups.get(idx)).cloned();
                if let Some(item) = item {
                    let target = !item.enabled;
                    let msg = match set_startup_enabled(&item, target) {
                        Ok(()) => {
                            if let Some(ui) = &mut self.ui {
                                if let Some(slot) = ui.startups.get_mut(idx) {
                                    slot.enabled = target;
                                }
                            }
                            format!("{} {}", item.name, if target { "已启用" } else { "已禁用" })
                        }
                        Err(CoreError::AccessDenied) => {
                            if relaunch_elevated() {
                                "系统启动项需管理员权限，已请求 UAC".to_string()
                            } else {
                                "需要管理员权限才能修改此启动项".to_string()
                            }
                        }
                        Err(e) => format!("修改启动项失败: {e}"),
                    };
                    if let Some(ui) = &mut self.ui {
                        ui.status_toast = Some(msg);
                    }
                }
            }
            UiAction::FocusSearch => {}
            UiAction::SelectProcess(pid) => {
                self.state.selected_pid = Some(pid);
                self.refresh_selected_detail();
            }
            UiAction::EndSelected => {
                if let Some(pid) = self.state.selected_pid {
                    let msg = match terminate_process(pid) {
                        Ok(()) => format!("已结束进程 PID {pid}"),
                        Err(e) => format!("结束失败: {e}"),
                    };
                    if let Some(ui) = &mut self.ui {
                        ui.status_toast = Some(msg);
                    }
                }
            }
            UiAction::EndTreeSelected => {
                if let (Some(pid), Some(snap)) = (self.state.selected_pid, &self.state.latest) {
                    let msg = match terminate_process_tree(pid, &snap.processes) {
                        Ok(n) => format!("已结束进程树 ({n} 个进程)"),
                        Err(e) => format!("结束进程树失败: {e}"),
                    };
                    if let Some(ui) = &mut self.ui {
                        ui.status_toast = Some(msg);
                    }
                }
            }
            UiAction::TogglePrioritySelected => {
                if let Some(pid) = self.state.selected_pid {
                    let is_high = self
                        .ui
                        .as_ref()
                        .and_then(|u| u.selected_detail.as_ref())
                        .filter(|d| d.pid == pid)
                        .is_some_and(|d| d.priority_class == PriorityClass::High);
                    let target = if is_high {
                        PriorityClass::Normal
                    } else {
                        PriorityClass::High
                    };
                    let msg = match set_process_priority(pid, target) {
                        Ok(()) => {
                            self.refresh_selected_detail();
                            if is_high {
                                "已恢复正常优先级".to_string()
                            } else {
                                "已设为高优先级".to_string()
                            }
                        }
                        Err(e) => format!("修改优先级失败: {e}"),
                    };
                    if let Some(ui) = &mut self.ui {
                        ui.status_toast = Some(msg);
                    }
                }
            }
            UiAction::ToggleCoreAffinity(core_idx) => {
                if let Some(pid) = self.state.selected_pid {
                    let cur_mask = self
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
                        match set_process_affinity(pid, new_mask) {
                            Ok(()) => {
                                self.refresh_selected_detail();
                                format!("已更新 PID {pid} 亲和性")
                            }
                            Err(e) => format!("绑核失败: {e}"),
                        }
                    };
                    if let Some(ui) = &mut self.ui {
                        ui.status_toast = Some(msg);
                    }
                }
            }
            UiAction::CopyCommandLine => {
                let text = self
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
                    "已复制命令行".to_string()
                } else {
                    "无可用命令行可复制".to_string()
                };
                if let Some(ui) = &mut self.ui {
                    ui.status_toast = Some(msg);
                }
            }
            UiAction::LocatePortPid(pid) => {
                self.state.selected_pid = Some(pid);
                self.state.mode = ViewMode::Pro;
                self.state.search_query.clear();
                if let Some(ui) = &mut self.ui {
                    ui.active_tab = ActiveTab::Processes;
                    ui.scroll_offset = 0.0;
                    ui.status_toast = Some(format!("已定位 PID {pid}"));
                }
                self.refresh_selected_detail();
            }
            UiAction::KillPortPid(pid) => {
                let msg = match terminate_process(pid) {
                    Ok(()) => format!("已结束 PID {pid}"),
                    Err(e) => format!("结束失败: {e}"),
                };
                if let Some(ui) = &mut self.ui {
                    ui.status_toast = Some(msg);
                }
            }
            UiAction::WinMinimize => {
                if let Some(ui) = &mut self.ui {
                    ui.discard_resources();
                }
                hide_to_tray(hwnd);
                return;
            }
            UiAction::WinMaximize => toggle_maximize_window(hwnd),
            UiAction::WinClose => close_window(hwnd),
        }
        invalidate(hwnd);
    }

    fn on_mouse_wheel(&mut self, hwnd: HWND, delta: f32) {
        let count = match self.ui.as_ref().map(|u| u.active_tab) {
            Some(ActiveTab::Network) => self.state.visible_ports().len(),
            Some(ActiveTab::Startup) => self.ui.as_ref().map_or(0, |u| u.startups.len()),
            _ => self.state.visible_rows().len(),
        };
        if let Some(ui) = &mut self.ui {
            ui.scroll(delta, count);
        }
        invalidate(hwnd);
    }

    fn on_key_down(&mut self, hwnd: HWND, vk: u16, ctrl: bool) {
        if ctrl && (vk == b'F' as u16) {
            if let Some(ui) = &mut self.ui {
                ui.search_focused = true;
            }
            invalidate(hwnd);
        } else if vk == 0x1B {
            if let Some(ui) = &mut self.ui {
                ui.search_focused = false;
            }
            self.state.search_query.clear();
            invalidate(hwnd);
        }
    }

    fn on_char(&mut self, hwnd: HWND, ch: char) {
        let focused = self.ui.as_ref().is_some_and(|u| u.search_focused);
        if !focused {
            return;
        }
        if ch == '\u{8}' {
            self.state.search_query.pop();
        } else if !ch.is_control() {
            self.state.search_query.push(ch);
        }
        if let Some(ui) = &mut self.ui {
            ui.scroll_offset = 0.0;
        }
        invalidate(hwnd);
    }

    fn on_snapshot_ready(&mut self, hwnd: HWND) {
        if let Some(snap) = self.shared.load() {
            self.state.apply_snapshot(snap);
            if self.state.mode == ViewMode::Pro
                && self
                    .ui
                    .as_ref()
                    .is_some_and(|u| u.selected_detail.is_none())
            {
                self.refresh_selected_detail();
            }
            invalidate(hwnd);
        }
    }

    fn on_hidden_to_tray(&mut self) {
        if let Some(ui) = &mut self.ui {
            ui.discard_resources();
        }
    }

    fn is_drag_region(&self, x: f32, y: f32) -> bool {
        self.ui.as_ref().is_some_and(|u| u.is_drag_region(x, y))
    }

    fn ime_position(&self) -> Option<(f32, f32)> {
        self.ui.as_ref().and_then(|u| u.ime_position())
    }
}

fn main() {
    let _ = run_window(WindowConfig::default(), PulseApp::new());
}
