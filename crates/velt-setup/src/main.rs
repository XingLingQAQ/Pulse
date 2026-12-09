//! Standalone Direct2D installer and uninstaller binary for Velt.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[path = "../../velt-core/src/autostart_task.rs"]
pub mod autostart_task;
mod config;
mod ops;
mod painter;
mod payload;
mod ui;

use std::cell::RefCell;
use std::ffi::c_void;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT, ScreenToClient,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetDpiForWindow,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, GWLP_USERDATA, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, HTCAPTION,
    HTCLIENT, IDC_ARROW, IDC_HAND, IDC_IBEAM, IMAGE_ICON, LR_DEFAULTSIZE, LR_SHARED, LoadCursorW,
    LoadImageW, MSG, PostMessageW, PostQuitMessage, RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN,
    SW_SHOW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetCursor,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, WM_CHAR, WM_CLOSE, WM_CREATE,
    WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_NCCALCSIZE, WM_NCHITTEST, WM_PAINT, WM_SETCURSOR, WNDCLASSEXW, WS_MINIMIZEBOX, WS_POPUP,
    WS_SYSMENU,
};
use windows_core::{PCWSTR, w};

use crate::config::parse_args;
use crate::painter::SetupPainter;
use crate::ui::{HitId, SetupUi, TITLEBAR_H, WIN_H, WIN_W, WM_APP_PROGRESS, WM_APP_WORK_DONE};

type WindowState = RefCell<WindowData>;

struct WindowData {
    ui: SetupUi,
    painter: SetupPainter,
    dpi: u32,
}

fn dip_x(lparam: LPARAM, dpi: u32) -> f32 {
    let raw = (lparam.0 & 0xFFFF) as i16 as f32;
    raw * 96.0 / dpi.max(96) as f32
}

fn dip_y(lparam: LPARAM, dpi: u32) -> f32 {
    let raw = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
    raw * 96.0 / dpi.max(96) as f32
}

