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
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW,
    DispatchMessageW, GWLP_USERDATA, GetClientRect, GetMessageW, GetWindowLongPtrW, HTBOTTOM,
    HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT,
    HTTOPRIGHT, IDC_ARROW, IsZoomed, LoadCursorW, MSG, PostMessageW, PostQuitMessage,
    RegisterClassW, SC_CLOSE, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, SW_SHOW, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SendMessageW, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TranslateMessage, WM_APP, WM_CHAR, WM_CREATE, WM_DESTROY,
    WM_DPICHANGED, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NCCALCSIZE, WM_NCHITTEST, WM_PAINT, WM_SIZE, WM_SYSCOMMAND, WNDCLASSW,
    WS_CLIPCHILDREN, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};
use windows_core::PCWSTR;

pub const WM_APP_SNAPSHOT: u32 = WM_APP + 1;

pub struct WindowConfig {
    pub title: String,
    pub width: i32,
    pub height: i32,
    pub min_width: i32,
    pub min_height: i32,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            title: "Pulse".to_string(),
            width: 1180,
            height: 760,
            min_width: 820,
            min_height: 540,
        }
    }
}

pub trait WindowHandler: 'static {
    fn on_create(&mut self, hwnd: HWND, dpi: u32);
    fn on_paint(&mut self, hwnd: HWND);
    fn on_resize(&mut self, hwnd: HWND, width: u32, height: u32);
    fn on_dpi_changed(&mut self, hwnd: HWND, dpi: u32);
    fn on_mouse_move(&mut self, hwnd: HWND, x: f32, y: f32);
    fn on_mouse_down(&mut self, hwnd: HWND, x: f32, y: f32);
    fn on_mouse_wheel(&mut self, hwnd: HWND, delta: f32);
    fn on_key_down(&mut self, hwnd: HWND, vk: u16, ctrl: bool);
    fn on_char(&mut self, hwnd: HWND, ch: char);
    fn on_snapshot_ready(&mut self, hwnd: HWND);
    fn is_drag_region(&self, x: f32, y: f32) -> bool;
}

struct WindowState<H: WindowHandler> {
    handler: H,
    min_width: i32,
    min_height: i32,
    dpi: u32,
}

