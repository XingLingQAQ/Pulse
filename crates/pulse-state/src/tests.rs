use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use pulse_core::SystemSummary;

use super::*;

#[test]
fn ring_copy_reuses_caller_storage_and_preserves_wrapped_order() {
    let mut ring = RingBuffer::<3>::new();
    let mut values = [0.0; 3];
    assert!(ring.copy_values(&mut values).is_empty());
    for value in [1.0, 2.0, 3.0, 4.0] {
        ring.push(value);
    }
    assert_eq!(ring.copy_values(&mut values), &[2.0, 3.0, 4.0]);
    assert!(RingBuffer::<0>::new().copy_values(&mut []).is_empty());
}

#[test]
fn taking_publication_transfers_ownership_and_releases_previous_snapshot() {
    let shared = SharedSnapshot::new();
    shared.publish(snapshot(vec![process(1, "first", 1, 1.0)]));
    let first = shared.take().unwrap();
    let previous = Arc::downgrade(&first);
    assert_eq!(Arc::strong_count(&first), 1);
    assert!(shared.load().is_none());
    let mut app = AppState::new();
    app.apply_snapshot(first);
    shared.publish(snapshot(vec![process(1, "second", 2, 2.0)]));
    app.apply_snapshot(shared.take().unwrap());
    assert!(previous.upgrade().is_none());
    assert_eq!(Arc::strong_count(app.latest.as_ref().unwrap()), 1);
}

#[test]
fn collector_demand_changes_wake_worker_and_drop_ports() -> Result<(), Box<dyn std::error::Error>> {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    let shared = SharedSnapshot::new();
    let (tx, rx) = mpsc::channel();
    let mut collector = CollectorLoop::start_with_ports(
        shared.clone(),
        60_000,
        false,
        Box::new(move || {
            let _ = tx.send(());
        }),
    )?;
    rx.recv_timeout(Duration::from_secs(10))?;
    assert!(shared.take().unwrap().ports.is_empty());
    collector.set_collect_ports(true);
    rx.recv_timeout(Duration::from_secs(10))?;
    assert!(
        shared
            .take()
            .unwrap()
            .ports
            .iter()
            .any(|p| p.local_port == port && p.pid == std::process::id())
    );
    collector.set_collect_ports(false);
    rx.recv_timeout(Duration::from_secs(10))?;
    assert!(shared.take().unwrap().ports.is_empty());
    collector.refresh();
    rx.recv_timeout(Duration::from_secs(10))?;
    assert!(shared.take().unwrap().ports.is_empty());
    collector.stop();
    Ok(())
}

#[test]
fn detail_indices_preserve_sorting_filtering_and_shared_row_strings() {
    let mut app = state(vec![
        process(1, "zebra", 30, 1.0),
        process(2, "Beta", 20, 3.0),
        process(3, "alpha", 10, 2.0),
    ]);
    for (sort, expected) in [
        (SortColumn::Memory, vec![0, 1, 2]),
        (SortColumn::Cpu, vec![1, 2, 0]),
        (SortColumn::Name, vec![2, 1, 0]),
    ] {
        app.sort = sort;
        assert_eq!(app.visible_detail_indices(), expected);
        let rows = app.visible_detail_rows();
        let snap = app.latest.as_ref().unwrap();
        for (row, index) in rows.iter().zip(expected) {
            assert_eq!(row.pid, snap.processes[index].pid);
            assert!(Arc::ptr_eq(&row.exe_path, &snap.processes[index].exe_path));
            assert!(Arc::ptr_eq(
                &row.desc,
                &snap.processes[index].file_description
            ));
            assert!(Arc::ptr_eq(&row.user, &snap.processes[index].user));
        }
    }
    app.search_query = "beta".to_owned();
    assert_eq!(app.visible_detail_indices(), vec![1]);
}

fn process(pid: u32, name: &str, memory: u64, cpu: f32) -> ProcessSample {
    ProcessSample {
        pid,
        ppid: pid / 2,
        name: name.to_owned(),
        group: ProcessGroup::App,
        cpu_percent: cpu,
        private_working_set: memory,
        disk_bytes_per_sec: 10,
        net_bps: 0,
        threads: 2,
        handles: 3,
        priority_base: 8,
        is_suspended: false,
        session_id: 1,
        commit_bytes: memory,
        kernel_percent: cpu * 0.25,
        user_percent: cpu * 0.75,
        read_total_bytes: 100,
        write_total_bytes: 50,
        create_time: 1000,
        exe_path: format!("C:\\App\\{name}").into(),
        file_description: format!("{name} Desc").into(),
        window_title: String::new(),
        subprocess_role: String::new(),
        user: "Tester".into(),
        arch: "x64".to_owned(),
        integrity: "中".to_owned(),
        is_efficiency_mode: false,
        is_hung: false,
        gpu_percent: 0.0,
    }
}

