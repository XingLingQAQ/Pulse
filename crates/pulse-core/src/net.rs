use std::collections::HashMap;
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_NOT_ENOUGH_MEMORY};
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetBestInterfaceEx, GetExtendedTcpTable, GetIfTable2, GetPerTcp6ConnectionEStats,
    GetPerTcpConnectionEStats, IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL, MIB_IF_ROW2,
    MIB_TCP_STATE_LISTEN, MIB_TCP6ROW, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID,
    MIB_TCPROW_LH, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, SetPerTcp6ConnectionEStats,
    SetPerTcpConnectionEStats, TCP_ESTATS_DATA_ROD_v0, TCP_ESTATS_DATA_RW_v0,
    TCP_TABLE_OWNER_PID_CONNECTIONS, TcpConnectionEstatsData,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::{
    ADDRESS_FAMILY, AF_INET, AF_INET6, IN_ADDR, IN_ADDR_0, SOCKADDR, SOCKADDR_IN,
};

use crate::{CoreError, decode_utf16_nul, win32_error};

const HARDWARE_INTERFACE: u8 = 1;
const FILTER_INTERFACE: u8 = 2;

/// Adapter names that identify virtual miniports even when Windows reports the hardware flag.
const VIRTUAL_HINTS: [&str; 7] = [
    "vethernet",
    "virtual",
    "wsl",
    "vmware",
    "hyper-v",
    "wi-fi direct",
    "hosted network",
];

/// Whether a link is a physical NIC or a virtual miniport layered on top of one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AdapterKind {
    #[default]
    Physical,
    Virtual,
}

/// One network adapter, with throughput measured independently of every other adapter.
#[derive(Clone, Debug, Default)]
pub struct AdapterSample {
    pub index: u32,
    pub name: String,
    pub kind: AdapterKind,
    pub is_default_route: bool,
    pub link_speed_bps: u64,
    pub rx_bytes_per_sec: u64,
    pub tx_bytes_per_sec: u64,
}

/// System-level network sample: per-adapter rows plus the aggregate across all eligible adapters.
#[derive(Clone, Debug, Default)]
pub struct NetSample {
    pub rx_bytes_per_sec: u64,
    pub tx_bytes_per_sec: u64,
    pub adapters: Vec<AdapterSample>,
}

/// Samples every eligible interface once per tick, keeping a per-adapter counter baseline.
#[derive(Default)]
pub(super) struct NetSampler {
    previous: HashMap<u32, (u64, u64)>,
    next: HashMap<u32, (u64, u64)>,
}

impl NetSampler {
    pub(super) fn sample(&mut self, elapsed_secs: f64) -> Result<NetSample, CoreError> {
        let mut table = std::ptr::null_mut();
        // SAFETY: table is writable; success returns an owned MIB_IF_TABLE2 allocation.
        unsafe { GetIfTable2(&mut table) }
            .ok()
            .map_err(win32_error)?;
        // SAFETY: GetIfTable2 supplies NumEntries aligned rows; the allocation is still live.
        let rows = unsafe {
            std::slice::from_raw_parts(
                std::ptr::addr_of!((*table).Table).cast::<MIB_IF_ROW2>(),
                (*table).NumEntries as usize,
            )
        };
        let best = best_interface_index();
        let sample = summarize_interfaces(rows, best, elapsed_secs, &self.previous, &mut self.next);
        // SAFETY: table is owned here, no longer borrowed, and freed exactly once.
        unsafe { FreeMibTable(table.cast()) };
        std::mem::swap(&mut self.previous, &mut self.next);
        Ok(sample)
    }
}

