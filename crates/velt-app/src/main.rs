//! Velt Task Manager desktop binary wiring `velt-core`, `velt-state`, `velt-win32`, and `velt-ui`.

#![windows_subsystem = "windows"]

mod worker;

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use worker::QueryWorker;

use velt_core::{
    CloseBehavior, CoreError, HistoryPoint, HistoryStore, IconPixels, MAX_CLEAN_LOG_ENTRIES,
    MemoryCleanLogEntry, MemoryCleanMode, MemoryCleanReport, MemoryCleanTargets, ONE_DAY_SECS,
    PaletteCommand, ReleaseInfo, RuleEvaluator, SEVEN_DAYS_SECS, ServiceInfo, ServiceOp,
    TaskbarDockSide, TrustReport, VeltSettings, WaitChainReport, WatchdogRule, add_startup_item,
    analyze_process_wait_chain, center_process_window, check_latest_release, clean_system_memory,
    clean_system_memory_with_targets, compute_file_sha256, default_minidump_path,
    disconnect_session, disconnect_tcp_port_connections, download_and_apply_update,
    empty_working_set, explorer_pids, extract_exe_icon, find_lockers_for_paths, flush_dns_cache,
    inspect_process, inspect_process_for_instance, inspect_process_handles_for_instance,
    inspect_process_modules_for_instance, inspect_process_threads_for_instance, is_elevated,
    is_run_at_startup, is_taskmgr_replaced, list_listening_ports, list_services,
    list_startup_items, list_user_sessions, load_clean_history, load_rules, load_settings,
    logoff_session, normalize_lock_path, now_unix_secs, parse_lock_paths, parse_palette_command,
    query_memory_overview, remove_startup_item, restart_explorer, restart_service, resume_process,
    resume_thread, run_new_task, save_clean_history, save_rules, save_settings,
    set_efficiency_mode, set_process_affinity, set_process_priority, set_run_at_startup,
    set_startup_enabled, set_taskmgr_replacement, start_service, stop_service, suspend_process,
    suspend_thread, sync_taskmgr_replacement_if_needed, terminate_process, terminate_process_tree,
    toggle_window_topmost, top5_from_processes, trim_current_working_set, verify_process_trust,
    virustotal_file_url, write_minidump,
};
use velt_state::{AppState, CollectorLoop, DrawerTab, SharedSnapshot, SortColumn, ViewMode};
use velt_ui::menu::{POPUP_MENU_WIDTH, PopupMenuEntry, PopupMenuView};
use velt_ui::painter::RenderPreference;
use velt_ui::pill::{
    FloatingPillView, PillDisplayConfig, PillStyle, pill_dimensions, split_pill_configs,
};
use velt_ui::theme::{AccentColor, Theme, ThemeMode};
use velt_ui::{
    ActiveTab, AffinityPreset, DoubleClickAction, HunterLockRow, HunterMode, UiAction,
    UpdateStatus, VeltUi, extract_exe_from_cmd,
};
use velt_win32::{
    CursorKind, PillHandler, PopupMenuHandler, SingleInstanceGuard, TaskbarDockLayout,
    TaskbarDockSide as Win32DockSide, TrayIconStyle, TrayMenuCmd, TrayMenuState, WindowBounds,
    WindowConfig, WindowHandler, activate_existing_instance, apply_pill_region, begin_window_spy,
    close_and_wait_takeover, close_window, compute_taskbar_dock_plan, copy_to_clipboard,
    create_pill_window, end_window_spy_at_cursor, force_close_window, get_window_bounds,
    hide_to_tray, init_dpi_awareness, invalidate, is_foreground_fullscreen, is_shift_down,
    is_window_maximized, launch_native_taskmgr, open_file_location, pick_files_dialog,
    pick_folder_dialog, pick_startup_file_dialog, post_deferred_init, post_icon_ready,
    post_snapshot_ready, read_from_clipboard, relaunch_elevated, relaunch_elevated_with_args,
    release_capture, resize_pill_window, restore_and_focus_window, run_window, set_animation_timer,
    set_capture, set_caret_timer, set_pill_opacity, set_pill_visible, set_window_topmost,
    show_message_box, show_popup_menu, sync_pill_dock_position, sync_pill_exact_rect,
    toggle_main_window_visibility, toggle_maximize_window, try_acquire_single_instance,
    update_tray_icon_metrics,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible, SW_MINIMIZE, ShowWindow};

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

