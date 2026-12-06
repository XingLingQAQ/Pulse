use std::collections::HashMap;

use windows::Win32::NetworkManagement::Ndis::{
    IfOperStatusDormant, IfOperStatusDown, IfOperStatusLowerLayerDown, IfOperStatusNotPresent,
    IfOperStatusTesting, IfOperStatusUnknown,
};

use super::*;

const ETHERNET: u32 = 6;

fn interface(index: u32, alias: &str, description: &str, hardware: bool) -> MIB_IF_ROW2 {
    let mut row = MIB_IF_ROW2 {
        Type: ETHERNET,
        OperStatus: IfOperStatusUp,
        InterfaceIndex: index,
        ReceiveLinkSpeed: 1_000_000_000,
        TransmitLinkSpeed: 2_500_000_000,
        ..Default::default()
    };
    row.InterfaceAndOperStatusFlags._bitfield = if hardware { HARDWARE_INTERFACE } else { 0 };
    for (slot, unit) in row.Alias.iter_mut().zip(alias.encode_utf16()) {
        *slot = unit;
    }
    for (slot, unit) in row.Description.iter_mut().zip(description.encode_utf16()) {
        *slot = unit;
    }
    row
}

fn sampled(
    rows: &[MIB_IF_ROW2],
    best: Option<u32>,
    elapsed: f64,
    previous: &HashMap<u32, (u64, u64)>,
) -> (NetSample, HashMap<u32, (u64, u64)>) {
    let mut next = HashMap::new();
    let sample = summarize_interfaces(rows, best, elapsed, previous, &mut next);
    (sample, next)
}

#[test]
fn physical_and_virtual_adapters_are_listed_while_filters_are_excluded() {
    let mut filter = interface(9, "filter", "QoS Packet Scheduler", false);
    filter.InterfaceAndOperStatusFlags._bitfield = FILTER_INTERFACE;
    let rows = [
        interface(1, "以太网", "Realtek Gaming 2.5GbE", true),
        interface(2, "WLAN", "Intel Wi-Fi 6E AX211", true),
        interface(
            3,
            "vEthernet (WSL)",
            "Hyper-V Virtual Ethernet Adapter",
            false,
        ),
        filter,
    ];

    let (sample, next) = sampled(&rows, Some(1), 1.0, &HashMap::new());

    assert_eq!(sample.adapters.len(), 3);
    assert_eq!(next.len(), 3);
    assert_eq!(
        sample
            .adapters
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>(),
        ["以太网", "WLAN", "vEthernet (WSL)"]
    );
    assert_eq!(sample.adapters[2].kind, AdapterKind::Virtual);
    assert_eq!(sample.adapters[0].kind, AdapterKind::Physical);
}

#[test]
fn loopback_tunnels_and_non_up_interfaces_are_excluded() {
    let mut rows = Vec::new();
    for kind in [IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL] {
        let mut row = interface(1, "excluded", "excluded", true);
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
        let mut row = interface(2, "excluded", "excluded", true);
        row.OperStatus = status;
        rows.push(row);
    }
    let mut zero_index = interface(0, "excluded", "excluded", true);
    zero_index.Type = ETHERNET;
    rows.push(zero_index);

    let (sample, next) = sampled(&rows, None, 1.0, &HashMap::new());

    assert!(sample.adapters.is_empty());
    assert!(next.is_empty());
    assert_eq!((sample.rx_bytes_per_sec, sample.tx_bytes_per_sec), (0, 0));
}

#[test]
fn each_adapter_is_rated_from_its_own_baseline() {
    let mut ethernet = interface(1, "以太网", "Realtek", true);
    ethernet.InOctets = 1_100;
    ethernet.OutOctets = 1_400;
    let mut wlan = interface(2, "WLAN", "Intel", true);
    wlan.InOctets = 50;
    wlan.OutOctets = 90;
    let previous = HashMap::from([(1, (100, 200)), (2, (10, 30))]);

    let (sample, _) = sampled(&[ethernet, wlan], Some(1), 2.0, &previous);

    assert_eq!(sample.adapters[0].rx_bytes_per_sec, 500);
    assert_eq!(sample.adapters[0].tx_bytes_per_sec, 600);
    assert_eq!(sample.adapters[1].rx_bytes_per_sec, 20);
    assert_eq!(sample.adapters[1].tx_bytes_per_sec, 30);
    assert_eq!(sample.rx_bytes_per_sec, 520);
    assert_eq!(sample.tx_bytes_per_sec, 630);
}

#[test]
fn newly_plugged_adapter_does_not_report_a_lifetime_burst() {
    let mut fresh = interface(7, "USB 网卡", "USB Ethernet", true);
    fresh.InOctets = 900_000_000;
    fresh.OutOctets = 800_000_000;

    let (sample, next) = sampled(&[fresh], Some(7), 1.0, &HashMap::new());

    assert_eq!(sample.adapters[0].rx_bytes_per_sec, 0);
    assert_eq!(sample.adapters[0].tx_bytes_per_sec, 0);
    assert_eq!(next.get(&7).copied(), Some((900_000_000, 800_000_000)));
}

