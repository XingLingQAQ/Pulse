//! Win32 floating pill window management, monitor edge snapping, and taskbar docking.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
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
const TASKBAR_GAP: i32 = 8;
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
        let d = if radius_px <= 0 {
            0
        } else {
            (radius_px * 2).min(h.max(2))
        };
        let key = (hwnd.0 as isize, w, h, d);
        let unchanged = PILL_REGION_CACHE.with(|cache| cache.borrow().contains(&key));
        if unchanged {
            return;
        }
        let applied = if d == 0 {
            SetWindowRgn(hwnd, None, true) != 0
        } else {
            let rgn: HRGN = CreateRoundRectRgn(0, 0, w + 1, h + 1, d, d);
            if rgn.is_invalid() {
                false
            } else if SetWindowRgn(hwnd, Some(rgn), true) == 0 {
                let _ = DeleteObject(rgn.into());
                false
            } else {
                true
            }
        };
        if applied {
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
    Center,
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

#[derive(Debug, Clone, PartialEq)]
pub struct TaskbarGeometry {
    pub tray_rect: RECT,
    pub notify_rect: RECT,
    /// Sorted, disjoint occupied ranges along the taskbar's long axis.
    pub occupied_intervals: Arc<[Range<i32>]>,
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
    geom: &TaskbarGeometry,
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
    let vertical = tray_h > tray_w;
    let full_len = if vertical { full_h } else { full_w };
    let min_len = if vertical { 44 } else { 48 };
    let slots = taskbar_free_slots(geom);
    let place = |slot: Range<i32>, w: i32, h: i32, side: TaskbarDockSide| {
        if vertical {
            let w = w.min(tray_w - 6);
            let h = h.min(slot.end - slot.start);
            let x = geom.tray_rect.left + (tray_w - w) / 2;
            (x, align_in_slot(&slot, h, side), w, h)
        } else {
            let w = w.min(slot.end - slot.start);
            let h = h.min(tray_h - 8);
            let y = geom.tray_rect.top + (tray_h - h) / 2;
            (align_in_slot(&slot, w, side), y, w, h)
        }
    };

    // Choose the side before sizing; a wider gap must not pull the pill across task buttons.
    let slot = select_taskbar_slot(slots.clone(), full_len.min(min_len), preferred_side)?;
    if select_taskbar_slot(slots.clone(), full_len, preferred_side).is_some() {
        return Some(TaskbarDockLayout::Single {
            rect: place(slot, full_w, full_h, preferred_side),
        });
    }

    if let Some(((lw, lh), (rw, rh))) = split_sizes
        && lw > 0
        && lh > 0
        && rw > 0
        && rh > 0
    {
        let mut candidates = slots
            .clone()
            .filter(|slot| slot.end - slot.start >= min_len);
        if let (Some(left), Some(right)) = (candidates.next(), candidates.next_back()) {
            return Some(TaskbarDockLayout::Split {
                left: place(left, lw, lh, TaskbarDockSide::Left),
                right: place(right, rw, rh, TaskbarDockSide::Right),
            });
        }
    }

    Some(TaskbarDockLayout::Single {
        rect: place(slot, full_w, full_h, preferred_side),
    })
}

fn taskbar_axis(rect: RECT, vertical: bool) -> Range<i32> {
    if vertical {
        rect.top..rect.bottom
    } else {
        rect.left..rect.right
    }
}

fn taskbar_free_slots(
    geom: &TaskbarGeometry,
) -> impl DoubleEndedIterator<Item = Range<i32>> + Clone + '_ {
    let vertical =
        geom.tray_rect.bottom - geom.tray_rect.top > geom.tray_rect.right - geom.tray_rect.left;
    let tray = taskbar_axis(geom.tray_rect, vertical);
    let notify = taskbar_axis(geom.notify_rect, vertical);
    let start = tray.start + TASKBAR_GAP;
    let end = notify.start.min(tray.end) - TASKBAR_GAP;
    (0..=geom.occupied_intervals.len()).filter_map(move |i| {
        let slot_start = i
            .checked_sub(1)
            .and_then(|prev| geom.occupied_intervals.get(prev))
            .map_or(start, |occupied| {
                occupied.end.saturating_add(TASKBAR_GAP).max(start)
            });
        let slot_end = geom.occupied_intervals.get(i).map_or(end, |occupied| {
            occupied.start.saturating_sub(TASKBAR_GAP).min(end)
        });
        (slot_start < slot_end).then_some(slot_start..slot_end)
    })
}

