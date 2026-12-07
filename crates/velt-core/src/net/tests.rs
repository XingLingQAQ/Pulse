use windows::Win32::NetworkManagement::Ndis::{
    IfOperStatusDormant, IfOperStatusDown, IfOperStatusLowerLayerDown, IfOperStatusNotPresent,
    IfOperStatusTesting, IfOperStatusUnknown,
};

use super::*;

fn interface(luid: u64, alias: &str, desc: &str, hardware: bool, rx: u64, tx: u64) -> MIB_IF_ROW2 {
    let mut row = MIB_IF_ROW2 {
        Type: 6,
        OperStatus: IfOperStatusUp,
        InOctets: rx,
        OutOctets: tx,
        ReceiveLinkSpeed: 1_000_000_000,
        TransmitLinkSpeed: 1_000_000_000,
        ..Default::default()
    };
    row.InterfaceLuid.Value = luid;
    row.InterfaceAndOperStatusFlags._bitfield = if hardware { HARDWARE_INTERFACE } else { 0 };
    for (slot, unit) in row.Alias.iter_mut().zip(alias.encode_utf16()) {
        *slot = unit;
    }
    for (slot, unit) in row.Description.iter_mut().zip(desc.encode_utf16()) {
        *slot = unit;
    }
    row
}

#[test]
fn physical_and_virtual_adapters_sort_hardware_first_and_exclude_filters() {
    let mut filter = interface(99, "filter", "Filter", false, 1000, 2000);
    filter.InterfaceAndOperStatusFlags._bitfield = FILTER_INTERFACE;
    let rows = [
        interface(
            10,
            "vEthernet (Hyper-V)",
            "Hyper-V Virtual Adapter",
            false,
            500,
            700,
        ),
        filter,
        interface(20, "WLAN", "Wi-Fi", true, 300, 400),
        interface(15, "", "以太网 🖧\0ignored", true, 100, 200),
    ];
    let adapters = summarize_adapters(&rows);
    assert_eq!(adapters.len(), 3);
    assert_eq!(adapters[0].luid, 20);
    assert_eq!(adapters[0].name, "WLAN");
    assert!(adapters[0].is_hardware);
    assert_eq!(adapters[1].luid, 15);
    assert_eq!(adapters[1].name, "以太网 🖧");
    assert!(adapters[1].is_hardware);
    assert_eq!(adapters[2].luid, 10);
    assert!(!adapters[2].is_hardware);
    assert_eq!(
        (adapters[2].counters.rx_bytes, adapters[2].counters.tx_bytes),
        (500, 700)
    );
}

#[test]
fn loopback_tunnels_and_non_up_interfaces_are_excluded() {
    let mut rows = Vec::new();
    for kind in [IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL] {
        let mut row = interface(1, "excluded", "excluded", true, 1000, 2000);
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
        let mut row = interface(2, "excluded", "excluded", true, 1000, 2000);
        row.OperStatus = status;
        rows.push(row);
    }
    assert!(summarize_adapters(&rows).is_empty());
    rows.push(interface(3, "virtual", "Virtual Adapter", false, 10, 20));
    rows.push(interface(
        4,
        "virtual 2",
        "Virtual Adapter 2",
        false,
        30,
        40,
    ));
    let adapters = summarize_adapters(&rows);
    assert_eq!(adapters.len(), 2);
    assert_eq!(adapters[0].name, "virtual");
    assert_eq!(adapters[1].name, "virtual 2");
}

#[test]
fn empty_and_idle_tables_have_zero_counters() {
    assert!(summarize_adapters(&[]).is_empty());
    let adapters = summarize_adapters(&[interface(5, "idle", "Idle NIC", true, 0, 0)]);
    assert_eq!(adapters.len(), 1);
    assert_eq!(
        (adapters[0].counters.rx_bytes, adapters[0].counters.tx_bytes),
        (0, 0)
    );
    assert_eq!(adapters[0].name, "idle");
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
    let mut row = interface(7, "", "", true, 0, 0);
    row.Description[..4].copy_from_slice(&[0xd800, b'A' as u16, 0, b'B' as u16]);
    assert_eq!(summarize_adapters(&[row])[0].description, "\u{fffd}A");
    row.Description.fill(b'X' as u16);
    assert_eq!(summarize_adapters(&[row])[0].description, "X".repeat(257));
}

#[test]
fn virtual_adapter_keywords_override_hardware_flag() {
    let cases = [
        ("Mihomo", "Mihomo Tunnel"),
        ("Clash", "Clash Meta"),
        ("Tailscale", "Tailscale Tunnel"),
        ("wg0", "WireGuard Tunnel"),
        ("eth0", "Wintun Userspace Tunnel"),
        ("TAP", "TAP-Windows Adapter V9"),
        ("sing-box", "sing-box TUN"),
        ("vEthernet (WSL)", "Hyper-V Virtual Ethernet Adapter"),
        ("VMware Network Adapter VMnet8", "VMware Virtual Ethernet"),
        ("本地连接* 10", "Microsoft Wi-Fi Direct Virtual Adapter"),
        ("Hosted", "Microsoft Hosted Network Virtual Adapter"),
    ];
    let rows: Vec<MIB_IF_ROW2> = cases
        .iter()
        .enumerate()
        .map(|(i, (alias, desc))| interface(100 + i as u64, alias, desc, true, 10, 20))
        .collect();
    let adapters = summarize_adapters(&rows);
    assert_eq!(adapters.len(), cases.len());
    assert!(adapters.iter().all(|a| !a.is_hardware));
}
