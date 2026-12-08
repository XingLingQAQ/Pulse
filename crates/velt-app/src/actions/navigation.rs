use velt_core::{explorer_pids, restart_explorer, run_new_task};
use velt_state::{SortColumn, ViewMode};
use velt_ui::{ActiveTab, FocusedInput, UiAction};
use windows::Win32::Foundation::HWND;

use super::DispatchFlow;
use crate::VeltApp;

pub(crate) fn open_pro_inspector(app: &mut VeltApp, pid: u32) {
    app.state.selected_pid = Some(pid);
    app.state.mode = ViewMode::Pro;
    if let Some(ui) = &mut app.ui {
        ui.drawer_open = true;
        ui.set_active_tab(ActiveTab::Processes);
        ui.reset_drawer_scroll();
    }
    app.refresh_selected_detail();
}

pub(crate) fn confirm_restart_explorer(app: &mut VeltApp) {
    if let Some(ui) = &mut app.ui {
        ui.restart_explorer_modal_open = false;
    }
    let pids = app
        .state
        .latest
        .as_ref()
        .map(|s| explorer_pids(&s.processes))
        .unwrap_or_default();
    app.run_task(move || match restart_explorer(&pids) {
        Ok(()) => "已重启资源管理器".to_owned(),
        Err(e) => format!("重启资源管理器失败: {e}"),
    });
}

