use std::ffi::c_void;

use windows::Win32::Foundation::{FILETIME, FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::core::{PCWSTR, s, w};

use crate::decode_utf16_nul;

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

/// Queries Task Manager-aligned CPU utility (`% Processor Utility`) and live frequency
/// (`% Processor Performance * base MHz`), with `GetSystemTimes` fallback.
pub(crate) struct CpuCollector {
    pdh_lib: HMODULE,
    query: *mut c_void,
    utility_counter: *mut c_void,
    perf_counter: *mut c_void,
    collect_fn: Option<PdhCollectQueryDataFn>,
    get_val_fn: Option<PdhGetFormattedCounterValueFn>,
    close_fn: Option<PdhCloseQueryFn>,
    primed: bool,
    prev_sys_times: Option<(u64, u64, u64)>,
}

// SAFETY: PDH query handles are only accessed by the single SystemCollector owner thread.
unsafe impl Send for CpuCollector {}

impl CpuCollector {
    pub fn new() -> Self {
        let mut collector = Self {
            pdh_lib: HMODULE::default(),
            query: std::ptr::null_mut(),
            utility_counter: std::ptr::null_mut(),
            perf_counter: std::ptr::null_mut(),
            collect_fn: None,
            get_val_fn: None,
            close_fn: None,
            primed: false,
            prev_sys_times: read_system_times(),
        };
        collector.init_pdh();
        collector
    }

    fn init_pdh(&mut self) {
        // SAFETY: dynamically loading pdh.dll for CPU utility and frequency telemetry.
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
            let mut utility_counter: *mut c_void = std::ptr::null_mut();
            if add_fn(
                query,
                w!("\\Processor Information(_Total)\\% Processor Utility"),
                0,
                &mut utility_counter,
            ) != 0
                || utility_counter.is_null()
            {
                let _ = close_fn(query);
                return;
            }
            let mut perf_counter: *mut c_void = std::ptr::null_mut();
            if add_fn(
                query,
                w!("\\Processor Information(_Total)\\% Processor Performance"),
                0,
                &mut perf_counter,
            ) != 0
                || perf_counter.is_null()
            {
                perf_counter = std::ptr::null_mut();
            }
            self.query = query;
            self.utility_counter = utility_counter;
            self.perf_counter = perf_counter;
            self.collect_fn = Some(collect_fn);
            self.get_val_fn = Some(get_val_fn);
            self.close_fn = Some(close_fn);
        }
    }

    pub fn sample(&mut self, base_mhz: u32) -> (f32, u32) {
        let fallback_pct = match (self.prev_sys_times, read_system_times()) {
            (Some(prev), Some(curr)) => {
                self.prev_sys_times = Some(curr);
                cpu_percent_from_system_times(prev, curr)
            }
            (None, Some(curr)) => {
                self.prev_sys_times = Some(curr);
                0.0
            }
            _ => 0.0,
        };

        let (Some(collect), Some(get_val)) = (self.collect_fn, self.get_val_fn) else {
            return (fallback_pct, base_mhz);
        };
        if self.query.is_null() || self.utility_counter.is_null() {
            return (fallback_pct, base_mhz);
        }
        // SAFETY: query and counters are open PDH handles owned by CpuCollector.
        if unsafe { collect(self.query) } != 0 {
            return (fallback_pct, base_mhz);
        }
        if !self.primed {
            self.primed = true;
            return (fallback_pct, base_mhz);
        }

        const PDH_FMT_DOUBLE: u32 = 0x0000_0200;
        let mut util_val = PdhFmtCounterValue::default();
        // SAFETY: util_val is writable PdhFmtCounterValue.
        let util_ok = unsafe {
            get_val(
                self.utility_counter,
                PDH_FMT_DOUBLE,
                std::ptr::null_mut(),
                &mut util_val,
            )
        } == 0
            && is_valid_pdh_status(util_val.status);
        let cpu_pct = if util_ok {
            clamp_cpu_utility(util_val.double_value).unwrap_or(fallback_pct)
        } else {
            fallback_pct
        };

        let live_mhz = if !self.perf_counter.is_null() {
            let mut perf_val = PdhFmtCounterValue::default();
            // SAFETY: perf_val is writable PdhFmtCounterValue.
            let perf_ok = unsafe {
                get_val(
                    self.perf_counter,
                    PDH_FMT_DOUBLE,
                    std::ptr::null_mut(),
                    &mut perf_val,
                )
            } == 0
                && is_valid_pdh_status(perf_val.status);
            if perf_ok {
                compute_live_mhz(base_mhz, perf_val.double_value)
            } else {
                base_mhz
            }
        } else {
            base_mhz
        };

        (cpu_pct, live_mhz)
    }
}

