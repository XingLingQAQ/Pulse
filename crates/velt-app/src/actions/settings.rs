use velt_core::autostart_task::{RemoveOutcome, TaskStatus};
use velt_core::{
    CloseBehavior, CoreError, TaskbarDockSide, WatchdogRule, is_run_at_startup,
    is_taskmgr_replaced, set_run_at_startup, set_taskmgr_replacement,
};
use velt_ui::theme::{AccentColor, Theme, ThemeMode};
use velt_ui::{AutostartState, UiAction, UpdateStatus};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{SW_MINIMIZE, ShowWindow};

use super::DispatchFlow;
use crate::{
    Maintenance, VeltApp, close_window, force_close_window, hide_to_tray, invalidate,
    set_pill_opacity, set_window_topmost, sync_pills_layout, to_win32_tray_style,
    toggle_maximize_window, update_tray_icon_metrics,
};

fn apply_autostart_toggle<E>(
    enable: bool,
    other_enabled: bool,
    mut set_target: impl FnMut(bool) -> Result<(), E>,
    mut set_other: impl FnMut(bool) -> Result<(), E>,
) -> Result<(), E> {
    if enable && other_enabled {
        set_other(false)?;
    }
    if let Err(error) = set_target(enable) {
        if enable && other_enabled {
            set_other(true)?;
        }
        return Err(error);
    }
    Ok(())
}

fn normal_startup_error(action: &str, error: CoreError) -> String {
    use windows::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_NOT_FOUND, WIN32_ERROR,
    };
    let code = match error {
        CoreError::Win32(code) => WIN32_ERROR(code).to_hresult(),
        CoreError::AccessDenied => ERROR_ACCESS_DENIED.to_hresult(),
        CoreError::NotFound => ERROR_NOT_FOUND.to_hresult(),
        CoreError::NtStatus(code) => windows::core::HRESULT(code),
    };
    let hint = if code == ERROR_ALREADY_EXISTS.to_hresult() {
        "另一位置的 Velt 正在使用此设置，请先在那里关闭"
    } else if code == ERROR_ACCESS_DENIED.to_hresult() {
        "请检查账户权限后重试"
    } else {
        "请重新打开设置后重试"
    };
    format!("{action}失败（0x{:08X}），{hint}", code.0 as u32)
}

fn elevated_startup_error(error: velt_core::autostart_task::TaskQueryError) -> String {
    let hint = if error.code == windows::Win32::Foundation::ERROR_ALREADY_EXISTS.to_hresult() {
        "另一位置或账户正在使用此启动项，请先在那里关闭"
    } else if error.code == windows::Win32::Foundation::ERROR_ACCESS_DENIED.to_hresult() {
        "请以管理员身份重启后重试"
    } else {
        "请重新打开设置后重试"
    };
    format!("{error}，{hint}")
}

fn query_elevated_startup() -> Result<TaskStatus, String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("无法获取程序位置，请重新启动后重试（{e}）"))?;
    velt_core::autostart_task::query(&exe).map_err(elevated_startup_error)
}

impl VeltApp {
    pub(crate) fn refresh_autostart_settings(&mut self) {
        let normal = is_run_at_startup();
        let high = query_elevated_startup();
        if let Ok(enabled) = &normal {
            self.pill_shared.borrow_mut().settings.launch_at_startup = *enabled;
        }
        if let Some(ui) = &mut self.ui {
            ui.launch_at_startup = match normal {
                Ok(true) => AutostartState::Enabled,
                Ok(false) => AutostartState::Disabled,
                Err(error) => AutostartState::Unknown(normal_startup_error("读取普通自启", error)),
            };
            ui.elevated_autostart = match high {
                Ok(TaskStatus::Enabled) => AutostartState::Enabled,
                Ok(TaskStatus::Missing | TaskStatus::Disabled) => AutostartState::Disabled,
                Ok(TaskStatus::Foreign) => AutostartState::Foreign,
                Ok(TaskStatus::InvalidConfiguration) => AutostartState::InvalidConfiguration,
                Err(error) => AutostartState::Unknown(error),
            };
        }
    }
}

fn autostart_toggle_plan(
    elevated: bool,
    normal: impl FnOnce() -> Result<bool, String>,
    high: impl FnOnce() -> Result<TaskStatus, String>,
) -> Result<(bool, bool), String> {
    if !elevated {
        if normal()? {
            return Ok((false, false));
        }
        return match high()? {
            TaskStatus::Enabled => Ok((true, true)),
            TaskStatus::Missing | TaskStatus::Disabled => Ok((true, false)),
            TaskStatus::Foreign => Err("另一位置或账户正在使用高权限自启，请先在那里关闭".into()),
            TaskStatus::InvalidConfiguration => {
                Err("高权限自启设置异常，请先修复或关闭后再试".into())
            }
        };
    }
    match high()? {
        TaskStatus::Enabled => Ok((false, false)),
        TaskStatus::Foreign => Err("另一位置或账户正在使用高权限自启，请先在那里关闭".into()),
        TaskStatus::Missing | TaskStatus::Disabled | TaskStatus::InvalidConfiguration => {
            Ok((true, normal()?))
        }
    }
}