pub(crate) fn submit_run_modal(app: &mut VeltApp) {
    let (cmd, admin) = app
        .ui
        .as_ref()
        .map(|u| (u.run_input.clone(), u.run_as_admin))
        .unwrap_or_default();
    if let Some(ui) = &mut app.ui {
        ui.run_modal_open = false;
        ui.clear_text_focus();
    }
    if !cmd.trim().is_empty() {
        let launched = app.launched_command.clone();
        app.run_task(move || match run_new_task(&cmd, admin) {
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

pub(crate) fn handle(app: &mut VeltApp, hwnd: HWND, action: &UiAction) -> Option<DispatchFlow> {
    match action {
        UiAction::SelectTab(tab) => app.select_tab(*tab),
        UiAction::SelectMetric(metric) => {
            if let Some(ui) = &mut app.ui {
                ui.active_metric = *metric;
                ui.reset_scroll();
            }
        }
        UiAction::JumpPerfMetric(metric) => {
            app.select_tab(ActiveTab::Performance);
            if let Some(ui) = &mut app.ui {
                ui.active_metric = *metric;
                ui.reset_scroll();
            }
        }
        UiAction::SetMode(mode) => {
            app.state.mode = *mode;
            if let Some(ui) = &mut app.ui {
                ui.drawer_open = *mode == ViewMode::Pro;
            }
            app.clear_selection_if_hidden();
            app.refresh_selected_detail();
        }
        UiAction::SetFilter(filter) => {
            app.state.filter = *filter;
            app.state.leak_filter_only = false;
            if let Some(ui) = &mut app.ui {
                ui.reset_scroll();
            }
            app.clear_selection_if_hidden();
        }
        UiAction::ToggleTreeView => {
            app.state.tree_view = !app.state.tree_view;
            if let Some(ui) = &mut app.ui {
                ui.reset_scroll();
            }
        }
        UiAction::ToggleCategory(category) => {
            app.state.toggle_category_collapsed(*category);
            app.clear_selection_if_hidden();
        }
        UiAction::ToggleCpuGrid => {
            if let Some(ui) = &mut app.ui {
                ui.cpu_grid_mode = !ui.cpu_grid_mode;
                ui.reset_scroll();
            }
        }
        UiAction::SetCpuGrid(grid) => {
            if let Some(ui) = &mut app.ui {
                if ui.cpu_grid_mode != *grid {
                    ui.trigger_tab_fade();
                }
                ui.cpu_grid_mode = *grid;
                ui.reset_scroll();
            }
        }
        UiAction::CycleSort => {
            let next = match app.state.sort {
                SortColumn::Memory => SortColumn::Cpu,
                SortColumn::Cpu => SortColumn::Name,
                _ => SortColumn::Memory,
            };
            app.state.sort = next;
            app.state.sort_asc = next.default_asc();
            app.state.view_rev = app.state.view_rev.wrapping_add(1);
        }
        UiAction::SortBy(col) => {
            app.state.toggle_sort(*col);
        }
        UiAction::TogglePause => {
            app.state.paused = !app.state.paused;
        }
        UiAction::CloseDrawer => {
            if let Some(ui) = &mut app.ui {
                ui.drawer_open = false;
            }
            app.detail_request = None;
        }
        UiAction::ToggleDrawer => {
            let opened = if let Some(ui) = &mut app.ui {
                ui.drawer_open = !ui.drawer_open;
                ui.drawer_open
            } else {
                false
            };
            if opened {
                app.refresh_selected_detail();
            } else {
                app.detail_request = None;
            }
        }
        UiAction::JumpSettingsSection(idx) => {
            if let Some(ui) = &mut app.ui {
                ui.set_settings_category(*idx);
            }
        }
        UiAction::OpenProInspectorPid(pid) => open_pro_inspector(app, *pid),
        UiAction::CloseWaitChainModal => {
            if let Some(worker) = &app.wait_worker {
                worker.cancel();
            }
            if let Some(ui) = &mut app.ui {
                ui.wait_chain_modal = None;
            }
        }
        UiAction::SelectNetAdapter(luid) => {
            {
                let mut st = app.pill_shared.borrow_mut();
                st.settings.selected_net_adapter_luid = *luid;
                let _ = velt_core::save_settings(&st.settings);
            }
            let label = if let Some(target) = *luid {
                app.state
                    .latest
                    .as_ref()
                    .and_then(|s| s.summary.net_adapters.iter().find(|a| a.luid == target))
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| "所选网卡".to_owned())
            } else {
                "全部活动网卡".to_owned()
            };
            app.state.select_net_adapter(*luid);
            if let Some(collector) = &app.collector {
                collector.set_net_adapter(*luid);
            }
            if let Some(ui) = &mut app.ui {
                ui.show_toast(format!("网络监控已切换为: {label}"));
            }
            app.ensure_animating(hwnd);
        }
        UiAction::SelectGpu(luid) => {
            app.state.select_gpu(*luid);
            app.ensure_animating(hwnd);
        }
        UiAction::SelectDisk(disk_idx) => {
            let instance = disk_idx.and_then(|idx| {
                app.state
                    .latest
                    .as_ref()
                    .and_then(|s| s.summary.disks.get(idx))
                    .map(|d| d.instance.clone())
            });
            app.state.select_disk(instance);
            app.ensure_animating(hwnd);
        }
        UiAction::ToggleColMenu => {
            if let Some(ui) = &mut app.ui {
                ui.col_menu_open = !ui.col_menu_open;
            }
        }
        UiAction::ToggleProcCol(idx) => {
            if let Some(ui) = &mut app.ui {
                match *idx {
                    0 => ui.show_col_status = !ui.show_col_status,
                    1 => ui.show_col_gpu = !ui.show_col_gpu,
                    2 => ui.show_col_disk = !ui.show_col_disk,
                    3 => ui.show_col_net = !ui.show_col_net,
                    4 => ui.show_col_threads = !ui.show_col_threads,
                    _ => {}
                }
            }
        }
        UiAction::OpenRunModal => {
            if let Some(ui) = &mut app.ui {
                ui.col_menu_open = false;
                ui.run_modal_open = true;
                ui.set_focused_input(FocusedInput::RunInput);
            }
        }
        UiAction::RequestRestartExplorer => {
            if let Some(ui) = &mut app.ui {
                ui.col_menu_open = false;
                ui.restart_explorer_modal_open = true;
            }
        }
        UiAction::CancelRestartExplorer => {
            if let Some(ui) = &mut app.ui {
                ui.restart_explorer_modal_open = false;
            }
        }
        UiAction::ConfirmRestartExplorer => confirm_restart_explorer(app),
        UiAction::CloseRunModal => {
            if let Some(ui) = &mut app.ui {
                ui.run_modal_open = false;
                ui.clear_text_focus();
            }
        }
        UiAction::ToggleRunAsAdmin => {
            if let Some(ui) = &mut app.ui {
                ui.run_as_admin = !ui.run_as_admin;
            }
        }
        UiAction::SubmitRunModal => submit_run_modal(app),
        UiAction::FocusSearch | UiAction::FocusRunInput | UiAction::FocusRuleInput => {}
        UiAction::ClearSearch => {
            app.state.search_query.clear();
            app.clear_selection_if_hidden();
            if let Some(ui) = &mut app.ui {
                ui.set_focused_input(FocusedInput::Search);
                ui.reset_scroll();
            }
        }
        UiAction::OpenPalette => {
            if let Some(ui) = &mut app.ui {
                ui.palette_open = true;
                ui.palette_input.clear();
                ui.palette_selected = 0;
                ui.text_selected_all = false;
            }
        }
        UiAction::ClosePalette => {
            if let Some(ui) = &mut app.ui {
                ui.palette_open = false;
                ui.text_selected_all = false;
            }
        }
        UiAction::ClearPaletteInput => {
            if let Some(ui) = &mut app.ui {
                ui.palette_input.clear();
                ui.palette_selected = 0;
                ui.text_selected_all = false;
            }
        }
        UiAction::ExecutePaletteIdx(idx) => {
            let cmd_text = app
                .ui
                .as_ref()
                .and_then(|ui| {
                    ui.palette_suggestions(&app.state)
                        .get(*idx)
                        .map(|s| s.2.clone())
                })
                .unwrap_or_default();
            if let Some(ui) = &mut app.ui {
                ui.palette_open = false;
            }
            if !cmd_text.is_empty() {
                app.execute_palette_command(&cmd_text);
            }
        }
        _ => return None,
    }
    Some(DispatchFlow::Continue)
}
