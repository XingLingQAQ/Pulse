use super::*;

#[path = "anomaly_allocation_tests.rs"]
mod anomaly_allocation_tests;
#[path = "performance_allocation_tests.rs"]
mod performance_allocation_tests;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static COUNT: Cell<Option<usize>> = const { Cell::new(None) };
}

struct CountingAllocator;

// SAFETY: allocation and deallocation are delegated to System with unchanged layouts.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = COUNT.try_with(|count| {
            if let Some(n) = count.get() {
                count.set(Some(n + 1));
            }
        });
        // SAFETY: forwards the allocator contract unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: ptr and layout originate from this allocator's System allocation.
        unsafe {
            System.dealloc(ptr, layout);
        }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let _ = COUNT.try_with(|count| {
            if let Some(n) = count.get() {
                count.set(Some(n + 1));
            }
        });
        // SAFETY: forwards the allocator contract unchanged.
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn with_render_window(
    width: i32,
    height: i32,
    test: impl FnOnce(HWND) -> Result<(), Box<dyn std::error::Error>>,
) -> Result<(), Box<dyn std::error::Error>> {
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
    // SAFETY: STATIC is built in; this test owns the hidden window until rendering finishes.
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            windows::core::w!("STATIC"),
            windows::core::w!("Velt regression"),
            WS_POPUP,
            0,
            0,
            width,
            height,
            None,
            None,
            None,
            None,
        )?
    };
    let result = test(hwnd);
    // SAFETY: the test closure has finished using its owned window.
    unsafe {
        DestroyWindow(hwnd)?;
    }
    result
}

fn assert_warmed_no_alloc(mut paint: impl FnMut()) {
    paint();
    paint();
    COUNT.with(|count| count.set(Some(0)));
    for _ in 0..3 {
        paint();
    }
    let allocations = COUNT.with(|count| count.replace(None)).unwrap_or(0);
    assert_eq!(
        allocations, 0,
        "warmed rendering must reuse Rust heap storage"
    );
}

#[test]
fn hotkey_recording_and_settings_frames_do_not_allocate() -> Result<(), Box<dyn std::error::Error>>
{
    with_render_window(720, 480, |hwnd| {
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.resize(720, 480, 96);
        let state = AppState::new();
        for theme in [Theme::light(), Theme::dark()] {
            ui.theme = theme;
            for hotkey in [None, velt_core::HotkeyConfig::new(15, 0x7B)] {
                ui.memory_clean_hotkey = hotkey;
                ui.set_active_tab(ActiveTab::Settings);
                ui.paint(hwnd, &state);
                ui.list_scroll.offset = ui.list_scroll.max_scroll();
                ui.list_scroll.target = ui.list_scroll.offset;
                assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
                assert!(
                    ui.hit_regions
                        .iter()
                        .any(|r| r.action == UiAction::RecordMemoryHotkey)
                );
                assert!(
                    ui.hit_regions
                        .iter()
                        .any(|r| r.action == UiAction::ClearMemoryHotkey)
                );
                ui.begin_hotkey_recording();
                assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
                assert!(ui.record_hotkey(0x4D, 0).is_none());
                assert!(ui.hotkey_recording && ui.hotkey_error.is_some());
                assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
                assert!(ui.record_hotkey(0x10, 4).is_none());
                assert!(ui.hotkey_recording);
                assert_eq!(
                    ui.record_hotkey(0x4D, 3),
                    velt_core::HotkeyConfig::new(3, 0x4D)
                );
                assert!(!ui.hotkey_recording);
                assert_eq!(ui.memory_clean_hotkey, hotkey);
                ui.begin_hotkey_recording();
                assert!(ui.record_hotkey(0x1B, 0).is_none());
                assert!(!ui.hotkey_recording);
                assert_eq!(ui.memory_clean_hotkey, hotkey);
                ui.set_active_tab(ActiveTab::MemoryCleaner);
                assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
            }
        }
        Ok(())
    })
}