fn change_autostart(app: &mut VeltApp, elevated: bool) {
    let message = (|| -> Result<String, String> {
        let (enable, other_enabled) = autostart_toggle_plan(
            elevated,
            || is_run_at_startup().map_err(|e| normal_startup_error("读取普通自启", e)),
            query_elevated_startup,
        )?;
        if (elevated || enable && other_enabled) && !velt_core::is_elevated() {
            return Err("请先点击“以管理员身份重启”，再更改高权限自启".into());
        }
        let set_normal = |enabled| {
            set_run_at_startup(enabled).map_err(|e| normal_startup_error("更改普通自启", e))
        };
        let set_high = |enabled| {
            let exe = std::env::current_exe()
                .map_err(|e| format!("无法获取程序位置，请重新启动后重试（{e}）"))?;
            if enabled {
                velt_core::autostart_task::enable(&exe).map_err(elevated_startup_error)
            } else {
                match velt_core::autostart_task::remove(&exe).map_err(elevated_startup_error)? {
                    RemoveOutcome::Removed | RemoveOutcome::Missing => Ok(()),
                    RemoveOutcome::Foreign => {
                        Err("启动项已属于另一位置或账户，未作更改，请重新打开设置".into())
                    }
                }
            }
        };
        if elevated {
            apply_autostart_toggle(enable, other_enabled, set_high, set_normal)?;
        } else {
            apply_autostart_toggle(enable, other_enabled, set_normal, set_high)?;
        }
        Ok(match (elevated, enable) {
            (true, true) => "已开启高权限自启，普通自启已关闭",
            (true, false) => "已关闭高权限自启",
            (false, true) => "已开启普通自启动",
            (false, false) => "已关闭普通自启动",
        }
        .into())
    })();
    app.refresh_autostart_settings();
    if let Some(ui) = &mut app.ui {
        ui.show_toast(message.unwrap_or_else(|message| message));
    }
}