fn snapshot(processes: Vec<ProcessSample>) -> SystemSnapshot {
    SystemSnapshot {
        timestamp_ms: 1000,
        summary: SystemSummary {
            total_cpu_percent: 25.0,
            memory_used_bytes: 256,
            memory_total_bytes: 1024,
            disk_total_bytes_per_sec: 1_572_864,
            net_rx_bytes_per_sec: 262_144,
            net_tx_bytes_per_sec: 524_288,
            ..Default::default()
        },
        processes,
        ports: Vec::new(),
    }
}

fn state(processes: Vec<ProcessSample>) -> AppState {
    let mut state = AppState::new();
    state.apply_snapshot(Arc::new(snapshot(processes)));
    state
}

fn pids(state: &AppState) -> Vec<u32> {
    state.visible_rows().iter().map(|row| row.pid).collect()
}

fn port(pid: u32, name: &str, local_port: u16) -> ListeningPort {
    ListeningPort {
        protocol: pulse_core::PortProtocol::Tcp,
        local_addr: "127.0.0.1".to_owned(),
        local_port,
        pid,
        process_name: name.to_owned(),
        state: "LISTENING",
    }
}

fn tree_process(pid: u32, ppid: u32, name: &str, memory: u64, cpu: f32) -> ProcessSample {
    let mut process = process(pid, name, memory, cpu);
    process.ppid = ppid;
    process
}

fn tree_positions(state: &AppState) -> Vec<(u32, u16)> {
    state
        .visible_rows()
        .into_iter()
        .map(|row| (row.pid, row.depth))
        .collect()
}

#[test]
fn process_rows_share_metadata_with_snapshots_and_clones() {
    let sample = process(10, "browser.exe", 1024, 1.0);
    let row = ProcessRow::from(&sample);
    let cloned = row.clone();
    assert!(Arc::ptr_eq(&sample.exe_path, &row.exe_path));
    assert!(Arc::ptr_eq(&sample.file_description, &row.desc));
    assert!(Arc::ptr_eq(&sample.user, &row.user));
    assert!(Arc::ptr_eq(&cloned.exe_path, &row.exe_path));
    assert!(Arc::ptr_eq(&cloned.desc, &row.desc));
    assert!(Arc::ptr_eq(&cloned.user, &row.user));
}

#[test]
fn primary_port_uses_each_pids_minimum_and_survives_aggregation() {
    let mut snapshot = snapshot(vec![
        process(10, "Editor", 10, 1.0),
        process(20, "EDITOR", 30, 1.0),
        process(30, "editor", 20, 1.0),
        process(40, "Other", 40, 1.0),
    ]);
    snapshot.ports = vec![
        port(10, "Editor", 8080),
        port(10, "Editor", 443),
        port(30, "editor", 80),
        port(999, "missing", 1),
    ];
    let mut state = AppState::new();
    state.apply_snapshot(Arc::new(snapshot));
    let rows = state.visible_rows();
    assert_eq!((rows[0].pid, rows[0].primary_port), (20, Some(80)));
    assert_eq!((rows[1].pid, rows[1].primary_port), (40, None));
    state.mode = ViewMode::Pro;
    let mut values: Vec<_> = state
        .visible_rows()
        .iter()
        .map(|row| (row.pid, row.primary_port))
        .collect();
    values.sort_unstable();
    assert_eq!(
        values,
        vec![(10, Some(443)), (20, None), (30, Some(80)), (40, None)]
    );
    let mut next = state.latest.as_ref().unwrap().as_ref().clone();
    next.ports.clear();
    state.apply_snapshot(Arc::new(next));
    assert!(
        state
            .visible_rows()
            .iter()
            .all(|row| row.primary_port.is_none())
    );
}

#[test]
fn visible_ports_searches_port_name_and_pid_without_changing_order() {
    let mut snapshot = snapshot(vec![]);
    snapshot.ports = vec![
        port(123, "ÉDITOR.exe", 443),
        port(456, "Worker.exe", 8080),
        port(789, "server", 8081),
    ];
    let mut state = AppState::new();
    assert!(state.visible_ports().is_empty());
    state.apply_snapshot(Arc::new(snapshot));
    assert_eq!(state.visible_ports().len(), 3);
    for (query, expected) in [
        ("éditor", vec![123]),
        ("WORK", vec![456]),
        ("23", vec![123]),
        ("808", vec![456, 789]),
        ("443", vec![123]),
        ("absent", vec![]),
    ] {
        state.search_query = query.to_owned();
        assert_eq!(
            state
                .visible_ports()
                .iter()
                .map(|port| port.pid)
                .collect::<Vec<_>>(),
            expected
        );
    }
    state.search_query.clear();
    state.filter = ProcessFilter::HighUsage;
    state.mode = ViewMode::Pro;
    state.tree_view = true;
    assert_eq!(state.visible_ports().len(), 3);
    assert!(std::ptr::eq(
        state.visible_ports()[0],
        &state.latest.as_ref().unwrap().ports[0]
    ));
}

