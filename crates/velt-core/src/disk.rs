use std::ffi::c_void;

use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::core::{PCWSTR, s, w};

#[repr(C)]
#[derive(Default)]
struct PdhFmtCounterValue {
    status: u32,
    double_value: f64,
}

type PdhOpenQueryWFn = unsafe extern "system" fn(
    data_source: PCWSTR,
    user_data: usize,
    query: *mut *mut c_void,
) -> u32;
type PdhAddEnglishCounterWFn = unsafe extern "system" fn(
    query: *mut c_void,
    full_counter_path: PCWSTR,
    user_data: usize,
    counter: *mut *mut c_void,
) -> u32;
type PdhCollectQueryDataFn = unsafe extern "system" fn(query: *mut c_void) -> u32;
type PdhGetFormattedCounterValueFn = unsafe extern "system" fn(
    counter: *mut c_void,
    format: u32,
    counter_type: *mut u32,
    value: *mut PdhFmtCounterValue,
) -> u32;
type PdhCloseQueryFn = unsafe extern "system" fn(query: *mut c_void) -> u32;

/// Queries system-wide physical disk active time (`100.0 - % Idle Time`) via English PDH counters.
pub(crate) struct DiskCollector {
    pdh_lib: HMODULE,
    query: *mut c_void,
    counter: *mut c_void,
    collect_fn: Option<PdhCollectQueryDataFn>,
    get_val_fn: Option<PdhGetFormattedCounterValueFn>,
    close_fn: Option<PdhCloseQueryFn>,
    primed: bool,
}

// SAFETY: PDH query handles are only accessed by the single SystemCollector owner thread.
unsafe impl Send for DiskCollector {}

impl DiskCollector {
    pub fn new() -> Self {
        let mut collector = Self {
            pdh_lib: HMODULE::default(),
            query: std::ptr::null_mut(),
            counter: std::ptr::null_mut(),
            collect_fn: None,
            get_val_fn: None,
            close_fn: None,
            primed: false,
        };
        collector.init_pdh();
        collector
    }

    fn init_pdh(&mut self) {
        // SAFETY: dynamically loading pdh.dll for physical disk active time telemetry.
        let Ok(lib) = (unsafe { LoadLibraryW(w!("pdh.dll")) }) else {
            return;
        };
        self.pdh_lib = lib;
        // SAFETY: resolving standard PDH functions from pdh.dll.
        unsafe {
            let (Some(open), Some(add), Some(collect), Some(get_val), Some(close)) = (
                GetProcAddress(lib, s!("PdhOpenQueryW")),
                GetProcAddress(lib, s!("PdhAddEnglishCounterW")),
                GetProcAddress(lib, s!("PdhCollectQueryData")),
                GetProcAddress(lib, s!("PdhGetFormattedCounterValue")),
                GetProcAddress(lib, s!("PdhCloseQuery")),
            ) else {
                return;
            };
            let open_fn: PdhOpenQueryWFn = std::mem::transmute(open);
            let add_fn: PdhAddEnglishCounterWFn = std::mem::transmute(add);
            let collect_fn: PdhCollectQueryDataFn = std::mem::transmute(collect);
            let get_val_fn: PdhGetFormattedCounterValueFn = std::mem::transmute(get_val);
            let close_fn: PdhCloseQueryFn = std::mem::transmute(close);

            let mut query: *mut c_void = std::ptr::null_mut();
            if open_fn(PCWSTR::null(), 0, &mut query) != 0 || query.is_null() {
                return;
            }
            let mut counter: *mut c_void = std::ptr::null_mut();
            if add_fn(
                query,
                w!("\\PhysicalDisk(_Total)\\% Idle Time"),
                0,
                &mut counter,
            ) != 0
                || counter.is_null()
            {
                let _ = close_fn(query);
                return;
            }
            self.query = query;
            self.counter = counter;
            self.collect_fn = Some(collect_fn);
            self.get_val_fn = Some(get_val_fn);
            self.close_fn = Some(close_fn);
        }
    }

    pub fn sample_active_percent(&mut self) -> f32 {
        let (Some(collect), Some(get_val)) = (self.collect_fn, self.get_val_fn) else {
            return 0.0;
        };
        if self.query.is_null() || self.counter.is_null() {
            return 0.0;
        }
        // SAFETY: query and counter are open PDH handles.
        if unsafe { collect(self.query) } != 0 {
            return 0.0;
        }
        if !self.primed {
            self.primed = true;
            return 0.0;
        }
        const PDH_FMT_DOUBLE: u32 = 0x0000_0200;
        let mut val = PdhFmtCounterValue::default();
        // SAFETY: val is writable PdhFmtCounterValue.
        if unsafe { get_val(self.counter, PDH_FMT_DOUBLE, std::ptr::null_mut(), &mut val) } == 0
            && val.status == 0
        {
            active_percent_from_idle(val.double_value)
        } else {
            0.0
        }
    }
}

impl Drop for DiskCollector {
    fn drop(&mut self) {
        if !self.query.is_null()
            && let Some(close) = self.close_fn
        {
            // SAFETY: query is an open PDH handle owned by DiskCollector.
            let _ = unsafe { close(self.query) };
        }
        if !self.pdh_lib.is_invalid() {
            // SAFETY: pdh_lib was loaded via LoadLibraryW and owned by DiskCollector.
            let _ = unsafe { FreeLibrary(self.pdh_lib) };
        }
    }
}

/// Converts `% Idle Time` to Task Manager-equivalent active time (`0.0..=100.0`).
pub(crate) fn active_percent_from_idle(idle_percent: f64) -> f32 {
    if !idle_percent.is_finite() {
        return 0.0;
    }
    (100.0 - idle_percent).clamp(0.0, 100.0) as f32
}