/// Builds per-adapter rows with their rates and refreshes the baseline map for the next tick.
fn summarize_interfaces(
    rows: &[MIB_IF_ROW2],
    best_index: Option<u32>,
    elapsed_secs: f64,
    previous: &HashMap<u32, (u64, u64)>,
    next: &mut HashMap<u32, (u64, u64)>,
) -> NetSample {
    let mut adapters = Vec::new();
    let mut total_rx = 0u64;
    let mut total_tx = 0u64;
    next.clear();
    for row in rows {
        if !is_eligible(row) {
            continue;
        }
        let index = row.InterfaceIndex;
        next.insert(index, (row.InOctets, row.OutOctets));
        // A newly appearing adapter starts from its own counter, so it adds no phantom burst.
        let (prev_rx, prev_tx) = previous
            .get(&index)
            .copied()
            .unwrap_or((row.InOctets, row.OutOctets));
        let rx = row.InOctets.saturating_sub(prev_rx);
        let tx = row.OutOctets.saturating_sub(prev_tx);
        total_rx = total_rx.saturating_add(rx);
        total_tx = total_tx.saturating_add(tx);
        let name = adapter_name(row);
        adapters.push(AdapterSample {
            kind: adapter_kind(row, &name),
            name,
            index,
            is_default_route: best_index == Some(index),
            link_speed_bps: row.ReceiveLinkSpeed.max(row.TransmitLinkSpeed),
            rx_bytes_per_sec: per_second(rx, elapsed_secs),
            tx_bytes_per_sec: per_second(tx, elapsed_secs),
        });
    }
    if !adapters.iter().any(|a| a.is_default_route)
        && let Some(first) = adapters
            .iter_mut()
            .find(|a| a.kind == AdapterKind::Physical)
    {
        first.is_default_route = true;
    }
    NetSample {
        rx_bytes_per_sec: per_second(total_rx, elapsed_secs),
        tx_bytes_per_sec: per_second(total_tx, elapsed_secs),
        adapters,
    }
}

fn is_eligible(row: &MIB_IF_ROW2) -> bool {
    row.InterfaceIndex != 0
        && row.OperStatus == IfOperStatusUp
        && row.Type != IF_TYPE_SOFTWARE_LOOPBACK
        && row.Type != IF_TYPE_TUNNEL
        && row.InterfaceAndOperStatusFlags._bitfield & FILTER_INTERFACE == 0
}

fn adapter_kind(row: &MIB_IF_ROW2, name: &str) -> AdapterKind {
    let hardware = row.InterfaceAndOperStatusFlags._bitfield & HARDWARE_INTERFACE != 0;
    if hardware && !has_virtual_hint(name) {
        AdapterKind::Physical
    } else {
        AdapterKind::Virtual
    }
}

/// Prefers the connection name ("WLAN", "以太网") users recognise over the driver description.
fn adapter_name(row: &MIB_IF_ROW2) -> String {
    let alias = decode_utf16_nul(&row.Alias);
    if alias.is_empty() {
        decode_utf16_nul(&row.Description)
    } else {
        alias
    }
}

fn has_virtual_hint(name: &str) -> bool {
    let bytes = name.as_bytes();
    VIRTUAL_HINTS.iter().any(|hint| {
        let hint = hint.as_bytes();
        bytes
            .windows(hint.len())
            .any(|window| window.eq_ignore_ascii_case(hint))
    })
}

/// Index of the interface Windows would use for internet traffic; `None` when offline.
fn best_interface_index() -> Option<u32> {
    let destination = SOCKADDR_IN {
        sin_family: ADDRESS_FAMILY(AF_INET.0),
        sin_port: 0,
        // 1.1.1.1 in network byte order; identical under either endianness.
        sin_addr: IN_ADDR {
            S_un: IN_ADDR_0 {
                S_addr: 0x0101_0101,
            },
        },
        sin_zero: [0; 8],
    };
    let mut index = 0u32;
    // SAFETY: destination is a fully initialized AF_INET SOCKADDR_IN and index is writable.
    let status = unsafe {
        GetBestInterfaceEx(
            std::ptr::from_ref(&destination).cast::<SOCKADDR>(),
            &mut index,
        )
    };
    (status == 0 && index != 0).then_some(index)
}

