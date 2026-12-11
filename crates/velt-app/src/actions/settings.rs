use velt_core::autostart_task::{RemoveOutcome, TaskStatus};
use velt_core::{
    CloseBehavior, CoreError, IfeoRemoveOutcome, TaskbarDockSide, VeltSettings, WatchdogRule,
    is_run_at_startup, is_taskmgr_replaced, parse_settings_json, remove_taskmgr_replacement,
    serialize_settings_json, set_run_at_startup, set_taskmgr_replacement,
};
use velt_ui::theme::AccentColor;
use velt_ui::{AutostartState, UiAction, UpdateStatus};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{SW_MINIMIZE, ShowWindow};

use super::DispatchFlow;
use crate::{
    Maintenance, VeltApp, close_window, force_close_window, hide_to_tray, invalidate,
    pick_open_json_dialog, pick_save_json_dialog, set_pill_opacity, set_window_topmost,
    sync_floating_pill_layout, sync_taskbar_display_layout, to_win32_tray_style,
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

#[inline(never)]
fn current_exe_path() -> Result<std::path::PathBuf, String> {
    std::env::current_exe().map_err(|e| format!("无法获取程序位置，请重新启动后重试（{e}）"))
}

fn query_elevated_startup() -> Result<TaskStatus, String> {
    let exe = current_exe_path()?;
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
            let exe = current_exe_path()?;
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

fn apply_full_settings(app: &mut VeltApp, hwnd: HWND, next: VeltSettings, toast_msg: &'static str) {
    {
        let mut st = app.pill_shared.borrow_mut();
        st.settings = next.clone();
        st.save_settings();
    }
    app.sync_theme(hwnd);
    set_window_topmost(hwnd, next.always_on_top);
    app.restart_collector(next.sample_interval_ms);
    if let Some(collector) = &app.collector {
        collector.set_cpu_use_utility(next.cpu_use_utility);
        collector.set_extra_cols_mask(next.proc_extra_cols);
    }
    app.state
        .leak_detector
        .set_enabled(next.leak_detection_enabled);
    app.state
        .leak_detector
        .set_ignored_names(next.leak_ignored_processes.clone());
    app.configure_global_hotkey(hwnd, 0, next.toggle_window_hotkey, false);
    app.configure_global_hotkey(hwnd, 1, next.toggle_pill_hotkey, false);
    app.configure_memory_hotkey(hwnd, next.memory_clean_hotkey, false);
    app.configure_global_hotkey(hwnd, 3, next.hunter_hotkey, false);
    app.set_floating_pill_enabled(next.floating_pill_enabled);
    app.set_taskbar_display_enabled(next.taskbar_display_enabled);
    sync_floating_pill_layout(&app.pill_shared);
    sync_taskbar_display_layout(&app.pill_shared);
    if let Some(p) = app.pill_shared.borrow().pill_hwnd {
        set_pill_opacity(p, next.floating_pill_opacity);
    }
    if let Some(ui) = &mut app.ui {
        ui.set_custom_accent(
            AccentColor::from_u8(next.accent_color),
            next.custom_accent_hex,
        );
        ui.row_density = next.row_density;
        ui.set_font_scale_pct(next.font_scale_pct);
        ui.byte_unit = next.byte_unit;
        ui.sample_interval_ms = next.sample_interval_ms;
        ui.cpu_use_utility = next.cpu_use_utility;
        ui.leak_detection_enabled = next.leak_detection_enabled;
        ui.cpu_alert_threshold = next.cpu_alert_threshold;
        ui.mem_alert_threshold = next.mem_alert_threshold;
        ui.fullscreen_throttle_sampling = next.fullscreen_throttle_sampling;
        ui.fullscreen_silence_alerts = next.fullscreen_silence_alerts;
        ui.hover_pause_sort = next.hover_pause_sort;
        ui.close_behavior = next.close_behavior;
        ui.esc_closes_window = next.esc_closes_window;
        ui.always_on_top = next.always_on_top;
        ui.trim_on_tray_hide = next.trim_on_tray_hide;
        ui.set_render_preference(if next.hardware_acceleration {
            velt_ui::painter::RenderPreference::Auto
        } else {
            velt_ui::painter::RenderPreference::Software
        });
        ui.auto_check_update = next.auto_check_update;
        ui.auto_update = next.auto_update;
        ui.last_update_check = next.last_update_check;
        ui.default_tab = next.default_tab;
        ui.tray_icon_style = next.tray_icon_style;
        ui.floating_pill_enabled = next.floating_pill_enabled;
        ui.floating_pill_metrics = next.floating_pill_metrics;
        ui.floating_pill_style = next.floating_pill_style;
        ui.floating_pill_surface = next.floating_pill_surface;
        ui.floating_pill_opacity = next.floating_pill_opacity;
        ui.floating_pill_show_bars = next.floating_pill_show_bars;
        ui.floating_pill_dblclick = next.floating_pill_dblclick;
        ui.floating_pill_locked = next.floating_pill_locked;
        ui.floating_pill_snap_edge = next.floating_pill_snap_edge;
        ui.floating_pill_auto_hide_fullscreen = next.floating_pill_auto_hide_fullscreen;
        ui.pill_click_through = next.pill_click_through;
        ui.taskbar_display_enabled = next.taskbar_display_enabled;
        ui.taskbar_display_metrics = next.taskbar_display_metrics;
        ui.taskbar_layout_mode = next.taskbar_layout_mode;
        ui.taskbar_display_side = match next.taskbar_display_side {
            TaskbarDockSide::Left => 0,
            TaskbarDockSide::Center => 1,
            TaskbarDockSide::Right => 2,
        };
        ui.taskbar_show_tray_preview = next.taskbar_show_tray_preview;
        ui.taskbar_display_auto_hide_fullscreen = next.taskbar_display_auto_hide_fullscreen;
        ui.toggle_window_hotkey = next.toggle_window_hotkey;
        ui.toggle_pill_hotkey = next.toggle_pill_hotkey;
        ui.memory_clean_hotkey = next.memory_clean_hotkey;
        ui.hunter_hotkey = next.hunter_hotkey;
        ui.sync_anomaly_notifications(&app.state.leak_detector);
        ui.show_toast(toast_msg);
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
                {
                    let mut st = app.pill_shared.borrow_mut();
                    st.settings.accent_color = AccentColor::Custom as u8;
                    st.settings.custom_accent_hex = Some(hex);
                    st.save_settings();
                }
                if let Some(ui) = &mut app.ui {
                    ui.set_custom_accent(AccentColor::Custom, Some(hex));
                    ui.clear_text_focus();
                    ui.show_toast(format!("已应用自定义主题色 #{hex:06X}"));
                }
                app.sync_theme(hwnd);
            } else if let Some(ui) = &mut app.ui {
                ui.show_toast("请输入 6 位十六进制色值，例如 #3B82F6");
            }
        }
        UiAction::SetThemeDark(dark) => {
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.theme_follow_system = false;
                st.settings.theme_dark = dark;
                st.save_settings();
            }
            app.sync_theme(hwnd);
        }
        UiAction::SetThemeFollowSystem => {
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.theme_follow_system = true;
                st.save_settings();
            }
            app.sync_theme(hwnd);
        }
        UiAction::SetAccentColor(v) => {
            let accent = AccentColor::from_u8(v);
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.accent_color = v;
                st.save_settings();
            }
            if let Some(ui) = &mut app.ui {
                ui.set_accent_color(accent);
            }
            app.sync_theme(hwnd);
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
                ui.show_toast(super::fmt_u64("刷新频率已设为 ", ms, " ms"));
            }
            app.restart_collector(ms);
        }
        UiAction::RecordMemoryHotkey => {
            if let Some(ui) = &mut app.ui {
                ui.begin_hotkey_recording();
            }
        }
        UiAction::ClearMemoryHotkey => app.configure_memory_hotkey(hwnd, None, true),
        UiAction::RecordGlobalHotkey(slot) => {
            if let Some(ui) = &mut app.ui {
                ui.begin_hotkey_recording_slot(slot);
            }
        }
        UiAction::ClearGlobalHotkey(slot) => {
            if slot == 2 {
                app.configure_memory_hotkey(hwnd, None, true);
            } else {
                app.configure_global_hotkey(hwnd, slot, None, true);
            }
        }
        UiAction::FocusSettingsSearch => {}
        UiAction::ClearSettingsSearch => {
            if let Some(ui) = &mut app.ui {
                ui.settings_search.clear();
            }
        }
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
            app.spawn_update_check(hwnd.0 as isize, 0, crate::UpdateCheckReason::Manual);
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
                if let Some(ui) = &mut app.ui {
                    ui.update_popup_visible = false;
                }
                app.pending_update_popup_tag = None;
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
        UiAction::SkipUpdateVersion => {
            let skipped_tag = app.ui.as_mut().and_then(|ui| {
                if let UpdateStatus::Available {
                    latest_tag,
                    skipped,
                    ..
                } = &mut ui.update_status
                {
                    *skipped = true;
                    ui.update_popup_visible = false;
                    Some(latest_tag.clone())
                } else {
                    None
                }
            });
            if let Some(tag) = skipped_tag {
                app.pending_update_popup_tag = None;
                let mut st = app.pill_shared.borrow_mut();
                st.settings.skipped_version = Some(tag);
                st.save_settings();
            }
        }
        UiAction::DismissUpdatePopup => {
            if let Some(ui) = &mut app.ui {
                ui.update_popup_visible = false;
            }
            app.pending_update_popup_tag = None;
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
                    "已开启悬浮窗鼠标穿透"
                } else {
                    "已关闭悬浮窗鼠标穿透"
                });
            }
            sync_floating_pill_layout(&app.pill_shared);
        }
        UiAction::SetFloatingPillStyle(style) => {
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.floating_pill_style = style.min(3);
                st.save_settings();
            }
            if let Some(ui) = &mut app.ui {
                ui.floating_pill_style = style.min(3);
            }
            sync_floating_pill_layout(&app.pill_shared);
        }
        UiAction::SetFloatingPillSurface(surface) => {
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.floating_pill_surface = surface;
                st.save_settings();
            }
            if let Some(ui) = &mut app.ui {
                ui.floating_pill_surface = surface;
            }
            if let Some(p) = app.pill_shared.borrow().pill_hwnd {
                invalidate(p);
            }
        }
        UiAction::SetFloatingPillDblClick(action_cfg) => {
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.floating_pill_dblclick = action_cfg;
                st.save_settings();
            }
            if let Some(ui) = &mut app.ui {
                ui.floating_pill_dblclick = action_cfg;
            }
        }
        UiAction::SetPillPreviewDark(dark) => {
            if let Some(ui) = &mut app.ui {
                ui.pill_preview_dark = dark;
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
            if let Some(p) = app.pill_shared.borrow().pill_hwnd {
                set_pill_opacity(p, op);
            }
        }
        UiAction::ToggleFloatingPillMetric(bit) => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.floating_pill_metrics.toggle(bit);
                st.save_settings();
                st.settings.floating_pill_metrics
            };
            if let Some(ui) = &mut app.ui {
                ui.floating_pill_metrics = next;
            }
            sync_floating_pill_layout(&app.pill_shared);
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
            if let Some(p) = app.pill_shared.borrow().pill_hwnd {
                invalidate(p);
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
            sync_floating_pill_layout(&app.pill_shared);
        }
        UiAction::ToggleTaskbarDisplay => {
            let next = !app.pill_shared.borrow().settings.taskbar_display_enabled;
            app.set_taskbar_display_enabled(next);
        }
        UiAction::ToggleTaskbarDisplayMetric(bit) => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.taskbar_display_metrics.toggle(bit);
                st.save_settings();
                st.settings.taskbar_display_metrics
            };
            if let Some(ui) = &mut app.ui {
                ui.taskbar_display_metrics = next;
            }
            sync_taskbar_display_layout(&app.pill_shared);
        }
        UiAction::SetTaskbarLayoutMode(layout_mode) => {
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.taskbar_layout_mode = layout_mode;
                st.save_settings();
            }
            if let Some(ui) = &mut app.ui {
                ui.taskbar_layout_mode = layout_mode;
            }
            sync_taskbar_display_layout(&app.pill_shared);
        }
        UiAction::ToggleTaskbarShowTrayPreview => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.taskbar_show_tray_preview = !st.settings.taskbar_show_tray_preview;
                st.save_settings();
                st.settings.taskbar_show_tray_preview
            };
            if let Some(ui) = &mut app.ui {
                ui.taskbar_show_tray_preview = next;
            }
            sync_taskbar_display_layout(&app.pill_shared);
        }
        UiAction::SetTaskbarDisplaySide(side) => {
            let next_side = match side {
                1 => TaskbarDockSide::Center,
                2 => TaskbarDockSide::Right,
                _ => TaskbarDockSide::Left,
            };
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.taskbar_display_side = next_side;
                st.save_settings();
            }
            if let Some(ui) = &mut app.ui {
                ui.taskbar_display_side = match next_side {
                    TaskbarDockSide::Left => 0,
                    TaskbarDockSide::Center => 1,
                    TaskbarDockSide::Right => 2,
                };
                ui.show_toast(match next_side {
                    TaskbarDockSide::Left => "已设为优先靠左，空间不足时自动避让",
                    TaskbarDockSide::Center => "已设为优先居中，空间不足时自动避让",
                    TaskbarDockSide::Right => "已设为优先靠右，空间不足时自动避让",
                });
            }
            sync_taskbar_display_layout(&app.pill_shared);
            app.ensure_animating(hwnd);
        }
        UiAction::ToggleTaskbarDisplayAutoHide => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.taskbar_display_auto_hide_fullscreen =
                    !st.settings.taskbar_display_auto_hide_fullscreen;
                st.save_settings();
                st.settings.taskbar_display_auto_hide_fullscreen
            };
            if let Some(ui) = &mut app.ui {
                ui.taskbar_display_auto_hide_fullscreen = next;
            }
            sync_taskbar_display_layout(&app.pill_shared);
        }
        UiAction::ToggleFloatingPill => {
            let next = !app.pill_shared.borrow().settings.floating_pill_enabled;
            app.set_floating_pill_enabled(next);
        }
        UiAction::ToggleLaunchAtStartup | UiAction::ToggleElevatedAutostart => {
            change_autostart(app, matches!(action, UiAction::ToggleElevatedAutostart));
        }
        UiAction::SetAutostartStrategy(strategy) => {
            let normal_on = is_run_at_startup().unwrap_or(false);
            let high_on = matches!(query_elevated_startup(), Ok(TaskStatus::Enabled));
            match strategy {
                0 => {
                    if normal_on {
                        change_autostart(app, false);
                    }
                    if high_on {
                        change_autostart(app, true);
                    }
                    if !normal_on && !high_on {
                        app.refresh_autostart_settings();
                    }
                }
                1 if !normal_on => change_autostart(app, false),
                2 if !high_on => change_autostart(app, true),
                _ => {}
            }
        }
        UiAction::ApplyMonitorPreset(preset) => {
            let (ms, cpu_th, mem_th, leak, fs_hide, fs_throttle, fs_silence, label) = match preset {
                1 => (
                    500u64,
                    70u8,
                    75u8,
                    true,
                    false,
                    false,
                    false,
                    "开发者深度监控",
                ),
                2 => (2000u64, 95u8, 90u8, false, true, true, true, "游戏免打扰"),
                _ => (1000u64, 85u8, 85u8, true, true, true, true, "平衡办公"),
            };
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.sample_interval_ms = ms;
                st.settings.cpu_alert_threshold = cpu_th;
                st.settings.mem_alert_threshold = mem_th;
                st.settings.leak_detection_enabled = leak;
                st.settings.floating_pill_auto_hide_fullscreen = fs_hide;
                st.settings.fullscreen_throttle_sampling = fs_throttle;
                st.settings.fullscreen_silence_alerts = fs_silence;
                st.save_settings();
            }
            app.state.leak_detector.set_enabled(leak);
            app.restart_collector(ms);
            sync_floating_pill_layout(&app.pill_shared);
            if let Some(ui) = &mut app.ui {
                ui.sample_interval_ms = ms;
                ui.cpu_alert_threshold = cpu_th;
                ui.mem_alert_threshold = mem_th;
                ui.leak_detection_enabled = leak;
                ui.floating_pill_auto_hide_fullscreen = fs_hide;
                ui.fullscreen_throttle_sampling = fs_throttle;
                ui.fullscreen_silence_alerts = fs_silence;
                ui.sync_anomaly_notifications(&app.state.leak_detector);
                ui.show_toast(super::concat_str("已应用场景方案: ", label, ""));
            }
        }
        UiAction::SetCpuAlertThreshold(pct) => {
            let clamped = pct.clamp(50, 99);
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.cpu_alert_threshold = clamped;
                st.save_settings();
            }
            if let Some(ui) = &mut app.ui {
                ui.cpu_alert_threshold = clamped;
            }
        }
        UiAction::SetMemAlertThreshold(pct) => {
            let clamped = pct.clamp(50, 99);
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.mem_alert_threshold = clamped;
                st.save_settings();
            }
            if let Some(ui) = &mut app.ui {
                ui.mem_alert_threshold = clamped;
            }
        }
        UiAction::ToggleFullscreenThrottleSampling => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.fullscreen_throttle_sampling =
                    !st.settings.fullscreen_throttle_sampling;
                st.save_settings();
                st.settings.fullscreen_throttle_sampling
            };
            if !next && app.fullscreen_throttled {
                app.fullscreen_throttled = false;
                let base_ms = app.pill_shared.borrow().settings.sample_interval_ms;
                app.restart_collector(base_ms);
            }
            if let Some(ui) = &mut app.ui {
                ui.fullscreen_throttle_sampling = next;
            }
        }
        UiAction::ToggleFullscreenSilenceAlerts => {
            let next = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.fullscreen_silence_alerts = !st.settings.fullscreen_silence_alerts;
                st.save_settings();
                st.settings.fullscreen_silence_alerts
            };
            if let Some(ui) = &mut app.ui {
                ui.fullscreen_silence_alerts = next;
            }
        }
        UiAction::SetUpdateStrategy(strategy) => {
            let policy = match strategy {
                1 => velt_core::UpdatePolicy::Auto,
                2 => velt_core::UpdatePolicy::Manual,
                _ => velt_core::UpdatePolicy::Notify,
            };
            let (auto_check, auto_upd) = {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.set_update_policy(policy);
                st.save_settings();
                (st.settings.auto_check_update, st.settings.auto_update)
            };
            if let Some(ui) = &mut app.ui {
                ui.auto_check_update = auto_check;
                ui.auto_update = auto_upd;
            }
        }
        UiAction::ExportSettingsJson => {
            if let Some(path) = pick_save_json_dialog(hwnd, "velt-settings.json") {
                let json = serialize_settings_json(&app.pill_shared.borrow().settings);
                let msg = match std::fs::write(&path, json) {
                    Ok(()) => "配置已导出为 JSON 文件",
                    Err(_) => "导出配置文件失败，请检查目标路径权限",
                };
                if let Some(ui) = &mut app.ui {
                    ui.show_toast(msg);
                }
            }
        }
        UiAction::ImportSettingsJson => {
            if let Some(path) = pick_open_json_dialog(hwnd) {
                match std::fs::read_to_string(&path) {
                    Ok(text) => {
                        if let Some(imported) = parse_settings_json(&text) {
                            apply_full_settings(app, hwnd, imported, "已导入配置文件并生效");
                        } else if let Some(ui) = &mut app.ui {
                            ui.show_toast("配置文件格式无效");
                        }
                    }
                    Err(_) => {
                        if let Some(ui) = &mut app.ui {
                            ui.show_toast("读取配置文件失败");
                        }
                    }
                }
            }
        }
        UiAction::ResetSettingsDefault => {
            let defaults = VeltSettings::default();
            apply_full_settings(
                app,
                hwnd,
                defaults,
                "已恢复出厂默认设置（已保留看门狗规则）",
            );
        }
        UiAction::RepairElevatedAutostartAccess => {
            let result = (|| -> Result<&'static str, String> {
                let exe = current_exe_path()?;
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
            let res = if target {
                set_taskmgr_replacement(true).map(|()| IfeoRemoveOutcome::Removed)
            } else {
                remove_taskmgr_replacement()
            };
            let msg = match res {
                Ok(outcome) => {
                    if let Some(ui) = &mut app.ui {
                        ui.ifeo_enabled = is_taskmgr_replaced();
                    }
                    if target {
                        "已设为系统默认任务管理器".to_string()
                    } else if outcome == IfeoRemoveOutcome::Foreign {
                        "任务管理器已由其他程序接管，未作更改".to_string()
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
                Err(e) => super::fmt_err("更改默认任务管理器失败", &e),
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
                    ui.show_toast(super::concat_str("已添加规则: ", &pat, ""));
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
                ui.show_toast(super::concat_str(
                    "已删除规则: ",
                    &removed.process_pattern,
                    "",
                ));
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
                ui.show_toast(super::concat_str("字节单位已切换为: ", label, ""));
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
                    ui.show_toast(super::concat_str("已恢复监测 ", &name, ""));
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
