use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use pulse_core::SystemSummary;

use super::*;

fn process(pid: u32, name: &str, memory: u64, cpu: f32) -> ProcessSample {
    ProcessSample {
        pid,
        ppid: pid / 2,
        name: name.to_owned(),
        group: ProcessGroup::App,
        cpu_percent: cpu,
        private_working_set: memory,
        disk_bytes_per_sec: 10,
        threads: 2,
        handles: 3,
        priority_base: 8,
        is_suspended: false,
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
