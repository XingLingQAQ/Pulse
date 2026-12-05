use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::{Arc, RwLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use pulse_core::{
    CoreError, ListeningPort, ProcessGroup, ProcessSample, SystemCollector, SystemSnapshot,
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
    Memory,
    Cpu,
    Name,
}

#[derive(Debug, Clone)]
pub struct ProcessRow {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub group: ProcessGroup,
    pub child_count: u32,
    pub depth: u16,
    pub cpu_percent: f32,
    pub memory_bytes: u64,
    pub disk_bytes_per_sec: u64,
    pub threads: u32,
    pub handles: u32,
    pub is_suspended: bool,
    pub primary_port: Option<u16>,
}

impl From<&ProcessSample> for ProcessRow {
    fn from(process: &ProcessSample) -> Self {
        Self {
            pid: process.pid,
            ppid: process.ppid,
            name: process.name.clone(),
            group: process.group,
            child_count: 1,
            depth: 0,
            cpu_percent: process.cpu_percent,
            memory_bytes: process.private_working_set,
            disk_bytes_per_sec: process.disk_bytes_per_sec,
            threads: process.threads,
            handles: process.handles,
            is_suspended: process.is_suspended,
            primary_port: None,
        }
    }
}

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
}

pub struct CollectorLoop {
    stop_sender: mpsc::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl CollectorLoop {
    pub fn start(
        shared: SharedSnapshot,
        interval_ms: u64,
        on_update: Box<dyn Fn() + Send + 'static>,
    ) -> Result<Self, CoreError> {
        let mut collector = SystemCollector::new()?;
        let (stop_sender, stop_receiver) = mpsc::channel();
        let interval = Duration::from_millis(interval_ms);
        let thread = thread::Builder::new()
            .name("pulse-collector".to_owned())
            .spawn(move || {
                loop {
                    if stop_receiver.try_recv() != Err(mpsc::TryRecvError::Empty) {
                        break;
                    }
                    if let Ok(snapshot) = collector.collect() {
                        shared.publish(snapshot);
                        on_update();
                    }
                    match stop_receiver.recv_timeout(interval) {
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        _ => break,
                    }
                }
            })
            .map_err(|e| CoreError::Win32(e.raw_os_error().unwrap_or(8) as u32))?;
        Ok(Self {
            stop_sender,
            thread: Some(thread),
        })
    }

    pub fn stop(&mut self) {
        if let Some(handle) = self.thread.take() {
            let _ = self.stop_sender.send(());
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

pub struct AppState {
    pub mode: ViewMode,
    pub tree_view: bool,
    pub filter: ProcessFilter,
    pub sort: SortColumn,
    pub search_query: String,
    pub paused: bool,
    pub selected_pid: Option<u32>,
    pub cpu_history: RingBuffer<60>,
    pub mem_history: RingBuffer<60>,
    pub disk_history: RingBuffer<60>,
    pub net_history: RingBuffer<60>,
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
            filter: ProcessFilter::All,
            sort: SortColumn::Memory,
            search_query: String::new(),
            paused: false,
            selected_pid: None,
            cpu_history: RingBuffer::new(),
            mem_history: RingBuffer::new(),
            disk_history: RingBuffer::new(),
            net_history: RingBuffer::new(),
            latest: None,
        }
    }

    pub fn apply_snapshot(&mut self, snapshot: Arc<SystemSnapshot>) {
        if self.paused {
            return;
        }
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
        let query = self.search_query.to_lowercase();
        rows.retain(|row| {
            let matches_filter = match self.filter {
                ProcessFilter::All => true,
                ProcessFilter::App => row.group == ProcessGroup::App,
                ProcessFilter::Background => row.group == ProcessGroup::Background,
                ProcessFilter::HighUsage => {
                    row.cpu_percent >= 3.0 || row.memory_bytes >= 512 * 1024 * 1024
                }
            };
            matches_filter
                && (query.is_empty()
                    || row.name.to_lowercase().contains(&query)
                    || row.pid.to_string().contains(&query))
        });
        match self.sort {
            SortColumn::Memory => rows.sort_unstable_by(|a, b| {
                b.memory_bytes.cmp(&a.memory_bytes).then(a.pid.cmp(&b.pid))
            }),
            SortColumn::Cpu => rows.sort_unstable_by(|a, b| {
                b.cpu_percent
                    .total_cmp(&a.cpu_percent)
                    .then(a.pid.cmp(&b.pid))
            }),
            SortColumn::Name => rows.sort_by_cached_key(|row| (row.name.to_lowercase(), row.pid)),
        }
        if self.mode == ViewMode::Pro && self.tree_view {
            tree_rows(rows)
        } else {
            rows
        }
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
                    row.group = process.group;
                    *largest_memory = process.private_working_set;
                }
                row.child_count += 1;
                row.cpu_percent += process.cpu_percent;
                row.memory_bytes = row.memory_bytes.saturating_add(process.private_working_set);
                row.disk_bytes_per_sec = row
                    .disk_bytes_per_sec
                    .saturating_add(process.disk_bytes_per_sec);
                row.threads = row.threads.saturating_add(process.threads);
                row.handles = row.handles.saturating_add(process.handles);
                row.is_suspended &= process.is_suspended;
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