#[test]
fn unplugged_adapter_drops_out_of_the_baseline_map() {
    let rows = [interface(1, "以太网", "Realtek", true)];
    let previous = HashMap::from([(1, (0, 0)), (2, (0, 0))]);

    let (_, next) = sampled(&rows, None, 1.0, &previous);

    assert_eq!(next.len(), 1);
    assert!(next.contains_key(&1));
}

#[test]
fn zero_or_negative_elapsed_yields_zero_rates() {
    let mut ethernet = interface(1, "以太网", "Realtek", true);
    ethernet.InOctets = 1_000;
    let previous = HashMap::from([(1, (0, 0))]);

    for elapsed in [0.0, -1.0] {
        let (sample, _) = sampled(&[ethernet], None, elapsed, &previous);
        assert_eq!(sample.adapters[0].rx_bytes_per_sec, 0);
        assert_eq!(sample.rx_bytes_per_sec, 0);
    }
}

#[test]
fn counter_resets_saturate_per_direction() {
    let mut ethernet = interface(1, "以太网", "Realtek", true);
    ethernet.InOctets = 10;
    ethernet.OutOctets = 300;
    let previous = HashMap::from([(1, (100, 200))]);

    let (sample, _) = sampled(&[ethernet], None, 1.0, &previous);

    assert_eq!(sample.adapters[0].rx_bytes_per_sec, 0);
    assert_eq!(sample.adapters[0].tx_bytes_per_sec, 100);
}

#[test]
fn default_route_marks_the_best_interface_and_falls_back_to_first_physical() {
    let rows = [
        interface(1, "vEthernet (Default Switch)", "Hyper-V", false),
        interface(2, "以太网", "Realtek", true),
        interface(3, "WLAN", "Intel", true),
    ];

    let (sample, _) = sampled(&rows, Some(3), 1.0, &HashMap::new());
    assert!(sample.adapters[2].is_default_route);
    assert!(!sample.adapters[1].is_default_route);

    let (fallback, _) = sampled(&rows, None, 1.0, &HashMap::new());
    assert!(fallback.adapters[1].is_default_route);
    assert!(!fallback.adapters[0].is_default_route);
}

#[test]
fn virtual_miniports_are_detected_by_name_even_with_the_hardware_flag() {
    let rows = [
        interface(1, "Microsoft Wi-Fi Direct Virtual Adapter", "Virtual", true),
        interface(2, "vEthernet (WSL)", "Hyper-V", true),
        interface(3, "以太网", "Realtek", true),
    ];

    let (sample, _) = sampled(&rows, None, 1.0, &HashMap::new());

    assert_eq!(sample.adapters[0].kind, AdapterKind::Virtual);
    assert_eq!(sample.adapters[1].kind, AdapterKind::Virtual);
    assert_eq!(sample.adapters[2].kind, AdapterKind::Physical);
}

#[test]
fn alias_wins_over_description_and_link_speed_takes_the_faster_direction() {
    let with_alias = interface(1, "WLAN", "Intel Wi-Fi 6E AX211", true);
    let mut without_alias = interface(2, "", "Realtek Gaming 2.5GbE", true);
    without_alias.TransmitLinkSpeed = 4_000_000_000;

    let (sample, _) = sampled(&[with_alias, without_alias], None, 1.0, &HashMap::new());

    assert_eq!(sample.adapters[0].name, "WLAN");
    assert_eq!(sample.adapters[1].name, "Realtek Gaming 2.5GbE");
    assert_eq!(sample.adapters[0].link_speed_bps, 2_500_000_000);
    assert_eq!(sample.adapters[1].link_speed_bps, 4_000_000_000);
}

#[test]
fn totals_saturate_instead_of_overflowing() {
    let mut first = interface(1, "a", "a", true);
    first.InOctets = u64::MAX;
    let mut second = interface(2, "b", "b", true);
    second.InOctets = 10;
    let previous = HashMap::from([(1, (0, 0)), (2, (0, 0))]);

    let (sample, _) = sampled(&[first, second], None, 1.0, &previous);

    assert_eq!(sample.rx_bytes_per_sec, u64::MAX);
}

#[test]
fn adapter_description_replaces_invalid_utf16_and_handles_full_buffers() {
    let mut row = interface(1, "", "", true);
    row.Alias[..4].copy_from_slice(&[0xd800, b'A' as u16, 0, b'B' as u16]);
    assert_eq!(
        summarize_interfaces(&[row], None, 1.0, &HashMap::new(), &mut HashMap::new()).adapters[0]
            .name,
        "\u{fffd}A"
    );
    row.Alias.fill(b'X' as u16);
    assert_eq!(
        summarize_interfaces(&[row], None, 1.0, &HashMap::new(), &mut HashMap::new()).adapters[0]
            .name
            .len(),
        257
    );
}

#[test]
fn empty_table_yields_an_empty_sample() {
    let (sample, next) = sampled(&[], None, 1.0, &HashMap::new());

    assert!(sample.adapters.is_empty());
    assert!(next.is_empty());
    assert_eq!(sample.rx_bytes_per_sec, 0);
}