pub(crate) fn handle(app: &mut VeltApp, hwnd: HWND, action: &UiAction) -> Option<DispatchFlow> {
    match *action {
        UiAction::FocusCustomAccentInput => {}
        UiAction::ApplyCustomAccent => {
            let raw = app
                .ui
                .as_ref()
                .map(|u| {
                    u.custom_accent_input
                        .trim()
                        .trim_start_matches('#')
                        .to_owned()
                })
                .unwrap_or_default();
            if raw.len() == 6
                && let Ok(hex) = u32::from_str_radix(&raw, 16)
            {
                let dark = app.pill_shared.borrow().settings.theme_dark;
                let mode = if dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                };
                let theme = Theme::with_custom_accent(mode, AccentColor::Custom, Some(hex));
                {
                    let mut st = app.pill_shared.borrow_mut();
                    st.theme = theme;
                    st.settings.accent_color = AccentColor::Custom as u8;
                    st.settings.custom_accent_hex = Some(hex);
                    st.save_settings();
                }
                if let Some(ph) = app.pill_shared.borrow().pill_hwnd {
                    invalidate(ph);
                }
                if let Some(sh) = app.pill_shared.borrow().pill_hwnd_secondary {
                    invalidate(sh);
                }
                if let Some(ui) = &mut app.ui {
                    ui.set_custom_accent(AccentColor::Custom, Some(hex));
                    ui.clear_text_focus();
                    ui.show_toast(format!("已应用自定义主题色 #{hex:06X}"));
                }
            } else if let Some(ui) = &mut app.ui {
                ui.show_toast("请输入 6 位十六进制色值，例如 #3B82F6");
            }
        }
        UiAction::SetThemeDark(dark) => {
            let accent = AccentColor::from_u8(app.pill_shared.borrow().settings.accent_color);
            let mode = if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            };
            let theme = Theme::with_accent(mode, accent);
            {
                let mut st = app.pill_shared.borrow_mut();
                st.theme = theme;
                st.settings.theme_dark = dark;
                st.save_settings();
            }
            if let Some(ph) = app.pill_shared.borrow().pill_hwnd {
                invalidate(ph);
            }
            if let Some(ui) = &mut app.ui {
                ui.theme = theme;
            }
        }
        UiAction::SetAccentColor(v) => {
            let accent = AccentColor::from_u8(v);
            let dark = app.pill_shared.borrow().settings.theme_dark;
            let mode = if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            };
            let theme = Theme::with_accent(mode, accent);
            {
                let mut st = app.pill_shared.borrow_mut();
                st.theme = theme;
                st.settings.accent_color = v;
                st.save_settings();
            }
            if let Some(ph) = app.pill_shared.borrow().pill_hwnd {
                invalidate(ph);
            }
            if let Some(sh) = app.pill_shared.borrow().pill_hwnd_secondary {
                invalidate(sh);
            }
            if let Some(ui) = &mut app.ui {
                ui.set_accent_color(accent);
            }
        }
        UiAction::SetRowDensity(v) => {
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.row_density = v;
                st.save_settings();
            }
            if let Some(ui) = &mut app.ui {
                ui.row_density = v;
            }
        }
        UiAction::SetFontScalePct(pct) => {
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.font_scale_pct = pct;
                st.save_settings();
            }
            if let Some(ui) = &mut app.ui {
                ui.set_font_scale_pct(pct);
            }
        }
        UiAction::SetSampleInterval(ms) => {
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.sample_interval_ms = ms;
                st.save_settings();
            }
            if let Some(ui) = &mut app.ui {
                ui.sample_interval_ms = ms;
                ui.show_toast(format!("刷新频率已设为 {ms} ms"));
            }
            app.restart_collector(ms);
        }
        UiAction::RecordMemoryHotkey => {
            if let Some(ui) = &mut app.ui {
                ui.begin_hotkey_recording();
            }
        }
        UiAction::ClearMemoryHotkey => app.configure_memory_hotkey(hwnd, None, true),
        UiAction::ToggleEscClosesWindow => {
            let mut st = app.pill_shared.borrow_mut();
            st.settings.esc_closes_window = !st.settings.esc_closes_window;
            if let Some(ui) = &mut app.ui {
                ui.esc_closes_window = st.settings.esc_closes_window;
            }
            st.save_settings();
        }
        UiAction::SetCloseBehavior(behavior) => {
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.close_behavior = behavior;
                st.save_settings();
            }
            if let Some(ui) = &mut app.ui {
                ui.close_behavior = behavior;
            }
        }
        UiAction::CloseModalCancel => {
            if let Some(ui) = &mut app.ui {
                ui.dismiss_close_modal();
            }
        }
        UiAction::CloseModalToggleRemember => {
            if let Some(ui) = &mut app.ui {
                ui.toggle_close_modal_remember();
            }
        }
        UiAction::CloseModalMinimizeToTray => {
            let remember = app.ui.as_ref().is_some_and(|u| u.close_modal_remember);
            if remember {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.close_behavior = CloseBehavior::MinimizeToTray;
                st.save_settings();
            }
            if let Some(ui) = &mut app.ui {
                if remember {
                    ui.close_behavior = CloseBehavior::MinimizeToTray;
                }
                ui.dismiss_close_modal();
            }
            hide_to_tray(hwnd);
            return Some(DispatchFlow::ReturnEarly);
        }
        UiAction::CloseModalExit => {
            let remember = app.ui.as_ref().is_some_and(|u| u.close_modal_remember);
            if remember {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.close_behavior = CloseBehavior::Exit;
                st.save_settings();
            }
            if let Some(ui) = &mut app.ui {
                if remember {
                    ui.close_behavior = CloseBehavior::Exit;
                }
                ui.dismiss_close_modal();
            }
            force_close_window(hwnd);
            return Some(DispatchFlow::ReturnEarly);
        }
        UiAction::ToggleAlwaysOnTop => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.always_on_top = !st.settings.always_on_top;
                st.save_settings();
                st.settings.always_on_top
            };
            set_window_topmost(hwnd, next);
            if let Some(ui) = &mut app.ui {
                ui.always_on_top = next;
                ui.show_toast(if next {
                    "已开启主窗口始终置顶"
                } else {
                    "已取消主窗口置顶"
                });
            }
        }
        UiAction::ToggleTrimOnTrayHide => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.trim_on_tray_hide = !st.settings.trim_on_tray_hide;
                st.save_settings();
                st.settings.trim_on_tray_hide
            };
            if let Some(ui) = &mut app.ui {
                ui.trim_on_tray_hide = next;
                ui.show_toast(if next {
                    "已开启隐藏到托盘时自动释放内存"
                } else {
                    "已关闭隐藏到托盘时自动释放内存"
                });
            }
        }
        UiAction::ToggleHardwareAcceleration => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.hardware_acceleration = !st.settings.hardware_acceleration;
                st.save_settings();
                st.settings.hardware_acceleration
            };
            let pref = if next {
                velt_ui::painter::RenderPreference::Auto
            } else {
                velt_ui::painter::RenderPreference::Software
            };
            if let Some(ui) = &mut app.ui {
                ui.set_render_preference(pref);
                ui.show_toast(if next {
                    "已开启硬件加速"
                } else {
                    "已关闭硬件加速"
                });
            }
        }
        UiAction::ToggleAutoCheckUpdate => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.auto_check_update = !st.settings.auto_check_update;
                st.save_settings();
                st.settings.auto_check_update
            };
            if let Some(ui) = &mut app.ui {
                ui.auto_check_update = next;
            }
        }
        UiAction::ToggleAutoUpdate => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.auto_update = !st.settings.auto_update;
                st.save_settings();
                st.settings.auto_update
            };
            if let Some(ui) = &mut app.ui {
                ui.auto_update = next;
            }
        }
        UiAction::CheckForUpdates => {
            app.spawn_update_check(hwnd.0 as isize, 0);
        }
        UiAction::InstallUpdate => {
            let target = app.ui.as_ref().and_then(|ui| match &ui.update_status {
                UpdateStatus::Available {
                    latest_tag,
                    download_url: Some(url),
                    ..
                } => Some((latest_tag.clone(), url.clone())),
                _ => None,
            });
            if let Some((tag, url)) = target {
                app.spawn_update_download(hwnd.0 as isize, tag, url);
            }
        }
        UiAction::OpenReleasePage => {
            let url = app
                .ui
                .as_ref()
                .and_then(|ui| match &ui.update_status {
                    UpdateStatus::Available { html_url, .. } => Some(html_url.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| "https://github.com/XingLingQAQ/Velt/releases".to_owned());
            let _ = velt_win32::open_url(&url);
        }
        UiAction::CycleDefaultTab => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.default_tab = (st.settings.default_tab + 1) % 8;
                st.save_settings();
                st.settings.default_tab
            };
            if let Some(ui) = &mut app.ui {
                ui.default_tab = next;
            }
        }
        UiAction::SetTrayIconStyle(style) => {
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.tray_icon_style = style;
                st.save_settings();
            }
            if let Some(ui) = &mut app.ui {
                ui.tray_icon_style = style;
            }
            let (cpu, mem, spark) = {
                let st = app.pill_shared.borrow();
                (st.cpu_pct, st.mem_pct, st.cpu_spark)
            };
            update_tray_icon_metrics(
                hwnd,
                cpu,
                mem,
                to_win32_tray_style(style),
                &spark,
                app.state.leak_detector.active_process_count(),
            );
        }
        UiAction::TogglePillClickThrough => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.pill_click_through = !st.settings.pill_click_through;
                st.save_settings();
                st.settings.pill_click_through
            };
            if let Some(ui) = &mut app.ui {
                ui.pill_click_through = next;
                ui.show_toast(if next {
                    "已开启浮窗鼠标穿透（桌面浮窗模式生效）"
                } else {
                    "已关闭浮窗鼠标穿透"
                });
            }
            sync_pills_layout(&app.pill_shared);
        }
        UiAction::SetFloatingPillStyle(style) => {
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.floating_pill_style = style;
                st.save_settings();
            }
            if let Some(ui) = &mut app.ui {
                ui.floating_pill_style = style;
            }
            if app.pill_shared.borrow().settings.dock_to_taskbar {
                sync_pills_layout(&app.pill_shared);
            } else if let Some(ph) = app.pill_shared.borrow().pill_hwnd {
                invalidate(ph);
            }
        }
        UiAction::SetFloatingPillOpacity(op) => {
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.floating_pill_opacity = op;
                st.save_settings();
            }
            if let Some(ui) = &mut app.ui {
                ui.floating_pill_opacity = op;
            }
            let (ph, sh) = {
                let st = app.pill_shared.borrow();
                (st.pill_hwnd, st.pill_hwnd_secondary)
            };
            if let Some(p) = ph {
                set_pill_opacity(p, op);
            }
            if let Some(s) = sh {
                set_pill_opacity(s, op);
            }
        }
        UiAction::ToggleFloatingPillShowCpu => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.floating_pill_show_cpu = !st.settings.floating_pill_show_cpu;
                st.save_settings();
                st.settings.floating_pill_show_cpu
            };
            if let Some(ui) = &mut app.ui {
                ui.floating_pill_show_cpu = next;
            }
            sync_pills_layout(&app.pill_shared);
        }
        UiAction::ToggleFloatingPillShowMem => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.floating_pill_show_mem = !st.settings.floating_pill_show_mem;
                st.save_settings();
                st.settings.floating_pill_show_mem
            };
            if let Some(ui) = &mut app.ui {
                ui.floating_pill_show_mem = next;
            }
            sync_pills_layout(&app.pill_shared);
        }
        UiAction::ToggleFloatingPillShowNet => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.floating_pill_show_net = !st.settings.floating_pill_show_net;
                st.save_settings();
                st.settings.floating_pill_show_net
            };
            if let Some(ui) = &mut app.ui {
                ui.floating_pill_show_net = next;
            }
            sync_pills_layout(&app.pill_shared);
        }
        UiAction::ToggleFloatingPillShowGpu => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.floating_pill_show_gpu = !st.settings.floating_pill_show_gpu;
                st.save_settings();
                st.settings.floating_pill_show_gpu
            };
            if let Some(ui) = &mut app.ui {
                ui.floating_pill_show_gpu = next;
            }
            sync_pills_layout(&app.pill_shared);
        }
        UiAction::ToggleFloatingPillShowBars => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.floating_pill_show_bars = !st.settings.floating_pill_show_bars;
                st.save_settings();
                st.settings.floating_pill_show_bars
            };
            if let Some(ui) = &mut app.ui {
                ui.floating_pill_show_bars = next;
            }
            let (ph, sh) = {
                let st = app.pill_shared.borrow();
                (st.pill_hwnd, st.pill_hwnd_secondary)
            };
            if let Some(p) = ph {
                invalidate(p);
            }
            if let Some(s) = sh {
                invalidate(s);
            }
        }
        UiAction::ToggleFloatingPillLocked => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.floating_pill_locked = !st.settings.floating_pill_locked;
                st.save_settings();
                st.settings.floating_pill_locked
            };
            if let Some(ui) = &mut app.ui {
                ui.floating_pill_locked = next;
            }
        }
        UiAction::ToggleFloatingPillSnapEdge => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.floating_pill_snap_edge = !st.settings.floating_pill_snap_edge;
                st.save_settings();
                st.settings.floating_pill_snap_edge
            };
            if let Some(ui) = &mut app.ui {
                ui.floating_pill_snap_edge = next;
            }
        }
        UiAction::ToggleFloatingPillAutoHide => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.floating_pill_auto_hide_fullscreen =
                    !st.settings.floating_pill_auto_hide_fullscreen;
                st.save_settings();
                st.settings.floating_pill_auto_hide_fullscreen
            };
            if let Some(ui) = &mut app.ui {
                ui.floating_pill_auto_hide_fullscreen = next;
            }
        }
        UiAction::SetPillTaskbarSide(side) => {
            let next_side = if side == 1 {
                TaskbarDockSide::Right
            } else {
                TaskbarDockSide::Left
            };
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.pill_taskbar_side = next_side;
                st.save_settings();
            }
            if let Some(ui) = &mut app.ui {
                ui.pill_taskbar_side = u8::from(next_side == TaskbarDockSide::Right);
            }
            sync_pills_layout(&app.pill_shared);
            if let Some(ui) = &mut app.ui {
                ui.show_toast(if next_side == TaskbarDockSide::Left {
                    "已设为优先靠左，空间不足时自动避让"
                } else {
                    "已设为优先靠右，空间不足时自动避让"
                });
            }
            app.ensure_animating(hwnd);
        }
        UiAction::ToggleDockToTaskbar => {
            let (next_dock, enabled) = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.dock_to_taskbar = !st.settings.dock_to_taskbar;
                if st.settings.dock_to_taskbar && !st.settings.floating_pill_enabled {
                    st.settings.floating_pill_enabled = true;
                }
                st.save_settings();
                (
                    st.settings.dock_to_taskbar,
                    st.settings.floating_pill_enabled,
                )
            };
            if enabled {
                let _ = app.ensure_pill_created();
            }
            sync_pills_layout(&app.pill_shared);
            if let Some(ui) = &mut app.ui {
                ui.dock_to_taskbar = next_dock;
                ui.floating_pill_enabled = enabled;
                ui.show_toast(if next_dock {
                    "已启用任务栏显示，有空位时自动出现"
                } else {
                    "浮窗已恢复自由悬浮"
                });
            }
        }
        UiAction::ToggleFloatingPill => {
            let next = !app.pill_shared.borrow().settings.floating_pill_enabled;
            app.set_floating_pill_enabled(next);
        }
        UiAction::ToggleLaunchAtStartup | UiAction::ToggleElevatedAutostart => {
            change_autostart(app, matches!(action, UiAction::ToggleElevatedAutostart));
        }
        UiAction::RepairElevatedAutostartAccess => {
            let result = (|| -> Result<&'static str, String> {
                let exe = std::env::current_exe()
                    .map_err(|e| format!("无法获取程序位置，请重新启动后重试（{e}）"))?;
                match velt_core::autostart_task::repair_security(&exe)
                    .map_err(elevated_startup_error)?
                {
                    TaskStatus::Enabled | TaskStatus::Disabled => Ok("已修复自启访问权限"),
                    TaskStatus::Missing => Ok("尚未开启高权限自启，无需修复"),
                    TaskStatus::Foreign => Err("另一位置或账户正在使用此启动项，未作更改".into()),
                    TaskStatus::InvalidConfiguration => Ok("访问权限已修复，启动设置仍需修复"),
                }
            })();
            app.refresh_autostart_settings();
            if let Some(ui) = &mut app.ui {
                match result {
                    Ok(message) => ui.show_toast(message),
                    Err(error) => ui.show_toast(error),
                }
            }
        }
        UiAction::ToggleCpuUseUtility => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.cpu_use_utility = !st.settings.cpu_use_utility;
                st.save_settings();
                st.settings.cpu_use_utility
            };
            if let Some(collector) = &app.collector {
                collector.set_cpu_use_utility(next);
            }
            if let Some(ui) = &mut app.ui {
                ui.cpu_use_utility = next;
                ui.show_toast(if next {
                    "已切换为按处理器效用计算 CPU 占用"
                } else {
                    "已切换为标准 CPU 占用计算"
                });
            }
        }
        UiAction::ToggleIfeo => {
            let target = app.ui.as_ref().is_some_and(|u| !u.ifeo_enabled);
            let msg = match set_taskmgr_replacement(target) {
                Ok(()) => {
                    if let Some(ui) = &mut app.ui {
                        ui.ifeo_enabled = is_taskmgr_replaced();
                    }
                    if target {
                        "已设为系统默认任务管理器".to_string()
                    } else {
                        "已关闭此程序的任务管理器替换".to_string()
                    }
                }
                Err(CoreError::AccessDenied) => {
                    if app.request_elevated_takeover(Some(hwnd)) {
                        "需要管理员权限，已请求 UAC 提权".to_string()
                    } else {
                        "需要管理员权限才能更改默认任务管理器".to_string()
                    }
                }
                Err(CoreError::Win32(code))
                    if code == windows::Win32::Foundation::ERROR_ALREADY_EXISTS.0 =>
                {
                    "任务管理器已由其他程序接管，请先关闭原设置".to_string()
                }
                Err(e) => format!("更改默认任务管理器失败: {e}"),
            };
            if let Some(ui) = &mut app.ui {
                ui.show_toast(msg);
            }
        }
        UiAction::RequestElevation => {
            let ok = app.request_elevated_takeover(Some(hwnd));
            if let Some(ui) = &mut app.ui {
                ui.show_toast(if ok {
                    "正在请求 UAC 管理员提权..."
                } else {
                    "已取消或未能发起 UAC 提权"
                });
            }
        }
        UiAction::CycleRuleAction => {
            if let Some(ui) = &mut app.ui {
                ui.rule_action_idx = (ui.rule_action_idx + 1) % 3;
            }
        }
        UiAction::AddRule => {
            if let Some(ui) = &mut app.ui {
                let pat = ui.rule_input.trim().to_owned();
                if pat.is_empty() {
                    ui.show_toast("请输入进程名 (如 chrome.exe)");
                } else {
                    let Some(next_id) = velt_core::allocate_rule_id(&ui.rules) else {
                        ui.show_toast("无法再添加规则，已有规则仍可使用");
                        return Some(DispatchFlow::Continue);
                    };
                    if ui.rule_action_idx % 3 == 2 && ui.rule_memory_threshold().is_none() {
                        ui.show_toast("请输入有效的内存阈值（MB），至少为 1");
                        return Some(DispatchFlow::Continue);
                    }
                    let action = ui.current_rule_action();
                    ui.rules.push(WatchdogRule {
                        id: next_id,
                        process_pattern: pat.clone(),
                        action,
                        enabled: true,
                    });
                    ui.rule_input.clear();
                    app.rules = ui.rules.clone().into();
                    app.unsaved_rules = Some(app.rules.clone());
                    if let Some(tx) = &app.maintenance {
                        tx.send(Maintenance::Rules(app.rules.clone()));
                    }
                    ui.show_toast(format!("已添加规则: {pat}"));
                }
            }
        }
        UiAction::ToggleRule(idx) => {
            if let Some(ui) = &mut app.ui
                && let Some(rule) = ui.rules.get_mut(idx)
            {
                rule.enabled = !rule.enabled;
                app.rules = ui.rules.clone().into();
                app.unsaved_rules = Some(app.rules.clone());
                if let Some(tx) = &app.maintenance {
                    tx.send(Maintenance::Rules(app.rules.clone()));
                }
            }
        }
        UiAction::DeleteRule(idx) => {
            if let Some(ui) = &mut app.ui
                && idx < ui.rules.len()
            {
                let removed = ui.rules.remove(idx);
                app.rules = ui.rules.clone().into();
                app.unsaved_rules = Some(app.rules.clone());
                if let Some(tx) = &app.maintenance {
                    tx.send(Maintenance::Rules(app.rules.clone()));
                }
                ui.show_toast(format!("已删除规则: {}", removed.process_pattern));
            }
        }
        UiAction::ToggleLeakDetection => {
            let enabled = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.leak_detection_enabled = !st.settings.leak_detection_enabled;
                st.save_settings();
                st.settings.leak_detection_enabled
            };
            app.state.leak_detector.set_enabled(enabled);
            app.state.view_rev = app.state.view_rev.wrapping_add(1);
            if let Some(ui) = &mut app.ui {
                ui.leak_detection_enabled = enabled;
                ui.sync_anomaly_notifications(&app.state.leak_detector);
                ui.show_toast(if enabled {
                    "已开启进程异常检测"
                } else {
                    "已关闭进程异常检测"
                });
            }
        }
        UiAction::ToggleHoverPauseSort => {
            let enabled = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.hover_pause_sort = !st.settings.hover_pause_sort;
                st.save_settings();
                st.settings.hover_pause_sort
            };
            if let Some(ui) = &mut app.ui {
                ui.hover_pause_sort = enabled;
                ui.show_toast(if enabled {
                    "已开启悬停暂停排序"
                } else {
                    "已关闭悬停暂停排序"
                });
            }
        }
        UiAction::SetByteUnit(unit) => {
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.byte_unit = unit;
                st.save_settings();
            }
            if let Some(ui) = &mut app.ui {
                ui.byte_unit = unit;
                let label = match unit {
                    velt_core::ByteUnit::Legacy => "传统 (KB/MB/GB)",
                    velt_core::ByteUnit::BinaryIec => "二进制 IEC (KiB/MiB/GiB)",
                    velt_core::ByteUnit::DecimalSi => "十进制 SI (kB/MB/GB)",
                };
                ui.show_toast(format!("字节单位已切换为: {label}"));
            }
        }
        UiAction::OpenColPicker => {
            if let Some(ui) = &mut app.ui {
                ui.col_menu_open = false;
                ui.close_context_menu();
                ui.col_picker_open = true;
            }
        }
        UiAction::CloseColPicker => {
            if let Some(ui) = &mut app.ui {
                ui.col_picker_open = false;
            }
        }
        UiAction::ToggleExtraProcCol(bit) => {
            let next_mask = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.proc_extra_cols ^= bit;
                st.save_settings();
                st.settings.proc_extra_cols
            };
            if let Some(collector) = &app.collector {
                collector.set_extra_cols_mask(next_mask);
                collector.refresh();
            }
            if let Some(ui) = &mut app.ui {
                ui.proc_extra_cols = next_mask;
            }
        }
        UiAction::ResetProcCols => {
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.reset_proc_columns();
                st.save_settings();
            }
            if let Some(collector) = &app.collector {
                collector.set_extra_cols_mask(0);
            }
            if let Some(ui) = &mut app.ui {
                let defaults = velt_core::VeltSettings::default();
                ui.show_col_status = defaults.proc_col_status;
                ui.show_col_gpu = defaults.proc_col_gpu;
                ui.show_col_disk = defaults.proc_col_disk;
                ui.show_col_net = defaults.proc_col_net;
                ui.show_col_threads = defaults.proc_col_threads;
                ui.proc_extra_cols = defaults.proc_extra_cols;
                ui.show_toast("已恢复默认进程列");
            }
        }
        UiAction::RestoreLeakIgnored(idx) => {
            let removed = {
                let mut st = app.pill_shared.borrow_mut();
                if idx < st.settings.leak_ignored_processes.len() {
                    let name = st.settings.leak_ignored_processes.remove(idx);
                    st.save_settings();
                    Some(name)
                } else {
                    None
                }
            };
            if let Some(name) = removed {
                app.state.leak_detector.unignore_process(&name);
                app.state.view_rev = app.state.view_rev.wrapping_add(1);
                if let Some(ui) = &mut app.ui {
                    if idx < ui.leak_ignored_processes.len() {
                        ui.leak_ignored_processes.remove(idx);
                    }
                    ui.show_toast(format!("已恢复监测 {name}"));
                }
            }
        }
        UiAction::RestoreAllLeakIgnored => {
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.leak_ignored_processes.clear();
                st.save_settings();
            }
            app.state.leak_detector.set_ignored_names(Vec::new());
            app.state.view_rev = app.state.view_rev.wrapping_add(1);
            if let Some(ui) = &mut app.ui {
                ui.leak_ignored_processes.clear();
                ui.show_toast("已清空资源泄漏忽略列表");
            }
        }
        UiAction::WinMinimize => {
            // SAFETY: hwnd is the live main window; SW_MINIMIZE preserves its state.
            unsafe {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            }
            return Some(DispatchFlow::ReturnEarly);
        }
        UiAction::WinMaximize => toggle_maximize_window(hwnd),
        UiAction::WinClose => {
            close_window(hwnd);
            return Some(DispatchFlow::ReturnEarly);
        }
        _ => return None,
    }
    Some(DispatchFlow::Continue)
}