fn select_taskbar_slot(
    mut slots: impl DoubleEndedIterator<Item = Range<i32>>,
    required: i32,
    side: TaskbarDockSide,
) -> Option<Range<i32>> {
    let fits = |slot: &Range<i32>| slot.end - slot.start >= required;
    match side {
        TaskbarDockSide::Left => slots.find(fits),
        TaskbarDockSide::Center => slots.filter(fits).max_by_key(|s| s.end - s.start),
        TaskbarDockSide::Right => slots.rfind(fits),
    }
}

fn align_in_slot(slot: &Range<i32>, width: i32, side: TaskbarDockSide) -> i32 {
    match side {
        TaskbarDockSide::Left => slot.start,
        TaskbarDockSide::Center => slot.start + ((slot.end - slot.start - width) / 2).max(0),
        TaskbarDockSide::Right => slot.end - width,
    }
}

fn merge_taskbar_intervals(intervals: &mut Vec<Range<i32>>) {
    intervals.sort_unstable_by_key(|r| r.start);
    let mut count = 0;
    for i in 0..intervals.len() {
        if count > 0 && intervals[i].start < intervals[count - 1].end.saturating_add(TASKBAR_GAP) {
            intervals[count - 1].end = intervals[count - 1].end.max(intervals[i].end);
        } else {
            intervals[count] = intervals[i].clone();
            count += 1;
        }
    }
    intervals.truncate(count);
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

fn query_taskbar_uia_intervals(
    tray_hwnd: HWND,
    tray_rect: RECT,
    notify_rc: &mut RECT,
) -> Option<Vec<Range<i32>>> {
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

    let mut controls = Vec::new();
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

        let is_notify = cls.starts_with("SystemTray.")
            || aid == "SystemTrayIcon"
            || aid == "NotifyItemIcon"
            || aid == "SystemTrayChevronButton"
            || aid == "SystemTray.ShowHiddenIconsButton";
        // Win10 task buttons lack Win11 class names and Appid automation IDs.
        controls.push((rect, is_notify));
    }
    taskbar_control_intervals(tray_rect, notify_rc, &controls)
}

fn taskbar_control_intervals(
    tray: RECT,
    notify: &mut RECT,
    controls: &[(RECT, bool)],
) -> Option<Vec<Range<i32>>> {
    let vertical = tray.bottom - tray.top > tray.right - tray.left;
    let clipped: Vec<(Range<i32>, bool)> = controls
        .iter()
        .filter_map(|&(rect, is_notify)| {
            let rect = intersect_rect(rect, tray)?;
            let range = taskbar_axis(rect, vertical);
            (range.start < range.end).then_some((range, is_notify))
        })
        .collect();

    // Exclude wide XAML host containers that strictly wrap multiple leaf controls.
    let leaf_controls: Vec<(Range<i32>, bool)> = clipped
        .iter()
        .enumerate()
        .filter(|&(idx, (outer, _))| {
            let enclosed = clipped
                .iter()
                .enumerate()
                .filter(|&(j, (inner, _))| {
                    j != idx
                        && outer.start <= inner.start
                        && outer.end >= inner.end
                        && (outer.end - outer.start) > (inner.end - inner.start)
                })
                .count();
            enclosed < 2
        })
        .map(|(_, item)| item.clone())
        .collect();

    // When UIA reports visible notification controls, trust their actual leading edge
    // instead of letting a stale/over-wide Win32 TrayNotifyWnd seed swallow free space.
    let measured_notify_start = leaf_controls
        .iter()
        .filter(|(_, is_notify)| *is_notify)
        .map(|(range, _)| range.start)
        .min();
    if let Some(start) = measured_notify_start {
        if vertical {
            notify.top = start;
        } else {
            notify.left = start;
        }
    }

    let boundary = taskbar_axis(*notify, vertical).start;
    let mut intervals: Vec<_> = leaf_controls
        .into_iter()
        .filter(|(_, is_notify)| !*is_notify)
        .filter_map(|(mut interval, _)| {
            interval.end = interval.end.min(boundary);
            (interval.start < interval.end).then_some(interval)
        })
        .collect();
    merge_taskbar_intervals(&mut intervals);
    (!intervals.is_empty()).then_some(intervals)
}

#[derive(Default)]
struct TaskbarUiaCache {
    tray_hwnd: isize,
    tray_rect: RECT,
    notify_seed: RECT,
    legacy_task_list: Option<RECT>,
    last_query: Option<Instant>,
    in_flight: bool,
    result: Option<(Arc<[Range<i32>]>, RECT)>,
}

