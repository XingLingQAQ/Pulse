use std::collections::HashMap;
use std::ffi::c_void;

use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter1, IDXGIFactory1,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::core::{PCWSTR, s, w};

use crate::decode_utf16_nul;

const PDH_FMT_DOUBLE: u32 = 0x0000_0200;
const PDH_MORE_DATA: u32 = 0x8000_07D2;
const PDH_CSTATUS_VALID_DATA: u32 = 0x0000_0000;
const PDH_CSTATUS_NEW_DATA: u32 = 0x0000_0001;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GpuAdapterInfo {
    pub name: String,
    pub dedicated_vram_bytes: u64,
    pub luid_high: u32,
    pub luid_low: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GpuEngineInstance<'a> {
    pub pid: u32,
    pub luid_high: u32,
    pub luid_low: u32,
    pub phys: u32,
    pub eng: u32,
    pub engtype: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GpuMemoryInstance {
    pub luid_high: u32,
    pub luid_low: u32,
    pub phys: u32,
}

#[derive(Debug, Default)]
pub(crate) struct GpuSample {
    pub utilization_percent: f32,
    pub dedicated_vram_used_bytes: u64,
    pub shared_vram_used_bytes: u64,
    pub per_pid: HashMap<u32, f32>,
}

pub(crate) fn is_software_adapter(flags: u32, vendor_id: u32, device_id: u32, name: &str) -> bool {
    (flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0
        || (vendor_id == 0x1414 && device_id == 0x008c)
        || name.eq_ignore_ascii_case("Microsoft Basic Render Driver")
}

pub(crate) fn select_primary_gpu(adapters: &[GpuAdapterInfo]) -> Option<GpuAdapterInfo> {
    adapters
        .iter()
        .max_by_key(|a| a.dedicated_vram_bytes)
        .cloned()
}

pub(crate) fn query_primary_gpu() -> Option<GpuAdapterInfo> {
    // SAFETY: CreateDXGIFactory1 initializes a standard DXGI 1.1 factory.
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return None;
    };
    let mut candidates = Vec::new();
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
        let name = decode_utf16_nul(&desc.Description);
        if is_software_adapter(desc.Flags, desc.VendorId, desc.DeviceId, &name) {
            continue;
        }
        candidates.push(GpuAdapterInfo {
            name,
            dedicated_vram_bytes: desc.DedicatedVideoMemory as u64,
            luid_high: desc.AdapterLuid.HighPart as u32,
            luid_low: desc.AdapterLuid.LowPart,
        });
    }
    select_primary_gpu(&candidates)
}

#[repr(C)]
#[derive(Default)]
struct PdhFmtCounterValue {
    status: u32,
    double_value: f64,
}