#[cfg(test)]
mod tests {
    use super::{apply_autostart_toggle, autostart_toggle_plan, normal_startup_error};
    use std::cell::RefCell;
    use velt_core::{CoreError, autostart_task::TaskStatus};

    #[test]
    fn disabling_normal_startup_never_queries_elevated_startup() {
        assert_eq!(
            autostart_toggle_plan(false, || Ok(true), || panic!("must not query scheduler")),
            Ok((false, false)),
        );
    }

    #[test]
    fn enabling_normal_startup_requires_a_known_nonconflicting_elevated_state() {
        assert_eq!(
            autostart_toggle_plan(
                false,
                || Ok(false),
                || Err("query failed 0x80070005".into())
            ),
            Err("query failed 0x80070005".into()),
        );
        for status in [TaskStatus::Foreign, TaskStatus::InvalidConfiguration] {
            assert!(autostart_toggle_plan(false, || Ok(false), || Ok(status)).is_err());
        }
        for status in [TaskStatus::Missing, TaskStatus::Disabled] {
            assert_eq!(
                autostart_toggle_plan(false, || Ok(false), || Ok(status)),
                Ok((true, false))
            );
        }
        assert_eq!(
            autostart_toggle_plan(false, || Ok(false), || Ok(TaskStatus::Enabled)),
            Ok((true, true)),
        );
    }