fn per_second(bytes: u64, elapsed_secs: f64) -> u64 {
    if elapsed_secs <= 0.0 {
        return 0;
    }
    (bytes as f64 / elapsed_secs) as u64
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct TcpConnKey {
    pid: u32,
    local_port: u32,
    remote_port: u32,
    local_addr: [u8; 16],
    remote_addr: [u8; 16],
    is_v6: bool,
}

#[derive(Default)]
pub(super) struct ProcessNetTracker {
    buf: Vec<u8>,
    prev_conns: HashMap<TcpConnKey, u64>,
    curr_conns: HashMap<TcpConnKey, u64>,
    rates_by_pid: HashMap<u32, u64>,
}

impl ProcessNetTracker {
    pub(super) fn sample(&mut self, elapsed_secs: f64) -> &HashMap<u32, u64> {
        self.curr_conns.clear();
        self.rates_by_pid.clear();
        let valid_elapsed = elapsed_secs > 0.0;
        let rw_enable = TCP_ESTATS_DATA_RW_v0 {
            EnableCollection: true,
        };

        for family in [AF_INET.0 as u32, AF_INET6.0 as u32] {
            if let Ok(len) = query_tcp_connections(&mut self.buf, family) {
                let data = &self.buf[..len];
                if family == AF_INET.0 as u32 {
                    Self::collect_v4(
                        data,
                        &rw_enable,
                        &self.prev_conns,
                        &mut self.curr_conns,
                        &mut self.rates_by_pid,
                        valid_elapsed,
                    );
                } else {
                    Self::collect_v6(
                        data,
                        &rw_enable,
                        &self.prev_conns,
                        &mut self.curr_conns,
                        &mut self.rates_by_pid,
                        valid_elapsed,
                    );
                }
            }
        }

        if valid_elapsed {
            for rate in self.rates_by_pid.values_mut() {
                *rate = (*rate as f64 / elapsed_secs) as u64;
            }
        } else {
            self.rates_by_pid.clear();
        }
        std::mem::swap(&mut self.prev_conns, &mut self.curr_conns);
        &self.rates_by_pid
    }

    fn collect_v4(
        data: &[u8],
        rw_enable: &TCP_ESTATS_DATA_RW_v0,
        prev_conns: &HashMap<TcpConnKey, u64>,
        curr_conns: &mut HashMap<TcpConnKey, u64>,
        bytes_by_pid: &mut HashMap<u32, u64>,
        accumulate: bool,
    ) {
        if data.len() < size_of::<u32>() {
            return;
        }
        let count = u32::from_ne_bytes([data[0], data[1], data[2], data[3]]) as usize;
        let header = std::mem::offset_of!(MIB_TCPTABLE_OWNER_PID, table);
        let row_size = size_of::<MIB_TCPROW_OWNER_PID>();
        let Some(needed) = count
            .checked_mul(row_size)
            .and_then(|n| header.checked_add(n))
        else {
            return;
        };
        if data.len() < needed {
            return;
        }
        for i in 0..count {
            // SAFETY: bounds checked above; read_unaligned handles any alignment.
            let row = unsafe {
                data.as_ptr()
                    .add(header + i * row_size)
                    .cast::<MIB_TCPROW_OWNER_PID>()
                    .read_unaligned()
            };
            if row.dwState == MIB_TCP_STATE_LISTEN.0 as u32 || row.dwOwningPid == 0 {
                continue;
            }
            let mut tcp_row = MIB_TCPROW_LH::default();
            tcp_row.Anonymous.dwState = row.dwState;
            tcp_row.dwLocalAddr = row.dwLocalAddr;
            tcp_row.dwLocalPort = row.dwLocalPort;
            tcp_row.dwRemoteAddr = row.dwRemoteAddr;
            tcp_row.dwRemotePort = row.dwRemotePort;

            let mut rw = TCP_ESTATS_DATA_RW_v0::default();
            let mut rod = TCP_ESTATS_DATA_ROD_v0::default();
            // SAFETY: tcp_row, rw, and rod are valid stack structs sized to their exact types.
            let status = unsafe {
                GetPerTcpConnectionEStats(
                    &tcp_row,
                    TcpConnectionEstatsData,
                    Some(std::slice::from_raw_parts_mut(
                        (&mut rw as *mut TCP_ESTATS_DATA_RW_v0).cast::<u8>(),
                        size_of::<TCP_ESTATS_DATA_RW_v0>(),
                    )),
                    0,
                    None,
                    0,
                    Some(std::slice::from_raw_parts_mut(
                        (&mut rod as *mut TCP_ESTATS_DATA_ROD_v0).cast::<u8>(),
                        size_of::<TCP_ESTATS_DATA_ROD_v0>(),
                    )),
                    0,
                )
            };
            if status != 0 {
                continue;
            }
            if !rw.EnableCollection {
                // SAFETY: enables per-connection EStats data collection; ignores access denied gracefully.
                let _ = unsafe {
                    SetPerTcpConnectionEStats(
                        &tcp_row,
                        TcpConnectionEstatsData,
                        std::slice::from_raw_parts(
                            (rw_enable as *const TCP_ESTATS_DATA_RW_v0).cast::<u8>(),
                            size_of::<TCP_ESTATS_DATA_RW_v0>(),
                        ),
                        0,
                        0,
                    )
                };
                continue;
            }

            let mut la = [0u8; 16];
            la[..4].copy_from_slice(&row.dwLocalAddr.to_ne_bytes());
            let mut ra = [0u8; 16];
            ra[..4].copy_from_slice(&row.dwRemoteAddr.to_ne_bytes());
            let key = TcpConnKey {
                pid: row.dwOwningPid,
                local_port: row.dwLocalPort,
                remote_port: row.dwRemotePort,
                local_addr: la,
                remote_addr: ra,
                is_v6: false,
            };
            let total = rod.DataBytesIn.saturating_add(rod.DataBytesOut);
            if accumulate && let Some(&prev) = prev_conns.get(&key) {
                let delta = total.saturating_sub(prev);
                if delta > 0 {
                    *bytes_by_pid.entry(row.dwOwningPid).or_insert(0) += delta;
                }
            }
            curr_conns.insert(key, total);
        }
    }

    fn collect_v6(
        data: &[u8],
        rw_enable: &TCP_ESTATS_DATA_RW_v0,
        prev_conns: &HashMap<TcpConnKey, u64>,
        curr_conns: &mut HashMap<TcpConnKey, u64>,
        bytes_by_pid: &mut HashMap<u32, u64>,
        accumulate: bool,
    ) {
        if data.len() < size_of::<u32>() {
            return;
        }
        let count = u32::from_ne_bytes([data[0], data[1], data[2], data[3]]) as usize;
        let header = std::mem::offset_of!(MIB_TCP6TABLE_OWNER_PID, table);
        let row_size = size_of::<MIB_TCP6ROW_OWNER_PID>();
        let Some(needed) = count
            .checked_mul(row_size)
            .and_then(|n| header.checked_add(n))
        else {
            return;
        };
        if data.len() < needed {
            return;
        }
        for i in 0..count {
            // SAFETY: bounds checked above; read_unaligned handles any alignment.
            let row = unsafe {
                data.as_ptr()
                    .add(header + i * row_size)
                    .cast::<MIB_TCP6ROW_OWNER_PID>()
                    .read_unaligned()
            };
            if row.dwState == MIB_TCP_STATE_LISTEN.0 as u32 || row.dwOwningPid == 0 {
                continue;
            }
            let mut tcp_row = MIB_TCP6ROW {
                State: windows::Win32::NetworkManagement::IpHelper::MIB_TCP_STATE(
                    row.dwState as i32,
                ),
                ..Default::default()
            };
            tcp_row.LocalAddr.u.Byte = row.ucLocalAddr;
            tcp_row.dwLocalScopeId = row.dwLocalScopeId;
            tcp_row.dwLocalPort = row.dwLocalPort;
            tcp_row.RemoteAddr.u.Byte = row.ucRemoteAddr;
            tcp_row.dwRemoteScopeId = row.dwRemoteScopeId;
            tcp_row.dwRemotePort = row.dwRemotePort;

            let mut rw = TCP_ESTATS_DATA_RW_v0::default();
            let mut rod = TCP_ESTATS_DATA_ROD_v0::default();
            // SAFETY: tcp_row, rw, and rod are valid stack structs sized to their exact types.
            let status = unsafe {
                GetPerTcp6ConnectionEStats(
                    &tcp_row,
                    TcpConnectionEstatsData,
                    Some(std::slice::from_raw_parts_mut(
                        (&mut rw as *mut TCP_ESTATS_DATA_RW_v0).cast::<u8>(),
                        size_of::<TCP_ESTATS_DATA_RW_v0>(),
                    )),
                    0,
                    None,
                    0,
                    Some(std::slice::from_raw_parts_mut(
                        (&mut rod as *mut TCP_ESTATS_DATA_ROD_v0).cast::<u8>(),
                        size_of::<TCP_ESTATS_DATA_ROD_v0>(),
                    )),
                    0,
                )
            };
            if status != 0 {
                continue;
            }
            if !rw.EnableCollection {
                // SAFETY: enables per-connection EStats data collection; ignores access denied gracefully.
                let _ = unsafe {
                    SetPerTcp6ConnectionEStats(
                        &tcp_row,
                        TcpConnectionEstatsData,
                        std::slice::from_raw_parts(
                            (rw_enable as *const TCP_ESTATS_DATA_RW_v0).cast::<u8>(),
                            size_of::<TCP_ESTATS_DATA_RW_v0>(),
                        ),
                        0,
                        0,
                    )
                };
                continue;
            }

            let key = TcpConnKey {
                pid: row.dwOwningPid,
                local_port: row.dwLocalPort,
                remote_port: row.dwRemotePort,
                local_addr: row.ucLocalAddr,
                remote_addr: row.ucRemoteAddr,
                is_v6: true,
            };
            let total = rod.DataBytesIn.saturating_add(rod.DataBytesOut);
            if accumulate && let Some(&prev) = prev_conns.get(&key) {
                let delta = total.saturating_sub(prev);
                if delta > 0 {
                    *bytes_by_pid.entry(row.dwOwningPid).or_insert(0) += delta;
                }
            }
            curr_conns.insert(key, total);
        }
    }
}

fn query_tcp_connections(buffer: &mut Vec<u8>, family: u32) -> Result<usize, CoreError> {
    loop {
        let mut length =
            u32::try_from(buffer.len()).map_err(|_| CoreError::Win32(ERROR_NOT_ENOUGH_MEMORY.0))?;
        let ptr = if buffer.is_empty() {
            None
        } else {
            Some(buffer.as_mut_ptr().cast())
        };
        // SAFETY: buffer and length are writable; TCP_TABLE_OWNER_PID_CONNECTIONS matches AF_INET/AF_INET6.
        let status = unsafe {
            GetExtendedTcpTable(
                ptr,
                &mut length,
                false,
                family,
                TCP_TABLE_OWNER_PID_CONNECTIONS,
                0,
            )
        };
        if status == 0 {
            return Ok(length as usize);
        }
        if status == ERROR_INSUFFICIENT_BUFFER.0 {
            buffer.resize(length as usize, 0);
            continue;
        }
        return Err(CoreError::Win32(status));
    }
}

#[link(name = "dnsapi")]
unsafe extern "system" {
    fn DnsFlushResolverCache() -> i32;
}

pub fn flush_dns_cache() -> Result<(), CoreError> {
    // SAFETY: DnsFlushResolverCache takes no arguments and returns nonzero BOOL on success.
    if unsafe { DnsFlushResolverCache() } != 0 {
        Ok(())
    } else {
        Err(CoreError::Win32(5))
    }
}

#[cfg(test)]
mod tests;