#[repr(C)]
#[derive(Default)]
struct PdhFmtCounterValueItemW {
    name: *const u16,
    fmt_value: PdhFmtCounterValue,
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
type PdhGetFormattedCounterArrayWFn = unsafe extern "system" fn(
    counter: *mut c_void,
    format: u32,
    buffer_size: *mut u32,
    item_count: *mut u32,
    item_buffer: *mut PdhFmtCounterValueItemW,
) -> u32;
type PdhCloseQueryFn = unsafe extern "system" fn(query: *mut c_void) -> u32;

pub(crate) struct GpuCollector {
    pub name: String,
    pub dedicated_vram_bytes: u64,
    luid: Option<(u32, u32)>,
    pdh_lib: HMODULE,
    query: *mut c_void,
    engine_counter: *mut c_void,
    dedicated_mem_counter: *mut c_void,
    shared_mem_counter: *mut c_void,
    collect_fn: Option<PdhCollectQueryDataFn>,
    get_arr_fn: Option<PdhGetFormattedCounterArrayWFn>,
    close_fn: Option<PdhCloseQueryFn>,
    array_buf: Vec<u8>,
    name_buf: String,
    primed: bool,
}

// SAFETY: PDH query handles are only accessed by the single SystemCollector owner thread.
unsafe impl Send for GpuCollector {}

impl Drop for GpuCollector {
    fn drop(&mut self) {
        if !self.query.is_null()
            && let Some(close) = self.close_fn
        {
            // SAFETY: self.query was opened by PdhOpenQueryW.
            unsafe {
                let _ = close(self.query);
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
        let primary = query_primary_gpu();
        let (name, dedicated_vram_bytes, luid) = match primary {
            Some(info) => (
                info.name,
                info.dedicated_vram_bytes,
                Some((info.luid_high, info.luid_low)),
            ),
            None => (String::new(), 0, None),
        };
        let mut collector = Self {
            name,
            dedicated_vram_bytes,
            luid,
            pdh_lib: HMODULE::default(),
            query: std::ptr::null_mut(),
            engine_counter: std::ptr::null_mut(),
            dedicated_mem_counter: std::ptr::null_mut(),
            shared_mem_counter: std::ptr::null_mut(),
            collect_fn: None,
            get_arr_fn: None,
            close_fn: None,
            array_buf: Vec::new(),
            name_buf: String::with_capacity(128),
            primed: false,
        };
        collector.init_pdh();
        collector
    }

    fn init_pdh(&mut self) {
        if self.luid.is_none() {
            return;
        }
        // SAFETY: dynamically loading pdh.dll for optional GPU utilization and VRAM telemetry.
        let Ok(lib) = (unsafe { LoadLibraryW(w!("pdh.dll")) }) else {
            return;
        };
        self.pdh_lib = lib;
        // SAFETY: resolving standard PDH functions from pdh.dll.
        unsafe {
            let (Some(open), Some(add), Some(collect), Some(get_arr), Some(close)) = (
                GetProcAddress(lib, s!("PdhOpenQueryW")),
                GetProcAddress(lib, s!("PdhAddEnglishCounterW")),
                GetProcAddress(lib, s!("PdhCollectQueryData")),
                GetProcAddress(lib, s!("PdhGetFormattedCounterArrayW")),
                GetProcAddress(lib, s!("PdhCloseQuery")),
            ) else {
                return;
            };
            let open_fn: PdhOpenQueryWFn = std::mem::transmute(open);
            let add_fn: PdhAddEnglishCounterWFn = std::mem::transmute(add);
            let collect_fn: PdhCollectQueryDataFn = std::mem::transmute(collect);
            let get_arr_fn: PdhGetFormattedCounterArrayWFn = std::mem::transmute(get_arr);
            let close_fn: PdhCloseQueryFn = std::mem::transmute(close);

            let mut query: *mut c_void = std::ptr::null_mut();
            if open_fn(PCWSTR::null(), 0, &mut query) != 0 || query.is_null() {
                return;
            }
            let mut engine_counter: *mut c_void = std::ptr::null_mut();
            if add_fn(
                query,
                w!("\\GPU Engine(*)\\Utilization Percentage"),
                0,
                &mut engine_counter,
            ) != 0
                || engine_counter.is_null()
            {
                let _ = close_fn(query);
                return;
            }
            let mut dedicated_mem_counter: *mut c_void = std::ptr::null_mut();
            if add_fn(
                query,
                w!("\\GPU Adapter Memory(*)\\Dedicated Usage"),
                0,
                &mut dedicated_mem_counter,
            ) != 0
            {
                dedicated_mem_counter = std::ptr::null_mut();
            }
            let mut shared_mem_counter: *mut c_void = std::ptr::null_mut();
            if add_fn(
                query,
                w!("\\GPU Adapter Memory(*)\\Shared Usage"),
                0,
                &mut shared_mem_counter,
            ) != 0
            {
                shared_mem_counter = std::ptr::null_mut();
            }
            self.query = query;
            self.engine_counter = engine_counter;
            self.dedicated_mem_counter = dedicated_mem_counter;
            self.shared_mem_counter = shared_mem_counter;
            self.collect_fn = Some(collect_fn);
            self.get_arr_fn = Some(get_arr_fn);
            self.close_fn = Some(close_fn);
        }
    }

    fn read_counter_array(&mut self, counter: *mut c_void) -> usize {
        let Some(get_arr) = self.get_arr_fn else {
            return 0;
        };
        if counter.is_null() {
            return 0;
        }
        let mut buf_size = self.array_buf.len() as u32;
        let mut item_count = 0u32;
        // SAFETY: counter is a live PDH counter handle; buf_size matches array_buf capacity.
        let mut status = unsafe {
            get_arr(
                counter,
                PDH_FMT_DOUBLE,
                &mut buf_size,
                &mut item_count,
                if self.array_buf.is_empty() {
                    std::ptr::null_mut()
                } else {
                    self.array_buf.as_mut_ptr().cast()
                },
            )
        };
        if status == PDH_MORE_DATA && buf_size as usize > self.array_buf.len() {
            self.array_buf.resize(buf_size as usize, 0);
            // SAFETY: array_buf was resized to buf_size bytes as requested by PDH_MORE_DATA.
            status = unsafe {
                get_arr(
                    counter,
                    PDH_FMT_DOUBLE,
                    &mut buf_size,
                    &mut item_count,
                    self.array_buf.as_mut_ptr().cast(),
                )
            };
        }
        if status != 0 || item_count == 0 {
            return 0;
        }
        let items_len = item_count as usize;
        let needed = items_len.saturating_mul(size_of::<PdhFmtCounterValueItemW>());
        if needed > self.array_buf.len() {
            return 0;
        }
        items_len
    }

    pub fn sample(&mut self) -> GpuSample {
        let Some(target_luid) = self.luid else {
            return GpuSample::default();
        };
        let Some(collect) = self.collect_fn else {
            return GpuSample::default();
        };
        if self.query.is_null() || self.engine_counter.is_null() {
            return GpuSample::default();
        }
        // SAFETY: query is an open PDH handle.
        if unsafe { collect(self.query) } != 0 {
            return GpuSample::default();
        }
        if !self.primed {
            self.primed = true;
            return GpuSample::default();
        }

        let mut engine_totals: HashMap<(u32, u32, String), f64> = HashMap::new();
        let mut per_pid: HashMap<u32, f32> = HashMap::new();

        let engine_len = self.read_counter_array(self.engine_counter);
        if engine_len > 0 {
            // SAFETY: read_counter_array verified engine_len * size_of::<PdhFmtCounterValueItemW>() <= array_buf.len().
            let items = unsafe {
                std::slice::from_raw_parts(
                    self.array_buf.as_ptr().cast::<PdhFmtCounterValueItemW>(),
                    engine_len,
                )
            };
            for item in items {
                if !is_valid_pdh_status(item.fmt_value.status) {
                    continue;
                }
                let val = item.fmt_value.double_value;
                if !val.is_finite() || val < 0.0 {
                    continue;
                }
                if !decode_utf16_ptr_into(item.name, &mut self.name_buf) {
                    continue;
                }
                if let Some(inst) = parse_gpu_engine_instance(&self.name_buf) {
                    let pct = (val as f32).clamp(0.0, 100.0);
                    if pct > 0.05 {
                        let entry = per_pid.entry(inst.pid).or_insert(0.0);
                        *entry = (*entry).max(pct);
                    }
                    if (inst.luid_high, inst.luid_low) == target_luid && val > 0.0 {
                        let key = (inst.phys, inst.eng, inst.engtype.to_owned());
                        *engine_totals.entry(key).or_insert(0.0) += val;
                    }
                }
            }
        }

        let utilization_percent = engine_totals
            .values()
            .copied()
            .fold(0.0_f64, f64::max)
            .clamp(0.0, 100.0) as f32;

        let dedicated_vram_used_bytes =
            self.sample_memory_counter(self.dedicated_mem_counter, target_luid);
        let shared_vram_used_bytes =
            self.sample_memory_counter(self.shared_mem_counter, target_luid);

        GpuSample {
            utilization_percent,
            dedicated_vram_used_bytes,
            shared_vram_used_bytes,
            per_pid,
        }
    }

    fn sample_memory_counter(&mut self, counter: *mut c_void, target_luid: (u32, u32)) -> u64 {
        let len = self.read_counter_array(counter);
        if len == 0 {
            return 0;
        }
        // SAFETY: read_counter_array verified len * size_of::<PdhFmtCounterValueItemW>() <= array_buf.len().
        let items = unsafe {
            std::slice::from_raw_parts(
                self.array_buf.as_ptr().cast::<PdhFmtCounterValueItemW>(),
                len,
            )
        };
        let mut total = 0u64;
        for item in items {
            if !is_valid_pdh_status(item.fmt_value.status) {
                continue;
            }
            let val = item.fmt_value.double_value;
            if !val.is_finite() || val < 0.0 {
                continue;
            }
            if !decode_utf16_ptr_into(item.name, &mut self.name_buf) {
                continue;
            }
            if let Some(inst) = parse_gpu_memory_instance(&self.name_buf)
                && (inst.luid_high, inst.luid_low) == target_luid
            {
                total = total.saturating_add(val as u64);
            }
        }
        total
    }
}

fn is_valid_pdh_status(status: u32) -> bool {
    status == PDH_CSTATUS_VALID_DATA || status == PDH_CSTATUS_NEW_DATA
}

fn decode_utf16_ptr_into(ptr: *const u16, out: &mut String) -> bool {
    out.clear();
    if ptr.is_null() {
        return false;
    }
    let mut len = 0usize;
    while len < 512 {
        // SAFETY: ptr is a non-null NUL-terminated UTF-16 string owned by array_buf; bounded at 512 code units.
        if unsafe { *ptr.add(len) } == 0 {
            break;
        }
        len += 1;
    }
    // SAFETY: ptr[..len] was verified non-null and within the NUL-terminated PDH instance string.
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    for ch in std::char::decode_utf16(slice.iter().copied()) {
        out.push(ch.unwrap_or(char::REPLACEMENT_CHARACTER));
    }
    true
}

fn parse_hex_u32(s: &str) -> Option<u32> {
    let hex = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    u32::from_str_radix(hex, 16).ok()
}

pub(crate) fn parse_gpu_engine_instance(s: &str) -> Option<GpuEngineInstance<'_>> {
    let rest = s.strip_prefix("pid_")?;
    let (pid_str, rest) = rest.split_once("_luid_")?;
    let pid = pid_str.parse::<u32>().ok()?;
    let (high_str, rest) = rest.split_once('_')?;
    let (low_str, rest) = rest.split_once("_phys_")?;
    let luid_high = parse_hex_u32(high_str)?;
    let luid_low = parse_hex_u32(low_str)?;
    let (phys_str, rest) = rest.split_once("_eng_")?;
    let phys = phys_str.parse::<u32>().ok()?;
    let (eng_str, engtype) = rest.split_once("_engtype_")?;
    let eng = eng_str.parse::<u32>().ok()?;
    if engtype.is_empty() {
        return None;
    }
    Some(GpuEngineInstance {
        pid,
        luid_high,
        luid_low,
        phys,
        eng,
        engtype,
    })
}

pub(crate) fn parse_gpu_memory_instance(s: &str) -> Option<GpuMemoryInstance> {
    let rest = s.strip_prefix("luid_")?;
    let (high_str, rest) = rest.split_once('_')?;
    let (low_str, phys_str) = rest.split_once("_phys_")?;
    let luid_high = parse_hex_u32(high_str)?;
    let luid_low = parse_hex_u32(low_str)?;
    let phys = phys_str.parse::<u32>().ok()?;
    Some(GpuMemoryInstance {
        luid_high,
        luid_low,
        phys,
    })
}

#[cfg(test)]
pub(crate) fn aggregate_gpu_samples(
    samples: &[(&str, u32, f64)],
    target_luid: (u32, u32),
) -> (f32, HashMap<u32, f32>) {
    let mut engine_totals: HashMap<(u32, u32, &str), f64> = HashMap::new();
    let mut per_pid: HashMap<u32, f32> = HashMap::new();
    for &(name, status, val) in samples {
        if !is_valid_pdh_status(status) || !val.is_finite() || val < 0.0 {
            continue;
        }
        let Some(inst) = parse_gpu_engine_instance(name) else {
            continue;
        };
        let pct = (val as f32).clamp(0.0, 100.0);
        if pct > 0.05 {
            let entry = per_pid.entry(inst.pid).or_insert(0.0);
            *entry = (*entry).max(pct);
        }
        if (inst.luid_high, inst.luid_low) == target_luid && val > 0.0 {
            *engine_totals
                .entry((inst.phys, inst.eng, inst.engtype))
                .or_insert(0.0) += val;
        }
    }
    let utilization = engine_totals
        .values()
        .copied()
        .fold(0.0_f64, f64::max)
        .clamp(0.0, 100.0) as f32;
    (utilization, per_pid)
}

#[cfg(test)]
pub(crate) fn aggregate_vram_samples(samples: &[(&str, u32, f64)], target_luid: (u32, u32)) -> u64 {
    let mut total = 0u64;
    for &(name, status, val) in samples {
        if !is_valid_pdh_status(status) || !val.is_finite() || val < 0.0 {
            continue;
        }
        if let Some(inst) = parse_gpu_memory_instance(name)
            && (inst.luid_high, inst.luid_low) == target_luid
        {
            total = total.saturating_add(val as u64);
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_collector_initializes_and_samples_without_panic() {
        let mut gpu = GpuCollector::new();
        let s1 = gpu.sample();
        let s2 = gpu.sample();
        assert!((0.0..=100.0).contains(&s1.utilization_percent));
        assert!((0.0..=100.0).contains(&s2.utilization_percent));
    }

    #[test]
    fn parses_pdh_engine_instance_case_and_leading_zeros() {
        let a = parse_gpu_engine_instance(
            "pid_1036_luid_0x00000000_0x00006C88_phys_0_eng_10_engtype_3D",
        )
        .unwrap();
        assert_eq!(a.pid, 1036);
        assert_eq!(a.luid_high, 0);
        assert_eq!(a.luid_low, 0x6C88);
        assert_eq!(a.phys, 0);
        assert_eq!(a.eng, 10);
        assert_eq!(a.engtype, "3D");

        let b = parse_gpu_engine_instance(
            "pid_42_luid_0X1_0x6f4bac8f_phys_1_eng_3_engtype_Video_Decode",
        )
        .unwrap();
        assert_eq!(b.pid, 42);
        assert_eq!(b.luid_high, 1);
        assert_eq!(b.luid_low, 0x6f4b_ac8f);
        assert_eq!(b.phys, 1);
        assert_eq!(b.eng, 3);
        assert_eq!(b.engtype, "Video_Decode");

        assert!(parse_gpu_engine_instance("invalid_instance").is_none());
        assert!(parse_gpu_engine_instance("pid_1_luid_0x0_0x1_phys_0_eng_0_engtype_").is_none());
    }

    #[test]
    fn parses_pdh_memory_instance() {
        let m = parse_gpu_memory_instance("luid_0x00000000_0x00006C88_phys_0").unwrap();
        assert_eq!(m.luid_high, 0);
        assert_eq!(m.luid_low, 0x6C88);
        assert_eq!(m.phys, 0);
    }

    #[test]
    fn aggregates_dual_gpu_and_multi_engine_like_taskmgr() {
        let target_luid = (0x0, 0x1_A2B3);
        let igpu_luid = "0x00000000_0x00009999";
        let dgpu_luid = "0x00000000_0x0001a2b3";

        let samples = [
            // dGPU: two processes share 3D eng_0 (4.0 + 3.0 = 7.0%)
            (
                &*format!("pid_100_luid_{dgpu_luid}_phys_0_eng_0_engtype_3D"),
                PDH_CSTATUS_VALID_DATA,
                4.0,
            ),
            (
                &*format!("pid_200_luid_{dgpu_luid}_phys_0_eng_0_engtype_3D"),
                PDH_CSTATUS_NEW_DATA,
                3.0,
            ),
            // dGPU: pid 100 also uses Copy eng_1 (2.5%) — should NOT add to 3D's 7.0%
            (
                &*format!("pid_100_luid_{dgpu_luid}_phys_0_eng_1_engtype_Copy"),
                PDH_CSTATUS_VALID_DATA,
                2.5,
            ),
            // iGPU: heavy 85% load on another LUID — must be excluded from dGPU total
            (
                &*format!("pid_300_luid_{igpu_luid}_phys_0_eng_0_engtype_3D"),
                PDH_CSTATUS_VALID_DATA,
                85.0,
            ),
            // Invalid PDH status & negative value — must be ignored
            (
                &*format!("pid_400_luid_{dgpu_luid}_phys_0_eng_0_engtype_3D"),
                0xC000_0BC6,
                99.0,
            ),
            (
                &*format!("pid_401_luid_{dgpu_luid}_phys_0_eng_0_engtype_3D"),
                PDH_CSTATUS_VALID_DATA,
                -5.0,
            ),
        ];

        let refs: Vec<(&str, u32, f64)> = samples.iter().map(|(s, st, v)| (*s, *st, *v)).collect();
        let (total, per_pid) = aggregate_gpu_samples(&refs, target_luid);
        assert!((total - 7.0).abs() < 1e-4, "expected 7.0, got {total}");
        assert!((per_pid[&100] - 4.0).abs() < 1e-4);
        assert!((per_pid[&200] - 3.0).abs() < 1e-4);
        assert!((per_pid[&300] - 85.0).abs() < 1e-4);
        assert!(!per_pid.contains_key(&400));
        assert!(!per_pid.contains_key(&401));
    }

    #[test]
    fn aggregates_vram_by_luid_across_processes() {
        let samples = [
            (
                "luid_0x00000000_0x0001A2B3_phys_0",
                PDH_CSTATUS_VALID_DATA,
                1_500_000_000.0,
            ),
            (
                "luid_0x00000000_0x0001a2b3_phys_1",
                PDH_CSTATUS_NEW_DATA,
                500_000_000.0,
            ),
            (
                "luid_0x00000000_0x00009999_phys_0",
                PDH_CSTATUS_VALID_DATA,
                9_000_000_000.0,
            ),
            ("luid_0x00000000_0x0001a2b3_phys_2", 0xC000_0BC6, 123_456.0),
        ];
        assert_eq!(
            aggregate_vram_samples(&samples, (0, 0x1_A2B3)),
            2_000_000_000
        );
    }

    #[test]
    fn skips_software_and_basic_render_adapters() {
        assert!(is_software_adapter(
            DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32,
            0x10DE,
            0x2800,
            "WARP",
        ));
        assert!(is_software_adapter(0, 0x1414, 0x008c, "Remote Display"));
        assert!(is_software_adapter(
            0,
            0,
            0,
            "Microsoft Basic Render Driver"
        ));
        assert!(!is_software_adapter(
            0,
            0x10DE,
            0x2D18,
            "NVIDIA GeForce RTX 5070 Laptop GPU",
        ));

        let adapters = [
            GpuAdapterInfo {
                name: "AMD Radeon(TM) Graphics".to_owned(),
                dedicated_vram_bytes: 512 * 1024 * 1024,
                luid_high: 0,
                luid_low: 0x9999,
            },
            GpuAdapterInfo {
                name: "NVIDIA GeForce RTX 5070 Laptop GPU".to_owned(),
                dedicated_vram_bytes: 8 * 1024 * 1024 * 1024,
                luid_high: 0,
                luid_low: 0x1_A2B3,
            },
        ];
        let picked = select_primary_gpu(&adapters).unwrap();
        assert_eq!(picked.name, "NVIDIA GeForce RTX 5070 Laptop GPU");
        assert_eq!((picked.luid_high, picked.luid_low), (0, 0x1_A2B3));
    }
}