#[test]
fn settings_pages_reflow_and_scroll_without_allocating_or_overlapping()
-> Result<(), Box<dyn std::error::Error>> {
    for (width, height, dpi) in [(720, 480, 96), (992, 624, 144), (1240, 780, 192)] {
        let scale = dpi as f32 / 96.0;
        let (w, h) = (
            (width as f32 * scale) as i32,
            (height as f32 * scale) as i32,
        );
        with_render_window(w, h, |hwnd| {
            let mut ui = VeltUi::new_with_font_scale(dpi, 110)?;
            ui.set_render_preference(RenderPreference::Software);
            ui.resize(w as u32, h as u32, dpi);
            ui.set_active_tab(ActiveTab::Settings);
            ui.floating_pill_enabled = true;
            ui.taskbar_display_enabled = true;
            ui.accent_color = AccentColor::Custom;
            ui.leak_ignored_processes = vec!["程序名称很长的示例.exe".into(), "example.exe".into()];
            ui.rules = (0..12)
                .map(|id| velt_core::WatchdogRule {
                    id,
                    process_pattern: format!("example-with-a-long-name-{id}.exe"),
                    action: velt_core::RuleAction::EcoQoS(true),
                    enabled: id % 2 == 0,
                })
                .collect();
            let state = AppState::new();
            for theme in [Theme::light(), Theme::dark()] {
                ui.theme = theme;
                for category in 0..tabs::settings::SETTINGS_CATEGORIES.len() {
                    ui.set_settings_category(category);
                    ui.paint(hwnd, &state);
                    for fraction in [0.0, 0.5, 1.0] {
                        ui.list_scroll.offset = ui.list_scroll.max_scroll() * fraction;
                        ui.list_scroll.target = ui.list_scroll.offset;
                        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
                        for (i, a) in ui.hit_regions.iter().enumerate() {
                            for b in ui.hit_regions.iter().skip(i + 1) {
                                let (a_rect, b_rect) = (a.rect, b.rect);
                                assert!(
                                    a_rect.x + a_rect.w <= b_rect.x + 0.01
                                        || b_rect.x + b_rect.w <= a_rect.x + 0.01
                                        || a_rect.y + a_rect.h <= b_rect.y + 0.01
                                        || b_rect.y + b_rect.h <= a_rect.y + 0.01,
                                    "{width}x{height}@{dpi}, page {category}: {:?} overlaps {:?}",
                                    a.action,
                                    b.action
                                );
                            }
                        }
                        let viewport = ui.list_scroll.viewport;
                        let expected_width = (viewport.w - 48.0).clamp(260.0, 820.0);
                        let left = (viewport.x + (viewport.w - expected_width) * 0.5).floor();
                        let right = left + expected_width;
                        let bounds = ui.settings_row_bounds.borrow();
                        assert!(!bounds.is_empty());
                        assert!(bounds.iter().any(|row| row.x == left));
                        for row in bounds.iter() {
                            assert_eq!(row.x, left, "{width}x{height}@{dpi}, page {category}");
                            assert_eq!(
                                row.w, expected_width,
                                "{width}x{height}@{dpi}, page {category}"
                            );
                            assert_eq!(
                                row.x + row.w,
                                right,
                                "{width}x{height}@{dpi}, page {category}"
                            );
                        }
                        for hit in &ui.hit_regions {
                            if hit.rect.y >= viewport.y {
                                assert!(hit.rect.y + hit.rect.h <= viewport.y + viewport.h + 0.01);
                            }
                        }
                    }
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn settings_trailing_controls_align_in_wide_and_stacked_rows()
-> Result<(), Box<dyn std::error::Error>> {
    for width in [720, 992, 1240] {
        with_render_window(width, 2400, |hwnd| {
            let mut ui = VeltUi::new_with_font_scale(96, 110)?;
            ui.set_render_preference(RenderPreference::Software);
            ui.resize(width as u32, 2400, 96);
            ui.set_active_tab(ActiveTab::Settings);
            ui.floating_pill_enabled = true;
            ui.taskbar_display_enabled = true;
            ui.accent_color = AccentColor::Custom;
            ui.rule_action_idx = 2;
            ui.leak_ignored_processes = vec!["example.exe".into()];
            ui.launch_at_startup = AutostartState::Enabled;
            ui.elevated_autostart = AutostartState::Enabled;
            ui.update_status = UpdateStatus::Available {
                latest_tag: "v0.2.6".into(),
                html_url: String::new(),
                download_url: None,
                summary: "更新说明".into(),
            };
            let state = AppState::new();
            for category in 0..tabs::settings::SETTINGS_CATEGORIES.len() {
                ui.set_settings_category(category);
                assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
                let bounds = ui.settings_row_bounds.borrow();
                let mut checked = 0;
                for hit in &ui.hit_regions {
                    if hit.rect.y < ui.list_scroll.viewport.y {
                        continue;
                    }
                    let inset = match hit.action {
                        UiAction::SetCloseBehavior(CloseBehavior::Exit)
                        | UiAction::SetThemeFollowSystem
                        | UiAction::SetFontScalePct(110)
                        | UiAction::SetRowDensity(2)
                        | UiAction::SetByteUnit(ByteUnit::DecimalSi)
                        | UiAction::SetTaskbarDisplaySide(1)
                        | UiAction::SetFloatingPillStyle(2)
                        | UiAction::SetFloatingPillOpacity(72)
                        | UiAction::SetTrayIconStyle(velt_core::TrayIconStyle::Number)
                        | UiAction::SetSampleInterval(2000) => 18.0,
                        UiAction::ToggleEscClosesWindow
                        | UiAction::ClearMemoryHotkey
                        | UiAction::ToggleAlwaysOnTop
                        | UiAction::ToggleLaunchAtStartup
                        | UiAction::ApplyCustomAccent
                        | UiAction::AddRule
                        | UiAction::FocusRuleMemory
                        | UiAction::CheckForUpdates
                        | UiAction::ToggleHardwareAcceleration
                        | UiAction::RestoreAllLeakIgnored
                        | UiAction::RestoreLeakIgnored(_)
                        | UiAction::ToggleElevatedAutostart
                        | UiAction::OpenColPicker
                        | UiAction::CycleDefaultTab => 16.0,
                        _ => continue,
                    };
                    let row = bounds
                        .iter()
                        .find(|row| hit.rect.y >= row.y && hit.rect.y + hit.rect.h <= row.y + row.h)
                        .expect("settings control inside a card");
                    assert_eq!(
                        hit.rect.x + hit.rect.w,
                        row.x + row.w - inset,
                        "width {width}, category {category}, {:?}",
                        hit.action
                    );
                    checked += 1;
                }
                assert!(
                    checked >= 2,
                    "category {category} must exercise trailing controls"
                );
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn settings_children_follow_parents_without_changing_saved_choices()
-> Result<(), Box<dyn std::error::Error>> {
    with_render_window(1240, 2400, |hwnd| {
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.resize(1240, 2400, 96);
        ui.set_active_tab(ActiveTab::Settings);
        let state = AppState::new();
        let has = |ui: &VeltUi, action: UiAction| ui.hit_regions.iter().any(|r| r.action == action);
        ui.set_settings_category(2);
        ui.floating_pill_enabled = false;
        ui.taskbar_display_enabled = false;
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        let collapsed_h = ui.list_scroll.content_h;
        assert!(has(&ui, UiAction::ToggleFloatingPill));
        assert!(has(&ui, UiAction::ToggleTaskbarDisplay));
        assert!(has(
            &ui,
            UiAction::SetTrayIconStyle(velt_core::TrayIconStyle::Sparkline)
        ));
        assert!(!has(&ui, UiAction::SetFloatingPillStyle(0)));
        assert!(!has(&ui, UiAction::SetTaskbarDisplaySide(0)));
        for (floating, taskbar, locked, through) in [
            (true, false, false, false),
            (true, false, true, false),
            (true, false, false, true),
            (false, true, false, false),
            (true, true, false, false),
        ] {
            ui.floating_pill_enabled = floating;
            ui.taskbar_display_enabled = taskbar;
            ui.floating_pill_locked = locked;
            ui.pill_click_through = through;
            assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
            assert!(ui.list_scroll.content_h > collapsed_h);
            assert_eq!(has(&ui, UiAction::SetTaskbarDisplaySide(0)), taskbar);
            assert_eq!(
                has(
                    &ui,
                    UiAction::ToggleTaskbarDisplayMetric(velt_core::METRIC_DISK)
                ),
                taskbar
            );
            assert_eq!(
                has(
                    &ui,
                    UiAction::ToggleFloatingPillMetric(velt_core::METRIC_DISK)
                ),
                floating
            );
            assert_eq!(
                has(&ui, UiAction::ToggleFloatingPillLocked),
                floating && !through
            );
            assert_eq!(
                has(&ui, UiAction::ToggleFloatingPillSnapEdge),
                floating && !locked && !through
            );
            assert!(ui.floating_pill_snap_edge);
        }
        ui.set_settings_category(1);
        for accent in [AccentColor::Custom, AccentColor::Mono] {
            ui.accent_color = accent;
            assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
            assert_eq!(
                has(&ui, UiAction::FocusCustomAccentInput),
                accent == AccentColor::Custom
            );
        }
        ui.set_focused_input(FocusedInput::CustomAccent);
        ui.set_accent_color(AccentColor::Mono);
        assert_eq!(ui.focused_input, FocusedInput::None);
        ui.set_settings_category(3);
        ui.leak_ignored_processes = vec!["example.exe".into()];
        for enabled in [true, false] {
            ui.leak_detection_enabled = enabled;
            assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
            assert_eq!(has(&ui, UiAction::RestoreLeakIgnored(0)), enabled);
            assert_eq!(ui.leak_ignored_processes, ["example.exe"]);
        }
        assert_eq!(
            ui.hit_regions
                .iter()
                .filter(|r| r.action == UiAction::ToggleHardwareAcceleration)
                .count(),
            1
        );
        assert!(!has(&ui, UiAction::SetAutoCleanThreshold(None)));
        assert!(has(&ui, UiAction::SelectTab(ActiveTab::MemoryCleaner)));
        ui.set_focused_input(FocusedInput::RuleInput);
        ui.set_settings_category(usize::MAX);
        assert_eq!(ui.settings_category, 4);
        assert_eq!(ui.focused_input, FocusedInput::None);
        Ok(())
    })
}

#[test]
fn settings_rule_shortcut_and_collapsing_groups_keep_controls_in_view()
-> Result<(), Box<dyn std::error::Error>> {
    with_render_window(720, 480, |hwnd| {
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.resize(720, 480, 96);
        ui.set_active_tab(ActiveTab::Settings);
        ui.leak_ignored_processes = (0..20).map(|i| format!("ignored-{i}.exe")).collect();
        ui.reveal_process_rules();
        ui.rule_input = "example.exe".into();
        ui.set_focused_input(FocusedInput::RuleInput);
        let state = AppState::new();
        ui.paint(hwnd, &state);
        assert!(ui.list_scroll.offset > 0.0);
        assert!(
            ui.hit_regions
                .iter()
                .any(|hit| hit.action == UiAction::AddRule)
        );
        let input = ui
            .hit_regions
            .iter()
            .find(|hit| hit.action == UiAction::FocusRuleInput)
            .unwrap();
        assert_eq!(
            ui.hit_test(input.rect.x + 5.0, input.rect.y + 5.0),
            UiAction::FocusRuleInput
        );
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));

        ui.set_settings_category(2);
        ui.floating_pill_enabled = true;
        ui.paint(hwnd, &state);
        ui.scroll_to_edge(true, 0);
        ui.paint(hwnd, &state);
        ui.floating_pill_enabled = false;
        ui.paint(hwnd, &state);
        assert_eq!(ui.list_scroll.offset, ui.list_scroll.max_scroll());
        assert!(
            ui.hit_regions
                .iter()
                .any(|hit| hit.action == UiAction::ToggleFloatingPill)
        );
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        Ok(())
    })
}

#[test]
fn ui_display_defaults_match_persisted_settings() -> Result<(), Box<dyn std::error::Error>> {
    let ui = VeltUi::new(96)?;
    let defaults = velt_core::VeltSettings::default();
    assert_eq!(ui.show_col_gpu, defaults.proc_col_gpu);
    assert_eq!(ui.show_col_net, defaults.proc_col_net);
    assert_eq!(ui.tray_icon_style, defaults.tray_icon_style);
    Ok(())
}

#[test]
fn elevated_autostart_settings_have_zero_allocation_steady_frames()
-> Result<(), Box<dyn std::error::Error>> {
    with_render_window(1240, 780, |hwnd| {
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.resize(1240, 780, 96);
        ui.set_active_tab(ActiveTab::Settings);
        let state = AppState::new();
        for elevated in [false, true] {
            ui.is_elevated = elevated;
            for status in [
                AutostartState::Enabled,
                AutostartState::Disabled,
                AutostartState::Unknown(
                    "读取启动项失败（0x80070005），请以管理员身份重启后重试".into(),
                ),
                AutostartState::Foreign,
                AutostartState::InvalidConfiguration,
            ] {
                ui.elevated_autostart = status.clone();
                ui.launch_at_startup = status.clone();
                for (category, action) in [
                    (4, UiAction::ToggleElevatedAutostart),
                    (0, UiAction::ToggleLaunchAtStartup),
                ] {
                    ui.set_settings_category(category);
                    ui.paint(hwnd, &state);
                    ui.scroll_to_edge(true, 0);
                    assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
                    let repair = ui
                        .hit_regions
                        .iter()
                        .find(|r| r.action == UiAction::RepairElevatedAutostartAccess);
                    assert_eq!(
                        repair.is_some(),
                        category == 4 && elevated && status != AutostartState::Foreign,
                    );
                    if let Some(repair) = repair {
                        let r = repair.rect;
                        assert_eq!(
                            ui.hit_test(r.x + r.w * 0.5, r.y + r.h * 0.5),
                            UiAction::RepairElevatedAutostartAccess,
                        );
                    }
                    let region = ui.hit_regions.iter().find(|r| r.action == action);
                    if matches!(status, AutostartState::Unknown(_) | AutostartState::Foreign) {
                        assert!(region.is_none());
                    } else {
                        let r = region.expect("startup switch or repair").rect;
                        assert_eq!(ui.hit_test(r.x + r.w * 0.5, r.y + r.h * 0.5), action);
                    }
                }
            }
        }
        Ok(())
    })
}

#[test]
fn memory_cleaner_logs_and_delete_confirmations_have_zero_allocation_frames()
-> Result<(), Box<dyn std::error::Error>> {
    with_render_window(1240, 780, |hwnd| {
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.resize(1240, 780, 96);
        let state = AppState::new();
        ui.set_active_tab(ActiveTab::MemoryCleaner);
        ui.memory_overview = MemoryOverview {
            phys_total_bytes: 16 << 30,
            phys_used_bytes: 10 << 30,
            phys_avail_bytes: 6 << 30,
            commit_total_bytes: 12 << 30,
            commit_limit_bytes: 32 << 30,
            system_cache_bytes: 3 << 30,
            kernel_paged_bytes: 200 << 20,
            kernel_nonpaged_bytes: 100 << 20,
            ..Default::default()
        };
        ui.mem_last_freed_bytes = Some(1 << 30);
        ui.mem_session_freed_bytes = 3 << 30;
        ui.mem_clean_logs = (0..8)
            .map(|i| MemoryCleanLogEntry {
                timestamp_unix: now_unix_secs() - i * 60,
                trigger: "手动",
                before_pct: 80,
                after_pct: 60,
                freed_bytes: if i % 2 == 0 { 2 << 30 } else { 0 },
            })
            .collect();
        for theme in [Theme::light(), Theme::dark()] {
            ui.theme = theme;
            assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
            ui.scroll_to_edge(true, 0);
            assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        }
        ui.set_active_tab(ActiveTab::Settings);
        for target in [
            DeleteConfirmTarget::Logoff {
                session: UserSession {
                    session_id: 1000,
                    username: "示例用户".into(),
                    domain: "测试".into(),
                    session_name: "Console".into(),
                    state: velt_core::SessionState::Active,
                    logon_time: 12345,
                },
            },
            DeleteConfirmTarget::Service {
                name: "Example".into(),
            },
            DeleteConfirmTarget::Startup {
                id: "startup".into(),
                name: "示例".into(),
                is_folder: true,
            },
            DeleteConfirmTarget::Startup {
                id: "startup".into(),
                name: "示例".into(),
                is_folder: false,
            },
        ] {
            ui.delete_confirm = Some(target);
            assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        }
        Ok(())
    })
}

#[test]
fn heatmap_empty_cell_hover_and_anomalies_repaint_without_allocating()
-> Result<(), Box<dyn std::error::Error>> {
    with_render_window(1240, 780, |hwnd| {
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.resize(1240, 780, 96);
        ui.set_active_tab(ActiveTab::Performance);
        ui.active_metric = PerfMetric::History;
        ui.history_view_mode = HistoryViewMode::Heatmap30d;
        let now = now_unix_secs();
        ui.set_history(
            (0..10)
                .map(|i| HistoryPoint {
                    timestamp_secs: now - (10 - i) * 60,
                    cpu_percent: 95.0,
                    memory_percent: 96.0,
                    disk_kbps: 0,
                    net_kbps: 0,
                    top_processes: Default::default(),
                })
                .collect::<Vec<_>>()
                .into(),
        );
        let state = AppState::new();
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        assert!(!ui.heatmap_anomalies.is_empty());
        let empty: Vec<_> = ui
            .heatmap_data
            .cells
            .iter()
            .enumerate()
            .filter(|(_, cell)| cell.sample_count == 0)
            .take(2)
            .map(|(i, _)| i)
            .collect();
        for i in empty {
            let r = ui.heatmap_cells[i];
            assert!(ui.update_hover(r.x + r.w * 0.5, r.y + r.h * 0.5));
            assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
            assert!(!ui.update_hover(r.x + r.w * 0.5, r.y + r.h * 0.5));
        }
        assert!(ui.update_hover(-1.0, -1.0));
        ui.active_metric = PerfMetric::Memory;
        ui.memory_overview.phys_total_bytes = 16 << 30;
        ui.memory_overview.phys_used_bytes = 10 << 30;
        ui.paint(hwnd, &state);
        let r = ui.mem_comp_rect;
        assert!(ui.update_hover(r.x + 5.0, r.y + 5.0));
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        assert!(ui.fmt_buf.contains("已压缩内存"));
        assert!(!ui.update_hover(r.x + 6.0, r.y + 5.0));
        assert!(ui.update_hover(-1.0, -1.0));
        Ok(())
    })
}

#[test]
fn all_port_addresses_remain_cached_beyond_64_entries() -> Result<(), Box<dyn std::error::Error>> {
    with_render_window(1240, 780, |hwnd| {
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.resize(1240, 780, 96);
        ui.set_active_tab(ActiveTab::Hunter);
        ui.hunter_mode = HunterMode::Port;
        let mut state = AppState::new();
        state.apply_snapshot(Arc::new(velt_core::SystemSnapshot {
            timestamp_ms: 1000,
            summary: Default::default(),
            processes: vec![],
            ports: (0..90)
                .map(|i| velt_core::ListeningPort {
                    protocol: PortProtocol::Tcp,
                    local_addr: format!("10.0.0.{i}"),
                    local_port: 8000 + i,
                    pid: 2000,
                    process_name: "sample.exe".into(),
                    state: "LISTEN",
                })
                .collect(),
        }));
        ui.paint(hwnd, &state);
        for fraction in 0..=12 {
            ui.list_scroll.offset = ui.list_scroll.max_scroll() * fraction as f32 / 12.0;
            ui.list_scroll.target = ui.list_scroll.offset;
            ui.paint(hwnd, &state);
        }
        assert!(ui.port_addr_cache.len() > 64);
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        Ok(())
    })
}

#[test]
fn horizontal_process_columns_translate_and_clip_headers_rows_and_dividers()
-> Result<(), Box<dyn std::error::Error>> {
    with_render_window(720, 480, |hwnd| {
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.resize(720, 480, 96);
        ui.proc_extra_cols = velt_core::EXTRA_COL_ALL_MASK;
        let mut state = AppState::new();
        state.mode = ViewMode::Pro;
        state.apply_snapshot(Arc::new(velt_core::SystemSnapshot {
            timestamp_ms: 1000,
            summary: Default::default(),
            processes: vec![watch_process()],
            ports: vec![],
        }));
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        let view = ui.process_hscroll.viewport;
        assert!(ui.process_hscroll.max_scroll() > 100.0);
        let name_x = ui
            .hit_regions
            .iter()
            .find(|r| r.action == UiAction::SortBy(SortColumn::Name))
            .map(|r| r.rect.x);
        assert!(name_x.is_some());
        assert!(ui.scroll_at(view.x + 10.0, view.y + 8.0, -100.0, 1));
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        assert_eq!(ui.process_hscroll.offset, ui.process_hscroll.max_scroll());
        assert!(
            !ui.hit_regions
                .iter()
                .any(|r| r.action == UiAction::SortBy(SortColumn::Name))
        );
        for r in &ui.rclick_regions {
            if matches!(
                r.target,
                ContextTarget::Process { .. } | ContextTarget::ProcessHeader
            ) {
                assert!(r.rect.x >= view.x && r.rect.x + r.rect.w <= view.x + view.w + 0.01);
            }
        }
        assert!(
            ui.col_dividers
                .iter()
                .filter(|d| d.table_id == 0)
                .all(|d| d.x >= view.x && d.x <= view.x + view.w)
        );
        let thumb = ui.process_hscroll.thumb;
        assert!(ui.start_scrollbar_drag(thumb.x + 1.0, thumb.y + 1.0));
        assert!(ui.update_hover(view.x + 1.0, thumb.y + 1.0));
        ui.stop_scrollbar_drag();
        assert_eq!(ui.process_hscroll.offset, 0.0);
        Ok(())
    })
}

#[test]
fn minimum_history_window_wraps_controls_and_top_five_and_clips_hits()
-> Result<(), Box<dyn std::error::Error>> {
    for dpi in [96, 144, 192] {
        let scale = dpi as f32 / 96.0;
        with_render_window((720.0 * scale) as i32, (480.0 * scale) as i32, |hwnd| {
            let mut ui = VeltUi::new(dpi)?;
            ui.set_render_preference(RenderPreference::Software);
            ui.resize((720.0 * scale) as u32, (480.0 * scale) as u32, dpi);
            ui.set_active_tab(ActiveTab::Performance);
            ui.active_metric = PerfMetric::History;
            let now = now_unix_secs().saturating_sub(120);
            ui.set_history(
                vec![HistoryPoint {
                    timestamp_secs: now - 60,
                    cpu_percent: 25.0,
                    memory_percent: 40.0,
                    disk_kbps: 0,
                    net_kbps: 0,
                    top_processes: Default::default(),
                }]
                .into(),
            );
            ui.set_history_zoom(Some((now - 600, now)));
            let state = AppState::new();
            assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
            assert_eq!(
                ui.history_cache_key.as_ref().map(|key| key.1),
                Some(now / 60)
            );
            let viewport = ui.list_scroll.viewport;
            let controls: Vec<_> = ui
                .hit_regions
                .iter()
                .filter(|r| {
                    matches!(
                        r.action,
                        UiAction::SetHistoryMetric(_)
                            | UiAction::SetHistoryWindow7d(_)
                            | UiAction::ResetHistoryZoom
                    )
                })
                .map(|r| r.rect)
                .collect();
            assert_eq!(controls.len(), 7);
            for (i, r) in controls.iter().enumerate() {
                assert!(r.x >= viewport.x && r.x + r.w <= viewport.x + viewport.w + 0.01);
                assert!(r.y >= viewport.y && r.y + r.h <= viewport.y + viewport.h + 0.01);
                for other in &controls[i + 1..] {
                    assert!(r.intersect(*other).is_none());
                }
            }
            assert!(ui.history_top_rects[4].y > ui.history_top_rects[0].y);
            for r in ui.history_top_rects {
                assert!(r.x >= viewport.x && r.x + r.w <= viewport.x + viewport.w + 0.01);
            }
            assert!(ui.scroll_to_edge(true, 0));
            assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
            for r in ui.history_top_rects {
                assert!(r.y >= viewport.y && r.y + r.h <= viewport.y + viewport.h + 0.01);
            }
            for hit in &ui.hit_regions {
                if matches!(
                    hit.action,
                    UiAction::SetHistoryMetric(_)
                        | UiAction::SetHistoryWindow7d(_)
                        | UiAction::ResetHistoryZoom
                        | UiAction::TogglePinHistoryPoint
                ) {
                    assert!(
                        hit.rect.y >= viewport.y
                            && hit.rect.y + hit.rect.h <= viewport.y + viewport.h + 0.01
                    );
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn watch_strip_scroll_exposes_every_program_at_minimum_width()
-> Result<(), Box<dyn std::error::Error>> {
    with_render_window(720, 480, |hwnd| {
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.resize(720, 480, 96);
        ui.set_active_tab(ActiveTab::Performance);
        ui.active_metric = PerfMetric::History;
        ui.history_view_mode = HistoryViewMode::ProcessWatch;
        let mut state = AppState::new();
        for i in 0..velt_state::MAX_WATCHED_PROGRAMS {
            state
                .process_watch
                .toggle_watch("", &format!("程序{i}.exe"), None, 1000)?;
        }
        ui.paint(hwnd, &state);
        let mut seen = [false; velt_state::MAX_WATCHED_PROGRAMS];
        loop {
            assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
            let view = ui.watch_hscroll.viewport;
            for hit in &ui.hit_regions {
                if let UiAction::SelectWatchProgram(i) = hit.action {
                    seen[i] = true;
                    assert!(
                        hit.rect.x >= view.x && hit.rect.x + hit.rect.w <= view.x + view.w + 0.01
                    );
                }
            }
            if !ui.scroll_at(view.x + 2.0, view.y + 2.0, -1.0, 0) {
                break;
            }
        }
        assert!(seen.into_iter().all(|v| v));
        Ok(())
    })
}

#[test]
fn network_adapter_hits_stay_within_scrolled_list() -> Result<(), Box<dyn std::error::Error>> {
    with_render_window(1240, 780, |hwnd| {
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.resize(1240, 780, 96);
        ui.set_active_tab(ActiveTab::Performance);
        ui.active_metric = PerfMetric::Network;
        let mut state = AppState::new();
        state.apply_snapshot(Arc::new(velt_core::SystemSnapshot {
            timestamp_ms: 1000,
            processes: vec![],
            ports: vec![],
            summary: velt_core::SystemSummary {
                net_adapters: (0..20)
                    .map(|luid| velt_core::NetworkAdapterSample {
                        luid,
                        name: format!("网卡{luid}"),
                        description: String::new(),
                        is_hardware: true,
                        is_default_egress: false,
                        rx_bytes_per_sec: 0,
                        tx_bytes_per_sec: 0,
                        link_speed_bps: 1_000_000_000,
                    })
                    .collect(),
                ..Default::default()
            },
        }));
        ui.paint(hwnd, &state);
        ui.list_scroll.offset = 15.0;
        ui.list_scroll.target = 15.0;
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        let view = ui.list_scroll.viewport;
        let mut count = 0;
        for hit in &ui.hit_regions {
            if let UiAction::SelectNetAdapter(Some(_)) = hit.action {
                count += 1;
                assert!(hit.rect.y >= view.y && hit.rect.y + hit.rect.h <= view.y + view.h + 0.01);
            }
        }
        assert!(count > 0);
        Ok(())
    })
}

fn watch_process() -> velt_core::ProcessSample {
    velt_core::ProcessSample {
        pid: 2000,
        ppid: 4,
        name: "sample.exe".into(),
        group: velt_core::ProcessGroup::App,
        cpu_percent: 25.0,
        private_working_set: 64 * 1024 * 1024,
        working_set_size: 0,
        disk_bytes_per_sec: 4096,
        net_bps: 0,
        threads: 4,
        handles: 80,
        priority_base: 8,
        is_suspended: false,
        session_id: 1,
        commit_bytes: 96 * 1024 * 1024,
        kernel_percent: 5.0,
        user_percent: 20.0,
        read_total_bytes: 0,
        write_total_bytes: 0,
        create_time: 100,
        exe_path: Arc::from("C:\\Apps\\sample.exe"),
        file_description: Arc::from("Sample"),
        window_title: String::new(),
        subprocess_role: String::new(),
        semantic_tag: String::new(),
        user: Arc::from("User"),
        arch: "x64".into(),
        integrity: "中".into(),
        is_efficiency_mode: false,
        is_hung: false,
        has_visible_window: true,
        category: velt_core::ProcessCategory::App,
        gpu_percent: 75.0,
        context_switches: 0,
        hard_faults: 0,
        paged_pool_bytes: 0,
        non_paged_pool_bytes: 0,
        gpu_dedicated_bytes: 0,
        gpu_shared_bytes: 0,
        command_line: Arc::from(""),
        file_version: Arc::from(""),
    }
}

#[test]
fn nonempty_watch_cache_updates_after_sample_361_and_metric_program_run_switches()
-> Result<(), Box<dyn std::error::Error>> {
    with_render_window(1240, 780, |hwnd| {
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.resize(1240, 780, 96);
        ui.set_active_tab(ActiveTab::Performance);
        ui.active_metric = PerfMetric::History;
        ui.history_view_mode = HistoryViewMode::ProcessWatch;
        let mut state = AppState::new();
        let mut process = watch_process();
        let now = now_unix_secs();
        state
            .process_watch
            .toggle_watch(&process.exe_path, &process.name, Some(&process), now)?;
        for _ in 1..360 {
            state
                .process_watch
                .record_snapshot(std::slice::from_ref(&process), now);
        }
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        assert_eq!(ui.watch_series.len(), 360);
        assert!(ui.watch_series.iter().all(|&value| value == 25.0));
        let before = ui.watch_revision;
        assert_eq!(ui.painter.chart_revision(2), Some(before));

        process.cpu_percent = 40.0;
        state
            .process_watch
            .record_snapshot(std::slice::from_ref(&process), now);
        ui.paint(hwnd, &state);
        assert_eq!(ui.watch_series.len(), 360);
        assert_eq!(ui.watch_series.last(), Some(&40.0));
        assert!(ui.watch_revision > before);
        assert_eq!(ui.painter.chart_revision(2), Some(ui.watch_revision));
        let before = ui.watch_revision;
        ui.watch_metric = WatchMetric::Gpu;
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        assert!(ui.watch_series.iter().all(|&value| value == 75.0));
        assert!(ui.watch_revision > before);
        assert_eq!(ui.painter.chart_revision(2), Some(ui.watch_revision));

        let mut other = process.clone();
        other.name = "other.exe".into();
        other.exe_path = Arc::from("C:\\Apps\\other.exe");
        other.pid += 1;
        other.gpu_percent = 12.0;
        state
            .process_watch
            .toggle_watch(&other.exe_path, &other.name, Some(&other), now)?;
        state
            .process_watch
            .record_snapshot(&[process.clone(), other.clone()], now);
        let before = ui.watch_revision;
        ui.watch_selected_prog = 1;
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        assert_eq!(ui.watch_series, [12.0, 12.0]);
        assert!(ui.watch_revision > before);
        assert_eq!(ui.painter.chart_revision(2), Some(ui.watch_revision));

        other.create_time += 1;
        other.gpu_percent = 90.0;
        state.process_watch.record_snapshot(&[other.clone()], now);
        state.process_watch.record_snapshot(&[other], now);
        let before = ui.watch_revision;
        ui.watch_selected_run = 1;
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        assert_eq!(ui.watch_series, [90.0, 90.0]);
        assert!(ui.watch_revision > before);
        assert_eq!(ui.painter.chart_revision(2), Some(ui.watch_revision));
        Ok(())
    })
}

#[test]
fn zoomed_and_empty_history_frames_reuse_labels_and_geometry()
-> Result<(), Box<dyn std::error::Error>> {
    with_render_window(1240, 780, |hwnd| {
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.resize(1240, 780, 96);
        ui.set_active_tab(ActiveTab::Performance);
        ui.active_metric = PerfMetric::History;
        let now = now_unix_secs();
        ui.set_history(
            [600, 300, 60]
                .into_iter()
                .map(|age| HistoryPoint {
                    timestamp_secs: now - age,
                    cpu_percent: 25.0,
                    memory_percent: 40.0,
                    disk_kbps: 0,
                    net_kbps: 0,
                    top_processes: Default::default(),
                })
                .collect::<Vec<_>>()
                .into(),
        );
        let state = AppState::new();
        for range in [(now - 900, now), (now - 3600, now - 1800)] {
            ui.set_history_zoom(Some(range));
            assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
            assert!(ui.history_plot.w > 0.0);
        }
        assert!(ui.history_cpu.is_empty());
        Ok(())
    })
}

#[test]
fn pill_styles_and_constrained_dpi_viewports_have_zero_allocation_steady_frames()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::pill::{
        FloatingPillView, PillDisplayConfig, PillMetrics, PillStyle, TaskbarDisplayConfig,
        pill_dimensions, taskbar_dimensions,
    };
    let metrics = PillMetrics {
        cpu_pct: 25.0,
        mem_pct: 42.0,
        mem_used_bytes: 14_170_000_000,
        rx_bps: 123456,
        tx_bps: 9876543,
        gpu_pct: Some(70.0),
        npu_pct: Some(8.0),
        disk_pct: Some(14.0),
        temp_celsius: Some(52),
        cpu_spark: [25.0; 16],
    };
    for dpi in [96, 144, 192] {
        let scale = dpi as f32 / 96.0;
        for style in [
            PillStyle::Compact,
            PillStyle::Card,
            PillStyle::Micro,
            PillStyle::Ring,
        ] {
            for constrained in [false, true] {
                let mut cfg = PillDisplayConfig {
                    style,
                    metrics: velt_core::MonitorMetrics::from_bits(velt_core::METRIC_ALL_MASK),
                    ..Default::default()
                };
                let (w, h) = if constrained {
                    (48.0, 22.0)
                } else {
                    pill_dimensions(&cfg, true, true)
                };
                let width = (w * scale).round() as i32;
                let height = (h * scale).round() as i32;
                with_render_window(width, height, |hwnd| {
                    let mut view = FloatingPillView::new(dpi, Theme::light())?;
                    view.set_render_preference(RenderPreference::Software);
                    for theme in [Theme::light(), Theme::dark()] {
                        view.theme = theme;
                        for unit in [ByteUnit::Legacy, ByteUnit::BinaryIec, ByteUnit::DecimalSi] {
                            cfg.byte_unit = unit;
                            assert_warmed_no_alloc(|| view.paint(hwnd, &cfg, metrics));
                        }
                    }
                    assert!((view.width - width as f32 / scale).abs() < 0.01);
                    assert!((view.height - height as f32 / scale).abs() < 0.01);
                    Ok(())
                })?;
            }
        }
        for (vertical, constrained) in [(false, false), (false, true), (true, false)] {
            let mut tb_cfg = TaskbarDisplayConfig {
                metrics: velt_core::MonitorMetrics::from_bits(velt_core::METRIC_ALL_MASK),
                vertical,
                ..Default::default()
            };
            let (w, h) = if constrained {
                (64.0, 24.0)
            } else {
                taskbar_dimensions(&tb_cfg, true, true)
            };
            let width = (w * scale).round() as i32;
            let height = (h * scale).round() as i32;
            with_render_window(width, height, |hwnd| {
                let mut view = FloatingPillView::new(dpi, Theme::light())?;
                view.set_render_preference(RenderPreference::Software);
                for dark_taskbar in [false, true] {
                    tb_cfg.dark_taskbar = dark_taskbar;
                    for unit in [ByteUnit::Legacy, ByteUnit::BinaryIec, ByteUnit::DecimalSi] {
                        tb_cfg.byte_unit = unit;
                        assert_warmed_no_alloc(|| view.paint_taskbar(hwnd, &tb_cfg, metrics));
                    }
                }
                Ok(())
            })?;
        }
    }
    Ok(())
}

#[test]
fn npu_history_navigation_and_submenu_remain_clickable_at_480_dip()
-> Result<(), Box<dyn std::error::Error>> {
    for dpi in [96, 144, 192] {
        let scale = dpi as f32 / 96.0;
        let width = (1000.0 * scale) as i32;
        let height = (480.0 * scale) as i32;
        with_render_window(width, height, |hwnd| {
            let mut ui = VeltUi::new(dpi)?;
            ui.set_render_preference(RenderPreference::Software);
            ui.resize(width as u32, height as u32, dpi);
            ui.set_active_tab(ActiveTab::Performance);
            let mut state = AppState::new();
            state.apply_snapshot(Arc::new(velt_core::SystemSnapshot {
                timestamp_ms: 1000,
                summary: velt_core::SystemSummary {
                    npus: vec![velt_core::NpuAdapterSample {
                        luid: 1,
                        name: "NPU".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                processes: Vec::new(),
                ports: Vec::new(),
            }));
            ui.paint(hwnd, &state);
            let nav = ui.perf_nav_scroll.viewport;
            assert!(ui.perf_nav_scroll.content_h > nav.h);
            let main_offset = ui.list_scroll.offset;
            assert!(ui.scroll_at(nav.x + 20.0, nav.y + 20.0, -100.0, 0));
            assert_eq!(ui.list_scroll.offset, main_offset);
            assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
            let history = ui
                .hit_regions
                .iter()
                .find(|hit| hit.action == UiAction::SelectMetric(PerfMetric::History))
                .expect("History must be reachable below NPU")
                .rect;
            assert_eq!(history.h, 50.0);
            assert!(history.y >= nav.y && history.y + history.h <= nav.y + nav.h + 0.01);
            for y in [history.y + 1.0, history.y + history.h - 1.0] {
                assert_eq!(
                    ui.hit_test(history.x + 20.0, y),
                    UiAction::SelectMetric(PerfMetric::History)
                );
            }

            for x in [120.0, 900.0] {
                ui.rclick_regions.clear();
                ui.context_titles = "sample.exe".into();
                ui.rclick_regions.push(RClickRegion {
                    rect: Rect::new(0.0, 0.0, 1000.0, 480.0),
                    title: 0..ui.context_titles.len(),
                    target: ContextTarget::Process {
                        pid: 7777,
                        create_time: 42,
                        has_children: false,
                        is_expanded: false,
                        is_suspended: false,
                        has_exe: true,
                        has_window: false,
                        is_watched: false,
                        is_explorer: false,
                    },
                });
                assert!(ui.open_context_menu_at(x, 200.0));
                ui.menu_progress = 1.0;
                let parent_idx = ui
                    .context_menu
                    .items
                    .iter()
                    .position(|item| item.label == "性能与调度")
                    .unwrap();
                assert!(ui.open_context_submenu(parent_idx));
                ui.paint(hwnd, &state);
                let sub = ui.context_menu.submenu_rect.unwrap();
                assert!(sub.y >= MENU_MARGIN && sub.y + sub.h <= 480.0 - MENU_MARGIN);
                let parent = ui
                    .context_menu
                    .parent_item_rect(parent_idx, 1000.0, 480.0, 0.0, 1.0)
                    .unwrap();
                let anchor = (parent.x + parent.w * 0.5, parent.y + parent.h * 0.5);
                ui.update_hover(anchor.0, anchor.1);
                let edge = if sub.x > anchor.0 {
                    sub.x
                } else {
                    sub.x + sub.w
                };
                ui.update_hover(
                    anchor.0 + (edge - anchor.0) * 0.6,
                    anchor.1 + (sub.y + sub.h - anchor.1) * 0.4,
                );
                assert_eq!(ui.context_menu.active_submenu, Some(parent_idx));
                let parent_scroll = ui.context_menu_scroll;
                assert!(ui.scroll_at(sub.x + sub.w * 0.5, sub.y + 20.0, -100.0, 0));
                assert_eq!(ui.context_menu_scroll, parent_scroll);
                assert!(ui.context_menu.submenu_scroll_y > 0.0);
                assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
                let last = ui
                    .hit_regions
                    .iter()
                    .find(|hit| hit.action == UiAction::AddProcessRulePid(7777))
                    .expect("last submenu item must be reachable")
                    .rect;
                assert_eq!(last.h, MENU_ITEM_H);
                assert!(last.y >= sub.y && last.y + last.h <= sub.y + sub.h);
                assert_eq!(
                    ui.hit_test(last.x + 10.0, last.y + last.h - 1.0),
                    UiAction::AddProcessRulePid(7777)
                );
                let main = ui.context_menu.compute_main_rect(1000.0, 480.0, 1.0).0;
                ui.scroll_at(main.x + 10.0, main.y + 20.0, -1.0, 0);
                assert_eq!(
                    ui.context_menu.submenu_scroll_y,
                    (ContextMenuState::compute_items_height(
                        &ui.context_menu.items[parent_idx].submenu
                    ) + MENU_PAD * 2.0
                        - sub.h)
                        .max(0.0)
                );
                ui.close_context_menu();
                assert_eq!(ui.context_menu.submenu_scroll_y, 0.0);
                assert!(ui.context_menu.submenu_anchor.is_none());
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn memory_tooltips_and_smart_transfer_totals_reuse_format_buffers()
-> Result<(), Box<dyn std::error::Error>> {
    with_render_window(1240, 780, |hwnd| {
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        let mut state = AppState::new();
        state.apply_snapshot(Arc::new(velt_core::SystemSnapshot {
            timestamp_ms: 1000,
            summary: velt_core::SystemSummary {
                memory_total_bytes: 16 << 30,
                memory_used_bytes: 10 << 30,
                memory_compressed_bytes: Some(0),
                ..Default::default()
            },
            processes: Vec::new(),
            ports: Vec::new(),
        }));
        ui.memory_overview = MemoryOverview {
            phys_total_bytes: 16 << 30,
            phys_used_bytes: 10 << 30,
            system_cache_bytes: 3 << 30,
            compressed_bytes: Some(2 << 30),
            ..Default::default()
        };
        ui.set_active_tab(ActiveTab::Performance);
        ui.active_metric = PerfMetric::Memory;
        ui.hover_pos = (280.0, 426.0);
        let panel = Rect::new(20.0, 44.0, 1100.0, 680.0);
        for theme in [Theme::light(), Theme::dark()] {
            ui.theme = theme;
            assert_warmed_no_alloc(|| {
                ui.painter.begin(hwnd, theme.panel).unwrap();
                ui.hit_regions.clear();
                ui.draw_performance_tab(panel, &state);
                ui.painter.end();
            });
            assert_eq!(
                ui.mem_comp_targets[1], 0.0,
                "sampled zero must not use stale compression"
            );
        }
        let mut pending = (**state.latest.as_ref().unwrap()).clone();
        pending.summary.telemetry_pending = true;
        pending.summary.memory_compressed_bytes = Some(2 << 30);
        state.apply_snapshot(Arc::new(pending));
        assert_warmed_no_alloc(|| {
            ui.painter.begin(hwnd, ui.theme.panel).unwrap();
            ui.hit_regions.clear();
            ui.draw_performance_tab(panel, &state);
            ui.painter.end();
        });
        assert_eq!(ui.mem_comp_targets[1], 0.0);
        assert!(ui.fmt_buf.contains("已压缩内存: —"));
        ui.hover_pos = (-1.0, -1.0);
        ui.active_metric = PerfMetric::Disk;
        ui.disk_smart_view = true;
        ui.disk_smart_health = vec![
            velt_core::DiskSmartHealth {
                drive_index: 0,
                model: "Test NVMe 0".into(),
                protocol: velt_core::DiskBusProtocol::Nvme,
                status: velt_core::SmartHealthStatus::Healthy,
                status_detail: String::new(),
                remaining_life_percent: Some(99),
                temperature_celsius: Some(34),
                power_on_hours: Some(123),
                power_cycles: Some(45),
                data_read_bytes: Some(123 << 30),
                data_written_bytes: Some(45 << 30),
                media_errors: Some(0),
            },
            velt_core::DiskSmartHealth {
                drive_index: 1,
                model: "Test NVMe 1".into(),
                protocol: velt_core::DiskBusProtocol::Nvme,
                status: velt_core::SmartHealthStatus::Healthy,
                status_detail: String::new(),
                remaining_life_percent: Some(97),
                temperature_celsius: Some(38),
                power_on_hours: Some(210),
                power_cycles: Some(60),
                data_read_bytes: Some(256 << 30),
                data_written_bytes: Some(90 << 30),
                media_errors: Some(0),
            },
        ];
        for (read, written) in [
            (Some(123 << 30), Some(45 << 30)),
            (Some(123 << 30), None),
            (None, Some(45 << 30)),
        ] {
            let health = &mut ui.disk_smart_health[0];
            health.data_read_bytes = read;
            health.data_written_bytes = written;
            assert_warmed_no_alloc(|| {
                ui.painter.begin(hwnd, ui.theme.panel).unwrap();
                ui.hit_regions.clear();
                ui.draw_performance_tab(panel, &state);
                ui.painter.end();
                assert!(ui.perf_text.is_some());
                for action in [
                    UiAction::RefreshDiskSmart,
                    UiAction::SetDiskViewSmart(false),
                    UiAction::SetDiskViewSmart(true),
                ] {
                    assert!(
                        ui.hit_regions.iter().any(|r| r.action == action),
                        "SMART controls must survive every frame"
                    );
                }
            });
        }
        Ok(())
    })
}

#[test]
fn per_nic_updates_and_warmed_network_frames_do_not_allocate()
-> Result<(), Box<dyn std::error::Error>> {
    use velt_core::{NetworkAdapterSample, SystemSnapshot, SystemSummary};
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
    // SAFETY: STATIC is built in; this test owns the hidden window until all paint calls finish.
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            windows::core::w!("STATIC"),
            windows::core::w!("Velt NIC allocation test"),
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
        let mut state = AppState::new();
        let sample = Arc::new(SystemSnapshot {
            timestamp_ms: 1000,
            summary: SystemSummary {
                net_adapters: (1..=3)
                    .map(|luid| NetworkAdapterSample {
                        luid,
                        name: format!("网卡 {luid}"),
                        description: "网络适配器".into(),
                        is_hardware: luid < 3,
                        is_default_egress: luid == 3,
                        rx_bytes_per_sec: luid * 65536,
                        tx_bytes_per_sec: luid * 32768,
                        link_speed_bps: 1_000_000_000,
                    })
                    .collect(),
                ..Default::default()
            },
            processes: Vec::new(),
            ports: Vec::new(),
        });
        state.apply_snapshot(sample.clone());
        let samples: Vec<_> = (2..=126)
            .map(|second| {
                let mut next = (*sample).clone();
                next.timestamp_ms = second * 1000;
                Arc::new(next)
            })
            .collect();
        COUNT.with(|count| count.set(Some(0)));
        for next in &samples {
            state.apply_snapshot(next.clone());
        }
        let allocations = COUNT.with(|count| count.replace(None)).unwrap_or(0);
        assert_eq!(allocations, 0, "steady per-NIC history updates");
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.resize(1240, 780, 96);
        ui.set_active_tab(ActiveTab::Performance);
        ui.active_metric = PerfMetric::Network;
        for theme in [Theme::light(), Theme::dark()] {
            ui.theme = theme;
            for selected in [None, Some(1), Some(3), Some(2), Some(1), Some(999)] {
                state.select_net_adapter(selected);
                ui.paint(hwnd, &state);
                ui.paint(hwnd, &state);
                COUNT.with(|count| count.set(Some(0)));
                for _ in 0..3 {
                    ui.paint(hwnd, &state);
                }
                let allocations = COUNT.with(|count| count.replace(None)).unwrap_or(0);
                assert_eq!(
                    allocations, 0,
                    "network frames after selecting {selected:?}"
                );
            }
        }
        Ok(())
    })();
    // SAFETY: rendering has finished and this test owns hwnd.
    unsafe {
        DestroyWindow(hwnd)?;
    }
    result
}

#[test]
fn telemetry_units_permissions_and_disk_availability_preserve_allocation_free_frames()
-> Result<(), Box<dyn std::error::Error>> {
    with_render_window(1240, 780, |hwnd| {
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.show_col_disk = true;
        ui.show_col_net = true;
        let mut state = AppState::new();
        let mut process = watch_process();
        process.disk_bytes_per_sec = 4096;
        process.net_bps = 0;
        let mut snap = velt_core::SystemSnapshot {
            timestamp_ms: 1000,
            summary: velt_core::SystemSummary {
                disk_total_bytes_per_sec: 4096,
                memory_used_bytes: 1_048_576,
                memory_total_bytes: 2_097_152,
                net_rx_bytes_per_sec: 4096,
                process_net_access_denied: true,
                ..Default::default()
            },
            processes: vec![process],
            ports: Vec::new(),
        };
        for unit in [ByteUnit::Legacy, ByteUnit::BinaryIec, ByteUnit::DecimalSi] {
            ui.byte_unit = unit;
            for available in [false, true] {
                snap.summary.disk_throughput_available = available;
                snap.summary.disk_active_available = available;
                state.apply_snapshot(Arc::new(snap.clone()));
                assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
                assert_eq!(
                    ui.kpi_text[2].1,
                    if available {
                        format_rate_unit(4096, unit)
                    } else {
                        "—".into()
                    }
                );
                assert_eq!(ui.kpi_text[0].0, "0.0%");
                assert!(ui.kpi_text[3].1.contains("管理员权限"));
                assert_eq!(ui.kpi_text[1].0, format_mem_unit(1_048_576, unit));
            }
        }
        Ok(())
    })
}

#[test]
fn disk_performance_distinguishes_unavailable_idle_and_disconnected_samples()
-> Result<(), Box<dyn std::error::Error>> {
    with_render_window(1240, 780, |hwnd| {
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.set_active_tab(ActiveTab::Performance);
        ui.active_metric = PerfMetric::Disk;
        let mut state = AppState::new();
        let mut snap = velt_core::SystemSnapshot {
            timestamp_ms: 1000,
            summary: velt_core::SystemSummary {
                disks: vec![velt_core::DiskSample {
                    instance: "1 D:".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            processes: Vec::new(),
            ports: Vec::new(),
        };
        for available in [false, true] {
            for rate in [0, 4096] {
                snap.summary.disk_active_available = available;
                snap.summary.disk_throughput_available = available;
                snap.summary.disk_total_bytes_per_sec = rate;
                snap.summary.disks[0].active_available = available;
                snap.summary.disks[0].throughput_available = available;
                snap.summary.disks[0].read_bytes_per_sec = rate;
                state.apply_snapshot(Arc::new(snap.clone()));
                for selected in [None, Some("1 D:".to_owned())] {
                    state.select_disk(selected);
                    assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
                    let (_, big, _, stats) = ui.perf_text.as_ref().unwrap();
                    let expected = if available {
                        format_rate_unit(rate, ui.byte_unit)
                    } else {
                        "—".into()
                    };
                    assert_eq!(big, &expected);
                    assert_eq!(stats[1].1, expected);
                    assert_eq!(stats[0].1, if available { "0.0%" } else { "—" });
                }
            }
        }
        snap.summary.disks.clear();
        snap.summary.disk_throughput_available = false;
        snap.summary.disk_active_available = false;
        state.apply_snapshot(Arc::new(snap));
        assert!(state.selected_disk_instance.is_none());
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        let (title, big, _, stats) = ui.perf_text.as_ref().unwrap();
        assert!(!title.contains("1 D:"));
        assert_eq!(big, "—");
        assert!(stats.iter().all(|(_, value)| value == "—"));
        Ok(())
    })
}

#[test]
fn small_disk_rates_keep_nonzero_values_without_allocating() {
    let mut buf = String::with_capacity(64);
    for (unit, expected) in [
        (ByteUnit::Legacy, "4 KB/s"),
        (ByteUnit::BinaryIec, "4 KiB/s"),
        (ByteUnit::DecimalSi, "4 kB/s"),
    ] {
        assert_eq!(format_rate_unit_into(&mut buf, 4096, unit), expected);
        COUNT.with(|count| count.set(Some(0)));
        for bytes in [0, 1, 512, 1023, 1024, 4096, 51_199, 1_048_576] {
            let text = format_rate_unit_into(&mut buf, bytes, unit);
            assert!(!text.is_empty());
            if bytes > 0 {
                assert!(!text.starts_with("0 "));
            }
        }
        let allocations = COUNT.with(|count| count.replace(None)).unwrap_or(0);
        assert_eq!(allocations, 0);
    }
}

#[test]
fn warmed_frames_do_not_allocate_rust_heap_storage() -> Result<(), Box<dyn std::error::Error>> {
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
    // SAFETY: STATIC is built in; this test owns the hidden render window.
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            windows::core::w!("STATIC"),
            windows::core::w!("Velt allocation test"),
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
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        let mut state = AppState::new();
        let mut collector = velt_core::SystemCollector::new()?;
        state.apply_snapshot(Arc::new(collector.collect()?));
        state.search_query = "a".into();
        for tab in [
            ActiveTab::Processes,
            ActiveTab::Services,
            ActiveTab::Startup,
            ActiveTab::Users,
            ActiveTab::Performance,
            ActiveTab::Hunter,
            ActiveTab::Settings,
        ] {
            ui.set_active_tab(tab);
            if tab == ActiveTab::Services {
                ui.set_services(velt_core::list_services()?);
            }
            if tab == ActiveTab::Startup {
                ui.set_startups(velt_core::list_startup_items()?);
            }
            if tab == ActiveTab::Users {
                ui.set_sessions(velt_core::list_user_sessions()?);
            }
            ui.hunter_mode = HunterMode::Port;
            ui.paint(hwnd, &state);
            ui.paint(hwnd, &state);
            COUNT.with(|count| count.set(Some(0)));
            ui.paint(hwnd, &state);
            let allocations = COUNT.with(|count| count.replace(None)).unwrap_or(0);
            assert_eq!(allocations, 0, "{tab:?} steady frame");
        }
        ui.set_active_tab(ActiveTab::Performance);
        ui.set_history(
            (0..120)
                .map(|i| HistoryPoint {
                    timestamp_secs: now_unix_secs().saturating_sub(120 - i),
                    cpu_percent: i as f32 / 2.0,
                    memory_percent: 42.0,
                    disk_kbps: 2048,
                    net_kbps: 1024,
                    top_processes: Default::default(),
                })
                .collect::<Vec<_>>()
                .into(),
        );
        for metric in [
            PerfMetric::Cpu,
            PerfMetric::Memory,
            PerfMetric::Network,
            PerfMetric::Disk,
            PerfMetric::Gpu,
            PerfMetric::History,
        ] {
            ui.active_metric = metric;
            ui.cpu_grid_mode = true;
            ui.paint(hwnd, &state);
            ui.paint(hwnd, &state);
            COUNT.with(|count| count.set(Some(0)));
            ui.paint(hwnd, &state);
            let allocations = COUNT.with(|count| count.replace(None)).unwrap_or(0);
            assert_eq!(allocations, 0, "{metric:?} steady frame");
        }
        ui.set_active_tab(ActiveTab::Processes);
        state.mode = ViewMode::Pro;
        state.search_query.clear();
        let pid = std::process::id();
        state.select_process(pid);
        ui.selected_detail = Some(velt_core::inspect_process(pid)?);
        ui.selected_env = Some(velt_core::inspect_process_env(pid)?);
        ui.selected_threads = velt_core::inspect_process_threads(pid)?;
        ui.selected_modules = velt_core::inspect_process_modules(pid)?;
        ui.selected_handles = velt_core::inspect_process_handles(pid, &[])?;
        ui.drawer_progress = 1.0;
        for tab in [
            DrawerTab::Overview,
            DrawerTab::Modules,
            DrawerTab::ThreadsHandles,
        ] {
            state.drawer_tab = tab;
            ui.paint(hwnd, &state);
            ui.paint(hwnd, &state);
            if tab == DrawerTab::Overview {
                std::thread::sleep(std::time::Duration::from_millis(1100));
            }
            COUNT.with(|count| count.set(Some(0)));
            ui.paint(hwnd, &state);
            let allocations = COUNT.with(|count| count.replace(None)).unwrap_or(0);
            assert_eq!(allocations, 0, "{tab:?} steady drawer frame");
        }
        ui.palette_open = true;
        ui.palette_input = "velt".into();
        ui.paint(hwnd, &state);
        ui.paint(hwnd, &state);
        COUNT.with(|count| count.set(Some(0)));
        ui.paint(hwnd, &state);
        let allocations = COUNT.with(|count| count.replace(None)).unwrap_or(0);
        assert_eq!(allocations, 0, "command palette steady frame");
        Ok(())
    })();
    // SAFETY: all paint calls finished and this test owns hwnd.
    unsafe {
        DestroyWindow(hwnd)?;
    }
    result
}

#[test]
fn scrolled_grouped_process_list_frames_do_not_allocate() -> Result<(), Box<dyn std::error::Error>>
{
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
    // SAFETY: STATIC is built in; this test owns the hidden render window.
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            windows::core::w!("STATIC"),
            windows::core::w!("Velt scroll allocation test"),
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
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.resize(1240, 780, 96);
        ui.set_active_tab(ActiveTab::Processes);

        let mut processes = Vec::with_capacity(260);
        let sample_icon = velt_core::IconPixels {
            width: 16,
            height: 16,
            rgba: vec![200; 16 * 16 * 4],
        };
        for i in 0..260u32 {
            let category = match i % 3 {
                0 => velt_core::ProcessCategory::App,
                1 => velt_core::ProcessCategory::Background,
                _ => velt_core::ProcessCategory::Windows,
            };
            let group = match category {
                velt_core::ProcessCategory::App => velt_core::ProcessGroup::App,
                velt_core::ProcessCategory::Background => velt_core::ProcessGroup::Background,
                velt_core::ProcessCategory::Windows => velt_core::ProcessGroup::System,
            };
            let exe = format!("C:\\Apps\\proc_{i:03}.exe");
            ui.accept_icon(&exe, Some(sample_icon.clone()));
            processes.push(velt_core::ProcessSample {
                pid: 2000 + i,
                ppid: 4,
                name: format!("proc_{i:03}.exe"),
                group,
                cpu_percent: (i % 15) as f32 * 0.5,
                private_working_set: (300 - i) as u64 * 1024 * 1024,
                working_set_size: 0,
                disk_bytes_per_sec: (i as u64) * 1024,
                net_bps: 0,
                threads: 4,
                handles: 48,
                priority_base: 8,
                is_suspended: false,
                session_id: 1,
                commit_bytes: (300 - i) as u64 * 1024 * 1024,
                kernel_percent: 0.2,
                user_percent: 0.3,
                read_total_bytes: 0,
                write_total_bytes: 0,
                create_time: 100,
                exe_path: Arc::from(exe.as_str()),
                file_description: Arc::from(""),
                window_title: String::new(),
                subprocess_role: String::new(),
                semantic_tag: if i % 4 == 0 {
                    "Renderer".to_owned()
                } else {
                    String::new()
                },
                user: Arc::from("User"),
                arch: "x64".to_owned(),
                integrity: "中".to_owned(),
                is_efficiency_mode: i % 5 == 0,
                is_hung: false,
                has_visible_window: category == velt_core::ProcessCategory::App,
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
            });
        }

        let mut state = AppState::new();
        state.apply_snapshot(Arc::new(velt_core::SystemSnapshot {
            timestamp_ms: 1_000,
            summary: velt_core::SystemSummary::default(),
            processes,
            ports: Vec::new(),
        }));

        // Warm caches across the full scroll range.
        ui.paint(hwnd, &state);
        while ui.scroll(-1.0, 0) {
            ui.list_scroll.offset = ui.list_scroll.target;
            ui.paint(hwnd, &state);
        }
        assert!(ui.scroll_to_edge(false, 0));
        ui.paint(hwnd, &state);

        // Steady-state scroll sweep must incur zero Rust heap allocations per frame.
        let mut frames = 0usize;
        while ui.scroll(-1.0, 0) {
            COUNT.with(|count| count.set(Some(0)));
            let _ = ui.tick_animations(&state);
            ui.paint(hwnd, &state);
            let allocations = COUNT.with(|count| count.replace(None)).unwrap_or(0);
            assert_eq!(allocations, 0, "scroll frame {frames}");
            frames += 1;
        }
        assert!(frames >= 10);
        Ok(())
    })();
    // SAFETY: all paint calls finished and this test owns hwnd.
    unsafe {
        DestroyWindow(hwnd)?;
    }
    result
}

#[test]
fn extra_process_columns_warmed_frames_do_not_allocate() -> Result<(), Box<dyn std::error::Error>> {
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
    let mut ui = VeltUi::new(96)?;
    ui.set_render_preference(RenderPreference::Software);
    ui.resize(1600, 900, 96);
    ui.proc_extra_cols = velt_core::EXTRA_COL_ALL_MASK;

    // SAFETY: CreateWindowExW creates a temporary hidden STATIC popup window for offscreen UI testing.
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            windows::core::w!("STATIC"),
            windows::core::w!("velt_extra_cols_alloc_test"),
            WS_POPUP,
            0,
            0,
            1600,
            900,
            None,
            None,
            None,
            None,
        )?
    };
    let result: Result<(), Box<dyn std::error::Error>> = {
        let mut processes = Vec::new();
        for i in 0..24u32 {
            processes.push(velt_core::ProcessSample {
                pid: 2000 + i,
                ppid: 4,
                name: format!("extra_{i}.exe"),
                group: velt_core::ProcessGroup::App,
                cpu_percent: 2.5,
                private_working_set: 64 * 1024 * 1024,
                working_set_size: 0,
                disk_bytes_per_sec: 1024 * 1024,
                net_bps: 4096,
                threads: 4,
                handles: 80,
                priority_base: 8,
                is_suspended: false,
                session_id: 1,
                commit_bytes: 96 * 1024 * 1024,
                kernel_percent: 0.5,
                user_percent: 2.0,
                read_total_bytes: 0,
                write_total_bytes: 0,
                create_time: 133_000_000_000_000_000,
                exe_path: Arc::from("C:\\App\\extra.exe"),
                file_description: Arc::from("Extra App"),
                window_title: String::new(),
                subprocess_role: String::new(),
                semantic_tag: String::new(),
                user: Arc::from("User"),
                arch: "x64".to_owned(),
                integrity: "高".to_owned(),
                is_efficiency_mode: false,
                is_hung: false,
                has_visible_window: true,
                category: velt_core::ProcessCategory::App,
                gpu_percent: 1.5,
                context_switches: 12_345,
                hard_faults: 3,
                paged_pool_bytes: 256 * 1024,
                non_paged_pool_bytes: 64 * 1024,
                gpu_dedicated_bytes: 128 * 1024 * 1024,
                gpu_shared_bytes: 32 * 1024 * 1024,
                command_line: Arc::from("\"C:\\App\\extra.exe\" --flag"),
                file_version: Arc::from("1.2.3.4"),
            });
        }
        let mut state = AppState::new();
        state.mode = velt_state::ViewMode::Pro;
        state.apply_snapshot(Arc::new(velt_core::SystemSnapshot {
            timestamp_ms: 1_000,
            summary: velt_core::SystemSummary::default(),
            processes,
            ports: Vec::new(),
        }));
        for _ in 0..4 {
            let _ = ui.tick_animations(&state);
            ui.paint(hwnd, &state);
        }
        for frame in 0..8 {
            COUNT.with(|count| count.set(Some(0)));
            let _ = ui.tick_animations(&state);
            ui.paint(hwnd, &state);
            let allocations = COUNT.with(|count| count.replace(None)).unwrap_or(0);
            assert_eq!(allocations, 0, "extra cols frame {frame}");
        }
        Ok(())
    };
    // SAFETY: all paint calls finished and this test owns hwnd.
    unsafe {
        DestroyWindow(hwnd)?;
    }
    result
}
