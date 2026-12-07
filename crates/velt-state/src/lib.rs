//! Pure-Rust state management for Velt: lock-free/minimal-lock snapshot store,
//! fixed-capacity history rings, Normal-mode app aggregation, and Pro-mode PPID trees.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use velt_core::{
    CoreError, DiskSample, GpuAdapterSample, ListeningPort, ProcessCategory, ProcessGroup,
    ProcessSample, ServiceInfo, SessionState, SystemCollector, SystemSnapshot, SystemSummary,
    UserSession,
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

    pub fn push(&mut self, value: f32) {
        if N == 0 {
            return;
        }
        self.values[self.next] = value;
        self.next = (self.next + 1) % N;
        self.len = (self.len + 1).min(N);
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

    pub fn copy_values<'a>(&self, output: &'a mut [f32; N]) -> &'a [f32] {
        let start = if self.len == N { self.next } else { 0 };
        for (index, value) in output.iter_mut().take(self.len).enumerate() {
            *value = self.values[(start + index) % N];
        }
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
            .spawn(move || {
                let Ok(mut collector) = SystemCollector::new() else {
                    return;
                };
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
                            Ok(CollectorCommand::Refresh) => {}
                            Err(mpsc::TryRecvError::Empty) => break,
                        }
                    }
                    if let Ok(snapshot) = collector.collect_with_ports(collect_ports) {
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
                        Ok(CollectorCommand::Refresh) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Ok(CollectorCommand::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                            break;
                        }
                    }
                }
            })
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
    pub group_by_category: bool,
    pub collapsed_categories: [bool; 3],
    pub filter: ProcessFilter,
    pub sort: SortColumn,
    pub sort_asc: bool,
    pub search_query: String,
    pub paused: bool,
    pub selected_pid: Option<u32>,
    pub drawer_tab: DrawerTab,
    pub selected_gpu_luid: Option<u64>,
    pub selected_disk_instance: Option<String>,
    pub expanded_groups: HashSet<String>,
    pub collapsed_tree_pids: HashSet<u32>,
    pub cpu_history: RingBuffer<60>,
    pub mem_history: RingBuffer<60>,
    pub disk_history: RingBuffer<60>,
    pub net_history: RingBuffer<60>,
    pub gpu_history: RingBuffer<60>,
    pub gpu_histories: HashMap<u64, RingBuffer<60>>,
    pub disk_histories: HashMap<String, RingBuffer<60>>,
    pub new_pids: HashMap<u32, u64>,
    pub exited_rows: Vec<(ProcessRow, u64)>,
    initialized_lifecycle: bool,
    pub view_rev: u64,
    pub latest: Option<Arc<SystemSnapshot>>,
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
            group_by_category: true,
            collapsed_categories: [false; 3],
            filter: ProcessFilter::All,
            sort: SortColumn::Memory,
            sort_asc: SortColumn::Memory.default_asc(),
            search_query: String::new(),
            paused: false,
            selected_pid: None,
            drawer_tab: DrawerTab::Overview,
            selected_gpu_luid: None,
            selected_disk_instance: None,
            expanded_groups: HashSet::new(),
            collapsed_tree_pids: HashSet::new(),
            cpu_history: RingBuffer::new(),
            mem_history: RingBuffer::new(),
            disk_history: RingBuffer::new(),
            net_history: RingBuffer::new(),
            gpu_history: RingBuffer::new(),
            gpu_histories: HashMap::new(),
            disk_histories: HashMap::new(),
            new_pids: HashMap::new(),
            exited_rows: Vec::new(),
            initialized_lifecycle: false,
            view_rev: 0,
            latest: None,
        }
    }

    pub fn toggle_group_expanded(&mut self, name: &str) {
        let key = name.to_lowercase();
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
        if !self.collapsed_tree_pids.remove(&pid) {
            self.collapsed_tree_pids.insert(pid);
        }
        self.view_rev = self.view_rev.wrapping_add(1);
    }

    pub fn toggle_group_by_category(&mut self) {
        self.group_by_category = !self.group_by_category;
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

    pub fn select_gpu(&mut self, luid: Option<u64>) {
        if self.selected_gpu_luid != luid {
            self.selected_gpu_luid = luid;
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

    pub fn active_disk_history(&self) -> &RingBuffer<60> {
        if let Some(inst) = self.selected_disk_instance.as_deref()
            && let Some(ring) = self.disk_histories.get(inst)
        {
            return ring;
        }
        &self.disk_history
    }

    pub fn apply_snapshot(&mut self, snapshot: Arc<SystemSnapshot>) {
        if self.paused {
            return;
        }
        self.view_rev = self.view_rev.wrapping_add(1);
        let summary = &snapshot.summary;
        let memory_percent = if summary.memory_total_bytes == 0 {
            0.0
        } else {
            (summary.memory_used_bytes as f64 / summary.memory_total_bytes as f64 * 100.0) as f32
        };
        self.cpu_history.push(summary.total_cpu_percent);
        self.mem_history.push(memory_percent);
        self.disk_history
            .push(summary.disk_total_bytes_per_sec as f32 / (1024.0 * 1024.0));
        self.net_history.push(
            summary
                .net_rx_bytes_per_sec
                .saturating_add(summary.net_tx_bytes_per_sec) as f32
                / (1024.0 * 1024.0),
        );
        self.gpu_history.push(summary.gpu_utilization_percent);
        for gpu in &summary.gpus {
            self.gpu_histories
                .entry(gpu.luid)
                .or_default()
                .push(gpu.utilization_percent);
        }
        for disk in &summary.disks {
            let mb_per_sec = disk
                .read_bytes_per_sec
                .saturating_add(disk.write_bytes_per_sec) as f32
                / (1024.0 * 1024.0);
            self.disk_histories
                .entry(disk.instance.clone())
                .or_default()
                .push(mb_per_sec);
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

        if self.initialized_lifecycle {
            if let Some(prev) = &self.latest {
                let prev_pids: HashSet<u32> = prev.processes.iter().map(|p| p.pid).collect();
                let curr_pids: HashSet<u32> = snapshot.processes.iter().map(|p| p.pid).collect();
                for p in &snapshot.processes {
                    if !prev_pids.contains(&p.pid) {
                        self.new_pids.insert(p.pid, now);
                    }
                }
                for p in &prev.processes {
                    if !curr_pids.contains(&p.pid) {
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
            ViewMode::Normal => aggregate(&snapshot.processes, &primary_ports),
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
        let query = self.search_query.trim().to_lowercase();
        let port_query = query.strip_prefix(':');
        rows.retain(|row| {
            let matches_filter = match self.filter {
                ProcessFilter::All => true,
                ProcessFilter::App => row.group == ProcessGroup::App,
                ProcessFilter::Background => row.group == ProcessGroup::Background,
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
                    || row.name.to_lowercase().contains(&query)
                    || row.pid.to_string().contains(&query)
                    || row
                        .primary_port
                        .is_some_and(|p| p.to_string().contains(&query))
            };
            matches_filter && matches_query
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
                let is_collapsed = has_children && self.collapsed_tree_pids.contains(&row.pid);
                if is_collapsed {
                    skip_depth = Some(row.depth);
                }
                items.push(ProcessListItem {
                    lifecycle: if self.new_pids.contains_key(&row.pid) {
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
        let mut expanded_children: HashMap<String, Vec<&ProcessSample>> = HashMap::new();
        if self.mode == ViewMode::Normal && !self.expanded_groups.is_empty() {
            for port in &snapshot.ports {
                primary_ports
                    .entry(port.pid)
                    .and_modify(|current| *current = (*current).min(port.local_port))
                    .or_insert(port.local_port);
            }
            for process in &snapshot.processes {
                let key = process.name.to_lowercase();
                if self.expanded_groups.contains(&key) {
                    expanded_children.entry(key).or_default().push(process);
                }
            }
        }

        let push_process_row =
            |items: &mut Vec<ProcessListItem>,
             row: ProcessRow,
             expanded_children: &mut HashMap<String, Vec<&ProcessSample>>| {
                let has_children = self.mode == ViewMode::Normal && row.child_count > 1;
                let key = row.name.to_lowercase();
                let is_expanded = has_children && self.expanded_groups.contains(&key);
                let lifecycle = if self.new_pids.contains_key(&row.pid) {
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
                if is_expanded {
                    let mut children: Vec<ProcessRow> = expanded_children
                        .remove(&key)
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
                        let child_life = if self.new_pids.contains_key(&child.pid) {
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
        if self.group_by_category {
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
        } else {
            for row in rows {
                push_process_row(&mut items, row, &mut expanded_children);
            }
        }
        for (exited, _) in &self.exited_rows {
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

    pub fn visible_detail_rows(&self) -> Vec<ProcessRow> {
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
        self.visible_detail_indices()
            .into_iter()
            .map(|index| {
                let p = &snapshot.processes[index];
                let mut row = ProcessRow::from(p);
                row.primary_port = primary_ports.get(&p.pid).copied();
                row
            })
            .collect()
    }

    pub fn visible_detail_indices(&self) -> Vec<usize> {
        let Some(snapshot) = &self.latest else {
            return Vec::new();
        };
        let query = self.search_query.trim().to_lowercase();
        let port_query = query.strip_prefix(':');
        let mut primary_ports: HashMap<u32, u16> = HashMap::new();
        if port_query.is_some() {
            for port in &snapshot.ports {
                primary_ports
                    .entry(port.pid)
                    .and_modify(|current| *current = (*current).min(port.local_port))
                    .or_insert(port.local_port);
            }
        }
        let mut indices: Vec<usize> = snapshot
            .processes
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                if let Some(pq) = port_query {
                    !pq.is_empty()
                        && primary_ports
                            .get(&p.pid)
                            .is_some_and(|port| port.to_string().starts_with(pq))
                } else {
                    query.is_empty()
                        || p.name.to_lowercase().contains(&query)
                        || p.file_description.to_lowercase().contains(&query)
                        || p.user.to_lowercase().contains(&query)
                        || p.pid.to_string().contains(&query)
                }
            })
            .map(|(index, _)| index)
            .collect();
        let asc = self.sort_asc;
        match self.sort {
            SortColumn::Memory => indices.sort_unstable_by(|&a, &b| {
                let cmp = snapshot.processes[a]
                    .private_working_set
                    .cmp(&snapshot.processes[b].private_working_set);
                (if asc { cmp } else { cmp.reverse() })
                    .then(snapshot.processes[a].pid.cmp(&snapshot.processes[b].pid))
            }),
            SortColumn::Cpu => indices.sort_unstable_by(|&a, &b| {
                let cmp = snapshot.processes[a]
                    .cpu_percent
                    .total_cmp(&snapshot.processes[b].cpu_percent);
                (if asc { cmp } else { cmp.reverse() })
                    .then(snapshot.processes[a].pid.cmp(&snapshot.processes[b].pid))
            }),
            SortColumn::Gpu => indices.sort_unstable_by(|&a, &b| {
                let cmp = snapshot.processes[a]
                    .gpu_percent
                    .total_cmp(&snapshot.processes[b].gpu_percent);
                (if asc { cmp } else { cmp.reverse() })
                    .then(snapshot.processes[a].pid.cmp(&snapshot.processes[b].pid))
            }),
            SortColumn::Disk => indices.sort_unstable_by(|&a, &b| {
                let cmp = snapshot.processes[a]
                    .disk_bytes_per_sec
                    .cmp(&snapshot.processes[b].disk_bytes_per_sec);
                (if asc { cmp } else { cmp.reverse() })
                    .then(snapshot.processes[a].pid.cmp(&snapshot.processes[b].pid))
            }),
            SortColumn::Net => indices.sort_unstable_by(|&a, &b| {
                let cmp = snapshot.processes[a]
                    .net_bps
                    .cmp(&snapshot.processes[b].net_bps);
                (if asc { cmp } else { cmp.reverse() })
                    .then(snapshot.processes[a].pid.cmp(&snapshot.processes[b].pid))
            }),
            SortColumn::Threads => indices.sort_unstable_by(|&a, &b| {
                let cmp = snapshot.processes[a]
                    .threads
                    .cmp(&snapshot.processes[b].threads)
                    .then(
                        snapshot.processes[a]
                            .handles
                            .cmp(&snapshot.processes[b].handles),
                    );
                (if asc { cmp } else { cmp.reverse() })
                    .then(snapshot.processes[a].pid.cmp(&snapshot.processes[b].pid))
            }),
            SortColumn::Pid => indices.sort_unstable_by(|&a, &b| {
                let cmp = snapshot.processes[a].pid.cmp(&snapshot.processes[b].pid);
                if asc { cmp } else { cmp.reverse() }
            }),
            SortColumn::Status => indices.sort_unstable_by(|&a, &b| {
                let sa = if snapshot.processes[a].is_suspended {
                    "已挂起"
                } else {
                    "正在运行"
                };
                let sb = if snapshot.processes[b].is_suspended {
                    "已挂起"
                } else {
                    "正在运行"
                };
                let cmp = sa.cmp(sb);
                (if asc { cmp } else { cmp.reverse() })
                    .then(snapshot.processes[a].pid.cmp(&snapshot.processes[b].pid))
            }),
            SortColumn::Port => indices.sort_unstable_by(|&a, &b| {
                let pa = primary_ports.get(&snapshot.processes[a].pid).copied();
                let pb = primary_ports.get(&snapshot.processes[b].pid).copied();
                let ord = match (pa, pb) {
                    (Some(x), Some(y)) => {
                        let cmp = x.cmp(&y);
                        if asc { cmp } else { cmp.reverse() }
                    }
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                };
                ord.then(snapshot.processes[a].pid.cmp(&snapshot.processes[b].pid))
            }),
            SortColumn::Name => {
                if asc {
                    indices.sort_by_cached_key(|&i| {
                        (
                            snapshot.processes[i].name.to_lowercase(),
                            snapshot.processes[i].pid,
                        )
                    });
                } else {
                    indices.sort_by_cached_key(|&i| {
                        (
                            std::cmp::Reverse(snapshot.processes[i].name.to_lowercase()),
                            snapshot.processes[i].pid,
                        )
                    });
                }
            }
            SortColumn::User => {
                if asc {
                    indices.sort_by_cached_key(|&i| {
                        (
                            snapshot.processes[i].user.to_lowercase(),
                            snapshot.processes[i].pid,
                        )
                    });
                } else {
                    indices.sort_by_cached_key(|&i| {
                        (
                            std::cmp::Reverse(snapshot.processes[i].user.to_lowercase()),
                            snapshot.processes[i].pid,
                        )
                    });
                }
            }
            SortColumn::Arch => indices.sort_unstable_by(|&a, &b| {
                let cmp = snapshot.processes[a].arch.cmp(&snapshot.processes[b].arch);
                (if asc { cmp } else { cmp.reverse() })
                    .then(snapshot.processes[a].pid.cmp(&snapshot.processes[b].pid))
            }),
            SortColumn::Description => {
                if asc {
                    indices.sort_by_cached_key(|&i| {
                        (
                            snapshot.processes[i].file_description.to_lowercase(),
                            snapshot.processes[i].pid,
                        )
                    });
                } else {
                    indices.sort_by_cached_key(|&i| {
                        (
                            std::cmp::Reverse(
                                snapshot.processes[i].file_description.to_lowercase(),
                            ),
                            snapshot.processes[i].pid,
                        )
                    });
                }
            }
        }
        indices
    }

    pub fn aggregate_user_sessions(&self, sessions: &[UserSession]) -> Vec<UserSessionRow> {
        let query = self.search_query.to_lowercase();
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
                    || s.username.to_lowercase().contains(&query)
                    || s.session_name.to_lowercase().contains(&query)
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
        let query = self.search_query.to_lowercase();
        services
            .iter()
            .filter(|s| {
                query.is_empty()
                    || s.name.to_lowercase().contains(&query)
                    || s.display_name.to_lowercase().contains(&query)
                    || s.description.to_lowercase().contains(&query)
                    || s.pid.is_some_and(|pid| pid.to_string().contains(&query))
            })
            .collect()
    }

    pub fn visible_ports(&self) -> Vec<&ListeningPort> {
        let Some(snapshot) = &self.latest else {
            return Vec::new();
        };
        let query = self.search_query.to_lowercase();
        snapshot
            .ports
            .iter()
            .filter(|port| {
                query.is_empty()
                    || port.local_port.to_string().contains(&query)
                    || port.process_name.to_lowercase().contains(&query)
                    || port.pid.to_string().contains(&query)
            })
            .collect()
    }
}

fn sort_rows(rows: &mut [ProcessRow], sort: SortColumn, asc: bool) {
    match sort {
        SortColumn::Memory => rows.sort_unstable_by(|a, b| {
            let cmp = a.memory_bytes.cmp(&b.memory_bytes);
            (if asc { cmp } else { cmp.reverse() }).then(a.pid.cmp(&b.pid))
        }),
        SortColumn::Cpu => rows.sort_unstable_by(|a, b| {
            let cmp = a.cpu_percent.total_cmp(&b.cpu_percent);
            (if asc { cmp } else { cmp.reverse() }).then(a.pid.cmp(&b.pid))
        }),
        SortColumn::Gpu => rows.sort_unstable_by(|a, b| {
            let cmp = a.gpu_percent.total_cmp(&b.gpu_percent);
            (if asc { cmp } else { cmp.reverse() }).then(a.pid.cmp(&b.pid))
        }),
        SortColumn::Disk => rows.sort_unstable_by(|a, b| {
            let cmp = a.disk_bytes_per_sec.cmp(&b.disk_bytes_per_sec);
            (if asc { cmp } else { cmp.reverse() }).then(a.pid.cmp(&b.pid))
        }),
        SortColumn::Net => rows.sort_unstable_by(|a, b| {
            let cmp = a.net_bps.cmp(&b.net_bps);
            (if asc { cmp } else { cmp.reverse() }).then(a.pid.cmp(&b.pid))
        }),
        SortColumn::Threads => rows.sort_unstable_by(|a, b| {
            let cmp = a.threads.cmp(&b.threads).then(a.handles.cmp(&b.handles));
            (if asc { cmp } else { cmp.reverse() }).then(a.pid.cmp(&b.pid))
        }),
        SortColumn::Pid => rows.sort_unstable_by(|a, b| {
            let cmp = a.pid.cmp(&b.pid);
            if asc { cmp } else { cmp.reverse() }
        }),
        SortColumn::Status => rows.sort_unstable_by(|a, b| {
            let cmp = a
                .status_label()
                .unwrap_or("")
                .cmp(b.status_label().unwrap_or(""));
            (if asc { cmp } else { cmp.reverse() }).then(a.pid.cmp(&b.pid))
        }),
        SortColumn::Port => rows.sort_unstable_by(|a, b| {
            let ord = match (a.primary_port, b.primary_port) {
                (Some(pa), Some(pb)) => {
                    let cmp = pa.cmp(&pb);
                    if asc { cmp } else { cmp.reverse() }
                }
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            };
            ord.then(a.pid.cmp(&b.pid))
        }),
        SortColumn::Name => {
            if asc {
                rows.sort_by_cached_key(|row| (row.name.to_lowercase(), row.pid));
            } else {
                rows.sort_by_cached_key(|row| {
                    (std::cmp::Reverse(row.name.to_lowercase()), row.pid)
                });
            }
        }
        SortColumn::User => {
            if asc {
                rows.sort_by_cached_key(|row| (row.user.to_lowercase(), row.pid));
            } else {
                rows.sort_by_cached_key(|row| {
                    (std::cmp::Reverse(row.user.to_lowercase()), row.pid)
                });
            }
        }
        SortColumn::Arch => rows.sort_unstable_by(|a, b| {
            let cmp = a.arch.cmp(&b.arch);
            (if asc { cmp } else { cmp.reverse() }).then(a.pid.cmp(&b.pid))
        }),
        SortColumn::Description => {
            if asc {
                rows.sort_by_cached_key(|row| (row.desc.to_lowercase(), row.pid));
            } else {
                rows.sort_by_cached_key(|row| {
                    (std::cmp::Reverse(row.desc.to_lowercase()), row.pid)
                });
            }
        }
    }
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
        let parent = indices
            .get(&row.ppid)
            .filter(|&&parent| row.ppid != 0 && parent != index);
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

fn aggregate(processes: &[ProcessSample], primary_ports: &HashMap<u32, u16>) -> Vec<ProcessRow> {
    let mut groups: HashMap<String, (ProcessRow, u64)> = HashMap::new();
    for process in processes {
        match groups.entry(process.name.to_lowercase()) {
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
                row.gpu_percent = (row.gpu_percent + process.gpu_percent).min(100.0);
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
                row.read_total_bytes = row
                    .read_total_bytes
                    .saturating_add(process.read_total_bytes);
                row.write_total_bytes = row
                    .write_total_bytes
                    .saturating_add(process.write_total_bytes);
                row.is_suspended &= process.is_suspended;
                row.is_efficiency_mode &= process.is_efficiency_mode;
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
    groups.into_values().map(|(row, _)| row).collect()
}

#[cfg(test)]
mod tests;
