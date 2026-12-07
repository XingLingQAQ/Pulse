//! Win32 floating pill window management, monitor edge snapping, and taskbar docking.

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateRoundRectRgn, DeleteObject, EndPaint, GetMonitorInfoW, HRGN,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromRect, MonitorFromWindow,
    PAINTSTRUCT, SetWindowRgn,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW,
    DestroyWindow, FindWindowExW, FindWindowW, GWLP_USERDATA, GetClientRect, GetCursorPos,
    GetForegroundWindow, GetShellWindow, GetWindowLongPtrW, GetWindowRect, HWND_TOPMOST, IDC_ARROW,
    IsIconic, IsWindowVisible, LWA_ALPHA, LoadCursorW, RegisterClassW, SIZE_MINIMIZED, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_CANCELMODE,
    WM_CAPTURECHANGED, WM_CREATE, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ERASEBKGND,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP,
    WM_SETTINGCHANGE, WM_SIZE, WNDCLASSW, WS_CLIPCHILDREN, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows_core::{PCWSTR, w};

use crate::{restore_from_tray, to_wide};

const SNAP_THRESHOLD_PX: i32 = 18;
const WM_MOUSELEAVE: u32 = 0x02A3;

pub trait PillHandler: 'static {
    fn on_pill_paint(&mut self, hwnd: HWND);
    fn on_pill_size(&mut self, _hwnd: HWND, _width: u32, _height: u32) {}
    fn on_pill_dpi_changed(&mut self, hwnd: HWND, dpi: u32);
    fn on_pill_double_click(&mut self);
    fn on_pill_moved(&mut self, x: i32, y: i32);
    fn on_pill_right_click(&mut self, hwnd: HWND);
    fn on_pill_hover(&mut self, _hwnd: HWND, _lx: f32, _ly: f32) {}
    fn on_pill_mouse_leave(&mut self, _hwnd: HWND) {}
    fn on_pill_quick_action(&mut self, _lx: f32, _ly: f32) -> bool {
        false
    }
    fn is_pill_locked(&self) -> bool;
    fn pill_snap_edge(&self) -> bool {
        true
    }
    fn on_pill_workarea_changed(&mut self, _hwnd: HWND) {}
}

struct PillState<P: PillHandler> {
    handler: P,
    dpi: u32,
    dragging: bool,
    moved_during_drag: bool,
    tracking_leave: bool,
    drag_start_cursor: POINT,
    drag_start_win: POINT,
    adopted: Arc<AtomicBool>,
}

fn clamp_pos_to_nearest_monitor(x: i32, y: i32, w: i32, h: i32) -> (i32, i32) {
    // SAFETY: MonitorFromRect and GetMonitorInfoW read stack-allocated RECT/MONITORINFO with cbSize initialized.
    unsafe {
        let rc = RECT {
            left: x,
            top: y,
            right: x.saturating_add(w),
            bottom: y.saturating_add(h),
        };
        let mon = MonitorFromRect(&rc, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return default_pill_pos(w, h);
        }
        let work = mi.rcWork;
        let max_x = (work.right - w).max(work.left);
        let max_y = (work.bottom - h).max(work.top);
        (x.clamp(work.left, max_x), y.clamp(work.top, max_y))
    }
}

pub fn create_pill_window<P: PillHandler>(
    width: i32,
    height: i32,
    pos: Option<(i32, i32)>,
    opacity_pct: u8,
    handler: P,
) -> windows_core::Result<HWND> {
    // SAFETY: Registers the pill window class and creates a layered topmost tool window on the UI thread.
    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let class_name = to_wide("PulseFloatingPillClass");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(pill_wnd_proc::<P>),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let (x, y) = match pos {
            Some((px, py)) => clamp_pos_to_nearest_monitor(px, py, width, height),
            None => default_pill_pos(width, height),
        };
        let adopted = Arc::new(AtomicBool::new(false));
        let state = Box::new(PillState {
            handler,
            dpi: 96,
            dragging: false,
            moved_during_drag: false,
            tracking_leave: false,
            drag_start_cursor: POINT::default(),
            drag_start_win: POINT::default(),
            adopted: Arc::clone(&adopted),
        });
        let state_ptr = Box::into_raw(state);

        let hwnd = match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            PCWSTR(class_name.as_ptr()),
            w!("Pulse Monitor"),
            WS_POPUP | WS_CLIPCHILDREN,
            x,
            y,
            width,
            height,
            None,
            None,
            Some(hinstance.into()),
            Some(state_ptr as *const c_void),
        ) {
            Ok(hwnd) => hwnd,
            Err(err) => {
                if !adopted.load(Ordering::Acquire) {
                    // SAFETY: WM_CREATE never took ownership of state_ptr.
                    drop(Box::from_raw(state_ptr));
                }
                return Err(err);
            }
        };

        set_pill_opacity(hwnd, opacity_pct);

        let dpi = GetDpiForWindow(hwnd);
        if let Some(st) = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PillState<P>).as_mut() {
            if dpi > 0 {
                st.dpi = dpi;
                st.handler.on_pill_dpi_changed(hwnd, dpi);
            }
            let mut client = RECT::default();
            if GetClientRect(hwnd, &mut client).is_ok() {
                let cw = (client.right - client.left).max(0) as u32;
                let ch = (client.bottom - client.top).max(0) as u32;
                if cw > 0 && ch > 0 {
                    st.handler.on_pill_size(hwnd, cw, ch);
                }
            }
        }

        let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_DONOTROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const c_void,
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
        let no_border: u32 = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &no_border as *const _ as *const c_void,
            size_of::<u32>() as u32,
        );
        apply_pill_region(hwnd, width, height, height / 2);

        Ok(hwnd)
    }
}

