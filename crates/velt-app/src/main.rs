//! Velt Task Manager desktop binary wiring `velt-core`, `velt-state`, `velt-win32`, and `velt-ui`.

#![windows_subsystem = "windows"]

mod actions;
mod maintenance;
mod worker;

use maintenance::{MaintenanceQueue, acknowledge_rules, flush_rules};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use velt_core::Fixed;
use worker::QueryWorker;

use velt_core::{
    CloseBehavior, CoreError, DiskSmartHealth, HistoryPoint, HistoryStore, IconPixels,
    IfeoRemoveOutcome, MAX_CLEAN_LOG_ENTRIES, MemoryCleanLogEntry, MemoryCleanMode,
    MemoryCleanReport, MemoryCleanTargets, PaletteCommand, ReleaseInfo, RuleEvaluator, ServiceInfo,
    ServiceOp, TaskbarDockSide, TrustReport, UpdatePolicy, VeltSettings, WaitChainReport,
    WatchdogRule, analyze_process_wait_chain, check_latest_release, clean_system_memory,
    clean_system_memory_with_targets, download_and_apply_update, extract_exe_icon,
    find_lockers_for_paths, flush_dns_cache, inspect_process, inspect_process_for_instance,
    inspect_process_handles_for_instance, inspect_process_modules_for_instance,
    inspect_process_threads_for_instance, is_elevated, is_taskmgr_replaced, list_listening_ports,
    list_services, list_startup_items, list_user_sessions, load_clean_history, load_rules,
    normalize_lock_path, now_unix_secs, parse_lock_paths, parse_palette_command,
    parse_physical_drive_index, query_disk_smart_health, query_memory_overview,
    query_system_dark_mode, query_system_taskbar_dark_mode, remove_taskmgr_replacement,
    restart_service, resume_process_for_instance, save_clean_history, save_rules,
    set_taskmgr_replacement, start_service, stop_service, suspend_process_for_instance,
    sync_run_at_startup_if_needed, sync_taskmgr_replacement_if_needed,
    terminate_process_for_instance, top5_from_processes, trim_current_working_set,
    verify_process_trust,
};
use velt_state::{AppState, CollectorLoop, DrawerTab, SharedSnapshot, ViewMode};
use velt_ui::menu::{POPUP_MENU_WIDTH, PopupMenuEntry, PopupMenuView};
use velt_ui::painter::RenderPreference;
use velt_ui::pill::{
    FloatingPillView, PillDisplayConfig, PillStyle, TaskbarDisplayConfig, pill_dimensions,
    taskbar_dimensions,
};
use velt_ui::theme::{AccentColor, Theme, ThemeMode};
use velt_ui::{
    ActiveTab, DoubleClickAction, FocusedInput, HunterLockRow, HunterMode, UiAction, UpdateStatus,
    VeltUi,
};
use velt_win32::{
    CursorKind, PillHandler, PopupMenuHandler, SingleInstanceGuard, TaskbarDockLayout,
    TaskbarDockSide as Win32DockSide, TrayIconStyle, TrayMenuCmd, TrayMenuState, WindowBounds,
    WindowConfig, WindowHandler, activate_existing_instance, apply_pill_region, begin_window_spy,
    close_and_wait_takeover, close_window, compute_taskbar_dock_plan, copy_to_clipboard,
    create_pill_window, end_window_spy_at_cursor, force_close_window, get_window_bounds,
    hide_to_tray, init_dpi_awareness, invalidate, is_foreground_fullscreen, is_shift_down,
    is_window_maximized, launch_native_taskmgr, open_file_location, pick_files_dialog,
    pick_folder_dialog, pick_open_json_dialog, pick_save_csv_dialog, pick_save_json_dialog,
    pick_startup_file_dialog, post_deferred_init, post_icon_ready, post_snapshot_ready,
    query_taskbar_edge, read_from_clipboard, relaunch_elevated, relaunch_elevated_with_args,
    release_capture, resize_pill_window, restore_and_focus_window, run_window, set_animation_timer,
    set_capture, set_caret_timer, set_pill_click_through, set_pill_opacity, set_pill_visible,
    set_window_dark_mode, set_window_topmost, show_message_box, show_popup_menu,
    sync_floating_pill_position, sync_pill_exact_rect, toggle_main_window_visibility,
    toggle_maximize_window, trigger_existing_instance_update_check, try_acquire_single_instance,
    update_tray_icon_metrics,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};

fn window_dpi(hwnd: HWND) -> u32 {
    // SAFETY: hwnd is a valid window handle on the UI thread; GetDpiForWindow returns 0 on invalid handles.
    unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) }.max(96)
}

fn window_scale(hwnd: HWND) -> f32 {
    window_dpi(hwnd) as f32 / 96.0
}

struct AppPopupMenuHandler {
    view: PopupMenuView,
}

impl PopupMenuHandler for AppPopupMenuHandler {
    fn on_menu_paint(&mut self, hwnd: HWND, hover: Option<(f32, f32)>, pressed: bool) {
        self.view.paint(hwnd, hover, pressed);
    }

    fn on_menu_size(&mut self, _hwnd: HWND, width: u32, height: u32) {
        self.view.resize(width, height);
    }

    fn on_menu_dpi_changed(&mut self, _hwnd: HWND, dpi: u32) {
        self.view.set_dpi(dpi);
    }

    fn hit_test_command(&self, lx: f32, ly: f32) -> Option<usize> {
        self.view.hit_test_command(lx, ly)
    }
}

pub(crate) fn to_win32_tray_style(style: velt_core::TrayIconStyle) -> TrayIconStyle {
    TrayIconStyle::from_u8(style.as_u8())
}

fn pill_cfg_from_settings(s: &VeltSettings) -> PillDisplayConfig {
    PillDisplayConfig {
        style: PillStyle::from_u8(s.floating_pill_style),
        surface: s.floating_pill_surface,
        byte_unit: s.byte_unit,
        metrics: s.floating_pill_metrics,
        show_bars: s.floating_pill_show_bars,
    }
}

fn taskbar_cfg_from_settings(
    s: &VeltSettings,
    vertical: bool,
    dark_taskbar: bool,
) -> TaskbarDisplayConfig {
    TaskbarDisplayConfig {
        byte_unit: s.byte_unit,
        metrics: s.taskbar_display_metrics,
        layout_mode: s.taskbar_layout_mode,
        show_tray_preview: s.taskbar_show_tray_preview,
        vertical,
        dark_taskbar,
    }
}

fn refresh_memory_overview(ui: &mut VeltUi, state: &AppState) {
    if !state.paused && !state.ctrl_frozen {
        ui.memory_overview = query_memory_overview();
    }
}

type PendingCleanQueue = Arc<Mutex<Vec<(&'static str, MemoryCleanReport)>>>;

struct CleanInFlightGuard(Arc<AtomicBool>);

impl CleanInFlightGuard {
    fn try_acquire(flag: &Arc<AtomicBool>) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(Arc::clone(flag)))
    }
}

impl Drop for CleanInFlightGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct PillShared {
    maintenance: Option<Arc<MaintenanceQueue>>,
    data_dir: Option<std::path::PathBuf>,
    settings: VeltSettings,
    settings_load_failed: bool,
    settings_dirty: bool,
    settings_save_failed: bool,
    theme: Theme,
    cpu_pct: f32,
    mem_pct: f32,
    mem_used_bytes: u64,
    rx_bps: u64,
    tx_bps: u64,
    gpu_pct: Option<f32>,
    npu_pct: Option<f32>,
    disk_pct: Option<f32>,
    temp_celsius: Option<u32>,
    cpu_spark: [f32; 16],
    pill_hwnd: Option<HWND>,
    taskbar_hwnd: Option<HWND>,
    taskbar_vertical: bool,
    taskbar_dark: bool,
    main_hwnd: Option<HWND>,
    pending_clean: PendingCleanQueue,
    clean_in_flight: Arc<AtomicBool>,
}

impl PillShared {
    fn apply_loaded_settings(&mut self, outcome: velt_core::SettingsLoadOutcome) {
        self.settings_load_failed = outcome.is_error();
        self.settings = outcome.into_settings();
        self.settings_dirty = false;
    }

    fn save_settings(&mut self) {
        if self.settings_load_failed {
            return;
        }
        let Some(dir) = &self.data_dir else {
            return;
        };
        let res = velt_core::save_settings_to(&dir.join("settings.json"), &self.settings);
        match res {
            Ok(()) => {
                self.settings_dirty = false;
                self.settings_save_failed = false;
            }
            Err(_) => {
                self.settings_dirty = true;
                self.settings_save_failed = true;
                if let Some(hwnd) = self.main_hwnd {
                    post_snapshot_ready(hwnd.0 as isize);
                }
            }
        }
    }