static TASKBAR_UIA_CACHE: Mutex<TaskbarUiaCache> = Mutex::new(TaskbarUiaCache {
    tray_hwnd: 0,
    tray_rect: RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    },
    notify_seed: RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    },
    legacy_task_list: None,
    last_query: None,
    in_flight: false,
    result: None,
});

fn cached_taskbar_uia_intervals(
    tray_hwnd: HWND,
    tray_rect: RECT,
    notify_rc: &mut RECT,
    legacy_task_list: Option<RECT>,
) -> Option<Arc<[Range<i32>]>> {
    let tray_raw = tray_hwnd.0 as isize;
    let notify_seed = *notify_rc;
    let now = Instant::now();
    let (cached, should_spawn) = {
        let mut cache = TASKBAR_UIA_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if cache.tray_hwnd != tray_raw
            || cache.tray_rect != tray_rect
            || cache.notify_seed != notify_seed
            || cache.legacy_task_list != legacy_task_list
        {
            cache.tray_hwnd = tray_raw;
            cache.tray_rect = tray_rect;
            cache.notify_seed = notify_seed;
            cache.legacy_task_list = legacy_task_list;
            cache.last_query = None;
            cache.result = occupied_taskbar_intervals(tray_rect, None, legacy_task_list)
                .map(|occupied| (occupied, notify_seed));
        }
        let stale = cache
            .last_query
            .is_none_or(|t| now.duration_since(t).as_millis() >= 2000);
        let should_spawn = !cache.in_flight && stale;
        if should_spawn {
            cache.in_flight = true;
        }
        (cache.result.clone(), should_spawn)
    };
    if should_spawn {
        let spawned = std::thread::Builder::new()
            .name("velt-taskbar-uia".to_string())
            .spawn(Box::new(move || {
                let tray = HWND(tray_raw as *mut c_void);
                let mut notify_copy = notify_seed;
                let detected = query_taskbar_uia_intervals(tray, tray_rect, &mut notify_copy);
                let occupied = occupied_taskbar_intervals(tray_rect, detected, legacy_task_list);
                let mut cache = TASKBAR_UIA_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                if cache.tray_hwnd == tray_raw
                    && cache.tray_rect == tray_rect
                    && cache.notify_seed == notify_seed
                    && cache.legacy_task_list == legacy_task_list
                {
                    cache.result = occupied.map(|intervals| (intervals, notify_copy));
                    cache.last_query = Some(Instant::now());
                }
                cache.in_flight = false;
            }) as Box<dyn FnOnce() + Send>);
        if spawned.is_err() {
            TASKBAR_UIA_CACHE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .in_flight = false;
        }
    }
    if let Some((occupied, cached_notify)) = cached {
        *notify_rc = cached_notify;
        return Some(occupied);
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
        // Win11 renders its centered XAML taskbar inside DesktopWindowContentBridge while
        // keeping a hidden legacy ReBarWindow32/MSTaskSwWClass child. Treat MSTaskSwWClass
        // as a Win10 task list only when no XAML bridge exists and the child is visible.
        let has_win11_xaml = FindWindowExW(
            Some(tray),
            None,
            w!("Windows.UI.Composition.DesktopWindowContentBridge"),
            None,
        )
        .is_ok();
        let legacy = if has_win11_xaml {
            None
        } else {
            FindWindowExW(Some(tray), None, w!("ReBarWindow32"), None)
                .ok()
                .and_then(|rebar| FindWindowExW(Some(rebar), None, w!("MSTaskSwWClass"), None).ok())
                .filter(|&task| IsWindowVisible(task).as_bool())
        };
        let mut task_rect = RECT::default();
        let fallback =
            legacy.and_then(|task| GetWindowRect(task, &mut task_rect).ok().map(|_| task_rect));
        let occupied_intervals =
            cached_taskbar_uia_intervals(tray, tray_rc, &mut notify_rc, fallback)?;
        Some(TaskbarGeometry {
            tray_rect: tray_rc,
            notify_rect: notify_rc,
            occupied_intervals,
        })
    }
}

fn occupied_taskbar_intervals(
    tray: RECT,
    detected: Option<Vec<Range<i32>>>,
    legacy_task_list: Option<RECT>,
) -> Option<Arc<[Range<i32>]>> {
    let vertical = tray.bottom - tray.top > tray.right - tray.left;
    let mut occupied = detected.filter(|ranges| !ranges.is_empty()).or_else(|| {
        let rect = intersect_rect(legacy_task_list?, tray)?;
        Some(vec![taskbar_axis(rect, vertical)])
    })?;
    if legacy_task_list.is_some() {
        // Start, Search, toolbars and Task View precede the Win10 task list.
        let end = occupied.iter().map(|r| r.end).max()?;
        occupied.clear();
        occupied.push(taskbar_axis(tray, vertical).start..end);
    }
    Some(occupied.into())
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
    compute_taskbar_dock_layout(&geom, full_w, full_h, split_sizes, preferred_side)
}