pub fn apply_pill_region(hwnd: HWND, width: i32, height: i32, radius_px: i32) {
    // SAFETY: Queries actual window rect via GetWindowRect and transfers HRGN ownership to SetWindowRgn.
    unsafe {
        let mut rc = RECT::default();
        let (w, h) = if GetWindowRect(hwnd, &mut rc).is_ok()
            && (rc.right - rc.left) > 0
            && (rc.bottom - rc.top) > 0
        {
            (rc.right - rc.left, rc.bottom - rc.top)
        } else {
            (width, height)
        };
        if w <= 0 || h <= 0 {
            return;
        }
        let d = (radius_px.max(1) * 2).min(h.max(2));
        let rgn: HRGN = CreateRoundRectRgn(0, 0, w + 1, h + 1, d, d);
        if !rgn.is_invalid() && SetWindowRgn(hwnd, Some(rgn), true) == 0 {
            let _ = DeleteObject(rgn.into());
        }
    }
}

pub fn set_pill_opacity(hwnd: HWND, opacity_pct: u8) {
    let pct = opacity_pct.clamp(40, 100);
    let alpha = ((pct as u32 * 255) / 100) as u8;
    // SAFETY: hwnd is created with WS_EX_LAYERED; LWA_ALPHA updates window alpha cleanly.
    unsafe {
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
    }
}

