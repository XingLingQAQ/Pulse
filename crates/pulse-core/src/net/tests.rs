use windows::Win32::NetworkManagement::Ndis::{
    IfOperStatusDormant, IfOperStatusDown, IfOperStatusLowerLayerDown, IfOperStatusNotPresent,
    IfOperStatusTesting, IfOperStatusUnknown,
};

use super::*;

fn interface(name: &str, hardware: bool, rx: u64, tx: u64) -> MIB_IF_ROW2 {
    let mut row = MIB_IF_ROW2 {
        Type: 6,
        OperStatus: IfOperStatusUp,
        InOctets: rx,
        OutOctets: tx,
        ..Default::default()
    };
    row.InterfaceAndOperStatusFlags._bitfield = if hardware { HARDWARE_INTERFACE } else { 0 };
    for (slot, unit) in row.Description.iter_mut().zip(name.encode_utf16()) {
        *slot = unit;
    }
    row
}

#[test]
fn physical_and_virtual_adapters_count_while_filters_are_excluded() {
    let mut filter = interface("filter", false, 1000, 2000);
    filter.InterfaceAndOperStatusFlags._bitfield = FILTER_INTERFACE;
    let rows = [
        interface("vEthernet (Hyper-V)", false, 500, 700),
        filter,
        interface("以太网 🖧\0ignored", true, 100, 200),
        interface("Wi-Fi", true, 300, 400),
    ];
    let (counters, name) = summarize_interfaces(&rows);
    assert_eq!((counters.rx_bytes, counters.tx_bytes), (900, 1300));
    assert_eq!(name, "以太网 🖧");
}

#[test]
fn loopback_tunnels_and_non_up_interfaces_are_excluded() {
    let mut rows = Vec::new();
    for kind in [IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL] {
        let mut row = interface("excluded", true, 1000, 2000);
        row.Type = kind;
        rows.push(row);
    }
    for status in [
        IfOperStatusDormant,
        IfOperStatusDown,
        IfOperStatusLowerLayerDown,
        IfOperStatusNotPresent,
        IfOperStatusTesting,
        IfOperStatusUnknown,
    ] {
        let mut row = interface("excluded", true, 1000, 2000);
        row.OperStatus = status;
        rows.push(row);
    }
    let (counters, name) = summarize_interfaces(&rows);
    assert_eq!((counters.rx_bytes, counters.tx_bytes), (0, 0));
    assert!(name.is_empty());
    rows.push(interface("virtual", false, 10, 20));
    rows.push(interface("virtual 2", false, 30, 40));
    let (counters, name) = summarize_interfaces(&rows);
    assert_eq!((counters.rx_bytes, counters.tx_bytes), (40, 60));
    assert_eq!(name, "virtual");
}

#[test]
fn empty_and_idle_tables_have_zero_counters() {
    let (counters, name) = summarize_interfaces(&[]);
    assert_eq!((counters.rx_bytes, counters.tx_bytes), (0, 0));
    assert!(name.is_empty());
    let (counters, name) = summarize_interfaces(&[interface("idle", true, 0, 0)]);
    assert_eq!((counters.rx_bytes, counters.tx_bytes), (0, 0));
    assert_eq!(name, "idle");
}

#[test]
fn interface_totals_saturate() {
    let (counters, _) = summarize_interfaces(&[
        interface("one", true, u64::MAX, u64::MAX - 1),
        interface("two", true, 1, 2),
    ]);
    assert_eq!(counters.rx_bytes, u64::MAX);
    assert_eq!(counters.tx_bytes, u64::MAX);
}

#[test]
fn network_rates_use_elapsed_time_and_counter_differences() {
    let previous = NetworkCounters {
        rx_bytes: 100,
        tx_bytes: 200,
    };
    let current = NetworkCounters {
        rx_bytes: 500,
        tx_bytes: 1000,
    };
    assert_eq!(current.rates(Some(&previous), 2.0), (200, 400));
    assert_eq!(current.rates(Some(&previous), 0.5), (800, 1600));
    assert_eq!(current.rates(Some(&current), 1.0), (0, 0));
}

#[test]
fn first_sample_and_nonpositive_intervals_have_zero_network_rates() {
    let counters = NetworkCounters {
        rx_bytes: 100,
        tx_bytes: 200,
    };
    assert_eq!(counters.rates(None, 1.0), (0, 0));
    for elapsed in [0.0, -1.0] {
        assert_eq!(
            counters.rates(Some(&NetworkCounters::default()), elapsed),
            (0, 0)
        );
    }
}

#[test]
fn counter_resets_saturate_each_direction_independently() {
    let previous = NetworkCounters {
        rx_bytes: 100,
        tx_bytes: 200,
    };
    let current = NetworkCounters {
        rx_bytes: 10,
        tx_bytes: 300,
    };
    assert_eq!(current.rates(Some(&previous), 1.0), (0, 100));
    assert_eq!(previous.rates(Some(&current), 1.0), (90, 0));
}

#[test]
fn adapter_description_replaces_invalid_utf16_and_handles_full_buffers() {
    let mut row = interface("", true, 0, 0);
    row.Description[..4].copy_from_slice(&[0xd800, b'A' as u16, 0, b'B' as u16]);
    assert_eq!(summarize_interfaces(&[row]).1, "\u{fffd}A");
    row.Description.fill(b'X' as u16);
    assert_eq!(summarize_interfaces(&[row]).1, "X".repeat(257));
}
