use velt_core::{
    CoreError, StartupSource, add_startup_item, delete_service, disconnect_session,
    is_protected_startup_item, logoff_session_for_instance, remove_startup_item, restart_service,
    set_startup_enabled, start_service, stop_service,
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
                    false,
                );
                let slot = app.pending_services.clone();
                app.run_task(move || match set_startup_enabled(&item, target) {
                    Ok(()) => {
                        if let Ok(mut slot) = slot.lock() {
                            *slot = Some(());
                        }
                        super::concat_str(&item.name, " ", if target { "已启用" } else { "已禁用" })
                    }
                    Err(CoreError::AccessDenied) => {
                        if relaunch_elevated_with_args(&takeover_args) {
                            "已请求管理员授权，请授权后重试".to_string()
                        } else {
                            "需要管理员权限才能修改此启动项".to_string()
                        }
                    }
                    Err(e) => super::fmt_err("修改启动项失败", &e),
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
                        super::concat_str("已添加启动项: ", &name, "")
                    }
                    Err(e) => super::fmt_err("添加启动项失败", &e),
                });
            }
        }
        UiAction::RequestDeleteStartup(id) | UiAction::DeleteStartupItem(id) => {
            let found = app
                .ui
                .as_ref()
                .and_then(|u| u.startups.iter().find(|s| s.id.as_str() == id.as_ref()))
                .cloned();
            if let Some(item) = found {
                if is_protected_startup_item(&item) {
                    if let Some(ui) = &mut app.ui {
                        ui.show_toast("系统保护或应用包启动项仅支持禁用");
                    }
                } else if let Some(ui) = &mut app.ui {
                    let is_folder = item.source == StartupSource::StartupFolder;
                    ui.open_delete_startup_confirm(
                        id.clone(),
                        std::sync::Arc::from(item.name.as_str()),
                        is_folder,
                    );
                }
            } else if let Some(ui) = &mut app.ui {
                ui.show_toast("未找到目标启动项（列表已更新）");
            }
        }
        UiAction::ConfirmDeleteStartup(id) => {
            if !app
                .ui
                .as_mut()
                .is_some_and(|ui| ui.take_delete_confirmation(action))
            {
                return Some(DispatchFlow::Continue);
            }
            let item = app
                .ui
                .as_ref()
                .and_then(|u| u.startups.iter().find(|s| s.id.as_str() == id.as_ref()))
                .cloned();
            if let Some(item) = item {
                if is_protected_startup_item(&item) {
                    if let Some(ui) = &mut app.ui {
                        ui.show_toast("系统保护或应用包启动项仅支持禁用");
                    }
                } else {
                    let takeover_args = format_takeover_args(
                        std::process::id(),
                        get_window_bounds(hwnd),
                        app.ui
                            .as_ref()
                            .map(|u| u.active_tab.nav_index() as u8)
                            .unwrap_or(0),
                        false,
                    );
                    let slot = app.pending_services.clone();
                    app.run_task(move || match remove_startup_item(&item) {
                        Ok(()) => {
                            if let Ok(mut slot) = slot.lock() {
                                *slot = Some(());
                            }
                            if item.source == StartupSource::StartupFolder {
                                super::concat_str("已将启动项「", &item.name, "」移至回收站")
                            } else {
                                super::concat_str("已删除启动项: ", &item.name, "")
                            }
                        }
                        Err(CoreError::AccessDenied) => {
                            if relaunch_elevated_with_args(&takeover_args) {
                                "已请求管理员授权，请授权后重试".to_string()
                            } else {
                                "需要管理员权限才能删除此启动项".to_string()
                            }
                        }
                        Err(CoreError::Win32(1223)) => "已取消删除启动项".to_string(),
                        Err(e) => super::fmt_err("删除启动项失败", &e),
                    });
                }
            } else if let Some(ui) = &mut app.ui {
                ui.show_toast("未找到目标启动项（列表已更新）");
            }
        }
        UiAction::RequestDeleteService(name) => {
            let exists = app
                .ui
                .as_ref()
                .is_some_and(|u| u.services.iter().any(|s| s.name.as_str() == name.as_ref()));
            if exists {
                if let Some(ui) = &mut app.ui {
                    ui.open_delete_service_confirm(name.clone());
                }
            } else if let Some(ui) = &mut app.ui {
                ui.show_toast("未找到目标服务（列表已更新）");
            }
        }
        UiAction::ConfirmDeleteService(name) => {
            if !app
                .ui
                .as_mut()
                .is_some_and(|ui| ui.take_delete_confirmation(action))
            {
                return Some(DispatchFlow::Continue);
            }
            let svc = app
                .ui
                .as_ref()
                .and_then(|u| u.services.iter().find(|s| s.name.as_str() == name.as_ref()))
                .cloned();
            if let Some(svc) = svc {
                let takeover_args = format_takeover_args(
                    std::process::id(),
                    get_window_bounds(hwnd),
                    app.ui
                        .as_ref()
                        .map(|u| u.active_tab.nav_index() as u8)
                        .unwrap_or(0),
                    false,
                );
                let slot = app.pending_services.clone();
                app.run_task(move || match delete_service(&svc.name) {
                    Ok(()) => {
                        if let Ok(mut slot) = slot.lock() {
                            *slot = Some(());
                        }
                        super::concat_str("已删除服务 ", &svc.name, "")
                    }
                    Err(CoreError::AccessDenied) if velt_core::is_elevated() => {
                        "此服务受保护，或当前账户没有删除权限".to_string()
                    }
                    Err(CoreError::AccessDenied) => {
                        if relaunch_elevated_with_args(&takeover_args) {
                            "已请求管理员授权，请授权后重试".to_string()
                        } else {
                            "需要管理员权限才能删除服务".to_string()
                        }
                    }
                    Err(e) => super::fmt_err("删除服务失败", &e),
                });
            } else if let Some(ui) = &mut app.ui {
                ui.show_toast("未找到目标服务（列表已更新）");
            }
        }
        UiAction::CancelDeleteConfirm => {
            if let Some(ui) = &mut app.ui {
                ui.cancel_delete_confirm();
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
                    Ok(()) => super::fmt_u64("已断开会话 ", sid as u64, ""),
                    Err(e) => super::fmt_err("断开失败", &e),
                }
            });
        }
        UiAction::RequestLogoffSession(sid) => {
            if let Some(ui) = &mut app.ui
                && let Some(session) = ui.sessions.iter().find(|s| s.session_id == *sid)
            {
                ui.open_logoff_confirm(session.clone());
            }
        }
        UiAction::ConfirmLogoffSession(sid) => {
            let Some(session) = app
                .ui
                .as_mut()
                .and_then(|ui| ui.take_logoff_confirmation(*sid))
            else {
                return Some(DispatchFlow::Continue);
            };
            let sid = *sid;
            let slot = app.pending_services.clone();
            app.run_task(move || {
                let result = logoff_session_for_instance(&session);
                if let Ok(mut slot) = slot.lock() {
                    *slot = Some(());
                }
                match result {
                    Ok(()) => super::fmt_u64("已注销会话 ", sid as u64, ""),
                    Err(e) => super::fmt_err("注销失败", &e),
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
                        Ok(()) => super::concat_str(
                            "服务 ",
                            &svc.name,
                            if svc.status == velt_core::ServiceStatus::Running {
                                " 已停止"
                            } else {
                                " 已启动"
                            },
                        ),
                        Err(e) => super::fmt_err("服务操作失败", &e),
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
                    ui.show_toast(super::concat_str("正在重启服务 ", &svc.name, "..."));
                }
                let toast_slot = app.pending_toast.clone();
                let svc_slot = app.pending_services.clone();
                let raw_hwnd = hwnd.0 as isize;
                std::thread::spawn(Box::new(move || {
                    let msg = match restart_service(&svc.name) {
                        Ok(()) => {
                            if let Ok(mut g) = svc_slot.lock() {
                                *g = Some(());
                            }
                            super::concat_str("已重启服务 ", &svc.name, "")
                        }
                        Err(CoreError::AccessDenied) => "需要管理员权限重启服务".to_owned(),
                        Err(e) => super::fmt_err("重启失败", &e),
                    };
                    if let Ok(mut g) = toast_slot.lock() {
                        *g = Some(msg);
                    }
                    post_snapshot_ready(raw_hwnd);
                }) as Box<dyn FnOnce() + Send>);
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
                            super::concat_str("已复制名称 ", &name, "")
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
