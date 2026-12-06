use std::ffi::c_void;

use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter1, IDXGIFactory1,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::core::{PCWSTR, s, w};

use crate::decode_utf16_nul;

pub(crate) fn query_primary_gpu() -> (String, u64) {
    // SAFETY: CreateDXGIFactory1 initializes a standard DXGI 1.1 factory.
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return (String::new(), 0);
    };
    let mut best: Option<(String, u64)> = None;
    let mut index = 0u32;
    loop {
        // SAFETY: EnumAdapters1 enumerates adapters up to DXGI_ERROR_NOT_FOUND.
        let Ok(adapter): Result<IDXGIAdapter1, _> = (unsafe { factory.EnumAdapters1(index) })
        else {
            break;
        };
        index += 1;
        // SAFETY: GetDesc1 fills DXGI_ADAPTER_DESC1 for the live adapter.
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
            continue;
        }
        let name = decode_utf16_nul(&desc.Description);
        let vram = desc.DedicatedVideoMemory as u64;
        if best.as_ref().is_none_or(|(_, b)| vram > *b) {
            best = Some((name, vram));
        }
    }
    best.unwrap_or_default()
}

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

pub(crate) struct GpuCollector {
    pub name: String,
    pub dedicated_vram_bytes: u64,
    pdh_lib: HMODULE,
    query: *mut c_void,
    counter: *mut c_void,
    collect_fn: Option<PdhCollectQueryDataFn>,
    get_val_fn: Option<PdhGetFormattedCounterValueFn>,
    close_fn: Option<PdhCloseQueryFn>,
    primed: bool,
}

// SAFETY: PDH query handles are only accessed by the single SystemCollector owner thread.
unsafe impl Send for GpuCollector {}

impl Drop for GpuCollector {
    fn drop(&mut self) {
        if !self.query.is_null() {
            if let Some(close) = self.close_fn {
                // SAFETY: self.query was opened by PdhOpenQueryW.
                unsafe {
                    let _ = close(self.query);
                }
            }
        }
        if !self.pdh_lib.is_invalid() {
            // SAFETY: self.pdh_lib was loaded by LoadLibraryW.
            unsafe {
                let _ = FreeLibrary(self.pdh_lib);
            }
        }
    }
}

impl GpuCollector {
    pub fn new() -> Self {
        let (name, dedicated_vram_bytes) = query_primary_gpu();
        let mut collector = Self {
            name,
            dedicated_vram_bytes,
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
        if self.name.is_empty() {
            return;
        }
        // SAFETY: dynamically loading pdh.dll for optional GPU utilization telemetry.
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
                w!("\\GPU Engine(*engtype_3D)\\Utilization Percentage"),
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

    pub fn sample_utilization(&mut self) -> f32 {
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
            (val.double_value as f32).clamp(0.0, 100.0)
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_collector_initializes_and_samples_without_panic() {
        let mut gpu = GpuCollector::new();
        let u1 = gpu.sample_utilization();
        let u2 = gpu.sample_utilization();
        assert!((0.0..=100.0).contains(&u1));
        assert!((0.0..=100.0).contains(&u2));
    }
}
