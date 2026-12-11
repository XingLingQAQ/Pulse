//! Pure-Rust state management for Velt: lock-free/minimal-lock snapshot store,
//! fixed-capacity history rings, Normal-mode app aggregation, and Pro-mode PPID trees.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub mod anomaly;
pub mod csv;
pub use anomaly::{
    Anomaly, AnomalyDetector, AnomalyEvent, AnomalyKind, AnomalyPhase, AnomalyTransition,
};
pub mod leak;
pub mod watch;
pub use csv::{
    ProcessCsvColumns, UTF8_BOM, export_ports_csv, export_processes_csv, export_services_csv,
    export_startup_csv, format_port_row_detail, format_process_row_detail,
    format_service_row_detail, format_startup_row_detail, write_csv_field,
};
pub use leak::{LeakAlert, LeakDetector, LeakKind};
pub use watch::{
    ANOMALY_CPU_THRESHOLD, ANOMALY_MEM_THRESHOLD, ANOMALY_MIN_SAMPLES,
    AnomalyEvent as HistoryAnomalyEvent, AnomalyKind as HistoryAnomalyKind, DAY_SECS, HEATMAP_DAYS,
    HOURS_PER_DAY, HeatmapCell, HourlyHeatmap30d, MAX_RUNS_PER_PROGRAM, MAX_SAMPLES_PER_RUN,
    MAX_WATCHED_PROGRAMS, ProcessWatchRun, ProcessWatchSample, ProcessWatchStore,
    ProcessWatchWriter, RunStats, WATCH_RETENTION_SECS, WatchLimitReached, WatchedProgram,
    build_30d_heatmap, detect_anomalies,
};

