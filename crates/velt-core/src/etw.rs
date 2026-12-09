//! User-mode real-time ETW session (`EVENT_TRACE_SYSTEM_LOGGER_MODE`) for per-process
//! physical disk I/O and TCP/UDP network byte telemetry.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::{ERROR_SUCCESS, ERROR_WMI_INSTANCE_NOT_FOUND};
use windows::Win32::System::Diagnostics::Etw::{
    CONTROLTRACE_HANDLE, CloseTrace, ControlTraceW, EVENT_RECORD, EVENT_TRACE_CONTROL_STOP,
    EVENT_TRACE_FLAG_DISK_IO, EVENT_TRACE_FLAG_NETWORK_TCPIP, EVENT_TRACE_LOGFILEW,
    EVENT_TRACE_PROPERTIES, EVENT_TRACE_REAL_TIME_MODE, EVENT_TRACE_SYSTEM_LOGGER_MODE, OpenTraceW,
    PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_REAL_TIME, PROCESSTRACE_HANDLE,
    ProcessTrace, StartTraceW, WNODE_FLAG_TRACED_GUID,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::core::{GUID, PCWSTR, PWSTR};

fn session_name(session_id: u32) -> Vec<u16> {
    format!("VeltKernelTelemetry-{session_id}")
        .encode_utf16()
        .chain(Some(0))
        .collect()
}

const DISK_IO_GUID: GUID = GUID::from_u128(0x3d6fa8d4_fe05_11d0_9dda_00c04fd7ba7c);
const TCPIP_GUID: GUID = GUID::from_u128(0x9a280ac0_c8e0_11d1_84e2_00c04fb998a2);
const UDP_IP_GUID: GUID = GUID::from_u128(0xbf3a50c5_a9c9_4988_a005_2df0b7c80f80);

const INVALID_PROCESSTRACE_HANDLE: u64 = u64::MAX;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct EtwProcessBytes {
    pub disk_bytes: u64,
    pub net_bytes: u64,
}

#[derive(Default)]
pub(crate) struct EtwAccumulator {
    by_pid: Mutex<HashMap<u32, EtwProcessBytes>>,
    active: AtomicBool,
}

impl EtwAccumulator {
    fn record_disk(&self, pid: u32, bytes: u64) {
        if bytes == 0 {
            return;
        }
        if let Ok(mut map) = self.by_pid.lock() {
            let entry = map.entry(pid).or_default();
            entry.disk_bytes = entry.disk_bytes.saturating_add(bytes);
        }
    }

    fn record_net(&self, pid: u32, bytes: u64) {
        if bytes == 0 {
            return;
        }
        if let Ok(mut map) = self.by_pid.lock() {
            let entry = map.entry(pid).or_default();
            entry.net_bytes = entry.net_bytes.saturating_add(bytes);
        }
    }

    fn take_rates(&self, elapsed_secs: f64) -> HashMap<u32, (u64, u64)> {
        let drained = match self.by_pid.lock() {
            Ok(mut map) => std::mem::take(&mut *map),
            Err(_) => return HashMap::new(),
        };
        compute_rates_from_bytes(&drained, elapsed_secs)
    }
}

pub(crate) fn compute_rates_from_bytes(
    bytes_by_pid: &HashMap<u32, EtwProcessBytes>,
    elapsed_secs: f64,
) -> HashMap<u32, (u64, u64)> {
    if elapsed_secs <= 0.0 || !elapsed_secs.is_finite() {
        return HashMap::new();
    }
    bytes_by_pid
        .iter()
        .map(|(&pid, b)| {
            (
                pid,
                (
                    (b.disk_bytes as f64 / elapsed_secs) as u64,
                    (b.net_bytes as f64 / elapsed_secs) as u64,
                ),
            )
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EtwMetricEvent {
    DiskIo { pid: u32, bytes: u64 },
    NetIo { pid: u32, bytes: u64 },
}

pub(crate) fn parse_event_payload(
    provider: &GUID,
    opcode: u8,
    header_pid: u32,
    user_data: &[u8],
) -> Option<EtwMetricEvent> {
    if *provider == DISK_IO_GUID {
        // DiskIo_TypeGroup1: Read (10) / Write (11), TransferSize at offset 8.
        if !matches!(opcode, 10 | 11) || header_pid == u32::MAX || user_data.len() < 12 {
            return None;
        }
        let transfer_size =
            u32::from_le_bytes([user_data[8], user_data[9], user_data[10], user_data[11]]);
        return Some(EtwMetricEvent::DiskIo {
            pid: header_pid,
            bytes: u64::from(transfer_size),
        });
    }

    if *provider == TCPIP_GUID || *provider == UDP_IP_GUID {
        // TcpIp / UdpIp Send/Recv IPv4 (10/11) and IPv6 (26/27): PID at 0, size at 4.
        if !matches!(opcode, 10 | 11 | 26 | 27) || user_data.len() < 8 {
            return None;
        }
        let pid = u32::from_le_bytes([user_data[0], user_data[1], user_data[2], user_data[3]]);
        if pid == u32::MAX {
            return None;
        }
        let size = u32::from_le_bytes([user_data[4], user_data[5], user_data[6], user_data[7]]);
        return Some(EtwMetricEvent::NetIo {
            pid,
            bytes: u64::from(size),
        });
    }

    None
}

unsafe extern "system" fn event_record_callback(record: *mut EVENT_RECORD) {
    if record.is_null() {
        return;
    }
    // SAFETY: ETW passes a valid EVENT_RECORD pointer for the duration of the callback.
    let rec = unsafe { &*record };
    if rec.UserContext.is_null() {
        return;
    }
    // SAFETY: UserContext was initialized from Arc::as_ptr(&accumulator) and lives until thread join.
    let acc = unsafe { &*(rec.UserContext.cast::<EtwAccumulator>()) };
    let data = if rec.UserData.is_null() || rec.UserDataLength == 0 {
        &[]
    } else {
        // SAFETY: ETW guarantees UserData points to UserDataLength readable bytes.
        unsafe {
            std::slice::from_raw_parts(rec.UserData.cast::<u8>(), rec.UserDataLength as usize)
        }
    };
    let header = &rec.EventHeader;
    if let Some(ev) = parse_event_payload(
        &header.ProviderId,
        header.EventDescriptor.Opcode,
        header.ProcessId,
        data,
    ) {
        match ev {
            EtwMetricEvent::DiskIo { pid, bytes } => acc.record_disk(pid, bytes),
            EtwMetricEvent::NetIo { pid, bytes } => acc.record_net(pid, bytes),
        }
    }
}

fn build_trace_properties(name: &[u16]) -> Vec<u8> {
    let props_size = size_of::<EVENT_TRACE_PROPERTIES>();
    let total_size = props_size + std::mem::size_of_val(name);
    let mut buf = vec![0u8; total_size];
    let props = EVENT_TRACE_PROPERTIES {
        Wnode: windows::Win32::System::Diagnostics::Etw::WNODE_HEADER {
            BufferSize: total_size as u32,
            Flags: WNODE_FLAG_TRACED_GUID,
            ClientContext: 1,
            ..Default::default()
        },
        BufferSize: 64,
        MinimumBuffers: 4,
        MaximumBuffers: 16,
        LogFileMode: EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_SYSTEM_LOGGER_MODE,
        FlushTimer: 1,
        EnableFlags: EVENT_TRACE_FLAG_DISK_IO | EVENT_TRACE_FLAG_NETWORK_TCPIP,
        LoggerNameOffset: props_size as u32,
        ..Default::default()
    };
    // SAFETY: buf is at least size_of::<EVENT_TRACE_PROPERTIES>() bytes and properly sized.
    unsafe {
        std::ptr::copy_nonoverlapping(
            (&props as *const EVENT_TRACE_PROPERTIES).cast::<u8>(),
            buf.as_mut_ptr(),
            props_size,
        );
    }
    buf
}

pub(crate) struct EtwCollector {
    name: Vec<u16>,
    trace_handle: CONTROLTRACE_HANDLE,
    open_handle: PROCESSTRACE_HANDLE,
    accumulator: Arc<EtwAccumulator>,
    thread: Option<JoinHandle<()>>,
}

// SAFETY: trace handles are stopped/closed only on Drop after joining the consumer thread.
unsafe impl Send for EtwCollector {}

impl EtwCollector {
    pub fn try_start() -> Option<Self> {
        let mut session_id = 0;
        // SAFETY: Current PID is valid; session_id is a writable DWORD.
        unsafe { ProcessIdToSessionId(std::process::id(), &mut session_id) }.ok()?;
        let mut name = session_name(session_id);
        let mut stop_buf = build_trace_properties(&name);
        // SAFETY: stop_buf holds a valid EVENT_TRACE_PROPERTIES header with trailing name space.
        let stop_err = unsafe {
            ControlTraceW(
                CONTROLTRACE_HANDLE::default(),
                PCWSTR(name.as_ptr()),
                stop_buf.as_mut_ptr().cast(),
                EVENT_TRACE_CONTROL_STOP,
            )
        };
        if stop_err != ERROR_SUCCESS && stop_err != ERROR_WMI_INSTANCE_NOT_FOUND {
            return None;
        }

        let mut start_buf = build_trace_properties(&name);
        let mut trace_handle = CONTROLTRACE_HANDLE::default();
        // SAFETY: start_buf holds valid EVENT_TRACE_PROPERTIES; trace_handle is writable.
        let start_err = unsafe {
            StartTraceW(
                &mut trace_handle,
                PCWSTR(name.as_ptr()),
                start_buf.as_mut_ptr().cast(),
            )
        };
        if start_err != ERROR_SUCCESS {
            return None;
        }

        let accumulator = Arc::new(EtwAccumulator::default());
        accumulator.active.store(true, Ordering::Release);

        let logger_name = PWSTR(name.as_mut_ptr());
        let mut logfile = EVENT_TRACE_LOGFILEW {
            LoggerName: logger_name,
            Context: Arc::as_ptr(&accumulator).cast::<c_void>().cast_mut(),
            ..Default::default()
        };
        logfile.Anonymous1.ProcessTraceMode =
            PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
        logfile.Anonymous2.EventRecordCallback = Some(event_record_callback);

        // SAFETY: name is NUL-terminated and retained by the collector; callback context is an owned Arc.
        let open_handle = unsafe { OpenTraceW(&mut logfile) };
        if open_handle.Value == INVALID_PROCESSTRACE_HANDLE {
            let mut cleanup_buf = build_trace_properties(&name);
            // SAFETY: trace_handle was opened by StartTraceW and is stopped on OpenTraceW failure.
            let _ = unsafe {
                ControlTraceW(
                    trace_handle,
                    PCWSTR(name.as_ptr()),
                    cleanup_buf.as_mut_ptr().cast(),
                    EVENT_TRACE_CONTROL_STOP,
                )
            };
            return None;
        }

        let acc_bg = Arc::clone(&accumulator);
        let thread = thread::Builder::new()
            .name("velt-etw".to_owned())
            .spawn(move || {
                let handles = [open_handle];
                // SAFETY: open_handle is valid and accumulator remains alive until Drop joins this thread.
                let _ = unsafe { ProcessTrace(&handles, None, None) };
                acc_bg.active.store(false, Ordering::Release);
            })
            .ok();

        let Some(thread) = thread else {
            // SAFETY: open_handle and trace_handle are valid and cleaned up on spawn failure.
            unsafe {
                let _ = CloseTrace(open_handle);
                let mut cleanup_buf = build_trace_properties(&name);
                let _ = ControlTraceW(
                    trace_handle,
                    PCWSTR(name.as_ptr()),
                    cleanup_buf.as_mut_ptr().cast(),
                    EVENT_TRACE_CONTROL_STOP,
                );
            }
            return None;
        };

        Some(Self {
            name,
            trace_handle,
            open_handle,
            accumulator,
            thread: Some(thread),
        })
    }

    pub fn is_active(&self) -> bool {
        self.accumulator.active.load(Ordering::Acquire)
    }

    pub fn take_rates(&self, elapsed_secs: f64) -> HashMap<u32, (u64, u64)> {
        self.accumulator.take_rates(elapsed_secs)
    }
}

impl Drop for EtwCollector {
    fn drop(&mut self) {
        self.accumulator.active.store(false, Ordering::Release);
        let mut stop_buf = build_trace_properties(&self.name);
        // SAFETY: trace_handle was started by StartTraceW; stopping unblocks ProcessTrace.
        let _ = unsafe {
            ControlTraceW(
                self.trace_handle,
                PCWSTR(self.name.as_ptr()),
                stop_buf.as_mut_ptr().cast(),
                EVENT_TRACE_CONTROL_STOP,
            )
        };
        if self.open_handle.Value != INVALID_PROCESSTRACE_HANDLE {
            // SAFETY: open_handle was opened by OpenTraceW and is closed once.
            let _ = unsafe { CloseTrace(self.open_handle) };
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_names_and_property_buffers_are_session_scoped() {
        let a = session_name(1);
        let b = session_name(2);
        assert_ne!(a, b);
        assert_eq!(a.last(), Some(&0));
        assert_eq!(
            String::from_utf16_lossy(&a[..a.len() - 1]),
            "VeltKernelTelemetry-1"
        );
        let properties = build_trace_properties(&a);
        assert_eq!(
            properties.len(),
            size_of::<EVENT_TRACE_PROPERTIES>() + a.len() * 2
        );
    }

    #[test]
    fn parses_disk_io_read_and_write_payloads() {
        let mut payload = [0u8; 16];
        payload[8..12].copy_from_slice(&65536u32.to_le_bytes());

        assert_eq!(
            parse_event_payload(&DISK_IO_GUID, 10, 4242, &payload),
            Some(EtwMetricEvent::DiskIo {
                pid: 4242,
                bytes: 65536
            })
        );
        assert_eq!(
            parse_event_payload(&DISK_IO_GUID, 11, 4, &payload),
            Some(EtwMetricEvent::DiskIo {
                pid: 4,
                bytes: 65536
            })
        );
        assert_eq!(
            parse_event_payload(&DISK_IO_GUID, 10, u32::MAX, &payload),
            None
        );
        assert_eq!(parse_event_payload(&DISK_IO_GUID, 12, 4242, &payload), None);
        assert_eq!(
            parse_event_payload(&DISK_IO_GUID, 10, 4242, &payload[..8]),
            None
        );
    }

    #[test]
    fn parses_tcpip_and_udpip_v4_v6_payloads() {
        let mut payload = [0u8; 24];
        payload[0..4].copy_from_slice(&1337u32.to_le_bytes());
        payload[4..8].copy_from_slice(&1460u32.to_le_bytes());

        for guid in [&TCPIP_GUID, &UDP_IP_GUID] {
            for opcode in [10u8, 11, 26, 27] {
                assert_eq!(
                    parse_event_payload(guid, opcode, u32::MAX, &payload),
                    Some(EtwMetricEvent::NetIo {
                        pid: 1337,
                        bytes: 1460
                    })
                );
            }
            assert_eq!(parse_event_payload(guid, 12, 1337, &payload), None);
            assert_eq!(parse_event_payload(guid, 10, 1337, &payload[..7]), None);
        }

        let mut invalid_pid = payload;
        invalid_pid[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            parse_event_payload(&TCPIP_GUID, 10, 100, &invalid_pid),
            None
        );
    }

    #[test]
    fn computes_per_pid_disk_and_net_rates_from_accumulated_bytes() {
        let mut map = HashMap::new();
        map.insert(
            100,
            EtwProcessBytes {
                disk_bytes: 2_000_000,
                net_bytes: 500_000,
            },
        );
        let rates = compute_rates_from_bytes(&map, 2.0);
        assert_eq!(rates.get(&100), Some(&(1_000_000, 250_000)));
        assert!(compute_rates_from_bytes(&map, 0.0).is_empty());
        assert!(compute_rates_from_bytes(&map, -1.0).is_empty());
    }
}