    fn flush_dirty_settings(&mut self) {
        if self.settings_dirty && !self.settings_load_failed {
            self.save_settings();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PillRole {
    Floating,
    Taskbar,
}

fn spawn_pill_clean(shared: &Rc<RefCell<PillShared>>, source: &'static str) {
    let (pending_clean, clean_in_flight, raw_main) = {
        let st = shared.borrow();
        (
            st.pending_clean.clone(),
            st.clean_in_flight.clone(),
            st.main_hwnd.map_or(0, |h| h.0 as isize),
        )
    };
    if let Some(guard) = CleanInFlightGuard::try_acquire(&clean_in_flight) {
        std::thread::spawn(Box::new(move || {
            let _guard = guard;
            let report = clean_system_memory(MemoryCleanMode::Gentle);
            if let Ok(mut queue) = pending_clean.lock() {
                queue.push((source, report));
            }
            if raw_main != 0 {
                post_snapshot_ready(raw_main);
            }
        }) as Box<dyn FnOnce() + Send>);
    }
}

fn sync_pills_layout(shared: &Rc<RefCell<PillShared>>) {
    sync_floating_pill_layout(shared);
    sync_taskbar_display_layout(shared);
}

fn sync_floating_pill_layout(shared: &Rc<RefCell<PillShared>>) {
    let (enabled, auto_hide, click_through, saved_pos, cfg, has_gpu, has_disk, main_hwnd, ph) = {
        let st = shared.borrow();
        (
            st.settings.floating_pill_enabled,
            st.settings.floating_pill_auto_hide_fullscreen,
            st.settings.pill_click_through,
            st.settings.floating_pill_pos,
            pill_cfg_from_settings(&st.settings),
            st.gpu_pct.is_some(),
            st.disk_pct.is_some(),
            st.main_hwnd,
            st.pill_hwnd,
        )
    };
    let Some(ph) = ph else {
        return;
    };
    if !enabled {
        set_pill_visible(ph, false);
        return;
    }
    set_pill_click_through(ph, click_through);
    let hide_fs = auto_hide && main_hwnd.is_some_and(|mh| is_foreground_fullscreen(mh, ph));
    let scale = window_scale(ph);
    let (fw_f, fh_f) = pill_dimensions(&cfg, has_gpu, has_disk);
    let fw = (fw_f * scale).round() as i32;
    let fh = (fh_f * scale).round() as i32;
    sync_floating_pill_position(ph, fw, fh, saved_pos);
    apply_pill_region(ph, fw, fh, pill_radius_px(&cfg, fh, scale));
    set_pill_visible(ph, !hide_fs);
    if !hide_fs {
        invalidate(ph);
    }
}

fn sync_taskbar_display_layout(shared: &Rc<RefCell<PillShared>>) {
    let (enabled, auto_hide, dock_side, has_gpu, has_disk, main_hwnd, th) = {
        let st = shared.borrow();
        (
            st.settings.taskbar_display_enabled,
            st.settings.taskbar_display_auto_hide_fullscreen,
            st.settings.taskbar_display_side,
            st.gpu_pct.is_some(),
            st.disk_pct.is_some(),
            st.main_hwnd,
            st.taskbar_hwnd,
        )
    };
    let Some(th) = th else {
        return;
    };
    if !enabled {
        shared.borrow_mut().taskbar_vertical = false;
        set_pill_visible(th, false);
        return;
    }
    let is_vertical = query_taskbar_edge().is_vertical();
    let tb_cfg = {
        let mut st = shared.borrow_mut();
        st.taskbar_vertical = is_vertical;
        taskbar_cfg_from_settings(&st.settings, is_vertical, st.taskbar_dark)
    };
    set_pill_click_through(th, false);
    let hide_fs = auto_hide && main_hwnd.is_some_and(|mh| is_foreground_fullscreen(mh, th));
    let scale = velt_win32::query_taskbar_dpi() as f32 / 96.0;
    let (tw_f, th_f) = taskbar_dimensions(&tb_cfg, has_gpu, has_disk);
    let tw = (tw_f * scale).round() as i32;
    let th_px = (th_f * scale).round() as i32;
    let win32_side = match dock_side {
        TaskbarDockSide::Left => Win32DockSide::Left,
        TaskbarDockSide::Center => Win32DockSide::Center,
        TaskbarDockSide::Right => Win32DockSide::Right,
    };
    let plan = compute_taskbar_dock_plan(tw, th_px, None, win32_side);
    sync_taskbar_rect(shared, plan, hide_fs);
}

fn sync_taskbar_rect(
    shared: &Rc<RefCell<PillShared>>,
    plan: Option<TaskbarDockLayout>,
    hide_fs: bool,
) {
    let (th, vertical) = {
        let st = shared.borrow();
        (st.taskbar_hwnd, st.taskbar_vertical)
    };
    let Some(th) = th else {
        return;
    };
    match plan {
        Some(TaskbarDockLayout::Single { rect: (x, y, w, h) })
        | Some(TaskbarDockLayout::Split {
            left: (x, y, w, h), ..
        }) => {
            let dpi = velt_win32::query_taskbar_dpi().max(96);
            let scale = dpi as f32 / 96.0;
            let radius = if vertical {
                (10.0 * scale).round() as i32
            } else {
                h / 2
            };
            sync_pill_exact_rect(th, x, y, w, h, true);
            apply_pill_region(th, w, h, radius);
            set_pill_visible(th, !hide_fs);
            if !hide_fs {
                invalidate(th);
            }
        }
        None => {
            set_pill_visible(th, false);
        }
    }
}

fn pill_radius_px(cfg: &PillDisplayConfig, ph: i32, scale: f32) -> i32 {
    match cfg.style {
        PillStyle::Compact => ph / 2,
        PillStyle::Card | PillStyle::Ring => (14.0 * scale).round() as i32,
        PillStyle::Micro => (8.0 * scale).round() as i32,
    }
}

struct AppPillHandler {
    shared: Rc<RefCell<PillShared>>,
    view: Option<FloatingPillView>,
    last_dims: (i32, i32, i32),
    role: PillRole,
}

impl PillHandler for AppPillHandler {
    fn on_pill_paint(&mut self, hwnd: HWND) {
        let (cfg, tb_cfg, theme, metrics) = {
            let st = self.shared.borrow();
            (
                pill_cfg_from_settings(&st.settings),
                taskbar_cfg_from_settings(&st.settings, st.taskbar_vertical, st.taskbar_dark),
                st.theme,
                velt_ui::pill::PillMetrics {
                    cpu_pct: st.cpu_pct,
                    mem_pct: st.mem_pct,
                    mem_used_bytes: st.mem_used_bytes,
                    rx_bps: st.rx_bps,
                    tx_bps: st.tx_bps,
                    gpu_pct: st.gpu_pct,
                    npu_pct: st.npu_pct,
                    disk_pct: st.disk_pct,
                    temp_celsius: st.temp_celsius,
                    cpu_spark: st.cpu_spark,
                },
            )
        };
        let scale = window_scale(hwnd);
        if self.role == PillRole::Floating {
            let (lw, lh) =
                pill_dimensions(&cfg, metrics.gpu_pct.is_some(), metrics.disk_pct.is_some());
            let pw = (lw * scale).round() as i32;
            let ph = (lh * scale).round() as i32;
            let radius_px = pill_radius_px(&cfg, ph, scale);
            if (pw, ph, radius_px) != self.last_dims {
                self.last_dims = (pw, ph, radius_px);
                resize_pill_window(hwnd, pw, ph);
                apply_pill_region(hwnd, pw, ph, radius_px);
            }
        }
        if let Some(view) = &mut self.view {
            view.set_dpi((scale * 96.0).round() as u32);
            view.theme = theme;
            match self.role {
                PillRole::Floating => view.paint(hwnd, &cfg, metrics),
                PillRole::Taskbar => view.paint_taskbar(hwnd, &tb_cfg, metrics),
            }
        }
    }

    fn on_pill_dpi_changed(&mut self, _hwnd: HWND, dpi: u32) {
        if let Some(view) = &mut self.view {
            view.set_dpi(dpi);
        }
    }

    fn on_pill_size(&mut self, _hwnd: HWND, width: u32, height: u32) {
        if let Some(view) = &mut self.view {
            view.resize(width, height);
        }
    }

    fn on_pill_double_click(&mut self) {
        if self.role != PillRole::Floating {
            return;
        }
        let (action, main_hwnd) = {
            let st = self.shared.borrow();
            (st.settings.floating_pill_dblclick, st.main_hwnd)
        };
        match action {
            velt_core::PillDoubleClickAction::OpenMain => {
                if let Some(main_hwnd) = main_hwnd {
                    toggle_main_window_visibility(main_hwnd);
                }
            }
            velt_core::PillDoubleClickAction::CleanMemory => {
                spawn_pill_clean(&self.shared, "浮窗");
            }
            velt_core::PillDoubleClickAction::CycleStyle => {
                {
                    let mut st = self.shared.borrow_mut();
                    st.settings.floating_pill_style = (st.settings.floating_pill_style + 1) % 4;
                    st.save_settings();
                }
                sync_floating_pill_layout(&self.shared);
            }
        }
    }

    fn on_pill_moved(&mut self, x: i32, y: i32) {
        if self.role != PillRole::Floating {
            return;
        }
        let mut st = self.shared.borrow_mut();
        st.settings.floating_pill_pos = Some((x, y));
        st.save_settings();
    }

    fn on_pill_workarea_changed(&mut self, _hwnd: HWND) {
        if self.role == PillRole::Taskbar && self.shared.borrow().settings.taskbar_display_enabled {
            let dark = query_system_taskbar_dark_mode();
            if let Some(d) = dark {
                self.shared.borrow_mut().taskbar_dark = d;
            }
            sync_taskbar_display_layout(&self.shared);
        }
    }

    fn on_pill_hover(&mut self, hwnd: HWND, lx: f32, ly: f32) {
        let should_repaint = self.role == PillRole::Taskbar
            || self.shared.borrow().settings.floating_pill_style == 1;
        if let Some(view) = &mut self.view {
            view.hover = Some((lx, ly));
        }
        if should_repaint {
            invalidate(hwnd);
        }
    }

    fn on_pill_mouse_leave(&mut self, hwnd: HWND) {
        let should_repaint = self.role == PillRole::Taskbar
            || self.shared.borrow().settings.floating_pill_style == 1;
        if let Some(view) = &mut self.view {
            view.hover = None;
        }
        if should_repaint {
            invalidate(hwnd);
        }
    }

    fn on_pill_quick_action(&mut self, lx: f32, ly: f32) -> bool {
        if self.role == PillRole::Taskbar {
            if let Some(main_hwnd) = self.shared.borrow().main_hwnd {
                toggle_main_window_visibility(main_hwnd);
            }
            return true;
        }
        let has_clean_btn = matches!(self.shared.borrow().settings.floating_pill_style, 0 | 1 | 3);
        if has_clean_btn
            && self
                .view
                .as_ref()
                .is_some_and(|v| v.hit_test_clean_btn(lx, ly))
        {
            spawn_pill_clean(&self.shared, "浮窗");
            return true;
        }
        false
    }

    fn on_pill_right_click(&mut self, hwnd: HWND) {
        let (theme, cpu, mem, style, opacity, locked, dock_side) = {
            let st = self.shared.borrow();
            (
                st.theme,
                st.cpu_pct,
                st.mem_pct,
                st.settings.floating_pill_style,
                st.settings.floating_pill_opacity,
                st.settings.floating_pill_locked,
                st.settings.taskbar_display_side,
            )
        };
        let entries = match self.role {
            PillRole::Taskbar => vec![
                PopupMenuEntry::Header(format!(
                    "任务栏显示 · CPU {cpu:.0}% · MEM {mem:.0}%",
                    cpu = Fixed::new(cpu),
                    mem = Fixed::new(mem)
                )),
                PopupMenuEntry::Action {
                    id: 20,
                    label: "打开 / 隐藏 Velt".to_owned(),
                    checked: false,
                    danger: false,
                },
                PopupMenuEntry::Action {
                    id: 1,
                    label: "一键清理内存".to_owned(),
                    checked: false,
                    danger: false,
                },
                PopupMenuEntry::Separator,
                PopupMenuEntry::Action {
                    id: 21,
                    label: "显示位置：左侧".to_owned(),
                    checked: dock_side == TaskbarDockSide::Left,
                    danger: false,
                },
                PopupMenuEntry::Action {
                    id: 22,
                    label: "显示位置：右侧".to_owned(),
                    checked: dock_side == TaskbarDockSide::Right,
                    danger: false,
                },
                PopupMenuEntry::Separator,
                PopupMenuEntry::Action {
                    id: 23,
                    label: "关闭任务栏显示".to_owned(),
                    checked: false,
                    danger: false,
                },
            ],
            PillRole::Floating => vec![
                PopupMenuEntry::Header(format!(
                    "桌面悬浮窗 · CPU {cpu:.0}% · MEM {mem:.0}%",
                    cpu = Fixed::new(cpu),
                    mem = Fixed::new(mem)
                )),
                PopupMenuEntry::Action {
                    id: 1,
                    label: "一键清理内存".to_owned(),
                    checked: false,
                    danger: false,
                },
                PopupMenuEntry::Separator,
                PopupMenuEntry::Action {
                    id: 2,
                    label: "样式：紧凑胶囊".to_owned(),
                    checked: style == 0,
                    danger: false,
                },
                PopupMenuEntry::Action {
                    id: 3,
                    label: "样式：双行卡片".to_owned(),
                    checked: style == 1,
                    danger: false,
                },
                PopupMenuEntry::Action {
                    id: 4,
                    label: "样式：微标条".to_owned(),
                    checked: style == 2,
                    danger: false,
                },
                PopupMenuEntry::Separator,
                PopupMenuEntry::Action {
                    id: 5,
                    label: "透明度：100%".to_owned(),
                    checked: opacity == 100,
                    danger: false,
                },
                PopupMenuEntry::Action {
                    id: 6,
                    label: "透明度：92%".to_owned(),
                    checked: opacity == 92,
                    danger: false,
                },
                PopupMenuEntry::Action {
                    id: 7,
                    label: "透明度：82%".to_owned(),
                    checked: opacity == 82,
                    danger: false,
                },
                PopupMenuEntry::Action {
                    id: 8,
                    label: "透明度：72%".to_owned(),
                    checked: opacity == 72,
                    danger: false,
                },
                PopupMenuEntry::Separator,
                PopupMenuEntry::Action {
                    id: 9,
                    label: "锁定位置".to_owned(),
                    checked: locked,
                    danger: false,
                },
                PopupMenuEntry::Action {
                    id: 10,
                    label: "关闭桌面悬浮窗".to_owned(),
                    checked: false,
                    danger: false,
                },
            ],
        };
        let dpi = window_dpi(hwnd);
        let Ok(view) = PopupMenuView::new(dpi, theme, entries, RenderPreference::Auto) else {
            return;
        };
        let lh = view.layout.height;
        let handler = AppPopupMenuHandler { view };
        let Some(cmd) = show_popup_menu(
            hwnd,
            POPUP_MENU_WIDTH,
            lh,
            self.role == PillRole::Taskbar,
            handler,
        ) else {
            return;
        };
        match cmd {
            1 => spawn_pill_clean(
                &self.shared,
                if self.role == PillRole::Taskbar {
                    "任务栏"
                } else {
                    "浮窗"
                },
            ),
            2..=4 => {
                let next_style = (cmd - 2) as u8;
                let (main_hwnd, ph) = {
                    let mut st = self.shared.borrow_mut();
                    st.settings.floating_pill_style = next_style;
                    st.save_settings();
                    (st.main_hwnd, st.pill_hwnd)
                };
                if let Some(p) = ph {
                    invalidate(p);
                }
                if let Some(mh) = main_hwnd {
                    invalidate(mh);
                }
            }
            5..=8 => {
                let next_op = match cmd {
                    5 => 100,
                    6 => 92,
                    7 => 82,
                    _ => 72,
                };
                let (main_hwnd, ph) = {
                    let mut st = self.shared.borrow_mut();
                    st.settings.floating_pill_opacity = next_op;
                    st.save_settings();
                    (st.main_hwnd, st.pill_hwnd)
                };
                if let Some(p) = ph {
                    set_pill_opacity(p, next_op);
                }
                if let Some(mh) = main_hwnd {
                    invalidate(mh);
                }
            }
            9 => {
                let main_hwnd = {
                    let mut st = self.shared.borrow_mut();
                    st.settings.floating_pill_locked = !st.settings.floating_pill_locked;
                    st.save_settings();
                    st.main_hwnd
                };
                if let Some(mh) = main_hwnd {
                    invalidate(mh);
                }
            }
            10 => {
                let (main_hwnd, ph) = {
                    let mut st = self.shared.borrow_mut();
                    st.settings.floating_pill_enabled = false;
                    st.save_settings();
                    (st.main_hwnd, st.pill_hwnd)
                };
                if let Some(p) = ph {
                    set_pill_visible(p, false);
                }
                if let Some(mh) = main_hwnd {
                    invalidate(mh);
                }
            }
            20 => {
                if let Some(mh) = self.shared.borrow().main_hwnd {
                    toggle_main_window_visibility(mh);
                }
            }
            21 | 22 => {
                let next = if cmd == 21 {
                    TaskbarDockSide::Left
                } else {
                    TaskbarDockSide::Right
                };
                let main_hwnd = {
                    let mut st = self.shared.borrow_mut();
                    st.settings.taskbar_display_side = next;
                    st.save_settings();
                    st.main_hwnd
                };
                sync_taskbar_display_layout(&self.shared);
                if let Some(mh) = main_hwnd {
                    invalidate(mh);
                }
            }
            23 => {
                let (main_hwnd, th) = {
                    let mut st = self.shared.borrow_mut();
                    st.settings.taskbar_display_enabled = false;
                    st.save_settings();
                    (st.main_hwnd, st.taskbar_hwnd)
                };
                if let Some(t) = th {
                    set_pill_visible(t, false);
                }
                if let Some(mh) = main_hwnd {
                    invalidate(mh);
                }
            }
            _ => {}
        }
    }

    fn is_pill_locked(&self) -> bool {
        self.role == PillRole::Taskbar || self.shared.borrow().settings.floating_pill_locked
    }

    fn pill_snap_edge(&self) -> bool {
        self.role == PillRole::Floating && self.shared.borrow().settings.floating_pill_snap_edge
    }
}

struct PendingHunterLockers {
    page: u64,
    summary: Option<String>,
    display_input: String,
    short_label: String,
    result: Result<Vec<HunterLockRow>, String>,
}

enum TabData {
    Startup(Vec<velt_core::StartupItem>),
    Users(Vec<velt_core::UserSession>),
    Services(Vec<ServiceInfo>),
}

struct DetailData {
    pid: u32,
    create_time: i64,
    tab: DrawerTab,
    page: u64,
    exited: bool,
    detail: Option<velt_core::ProcessDetail>,
    env: Option<velt_core::ProcessEnvInfo>,
    threads: Vec<velt_core::ThreadInfo>,
    modules: Vec<velt_core::ModuleInfo>,
}

enum Maintenance {
    Snapshot(Arc<velt_core::SystemSnapshot>, Arc<[WatchdogRule]>),
    History(Option<u64>),
    Rules(Arc<[WatchdogRule]>),
    Shutdown,
}

enum MaintenanceResult {
    RulesSaved(Arc<[WatchdogRule]>, Result<(), CoreError>),
    History(u64, Arc<[HistoryPoint]>),
    Alert(velt_core::RuleAlert, u64),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum UpdateCheckReason {
    Startup,
    Manual,
}

enum UpdateWorkerMsg {
    Checked {
        reason: UpdateCheckReason,
        completed_at: u64,
        result: Result<ReleaseInfo, String>,
    },
    Downloaded {
        tag_name: String,
        result: Result<(), String>,
    },
}

type TabWorker = QueryWorker<(ActiveTab, u64), (u64, Result<TabData, CoreError>)>;
type TrustWorker =
    QueryWorker<(u32, i64, u64, String, String), (u32, i64, u64, Option<TrustReport>)>;
type HandlesWorker = QueryWorker<
    (u32, i64, u64),
    (
        u32,
        i64,
        u64,
        Result<Vec<velt_core::ProcessHandleItem>, CoreError>,
    ),
>;
type LockerWorker =
    QueryWorker<(Vec<String>, Option<Arc<velt_core::SystemSnapshot>>, u64), PendingHunterLockers>;
type SmartQueryWorker = QueryWorker<(u64, Vec<u32>), (u64, Vec<DiskSmartHealth>)>;
type IconReadyQueue = Arc<Mutex<Vec<(String, Option<IconPixels>)>>>;

struct VeltApp {
    state: AppState,
    shared: SharedSnapshot,
    tab_worker: Option<TabWorker>,
    detail_worker: Option<QueryWorker<(u32, i64, DrawerTab, u64), DetailData>>,
    handles_worker: Option<HandlesWorker>,
    trust_worker: Option<TrustWorker>,
    copy_path_worker: Option<QueryWorker<u32, String>>,
    detail_request: Option<(u32, i64, DrawerTab, u64)>,
    detail_in_flight: bool,
    maintenance: Option<Arc<MaintenanceQueue>>,
    unsaved_rules: Option<Arc<[WatchdogRule]>>,
    maintenance_thread: Option<std::thread::JoinHandle<()>>,
    maintenance_ready: mpsc::Receiver<MaintenanceResult>,
    maintenance_output: Option<mpsc::Sender<MaintenanceResult>>,
    rules: Arc<[WatchdogRule]>,
    wait_worker: Option<QueryWorker<velt_core::ProcessKey, Result<WaitChainReport, String>>>,
    smart_worker: Option<SmartQueryWorker>,
    smart_request_seq: u64,
    smart_request_page_gen: u64,
    pending_toast: Arc<Mutex<Option<String>>>,
    pending_clipboard: Arc<Mutex<Option<String>>>,
    pending_clean: PendingCleanQueue,
    clean_in_flight: Arc<AtomicBool>,
    launched_command: Arc<Mutex<Option<String>>>,
    pending_services: Arc<Mutex<Option<()>>>,
    locker_worker: Option<LockerWorker>,
    icon_tx: Option<mpsc::Sender<String>>,
    icon_ready: IconReadyQueue,
    icon_queued: HashSet<String>,
    pill_shared: Rc<RefCell<PillShared>>,
    last_auto_clean: Option<std::time::Instant>,
    last_watch_save: Option<std::time::Instant>,
    watch_writer: Option<velt_state::ProcessWatchWriter>,
    last_interval_clean: Option<std::time::Instant>,
    fullscreen_throttled: bool,
    collector: Option<CollectorLoop>,
    ui: Option<VeltUi>,
    hwnd: Option<HWND>,
    dpi: u32,
    animating: bool,
    caret_timer_on: bool,
    post_first_paint_pending: bool,
    start_minimized: bool,
    window_spy_active: bool,
    registered_memory_hotkey: Option<velt_core::HotkeyConfig>,
    takeover_pid: Option<u32>,
    data_dir: Option<std::path::PathBuf>,
    initial_tab: Option<u8>,
    instance_guard: Option<SingleInstanceGuard>,
    update_tx: mpsc::Sender<UpdateWorkerMsg>,
    update_rx: mpsc::Receiver<UpdateWorkerMsg>,
    update_in_flight: bool,
    pending_update_popup_tag: Option<String>,
    shown_update_popup_tag: Option<String>,
}

fn history_sample_due(last: &mut Option<std::time::Instant>, now: std::time::Instant) -> bool {
    if last.is_some_and(|t| now.duration_since(t).as_secs() < velt_core::HISTORY_SAMPLE_SECS) {
        return false;
    }
    *last = Some(now);
    true
}

impl Drop for VeltApp {
    fn drop(&mut self) {
        if let Some(mut writer) = self.watch_writer.take() {
            if self.state.process_watch.dirty || writer.take_error().is_some() {
                writer.save_async(&mut self.state.process_watch);
            }
            if let Err(error) = writer.finish() {
                eprintln!("Could not save process watch: {error}");
            }
        } else if self.instance_guard.is_some()
            && self.state.process_watch.dirty
            && let Some(path) = velt_state::ProcessWatchStore::default_file_path()
        {
            let _ = self.state.process_watch.save_to_path(&path);
        }
        if let Some(tx) = self.maintenance.take() {
            tx.send(Maintenance::Shutdown);
        }
        if let Some(handle) = self.maintenance_thread.take() {
            let _ = handle.join();
        }
        while let Ok(result) = self.maintenance_ready.try_recv() {
            if let MaintenanceResult::RulesSaved(rules, result) = result {
                acknowledge_rules(&mut self.unsaved_rules, &rules, &result);
            }
        }
        if let Err(error) = flush_rules(&mut self.unsaved_rules, save_rules) {
            eprintln!("Could not save rules: {error}");
        }
        self.pill_shared.borrow_mut().flush_dirty_settings();
    }
}

fn collect_smart_drive_indices(state: &AppState) -> Vec<u32> {
    let Some(snapshot) = state.latest.as_ref() else {
        return Vec::new();
    };
    if let Some(selected) = state.active_disk(&snapshot.summary) {
        return parse_physical_drive_index(&selected.instance)
            .into_iter()
            .collect();
    }
    let mut indices: Vec<u32> = snapshot
        .summary
        .disks
        .iter()
        .filter_map(|d| parse_physical_drive_index(&d.instance))
        .collect();
    indices.sort_unstable();
    indices.dedup();
    indices
}

impl VeltApp {
    fn prepare_instance(
        &mut self,
        takeover: impl FnOnce(u32) -> Option<SingleInstanceGuard>,
    ) -> bool {
        if self.instance_guard.is_none() {
            self.instance_guard = self.takeover_pid.take().and_then(takeover);
        }
        if self.instance_guard.is_none() {
            return false;
        }
        if let Some(dir) = &self.data_dir {
            let outcome = velt_core::load_settings_checked_from(&dir.join("settings.json"));
            self.pill_shared.borrow_mut().apply_loaded_settings(outcome);
        }
        self.state.process_watch = self
            .data_dir
            .as_ref()
            .map(|dir| {
                velt_state::ProcessWatchStore::load_from_path(&dir.join("process_watch.bin"))
            })
            .unwrap_or_default();
        self.rules = load_rules().into();
        true
    }

    fn save_process_watch(&mut self) {
        if let Some(writer) = &self.watch_writer {
            writer.save_async(&mut self.state.process_watch);
            self.last_watch_save = Some(std::time::Instant::now());
        }
    }

    fn start_workers(&mut self, raw_hwnd: isize) {
        if self.instance_guard.is_none() {
            return;
        }
        if let Some(path) = velt_state::ProcessWatchStore::default_file_path() {
            self.watch_writer = velt_state::ProcessWatchWriter::new(path).ok();
        }
        self.tab_worker = QueryWorker::start(
            |(tab, page)| {
                let data = match tab {
                    ActiveTab::Startup => list_startup_items().map(TabData::Startup),
                    ActiveTab::Users => list_user_sessions().map(TabData::Users),
                    _ => list_services().map(TabData::Services),
                };
                (page, data)
            },
            move || post_snapshot_ready(raw_hwnd),
        )
        .ok();
        self.detail_worker = QueryWorker::start(
            |(pid, create_time, tab, page)| {
                let expected_create_time = (create_time > 0).then_some(create_time);
                let detail_res = inspect_process_for_instance(pid, expected_create_time);
                let mut exited = matches!(detail_res, Err(CoreError::NotFound));
                let detail = detail_res.ok();
                let mut result = DetailData {
                    pid,
                    create_time,
                    tab,
                    page,
                    exited,
                    detail,
                    env: None,
                    threads: Vec::new(),
                    modules: Vec::new(),
                };
                if !exited {
                    match tab {
                        DrawerTab::Overview => {}
                        DrawerTab::Modules => {
                            match inspect_process_modules_for_instance(pid, expected_create_time) {
                                Ok(modules) => result.modules = modules,
                                Err(CoreError::NotFound) => exited = true,
                                Err(_) => {}
                            }
                        }
                        DrawerTab::ThreadsHandles => {
                            match inspect_process_threads_for_instance(pid, expected_create_time) {
                                Ok(threads) => result.threads = threads,
                                Err(CoreError::NotFound) => exited = true,
                                Err(_) => {}
                            }
                        }
                    }
                    result.exited = exited;
                }
                result
            },
            move || post_snapshot_ready(raw_hwnd),
        )
        .ok();
        self.handles_worker = QueryWorker::start(
            |(pid, create_time, page)| {
                let expected_create_time = (create_time > 0).then_some(create_time);
                let res = list_listening_ports(&[]).and_then(|ports| {
                    inspect_process_handles_for_instance(pid, expected_create_time, &ports)
                });
                (pid, create_time, page, res)
            },
            move || post_snapshot_ready(raw_hwnd),
        )
        .ok();
        self.trust_worker = QueryWorker::start(
            |(pid, created, page, path, name): (u32, i64, u64, String, String)| {
                let expected_create_time = (created > 0).then_some(created);
                let trust = match inspect_process_for_instance(pid, expected_create_time) {
                    Ok(detail) => {
                        let resolved = if path.is_empty() {
                            detail.exe_path
                        } else {
                            path
                        };
                        Some(verify_process_trust(&resolved, &name))
                    }
                    Err(CoreError::NotFound) => None,
                    Err(_) => {
                        let resolved = resolve_process_path(pid, path);
                        Some(verify_process_trust(&resolved, &name))
                    }
                };
                (pid, created, page, trust)
            },
            move || post_snapshot_ready(raw_hwnd),
        )
        .ok();
        self.wait_worker = QueryWorker::start(
            |key| analyze_process_wait_chain(key).map_err(|e| e.to_string()),
            move || post_snapshot_ready(raw_hwnd),
        )
        .ok();
        self.smart_worker = QueryWorker::start(
            |(req_id, drive_indices): (u64, Vec<u32>)| {
                let mut results = Vec::with_capacity(drive_indices.len());
                for idx in drive_indices {
                    results.push(query_disk_smart_health(idx));
                }
                (req_id, results)
            },
            move || post_snapshot_ready(raw_hwnd),
        )
        .ok();
        self.copy_path_worker = QueryWorker::start(
            |pid| resolve_process_path(pid, String::new()),
            move || post_snapshot_ready(raw_hwnd),
        )
        .ok();
        self.locker_worker = QueryWorker::start(
            |(paths, snapshot, page): (
                Vec<String>,
                Option<Arc<velt_core::SystemSnapshot>>,
                u64,
            )| {
                let snap_procs = snapshot
                    .as_ref()
                    .map_or(&[][..], |s| s.processes.as_slice());
                let mut dir_cnt = 0usize;
                let mut file_cnt = 0usize;
                for p in &paths {
                    if std::path::Path::new(p).is_dir() {
                        dir_cnt += 1;
                    } else {
                        file_cnt += 1;
                    }
                }
                let summary = if paths.len() > 1 {
                    Some(format!(
                        "已选 {} 项（{} 个文件，{} 个文件夹）",
                        paths.len(),
                        file_cnt,
                        dir_cnt
                    ))
                } else if dir_cnt == 1 {
                    Some(
                        "当前目标为文件夹：已启用目录内文件 + 工作目录/映像句柄联合检测".to_owned(),
                    )
                } else {
                    None
                };
                let display_input = paths.join("; ");
                let short_label = paths.first().map_or_else(String::new, |path| path.clone());
                let res = find_lockers_for_paths(&paths, snap_procs).map(|lockers| {
                    lockers
                        .into_iter()
                        .map(|info| {
                            let sample = snap_procs
                                .iter()
                                .find(|p| p.pid == info.pid && p.create_time == info.create_time);
                            let exe_path =
                                sample.map(|p| p.exe_path.to_string()).unwrap_or_default();
                            let is_suspended = sample.is_some_and(|p| p.is_suspended);
                            let process_name = if info.process_name.is_empty() {
                                sample
                                    .map_or_else(|| format!("PID {}", info.pid), |p| p.name.clone())
                            } else {
                                info.process_name
                            };
                            HunterLockRow {
                                pid: info.pid,
                                create_time: info.create_time,
                                process_name,
                                service_name: info.service_name,
                                app_type: info.app_type,
                                is_suspended,
                                exe_path,
                                matched_target: info.matched_target,
                            }
                        })
                        .collect()
                });
                PendingHunterLockers {
                    page,
                    summary,
                    display_input,
                    short_label,
                    result: res,
                }
            },
            move || post_snapshot_ready(raw_hwnd),
        )
        .ok();
        let tx = Arc::new(MaintenanceQueue::default());
        let rx = tx.clone();
        let Some(output) = self.maintenance_output.take() else {
            return;
        };
        let spawned = std::thread::Builder::new()
            .name("velt-maintenance".into())
            .spawn(Box::new(move || {
                let mut history = HistoryStore::load();
                let mut published_history: Option<Arc<[HistoryPoint]>> = None;
                let mut evaluator = RuleEvaluator::new();
                let mut rule_alerts = Vec::with_capacity(64);
                let mut last_history_sample = None;
                let mut history_page = None;
                loop {
                    match rx.recv() {
                        Maintenance::Shutdown => {
                            history.save();
                            break;
                        }
                        Maintenance::Rules(rules) => {
                            evaluator.update_rules(&rules);
                            let result = save_rules(&rules);
                            let _ = output.send(MaintenanceResult::RulesSaved(rules, result));
                            post_snapshot_ready(raw_hwnd);
                        }
                        Maintenance::History(Some(page)) => {
                            history_page = Some(page);
                            let published = published_history.get_or_insert_with(|| {
                                history.entries().iter().cloned().collect::<Vec<_>>().into()
                            });
                            let _ = output
                                .send(MaintenanceResult::History(page, Arc::clone(published)));
                            post_snapshot_ready(raw_hwnd);
                        }
                        Maintenance::History(None) => {
                            history_page = None;
                            published_history = None;
                        }
                        Maintenance::Snapshot(snap, rules) => {
                            evaluator.evaluate_into(&rules, &snap.processes, &mut rule_alerts);
                            for alert in rule_alerts.drain(..) {
                                let _ =
                                    output.send(MaintenanceResult::Alert(alert, snap.timestamp_ms));
                                post_snapshot_ready(raw_hwnd);
                            }
                            let now = now_unix_secs();
                            if !history_sample_due(
                                &mut last_history_sample,
                                std::time::Instant::now(),
                            ) {
                                continue;
                            }
                            let s = &snap.summary;
                            history.push(HistoryPoint {
                                timestamp_secs: now,
                                cpu_percent: s.total_cpu_percent,
                                memory_percent: if s.memory_total_bytes == 0 {
                                    0.0
                                } else {
                                    (s.memory_used_bytes as f64 / s.memory_total_bytes as f64
                                        * 100.0) as f32
                                },
                                disk_kbps: (s.disk_total_bytes_per_sec / 1024).min(u32::MAX as u64)
                                    as u32,
                                net_kbps: (s
                                    .net_rx_bytes_per_sec
                                    .saturating_add(s.net_tx_bytes_per_sec)
                                    / 1024)
                                    .min(u32::MAX as u64)
                                    as u32,
                                top_processes: top5_from_processes(&snap.processes),
                            });
                            history.save();
                            if let Some(page) = history_page {
                                let published: Arc<[HistoryPoint]> =
                                    history.entries().iter().cloned().collect::<Vec<_>>().into();
                                let _ = output
                                    .send(MaintenanceResult::History(page, Arc::clone(&published)));
                                published_history = Some(published);
                                post_snapshot_ready(raw_hwnd);
                            } else {
                                published_history = None;
                            }
                        }
                    }
                }
            }) as Box<dyn FnOnce() + Send>);
        if let Ok(handle) = spawned {
            self.maintenance = Some(tx);
            self.maintenance_thread = Some(handle);
        }
        self.pill_shared.borrow_mut().maintenance = self.maintenance.clone();
        if (self.tab_worker.is_none()
            || self.detail_worker.is_none()
            || self.trust_worker.is_none()
            || self.copy_path_worker.is_none()
            || self.maintenance.is_none())
            && let Some(ui) = &mut self.ui
        {
            ui.show_toast("无法启动后台工作线程");
        }
    }

    fn new(
        takeover_pid: Option<u32>,
        initial_tab: Option<u8>,
        instance_guard: Option<SingleInstanceGuard>,
    ) -> Self {
        Self::new_with_data_dir(
            takeover_pid,
            initial_tab,
            instance_guard,
            velt_core::app_data_dir().as_deref(),
        )
    }

    fn new_with_data_dir(
        takeover_pid: Option<u32>,
        initial_tab: Option<u8>,
        instance_guard: Option<SingleInstanceGuard>,
        data_dir: Option<&std::path::Path>,
    ) -> Self {
        let (maintenance_output, maintenance_ready) = mpsc::channel();
        let (update_tx, update_rx) = mpsc::channel();
        let pending_clean = Arc::new(Mutex::new(Vec::new()));
        let clean_in_flight = Arc::new(AtomicBool::new(false));
        Self {
            state: AppState::new(),
            shared: SharedSnapshot::new(),
            tab_worker: None,
            detail_worker: None,
            handles_worker: None,
            trust_worker: None,
            copy_path_worker: None,
            detail_request: None,
            detail_in_flight: false,
            maintenance: None,
            unsaved_rules: None,
            maintenance_ready,
            maintenance_thread: None,
            maintenance_output: Some(maintenance_output),
            rules: Arc::from([]),
            wait_worker: None,
            smart_worker: None,
            smart_request_seq: 0,
            smart_request_page_gen: 0,
            pending_toast: Arc::new(Mutex::new(None)),
            pending_clipboard: Arc::new(Mutex::new(None)),
            pending_clean: pending_clean.clone(),
            clean_in_flight: clean_in_flight.clone(),
            launched_command: Arc::new(Mutex::new(None)),
            pending_services: Arc::new(Mutex::new(None)),
            locker_worker: None,
            icon_tx: None,
            icon_ready: Arc::new(Mutex::new(Vec::new())),
            icon_queued: HashSet::new(),
            pill_shared: Rc::new(RefCell::new({
                let outcome = data_dir
                    .map(|dir| velt_core::load_settings_checked_from(&dir.join("settings.json")))
                    .unwrap_or_else(|| {
                        velt_core::SettingsLoadOutcome::Missing(VeltSettings::default())
                    });
                let settings_load_failed = outcome.is_error();
                let settings = outcome.into_settings();
                PillShared {
                    maintenance: None,
                    data_dir: data_dir.map(std::path::Path::to_owned),
                    settings_load_failed,
                    settings_dirty: false,
                    settings_save_failed: false,
                    settings,
                    theme: Theme::light(),
                    cpu_pct: 0.0,
                    mem_pct: 0.0,
                    mem_used_bytes: 0,
                    rx_bps: 0,
                    tx_bps: 0,
                    gpu_pct: None,
                    npu_pct: None,
                    disk_pct: None,
                    temp_celsius: None,
                    cpu_spark: [0.0; 16],
                    pill_hwnd: None,
                    taskbar_hwnd: None,
                    taskbar_vertical: false,
                    taskbar_dark: query_system_taskbar_dark_mode().unwrap_or(true),
                    main_hwnd: None,
                    pending_clean,
                    clean_in_flight,
                }
            })),
            last_auto_clean: None,
            last_watch_save: None,
            watch_writer: None,
            last_interval_clean: None,
            fullscreen_throttled: false,
            collector: None,
            ui: None,
            hwnd: None,
            dpi: 96,
            animating: false,
            caret_timer_on: false,
            post_first_paint_pending: true,
            start_minimized: false,
            window_spy_active: false,
            registered_memory_hotkey: None,
            takeover_pid,
            data_dir: data_dir.map(std::path::Path::to_owned),
            initial_tab,
            instance_guard,
            update_tx,
            update_rx,
            update_in_flight: false,
            pending_update_popup_tag: None,
            shown_update_popup_tag: None,
        }
    }

    fn spawn_update_check(&mut self, raw_hwnd: isize, delay_secs: u64, reason: UpdateCheckReason) {
        if self.update_in_flight {
            return;
        }
        self.update_in_flight = true;
        if let Some(ui) = &mut self.ui {
            ui.update_status = UpdateStatus::Checking;
        }
        let tx = self.update_tx.clone();
        let spawned = std::thread::Builder::new()
            .name("velt-update-check".to_owned())
            .spawn(move || {
                if delay_secs > 0 {
                    std::thread::sleep(std::time::Duration::from_secs(delay_secs));
                }
                let res =
                    check_latest_release(env!("CARGO_PKG_VERSION")).map_err(|e| e.to_string());
                let completed_at = now_unix_secs();
                let _ = tx.send(UpdateWorkerMsg::Checked {
                    reason,
                    completed_at,
                    result: res,
                });
                post_snapshot_ready(raw_hwnd);
            });
        if let Err(err) = spawned {
            self.update_in_flight = false;
            if let Some(ui) = &mut self.ui {
                ui.update_status = UpdateStatus::Error(format!("无法启动更新检查线程：{err}"));
            }
        }
    }

    fn spawn_update_download(&mut self, raw_hwnd: isize, tag_name: String, download_url: String) {
        if self.update_in_flight {
            return;
        }
        self.update_in_flight = true;
        if let Some(ui) = &mut self.ui {
            ui.update_status = UpdateStatus::Downloading {
                latest_tag: tag_name.clone(),
            };
        }
        let tx = self.update_tx.clone();
        std::thread::spawn(Box::new(move || {
            let res = download_and_apply_update(&download_url)
                .map(|_| ())
                .map_err(|e| e.to_string());
            let _ = tx.send(UpdateWorkerMsg::Downloaded {
                tag_name,
                result: res,
            });
            post_snapshot_ready(raw_hwnd);
        }) as Box<dyn FnOnce() + Send>);
    }

    fn request_elevated_takeover(&self, hwnd: Option<HWND>) -> bool {
        let old_pid = std::process::id();
        let bounds = hwnd.and_then(get_window_bounds);
        let hidden = hwnd.is_some_and(|h| {
            // SAFETY: h is the live main window handle.
            unsafe { !windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(h).as_bool() }
        });
        let tab = self
            .ui
            .as_ref()
            .map(|u| u.active_tab.nav_index() as u8)
            .unwrap_or(0);
        let args = format_takeover_args(old_pid, bounds, tab, hidden);
        relaunch_elevated_with_args(&args)
    }

    fn ensure_pill_created(&mut self) -> Option<HWND> {
        if let Some(ph) = self.pill_shared.borrow().pill_hwnd {
            return Some(ph);
        }
        let (pos, opacity, theme, cfg, has_gpu, has_disk) = {
            let st = self.pill_shared.borrow();
            (
                st.settings.floating_pill_pos,
                st.settings.floating_pill_opacity,
                st.theme,
                pill_cfg_from_settings(&st.settings),
                st.gpu_pct.is_some(),
                st.disk_pct.is_some(),
            )
        };
        let scale = (self.dpi.max(96) as f32) / 96.0;
        let (lw, lh) = pill_dimensions(&cfg, has_gpu, has_disk);
        let w = (lw * scale).round() as i32;
        let h = (lh * scale).round() as i32;
        let radius_px = pill_radius_px(&cfg, h, scale);
        let view = FloatingPillView::new(self.dpi, theme).ok()?;
        let handler = AppPillHandler {
            shared: self.pill_shared.clone(),
            view: Some(view),
            last_dims: (w, h, radius_px),
            role: PillRole::Floating,
        };
        let ph = create_pill_window(w, h, pos, opacity, handler).ok()?;
        self.pill_shared.borrow_mut().pill_hwnd = Some(ph);
        sync_floating_pill_layout(&self.pill_shared);
        Some(ph)
    }

    fn ensure_taskbar_created(&mut self) -> Option<HWND> {
        if let Some(th) = self.pill_shared.borrow().taskbar_hwnd {
            return Some(th);
        }
        let (theme, tb_cfg, has_gpu, has_disk) = {
            let st = self.pill_shared.borrow();
            (
                st.theme,
                taskbar_cfg_from_settings(&st.settings, st.taskbar_vertical, st.taskbar_dark),
                st.gpu_pct.is_some(),
                st.disk_pct.is_some(),
            )
        };
        let dpi = velt_win32::query_taskbar_dpi().max(96);
        let scale = dpi as f32 / 96.0;
        let (lw, lh) = taskbar_dimensions(&tb_cfg, has_gpu, has_disk);
        let w = (lw * scale).round() as i32;
        let h = (lh * scale).round() as i32;
        let view = FloatingPillView::new(dpi, theme).ok()?;
        let handler = AppPillHandler {
            shared: self.pill_shared.clone(),
            view: Some(view),
            last_dims: (w, h, 0),
            role: PillRole::Taskbar,
        };
        let th = create_pill_window(w, h, None, 100, handler).ok()?;
        let radius = if tb_cfg.vertical {
            (10.0 * scale).round() as i32
        } else {
            h / 2
        };
        apply_pill_region(th, w, h, radius);
        self.pill_shared.borrow_mut().taskbar_hwnd = Some(th);
        sync_taskbar_display_layout(&self.pill_shared);
        Some(th)
    }

    fn set_floating_pill_enabled(&mut self, enabled: bool) {
        {
            let mut st = self.pill_shared.borrow_mut();
            st.settings.floating_pill_enabled = enabled;
            st.save_settings();
        }
        if let Some(ui) = &mut self.ui {
            ui.floating_pill_enabled = enabled;
            ui.show_toast(if enabled {
                "已开启桌面悬浮窗"
            } else {
                "已关闭桌面悬浮窗"
            });
        }
        if enabled {
            let _ = self.ensure_pill_created();
        }
        sync_floating_pill_layout(&self.pill_shared);
        if let Some(hwnd) = self.hwnd {
            invalidate(hwnd);
        }
    }

    fn set_taskbar_display_enabled(&mut self, enabled: bool) {
        {
            let mut st = self.pill_shared.borrow_mut();
            st.settings.taskbar_display_enabled = enabled;
            if let Some(dark) = query_system_taskbar_dark_mode() {
                st.taskbar_dark = dark;
            }
            st.save_settings();
        }
        if let Some(ui) = &mut self.ui {
            ui.taskbar_display_enabled = enabled;
            ui.show_toast(if enabled {
                "已开启任务栏显示"
            } else {
                "已关闭任务栏显示"
            });
        }
        if enabled {
            let _ = self.ensure_taskbar_created();
        }
        sync_taskbar_display_layout(&self.pill_shared);
        if let Some(hwnd) = self.hwnd {
            invalidate(hwnd);
        }
    }

    fn run_task(&mut self, task: impl FnOnce() -> String + Send + 'static) {
        self.run_boxed_task(Box::new(task));
    }

    // Share the completion adapter instead of specializing it for every action.
    #[inline(never)]
    fn run_boxed_task(&mut self, task: Box<dyn FnOnce() -> String + Send>) {
        let slot = self.pending_toast.clone();
        let hwnd = self.hwnd.map_or(0, |h| h.0 as isize);
        std::thread::spawn(Box::new(move || {
            let msg = task();
            if let Ok(mut slot) = slot.lock() {
                *slot = Some(msg);
            }
            post_snapshot_ready(hwnd);
        }) as Box<dyn FnOnce() + Send>);
    }

    fn run_flush_dns(&mut self) {
        self.run_task(|| match flush_dns_cache() {
            Ok(()) => "已刷新系统 DNS 解析缓存".to_owned(),
            Err(CoreError::AccessDenied) | Err(CoreError::Win32(5)) => {
                "刷新 DNS 缓存需要管理员权限".to_owned()
            }
            Err(e) => actions::fmt_err("刷新 DNS 缓存失败", &e),
        });
    }

    fn record_memory_clean(&mut self, trigger: &'static str, report: &MemoryCleanReport) {
        if let Some(ui) = &mut self.ui {
            ui.last_mem_clean_summary = Some(report.message.clone());
            ui.mem_last_freed_bytes = Some(report.freed_bytes);
            ui.mem_session_freed_bytes = ui
                .mem_session_freed_bytes
                .saturating_add(report.freed_bytes);
            refresh_memory_overview(ui, &self.state);
            if !report.elevated_needed {
                ui.mem_clean_logs.insert(
                    0,
                    MemoryCleanLogEntry {
                        timestamp_unix: now_unix_secs(),
                        trigger,
                        before_pct: report.before_pct,
                        after_pct: report.after_pct,
                        freed_bytes: report.freed_bytes,
                    },
                );
                if ui.mem_clean_logs.len() > MAX_CLEAN_LOG_ENTRIES {
                    ui.mem_clean_logs.truncate(MAX_CLEAN_LOG_ENTRIES);
                }
                let _ = save_clean_history(&ui.mem_clean_logs);
            }
        }
    }

    #[inline(never)]
    fn configure_global_hotkey(
        &mut self,
        hwnd: HWND,
        slot: u8,
        hotkey: Option<velt_core::HotkeyConfig>,
        save: bool,
    ) {
        if slot == 2 {
            self.configure_memory_hotkey(hwnd, hotkey, save);
            return;
        }
        let id = match slot {
            0 => velt_win32::HOTKEY_ID_TOGGLE_WINDOW,
            1 => velt_win32::HOTKEY_ID_TOGGLE_PILL,
            _ => velt_win32::HOTKEY_ID_HUNTER,
        };
        let result = velt_win32::set_global_hotkey(hwnd, id, hotkey);
        let applied = if result.is_ok() { hotkey } else { None };
        let mut shared = self.pill_shared.borrow_mut();
        if save && result.is_ok() {
            match slot {
                0 => shared.settings.toggle_window_hotkey = applied,
                1 => shared.settings.toggle_pill_hotkey = applied,
                _ => shared.settings.hunter_hotkey = applied,
            }
            shared.save_settings();
        }
        if let Some(ui) = &mut self.ui {
            if result.is_ok() {
                match slot {
                    0 => ui.toggle_window_hotkey = applied,
                    1 => ui.toggle_pill_hotkey = applied,
                    _ => ui.hunter_hotkey = applied,
                }
            }
            ui.hotkey_recording = false;
            ui.hotkey_recording_slot = None;
            ui.hotkey_error = result.err();
            if let Some(error) = ui.hotkey_error {
                ui.show_toast(error);
            }
        }
    }

    #[inline(never)]
    fn configure_memory_hotkey(
        &mut self,
        hwnd: HWND,
        hotkey: Option<velt_core::HotkeyConfig>,
        save: bool,
    ) {
        let previous = self.registered_memory_hotkey;
        let result = velt_win32::set_memory_clean_hotkey(hwnd, hotkey);
        self.registered_memory_hotkey = if result.is_ok() {
            hotkey
        } else {
            previous.filter(|old| velt_win32::set_memory_clean_hotkey(hwnd, Some(*old)).is_ok())
        };
        let mut shared = self.pill_shared.borrow_mut();
        if save {
            shared.settings.memory_clean_hotkey = self.registered_memory_hotkey;
            shared.save_settings();
        }
        if let Some(ui) = &mut self.ui {
            ui.memory_clean_hotkey = self.registered_memory_hotkey;
            ui.hotkey_recording = false;
            ui.hotkey_recording_slot = None;
            ui.hotkey_error = result.err();
            if let Some(error) = ui.hotkey_error {
                ui.show_toast(error);
            }
        }
    }

    fn run_memory_clean_targets_with_trigger(
        &mut self,
        mode: MemoryCleanMode,
        targets: MemoryCleanTargets,
        trigger: &'static str,
    ) {
        let Some(guard) = CleanInFlightGuard::try_acquire(&self.clean_in_flight) else {
            if trigger == "手动"
                && let Some(ui) = &mut self.ui
            {
                ui.show_toast("内存清理正在进行中，请稍候");
            }
            return;
        };
        let queue = self.pending_clean.clone();
        self.run_task(move || {
            let _guard = guard;
            let mut report = clean_system_memory_with_targets(mode, targets);
            if trigger == "快捷键" {
                report.message.clear();
                report.message.push_str("已释放 ");
                velt_core::write_freed_bytes(&mut report.message, report.freed_bytes);
                if report.elevated_needed {
                    report.message.push_str("；部分项目需要管理员权限");
                }
            }
            let message = report.message.clone();
            if let Ok(mut queue) = queue.lock() {
                queue.push((trigger, report));
            }
            message
        });
    }

    fn run_memory_clean_with_trigger(&mut self, mode: MemoryCleanMode, trigger: &'static str) {
        self.run_memory_clean_targets_with_trigger(
            mode,
            MemoryCleanTargets::from_mode(mode),
            trigger,
        );
    }

    fn run_memory_clean(&mut self, mode: MemoryCleanMode) {
        self.run_memory_clean_with_trigger(mode, "手动");
    }

    fn run_memory_clean_targets(&mut self, targets: MemoryCleanTargets) {
        self.run_memory_clean_targets_with_trigger(MemoryCleanMode::Gentle, targets, "手动");
    }

    fn sync_caret_timer(&mut self, hwnd: HWND, reset: bool) {
        let focused = if let Some(ui) = &mut self.ui {
            if reset {
                ui.reset_caret();
            }
            ui.has_text_focus()
        } else {
            false
        };
        if focused {
            if reset || !self.caret_timer_on {
                self.caret_timer_on = true;
                set_caret_timer(hwnd, true);
            }
        } else if self.caret_timer_on {
            self.caret_timer_on = false;
            set_caret_timer(hwnd, false);
        }
    }

    fn ensure_animating(&mut self, hwnd: HWND) {
        // SAFETY: hwnd is the live main window; both calls only inspect its visibility.
        if unsafe { !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() } {
            return;
        }
        if !self.animating {
            self.animating = true;
            set_animation_timer(hwnd, true);
        }
    }

    fn restart_collector(&mut self, interval_ms: u64) {
        if let Some(collector) = &self.collector {
            collector.set_interval_ms(interval_ms);
            return;
        }
        let Some(hwnd) = self.hwnd else {
            return;
        };
        let raw_hwnd = hwnd.0 as isize;
        let shared = self.shared.clone();
        let include_ports = self
            .ui
            .as_ref()
            .is_some_and(|ui| ui.needs_ports(&self.state));
        if let Ok(loop_handle) = CollectorLoop::start_with_ports(
            shared,
            interval_ms,
            include_ports,
            Box::new(move || post_snapshot_ready(raw_hwnd)),
        ) {
            let net_luid = self.pill_shared.borrow().settings.selected_net_adapter_luid;
            if net_luid.is_some() {
                loop_handle.set_net_adapter(net_luid);
            }
            let cpu_use_utility = self.pill_shared.borrow().settings.cpu_use_utility;
            if cpu_use_utility {
                loop_handle.set_cpu_use_utility(true);
            }
            self.collector = Some(loop_handle);
        }
    }

    fn sync_port_collection(&mut self) {
        let needed = self
            .ui
            .as_ref()
            .is_some_and(|ui| ui.needs_ports(&self.state));
        if let Some(collector) = &mut self.collector {
            collector.set_collect_ports(needed);
        }
        if !needed
            && let Some(snapshot) = self.state.latest.as_mut().and_then(Arc::get_mut)
            && snapshot.ports.capacity() != 0
        {
            snapshot.ports = Vec::new();
            self.state.view_rev = self.state.view_rev.wrapping_add(1);
        }
    }

    fn select_tab(&mut self, tab: ActiveTab) {
        let entering_settings =
            tab == ActiveTab::Settings && self.ui.as_ref().is_some_and(|ui| ui.active_tab != tab);
        if let Some(ui) = &mut self.ui {
            if ui.active_tab != tab {
                ui.trigger_tab_fade();
                self.detail_request = None;
                self.detail_in_flight = false;
                if let Some(worker) = &self.detail_worker {
                    worker.cancel();
                }
                if let Some(worker) = &self.handles_worker {
                    worker.cancel();
                }
                if let Some(worker) = &self.trust_worker {
                    worker.cancel();
                }
                if let Some(worker) = &self.wait_worker {
                    worker.cancel();
                }
            }
            ui.set_active_tab(tab);
            ui.reset_scroll();
        }
        if tab != ActiveTab::Processes {
            self.state.set_ctrl_frozen(false);
        }
        if entering_settings {
            self.refresh_autostart_settings();
        }
        self.refresh_tab_data();
        self.sync_port_collection();
        self.refresh_selected_detail();
    }

    fn sync_ctrl_freeze(&mut self, hwnd: HWND, ctrl_down: bool) {
        let should_freeze = ctrl_down
            && self
                .ui
                .as_ref()
                .is_some_and(|ui| ui.window_focused && ui.active_tab == ActiveTab::Processes);
        if self.state.set_ctrl_frozen(should_freeze) {
            invalidate(hwnd);
        }
    }

    pub(crate) fn sync_history_subscription(&mut self) {
        let Some(ui) = &mut self.ui else { return };
        let wants_history = ui.active_tab == ActiveTab::Performance
            && ui.active_metric == velt_ui::PerfMetric::History;
        if wants_history {
            if let Some(tx) = &self.maintenance {
                tx.send(Maintenance::History(Some(ui.page_generation)));
            }
        } else {
            ui.clear_history();
            if let Some(tx) = &self.maintenance {
                tx.send(Maintenance::History(None));
            }
        }
    }

    fn refresh_tab_data(&mut self) {
        if let Some(ui) = &mut self.ui {
            match ui.active_tab {
                ActiveTab::Startup | ActiveTab::Users | ActiveTab::Services => {
                    if let Some(worker) = &self.tab_worker {
                        worker.request((ui.active_tab, ui.page_generation));
                    }
                }
                ActiveTab::Performance => {
                    refresh_memory_overview(ui, &self.state);
                }
                ActiveTab::MemoryCleaner => {
                    refresh_memory_overview(ui, &self.state);
                }
                _ => {}
            }
        }
        self.sync_history_subscription();
    }

    pub(crate) fn invalidate_disk_smart_request(&mut self) {
        self.smart_request_seq = self.smart_request_seq.wrapping_add(1);
        if let Some(ui) = &mut self.ui {
            ui.disk_smart_loading = false;
        }
    }

    pub(crate) fn request_disk_smart(&mut self) {
        let drive_indices = collect_smart_drive_indices(&self.state);
        self.smart_request_seq = self.smart_request_seq.wrapping_add(1);
        let req_id = self.smart_request_seq;
        let page_gen = self.ui.as_ref().map_or(0, |ui| ui.page_generation);
        self.smart_request_page_gen = page_gen;

        if drive_indices.is_empty() || self.smart_worker.is_none() {
            if let Some(ui) = &mut self.ui {
                ui.disk_smart_loading = false;
                if drive_indices.is_empty() {
                    ui.disk_smart_health.clear();
                }
            }
            return;
        }
        if let Some(ui) = &mut self.ui {
            ui.disk_smart_loading = true;
        }
        if let Some(worker) = &self.smart_worker {
            worker.request((req_id, drive_indices));
        }
    }

    fn refresh_selected_detail(&mut self) {
        let Some(ui) = &mut self.ui else { return };
        if !ui.drawer_open || ui.active_tab != ActiveTab::Processes {
            self.detail_request = None;
            self.detail_in_flight = false;
            return;
        }
        let pid = self.state.selected_pid();
        let Some(pid) = pid else { return };
        let sample = self
            .state
            .latest
            .as_ref()
            .and_then(|s| s.processes.iter().find(|p| p.pid == pid));
        let create_time = sample.map_or(0, |p| p.create_time);
        let key = (pid, create_time, self.state.drawer_tab, ui.page_generation);
        let same_request = self.detail_request == Some(key);
        if same_request && (self.detail_in_flight || ui.selected_detail.is_none()) {
            return;
        }
        let changed_process = self
            .detail_request
            .is_none_or(|old| (old.0, old.1, old.3) != (key.0, key.1, key.3));
        self.detail_request = Some(key);
        self.detail_in_flight = self.detail_worker.is_some();
        if !same_request {
            ui.detail_loading = self.detail_in_flight;
            ui.selected_detail = None;
            ui.selected_env = None;
            ui.selected_threads.clear();
            ui.selected_handles.clear();
            ui.selected_modules.clear();
        }
        if changed_process {
            ui.selected_trust = None;
            if let Some(worker) = &self.trust_worker {
                let name = sample.map_or_else(String::new, |p| p.name.clone());
                let path = sample.map_or_else(String::new, |p| p.exe_path.to_string());
                worker.request((pid, create_time, ui.page_generation, path, name));
            }
        }
        if let Some(worker) = &self.detail_worker {
            worker.request(key);
        }
        if self.state.drawer_tab == DrawerTab::ThreadsHandles
            && let Some(worker) = &self.handles_worker
        {
            worker.request((pid, create_time, ui.page_generation));
        }
    }

    fn is_pid_visible(&self, pid: u32) -> bool {
        self.state
            .visible_process_items()
            .iter()
            .any(|item| item.category_header.is_none() && item.row.pid == pid)
    }

    fn clear_selection_if_hidden(&mut self) {
        let Some(pid) = self.state.selected_pid() else {
            return;
        };
        if !self.is_pid_visible(pid) {
            self.state.selected_process = None;
            self.detail_request = None;
            self.detail_in_flight = false;
            if let Some(ui) = &mut self.ui {
                ui.detail_loading = false;
                ui.selected_detail = None;
                ui.selected_env = None;
                ui.selected_threads.clear();
                ui.selected_handles.clear();
                ui.selected_modules.clear();
                ui.selected_trust = None;
            }
        }
    }

    fn process_exe_path(&self, pid: u32) -> String {
        if let Some(detail) = self
            .ui
            .as_ref()
            .and_then(|u| u.selected_detail.as_ref())
            .filter(|d| d.pid == pid && !d.exe_path.is_empty())
        {
            return detail.exe_path.clone();
        }
        self.state
            .latest
            .as_ref()
            .and_then(|s| s.processes.iter().find(|p| p.pid == pid))
            .map(|p| p.exe_path.to_string())
            .filter(|p| !p.is_empty())
            .unwrap_or_default()
    }

    fn terminate_pid_with_toast(&mut self, pid: u32, created: i64) {
        self.run_task(
            move || match terminate_process_for_instance(pid, Some(created)) {
                Ok(()) => actions::fmt_u64("已结束进程 PID ", pid as u64, ""),
                Err(e) => actions::fmt_err("结束失败", &e),
            },
        );
    }

    fn toggle_suspend_pid(&mut self, pid: u32, created: i64) {
        let Some(suspended) = self
            .state
            .latest
            .as_ref()
            .and_then(|s| {
                s.processes
                    .iter()
                    .find(|p| p.pid == pid && p.create_time == created)
            })
            .map(|p| p.is_suspended)
        else {
            return;
        };
        self.run_task(move || {
            let res = if suspended {
                resume_process_for_instance(pid, Some(created))
            } else {
                suspend_process_for_instance(pid, Some(created))
            };

            match res {
                Ok(()) => actions::fmt_u64(
                    if suspended {
                        "已恢复 PID "
                    } else {
                        "已挂起 PID "
                    },
                    pid as u64,
                    "",
                ),
                Err(e) => actions::fmt_err("操作失败", &e),
            }
        });
    }

    fn inspect_file_locks(&mut self, path: &str) {
        let paths = parse_lock_paths(path);
        self.inspect_lock_paths(&paths);
    }

    fn inspect_lock_paths(&mut self, raw_paths: &[String]) {
        let paths: Vec<String> = raw_paths
            .iter()
            .map(|p| normalize_lock_path(p))
            .filter(|p| !p.is_empty())
            .collect();
        if paths.is_empty() {
            if let Some(ui) = &mut self.ui {
                ui.show_toast("请输入或选择有效的文件 / 文件夹路径");
            }
            return;
        }

        let display_input = paths.join("; ");
        let short_label = if paths.len() == 1 {
            std::path::Path::new(&paths[0])
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&paths[0])
                .to_owned()
        } else {
            actions::fmt_u64("", paths.len() as u64, " 个目标")
        };

        if let Some(ui) = &mut self.ui {
            ui.set_active_tab(ActiveTab::Hunter);
            ui.hunter_mode = HunterMode::File;
            ui.hunter_file_input = display_input.clone();
            ui.hunter_selected_summary = None;
            ui.clear_text_focus();
            ui.trigger_tab_fade();
            ui.reset_scroll();
            ui.show_toast(actions::concat_str(
                "正在检测 ",
                &short_label,
                " 占用进程...",
            ));
        }
        if let (Some(worker), Some(ui)) = (&self.locker_worker, &self.ui) {
            worker.request((paths, self.state.latest.clone(), ui.page_generation));
        }
    }

    fn resolve_target_instances(&self, target: &str) -> Vec<(u32, i64)> {
        let pid = target.trim().parse::<u32>().ok();
        let q = target.trim().to_ascii_lowercase();
        self.state
            .latest
            .as_ref()
            .map(|s| {
                s.processes
                    .iter()
                    .filter(|p| {
                        p.pid > 4
                            && pid.map_or_else(
                                || p.name.to_ascii_lowercase().contains(&q),
                                |pid| p.pid == pid,
                            )
                    })
                    .map(|p| (p.pid, p.create_time))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn sync_theme(&mut self, hwnd: HWND) {
        self.sync_theme_with_system_override(hwnd, None);
    }

    pub(crate) fn sync_theme_with_system_override(
        &mut self,
        hwnd: HWND,
        system_dark_override: Option<Option<bool>>,
    ) {
        let (effective_dark, follow_system, accent, custom_hex, theme, pill_hwnd, taskbar_hwnd) = {
            let mut st = self.pill_shared.borrow_mut();
            let follow_system = st.settings.theme_follow_system;
            let system_dark = if follow_system {
                system_dark_override.unwrap_or_else(query_system_dark_mode)
            } else {
                None
            };
            let effective_dark = st.settings.effective_theme_dark(system_dark);
            let accent = AccentColor::from_u8(st.settings.accent_color);
            let custom_hex = st.settings.custom_accent_hex;
            let mode = if effective_dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            };
            let theme = Theme::with_custom_accent(mode, accent, custom_hex);
            st.theme = theme;
            st.taskbar_dark = query_system_taskbar_dark_mode().unwrap_or(effective_dark);
            (
                effective_dark,
                follow_system,
                accent,
                custom_hex,
                theme,
                st.pill_hwnd,
                st.taskbar_hwnd,
            )
        };
        if let Some(ph) = pill_hwnd {
            invalidate(ph);
        }
        if let Some(th) = taskbar_hwnd {
            invalidate(th);
        }
        if let Some(ui) = &mut self.ui {
            ui.apply_theme(effective_dark, follow_system, accent, custom_hex);
            debug_assert_eq!(ui.theme.accent.r, theme.accent.r);
        }
        if !hwnd.0.is_null() {
            set_window_dark_mode(hwnd, effective_dark);
            invalidate(hwnd);
        }
    }

    fn execute_palette_command(&mut self, raw: &str) {
        let cmd = parse_palette_command(raw);
        match cmd {
            PaletteCommand::Empty => {}
            PaletteCommand::KillPort(port) => {
                if let Some(ui) = &mut self.ui {
                    ui.set_active_tab(ActiveTab::Hunter);
                    ui.hunter_mode = HunterMode::Port;
                    ui.hunter_port_input = actions::fmt_u64(":", port as u64, "");
                    ui.clear_text_focus();
                    ui.reset_scroll();
                }
                let snapshot = self.state.latest.clone();
                self.run_task(move || {
                    let ports = list_listening_ports(
                        snapshot.as_ref().map_or(&[], |s| s.processes.as_slice()),
                    );
                    match ports {
                        Ok(ports) => match ports.iter().find(|p| p.local_port == port) {
                            Some(p) => match snapshot
                                .as_ref()
                                .and_then(|s| s.processes.iter().find(|sample| sample.pid == p.pid))
                                .ok_or(CoreError::NotFound)
                                .and_then(|sample| {
                                    terminate_process_for_instance(
                                        sample.pid,
                                        Some(sample.create_time),
                                    )
                                }) {
                                Ok(()) => actions::fmt_u64("已结束进程 PID ", p.pid as u64, ""),
                                Err(e) => actions::fmt_err("结束失败", &e),
                            },
                            None => actions::fmt_u64("未找到监听 :", port as u64, " 的进程"),
                        },
                        Err(e) => actions::fmt_err("查询端口失败", &e),
                    }
                });
            }
            PaletteCommand::FindLock(path) => self.inspect_file_locks(&path),
            PaletteCommand::ServiceControl { op, name } => {
                if let Some(ui) = &mut self.ui {
                    ui.show_toast(actions::concat_str("正在执行服务 ", &name, "..."));
                }
                let toast_slot = self.pending_toast.clone();
                let svc_slot = self.pending_services.clone();
                let raw_hwnd = self.hwnd.map_or(0, |h| h.0 as isize);
                std::thread::spawn(Box::new(move || {
                    let res = match op {
                        ServiceOp::Start => start_service(&name),
                        ServiceOp::Stop => stop_service(&name),
                        ServiceOp::Restart => restart_service(&name),
                    };
                    let msg = match res {
                        Ok(()) => {
                            if let Ok(mut g) = svc_slot.lock() {
                                *g = Some(());
                            }
                            actions::concat_str("已执行服务 ", &name, "")
                        }
                        Err(e) => actions::fmt_err("服务操作失败", &e),
                    };
                    if let Ok(mut g) = toast_slot.lock() {
                        *g = Some(msg);
                    }
                    if raw_hwnd != 0 {
                        post_snapshot_ready(raw_hwnd);
                    }
                }) as Box<dyn FnOnce() + Send>);
            }
            PaletteCommand::EcoMode(target) => {
                let instances = self.resolve_target_instances(&target);
                self.run_task(move || {
                    let mut ok_cnt = 0usize;
                    for (pid, created) in instances {
                        if velt_core::set_efficiency_mode_for_instance(pid, Some(created), true)
                            .is_ok()
                        {
                            ok_cnt += 1;
                        }
                    }
                    actions::fmt_u64("已为 ", ok_cnt as u64, " 个进程开启 EcoQoS")
                });
            }
            PaletteCommand::TrimMemory(target) => {
                let instances = self.resolve_target_instances(&target);
                self.run_task(move || {
                    let mut ok_cnt = 0usize;
                    for (pid, created) in instances {
                        if velt_core::empty_working_set_for_instance(pid, Some(created)).is_ok() {
                            ok_cnt += 1;
                        }
                    }
                    actions::fmt_u64("已清理 ", ok_cnt as u64, " 个进程工作集")
                });
            }
            PaletteCommand::CleanMemory { deep } => {
                let mode = if deep {
                    MemoryCleanMode::Deep
                } else {
                    MemoryCleanMode::Gentle
                };
                self.run_memory_clean(mode);
            }
            PaletteCommand::FlushDns => {
                self.run_flush_dns();
            }
            PaletteCommand::SetThemeDark(dark) => {
                {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.theme_follow_system = false;
                    st.settings.theme_dark = dark;
                    st.save_settings();
                }
                self.sync_theme(self.hwnd.unwrap_or_default());
                if let Some(ui) = &mut self.ui {
                    ui.show_toast(if dark {
                        "已切换深色主题"
                    } else {
                        "已切换浅色主题"
                    });
                }
            }
            PaletteCommand::Elevate => {
                let ok = self.request_elevated_takeover(self.hwnd);
                if let Some(ui) = &mut self.ui {
                    ui.show_toast(if ok {
                        "正在请求 UAC 提权..."
                    } else {
                        "已取消或未能发起 UAC 提权"
                    });
                }
            }
            PaletteCommand::RunTask => {
                if let Some(ui) = &mut self.ui {
                    ui.run_modal_open = true;
                    ui.set_focused_input(FocusedInput::RunInput);
                }
            }
            PaletteCommand::RestartExplorer => {
                if let Some(ui) = &mut self.ui {
                    ui.restart_explorer_modal_open = true;
                }
            }
            PaletteCommand::FuzzyJump(q) => {
                let lower = q.trim().to_ascii_lowercase();
                if let Some(rest) = lower.strip_prefix("tab ") {
                    let target = match rest.trim() {
                        "processes" | "进程" => Some(ActiveTab::Processes),
                        "performance" | "perf" | "性能" => Some(ActiveTab::Performance),
                        "startup" | "启动" => Some(ActiveTab::Startup),
                        "users" | "用户" => Some(ActiveTab::Users),
                        "services" | "服务" => Some(ActiveTab::Services),
                        "network" | "网络" | "hunter" | "占用" | "端口" => {
                            Some(ActiveTab::Hunter)
                        }
                        "settings" | "设置" => Some(ActiveTab::Settings),
                        _ => None,
                    };
                    if let Some(tab) = target {
                        self.select_tab(tab);
                        return;
                    }
                }
                if let Some(pid_str) = lower.strip_prefix("pid ")
                    && let Ok(pid) = pid_str.trim().parse::<u32>()
                {
                    self.state.select_process(pid);
                    self.state.mode = ViewMode::Pro;
                    if let Some(ui) = &mut self.ui {
                        ui.drawer_open = true;
                        ui.set_active_tab(ActiveTab::Processes);
                    }
                    self.refresh_selected_detail();
                    return;
                }
                self.state.search_query = q;
                if let Some(ui) = &mut self.ui {
                    ui.set_active_tab(ActiveTab::Processes);
                    ui.reset_scroll();
                }
            }
        }
    }

    fn focused_text_is_empty(&self) -> bool {
        self.ui
            .as_ref()
            .is_none_or(|ui| ui.focused_text_is_empty(&self.state.search_query))
    }

    fn clear_focused_text(&mut self) -> bool {
        self.ui
            .as_mut()
            .is_some_and(|ui| ui.clear_focused_text(&mut self.state.search_query))
    }

    fn pop_char_focused_text(&mut self) -> bool {
        self.ui
            .as_mut()
            .is_some_and(|ui| ui.pop_char_focused_text(&mut self.state.search_query))
    }

    fn pop_word_focused_text(&mut self) -> bool {
        self.ui
            .as_mut()
            .is_some_and(|ui| ui.pop_word_focused_text(&mut self.state.search_query))
    }

    fn insert_str_focused_text(&mut self, text: &str) -> bool {
        self.ui
            .as_mut()
            .is_some_and(|ui| ui.insert_str_focused_text(&mut self.state.search_query, text))
    }

    fn insert_char_focused_text(&mut self, ch: char) -> bool {
        self.ui
            .as_mut()
            .is_some_and(|ui| ui.insert_char_focused_text(&mut self.state.search_query, ch))
    }
}

impl WindowHandler for VeltApp {
    fn on_create(&mut self, hwnd: HWND, dpi: u32) {
        self.hwnd = Some(hwnd);
        self.dpi = dpi;
        if !self.prepare_instance(close_and_wait_takeover) {
            show_message_box("Velt", "暂时无法接管，请稍后重试。", true);
            force_close_window(hwnd);
            return;
        }
        self.pill_shared.borrow_mut().main_hwnd = Some(hwnd);
        let settings_copy = {
            let mut st = self.pill_shared.borrow_mut();
            let accent = AccentColor::from_u8(st.settings.accent_color);
            let effective_dark =
                st.settings
                    .effective_theme_dark(if st.settings.theme_follow_system {
                        query_system_dark_mode()
                    } else {
                        None
                    });
            let mode = if effective_dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            };
            st.theme = Theme::with_custom_accent(mode, accent, st.settings.custom_accent_hex);
            set_window_dark_mode(hwnd, effective_dark);
            st.settings.clone()
        };
        if settings_copy.always_on_top {
            set_window_topmost(hwnd, true);
        }
        match VeltUi::new_with_font_scale(dpi, settings_copy.font_scale_pct) {
            Ok(mut ui) => {
                let accent = AccentColor::from_u8(settings_copy.accent_color);
                let initial_theme = self.pill_shared.borrow().theme;
                ui.set_custom_accent(accent, settings_copy.custom_accent_hex);
                ui.theme_follow_system = settings_copy.theme_follow_system;
                ui.theme = initial_theme;
                ui.row_density = settings_copy.row_density;
                ui.sample_interval_ms = settings_copy.sample_interval_ms;
                ui.cpu_use_utility = settings_copy.cpu_use_utility;
                ui.leak_detection_enabled = settings_copy.leak_detection_enabled;
                ui.leak_ignored_processes = settings_copy.leak_ignored_processes.clone();
                ui.hover_pause_sort = settings_copy.hover_pause_sort;
                ui.byte_unit = settings_copy.byte_unit;
                ui.show_col_status = settings_copy.proc_col_status;
                ui.show_col_gpu = settings_copy.proc_col_gpu;
                ui.show_col_disk = settings_copy.proc_col_disk;
                ui.show_col_net = settings_copy.proc_col_net;
                ui.show_col_threads = settings_copy.proc_col_threads;
                ui.proc_extra_cols = settings_copy.proc_extra_cols;
                if let Some(collector) = &self.collector {
                    collector.set_extra_cols_mask(settings_copy.proc_extra_cols);
                }
                self.state
                    .leak_detector
                    .set_enabled(settings_copy.leak_detection_enabled);
                self.state
                    .leak_detector
                    .set_ignored_names(settings_copy.leak_ignored_processes.clone());
                self.state
                    .select_net_adapter(settings_copy.selected_net_adapter_luid);
                ui.close_behavior = settings_copy.close_behavior;
                ui.esc_closes_window = settings_copy.esc_closes_window;
                ui.always_on_top = settings_copy.always_on_top;
                ui.trim_on_tray_hide = settings_copy.trim_on_tray_hide;
                if !settings_copy.hardware_acceleration {
                    ui.set_render_preference(RenderPreference::Software);
                }
                ui.auto_check_update = settings_copy.auto_check_update;
                ui.auto_update = settings_copy.auto_update;
                ui.last_update_check = settings_copy.last_update_check;
                ui.default_tab = settings_copy.default_tab;
                ui.tray_icon_style = settings_copy.tray_icon_style;
                ui.is_maximized = is_window_maximized(hwnd);
                ui.floating_pill_enabled = settings_copy.floating_pill_enabled;
                ui.floating_pill_metrics = settings_copy.floating_pill_metrics;
                ui.floating_pill_style = settings_copy.floating_pill_style;
                ui.floating_pill_surface = settings_copy.floating_pill_surface;
                ui.floating_pill_opacity = settings_copy.floating_pill_opacity;
                ui.floating_pill_show_bars = settings_copy.floating_pill_show_bars;
                ui.floating_pill_dblclick = settings_copy.floating_pill_dblclick;
                ui.floating_pill_locked = settings_copy.floating_pill_locked;
                ui.floating_pill_snap_edge = settings_copy.floating_pill_snap_edge;
                ui.floating_pill_auto_hide_fullscreen =
                    settings_copy.floating_pill_auto_hide_fullscreen;
                ui.pill_click_through = settings_copy.pill_click_through;
                ui.taskbar_display_enabled = settings_copy.taskbar_display_enabled;
                ui.taskbar_display_metrics = settings_copy.taskbar_display_metrics;
                ui.taskbar_layout_mode = settings_copy.taskbar_layout_mode;
                ui.taskbar_display_side = match settings_copy.taskbar_display_side {
                    TaskbarDockSide::Left => 0,
                    TaskbarDockSide::Center => 1,
                    TaskbarDockSide::Right => 2,
                };
                ui.taskbar_show_tray_preview = settings_copy.taskbar_show_tray_preview;
                ui.taskbar_display_auto_hide_fullscreen =
                    settings_copy.taskbar_display_auto_hide_fullscreen;
                ui.cpu_alert_threshold = settings_copy.cpu_alert_threshold;
                ui.mem_alert_threshold = settings_copy.mem_alert_threshold;
                ui.fullscreen_throttle_sampling = settings_copy.fullscreen_throttle_sampling;
                ui.fullscreen_silence_alerts = settings_copy.fullscreen_silence_alerts;
                ui.toggle_window_hotkey = settings_copy.toggle_window_hotkey;
                ui.toggle_pill_hotkey = settings_copy.toggle_pill_hotkey;
                ui.hunter_hotkey = settings_copy.hunter_hotkey;
                ui.mem_targets = settings_copy.mem_clean_targets;
                ui.auto_clean_mem_threshold = settings_copy.auto_clean_mem_threshold;
                ui.auto_clean_interval_mins = settings_copy.auto_clean_interval_mins;
                ui.active_tab = if let Some(tab_idx) = self.initial_tab {
                    ActiveTab::from_nav_index(tab_idx)
                } else {
                    ActiveTab::from_nav_index(settings_copy.default_tab)
                };
                ui.ifeo_enabled = is_taskmgr_replaced();
                ui.is_elevated = is_elevated();
                if settings_copy.auto_clean_interval_mins.is_some() {
                    self.last_interval_clean = Some(std::time::Instant::now());
                }
                self.ui = Some(ui);
                self.refresh_autostart_settings();
            }
            Err(_) => {
                if is_taskmgr_replaced() {
                    let _ = set_taskmgr_replacement(false);
                    let _ = launch_native_taskmgr();
                }
                force_close_window(hwnd);
                return;
            }
        }
        self.configure_global_hotkey(hwnd, 0, settings_copy.toggle_window_hotkey, false);
        self.configure_global_hotkey(hwnd, 1, settings_copy.toggle_pill_hotkey, false);
        self.configure_memory_hotkey(hwnd, settings_copy.memory_clean_hotkey, false);
        self.configure_global_hotkey(hwnd, 3, settings_copy.hunter_hotkey, false);
        self.start_workers(hwnd.0 as isize);
        self.refresh_tab_data();
        self.restart_collector(settings_copy.sample_interval_ms);
        if settings_copy.effective_update_policy() != UpdatePolicy::Manual {
            self.spawn_update_check(hwnd.0 as isize, 4, UpdateCheckReason::Startup);
        }
        let (tx, rx) = mpsc::channel::<String>();
        let ready = self.icon_ready.clone();
        let raw_hwnd = hwnd.0 as isize;
        std::thread::spawn(Box::new(move || {
            while let Ok(path) = rx.recv() {
                let pixels = extract_exe_icon(&path);
                let notify = if let Ok(mut guard) = ready.lock() {
                    let notify = guard.is_empty();
                    guard.push((path, pixels));
                    notify
                } else {
                    false
                };
                if notify {
                    post_icon_ready(raw_hwnd);
                }
            }
        }) as Box<dyn FnOnce() + Send>);
        self.icon_tx = Some(tx);
        if self.start_minimized && self.post_first_paint_pending {
            if self.instance_guard.is_some() {
                velt_core::signal_update_ready();
            }
            self.post_first_paint_pending = false;
            post_deferred_init(hwnd.0 as isize);
        }
    }

    fn on_paint(&mut self, hwnd: HWND) {
        if let Some(ui) = &mut self.ui {
            let shared = self.pill_shared.borrow();
            let pill_settings = &shared.settings;
            ui.floating_pill_enabled = pill_settings.floating_pill_enabled;
            ui.floating_pill_metrics = pill_settings.floating_pill_metrics;
            ui.floating_pill_style = pill_settings.floating_pill_style;
            ui.floating_pill_surface = pill_settings.floating_pill_surface;
            ui.floating_pill_opacity = pill_settings.floating_pill_opacity;
            ui.floating_pill_dblclick = pill_settings.floating_pill_dblclick;
            ui.floating_pill_locked = pill_settings.floating_pill_locked;
            ui.taskbar_display_enabled = pill_settings.taskbar_display_enabled;
            ui.taskbar_display_metrics = pill_settings.taskbar_display_metrics;
            ui.taskbar_layout_mode = pill_settings.taskbar_layout_mode;
            ui.taskbar_show_tray_preview = pill_settings.taskbar_show_tray_preview;
            ui.taskbar_display_side = match pill_settings.taskbar_display_side {
                TaskbarDockSide::Left => 0,
                TaskbarDockSide::Center => 1,
                TaskbarDockSide::Right => 2,
            };
        }
        self.sync_port_collection();
        self.sync_caret_timer(hwnd, false);
        let missing = if let Some(ui) = &mut self.ui {
            ui.paint(hwnd, &self.state);
            ui.take_pending_icons()
        } else {
            Vec::new()
        };
        if let Some(tx) = &self.icon_tx {
            for path in missing {
                if self.icon_queued.insert(path.to_ascii_lowercase()) {
                    let _ = tx.send(path);
                }
            }
        }
        if self.post_first_paint_pending {
            if self.instance_guard.is_some() {
                velt_core::signal_update_ready();
            }
            self.post_first_paint_pending = false;
            post_deferred_init(hwnd.0 as isize);
        }
    }

    fn on_deferred_init(&mut self, hwnd: HWND) {
        if self.instance_guard.is_none() {
            return;
        }
        let pill_cfg = self.pill_shared.borrow().settings.clone();
        if let Some(ui) = &mut self.ui {
            refresh_memory_overview(ui, &self.state);
            ui.mem_clean_logs = load_clean_history();
            if let Some(latest) = ui.mem_clean_logs.first() {
                ui.mem_last_freed_bytes = Some(latest.freed_bytes);
            }
            ui.rules = self.rules.to_vec();
        }
        if pill_cfg.floating_pill_enabled {
            let _ = self.ensure_pill_created();
        }
        if pill_cfg.taskbar_display_enabled {
            let _ = self.ensure_taskbar_created();
        }
        if let Some(snap) = &self.state.latest
            && !self.rules.is_empty()
            && let Some(tx) = self.pill_shared.borrow().maintenance.as_ref()
        {
            tx.send(Maintenance::Snapshot(snap.clone(), self.rules.clone()));
        }
        invalidate(hwnd);
    }

    fn on_resize(&mut self, hwnd: HWND, width: u32, height: u32) {
        if let Some(ui) = &mut self.ui {
            ui.is_maximized = is_window_maximized(hwnd);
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

    fn on_tray_recreated(&mut self, hwnd: HWND) {
        let st = self.pill_shared.borrow();
        update_tray_icon_metrics(
            hwnd,
            st.cpu_pct,
            st.mem_pct,
            to_win32_tray_style(st.settings.tray_icon_style),
            &st.cpu_spark,
            self.state.leak_detector.active_process_count(),
        );
    }

    fn on_mouse_move(&mut self, hwnd: HWND, x: f32, y: f32) {
        if self
            .ui
            .as_mut()
            .is_some_and(|ui| ui.update_search_drag(&self.state.search_query, x))
        {
            invalidate(hwnd);
            return;
        }
        if self.ui.as_mut().is_some_and(|ui| ui.update_resize_drag(x)) {
            invalidate(hwnd);
            return;
        }
        let dirty = self.ui.as_mut().is_some_and(|ui| ui.update_hover(x, y));
        if dirty {
            invalidate(hwnd);
        }
    }

    fn on_mouse_up(&mut self, hwnd: HWND, _x: f32, _y: f32) {
        if self.window_spy_active {
            self.window_spy_active = false;
            if let Some(ui) = &mut self.ui {
                ui.mouse_down = false;
                ui.window_spy_active = false;
            }
            if let Some(pid) = end_window_spy_at_cursor(hwnd) {
                self.state.reveal_process(pid);
                if let Some(ui) = &mut self.ui {
                    ui.drawer_open = true;
                    ui.set_active_tab(ActiveTab::Processes);
                    ui.scroll_to_pid(&self.state, pid);
                    let name = self
                        .state
                        .latest
                        .as_ref()
                        .and_then(|s| s.processes.iter().find(|p| p.pid == pid))
                        .map(|p| p.name.as_str())
                        .unwrap_or("进程");
                    ui.show_toast(format!("已锁定窗口进程: {name} (PID {pid})"));
                }
                self.refresh_selected_detail();
                self.ensure_animating(hwnd);
            }
            invalidate(hwnd);
            return;
        }
        if let Some(ui) = &mut self.ui {
            ui.mouse_down = false;
            ui.stop_search_drag();
            ui.stop_scrollbar_drag();
            ui.stop_resize_drag();
        }
        release_capture();
        invalidate(hwnd);
    }

    fn on_capture_lost(&mut self, hwnd: HWND) {
        self.window_spy_active = false;
        if let Some(ui) = &mut self.ui {
            ui.mouse_down = false;
            ui.window_spy_active = false;
            ui.stop_search_drag();
            ui.stop_scrollbar_drag();
            ui.stop_resize_drag();
        }
        invalidate(hwnd);
    }

    fn on_focus_changed(&mut self, hwnd: HWND, focused: bool) {
        if let Some(ui) = &mut self.ui {
            ui.window_focused = focused;
            if !focused {
                ui.close_context_menu();
                ui.hotkey_recording = false;
            }
        }
        if !focused {
            self.sync_ctrl_freeze(hwnd, false);
        }
        self.sync_caret_timer(hwnd, focused);
        invalidate(hwnd);
    }

    fn on_system_theme_changed(&mut self, hwnd: HWND) {
        if let Some(dark) = query_system_taskbar_dark_mode() {
            let th = {
                let mut st = self.pill_shared.borrow_mut();
                st.taskbar_dark = dark;
                st.taskbar_hwnd
            };
            if let Some(t) = th {
                invalidate(t);
            }
        }
        if self.pill_shared.borrow().settings.theme_follow_system {
            self.sync_theme(hwnd);
        }
    }

    fn on_key_up(&mut self, hwnd: HWND, _vk: u16, ctrl: bool) {
        self.sync_ctrl_freeze(hwnd, ctrl);
    }

    fn on_mouse_right_up(&mut self, hwnd: HWND, x: f32, y: f32) {
        let opened = self
            .ui
            .as_mut()
            .is_some_and(|ui| ui.open_context_menu_at(x, y));
        if opened {
            if let Some((pid, created)) = self
                .ui
                .as_ref()
                .and_then(|ui| ui.context_process_instance())
            {
                self.state.select_process_instance(pid, created);
                if self.state.mode == ViewMode::Pro {
                    self.refresh_selected_detail();
                }
            }
            self.ensure_animating(hwnd);
        }
        invalidate(hwnd);
    }

    #[inline(never)]
    fn on_mouse_down(&mut self, hwnd: HWND, x: f32, y: f32) {
        if let Some(ui) = &mut self.ui {
            ui.mouse_down = true;
            ui.hotkey_recording = false;
            if ui.start_scrollbar_drag(x, y) || ui.start_resize_drag(x, y) {
                set_capture(hwnd);
                invalidate(hwnd);
                return;
            }
            if ui.start_search_drag(&self.state.search_query, x, y) {
                set_capture(hwnd);
                self.sync_caret_timer(hwnd, true);
                invalidate(hwnd);
                return;
            }
        }

        let action = match &self.ui {
            Some(ui) => ui.hit_test(x, y),
            None => UiAction::None,
        };

        if self.ui.as_ref().is_some_and(|u| u.is_context_menu_open())
            && action == UiAction::CloseContextMenu
        {
            if let Some(ui) = &mut self.ui {
                ui.close_context_menu();
            }
            invalidate(hwnd);
            return;
        }

        if let UiAction::OpenContextSubmenu(idx) = action {
            if let Some(ui) = &mut self.ui {
                ui.open_context_submenu(idx);
            }
            invalidate(hwnd);
            return;
        }

        if let Some(ui) = &mut self.ui
            && ui.col_menu_open
            && !matches!(
                action,
                UiAction::ToggleColMenu | UiAction::ToggleProcCol(_) | UiAction::ToggleTreeView
            )
        {
            ui.col_menu_open = false;
        }

        if action == UiAction::StartWindowSpy {
            self.window_spy_active = true;
            if let Some(ui) = &mut self.ui {
                ui.window_spy_active = true;
                ui.close_context_menu();
                ui.show_toast("按住准星拖拽到目标桌面窗口后松手...");
            }
            begin_window_spy(hwnd);
            invalidate(hwnd);
            return;
        }

        if let Some(ui) = &mut self.ui {
            if action != UiAction::None {
                ui.close_context_menu();
            }
            let next_focus = match action {
                UiAction::FocusSearch | UiAction::ClearSearch => FocusedInput::Search,
                UiAction::FocusRuleInput => FocusedInput::RuleInput,
                UiAction::FocusRuleMemory => FocusedInput::RuleMemory,
                UiAction::FocusCustomAccentInput => FocusedInput::CustomAccent,
                UiAction::FocusSettingsSearch | UiAction::ClearSettingsSearch => {
                    FocusedInput::SettingsSearch
                }
                UiAction::FocusHunterInput => ui.focused_input,
                UiAction::FocusRunInput if ui.run_modal_open => FocusedInput::RunInput,
                _ => FocusedInput::None,
            };
            ui.set_focused_input(next_focus);
        }

        if matches!(
            action,
            UiAction::CopyHunterPortAddress(_)
                | UiAction::CopyProcessPid(_)
                | UiAction::CopyCommandLine
                | UiAction::CopyStartupCommand(_)
                | UiAction::CopyServiceName(_)
        ) && let Some(worker) = &self.copy_path_worker
        {
            worker.cancel();
        }
        if actions::dispatch(self, hwnd, &action) == actions::DispatchFlow::ReturnEarly {
            return;
        }

        let reset_caret = matches!(
            action,
            UiAction::FocusSearch
                | UiAction::FocusHunterInput
                | UiAction::FocusRuleInput
                | UiAction::FocusRuleMemory
                | UiAction::FocusRunInput
                | UiAction::OpenPalette
                | UiAction::OpenRunModal
        );
        self.sync_caret_timer(hwnd, reset_caret);

        self.ensure_animating(hwnd);
        invalidate(hwnd);
    }

    fn on_mouse_double_click(&mut self, hwnd: HWND, x: f32, y: f32) {
        if let Some(ui) = &mut self.ui
            && ui.start_search_drag(&self.state.search_query, x, y)
        {
            ui.stop_search_drag();
            ui.select_all_search(&self.state.search_query);
            self.sync_caret_timer(hwnd, true);
            invalidate(hwnd);
            return;
        }
        if self.ui.as_mut().is_some_and(|ui| ui.reset_divider_at(x, y)) {
            invalidate(hwnd);
            return;
        }
        let dbl = self.ui.as_ref().and_then(|ui| ui.double_click_at(x, y));
        let Some(action) = dbl else {
            return;
        };
        match action {
            DoubleClickAction::TogglePerfCompact => {
                if let Some(ui) = &mut self.ui {
                    ui.set_perf_compact(!ui.perf_compact());
                }
            }
            DoubleClickAction::ToggleExpandGroup(pid) => {
                if let Some(name) = self
                    .state
                    .latest
                    .as_ref()
                    .and_then(|s| s.processes.iter().find(|p| p.pid == pid))
                    .map(|p| p.name.clone())
                {
                    self.state.toggle_group_expanded(&name);
                }
            }
            DoubleClickAction::ToggleTreeNode(pid) => {
                self.state.toggle_tree_node(pid);
            }
            DoubleClickAction::OpenProInspector(pid) => actions::open_pro_inspector(self, pid),
        }
        self.ensure_animating(hwnd);
        invalidate(hwnd);
    }

    fn on_mouse_wheel(&mut self, hwnd: HWND, x: f32, y: f32, delta: f32) {
        if let Some(ui) = &mut self.ui
            && ui.palette_open
        {
            let len = ui.palette_suggestions(&self.state).len();
            if len > 0 {
                if delta < 0.0 {
                    ui.palette_selected = (ui.palette_selected + 1).min(len - 1);
                } else {
                    ui.palette_selected = ui.palette_selected.saturating_sub(1);
                }
                invalidate(hwnd);
            }
            return;
        }
        let moved = self
            .ui
            .as_mut()
            .is_some_and(|ui| ui.scroll_at(x, y, delta, 0));
        if moved {
            self.ensure_animating(hwnd);
            invalidate(hwnd);
        }
    }

    fn on_shortcut_key(&mut self, hwnd: HWND, vk: u16, modifiers: u8) -> bool {
        let Some(ui) = &mut self.ui else {
            return false;
        };
        if !ui.hotkey_recording {
            return false;
        }
        let slot = ui.hotkey_recording_slot.unwrap_or(2);
        if let Some(hotkey) = ui.record_hotkey(vk, modifiers) {
            self.configure_global_hotkey(hwnd, slot, Some(hotkey), true);
        }
        self.ensure_animating(hwnd);
        invalidate(hwnd);
        true
    }

    fn on_global_hotkey(&mut self, hwnd: HWND, id: i32, hotkey: velt_core::HotkeyConfig) {
        if self.on_shortcut_key(hwnd, hotkey.key(), hotkey.modifiers()) {
            return;
        }
        match id {
            velt_win32::HOTKEY_ID_TOGGLE_WINDOW => toggle_main_window_visibility(hwnd),
            velt_win32::HOTKEY_ID_TOGGLE_PILL => {
                let next = !self.pill_shared.borrow().settings.floating_pill_enabled;
                self.set_floating_pill_enabled(next);
            }
            velt_win32::HOTKEY_ID_HUNTER => {
                self.window_spy_active = true;
                if let Some(ui) = &mut self.ui {
                    ui.window_spy_active = true;
                    ui.close_context_menu();
                    ui.show_toast("按住准星拖拽到目标桌面窗口后松手...");
                }
                begin_window_spy(hwnd);
            }
            _ => {}
        }
        self.ensure_animating(hwnd);
        invalidate(hwnd);
    }

    fn on_memory_clean_hotkey(&mut self, hwnd: HWND, hotkey: velt_core::HotkeyConfig) {
        if self.registered_memory_hotkey != Some(hotkey) {
            return;
        }
        if self.on_shortcut_key(hwnd, hotkey.key(), hotkey.modifiers()) {
            return;
        }
        let targets = self.pill_shared.borrow().settings.mem_clean_targets;
        self.run_memory_clean_targets_with_trigger(MemoryCleanMode::Gentle, targets, "快捷键");
        self.ensure_animating(hwnd);
    }

    #[inline(never)]
    fn on_key_down(&mut self, hwnd: HWND, vk: u16, ctrl: bool) {
        self.sync_ctrl_freeze(hwnd, ctrl);
        if vk == 0x1B && self.window_spy_active {
            self.on_capture_lost(hwnd);
            release_capture();
            return;
        }
        if ctrl && (vk == b'A' as u16) {
            if self.ui.as_ref().is_some_and(VeltUi::has_focused_text_input) {
                if !self.focused_text_is_empty()
                    && let Some(ui) = &mut self.ui
                {
                    if ui.is_input_focused(FocusedInput::Search) {
                        ui.select_all_search(&self.state.search_query);
                    } else {
                        ui.text_selected_all = true;
                    }
                }
                self.sync_caret_timer(hwnd, true);
                invalidate(hwnd);
            }
            return;
        }

        if ctrl && (vk == b'C' as u16 || vk == b'X' as u16) {
            let cut = vk == b'X' as u16;
            if let Some(ui) = &mut self.ui
                && ui.is_input_focused(FocusedInput::Search)
            {
                ui.sync_search_caret_bounds(&self.state.search_query);
                if let Some((s0, s1)) = ui.search_selection_range(self.state.search_query.len()) {
                    let copied = self.state.search_query[s0..s1].to_owned();
                    let _ = copy_to_clipboard(hwnd, &copied);
                    if cut {
                        self.state.search_query.replace_range(s0..s1, "");
                        ui.search_caret = s0;
                        ui.search_sel_anchor = None;
                        ui.text_selected_all = false;
                        ui.reset_scroll();
                    }
                    self.sync_caret_timer(hwnd, true);
                    invalidate(hwnd);
                }
                return;
            }
            if !cut
                && let Some(ui) = &self.ui
                && !ui.any_input_focused()
                && ui.active_tab == ActiveTab::Processes
                && let Some(pid) = self.state.selected_pid()
            {
                let action = if is_shift_down() {
                    UiAction::CopyProcessRowPid(pid)
                } else {
                    UiAction::CopyProcessNamePid(pid)
                };
                actions::dispatch(self, hwnd, &action);
                invalidate(hwnd);
                return;
            }
        }

        if ctrl && (vk == b'V' as u16) {
            if let Some(clip) = read_from_clipboard(hwnd) {
                let text = clip.lines().next().unwrap_or("").trim();
                if !text.is_empty() && self.insert_str_focused_text(text) {
                    self.sync_caret_timer(hwnd, true);
                    invalidate(hwnd);
                }
            }
            return;
        }

        if ctrl && vk == 0x08 {
            if self.pop_word_focused_text() {
                self.sync_caret_timer(hwnd, true);
                invalidate(hwnd);
            }
            return;
        }

        if self
            .ui
            .as_mut()
            .is_some_and(|ui| ui.cancel_confirmation_on_escape(vk))
        {
            self.ensure_animating(hwnd);
            invalidate(hwnd);
            return;
        }

        let col_picker_open = self.ui.as_ref().is_some_and(|u| u.col_picker_open);
        if col_picker_open {
            if vk == 0x1B {
                if let Some(ui) = &mut self.ui {
                    ui.col_picker_open = false;
                }
                invalidate(hwnd);
            }
            return;
        }

        let restart_modal_open = self
            .ui
            .as_ref()
            .is_some_and(|u| u.restart_explorer_modal_open);
        if restart_modal_open {
            if vk == 0x1B {
                if let Some(ui) = &mut self.ui {
                    ui.restart_explorer_modal_open = false;
                }
                invalidate(hwnd);
            } else if vk == 0x0D {
                actions::confirm_restart_explorer(self);
                invalidate(hwnd);
            }
            return;
        }

        let modal_open = self.ui.as_ref().is_some_and(|u| u.run_modal_open);
        if modal_open {
            if vk == 0x1B {
                if let Some(ui) = &mut self.ui {
                    ui.run_modal_open = false;
                    ui.clear_text_focus();
                }
                self.sync_caret_timer(hwnd, false);
                self.ensure_animating(hwnd);
                invalidate(hwnd);
            } else if vk == 0x0D {
                actions::submit_run_modal(self);
                self.sync_caret_timer(hwnd, false);
                self.ensure_animating(hwnd);
                invalidate(hwnd);
            } else if vk == 0x2E && self.ui.as_ref().is_some_and(|u| u.text_selected_all) {
                self.clear_focused_text();
                self.sync_caret_timer(hwnd, true);
                invalidate(hwnd);
            } else if matches!(vk, 0x23..=0x28)
                && let Some(ui) = &mut self.ui
                && ui.text_selected_all
            {
                ui.text_selected_all = false;
                self.sync_caret_timer(hwnd, true);
                invalidate(hwnd);
            }
            return;
        }

        if self.ui.as_ref().is_some_and(|u| u.close_modal_open) {
            if vk == 0x1B {
                if let Some(ui) = &mut self.ui {
                    ui.dismiss_close_modal();
                }
                self.ensure_animating(hwnd);
                invalidate(hwnd);
            }
            return;
        }

        if self
            .ui
            .as_ref()
            .is_some_and(|u| u.wait_chain_modal.is_some())
        {
            if vk == 0x1B {
                if let Some(ui) = &mut self.ui {
                    ui.wait_chain_modal = None;
                }
                if let Some(worker) = &self.wait_worker {
                    worker.cancel();
                }
                self.ensure_animating(hwnd);
                invalidate(hwnd);
            }
            return;
        }

        if self.ui.as_ref().is_some_and(|u| u.is_context_menu_open()) {
            if vk == 0x1B {
                if let Some(ui) = &mut self.ui {
                    ui.close_context_menu();
                }
                self.ensure_animating(hwnd);
                invalidate(hwnd);
            }
            return;
        }

        if self.ui.as_ref().is_some_and(|u| u.col_menu_open) {
            if vk == 0x1B {
                if let Some(ui) = &mut self.ui {
                    ui.col_menu_open = false;
                }
                invalidate(hwnd);
            }
            return;
        }

        if ctrl && (vk == b'K' as u16) {
            if let Some(ui) = &mut self.ui {
                ui.close_context_menu();
                ui.palette_open = !ui.palette_open;
                if ui.palette_open {
                    ui.palette_input.clear();
                    ui.palette_selected = 0;
                    ui.clear_text_focus();
                }
            }
            self.sync_caret_timer(hwnd, true);
            self.ensure_animating(hwnd);
            invalidate(hwnd);
            return;
        }

        if self.ui.as_ref().is_some_and(|u| u.palette_open) {
            match vk {
                0x1B => {
                    if let Some(ui) = &mut self.ui {
                        ui.palette_open = false;
                        ui.text_selected_all = false;
                    }
                }
                0x26 => {
                    if let Some(ui) = &mut self.ui {
                        ui.palette_selected = ui.palette_selected.saturating_sub(1);
                        ui.text_selected_all = false;
                    }
                }
                0x28 => {
                    if let Some(ui) = &mut self.ui {
                        let max_idx = ui.palette_suggestions(&self.state).len().saturating_sub(1);
                        ui.palette_selected = (ui.palette_selected + 1).min(max_idx);
                        ui.text_selected_all = false;
                    }
                }
                0x23..=0x25 | 0x27 => {
                    if let Some(ui) = &mut self.ui {
                        ui.text_selected_all = false;
                    }
                }
                0x2E => {
                    if self.ui.as_ref().is_some_and(|u| u.text_selected_all) {
                        self.clear_focused_text();
                    }
                }
                0x0D => {
                    let raw = self.ui.as_ref().map_or_else(String::new, |ui| {
                        let input = ui.palette_input.trim();
                        if input.contains(' ') || input.starts_with(':') {
                            input.to_owned()
                        } else {
                            ui.palette_suggestions(&self.state)
                                .get(ui.palette_selected)
                                .map(|s| s.2.clone())
                                .unwrap_or_else(|| input.to_owned())
                        }
                    });
                    if let Some(ui) = &mut self.ui {
                        ui.palette_open = false;
                        ui.text_selected_all = false;
                    }
                    self.execute_palette_command(&raw);
                }
                _ => {}
            }
            let keep_caret = self.ui.as_ref().is_some_and(VeltUi::has_focused_text_input);
            self.sync_caret_timer(hwnd, keep_caret);
            self.ensure_animating(hwnd);
            invalidate(hwnd);
            return;
        }

        if ctrl && (vk == b'F' as u16) {
            if let Some(ui) = &mut self.ui {
                ui.close_context_menu();
                if ui.perf_compact() {
                    ui.set_perf_compact(false);
                }
                ui.clear_text_focus();
                ui.select_all_search(&self.state.search_query);
            }
            self.sync_caret_timer(hwnd, true);
            invalidate(hwnd);
            return;
        }

        // Overlays above consume Esc before the drawer, compact view, and text inputs.
        if vk == 0x1B {
            let mut handled = false;
            if let Some(ui) = &mut self.ui {
                if ui.wait_chain_modal.is_some() {
                    ui.wait_chain_modal = None;
                    handled = true;
                } else if ui.is_context_menu_open() {
                    ui.close_context_menu();
                    handled = true;
                } else if ui.drawer_open {
                    ui.drawer_open = false;
                    self.detail_request = None;
                    handled = true;
                } else if ui.perf_compact() {
                    ui.set_perf_compact(false);
                    handled = true;
                } else if ui.is_input_focused(FocusedInput::RuleMemory) {
                    ui.clear_text_focus();
                    ui.text_selected_all = false;
                    handled = true;
                } else if ui.is_input_focused(FocusedInput::RuleInput) {
                    if !ui.rule_input.is_empty() {
                        ui.rule_input.clear();
                    } else {
                        ui.clear_text_focus();
                    }
                    ui.text_selected_all = false;
                    handled = true;
                } else if ui.is_input_focused(FocusedInput::HunterFile) {
                    if !ui.hunter_file_input.is_empty() {
                        ui.hunter_file_input.clear();
                    } else {
                        ui.clear_text_focus();
                    }
                    ui.text_selected_all = false;
                    handled = true;
                } else if ui.is_input_focused(FocusedInput::HunterPort) {
                    if !ui.hunter_port_input.is_empty() {
                        ui.hunter_port_input.clear();
                        ui.reset_scroll();
                    } else {
                        ui.clear_text_focus();
                    }
                    ui.text_selected_all = false;
                    handled = true;
                } else if ui.is_input_focused(FocusedInput::Search) {
                    if !self.state.search_query.is_empty() {
                        self.state.search_query.clear();
                        ui.reset_scroll();
                    } else {
                        ui.clear_text_focus();
                    }
                    ui.text_selected_all = false;
                    handled = true;
                } else if !self.state.search_query.is_empty() {
                    self.state.search_query.clear();
                    ui.text_selected_all = false;
                    ui.reset_scroll();
                    handled = true;
                } else if ui.any_input_focused() {
                    ui.clear_text_focus();
                    handled = true;
                }
            }
            if !handled && self.pill_shared.borrow().settings.esc_closes_window {
                close_window(hwnd);
            }
            let keep_caret = self.ui.as_ref().is_some_and(VeltUi::has_focused_text_input);
            self.sync_caret_timer(hwnd, keep_caret);
            self.ensure_animating(hwnd);
            invalidate(hwnd);
            return;
        }

        // F5: manual immediate refresh
        if vk == 0x74 {
            self.refresh_tab_data();
            self.sync_port_collection();
            if let Some(collector) = &self.collector {
                collector.refresh();
            }
            if let Some(ui) = &mut self.ui {
                ui.show_toast("已刷新");
            }
            self.detail_request = None;
            self.refresh_selected_detail();
            self.ensure_animating(hwnd);
            invalidate(hwnd);
            return;
        }

        let hunter_file_focused = self
            .ui
            .as_ref()
            .is_some_and(|u| u.is_input_focused(FocusedInput::HunterFile));
        if hunter_file_focused {
            if vk == 0x0D {
                let path = self
                    .ui
                    .as_ref()
                    .map(|u| u.hunter_file_input.clone())
                    .unwrap_or_default();
                if !path.trim().is_empty() {
                    self.inspect_file_locks(&path);
                }
                self.ensure_animating(hwnd);
                invalidate(hwnd);
            } else if vk == 0x2E && self.ui.as_ref().is_some_and(|u| u.text_selected_all) {
                self.clear_focused_text();
                self.sync_caret_timer(hwnd, true);
                invalidate(hwnd);
            } else if matches!(vk, 0x23..=0x28)
                && let Some(ui) = &mut self.ui
                && ui.text_selected_all
            {
                ui.text_selected_all = false;
                self.sync_caret_timer(hwnd, true);
                invalidate(hwnd);
            }
            return;
        }

        let hunter_port_focused = self
            .ui
            .as_ref()
            .is_some_and(|u| u.is_input_focused(FocusedInput::HunterPort));
        if hunter_port_focused {
            if vk == 0x0D {
                if let Some(ui) = &mut self.ui {
                    ui.clear_text_focus();
                }
                self.sync_caret_timer(hwnd, false);
                self.ensure_animating(hwnd);
                invalidate(hwnd);
            } else if vk == 0x2E && self.ui.as_ref().is_some_and(|u| u.text_selected_all) {
                self.clear_focused_text();
                self.sync_caret_timer(hwnd, true);
                invalidate(hwnd);
            } else if matches!(vk, 0x23..=0x28)
                && let Some(ui) = &mut self.ui
                && ui.text_selected_all
            {
                ui.text_selected_all = false;
                self.sync_caret_timer(hwnd, true);
                invalidate(hwnd);
            }
            return;
        }

        if self.ui.as_ref().is_some_and(|u| {
            u.is_input_focused(FocusedInput::RuleInput)
                || u.is_input_focused(FocusedInput::RuleMemory)
        }) {
            if vk == 0x2E && self.ui.as_ref().is_some_and(|u| u.text_selected_all) {
                self.clear_focused_text();
                self.sync_caret_timer(hwnd, true);
                invalidate(hwnd);
            } else if matches!(vk, 0x23..=0x28)
                && let Some(ui) = &mut self.ui
                && ui.text_selected_all
            {
                ui.text_selected_all = false;
                self.sync_caret_timer(hwnd, true);
                invalidate(hwnd);
            }
            return;
        }

        let search_focused = self
            .ui
            .as_ref()
            .is_some_and(|u| u.is_input_focused(FocusedInput::Search));
        if search_focused {
            if vk == 0x0D {
                let query = self.state.search_query.trim().to_owned();
                if query.starts_with(':') {
                    if let Some(first_pid) = self.state.visible_rows().first().map(|r| r.pid) {
                        self.state.select_process(first_pid);
                        self.state.mode = ViewMode::Pro;
                        if let Some(ui) = &mut self.ui {
                            ui.drawer_open = true;
                            ui.set_active_tab(ActiveTab::Processes);
                            ui.clear_text_focus();
                        }
                        self.refresh_selected_detail();
                    }
                } else if query.contains('\\') || query.contains('/') {
                    self.inspect_file_locks(&query);
                } else if !query.is_empty()
                    && let Some(ui) = &mut self.ui
                {
                    if !matches!(ui.active_tab, ActiveTab::Processes | ActiveTab::Services) {
                        ui.set_active_tab(ActiveTab::Processes);
                    }
                    ui.clear_text_focus();
                }
                self.sync_caret_timer(hwnd, false);
                self.ensure_animating(hwnd);
                invalidate(hwnd);
            } else if vk == 0x2E {
                if let Some(ui) = &mut self.ui {
                    ui.delete_forward_search(&mut self.state.search_query);
                }
                self.clear_selection_if_hidden();
                self.sync_caret_timer(hwnd, true);
                invalidate(hwnd);
            } else if matches!(vk, 0x23 | 0x24 | 0x25 | 0x27)
                && let Some(ui) = &mut self.ui
            {
                let shift = is_shift_down();
                ui.move_search_caret(&self.state.search_query, vk, ctrl, shift);
                self.sync_caret_timer(hwnd, true);
                invalidate(hwnd);
            }
            return;
        }

        let active_tab = self.ui.as_ref().map(|u| u.active_tab);
        if matches!(vk, 0x21..=0x24) && !self.ui.as_ref().is_some_and(|u| u.any_overlay_open()) {
            let total = 0;
            let moved = self.ui.as_mut().is_some_and(|ui| match vk {
                0x21 => ui.scroll_by_page(-1.0, total),
                0x22 => ui.scroll_by_page(1.0, total),
                0x24 => ui.scroll_to_edge(false, total),
                _ => ui.scroll_to_edge(true, total),
            });
            if moved {
                self.ensure_animating(hwnd);
                invalidate(hwnd);
            }
            return;
        }
        if active_tab == Some(ActiveTab::Processes) {
            match vk {
                // Up / Down arrow selection
                0x26 | 0x28 => {
                    if let Some((next_idx, pid)) = self
                        .ui
                        .as_mut()
                        .and_then(|ui| ui.adjacent_process(&self.state, vk == 0x26))
                    {
                        self.state.select_process(pid);
                        self.refresh_selected_detail();
                        if let Some(ui) = &mut self.ui {
                            ui.ensure_row_visible(next_idx);
                        }
                        self.ensure_animating(hwnd);
                        invalidate(hwnd);
                    }
                }
                // Enter: expand/collapse group or open Pro inspector
                0x0D => {
                    if let Some(pid) = self.state.selected_pid() {
                        if active_tab == Some(ActiveTab::Processes) {
                            let items = self.state.visible_process_items();
                            if let Some(item) = items.iter().find(|i| i.row.pid == pid)
                                && item.has_children
                            {
                                if self.state.mode == ViewMode::Pro && self.state.tree_view {
                                    self.state.toggle_tree_node(pid);
                                } else {
                                    self.state.toggle_group_expanded(&item.row.name);
                                }
                                self.ensure_animating(hwnd);
                                invalidate(hwnd);
                                return;
                            }
                        }
                        self.state.mode = ViewMode::Pro;
                        if let Some(ui) = &mut self.ui {
                            ui.drawer_open = true;
                            ui.set_active_tab(ActiveTab::Processes);
                        }
                        self.refresh_selected_detail();
                        self.ensure_animating(hwnd);
                        invalidate(hwnd);
                    }
                }
                // Delete: terminate selected process
                0x2E => {
                    if let Some((pid, created)) = self.state.selected_process {
                        if self.is_pid_visible(pid) {
                            self.terminate_pid_with_toast(pid, created);
                        } else {
                            self.clear_selection_if_hidden();
                        }
                        self.ensure_animating(hwnd);
                        invalidate(hwnd);
                    }
                }
                _ => {}
            }
        }
    }

    fn on_char(&mut self, hwnd: HWND, ch: char) {
        if self.ui.as_ref().is_some_and(|ui| ui.hotkey_recording) {
            return;
        }
        if ch.is_control() && ch != '\u{8}' {
            return;
        }
        if self.ui.as_ref().is_some_and(|u| {
            u.close_modal_open
                || u.wait_chain_modal.is_some()
                || u.is_context_menu_open()
                || u.col_menu_open
        }) {
            return;
        }
        let changed = if ch == '\u{8}' {
            self.pop_char_focused_text()
        } else if !ch.is_control() {
            self.insert_char_focused_text(ch)
        } else {
            false
        };
        if changed {
            if self
                .ui
                .as_ref()
                .is_some_and(|u| u.is_input_focused(FocusedInput::Search))
            {
                self.clear_selection_if_hidden();
            }
            self.sync_caret_timer(hwnd, true);
            invalidate(hwnd);
        }
    }

    fn on_timer(&mut self, hwnd: HWND) {
        let (keep_going, dirty) = self
            .ui
            .as_mut()
            .map_or((false, false), |ui| ui.tick_animations(&self.state));
        if !keep_going {
            self.animating = false;
            set_animation_timer(hwnd, false);
        }
        if dirty {
            invalidate(hwnd);
            let (ph, th) = {
                let st = self.pill_shared.borrow();
                (
                    st.settings
                        .floating_pill_enabled
                        .then_some(st.pill_hwnd)
                        .flatten(),
                    st.settings
                        .taskbar_display_enabled
                        .then_some(st.taskbar_hwnd)
                        .flatten(),
                )
            };
            if let Some(p) = ph {
                invalidate(p);
            }
            if let Some(t) = th {
                invalidate(t);
            }
        }
    }

    fn on_caret_timer(&mut self, hwnd: HWND) {
        let keep = self.ui.as_mut().is_some_and(|ui| ui.toggle_caret());
        if !keep {
            self.caret_timer_on = false;
            set_caret_timer(hwnd, false);
        }
        invalidate(hwnd);
    }

    fn on_files_dropped(&mut self, hwnd: HWND, paths: Vec<String>) {
        if !paths.is_empty() {
            self.inspect_lock_paths(&paths);
            self.ensure_animating(hwnd);
            invalidate(hwnd);
        }
    }

    #[inline(never)]
    fn on_snapshot_ready(&mut self, hwnd: HWND) {
        let mut dirty = false;
        while let Ok(msg) = self.update_rx.try_recv() {
            dirty = true;
            self.update_in_flight = false;
            match msg {
                UpdateWorkerMsg::Checked {
                    reason,
                    completed_at,
                    result,
                } => {
                    let (policy, skipped_version) = {
                        let mut st = self.pill_shared.borrow_mut();
                        st.settings.last_update_check = Some(completed_at);
                        st.save_settings();
                        (
                            st.settings.effective_update_policy(),
                            st.settings.skipped_version.clone(),
                        )
                    };
                    if let Some(ui) = &mut self.ui {
                        ui.last_update_check = Some(completed_at);
                    }
                    match result {
                        Ok(info) => {
                            if info.is_newer {
                                let skipped =
                                    skipped_version.as_deref() == Some(info.tag_name.as_str());
                                let auto_dl = (!skipped && policy == UpdatePolicy::Auto)
                                    .then(|| info.download_url.clone())
                                    .flatten();
                                let tag = info.tag_name.clone();
                                let visible = !hwnd.0.is_null()
                                    // SAFETY: hwnd is the live main window handle.
                                    && unsafe {
                                        IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool()
                                    };
                                if let Some(ui) = &mut self.ui {
                                    ui.update_status = UpdateStatus::Available {
                                        latest_tag: info.tag_name,
                                        html_url: info.html_url,
                                        download_url: info.download_url,
                                        summary: info.body_summary,
                                        asset_size_bytes: info.asset_size_bytes,
                                        published_at: info.published_at,
                                        prerelease: info.prerelease,
                                        skipped,
                                    };
                                    if skipped {
                                        if self.pending_update_popup_tag.as_deref()
                                            == Some(tag.as_str())
                                        {
                                            self.pending_update_popup_tag = None;
                                        }
                                        ui.update_popup_visible = false;
                                    } else if reason == UpdateCheckReason::Manual
                                        || self.shown_update_popup_tag.as_deref()
                                            != Some(tag.as_str())
                                    {
                                        if visible {
                                            ui.update_popup_visible = true;
                                            self.shown_update_popup_tag = Some(tag.clone());
                                            self.pending_update_popup_tag = None;
                                        } else {
                                            self.pending_update_popup_tag = Some(tag.clone());
                                        }
                                    }
                                }
                                if let Some(url) = auto_dl {
                                    self.spawn_update_download(hwnd.0 as isize, tag, url);
                                }
                            } else {
                                self.pending_update_popup_tag = None;
                                if let Some(ui) = &mut self.ui {
                                    ui.update_status = UpdateStatus::UpToDate {
                                        latest_tag: info.tag_name,
                                    };
                                    ui.update_popup_visible = false;
                                }
                            }
                        }
                        Err(err) => {
                            if let Some(ui) = &mut self.ui {
                                ui.update_status = UpdateStatus::Error(err);
                            }
                        }
                    }
                }
                UpdateWorkerMsg::Downloaded {
                    tag_name,
                    result: Ok(()),
                } => {
                    if let Some(ui) = &mut self.ui {
                        ui.update_status = UpdateStatus::ReadyToRestart {
                            latest_tag: tag_name,
                        };
                    }
                    force_close_window(hwnd);
                    return;
                }
                UpdateWorkerMsg::Downloaded {
                    result: Err(err), ..
                } => {
                    if let Some(ui) = &mut self.ui {
                        ui.update_status = UpdateStatus::Error(err.clone());
                        ui.show_toast(actions::concat_str("自动更新失败：", &err, ""));
                    }
                }
            }
        }
        if let Some(command) = self
            .launched_command
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
            && let Some(ui) = &mut self.ui
            && ui.run_input == command
        {
            ui.run_input.clear();
        }
        let clean_reports = self
            .pending_clean
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default();
        for (trigger, report) in clean_reports {
            self.record_memory_clean(trigger, &report);
            // SAFETY: hwnd is the live main window; these queries do not change visibility.
            let visible = unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() };
            if trigger == "快捷键" && !visible {
                velt_win32::show_tray_notification(hwnd, &report.message);
            }
            if trigger == "浮窗"
                && let Some(ui) = &mut self.ui
            {
                ui.show_toast(report.message);
            }
            dirty = true;
        }
        let refresh = self
            .pending_services
            .lock()
            .ok()
            .and_then(|mut g| g.take())
            .is_some();
        if refresh {
            self.refresh_tab_data();
        }
        if let Some(pending) = self.locker_worker.as_ref().and_then(QueryWorker::take) {
            if let Some(ui) = &mut self.ui
                && ui.active_tab == ActiveTab::Hunter
                && ui.hunter_mode == HunterMode::File
                && ui.page_generation == pending.page
                && ui.hunter_file_input == pending.display_input
            {
                dirty = true;
                ui.hunter_selected_summary = pending.summary;
                ui.hunter_queried_path = Some(pending.display_input);
                match pending.result {
                    Ok(rows) => {
                        let cnt = rows.len();
                        let first_desc = rows
                            .first()
                            .map(|r| format!("{} (PID {})", r.process_name, r.pid))
                            .unwrap_or_default();
                        ui.hunter_lockers = rows;
                        ui.hunter_error = None;
                        if cnt == 0 {
                            ui.show_toast(actions::concat_str(
                                &pending.short_label,
                                " 当前无进程占用",
                                "",
                            ));
                        } else {
                            ui.show_toast(format!(
                                "{} 被 {} 等 {cnt} 个进程占用",
                                pending.short_label, first_desc
                            ));
                        }
                    }
                    Err(err_msg) => {
                        ui.hunter_lockers.clear();
                        ui.hunter_error = Some(err_msg.clone());
                        ui.show_toast(err_msg);
                    }
                }
            }
            self.ensure_animating(hwnd);
        }
        if let Some(text) = self
            .pending_clipboard
            .lock()
            .ok()
            .and_then(|mut g| g.take())
        {
            let _ = copy_to_clipboard(hwnd, &text);
        }
        if let Some(ui) = &mut self.ui
            && std::mem::take(&mut self.pill_shared.borrow_mut().settings_save_failed)
        {
            ui.queue_alert("设置未能保存，请检查磁盘空间和写入权限".to_owned());
            dirty = true;
        }
        if let Some(msg) = self.pending_toast.lock().ok().and_then(|mut g| g.take()) {
            if let Some(ui) = &mut self.ui {
                dirty = true;
                ui.show_toast(msg);
            }
            self.ensure_animating(hwnd);
        }
        let copy_path = self.copy_path_worker.as_ref().and_then(QueryWorker::take);
        if let Some(path) = copy_path {
            let ok = !path.is_empty() && copy_to_clipboard(hwnd, &path);
            if let Some(ui) = &mut self.ui {
                ui.show_toast(if ok {
                    "已复制进程路径"
                } else {
                    "无可用路径可复制"
                });
                dirty = true;
            }
            self.ensure_animating(hwnd);
        }
        if let Some((pid, created, page, trust)) =
            self.trust_worker.as_ref().and_then(QueryWorker::take)
            && self
                .detail_request
                .is_some_and(|key| (key.0, key.1, key.3) == (pid, created, page))
            && let Some(ui) = &mut self.ui
            && ui.active_tab == ActiveTab::Processes
            && ui.page_generation == page
            && self.state.selected_pid() == Some(pid)
        {
            dirty = true;
            if let Some(trust) = trust {
                ui.selected_trust = Some((pid, trust));
            } else {
                ui.selected_trust = None;
            }
        }
        if let Some(result) = self.detail_worker.as_ref().and_then(QueryWorker::take) {
            let key = (result.pid, result.create_time, result.tab, result.page);
            if self.detail_request == Some(key)
                && self.state.selected_pid() == Some(result.pid)
                && self.state.mode == ViewMode::Pro
                && let Some(ui) = &mut self.ui
                && ui.active_tab == ActiveTab::Processes
                && ui.page_generation == result.page
                && self.state.drawer_tab == result.tab
            {
                dirty = true;
                self.detail_in_flight = false;
                ui.detail_loading = false;
                if result.exited {
                    self.detail_request = None;
                    ui.selected_detail = None;
                    ui.selected_env = None;
                    ui.selected_threads.clear();
                    ui.selected_handles.clear();
                    ui.selected_modules.clear();
                    ui.selected_trust = None;
                    ui.show_toast("目标进程已退出，无法读取详情");
                } else {
                    ui.selected_detail = result.detail;
                    ui.selected_env = result.env;
                    ui.selected_threads = result.threads;
                    ui.selected_modules = result.modules;
                }
            }
        }
        if let Some((pid, created, page, handles_res)) =
            self.handles_worker.as_ref().and_then(QueryWorker::take)
            && self
                .detail_request
                .is_some_and(|key| (key.0, key.1, key.3) == (pid, created, page))
            && self.state.selected_pid() == Some(pid)
            && self.state.mode == ViewMode::Pro
            && let Some(ui) = &mut self.ui
            && ui.active_tab == ActiveTab::Processes
            && ui.page_generation == page
            && self.state.drawer_tab == DrawerTab::ThreadsHandles
        {
            dirty = true;
            match handles_res {
                Ok(handles) => {
                    ui.selected_handles = handles;
                }
                Err(CoreError::NotFound) => {
                    self.detail_request = None;
                    self.detail_in_flight = false;
                    ui.detail_loading = false;
                    ui.selected_detail = None;
                    ui.selected_env = None;
                    ui.selected_threads.clear();
                    ui.selected_handles.clear();
                    ui.selected_modules.clear();
                    ui.selected_trust = None;
                    ui.show_toast("目标进程已退出，无法读取详情");
                }
                Err(_) => {}
            }
        }
        if let Some((page, result)) = self.tab_worker.as_ref().and_then(QueryWorker::take)
            && let Some(ui) = &mut self.ui
            && page == ui.page_generation
        {
            dirty = true;
            match result {
                Ok(TabData::Startup(items)) if ui.active_tab == ActiveTab::Startup => {
                    ui.set_startups(items)
                }
                Ok(TabData::Users(items)) if ui.active_tab == ActiveTab::Users => {
                    ui.set_sessions(items)
                }
                Ok(TabData::Services(items)) if ui.active_tab == ActiveTab::Services => {
                    ui.set_services(items)
                }
                Err(e) => ui.show_toast(actions::fmt_err("读取页面数据失败", &e)),
                _ => {}
            }
        }
        while let Ok(result) = self.maintenance_ready.try_recv() {
            if let MaintenanceResult::Alert(alert, timestamp) = &result {
                self.state
                    .leak_detector
                    .observe_rule_alert(*alert, *timestamp);
            }
            if let MaintenanceResult::RulesSaved(rules, result) = &result {
                acknowledge_rules(&mut self.unsaved_rules, rules, result);
            }
            if let Some(ui) = &mut self.ui {
                match result {
                    MaintenanceResult::RulesSaved(_, Err(_)) => {
                        dirty = true;
                        ui.show_toast("规则未能保存，退出时将重试");
                    }
                    MaintenanceResult::History(page, points)
                        if ui.active_tab == ActiveTab::Performance
                            && ui.active_metric == velt_ui::PerfMetric::History
                            && page == ui.page_generation =>
                    {
                        dirty = true;
                        ui.set_history(points);
                    }
                    _ => {}
                }
            }
        }
        if let Some((req_id, mut results)) = self.smart_worker.as_ref().and_then(QueryWorker::take)
            && let Some(ui) = &mut self.ui
            && req_id == self.smart_request_seq
            && ui.page_generation == self.smart_request_page_gen
        {
            results.sort_unstable_by_key(|h| h.drive_index);
            dirty = true;
            ui.disk_smart_loading = false;
            ui.disk_smart_health = results;
        }

        if let Some(snap) = self.shared.take() {
            let cpu = snap.summary.total_cpu_percent;
            let mem_pct = if snap.summary.memory_total_bytes == 0 {
                0.0
            } else {
                (snap.summary.memory_used_bytes as f64 / snap.summary.memory_total_bytes as f64
                    * 100.0) as f32
            };
            self.state.leak_detector.set_rules(&self.rules);
            self.state.apply_snapshot(snap.clone());
            dirty = true;
            if !self.state.paused && !self.state.ctrl_frozen {
                self.state.record_process_watch(now_unix_secs());
            }
            if self
                .watch_writer
                .as_ref()
                .and_then(|w| w.take_error())
                .is_some()
            {
                self.state.process_watch.dirty = true;
                if let Some(ui) = &mut self.ui {
                    ui.show_toast("观察记录未能保存，请检查磁盘空间和写入权限");
                }
            }
            if self.state.process_watch.dirty
                && self
                    .last_watch_save
                    .is_none_or(|t| t.elapsed().as_secs() >= 30)
            {
                self.save_process_watch();
            }
            let mut spark_full = [0.0f32; 60];
            let vals = self.state.cpu_history.copy_values(&mut spark_full);
            let mut cpu_spark = [0.0f32; 16];
            let start = vals.len().saturating_sub(16);
            let slice = &vals[start..];
            let offset = 16 - slice.len();
            cpu_spark[offset..].copy_from_slice(slice);

            let tray_style = self.pill_shared.borrow().settings.tray_icon_style;
            update_tray_icon_metrics(
                hwnd,
                cpu,
                mem_pct,
                to_win32_tray_style(tray_style),
                &cpu_spark,
                self.state.leak_detector.active_process_count(),
            );
            if let Some(tx) = &self.maintenance {
                tx.send(Maintenance::Snapshot(snap.clone(), self.rules.clone()));
            }
            let (auto_thresh, auto_interval, mem_targets) = {
                let st = self.pill_shared.borrow();
                (
                    st.settings.auto_clean_mem_threshold,
                    st.settings.auto_clean_interval_mins,
                    st.settings.mem_clean_targets,
                )
            };
            if let Some(thresh) = auto_thresh
                && mem_pct >= f32::from(thresh)
                && self
                    .last_auto_clean
                    .is_none_or(|t| t.elapsed().as_secs() >= 300)
            {
                self.last_auto_clean = Some(std::time::Instant::now());
                self.run_memory_clean_targets_with_trigger(
                    MemoryCleanMode::Gentle,
                    MemoryCleanTargets::gentle(),
                    "阈值",
                );
            }
            if let Some(mins) = auto_interval {
                let due = self
                    .last_interval_clean
                    .is_none_or(|t| t.elapsed().as_secs() >= u64::from(mins) * 60);
                if due {
                    self.last_interval_clean = Some(std::time::Instant::now());
                    self.run_memory_clean_targets_with_trigger(
                        MemoryCleanMode::Gentle,
                        mem_targets,
                        "定时",
                    );
                }
            }
            if let Some(ui) = &mut self.ui
                && matches!(
                    ui.active_tab,
                    ActiveTab::MemoryCleaner | ActiveTab::Performance
                )
            {
                refresh_memory_overview(ui, &self.state);
            }
            {
                let mut st = self.pill_shared.borrow_mut();
                st.cpu_pct = cpu;
                st.mem_pct = mem_pct;
                st.mem_used_bytes = snap.summary.memory_used_bytes;
                st.rx_bps = snap.summary.net_rx_bytes_per_sec;
                st.tx_bps = snap.summary.net_tx_bytes_per_sec;
                st.cpu_spark = cpu_spark;
                st.gpu_pct = if snap.summary.telemetry_pending || snap.summary.gpu_name.is_empty() {
                    None
                } else {
                    Some(snap.summary.gpu_utilization_percent)
                };
                st.npu_pct = snap.summary.npus.first().map(|n| n.utilization_percent);
                st.temp_celsius = snap.summary.gpus.first().and_then(|g| g.temp_celsius);
                st.disk_pct =
                    if snap.summary.telemetry_pending || !snap.summary.disk_active_available {
                        None
                    } else {
                        Some(snap.summary.disk_active_percent)
                    };
                if let Some(ui) = &self.ui {
                    st.theme = ui.theme;
                }
            }
            let (pill_enabled, taskbar_enabled, taskbar_side, pill_hwnd, taskbar_hwnd) = {
                let st = self.pill_shared.borrow();
                (
                    st.settings.floating_pill_enabled,
                    st.settings.taskbar_display_enabled,
                    st.settings.taskbar_display_side,
                    st.pill_hwnd,
                    st.taskbar_hwnd,
                )
            };
            if let Some(ui) = &mut self.ui {
                ui.floating_pill_enabled = pill_enabled;
                ui.taskbar_display_enabled = taskbar_enabled;
                ui.taskbar_display_side = match taskbar_side {
                    TaskbarDockSide::Left => 0,
                    TaskbarDockSide::Center => 1,
                    TaskbarDockSide::Right => 2,
                };
            }
            if (pill_enabled && pill_hwnd.is_some()) || (taskbar_enabled && taskbar_hwnd.is_some())
            {
                sync_pills_layout(&self.pill_shared);
            }
            if self.state.mode == ViewMode::Pro {
                self.refresh_selected_detail();
            }
        }
        if let Some(res) = self.wait_worker.as_ref().and_then(QueryWorker::take)
            && let Some(ui) = &mut self.ui
        {
            dirty = true;
            match res {
                Ok(report)
                    if self.state.selected_process.is_some_and(|(pid, created)| {
                        velt_core::ProcessKey::new(pid, created) == report.key
                    }) && self.state.contains_process_instance(report.key) =>
                {
                    ui.wait_chain_modal = Some(report)
                }
                Ok(_) => ui.show_toast("目标进程已变化，请重新选择"),
                Err(e) => ui.show_toast(actions::fmt_err("等待链分析失败", &e)),
            }
        }
        let (fs_throttle, fs_silence, base_interval_ms, fs_active) = {
            let st = self.pill_shared.borrow();
            let peer = st.pill_hwnd.unwrap_or(hwnd);
            let fs = (st.settings.fullscreen_throttle_sampling
                || st.settings.fullscreen_silence_alerts)
                && is_foreground_fullscreen(hwnd, peer);
            (
                st.settings.fullscreen_throttle_sampling,
                st.settings.fullscreen_silence_alerts,
                st.settings.sample_interval_ms,
                fs,
            )
        };
        if fs_throttle && fs_active && !self.fullscreen_throttled {
            self.fullscreen_throttled = true;
            self.restart_collector(base_interval_ms.max(2000));
        } else if self.fullscreen_throttled && (!fs_throttle || !fs_active) {
            self.fullscreen_throttled = false;
            self.restart_collector(base_interval_ms);
        }
        if let Some(ui) = &mut self.ui {
            ui.sync_anomaly_notifications(&self.state.leak_detector);
        }
        while let Some(event) = self.state.leak_detector.pop_event() {
            if let Some(ui) = &mut self.ui {
                if event.transition == velt_state::AnomalyTransition::Activated
                    && !(fs_silence && fs_active)
                    && self
                        .state
                        .leak_detector
                        .alerts_for(event.anomaly.key)
                        .any(|a| {
                            a.kind == event.anomaly.kind
                                && a.since_ms == event.anomaly.since_ms
                                && !a.muted
                        })
                {
                    ui.queue_anomaly_alert(event);
                } else if !self
                    .state
                    .leak_detector
                    .alerts_for(event.anomaly.key)
                    .any(|a| !a.muted)
                {
                    ui.dismiss_anomaly_notifications(event.anomaly.key);
                }
            }
            dirty = true;
        }
        // SAFETY: visibility queries only inspect the live main window.
        if dirty && unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() } {
            self.ensure_animating(hwnd);
            invalidate(hwnd);
        }
    }

    fn on_hidden_to_tray(&mut self) {
        self.animating = false;
        self.caret_timer_on = false;
        if let Some(hwnd) = self.hwnd {
            set_animation_timer(hwnd, false);
            set_caret_timer(hwnd, false);
        }
        if let Some(tx) = &self.maintenance {
            tx.send(Maintenance::History(None));
        }
        if self.pill_shared.borrow().settings.trim_on_tray_hide {
            if let Some(ui) = &mut self.ui {
                ui.trim_for_tray_hide();
            }
            std::thread::spawn(Box::new(|| {
                let _ = trim_current_working_set();
            }) as Box<dyn FnOnce() + Send>);
        } else if let Some(ui) = &mut self.ui {
            ui.clear_history();
        }
    }

    fn on_shown_from_tray(&mut self, hwnd: HWND) {
        self.sync_history_subscription();
        if let Some(pending_tag) = self.pending_update_popup_tag.clone()
            && let Some(ui) = &mut self.ui
            && matches!(
                &ui.update_status,
                UpdateStatus::Available {
                    latest_tag,
                    skipped: false,
                    ..
                } if latest_tag == &pending_tag
            )
        {
            ui.update_popup_visible = true;
            self.shown_update_popup_tag = Some(pending_tag);
            self.pending_update_popup_tag = None;
            if !hwnd.0.is_null() {
                self.ensure_animating(hwnd);
                invalidate(hwnd);
            }
        }
    }

    fn on_update_check_requested(&mut self, hwnd: HWND) {
        if self.pill_shared.borrow().settings.effective_update_policy() != UpdatePolicy::Manual {
            self.spawn_update_check(hwnd.0 as isize, 0, UpdateCheckReason::Startup);
        }
    }

    fn on_close_requested(&mut self, hwnd: HWND) -> bool {
        let behavior = self.pill_shared.borrow().settings.close_behavior;
        match behavior {
            CloseBehavior::Exit => true,
            CloseBehavior::MinimizeToTray => {
                hide_to_tray(hwnd);
                false
            }
            CloseBehavior::Ask => {
                if let Some(ui) = &mut self.ui {
                    restore_and_focus_window(hwnd);
                    ui.open_close_modal();
                    self.ensure_animating(hwnd);
                    invalidate(hwnd);
                    false
                } else {
                    true
                }
            }
        }
    }

    fn is_drag_region(&self, x: f32, y: f32) -> bool {
        self.ui.as_ref().is_some_and(|u| u.is_drag_region(x, y))
    }

    fn cursor_at(&self, x: f32, y: f32) -> CursorKind {
        if self.window_spy_active {
            return CursorKind::Cross;
        }
        let Some(ui) = &self.ui else {
            return CursorKind::Arrow;
        };
        if ui.is_resize_hover(x, y) {
            CursorKind::SizeWE
        } else if ui.is_text_input_at(x, y) {
            CursorKind::IBeam
        } else if ui.hit_test(x, y) != UiAction::None {
            CursorKind::Hand
        } else {
            CursorKind::Arrow
        }
    }

    fn on_icon_ready(&mut self, hwnd: HWND) {
        let ready: Vec<(String, Option<IconPixels>)> = self
            .icon_ready
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default();
        if ready.is_empty() {
            return;
        }
        if let Some(ui) = &mut self.ui {
            for (path, pixels) in ready {
                self.icon_queued.remove(&path.to_ascii_lowercase());
                ui.accept_icon(&path, pixels);
            }
        }
        invalidate(hwnd);
    }

    fn ime_position(&self) -> Option<(f32, f32)> {
        self.ui.as_ref().and_then(|u| u.ime_position())
    }

    fn tray_menu_state(&self) -> TrayMenuState {
        let st = self.pill_shared.borrow();
        TrayMenuState {
            pill_enabled: st.settings.floating_pill_enabled,
            always_on_top: st.settings.always_on_top,
            is_elevated: self.ui.as_ref().is_some_and(|u| u.is_elevated),
        }
    }

    #[inline(never)]
    fn on_tray_right_click(&mut self, hwnd: HWND) {
        let (theme, cpu, mem, pill_enabled, taskbar_enabled, always_on_top) = {
            let st = self.pill_shared.borrow();
            (
                st.theme,
                st.cpu_pct,
                st.mem_pct,
                st.settings.floating_pill_enabled,
                st.settings.taskbar_display_enabled,
                st.settings.always_on_top,
            )
        };
        let top_procs: Vec<(u32, String, f32)> = self
            .state
            .latest
            .as_ref()
            .map(|snap| {
                let mut list: Vec<(u32, String, f32)> = snap
                    .processes
                    .iter()
                    .filter(|p| p.pid != 0)
                    .map(|p| {
                        let raw = p.name.as_str();
                        let name = if raw.chars().count() > 14 {
                            let short: String = raw.chars().take(13).collect();
                            format!("{short}…")
                        } else {
                            raw.to_owned()
                        };
                        (p.pid, name, p.cpu_percent)
                    })
                    .collect();
                list.sort_unstable_by(|a, b| b.2.total_cmp(&a.2));
                list.truncate(3);
                list
            })
            .unwrap_or_default();

        let mut entries = vec![PopupMenuEntry::Header(format!(
            "Velt · CPU {cpu:.0}% · MEM {mem:.0}%",
            cpu = Fixed::new(cpu),
            mem = Fixed::new(mem)
        ))];
        for (idx, (_, name, proc_cpu)) in top_procs.iter().enumerate() {
            entries.push(PopupMenuEntry::Action {
                id: 101 + idx,
                label: format!("{name}  {proc_cpu:.1}%", proc_cpu = Fixed::new(*proc_cpu)),
                checked: false,
                danger: false,
            });
        }
        if !top_procs.is_empty() {
            entries.push(PopupMenuEntry::Separator);
        }
        entries.extend([
            PopupMenuEntry::Action {
                id: 1,
                label: "打开 / 隐藏 Velt".to_owned(),
                checked: false,
                danger: false,
            },
            PopupMenuEntry::Action {
                id: 2,
                label: "桌面悬浮窗".to_owned(),
                checked: pill_enabled,
                danger: false,
            },
            PopupMenuEntry::Action {
                id: 9,
                label: "任务栏显示".to_owned(),
                checked: taskbar_enabled,
                danger: false,
            },
            PopupMenuEntry::Separator,
            PopupMenuEntry::Action {
                id: 3,
                label: "温和清理内存".to_owned(),
                checked: false,
                danger: false,
            },
            PopupMenuEntry::Action {
                id: 4,
                label: "深度清理内存".to_owned(),
                checked: false,
                danger: false,
            },
            PopupMenuEntry::Action {
                id: 5,
                label: "刷新 DNS 缓存".to_owned(),
                checked: false,
                danger: false,
            },
            PopupMenuEntry::Separator,
            PopupMenuEntry::Action {
                id: 6,
                label: "切换深/浅色主题".to_owned(),
                checked: false,
                danger: false,
            },
            PopupMenuEntry::Action {
                id: 7,
                label: "主窗口始终置顶".to_owned(),
                checked: always_on_top,
                danger: false,
            },
            PopupMenuEntry::Separator,
            PopupMenuEntry::Action {
                id: 8,
                label: "退出 Velt".to_owned(),
                checked: false,
                danger: true,
            },
        ]);
        let Ok(view) = PopupMenuView::new(self.dpi, theme, entries, RenderPreference::Auto) else {
            return;
        };
        let lh = view.layout.height;
        let handler = AppPopupMenuHandler { view };
        let Some(cmd) = show_popup_menu(hwnd, POPUP_MENU_WIDTH, lh, true, handler) else {
            return;
        };
        match cmd {
            101..=103 => {
                if let Some((pid, _, _)) = top_procs.get(cmd - 101) {
                    let pid = *pid;
                    restore_and_focus_window(hwnd);
                    self.state.reveal_process(pid);
                    if let Some(ui) = &mut self.ui {
                        ui.set_active_tab(ActiveTab::Processes);
                        ui.scroll_to_pid(&self.state, pid);
                    }
                    self.refresh_selected_detail();
                    invalidate(hwnd);
                }
            }
            1 => toggle_main_window_visibility(hwnd),
            2 => self.on_tray_menu_cmd(hwnd, TrayMenuCmd::ToggleFloatingPill),
            9 => self.on_tray_menu_cmd(hwnd, TrayMenuCmd::ToggleTaskbarDisplay),
            3 => self.on_tray_menu_cmd(hwnd, TrayMenuCmd::CleanMemoryGentle),
            4 => self.on_tray_menu_cmd(hwnd, TrayMenuCmd::CleanMemoryDeep),
            5 => self.on_tray_menu_cmd(hwnd, TrayMenuCmd::FlushDns),
            6 => self.on_tray_menu_cmd(hwnd, TrayMenuCmd::ToggleTheme),
            7 => self.on_tray_menu_cmd(hwnd, TrayMenuCmd::ToggleAlwaysOnTop),
            8 => force_close_window(hwnd),
            _ => {}
        }
    }

    fn on_tray_menu_cmd(&mut self, hwnd: HWND, cmd: TrayMenuCmd) {
        match cmd {
            TrayMenuCmd::ToggleFloatingPill => {
                let next = !self.pill_shared.borrow().settings.floating_pill_enabled;
                self.set_floating_pill_enabled(next);
            }
            TrayMenuCmd::ToggleTaskbarDisplay => {
                let next = !self.pill_shared.borrow().settings.taskbar_display_enabled;
                self.set_taskbar_display_enabled(next);
            }
            TrayMenuCmd::CleanMemoryGentle => {
                self.run_memory_clean_with_trigger(MemoryCleanMode::Gentle, "托盘");
            }
            TrayMenuCmd::CleanMemoryDeep => {
                self.run_memory_clean_with_trigger(MemoryCleanMode::Deep, "托盘");
            }
            TrayMenuCmd::FlushDns => self.run_flush_dns(),
            TrayMenuCmd::ToggleTheme => {
                {
                    let mut st = self.pill_shared.borrow_mut();
                    let next_dark = st.theme.mode != ThemeMode::Dark;
                    st.settings.theme_follow_system = false;
                    st.settings.theme_dark = next_dark;
                    st.save_settings();
                }
                self.sync_theme(hwnd);
            }
            TrayMenuCmd::ToggleAlwaysOnTop => {
                let next = {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.always_on_top = !st.settings.always_on_top;
                    st.save_settings();
                    st.settings.always_on_top
                };
                set_window_topmost(hwnd, next);
                if let Some(ui) = &mut self.ui {
                    ui.always_on_top = next;
                }
                invalidate(hwnd);
            }
            TrayMenuCmd::RestartElevated => {
                if !self.request_elevated_takeover(Some(hwnd))
                    && let Some(ui) = &mut self.ui
                {
                    ui.show_toast("已取消或未能发起 UAC 提权");
                    invalidate(hwnd);
                }
            }
            TrayMenuCmd::ToggleMainWindow | TrayMenuCmd::Exit => {}
        }
    }
}

fn resolve_process_path(pid: u32, cached_path: String) -> String {
    if cached_path.is_empty() {
        inspect_process(pid)
            .map(|detail| detail.exe_path)
            .unwrap_or_default()
    } else {
        cached_path
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct LaunchArgs {
    recover_taskmgr: bool,
    ifeo_taskmgr: bool,
    no_elevate: bool,
    start_minimized: bool,
    takeover_pid: Option<u32>,
    bounds: Option<WindowBounds>,
    tab: Option<u8>,
}

fn parse_bounds(spec: &str) -> Option<WindowBounds> {
    let mut parts = spec.split(',');
    let x = parts.next()?.trim().parse::<i32>().ok()?;
    let y = parts.next()?.trim().parse::<i32>().ok()?;
    let w = parts.next()?.trim().parse::<i32>().ok()?;
    let h = parts.next()?.trim().parse::<i32>().ok()?;
    let maximized = match parts.next()?.trim() {
        "1" => true,
        "0" => false,
        _ => return None,
    };
    if parts.next().is_some() || w <= 0 || h <= 0 {
        return None;
    }
    Some(WindowBounds {
        x,
        y,
        w,
        h,
        maximized,
    })
}

fn parse_launch_args<I: IntoIterator<Item = String>>(args: I) -> LaunchArgs {
    let mut out = LaunchArgs::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg.eq_ignore_ascii_case("--recover-taskmgr") {
            out.recover_taskmgr = true;
        } else if arg.eq_ignore_ascii_case("--ifeo-taskmgr") {
            out.ifeo_taskmgr = true;
        } else if arg.eq_ignore_ascii_case("--no-elevate") {
            out.no_elevate = true;
        } else if arg.eq_ignore_ascii_case("--minimized") {
            out.start_minimized = true;
        } else if arg.eq_ignore_ascii_case("--takeover-pid") {
            if let Some(val) = iter.next() {
                out.takeover_pid = val.trim().parse::<u32>().ok().filter(|&p| p > 0);
            }
        } else if arg.eq_ignore_ascii_case("--bounds") {
            if let Some(val) = iter.next() {
                out.bounds = parse_bounds(&val);
            }
        } else if arg.eq_ignore_ascii_case("--tab")
            && let Some(val) = iter.next()
        {
            out.tab = val.trim().parse::<u8>().ok().filter(|&t| t <= 8);
        }
    }
    out
}

fn format_relaunch_args(launch: &LaunchArgs) -> String {
    let mut parts = Vec::new();
    if launch.ifeo_taskmgr {
        parts.push("--ifeo-taskmgr".to_owned());
    }
    if launch.start_minimized {
        parts.push("--minimized".to_owned());
    }
    if let Some(b) = launch.bounds {
        parts.push(format!(
            "--bounds {},{},{},{},{}",
            b.x,
            b.y,
            b.w,
            b.h,
            u8::from(b.maximized)
        ));
    }
    if let Some(tab) = launch.tab {
        parts.push(actions::fmt_u64("--tab ", tab.min(8) as u64, ""));
    }
    parts.join(" ")
}

fn format_takeover_args(
    old_pid: u32,
    bounds: Option<WindowBounds>,
    tab: u8,
    minimized: bool,
) -> String {
    let mut args = actions::fmt_u64("--takeover-pid ", old_pid as u64, "");
    if let Some(b) = bounds {
        let max_flag = u8::from(b.maximized);
        args.push_str(&format!(
            " --bounds {},{},{},{},{}",
            b.x, b.y, b.w, b.h, max_flag
        ));
    }
    args.push_str(&actions::fmt_u64(" --tab ", tab.min(8) as u64, ""));
    if minimized {
        args.push_str(" --minimized");
    }
    args
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == "--apply-update") {
        if let (Some(path), Some(pid)) = (args.next(), args.next())
            && let Some(pid) = pid.to_str().and_then(|pid| pid.parse::<u32>().ok())
            && let Err(error) = velt_core::run_update_helper(std::path::Path::new(&path), pid)
        {
            show_message_box("更新未完成", &error, true);
        }
        return;
    }
    init_dpi_awareness();
    let launch = parse_launch_args(std::env::args().skip(1));
    if launch.recover_taskmgr {
        match remove_taskmgr_replacement() {
            Ok(IfeoRemoveOutcome::Removed) => {
                show_message_box("Velt 安全恢复", "已恢复 Windows 默认任务管理器。", false);
            }
            Ok(IfeoRemoveOutcome::Missing) => {
                show_message_box(
                    "Velt 安全恢复",
                    "当前未检测到任务管理器替换项，无需恢复。",
                    false,
                );
            }
            Ok(IfeoRemoveOutcome::Foreign) => {
                show_message_box(
                    "Velt 安全恢复",
                    "当前任务管理器由其他位置或外部程序接管，未作更改，请从原程序关闭。",
                    true,
                );
            }
            Err(e) => {
                show_message_box(
                    "Velt 安全恢复失败",
                    &format!("恢复失败，请以管理员身份运行 velt.exe --recover-taskmgr：{e}"),
                    true,
                );
            }
        }
        return;
    }

    let mut start_minimized = launch.start_minimized && !launch.ifeo_taskmgr;
    if !start_minimized
        && !launch.ifeo_taskmgr
        && launch.no_elevate
        && launch.takeover_pid.is_none()
        && is_elevated()
        && let Ok(exe) = std::env::current_exe()
        && velt_core::autostart_task::query(&exe)
            == Ok(velt_core::autostart_task::TaskStatus::Enabled)
    {
        start_minimized = true;
        let _ = velt_core::autostart_task::repair_security(&exe);
    }

    let mut instance_guard = if launch.takeover_pid.is_none() {
        let Some(guard) = try_acquire_single_instance() else {
            if !start_minimized {
                let _ = activate_existing_instance();
            }
            let _ = trigger_existing_instance_update_check();
            return;
        };
        Some(guard)
    } else {
        None
    };

    if launch.takeover_pid.is_none() && !launch.no_elevate && !is_elevated() {
        drop(instance_guard.take());
        let relaunch_args = format_relaunch_args(&launch);
        let relaunched = if relaunch_args.is_empty() {
            relaunch_elevated()
        } else {
            relaunch_elevated_with_args(&relaunch_args)
        };
        if relaunched {
            return;
        }
        instance_guard = try_acquire_single_instance();
        if instance_guard.is_none() {
            if !start_minimized {
                let _ = activate_existing_instance();
            }
            let _ = trigger_existing_instance_update_check();
            return;
        }
    }

    sync_taskmgr_replacement_if_needed();
    sync_run_at_startup_if_needed();

    let mut config = WindowConfig {
        start_minimized,
        ..WindowConfig::default()
    };
    if let Some(b) = launch.bounds {
        config.x = Some(b.x);
        config.y = Some(b.y);
        config.width = b.w.max(config.min_width);
        config.height = b.h.max(config.min_height);
        config.maximized = b.maximized;
    }

    let mut app = VeltApp::new(launch.takeover_pid, launch.tab, instance_guard);
    app.start_minimized = start_minimized;
    if run_window(config, app).is_err() && is_taskmgr_replaced() {
        let _ = set_taskmgr_replacement(false);
        let _ = launch_native_taskmgr();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_dock_plan_hides_both_pills_without_moving_and_recovers_when_ready()
    -> Result<(), Box<dyn std::error::Error>> {
        use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsWindowVisible};

        let mut app = VeltApp::new_with_data_dir(None, None, None, None);
        let shared = app.pill_shared.clone();
        let create = |role| {
            create_pill_window(
                160,
                38,
                Some((100, 100)),
                100,
                AppPillHandler {
                    shared: shared.clone(),
                    view: None,
                    last_dims: (160, 38, 19),
                    role,
                },
            )
        };
        let ph = create(PillRole::Floating)?;
        let sh = create(PillRole::Taskbar)?;
        let rect = |hwnd| -> windows::core::Result<windows::Win32::Foundation::RECT> {
            let mut rect = windows::Win32::Foundation::RECT::default();
            // SAFETY: both test-owned pill windows remain live until the final cleanup.
            unsafe {
                GetWindowRect(hwnd, &mut rect)?;
            }
            Ok(rect)
        };
        // SAFETY: visibility is queried only for the test's live windows.
        let visible = |hwnd| unsafe { IsWindowVisible(hwnd).as_bool() };
        {
            let mut st = shared.borrow_mut();
            st.pill_hwnd = Some(ph);
            st.taskbar_hwnd = Some(sh);
            st.settings.floating_pill_enabled = true;
            st.settings.taskbar_display_enabled = true;
            st.settings.floating_pill_pos = Some((100, 100));
        }
        sync_floating_pill_layout(&shared);
        assert!(visible(ph));
        for side in [TaskbarDockSide::Left, TaskbarDockSide::Right] {
            shared.borrow_mut().settings.taskbar_display_side = side;
            let single = Some(TaskbarDockLayout::Single {
                rect: (200, 100, 180, 36),
            });
            sync_taskbar_rect(&shared, single, false);
            assert!(visible(ph) && visible(sh));
            assert_eq!(rect(sh)?.left, 200);
            let before_tb = rect(sh)?;

            sync_taskbar_rect(&shared, None, false);
            assert!(visible(ph) && !visible(sh));
            assert_eq!(rect(sh)?, before_tb);
            assert_eq!(app.ensure_pill_created(), Some(ph));
            assert_eq!(app.ensure_taskbar_created(), Some(sh));

            sync_taskbar_rect(&shared, single, true);
            assert!(visible(ph) && !visible(sh));
            let st = shared.borrow();
            assert_eq!(st.settings.taskbar_display_side, side);
            assert_eq!(st.settings.floating_pill_pos, Some((100, 100)));
            assert!(st.settings.floating_pill_enabled && st.settings.taskbar_display_enabled);
        }
        shared.borrow_mut().settings.floating_pill_enabled = false;
        sync_floating_pill_layout(&shared);
        sync_taskbar_rect(
            &shared,
            Some(TaskbarDockLayout::Single {
                rect: (240, 100, 180, 36),
            }),
            false,
        );
        assert!(!visible(ph) && visible(sh));
        velt_win32::destroy_pill_window(ph);
        velt_win32::destroy_pill_window(sh);
        Ok(())
    }

    #[test]
    fn takeover_timeout_never_loads_watch_data_or_starts_workers() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("velt-takeover-{}", std::process::id()));
        let mut previous = velt_state::ProcessWatchStore::new();
        previous.toggle_watch("", "before.exe", None, 1000).unwrap();
        previous.save_to_path(&dir.join("process_watch.bin"))?;
        let mut app = VeltApp::new_with_data_dir(Some(42), None, None, Some(&dir));
        assert!(app.state.process_watch.programs.is_empty());
        assert!(!app.prepare_instance(|pid| {
            assert_eq!(pid, 42);
            previous
                .toggle_watch("", "last-save.exe", None, 1001)
                .unwrap();
            previous
                .save_to_path(&dir.join("process_watch.bin"))
                .unwrap();
            None
        }));
        assert!(app.state.process_watch.programs.is_empty());
        assert!(app.rules.is_empty());
        app.start_workers(0);
        assert!(app.watch_writer.is_none());
        assert!(app.maintenance_thread.is_none());
        drop(app);
        assert_eq!(
            velt_state::ProcessWatchStore::load_from_path(&dir.join("process_watch.bin"))
                .programs
                .len(),
            2
        );
        std::fs::remove_dir_all(dir)
    }

    #[test]
    fn settings_load_error_blocks_overwrite_and_cached_data_dir_persists() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("velt-settings-guard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("settings.json");
        std::fs::write(&path, "{ corrupt")?;

        let app = VeltApp::new_with_data_dir(None, None, None, Some(&dir));
        {
            let mut st = app.pill_shared.borrow_mut();
            assert!(st.settings_load_failed);
            st.settings.accent_color = 3;
            st.save_settings();
        }
        assert_eq!(std::fs::read_to_string(&path)?, "{ corrupt");

        let updated = VeltSettings {
            theme_dark: true,
            accent_color: 6,
            custom_accent_hex: Some(0x10B981),
            ..VeltSettings::default()
        };
        velt_core::save_settings_to(&path, &updated).unwrap();
        let outcome = velt_core::load_settings_checked_from(&path);
        {
            let mut st = app.pill_shared.borrow_mut();
            st.apply_loaded_settings(outcome);
            assert!(!st.settings_load_failed);
            assert_eq!(st.settings.accent_color, 6);
            assert_eq!(st.settings.custom_accent_hex, Some(0x10B981));
            st.settings.row_density = 2;
            st.save_settings();
        }
        let reloaded = velt_core::load_settings_from(&path);
        assert_eq!(reloaded.row_density, 2);
        assert_eq!(reloaded.custom_accent_hex, Some(0x10B981));
        std::fs::remove_dir_all(dir)
    }

    #[test]
    fn memory_overview_freezes_with_sampling_and_list_pause()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut ui = VeltUi::new(96)?;
        let mut state = AppState::new();
        let frozen = velt_core::MemoryOverview {
            phys_total_bytes: 123,
            ..Default::default()
        };
        ui.memory_overview = frozen;
        state.paused = true;
        refresh_memory_overview(&mut ui, &state);
        assert_eq!(ui.memory_overview, frozen);
        state.paused = false;
        state.ctrl_frozen = true;
        refresh_memory_overview(&mut ui, &state);
        assert_eq!(ui.memory_overview, frozen);
        state.ctrl_frozen = false;
        refresh_memory_overview(&mut ui, &state);
        assert!(ui.memory_overview.phys_total_bytes > 123);
        Ok(())
    }

    #[test]
    fn app_drop_flushes_watch_changes_inside_the_throttle_window() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("velt-watch-drop-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("process_watch.bin");
        let mut app = VeltApp::new_with_data_dir(None, None, None, Some(&dir));
        app.state.process_watch = velt_state::ProcessWatchStore::new();
        app.state
            .process_watch
            .toggle_watch("", "test.exe", None, 1000)
            .unwrap();
        app.watch_writer = Some(velt_state::ProcessWatchWriter::new(path.clone())?);
        app.save_process_watch();
        assert!(!app.state.process_watch.dirty);
        app.state.process_watch.stop_watch_by_key("name:test.exe");
        assert!(
            app.last_watch_save
                .is_some_and(|t| t.elapsed().as_secs() < 30)
        );
        drop(app);
        let saved = velt_state::ProcessWatchStore::load_from_path(&path);
        assert_eq!(saved.programs.len(), 1);
        assert!(!saved.programs[0].watching);
        std::fs::remove_dir_all(dir)
    }

    #[test]
    fn losing_focus_closes_context_menu_and_releases_ctrl_freeze()
    -> Result<(), Box<dyn std::error::Error>> {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
        // SAFETY: STATIC is built in; this test owns the hidden window through all callbacks.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                windows::core::w!("Velt focus test"),
                WS_POPUP,
                0,
                0,
                1000,
                480,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let mut app = VeltApp::new_with_data_dir(None, None, None, None);
            let mut ui = VeltUi::new(96)?;
            ui.set_render_preference(RenderPreference::Software);
            ui.resize(1000, 480, 96);
            ui.set_active_tab(ActiveTab::Processes);
            ui.paint(hwnd, &app.state);
            assert!((40..200).any(|y| ui.open_context_menu_at(400.0, y as f32)));
            app.ui = Some(ui);
            app.state.set_ctrl_frozen(true);
            app.on_focus_changed(hwnd, false);
            let ui = app.ui.as_ref().unwrap();
            assert!(!ui.window_focused);
            assert!(!ui.is_context_menu_open());
            assert!(!app.state.ctrl_frozen);
            Ok(())
        })();
        // SAFETY: the app and painter have been dropped; the test still owns hwnd.
        unsafe {
            DestroyWindow(hwnd)?;
        }
        result
    }

    #[test]
    fn history_sampling_uses_elapsed_time_not_wall_clock() {
        let start = std::time::Instant::now();
        let mut last = None;
        assert!(history_sample_due(&mut last, start));
        assert!(!history_sample_due(
            &mut last,
            start + Duration::from_secs(59)
        ));
        assert!(history_sample_due(
            &mut last,
            start + Duration::from_secs(60)
        ));
        assert!(history_sample_due(
            &mut last,
            start + Duration::from_secs(120)
        ));
    }

    #[test]
    fn launch_args_parse_takeover_bounds_and_tab() {
        let parsed = parse_launch_args([
            "--takeover-pid".to_string(),
            "4242".to_string(),
            "--bounds".to_string(),
            "120,80,1280,820,0".to_string(),
            "--tab".to_string(),
            "4".to_string(),
        ]);
        assert_eq!(
            parsed,
            LaunchArgs {
                recover_taskmgr: false,
                ifeo_taskmgr: false,
                no_elevate: false,
                start_minimized: false,
                takeover_pid: Some(4242),
                bounds: Some(WindowBounds {
                    x: 120,
                    y: 80,
                    w: 1280,
                    h: 820,
                    maximized: false,
                }),
                tab: Some(4),
            }
        );

        let autostart = parse_launch_args(["--no-elevate".to_string(), "--minimized".to_string()]);
        assert_eq!(
            autostart,
            LaunchArgs {
                recover_taskmgr: false,
                ifeo_taskmgr: false,
                no_elevate: true,
                start_minimized: true,
                takeover_pid: None,
                bounds: None,
                tab: None,
            }
        );

        let ifeo = parse_launch_args([
            "--ifeo-taskmgr".to_string(),
            r"C:\Windows\system32\taskmgr.exe".to_string(),
        ]);
        assert!(ifeo.ifeo_taskmgr);
        assert!(!ifeo.start_minimized);
        assert_eq!(format_relaunch_args(&ifeo), "--ifeo-taskmgr");

        let max_multi_mon = parse_launch_args([
            "--bounds".to_string(),
            "-1920,0,1920,1080,1".to_string(),
            "--tab".to_string(),
            "7".to_string(),
        ]);
        assert_eq!(
            max_multi_mon.bounds,
            Some(WindowBounds {
                x: -1920,
                y: 0,
                w: 1920,
                h: 1080,
                maximized: true,
            })
        );
        assert_eq!(max_multi_mon.tab, Some(7));

        let invalid = parse_launch_args([
            "--takeover-pid".to_string(),
            "0".to_string(),
            "--bounds".to_string(),
            "10,20,0,500,2".to_string(),
            "--tab".to_string(),
            "99".to_string(),
        ]);
        assert_eq!(invalid, LaunchArgs::default());

        let formatted = format_takeover_args(
            4242,
            Some(WindowBounds {
                x: -100,
                y: 50,
                w: 1100,
                h: 700,
                maximized: true,
            }),
            5,
            false,
        );
        assert_eq!(
            formatted,
            "--takeover-pid 4242 --bounds -100,50,1100,700,1 --tab 5"
        );

        let formatted_minimized = format_takeover_args(4242, None, 0, true);
        assert_eq!(
            formatted_minimized,
            "--takeover-pid 4242 --tab 0 --minimized"
        );
        assert_eq!(format_relaunch_args(&LaunchArgs::default()), "");
        assert_eq!(format_relaunch_args(&autostart), "--minimized");
    }

    use std::time::{Duration, Instant};

    #[test]
    fn detail_refresh_keeps_visible_data_and_does_not_queue_behind_slow_queries()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut app = VeltApp::new_with_data_dir(None, None, None, None);
        let mut ui = VeltUi::new(96)?;
        ui.drawer_open = true;
        app.ui = Some(ui);
        app.state.mode = ViewMode::Pro;
        app.state.selected_process = Some((std::process::id(), 0));
        let detail = inspect_process(std::process::id())?;
        let (started, running) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let (notify, ready) = mpsc::channel();
        app.detail_worker = Some(QueryWorker::start(
            move |(pid, create_time, tab, page)| {
                let _ = started.send(());
                let _ = gate.recv();
                DetailData {
                    pid,
                    create_time,
                    tab,
                    page,
                    exited: false,
                    detail: Some(detail.clone()),
                    env: None,
                    threads: Vec::new(),
                    modules: Vec::new(),
                }
            },
            move || {
                let _ = notify.send(());
            },
        )?);
        app.refresh_selected_detail();
        running.recv_timeout(Duration::from_secs(2))?;
        app.refresh_selected_detail();
        app.refresh_selected_detail();
        release.send(())?;
        ready.recv_timeout(Duration::from_secs(2))?;
        app.on_snapshot_ready(HWND::default());
        assert!(!app.detail_in_flight);
        assert!(
            app.ui
                .as_ref()
                .is_some_and(|ui| ui.selected_detail.is_some())
        );
        app.refresh_selected_detail();
        running.recv_timeout(Duration::from_secs(2))?;
        assert!(app.detail_in_flight);
        assert!(
            app.ui
                .as_ref()
                .is_some_and(|ui| !ui.detail_loading && ui.selected_detail.is_some())
        );
        release.send(())?;
        ready.recv_timeout(Duration::from_secs(2))?;
        app.on_snapshot_ready(HWND::default());
        assert!(!app.detail_in_flight);
        Ok(())
    }

    #[test]
    fn app_drop_drains_queued_rules_and_joins_maintenance() {
        let mut app = VeltApp::new_with_data_dir(None, None, None, None);
        let tx = Arc::new(MaintenanceQueue::default());
        let rx = tx.clone();
        let (done, completed) = mpsc::channel();
        app.pill_shared.borrow_mut().maintenance = Some(tx.clone());
        app.maintenance = Some(tx.clone());
        app.maintenance_thread = Some(std::thread::spawn(Box::new(move || {
            let mut writes = 0;
            loop {
                match rx.recv() {
                    Maintenance::Rules(_) => writes += 1,
                    Maintenance::Shutdown => break,
                    _ => {}
                }
            }
            done.send(writes).unwrap();
        }) as Box<dyn FnOnce() + Send>));
        tx.send(Maintenance::Rules(Arc::from([])));
        drop(app);
        assert_eq!(completed.try_recv().unwrap(), 1);
    }

    #[test]
    fn collect_smart_drive_indices_queries_all_unique_disks_and_never_defaults_to_zero() {
        let mut state = AppState::new();
        assert!(collect_smart_drive_indices(&state).is_empty());

        let summary = velt_core::SystemSummary {
            disks: vec![
                velt_core::DiskSample {
                    instance: "1 D:".into(),
                    ..Default::default()
                },
                velt_core::DiskSample {
                    instance: "0 C:".into(),
                    ..Default::default()
                },
                velt_core::DiskSample {
                    instance: "0 E:".into(),
                    ..Default::default()
                },
                velt_core::DiskSample {
                    instance: "_Total".into(),
                    ..Default::default()
                },
                velt_core::DiskSample {
                    instance: "99999999999999999999 X:".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        state.latest = Some(Arc::new(velt_core::SystemSnapshot {
            timestamp_ms: 1,
            summary,
            processes: Vec::new(),
            ports: Vec::new(),
        }));
        assert_eq!(collect_smart_drive_indices(&state), vec![0, 1]);

        state.select_disk(Some("1 D:".into()));
        assert_eq!(collect_smart_drive_indices(&state), vec![1]);

        state.select_disk(Some("_Total".into()));
        assert!(collect_smart_drive_indices(&state).is_empty());
    }

    #[test]
    fn missing_smart_worker_clears_loading() -> windows::core::Result<()> {
        let mut app = VeltApp::new_with_data_dir(None, None, None, None);
        let mut ui = VeltUi::new(96)?;
        ui.disk_smart_loading = true;
        app.ui = Some(ui);
        app.request_disk_smart();
        assert!(app.ui.as_ref().is_some_and(|ui| !ui.disk_smart_loading));
        Ok(())
    }

    #[test]
    fn missing_cached_process_path_is_resolved() {
        assert!(!resolve_process_path(std::process::id(), String::new()).is_empty());
        assert_eq!(resolve_process_path(0, "cached.exe".into()), "cached.exe");
    }

    #[test]
    fn page_switches_return_while_enumeration_is_blocked() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut app = VeltApp::new_with_data_dir(None, None, None, None);
        app.ui = Some(VeltUi::new(96)?);
        let (started, running) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let (notify, ready) = mpsc::channel();
        app.tab_worker = Some(QueryWorker::start(
            move |(_, page)| {
                let _ = started.send(());
                let _ = gate.recv();
                (page, Ok(TabData::Services(Vec::new())))
            },
            move || {
                let _ = notify.send(());
            },
        )?);
        app.select_tab(ActiveTab::Services);
        running.recv_timeout(Duration::from_secs(2))?;
        let start = Instant::now();
        app.select_tab(ActiveTab::Startup);
        app.select_tab(ActiveTab::Users);
        app.select_tab(ActiveTab::Services);
        let elapsed = start.elapsed();
        release.send(())?;
        running.recv_timeout(Duration::from_secs(2))?;
        release.send(())?;
        ready.recv_timeout(Duration::from_secs(2))?;
        assert!(
            elapsed < Duration::from_millis(20),
            "UI waited for enumeration: {elapsed:?}"
        );
        let current_page = app.ui.as_ref().map(|ui| ui.page_generation);
        let completed_page = app
            .tab_worker
            .as_ref()
            .and_then(QueryWorker::take)
            .map(|(page, _)| page);
        assert_eq!(completed_page, current_page);
        eprintln!("3 page switches with blocked enumeration: {elapsed:?}");
        Ok(())
    }

    #[test]
    fn search_box_ctrl_a_select_all_delete_backspace_and_replace()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut app = VeltApp::new_with_data_dir(None, None, None, None);
        app.ui = Some(VeltUi::new(96)?);
        let hwnd = HWND::default();

        // Ctrl+F focuses search box
        app.on_key_down(hwnd, b'F' as u16, true);
        assert!(
            app.ui
                .as_ref()
                .is_some_and(|u| u.is_input_focused(FocusedInput::Search))
        );

        for ch in "chrome".chars() {
            app.on_char(hwnd, ch);
        }
        assert_eq!(app.state.search_query, "chrome");

        // Ctrl+A + Backspace clears all
        app.on_key_down(hwnd, b'A' as u16, true);
        assert!(app.ui.as_ref().is_some_and(|u| u.text_selected_all));
        app.on_char(hwnd, '\u{8}');
        assert_eq!(app.state.search_query, "");
        assert!(app.ui.as_ref().is_some_and(|u| !u.text_selected_all));

        // Ctrl+A + Delete clears all
        for ch in "edge".chars() {
            app.on_char(hwnd, ch);
        }
        app.on_key_down(hwnd, b'A' as u16, true);
        assert!(app.ui.as_ref().is_some_and(|u| u.text_selected_all));
        app.on_key_down(hwnd, 0x2E, false);
        assert_eq!(app.state.search_query, "");
        assert!(app.ui.as_ref().is_some_and(|u| !u.text_selected_all));

        // Ctrl+A + typing replaces all
        for ch in "firefox".chars() {
            app.on_char(hwnd, ch);
        }
        app.on_key_down(hwnd, b'A' as u16, true);
        app.on_char(hwnd, 'p');
        assert_eq!(app.state.search_query, "p");
        assert!(app.ui.as_ref().is_some_and(|u| !u.text_selected_all));

        // Arrow key cancels selection without deleting text
        app.on_key_down(hwnd, b'A' as u16, true);
        assert!(app.ui.as_ref().is_some_and(|u| u.text_selected_all));
        app.on_key_down(hwnd, 0x25, false);
        assert_eq!(app.state.search_query, "p");
        assert!(app.ui.as_ref().is_some_and(|u| !u.text_selected_all));
        Ok(())
    }

    #[test]
    fn search_box_caret_navigation_partial_selection_and_mouse_hit_test()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut app = VeltApp::new_with_data_dir(None, None, None, None);
        app.ui = Some(VeltUi::new(96)?);
        let hwnd = HWND::default();

        app.on_key_down(hwnd, b'F' as u16, true);
        for ch in "hello world".chars() {
            app.on_char(hwnd, ch);
        }
        assert_eq!(app.state.search_query, "hello world");
        assert_eq!(app.ui.as_ref().map(|u| u.search_caret), Some(11));

        // Home -> Right x2 -> insert 'X' at index 2
        app.on_key_down(hwnd, 0x24, false);
        assert_eq!(app.ui.as_ref().map(|u| u.search_caret), Some(0));
        app.on_key_down(hwnd, 0x27, false);
        app.on_key_down(hwnd, 0x27, false);
        app.on_char(hwnd, 'X');
        assert_eq!(app.state.search_query, "heXllo world");
        assert_eq!(app.ui.as_ref().map(|u| u.search_caret), Some(3));

        // Backspace removes 'X', Delete removes 'l'
        app.on_char(hwnd, '\u{8}');
        assert_eq!(app.state.search_query, "hello world");
        app.on_key_down(hwnd, 0x2E, false);
        assert_eq!(app.state.search_query, "helo world");

        // Programmatic partial selection replacement
        if let Some(ui) = &mut app.ui {
            ui.search_sel_anchor = Some(0);
            ui.search_caret = 4;
            assert_eq!(
                ui.search_selection_range(app.state.search_query.len()),
                Some((0, 4))
            );
        }
        app.on_char(hwnd, 'H');
        app.on_char(hwnd, 'i');
        assert_eq!(app.state.search_query, "Hi world");
        assert_eq!(app.ui.as_ref().map(|u| u.search_caret), Some(2));
        Ok(())
    }

    #[test]
    fn performance_compact_double_click_button_escape_and_navigation()
    -> Result<(), Box<dyn std::error::Error>> {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
        // SAFETY: STATIC is built in; this test owns the hidden window until the closure finishes.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                windows::core::w!("Velt compact regression"),
                WS_POPUP,
                0,
                0,
                1240,
                780,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let mut app = VeltApp::new_with_data_dir(None, None, None, None);
            let mut ui = VeltUi::new(96)?;
            ui.resize(1240, 780, 96);
            ui.set_active_tab(ActiveTab::Performance);
            ui.cpu_grid_mode = true;
            app.ui = Some(ui);
            app.ui.as_mut().unwrap().paint(hwnd, &app.state);
            assert_eq!(
                app.ui.as_ref().unwrap().double_click_at(600.0, 250.0),
                Some(DoubleClickAction::TogglePerfCompact)
            );
            app.on_mouse_down(hwnd, 600.0, 250.0);
            app.on_mouse_up(hwnd, 600.0, 250.0);
            assert!(!app.ui.as_ref().unwrap().perf_compact());
            app.on_mouse_double_click(hwnd, 600.0, 250.0);
            assert!(app.ui.as_ref().unwrap().perf_compact());
            app.ui.as_mut().unwrap().paint(hwnd, &app.state);
            app.on_mouse_double_click(hwnd, 600.0, 250.0);
            assert!(!app.ui.as_ref().unwrap().perf_compact());
            actions::dispatch(&mut app, hwnd, &UiAction::TogglePerfCompact);
            app.on_key_down(hwnd, 0x1B, false);
            assert!(!app.ui.as_ref().unwrap().perf_compact());
            assert!(app.ui.as_ref().unwrap().cpu_grid_mode);
            actions::dispatch(&mut app, hwnd, &UiAction::TogglePerfCompact);
            app.on_key_down(hwnd, b'F' as u16, true);
            assert!(!app.ui.as_ref().unwrap().perf_compact());
            assert!(
                app.ui
                    .as_ref()
                    .unwrap()
                    .is_input_focused(FocusedInput::Search)
            );
            actions::dispatch(&mut app, hwnd, &UiAction::TogglePerfCompact);
            app.ui.as_mut().unwrap().paint(hwnd, &app.state);
            app.on_mouse_down(hwnd, 1000.0, 20.0);
            assert!(!app.ui.as_ref().unwrap().perf_compact());
            actions::dispatch(&mut app, hwnd, &UiAction::TogglePerfCompact);
            actions::dispatch(
                &mut app,
                hwnd,
                &UiAction::JumpPerfMetric(velt_ui::PerfMetric::Memory),
            );
            assert!(!app.ui.as_ref().unwrap().perf_compact());
            actions::dispatch(&mut app, hwnd, &UiAction::TogglePerfCompact);
            app.select_tab(ActiveTab::Processes);
            assert!(!app.ui.as_ref().unwrap().perf_compact());
            Ok(())
        })();
        // SAFETY: rendering and event dispatch have finished using the owned window.
        unsafe {
            DestroyWindow(hwnd)?;
        }
        result
    }

    #[test]
    fn escape_layers_precede_the_configurable_window_close()
    -> Result<(), Box<dyn std::error::Error>> {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, MSG, PM_REMOVE, PeekMessageW, WM_CLOSE, WS_POPUP,
        };
        // SAFETY: STATIC is built in; only this test owns and destroys the hidden window.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                1240,
                780,
                None,
                None,
                None,
                None,
            )?
        };
        let pending_close = || {
            let mut msg = MSG::default();
            // SAFETY: Reads only WM_CLOSE messages for the test-owned window.
            unsafe { PeekMessageW(&mut msg, Some(hwnd), WM_CLOSE, WM_CLOSE, PM_REMOVE).as_bool() }
        };
        let mut app = VeltApp::new_with_data_dir(None, None, None, None);
        app.ui = Some(VeltUi::new(96)?);
        for enabled in [false, true] {
            app.pill_shared.borrow_mut().settings.esc_closes_window = enabled;
            for overlay in 0..7 {
                let ui = app.ui.as_mut().unwrap();
                ui.drawer_open = true;
                app.state.search_query = "node".into();
                match overlay {
                    0 => ui.run_modal_open = true,
                    1 => ui.restart_explorer_modal_open = true,
                    2 => ui.col_picker_open = true,
                    3 => ui.open_close_modal(),
                    4 => {
                        ui.palette_open = true;
                        ui.palette_input = "node".into();
                    }
                    5 => ui.open_delete_service_confirm("test".into()),
                    _ => ui.col_menu_open = true,
                }
                app.on_key_down(hwnd, 0x1B, false);
                let ui = app.ui.as_ref().unwrap();
                assert!(!ui.any_overlay_open() && !ui.col_menu_open);
                assert!(ui.drawer_open);
                assert_eq!(app.state.search_query, "node");
                assert!(!pending_close());
            }
            let ui = app.ui.as_mut().unwrap();
            ui.set_active_tab(ActiveTab::Performance);
            ui.set_perf_compact(true);
            ui.drawer_open = true;
            app.on_key_down(hwnd, 0x1B, false);
            assert!(!app.ui.as_ref().unwrap().drawer_open);
            assert!(app.ui.as_ref().unwrap().perf_compact());
            assert_eq!(app.state.search_query, "node");
            app.on_key_down(hwnd, 0x1B, false);
            assert!(!app.ui.as_ref().unwrap().perf_compact());
            assert_eq!(app.state.search_query, "node");
            app.ui
                .as_mut()
                .unwrap()
                .set_focused_input(FocusedInput::Search);
            app.on_key_down(hwnd, 0x1B, false);
            assert!(app.state.search_query.is_empty());
            assert!(app.ui.as_ref().unwrap().any_input_focused());
            app.on_key_down(hwnd, 0x1B, false);
            assert!(!app.ui.as_ref().unwrap().any_input_focused());
            assert!(!pending_close());
            app.on_key_down(hwnd, 0x1B, false);
            assert_eq!(pending_close(), enabled);
            actions::dispatch(&mut app, hwnd, &UiAction::WinClose);
            assert!(pending_close());
        }
        app.ui.as_mut().unwrap().drawer_open = true;
        actions::dispatch(&mut app, hwnd, &UiAction::RecordMemoryHotkey);
        assert!(app.on_shortcut_key(hwnd, 0x1B, 0));
        assert!(!app.ui.as_ref().unwrap().hotkey_recording);
        assert!(app.ui.as_ref().unwrap().drawer_open);
        assert!(!pending_close());
        app.ui.as_mut().unwrap().begin_hotkey_recording();
        app.on_focus_changed(hwnd, false);
        assert!(!app.ui.as_ref().unwrap().hotkey_recording);
        app.ui.as_mut().unwrap().drawer_open = false;
        for behavior in [
            CloseBehavior::Ask,
            CloseBehavior::MinimizeToTray,
            CloseBehavior::Exit,
        ] {
            app.pill_shared.borrow_mut().settings.close_behavior = behavior;
            assert_eq!(
                app.on_close_requested(hwnd),
                behavior == CloseBehavior::Exit
            );
            assert_eq!(
                app.ui.as_ref().unwrap().close_modal_open,
                behavior == CloseBehavior::Ask
            );
            app.ui.as_mut().unwrap().dismiss_close_modal();
        }
        set_animation_timer(hwnd, false);
        set_caret_timer(hwnd, false);
        // SAFETY: Event dispatch has finished using the owned window.
        unsafe {
            DestroyWindow(hwnd)?;
        }
        Ok(())
    }

    #[test]
    fn ctrl_backspace_esc_and_secondary_inputs_clear_cleanly()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut app = VeltApp::new_with_data_dir(None, None, None, None);
        app.ui = Some(VeltUi::new(96)?);
        let hwnd = HWND::default();

        // Ctrl+Backspace deletes by word/segment
        app.on_key_down(hwnd, b'F' as u16, true);
        for ch in "foo bar".chars() {
            app.on_char(hwnd, ch);
        }
        app.on_key_down(hwnd, 0x08, true);
        assert_eq!(app.state.search_query, "foo ");
        app.on_key_down(hwnd, 0x08, true);
        assert_eq!(app.state.search_query, "");

        // First Esc clears non-empty search while keeping focus; second Esc unfocuses
        for ch in "node".chars() {
            app.on_char(hwnd, ch);
        }
        app.on_key_down(hwnd, 0x1B, false);
        assert_eq!(app.state.search_query, "");
        assert!(
            app.ui
                .as_ref()
                .is_some_and(|u| u.is_input_focused(FocusedInput::Search))
        );
        app.on_key_down(hwnd, 0x1B, false);
        assert!(
            app.ui
                .as_ref()
                .is_some_and(|u| !u.is_input_focused(FocusedInput::Search))
        );

        // Hunter file input: Ctrl+Backspace on path + Ctrl+A + Delete
        if let Some(ui) = &mut app.ui {
            ui.set_focused_input(FocusedInput::HunterFile);
            ui.hunter_file_input = r"D:\logs\app.log".to_owned();
        }
        app.on_key_down(hwnd, 0x08, true);
        assert_eq!(
            app.ui.as_ref().map(|u| u.hunter_file_input.as_str()),
            Some(r"D:\logs\app.")
        );
        app.on_key_down(hwnd, b'A' as u16, true);
        app.on_key_down(hwnd, 0x2E, false);
        assert_eq!(
            app.ui.as_ref().map(|u| u.hunter_file_input.as_str()),
            Some("")
        );

        // Ctrl+K command palette: Ctrl+A + typing replaces all
        app.on_key_down(hwnd, b'K' as u16, true);
        assert!(app.ui.as_ref().is_some_and(|u| u.palette_open));
        for ch in "kill :8080".chars() {
            app.on_char(hwnd, ch);
        }
        app.on_key_down(hwnd, b'A' as u16, true);
        app.on_char(hwnd, 'e');
        assert_eq!(app.ui.as_ref().map(|u| u.palette_input.as_str()), Some("e"));
        Ok(())
    }

    #[test]
    fn filter_and_search_clear_hidden_selection_and_block_delete()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::Arc;
        use velt_core::{
            ProcessCategory, ProcessGroup, ProcessSample, SystemSnapshot, SystemSummary,
        };
        use velt_state::ProcessFilter;

        let mut app = VeltApp::new_with_data_dir(None, None, None, None);
        app.ui = Some(VeltUi::new(96)?);
        let hwnd = HWND::default();
        let make_proc = |pid: u32, name: &str, category: ProcessCategory| ProcessSample {
            pid,
            ppid: 4,
            name: name.to_owned(),
            group: ProcessGroup::Background,
            cpu_percent: 1.0,
            private_working_set: 1024,
            working_set_size: 0,
            disk_bytes_per_sec: 0,
            net_bps: 0,
            threads: 1,
            handles: 10,
            priority_base: 8,
            is_suspended: false,
            session_id: 1,
            commit_bytes: 1024,
            kernel_percent: 0.5,
            user_percent: 0.5,
            read_total_bytes: 0,
            write_total_bytes: 0,
            create_time: 100,
            exe_path: Arc::<str>::from(""),
            file_description: Arc::<str>::from(""),
            window_title: String::new(),
            subprocess_role: String::new(),
            semantic_tag: String::new(),
            user: Arc::<str>::from("user"),
            arch: "x64".to_owned(),
            integrity: "Medium".to_owned(),
            is_efficiency_mode: false,
            is_hung: false,
            has_visible_window: false,
            category,
            gpu_percent: 0.0,
            context_switches: 0,
            hard_faults: 0,
            paged_pool_bytes: 0,
            non_paged_pool_bytes: 0,
            gpu_dedicated_bytes: 0,
            gpu_shared_bytes: 0,
            command_line: Arc::from(""),
            file_version: Arc::from(""),
        };
        let snap = Arc::new(SystemSnapshot {
            timestamp_ms: 1,
            processes: vec![
                make_proc(1001, "alpha.exe", ProcessCategory::App),
                make_proc(1002, "svchost.exe", ProcessCategory::Windows),
            ],
            summary: SystemSummary::default(),
            ports: Vec::new(),
        });
        app.state.apply_snapshot(snap);

        // Selecting a visible process and switching filter hides it and clears selection.
        app.state.select_process(1001);
        assert!(app.is_pid_visible(1001));
        app.state.filter = ProcessFilter::System;
        app.clear_selection_if_hidden();
        assert_eq!(app.state.selected_pid(), None);

        // Searching for another process hides a stale selected_pid and Del refuses to act on it.
        app.state.filter = ProcessFilter::All;
        app.state.select_process(1001);
        app.on_key_down(hwnd, b'F' as u16, true);
        for ch in "svchost".chars() {
            app.on_char(hwnd, ch);
        }
        assert_eq!(app.state.selected_pid(), None);

        // Even if selected_pid were manually set to a hidden PID, pressing Del clears it safely.
        if let Some(ui) = &mut app.ui {
            ui.clear_text_focus();
            ui.set_active_tab(ActiveTab::Processes);
        }
        app.state.select_process(1001);
        assert!(!app.is_pid_visible(1001));
        app.on_key_down(hwnd, 0x2E, false);
        assert_eq!(app.state.selected_pid(), None);

        let old = velt_core::ProcessKey::new(1001, 100);
        let mut reused = make_proc(1001, "replacement.exe", ProcessCategory::App);
        reused.create_time += 1;
        let key = velt_core::ProcessKey::from(&reused);
        app.state.paused = true;
        app.state.apply_snapshot(Arc::new(SystemSnapshot {
            timestamp_ms: 1000,
            processes: vec![reused],
            summary: Default::default(),
            ports: Vec::new(),
        }));
        actions::dispatch(&mut app, hwnd, &UiAction::RevealAnomaly(old));
        assert_eq!(app.state.selected_pid(), None);
        assert!(app.state.paused);
        actions::dispatch(&mut app, hwnd, &UiAction::RevealAnomaly(key));
        assert_eq!(
            app.state.selected_process,
            Some((key.pid, key.create_time as i64))
        );
        assert!(!app.state.paused);
        assert_eq!(app.state.mode, ViewMode::Pro);
        assert!(
            app.ui
                .as_ref()
                .is_some_and(|ui| ui.drawer_open && ui.active_tab == ActiveTab::Processes)
        );
        assert!(app.state.visible_rows().iter().any(|r| r.pid == key.pid));
        Ok(())
    }

    #[test]
    fn rule_memory_escape_keeps_search_and_save_errors_survive_other_toasts()
    -> windows::core::Result<()> {
        let mut app = VeltApp::new_with_data_dir(None, None, None, None);
        app.ui = Some(VeltUi::new(96)?);
        app.state.search_query = "worker".into();
        app.ui
            .as_mut()
            .unwrap()
            .set_focused_input(FocusedInput::RuleMemory);
        app.on_key_down(HWND::default(), 0x1B, false);
        assert_eq!(app.state.search_query, "worker");
        assert!(!app.ui.as_ref().unwrap().has_focused_text_input());
        app.pill_shared.borrow_mut().settings_save_failed = true;
        *app.pending_toast.lock().unwrap() = Some("已完成".into());
        app.on_snapshot_ready(HWND::default());
        let ui = app.ui.as_mut().unwrap();
        assert_eq!(ui.status_toast.as_deref(), Some("已完成"));
        ui.clear_toast();
        ui.tick_animations(&app.state);
        assert!(
            ui.status_toast
                .as_deref()
                .is_some_and(|s| s.contains("设置未能保存"))
        );
        Ok(())
    }

    #[test]
    fn memory_clean_in_flight_guard_and_queue_prevent_concurrent_overwrite() {
        let flag = Arc::new(AtomicBool::new(false));
        let guard = CleanInFlightGuard::try_acquire(&flag);
        assert!(guard.is_some());
        assert!(CleanInFlightGuard::try_acquire(&flag).is_none());
        drop(guard);
        assert!(CleanInFlightGuard::try_acquire(&flag).is_some());

        let gentle = MemoryCleanTargets::gentle();
        assert!(gentle.working_sets);
        assert!(!gentle.modified_page_list);
        assert!(!gentle.standby_list);
    }

    #[test]
    fn custom_accent_persists_across_theme_toggles_and_follow_system() -> windows::core::Result<()>
    {
        let mut app = VeltApp::new_with_data_dir(None, None, None, None);
        app.ui = Some(VeltUi::new(96)?);
        let hwnd = HWND::default();
        let hex = 0xE11D48u32;
        {
            let mut st = app.pill_shared.borrow_mut();
            st.settings.accent_color = AccentColor::Custom as u8;
            st.settings.custom_accent_hex = Some(hex);
            st.settings.theme_dark = false;
            st.settings.theme_follow_system = false;
        }
        app.sync_theme(hwnd);
        let expected_light =
            Theme::with_custom_accent(ThemeMode::Light, AccentColor::Custom, Some(hex));
        let expected_dark =
            Theme::with_custom_accent(ThemeMode::Dark, AccentColor::Custom, Some(hex));
        assert_eq!(
            app.ui.as_ref().unwrap().theme.accent.r,
            expected_light.accent.r
        );

        actions::dispatch(&mut app, hwnd, &UiAction::SetThemeDark(true));
        let ui = app.ui.as_ref().unwrap();
        assert_eq!(ui.theme.mode, ThemeMode::Dark);
        assert!(!ui.theme_follow_system);
        assert_eq!(ui.theme.accent.r, expected_dark.accent.r);
        assert_eq!(ui.theme.accent.g, expected_dark.accent.g);
        assert_eq!(ui.theme.accent.b, expected_dark.accent.b);

        app.execute_palette_command("theme light");
        let ui = app.ui.as_ref().unwrap();
        assert_eq!(ui.theme.mode, ThemeMode::Light);
        assert_eq!(ui.theme.accent.r, expected_light.accent.r);

        actions::dispatch(&mut app, hwnd, &UiAction::SetThemeFollowSystem);
        app.sync_theme_with_system_override(hwnd, Some(Some(true)));
        let ui = app.ui.as_ref().unwrap();
        assert!(ui.theme_follow_system);
        assert_eq!(ui.theme.mode, ThemeMode::Dark);
        assert_eq!(ui.theme.accent.r, expected_dark.accent.r);
        assert!(!app.pill_shared.borrow().settings.theme_dark);

        app.sync_theme_with_system_override(hwnd, Some(Some(false)));
        let ui = app.ui.as_ref().unwrap();
        assert!(ui.theme_follow_system);
        assert_eq!(ui.theme.mode, ThemeMode::Light);
        assert_eq!(ui.theme.accent.r, expected_light.accent.r);
        Ok(())
    }

    #[test]
    fn history_subscription_publishes_only_when_history_view_is_visible()
    -> windows::core::Result<()> {
        let mut app = VeltApp::new_with_data_dir(None, None, None, None);
        app.ui = Some(VeltUi::new(96)?);
        let queue = Arc::new(MaintenanceQueue::default());
        app.maintenance = Some(queue.clone());
        let hwnd = HWND::default();

        // Switching to Performance (default CPU sub-view) must not request history.
        app.select_tab(ActiveTab::Performance);
        assert!(matches!(queue.recv(), Maintenance::History(None)));

        // Switching to Performance -> History subscribes for the current page generation.
        actions::dispatch(
            &mut app,
            hwnd,
            &UiAction::SelectMetric(velt_ui::PerfMetric::History),
        );
        let page = app.ui.as_ref().unwrap().page_generation;
        assert!(matches!(queue.recv(), Maintenance::History(Some(p)) if p == page));

        // Hiding to tray unsubscribes and clears UI history points.
        app.ui
            .as_mut()
            .unwrap()
            .set_history(Arc::from([HistoryPoint {
                timestamp_secs: 1_700_000_000,
                cpu_percent: 12.0,
                memory_percent: 34.0,
                disk_kbps: 0,
                net_kbps: 0,
                top_processes: Default::default(),
            }]));
        app.on_hidden_to_tray();
        assert!(matches!(queue.recv(), Maintenance::History(None)));
        assert!(app.ui.as_ref().unwrap().history_points.is_empty());

        // Restoring from tray re-subscribes because Performance -> History is still selected.
        app.on_shown_from_tray(hwnd);
        assert!(matches!(queue.recv(), Maintenance::History(Some(p)) if p == page));

        // Leaving History sub-view unsubscribes again.
        actions::dispatch(
            &mut app,
            hwnd,
            &UiAction::SelectMetric(velt_ui::PerfMetric::Cpu),
        );
        assert!(matches!(queue.recv(), Maintenance::History(None)));
        Ok(())
    }

    #[test]
    fn update_check_records_timestamp_defers_popup_when_hidden_and_respects_skip()
    -> windows::core::Result<()> {
        let dir = std::env::temp_dir().join(format!(
            "velt_update_flow_test_{}_{}",
            std::process::id(),
            now_unix_secs()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut app = VeltApp::new_with_data_dir(None, None, None, Some(&dir));
        app.ui = Some(VeltUi::new(96)?);
        let hwnd = HWND::default();

        let info = ReleaseInfo {
            tag_name: "v0.2.9".to_owned(),
            html_url: "https://github.com/XingLingQAQ/Velt/releases/tag/v0.2.9".to_owned(),
            body_summary: "优化更新中心与图标".to_owned(),
            download_url: Some(
                "https://github.com/XingLingQAQ/Velt/releases/download/v0.2.9/velt-v0.2.9-x64.exe"
                    .to_owned(),
            ),
            asset_size_bytes: Some(5_033_164),
            published_at: Some("2026-12-12T01:40:00Z".to_owned()),
            prerelease: Some(false),
            is_newer: true,
        };
        app.update_tx
            .send(UpdateWorkerMsg::Checked {
                reason: UpdateCheckReason::Startup,
                completed_at: 1_765_504_242,
                result: Ok(info.clone()),
            })
            .unwrap();
        app.on_snapshot_ready(hwnd);

        // Timestamp persisted & synced, popup deferred because HWND is null (hidden).
        assert_eq!(
            app.ui.as_ref().unwrap().last_update_check,
            Some(1_765_504_242)
        );
        assert!(!app.ui.as_ref().unwrap().update_popup_visible);
        assert_eq!(app.pending_update_popup_tag.as_deref(), Some("v0.2.9"));
        let saved = velt_core::load_settings_from(&dir.join("settings.json"));
        assert_eq!(saved.last_update_check, Some(1_765_504_242));

        // Showing from tray pops up the pending notification.
        app.on_shown_from_tray(hwnd);
        assert!(app.ui.as_ref().unwrap().update_popup_visible);
        assert_eq!(app.pending_update_popup_tag, None);

        // Skipping version persists skipped_version and closes popup.
        actions::dispatch(&mut app, hwnd, &UiAction::SkipUpdateVersion);
        assert!(!app.ui.as_ref().unwrap().update_popup_visible);
        let saved = velt_core::load_settings_from(&dir.join("settings.json"));
        assert_eq!(saved.skipped_version.as_deref(), Some("v0.2.9"));

        // Re-checking a skipped version suppresses auto popup while keeping Available status.
        app.update_tx
            .send(UpdateWorkerMsg::Checked {
                reason: UpdateCheckReason::Startup,
                completed_at: 1_765_504_300,
                result: Ok(info),
            })
            .unwrap();
        app.on_snapshot_ready(hwnd);
        assert!(!app.ui.as_ref().unwrap().update_popup_visible);
        assert_eq!(app.pending_update_popup_tag, None);
        assert!(matches!(
            &app.ui.as_ref().unwrap().update_status,
            UpdateStatus::Available { skipped: true, .. }
        ));

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