pub fn set_pill_visible(hwnd: HWND, visible: bool) {
    // SAFETY: hwnd is a valid pill window handle on the UI thread.
    unsafe {
        let currently_visible = IsWindowVisible(hwnd).as_bool();
        if visible && !currently_visible {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        } else if !visible && currently_visible {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

pub fn destroy_pill_window(hwnd: HWND) {
    // SAFETY: hwnd is checked non-invalid and destroyed on its owning UI thread.
    unsafe {
        if !hwnd.is_invalid() {
            let _ = DestroyWindow(hwnd);
        }
    }
}

pub fn resize_pill_window(hwnd: HWND, width: i32, height: i32) {
    // SAFETY: hwnd is a valid pill window handle on the UI thread.
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            width,
            height,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

pub fn compute_taskbar_dock_rect(pill_w: i32, pill_h: i32) -> Option<(i32, i32, i32, i32)> {
    // SAFETY: Queries Shell_TrayWnd and TrayNotifyWnd rects via Win32 window handles.
    unsafe {
        let tray = FindWindowW(w!("Shell_TrayWnd"), None).ok()?;
        let mut tray_rc = RECT::default();
        GetWindowRect(tray, &mut tray_rc).ok()?;
        let tray_w = tray_rc.right - tray_rc.left;
        let tray_h = tray_rc.bottom - tray_rc.top;
        if tray_w <= 0 || tray_h <= 0 {
            return None;
        }
        let mut notify_rc = RECT {
            left: tray_rc.right - 120,
            top: tray_rc.top,
            right: tray_rc.right,
            bottom: tray_rc.bottom,
        };
        if let Ok(notify) = FindWindowExW(Some(tray), None, w!("TrayNotifyWnd"), None) {
            let mut rc = RECT::default();
            if GetWindowRect(notify, &mut rc).is_ok() && rc.right > rc.left {
                notify_rc = rc;
            }
        }
        if tray_w >= tray_h {
            let h = pill_h.min((tray_h - 8).max(22)).max(22);
            let max_avail_w = (notify_rc.left - tray_rc.left - 16).max(80);
            let w = pill_w.min(max_avail_w);
            let x = (notify_rc.left - w - 8).max(tray_rc.left + 8);
            let y = tray_rc.top + (tray_h - h) / 2;
            Some((x, y, w, h))
        } else {
            let w = pill_w.min((tray_w - 8).max(80));
            let h = pill_h.min((tray_h / 4).max(24));
            let x = tray_rc.left + (tray_w - w) / 2;
            let y = (notify_rc.top - h - 8).max(tray_rc.top + 8);
            Some((x, y, w, h))
        }
    }
}

pub fn sync_pill_dock_position(
    hwnd: HWND,
    pill_w: i32,
    pill_h: i32,
    dock: bool,
    saved_pos: Option<(i32, i32)>,
) {
    let (x, y, w, h) = if dock {
        compute_taskbar_dock_rect(pill_w, pill_h).unwrap_or_else(|| {
            let (dx, dy) = default_pill_pos(pill_w, pill_h);
            (dx, dy, pill_w, pill_h)
        })
    } else {
        let (fx, fy) = match saved_pos {
            Some((px, py)) => clamp_pos_to_nearest_monitor(px, py, pill_w, pill_h),
            None => default_pill_pos(pill_w, pill_h),
        };
        (fx, fy, pill_w, pill_h)
    };
    // SAFETY: hwnd is a valid pill window handle; cur is a stack-allocated RECT.
    unsafe {
        let mut cur = RECT::default();
        let changed = GetWindowRect(hwnd, &mut cur).is_err()
            || cur.left != x
            || cur.top != y
            || (cur.right - cur.left) != w
            || (cur.bottom - cur.top) != h;
        if changed {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
        } else if dock {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

pub fn toggle_main_window_visibility(hwnd: HWND) {
    // SAFETY: hwnd is the main window handle on the UI thread.
    unsafe {
        if IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_HIDE);
        } else {
            restore_from_tray(hwnd);
        }
    }
}

pub fn is_foreground_fullscreen(main_hwnd: HWND, pill_hwnd: HWND) -> bool {
    // SAFETY: Queries foreground/shell window rects and monitor bounds with valid stack structs.
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() || fg == main_hwnd || fg == pill_hwnd {
            return false;
        }
        let shell = GetShellWindow();
        if fg == shell {
            return false;
        }
        let mut fg_rect = RECT::default();
        if GetWindowRect(fg, &mut fg_rect).is_err() {
            return false;
        }
        let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return false;
        }
        let m = mi.rcMonitor;
        fg_rect.left <= m.left
            && fg_rect.top <= m.top
            && fg_rect.right >= m.right
            && fg_rect.bottom >= m.bottom
    }
}

fn default_pill_pos(width: i32, height: i32) -> (i32, i32) {
    // SAFETY: Queries cursor position and nearest monitor work area with valid stack structs.
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            let work = mi.rcWork;
            return (work.right - width - 16, work.bottom - height - 16);
        }
        (32, 32)
    }
}

fn snap_to_monitor_edges(
    hwnd: HWND,
    mut x: i32,
    mut y: i32,
    w: i32,
    h: i32,
    snap_edge: bool,
) -> (i32, i32) {
    // SAFETY: hwnd is a valid window handle and mi.cbSize is initialized for GetMonitorInfoW.
    unsafe {
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return (x, y);
        }
        let work = mi.rcWork;
        let max_x = (work.right - w).max(work.left);
        let max_y = (work.bottom - h).max(work.top);
        x = x.clamp(work.left, max_x);
        y = y.clamp(work.top, max_y);

        if snap_edge {
            if (x - work.left).abs() <= SNAP_THRESHOLD_PX {
                x = work.left + 8;
            } else if (max_x - x).abs() <= SNAP_THRESHOLD_PX {
                x = (max_x - 8).max(work.left);
            }
            if (y - work.top).abs() <= SNAP_THRESHOLD_PX {
                y = work.top + 8;
            } else if (max_y - y).abs() <= SNAP_THRESHOLD_PX {
                y = (max_y - 8).max(work.top);
            }
        }
        (x, y)
    }
}

