//! Win32 borderless popup menu window and modal message loop.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;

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
    IDC_ARROW, IDC_HAND, LoadCursorW, MSG, PostMessageW, PostQuitMessage, SW_SHOW, SetCursor,
    SetForegroundWindow, SetWindowLongPtrW, ShowWindow, TranslateMessage, WA_INACTIVE, WM_ACTIVATE,
    WM_CANCELMODE, WM_CREATE, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR, WM_SIZE, WNDCLASSEXW, WS_CLIPCHILDREN,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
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

struct MenuState {
    handler: RefCell<Box<dyn PopupMenuHandler>>,
    dpi: Cell<u32>,
    hover: Cell<Option<(f32, f32)>>,
    pressed: Cell<bool>,
    tracking_leave: Cell<bool>,
    selected: Cell<Option<usize>>,
    done: Cell<bool>,
    destroyed: Cell<bool>,
    deferred_repaint: Cell<bool>,
}

impl MenuState {
    fn with_handler<R>(
        &self,
        hwnd: HWND,
        f: impl FnOnce(&mut dyn PopupMenuHandler) -> R,
    ) -> Option<R> {
        if self.destroyed.get() {
            return None;
        }
        let mut handler = self.handler.try_borrow_mut().ok()?;
        let result = f(handler.as_mut());
        drop(handler);
        if !self.destroyed.get() && self.deferred_repaint.replace(false) {
            crate::invalidate(hwnd);
        }
        Some(result)
    }

    fn hit_test(&self, x: f32, y: f32) -> Option<usize> {
        self.handler.try_borrow().ok()?.hit_test_command(x, y)
    }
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
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(menu_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).ok()?,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        crate::register_window_class(&wc).ok()?;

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
        let state = Box::new(MenuState {
            handler: RefCell::new(Box::new(handler)),
            dpi: Cell::new(dpi),
            hover: Cell::new(None),
            pressed: Cell::new(false),
            tracking_leave: Cell::new(false),
            selected: Cell::new(None),
            done: Cell::new(false),
            destroyed: Cell::new(false),
            deferred_repaint: Cell::new(false),
        });
        let state_ptr = &*state as *const MenuState;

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
            Err(_) => return None,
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
        if actual_dpi > 0 && actual_dpi != dpi {
            state.dpi.set(actual_dpi);
            state.with_handler(hwnd, |h| h.on_menu_dpi_changed(hwnd, actual_dpi));
        }
        let mut client = RECT::default();
        if GetClientRect(hwnd, &mut client).is_ok() {
            let cw = (client.right - client.left).max(0) as u32;
            let ch = (client.bottom - client.top).max(0) as u32;
            if cw > 0 && ch > 0 {
                state.with_handler(hwnd, |h| h.on_menu_size(hwnd, cw, ch));
            }
        }

        if state.destroyed.get() {
            ACTIVE_MENUS.with_borrow_mut(|menus| menus.retain(|menu| menu.hwnd != hwnd));
            return None;
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));

        let mut msg = MSG::default();
        loop {
            if cancelled.get() {
                break;
            }
            if state.destroyed.get() || state.done.get() {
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
            if state.destroyed.get() || state.done.get() {
                break;
            }
        }

        let selected = if !cancelled.get() && !state.destroyed.get() {
            state.selected.get()
        } else {
            None
        };
        if !state.destroyed.get() {
            let _ = DestroyWindow(hwnd);
        }
        ACTIVE_MENUS.with_borrow_mut(|menus| menus.retain(|menu| menu.hwnd != hwnd));
        if cancelled.get() {
            crate::force_close_window(owner);
        }
        selected
    }
}