    #[test]
    fn elevated_toggle_reads_normal_state_only_before_enabling_or_repairing() {
        assert_eq!(
            autostart_toggle_plan(
                true,
                || panic!("must not query registry"),
                || Ok(TaskStatus::Enabled)
            ),
            Ok((false, false)),
        );
        for status in [
            TaskStatus::Missing,
            TaskStatus::Disabled,
            TaskStatus::InvalidConfiguration,
        ] {
            assert_eq!(
                autostart_toggle_plan(true, || Ok(true), || Ok(status)),
                Ok((true, true))
            );
            assert_eq!(
                autostart_toggle_plan(true, || Err("registry denied".into()), || Ok(status)),
                Err("registry denied".into()),
            );
        }
        assert!(autostart_toggle_plan(true, || Ok(false), || Ok(TaskStatus::Foreign)).is_err());
    }

    #[test]
    fn startup_diagnostics_retain_registry_error_codes() {
        assert!(
            normal_startup_error("读取普通自启", CoreError::AccessDenied).contains("0x80070005")
        );
        assert!(normal_startup_error("读取普通自启", CoreError::Win32(87)).contains("0x80070057"));
    }

    #[test]
    fn autostart_switch_disables_other_before_enabling_target() {
        let calls = RefCell::new(Vec::new());
        let result: Result<(), ()> = apply_autostart_toggle(
            true,
            true,
            |value| {
                calls.borrow_mut().push(("target", value));
                Ok(())
            },
            |value| {
                calls.borrow_mut().push(("other", value));
                Ok(())
            },
        );
        assert!(result.is_ok());
        assert_eq!(*calls.borrow(), [("other", false), ("target", true)]);
    }

    #[test]
    fn autostart_disable_does_not_enable_the_other_mode() {
        let calls = RefCell::new(Vec::new());
        let result: Result<(), ()> = apply_autostart_toggle(
            false,
            false,
            |value| {
                calls.borrow_mut().push(value);
                Ok(())
            },
            |_| panic!("unrelated startup mode must not change"),
        );
        assert!(result.is_ok());
        assert_eq!(*calls.borrow(), [false]);
    }

    #[test]
    fn autostart_failure_restores_the_previous_mode() {
        let calls = RefCell::new(Vec::new());
        let result = apply_autostart_toggle(
            true,
            true,
            |_| Err("create failed"),
            |value| {
                calls.borrow_mut().push(value);
                Ok(())
            },
        );
        assert_eq!(result, Err("create failed"));
        assert_eq!(*calls.borrow(), [false, true]);
    }

    #[test]
    fn autostart_cannot_create_a_duplicate_when_other_removal_is_denied() {
        let result = apply_autostart_toggle(
            true,
            true,
            |_| panic!("must not enable a second startup entry"),
            |_| Err("access denied"),
        );
        assert_eq!(result, Err("access denied"));
    }
}