unsafe extern "system" fn pill_wnd_proc<P: PillHandler>(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        // SAFETY: Win32 passes a valid CREATESTRUCTW pointer in lparam during WM_CREATE.
        let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        let state_ptr = cs.lpCreateParams as *mut PillState<P>;
        // SAFETY: state_ptr was allocated via Box::into_raw in create_pill_window and stored in GWLP_USERDATA.
        unsafe {
            if let Some(st) = state_ptr.as_ref() {
                st.adopted.store(true, Ordering::Release);
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        }
        return LRESULT(0);
    }

    // SAFETY: GWLP_USERDATA holds the PillState pointer from WM_CREATE until WM_DESTROY.
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PillState<P>;
    if state_ptr.is_null() {
        // SAFETY: state_ptr is null before WM_CREATE / after WM_DESTROY; forward to DefWindowProcW.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: state_ptr is non-null and exclusively accessed on the UI thread until WM_DESTROY.
    let state = unsafe { &mut *state_ptr };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            if wparam.0 != SIZE_MINIMIZED as usize {
                let w = (lparam.0 & 0xFFFF) as u32;
                let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
                if w > 0 && h > 0 {
                    state.handler.on_pill_size(hwnd, w, h);
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: hwnd is a valid window handle in WM_PAINT; BeginPaint/EndPaint are paired.
            unsafe {
                BeginPaint(hwnd, &mut ps);
            }
            state.handler.on_pill_paint(hwnd);
            // SAFETY: ps was initialized by BeginPaint for hwnd above.
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = (wparam.0 & 0xffff) as u32;
            // SAFETY: Win32 passes a valid suggested RECT pointer in lparam for WM_DPICHANGED.
            let suggested = unsafe { &*(lparam.0 as *const RECT) };
            // SAFETY: hwnd is a valid window handle and suggested bounds are finite screen coordinates.
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            // SAFETY: hwnd is a valid window handle on the UI thread.
            let actual_dpi = unsafe { GetDpiForWindow(hwnd) };
            let final_dpi = if actual_dpi > 0 { actual_dpi } else { dpi };
            state.dpi = final_dpi;
            state.handler.on_pill_dpi_changed(hwnd, final_dpi);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let scale = state.dpi.max(96) as f32 / 96.0;
            let lx = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            if state.handler.on_pill_quick_action(lx, ly) {
                return LRESULT(0);
            }
            if !state.handler.is_pill_locked() {
                let mut cursor = POINT::default();
                let mut rect = RECT::default();
                // SAFETY: hwnd is valid and cursor/rect are stack-allocated Win32 structs.
                unsafe {
                    let _ = GetCursorPos(&mut cursor);
                    let _ = GetWindowRect(hwnd, &mut rect);
                    SetCapture(hwnd);
                }
                state.dragging = true;
                state.moved_during_drag = false;
                state.drag_start_cursor = cursor;
                state.drag_start_win = POINT {
                    x: rect.left,
                    y: rect.top,
                };
            }
            LRESULT(0)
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
            let lx = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            state.handler.on_pill_hover(hwnd, lx, ly);

            if state.dragging {
                let mut cursor = POINT::default();
                // SAFETY: hwnd is valid and cursor is a stack-allocated POINT.
                unsafe {
                    let _ = GetCursorPos(&mut cursor);
                    let dx = cursor.x - state.drag_start_cursor.x;
                    let dy = cursor.y - state.drag_start_cursor.y;
                    if dx.abs() > 2 || dy.abs() > 2 {
                        state.moved_during_drag = true;
                    }
                    let nx = state.drag_start_win.x + dx;
                    let ny = state.drag_start_win.y + dy;
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        nx,
                        ny,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            state.tracking_leave = false;
            state.handler.on_pill_mouse_leave(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if state.dragging {
                state.dragging = false;
                // SAFETY: Releases mouse capture acquired in WM_LBUTTONDOWN.
                unsafe {
                    let _ = ReleaseCapture();
                }
                if state.moved_during_drag {
                    let mut rect = RECT::default();
                    // SAFETY: hwnd is valid and rect is a stack-allocated RECT.
                    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok() {
                        let w = rect.right - rect.left;
                        let h = rect.bottom - rect.top;
                        let (sx, sy) = snap_to_monitor_edges(
                            hwnd,
                            rect.left,
                            rect.top,
                            w,
                            h,
                            state.handler.pill_snap_edge(),
                        );
                        // SAFETY: hwnd is a valid window handle on the UI thread.
                        unsafe {
                            let _ = SetWindowPos(
                                hwnd,
                                None,
                                sx,
                                sy,
                                0,
                                0,
                                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                        state.handler.on_pill_moved(sx, sy);
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            if state.dragging {
                state.dragging = false;
                // SAFETY: Releases mouse capture if a drag was active before double-click.
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            state.handler.on_pill_double_click();
            LRESULT(0)
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => {
            state.dragging = false;
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            state.handler.on_pill_right_click(hwnd);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            state.handler.on_pill_workarea_changed(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: state_ptr was allocated via Box::into_raw in create_pill_window; zero GWLP_USERDATA before freeing.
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
