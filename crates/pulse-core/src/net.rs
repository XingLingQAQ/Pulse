use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfTable2, IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL, MIB_IF_ROW2,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;

use crate::{CoreError, decode_utf16_nul, win32_error};

const HARDWARE_INTERFACE: u8 = 1;

#[derive(Clone, Copy, Default)]
pub(super) struct NetworkCounters {
    rx_bytes: u64,
    tx_bytes: u64,
}

impl NetworkCounters {
    pub(super) fn rates(&self, previous: Option<&Self>, elapsed_secs: f64) -> (u64, u64) {
        let Some(previous) = previous else {
            return (0, 0);
        };
        if elapsed_secs <= 0.0 {
            return (0, 0);
        }
        (
            (self.rx_bytes.saturating_sub(previous.rx_bytes) as f64 / elapsed_secs) as u64,
            (self.tx_bytes.saturating_sub(previous.tx_bytes) as f64 / elapsed_secs) as u64,
        )
    }
}

pub(super) fn collect() -> Result<(NetworkCounters, String), CoreError> {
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
    let sample = summarize_interfaces(rows);
    // SAFETY: table is owned here, no longer borrowed, and freed exactly once.
    unsafe { FreeMibTable(table.cast()) };
    Ok(sample)
}

fn summarize_interfaces(rows: &[MIB_IF_ROW2]) -> (NetworkCounters, String) {
    let active = rows.iter().filter(|row| {
        row.OperStatus == IfOperStatusUp
            && row.Type != IF_TYPE_SOFTWARE_LOOPBACK
            && row.Type != IF_TYPE_TUNNEL
    });
    let has_hardware = active
        .clone()
        .any(|row| row.InterfaceAndOperStatusFlags._bitfield & HARDWARE_INTERFACE != 0);
    let mut counters = NetworkCounters::default();
    let mut first = None;
    for row in active.filter(|row| {
        !has_hardware || row.InterfaceAndOperStatusFlags._bitfield & HARDWARE_INTERFACE != 0
    }) {
        first.get_or_insert(row);
        counters.rx_bytes = counters.rx_bytes.saturating_add(row.InOctets);
        counters.tx_bytes = counters.tx_bytes.saturating_add(row.OutOctets);
    }
    let name = first.map_or_else(String::new, |row| decode_utf16_nul(&row.Description));
    (counters, name)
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