fn invalidate(hwnd: HWND) {
    // SAFETY: Invalidates client area for repaint.
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn main() {
    let cli = match parse_args(std::env::args().skip(1)) {
        Ok(cli) => cli,
        Err(message) => {
            let message: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
            // SAFETY: The message buffer and static title remain live through the modal call.
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::MessageBoxW(
                    None,
                    PCWSTR(message.as_ptr()),
                    w!("Velt"),
                    windows::Win32::UI::WindowsAndMessaging::MB_ICONERROR,
                );
            }
            return;
        }
    };

    // SAFETY: Standard Win32 DPI awareness + window class registration + message loop.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hinstance = GetModuleHandleW(None).expect("GetModuleHandleW");
        let dpi = GetDpiForSystem().max(96);

        let painter = SetupPainter::new(dpi).expect("SetupPainter::new");
        let ui = SetupUi::new(cli.uninstall, cli.install_dir);
        let state = Box::new(RefCell::new(WindowData { ui, painter, dpi }));

        let icon = LoadImageW(
            Some(hinstance.into()),
            PCWSTR(std::ptr::dangling::<u16>()),
            IMAGE_ICON,
            0,
            0,
            LR_DEFAULTSIZE | LR_SHARED,
        )
        .ok()
        .map(|h| windows::Win32::UI::WindowsAndMessaging::HICON(h.0));

        let class_name = w!("VeltSetupWindowClass");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            hIcon: icon.unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let phys_w = (WIN_W * dpi as f32 / 96.0).round() as i32;
        let phys_h = (WIN_H * dpi as f32 / 96.0).round() as i32;
        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        let x = ((screen_w - phys_w) / 2).max(0);
        let y = ((screen_h - phys_h) / 2).max(0);

        let title = if state.borrow().ui.is_uninstall_title() {
            w!("Velt 卸载程序")
        } else {
            w!("Velt 安装程序")
        };

        let hwnd = CreateWindowExW(
            Default::default(),
            class_name,
            title,
            WS_POPUP | WS_MINIMIZEBOX | WS_SYSMENU,
            x,
            y,
            phys_w,
            phys_h,
            None,
            None,
            Some(hinstance.into()),
            Some((&*state as *const WindowState).cast::<c_void>()),
        )
        .expect("CreateWindowExW");

        let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const c_void,
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
        let margins = MARGINS {
            cxLeftWidth: 1,
            cxRightWidth: 1,
            cyTopHeight: 1,
            cyBottomHeight: 1,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        let _ = ShowWindow(hwnd, SW_SHOW);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        state.borrow_mut().ui.on_destroy();
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        // SAFETY: lparam points to CREATESTRUCTW containing our boxed WindowState pointer.
        unsafe {
            let cs = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            let actual_dpi = GetDpiForWindow(hwnd);
            if actual_dpi >= 96 && !cs.lpCreateParams.is_null() {
                let mut state = (*(cs.lpCreateParams as *const WindowState)).borrow_mut();
                state.dpi = actual_dpi;
                state.painter.set_dpi(actual_dpi);
            }
        }
        return LRESULT(0);
    }

    // SAFETY: GWLP_USERDATA stores the WindowState pointer set in WM_CREATE until WM_DESTROY.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState };
    if ptr.is_null() {
        // SAFETY: GWLP_USERDATA is null before WM_CREATE / after WM_DESTROY; forward to DefWindowProcW.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: ptr is live on the UI thread; RefCell guards reentrant state access.
    let state_cell = unsafe { &*ptr };
    if msg == WM_CLOSE {
        let can_close = match state_cell.try_borrow() {
            Ok(state) => state.ui.can_close(),
            Err(_) => {
                // SAFETY: Defer until the current UI borrow returns to the message loop.
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                return LRESULT(0);
            }
        };
        if can_close {
            // SAFETY: No UI borrow survives destruction of the owned, idle window.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
        return LRESULT(0);
    }
    if msg == WM_DESTROY {
        // SAFETY: main retains the box until all modal and outer message loops return.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            PostQuitMessage(0);
        }
        return LRESULT(0);
    }
    if msg == WM_LBUTTONUP {
        // SAFETY: ReleaseCapture may dispatch messages; no UI borrow is held yet.
        unsafe {
            let _ = ReleaseCapture();
        }
    }
    let Ok(mut state_guard) = state_cell.try_borrow_mut() else {
        return LRESULT(0);
    };
    let state = &mut *state_guard;

    match msg {
        WM_NCCALCSIZE => LRESULT(0),
        WM_ERASEBKGND => LRESULT(1),
        WM_NCHITTEST => {
            let mut pt = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            // SAFETY: Converts screen cursor coordinates to client coordinates.
            unsafe {
                let _ = ScreenToClient(hwnd, &mut pt);
            }
            let x = pt.x as f32 * 96.0 / state.dpi.max(96) as f32;
            let y = pt.y as f32 * 96.0 / state.dpi.max(96) as f32;
            if (0.0..TITLEBAR_H).contains(&y) && state.ui.hit_test(x, y).is_none() {
                return LRESULT(HTCAPTION as isize);
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let cursor_id = match state.ui.hovered {
                    Some(HitId::PathBox) => IDC_IBEAM,
                    Some(hit) if SetupUi::is_interactive_hit(hit) => IDC_HAND,
                    _ => IDC_ARROW,
                };
                // SAFETY: Sets standard system cursor for hovered control.
                unsafe {
                    if let Ok(cur) = LoadCursorW(None, cursor_id) {
                        SetCursor(Some(cur));
                        return LRESULT(1);
                    }
                }
            }
            // SAFETY: Standard Win32 default cursor handling for unhandled WM_SETCURSOR.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_MOUSEMOVE => {
            let x = dip_x(lparam, state.dpi);
            let y = dip_y(lparam, state.dpi);
            let next = state.ui.hit_test(x, y);
            if next != state.ui.hovered {
                state.ui.hovered = next;
                invalidate(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = dip_x(lparam, state.dpi);
            let y = dip_y(lparam, state.dpi);
            state.ui.pressed = state.ui.hit_test(x, y);
            if state.ui.pressed.is_some() {
                // SAFETY: Captures mouse for reliable button release tracking.
                unsafe {
                    SetCapture(hwnd);
                }
            }
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = dip_x(lparam, state.dpi);
            let y = dip_y(lparam, state.dpi);
            let released_over = state.ui.hit_test(x, y);
            let pressed = state.ui.pressed.take();
            let browse = if let Some(hit) = pressed {
                Some(hit) == released_over && state.ui.on_click(hwnd, hit)
            } else {
                state.ui.path_focused = false;
                false
            };
            drop(state_guard);
            if browse && let Some(dir) = ops::pick_folder_dialog(hwnd) {
                // SAFETY: Re-fetch after the modal loop; WM_DESTROY may have detached the state.
                let current =
                    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const WindowState };
                // SAFETY: A non-null current pointer is owned by this live window on the UI thread.
                if let Some(cell) = unsafe { current.as_ref() }
                    && let Ok(mut state) = cell.try_borrow_mut()
                {
                    state.ui.set_install_dir(&dir);
                }
            }
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_CHAR => {
            if let Some(ch) = char::from_u32(wparam.0 as u32)
                && state.ui.on_char(ch)
            {
                invalidate(hwnd);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            state.dpi = new_dpi.max(96);
            state.painter.set_dpi(state.dpi);
            // SAFETY: Applies OS-suggested window rect on DPI change.
            unsafe {
                let rc = &*(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    rc.left,
                    rc.top,
                    rc.right - rc.left,
                    rc.bottom - rc.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_APP_PROGRESS => {
            state.ui.sync_progress();
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_APP_WORK_DONE => {
            state.ui.finish_work();
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: BeginPaint / EndPaint bracket WM_PAINT; Direct2D renders inside.
            unsafe {
                BeginPaint(hwnd, &mut ps);
                state.painter.draw(hwnd, |ctx| state.ui.render(ctx));
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        // SAFETY: Standard Win32 default window procedure for unhandled messages.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
