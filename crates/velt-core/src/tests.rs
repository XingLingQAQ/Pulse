use std::io;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use super::*;

#[test]
fn optional_port_collection_releases_scratch_and_preserves_default_api()
-> Result<(), Box<dyn std::error::Error>> {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    let mut collector = SystemCollector::new()?;
    let first = collector.collect_with_ports(false)?;
    assert!(first.ports.is_empty());
    assert_eq!(collector.port_buffer.capacity(), 0);
    assert!(!first.processes.is_empty());
    let full = collector.collect()?;
    assert!(
        full.ports
            .iter()
            .any(|p| p.local_port == port && p.pid == std::process::id())
    );
    assert!(collector.port_buffer.capacity() > 0);
    let without_ports = collector.collect_with_ports(false)?;
    assert!(without_ports.ports.is_empty());
    assert_eq!(collector.port_buffer.capacity(), 0);
    let queried = list_listening_ports(&without_ports.processes)?;
    assert!(
        queried
            .iter()
            .any(|p| p.local_port == port && p.pid == std::process::id())
    );
    assert!(
        without_ports
            .processes
            .iter()
            .all(|p| p.name.capacity() == p.name.len()
                && p.window_title.capacity() == p.window_title.len())
    );
    Ok(())
}

#[test]
fn rates_use_elapsed_time_and_all_logical_cpus() {
    let previous = ProcessCounters {
        create_time: 1,
        kernel_time: 4_000_000,
        user_time: 6_000_000,
        read_bytes: 100,
        write_bytes: 200,
    };
    let current = ProcessCounters {
        kernel_time: 8_000_000,
        user_time: 22_000_000,
        read_bytes: 500,
        write_bytes: 800,
        ..previous
    };
    assert_eq!(
        current.rates(Some(&previous), 2.0, 4),
        (25.0, 5.0, 20.0, 500)
    );
    assert_eq!(current.rates(Some(&previous), 0.1, 1).0, 100.0);
}

#[test]
fn first_sample_reused_pids_and_zero_intervals_have_no_rates() {
    let previous = ProcessCounters {
        create_time: 1,
        kernel_time: 50,
        user_time: 50,
        read_bytes: 100,
        write_bytes: 100,
    };
    let reused = ProcessCounters {
        create_time: 2,
        kernel_time: 500_000,
        user_time: 500_000,
        read_bytes: 10_000,
        write_bytes: 10_000,
    };
    assert_eq!(reused.rates(None, 1.0, 1), (0.0, 0.0, 0.0, 0));
    assert_eq!(reused.rates(Some(&previous), 1.0, 1), (0.0, 0.0, 0.0, 0));
    assert_eq!(previous.rates(Some(&previous), 0.0, 1), (0.0, 0.0, 0.0, 0));
}

#[test]
fn counter_regressions_do_not_underflow() {
    let previous = ProcessCounters {
        create_time: 1,
        kernel_time: 50,
        user_time: 50,
        read_bytes: 100,
        write_bytes: 100,
    };
    let current = ProcessCounters {
        kernel_time: 5,
        user_time: 5,
        read_bytes: 10,
        write_bytes: 150,
        ..previous
    };
    assert_eq!(current.rates(Some(&previous), 1.0, 1), (0.0, 0.0, 0.0, 50));
}

#[test]
fn errors_preserve_windows_codes() {
    use windows::core::{Error, HRESULT};
    assert!(matches!(
        win32_error(Error::from_hresult(HRESULT::from_win32(5))),
        CoreError::AccessDenied
    ));
    assert!(matches!(
        win32_error(Error::from_hresult(HRESULT::from_win32(87))),
        CoreError::NotFound
    ));
    assert!(matches!(
        win32_error(Error::from_hresult(HRESULT::from_win32(1168))),
        CoreError::NotFound
    ));
    assert!(matches!(
        win32_error(Error::from_hresult(HRESULT::from_win32(8))),
        CoreError::Win32(8)
    ));
    assert_eq!(
        CoreError::NtStatus(0xc0000004_u32 as i32).to_string(),
        "NTSTATUS 0xC0000004"
    );
    let error: &dyn std::error::Error = &CoreError::AccessDenied;
    assert_eq!(error.to_string(), "Access denied");
}

