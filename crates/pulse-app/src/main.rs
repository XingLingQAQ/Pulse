#![windows_subsystem = "windows"]

use pulse_core::terminate_process;
use pulse_state::{AppState, CollectorLoop, SharedSnapshot, SortColumn};
use pulse_ui::{PulseUi, UiAction};
use pulse_win32::{
    WindowConfig, WindowHandler, close_window, hide_to_tray, invalidate, post_snapshot_ready,
    run_window, toggle_maximize_window,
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
}

impl WindowHandler for PulseApp {
    fn on_create(&mut self, hwnd: HWND, dpi: u32) {
        self.dpi = dpi;
        if let Ok(ui) = PulseUi::new(dpi) {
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
                }
            }
            UiAction::SelectMetric(metric) => {
                if let Some(ui) = &mut self.ui {
                    ui.active_metric = metric;
                }
            }
            UiAction::SetMode(mode) => {
                self.state.mode = mode;
            }
            UiAction::SetFilter(filter) => {
                self.state.filter = filter;
                if let Some(ui) = &mut self.ui {
                    ui.scroll_offset = 0.0;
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
            UiAction::FocusSearch => {}
            UiAction::SelectProcess(pid) => {
                self.state.selected_pid = Some(pid);
            }
            UiAction::EndSelected => {
                if let Some(pid) = self.state.selected_pid {
                    let msg = match terminate_process(pid) {
                        Ok(()) => format!("已结束进程 PID {}", pid),
                        Err(e) => format!("结束失败: {}", e),
                    };
                    if let Some(ui) = &mut self.ui {
                        ui.status_toast = Some(msg);
                    }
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
        let count = self.state.visible_rows().len();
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