#[test]
fn pro_tree_sorts_roots_and_siblings_for_every_sort_column() {
    let mut state = state(vec![
        tree_process(10, 0, "B root", 80, 1.0),
        tree_process(11, 10, "Z child", 40, 5.0),
        tree_process(12, 10, "A child", 50, 4.0),
        tree_process(13, 12, "grandchild", 100, 10.0),
        tree_process(20, 999, "A root", 60, 2.0),
        tree_process(21, 20, "Z child", 5, 2.0),
        tree_process(22, 20, "A child", 6, 1.0),
    ]);
    state.mode = ViewMode::Pro;
    assert!(!state.tree_view);
    assert!(state.visible_rows().iter().all(|row| row.depth == 0));
    state.tree_view = true;
    assert_eq!(
        tree_positions(&state),
        vec![
            (10, 0),
            (12, 1),
            (13, 2),
            (11, 1),
            (20, 0),
            (22, 1),
            (21, 1)
        ]
    );
    state.sort = SortColumn::Cpu;
    assert_eq!(
        tree_positions(&state),
        vec![
            (20, 0),
            (21, 1),
            (22, 1),
            (10, 0),
            (11, 1),
            (12, 1),
            (13, 2)
        ]
    );
    state.sort = SortColumn::Name;
    assert_eq!(
        tree_positions(&state),
        vec![
            (20, 0),
            (22, 1),
            (21, 1),
            (10, 0),
            (12, 1),
            (13, 2),
            (11, 1)
        ]
    );
    state.mode = ViewMode::Normal;
    assert!(state.visible_rows().iter().all(|row| row.depth == 0));
}

#[test]
fn tree_handles_cycles_self_parents_and_idle_without_duplicates() {
    let mut state = state(vec![
        tree_process(0, 0, "idle", 0, 0.0),
        tree_process(10, 11, "cycle", 10, 0.0),
        tree_process(11, 10, "cycle", 9, 0.0),
        tree_process(12, 11, "leaf", 8, 0.0),
        tree_process(20, 20, "self", 20, 0.0),
        tree_process(30, 0, "root", 30, 0.0),
    ]);
    state.mode = ViewMode::Pro;
    state.tree_view = true;
    assert_eq!(
        tree_positions(&state),
        vec![(30, 0), (20, 0), (0, 0), (10, 0), (11, 1), (12, 2)]
    );
}

#[test]
fn tree_filters_before_linking_and_uses_pid_to_break_sort_ties() {
    let mut parent = tree_process(10, 0, "parent", 10, 1.0);
    parent.group = ProcessGroup::Background;
    let mut state = state(vec![
        parent,
        tree_process(12, 10, "MATCH", 10, 1.0),
        tree_process(11, 10, "match", 10, 1.0),
        tree_process(13, 11, "Match", 10, 1.0),
    ]);
    state.mode = ViewMode::Pro;
    state.tree_view = true;
    state.search_query = "match".to_owned();
    for sort in [SortColumn::Memory, SortColumn::Cpu, SortColumn::Name] {
        state.sort = sort;
        assert_eq!(tree_positions(&state), vec![(11, 0), (13, 1), (12, 0)]);
    }
    state.search_query.clear();
    state.filter = ProcessFilter::App;
    assert_eq!(tree_positions(&state), vec![(11, 0), (13, 1), (12, 0)]);
    state.filter = ProcessFilter::Background;
    assert_eq!(tree_positions(&state), vec![(10, 0)]);
    state.filter = ProcessFilter::HighUsage;
    assert!(state.visible_rows().is_empty());
}

#[test]
fn deep_tree_uses_iterative_traversal_and_saturates_display_depth() {
    let count = u32::from(u16::MAX) + 3;
    let mut state = state(
        (1..=count)
            .map(|pid| tree_process(pid, pid - 1, "node", 0, 0.0))
            .collect(),
    );
    state.mode = ViewMode::Pro;
    state.tree_view = true;
    let rows = state.visible_rows();
    assert_eq!(rows.len(), count as usize);
    assert!(
        rows.iter()
            .enumerate()
            .all(|(index, row)| row.pid as usize == index + 1
                && row.depth == index.min(u16::MAX as usize) as u16)
    );
}

