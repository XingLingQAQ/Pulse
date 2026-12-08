use super::*;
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
        state.selected_pid = Some(pid);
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
