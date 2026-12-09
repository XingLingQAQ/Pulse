//! Win32 borderless popup menu window and modal message loop.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, GWLP_USERDATA, GetClientRect, GetCursorPos, GetMessageW, GetWindowLongPtrW,
    IDC_ARROW, IDC_HAND, LoadCursorW, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SW_SHOW,
    SetCursor, SetForegroundWindow, SetWindowLongPtrW, ShowWindow, TranslateMessage, WA_INACTIVE,
    WM_ACTIVATE, WM_CANCELMODE, WM_CREATE, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR, WM_SIZE, WNDCLASSW,
    WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows_core::{PCWSTR, w};

use crate::to_wide;

const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

struct ActiveMenu {
    owner: HWND,
    hwnd: HWND,
    cancelled: Rc<Cell<bool>>,
}

thread_local! {
    static ACTIVE_MENUS: RefCell<Vec<ActiveMenu>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn cancel_owner_menus(owner: HWND) -> bool {
    ACTIVE_MENUS.with_borrow(|menus| {
        let mut found = false;
        for menu in menus.iter().filter(|menu| menu.owner == owner) {
            found = true;
            menu.cancelled.set(true);
            // SAFETY: Posted cancellation wakes the menu pump without reentering its handler.
            unsafe {
                let _ = PostMessageW(Some(menu.hwnd), WM_CANCELMODE, WPARAM(0), LPARAM(0));
            }
        }
        found
    })
}

pub trait PopupMenuHandler: 'static {
    fn on_menu_paint(&mut self, hwnd: HWND, hover: Option<(f32, f32)>, pressed: bool);
    fn on_menu_size(&mut self, hwnd: HWND, width: u32, height: u32);
    fn on_menu_dpi_changed(&mut self, hwnd: HWND, dpi: u32);
    fn hit_test_command(&self, lx: f32, ly: f32) -> Option<usize>;
}

struct MenuState<H: PopupMenuHandler> {
    handler: H,
    dpi: u32,
    hover: Option<(f32, f32)>,
    pressed: bool,
    tracking_leave: bool,
    selected: Option<usize>,
    done: bool,
    adopted: Arc<AtomicBool>,
}

pub fn show_popup_menu<H: PopupMenuHandler>(
    owner: HWND,
    logical_w: f32,
    logical_h: f32,
    prefer_above: bool,
    mut handler: H,
) -> Option<usize> {
    // SAFETY: Win32 popup window creation, cursor/monitor queries, and modal message pump run on the owner UI thread.
    unsafe {
        let hinstance = GetModuleHandleW(None).ok()?;
        let class_name = to_wide("VeltD2DPopupMenuClass");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(menu_wnd_proc::<H>),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).ok()?,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let owner_dpi = GetDpiForWindow(owner);
        let dpi = if owner_dpi > 0 { owner_dpi } else { 96 };
        let scale = dpi as f32 / 96.0;
        let pw = (logical_w * scale).round() as i32;
        let ph = (logical_h * scale).round() as i32;

        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (x, y) = if GetMonitorInfoW(mon, &mut mi).as_bool() {
            let w = mi.rcWork;
            let max_x = (w.right - pw - 4).max(w.left + 4);
            let max_y = (w.bottom - ph - 4).max(w.top + 4);
            let px = pt.x.clamp(w.left + 4, max_x);
            let raw_y = if prefer_above {
                let above = pt.y - ph - 6;
                if above >= w.top + 4 { above } else { pt.y + 6 }
            } else {
                let below = pt.y + 4;
                if below + ph <= w.bottom - 4 {
                    below
                } else {
                    pt.y - ph - 4
                }
            };
            (px, raw_y.clamp(w.top + 4, max_y))
        } else {
            (pt.x, if prefer_above { pt.y - ph } else { pt.y })
        };

        handler.on_menu_dpi_changed(owner, dpi);
        let adopted = Arc::new(AtomicBool::new(false));
        let state = Box::new(MenuState {
            handler,
            dpi,
            hover: None,
            pressed: false,
            tracking_leave: false,
            selected: None,
            done: false,
            adopted: Arc::clone(&adopted),
        });
        let state_ptr = Box::into_raw(state);

        let hwnd = match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(class_name.as_ptr()),
            w!("Velt Menu"),
            WS_POPUP | WS_CLIPCHILDREN,
            x,
            y,
            pw,
            ph,
            Some(owner),
            None,
            Some(hinstance.into()),
            Some(state_ptr as *const c_void),
        ) {
            Ok(h) => h,
            Err(_) => {
                if !adopted.load(Ordering::Acquire) {
                    drop(Box::from_raw(state_ptr));
                }
                return None;
            }
        };

        let cancelled = Rc::new(Cell::new(false));
        ACTIVE_MENUS.with_borrow_mut(|menus| {
            menus.push(ActiveMenu {
                owner,
                hwnd,
                cancelled: cancelled.clone(),
            })
        });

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

        let actual_dpi = GetDpiForWindow(hwnd);
        if actual_dpi > 0
            && actual_dpi != dpi
            && let Some(st) = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut MenuState<H>).as_mut()
        {
            st.dpi = actual_dpi;
            st.handler.on_menu_dpi_changed(hwnd, actual_dpi);
        }
        let mut client = RECT::default();
        if GetClientRect(hwnd, &mut client).is_ok() {
            let cw = (client.right - client.left).max(0) as u32;
            let ch = (client.bottom - client.top).max(0) as u32;
            if cw > 0
                && ch > 0
                && let Some(st) =
                    (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut MenuState<H>).as_mut()
            {
                st.handler.on_menu_size(hwnd, cw, ch);
            }
        }

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));

        let mut msg = MSG::default();
        loop {
            if cancelled.get() {
                break;
            }
            let st_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut MenuState<H>;
            if st_ptr.is_null() || (*st_ptr).done {
                break;
            }
            let ret = GetMessageW(&mut msg, None, 0, 0).0;
            if ret <= 0 {
                if ret == 0 {
                    PostQuitMessage(msg.wParam.0 as i32);
                }
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
            let st_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut MenuState<H>;
            if st_ptr.is_null() || (*st_ptr).done {
                break;
            }
        }

        let st_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut MenuState<H>;
        let selected = if !cancelled.get() && !st_ptr.is_null() {
            (*st_ptr).selected
        } else {
            None
        };
        let _ = DestroyWindow(hwnd);
        ACTIVE_MENUS.with_borrow_mut(|menus| menus.retain(|menu| menu.hwnd != hwnd));
        if cancelled.get() {
            crate::force_close_window(owner);
        }
        selected
    }
}