#[test]
fn ring_retains_the_latest_values_in_chronological_order() {
    let mut ring = RingBuffer::<3>::new();
    assert!(ring.is_empty());
    assert_eq!(ring.latest(), 0.0);
    assert!(ring.to_vec().is_empty());
    ring.push(1.0);
    ring.push(2.0);
    assert_eq!(ring.to_vec(), vec![1.0, 2.0]);
    assert_eq!(ring.latest(), 2.0);
    for value in 3..=8 {
        ring.push(value as f32);
    }
    assert_eq!(ring.len(), 3);
    assert_eq!(ring.to_vec(), vec![6.0, 7.0, 8.0]);
    assert_eq!(ring.latest(), 8.0);
}

#[test]
fn zero_and_single_capacity_rings_are_usable() {
    let mut zero = RingBuffer::<0>::new();
    zero.push(1.0);
    assert!(zero.is_empty());
    assert_eq!(zero.latest(), 0.0);
    assert!(zero.to_vec().is_empty());
    let mut one = RingBuffer::<1>::new();
    one.push(1.0);
    one.push(2.0);
    assert_eq!(one.to_vec(), vec![2.0]);
    assert_eq!(one.latest(), 2.0);
}

#[test]
fn publication_keeps_previously_loaded_snapshots_alive() {
    let shared = SharedSnapshot::new();
    assert!(shared.load().is_none());
    let publisher = shared.clone();
    publisher.publish(snapshot(vec![process(1, "first", 1, 1.0)]));
    let first = shared.load().unwrap();
    assert!(Arc::ptr_eq(&first, &shared.load().unwrap()));
    publisher.publish(snapshot(vec![process(2, "second", 2, 2.0)]));
    assert_eq!(shared.load().unwrap().processes[0].pid, 2);
    assert_eq!(first.processes[0].pid, 1);
}

#[test]
fn concurrent_readers_observe_complete_snapshots() {
    let shared = SharedSnapshot::new();
    shared.publish(snapshot(vec![]));
    let writer = shared.clone();
    let handle = thread::spawn(move || {
        for value in 0..1000 {
            let mut next = snapshot(vec![]);
            next.timestamp_ms = value;
            next.summary.uptime_secs = value;
            writer.publish(next);
        }
    });
    for _ in 0..1000 {
        let loaded = shared.load().unwrap();
        if loaded.timestamp_ms != 1000 {
            assert_eq!(loaded.timestamp_ms, loaded.summary.uptime_secs);
        }
    }
    handle.join().unwrap();
    assert_eq!(shared.load().unwrap().timestamp_ms, 999);
}

#[test]
fn paused_state_preserves_snapshot_and_histories_then_resumes() {
    let mut state = state(vec![]);
    let first = state.latest.clone().unwrap();
    assert_eq!(state.cpu_history.latest(), 25.0);
    assert_eq!(state.mem_history.latest(), 25.0);
    assert_eq!(state.disk_history.latest(), 1.5);
    assert_eq!(state.net_history.latest(), 0.75);
    let mut next = snapshot(vec![]);
    next.summary.total_cpu_percent = 50.0;
    next.summary.memory_used_bytes = 512;
    next.summary.disk_total_bytes_per_sec = 2 * 1024 * 1024;
    next.summary.net_rx_bytes_per_sec = 1024 * 1024;
    next.summary.net_tx_bytes_per_sec = 2 * 1024 * 1024;
    let next = Arc::new(next);
    state.paused = true;
    state.apply_snapshot(next.clone());
    assert!(Arc::ptr_eq(state.latest.as_ref().unwrap(), &first));
    assert_eq!(state.cpu_history.to_vec(), vec![25.0]);
    assert_eq!(state.mem_history.to_vec(), vec![25.0]);
    assert_eq!(state.disk_history.to_vec(), vec![1.5]);
    assert_eq!(state.net_history.to_vec(), vec![0.75]);
    state.paused = false;
    state.apply_snapshot(next.clone());
    assert!(Arc::ptr_eq(state.latest.as_ref().unwrap(), &next));
    assert_eq!(state.cpu_history.to_vec(), vec![25.0, 50.0]);
    assert_eq!(state.mem_history.to_vec(), vec![25.0, 50.0]);
    assert_eq!(state.disk_history.to_vec(), vec![1.5, 2.0]);
    assert_eq!(state.net_history.to_vec(), vec![0.75, 3.0]);
}