pub fn post_snapshot_ready(raw_hwnd: isize) {
    let hwnd = HWND(raw_hwnd as *mut c_void);
    if !hwnd.0.is_null() {
        // SAFETY: PostMessageW with WM_APP_SNAPSHOT is thread-safe for a live window handle.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_APP_SNAPSHOT, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn invalidate(hwnd: HWND) {
    // SAFETY: InvalidateRect marks the client area dirty without erasing background.
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

pub fn minimize_window(hwnd: HWND) {
    unsafe {
        let _ = SendMessageW(hwnd, WM_SYSCOMMAND, Some(WPARAM(SC_MINIMIZE as usize)), None);
    }
}

pub fn toggle_maximize_window(hwnd: HWND) {
    unsafe {
        let cmd = if IsZoomed(hwnd).as_bool() {
            SC_RESTORE
        } else {
            SC_MAXIMIZE
        };
        let _ = SendMessageW(hwnd, WM_SYSCOMMAND, Some(WPARAM(cmd as usize)), None);
    }
}

pub fn close_window(hwnd: HWND) {
    unsafe {
        let _ = SendMessageW(hwnd, WM_SYSCOMMAND, Some(WPARAM(SC_CLOSE as usize)), None);
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn run_window<H: WindowHandler>(config: WindowConfig, handler: H) -> windows_core::Result<()> {
    // SAFETY: Standard Win32 process DPI awareness and window class registration.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let hinstance = GetModuleHandleW(None)?;
        let class_name = to_wide("PulseMainWindowClass");
        let title_wide = to_wide(&config.title);

        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc::<H>),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let state = Box::new(WindowState {
            handler,
            min_width: config.min_width,
            min_height: config.min_height,
            dpi: 96,
        });
        let state_ptr = Box::into_raw(state);

        let style = WS_POPUP
            | WS_THICKFRAME
            | WS_MINIMIZEBOX
            | WS_MAXIMIZEBOX
            | WS_SYSMENU
            | WS_CLIPCHILDREN;

        let hwnd = CreateWindowExW(
            Default::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title_wide.as_ptr()),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            config.width,
            config.height,
            None,
            None,
            Some(hinstance.into()),
            Some(state_ptr as *const c_void),
        )?;

        // Enable Windows 11 rounded corners and subtle DWM drop shadow.
        let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const c_void,
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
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
    }
    Ok(())
}

unsafe extern "system" fn wnd_proc<H: WindowHandler>(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        // SAFETY: lparam points to CREATESTRUCTW containing our Box<WindowState<H>>.
        let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        let state_ptr = cs.lpCreateParams as *mut WindowState<H>;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
            if let Some(state) = state_ptr.as_mut() {
                let dpi = GetDpiForWindow(hwnd);
                state.dpi = if dpi == 0 { 96 } else { dpi };
                state.handler.on_create(hwnd, state.dpi);
            }
        }
        return LRESULT(0);
    }

    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState<H> };
    let Some(state) = (unsafe { state_ptr.as_mut() }) else {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    };

    match msg {
        WM_NCCALCSIZE => LRESULT(0),
        WM_ERASEBKGND => LRESULT(1),
        WM_GETMINMAXINFO => {
            let mmi = unsafe {
                &mut *(lparam.0 as *mut windows::Win32::UI::WindowsAndMessaging::MINMAXINFO)
            };
            let scale = state.dpi as f32 / 96.0;
            mmi.ptMinTrackSize.x = (state.min_width as f32 * scale) as i32;
            mmi.ptMinTrackSize.y = (state.min_height as f32 * scale) as i32;
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let mut pt = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            let mut rect = RECT::default();
            unsafe {
                let _ = ScreenToClient(hwnd, &mut pt);
                let _ = GetClientRect(hwnd, &mut rect);
            }
            let border = ((6.0 * state.dpi as f32) / 96.0).round() as i32;
            let maximized = unsafe { IsZoomed(hwnd).as_bool() };

            if !maximized {
                let left = pt.x < border;
                let right = pt.x >= rect.right - border;
                let top = pt.y < border;
                let bottom = pt.y >= rect.bottom - border;
                let hit = match (left, right, top, bottom) {
                    (true, _, true, _) => Some(HTTOPLEFT),
                    (_, true, true, _) => Some(HTTOPRIGHT),
                    (true, _, _, true) => Some(HTBOTTOMLEFT),
                    (_, true, _, true) => Some(HTBOTTOMRIGHT),
                    (true, _, _, _) => Some(HTLEFT),
                    (_, true, _, _) => Some(HTRIGHT),
                    (_, _, true, _) => Some(HTTOP),
                    (_, _, _, true) => Some(HTBOTTOM),
                    _ => None,
                };
                if let Some(h) = hit {
                    return LRESULT(h as isize);
                }
            }

            let scale = state.dpi as f32 / 96.0;
            if state.handler.is_drag_region(pt.x as f32 / scale, pt.y as f32 / scale) {
                LRESULT(HTCAPTION as isize)
            } else {
                LRESULT(HTCLIENT as isize)
            }
        }
        WM_SIZE => {
            let width = (lparam.0 & 0xFFFF) as u32;
            let height = ((lparam.0 >> 16) & 0xFFFF) as u32;
            state.handler.on_resize(hwnd, width, height);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = (wparam.0 & 0xFFFF) as u32;
            state.dpi = if dpi == 0 { 96 } else { dpi };
            let suggested = unsafe { &*(lparam.0 as *const RECT) };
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
            state.handler.on_dpi_changed(hwnd, state.dpi);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                let _ = BeginPaint(hwnd, &mut ps);
            }
            state.handler.on_paint(hwnd);
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let scale = state.dpi as f32 / 96.0;
            let x = ((lparam.0 & 0xFFFF) as i16 as f32) / scale;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / scale;
            state.handler.on_mouse_move(hwnd, x, y);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let scale = state.dpi as f32 / 96.0;
            let x = ((lparam.0 & 0xFFFF) as i16 as f32) / scale;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / scale;
            state.handler.on_mouse_down(hwnd, x, y);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
            state.handler.on_mouse_wheel(hwnd, delta);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let ctrl = unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 };
            state.handler.on_key_down(hwnd, wparam.0 as u16, ctrl);
            LRESULT(0)
        }
        WM_CHAR => {
            if let Some(ch) = char::from_u32(wparam.0 as u32) {
                state.handler.on_char(hwnd, ch);
            }
            LRESULT(0)
        }
        WM_APP_SNAPSHOT => {
            state.handler.on_snapshot_ready(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(state_ptr));
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