unsafe extern "system" fn menu_wnd_proc<H: PopupMenuHandler>(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        // SAFETY: Win32 passes a valid CREATESTRUCTW pointer in lparam during WM_CREATE.
        let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        let state_ptr = cs.lpCreateParams as *mut MenuState<H>;
        // SAFETY: state_ptr was allocated via Box::into_raw in show_popup_menu and is stored in GWLP_USERDATA.
        unsafe {
            if let Some(st) = state_ptr.as_ref() {
                st.adopted.store(true, Ordering::Release);
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        }
        return LRESULT(0);
    }

    // SAFETY: GWLP_USERDATA holds the MenuState pointer from WM_CREATE until WM_DESTROY.
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut MenuState<H>;
    if state_ptr.is_null() {
        // SAFETY: state_ptr is null before WM_CREATE / after WM_DESTROY; forward to DefWindowProcW.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: state_ptr is non-null and exclusively accessed on the UI thread until WM_DESTROY.
    let state = unsafe { &mut *state_ptr };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            let w = (lparam.0 & 0xFFFF) as u32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
            if w > 0 && h > 0 {
                state.handler.on_menu_size(hwnd, w, h);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = (wparam.0 & 0xFFFF) as u32;
            if dpi > 0 {
                state.dpi = dpi;
                state.handler.on_menu_dpi_changed(hwnd, dpi);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: hwnd is a valid window handle in WM_PAINT; BeginPaint/EndPaint are paired.
            unsafe {
                BeginPaint(hwnd, &mut ps);
            }
            state
                .handler
                .on_menu_paint(hwnd, state.hover, state.pressed);
            // SAFETY: ps was initialized by BeginPaint for hwnd above.
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_CANCELMODE => {
            state.done = true;
            state.selected = None;
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                state.done = true;
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 == VK_ESCAPE.0 as usize {
                state.done = true;
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let over_cmd = state
                .hover
                .and_then(|(x, y)| state.handler.hit_test_command(x, y))
                .is_some();
            let id = if over_cmd { IDC_HAND } else { IDC_ARROW };
            // SAFETY: id is a standard system cursor resource ID.
            if let Ok(c) = unsafe { LoadCursorW(None, id) } {
                // SAFETY: c is a valid HCURSOR returned by LoadCursorW.
                unsafe {
                    SetCursor(Some(c));
                }
            }
            LRESULT(1)
        }
        WM_MOUSEMOVE => {
            if !state.tracking_leave {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                // SAFETY: hwnd is valid and tme.cbSize matches TRACKMOUSEEVENT.
                unsafe {
                    if TrackMouseEvent(&mut tme).is_ok() {
                        state.tracking_leave = true;
                    }
                }
            }
            let scale = state.dpi.max(96) as f32 / 96.0;
            let px = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
            let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            let prev_cmd = state
                .hover
                .and_then(|(x, y)| state.handler.hit_test_command(x, y));
            state.hover = Some((px, py));
            let next_cmd = state.handler.hit_test_command(px, py);
            if prev_cmd != next_cmd {
                // SAFETY: hwnd is a live window handle.
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            state.tracking_leave = false;
            state.hover = None;
            state.pressed = false;
            // SAFETY: hwnd is a live window handle.
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            state.pressed = true;
            // SAFETY: hwnd is a live window handle.
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let scale = state.dpi.max(96) as f32 / 96.0;
            let px = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
            let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            state.pressed = false;
            if let Some(cmd) = state.handler.hit_test_command(px, py) {
                state.selected = Some(cmd);
                state.done = true;
            } else {
                // SAFETY: hwnd is a live window handle.
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: state_ptr was allocated via Box::into_raw in show_popup_menu; zero GWLP_USERDATA before freeing.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(state_ptr));
            }
            LRESULT(0)
        }
        // SAFETY: Standard Win32 default window procedure for unhandled messages.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