#[test]
fn history_is_capped_at_sixty_and_handles_zero_total_memory() {
    let mut state = AppState::new();
    for value in 0..65 {
        let mut next = snapshot(vec![]);
        next.summary.total_cpu_percent = value as f32;
        next.summary.memory_total_bytes = 0;
        next.summary.disk_total_bytes_per_sec = value * 1024 * 1024;
        next.summary.net_rx_bytes_per_sec = value * 1024 * 1024;
        next.summary.net_tx_bytes_per_sec = value * 1024 * 1024;
        state.apply_snapshot(Arc::new(next));
    }
    assert_eq!(state.cpu_history.len(), 60);
    assert_eq!(
        state.cpu_history.to_vec(),
        (5..65).map(|n| n as f32).collect::<Vec<_>>()
    );
    assert_eq!(state.mem_history.to_vec(), vec![0.0; 60]);
    assert_eq!(state.disk_history.len(), 60);
    assert_eq!(state.disk_history.to_vec(), state.cpu_history.to_vec());
    assert_eq!(state.net_history.len(), 60);
    assert_eq!(
        state.net_history.to_vec(),
        (5..65).map(|n| (n * 2) as f32).collect::<Vec<_>>()
    );
}

#[test]
fn disk_and_network_histories_start_empty_and_record_zero_rates() {
    let mut state = AppState::new();
    assert!(state.disk_history.is_empty());
    assert!(state.net_history.is_empty());
    let mut next = snapshot(vec![]);
    next.summary = SystemSummary::default();
    state.apply_snapshot(Arc::new(next));
    assert_eq!(state.disk_history.to_vec(), vec![0.0]);
    assert_eq!(state.net_history.to_vec(), vec![0.0]);
}

#[test]
fn network_history_saturates_before_converting_to_megabytes() {
    let mut state = AppState::new();
    let mut next = snapshot(vec![]);
    next.summary.disk_total_bytes_per_sec = u64::MAX;
    next.summary.net_rx_bytes_per_sec = u64::MAX;
    next.summary.net_tx_bytes_per_sec = u64::MAX;
    state.apply_snapshot(Arc::new(next));
    let expected = u64::MAX as f32 / (1024.0 * 1024.0);
    assert_eq!(state.disk_history.latest(), expected);
    assert_eq!(state.net_history.latest(), expected);
}

#[test]
fn normal_mode_aggregates_and_selects_the_largest_individual_process() {
    let mut largest = process(30, "EDITOR.exe", 150, 1.0);
    largest.group = ProcessGroup::Background;
    let mut processes = vec![
        process(10, "Editor.exe", 100, 2.0),
        process(20, "editor.exe", 90, 3.0),
        largest,
    ];
    for process in &mut processes {
        process.is_suspended = true;
    }
    let mut state = state(processes);
    let rows = state.visible_rows();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.pid, 30);
    assert_eq!(row.ppid, 15);
    assert_eq!(row.name, "EDITOR.exe");
    assert_eq!(row.group, ProcessGroup::Background);
    assert_eq!(row.child_count, 3);
    assert_eq!(row.depth, 0);
    assert_eq!(row.cpu_percent, 6.0);
    assert_eq!(row.memory_bytes, 340);
    assert_eq!(row.disk_bytes_per_sec, 30);
    assert_eq!(row.threads, 6);
    assert_eq!(row.handles, 9);
    assert!(row.is_suspended);
    let mut next = state.latest.as_ref().unwrap().as_ref().clone();
    next.processes[1].is_suspended = false;
    state.apply_snapshot(Arc::new(next));
    assert!(!state.visible_rows()[0].is_suspended);
}

#[test]
fn equal_memory_representatives_are_deterministic() {
    let state = state(vec![process(20, "A", 100, 1.0), process(10, "a", 100, 2.0)]);
    assert_eq!(pids(&state), vec![10]);
}

#[test]
fn pro_mode_keeps_individual_process_values() {
    let mut state = state(vec![
        process(10, "same", 100, 1.0),
        process(20, "same", 200, 2.0),
    ]);
    state.mode = ViewMode::Pro;
    let rows = state.visible_rows();
    assert_eq!(pids(&state), vec![20, 10]);
    assert_eq!(rows[0].memory_bytes, 200);
    assert_eq!(rows[1].cpu_percent, 1.0);
    assert!(
        rows.iter()
            .all(|row| row.child_count == 1 && row.depth == 0)
    );
}

#[test]
fn high_usage_thresholds_are_inclusive_and_applied_after_aggregation() {
    let limit = 512 * 1024 * 1024;
    let mut state = state(vec![
        process(1, "cpu", 1, 3.0),
        process(2, "memory", limit, 0.0),
        process(3, "below", limit - 1, 2.99),
        process(4, "combined", 1, 1.5),
        process(5, "COMBINED", 1, 1.5),
    ]);
    state.filter = ProcessFilter::HighUsage;
    assert_eq!(pids(&state), vec![2, 4, 1]);
    state.mode = ViewMode::Pro;
    assert_eq!(pids(&state), vec![2, 1]);
}