fn pill_cfg_from_settings(s: &VeltSettings) -> PillDisplayConfig {
    PillDisplayConfig {
        style: PillStyle::from_u8(s.floating_pill_style),
        show_cpu: s.floating_pill_show_cpu,
        show_mem: s.floating_pill_show_mem,
        show_net: s.floating_pill_show_net,
        show_gpu: s.floating_pill_show_gpu,
        show_bars: s.floating_pill_show_bars,
        dock_to_taskbar: s.dock_to_taskbar,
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
    maintenance: Option<mpsc::Sender<Maintenance>>,
    settings: VeltSettings,
    theme: Theme,
    cpu_pct: f32,
    mem_pct: f32,
    rx_bps: u64,
    tx_bps: u64,
    gpu_pct: Option<f32>,
    cpu_spark: [f32; 16],
    pill_hwnd: Option<HWND>,
    pill_hwnd_secondary: Option<HWND>,
    pill_split_active: bool,
    main_hwnd: Option<HWND>,
    pending_clean: PendingCleanQueue,
    clean_in_flight: Arc<AtomicBool>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PillRole {
    Primary,
    Secondary,
}

fn ensure_secondary_pill(shared: &Rc<RefCell<PillShared>>, scale_hint: f32) -> Option<HWND> {
    if let Some(sh) = shared.borrow().pill_hwnd_secondary {
        return Some(sh);
    }
    let (opacity, theme, cfg, has_gpu) = {
        let st = shared.borrow();
        (
            st.settings.floating_pill_opacity,
            st.theme,
            pill_cfg_from_settings(&st.settings),
            st.gpu_pct.is_some(),
        )
    };
    let dpi = (scale_hint * 96.0).round().max(96.0) as u32;
    let right_cfg = split_pill_configs(&cfg, has_gpu).map_or(cfg, |(_, r)| r);
    let (lw, lh) = pill_dimensions(&right_cfg, has_gpu);
    let w = (lw * scale_hint).round() as i32;
    let h = (lh * scale_hint).round() as i32;
    let radius_px = pill_radius_px(&right_cfg, h, scale_hint);
    let view = FloatingPillView::new(dpi, theme).ok()?;
    let handler = AppPillHandler {
        shared: shared.clone(),
        view: Some(view),
        last_dims: (w, h, radius_px),
        role: PillRole::Secondary,
    };
    let sh = create_pill_window(w, h, None, opacity, handler).ok()?;
    apply_pill_region(sh, w, h, radius_px);
    shared.borrow_mut().pill_hwnd_secondary = Some(sh);
    Some(sh)
}

fn sync_pills_layout(shared: &Rc<RefCell<PillShared>>) {
    let (
        enabled,
        auto_hide,
        dock,
        dock_side,
        saved_pos,
        cfg,
        has_gpu,
        main_hwnd,
        primary_hwnd,
        secondary_hwnd,
    ) = {
        let st = shared.borrow();
        (
            st.settings.floating_pill_enabled,
            st.settings.floating_pill_auto_hide_fullscreen,
            st.settings.dock_to_taskbar,
            st.settings.pill_taskbar_side,
            st.settings.floating_pill_pos,
            pill_cfg_from_settings(&st.settings),
            st.gpu_pct.is_some(),
            st.main_hwnd,
            st.pill_hwnd,
            st.pill_hwnd_secondary,
        )
    };
    let Some(ph) = primary_hwnd else {
        return;
    };
    if !enabled {
        shared.borrow_mut().pill_split_active = false;
        set_pill_visible(ph, false);
        if let Some(sh) = secondary_hwnd {
            set_pill_visible(sh, false);
        }
        return;
    }
    let hide_fs = auto_hide && main_hwnd.is_some_and(|mh| is_foreground_fullscreen(mh, ph));
    let scale = window_scale(ph);
    let (fw_f, fh_f) = pill_dimensions(&cfg, has_gpu);
    let fw = (fw_f * scale).round() as i32;
    let fh = (fh_f * scale).round() as i32;

    if dock {
        let split_cfgs = split_pill_configs(&cfg, has_gpu);
        let split_sizes = split_cfgs.map(|(lc, rc)| {
            let (lw_f, lh_f) = pill_dimensions(&lc, has_gpu);
            let (rw_f, rh_f) = pill_dimensions(&rc, has_gpu);
            (
                ((lw_f * scale).round() as i32, (lh_f * scale).round() as i32),
                ((rw_f * scale).round() as i32, (rh_f * scale).round() as i32),
            )
        });
        let win32_side = match dock_side {
            TaskbarDockSide::Left => Win32DockSide::Left,
            TaskbarDockSide::Right => Win32DockSide::Right,
        };
        match compute_taskbar_dock_plan(fw, fh, split_sizes, win32_side) {
            Some(TaskbarDockLayout::Split {
                left: (lx, ly, lw, lh),
                right: (rx, ry, rw, rh),
            }) => {
                shared.borrow_mut().pill_split_active = true;
                sync_pill_exact_rect(ph, lx, ly, lw, lh, true);
                apply_pill_region(ph, lw, lh, pill_radius_px(&cfg, lh, scale));
                set_pill_visible(ph, !hide_fs);
                if !hide_fs {
                    invalidate(ph);
                }
                if let Some(sh) = secondary_hwnd.or_else(|| ensure_secondary_pill(shared, scale)) {
                    sync_pill_exact_rect(sh, rx, ry, rw, rh, true);
                    apply_pill_region(sh, rw, rh, pill_radius_px(&cfg, rh, scale));
                    set_pill_visible(sh, !hide_fs);
                    if !hide_fs {
                        invalidate(sh);
                    }
                }
                return;
            }
            Some(TaskbarDockLayout::Single { rect: (x, y, w, h) }) => {
                shared.borrow_mut().pill_split_active = false;
                if let Some(sh) = secondary_hwnd {
                    set_pill_visible(sh, false);
                }
                sync_pill_exact_rect(ph, x, y, w, h, true);
                apply_pill_region(ph, w, h, pill_radius_px(&cfg, h, scale));
                set_pill_visible(ph, !hide_fs);
                if !hide_fs {
                    invalidate(ph);
                }
                return;
            }
            None => {}
        }
    }

    shared.borrow_mut().pill_split_active = false;
    if let Some(sh) = secondary_hwnd {
        set_pill_visible(sh, false);
    }
    sync_pill_dock_position(ph, fw, fh, dock, saved_pos);
    apply_pill_region(ph, fw, fh, pill_radius_px(&cfg, fh, scale));
    set_pill_visible(ph, !hide_fs);
    if !hide_fs {
        invalidate(ph);
    }
}

fn pill_radius_px(cfg: &PillDisplayConfig, ph: i32, scale: f32) -> i32 {
    let effective_style = if cfg.dock_to_taskbar && cfg.style == PillStyle::Card {
        PillStyle::Compact
    } else {
        cfg.style
    };
    match effective_style {
        PillStyle::Compact => ph / 2,
        PillStyle::Card => (13.0 * scale).round() as i32,
        PillStyle::Micro => (7.0 * scale).round() as i32,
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
        let (cfg, has_gpu, theme, cpu, mem, rx, tx, gpu, cpu_spark, dock, split_active, saved_pos) = {
            let st = self.shared.borrow();
            (
                pill_cfg_from_settings(&st.settings),
                st.gpu_pct.is_some(),
                st.theme,
                st.cpu_pct,
                st.mem_pct,
                st.rx_bps,
                st.tx_bps,
                st.gpu_pct,
                st.cpu_spark,
                st.settings.dock_to_taskbar,
                st.pill_split_active,
                st.settings.floating_pill_pos,
            )
        };
        let effective_cfg = if dock && split_active {
            match (self.role, split_pill_configs(&cfg, has_gpu)) {
                (PillRole::Primary, Some((left_cfg, _))) => left_cfg,
                (PillRole::Secondary, Some((_, right_cfg))) => right_cfg,
                _ => return,
            }
        } else if self.role == PillRole::Secondary {
            return;
        } else {
            cfg
        };
        let (lw, lh) = pill_dimensions(&effective_cfg, has_gpu);
        let scale = window_scale(hwnd);
        let pw = (lw * scale).round() as i32;
        let ph = (lh * scale).round() as i32;
        let radius_px = pill_radius_px(&effective_cfg, ph, scale);
        if (pw, ph, radius_px) != self.last_dims {
            self.last_dims = (pw, ph, radius_px);
            if !dock {
                resize_pill_window(hwnd, pw, ph);
                let _ = saved_pos;
                apply_pill_region(hwnd, pw, ph, radius_px);
            }
        }
        if let Some(view) = &mut self.view {
            view.theme = theme;
            view.paint(
                hwnd,
                &effective_cfg,
                velt_ui::pill::PillMetrics {
                    cpu_pct: cpu,
                    mem_pct: mem,
                    rx_bps: rx,
                    tx_bps: tx,
                    gpu_pct: gpu,
                    cpu_spark,
                },
            );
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
        if let Some(main_hwnd) = self.shared.borrow().main_hwnd {
            toggle_main_window_visibility(main_hwnd);
        }
    }

    fn on_pill_moved(&mut self, x: i32, y: i32) {
        let mut st = self.shared.borrow_mut();
        if st.settings.dock_to_taskbar {
            return;
        }
        st.settings.floating_pill_pos = Some((x, y));
        let _ = save_settings(&st.settings);
    }

    fn on_pill_workarea_changed(&mut self, _hwnd: HWND) {
        if self.role == PillRole::Primary && self.shared.borrow().settings.dock_to_taskbar {
            sync_pills_layout(&self.shared);
        }
    }

    fn on_pill_hover(&mut self, hwnd: HWND, lx: f32, ly: f32) {
        let is_card = self.shared.borrow().settings.floating_pill_style == 1;
        if let Some(view) = &mut self.view {
            view.hover = Some((lx, ly));
        }
        if is_card {
            invalidate(hwnd);
        }
    }

    fn on_pill_mouse_leave(&mut self, hwnd: HWND) {
        let is_card = self.shared.borrow().settings.floating_pill_style == 1;
        if let Some(view) = &mut self.view {
            view.hover = None;
        }
        if is_card {
            invalidate(hwnd);
        }
    }

    fn on_pill_quick_action(&mut self, lx: f32, ly: f32) -> bool {
        let is_card = self.shared.borrow().settings.floating_pill_style == 1;
        if is_card
            && self
                .view
                .as_ref()
                .is_some_and(|v| v.hit_test_clean_btn(lx, ly))
        {
            let (pending_clean, clean_in_flight, raw_main) = {
                let st = self.shared.borrow();
                (
                    st.pending_clean.clone(),
                    st.clean_in_flight.clone(),
                    st.main_hwnd.map_or(0, |h| h.0 as isize),
                )
            };
            if let Some(guard) = CleanInFlightGuard::try_acquire(&clean_in_flight) {
                std::thread::spawn(move || {
                    let _guard = guard;
                    let report = clean_system_memory(MemoryCleanMode::Gentle);
                    if let Ok(mut queue) = pending_clean.lock() {
                        queue.push(("浮窗", report));
                    }
                    if raw_main != 0 {
                        post_snapshot_ready(raw_main);
                    }
                });
            }
            return true;
        }
        false
    }

    fn on_pill_right_click(&mut self, hwnd: HWND) {
        let (theme, cpu, mem, style, opacity, locked, dock_to_taskbar, dock_side) = {
            let st = self.shared.borrow();
            (
                st.theme,
                st.cpu_pct,
                st.mem_pct,
                st.settings.floating_pill_style,
                st.settings.floating_pill_opacity,
                st.settings.floating_pill_locked,
                st.settings.dock_to_taskbar,
                st.settings.pill_taskbar_side,
            )
        };
        let entries = vec![
            PopupMenuEntry::Header(format!("桌面浮窗 · CPU {cpu:.0}% · MEM {mem:.0}%")),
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
                id: 11,
                label: "固定到任务栏".to_owned(),
                checked: dock_to_taskbar,
                danger: false,
            },
            PopupMenuEntry::Action {
                id: 12,
                label: if dock_side == TaskbarDockSide::Left {
                    "停靠：任务栏左侧（点击切换右侧）".to_owned()
                } else {
                    "停靠：任务栏右侧（点击切换左侧）".to_owned()
                },
                checked: false,
                danger: false,
            },
            PopupMenuEntry::Action {
                id: 10,
                label: "隐藏浮窗".to_owned(),
                checked: false,
                danger: false,
            },
        ];
        let dpi = window_dpi(hwnd);
        let Ok(view) = PopupMenuView::new(dpi, theme, entries, RenderPreference::Auto) else {
            return;
        };
        let lh = view.layout.height;
        let handler = AppPopupMenuHandler { view };
        let Some(cmd) = show_popup_menu(hwnd, POPUP_MENU_WIDTH, lh, false, handler) else {
            return;
        };
        match cmd {
            1 => {
                let (pending_clean, clean_in_flight, raw_main) = {
                    let st = self.shared.borrow();
                    (
                        st.pending_clean.clone(),
                        st.clean_in_flight.clone(),
                        st.main_hwnd.map_or(0, |h| h.0 as isize),
                    )
                };
                if let Some(guard) = CleanInFlightGuard::try_acquire(&clean_in_flight) {
                    std::thread::spawn(move || {
                        let _guard = guard;
                        let report = clean_system_memory(MemoryCleanMode::Gentle);
                        if let Ok(mut queue) = pending_clean.lock() {
                            queue.push(("浮窗", report));
                        }
                        if raw_main != 0 {
                            post_snapshot_ready(raw_main);
                        }
                    });
                }
            }
            2..=4 => {
                let next_style = (cmd - 2) as u8;
                let (main_hwnd, ph, sh) = {
                    let mut st = self.shared.borrow_mut();
                    st.settings.floating_pill_style = next_style;
                    let _ = save_settings(&st.settings);
                    (st.main_hwnd, st.pill_hwnd, st.pill_hwnd_secondary)
                };
                if self.shared.borrow().settings.dock_to_taskbar {
                    sync_pills_layout(&self.shared);
                } else {
                    if let Some(p) = ph {
                        invalidate(p);
                    }
                    if let Some(s) = sh {
                        invalidate(s);
                    }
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
                let (main_hwnd, ph, sh) = {
                    let mut st = self.shared.borrow_mut();
                    st.settings.floating_pill_opacity = next_op;
                    let _ = save_settings(&st.settings);
                    (st.main_hwnd, st.pill_hwnd, st.pill_hwnd_secondary)
                };
                if let Some(p) = ph {
                    set_pill_opacity(p, next_op);
                }
                if let Some(s) = sh {
                    set_pill_opacity(s, next_op);
                }
                if let Some(mh) = main_hwnd {
                    invalidate(mh);
                }
            }
            9 => {
                let main_hwnd = {
                    let mut st = self.shared.borrow_mut();
                    st.settings.floating_pill_locked = !st.settings.floating_pill_locked;
                    let _ = save_settings(&st.settings);
                    st.main_hwnd
                };
                if let Some(mh) = main_hwnd {
                    invalidate(mh);
                }
            }
            10 => {
                let (main_hwnd, ph, sh) = {
                    let mut st = self.shared.borrow_mut();
                    st.settings.floating_pill_enabled = false;
                    st.pill_split_active = false;
                    let _ = save_settings(&st.settings);
                    (st.main_hwnd, st.pill_hwnd, st.pill_hwnd_secondary)
                };
                if let Some(p) = ph {
                    set_pill_visible(p, false);
                }
                if let Some(s) = sh {
                    set_pill_visible(s, false);
                }
                if let Some(mh) = main_hwnd {
                    invalidate(mh);
                }
            }
            11 => {
                let main_hwnd = {
                    let mut st = self.shared.borrow_mut();
                    st.settings.dock_to_taskbar = !st.settings.dock_to_taskbar;
                    let _ = save_settings(&st.settings);
                    st.main_hwnd
                };
                sync_pills_layout(&self.shared);
                if let Some(mh) = main_hwnd {
                    invalidate(mh);
                }
            }
            12 => {
                let (main_hwnd, new_side) = {
                    let mut st = self.shared.borrow_mut();
                    let next = match st.settings.pill_taskbar_side {
                        TaskbarDockSide::Left => TaskbarDockSide::Right,
                        TaskbarDockSide::Right => TaskbarDockSide::Left,
                    };
                    st.settings.pill_taskbar_side = next;
                    let _ = save_settings(&st.settings);
                    (st.main_hwnd, next)
                };
                sync_pills_layout(&self.shared);
                if let Some(mh) = main_hwnd {
                    invalidate(mh);
                }
                let _ = new_side;
            }
            _ => {}
        }
    }

    fn is_pill_locked(&self) -> bool {
        let st = self.shared.borrow();
        st.settings.floating_pill_locked || st.settings.dock_to_taskbar
    }

    fn pill_snap_edge(&self) -> bool {
        self.shared.borrow().settings.floating_pill_snap_edge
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
    History(u64),
    Rules(Vec<WatchdogRule>),
}

enum MaintenanceResult {
    History(u64, Arc<[HistoryPoint]>),
    Alert(String),
}

enum UpdateWorkerMsg {
    Checked(Result<ReleaseInfo, String>),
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
    maintenance: Option<mpsc::Sender<Maintenance>>,
    maintenance_ready: mpsc::Receiver<MaintenanceResult>,
    maintenance_output: Option<mpsc::Sender<MaintenanceResult>>,
    rules: Arc<[WatchdogRule]>,
    wait_worker: Option<QueryWorker<u32, Result<WaitChainReport, String>>>,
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
    last_interval_clean: Option<std::time::Instant>,
    collector: Option<CollectorLoop>,
    ui: Option<VeltUi>,
    hwnd: Option<HWND>,
    dpi: u32,
    animating: bool,
    caret_timer_on: bool,
    post_first_paint_pending: bool,
    window_spy_active: bool,
    takeover_pid: Option<u32>,
    initial_tab: Option<u8>,
    instance_guard: Option<SingleInstanceGuard>,
    update_tx: mpsc::Sender<UpdateWorkerMsg>,
    update_rx: mpsc::Receiver<UpdateWorkerMsg>,
    update_in_flight: bool,
    update_toast_shown: bool,
}

impl VeltApp {
    fn start_workers(&mut self, raw_hwnd: isize) {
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
            |pid| analyze_process_wait_chain(pid).map_err(|e| e.to_string()),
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
                            let sample = snap_procs.iter().find(|p| p.pid == info.pid);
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
        let (tx, rx) = mpsc::channel();
        let Some(output) = self.maintenance_output.take() else {
            return;
        };
        let spawned = std::thread::Builder::new()
            .name("velt-maintenance".into())
            .spawn(move || {
                let mut history = HistoryStore::load();
                let mut published_history: Arc<[HistoryPoint]> =
                    history.entries().iter().cloned().collect::<Vec<_>>().into();
                let mut evaluator = RuleEvaluator::new();
                let mut history_page = None;
                while let Ok(command) = rx.recv() {
                    match command {
                        Maintenance::Rules(rules) => {
                            let _ = save_rules(&rules);
                        }
                        Maintenance::History(page) => {
                            history_page = Some(page);
                            let _ = output
                                .send(MaintenanceResult::History(page, published_history.clone()));
                            post_snapshot_ready(raw_hwnd);
                        }
                        Maintenance::Snapshot(snap, rules) => {
                            if let Some(alert) = evaluator
                                .evaluate(&rules, &snap.processes)
                                .into_iter()
                                .next()
                            {
                                let _ = output.send(MaintenanceResult::Alert(alert.message));
                                post_snapshot_ready(raw_hwnd);
                            }
                            let now = now_unix_secs();
                            if now
                                < history
                                    .entries()
                                    .back()
                                    .map_or(0, |p| p.timestamp_secs)
                                    .saturating_add(60)
                            {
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
                            published_history =
                                history.entries().iter().cloned().collect::<Vec<_>>().into();
                            if let Some(page) = history_page {
                                let _ = output.send(MaintenanceResult::History(
                                    page,
                                    published_history.clone(),
                                ));
                                post_snapshot_ready(raw_hwnd);
                            }
                        }
                    }
                }
            });
        if spawned.is_ok() {
            self.maintenance = Some(tx);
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
            maintenance_ready,
            maintenance_output: Some(maintenance_output),
            rules: Arc::from([]),
            wait_worker: None,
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
            pill_shared: Rc::new(RefCell::new(PillShared {
                maintenance: None,
                settings: load_settings(),
                theme: Theme::light(),
                cpu_pct: 0.0,
                mem_pct: 0.0,
                rx_bps: 0,
                tx_bps: 0,
                gpu_pct: None,
                cpu_spark: [0.0; 16],
                pill_hwnd: None,
                pill_hwnd_secondary: None,
                pill_split_active: false,
                main_hwnd: None,
                pending_clean,
                clean_in_flight,
            })),
            last_auto_clean: None,
            last_interval_clean: None,
            collector: None,
            ui: None,
            hwnd: None,
            dpi: 96,
            animating: false,
            caret_timer_on: false,
            post_first_paint_pending: true,
            window_spy_active: false,
            takeover_pid,
            initial_tab,
            instance_guard,
            update_tx,
            update_rx,
            update_in_flight: false,
            update_toast_shown: false,
        }
    }

    fn spawn_update_check(&mut self, raw_hwnd: isize, delay_secs: u64) {
        if self.update_in_flight {
            return;
        }
        self.update_in_flight = true;
        if delay_secs == 0
            && let Some(ui) = &mut self.ui
        {
            ui.update_status = UpdateStatus::Checking;
        }
        let tx = self.update_tx.clone();
        std::thread::spawn(move || {
            if delay_secs > 0 {
                std::thread::sleep(std::time::Duration::from_secs(delay_secs));
            }
            let res = check_latest_release(env!("CARGO_PKG_VERSION")).map_err(|e| e.to_string());
            let _ = tx.send(UpdateWorkerMsg::Checked(res));
            post_snapshot_ready(raw_hwnd);
        });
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
        std::thread::spawn(move || {
            let res = download_and_apply_update(&download_url)
                .map(|_| ())
                .map_err(|e| e.to_string());
            let _ = tx.send(UpdateWorkerMsg::Downloaded {
                tag_name,
                result: res,
            });
            post_snapshot_ready(raw_hwnd);
        });
    }

    fn request_elevated_takeover(&self, hwnd: Option<HWND>) -> bool {
        let old_pid = std::process::id();
        let bounds = hwnd.and_then(get_window_bounds);
        let tab = self
            .ui
            .as_ref()
            .map(|u| u.active_tab.nav_index() as u8)
            .unwrap_or(0);
        let args = format_takeover_args(old_pid, bounds, tab);
        relaunch_elevated_with_args(&args)
    }

    fn ensure_pill_created(&mut self) -> Option<HWND> {
        if let Some(ph) = self.pill_shared.borrow().pill_hwnd {
            return Some(ph);
        }
        let (pos, opacity, theme, cfg, has_gpu) = {
            let st = self.pill_shared.borrow();
            (
                st.settings.floating_pill_pos,
                st.settings.floating_pill_opacity,
                st.theme,
                pill_cfg_from_settings(&st.settings),
                st.gpu_pct.is_some(),
            )
        };
        let scale = (self.dpi.max(96) as f32) / 96.0;
        let (lw, lh) = pill_dimensions(&cfg, has_gpu);
        let w = (lw * scale).round() as i32;
        let h = (lh * scale).round() as i32;
        let radius_px = pill_radius_px(&cfg, h, scale);
        let view = FloatingPillView::new(self.dpi, theme).ok()?;
        let handler = AppPillHandler {
            shared: self.pill_shared.clone(),
            view: Some(view),
            last_dims: (w, h, radius_px),
            role: PillRole::Primary,
        };
        let ph = create_pill_window(w, h, pos, opacity, handler).ok()?;
        self.pill_shared.borrow_mut().pill_hwnd = Some(ph);
        sync_pills_layout(&self.pill_shared);
        Some(ph)
    }

    fn set_floating_pill_enabled(&mut self, enabled: bool) {
        {
            let mut st = self.pill_shared.borrow_mut();
            st.settings.floating_pill_enabled = enabled;
            let _ = save_settings(&st.settings);
        }
        if let Some(ui) = &mut self.ui {
            ui.floating_pill_enabled = enabled;
            ui.show_toast(if enabled {
                "已开启桌面悬浮占用条"
            } else {
                "已关闭桌面悬浮占用条"
            });
        }
        if enabled {
            let _ = self.ensure_pill_created();
        }
        sync_pills_layout(&self.pill_shared);
        if let Some(hwnd) = self.hwnd {
            invalidate(hwnd);
        }
    }

    fn run_task(&mut self, task: impl FnOnce() -> String + Send + 'static) {
        let slot = self.pending_toast.clone();
        let hwnd = self.hwnd.map_or(0, |h| h.0 as isize);
        std::thread::spawn(move || {
            let msg = task();
            if let Ok(mut slot) = slot.lock() {
                *slot = Some(msg);
            }
            post_snapshot_ready(hwnd);
        });
    }

    fn run_flush_dns(&mut self) {
        self.run_task(|| match flush_dns_cache() {
            Ok(()) => "已刷新系统 DNS 解析缓存".to_owned(),
            Err(CoreError::AccessDenied) | Err(CoreError::Win32(5)) => {
                "刷新 DNS 缓存需要管理员权限".to_owned()
            }
            Err(e) => format!("刷新 DNS 缓存失败: {e}"),
        });
    }

    fn record_memory_clean(&mut self, trigger: &'static str, report: &MemoryCleanReport) {
        if let Some(ui) = &mut self.ui {
            ui.last_mem_clean_summary = Some(report.message.clone());
            ui.mem_last_freed_bytes = Some(report.freed_bytes);
            ui.mem_session_freed_bytes = ui
                .mem_session_freed_bytes
                .saturating_add(report.freed_bytes);
            ui.memory_overview = query_memory_overview();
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
            let report = clean_system_memory_with_targets(mode, targets);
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

    fn refresh_tab_data(&mut self) {
        let Some(ui) = &mut self.ui else { return };
        match ui.active_tab {
            ActiveTab::Startup | ActiveTab::Users | ActiveTab::Services => {
                if let Some(worker) = &self.tab_worker {
                    worker.request((ui.active_tab, ui.page_generation));
                }
            }
            ActiveTab::Performance => {
                if let Some(tx) = &self.maintenance {
                    let _ = tx.send(Maintenance::History(ui.page_generation));
                }
            }
            ActiveTab::MemoryCleaner => {
                ui.memory_overview = query_memory_overview();
            }
            _ => {}
        }
    }

    fn refresh_selected_detail(&mut self) {
        let Some(ui) = &mut self.ui else { return };
        if !ui.drawer_open || ui.active_tab != ActiveTab::Processes {
            self.detail_request = None;
            self.detail_in_flight = false;
            return;
        }
        let pid = self
            .state
            .selected_pid
            .or_else(|| ui.first_process_pid(&self.state));
        let Some(pid) = pid else { return };
        self.state.selected_pid = Some(pid);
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
        let Some(pid) = self.state.selected_pid else {
            return;
        };
        if !self.is_pid_visible(pid) {
            self.state.selected_pid = None;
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

    fn terminate_pid_with_toast(&mut self, pid: u32) {
        self.run_task(move || match terminate_process(pid) {
            Ok(()) => format!("已结束进程 PID {pid}"),
            Err(e) => format!("结束失败: {e}"),
        });
    }

    fn toggle_suspend_pid(&mut self, pid: u32) {
        let suspended = self
            .state
            .latest
            .as_ref()
            .and_then(|s| s.processes.iter().find(|p| p.pid == pid))
            .is_some_and(|p| p.is_suspended);
        self.run_task(move || {
            let res = if suspended {
                resume_process(pid)
            } else {
                suspend_process(pid)
            };

            match res {
                Ok(()) => {
                    if suspended {
                        format!("已恢复 PID {pid}")
                    } else {
                        format!("已挂起 PID {pid}")
                    }
                }
                Err(e) => format!("操作失败: {e}"),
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
            format!("{} 个目标", paths.len())
        };

        if let Some(ui) = &mut self.ui {
            ui.set_active_tab(ActiveTab::Hunter);
            ui.hunter_mode = HunterMode::File;
            ui.hunter_file_input = display_input.clone();
            ui.hunter_selected_summary = None;
            ui.clear_text_focus();
            ui.trigger_tab_fade();
            ui.reset_scroll();
            ui.show_toast(format!("正在检测 {short_label} 占用进程..."));
        }
        if let (Some(worker), Some(ui)) = (&self.locker_worker, &self.ui) {
            worker.request((paths, self.state.latest.clone(), ui.page_generation));
        }
    }

    fn resolve_target_pids(&self, target: &str) -> Vec<u32> {
        if let Ok(pid) = target.trim().parse::<u32>() {
            return vec![pid];
        }
        let q = target.trim().to_lowercase();
        self.state
            .latest
            .as_ref()
            .map(|s| {
                s.processes
                    .iter()
                    .filter(|p| p.pid > 4 && p.name.to_lowercase().contains(&q))
                    .map(|p| p.pid)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn execute_palette_command(&mut self, raw: &str) {
        let cmd = parse_palette_command(raw);
        match cmd {
            PaletteCommand::Empty => {}
            PaletteCommand::KillPort(port) => {
                if let Some(ui) = &mut self.ui {
                    ui.set_active_tab(ActiveTab::Hunter);
                    ui.hunter_mode = HunterMode::Port;
                    ui.hunter_port_input = format!(":{port}");
                    ui.hunter_file_focused = false;
                    ui.hunter_port_focused = false;
                    ui.reset_scroll();
                }
                let snapshot = self.state.latest.clone();
                self.run_task(move || {
                    let ports = list_listening_ports(
                        snapshot.as_ref().map_or(&[], |s| s.processes.as_slice()),
                    );
                    match ports {
                        Ok(ports) => match ports.iter().find(|p| p.local_port == port) {
                            Some(p) => match terminate_process(p.pid) {
                                Ok(()) => format!("已结束进程 PID {}", p.pid),
                                Err(e) => format!("结束失败: {e}"),
                            },
                            None => format!("未找到监听 :{port} 的进程"),
                        },
                        Err(e) => format!("查询端口失败: {e}"),
                    }
                });
            }
            PaletteCommand::FindLock(path) => self.inspect_file_locks(&path),
            PaletteCommand::ServiceControl { op, name } => {
                if let Some(ui) = &mut self.ui {
                    ui.show_toast(format!("正在执行服务 {name}..."));
                }
                let toast_slot = self.pending_toast.clone();
                let svc_slot = self.pending_services.clone();
                let raw_hwnd = self.hwnd.map_or(0, |h| h.0 as isize);
                std::thread::spawn(move || {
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
                            format!("已执行服务 {name}")
                        }
                        Err(e) => format!("服务操作失败: {e}"),
                    };
                    if let Ok(mut g) = toast_slot.lock() {
                        *g = Some(msg);
                    }
                    if raw_hwnd != 0 {
                        post_snapshot_ready(raw_hwnd);
                    }
                });
            }
            PaletteCommand::EcoMode(target) => {
                let pids = self.resolve_target_pids(&target);
                self.run_task(move || {
                    let mut ok_cnt = 0usize;
                    for pid in &pids {
                        if set_efficiency_mode(*pid, true).is_ok() {
                            ok_cnt += 1;
                        }
                    }
                    format!("已为 {ok_cnt} 个进程开启 EcoQoS")
                });
            }
            PaletteCommand::TrimMemory(target) => {
                let pids = self.resolve_target_pids(&target);
                self.run_task(move || {
                    let mut ok_cnt = 0usize;
                    for pid in &pids {
                        if empty_working_set(*pid).is_ok() {
                            ok_cnt += 1;
                        }
                    }
                    format!("已清理 {ok_cnt} 个进程工作集")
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
                let accent = AccentColor::from_u8(self.pill_shared.borrow().settings.accent_color);
                let mode = if dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                };
                let theme = Theme::with_accent(mode, accent);
                {
                    let mut st = self.pill_shared.borrow_mut();
                    st.theme = theme;
                    st.settings.theme_dark = dark;
                    let _ = save_settings(&st.settings);
                }
                if let Some(ph) = self.pill_shared.borrow().pill_hwnd {
                    invalidate(ph);
                }
                if let Some(ui) = &mut self.ui {
                    ui.theme = theme;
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
                    ui.run_input_focused = true;
                }
            }
            PaletteCommand::RestartExplorer => {
                if let Some(ui) = &mut self.ui {
                    ui.restart_explorer_modal_open = true;
                }
            }
            PaletteCommand::FuzzyJump(q) => {
                let lower = q.trim().to_lowercase();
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
                    self.state.selected_pid = Some(pid);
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
        let Some(ui) = &self.ui else {
            return true;
        };
        if ui.palette_open {
            ui.palette_input.is_empty()
        } else if ui.run_modal_open && ui.run_input_focused {
            ui.run_input.is_empty()
        } else if ui.rule_input_focused {
            ui.rule_input.is_empty()
        } else if ui.custom_accent_focused {
            ui.custom_accent_input.is_empty()
        } else if ui.hunter_file_focused {
            ui.hunter_file_input.is_empty()
        } else if ui.hunter_port_focused {
            ui.hunter_port_input.is_empty()
        } else if ui.search_focused {
            self.state.search_query.is_empty()
        } else {
            true
        }
    }

    fn clear_focused_text(&mut self) -> bool {
        let Some(ui) = &mut self.ui else {
            return false;
        };
        ui.text_selected_all = false;
        if ui.palette_open {
            ui.palette_input.clear();
            ui.palette_selected = 0;
            true
        } else if ui.run_modal_open && ui.run_input_focused {
            ui.run_input.clear();
            true
        } else if ui.rule_input_focused {
            ui.rule_input.clear();
            true
        } else if ui.custom_accent_focused {
            ui.custom_accent_input.clear();
            true
        } else if ui.hunter_file_focused {
            ui.hunter_file_input.clear();
            true
        } else if ui.hunter_port_focused {
            ui.hunter_port_input.clear();
            ui.reset_scroll();
            true
        } else if ui.search_focused {
            self.state.search_query.clear();
            ui.search_caret = 0;
            ui.search_sel_anchor = None;
            ui.reset_scroll();
            true
        } else {
            false
        }
    }

    fn delete_search_selection(&mut self) -> bool {
        let Some(ui) = &mut self.ui else {
            return false;
        };
        if !ui.search_focused {
            return false;
        }
        ui.sync_search_caret_bounds(&self.state.search_query);
        let Some((s0, s1)) = ui.search_selection_range(self.state.search_query.len()) else {
            return false;
        };
        self.state.search_query.replace_range(s0..s1, "");
        ui.search_caret = s0;
        ui.search_sel_anchor = None;
        ui.text_selected_all = false;
        ui.reset_scroll();
        true
    }

    fn pop_char_focused_text(&mut self) -> bool {
        if self.delete_search_selection() {
            return true;
        }
        let Some(ui) = &mut self.ui else {
            return false;
        };
        if ui.text_selected_all {
            return self.clear_focused_text();
        }
        if ui.palette_open {
            ui.palette_input.pop();
            ui.palette_selected = 0;
            true
        } else if ui.run_modal_open && ui.run_input_focused {
            ui.run_input.pop();
            true
        } else if ui.rule_input_focused {
            ui.rule_input.pop();
            true
        } else if ui.custom_accent_focused {
            ui.custom_accent_input.pop();
            true
        } else if ui.hunter_file_focused {
            ui.hunter_file_input.pop();
            true
        } else if ui.hunter_port_focused {
            ui.hunter_port_input.pop();
            ui.reset_scroll();
            true
        } else if ui.search_focused {
            ui.sync_search_caret_bounds(&self.state.search_query);
            if ui.search_caret > 0 {
                let prev = prev_char_boundary(&self.state.search_query, ui.search_caret);
                self.state
                    .search_query
                    .replace_range(prev..ui.search_caret, "");
                ui.search_caret = prev;
                ui.search_sel_anchor = None;
                ui.reset_scroll();
            }
            true
        } else {
            false
        }
    }

    fn pop_word_focused_text(&mut self) -> bool {
        if self.delete_search_selection() {
            return true;
        }
        let Some(ui) = &mut self.ui else {
            return false;
        };
        if ui.text_selected_all {
            return self.clear_focused_text();
        }
        if ui.palette_open {
            pop_word_segment(&mut ui.palette_input);
            ui.palette_selected = 0;
            true
        } else if ui.run_modal_open && ui.run_input_focused {
            pop_word_segment(&mut ui.run_input);
            true
        } else if ui.rule_input_focused {
            pop_word_segment(&mut ui.rule_input);
            true
        } else if ui.custom_accent_focused {
            ui.custom_accent_input.clear();
            true
        } else if ui.hunter_file_focused {
            pop_word_segment(&mut ui.hunter_file_input);
            true
        } else if ui.hunter_port_focused {
            pop_word_segment(&mut ui.hunter_port_input);
            ui.reset_scroll();
            true
        } else if ui.search_focused {
            ui.sync_search_caret_bounds(&self.state.search_query);
            let prev = prev_word_boundary(&self.state.search_query, ui.search_caret);
            if prev < ui.search_caret {
                self.state
                    .search_query
                    .replace_range(prev..ui.search_caret, "");
                ui.search_caret = prev;
                ui.search_sel_anchor = None;
                ui.reset_scroll();
            }
            true
        } else {
            false
        }
    }

    fn insert_str_focused_text(&mut self, text: &str) -> bool {
        let Some(ui) = &mut self.ui else {
            return false;
        };
        let replace = ui.text_selected_all;
        ui.text_selected_all = false;
        if ui.palette_open {
            if replace {
                ui.palette_input.clear();
            }
            ui.palette_input.push_str(text);
            ui.palette_selected = 0;
            true
        } else if ui.run_modal_open && ui.run_input_focused {
            if replace {
                ui.run_input.clear();
            }
            ui.run_input.push_str(text);
            true
        } else if ui.rule_input_focused {
            if replace {
                ui.rule_input.clear();
            }
            ui.rule_input.push_str(text);
            true
        } else if ui.custom_accent_focused {
            if replace {
                ui.custom_accent_input.clear();
            }
            for c in text.chars() {
                if ui.custom_accent_input.len() < 7 && (c == '#' || c.is_ascii_hexdigit()) {
                    ui.custom_accent_input.push(c.to_ascii_uppercase());
                }
            }
            true
        } else if ui.hunter_file_focused {
            if replace {
                ui.hunter_file_input.clear();
            }
            ui.hunter_file_input.push_str(text);
            true
        } else if ui.hunter_port_focused {
            if replace {
                ui.hunter_port_input.clear();
            }
            ui.hunter_port_input.push_str(text);
            ui.reset_scroll();
            true
        } else if ui.search_focused {
            ui.sync_search_caret_bounds(&self.state.search_query);
            let (s0, s1) = if replace {
                (0, self.state.search_query.len())
            } else {
                ui.search_selection_range(self.state.search_query.len())
                    .unwrap_or((ui.search_caret, ui.search_caret))
            };
            self.state.search_query.replace_range(s0..s1, text);
            ui.search_caret = s0 + text.len();
            ui.search_sel_anchor = None;
            ui.reset_scroll();
            true
        } else {
            false
        }
    }

    fn insert_char_focused_text(&mut self, ch: char) -> bool {
        let Some(ui) = &mut self.ui else {
            return false;
        };
        let replace = ui.text_selected_all;
        ui.text_selected_all = false;
        if ui.palette_open {
            if replace {
                ui.palette_input.clear();
            }
            ui.palette_input.push(ch);
            ui.palette_selected = 0;
            true
        } else if ui.run_modal_open && ui.run_input_focused {
            if replace {
                ui.run_input.clear();
            }
            ui.run_input.push(ch);
            true
        } else if ui.rule_input_focused {
            if replace {
                ui.rule_input.clear();
            }
            ui.rule_input.push(ch);
            true
        } else if ui.custom_accent_focused {
            if replace {
                ui.custom_accent_input.clear();
            }
            if ui.custom_accent_input.len() < 7 && (ch == '#' || ch.is_ascii_hexdigit()) {
                ui.custom_accent_input.push(ch.to_ascii_uppercase());
                true
            } else {
                false
            }
        } else if ui.hunter_file_focused {
            if replace {
                ui.hunter_file_input.clear();
            }
            ui.hunter_file_input.push(ch);
            true
        } else if ui.hunter_port_focused {
            if replace {
                ui.hunter_port_input.clear();
            }
            ui.hunter_port_input.push(ch);
            ui.reset_scroll();
            true
        } else if ui.search_focused {
            ui.sync_search_caret_bounds(&self.state.search_query);
            let (s0, s1) = if replace {
                (0, self.state.search_query.len())
            } else {
                ui.search_selection_range(self.state.search_query.len())
                    .unwrap_or((ui.search_caret, ui.search_caret))
            };
            let mut enc = [0u8; 4];
            let s = ch.encode_utf8(&mut enc);
            self.state.search_query.replace_range(s0..s1, s);
            ui.search_caret = s0 + s.len();
            ui.search_sel_anchor = None;
            ui.reset_scroll();
            true
        } else {
            false
        }
    }
}

impl WindowHandler for VeltApp {
    fn on_create(&mut self, hwnd: HWND, dpi: u32) {
        self.hwnd = Some(hwnd);
        self.dpi = dpi;
        self.pill_shared.borrow_mut().main_hwnd = Some(hwnd);
        let settings_copy = {
            let mut st = self.pill_shared.borrow_mut();
            let accent = AccentColor::from_u8(st.settings.accent_color);
            let mode = if st.settings.theme_dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            };
            st.theme = Theme::with_custom_accent(mode, accent, st.settings.custom_accent_hex);
            st.settings.clone()
        };
        let startup_on = is_run_at_startup();
        self.pill_shared.borrow_mut().settings.launch_at_startup = startup_on;
        if settings_copy.always_on_top {
            set_window_topmost(hwnd, true);
        }
        match VeltUi::new_with_font_scale(dpi, settings_copy.font_scale_pct) {
            Ok(mut ui) => {
                let accent = AccentColor::from_u8(settings_copy.accent_color);
                let mode = if settings_copy.theme_dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                };
                ui.set_custom_accent(accent, settings_copy.custom_accent_hex);
                ui.theme = Theme::with_custom_accent(mode, accent, settings_copy.custom_accent_hex);
                ui.row_density = settings_copy.row_density;
                ui.sample_interval_ms = settings_copy.sample_interval_ms;
                ui.cpu_use_utility = settings_copy.cpu_use_utility;
                self.state
                    .select_net_adapter(settings_copy.selected_net_adapter_luid);
                ui.close_behavior = settings_copy.close_behavior;
                ui.always_on_top = settings_copy.always_on_top;
                ui.auto_check_update = settings_copy.auto_check_update;
                ui.auto_update = settings_copy.auto_update;
                ui.default_tab = settings_copy.default_tab;
                ui.tray_icon_style = settings_copy.tray_icon_style;
                ui.is_maximized = is_window_maximized(hwnd);
                ui.launch_at_startup = startup_on;
                ui.floating_pill_enabled = settings_copy.floating_pill_enabled;
                ui.floating_pill_style = settings_copy.floating_pill_style;
                ui.floating_pill_opacity = settings_copy.floating_pill_opacity;
                ui.floating_pill_show_cpu = settings_copy.floating_pill_show_cpu;
                ui.floating_pill_show_mem = settings_copy.floating_pill_show_mem;
                ui.floating_pill_show_net = settings_copy.floating_pill_show_net;
                ui.floating_pill_show_gpu = settings_copy.floating_pill_show_gpu;
                ui.floating_pill_show_bars = settings_copy.floating_pill_show_bars;
                ui.floating_pill_locked = settings_copy.floating_pill_locked;
                ui.floating_pill_snap_edge = settings_copy.floating_pill_snap_edge;
                ui.floating_pill_auto_hide_fullscreen =
                    settings_copy.floating_pill_auto_hide_fullscreen;
                ui.dock_to_taskbar = settings_copy.dock_to_taskbar;
                ui.pill_taskbar_side =
                    u8::from(settings_copy.pill_taskbar_side == TaskbarDockSide::Right);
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
        self.start_workers(hwnd.0 as isize);
        self.refresh_tab_data();
        self.restart_collector(settings_copy.sample_interval_ms);
        if settings_copy.auto_check_update {
            self.spawn_update_check(hwnd.0 as isize, 4);
        }
        let (tx, rx) = mpsc::channel::<String>();
        let ready = self.icon_ready.clone();
        let raw_hwnd = hwnd.0 as isize;
        std::thread::spawn(move || {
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
        });
        self.icon_tx = Some(tx);
    }

    fn on_paint(&mut self, hwnd: HWND) {
        let pill_settings = self.pill_shared.borrow().settings.clone();
        if let Some(ui) = &mut self.ui {
            ui.floating_pill_enabled = pill_settings.floating_pill_enabled;
            ui.floating_pill_style = pill_settings.floating_pill_style;
            ui.floating_pill_opacity = pill_settings.floating_pill_opacity;
            ui.floating_pill_locked = pill_settings.floating_pill_locked;
            ui.dock_to_taskbar = pill_settings.dock_to_taskbar;
            ui.pill_taskbar_side =
                u8::from(pill_settings.pill_taskbar_side == TaskbarDockSide::Right);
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
                if self.icon_queued.insert(path.to_lowercase()) {
                    let _ = tx.send(path);
                }
            }
        }
        if let Some(old_pid) = self.takeover_pid.take()
            && let Some(guard) = close_and_wait_takeover(old_pid)
        {
            self.instance_guard = Some(guard);
        }
        if self.post_first_paint_pending {
            self.post_first_paint_pending = false;
            post_deferred_init(hwnd.0 as isize);
        }
    }

    fn on_deferred_init(&mut self, hwnd: HWND) {
        let pill_cfg = self.pill_shared.borrow().settings.clone();
        if let Some(ui) = &mut self.ui {
            ui.memory_overview = query_memory_overview();
            ui.mem_clean_logs = load_clean_history();
            if let Some(latest) = ui.mem_clean_logs.first() {
                ui.mem_last_freed_bytes = Some(latest.freed_bytes);
            }
            ui.rules = load_rules();
            self.rules = ui.rules.clone().into();
        }
        if pill_cfg.floating_pill_enabled
            && let Some(ph) = self.ensure_pill_created()
        {
            let hide_fs =
                pill_cfg.floating_pill_auto_hide_fullscreen && is_foreground_fullscreen(hwnd, ph);
            set_pill_visible(ph, !hide_fs);
        }
        if let Some(snap) = &self.state.latest
            && !self.rules.is_empty()
            && let Some(tx) = self.pill_shared.borrow().maintenance.as_ref()
        {
            let _ = tx.send(Maintenance::Snapshot(snap.clone(), self.rules.clone()));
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
        }
        if !focused {
            self.sync_ctrl_freeze(hwnd, false);
        }
        self.sync_caret_timer(hwnd, focused);
        invalidate(hwnd);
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
            if let Some(pid) = self.ui.as_ref().and_then(|ui| ui.context_process_pid()) {
                self.state.selected_pid = Some(pid);
                if self.state.mode == ViewMode::Pro {
                    self.refresh_selected_detail();
                }
            }
            self.ensure_animating(hwnd);
        }
        invalidate(hwnd);
    }

    fn on_mouse_down(&mut self, hwnd: HWND, x: f32, y: f32) {
        if let Some(ui) = &mut self.ui {
            ui.mouse_down = true;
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
            ui.search_focused = matches!(action, UiAction::FocusSearch | UiAction::ClearSearch);
            ui.rule_input_focused = action == UiAction::FocusRuleInput;
            ui.custom_accent_focused = action == UiAction::FocusCustomAccentInput;
            if action != UiAction::FocusHunterInput {
                ui.hunter_file_focused = false;
                ui.hunter_port_focused = false;
            }
            if ui.run_modal_open {
                ui.run_input_focused = action == UiAction::FocusRunInput;
            }
            ui.text_selected_all = false;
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
        match action {
            UiAction::None | UiAction::CloseContextMenu => {}
            UiAction::SelectTab(tab) => self.select_tab(tab),
            UiAction::SelectMetric(metric) => {
                if let Some(ui) = &mut self.ui {
                    ui.active_metric = metric;
                    ui.reset_scroll();
                }
            }
            UiAction::JumpPerfMetric(metric) => {
                self.select_tab(ActiveTab::Performance);
                if let Some(ui) = &mut self.ui {
                    ui.active_metric = metric;
                    ui.reset_scroll();
                }
            }
            UiAction::SetMode(mode) => {
                self.state.mode = mode;
                if let Some(ui) = &mut self.ui {
                    ui.drawer_open = mode == ViewMode::Pro;
                }
                self.clear_selection_if_hidden();
                self.refresh_selected_detail();
            }
            UiAction::SetFilter(filter) => {
                self.state.filter = filter;
                if let Some(ui) = &mut self.ui {
                    ui.reset_scroll();
                }
                self.clear_selection_if_hidden();
            }
            UiAction::ToggleTreeView => {
                self.state.tree_view = !self.state.tree_view;
                if let Some(ui) = &mut self.ui {
                    ui.reset_scroll();
                }
            }
            UiAction::ToggleCategory(category) => {
                self.state.toggle_category_collapsed(category);
                self.clear_selection_if_hidden();
            }
            UiAction::ToggleCpuGrid => {
                if let Some(ui) = &mut self.ui {
                    ui.cpu_grid_mode = !ui.cpu_grid_mode;
                    ui.reset_scroll();
                }
            }
            UiAction::SetCpuGrid(grid) => {
                if let Some(ui) = &mut self.ui {
                    if ui.cpu_grid_mode != grid {
                        ui.trigger_tab_fade();
                    }
                    ui.cpu_grid_mode = grid;
                    ui.reset_scroll();
                }
            }
            UiAction::SetHunterMode(mode) => {
                if let Some(ui) = &mut self.ui {
                    if ui.hunter_mode != mode {
                        ui.trigger_tab_fade();
                    }
                    ui.hunter_mode = mode;
                    ui.hunter_file_focused = false;
                    ui.hunter_port_focused = false;
                    ui.reset_scroll();
                }
            }
            UiAction::FocusHunterInput => {
                if let Some(ui) = &mut self.ui {
                    match ui.hunter_mode {
                        HunterMode::File => {
                            ui.hunter_file_focused = true;
                            ui.hunter_port_focused = false;
                        }
                        HunterMode::Port => {
                            ui.hunter_port_focused = true;
                            ui.hunter_file_focused = false;
                        }
                    }
                }
            }
            UiAction::RunHunterFileCheck => {
                let path = self
                    .ui
                    .as_ref()
                    .map(|u| u.hunter_file_input.clone())
                    .unwrap_or_default();
                if path.trim().is_empty() {
                    if let Some(ui) = &mut self.ui {
                        ui.show_toast("请输入或拖入文件/目录路径");
                    }
                } else {
                    self.inspect_file_locks(&path);
                }
            }
            UiAction::ClearHunterFile => {
                if let Some(worker) = &self.locker_worker {
                    worker.cancel();
                }
                if let Some(ui) = &mut self.ui {
                    ui.hunter_file_input.clear();
                    ui.hunter_queried_path = None;
                    ui.hunter_selected_summary = None;
                    ui.hunter_lockers.clear();
                    ui.hunter_error = None;
                    ui.text_selected_all = false;
                    ui.reset_scroll();
                }
            }
            UiAction::PickHunterFiles => {
                let files = pick_files_dialog(hwnd);
                if !files.is_empty() {
                    self.inspect_lock_paths(&files);
                }
            }
            UiAction::PickHunterFolder => {
                if let Some(folder) = pick_folder_dialog(hwnd) {
                    self.inspect_lock_paths(&[folder]);
                }
            }
            UiAction::RunHunterPortQuery => {
                if let Some(ui) = &mut self.ui {
                    ui.hunter_port_focused = false;
                    ui.reset_scroll();
                    let cnt = ui.hunter_filtered_ports(&self.state).len();
                    ui.show_toast(format!("匹配到 {cnt} 个端口"));
                }
            }
            UiAction::SelectQuickPort(port) => {
                if let Some(ui) = &mut self.ui {
                    ui.hunter_mode = HunterMode::Port;
                    ui.hunter_port_input = format!(":{port}");
                    ui.hunter_port_focused = false;
                    ui.reset_scroll();
                }
            }
            UiAction::ClearHunterPort => {
                if let Some(ui) = &mut self.ui {
                    ui.hunter_port_input.clear();
                    ui.text_selected_all = false;
                    ui.reset_scroll();
                }
            }
            UiAction::CopyHunterPortAddress(ref key) => {
                let target = self
                    .state
                    .latest
                    .as_ref()
                    .and_then(|s| s.ports.iter().find(|p| key.matches(p)))
                    .map(|p| format!("{}:{}", p.local_addr, p.local_port));
                match target {
                    Some(addr) => {
                        let ok = !addr.is_empty() && copy_to_clipboard(hwnd, &addr);
                        if let Some(ui) = &mut self.ui {
                            ui.show_toast(if ok {
                                "已复制本地地址"
                            } else {
                                "复制失败"
                            });
                        }
                    }
                    None => {
                        if let Some(ui) = &mut self.ui {
                            ui.show_toast("未找到目标端口条目（列表已更新）");
                        }
                    }
                }
            }
            UiAction::CycleSort => {
                let next = match self.state.sort {
                    SortColumn::Memory => SortColumn::Cpu,
                    SortColumn::Cpu => SortColumn::Name,
                    _ => SortColumn::Memory,
                };
                self.state.sort = next;
                self.state.sort_asc = next.default_asc();
                self.state.view_rev = self.state.view_rev.wrapping_add(1);
            }
            UiAction::SortBy(col) => {
                self.state.toggle_sort(col);
            }
            UiAction::TogglePause => {
                self.state.paused = !self.state.paused;
            }
            UiAction::SelectProcess(pid) => {
                self.state.selected_pid = Some(pid);
                if let Some(ui) = &mut self.ui {
                    ui.reset_drawer_scroll();
                }
                self.refresh_selected_detail();
            }
            UiAction::ToggleExpandPid(pid) => {
                if self.state.tree_view {
                    self.state.toggle_tree_node(pid);
                } else if let Some(name) = self
                    .state
                    .latest
                    .as_ref()
                    .and_then(|s| s.processes.iter().find(|p| p.pid == pid))
                    .map(|p| p.name.clone())
                {
                    self.state.toggle_group_expanded(&name);
                }
            }
            UiAction::SetDrawerTab(dt) => {
                self.state.drawer_tab = dt;
                if let Some(ui) = &mut self.ui {
                    ui.reset_drawer_scroll();
                }
                self.refresh_selected_detail();
            }
            UiAction::SuspendThread(tid) => {
                let msg = match suspend_thread(tid) {
                    Ok(()) => format!("已暂停线程 TID {tid}"),
                    Err(e) => format!("暂停线程失败: {e}"),
                };
                if let Some(ui) = &mut self.ui {
                    ui.show_toast(msg);
                }
                self.refresh_selected_detail();
            }
            UiAction::ResumeThread(tid) => {
                let msg = match resume_thread(tid) {
                    Ok(()) => format!("已恢复线程 TID {tid}"),
                    Err(e) => format!("恢复线程失败: {e}"),
                };
                if let Some(ui) = &mut self.ui {
                    ui.show_toast(msg);
                }
                self.refresh_selected_detail();
            }
            UiAction::CloseDrawer => {
                if let Some(ui) = &mut self.ui {
                    ui.drawer_open = false;
                }
                self.detail_request = None;
            }
            UiAction::ToggleDrawer => {
                let opened = if let Some(ui) = &mut self.ui {
                    ui.drawer_open = !ui.drawer_open;
                    ui.drawer_open
                } else {
                    false
                };
                if opened {
                    self.refresh_selected_detail();
                } else {
                    self.detail_request = None;
                }
            }
            UiAction::FocusCustomAccentInput => {}
            UiAction::JumpSettingsSection(idx) => {
                if let Some(ui) = &mut self.ui {
                    ui.set_settings_category(idx);
                }
            }
            UiAction::ApplyCustomAccent => {
                let raw = self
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
                    let dark = self.pill_shared.borrow().settings.theme_dark;
                    let mode = if dark {
                        ThemeMode::Dark
                    } else {
                        ThemeMode::Light
                    };
                    let theme = Theme::with_custom_accent(mode, AccentColor::Custom, Some(hex));
                    {
                        let mut st = self.pill_shared.borrow_mut();
                        st.theme = theme;
                        st.settings.accent_color = AccentColor::Custom as u8;
                        st.settings.custom_accent_hex = Some(hex);
                        let _ = save_settings(&st.settings);
                    }
                    if let Some(ph) = self.pill_shared.borrow().pill_hwnd {
                        invalidate(ph);
                    }
                    if let Some(sh) = self.pill_shared.borrow().pill_hwnd_secondary {
                        invalidate(sh);
                    }
                    if let Some(ui) = &mut self.ui {
                        ui.set_custom_accent(AccentColor::Custom, Some(hex));
                        ui.custom_accent_focused = false;
                        ui.show_toast(format!("已应用自定义主题色 #{hex:06X}"));
                    }
                } else if let Some(ui) = &mut self.ui {
                    ui.show_toast("请输入 6 位十六进制色值，例如 #3B82F6");
                }
            }
            UiAction::OpenProInspectorPid(pid) => {
                self.state.selected_pid = Some(pid);
                self.state.mode = ViewMode::Pro;
                if let Some(ui) = &mut self.ui {
                    ui.drawer_open = true;
                    ui.set_active_tab(ActiveTab::Processes);
                    ui.reset_drawer_scroll();
                }
                self.refresh_selected_detail();
            }
            UiAction::ToggleSuspendSelected => {
                if let Some(pid) = self.state.selected_pid {
                    self.toggle_suspend_pid(pid);
                }
            }
            UiAction::ToggleSuspendPid(pid) => {
                self.toggle_suspend_pid(pid);
            }
            UiAction::OpenSelectedLocation => {
                if let Some(pid) = self.state.selected_pid {
                    let path = self.process_exe_path(pid);
                    self.run_task(move || {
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
                let path = self.process_exe_path(pid);
                self.run_task(move || {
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
                let path = self.process_exe_path(pid);
                if path.is_empty() {
                    if let Some(worker) = &self.copy_path_worker {
                        worker.request(pid);
                    }
                } else {
                    if let Some(worker) = &self.copy_path_worker {
                        worker.cancel();
                    }
                    let ok = copy_to_clipboard(hwnd, &path);
                    if let Some(ui) = &mut self.ui {
                        ui.show_toast(if ok {
                            "已复制进程路径"
                        } else {
                            "复制失败"
                        });
                    }
                }
            }
            UiAction::CopyProcessSha256Pid(pid) => {
                let path = self.process_exe_path(pid);
                let clip_slot = self.pending_clipboard.clone();
                self.run_task(move || {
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
                let path = self.process_exe_path(pid);
                self.run_task(move || {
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
                if let Some(ui) = &mut self.ui {
                    ui.show_toast(if ok {
                        format!("已复制 PID {pid}")
                    } else {
                        "复制失败".to_owned()
                    });
                }
            }
            UiAction::SetEfficiencyModePid(pid, enabled) => {
                self.run_task(move || match set_efficiency_mode(pid, enabled) {
                    Ok(()) => format!(
                        "PID {pid} {}",
                        if enabled {
                            "已开启效率模式 (EcoQoS)"
                        } else {
                            "已关闭效率模式"
                        }
                    ),
                    Err(e) => format!("设置效率模式失败: {e}"),
                });
            }
            UiAction::EmptyWorkingSetPid(pid) => {
                self.run_task(move || match empty_working_set(pid) {
                    Ok(()) => format!("已清理 PID {pid} 闲置工作集"),
                    Err(e) => format!("内存瘦身失败: {e}"),
                });
            }
            UiAction::WriteMinidumpPid(pid) => {
                let name = self
                    .state
                    .latest
                    .as_ref()
                    .and_then(|s| s.processes.iter().find(|p| p.pid == pid))
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| "process".to_owned());
                if let Some(ui) = &mut self.ui {
                    ui.show_toast(format!("正在为 PID {pid} 生成转储..."));
                }
                let toast_slot = self.pending_toast.clone();
                let raw_hwnd = hwnd.0 as isize;
                std::thread::spawn(move || {
                    let path = default_minidump_path(&name, pid);
                    let msg = match write_minidump(pid, &path) {
                        Ok(()) => {
                            let _ = open_file_location(&path.to_string_lossy());
                            format!(
                                "已生成转储: {}",
                                path.file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("dump.dmp")
                            )
                        }
                        Err(e) => format!("创建转储失败: {e}"),
                    };
                    if let Ok(mut g) = toast_slot.lock() {
                        *g = Some(msg);
                    }
                    post_snapshot_ready(raw_hwnd);
                });
            }
            UiAction::AnalyzeWaitChainPid(pid) => {
                if let Some(ui) = &mut self.ui {
                    ui.show_toast(format!("正在分析 PID {pid} 等待链..."));
                }
                if let Some(worker) = &self.wait_worker {
                    worker.request(pid);
                }
            }

            UiAction::CloseWaitChainModal => {
                if let Some(worker) = &self.wait_worker {
                    worker.cancel();
                }
                if let Some(ui) = &mut self.ui {
                    ui.wait_chain_modal = None;
                }
            }
            UiAction::EndSelected => {
                if let Some(pid) = self.state.selected_pid {
                    if self.is_pid_visible(pid) {
                        self.terminate_pid_with_toast(pid);
                    } else {
                        self.clear_selection_if_hidden();
                    }
                }
            }
            UiAction::EndProcessPid(pid) => {
                self.terminate_pid_with_toast(pid);
            }
            UiAction::EndTreeSelected => {
                if let (Some(pid), Some(snap)) =
                    (self.state.selected_pid, self.state.latest.clone())
                {
                    if self.is_pid_visible(pid) {
                        self.run_task(move || match terminate_process_tree(pid, &snap.processes) {
                            Ok(n) => format!("已结束进程树 ({n} 个进程)"),
                            Err(e) => format!("结束进程树失败: {e}"),
                        });
                    } else {
                        self.clear_selection_if_hidden();
                    }
                }
            }
            UiAction::KillProcessTreePid(pid) => {
                if let Some(snap) = self.state.latest.clone() {
                    self.run_task(move || match terminate_process_tree(pid, &snap.processes) {
                        Ok(n) => format!("已结束进程树 ({n} 个进程)"),
                        Err(e) => format!("结束进程树失败: {e}"),
                    });
                }
            }
            UiAction::JumpToPpid(ppid) => {
                if self.state.reveal_process(ppid) {
                    if let Some(ui) = &mut self.ui {
                        ui.scroll_to_pid(&self.state, ppid);
                    }
                    self.refresh_selected_detail();
                } else if let Some(ui) = &mut self.ui {
                    ui.show_toast(format!("父进程 PID {ppid} 已退出"));
                }
            }
            UiAction::SetPrioritySelected(class) => {
                if let Some(pid) = self.state.selected_pid {
                    let msg = match set_process_priority(pid, class) {
                        Ok(()) => {
                            self.detail_request = None;
                            self.refresh_selected_detail();
                            format!("已更新 PID {pid} 优先级")
                        }
                        Err(e) => format!("修改优先级失败: {e}"),
                    };
                    if let Some(ui) = &mut self.ui {
                        ui.show_toast(msg);
                    }
                }
            }
            UiAction::SetProcessPriorityPid(pid, class) => {
                let msg = match set_process_priority(pid, class) {
                    Ok(()) => {
                        if self.state.selected_pid == Some(pid) {
                            self.detail_request = None;
                            self.refresh_selected_detail();
                        }
                        format!("已更新 PID {pid} 优先级")
                    }
                    Err(e) => format!("修改优先级失败: {e}"),
                };
                if let Some(ui) = &mut self.ui {
                    ui.show_toast(msg);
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
                                self.detail_request = None;
                                self.refresh_selected_detail();
                                format!("已更新 PID {pid} 亲和性")
                            }
                            Err(e) => format!("绑核失败: {e}"),
                        }
                    };
                    if let Some(ui) = &mut self.ui {
                        ui.show_toast(msg);
                    }
                }
            }
            UiAction::SetAffinityPreset(preset) => {
                if let Some(pid) = self.state.selected_pid {
                    let sys_mask = self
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
                        let msg = match set_process_affinity(pid, target_mask) {
                            Ok(()) => {
                                self.detail_request = None;
                                self.refresh_selected_detail();
                                format!("已应用 PID {pid} 亲和性预设")
                            }
                            Err(e) => format!("绑核失败: {e}"),
                        };
                        if let Some(ui) = &mut self.ui {
                            ui.show_toast(msg);
                        }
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
                    "已复制命令行"
                } else {
                    "无可用命令行可复制"
                };
                if let Some(ui) = &mut self.ui {
                    ui.show_toast(msg);
                }
            }
            UiAction::ToggleStartup(ref id) => {
                let item = self
                    .ui
                    .as_ref()
                    .and_then(|u| u.startups.iter().find(|s| s.id.as_str() == id.as_ref()))
                    .cloned();
                if let Some(item) = item {
                    let target = !item.enabled;
                    let takeover_args = format_takeover_args(
                        std::process::id(),
                        get_window_bounds(hwnd),
                        self.ui
                            .as_ref()
                            .map(|u| u.active_tab.nav_index() as u8)
                            .unwrap_or(0),
                    );
                    let slot = self.pending_services.clone();
                    self.run_task(move || match set_startup_enabled(&item, target) {
                        Ok(()) => {
                            if let Ok(mut slot) = slot.lock() {
                                *slot = Some(());
                            }
                            format!("{} {}", item.name, if target { "已启用" } else { "已禁用" })
                        }
                        Err(CoreError::AccessDenied) => {
                            if relaunch_elevated_with_args(&takeover_args) {
                                "系统启动项需管理员权限，已请求 UAC".to_string()
                            } else {
                                "需要管理员权限才能修改此启动项".to_string()
                            }
                        }
                        Err(e) => format!("修改启动项失败: {e}"),
                    });
                } else if let Some(ui) = &mut self.ui {
                    ui.show_toast("未找到目标启动项（列表已更新）");
                }
            }
            UiAction::AddStartupItem => {
                if let Some(path) = pick_startup_file_dialog(hwnd) {
                    let slot = self.pending_services.clone();
                    self.run_task(move || match add_startup_item(&path, None) {
                        Ok(name) => {
                            if let Ok(mut slot) = slot.lock() {
                                *slot = Some(());
                            }
                            format!("已添加启动项: {name}")
                        }
                        Err(e) => format!("添加启动项失败: {e}"),
                    });
                }
            }
            UiAction::DeleteStartupItem(ref id) => {
                let item = self
                    .ui
                    .as_ref()
                    .and_then(|u| u.startups.iter().find(|s| s.id.as_str() == id.as_ref()))
                    .cloned();
                if let Some(item) = item {
                    let slot = self.pending_services.clone();
                    self.run_task(move || match remove_startup_item(&item) {
                        Ok(()) => {
                            if let Ok(mut slot) = slot.lock() {
                                *slot = Some(());
                            }
                            format!("已删除启动项: {}", item.name)
                        }
                        Err(e) => format!("删除启动项失败: {e}"),
                    });
                } else if let Some(ui) = &mut self.ui {
                    ui.show_toast("未找到目标启动项（列表已更新）");
                }
            }
            UiAction::OpenStartupLocation(ref id) => {
                let exe = self
                    .ui
                    .as_ref()
                    .and_then(|u| u.startups.iter().find(|s| s.id.as_str() == id.as_ref()))
                    .map(|s| extract_exe_from_cmd(&s.command));
                match exe {
                    Some(exe) => {
                        self.run_task(move || {
                            let ok = open_file_location(&exe);
                            (if ok {
                                "已在资源管理器中定位"
                            } else {
                                "无法打开启动项位置"
                            })
                            .to_owned()
                        });
                    }
                    None => {
                        if let Some(ui) = &mut self.ui {
                            ui.show_toast("未找到目标启动项（列表已更新）");
                        }
                    }
                }
            }
            UiAction::CopyStartupCommand(ref id) => {
                let cmd = self
                    .ui
                    .as_ref()
                    .and_then(|u| u.startups.iter().find(|s| s.id.as_str() == id.as_ref()))
                    .map(|s| s.command.clone());
                match cmd {
                    Some(cmd) => {
                        let ok = !cmd.is_empty() && copy_to_clipboard(hwnd, &cmd);
                        if let Some(ui) = &mut self.ui {
                            ui.show_toast(if ok {
                                "已复制启动命令"
                            } else {
                                "复制失败"
                            });
                        }
                    }
                    None => {
                        if let Some(ui) = &mut self.ui {
                            ui.show_toast("未找到目标启动项（列表已更新）");
                        }
                    }
                }
            }
            UiAction::DisconnectSession(sid) => {
                let slot = self.pending_services.clone();
                self.run_task(move || {
                    let result = disconnect_session(sid);
                    if let Ok(mut slot) = slot.lock() {
                        *slot = Some(());
                    }
                    match result {
                        Ok(()) => format!("已断开会话 {sid}"),
                        Err(e) => format!("断开失败: {e}"),
                    }
                });
            }
            UiAction::LogoffSession(sid) => {
                let slot = self.pending_services.clone();
                self.run_task(move || {
                    let result = logoff_session(sid);
                    if let Ok(mut slot) = slot.lock() {
                        *slot = Some(());
                    }
                    match result {
                        Ok(()) => format!("已注销会话 {sid}"),
                        Err(e) => format!("注销失败: {e}"),
                    }
                });
            }
            UiAction::ToggleService(ref name) => {
                if let Some(svc) = self
                    .ui
                    .as_ref()
                    .and_then(|u| u.services.iter().find(|s| s.name.as_str() == name.as_ref()))
                    .cloned()
                {
                    let slot = self.pending_services.clone();
                    self.run_task(move || {
                        let result = if svc.status == velt_core::ServiceStatus::Running {
                            stop_service(&svc.name)
                        } else {
                            start_service(&svc.name)
                        };
                        if let Ok(mut slot) = slot.lock() {
                            *slot = Some(());
                        }
                        match result {
                            Ok(()) => format!(
                                "服务 {} {}",
                                svc.name,
                                if svc.status == velt_core::ServiceStatus::Running {
                                    "已停止"
                                } else {
                                    "已启动"
                                }
                            ),
                            Err(e) => format!("服务操作失败: {e}"),
                        }
                    });
                } else if let Some(ui) = &mut self.ui {
                    ui.show_toast("未找到目标服务（列表已更新）");
                }
            }
            UiAction::RestartService(ref name) => {
                let svc = self
                    .ui
                    .as_ref()
                    .and_then(|u| u.services.iter().find(|s| s.name.as_str() == name.as_ref()))
                    .cloned();
                if let Some(svc) = svc {
                    if let Some(ui) = &mut self.ui {
                        ui.show_toast(format!("正在重启服务 {}...", svc.name));
                    }
                    let toast_slot = self.pending_toast.clone();
                    let svc_slot = self.pending_services.clone();
                    let raw_hwnd = hwnd.0 as isize;
                    std::thread::spawn(move || {
                        let msg = match restart_service(&svc.name) {
                            Ok(()) => {
                                if let Ok(mut g) = svc_slot.lock() {
                                    *g = Some(());
                                }
                                format!("已重启服务 {}", svc.name)
                            }
                            Err(CoreError::AccessDenied) => "需要管理员权限重启服务".to_owned(),
                            Err(e) => format!("重启失败: {e}"),
                        };
                        if let Ok(mut g) = toast_slot.lock() {
                            *g = Some(msg);
                        }
                        post_snapshot_ready(raw_hwnd);
                    });
                } else if let Some(ui) = &mut self.ui {
                    ui.show_toast("未找到目标服务（列表已更新）");
                }
            }
            UiAction::CopyServiceName(ref name) => {
                let svc_name = self
                    .ui
                    .as_ref()
                    .and_then(|u| u.services.iter().find(|s| s.name.as_str() == name.as_ref()))
                    .map(|s| s.name.clone());
                match svc_name {
                    Some(svc_name) => {
                        let ok = !svc_name.is_empty() && copy_to_clipboard(hwnd, &svc_name);
                        if let Some(ui) = &mut self.ui {
                            ui.show_toast(if ok {
                                "已复制服务名"
                            } else {
                                "复制失败"
                            });
                        }
                    }
                    None => {
                        if let Some(ui) = &mut self.ui {
                            ui.show_toast("未找到目标服务（列表已更新）");
                        }
                    }
                }
            }
            UiAction::LocatePortPid(pid) => {
                self.state.selected_pid = Some(pid);
                self.state.mode = ViewMode::Pro;
                self.state.search_query.clear();
                if let Some(ui) = &mut self.ui {
                    ui.drawer_open = true;
                    ui.set_active_tab(ActiveTab::Processes);
                    ui.reset_scroll();
                    ui.show_toast(format!("已定位 PID {pid}"));
                }
                self.refresh_selected_detail();
            }
            UiAction::KillPortPid(pid) => {
                self.terminate_pid_with_toast(pid);
            }
            UiAction::SetThemeDark(dark) => {
                let accent = AccentColor::from_u8(self.pill_shared.borrow().settings.accent_color);
                let mode = if dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                };
                let theme = Theme::with_accent(mode, accent);
                {
                    let mut st = self.pill_shared.borrow_mut();
                    st.theme = theme;
                    st.settings.theme_dark = dark;
                    let _ = save_settings(&st.settings);
                }
                if let Some(ph) = self.pill_shared.borrow().pill_hwnd {
                    invalidate(ph);
                }
                if let Some(ui) = &mut self.ui {
                    ui.theme = theme;
                }
            }
            UiAction::SetAccentColor(v) => {
                let accent = AccentColor::from_u8(v);
                let dark = self.pill_shared.borrow().settings.theme_dark;
                let mode = if dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                };
                let theme = Theme::with_accent(mode, accent);
                {
                    let mut st = self.pill_shared.borrow_mut();
                    st.theme = theme;
                    st.settings.accent_color = v;
                    let _ = save_settings(&st.settings);
                }
                if let Some(ph) = self.pill_shared.borrow().pill_hwnd {
                    invalidate(ph);
                }
                if let Some(sh) = self.pill_shared.borrow().pill_hwnd_secondary {
                    invalidate(sh);
                }
                if let Some(ui) = &mut self.ui {
                    ui.set_accent_color(accent);
                }
            }
            UiAction::SetRowDensity(v) => {
                {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.row_density = v;
                    let _ = save_settings(&st.settings);
                }
                if let Some(ui) = &mut self.ui {
                    ui.row_density = v;
                }
            }
            UiAction::SetFontScalePct(pct) => {
                {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.font_scale_pct = pct;
                    let _ = save_settings(&st.settings);
                }
                if let Some(ui) = &mut self.ui {
                    ui.set_font_scale_pct(pct);
                }
            }
            UiAction::SetSampleInterval(ms) => {
                {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.sample_interval_ms = ms;
                    let _ = save_settings(&st.settings);
                }
                if let Some(ui) = &mut self.ui {
                    ui.sample_interval_ms = ms;
                    ui.show_toast(format!("刷新频率已设为 {ms} ms"));
                }
                self.restart_collector(ms);
            }
            UiAction::SelectNetAdapter(luid) => {
                {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.selected_net_adapter_luid = luid;
                    let _ = save_settings(&st.settings);
                }
                let label = if let Some(target) = luid {
                    self.state
                        .latest
                        .as_ref()
                        .and_then(|s| s.summary.net_adapters.iter().find(|a| a.luid == target))
                        .map(|a| a.name.clone())
                        .unwrap_or_else(|| "所选网卡".to_owned())
                } else {
                    "全部活动网卡".to_owned()
                };
                self.state.select_net_adapter(luid);
                if let Some(collector) = &self.collector {
                    collector.set_net_adapter(luid);
                }
                if let Some(ui) = &mut self.ui {
                    ui.show_toast(format!("网络监控已切换为: {label}"));
                }
                self.ensure_animating(hwnd);
            }
            UiAction::SelectGpu(luid) => {
                self.state.select_gpu(luid);
                self.ensure_animating(hwnd);
            }
            UiAction::SelectDisk(disk_idx) => {
                let instance = disk_idx.and_then(|idx| {
                    self.state
                        .latest
                        .as_ref()
                        .and_then(|s| s.summary.disks.get(idx))
                        .map(|d| d.instance.clone())
                });
                self.state.select_disk(instance);
                self.ensure_animating(hwnd);
            }
            UiAction::SetCloseBehavior(behavior) => {
                {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.close_behavior = behavior;
                    let _ = save_settings(&st.settings);
                }
                if let Some(ui) = &mut self.ui {
                    ui.close_behavior = behavior;
                }
            }
            UiAction::CloseModalCancel => {
                if let Some(ui) = &mut self.ui {
                    ui.dismiss_close_modal();
                }
            }
            UiAction::CloseModalToggleRemember => {
                if let Some(ui) = &mut self.ui {
                    ui.toggle_close_modal_remember();
                }
            }
            UiAction::CloseModalMinimizeToTray => {
                let remember = self.ui.as_ref().is_some_and(|u| u.close_modal_remember);
                if remember {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.close_behavior = CloseBehavior::MinimizeToTray;
                    let _ = save_settings(&st.settings);
                }
                if let Some(ui) = &mut self.ui {
                    if remember {
                        ui.close_behavior = CloseBehavior::MinimizeToTray;
                    }
                    ui.dismiss_close_modal();
                }
                hide_to_tray(hwnd);
                return;
            }
            UiAction::CloseModalExit => {
                let remember = self.ui.as_ref().is_some_and(|u| u.close_modal_remember);
                if remember {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.close_behavior = CloseBehavior::Exit;
                    let _ = save_settings(&st.settings);
                }
                if let Some(ui) = &mut self.ui {
                    if remember {
                        ui.close_behavior = CloseBehavior::Exit;
                    }
                    ui.dismiss_close_modal();
                }
                force_close_window(hwnd);
                return;
            }
            UiAction::ToggleAlwaysOnTop => {
                let next = {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.always_on_top = !st.settings.always_on_top;
                    let _ = save_settings(&st.settings);
                    st.settings.always_on_top
                };
                set_window_topmost(hwnd, next);
                if let Some(ui) = &mut self.ui {
                    ui.always_on_top = next;
                    ui.show_toast(if next {
                        "已开启主窗口始终置顶"
                    } else {
                        "已取消主窗口置顶"
                    });
                }
            }
            UiAction::ToggleAutoCheckUpdate => {
                let next = {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.auto_check_update = !st.settings.auto_check_update;
                    let _ = save_settings(&st.settings);
                    st.settings.auto_check_update
                };
                if let Some(ui) = &mut self.ui {
                    ui.auto_check_update = next;
                }
            }
            UiAction::ToggleAutoUpdate => {
                let next = {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.auto_update = !st.settings.auto_update;
                    let _ = save_settings(&st.settings);
                    st.settings.auto_update
                };
                if let Some(ui) = &mut self.ui {
                    ui.auto_update = next;
                }
            }
            UiAction::CheckForUpdates => {
                self.spawn_update_check(hwnd.0 as isize, 0);
            }
            UiAction::InstallUpdate => {
                let target = self.ui.as_ref().and_then(|ui| match &ui.update_status {
                    UpdateStatus::Available {
                        latest_tag,
                        download_url: Some(url),
                        ..
                    } => Some((latest_tag.clone(), url.clone())),
                    _ => None,
                });
                if let Some((tag, url)) = target {
                    self.spawn_update_download(hwnd.0 as isize, tag, url);
                }
            }
            UiAction::OpenReleasePage => {
                let url = self
                    .ui
                    .as_ref()
                    .and_then(|ui| match &ui.update_status {
                        UpdateStatus::Available { html_url, .. } => Some(html_url.clone()),
                        _ => None,
                    })
                    .unwrap_or_else(|| "https://github.com/XingLingQAQ/Velt/releases".to_owned());
                let _ = std::process::Command::new("rundll32.exe")
                    .args(["url.dll,FileProtocolHandler", &url])
                    .spawn();
            }
            UiAction::CycleDefaultTab => {
                let next = {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.default_tab = (st.settings.default_tab + 1) % 8;
                    let _ = save_settings(&st.settings);
                    st.settings.default_tab
                };
                if let Some(ui) = &mut self.ui {
                    ui.default_tab = next;
                }
            }
            UiAction::SetTrayIconStyle(style) => {
                {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.tray_icon_style = style;
                    let _ = save_settings(&st.settings);
                }
                if let Some(ui) = &mut self.ui {
                    ui.tray_icon_style = style;
                }
                let (cpu, mem) = {
                    let st = self.pill_shared.borrow();
                    (st.cpu_pct, st.mem_pct)
                };
                update_tray_icon_metrics(hwnd, cpu, mem, TrayIconStyle::from_u8(style));
            }
            UiAction::SetFloatingPillStyle(style) => {
                {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.floating_pill_style = style;
                    let _ = save_settings(&st.settings);
                }
                if let Some(ui) = &mut self.ui {
                    ui.floating_pill_style = style;
                }
                if self.pill_shared.borrow().settings.dock_to_taskbar {
                    sync_pills_layout(&self.pill_shared);
                } else if let Some(ph) = self.pill_shared.borrow().pill_hwnd {
                    invalidate(ph);
                }
            }
            UiAction::SetFloatingPillOpacity(op) => {
                {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.floating_pill_opacity = op;
                    let _ = save_settings(&st.settings);
                }
                if let Some(ui) = &mut self.ui {
                    ui.floating_pill_opacity = op;
                }
                let (ph, sh) = {
                    let st = self.pill_shared.borrow();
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
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.floating_pill_show_cpu = !st.settings.floating_pill_show_cpu;
                    let _ = save_settings(&st.settings);
                    st.settings.floating_pill_show_cpu
                };
                if let Some(ui) = &mut self.ui {
                    ui.floating_pill_show_cpu = next;
                }
                sync_pills_layout(&self.pill_shared);
            }
            UiAction::ToggleFloatingPillShowMem => {
                let next = {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.floating_pill_show_mem = !st.settings.floating_pill_show_mem;
                    let _ = save_settings(&st.settings);
                    st.settings.floating_pill_show_mem
                };
                if let Some(ui) = &mut self.ui {
                    ui.floating_pill_show_mem = next;
                }
                sync_pills_layout(&self.pill_shared);
            }
            UiAction::ToggleFloatingPillShowNet => {
                let next = {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.floating_pill_show_net = !st.settings.floating_pill_show_net;
                    let _ = save_settings(&st.settings);
                    st.settings.floating_pill_show_net
                };
                if let Some(ui) = &mut self.ui {
                    ui.floating_pill_show_net = next;
                }
                sync_pills_layout(&self.pill_shared);
            }
            UiAction::ToggleFloatingPillShowGpu => {
                let next = {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.floating_pill_show_gpu = !st.settings.floating_pill_show_gpu;
                    let _ = save_settings(&st.settings);
                    st.settings.floating_pill_show_gpu
                };
                if let Some(ui) = &mut self.ui {
                    ui.floating_pill_show_gpu = next;
                }
                sync_pills_layout(&self.pill_shared);
            }
            UiAction::ToggleFloatingPillShowBars => {
                let next = {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.floating_pill_show_bars = !st.settings.floating_pill_show_bars;
                    let _ = save_settings(&st.settings);
                    st.settings.floating_pill_show_bars
                };
                if let Some(ui) = &mut self.ui {
                    ui.floating_pill_show_bars = next;
                }
                let (ph, sh) = {
                    let st = self.pill_shared.borrow();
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
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.floating_pill_locked = !st.settings.floating_pill_locked;
                    let _ = save_settings(&st.settings);
                    st.settings.floating_pill_locked
                };
                if let Some(ui) = &mut self.ui {
                    ui.floating_pill_locked = next;
                }
            }
            UiAction::ToggleFloatingPillSnapEdge => {
                let next = {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.floating_pill_snap_edge = !st.settings.floating_pill_snap_edge;
                    let _ = save_settings(&st.settings);
                    st.settings.floating_pill_snap_edge
                };
                if let Some(ui) = &mut self.ui {
                    ui.floating_pill_snap_edge = next;
                }
            }
            UiAction::ToggleFloatingPillAutoHide => {
                let next = {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.floating_pill_auto_hide_fullscreen =
                        !st.settings.floating_pill_auto_hide_fullscreen;
                    let _ = save_settings(&st.settings);
                    st.settings.floating_pill_auto_hide_fullscreen
                };
                if let Some(ui) = &mut self.ui {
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
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.pill_taskbar_side = next_side;
                    let _ = save_settings(&st.settings);
                }
                if let Some(ui) = &mut self.ui {
                    ui.pill_taskbar_side = u8::from(next_side == TaskbarDockSide::Right);
                }
                sync_pills_layout(&self.pill_shared);
                if let Some(ui) = &mut self.ui {
                    ui.show_toast(if next_side == TaskbarDockSide::Left {
                        "任务栏浮窗已切换至左侧"
                    } else {
                        "任务栏浮窗已切换至右侧"
                    });
                }
                self.ensure_animating(hwnd);
            }
            UiAction::ToggleDockToTaskbar => {
                let (next_dock, enabled) = {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.dock_to_taskbar = !st.settings.dock_to_taskbar;
                    if st.settings.dock_to_taskbar && !st.settings.floating_pill_enabled {
                        st.settings.floating_pill_enabled = true;
                    }
                    let _ = save_settings(&st.settings);
                    (
                        st.settings.dock_to_taskbar,
                        st.settings.floating_pill_enabled,
                    )
                };
                if enabled {
                    let _ = self.ensure_pill_created();
                }
                sync_pills_layout(&self.pill_shared);
                if let Some(ui) = &mut self.ui {
                    ui.dock_to_taskbar = next_dock;
                    ui.floating_pill_enabled = enabled;
                    ui.show_toast(if next_dock {
                        "浮窗已固定到任务栏"
                    } else {
                        "浮窗已恢复自由悬浮"
                    });
                }
            }
            UiAction::ToggleLaunchAtStartup => {
                let target = !is_run_at_startup();
                match set_run_at_startup(target) {
                    Ok(()) => {
                        let actual = is_run_at_startup();
                        {
                            let mut st = self.pill_shared.borrow_mut();
                            st.settings.launch_at_startup = actual;
                            let _ = save_settings(&st.settings);
                        }
                        if let Some(ui) = &mut self.ui {
                            ui.launch_at_startup = actual;
                            ui.show_toast(if actual {
                                "已开启开机自启动"
                            } else {
                                "已关闭开机自启动"
                            });
                        }
                    }
                    Err(e) => {
                        if let Some(ui) = &mut self.ui {
                            ui.show_toast(format!("设置开机自启动失败: {e}"));
                        }
                    }
                }
            }
            UiAction::ToggleMemTarget(idx) => {
                if let Some(ui) = &mut self.ui {
                    match idx {
                        0 => ui.mem_targets.working_sets = !ui.mem_targets.working_sets,
                        1 => {
                            ui.mem_targets.low_priority_standby =
                                !ui.mem_targets.low_priority_standby;
                        }
                        2 => ui.mem_targets.standby_list = !ui.mem_targets.standby_list,
                        3 => ui.mem_targets.system_file_cache = !ui.mem_targets.system_file_cache,
                        4 => ui.mem_targets.modified_page_list = !ui.mem_targets.modified_page_list,
                        5 => ui.mem_targets.combine_pages = !ui.mem_targets.combine_pages,
                        _ => {}
                    }
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.mem_clean_targets = ui.mem_targets;
                    let _ = save_settings(&st.settings);
                }
            }
            UiAction::ApplyMemPreset(preset) => {
                let targets = match preset {
                    1 => MemoryCleanTargets::deep(),
                    2 => MemoryCleanTargets {
                        working_sets: true,
                        low_priority_standby: false,
                        standby_list: false,
                        system_file_cache: false,
                        modified_page_list: false,
                        combine_pages: false,
                    },
                    _ => MemoryCleanTargets::gentle(),
                };
                {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.mem_clean_targets = targets;
                    let _ = save_settings(&st.settings);
                }
                if let Some(ui) = &mut self.ui {
                    ui.mem_targets = targets;
                }
            }
            UiAction::OpenMemoryCleanerTab => {
                self.select_tab(ActiveTab::MemoryCleaner);
            }
            UiAction::CleanMemoryCustom => {
                if let Some(targets) = self.ui.as_ref().map(|u| u.mem_targets) {
                    self.run_memory_clean_targets(targets);
                }
            }
            UiAction::SetHistoryMetric(metric) => {
                if let Some(ui) = &mut self.ui {
                    ui.history_metric = metric;
                    ui.history_pinned_idx = None;
                }
                self.ensure_animating(hwnd);
            }
            UiAction::ToggleColMenu => {
                if let Some(ui) = &mut self.ui {
                    ui.col_menu_open = !ui.col_menu_open;
                }
            }
            UiAction::ToggleProcCol(idx) => {
                if let Some(ui) = &mut self.ui {
                    match idx {
                        0 => ui.show_col_status = !ui.show_col_status,
                        1 => ui.show_col_gpu = !ui.show_col_gpu,
                        2 => ui.show_col_disk = !ui.show_col_disk,
                        3 => ui.show_col_net = !ui.show_col_net,
                        4 => ui.show_col_threads = !ui.show_col_threads,
                        _ => {}
                    }
                }
            }
            UiAction::ToggleFloatingPill => {
                let next = !self.pill_shared.borrow().settings.floating_pill_enabled;
                self.set_floating_pill_enabled(next);
            }
            UiAction::StartWindowSpy => {}
            UiAction::ToggleWindowTopmostPid(pid) => {
                self.run_task(move || match toggle_window_topmost(pid) {
                    Ok(true) => "已置顶进程窗口".to_owned(),
                    Ok(false) => "已取消置顶窗口".to_owned(),
                    Err(e) => format!("置顶窗口失败: {e}"),
                });
            }
            UiAction::CenterWindowPid(pid) => {
                self.run_task(move || match center_process_window(pid) {
                    Ok(()) => "已将窗口拉回屏幕居中".to_owned(),
                    Err(e) => format!("居中窗口失败: {e}"),
                });
            }
            UiAction::DisconnectHunterTcp(ref key) => {
                let target = self
                    .state
                    .latest
                    .as_ref()
                    .and_then(|s| s.ports.iter().find(|p| key.matches(p)))
                    .map(|p| (p.local_addr.clone(), p.local_port, p.pid));
                if let Some((addr, port, pid)) = target {
                    self.run_task(move || {
                        match disconnect_tcp_port_connections(&addr, port, pid) {
                            Ok(0) => "该端口当前无活动 IPv4 TCP 连接可断开".to_owned(),
                            Ok(n) => format!("已断开 {n} 条 TCP 连接（进程保留运行）"),
                            Err(CoreError::AccessDenied) | Err(CoreError::Win32(5)) => {
                                "需要管理员权限以断开 TCP 连接".to_owned()
                            }
                            Err(e) => format!("断开 TCP 连接失败: {e}"),
                        }
                    });
                } else if let Some(ui) = &mut self.ui {
                    ui.show_toast("未找到目标端口条目（列表已更新）");
                }
            }
            UiAction::FlushDnsCache => {
                self.run_flush_dns();
            }
            UiAction::SetHistoryWindow7d(is_7d) => {
                if let Some(ui) = &mut self.ui {
                    ui.history_window_7d = is_7d;
                    ui.history_pinned_idx = None;
                }
                self.ensure_animating(hwnd);
            }
            UiAction::TogglePinHistoryPoint => {
                if let Some(ui) = &mut self.ui {
                    let now = now_unix_secs();
                    let cutoff = now.saturating_sub(if ui.history_window_7d {
                        SEVEN_DAYS_SECS
                    } else {
                        ONE_DAY_SECS
                    });
                    let cnt = ui
                        .history_points
                        .iter()
                        .filter(|p| p.timestamp_secs >= cutoff)
                        .count();
                    if cnt > 0 {
                        if ui.history_pinned_idx.is_some() {
                            ui.history_pinned_idx = None;
                        } else {
                            let idx = ui.history_hover_idx.unwrap_or(cnt - 1).min(cnt - 1);
                            ui.history_pinned_idx = Some(idx);
                        }
                    }
                }
            }
            UiAction::ToggleCpuUseUtility => {
                let next = {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.cpu_use_utility = !st.settings.cpu_use_utility;
                    let _ = save_settings(&st.settings);
                    st.settings.cpu_use_utility
                };
                if let Some(collector) = &self.collector {
                    collector.set_cpu_use_utility(next);
                }
                if let Some(ui) = &mut self.ui {
                    ui.cpu_use_utility = next;
                    ui.show_toast(if next {
                        "已切换为按处理器效用计算 CPU 占用"
                    } else {
                        "已切换为标准 CPU 占用计算"
                    });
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
                            "已设为系统默认任务管理器".to_string()
                        } else {
                            "已恢复系统默认任务管理器".to_string()
                        }
                    }
                    Err(CoreError::AccessDenied) => {
                        if self.request_elevated_takeover(Some(hwnd)) {
                            "需要管理员权限，已请求 UAC 提权".to_string()
                        } else {
                            "需要管理员权限才能更改默认任务管理器".to_string()
                        }
                    }
                    Err(e) => format!("更改默认任务管理器失败: {e}"),
                };
                if let Some(ui) = &mut self.ui {
                    ui.show_toast(msg);
                }
            }
            UiAction::RequestElevation => {
                let ok = self.request_elevated_takeover(Some(hwnd));
                if let Some(ui) = &mut self.ui {
                    ui.show_toast(if ok {
                        "正在请求 UAC 管理员提权..."
                    } else {
                        "已取消或未能发起 UAC 提权"
                    });
                }
            }
            UiAction::SetRenderPref(pref) => {
                if let Some(ui) = &mut self.ui {
                    ui.set_render_preference(pref);
                }
            }
            UiAction::SetMemoryCleanMode(deep) => {
                if let Some(ui) = &mut self.ui {
                    ui.mem_clean_deep = deep;
                }
                self.ensure_animating(hwnd);
            }
            UiAction::CleanSystemMemory => {
                let deep = self.ui.as_ref().is_some_and(|u| u.mem_clean_deep);
                let mode = if deep {
                    MemoryCleanMode::Deep
                } else {
                    MemoryCleanMode::Gentle
                };
                self.run_memory_clean(mode);
            }
            UiAction::SetAutoCleanThreshold(val) => {
                {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.auto_clean_mem_threshold = val;
                    let _ = save_settings(&st.settings);
                }
                if let Some(ui) = &mut self.ui {
                    ui.auto_clean_mem_threshold = val;
                    ui.show_toast(match val {
                        Some(t) => format!("已开启物理内存 ≥ {t}% 自动清理"),
                        None => "已关闭物理内存阈值自动清理".to_owned(),
                    });
                }
            }
            UiAction::SetAutoCleanInterval(mins) => {
                {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.auto_clean_interval_mins = mins;
                    let _ = save_settings(&st.settings);
                }
                self.last_interval_clean = mins.map(|_| std::time::Instant::now());
                if let Some(ui) = &mut self.ui {
                    ui.auto_clean_interval_mins = mins;
                    ui.show_toast(match mins {
                        Some(m) => format!("已开启每 {m} 分钟定时清理内存"),
                        None => "已关闭定时自动清理".to_owned(),
                    });
                }
            }
            UiAction::OpenRunModal => {
                if let Some(ui) = &mut self.ui {
                    ui.col_menu_open = false;
                    ui.run_modal_open = true;
                    ui.run_input_focused = true;
                }
            }
            UiAction::RequestRestartExplorer => {
                if let Some(ui) = &mut self.ui {
                    ui.col_menu_open = false;
                    ui.restart_explorer_modal_open = true;
                }
            }
            UiAction::CancelRestartExplorer => {
                if let Some(ui) = &mut self.ui {
                    ui.restart_explorer_modal_open = false;
                }
            }
            UiAction::ConfirmRestartExplorer => {
                if let Some(ui) = &mut self.ui {
                    ui.restart_explorer_modal_open = false;
                }
                let pids = self
                    .state
                    .latest
                    .as_ref()
                    .map(|s| explorer_pids(&s.processes))
                    .unwrap_or_default();
                self.run_task(move || match restart_explorer(&pids) {
                    Ok(()) => "已重启资源管理器".to_owned(),
                    Err(e) => format!("重启资源管理器失败: {e}"),
                });
            }
            UiAction::CloseRunModal => {
                if let Some(ui) = &mut self.ui {
                    ui.run_modal_open = false;
                    ui.run_input_focused = false;
                }
            }
            UiAction::ToggleRunAsAdmin => {
                if let Some(ui) = &mut self.ui {
                    ui.run_as_admin = !ui.run_as_admin;
                }
            }
            UiAction::SubmitRunModal => {
                let (cmd, admin) = self
                    .ui
                    .as_ref()
                    .map(|u| (u.run_input.clone(), u.run_as_admin))
                    .unwrap_or_default();
                if let Some(ui) = &mut self.ui {
                    ui.run_modal_open = false;
                    ui.run_input_focused = false;
                }
                if !cmd.trim().is_empty() {
                    let launched = self.launched_command.clone();
                    self.run_task(move || match run_new_task(&cmd, admin) {
                        Ok(()) => {
                            if let Ok(mut slot) = launched.lock() {
                                *slot = Some(cmd.clone());
                            }
                            format!("已启动: {}", cmd.trim())
                        }
                        Err(e) => format!("启动失败: {e}"),
                    });
                }
            }
            UiAction::FocusSearch | UiAction::FocusRunInput | UiAction::FocusRuleInput => {}
            UiAction::ClearSearch => {
                self.state.search_query.clear();
                self.clear_selection_if_hidden();
                if let Some(ui) = &mut self.ui {
                    ui.search_focused = true;
                    ui.text_selected_all = false;
                    ui.reset_scroll();
                }
            }
            UiAction::OpenPalette => {
                if let Some(ui) = &mut self.ui {
                    ui.palette_open = true;
                    ui.palette_input.clear();
                    ui.palette_selected = 0;
                    ui.text_selected_all = false;
                }
            }
            UiAction::ClosePalette => {
                if let Some(ui) = &mut self.ui {
                    ui.palette_open = false;
                    ui.text_selected_all = false;
                }
            }
            UiAction::ClearPaletteInput => {
                if let Some(ui) = &mut self.ui {
                    ui.palette_input.clear();
                    ui.palette_selected = 0;
                    ui.text_selected_all = false;
                }
            }
            UiAction::ExecutePaletteIdx(idx) => {
                let cmd_text = self
                    .ui
                    .as_ref()
                    .and_then(|ui| {
                        ui.palette_suggestions(&self.state)
                            .get(idx)
                            .map(|s| s.2.clone())
                    })
                    .unwrap_or_default();
                if let Some(ui) = &mut self.ui {
                    ui.palette_open = false;
                }
                if !cmd_text.is_empty() {
                    self.execute_palette_command(&cmd_text);
                }
            }
            UiAction::CycleRuleAction => {
                if let Some(ui) = &mut self.ui {
                    ui.rule_action_idx = (ui.rule_action_idx + 1) % 3;
                }
            }
            UiAction::AddRule => {
                if let Some(ui) = &mut self.ui {
                    let pat = ui.rule_input.trim().to_owned();
                    if pat.is_empty() {
                        ui.show_toast("请输入进程名 (如 chrome.exe)");
                    } else {
                        let next_id = ui.rules.iter().map(|r| r.id).max().unwrap_or(0) + 1;
                        let action = ui.current_rule_action();
                        ui.rules.push(WatchdogRule {
                            id: next_id,
                            process_pattern: pat.clone(),
                            action,
                            enabled: true,
                        });
                        ui.rule_input.clear();
                        self.rules = ui.rules.clone().into();
                        if let Some(tx) = &self.maintenance {
                            let _ = tx.send(Maintenance::Rules(ui.rules.clone()));
                        }
                        ui.show_toast(format!("已添加规则: {pat}"));
                    }
                }
            }
            UiAction::ToggleRule(idx) => {
                if let Some(ui) = &mut self.ui
                    && let Some(rule) = ui.rules.get_mut(idx)
                {
                    rule.enabled = !rule.enabled;
                    self.rules = ui.rules.clone().into();
                    if let Some(tx) = &self.maintenance {
                        let _ = tx.send(Maintenance::Rules(ui.rules.clone()));
                    }
                }
            }
            UiAction::DeleteRule(idx) => {
                if let Some(ui) = &mut self.ui
                    && idx < ui.rules.len()
                {
                    let removed = ui.rules.remove(idx);
                    self.rules = ui.rules.clone().into();
                    if let Some(tx) = &self.maintenance {
                        let _ = tx.send(Maintenance::Rules(ui.rules.clone()));
                    }
                    ui.show_toast(format!("已删除规则: {}", removed.process_pattern));
                }
            }
            UiAction::WinMinimize => {
                // SAFETY: hwnd is the live main window; SW_MINIMIZE preserves its state.
                unsafe {
                    let _ = ShowWindow(hwnd, SW_MINIMIZE);
                }
                return;
            }
            UiAction::WinMaximize => toggle_maximize_window(hwnd),
            UiAction::WinClose => {
                close_window(hwnd);
                return;
            }
        }

        let reset_caret = matches!(
            action,
            UiAction::FocusSearch
                | UiAction::FocusHunterInput
                | UiAction::FocusRuleInput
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
            DoubleClickAction::OpenProInspector(pid) => {
                self.state.selected_pid = Some(pid);
                self.state.mode = ViewMode::Pro;
                if let Some(ui) = &mut self.ui {
                    ui.drawer_open = true;
                    ui.set_active_tab(ActiveTab::Processes);
                }
                self.refresh_selected_detail();
            }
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

    fn on_key_down(&mut self, hwnd: HWND, vk: u16, ctrl: bool) {
        self.sync_ctrl_freeze(hwnd, ctrl);
        if ctrl && (vk == b'A' as u16) {
            if self.ui.as_ref().is_some_and(VeltUi::has_focused_text_input) {
                if !self.focused_text_is_empty()
                    && let Some(ui) = &mut self.ui
                {
                    if ui.search_focused {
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
                && ui.search_focused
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
                if let Some(ui) = &mut self.ui {
                    ui.restart_explorer_modal_open = false;
                }
                let pids = self
                    .state
                    .latest
                    .as_ref()
                    .map(|s| explorer_pids(&s.processes))
                    .unwrap_or_default();
                self.run_task(move || match restart_explorer(&pids) {
                    Ok(()) => "已重启资源管理器".to_owned(),
                    Err(e) => format!("重启资源管理器失败: {e}"),
                });
                invalidate(hwnd);
            }
            return;
        }

        let modal_open = self.ui.as_ref().is_some_and(|u| u.run_modal_open);
        if modal_open {
            if vk == 0x1B {
                if let Some(ui) = &mut self.ui {
                    ui.run_modal_open = false;
                    ui.run_input_focused = false;
                    ui.text_selected_all = false;
                }
                self.sync_caret_timer(hwnd, false);
                self.ensure_animating(hwnd);
                invalidate(hwnd);
            } else if vk == 0x0D {
                let (cmd, admin) = self
                    .ui
                    .as_ref()
                    .map(|u| (u.run_input.clone(), u.run_as_admin))
                    .unwrap_or_default();
                if let Some(ui) = &mut self.ui {
                    ui.run_modal_open = false;
                    ui.run_input_focused = false;
                    ui.text_selected_all = false;
                }
                if !cmd.trim().is_empty() {
                    let launched = self.launched_command.clone();
                    self.run_task(move || match run_new_task(&cmd, admin) {
                        Ok(()) => {
                            if let Ok(mut slot) = launched.lock() {
                                *slot = Some(cmd.clone());
                            }
                            format!("已启动: {}", cmd.trim())
                        }
                        Err(e) => format!("启动失败: {e}"),
                    });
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
                        if !ui.palette_input.is_empty() {
                            ui.palette_input.clear();
                            ui.palette_selected = 0;
                            ui.text_selected_all = false;
                        } else {
                            ui.palette_open = false;
                            ui.text_selected_all = false;
                        }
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
                ui.clear_text_focus();
                ui.select_all_search(&self.state.search_query);
            }
            self.sync_caret_timer(hwnd, true);
            invalidate(hwnd);
            return;
        }

        // Esc: close wait chain -> close context menu -> clear/unfocus text input -> exit Pro drawer
        if vk == 0x1B {
            let mut handled = false;
            if let Some(ui) = &mut self.ui {
                if ui.wait_chain_modal.is_some() {
                    ui.wait_chain_modal = None;
                    handled = true;
                } else if ui.is_context_menu_open() {
                    ui.close_context_menu();
                    handled = true;
                } else if ui.rule_input_focused {
                    if !ui.rule_input.is_empty() {
                        ui.rule_input.clear();
                    } else {
                        ui.rule_input_focused = false;
                    }
                    ui.text_selected_all = false;
                    handled = true;
                } else if ui.hunter_file_focused {
                    if !ui.hunter_file_input.is_empty() {
                        ui.hunter_file_input.clear();
                    } else {
                        ui.hunter_file_focused = false;
                    }
                    ui.text_selected_all = false;
                    handled = true;
                } else if ui.hunter_port_focused {
                    if !ui.hunter_port_input.is_empty() {
                        ui.hunter_port_input.clear();
                        ui.reset_scroll();
                    } else {
                        ui.hunter_port_focused = false;
                    }
                    ui.text_selected_all = false;
                    handled = true;
                } else if ui.search_focused {
                    if !self.state.search_query.is_empty() {
                        self.state.search_query.clear();
                        ui.reset_scroll();
                    } else {
                        ui.search_focused = false;
                    }
                    ui.text_selected_all = false;
                    handled = true;
                } else if !self.state.search_query.is_empty() {
                    self.state.search_query.clear();
                    ui.text_selected_all = false;
                    ui.reset_scroll();
                    handled = true;
                } else if ui.drawer_open {
                    ui.drawer_open = false;
                    self.detail_request = None;
                    handled = true;
                }
            }
            if !handled && self.state.mode == ViewMode::Pro {
                self.state.mode = ViewMode::Normal;
                self.detail_request = None;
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

        let hunter_file_focused = self.ui.as_ref().is_some_and(|u| u.hunter_file_focused);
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

        let hunter_port_focused = self.ui.as_ref().is_some_and(|u| u.hunter_port_focused);
        if hunter_port_focused {
            if vk == 0x0D {
                if let Some(ui) = &mut self.ui {
                    ui.hunter_port_focused = false;
                    ui.text_selected_all = false;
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

        if self.ui.as_ref().is_some_and(|u| u.rule_input_focused) {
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

        let search_focused = self.ui.as_ref().is_some_and(|u| u.search_focused);
        if search_focused {
            if vk == 0x0D {
                let query = self.state.search_query.trim().to_owned();
                if query.starts_with(':') {
                    if let Some(first_pid) = self.state.visible_rows().first().map(|r| r.pid) {
                        self.state.selected_pid = Some(first_pid);
                        self.state.mode = ViewMode::Pro;
                        if let Some(ui) = &mut self.ui {
                            ui.drawer_open = true;
                            ui.set_active_tab(ActiveTab::Processes);
                            ui.search_focused = false;
                            ui.text_selected_all = false;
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
                    ui.search_focused = false;
                    ui.text_selected_all = false;
                }
                self.sync_caret_timer(hwnd, false);
                self.ensure_animating(hwnd);
                invalidate(hwnd);
            } else if vk == 0x2E {
                if !self.delete_search_selection()
                    && let Some(ui) = &mut self.ui
                {
                    ui.sync_search_caret_bounds(&self.state.search_query);
                    if ui.search_caret < self.state.search_query.len() {
                        let next = next_char_boundary(&self.state.search_query, ui.search_caret);
                        self.state
                            .search_query
                            .replace_range(ui.search_caret..next, "");
                        ui.search_sel_anchor = None;
                        ui.reset_scroll();
                    }
                }
                self.clear_selection_if_hidden();
                self.sync_caret_timer(hwnd, true);
                invalidate(hwnd);
            } else if matches!(vk, 0x23 | 0x24 | 0x25 | 0x27)
                && let Some(ui) = &mut self.ui
            {
                let shift = is_shift_down();
                ui.sync_search_caret_bounds(&self.state.search_query);
                let len = self.state.search_query.len();
                let had_sel = ui.search_selection_range(len);
                if shift && ui.search_sel_anchor.is_none() {
                    ui.search_sel_anchor = Some(if ui.text_selected_all {
                        0
                    } else {
                        ui.search_caret
                    });
                }
                ui.text_selected_all = false;
                let next_pos = match vk {
                    // Home
                    0x24 => 0,
                    // End
                    0x23 => len,
                    // Left
                    0x25 => {
                        if !shift && let Some((s0, _)) = had_sel {
                            s0
                        } else if ctrl {
                            prev_word_boundary(&self.state.search_query, ui.search_caret)
                        } else {
                            prev_char_boundary(&self.state.search_query, ui.search_caret)
                        }
                    }
                    // Right
                    0x27 => {
                        if !shift && let Some((_, s1)) = had_sel {
                            s1
                        } else if ctrl {
                            next_word_boundary(&self.state.search_query, ui.search_caret)
                        } else {
                            next_char_boundary(&self.state.search_query, ui.search_caret)
                        }
                    }
                    _ => ui.search_caret,
                };
                ui.search_caret = next_pos;
                if !shift || ui.search_sel_anchor == Some(ui.search_caret) {
                    ui.search_sel_anchor = None;
                }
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
                        self.state.selected_pid = Some(pid);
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
                    if let Some(pid) = self.state.selected_pid {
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
                    if let Some(pid) = self.state.selected_pid {
                        if self.is_pid_visible(pid) {
                            self.terminate_pid_with_toast(pid);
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
            if self.ui.as_ref().is_some_and(|u| u.search_focused) {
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
            let (ph, sh) = {
                let st = self.pill_shared.borrow();
                if st.settings.floating_pill_enabled {
                    (st.pill_hwnd, st.pill_hwnd_secondary)
                } else {
                    (None, None)
                }
            };
            if let Some(p) = ph {
                invalidate(p);
            }
            if let Some(s) = sh {
                invalidate(s);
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

    fn on_snapshot_ready(&mut self, hwnd: HWND) {
        let mut dirty = false;
        while let Ok(msg) = self.update_rx.try_recv() {
            dirty = true;
            self.update_in_flight = false;
            match msg {
                UpdateWorkerMsg::Checked(Ok(info)) => {
                    if info.is_newer {
                        let auto_dl = self
                            .pill_shared
                            .borrow()
                            .settings
                            .auto_update
                            .then(|| info.download_url.clone())
                            .flatten();
                        let tag = info.tag_name.clone();
                        if let Some(ui) = &mut self.ui {
                            ui.update_status = UpdateStatus::Available {
                                latest_tag: info.tag_name,
                                html_url: info.html_url,
                                download_url: info.download_url,
                                summary: info.body_summary,
                            };
                            if !self.update_toast_shown {
                                self.update_toast_shown = true;
                                ui.show_toast(format!("发现新版本 {tag}，可在设置中更新"));
                            }
                        }
                        if let Some(url) = auto_dl {
                            self.spawn_update_download(hwnd.0 as isize, tag, url);
                        }
                    } else if let Some(ui) = &mut self.ui {
                        ui.update_status = UpdateStatus::UpToDate {
                            latest_tag: info.tag_name,
                        };
                    }
                }
                UpdateWorkerMsg::Checked(Err(err)) => {
                    if let Some(ui) = &mut self.ui {
                        ui.update_status = UpdateStatus::Error(err);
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
                        ui.show_toast(format!("自动更新失败：{err}"));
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
                            ui.show_toast(format!("{} 当前无进程占用", pending.short_label));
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
            && self.state.selected_pid == Some(pid)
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
                && self.state.selected_pid == Some(result.pid)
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
            && self.state.selected_pid == Some(pid)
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
                Err(e) => ui.show_toast(format!("读取页面数据失败: {e}")),
                _ => {}
            }
        }
        while let Ok(result) = self.maintenance_ready.try_recv() {
            if let Some(ui) = &mut self.ui {
                match result {
                    MaintenanceResult::History(page, points)
                        if ui.active_tab == ActiveTab::Performance
                            && page == ui.page_generation =>
                    {
                        dirty = true;
                        ui.set_history(points);
                    }
                    MaintenanceResult::Alert(msg) => {
                        dirty = true;
                        ui.show_toast(msg);
                    }
                    _ => {}
                }
            }
        }
        if let Some(res) = self.wait_worker.as_ref().and_then(QueryWorker::take)
            && let Some(ui) = &mut self.ui
        {
            dirty = true;
            match res {
                Ok(report) => ui.wait_chain_modal = Some(report),
                Err(e) => ui.show_toast(format!("等待链分析失败: {e}")),
            }
        }

        if let Some(snap) = self.shared.take() {
            let cpu = snap.summary.total_cpu_percent;
            let mem_pct = if snap.summary.memory_total_bytes == 0 {
                0.0
            } else {
                (snap.summary.memory_used_bytes as f64 / snap.summary.memory_total_bytes as f64
                    * 100.0) as f32
            };
            dirty |= !self.state.paused && !self.state.ctrl_frozen;
            self.state.apply_snapshot(snap.clone());
            let tray_style = self.pill_shared.borrow().settings.tray_icon_style;
            update_tray_icon_metrics(hwnd, cpu, mem_pct, TrayIconStyle::from_u8(tray_style));
            if let Some(tx) = &self.maintenance {
                let _ = tx.send(Maintenance::Snapshot(snap.clone(), self.rules.clone()));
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
                && ui.active_tab == ActiveTab::MemoryCleaner
            {
                ui.memory_overview = query_memory_overview();
            }
            {
                let mut spark_full = [0.0f32; 60];
                let vals = self.state.cpu_history.copy_values(&mut spark_full);
                let mut cpu_spark = [0.0f32; 16];
                let start = vals.len().saturating_sub(16);
                let slice = &vals[start..];
                let offset = 16 - slice.len();
                cpu_spark[offset..].copy_from_slice(slice);

                let mut st = self.pill_shared.borrow_mut();
                st.cpu_pct = cpu;
                st.mem_pct = mem_pct;
                st.rx_bps = snap.summary.net_rx_bytes_per_sec;
                st.tx_bps = snap.summary.net_tx_bytes_per_sec;
                st.cpu_spark = cpu_spark;
                st.gpu_pct = if !st.settings.floating_pill_show_gpu
                    || snap.summary.telemetry_pending
                    || snap.summary.gpu_name.is_empty()
                {
                    None
                } else {
                    Some(snap.summary.gpu_utilization_percent)
                };
                if let Some(ui) = &self.ui {
                    st.theme = ui.theme;
                }
            }
            let (pill_enabled, dock, pill_hwnd) = {
                let st = self.pill_shared.borrow();
                (
                    st.settings.floating_pill_enabled,
                    st.settings.dock_to_taskbar,
                    st.pill_hwnd,
                )
            };
            if let Some(ui) = &mut self.ui {
                ui.floating_pill_enabled = pill_enabled;
                ui.dock_to_taskbar = dock;
            }
            if pill_enabled && pill_hwnd.is_some() {
                sync_pills_layout(&self.pill_shared);
            }
            if self.state.mode == ViewMode::Pro {
                self.refresh_selected_detail();
            }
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
        if let Some(ui) = &mut self.ui {
            ui.discard_resources();
        }
        std::thread::spawn(|| {
            let _ = trim_current_working_set();
        });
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
                self.icon_queued.remove(&path.to_lowercase());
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

    fn on_tray_right_click(&mut self, hwnd: HWND) {
        let (theme, cpu, mem, pill_enabled, always_on_top) = {
            let st = self.pill_shared.borrow();
            (
                st.theme,
                st.cpu_pct,
                st.mem_pct,
                st.settings.floating_pill_enabled,
                st.settings.always_on_top,
            )
        };
        let entries = vec![
            PopupMenuEntry::Header(format!("Velt · CPU {cpu:.0}% · MEM {mem:.0}%")),
            PopupMenuEntry::Action {
                id: 1,
                label: "打开 / 隐藏 Velt".to_owned(),
                checked: false,
                danger: false,
            },
            PopupMenuEntry::Action {
                id: 2,
                label: "显示 / 隐藏悬浮浮窗".to_owned(),
                checked: pill_enabled,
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
        ];
        let Ok(view) = PopupMenuView::new(self.dpi, theme, entries, RenderPreference::Auto) else {
            return;
        };
        let lh = view.layout.height;
        let handler = AppPopupMenuHandler { view };
        let Some(cmd) = show_popup_menu(hwnd, POPUP_MENU_WIDTH, lh, true, handler) else {
            return;
        };
        match cmd {
            1 => toggle_main_window_visibility(hwnd),
            2 => self.on_tray_menu_cmd(hwnd, TrayMenuCmd::ToggleFloatingPill),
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
            TrayMenuCmd::CleanMemoryGentle => {
                self.run_memory_clean_with_trigger(MemoryCleanMode::Gentle, "托盘");
            }
            TrayMenuCmd::CleanMemoryDeep => {
                self.run_memory_clean_with_trigger(MemoryCleanMode::Deep, "托盘");
            }
            TrayMenuCmd::FlushDns => self.run_flush_dns(),
            TrayMenuCmd::ToggleTheme => {
                let (dark, accent) = {
                    let st = self.pill_shared.borrow();
                    (
                        !st.settings.theme_dark,
                        AccentColor::from_u8(st.settings.accent_color),
                    )
                };
                let mode = if dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                };
                let custom_hex = self.pill_shared.borrow().settings.custom_accent_hex;
                let theme = Theme::with_custom_accent(mode, accent, custom_hex);
                {
                    let mut st = self.pill_shared.borrow_mut();
                    st.theme = theme;
                    st.settings.theme_dark = dark;
                    let _ = save_settings(&st.settings);
                }
                if let Some(ph) = self.pill_shared.borrow().pill_hwnd {
                    invalidate(ph);
                }
                if let Some(sh) = self.pill_shared.borrow().pill_hwnd_secondary {
                    invalidate(sh);
                }
                if let Some(ui) = &mut self.ui {
                    ui.theme = theme;
                }
                invalidate(hwnd);
            }
            TrayMenuCmd::ToggleAlwaysOnTop => {
                let next = {
                    let mut st = self.pill_shared.borrow_mut();
                    st.settings.always_on_top = !st.settings.always_on_top;
                    let _ = save_settings(&st.settings);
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

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    if i == 0 {
        return 0;
    }
    i -= 1;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn next_char_boundary(s: &str, idx: usize) -> usize {
    let i = idx.min(s.len());
    if i >= s.len() {
        return s.len();
    }
    let mut j = i + 1;
    while j < s.len() && !s.is_char_boundary(j) {
        j += 1;
    }
    j
}

fn prev_word_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 {
        let p = prev_char_boundary(s, i);
        if s[p..i].chars().next().is_some_and(char::is_whitespace) {
            i = p;
        } else {
            break;
        }
    }
    if i == 0 {
        return 0;
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let p0 = prev_char_boundary(s, i);
    let last_word = s[p0..i].chars().next().is_some_and(is_word);
    while i > 0 {
        let p = prev_char_boundary(s, i);
        let ch = s[p..i].chars().next();
        let match_cls = ch.is_some_and(|c| !c.is_whitespace() && is_word(c) == last_word);
        if match_cls {
            i = p;
        } else {
            break;
        }
    }
    i
}

fn next_word_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    if i < s.len() {
        let n0 = next_char_boundary(s, i);
        if let Some(first) = s[i..n0].chars().next()
            && !first.is_whitespace()
        {
            let first_word = is_word(first);
            while i < s.len() {
                let n = next_char_boundary(s, i);
                let match_cls = s[i..n]
                    .chars()
                    .next()
                    .is_some_and(|c| !c.is_whitespace() && is_word(c) == first_word);
                if match_cls {
                    i = n;
                } else {
                    break;
                }
            }
        }
    }
    while i < s.len() {
        let n = next_char_boundary(s, i);
        if s[i..n].chars().next().is_some_and(char::is_whitespace) {
            i = n;
        } else {
            break;
        }
    }
    i
}

fn pop_word_segment(s: &mut String) {
    while s.chars().next_back().is_some_and(char::is_whitespace) {
        s.pop();
    }
    let Some(last) = s.chars().next_back() else {
        return;
    };
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    if is_word(last) {
        while s.chars().next_back().is_some_and(is_word) {
            s.pop();
        }
    } else {
        while s
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_whitespace() && !is_word(c))
        {
            s.pop();
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct LaunchArgs {
    recover_taskmgr: bool,
    no_elevate: bool,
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
        } else if arg.eq_ignore_ascii_case("--no-elevate") {
            out.no_elevate = true;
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

fn format_takeover_args(old_pid: u32, bounds: Option<WindowBounds>, tab: u8) -> String {
    let mut args = format!("--takeover-pid {old_pid}");
    if let Some(b) = bounds {
        let max_flag = u8::from(b.maximized);
        args.push_str(&format!(
            " --bounds {},{},{},{},{}",
            b.x, b.y, b.w, b.h, max_flag
        ));
    }
    args.push_str(&format!(" --tab {}", tab.min(8)));
    args
}

fn main() {
    init_dpi_awareness();
    let launch = parse_launch_args(std::env::args().skip(1));
    if launch.recover_taskmgr {
        match set_taskmgr_replacement(false) {
            Ok(()) => {
                show_message_box("Velt 安全恢复", "已恢复 Windows 默认任务管理器。", false);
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

    let mut instance_guard = if launch.takeover_pid.is_none() {
        let Some(guard) = try_acquire_single_instance() else {
            let _ = activate_existing_instance();
            return;
        };
        Some(guard)
    } else {
        None
    };

    if launch.takeover_pid.is_none() && !launch.no_elevate && !is_elevated() {
        drop(instance_guard.take());
        if relaunch_elevated() {
            return;
        }
        instance_guard = try_acquire_single_instance();
        if instance_guard.is_none() {
            let _ = activate_existing_instance();
            return;
        }
    }

    sync_taskmgr_replacement_if_needed();

    let mut config = WindowConfig::default();
    if let Some(b) = launch.bounds {
        config.x = Some(b.x);
        config.y = Some(b.y);
        config.width = b.w.max(config.min_width);
        config.height = b.h.max(config.min_height);
        config.maximized = b.maximized;
    }

    let app = VeltApp::new(launch.takeover_pid, launch.tab, instance_guard);
    if run_window(config, app).is_err() && is_taskmgr_replaced() {
        let _ = set_taskmgr_replacement(false);
        let _ = launch_native_taskmgr();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                no_elevate: false,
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
        );
        assert_eq!(
            formatted,
            "--takeover-pid 4242 --bounds -100,50,1100,700,1 --tab 5"
        );
    }

    use std::time::{Duration, Instant};

    #[test]
    fn detail_refresh_keeps_visible_data_and_does_not_queue_behind_slow_queries()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut app = VeltApp::new(None, None, None);
        let mut ui = VeltUi::new(96)?;
        ui.drawer_open = true;
        app.ui = Some(ui);
        app.state.mode = ViewMode::Pro;
        app.state.selected_pid = Some(std::process::id());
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
    fn missing_cached_process_path_is_resolved() {
        assert!(!resolve_process_path(std::process::id(), String::new()).is_empty());
        assert_eq!(resolve_process_path(0, "cached.exe".into()), "cached.exe");
    }

    #[test]
    fn page_switches_return_while_enumeration_is_blocked() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut app = VeltApp::new(None, None, None);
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
        let mut app = VeltApp::new(None, None, None);
        app.ui = Some(VeltUi::new(96)?);
        let hwnd = HWND::default();

        // Ctrl+F focuses search box
        app.on_key_down(hwnd, b'F' as u16, true);
        assert!(app.ui.as_ref().is_some_and(|u| u.search_focused));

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
        let mut app = VeltApp::new(None, None, None);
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
    fn ctrl_backspace_esc_and_secondary_inputs_clear_cleanly()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut app = VeltApp::new(None, None, None);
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
        assert!(app.ui.as_ref().is_some_and(|u| u.search_focused));
        app.on_key_down(hwnd, 0x1B, false);
        assert!(app.ui.as_ref().is_some_and(|u| !u.search_focused));

        // Hunter file input: Ctrl+Backspace on path + Ctrl+A + Delete
        if let Some(ui) = &mut app.ui {
            ui.hunter_file_focused = true;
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

        let mut app = VeltApp::new(None, None, None);
        app.ui = Some(VeltUi::new(96)?);
        let hwnd = HWND::default();
        let make_proc = |pid: u32, name: &str, category: ProcessCategory| ProcessSample {
            pid,
            ppid: 4,
            name: name.to_owned(),
            group: ProcessGroup::Background,
            cpu_percent: 1.0,
            private_working_set: 1024,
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
        app.state.selected_pid = Some(1001);
        assert!(app.is_pid_visible(1001));
        app.state.filter = ProcessFilter::System;
        app.clear_selection_if_hidden();
        assert_eq!(app.state.selected_pid, None);

        // Searching for another process hides a stale selected_pid and Del refuses to act on it.
        app.state.filter = ProcessFilter::All;
        app.state.selected_pid = Some(1001);
        app.on_key_down(hwnd, b'F' as u16, true);
        for ch in "svchost".chars() {
            app.on_char(hwnd, ch);
        }
        assert_eq!(app.state.selected_pid, None);

        // Even if selected_pid were manually set to a hidden PID, pressing Del clears it safely.
        if let Some(ui) = &mut app.ui {
            ui.search_focused = false;
            ui.set_active_tab(ActiveTab::Processes);
        }
        app.state.selected_pid = Some(1001);
        assert!(!app.is_pid_visible(1001));
        app.on_key_down(hwnd, 0x2E, false);
        assert_eq!(app.state.selected_pid, None);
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
}