#[test]
fn refuses_system_and_current_process_termination() {
    for pid in [0, 4, std::process::id()] {
        assert!(matches!(
            terminate_process(pid),
            Err(CoreError::AccessDenied)
        ));
    }
}

#[test]
fn missing_process_returns_not_found() {
    assert!(matches!(
        terminate_process(u32::MAX),
        Err(CoreError::NotFound)
    ));
}

#[test]
fn terminates_only_the_spawned_child() -> Result<(), Box<dyn std::error::Error>> {
    let mut child = Command::new("cmd.exe")
        .args(["/D", "/Q", "/C", "pause"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .spawn()?;
    let result = terminate_process(child.id());
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    assert_eq!(status.code(), Some(1));
    Ok(())
}

#[test]
fn collects_real_windows_snapshots() -> Result<(), Box<dyn std::error::Error>> {
    let mut collector = SystemCollector::new()?;
    let cpu_name = collector.cpu_name.clone();
    let cpu_mhz = collector.cpu_mhz;
    collector.buffer.resize(1, 0);
    let first = collector.collect()?;
    assert_eq!(first.summary.net_rx_bytes_per_sec, 0);
    assert_eq!(first.summary.net_tx_bytes_per_sec, 0);
    assert_eq!(first.summary.disk_total_bytes_per_sec, 0);
    assert_eq!(first.summary.cpu_name, cpu_name);
    assert_eq!(first.summary.cpu_mhz, cpu_mhz);
    assert!(!cpu_name.is_empty());
    assert_eq!(cpu_name, cpu_name.trim());
    assert!(collector.buffer.len() > 1);
    assert!(
        first
            .processes
            .iter()
            .all(|p| p.cpu_percent == 0.0 && p.disk_bytes_per_sec == 0)
    );
    thread::sleep(Duration::from_millis(30));
    collector
        .meta_cache
        .insert((u32::MAX, 1), process::ProcessMeta::default());
    collector
        .meta_cache
        .insert((std::process::id(), -1), process::ProcessMeta::default());
    collector
        .desc_cache
        .insert(Arc::from("exited.exe"), Arc::from("Exited"));
    collector.user_cache.insert(Arc::from("exited-user"));
    let second = collector.collect()?;
    assert!(!collector.meta_cache.contains_key(&(u32::MAX, 1)));
    assert!(!collector.meta_cache.contains_key(&(std::process::id(), -1)));
    assert!(!collector.desc_cache.contains_key("exited.exe"));
    assert!(!collector.user_cache.contains("exited-user"));
    assert!(second.timestamp_ms >= first.timestamp_ms);
    assert_eq!(second.summary.uptime_secs, second.timestamp_ms / 1000);
    assert!(second.summary.logical_cpus > 0);
    assert!(second.summary.memory_total_bytes > 0);
    assert!(second.summary.memory_used_bytes <= second.summary.memory_total_bytes);
    assert!(second.summary.memory_commit_limit_bytes > 0);
    assert!(second.summary.memory_committed_bytes <= second.summary.memory_commit_limit_bytes);
    assert_eq!(second.summary.cpu_name, cpu_name);
    assert_eq!(second.summary.cpu_mhz, cpu_mhz);
    assert_eq!(
        second.summary.disk_total_bytes_per_sec,
        second.processes.iter().fold(0u64, |total, process| {
            total.saturating_add(process.disk_bytes_per_sec)
        })
    );
    assert_eq!(
        second.summary.process_count as usize,
        second.processes.len()
    );
    assert_eq!(
        second.summary.thread_count,
        second.processes.iter().map(|p| p.threads).sum()
    );
    assert_eq!(
        second.summary.handle_count,
        second.processes.iter().map(|p| p.handles).sum()
    );
    assert!(
        second
            .processes
            .iter()
            .all(|p| (0.0..=100.0).contains(&p.cpu_percent))
    );
    let cpu_sum: f32 = second.processes.iter().map(|p| p.cpu_percent).sum();
    assert_eq!(second.summary.total_cpu_percent, cpu_sum.clamp(0.0, 100.0));
    assert!(
        second
            .processes
            .iter()
            .filter(|p| p.pid == 0)
            .all(|p| p.cpu_percent == 0.0)
    );
    let own = second
        .processes
        .iter()
        .find(|p| p.pid == std::process::id())
        .ok_or_else(|| io::Error::other("collector omitted its own process"))?;
    assert_eq!(second.summary.self_private_bytes, own.private_working_set);
    assert!(own.private_working_set > 0);
    assert!(!own.name.is_empty());
    let previous_own = first
        .processes
        .iter()
        .find(|p| p.pid == own.pid)
        .ok_or_else(|| io::Error::other("first snapshot omitted its own process"))?;
    assert!(Arc::ptr_eq(&own.exe_path, &previous_own.exe_path));
    assert!(Arc::ptr_eq(
        &own.file_description,
        &previous_own.file_description
    ));
    assert!(Arc::ptr_eq(&own.user, &previous_own.user));
    Ok(())
}

#[test]
fn collect_uses_cached_cpu_information() -> Result<(), CoreError> {
    let mut collector = SystemCollector::new()?;
    collector.cpu_name = "Cached CPU".to_owned();
    collector.cpu_mhz = 1234;
    for _ in 0..2 {
        let snapshot = collector.collect()?;
        assert_eq!(snapshot.summary.cpu_name, "Cached CPU");
        assert_eq!(snapshot.summary.cpu_mhz, 1234);
    }
    Ok(())
}

#[test]
fn select_network_summary_aggregates_all_or_filters_single_adapter() {
    let adapters = vec![
        NetworkAdapterSample {
            luid: 100,
            name: "以太网".to_owned(),
            description: "Realtek PCIe".to_owned(),
            is_hardware: true,
            rx_bytes_per_sec: 1_200,
            tx_bytes_per_sec: 300,
            link_speed_bps: 1_000_000_000,
        },
        NetworkAdapterSample {
            luid: 200,
            name: "WLAN".to_owned(),
            description: "Intel Wi-Fi 6".to_owned(),
            is_hardware: true,
            rx_bytes_per_sec: 800,
            tx_bytes_per_sec: 500,
            link_speed_bps: 2_400_000_000,
        },
    ];

    assert_eq!(
        select_network_summary(&adapters, None),
        (2_000, 800, "全部网卡 (2)".to_owned(), 2_400_000_000)
    );
    assert_eq!(
        select_network_summary(&adapters[..1], None),
        (1_200, 300, "以太网".to_owned(), 1_000_000_000)
    );
    assert_eq!(
        select_network_summary(&adapters, Some(200)),
        (800, 500, "WLAN".to_owned(), 2_400_000_000)
    );
    assert_eq!(
        select_network_summary(&adapters, Some(999)),
        (0, 0, "所选网卡已断开".to_owned(), 0)
    );
    assert_eq!(select_network_summary(&[], None), (0, 0, String::new(), 0));
}

#[test]
fn disk_active_percent_clamps_idle_time_and_handles_non_finite() {
    assert_eq!(disk::active_percent_from_idle(0.0), 100.0);
    assert_eq!(disk::active_percent_from_idle(100.0), 0.0);
    assert_eq!(disk::active_percent_from_idle(108.5), 0.0);
    assert_eq!(disk::active_percent_from_idle(-4.0), 100.0);
    assert!((disk::active_percent_from_idle(72.5) - 27.5).abs() < 0.001);
    assert_eq!(disk::active_percent_from_idle(f64::NAN), 0.0);
    assert_eq!(disk::active_percent_from_idle(f64::INFINITY), 0.0);
}

#[test]
fn process_disk_rate_uses_read_plus_write_delta_only() {
    let prev = ProcessCounters {
        create_time: 10,
        kernel_time: 0,
        user_time: 0,
        read_bytes: 1_000,
        write_bytes: 2_500,
    };
    let curr = ProcessCounters {
        create_time: 10,
        kernel_time: 0,
        user_time: 0,
        read_bytes: 3_000,
        write_bytes: 6_500,
    };
    let (_, _, _, disk_bps) = curr.rates(Some(&prev), 2.0, 8);
    assert_eq!(disk_bps, (2_000 + 4_000) / 2);
}