#[test]
fn group_filters_and_case_insensitive_name_or_pid_search_compose() {
    let mut background = process(456, "Worker.exe", 20, 1.0);
    background.group = ProcessGroup::Background;
    let mut system = process(4, "System", 30, 1.0);
    system.group = ProcessGroup::System;
    let mut state = state(vec![
        process(123, "ÉDITOR.exe", 10, 1.0),
        background,
        system,
    ]);
    state.filter = ProcessFilter::App;
    assert_eq!(pids(&state), vec![123]);
    state.search_query = "éditor".to_owned();
    assert_eq!(pids(&state), vec![123]);
    state.search_query = "23".to_owned();
    assert_eq!(pids(&state), vec![123]);
    state.filter = ProcessFilter::Background;
    assert!(pids(&state).is_empty());
    state.search_query = "WORK".to_owned();
    assert_eq!(pids(&state), vec![456]);
    state.filter = ProcessFilter::All;
    state.search_query = "4".to_owned();
    assert_eq!(pids(&state), vec![4, 456]);
}

#[test]
fn sorts_by_memory_cpu_and_case_insensitive_name() {
    let mut state = state(vec![
        process(1, "zebra", 30, 1.0),
        process(2, "Beta", 20, 3.0),
        process(3, "alpha", 10, 2.0),
    ]);
    assert_eq!(pids(&state), vec![1, 2, 3]);
    state.sort = SortColumn::Cpu;
    assert_eq!(pids(&state), vec![2, 3, 1]);
    state.sort = SortColumn::Name;
    assert_eq!(pids(&state), vec![3, 2, 1]);
    assert!(AppState::new().visible_rows().is_empty());
}

#[test]
fn collector_publishes_before_notification_and_stops_without_waiting_for_interval() {
    let shared = SharedSnapshot::new();
    let observer = shared.clone();
    let (sender, receiver) = mpsc::channel();
    let mut collector = CollectorLoop::start(
        shared,
        60_000,
        Box::new(move || {
            let _ = sender.send(observer.load().is_some());
        }),
    )
    .unwrap();
    assert!(receiver.recv_timeout(Duration::from_secs(10)).unwrap());
    let start = Instant::now();
    collector.stop();
    collector.stop();
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(matches!(
        receiver.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    ));
}

#[test]
fn dropping_collector_joins_the_worker_and_stops_callbacks() {
    let count = Arc::new(AtomicUsize::new(0));
    let observed = count.clone();
    let (sender, receiver) = mpsc::channel();
    let collector = CollectorLoop::start(
        SharedSnapshot::new(),
        1,
        Box::new(move || {
            observed.fetch_add(1, Ordering::SeqCst);
            let _ = sender.send(());
        }),
    )
    .unwrap();
    receiver.recv_timeout(Duration::from_secs(10)).unwrap();
    drop(collector);
    let final_count = count.load(Ordering::SeqCst);
    assert!(final_count > 0);
    assert_eq!(Arc::strong_count(&count), 1);
    assert_eq!(receiver.try_iter().count(), final_count - 1);
    assert!(matches!(
        receiver.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    ));
}

#[test]
fn normal_mode_group_expansion_inserts_sorted_children_and_collapses() {
    let mut app = state(vec![
        process(10, "chrome.exe", 100, 1.0),
        process(20, "chrome.exe", 300, 3.0),
        process(30, "notepad.exe", 50, 0.5),
    ]);
    assert!(matches!(app.drawer_tab, DrawerTab::Overview));
    let collapsed = app.visible_process_items();
    assert_eq!(collapsed.len(), 2);
    assert!(collapsed[0].has_children && !collapsed[0].is_expanded);

    app.toggle_group_expanded("Chrome.exe");
    let expanded = app.visible_process_items();
    assert_eq!(expanded.len(), 4);
    assert!(expanded[0].is_expanded && !expanded[0].is_group_child);
    assert!(expanded[1].is_group_child && expanded[1].row.pid == 20);
    assert!(expanded[2].is_group_child && expanded[2].row.pid == 10);
    assert!(!expanded[3].is_group_child && expanded[3].row.pid == 30);

    app.toggle_group_expanded("chrome.exe");
    assert_eq!(app.visible_process_items().len(), 2);
}

#[test]
fn pro_tree_collapse_hides_descendants() {
    let mut app = state(vec![
        tree_process(10, 0, "root.exe", 500, 5.0),
        tree_process(20, 10, "child.exe", 200, 2.0),
        tree_process(30, 20, "leaf.exe", 100, 1.0),
    ]);
    app.mode = ViewMode::Pro;
    app.tree_view = true;
    assert_eq!(app.visible_process_items().len(), 3);
    app.toggle_tree_node(10);
    let items = app.visible_process_items();
    assert_eq!(items.len(), 1);
    assert!(items[0].has_children && !items[0].is_expanded);
}

