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
fn warmed_frames_do_not_allocate_rust_heap_storage() -> Result<(), Box<dyn std::error::Error>> {
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
    // SAFETY: STATIC is built in; this test owns the hidden render window.
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            windows::core::w!("STATIC"),
            windows::core::w!("Pulse allocation test"),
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
        let mut ui = PulseUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        let mut state = AppState::new();
        let mut collector = pulse_core::SystemCollector::new()?;
        state.apply_snapshot(Arc::new(collector.collect()?));
        state.search_query = "a".into();
        for tab in [
            ActiveTab::Processes,
            ActiveTab::Details,
            ActiveTab::Services,
            ActiveTab::Startup,
            ActiveTab::Users,
            ActiveTab::Performance,
            ActiveTab::Hunter,
            ActiveTab::Settings,
        ] {
            ui.set_active_tab(tab);
            if tab == ActiveTab::Services {
                ui.set_services(pulse_core::list_services()?);
            }
            if tab == ActiveTab::Startup {
                ui.set_startups(pulse_core::list_startup_items()?);
            }
            if tab == ActiveTab::Users {
                ui.set_sessions(pulse_core::list_user_sessions()?);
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
        ui.selected_detail = Some(pulse_core::inspect_process(pid)?);
        ui.selected_env = Some(pulse_core::inspect_process_env(pid)?);
        ui.selected_threads = pulse_core::inspect_process_threads(pid)?;
        ui.selected_modules = pulse_core::inspect_process_modules(pid)?;
        ui.selected_handles = pulse_core::inspect_process_handles(pid, &[])?;
        ui.drawer_progress = 1.0;
        for tab in [
            DrawerTab::Overview,
            DrawerTab::Environment,
            DrawerTab::Threads,
            DrawerTab::Handles,
            DrawerTab::Modules,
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
        ui.palette_input = "pulse".into();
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
