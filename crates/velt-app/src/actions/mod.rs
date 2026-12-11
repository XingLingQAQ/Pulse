//! Domain-partitioned UI action dispatch for `VeltApp`.

mod hunter;
mod memory;
mod navigation;
mod process;
mod services;
mod settings;

use velt_ui::UiAction;
use windows::Win32::Foundation::HWND;

use crate::VeltApp;

pub(crate) use navigation::{confirm_restart_explorer, open_pro_inspector, submit_run_modal};

#[inline(never)]
pub(crate) fn fmt_err(prefix: &str, err: &dyn std::fmt::Display) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(prefix.len() + 32);
    s.push_str(prefix);
    s.push_str(": ");
    let _ = write!(s, "{err}");
    s
}

#[inline(never)]
pub(crate) fn concat_str(a: &str, b: &str, c: &str) -> String {
    let mut s = String::with_capacity(a.len() + b.len() + c.len());
    s.push_str(a);
    s.push_str(b);
    s.push_str(c);
    s
}

#[inline(never)]
pub(crate) fn fmt_u64(prefix: &str, val: u64, suffix: &str) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(prefix.len() + suffix.len() + 12);
    s.push_str(prefix);
    let _ = write!(s, "{val}");
    s.push_str(suffix);
    s
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DispatchFlow {
    Continue,
    ReturnEarly,
}

pub(crate) fn dispatch(app: &mut VeltApp, hwnd: HWND, action: &UiAction) -> DispatchFlow {
    if matches!(
        action,
        UiAction::None
            | UiAction::CloseContextMenu
            | UiAction::OpenContextSubmenu(_)
            | UiAction::StartWindowSpy
    ) {
        return DispatchFlow::Continue;
    }

    if let Some(flow) = navigation::handle(app, hwnd, action) {
        return flow;
    }
    if let Some(flow) = process::handle(app, hwnd, action) {
        return flow;
    }
    if let Some(flow) = hunter::handle(app, hwnd, action) {
        return flow;
    }
    if let Some(flow) = services::handle(app, hwnd, action) {
        return flow;
    }
    if let Some(flow) = memory::handle(app, hwnd, action) {
        return flow;
    }
    if let Some(flow) = settings::handle(app, hwnd, action) {
        return flow;
    }

    debug_assert!(false, "unhandled UiAction: {action:?}");
    DispatchFlow::Continue
}
