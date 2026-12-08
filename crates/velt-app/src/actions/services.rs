use velt_core::{
    CoreError, add_startup_item, disconnect_session, logoff_session, remove_startup_item,
    restart_service, set_startup_enabled, start_service, stop_service,
};
use velt_ui::{UiAction, extract_exe_from_cmd};
use windows::Win32::Foundation::HWND;

use super::DispatchFlow;
use crate::{
    VeltApp, copy_to_clipboard, format_takeover_args, get_window_bounds, open_file_location,
    pick_startup_file_dialog, post_snapshot_ready, relaunch_elevated_with_args,
};

pub(crate) fn handle(app: &mut VeltApp, hwnd: HWND, action: &UiAction) -> Option<DispatchFlow> {
    match action {
        UiAction::ToggleStartup(id) => {
            let item = app
                .ui
                .as_ref()
                .and_then(|u| u.startups.iter().find(|s| s.id.as_str() == id.as_ref()))
                .cloned();
            if let Some(item) = item {
                let target = !item.enabled;
                let takeover_args = format_takeover_args(
                    std::process::id(),
                    get_window_bounds(hwnd),
                    app.ui
                        .as_ref()
                        .map(|u| u.active_tab.nav_index() as u8)
                        .unwrap_or(0),
                );
                let slot = app.pending_services.clone();
                app.run_task(move || match set_startup_enabled(&item, target) {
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
            } else if let Some(ui) = &mut app.ui {
                ui.show_toast("未找到目标启动项（列表已更新）");
            }
        }
        UiAction::AddStartupItem => {
            if let Some(path) = pick_startup_file_dialog(hwnd) {
                let slot = app.pending_services.clone();
                app.run_task(move || match add_startup_item(&path, None) {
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
        UiAction::DeleteStartupItem(id) => {
            let item = app
                .ui
                .as_ref()
                .and_then(|u| u.startups.iter().find(|s| s.id.as_str() == id.as_ref()))
                .cloned();
            if let Some(item) = item {
                let slot = app.pending_services.clone();
                app.run_task(move || match remove_startup_item(&item) {
                    Ok(()) => {
                        if let Ok(mut slot) = slot.lock() {
                            *slot = Some(());
                        }
                        format!("已删除启动项: {}", item.name)
                    }
                    Err(e) => format!("删除启动项失败: {e}"),
                });
            } else if let Some(ui) = &mut app.ui {
                ui.show_toast("未找到目标启动项（列表已更新）");
            }
        }
        UiAction::OpenStartupLocation(id) => {
            let exe = app
                .ui
                .as_ref()
                .and_then(|u| u.startups.iter().find(|s| s.id.as_str() == id.as_ref()))
                .map(|s| extract_exe_from_cmd(&s.command));
            match exe {
                Some(exe) => {
                    app.run_task(move || {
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
                    if let Some(ui) = &mut app.ui {
                        ui.show_toast("未找到目标启动项（列表已更新）");
                    }
                }
            }
        }
        UiAction::CopyStartupCommand(id) => {
            let cmd = app
                .ui
                .as_ref()
                .and_then(|u| u.startups.iter().find(|s| s.id.as_str() == id.as_ref()))
                .map(|s| s.command.clone());
            match cmd {
                Some(cmd) => {
                    let ok = !cmd.is_empty() && copy_to_clipboard(hwnd, &cmd);
                    if let Some(ui) = &mut app.ui {
                        ui.show_toast(if ok {
                            "已复制启动命令"
                        } else {
                            "复制失败"
                        });
                    }
                }
                None => {
                    if let Some(ui) = &mut app.ui {
                        ui.show_toast("未找到目标启动项（列表已更新）");
                    }
                }
            }
        }
        UiAction::DisconnectSession(sid) => {
            let sid = *sid;
            let slot = app.pending_services.clone();
            app.run_task(move || {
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
            let sid = *sid;
            let slot = app.pending_services.clone();
            app.run_task(move || {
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
        UiAction::ToggleService(name) => {
            if let Some(svc) = app
                .ui
                .as_ref()
                .and_then(|u| u.services.iter().find(|s| s.name.as_str() == name.as_ref()))
                .cloned()
            {
                let slot = app.pending_services.clone();
                app.run_task(move || {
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
            } else if let Some(ui) = &mut app.ui {
                ui.show_toast("未找到目标服务（列表已更新）");
            }
        }
        UiAction::RestartService(name) => {
            let svc = app
                .ui
                .as_ref()
                .and_then(|u| u.services.iter().find(|s| s.name.as_str() == name.as_ref()))
                .cloned();
            if let Some(svc) = svc {
                if let Some(ui) = &mut app.ui {
                    ui.show_toast(format!("正在重启服务 {}...", svc.name));
                }
                let toast_slot = app.pending_toast.clone();
                let svc_slot = app.pending_services.clone();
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
            } else if let Some(ui) = &mut app.ui {
                ui.show_toast("未找到目标服务（列表已更新）");
            }
        }
        UiAction::CopyStartupName(id) => {
            let name = app
                .ui
                .as_ref()
                .and_then(|u| u.startups.iter().find(|s| s.id.as_str() == id.as_ref()))
                .map(|s| s.name.clone());
            match name {
                Some(name) => {
                    let ok = !name.is_empty() && copy_to_clipboard(hwnd, &name);
                    if let Some(ui) = &mut app.ui {
                        ui.show_toast(if ok {
                            format!("已复制名称 {name}")
                        } else {
                            "复制失败".to_owned()
                        });
                    }
                }
                None => {
                    if let Some(ui) = &mut app.ui {
                        ui.show_toast("未找到目标启动项（列表已更新）");
                    }
                }
            }
        }
        UiAction::CopyStartupRow(id) => {
            let detail = app
                .ui
                .as_ref()
                .and_then(|u| u.startups.iter().find(|s| s.id.as_str() == id.as_ref()))
                .map(velt_state::format_startup_row_detail);
            match detail {
                Some(text) => {
                    let ok = copy_to_clipboard(hwnd, &text);
                    if let Some(ui) = &mut app.ui {
                        ui.show_toast(if ok {
                            "已复制启动项整行详情"
                        } else {
                            "复制失败"
                        });
                    }
                }
                None => {
                    if let Some(ui) = &mut app.ui {
                        ui.show_toast("未找到目标启动项（列表已更新）");
                    }
                }
            }
        }
        UiAction::CopyServiceName(name) => {
            let svc_name = app
                .ui
                .as_ref()
                .and_then(|u| u.services.iter().find(|s| s.name.as_str() == name.as_ref()))
                .map(|s| s.name.clone());
            match svc_name {
                Some(svc_name) => {
                    let ok = !svc_name.is_empty() && copy_to_clipboard(hwnd, &svc_name);
                    if let Some(ui) = &mut app.ui {
                        ui.show_toast(if ok {
                            "已复制服务名"
                        } else {
                            "复制失败"
                        });
                    }
                }
                None => {
                    if let Some(ui) = &mut app.ui {
                        ui.show_toast("未找到目标服务（列表已更新）");
                    }
                }
            }
        }
        UiAction::CopyServiceRow(name) => {
            let detail = app
                .ui
                .as_ref()
                .and_then(|u| u.services.iter().find(|s| s.name.as_str() == name.as_ref()))
                .map(velt_state::format_service_row_detail);
            match detail {
                Some(text) => {
                    let ok = copy_to_clipboard(hwnd, &text);
                    if let Some(ui) = &mut app.ui {
                        ui.show_toast(if ok {
                            "已复制服务整行详情"
                        } else {
                            "复制失败"
                        });
                    }
                }
                None => {
                    if let Some(ui) = &mut app.ui {
                        ui.show_toast("未找到目标服务（列表已更新）");
                    }
                }
            }
        }
        _ => return None,
    }
    Some(DispatchFlow::Continue)
}