impl Drop for CpuCollector {
    fn drop(&mut self) {
        if !self.query.is_null()
            && let Some(close) = self.close_fn
        {
            // SAFETY: query is an open PDH handle owned by CpuCollector.
            let _ = unsafe { close(self.query) };
        }
        if !self.pdh_lib.is_invalid() {
            // SAFETY: pdh_lib was loaded via LoadLibraryW and owned by CpuCollector.
            let _ = unsafe { FreeLibrary(self.pdh_lib) };
        }
    }
}

pub(crate) const fn is_valid_pdh_status(status: u32) -> bool {
    status == 0 || status == 1
}

pub(crate) fn clamp_cpu_utility(utility_percent: f64) -> Option<f32> {
    if utility_percent.is_finite() {
        Some(utility_percent.clamp(0.0, 100.0) as f32)
    } else {
        None
    }
}

pub(crate) fn compute_live_mhz(base_mhz: u32, perf_percent: f64) -> u32 {
    if base_mhz == 0 || !perf_percent.is_finite() || perf_percent <= 0.0 {
        return base_mhz;
    }
    ((base_mhz as f64) * (perf_percent / 100.0))
        .round()
        .clamp(1.0, u32::MAX as f64) as u32
}

pub(crate) fn cpu_percent_from_system_times(prev: (u64, u64, u64), curr: (u64, u64, u64)) -> f32 {
    let idle_delta = curr.0.saturating_sub(prev.0);
    let kernel_delta = curr.1.saturating_sub(prev.1);
    let user_delta = curr.2.saturating_sub(prev.2);
    let total = kernel_delta.saturating_add(user_delta);
    if total == 0 {
        return 0.0;
    }
    let busy = total.saturating_sub(idle_delta);
    ((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn read_system_times() -> Option<(u64, u64, u64)> {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: idle, kernel, and user are valid writable FILETIME structs.
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    Some((
        filetime_to_u64(idle),
        filetime_to_u64(kernel),
        filetime_to_u64(user),
    ))
}

pub(super) fn read_info() -> (String, u32) {
    read_from_registry(w!("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0"))
}

fn read_from_registry(subkey: PCWSTR) -> (String, u32) {
    let name = read_name(subkey).unwrap_or_else(|| "CPU".to_owned());
    let mut mhz = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: subkey is static UTF-16; mhz provides size bytes of writable storage.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey,
            w!("~MHz"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut mhz as *mut u32).cast()),
            Some(&mut size),
        )
    };
    (name, if status.is_ok() { mhz } else { 0 })
}

fn read_name(subkey: PCWSTR) -> Option<String> {
    let mut size = 0;
    // SAFETY: subkey is static UTF-16; only the required byte count is requested.
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey,
            w!("ProcessorNameString"),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    let mut buffer = vec![0u16; (size as usize).div_ceil(size_of::<u16>())];
    // SAFETY: buffer has at least size writable bytes; value type is restricted to REG_SZ.
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey,
            w!("ProcessorNameString"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    let name = decode_utf16_nul(&buffer).trim().to_owned();
    if name.is_empty() { None } else { Some(name) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_registry_key_uses_cpu_defaults() {
        assert_eq!(
            read_from_registry(w!(
                "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\VeltMissingCpu"
            )),
            ("CPU".to_owned(), 0)
        );
    }
}