#[test]
fn detail_rows_user_session_aggregation_and_service_filtering_work() {
    let mut p1 = process(10, "app.exe", 1000, 4.0);
    p1.session_id = 1;
    let mut p2 = process(20, "bg.exe", 2000, 6.0);
    p2.session_id = 2;
    let mut app = state(vec![p1, p2]);
    assert_eq!(app.visible_detail_rows().len(), 2);

    let sessions = vec![
        UserSession {
            session_id: 1,
            username: "Alice".to_owned(),
            domain: "HOST".to_owned(),
            session_name: "Console".to_owned(),
            state: SessionState::Active,
        },
        UserSession {
            session_id: 2,
            username: "Bob".to_owned(),
            domain: "HOST".to_owned(),
            session_name: "RDP-Tcp#1".to_owned(),
            state: SessionState::Disconnected,
        },
    ];
    let agg = app.aggregate_user_sessions(&sessions);
    assert_eq!(agg.len(), 2);
    assert_eq!((agg[0].process_count, agg[0].memory_bytes), (1, 1000));

    let services = vec![
        ServiceInfo {
            name: "sshd".to_owned(),
            display_name: "OpenSSH".to_owned(),
            pid: Some(20),
            status: pulse_core::ServiceStatus::Running,
            start_type: pulse_core::ServiceStartType::Auto,
            description: "SSH Server".to_owned(),
        },
        ServiceInfo {
            name: "Spooler".to_owned(),
            display_name: "Print Spooler".to_owned(),
            pid: None,
            status: pulse_core::ServiceStatus::Stopped,
            start_type: pulse_core::ServiceStartType::Manual,
            description: "Printing".to_owned(),
        },
    ];
    app.search_query = "ssh".to_owned();
    assert_eq!(app.visible_services(&services).len(), 1);
    assert_eq!(app.aggregate_user_sessions(&sessions).len(), 0);
}

#[test]
fn colon_port_search_filters_processes_by_primary_port() {
    let mut snap = snapshot(vec![
        process(10, "web.exe", 500, 1.0),
        process(20, "db.exe", 600, 1.0),
    ]);
    snap.ports = vec![port(10, "web.exe", 8080), port(20, "db.exe", 5432)];
    let mut app = AppState::new();
    app.apply_snapshot(Arc::new(snap));
    app.search_query = ":808".to_owned();
    let rows = app.visible_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].pid, 10);
    assert_eq!(app.visible_detail_rows().len(), 1);
}

#[test]
fn lifecycle_flash_tracks_new_and_exited_processes_for_two_seconds() {
    let mut app = AppState::new();
    let mut s1 = snapshot(vec![process(10, "a.exe", 100, 1.0)]);
    s1.timestamp_ms = 1000;
    app.apply_snapshot(Arc::new(s1));
    assert!(app.new_pids.is_empty());

    let mut s2 = snapshot(vec![process(20, "b.exe", 200, 2.0)]);
    s2.timestamp_ms = 2000;
    app.apply_snapshot(Arc::new(s2));
    let items = app.visible_process_items();
    assert!(
        items
            .iter()
            .any(|i| i.row.pid == 20 && i.lifecycle == LifecycleState::New)
    );
    assert!(
        items
            .iter()
            .any(|i| i.row.pid == 10 && i.lifecycle == LifecycleState::Exited)
    );

    let mut s3 = snapshot(vec![process(20, "b.exe", 200, 2.0)]);
    s3.timestamp_ms = 5000;
    app.apply_snapshot(Arc::new(s3));
    let later = app.visible_process_items();
    assert_eq!(later.len(), 1);
    assert_eq!(later[0].lifecycle, LifecycleState::Normal);
}

#[test]
fn process_row_display_name_and_status_label_prioritize_friendly_names_and_states() {
    let mut sample = process(100, "chrome.exe", 1024, 2.0);
    sample.file_description = "Google Chrome".into();
    sample.window_title = "Pulse - GitHub".to_owned();
    sample.is_efficiency_mode = true;

    let row = ProcessRow::from(&sample);
    assert_eq!(row.display_name(), ("Pulse - GitHub", Some("chrome.exe")));
    assert_eq!(row.status_label(), Some("效率模式"));

    let mut hung_row = row.clone();
    hung_row.is_hung = true;
    assert_eq!(hung_row.status_label(), Some("无响应"));

    let mut desc_only = process(101, "svchost.exe", 512, 0.5);
    desc_only.file_description = "Windows 服务主进程".into();
    let row2 = ProcessRow::from(&desc_only);
    assert_eq!(
        row2.display_name(),
        ("Windows 服务主进程", Some("svchost.exe"))
    );
    assert_eq!(row2.status_label(), None);

    let mut gpu_child = process(102, "msedge.exe", 512, 0.5);
    gpu_child.file_description = "Microsoft Edge".into();
    gpu_child.subprocess_role = "GPU 进程".to_owned();
    let row3 = ProcessRow::from(&gpu_child);
    assert_eq!(row3.display_name(), ("GPU 进程", Some("msedge.exe")));
}

