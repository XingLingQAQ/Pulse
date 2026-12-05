mod cpu;
mod ifeo;
mod net;
mod nt;
mod ports;
mod process;
mod registry;
mod startup;

pub use ifeo::{is_elevated, is_taskmgr_replaced, set_taskmgr_replacement};
pub use ports::{ListeningPort, PortProtocol};
pub use process::{
    PriorityClass, ProcessDetail, inspect_process, resume_process, set_process_affinity,
    set_process_priority, suspend_process, terminate_process_tree,
};
pub use startup::{StartupItem, StartupSource, list_startup_items, set_startup_enabled};

use std::collections::HashMap;
use std::fmt;
use std::time::Instant;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, ERROR_NOT_FOUND,
};
use windows::Win32::System::SystemInformation::{
    GetSystemInfo, GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessGroup {
    App,
    Background,
    System,
}

#[derive(Debug, Clone)]
pub struct ProcessSample {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub group: ProcessGroup,
    pub cpu_percent: f32,
    pub private_working_set: u64,
    pub disk_bytes_per_sec: u64,
    pub threads: u32,
    pub handles: u32,
    pub priority_base: i32,
    pub is_suspended: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SystemSummary {
    pub total_cpu_percent: f32,
    pub memory_used_bytes: u64,
    pub memory_total_bytes: u64,
    pub memory_committed_bytes: u64,
    pub memory_commit_limit_bytes: u64,
    pub disk_total_bytes_per_sec: u64,
    pub net_rx_bytes_per_sec: u64,
    pub net_tx_bytes_per_sec: u64,
    pub cpu_name: String,
    pub cpu_mhz: u32,
    pub net_adapter_name: String,
    pub process_count: u32,
    pub thread_count: u32,
    pub handle_count: u32,
    pub logical_cpus: u32,
    pub self_private_bytes: u64,
    pub uptime_secs: u64,
}

#[derive(Debug, Clone)]
pub struct SystemSnapshot {
    pub timestamp_ms: u64,
    pub summary: SystemSummary,
    pub processes: Vec<ProcessSample>,
    pub ports: Vec<ListeningPort>,
}

#[derive(Debug)]
pub enum CoreError {
    Win32(u32),
    NtStatus(i32),
    AccessDenied,
    NotFound,
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Win32(code) => write!(f, "Windows error {code}"),
            Self::NtStatus(status) => write!(f, "NTSTATUS 0x{:08X}", *status as u32),
            Self::AccessDenied => f.write_str("Access denied"),
            Self::NotFound => f.write_str("Process not found"),
        }
    }
}

impl std::error::Error for CoreError {}

fn win32_error(error: windows::core::Error) -> CoreError {
    let code = error.code().0 as u32 & 0xffff;
    match code {
        code if code == ERROR_ACCESS_DENIED.0 => CoreError::AccessDenied,
        code if code == ERROR_INVALID_PARAMETER.0 || code == ERROR_NOT_FOUND.0 => {
            CoreError::NotFound
        }
        code => CoreError::Win32(code),
    }
}

#[derive(Clone, Copy)]
struct ProcessCounters {
    create_time: i64,
    cpu_time: u64,
    read_bytes: u64,
    write_bytes: u64,
}

impl ProcessCounters {
    fn rates(&self, previous: Option<&Self>, elapsed_secs: f64, logical_cpus: u32) -> (f32, u64) {
        let Some(previous) = previous.filter(|p| p.create_time == self.create_time) else {
            return (0.0, 0);
        };
        if elapsed_secs <= 0.0 {
            return (0.0, 0);
        }
        let cpu_time = self.cpu_time.saturating_sub(previous.cpu_time);
        let cpu_percent = cpu_time as f64 / (elapsed_secs * 100_000.0 * logical_cpus as f64);
        let io_bytes = self.read_bytes.saturating_sub(previous.read_bytes) as u128
            + self.write_bytes.saturating_sub(previous.write_bytes) as u128;
        (
            cpu_percent.clamp(0.0, 100.0) as f32,
            (io_bytes as f64 / elapsed_secs) as u64,
        )
    }
}

pub struct SystemCollector {
    buffer: Vec<u8>,
    port_buffer: Vec<u8>,
    previous: HashMap<u32, ProcessCounters>,
    current: HashMap<u32, ProcessCounters>,
    last_sample: Option<Instant>,
    logical_cpus: u32,
    cpu_name: String,
    cpu_mhz: u32,
    previous_network: Option<net::NetworkCounters>,
}