unsafe extern "system" fn menu_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        // SAFETY: Win32 passes a valid CREATESTRUCTW pointer in lparam during WM_CREATE.
        let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        let state_ptr = cs.lpCreateParams as *mut MenuState;
        // SAFETY: show_popup_menu retains the Box until this window is destroyed and dispatch returns.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        }
        return LRESULT(0);
    }

    // SAFETY: GWLP_USERDATA holds the MenuState pointer from WM_CREATE until WM_DESTROY.
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut MenuState;
    if state_ptr.is_null() {
        // SAFETY: state_ptr is null before WM_CREATE / after WM_DESTROY; forward to DefWindowProcW.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: The modal caller owns the Box across dispatch; interior mutability guards reentrant callbacks.
    let state = unsafe { &*state_ptr };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            let w = (lparam.0 & 0xFFFF) as u32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
            if w > 0 && h > 0 {
                state.with_handler(hwnd, |hnd| hnd.on_menu_size(hwnd, w, h));
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = (wparam.0 & 0xFFFF) as u32;
            if dpi > 0 {
                state.dpi.set(dpi);
                state.with_handler(hwnd, |h| h.on_menu_dpi_changed(hwnd, dpi));
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: hwnd is a valid window handle in WM_PAINT; BeginPaint/EndPaint are paired.
            unsafe {
                BeginPaint(hwnd, &mut ps);
            }
            if state
                .with_handler(hwnd, |h| {
                    h.on_menu_paint(hwnd, state.hover.get(), state.pressed.get())
                })
                .is_none()
            {
                state.deferred_repaint.set(true);
            }
            // SAFETY: ps was initialized by BeginPaint for hwnd above.
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_CANCELMODE => {
            state.done.set(true);
            state.selected.set(None);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                state.done.set(true);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 == VK_ESCAPE.0 as usize {
                state.done.set(true);
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let over_cmd = state
                .hover
                .get()
                .and_then(|(x, y)| state.hit_test(x, y))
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
            if !state.tracking_leave.get() {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                // SAFETY: hwnd is valid and tme.cbSize matches TRACKMOUSEEVENT.
                unsafe {
                    if TrackMouseEvent(&mut tme).is_ok() {
                        state.tracking_leave.set(true);
                    }
                }
            }
            let scale = state.dpi.get().max(96) as f32 / 96.0;
            let px = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
            let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            let prev_cmd = state.hover.get().and_then(|(x, y)| state.hit_test(x, y));
            state.hover.set(Some((px, py)));
            let next_cmd = state.hit_test(px, py);
            if prev_cmd != next_cmd {
                // SAFETY: hwnd is a live window handle.
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            state.tracking_leave.set(false);
            state.hover.set(None);
            state.pressed.set(false);
            // SAFETY: hwnd is a live window handle.
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            state.pressed.set(true);
            // SAFETY: hwnd is a live window handle.
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let scale = state.dpi.get().max(96) as f32 / 96.0;
            let px = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
            let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            state.pressed.set(false);
            if let Some(cmd) = state.hit_test(px, py) {
                state.selected.set(Some(cmd));
                state.done.set(true);
            } else {
                // SAFETY: hwnd is a live window handle.
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            state.destroyed.set(true);
            state.done.set(true);
            // SAFETY: Detach only; the modal caller retains ownership through all active callbacks.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            LRESULT(0)
        }
        // SAFETY: Standard Win32 default window procedure for unhandled messages.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ReentrantHandler(Rc<Cell<bool>>);
    impl Drop for ReentrantHandler {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }
    impl PopupMenuHandler for ReentrantHandler {
        fn on_menu_paint(&mut self, _: HWND, _: Option<(f32, f32)>, _: bool) {}
        fn on_menu_dpi_changed(&mut self, _: HWND, _: u32) {}
        fn hit_test_command(&self, _: f32, _: f32) -> Option<usize> {
            None
        }
        fn on_menu_size(&mut self, hwnd: HWND, _: u32, _: u32) {
            // SAFETY: This test owns the popup; nested painting and destruction finish synchronously.
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::SendMessageW(hwnd, WM_PAINT, None, None);
                DestroyWindow(hwnd).expect("destroy test popup");
            }
            assert!(!self.0.get());
        }
    }

    #[test]
    fn reentrant_paint_and_destruction_keep_modal_state_alive() {
        let dropped = Rc::new(Cell::new(false));
        assert_eq!(
            show_popup_menu(
                HWND::default(),
                160.0,
                80.0,
                false,
                ReentrantHandler(dropped.clone())
            ),
            None
        );
        assert!(dropped.get());
    }
}