use velt_core::{
    CoreError, DiskSample, GpuAdapterSample, ListeningPort, NetworkAdapterSample, NpuAdapterSample,
    PortProtocol, ProcessCategory, ProcessGroup, ProcessSample, ServiceInfo, SessionState,
    SystemCollector, SystemSnapshot, SystemSummary, UserSession,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Normal,
    Pro,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessFilter {
    All,
    App,
    Background,
    System,
    HighUsage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortColumn {
    Name,
    Pid,
    Status,
    Cpu,
    Gpu,
    Memory,
    Disk,
    Net,
    Threads,
    Port,
    User,
    Arch,
    Description,
}

impl SortColumn {
    /// Default sort direction on first click, matching Windows Task Manager
    /// (ascending for text columns, descending for numeric/metric columns).
    pub const fn default_asc(self) -> bool {
        match self {
            Self::Name | Self::Status | Self::User | Self::Arch | Self::Description => true,
            Self::Pid
            | Self::Cpu
            | Self::Gpu
            | Self::Memory
            | Self::Disk
            | Self::Net
            | Self::Threads
            | Self::Port => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawerTab {
    Overview,
    Modules,
    ThreadsHandles,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleState {
    Normal,
    New,
    Exited,
}

#[derive(Debug, Clone)]
pub struct ProcessRow {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub desc: Arc<str>,
    pub window_title: String,
    pub subprocess_role: String,
    pub semantic_tag: String,
    pub exe_path: Arc<str>,
    pub user: Arc<str>,
    pub session_id: u32,
    pub arch: String,
    pub integrity: String,
    pub group: ProcessGroup,
    pub child_count: u32,
    pub depth: u16,
    pub cpu_percent: f32,
    pub kernel_percent: f32,
    pub user_percent: f32,
    pub memory_bytes: u64,
    pub commit_bytes: u64,
    pub disk_bytes_per_sec: u64,
    pub net_bps: u64,
    pub read_total_bytes: u64,
    pub write_total_bytes: u64,
    pub threads: u32,
    pub handles: u32,
    pub is_suspended: bool,
    pub is_efficiency_mode: bool,
    pub is_hung: bool,
    pub has_visible_window: bool,
    pub category: ProcessCategory,
    pub primary_port: Option<u16>,
    pub create_time: i64,
    pub gpu_percent: f32,
    pub context_switches: u64,
    pub hard_faults: u32,
    pub paged_pool_bytes: u64,
    pub non_paged_pool_bytes: u64,
    pub gpu_dedicated_bytes: u64,
    pub gpu_shared_bytes: u64,
    pub command_line: Arc<str>,
    pub file_version: Arc<str>,
}

impl ProcessRow {
    fn empty_header() -> Self {
        Self {
            pid: 0,
            ppid: 0,
            name: String::new(),
            desc: Arc::from(""),
            window_title: String::new(),
            subprocess_role: String::new(),
            semantic_tag: String::new(),
            exe_path: Arc::from(""),
            user: Arc::from(""),
            session_id: 0,
            arch: String::new(),
            integrity: String::new(),
            group: ProcessGroup::System,
            child_count: 0,
            depth: 0,
            cpu_percent: 0.0,
            kernel_percent: 0.0,
            user_percent: 0.0,
            memory_bytes: 0,
            commit_bytes: 0,
            disk_bytes_per_sec: 0,
            net_bps: 0,
            read_total_bytes: 0,
            write_total_bytes: 0,
            threads: 0,
            handles: 0,
            is_suspended: false,
            is_efficiency_mode: false,
            is_hung: false,
            has_visible_window: false,
            category: ProcessCategory::Windows,
            primary_port: None,
            create_time: 0,
            gpu_percent: 0.0,
            context_switches: 0,
            hard_faults: 0,
            paged_pool_bytes: 0,
            non_paged_pool_bytes: 0,
            gpu_dedicated_bytes: 0,
            gpu_shared_bytes: 0,
            command_line: Arc::from(""),
            file_version: Arc::from(""),
        }
    }

    pub fn is_elevated(&self) -> bool {
        self.integrity == "高" || self.integrity == "系统"
    }

    /// Estimates power impact level (`0..=4`) from CPU, GPU, and disk activity.
    pub fn power_usage_level(&self) -> (&'static str, u8) {
        let disk_mb = self.disk_bytes_per_sec as f32 / (1024.0 * 1024.0);
        let score = self.cpu_percent + self.gpu_percent * 0.5 + disk_mb * 0.5;
        if score >= 35.0 {
            ("极高", 4)
        } else if score >= 15.0 {
            ("高", 3)
        } else if score >= 4.0 {
            ("中", 2)
        } else if score >= 0.5 {
            ("低", 1)
        } else {
            ("极低", 0)
        }
    }

    pub fn display_name(&self) -> (&str, Option<&str>) {
        let primary = if !self.window_title.is_empty() {
            self.window_title.as_str()
        } else if !self.subprocess_role.is_empty() {
            self.subprocess_role.as_str()
        } else if !self.desc.is_empty() {
            self.desc.as_ref()
        } else {
            self.name.as_str()
        };
        let secondary = (!primary.eq_ignore_ascii_case(&self.name)).then_some(self.name.as_str());
        (primary, secondary)
    }

    pub fn status_label(&self) -> Option<&'static str> {
        if self.is_hung {
            Some("无响应")
        } else if self.is_suspended {
            Some("已挂起")
        } else if self.is_efficiency_mode {
            Some("效率模式")
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CategoryHeader {
    pub category: ProcessCategory,
    pub count: usize,
    pub collapsed: bool,
}

#[derive(Debug, Clone)]
pub struct ProcessListItem {
    pub row: ProcessRow,
    pub category_header: Option<CategoryHeader>,
    pub is_group_child: bool,
    pub has_children: bool,
    pub is_expanded: bool,
    pub lifecycle: LifecycleState,
}

#[derive(Debug, Clone)]
pub struct UserSessionRow {
    pub session_id: u32,
    pub username: String,
    pub domain: String,
    pub session_name: String,
    pub state: SessionState,
    pub cpu_percent: f32,
    pub memory_bytes: u64,
    pub process_count: u32,
}

impl From<&ProcessSample> for ProcessRow {
    fn from(process: &ProcessSample) -> Self {
        Self {
            pid: process.pid,
            ppid: process.ppid,
            name: process.name.clone(),
            desc: process.file_description.clone(),
            window_title: process.window_title.clone(),
            subprocess_role: process.subprocess_role.clone(),
            semantic_tag: process.semantic_tag.clone(),
            exe_path: process.exe_path.clone(),
            user: process.user.clone(),
            session_id: process.session_id,
            arch: process.arch.clone(),
            integrity: process.integrity.clone(),
            group: process.group,
            child_count: 1,
            depth: 0,
            cpu_percent: process.cpu_percent,
            kernel_percent: process.kernel_percent,
            user_percent: process.user_percent,
            memory_bytes: process.private_working_set,
            commit_bytes: process.commit_bytes,
            disk_bytes_per_sec: process.disk_bytes_per_sec,
            net_bps: process.net_bps,
            read_total_bytes: process.read_total_bytes,
            write_total_bytes: process.write_total_bytes,
            threads: process.threads,
            handles: process.handles,
            is_suspended: process.is_suspended,
            is_efficiency_mode: process.is_efficiency_mode,
            is_hung: process.is_hung,
            has_visible_window: process.has_visible_window,
            category: process.category,
            primary_port: None,
            create_time: process.create_time,
            gpu_percent: process.gpu_percent,
            context_switches: process.context_switches,
            hard_faults: process.hard_faults,
            paged_pool_bytes: process.paged_pool_bytes,
            non_paged_pool_bytes: process.non_paged_pool_bytes,
            gpu_dedicated_bytes: process.gpu_dedicated_bytes,
            gpu_shared_bytes: process.gpu_shared_bytes,
            command_line: process.command_line.clone(),
            file_version: process.file_version.clone(),
        }
    }
}

/// Fixed-capacity chronological ring buffer backed by stack storage.
pub struct RingBuffer<const N: usize> {
    values: [f32; N],
    next: usize,
    len: usize,
}

impl<const N: usize> Default for RingBuffer<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> RingBuffer<N> {
    pub fn new() -> Self {
        Self {
            values: [0.0; N],
            next: 0,
            len: 0,
        }
    }

    #[inline(never)]
    pub fn push(&mut self, value: f32) {
        if N == 0 {
            return;
        }
        self.values[self.next] = value;
        self.next = (self.next + 1) % N;
        self.len = (self.len + 1).min(N);
    }

    #[inline(never)]
    fn push_seconds(&mut self, value: f32, steps: u64) {
        if steps == 0 && !self.is_empty() {
            self.values[(self.next + N - 1) % N] = value;
        } else {
            for _ in 0..steps.max(1) {
                self.push(value);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn latest(&self) -> f32 {
        if self.is_empty() {
            0.0
        } else {
            self.values[if self.next == 0 { N - 1 } else { self.next - 1 }]
        }
    }

    #[inline(never)]
    pub fn copy_values<'a>(&self, output: &'a mut [f32; N]) -> &'a [f32] {
        let start = if self.len == N { self.next } else { 0 };
        let tail_len = self.len.min(N - start);
        let (tail, head) = output[..self.len].split_at_mut(tail_len);
        tail.copy_from_slice(&self.values[start..start + tail_len]);
        head.copy_from_slice(&self.values[..self.len - tail_len]);
        &output[..self.len]
    }

    pub fn to_vec(&self) -> Vec<f32> {
        if self.len < N {
            self.values[..self.len].to_vec()
        } else {
            self.values[self.next..]
                .iter()
                .chain(&self.values[..self.next])
                .copied()
                .collect()
        }
    }
}

/// Sixty one-second RX/TX buckets in MB/s. Faster samples update the current bucket;
/// slower samples fill their elapsed interval with the measured average rate.
#[derive(Default)]
pub struct NetworkHistory {
    pub rx: RingBuffer<60>,
    pub tx: RingBuffer<60>,
    last_second: Option<u64>,
}

impl NetworkHistory {
    fn push(&mut self, timestamp_ms: u64, rx: u64, tx: u64) {
        let second = timestamp_ms / 1000;
        let steps = self
            .last_second
            .map_or(1, |last| second.saturating_sub(last).min(60));
        let rx = rx as f32 / (1024.0 * 1024.0);
        let tx = tx as f32 / (1024.0 * 1024.0);
        self.rx.push_seconds(rx, steps);
        self.tx.push_seconds(tx, steps);
        self.last_second = Some(second);
    }
}

#[derive(Clone, Default)]
/// Latest published [`SystemSnapshot`] shared between the collector thread and UI thread.
pub struct SharedSnapshot {
    snapshot: Arc<RwLock<Option<Arc<SystemSnapshot>>>>,
}

impl SharedSnapshot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn publish(&self, snapshot: SystemSnapshot) {
        let snapshot = Arc::new(snapshot);
        let previous = {
            let mut slot = self.snapshot.write().unwrap_or_else(|e| e.into_inner());
            slot.replace(snapshot)
        };
        drop(previous);
    }

    pub fn load(&self) -> Option<Arc<SystemSnapshot>> {
        self.snapshot
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn take(&self) -> Option<Arc<SystemSnapshot>> {
        self.snapshot
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }
}

enum CollectorCommand {
    Stop,
    Ports(bool),
    SetInterval(u64),
    SetNetAdapter(Option<u64>),
    SetCpuUseUtility(bool),
    SetExtraColsMask(u32),
    Refresh,
}

/// Background telemetry sampling thread with on-demand wakeups and port-collection gating.
pub struct CollectorLoop {
    command_sender: mpsc::Sender<CollectorCommand>,
    collect_ports: bool,
    thread: Option<JoinHandle<()>>,
}

impl CollectorLoop {
    pub fn start(
        shared: SharedSnapshot,
        interval_ms: u64,
        on_update: Box<dyn Fn() + Send + 'static>,
    ) -> Result<Self, CoreError> {
        Self::start_with_ports(shared, interval_ms, true, on_update)
    }

    pub fn start_with_ports(
        shared: SharedSnapshot,
        interval_ms: u64,
        mut collect_ports: bool,
        on_update: Box<dyn Fn() + Send + 'static>,
    ) -> Result<Self, CoreError> {
        let (command_sender, command_receiver) = mpsc::channel();
        let mut interval = Duration::from_millis(interval_ms.max(100));
        let thread = thread::Builder::new()
            .name("velt-collector".to_owned())
            .spawn(Box::new(move || {
                let Ok(mut collector) = SystemCollector::new_fast() else {
                    return;
                };
                if let Ok(snapshot) = collector.collect_fast_initial() {
                    shared.publish(snapshot);
                    on_update();
                }
                loop {
                    match command_receiver.try_recv() {
                        Ok(CollectorCommand::Stop) | Err(mpsc::TryRecvError::Disconnected) => {
                            return;
                        }
                        Ok(CollectorCommand::Ports(enabled)) => collect_ports = enabled,
                        Ok(CollectorCommand::SetInterval(ms)) => {
                            interval = Duration::from_millis(ms.max(100));
                        }
                        Ok(CollectorCommand::SetNetAdapter(luid)) => {
                            collector.set_net_adapter(luid);
                        }
                        Ok(CollectorCommand::SetCpuUseUtility(use_utility)) => {
                            collector.set_cpu_use_utility(use_utility);
                        }
                        Ok(CollectorCommand::SetExtraColsMask(mask)) => {
                            collector.set_extra_cols_mask(mask);
                        }
                        Ok(CollectorCommand::Refresh) => {}
                        Err(mpsc::TryRecvError::Empty) => break,
                    }
                }
                collector.init_telemetry();
                loop {
                    loop {
                        match command_receiver.try_recv() {
                            Ok(CollectorCommand::Stop) | Err(mpsc::TryRecvError::Disconnected) => {
                                return;
                            }
                            Ok(CollectorCommand::Ports(enabled)) => collect_ports = enabled,
                            Ok(CollectorCommand::SetInterval(ms)) => {
                                interval = Duration::from_millis(ms.max(100));
                            }
                            Ok(CollectorCommand::SetNetAdapter(luid)) => {
                                collector.set_net_adapter(luid);
                            }
                            Ok(CollectorCommand::SetCpuUseUtility(use_utility)) => {
                                collector.set_cpu_use_utility(use_utility);
                            }
                            Ok(CollectorCommand::SetExtraColsMask(mask)) => {
                                collector.set_extra_cols_mask(mask);
                            }
                            Ok(CollectorCommand::Refresh) => {}
                            Err(mpsc::TryRecvError::Empty) => break,
                        }
                    }
                    if let Ok(snapshot) =
                        collector.collect_with_ports_batched(collect_ports, Some(64))
                    {
                        shared.publish(snapshot);
                        on_update();
                    }
                    match command_receiver.recv_timeout(interval) {
                        Ok(CollectorCommand::Ports(enabled)) => collect_ports = enabled,
                        Ok(CollectorCommand::SetInterval(ms)) => {
                            interval = Duration::from_millis(ms.max(100));
                        }
                        Ok(CollectorCommand::SetNetAdapter(luid)) => {
                            collector.set_net_adapter(luid);
                        }
                        Ok(CollectorCommand::SetCpuUseUtility(use_utility)) => {
                            collector.set_cpu_use_utility(use_utility);
                        }
                        Ok(CollectorCommand::SetExtraColsMask(mask)) => {
                            collector.set_extra_cols_mask(mask);
                        }
                        Ok(CollectorCommand::Refresh) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Ok(CollectorCommand::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                            break;
                        }
                    }
                }
            }) as Box<dyn FnOnce() + Send>)
            .map_err(|e| CoreError::Win32(e.raw_os_error().unwrap_or(8) as u32))?;
        Ok(Self {
            command_sender,
            collect_ports,
            thread: Some(thread),
        })
    }

    pub fn set_collect_ports(&mut self, enabled: bool) {
        if self.collect_ports != enabled {
            self.collect_ports = enabled;
            let _ = self.command_sender.send(CollectorCommand::Ports(enabled));
        }
    }

    pub fn set_interval_ms(&self, interval_ms: u64) {
        let _ = self
            .command_sender
            .send(CollectorCommand::SetInterval(interval_ms));
    }

    pub fn set_net_adapter(&self, luid: Option<u64>) {
        let _ = self
            .command_sender
            .send(CollectorCommand::SetNetAdapter(luid));
        let _ = self.command_sender.send(CollectorCommand::Refresh);
    }

    pub fn set_cpu_use_utility(&self, use_utility: bool) {
        let _ = self
            .command_sender
            .send(CollectorCommand::SetCpuUseUtility(use_utility));
        let _ = self.command_sender.send(CollectorCommand::Refresh);
    }

    pub fn set_extra_cols_mask(&self, mask: u32) {
        let _ = self
            .command_sender
            .send(CollectorCommand::SetExtraColsMask(mask));
    }

    pub fn refresh(&self) {
        let _ = self.command_sender.send(CollectorCommand::Refresh);
    }

    pub fn stop(&mut self) {
        if let Some(handle) = self.thread.take() {
            let _ = self.command_sender.send(CollectorCommand::Stop);
            if handle.thread().id() != thread::current().id() {
                let _ = handle.join();
            }
        }
    }
}

impl Drop for CollectorLoop {
    fn drop(&mut self) {
        self.stop();
    }
}

/// UI-thread state store holding process rows, history rings, filters, sort order, and selection.
pub struct AppState {
    pub mode: ViewMode,
    pub tree_view: bool,
    pub collapsed_categories: [bool; 3],
    pub filter: ProcessFilter,
    pub sort: SortColumn,
    pub sort_asc: bool,
    pub search_query: String,
    pub paused: bool,
    pub ctrl_frozen: bool,
    pub selected_process: Option<(u32, i64)>,
    pub drawer_tab: DrawerTab,
    pub selected_gpu_luid: Option<u64>,
    pub selected_npu_luid: Option<u64>,
    pub selected_net_adapter: Option<u64>,
    pub selected_disk_instance: Option<String>,
    pub expanded_groups: HashSet<String>,
    pub collapsed_tree_pids: HashSet<(u32, i64)>,
    pub cpu_history: RingBuffer<60>,
    pub kernel_cpu_history: RingBuffer<60>,
    /// One-second buckets in processor-group order; storage changes only with core count.
    pub per_core_cpu_history: Vec<RingBuffer<60>>,
    per_core_last_second: Option<u64>,
    pub mem_history: RingBuffer<60>,
    pub disk_history: RingBuffer<60>,
    pub net_history: RingBuffer<60>,
    pub net_histories: HashMap<u64, NetworkHistory>,
    pub net_all_history: NetworkHistory,
    pub gpu_history: RingBuffer<60>,
    pub gpu_histories: HashMap<u64, RingBuffer<60>>,
    pub npu_history: RingBuffer<60>,
    pub npu_histories: HashMap<u64, RingBuffer<60>>,
    pub disk_histories: HashMap<String, RingBuffer<60>>,
    pub new_pids: HashMap<(u32, i64), u64>,
    pub exited_rows: Vec<(ProcessRow, u64)>,
    initialized_lifecycle: bool,
    pub view_rev: u64,
    pub latest: Option<Arc<SystemSnapshot>>,
    deferred_snapshot: Option<Arc<SystemSnapshot>>,
    pub leak_detector: LeakDetector,
    pub leak_filter_only: bool,
    pub process_watch: ProcessWatchStore,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    pub fn new() -> Self {
        Self {
            mode: ViewMode::Normal,
            tree_view: false,
            collapsed_categories: [false; 3],
            filter: ProcessFilter::All,
            sort: SortColumn::Memory,
            sort_asc: SortColumn::Memory.default_asc(),
            search_query: String::new(),
            paused: false,
            ctrl_frozen: false,
            selected_process: None,
            drawer_tab: DrawerTab::Overview,
            selected_gpu_luid: None,
            selected_npu_luid: None,
            selected_net_adapter: None,
            selected_disk_instance: None,
            expanded_groups: HashSet::new(),
            collapsed_tree_pids: HashSet::new(),
            cpu_history: RingBuffer::new(),
            kernel_cpu_history: RingBuffer::new(),
            per_core_cpu_history: Vec::new(),
            per_core_last_second: None,
            mem_history: RingBuffer::new(),
            disk_history: RingBuffer::new(),
            net_history: RingBuffer::new(),
            net_histories: HashMap::new(),
            net_all_history: NetworkHistory::default(),
            gpu_history: RingBuffer::new(),
            gpu_histories: HashMap::new(),
            npu_history: RingBuffer::new(),
            npu_histories: HashMap::new(),
            disk_histories: HashMap::new(),
            new_pids: HashMap::new(),
            exited_rows: Vec::new(),
            initialized_lifecycle: false,
            view_rev: 0,
            latest: None,
            deferred_snapshot: None,
            leak_detector: LeakDetector::new(),
            leak_filter_only: false,
            process_watch: ProcessWatchStore::new(),
        }
    }

    pub fn selected_pid(&self) -> Option<u32> {
        self.selected_process.map(|(pid, _)| pid)
    }

    /// Rejects selections captured from an older snapshot after PID reuse.
    pub fn select_process_instance(&mut self, pid: u32, create_time: i64) {
        if self.latest.as_ref().is_some_and(|s| {
            s.processes
                .iter()
                .any(|p| p.pid == pid && p.create_time == create_time)
        }) {
            self.selected_process = Some((pid, create_time));
        }
    }

    pub fn select_process(&mut self, pid: u32) {
        self.selected_process = self
            .latest
            .as_ref()
            .and_then(|s| s.processes.iter().find(|p| p.pid == pid))
            .map(|p| (p.pid, p.create_time));
    }

    pub fn leak_alerts(&self) -> &[LeakAlert] {
        self.leak_detector.alerts()
    }

    pub fn leak_alert_for(&self, pid: u32) -> Option<&LeakAlert> {
        let p = self
            .latest
            .as_ref()?
            .processes
            .iter()
            .find(|p| p.pid == pid)?;
        self.leak_detector.alert_for(velt_core::ProcessKey::from(p))
    }

    /// Counts affected instances, not overlapping diagnoses, on an aggregate row.
    pub fn anomaly_count_for_row(&self, row: &ProcessRow, aggregate: bool) -> usize {
        if !aggregate {
            return usize::from(
                self.leak_detector
                    .alert_for(velt_core::ProcessKey::new(row.pid, row.create_time))
                    .is_some(),
            );
        }
        self.latest.as_ref().map_or(0, |s| {
            s.processes
                .iter()
                .filter(|p| {
                    p.name.eq_ignore_ascii_case(&row.name)
                        && self.leak_detector.alert_for((*p).into()).is_some()
                })
                .count()
        })
    }

    /// Checks the newest received snapshot, even while the displayed view is frozen.
    pub fn contains_process_instance(&self, key: velt_core::ProcessKey) -> bool {
        self.deferred_snapshot
            .as_ref()
            .or(self.latest.as_ref())
            .is_some_and(|s| {
                s.processes
                    .iter()
                    .any(|p| velt_core::ProcessKey::from(p) == key)
            })
    }

    pub fn reveal_anomaly(&mut self, key: velt_core::ProcessKey) -> bool {
        if !self.contains_process_instance(key) {
            return false;
        }
        self.paused = false;
        self.ctrl_frozen = false;
        self.mode = ViewMode::Pro;
        if self.leak_detector.alert_for(key).is_none() {
            self.leak_filter_only = false;
        }
        if let Some(snapshot) = self.deferred_snapshot.take() {
            self.apply_snapshot(snapshot);
        }
        self.reveal_process(key.pid)
    }

    pub fn is_process_watched(&self, exe_path: &str, name: &str) -> bool {
        self.process_watch.is_watching(exe_path, name)
    }

    pub fn record_process_watch(&mut self, now_secs: u64) -> bool {
        if self.paused || self.ctrl_frozen {
            return false;
        }
        let Some(snap) = &self.latest else {
            return false;
        };
        self.process_watch
            .record_snapshot(&snap.processes, now_secs)
    }

    pub fn toggle_leak_filter(&mut self) -> bool {
        self.leak_filter_only = !self.leak_filter_only;
        if self.leak_filter_only {
            self.filter = ProcessFilter::All;
            if let Some(first_pid) = self.leak_detector.alerts().first().map(|a| a.key.pid) {
                self.reveal_process(first_pid);
            }
        }
        self.view_rev = self.view_rev.wrapping_add(1);
        self.leak_filter_only
    }

    pub fn set_ctrl_frozen(&mut self, frozen: bool) -> bool {
        if self.ctrl_frozen == frozen {
            return false;
        }
        self.ctrl_frozen = frozen;
        if !frozen && let Some(snapshot) = self.deferred_snapshot.take() {
            self.apply_snapshot(snapshot);
        }
        true
    }

    /// Ensures `pid` is visible in `visible_process_items()` by clearing occluding
    /// filters/search and expanding any collapsed category, Normal-mode group, or Pro-mode
    /// tree ancestors, then selects `pid`. Returns `true` if `pid` exists in `latest`.
    pub fn reveal_process(&mut self, pid: u32) -> bool {
        let Some(snapshot) = self.latest.as_ref() else {
            return false;
        };
        let Some(target) = snapshot.processes.iter().find(|p| p.pid == pid) else {
            return false;
        };
        let target_name = target.name.clone();
        let target_category = target.category;

        self.selected_process = Some((pid, target.create_time));

        self.collapsed_categories[target_category.index()] = false;
        if self.mode == ViewMode::Normal {
            self.expanded_groups
                .insert(velt_core::to_lowercase_unicode(&target_name));
        } else if self.tree_view {
            let mut cur_ppid = target.ppid;
            let mut child_time = target.create_time;
            let mut hops = 0usize;
            while cur_ppid != 0 && hops < 64 {
                let Some(parent) = snapshot
                    .processes
                    .iter()
                    .find(|p| p.pid == cur_ppid && p.create_time <= child_time)
                else {
                    break;
                };
                self.collapsed_tree_pids
                    .remove(&(parent.pid, parent.create_time));
                child_time = parent.create_time;
                if parent.ppid == cur_ppid {
                    break;
                }
                cur_ppid = parent.ppid;
                hops += 1;
            }
        }

        if !self
            .visible_process_items()
            .iter()
            .any(|item| Some((item.row.pid, item.row.create_time)) == self.selected_process)
        {
            self.search_query.clear();
            self.filter = ProcessFilter::All;
        }
        self.view_rev = self.view_rev.wrapping_add(1);
        true
    }

    pub fn toggle_group_expanded(&mut self, name: &str) {
        let key = velt_core::to_lowercase_unicode(name);
        if !self.expanded_groups.remove(&key) {
            self.expanded_groups.insert(key);
        }
        self.view_rev = self.view_rev.wrapping_add(1);
    }

    /// Selects `col` as the active sort column, toggling direction if already active
    /// or resetting to `col.default_asc()` otherwise.
    pub fn toggle_sort(&mut self, col: SortColumn) {
        if self.sort == col {
            self.sort_asc = !self.sort_asc;
        } else {
            self.sort = col;
            self.sort_asc = col.default_asc();
        }
        self.view_rev = self.view_rev.wrapping_add(1);
    }

    pub fn toggle_tree_node(&mut self, pid: u32) {
        let Some(identity) = self
            .latest
            .as_ref()
            .and_then(|s| s.processes.iter().find(|p| p.pid == pid))
            .map(|p| (p.pid, p.create_time))
        else {
            return;
        };
        if !self.collapsed_tree_pids.remove(&identity) {
            self.collapsed_tree_pids.insert(identity);
        }
        self.view_rev = self.view_rev.wrapping_add(1);
    }

    pub fn toggle_category_collapsed(&mut self, category: ProcessCategory) {
        let idx = category.index();
        self.collapsed_categories[idx] = !self.collapsed_categories[idx];
        self.view_rev = self.view_rev.wrapping_add(1);
    }

    pub const fn is_category_collapsed(&self, category: ProcessCategory) -> bool {
        self.collapsed_categories[category.index()]
    }

    pub fn clear_net_history(&mut self) {
        self.net_history = RingBuffer::new();
        self.view_rev = self.view_rev.wrapping_add(1);
    }

    /// Changes the viewed adapter without discarding any samples.
    pub fn select_net_adapter(&mut self, luid: Option<u64>) {
        if self.selected_net_adapter != luid {
            self.selected_net_adapter = luid;
            self.view_rev = self.view_rev.wrapping_add(1);
        }
    }

    pub fn active_net_adapter(&self) -> Option<&NetworkAdapterSample> {
        let luid = self.selected_net_adapter?;
        self.latest
            .as_ref()?
            .summary
            .net_adapters
            .iter()
            .find(|a| a.luid == luid)
    }

    /// A disconnected selection has no series; it never borrows another adapter's traffic.
    pub fn active_net_history(&self) -> Option<&NetworkHistory> {
        match self.selected_net_adapter {
            Some(luid) => self.net_histories.get(&luid),
            None => Some(&self.net_all_history),
        }
    }

    pub fn select_gpu(&mut self, luid: Option<u64>) {
        if self.selected_gpu_luid != luid {
            self.selected_gpu_luid = luid;
            self.view_rev = self.view_rev.wrapping_add(1);
        }
    }

    pub fn select_npu(&mut self, luid: Option<u64>) {
        if self.selected_npu_luid != luid {
            self.selected_npu_luid = luid;
            self.view_rev = self.view_rev.wrapping_add(1);
        }
    }

    pub fn select_disk(&mut self, instance: Option<String>) {
        if self.selected_disk_instance != instance {
            self.selected_disk_instance = instance;
            self.view_rev = self.view_rev.wrapping_add(1);
        }
    }

    pub fn active_gpu<'a>(&self, summary: &'a SystemSummary) -> Option<&'a GpuAdapterSample> {
        if let Some(luid) = self.selected_gpu_luid
            && let Some(found) = summary.gpus.iter().find(|g| g.luid == luid)
        {
            return Some(found);
        }
        summary.gpus.first()
    }

    pub fn active_npu<'a>(&self, summary: &'a SystemSummary) -> Option<&'a NpuAdapterSample> {
        if let Some(luid) = self.selected_npu_luid
            && let Some(found) = summary.npus.iter().find(|n| n.luid == luid)
        {
            return Some(found);
        }
        summary.npus.first()
    }

    pub fn active_disk<'a>(&self, summary: &'a SystemSummary) -> Option<&'a DiskSample> {
        let inst = self.selected_disk_instance.as_deref()?;
        summary.disks.iter().find(|d| d.instance == inst)
    }

    pub fn active_gpu_history(&self) -> &RingBuffer<60> {
        if let Some(luid) = self.selected_gpu_luid
            && let Some(ring) = self.gpu_histories.get(&luid)
        {
            return ring;
        }
        if let Some(primary_luid) = self
            .latest
            .as_ref()
            .and_then(|s| s.summary.gpus.first())
            .map(|g| g.luid)
            && let Some(ring) = self.gpu_histories.get(&primary_luid)
        {
            return ring;
        }
        &self.gpu_history
    }

    pub fn active_npu_history(&self) -> &RingBuffer<60> {
        if let Some(luid) = self.selected_npu_luid
            && let Some(ring) = self.npu_histories.get(&luid)
        {
            return ring;
        }
        if let Some(primary_luid) = self
            .latest
            .as_ref()
            .and_then(|s| s.summary.npus.first())
            .map(|n| n.luid)
            && let Some(ring) = self.npu_histories.get(&primary_luid)
        {
            return ring;
        }
        &self.npu_history
    }

    pub fn active_disk_history(&self) -> &RingBuffer<60> {
        if let Some(inst) = self.selected_disk_instance.as_deref()
            && let Some(ring) = self.disk_histories.get(inst)
        {
            return ring;
        }
        &self.disk_history
    }

    pub fn apply_snapshot(&mut self, snapshot: Arc<SystemSnapshot>) {
        self.leak_detector
            .update(&snapshot.processes, snapshot.timestamp_ms);
        if self.paused || self.ctrl_frozen {
            self.deferred_snapshot = Some(snapshot);
            return;
        }
        self.deferred_snapshot = None;
        self.view_rev = self.view_rev.wrapping_add(1);
        let summary = &snapshot.summary;
        if !summary.telemetry_pending {
            let memory_percent = if summary.memory_total_bytes == 0 {
                0.0
            } else {
                (summary.memory_used_bytes as f64 / summary.memory_total_bytes as f64 * 100.0)
                    as f32
            };
            self.cpu_history.push(summary.total_cpu_percent);
            let kernel_sum: f32 = snapshot.processes.iter().map(|p| p.kernel_percent).sum();
            self.kernel_cpu_history
                .push(kernel_sum.clamp(0.0, summary.total_cpu_percent));
            if !summary.per_core_cpu.is_empty() {
                let second = snapshot.timestamp_ms / 1000;
                let steps = self
                    .per_core_last_second
                    .map_or(1, |last| second.saturating_sub(last).min(60));
                self.per_core_cpu_history
                    .resize_with(summary.per_core_cpu.len(), RingBuffer::new);
                for (history, &value) in self
                    .per_core_cpu_history
                    .iter_mut()
                    .zip(&summary.per_core_cpu)
                {
                    history.push_seconds(value, steps);
                }
                self.per_core_last_second = Some(second);
            }
            self.mem_history.push(memory_percent);
            if summary.disk_throughput_available {
                self.disk_history
                    .push(summary.disk_total_bytes_per_sec as f32 / (1024.0 * 1024.0));
            }
            self.disk_histories
                .retain(|instance, _| summary.disks.iter().any(|d| &d.instance == instance));
            if self
                .selected_disk_instance
                .as_ref()
                .is_some_and(|instance| !summary.disks.iter().any(|d| &d.instance == instance))
            {
                self.selected_disk_instance = None;
            }
            self.net_history.push(
                summary
                    .net_rx_bytes_per_sec
                    .saturating_add(summary.net_tx_bytes_per_sec) as f32
                    / (1024.0 * 1024.0),
            );
            self.gpu_history.push(summary.gpu_utilization_percent);
            self.net_histories
                .retain(|luid, _| summary.net_adapters.iter().any(|a| a.luid == *luid));
            let has_hardware = summary.net_adapters.iter().any(|a| a.is_hardware);
            let (mut rx, mut tx) = (0_u64, 0_u64);
            for adapter in &summary.net_adapters {
                self.net_histories.entry(adapter.luid).or_default().push(
                    snapshot.timestamp_ms,
                    adapter.rx_bytes_per_sec,
                    adapter.tx_bytes_per_sec,
                );
                if adapter.is_hardware || !has_hardware {
                    rx = rx.saturating_add(adapter.rx_bytes_per_sec);
                    tx = tx.saturating_add(adapter.tx_bytes_per_sec);
                }
            }
            self.net_all_history.push(snapshot.timestamp_ms, rx, tx);
            self.gpu_histories
                .retain(|luid, _| summary.gpus.iter().any(|g| g.luid == *luid));
            for gpu in &summary.gpus {
                self.gpu_histories
                    .entry(gpu.luid)
                    .or_default()
                    .push(gpu.utilization_percent);
            }
            let primary_npu_util = summary.npus.first().map_or(0.0, |n| n.utilization_percent);
            self.npu_history.push(primary_npu_util);
            self.npu_histories
                .retain(|luid, _| summary.npus.iter().any(|n| n.luid == *luid));
            for npu in &summary.npus {
                self.npu_histories
                    .entry(npu.luid)
                    .or_default()
                    .push(npu.utilization_percent);
            }
            for disk in &summary.disks {
                if !disk.throughput_available {
                    continue;
                }
                let mb_per_sec =
                    disk.read_bytes_per_sec
                        .saturating_add(disk.write_bytes_per_sec) as f32
                        / (1024.0 * 1024.0);
                self.disk_histories
                    .entry(disk.instance.clone())
                    .or_default()
                    .push(mb_per_sec);
            }
        }

        let now = snapshot.timestamp_ms;
        self.new_pids
            .retain(|_, born_at| now.saturating_sub(*born_at) <= 2000);
        self.exited_rows
            .retain(|(_, died_at)| now.saturating_sub(*died_at) <= 2000);
        if self.exited_rows.capacity() > 64
            && self.exited_rows.len() < self.exited_rows.capacity() / 2
        {
            self.exited_rows.shrink_to(self.exited_rows.len().max(64));
        }

        let curr_pids: HashSet<(u32, i64)> = snapshot
            .processes
            .iter()
            .map(|p| (p.pid, p.create_time))
            .collect();
        self.collapsed_tree_pids.retain(|id| curr_pids.contains(id));
        if self
            .selected_process
            .is_some_and(|id| !curr_pids.contains(&id))
        {
            self.selected_process = None;
        }
        if self.initialized_lifecycle {
            if let Some(prev) = &self.latest {
                let prev_pids: HashSet<(u32, i64)> = prev
                    .processes
                    .iter()
                    .map(|p| (p.pid, p.create_time))
                    .collect();
                for p in &snapshot.processes {
                    if !prev_pids.contains(&(p.pid, p.create_time)) {
                        self.new_pids.insert((p.pid, p.create_time), now);
                    }
                }
                for p in &prev.processes {
                    if !curr_pids.contains(&(p.pid, p.create_time)) {
                        self.exited_rows.push((ProcessRow::from(p), now));
                    }
                }
            }
        } else {
            self.initialized_lifecycle = true;
        }

        self.latest = Some(snapshot);
    }

    pub fn visible_rows(&self) -> Vec<ProcessRow> {
        let Some(snapshot) = &self.latest else {
            return Vec::new();
        };
        let mut primary_ports: HashMap<u32, u16> = HashMap::new();
        for port in &snapshot.ports {
            primary_ports
                .entry(port.pid)
                .and_modify(|current| *current = (*current).min(port.local_port))
                .or_insert(port.local_port);
        }
        let mut rows = match self.mode {
            ViewMode::Normal => aggregate(
                &snapshot.processes,
                &primary_ports,
                &snapshot.summary.gpu_process_engines,
            ),
            ViewMode::Pro => snapshot
                .processes
                .iter()
                .map(|process| {
                    let mut row = ProcessRow::from(process);
                    row.primary_port = primary_ports.get(&process.pid).copied();
                    row
                })
                .collect(),
        };
        let query = velt_core::to_lowercase_unicode(self.search_query.trim());
        let port_query = query.strip_prefix(':');
        rows.retain(|row| {
            let matches_filter = match self.filter {
                ProcessFilter::All => true,
                ProcessFilter::App => row.group == ProcessGroup::App,
                ProcessFilter::Background => row.group == ProcessGroup::Background,
                ProcessFilter::System => {
                    row.category == ProcessCategory::Windows || row.group == ProcessGroup::System
                }
                ProcessFilter::HighUsage => {
                    row.cpu_percent >= 3.0 || row.memory_bytes >= 512 * 1024 * 1024
                }
            };
            let matches_query = if let Some(pq) = port_query {
                !pq.is_empty()
                    && row
                        .primary_port
                        .is_some_and(|p| p.to_string().starts_with(pq))
            } else {
                query.is_empty()
                    || velt_core::to_lowercase_unicode(&row.name).contains(&query)
                    || row.pid.to_string().contains(&query)
                    || row
                        .primary_port
                        .is_some_and(|p| p.to_string().contains(&query))
            };
            let matches_leak = !self.leak_filter_only
                || self.anomaly_count_for_row(row, self.mode == ViewMode::Normal) > 0;
            matches_filter && matches_query && matches_leak
        });
        sort_rows(&mut rows, self.sort, self.sort_asc);
        if self.mode == ViewMode::Pro && self.tree_view {
            tree_rows(rows)
        } else {
            rows
        }
    }

    pub fn visible_process_items(&self) -> Vec<ProcessListItem> {
        let Some(snapshot) = &self.latest else {
            return Vec::new();
        };
        if self.mode == ViewMode::Pro && self.tree_view {
            let rows = self.visible_rows();
            let mut items = Vec::with_capacity(rows.len());
            let mut skip_depth: Option<u16> = None;
            let mut rows = rows.into_iter().peekable();
            while let Some(row) = rows.next() {
                if let Some(d) = skip_depth {
                    if row.depth > d {
                        continue;
                    }
                    skip_depth = None;
                }
                let has_children = rows.peek().is_some_and(|next| next.depth > row.depth);
                let is_collapsed = has_children
                    && self
                        .collapsed_tree_pids
                        .contains(&(row.pid, row.create_time));
                if is_collapsed {
                    skip_depth = Some(row.depth);
                }
                items.push(ProcessListItem {
                    lifecycle: if self.new_pids.contains_key(&(row.pid, row.create_time)) {
                        LifecycleState::New
                    } else {
                        LifecycleState::Normal
                    },
                    row,
                    category_header: None,
                    is_group_child: false,
                    has_children,
                    is_expanded: has_children && !is_collapsed,
                });
            }
            return items;
        }

        let rows = self.visible_rows();
        let mut primary_ports: HashMap<u32, u16> = HashMap::new();
        let mut expanded_children: HashMap<&str, Vec<&ProcessSample>> = HashMap::new();
        if self.mode == ViewMode::Normal && !self.expanded_groups.is_empty() {
            for port in &snapshot.ports {
                primary_ports
                    .entry(port.pid)
                    .and_modify(|current| *current = (*current).min(port.local_port))
                    .or_insert(port.local_port);
            }
            for process in &snapshot.processes {
                if let Some(group_key) = self
                    .expanded_groups
                    .iter()
                    .find(|g| g.eq_ignore_ascii_case(&process.name))
                {
                    expanded_children
                        .entry(group_key.as_str())
                        .or_default()
                        .push(process);
                }
            }
        }

        let push_process_row =
            |items: &mut Vec<ProcessListItem>,
             row: ProcessRow,
             expanded_children: &mut HashMap<&str, Vec<&ProcessSample>>| {
                let has_children = self.mode == ViewMode::Normal && row.child_count > 1;
                let expanded_key = if has_children && !self.expanded_groups.is_empty() {
                    self.expanded_groups
                        .iter()
                        .find(|g| g.eq_ignore_ascii_case(&row.name))
                        .map(String::as_str)
                } else {
                    None
                };
                let is_expanded = expanded_key.is_some();
                let lifecycle = if self.new_pids.contains_key(&(row.pid, row.create_time)) {
                    LifecycleState::New
                } else {
                    LifecycleState::Normal
                };
                items.push(ProcessListItem {
                    row,
                    category_header: None,
                    is_group_child: false,
                    has_children,
                    is_expanded,
                    lifecycle,
                });
                if let Some(key) = expanded_key {
                    let mut children: Vec<ProcessRow> = expanded_children
                        .remove(key)
                        .into_iter()
                        .flatten()
                        .map(|p| {
                            let mut child = ProcessRow::from(p);
                            child.primary_port = primary_ports.get(&p.pid).copied();
                            child
                        })
                        .collect();
                    sort_rows(&mut children, self.sort, self.sort_asc);
                    for child in children {
                        let child_life =
                            if self.new_pids.contains_key(&(child.pid, child.create_time)) {
                                LifecycleState::New
                            } else {
                                LifecycleState::Normal
                            };
                        items.push(ProcessListItem {
                            row: child,
                            category_header: None,
                            is_group_child: true,
                            has_children: false,
                            is_expanded: false,
                            lifecycle: child_life,
                        });
                    }
                }
            };

        let mut items = Vec::with_capacity(rows.len() + 3);
        let mut buckets: [Vec<ProcessRow>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for row in rows {
            buckets[row.category.index()].push(row);
        }
        for (cat, bucket) in ProcessCategory::ALL.into_iter().zip(buckets) {
            if bucket.is_empty() {
                continue;
            }
            let collapsed = self.is_category_collapsed(cat);
            items.push(ProcessListItem {
                row: ProcessRow::empty_header(),
                category_header: Some(CategoryHeader {
                    category: cat,
                    count: bucket.len(),
                    collapsed,
                }),
                is_group_child: false,
                has_children: false,
                is_expanded: false,
                lifecycle: LifecycleState::Normal,
            });
            if !collapsed {
                for row in bucket {
                    push_process_row(&mut items, row, &mut expanded_children);
                }
            }
        }
        for (exited, _) in self.exited_rows.iter().filter(|_| !self.leak_filter_only) {
            items.push(ProcessListItem {
                row: exited.clone(),
                category_header: None,
                is_group_child: false,
                has_children: false,
                is_expanded: false,
                lifecycle: LifecycleState::Exited,
            });
        }
        items
    }

    pub fn aggregate_user_sessions(&self, sessions: &[UserSession]) -> Vec<UserSessionRow> {
        let query = velt_core::to_lowercase_unicode(&self.search_query);
        let mut per_session: HashMap<u32, (f32, u64, u32)> = HashMap::new();
        if let Some(snapshot) = &self.latest {
            for p in &snapshot.processes {
                let entry = per_session.entry(p.session_id).or_insert((0.0, 0, 0));
                entry.0 += p.cpu_percent;
                entry.1 = entry.1.saturating_add(p.private_working_set);
                entry.2 = entry.2.saturating_add(1);
            }
        }
        sessions
            .iter()
            .filter(|s| {
                query.is_empty()
                    || velt_core::to_lowercase_unicode(&s.username).contains(&query)
                    || velt_core::to_lowercase_unicode(&s.session_name).contains(&query)
                    || s.session_id.to_string().contains(&query)
            })
            .map(|s| {
                let (cpu_percent, memory_bytes, process_count) = per_session
                    .get(&s.session_id)
                    .copied()
                    .unwrap_or((0.0, 0, 0));
                UserSessionRow {
                    session_id: s.session_id,
                    username: s.username.clone(),
                    domain: s.domain.clone(),
                    session_name: s.session_name.clone(),
                    state: s.state,
                    cpu_percent,
                    memory_bytes,
                    process_count,
                }
            })
            .collect()
    }

    pub fn visible_services<'a>(&self, services: &'a [ServiceInfo]) -> Vec<&'a ServiceInfo> {
        let query = velt_core::to_lowercase_unicode(&self.search_query);
        services
            .iter()
            .filter(|s| {
                query.is_empty()
                    || velt_core::to_lowercase_unicode(&s.name).contains(&query)
                    || velt_core::to_lowercase_unicode(&s.display_name).contains(&query)
                    || velt_core::to_lowercase_unicode(&s.description).contains(&query)
                    || s.pid.is_some_and(|pid| pid.to_string().contains(&query))
            })
            .collect()
    }

    pub fn visible_ports(&self) -> Vec<&ListeningPort> {
        let Some(snapshot) = &self.latest else {
            return Vec::new();
        };
        let query = velt_core::to_lowercase_unicode(&self.search_query);
        snapshot
            .ports
            .iter()
            .filter(|port| {
                query.is_empty()
                    || port.local_port.to_string().contains(&query)
                    || velt_core::to_lowercase_unicode(&port.process_name).contains(&query)
                    || port.pid.to_string().contains(&query)
            })
            .collect()
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum TextSortKey {
    Ascending(String),
    Descending(std::cmp::Reverse<String>),
}

#[inline(never)]
fn sort_rows(rows: &mut [ProcessRow], sort: SortColumn, asc: bool) {
    if matches!(
        sort,
        SortColumn::Name | SortColumn::User | SortColumn::Description
    ) {
        rows.sort_by_cached_key(|row| {
            let text = velt_core::to_lowercase_unicode(match sort {
                SortColumn::Name => row.name.as_str(),
                SortColumn::User => row.user.as_ref(),
                _ => row.desc.as_ref(),
            });
            let key = if asc {
                TextSortKey::Ascending(text)
            } else {
                TextSortKey::Descending(std::cmp::Reverse(text))
            };
            (key, row.pid)
        });
        return;
    }

    rows.sort_unstable_by(|a, b| {
        let cmp = match sort {
            SortColumn::Memory => a.memory_bytes.cmp(&b.memory_bytes),
            SortColumn::Cpu => a.cpu_percent.total_cmp(&b.cpu_percent),
            SortColumn::Gpu => a.gpu_percent.total_cmp(&b.gpu_percent),
            SortColumn::Disk => a.disk_bytes_per_sec.cmp(&b.disk_bytes_per_sec),
            SortColumn::Net => a.net_bps.cmp(&b.net_bps),
            SortColumn::Threads => a.threads.cmp(&b.threads).then(a.handles.cmp(&b.handles)),
            SortColumn::Pid => a.pid.cmp(&b.pid),
            SortColumn::Status => a
                .status_label()
                .unwrap_or("")
                .cmp(b.status_label().unwrap_or("")),
            SortColumn::Port => match (a.primary_port, b.primary_port) {
                (Some(pa), Some(pb)) => pa.cmp(&pb),
                // Missing ports stay last in both directions.
                _ => {
                    return b
                        .primary_port
                        .is_some()
                        .cmp(&a.primary_port.is_some())
                        .then(a.pid.cmp(&b.pid));
                }
            },
            SortColumn::Arch => a.arch.cmp(&b.arch),
            SortColumn::Name | SortColumn::User | SortColumn::Description => {
                std::cmp::Ordering::Equal
            }
        };
        (if asc { cmp } else { cmp.reverse() }).then(a.pid.cmp(&b.pid))
    });
}

fn tree_rows(rows: Vec<ProcessRow>) -> Vec<ProcessRow> {
    let indices: HashMap<_, _> = rows
        .iter()
        .enumerate()
        .map(|(i, row)| (row.pid, i))
        .collect();
    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut roots = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let parent = indices.get(&row.ppid).filter(|&&parent| {
            row.ppid != 0 && parent != index && rows[parent].create_time <= row.create_time
        });
        if let Some(&parent) = parent {
            children.entry(parent).or_default().push(index);
        } else {
            roots.push(index);
        }
    }
    let mut result = Vec::with_capacity(rows.len());
    let mut rows: Vec<_> = rows.into_iter().map(Some).collect();
    let mut stack = Vec::new();
    // Remaining components may be cycles with no natural root.
    for root in roots.into_iter().chain(0..rows.len()) {
        stack.push((root, 0u16));
        while let Some((index, depth)) = stack.pop() {
            let Some(mut row) = rows.get_mut(index).and_then(Option::take) else {
                continue;
            };
            row.depth = depth;
            result.push(row);
            if let Some(children) = children.get(&index) {
                stack.extend(
                    children
                        .iter()
                        .rev()
                        .map(|&child| (child, depth.saturating_add(1))),
                );
            }
        }
    }
    result
}

fn aggregate(
    processes: &[ProcessSample],
    primary_ports: &HashMap<u32, u16>,
    engines: &[velt_core::GpuProcessEngine],
) -> Vec<ProcessRow> {
    let mut groups: HashMap<String, (ProcessRow, u64)> = HashMap::new();
    for process in processes {
        match groups.entry(velt_core::to_lowercase_unicode(&process.name)) {
            Entry::Vacant(entry) => {
                let mut row = ProcessRow::from(process);
                row.primary_port = primary_ports.get(&process.pid).copied();
                entry.insert((row, process.private_working_set));
            }
            Entry::Occupied(mut entry) => {
                let (row, largest_memory) = entry.get_mut();
                if process.private_working_set > *largest_memory
                    || (process.private_working_set == *largest_memory && process.pid < row.pid)
                {
                    row.pid = process.pid;
                    row.ppid = process.ppid;
                    row.create_time = process.create_time;
                    row.exe_path.clone_from(&process.exe_path);
                    row.user.clone_from(&process.user);
                    row.session_id = process.session_id;
                    row.arch.clone_from(&process.arch);
                    row.name.clone_from(&process.name);
                    row.desc.clone_from(&process.file_description);
                    row.group = process.group;
                    *largest_memory = process.private_working_set;
                }
                if row.window_title.is_empty() && !process.window_title.is_empty() {
                    row.window_title.clone_from(&process.window_title);
                }
                row.child_count += 1;
                row.cpu_percent += process.cpu_percent;
                row.gpu_percent = row.gpu_percent.max(process.gpu_percent);
                row.memory_bytes = row.memory_bytes.saturating_add(process.private_working_set);
                row.disk_bytes_per_sec = row
                    .disk_bytes_per_sec
                    .saturating_add(process.disk_bytes_per_sec);
                row.net_bps = row.net_bps.saturating_add(process.net_bps);
                row.threads = row.threads.saturating_add(process.threads);
                row.handles = row.handles.saturating_add(process.handles);
                row.commit_bytes = row.commit_bytes.saturating_add(process.commit_bytes);
                row.kernel_percent += process.kernel_percent;
                row.user_percent += process.user_percent;
                row.context_switches = row
                    .context_switches
                    .saturating_add(process.context_switches);
                row.hard_faults = row.hard_faults.saturating_add(process.hard_faults);
                row.paged_pool_bytes = row
                    .paged_pool_bytes
                    .saturating_add(process.paged_pool_bytes);
                row.non_paged_pool_bytes = row
                    .non_paged_pool_bytes
                    .saturating_add(process.non_paged_pool_bytes);
                row.gpu_dedicated_bytes = row
                    .gpu_dedicated_bytes
                    .saturating_add(process.gpu_dedicated_bytes);
                row.gpu_shared_bytes = row
                    .gpu_shared_bytes
                    .saturating_add(process.gpu_shared_bytes);
                if row.command_line.is_empty() && !process.command_line.is_empty() {
                    row.command_line.clone_from(&process.command_line);
                }
                if row.file_version.is_empty() && !process.file_version.is_empty() {
                    row.file_version.clone_from(&process.file_version);
                }
                row.read_total_bytes = row
                    .read_total_bytes
                    .saturating_add(process.read_total_bytes);
                row.write_total_bytes = row
                    .write_total_bytes
                    .saturating_add(process.write_total_bytes);
                row.is_suspended &= process.is_suspended;
                row.is_efficiency_mode |= process.is_efficiency_mode;
                row.is_hung |= process.is_hung;
                row.has_visible_window |= process.has_visible_window;
                if process.category.index() < row.category.index() {
                    row.category = process.category;
                }
                row.primary_port = row
                    .primary_port
                    .into_iter()
                    .chain(primary_ports.get(&process.pid).copied())
                    .min();
            }
        }
    }
    let pid_groups: HashMap<_, _> = processes
        .iter()
        .map(|p| (p.pid, velt_core::to_lowercase_unicode(&p.name)))
        .collect();
    let mut engine_totals = HashMap::<(&str, u64, u32, u32), f32>::new();
    for engine in engines {
        if let Some(name) = pid_groups.get(&engine.pid) {
            *engine_totals
                .entry((name, engine.luid, engine.physical, engine.engine))
                .or_default() += engine.utilization_percent;
        }
    }
    for ((name, _, _, _), total) in engine_totals {
        if let Some((row, _)) = groups.get_mut(name) {
            row.gpu_percent = row.gpu_percent.max(total.min(100.0));
        }
    }
    groups.into_values().map(|(row, _)| row).collect()
}

/// Stabilizes siblings in O(n), keeping each group and subtree contiguous.
pub fn stabilize_process_list_order(
    prev_items: &[ProcessListItem],
    next_items: &mut Vec<ProcessListItem>,
) {
    #[derive(Hash, PartialEq, Eq)]
    enum Key {
        Category(usize),
        Group(String),
        Process(u32, i64, bool),
    }
    let key = |item: &ProcessListItem| {
        if let Some(header) = item.category_header {
            Key::Category(header.category.index())
        } else if item.row.child_count > 1 && !item.is_group_child {
            Key::Group(velt_core::to_lowercase_unicode(&item.row.name))
        } else {
            Key::Process(item.row.pid, item.row.create_time, item.is_group_child)
        }
    };
    let count = next_items.len();
    let indices: HashMap<_, _> = next_items
        .iter()
        .enumerate()
        .map(|(i, item)| (key(item), i))
        .collect();
    let mut parents = vec![count; count];
    let mut stack: Vec<(usize, usize)> = Vec::new();
    let mut in_category = false;
    for (i, item) in next_items.iter().enumerate() {
        let depth = if item.category_header.is_some() {
            in_category = true;
            0
        } else if item.lifecycle == LifecycleState::Exited {
            in_category = false;
            0
        } else if in_category {
            1 + usize::from(item.is_group_child)
        } else {
            usize::from(item.row.depth)
        };
        while stack.last().is_some_and(|&(_, d)| d >= depth) {
            stack.pop();
        }
        if let Some(&(parent, _)) = stack.last() {
            parents[i] = parent;
        }
        stack.push((i, depth));
    }
    let mut children = vec![Vec::new(); count + 1];
    let mut placed = vec![false; count];
    for prev in prev_items {
        if let Some(&i) = indices.get(&key(prev))
            && !placed[i]
        {
            children[parents[i]].push(i);
            placed[i] = true;
        }
    }
    for i in 0..count {
        if !placed[i] {
            children[parents[i]].push(i);
        }
    }
    let mut pool: Vec<_> = next_items.drain(..).map(Some).collect();
    let mut pending: Vec<_> = children[count].iter().rev().copied().collect();
    while let Some(i) = pending.pop() {
        if let Some(item) = pool[i].take() {
            next_items.push(item);
        }
        pending.extend(children[i].iter().rev().copied());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PortProtoFilter {
    #[default]
    All,
    Tcp,
    TcpV6,
    Udp,
    UdpV6,
}

impl PortProtoFilter {
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "全部协议",
            Self::Tcp => "TCP",
            Self::TcpV6 => "TCPv6",
            Self::Udp => "UDP",
            Self::UdpV6 => "UDPv6",
        }
    }

    pub fn matches(self, port: &ListeningPort) -> bool {
        let is_v6 = port.local_addr.contains(':');
        match self {
            Self::All => true,
            Self::Tcp => port.protocol == PortProtocol::Tcp && !is_v6,
            Self::TcpV6 => port.protocol == PortProtocol::Tcp && is_v6,
            Self::Udp => port.protocol == PortProtocol::Udp && !is_v6,
            Self::UdpV6 => port.protocol == PortProtocol::Udp && is_v6,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PortStateFilter {
    #[default]
    All,
    Listening,
    Bound,
}

impl PortStateFilter {
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "全部状态",
            Self::Listening => "LISTENING",
            Self::Bound => "BOUND",
        }
    }

    pub fn matches(self, port: &ListeningPort) -> bool {
        match self {
            Self::All => true,
            Self::Listening => port.state.eq_ignore_ascii_case("LISTENING"),
            Self::Bound => port.state.eq_ignore_ascii_case("BOUND"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortDisplayItem {
    GroupHeader {
        process_name: String,
        pid: u32,
        count: usize,
        expanded: bool,
    },
    Port(usize),
}

/// Shared by the port list, count, and CSV export.
pub fn filter_port_indices(
    ports: &[ListeningPort],
    query: &str,
    proto_filter: PortProtoFilter,
    state_filter: PortStateFilter,
) -> Vec<usize> {
    let raw = velt_core::to_lowercase_unicode(query.trim());
    let mut matched_indices = Vec::new();
    for (idx, p) in ports.iter().enumerate() {
        if !proto_filter.matches(p) || !state_filter.matches(p) {
            continue;
        }
        let matches_query = if raw.is_empty() {
            true
        } else if let Some(rest) = raw.strip_prefix(':') {
            rest.is_empty()
                || match rest.parse::<u16>() {
                    Ok(port) => p.local_port == port,
                    Err(_) => p.local_port.to_string().starts_with(rest),
                }
        } else {
            let is_v6 = p.local_addr.contains(':');
            let proto = match (p.protocol, is_v6) {
                (PortProtocol::Tcp, false) => "tcp",
                (PortProtocol::Tcp, true) => "tcpv6",
                (PortProtocol::Udp, false) => "udp",
                (PortProtocol::Udp, true) => "udpv6",
            };
            p.local_port.to_string().contains(&raw)
                || proto.contains(&raw)
                || velt_core::to_lowercase_unicode(&p.process_name).contains(&raw)
                || velt_core::to_lowercase_unicode(&p.local_addr).contains(&raw)
                || p.pid.to_string().contains(&raw)
                || velt_core::to_lowercase_unicode(p.state).contains(&raw)
        };
        if matches_query {
            matched_indices.push(idx);
        }
    }

    matched_indices
}

/// Filters `ports` by query, protocol, and state, optionally grouping by application name.
/// When `query` is non-empty in grouped mode, matching groups are automatically expanded.
pub fn build_port_display_items(
    ports: &[ListeningPort],
    query: &str,
    proto_filter: PortProtoFilter,
    state_filter: PortStateFilter,
    group_by_app: bool,
    expanded_groups: &HashSet<String>,
) -> (Vec<PortDisplayItem>, usize) {
    let matched_indices = filter_port_indices(ports, query, proto_filter, state_filter);
    let matched_count = matched_indices.len();
    if !group_by_app {
        let items = matched_indices
            .into_iter()
            .map(PortDisplayItem::Port)
            .collect();
        return (items, matched_count);
    }

    let mut groups: Vec<(String, u32, Vec<usize>, String)> = Vec::new();
    let mut group_map: HashMap<String, usize> = HashMap::new();
    for idx in matched_indices {
        let p = &ports[idx];
        let key = velt_core::to_lowercase_unicode(&p.process_name);
        if let Some(&gi) = group_map.get(&key) {
            groups[gi].2.push(idx);
        } else {
            let gi = groups.len();
            group_map.insert(key.clone(), gi);
            groups.push((p.process_name.clone(), p.pid, vec![idx], key));
        }
    }
    groups.sort_unstable_by(|a, b| a.3.cmp(&b.3).then_with(|| a.1.cmp(&b.1)));

    let force_expand = !query.trim().is_empty();
    let mut items = Vec::with_capacity(groups.len() + matched_count);
    for (process_name, pid, indices, key) in groups {
        let expanded = force_expand || expanded_groups.contains(&key);
        items.push(PortDisplayItem::GroupHeader {
            process_name,
            pid,
            count: indices.len(),
            expanded,
        });
        if expanded {
            for idx in indices {
                items.push(PortDisplayItem::Port(idx));
            }
        }
    }
    (items, matched_count)
}

#[cfg(test)]
mod per_core_tests;
#[cfg(test)]
mod tests;