impl SystemCollector {
    pub fn new() -> Result<Self, CoreError> {
        let mut info = SYSTEM_INFO::default();
        // SAFETY: info is writable storage for SYSTEM_INFO.
        unsafe { GetSystemInfo(&mut info) };
        let (cpu_name, cpu_mhz) = cpu::read_info();
        Ok(Self {
            buffer: vec![0; 64 * 1024],
            port_buffer: vec![0; 4096],
            previous: HashMap::new(),
            current: HashMap::new(),
            last_sample: None,
            logical_cpus: info.dwNumberOfProcessors,
            cpu_name,
            cpu_mhz,
            previous_network: None,
        })
    }

    pub fn collect(&mut self) -> Result<SystemSnapshot, CoreError> {
        let length = nt::query_processes(&mut self.buffer)?;
        let sampled_at = Instant::now();
        // SAFETY: GetTickCount64 has no pointer arguments or preconditions.
        let timestamp_ms = unsafe { GetTickCount64() };
        let mut memory = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: memory is initialized and dwLength matches its layout.
        unsafe { GlobalMemoryStatusEx(&mut memory) }.map_err(win32_error)?;
        let records = nt::parse_processes(&self.buffer[..length])?;
        let elapsed_secs = self
            .last_sample
            .map_or(0.0, |last| sampled_at.duration_since(last).as_secs_f64());
        let (network, net_adapter_name) = net::collect()?;
        let (net_rx_bytes_per_sec, net_tx_bytes_per_sec) =
            network.rates(self.previous_network.as_ref(), elapsed_secs);
        let mut summary = SystemSummary {
            memory_used_bytes: memory.ullTotalPhys.saturating_sub(memory.ullAvailPhys),
            memory_total_bytes: memory.ullTotalPhys,
            memory_committed_bytes: memory
                .ullTotalPageFile
                .saturating_sub(memory.ullAvailPageFile),
            memory_commit_limit_bytes: memory.ullTotalPageFile,
            net_rx_bytes_per_sec,
            net_tx_bytes_per_sec,
            cpu_name: self.cpu_name.clone(),
            cpu_mhz: self.cpu_mhz,
            net_adapter_name,
            process_count: records.len() as u32,
            logical_cpus: self.logical_cpus,
            uptime_secs: timestamp_ms / 1000,
            ..Default::default()
        };
        self.current.clear();
        let mut processes = Vec::with_capacity(records.len());
        for (mut process, counters) in records {
            let (cpu, disk) = counters.rates(
                self.previous.get(&process.pid),
                elapsed_secs,
                self.logical_cpus,
            );
            // PID 0 accounts for idle time, not CPU usage.
            process.cpu_percent = if process.pid == 0 { 0.0 } else { cpu };
            process.disk_bytes_per_sec = disk;
            summary.disk_total_bytes_per_sec =
                summary.disk_total_bytes_per_sec.saturating_add(disk);
            summary.total_cpu_percent += process.cpu_percent;
            summary.thread_count = summary.thread_count.saturating_add(process.threads);
            summary.handle_count = summary.handle_count.saturating_add(process.handles);
            if process.pid == std::process::id() {
                summary.self_private_bytes = process.private_working_set;
            }
            self.current.insert(process.pid, counters);
            processes.push(process);
        }
        summary.total_cpu_percent = summary.total_cpu_percent.clamp(0.0, 100.0);
        let ports = ports::collect(&mut self.port_buffer, &processes)?;
        std::mem::swap(&mut self.previous, &mut self.current);
        self.last_sample = Some(sampled_at);
        self.previous_network = Some(network);
        Ok(SystemSnapshot {
            timestamp_ms,
            summary,
            processes,
            ports,
        })
    }
}

fn decode_utf16_nul(value: &[u16]) -> String {
    let end = value
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(value.len());
    String::from_utf16_lossy(&value[..end])
}

pub fn terminate_process(pid: u32) -> Result<(), CoreError> {
    if pid == 0 || pid == 4 || pid == std::process::id() {
        return Err(CoreError::AccessDenied);
    }
    // SAFETY: OpenProcess validates the PID and requests only termination rights.
    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, false, pid) }.map_err(win32_error)?;
    // SAFETY: handle is an open process handle with PROCESS_TERMINATE access.
    let result = unsafe { TerminateProcess(handle, 1) }.map_err(win32_error);
    // SAFETY: this function owns handle and closes it exactly once.
    let _ = unsafe { CloseHandle(handle) };
    result
}

#[cfg(test)]
mod tests;