#[test]
fn view_rev_increments_on_snapshot_and_expand_toggle() {
    let mut state = AppState::new();
    let initial = state.view_rev;
    state.apply_snapshot(Arc::new(snapshot(vec![process(10, "a.exe", 100, 1.0)])));
    assert_ne!(state.view_rev, initial);
    let after_snap = state.view_rev;
    state.toggle_group_expanded("a.exe");
    assert_ne!(state.view_rev, after_snap);
}

fn adapter(
    index: u32,
    name: &str,
    kind: AdapterKind,
    default: bool,
    rx: u64,
    tx: u64,
) -> pulse_core::AdapterSample {
    pulse_core::AdapterSample {
        index,
        name: name.to_owned(),
        kind,
        is_default_route: default,
        link_speed_bps: 1_000_000_000,
        rx_bytes_per_sec: rx,
        tx_bytes_per_sec: tx,
    }
}

fn snapshot_with_adapters() -> Arc<SystemSnapshot> {
    let mut next = snapshot(vec![]);
    next.summary.net_rx_bytes_per_sec = 300;
    next.summary.net_tx_bytes_per_sec = 400;
    next.summary.net_adapters = vec![
        adapter(1, "WLAN", AdapterKind::Physical, true, 100, 200),
        adapter(2, "vEthernet (WSL)", AdapterKind::Virtual, false, 200, 200),
    ];
    Arc::new(next)
}

#[test]
fn net_scope_rates_follow_the_selected_scope() {
    let mut state = AppState::new();
    state.apply_snapshot(snapshot_with_adapters());

    assert_eq!(state.net_scope_rates(), (300, 400));
    state.select_net_scope(NetScope::Physical);
    assert_eq!(state.net_scope_rates(), (100, 200));
    state.select_net_scope(NetScope::Adapter(2));
    assert_eq!(state.net_scope_rates(), (200, 200));
    assert_eq!(state.net_series().len(), 1);
    assert_eq!(state.net_scope_label(), "vEthernet (WSL)");
}

#[test]
fn each_adapter_keeps_its_own_history() {
    let mut state = AppState::new();
    state.apply_snapshot(snapshot_with_adapters());
    state.apply_snapshot(snapshot_with_adapters());

    state.select_net_scope(NetScope::Adapter(1));
    let index = state.latest.as_ref().unwrap().summary.net_adapters[0].index;
    assert_eq!(
        state.net_adapter_history.get(&index).map(RingBuffer::len),
        Some(2)
    );
    assert_eq!(state.net_physical_history.len(), 2);
    assert_eq!(state.net_history.len(), 2);
    assert_eq!(state.net_scope_label(), "WLAN");
}

#[test]
fn cycling_scopes_walks_aggregates_then_each_adapter() {
    let mut state = AppState::new();
    state.apply_snapshot(snapshot_with_adapters());

    state.cycle_net_scope();
    assert_eq!(state.net_scope, NetScope::Physical);
    state.cycle_net_scope();
    assert_eq!(state.net_scope, NetScope::Adapter(1));
    state.cycle_net_scope();
    assert_eq!(state.net_scope, NetScope::Adapter(2));
    state.cycle_net_scope();
    assert_eq!(state.net_scope, NetScope::All);
}

#[test]
fn reselecting_the_active_adapter_returns_to_the_aggregate() {
    let mut state = AppState::new();
    state.apply_snapshot(snapshot_with_adapters());

    state.select_net_scope(NetScope::Adapter(1));
    state.select_net_scope(NetScope::Adapter(1));
    assert_eq!(state.net_scope, NetScope::All);
}

#[test]
fn unplugging_the_selected_adapter_falls_back_to_all() {
    let mut state = AppState::new();
    state.apply_snapshot(snapshot_with_adapters());
    state.select_net_scope(NetScope::Adapter(2));

    let mut next = snapshot(vec![]);
    next.summary.net_adapters = vec![adapter(1, "WLAN", AdapterKind::Physical, true, 0, 0)];
    state.apply_snapshot(Arc::new(next));

    assert_eq!(state.net_scope, NetScope::All);
}

#[test]
fn net_mode_toggles_between_single_and_multi() {
    let mut state = AppState::new();
    assert_eq!(state.net_mode, NetMode::Single);
    state.toggle_net_mode();
    assert_eq!(state.net_mode, NetMode::Multi);
    state.toggle_net_mode();
    assert_eq!(state.net_mode, NetMode::Single);
}