pub fn compute_taskbar_dock_rect(
    pill_w: i32,
    pill_h: i32,
    preferred_side: TaskbarDockSide,
) -> Option<(i32, i32, i32, i32)> {
    match compute_taskbar_dock_plan(pill_w, pill_h, None, preferred_side)? {
        TaskbarDockLayout::Single { rect } => Some(rect),
        TaskbarDockLayout::Split { left, right } => match preferred_side {
            TaskbarDockSide::Left | TaskbarDockSide::Center => Some(left),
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

/// Restores a floating pill within its monitor's work area; never used for taskbar docking.
pub fn sync_floating_pill_position(
    hwnd: HWND,
    pill_w: i32,
    pill_h: i32,
    saved_pos: Option<(i32, i32)>,
) {
    let (x, y) = match saved_pos {
        Some((px, py)) => clamp_pos_to_nearest_monitor(px, py, pill_w, pill_h),
        None => default_pill_pos(pill_w, pill_h),
    };
    sync_pill_exact_rect(hwnd, x, y, pill_w, pill_h, false);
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

    fn horizontal_geometry(
        width: i32,
        notify_start: i32,
        occupied: &[Range<i32>],
    ) -> TaskbarGeometry {
        let tray_rect = RECT {
            left: 0,
            top: 1032,
            right: width,
            bottom: 1080,
        };
        TaskbarGeometry {
            tray_rect,
            notify_rect: RECT {
                left: notify_start,
                ..tray_rect
            },
            occupied_intervals: occupied.into(),
        }
    }

    fn assert_dock_clear(geom: &TaskbarGeometry, layout: TaskbarDockLayout) {
        let vertical =
            geom.tray_rect.bottom - geom.tray_rect.top > geom.tray_rect.right - geom.tray_rect.left;
        let check = |rect: (i32, i32, i32, i32)| {
            assert!(rect.2 > 0 && rect.3 > 0);
            assert!(rect.0 >= geom.tray_rect.left && rect.0 + rect.2 <= geom.tray_rect.right);
            assert!(rect.1 >= geom.tray_rect.top && rect.1 + rect.3 <= geom.tray_rect.bottom);
            assert!(!rects_overlap_i32(rect, geom.notify_rect));
            for interval in geom.occupied_intervals.iter() {
                let occupied = if vertical {
                    RECT {
                        top: interval.start,
                        bottom: interval.end,
                        ..geom.tray_rect
                    }
                } else {
                    RECT {
                        left: interval.start,
                        right: interval.end,
                        ..geom.tray_rect
                    }
                };
                assert!(!rects_overlap_i32(rect, occupied));
            }
        };
        match layout {
            TaskbarDockLayout::Single { rect } => check(rect),
            TaskbarDockLayout::Split { left, right } => {
                check(left);
                check(right);
                assert!(!rects_overlap_i32(
                    left,
                    RECT {
                        left: right.0,
                        top: right.1,
                        right: right.0 + right.2,
                        bottom: right.1 + right.3,
                    }
                ));
            }
        }
    }

    #[test]
    fn win10_uia_success_and_failure_reserve_leading_controls_at_multiple_dpis() {
        for dpi in [96, 120, 144, 192, 288] {
            let scale = |v: i32| v * dpi / 96;
            let tray = RECT {
                left: scale(-1920),
                top: scale(1040),
                right: 0,
                bottom: scale(1080),
            };
            let task_list = RECT {
                left: scale(-1560),
                right: scale(-250),
                ..tray
            };
            let controls = [
                (
                    RECT {
                        left: scale(-1150),
                        right: scale(-840),
                        ..tray
                    },
                    false,
                ),
                (
                    RECT {
                        left: scale(-1560),
                        right: scale(-1300),
                        ..tray
                    },
                    false,
                ),
            ];
            let mut notify = RECT {
                left: scale(-220),
                ..tray
            };
            let detected = taskbar_control_intervals(tray, &mut notify, &controls);
            assert_eq!(detected.as_ref().unwrap().len(), 2);
            let occupied = occupied_taskbar_intervals(tray, detected, Some(task_list)).unwrap();
            assert_eq!(
                &*occupied,
                std::slice::from_ref(&(scale(-1920)..scale(-840)))
            );
            let geom = TaskbarGeometry {
                tray_rect: tray,
                notify_rect: notify,
                occupied_intervals: occupied,
            };
            for side in [TaskbarDockSide::Left, TaskbarDockSide::Right] {
                let plan =
                    compute_taskbar_dock_layout(&geom, scale(320), scale(38), None, side).unwrap();
                assert_dock_clear(&geom, plan);
                let TaskbarDockLayout::Single { rect } = plan else {
                    panic!("expected single")
                };
                let expected_x = match side {
                    TaskbarDockSide::Left => scale(-840) + TASKBAR_GAP,
                    TaskbarDockSide::Right => notify.left - TASKBAR_GAP - scale(320),
                    TaskbarDockSide::Center => unreachable!(),
                };
                assert_eq!(rect.0, expected_x);
            }
            for detected in [None, Some(Vec::new())] {
                let fallback = occupied_taskbar_intervals(tray, detected, Some(task_list)).unwrap();
                assert_eq!(
                    &*fallback,
                    std::slice::from_ref(&(tray.left..task_list.right))
                );
                let blocked = TaskbarGeometry {
                    occupied_intervals: fallback,
                    ..geom.clone()
                };
                let plan = compute_taskbar_dock_layout(
                    &blocked,
                    scale(320),
                    scale(38),
                    None,
                    TaskbarDockSide::Left,
                );
                if scale(30) - 2 * TASKBAR_GAP < 48 {
                    assert!(plan.is_none());
                } else {
                    let plan = plan.unwrap();
                    assert_dock_clear(&blocked, plan);
                    let TaskbarDockLayout::Single { rect } = plan else {
                        panic!("expected single")
                    };
                    assert_eq!(rect.0, task_list.right + TASKBAR_GAP);
                    assert_eq!(rect.2, scale(30) - 2 * TASKBAR_GAP);
                }
            }
            assert!(occupied_taskbar_intervals(tray, None, None).is_none());
        }
    }

    #[test]
    fn uia_notification_boundary_is_order_independent_and_controls_are_clipped() {
        let tray = RECT {
            left: 0,
            top: 1000,
            right: 1920,
            bottom: 1080,
        };
        let controls = [
            (
                RECT {
                    left: 1700,
                    right: 1750,
                    ..tray
                },
                false,
            ),
            (
                RECT {
                    left: -20,
                    right: 100,
                    top: 990,
                    bottom: 1100,
                },
                false,
            ),
            (
                RECT {
                    left: 750,
                    right: 800,
                    ..tray
                },
                false,
            ),
            (
                RECT {
                    left: 800,
                    right: 850,
                    ..tray
                },
                false,
            ),
            (
                RECT {
                    left: 1650,
                    right: 1920,
                    ..tray
                },
                true,
            ),
            (
                RECT {
                    top: 800,
                    bottom: 900,
                    ..tray
                },
                false,
            ),
            (
                RECT {
                    left: 2000,
                    right: 2100,
                    ..tray
                },
                false,
            ),
        ];
        let mut notify = RECT { left: 1800, ..tray };
        let intervals = taskbar_control_intervals(tray, &mut notify, &controls).unwrap();
        assert_eq!(notify.left, 1650);
        assert_eq!(intervals, vec![0..100, 750..850]);
        let mut reversed = controls;
        reversed.reverse();
        let mut reversed_notify = RECT { left: 1800, ..tray };
        assert_eq!(
            taskbar_control_intervals(tray, &mut reversed_notify, &reversed).unwrap(),
            intervals,
        );
        assert_eq!(reversed_notify, notify);
    }

    #[test]
    fn occupied_intervals_merge_only_overlaps_and_gaps_smaller_than_safety_gap() {
        let mut intervals = vec![500..550, 200..240, 10..50, 45..80, 247..300, 308..400];
        merge_taskbar_intervals(&mut intervals);
        assert_eq!(intervals, vec![10..80, 200..300, 308..400, 500..550]);
    }

    #[test]
    fn small_taskbars_and_one_slot_never_produce_overlapping_split_pills() {
        let mut geom = horizontal_geometry(400, 300, &[]);
        geom.tray_rect.top = 1056;
        geom.notify_rect.top = 1056;
        for side in [TaskbarDockSide::Left, TaskbarDockSide::Right] {
            let plan =
                compute_taskbar_dock_layout(&geom, 500, 38, Some(((180, 38), (180, 38))), side)
                    .unwrap();
            let TaskbarDockLayout::Single { rect } = plan else {
                panic!("one slot cannot become two overlapping pills");
            };
            assert_eq!(rect, (8, 1060, 284, 16));
            assert_dock_clear(&geom, plan);
        }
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
    fn win11_centered_icons_select_opposite_slots_at_multiple_dpis() {
        for dpi in [96, 120, 144, 192, 288] {
            for origin in [0, -2340] {
                let scale = |v: i32| v * dpi / 96;
                let x = |v: i32| scale(v + origin);
                let tray = RECT {
                    left: x(0),
                    top: scale(1032),
                    right: x(2340),
                    bottom: scale(1080),
                };
                let mut notify = RECT {
                    left: x(2062),
                    ..tray
                };
                let controls = [
                    (
                        RECT {
                            left: x(750),
                            right: x(1591),
                            ..tray
                        },
                        false,
                    ),
                    (
                        RECT {
                            right: x(160),
                            ..tray
                        },
                        false,
                    ),
                ];
                let detected = taskbar_control_intervals(tray, &mut notify, &controls);
                let geom = TaskbarGeometry {
                    tray_rect: tray,
                    notify_rect: notify,
                    occupied_intervals: occupied_taskbar_intervals(tray, detected, None).unwrap(),
                };
                assert_eq!(geom.occupied_intervals.len(), 2);
                for side in [TaskbarDockSide::Left, TaskbarDockSide::Right] {
                    let plan = compute_taskbar_dock_layout(
                        &geom,
                        scale(320),
                        scale(38),
                        Some(((scale(160), scale(38)), (scale(180), scale(38)))),
                        side,
                    )
                    .unwrap();
                    let TaskbarDockLayout::Single { rect } = plan else {
                        panic!("expected single")
                    };
                    assert_eq!(
                        rect.0,
                        match side {
                            TaskbarDockSide::Left => x(160) + TASKBAR_GAP,
                            TaskbarDockSide::Right => x(2062) - TASKBAR_GAP - scale(320),
                            TaskbarDockSide::Center => unreachable!(),
                        }
                    );
                    assert_dock_clear(&geom, plan);
                }
            }
        }
    }

    #[test]
    fn centered_taskbar_keeps_the_selected_side_when_only_the_other_side_fits_full_width() {
        for dpi in [96, 120, 144, 192, 288] {
            let scale = |v: i32| v * dpi / 96;
            for origin in [0, -1920] {
                let x = |v| scale(v + origin);
                for (icons_left, icons_right) in [(750, 1700), (300, 1200)] {
                    let geom = TaskbarGeometry {
                        tray_rect: RECT {
                            left: x(0),
                            right: x(1920),
                            top: 0,
                            bottom: scale(48),
                        },
                        notify_rect: RECT {
                            left: x(1850),
                            right: x(1920),
                            top: 0,
                            bottom: scale(48),
                        },
                        occupied_intervals: Arc::from([
                            x(0)..x(160),
                            x(icons_left)..x(icons_right),
                        ]),
                    };
                    for split in [
                        None,
                        Some(((scale(160), scale(38)), (scale(180), scale(38)))),
                    ] {
                        for side in [TaskbarDockSide::Left, TaskbarDockSide::Right] {
                            let plan = compute_taskbar_dock_layout(
                                &geom,
                                scale(320),
                                scale(38),
                                split,
                                side,
                            )
                            .unwrap();
                            let TaskbarDockLayout::Single {
                                rect: (px, _, width, _),
                            } = plan
                            else {
                                panic!(
                                    "a usable preferred slot must not move across the task buttons"
                                );
                            };
                            match side {
                                TaskbarDockSide::Left => {
                                    assert_eq!(px, x(160) + TASKBAR_GAP);
                                    assert!(px + width <= x(icons_left) - TASKBAR_GAP);
                                }
                                TaskbarDockSide::Right => {
                                    assert!(px >= x(icons_right) + TASKBAR_GAP);
                                    assert_eq!(px + width, x(1850) - TASKBAR_GAP);
                                }
                                TaskbarDockSide::Center => unreachable!(),
                            }
                            assert_dock_clear(&geom, plan);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn win11_left_aligned_icons_respect_slot_alignment_for_both_preferences() {
        let geom = horizontal_geometry(1920, 1680, std::slice::from_ref(&(8..920)));
        for (side, expected_x) in [(TaskbarDockSide::Left, 928), (TaskbarDockSide::Right, 1352)] {
            let plan =
                compute_taskbar_dock_layout(&geom, 320, 38, Some(((160, 38), (180, 38))), side)
                    .unwrap();
            assert_eq!(
                plan,
                TaskbarDockLayout::Single {
                    rect: (expected_x, 1037, 320, 38)
                }
            );
            assert_dock_clear(&geom, plan);
        }
    }

    #[test]
    fn preferred_outer_slots_take_priority_over_a_wider_middle_slot() {
        let geom = horizontal_geometry(2000, 1900, &[0..160, 250..500, 900..1700]);
        for (side, expected_x, expected_w) in [
            (TaskbarDockSide::Left, 168, 74),
            (TaskbarDockSide::Right, 1708, 184),
        ] {
            let plan =
                compute_taskbar_dock_layout(&geom, 320, 38, Some(((160, 38), (180, 38))), side)
                    .unwrap();
            assert_eq!(
                plan,
                TaskbarDockLayout::Single {
                    rect: (expected_x, 1037, expected_w, 38)
                }
            );
            assert_dock_clear(&geom, plan);
        }
        let exact = horizontal_geometry(1000, 900, std::slice::from_ref(&(0..564)));
        let plan =
            compute_taskbar_dock_layout(&exact, 320, 38, None, TaskbarDockSide::Left).unwrap();
        assert_eq!(
            plan,
            TaskbarDockLayout::Single {
                rect: (572, 1037, 320, 38)
            }
        );
        assert_dock_clear(&exact, plan);
    }

    #[test]
    fn taskbar_dock_splits_into_distinct_slots_before_narrowing() {
        let geom = horizontal_geometry(1366, 1250, &[0..80, 260..700, 880..1000]);
        for side in [TaskbarDockSide::Left, TaskbarDockSide::Right] {
            let plan =
                compute_taskbar_dock_layout(&geom, 360, 38, Some(((160, 38), (180, 38))), side)
                    .unwrap();
            assert_eq!(
                plan,
                TaskbarDockLayout::Split {
                    left: (88, 1037, 160, 38),
                    right: (1062, 1037, 180, 38),
                }
            );
            assert_dock_clear(&geom, plan);

            let single = compute_taskbar_dock_layout(&geom, 360, 38, None, side).unwrap();
            assert_eq!(
                single,
                TaskbarDockLayout::Single {
                    rect: match side {
                        TaskbarDockSide::Left => (88, 1037, 164, 38),
                        TaskbarDockSide::Right => (1008, 1037, 234, 38),
                        TaskbarDockSide::Center => unreachable!(),
                    }
                }
            );
            assert_dock_clear(&geom, single);
        }
        let crushed = horizontal_geometry(1024, 880, &[0..30, 30..850]);
        for side in [TaskbarDockSide::Left, TaskbarDockSide::Right] {
            assert!(
                compute_taskbar_dock_layout(&crushed, 360, 38, Some(((160, 38), (180, 38))), side,)
                    .is_none()
            );
        }
    }

    #[test]
    fn taskbar_edge_detects_vertical_vs_horizontal_orientation() {
        assert!(TaskbarEdge::from_appbar_edge(ABE_LEFT).is_vertical());
        assert!(TaskbarEdge::from_appbar_edge(ABE_RIGHT).is_vertical());
        assert!(!TaskbarEdge::from_appbar_edge(ABE_TOP).is_vertical());
        assert!(!TaskbarEdge::from_appbar_edge(ABE_BOTTOM).is_vertical());
    }

    #[test]
    fn vertical_win10_docking_preserves_leading_controls_and_legacy_fallback() {
        for dpi in [96, 120, 144, 192, 288] {
            let scale = |v: i32| v * dpi / 96;
            for x in [-68, 1852] {
                let tray = RECT {
                    left: scale(x),
                    top: 0,
                    right: scale(x + 68),
                    bottom: scale(1080),
                };
                let task_list = RECT {
                    top: scale(150),
                    bottom: scale(890),
                    ..tray
                };
                let mut notify = RECT {
                    top: scale(900),
                    ..tray
                };
                let controls = [
                    (
                        RECT {
                            top: scale(200),
                            bottom: scale(820),
                            ..tray
                        },
                        false,
                    ),
                    (
                        RECT {
                            top: scale(150),
                            bottom: scale(180),
                            ..tray
                        },
                        false,
                    ),
                ];
                let detected = taskbar_control_intervals(tray, &mut notify, &controls);
                let occupied = occupied_taskbar_intervals(tray, detected, Some(task_list)).unwrap();
                assert_eq!(&*occupied, std::slice::from_ref(&(0..scale(820))));
                let geom = TaskbarGeometry {
                    tray_rect: tray,
                    notify_rect: notify,
                    occupied_intervals: occupied,
                };
                for side in [TaskbarDockSide::Left, TaskbarDockSide::Right] {
                    let plan =
                        compute_taskbar_dock_layout(&geom, scale(54), scale(180), None, side)
                            .unwrap();
                    let TaskbarDockLayout::Single { rect } = plan else {
                        panic!("expected single")
                    };
                    assert_eq!(rect.1, scale(820) + TASKBAR_GAP);
                    assert_eq!(rect.3, scale(80) - 2 * TASKBAR_GAP);
                    assert_dock_clear(&geom, plan);
                }
                let blocked = TaskbarGeometry {
                    occupied_intervals: occupied_taskbar_intervals(tray, None, Some(task_list))
                        .unwrap(),
                    ..geom
                };
                assert!(
                    compute_taskbar_dock_layout(
                        &blocked,
                        scale(54),
                        scale(180),
                        None,
                        TaskbarDockSide::Right,
                    )
                    .is_none()
                );
            }
        }
    }

    #[test]
    fn vertical_slots_use_the_y_axis_and_align_to_the_selected_end() {
        let tray = RECT {
            left: -68,
            top: -1080,
            right: 0,
            bottom: 0,
        };
        let geom = TaskbarGeometry {
            tray_rect: tray,
            notify_rect: RECT { top: -180, ..tray },
            occupied_intervals: Arc::from([-1080..-1000, -700..-400]),
        };
        for (side, expected_y) in [
            (TaskbarDockSide::Left, -992),
            (TaskbarDockSide::Right, -320),
        ] {
            let plan = compute_taskbar_dock_layout(&geom, 54, 132, None, side).unwrap();
            assert_eq!(
                plan,
                TaskbarDockLayout::Single {
                    rect: (-61, expected_y, 54, 132)
                }
            );
            assert_dock_clear(&geom, plan);
        }
    }

    #[test]
    fn win11_centered_taskbar_left_and_right_ignore_wide_seed_and_host_containers() {
        let tray = RECT {
            left: 0,
            top: 1032,
            right: 1920,
            bottom: 1080,
        };
        // Stale/over-wide Win32 TrayNotifyWnd seed that starts far to the left of the real tray icons.
        let mut notify = RECT { left: 1250, ..tray };
        let controls = [
            // Wide XAML taskbar host wrapping Start + Search + App icons (must be excluded).
            (
                RECT {
                    left: 0,
                    right: 1200,
                    ..tray
                },
                false,
            ),
            // Actual centered Start, Search, and App icons (600..1100).
            (
                RECT {
                    left: 600,
                    right: 648,
                    ..tray
                },
                false,
            ),
            (
                RECT {
                    left: 652,
                    right: 840,
                    ..tray
                },
                false,
            ),
            (
                RECT {
                    left: 844,
                    right: 1100,
                    ..tray
                },
                false,
            ),
            // Wide XAML notification host container spanning empty space (must be excluded).
            (
                RECT {
                    left: 1250,
                    right: 1920,
                    ..tray
                },
                true,
            ),
            // Actual visible notification controls: chevron `^`, IME, clock (1700..1920).
            (
                RECT {
                    left: 1700,
                    right: 1732,
                    ..tray
                },
                true,
            ),
            (
                RECT {
                    left: 1736,
                    right: 1920,
                    ..tray
                },
                true,
            ),
        ];

        let detected = taskbar_control_intervals(tray, &mut notify, &controls);
        assert_eq!(notify.left, 1700);
        // Win11 has no legacy Win10 task list (None), so the left free slot (0..600) is preserved.
        let occupied = occupied_taskbar_intervals(tray, detected, None).unwrap();
        assert_eq!(&*occupied, std::slice::from_ref(&(600..1100)));

        let geom = TaskbarGeometry {
            tray_rect: tray,
            notify_rect: notify,
            occupied_intervals: occupied,
        };

        // Left docks at the true left free slot (left of Start button).
        let left_plan =
            compute_taskbar_dock_layout(&geom, 320, 38, None, TaskbarDockSide::Left).unwrap();
        assert_dock_clear(&geom, left_plan);
        assert_eq!(
            left_plan,
            TaskbarDockLayout::Single {
                rect: (TASKBAR_GAP, 1037, 320, 38)
            }
        );

        // Right docks flush against the real system tray chevron (`1700 - 8 - 320 = 1372`).
        let right_plan =
            compute_taskbar_dock_layout(&geom, 320, 38, None, TaskbarDockSide::Right).unwrap();
        assert_dock_clear(&geom, right_plan);
        assert_eq!(
            right_plan,
            TaskbarDockLayout::Single {
                rect: (1700 - TASKBAR_GAP - 320, 1037, 320, 38)
            }
        );
    }
}
