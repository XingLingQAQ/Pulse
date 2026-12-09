//! Win32 floating pill window management, monitor edge snapping, and taskbar docking.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::Instant;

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
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, TreeScope_Descendants, UIA_ButtonControlTypeId,
    UIA_ControlTypePropertyId, UIA_ListItemControlTypeId,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::Shell::{
    ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETTASKBARPOS, APPBARDATA, SHAppBarMessage,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW,
    DestroyWindow, FindWindowExW, FindWindowW, GWL_EXSTYLE, GWLP_USERDATA, GetClientRect,
    GetCursorPos, GetForegroundWindow, GetShellWindow, GetWindowLongPtrW, GetWindowRect,
    HWND_TOPMOST, IDC_ARROW, IsIconic, IsWindowVisible, LWA_ALPHA, LoadCursorW, SIZE_MINIMIZED,
    SW_HIDE, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    WM_CANCELMODE, WM_CAPTURECHANGED, WM_CREATE, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_ERASEBKGND, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT,
    WM_RBUTTONUP, WM_SETTINGCHANGE, WM_SIZE, WNDCLASSEXW, WS_CLIPCHILDREN, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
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

struct PillState {
    handler: RefCell<Box<dyn PillHandler>>,
    dpi: Cell<u32>,
    dragging: Cell<bool>,
    moved_during_drag: Cell<bool>,
    tracking_leave: Cell<bool>,
    drag_start_cursor: Cell<POINT>,
    drag_start_win: Cell<POINT>,
    destroyed: Cell<bool>,
    deferred_repaint: Cell<bool>,
    pending_dpi: Cell<Option<u32>>,
    pending_size: Cell<Option<(u32, u32)>>,
}

impl PillState {
    fn try_with_handler<R>(&self, f: impl FnOnce(&mut dyn PillHandler) -> R) -> Option<R> {
        if self.destroyed.get() {
            return None;
        }
        let Ok(mut handler) = self.handler.try_borrow_mut() else {
            return None;
        };
        Some(f(handler.as_mut()))
    }

    fn flush_updates(&self, hwnd: HWND) {
        self.try_with_handler(|h| {
            if let Some(dpi) = self.pending_dpi.take() {
                h.on_pill_dpi_changed(hwnd, dpi);
            }
            if !self.destroyed.get()
                && let Some((w, hgt)) = self.pending_size.take()
            {
                h.on_pill_size(hwnd, w, hgt);
            }
        });
    }

    fn with_handler(&self, hwnd: HWND, f: impl FnOnce(&mut dyn PillHandler)) {
        self.try_with_handler(f);
        self.flush_updates(hwnd);
        if !self.destroyed.get()
            && self.handler.try_borrow_mut().is_ok()
            && self.deferred_repaint.replace(false)
        {
            super::invalidate(hwnd);
        }
    }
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
        let class_name = to_wide("VeltFloatingPillClass");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(pill_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        crate::register_window_class(&wc)?;

        let (x, y) = match pos {
            Some((px, py)) => clamp_pos_to_nearest_monitor(px, py, width, height),
            None => default_pill_pos(width, height),
        };
        let state = Rc::new(PillState {
            handler: RefCell::new(Box::new(handler)),
            dpi: Cell::new(96),
            dragging: Cell::new(false),
            moved_during_drag: Cell::new(false),
            tracking_leave: Cell::new(false),
            drag_start_cursor: Cell::new(POINT::default()),
            drag_start_win: Cell::new(POINT::default()),
            destroyed: Cell::new(false),
            deferred_repaint: Cell::new(false),
            pending_dpi: Cell::new(None),
            pending_size: Cell::new(None),
        });
        let state_ptr = Rc::as_ptr(&state);

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            PCWSTR(class_name.as_ptr()),
            w!("Velt Monitor"),
            WS_POPUP | WS_CLIPCHILDREN,
            x,
            y,
            width,
            height,
            None,
            None,
            Some(hinstance.into()),
            Some(state_ptr as *const c_void),
        )?;

        set_pill_opacity(hwnd, opacity_pct);

        let dpi = GetDpiForWindow(hwnd);
        if !state.destroyed.get() {
            let st = &state;
            if dpi > 0 {
                st.dpi.set(dpi);
                st.with_handler(hwnd, |h| h.on_pill_dpi_changed(hwnd, dpi));
            }
            let mut client = RECT::default();
            if GetClientRect(hwnd, &mut client).is_ok() {
                let cw = (client.right - client.left).max(0) as u32;
                let ch = (client.bottom - client.top).max(0) as u32;
                if cw > 0 && ch > 0 {
                    st.with_handler(hwnd, |h| h.on_pill_size(hwnd, cw, ch));
                }
            }
        }

        if state.destroyed.get() {
            return Err(windows::Win32::Foundation::ERROR_INVALID_WINDOW_HANDLE.into());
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

thread_local! {
    static PILL_REGION_CACHE: RefCell<Vec<(isize, i32, i32, i32)>> = const { RefCell::new(Vec::new()) };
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
        let key = (hwnd.0 as isize, w, h, d);
        let unchanged = PILL_REGION_CACHE.with(|cache| cache.borrow().contains(&key));
        if unchanged {
            return;
        }
        let rgn: HRGN = CreateRoundRectRgn(0, 0, w + 1, h + 1, d, d);
        if !rgn.is_invalid() {
            if SetWindowRgn(hwnd, Some(rgn), true) == 0 {
                let _ = DeleteObject(rgn.into());
            } else {
                PILL_REGION_CACHE.with(|cache| {
                    let mut cache = cache.borrow_mut();
                    if let Some(slot) = cache.iter_mut().find(|entry| entry.0 == key.0) {
                        *slot = key;
                    } else {
                        cache.push(key);
                    }
                });
            }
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

pub fn set_pill_click_through(hwnd: HWND, click_through: bool) {
    // SAFETY: hwnd is a valid pill window handle; toggles WS_EX_TRANSPARENT on GWL_EXSTYLE.
    unsafe {
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let transparent_bit = WS_EX_TRANSPARENT.0 as isize;
        let next_style = if click_through {
            ex_style | transparent_bit
        } else {
            ex_style & !transparent_bit
        };
        if next_style != ex_style {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_style);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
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
    PILL_REGION_CACHE.with(|cache| {
        cache
            .borrow_mut()
            .retain(|entry| entry.0 != hwnd.0 as isize);
    });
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaskbarDockSide {
    #[default]
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaskbarEdge {
    Left,
    Top,
    Right,
    #[default]
    Bottom,
}

impl TaskbarEdge {
    pub const fn is_vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }

    pub const fn from_appbar_edge(edge: u32) -> Self {
        match edge {
            ABE_LEFT => Self::Left,
            ABE_TOP => Self::Top,
            ABE_RIGHT => Self::Right,
            ABE_BOTTOM => Self::Bottom,
            _ => Self::Bottom,
        }
    }
}

pub fn query_taskbar_edge() -> TaskbarEdge {
    let mut abd = APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        ..Default::default()
    };
    // SAFETY: abd has cbSize initialized for SHAppBarMessage(ABM_GETTASKBARPOS).
    let ok = unsafe { SHAppBarMessage(ABM_GETTASKBARPOS, &mut abd) } != 0;
    if ok {
        return TaskbarEdge::from_appbar_edge(abd.uEdge);
    }
    if let Some(geom) = query_taskbar_geometry() {
        let w = geom.tray_rect.right - geom.tray_rect.left;
        let h = geom.tray_rect.bottom - geom.tray_rect.top;
        if w < h {
            return if geom.tray_rect.left <= 0 {
                TaskbarEdge::Left
            } else {
                TaskbarEdge::Right
            };
        }
    }
    TaskbarEdge::Bottom
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TaskbarGeometry {
    pub tray_rect: RECT,
    pub notify_rect: RECT,
    pub icon_rect: Option<RECT>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskbarDockLayout {
    Single {
        rect: (i32, i32, i32, i32),
    },
    Split {
        left: (i32, i32, i32, i32),
        right: (i32, i32, i32, i32),
    },
}

/// Places docked pills in free horizontal or vertical slots outside task buttons and notifications.
pub fn compute_taskbar_dock_layout(
    geom: TaskbarGeometry,
    full_w: i32,
    full_h: i32,
    split_sizes: Option<((i32, i32), (i32, i32))>,
    preferred_side: TaskbarDockSide,
) -> Option<TaskbarDockLayout> {
    let tray_w = geom.tray_rect.right - geom.tray_rect.left;
    let tray_h = geom.tray_rect.bottom - geom.tray_rect.top;
    if tray_w <= 8 || tray_h <= 8 || full_w <= 0 || full_h <= 0 {
        return None;
    }
    if tray_w >= tray_h {
        let margin = 8;
        let gap = 8;
        let bar_left = geom.tray_rect.left + margin;
        let bar_right = (geom.notify_rect.left.min(geom.tray_rect.right) - margin).max(bar_left);
        if bar_right <= bar_left {
            return None;
        }
        let (left_slot, right_slot) = if let Some(ir) = geom.icon_rect
            && ir.right > ir.left
        {
            let icon_l = ir.left.clamp(bar_left, bar_right);
            let icon_r = ir.right.clamp(bar_left, bar_right);
            (
                (bar_left, (icon_l - gap).max(bar_left)),
                ((icon_r + gap).min(bar_right), bar_right),
            )
        } else {
            ((bar_left, bar_right), (bar_left, bar_right))
        };
        let left_avail = left_slot.1 - left_slot.0;
        let right_avail = right_slot.1 - right_slot.0;
        let h = full_h.min(tray_h - 8);
        let y = geom.tray_rect.top + (tray_h - h) / 2;

        let place_left = |w: i32| TaskbarDockLayout::Single {
            rect: (left_slot.0, y, w, h),
        };
        let place_right = |w: i32| TaskbarDockLayout::Single {
            rect: (right_slot.1 - w, y, w, h),
        };

        match preferred_side {
            TaskbarDockSide::Left => {
                if left_avail >= full_w {
                    return Some(place_left(full_w));
                }
                if right_avail >= full_w {
                    return Some(place_right(full_w));
                }
            }
            TaskbarDockSide::Right => {
                if right_avail >= full_w {
                    return Some(place_right(full_w));
                }
                if left_avail >= full_w {
                    return Some(place_left(full_w));
                }
            }
        }

        if let Some(((lw, lh), (rw, rh))) = split_sizes
            && left_avail >= 48
            && right_avail >= 48
            && left_slot.1 <= right_slot.0
        {
            let cw_l = lw.min(left_avail);
            let cw_r = rw.min(right_avail);
            let ch_l = lh.min(tray_h - 8);
            let ch_r = rh.min(tray_h - 8);
            let ly = geom.tray_rect.top + (tray_h - ch_l) / 2;
            let ry = geom.tray_rect.top + (tray_h - ch_r) / 2;
            let lx = left_slot.0;
            let rx = right_slot.1 - cw_r;
            return Some(TaskbarDockLayout::Split {
                left: (lx, ly, cw_l, ch_l),
                right: (rx, ry, cw_r, ch_r),
            });
        }

        match preferred_side {
            TaskbarDockSide::Left => {
                if left_avail >= 48 {
                    return Some(place_left(full_w.min(left_avail)));
                }
                if right_avail >= 48 {
                    return Some(place_right(full_w.min(right_avail)));
                }
            }
            TaskbarDockSide::Right => {
                if right_avail >= 48 {
                    return Some(place_right(full_w.min(right_avail)));
                }
                if left_avail >= 48 {
                    return Some(place_left(full_w.min(left_avail)));
                }
            }
        }
        None
    } else {
        let top = geom.tray_rect.top + 8;
        let bottom = geom.notify_rect.top.min(geom.tray_rect.bottom) - 8;
        let slots = if let Some(icons) = geom.icon_rect {
            [
                (top, (icons.top - 8).clamp(top, bottom.max(top))),
                ((icons.bottom + 8).clamp(top, bottom.max(top)), bottom),
            ]
        } else {
            [(top, bottom); 2]
        };
        let order = match preferred_side {
            TaskbarDockSide::Left => [0, 1],
            TaskbarDockSide::Right => [1, 0],
        };
        let index = order
            .into_iter()
            .find(|&i| slots[i].1 - slots[i].0 >= full_h)
            .or_else(|| {
                order
                    .into_iter()
                    .filter(|&i| slots[i].1 - slots[i].0 >= 44)
                    .max_by_key(|&i| slots[i].1 - slots[i].0)
            })?;
        let (start, end) = slots[index];
        let w = full_w.min(tray_w - 6);
        if w <= 0 {
            return None;
        }
        let h = full_h.min(end - start);
        let x = geom.tray_rect.left + (tray_w - w) / 2;
        let y = if index == 0 && geom.icon_rect.is_some() {
            start
        } else {
            end - h
        };
        Some(TaskbarDockLayout::Single { rect: (x, y, w, h) })
    }
}

fn union_rect(acc: &mut Option<RECT>, r: RECT) {
    if r.right <= r.left || r.bottom <= r.top {
        return;
    }
    *acc = Some(match *acc {
        Some(cur) => RECT {
            left: cur.left.min(r.left),
            top: cur.top.min(r.top),
            right: cur.right.max(r.right),
            bottom: cur.bottom.max(r.bottom),
        },
        None => r,
    });
}

struct ComGuard(bool);
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Matches a successful CoInitializeEx on the current thread.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn query_taskbar_uia_bounds(
    tray_hwnd: HWND,
    tray_rect: RECT,
    notify_rc: &mut RECT,
    vertical: bool,
) -> Option<RECT> {
    // SAFETY: Initializes COM on this thread if needed; balanced by ComGuard::drop.
    let com_hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let _guard = ComGuard(com_hr.is_ok());

    // SAFETY: Creates the standard Windows CUIAutomation COM object.
    let uia: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.ok()?;
    // SAFETY: tray_hwnd is a valid Shell_TrayWnd window handle.
    let root = unsafe { uia.ElementFromHandle(tray_hwnd) }.ok()?;
    let cond_val = VARIANT::from(UIA_ButtonControlTypeId.0);
    // SAFETY: UIA_ControlTypePropertyId and cond_val specify button control type.
    let cond = unsafe { uia.CreatePropertyCondition(UIA_ControlTypePropertyId, &cond_val) }.ok()?;
    // SAFETY: both conditions are valid COM interfaces, combined for Win10 and Win11 providers.
    let cond = unsafe {
        let item = uia
            .CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &VARIANT::from(UIA_ListItemControlTypeId.0),
            )
            .ok()?;
        uia.CreateOrCondition(&cond, &item)
    }
    .ok()?;
    // SAFETY: Queries interactive descendants of Shell_TrayWnd.
    let arr = unsafe { root.FindAll(TreeScope_Descendants, &cond) }.ok()?;
    // SAFETY: arr is a valid IUIAutomationElementArray.
    let len = unsafe { arr.Length() }.ok()?;

    let mut icons_bounds: Option<RECT> = None;
    for i in 0..len {
        // SAFETY: i < len.
        let Ok(el) = (unsafe { arr.GetElement(i) }) else {
            continue;
        };
        // SAFETY: el is a valid automation element.
        let Ok(rect) = (unsafe { el.CurrentBoundingRectangle() }) else {
            continue;
        };
        let Some(rect) = intersect_rect(rect, tray_rect) else {
            continue;
        };
        // SAFETY: el is a live automation element; offscreen items do not occupy taskbar space.
        if unsafe { el.CurrentIsOffscreen() }.map_or(true, |v| v.as_bool()) {
            continue;
        }
        // SAFETY: el is a valid automation element.
        let cls = unsafe { el.CurrentClassName() }
            .map(|s| s.to_string())
            .unwrap_or_default();
        // SAFETY: el is a valid automation element.
        let aid = unsafe { el.CurrentAutomationId() }
            .map(|s| s.to_string())
            .unwrap_or_default();

        if cls.starts_with("SystemTray.") || aid == "SystemTrayIcon" || aid == "NotifyItemIcon" {
            if vertical {
                notify_rc.top = notify_rc.top.min(rect.top);
            } else {
                notify_rc.left = notify_rc.left.min(rect.left);
            }
            continue;
        }

        // Win10 task buttons lack Win11 class names and Appid automation IDs.
        let before_notify = if vertical {
            rect.bottom <= notify_rc.top
        } else {
            rect.right <= notify_rc.left
        };
        if before_notify {
            union_rect(&mut icons_bounds, rect);
        }
    }
    icons_bounds
}

#[derive(Default)]
struct TaskbarUiaCache {
    tray_hwnd: isize,
    tray_rect: RECT,
    last_query: Option<Instant>,
    in_flight: bool,
    result: Option<(Option<RECT>, RECT)>,
}

static TASKBAR_UIA_CACHE: Mutex<TaskbarUiaCache> = Mutex::new(TaskbarUiaCache {
    tray_hwnd: 0,
    tray_rect: RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    },
    last_query: None,
    in_flight: false,
    result: None,
});

fn cached_taskbar_uia_bounds(
    tray_hwnd: HWND,
    tray_rect: RECT,
    notify_rc: &mut RECT,
) -> Option<RECT> {
    let vertical = tray_rect.bottom - tray_rect.top > tray_rect.right - tray_rect.left;
    let tray_raw = tray_hwnd.0 as isize;
    let now = Instant::now();
    let (cached, should_spawn) = {
        let mut cache = TASKBAR_UIA_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if cache.tray_hwnd != tray_raw || cache.tray_rect != tray_rect {
            cache.tray_hwnd = tray_raw;
            cache.tray_rect = tray_rect;
            cache.last_query = None;
            cache.result = None;
        }
        let stale = cache
            .last_query
            .is_none_or(|t| now.duration_since(t).as_millis() >= 2000);
        let should_spawn = !cache.in_flight && stale;
        if should_spawn {
            cache.in_flight = true;
        }
        (cache.result, should_spawn)
    };
    if should_spawn {
        let notify_seed = *notify_rc;
        let spawned = std::thread::Builder::new()
            .name("velt-taskbar-uia".to_string())
            .spawn(move || {
                let tray = HWND(tray_raw as *mut c_void);
                let mut notify_copy = notify_seed;
                let detected =
                    query_taskbar_uia_bounds(tray, tray_rect, &mut notify_copy, vertical);
                let mut cache = TASKBAR_UIA_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                if cache.tray_hwnd == tray_raw && cache.tray_rect == tray_rect {
                    cache.result = Some((detected, notify_copy));
                    cache.last_query = Some(Instant::now());
                }
                cache.in_flight = false;
            });
        if spawned.is_err() {
            TASKBAR_UIA_CACHE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .in_flight = false;
        }
    }
    if let Some((detected, cached_notify)) = cached {
        if vertical {
            notify_rc.top = notify_rc.top.min(cached_notify.top);
        } else {
            notify_rc.left = notify_rc.left.min(cached_notify.left);
        }
        return detected;
    }
    None
}

pub fn query_taskbar_geometry() -> Option<TaskbarGeometry> {
    // SAFETY: class names are static; borrowed shell handles and writable RECT outputs are used only for queries.
    unsafe {
        let tray = FindWindowW(w!("Shell_TrayWnd"), None).ok()?;
        let mut tray_rc = RECT::default();
        GetWindowRect(tray, &mut tray_rc).ok()?;
        let tray_w = tray_rc.right - tray_rc.left;
        let tray_h = tray_rc.bottom - tray_rc.top;
        if tray_w <= 0 || tray_h <= 0 {
            return None;
        }
        let mut notify_rc = if tray_w >= tray_h {
            RECT {
                left: tray_rc.right - 120,
                top: tray_rc.top,
                right: tray_rc.right,
                bottom: tray_rc.bottom,
            }
        } else {
            RECT {
                left: tray_rc.left,
                top: tray_rc.bottom - 120,
                right: tray_rc.right,
                bottom: tray_rc.bottom,
            }
        };
        if let Ok(notify) = FindWindowExW(Some(tray), None, w!("TrayNotifyWnd"), None) {
            let mut rc = RECT::default();
            if GetWindowRect(notify, &mut rc).is_ok() && rc.right > rc.left {
                notify_rc = rc;
            }
        }
        let detected = cached_taskbar_uia_bounds(tray, tray_rc, &mut notify_rc);
        // Win10's task-list HWND spans free space too; use it only as a conservative fallback.
        let legacy = FindWindowExW(Some(tray), None, w!("ReBarWindow32"), None)
            .ok()
            .and_then(|rebar| FindWindowExW(Some(rebar), None, w!("MSTaskSwWClass"), None).ok());
        let mut task_rect = RECT::default();
        let fallback =
            legacy.and_then(|task| GetWindowRect(task, &mut task_rect).ok().map(|_| task_rect));
        let icon_rect = occupied_taskbar_bounds(tray_rc, detected, fallback)?;
        Some(TaskbarGeometry {
            tray_rect: tray_rc,
            notify_rect: notify_rc,
            icon_rect: Some(icon_rect),
        })
    }
}

fn occupied_taskbar_bounds(
    tray: RECT,
    detected: Option<RECT>,
    legacy_task_list: Option<RECT>,
) -> Option<RECT> {
    let mut occupied = detected.or(legacy_task_list)?;
    if legacy_task_list.is_some() {
        // Start, Search, toolbars and Task View precede the Win10 task list.
        if tray.right - tray.left >= tray.bottom - tray.top {
            occupied.left = tray.left;
        } else {
            occupied.top = tray.top;
        }
    }
    intersect_rect(occupied, tray)
}

fn intersect_rect(a: RECT, b: RECT) -> Option<RECT> {
    let r = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

/// DPI of the primary taskbar's monitor, independent of the pill's previous monitor.
pub fn query_taskbar_dpi() -> u32 {
    // SAFETY: static class name and stack DPI outputs; shell and monitor handles are borrowed.
    unsafe {
        let Ok(tray) = FindWindowW(w!("Shell_TrayWnd"), None) else {
            return 96;
        };
        let mon = MonitorFromWindow(tray, MONITOR_DEFAULTTONEAREST);
        let mut dpi = GetDpiForWindow(tray).max(96);
        let mut y = dpi;
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi, &mut y);
        dpi.max(96)
    }
}

pub fn compute_taskbar_dock_plan(
    full_w: i32,
    full_h: i32,
    split_sizes: Option<((i32, i32), (i32, i32))>,
    preferred_side: TaskbarDockSide,
) -> Option<TaskbarDockLayout> {
    let geom = query_taskbar_geometry()?;
    compute_taskbar_dock_layout(geom, full_w, full_h, split_sizes, preferred_side)
}

pub fn compute_taskbar_dock_rect(
    pill_w: i32,
    pill_h: i32,
    preferred_side: TaskbarDockSide,
) -> Option<(i32, i32, i32, i32)> {
    match compute_taskbar_dock_plan(pill_w, pill_h, None, preferred_side)? {
        TaskbarDockLayout::Single { rect } => Some(rect),
        TaskbarDockLayout::Split { left, right } => match preferred_side {
            TaskbarDockSide::Left => Some(left),
            TaskbarDockSide::Right => Some(right),
        },
    }
}

pub fn sync_pill_exact_rect(hwnd: HWND, x: i32, y: i32, w: i32, h: i32, keep_topmost: bool) {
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
        } else if keep_topmost {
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

pub fn sync_pill_dock_position(
    hwnd: HWND,
    pill_w: i32,
    pill_h: i32,
    dock: bool,
    saved_pos: Option<(i32, i32)>,
) {
    let (x, y, w, h) = if dock {
        compute_taskbar_dock_rect(pill_w, pill_h, TaskbarDockSide::Left).unwrap_or_else(|| {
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

unsafe extern "system" fn pill_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        // SAFETY: Win32 passes a valid CREATESTRUCTW pointer in lparam during WM_CREATE.
        let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        let state_ptr = cs.lpCreateParams as *mut PillState;
        // SAFETY: The constructor owns an Rc; add the window's reference before publishing its pointer.
        unsafe {
            Rc::increment_strong_count(state_ptr);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        }
        return LRESULT(0);
    }

    // SAFETY: GWLP_USERDATA holds the PillState pointer from WM_CREATE until WM_DESTROY.
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PillState;
    if state_ptr.is_null() {
        // SAFETY: state_ptr is null before WM_CREATE / after WM_DESTROY; forward to DefWindowProcW.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: GWLP_USERDATA owns an Rc; keep a callback reference across reentrant destruction.
    let state = unsafe {
        Rc::increment_strong_count(state_ptr);
        Rc::from_raw(state_ptr)
    };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            if wparam.0 != SIZE_MINIMIZED as usize {
                let w = (lparam.0 & 0xFFFF) as u32;
                let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
                if w > 0 && h > 0 {
                    state.pending_size.set(Some((w, h)));
                    state.flush_updates(hwnd);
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
            if state
                .try_with_handler(|handler| handler.on_pill_paint(hwnd))
                .is_none()
            {
                state.deferred_repaint.set(true);
            }
            // SAFETY: ps was initialized by BeginPaint for hwnd above.
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            state.with_handler(hwnd, |_| {});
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
            state.dpi.set(final_dpi);
            state.pending_dpi.set(Some(final_dpi));
            state.flush_updates(hwnd);
            super::invalidate(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let scale = state.dpi.get().max(96) as f32 / 96.0;
            let lx = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            if state
                .try_with_handler(|handler| handler.on_pill_quick_action(lx, ly))
                .unwrap_or(false)
            {
                return LRESULT(0);
            }
            let locked = state
                .handler
                .try_borrow()
                .is_ok_and(|handler| handler.is_pill_locked());
            if !locked {
                let mut cursor = POINT::default();
                let mut rect = RECT::default();
                // SAFETY: hwnd is valid and cursor/rect are stack-allocated Win32 structs.
                unsafe {
                    let _ = GetCursorPos(&mut cursor);
                    let _ = GetWindowRect(hwnd, &mut rect);
                    SetCapture(hwnd);
                }
                state.dragging.set(true);
                state.moved_during_drag.set(false);
                state.drag_start_cursor.set(cursor);
                state.drag_start_win.set(POINT {
                    x: rect.left,
                    y: rect.top,
                });
            }
            LRESULT(0)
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
            let lx = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            state.with_handler(hwnd, |handler| handler.on_pill_hover(hwnd, lx, ly));

            if state.dragging.get() {
                let mut cursor = POINT::default();
                // SAFETY: hwnd is valid and cursor is a stack-allocated POINT.
                unsafe {
                    let _ = GetCursorPos(&mut cursor);
                    let start_cursor = state.drag_start_cursor.get();
                    let start_win = state.drag_start_win.get();
                    let dx = cursor.x - start_cursor.x;
                    let dy = cursor.y - start_cursor.y;
                    if dx.abs() > 2 || dy.abs() > 2 {
                        state.moved_during_drag.set(true);
                    }
                    let nx = start_win.x + dx;
                    let ny = start_win.y + dy;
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
            state.tracking_leave.set(false);
            state.with_handler(hwnd, |handler| handler.on_pill_mouse_leave(hwnd));
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if state.dragging.get() {
                state.dragging.set(false);
                // SAFETY: Releases mouse capture acquired in WM_LBUTTONDOWN.
                unsafe {
                    let _ = ReleaseCapture();
                }
                if state.moved_during_drag.get() {
                    let mut rect = RECT::default();
                    // SAFETY: hwnd is valid and rect is a stack-allocated RECT.
                    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok() {
                        let w = rect.right - rect.left;
                        let h = rect.bottom - rect.top;
                        let snap_edge = state
                            .handler
                            .try_borrow()
                            .map_or(true, |handler| handler.pill_snap_edge());
                        let (sx, sy) =
                            snap_to_monitor_edges(hwnd, rect.left, rect.top, w, h, snap_edge);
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
                        state.with_handler(hwnd, |handler| handler.on_pill_moved(sx, sy));
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            if state.dragging.get() {
                state.dragging.set(false);
                // SAFETY: Releases mouse capture if a drag was active before double-click.
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            state.with_handler(hwnd, |handler| handler.on_pill_double_click());
            LRESULT(0)
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => {
            state.dragging.set(false);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            state.with_handler(hwnd, |handler| handler.on_pill_right_click(hwnd));
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            state.with_handler(hwnd, |handler| handler.on_pill_workarea_changed(hwnd));
            LRESULT(0)
        }
        WM_DESTROY => {
            state.destroyed.set(true);
            // SAFETY: Detach and release only the window's Rc; active callbacks and construction retain theirs.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Rc::from_raw(state_ptr));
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

    #[test]
    fn win10_taskbar_bounds_reserve_leading_controls_and_never_guess_empty_space() {
        let tray = RECT {
            left: -1920,
            top: 1040,
            right: 0,
            bottom: 1080,
        };
        let task_list = RECT {
            left: -1560,
            top: 1040,
            right: -250,
            bottom: 1080,
        };
        let buttons = RECT {
            left: -1560,
            top: 1040,
            right: -840,
            bottom: 1080,
        };
        let occupied = occupied_taskbar_bounds(tray, Some(buttons), Some(task_list)).unwrap();
        assert_eq!(occupied.left, tray.left);
        assert_eq!(occupied.right, buttons.right);
        assert_eq!(
            occupied_taskbar_bounds(tray, None, Some(task_list))
                .unwrap()
                .right,
            task_list.right
        );
        assert!(occupied_taskbar_bounds(tray, None, None).is_none());
        for dpi in [96, 120, 144, 192, 288] {
            let scale = |value: i32| value * dpi / 96;
            let scale_rect = |r: RECT| RECT {
                left: scale(r.left),
                top: scale(r.top),
                right: scale(r.right),
                bottom: scale(r.bottom),
            };
            let geom = TaskbarGeometry {
                tray_rect: scale_rect(tray),
                notify_rect: scale_rect(RECT { left: -220, ..tray }),
                icon_rect: Some(scale_rect(occupied)),
            };
            let Some(TaskbarDockLayout::Single { rect }) = compute_taskbar_dock_layout(
                geom,
                scale(320),
                scale(38),
                None,
                TaskbarDockSide::Left,
            ) else {
                panic!("Win10 free slot must fit");
            };
            assert!(!rects_overlap_i32(rect, geom.icon_rect.unwrap()));
            assert!(!rects_overlap_i32(rect, geom.notify_rect));
            assert!(rect.1 >= geom.tray_rect.top && rect.1 + rect.3 <= geom.tray_rect.bottom);
        }
    }

    #[test]
    fn small_taskbars_and_unknown_icons_never_produce_overlapping_split_pills() {
        let geom = TaskbarGeometry {
            tray_rect: RECT {
                left: 0,
                top: 0,
                right: 400,
                bottom: 24,
            },
            notify_rect: RECT {
                left: 300,
                top: 0,
                right: 400,
                bottom: 24,
            },
            icon_rect: None,
        };
        let Some(TaskbarDockLayout::Single { rect }) = compute_taskbar_dock_layout(
            geom,
            500,
            38,
            Some(((180, 38), (180, 38))),
            TaskbarDockSide::Left,
        ) else {
            panic!("one slot cannot become two overlapping pills");
        };
        assert!(rect.3 <= 16);
        assert!(!rects_overlap_i32(rect, geom.notify_rect));
    }

    struct DpiHandler(Rc<RefCell<Vec<(u32, u32)>>>);
    impl PillHandler for DpiHandler {
        fn on_pill_paint(&mut self, _: HWND) {}
        fn on_pill_dpi_changed(&mut self, _: HWND, dpi: u32) {
            self.0.borrow_mut().push((dpi, 0));
        }
        fn on_pill_size(&mut self, _: HWND, w: u32, h: u32) {
            self.0.borrow_mut().push((w, h));
        }
        fn on_pill_double_click(&mut self) {}
        fn on_pill_moved(&mut self, _: i32, _: i32) {}
        fn on_pill_right_click(&mut self, _: HWND) {}
        fn is_pill_locked(&self) -> bool {
            false
        }
    }

    #[test]
    fn nested_pill_dpi_and_size_updates_are_delivered_after_outer_borrow() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let hwnd = create_pill_window(160, 40, None, 100, DpiHandler(events.clone())).unwrap();
        // SAFETY: the test owns a live pill whose GWLP_USERDATA retains its PillState.
        let state = unsafe { &*(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const PillState) };
        events.borrow_mut().clear();
        state.with_handler(hwnd, |_| {
            for dpi in [144, 192] {
                state.pending_dpi.set(Some(dpi));
                state.pending_size.set(Some((dpi * 2, dpi / 2)));
                state.flush_updates(hwnd);
            }
            assert!(events.borrow().is_empty());
        });
        assert_eq!(&*events.borrow(), &[(192, 0), (384, 96)]);
        assert!(state.pending_dpi.get().is_none());
        assert!(state.pending_size.get().is_none());
        events.borrow_mut().clear();
        let suggested = RECT {
            left: 100,
            top: 100,
            right: 300,
            bottom: 150,
        };
        state.with_handler(hwnd, |_| {
            // SAFETY: the test owns hwnd; suggested remains live throughout synchronous nested dispatch.
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                    hwnd,
                    WM_DPICHANGED,
                    Some(WPARAM(144 | (144 << 16))),
                    Some(LPARAM(std::ptr::from_ref(&suggested) as isize)),
                );
            }
            assert!(events.borrow().is_empty());
        });
        // SAFETY: hwnd remains live until the test explicitly destroys it below.
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        assert_eq!(&*events.borrow(), &[(dpi, 0), (200, 50)]);
        destroy_pill_window(hwnd);
    }

    struct DestroyingHandler {
        dropped: Rc<Cell<bool>>,
        destroy_during_creation: bool,
    }

    impl Drop for DestroyingHandler {
        fn drop(&mut self) {
            self.dropped.set(true);
        }
    }

    impl PillHandler for DestroyingHandler {
        fn on_pill_paint(&mut self, _: HWND) {}
        fn on_pill_dpi_changed(&mut self, hwnd: HWND, _: u32) {
            if self.destroy_during_creation {
                destroy_pill_window(hwnd);
                assert!(!self.dropped.get());
            }
        }
        fn on_pill_double_click(&mut self) {}
        fn on_pill_moved(&mut self, _: i32, _: i32) {}
        fn on_pill_right_click(&mut self, hwnd: HWND) {
            // SAFETY: hwnd is this test's live pill; nested paint must not reborrow the handler.
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::SendMessageW(hwnd, WM_PAINT, None, None);
            }
            destroy_pill_window(hwnd);
            assert!(!self.dropped.get());
        }
        fn is_pill_locked(&self) -> bool {
            false
        }
    }

    #[test]
    fn destruction_waits_for_constructor_and_outer_callback() {
        for during_creation in [true, false] {
            let dropped = Rc::new(Cell::new(false));
            let result = create_pill_window(
                160,
                40,
                None,
                100,
                DestroyingHandler {
                    dropped: dropped.clone(),
                    destroy_during_creation: during_creation,
                },
            );
            if during_creation {
                assert!(result.is_err());
            } else {
                let hwnd = result.expect("create test pill");
                assert!(!dropped.get());
                // SAFETY: This test owns hwnd; the callback synchronously destroys it.
                unsafe {
                    windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                        hwnd,
                        WM_RBUTTONUP,
                        None,
                        None,
                    );
                }
            }
            assert!(dropped.get());
        }
    }

    fn rects_overlap_i32(a: (i32, i32, i32, i32), b: RECT) -> bool {
        let (ax, ay, aw, ah) = a;
        ax < b.right && ax + aw > b.left && ay < b.bottom && ay + ah > b.top
    }

    #[test]
    fn taskbar_dock_defaults_to_left_and_supports_right_preference() {
        let geom = TaskbarGeometry {
            tray_rect: RECT {
                left: 0,
                top: 1032,
                right: 2340,
                bottom: 1080,
            },
            notify_rect: RECT {
                left: 2062,
                top: 1032,
                right: 2340,
                bottom: 1080,
            },
            icon_rect: Some(RECT {
                left: 750,
                top: 1032,
                right: 1591,
                bottom: 1080,
            }),
        };
        match compute_taskbar_dock_layout(
            geom,
            320,
            38,
            Some(((160, 38), (180, 38))),
            TaskbarDockSide::Left,
        )
        .unwrap()
        {
            TaskbarDockLayout::Single { rect } => {
                assert_eq!(rect.0, 8);
                assert!(rect.0 + rect.2 <= 750 - 8);
            }
            TaskbarDockLayout::Split { .. } => panic!("expected single left pill"),
        }
        match compute_taskbar_dock_layout(
            geom,
            320,
            38,
            Some(((160, 38), (180, 38))),
            TaskbarDockSide::Right,
        )
        .unwrap()
        {
            TaskbarDockLayout::Single { rect } => {
                assert!(rect.0 >= 1591 + 8);
                assert_eq!(rect.0 + rect.2, 2062 - 8);
            }
            TaskbarDockLayout::Split { .. } => panic!("expected single right pill"),
        }
    }

    #[test]
    fn taskbar_dock_left_aligned_avoids_icons_and_uses_right_space() {
        let geom = TaskbarGeometry {
            tray_rect: RECT {
                left: 0,
                top: 1032,
                right: 1920,
                bottom: 1080,
            },
            notify_rect: RECT {
                left: 1680,
                top: 1032,
                right: 1920,
                bottom: 1080,
            },
            icon_rect: Some(RECT {
                left: 8,
                top: 1032,
                right: 920,
                bottom: 1080,
            }),
        };
        match compute_taskbar_dock_layout(
            geom,
            320,
            38,
            Some(((160, 38), (180, 38))),
            TaskbarDockSide::Left,
        )
        .unwrap()
        {
            TaskbarDockLayout::Single { rect } => {
                assert!(!rects_overlap_i32(rect, geom.icon_rect.unwrap()));
                assert!(!rects_overlap_i32(rect, geom.notify_rect));
                assert!(rect.0 >= 920 + 8);
                assert_eq!(rect.0 + rect.2, 1680 - 8);
            }
            TaskbarDockLayout::Split { .. } => {
                panic!("expected right fallback on left-aligned bar")
            }
        }
    }

    #[test]
    fn taskbar_dock_auto_splits_and_never_overlaps_many_centered_icons() {
        let geom = TaskbarGeometry {
            tray_rect: RECT {
                left: 0,
                top: 1032,
                right: 1366,
                bottom: 1080,
            },
            notify_rect: RECT {
                left: 1120,
                top: 1032,
                right: 1366,
                bottom: 1080,
            },
            icon_rect: Some(RECT {
                left: 260,
                top: 1032,
                right: 880,
                bottom: 1080,
            }),
        };
        match compute_taskbar_dock_layout(
            geom,
            360,
            38,
            Some(((160, 38), (180, 38))),
            TaskbarDockSide::Left,
        )
        .unwrap()
        {
            TaskbarDockLayout::Split { left, right } => {
                assert!(left.0 >= 8);
                assert!(left.0 + left.2 <= 260 - 8);
                assert!(right.0 >= 880 + 8);
                assert!(right.0 + right.2 <= 1120 - 8);
            }
            TaskbarDockLayout::Single { .. } => panic!("expected split layout"),
        }
        let crushed = TaskbarGeometry {
            tray_rect: RECT {
                left: 0,
                top: 1032,
                right: 1024,
                bottom: 1080,
            },
            notify_rect: RECT {
                left: 880,
                top: 1032,
                right: 1024,
                bottom: 1080,
            },
            icon_rect: Some(RECT {
                left: 30,
                top: 1032,
                right: 850,
                bottom: 1080,
            }),
        };
        assert!(
            compute_taskbar_dock_layout(
                crushed,
                360,
                38,
                Some(((160, 38), (180, 38))),
                TaskbarDockSide::Left,
            )
            .is_none()
        );
    }

    #[test]
    fn taskbar_edge_detects_vertical_vs_horizontal_orientation() {
        assert!(TaskbarEdge::from_appbar_edge(ABE_LEFT).is_vertical());
        assert!(TaskbarEdge::from_appbar_edge(ABE_RIGHT).is_vertical());
        assert!(!TaskbarEdge::from_appbar_edge(ABE_TOP).is_vertical());
        assert!(!TaskbarEdge::from_appbar_edge(ABE_BOTTOM).is_vertical());
    }

    #[test]
    fn vertical_docking_avoids_buttons_on_left_and_right_taskbars() {
        for x in [-68, 1852] {
            let geom = TaskbarGeometry {
                tray_rect: RECT {
                    left: x,
                    top: 0,
                    right: x + 68,
                    bottom: 1080,
                },
                notify_rect: RECT {
                    left: x,
                    top: 900,
                    right: x + 68,
                    bottom: 1080,
                },
                icon_rect: Some(RECT {
                    left: x,
                    top: 50,
                    right: x + 68,
                    bottom: 820,
                }),
            };
            for side in [TaskbarDockSide::Left, TaskbarDockSide::Right] {
                let Some(TaskbarDockLayout::Single { rect }) =
                    compute_taskbar_dock_layout(geom, 54, 180, None, side)
                else {
                    panic!("the lower free slot should fit a shortened pill");
                };
                assert_eq!(rect.3, 64);
                assert!(!rects_overlap_i32(rect, geom.icon_rect.unwrap()));
                assert!(!rects_overlap_i32(rect, geom.notify_rect));
                assert!(rect.0 >= x && rect.0 + rect.2 <= x + 68);
            }
            let blocked = TaskbarGeometry {
                icon_rect: Some(RECT {
                    top: 0,
                    bottom: 890,
                    ..geom.tray_rect
                }),
                ..geom
            };
            assert!(
                compute_taskbar_dock_layout(blocked, 54, 180, None, TaskbarDockSide::Right)
                    .is_none()
            );
        }
    }

    #[test]
    fn vertical_taskbar_dock_places_compact_pill_above_notify_area() {
        let left_bar = TaskbarGeometry {
            tray_rect: RECT {
                left: 0,
                top: 0,
                right: 68,
                bottom: 1080,
            },
            notify_rect: RECT {
                left: 0,
                top: 900,
                right: 68,
                bottom: 1080,
            },
            icon_rect: None,
        };
        match compute_taskbar_dock_layout(left_bar, 54, 132, None, TaskbarDockSide::Left).unwrap() {
            TaskbarDockLayout::Single { rect: (x, y, w, h) } => {
                assert!(x >= 0 && x + w <= 68);
                assert_eq!(w, 54);
                assert_eq!(h, 132);
                assert!(y + h <= 900 - 8);
            }
            TaskbarDockLayout::Split { .. } => panic!("expected single vertical pill"),
        }
    }
}
