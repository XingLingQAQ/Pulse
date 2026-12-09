//! Lightweight sliding-window resource & memory leak detector.

use std::collections::HashMap;
use velt_core::ProcessSample;

const LEAK_WINDOW: usize = 10;
const CHILD_WINDOW: usize = 6;

const MEM_MIN_CURRENT_BYTES: u64 = 80 * 1024 * 1024;
const MEM_MIN_DELTA_BYTES: u64 = 32 * 1024 * 1024;
const MEM_JITTER_BYTES: u64 = 512 * 1024;

const HANDLE_MIN_CURRENT: u32 = 1000;
const HANDLE_MIN_DELTA: u32 = 200;
const HANDLE_JITTER: u32 = 2;

const CHILD_MONOTONIC_MIN_CURRENT: u16 = 12;
const CHILD_MONOTONIC_MIN_DELTA: u16 = 6;
const CHILD_PILEUP_THRESHOLD: u16 = 32;
const CHILD_PILEUP_SAMPLES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeakKind {
    Memory,
    Handles,
    ChildProcesses,
}

impl LeakKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Memory => "内存持续增长",
            Self::Handles => "句柄持续增长",
            Self::ChildProcesses => "子进程累积",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeakAlert {
    pub pid: u32,
    pub name: String,
    pub kind: LeakKind,
    pub baseline_value: u64,
    pub current_value: u64,
    pub delta_value: u64,
    pub consecutive_samples: u16,
}

#[derive(Debug, Clone, Copy)]
struct ProcessTracker {
    create_time: i64,
    mem_ring: [u64; LEAK_WINDOW],
    handle_ring: [u32; LEAK_WINDOW],
    child_ring: [u16; CHILD_WINDOW],
    len: u8,
    next: u8,
    child_len: u8,
    child_next: u8,
    last_epoch: u64,
}

impl ProcessTracker {
    fn new(create_time: i64, epoch: u64) -> Self {
        Self {
            create_time,
            mem_ring: [0; LEAK_WINDOW],
            handle_ring: [0; LEAK_WINDOW],
            child_ring: [0; CHILD_WINDOW],
            len: 0,
            next: 0,
            child_len: 0,
            child_next: 0,
            last_epoch: epoch,
        }
    }

    fn push(&mut self, mem: u64, handles: u32, children: u16, epoch: u64) {
        let idx = self.next as usize;
        self.mem_ring[idx] = mem;
        self.handle_ring[idx] = handles;
        self.next = ((idx + 1) % LEAK_WINDOW) as u8;
        if (self.len as usize) < LEAK_WINDOW {
            self.len += 1;
        }

        let cidx = self.child_next as usize;
        self.child_ring[cidx] = children;
        self.child_next = ((cidx + 1) % CHILD_WINDOW) as u8;
        if (self.child_len as usize) < CHILD_WINDOW {
            self.child_len += 1;
        }

        self.last_epoch = epoch;
    }

    fn mem_at(&self, i: usize) -> u64 {
        let len = self.len as usize;
        let start = if len == LEAK_WINDOW {
            self.next as usize
        } else {
            0
        };
        self.mem_ring[(start + i) % LEAK_WINDOW]
    }

    fn handle_at(&self, i: usize) -> u32 {
        let len = self.len as usize;
        let start = if len == LEAK_WINDOW {
            self.next as usize
        } else {
            0
        };
        self.handle_ring[(start + i) % LEAK_WINDOW]
    }

    fn child_at(&self, i: usize) -> u16 {
        let len = self.child_len as usize;
        let start = if len == CHILD_WINDOW {
            self.child_next as usize
        } else {
            0
        };
        self.child_ring[(start + i) % CHILD_WINDOW]
    }

    fn evaluate(&self) -> Option<(LeakKind, u64, u64, u64, u16)> {
        let len = self.len as usize;
        if len >= LEAK_WINDOW {
            let first = self.mem_at(0);
            let last = self.mem_at(len - 1);
            if last >= MEM_MIN_CURRENT_BYTES && last > first {
                let delta = last - first;
                if delta >= MEM_MIN_DELTA_BYTES && delta.saturating_mul(100) >= first.max(1) * 15 {
                    let mut monotonic = true;
                    let mut strict_inc = 0u16;
                    for i in 1..len {
                        let prev = self.mem_at(i - 1);
                        let curr = self.mem_at(i);
                        if curr.saturating_add(MEM_JITTER_BYTES) < prev {
                            monotonic = false;
                            break;
                        }
                        if curr > prev {
                            strict_inc += 1;
                        }
                    }
                    if monotonic && strict_inc >= 6 {
                        return Some((LeakKind::Memory, first, last, delta, len as u16));
                    }
                }
            }

            let h_first = self.handle_at(0);
            let h_last = self.handle_at(len - 1);
            if h_last >= HANDLE_MIN_CURRENT && h_last > h_first {
                let h_delta = h_last - h_first;
                if h_delta >= HANDLE_MIN_DELTA
                    && (h_delta as u64).saturating_mul(100) >= (h_first as u64).max(1) * 15
                {
                    let mut monotonic = true;
                    let mut strict_inc = 0u16;
                    for i in 1..len {
                        let prev = self.handle_at(i - 1);
                        let curr = self.handle_at(i);
                        if curr.saturating_add(HANDLE_JITTER) < prev {
                            monotonic = false;
                            break;
                        }
                        if curr > prev {
                            strict_inc += 1;
                        }
                    }
                    if monotonic && strict_inc >= 6 {
                        return Some((
                            LeakKind::Handles,
                            h_first as u64,
                            h_last as u64,
                            h_delta as u64,
                            len as u16,
                        ));
                    }
                }
            }
        }

        let clen = self.child_len as usize;
        if clen >= CHILD_PILEUP_SAMPLES {
            let mut pileup = true;
            for i in (clen - CHILD_PILEUP_SAMPLES)..clen {
                if self.child_at(i) < CHILD_PILEUP_THRESHOLD {
                    pileup = false;
                    break;
                }
            }
            if pileup {
                let first = self.child_at(clen - CHILD_PILEUP_SAMPLES) as u64;
                let last = self.child_at(clen - 1) as u64;
                return Some((
                    LeakKind::ChildProcesses,
                    first,
                    last,
                    last.saturating_sub(first),
                    CHILD_PILEUP_SAMPLES as u16,
                ));
            }
        }
        if clen >= CHILD_WINDOW {
            let first = self.child_at(0);
            let last = self.child_at(clen - 1);
            if last >= CHILD_MONOTONIC_MIN_CURRENT && last > first {
                let delta = last - first;
                if delta >= CHILD_MONOTONIC_MIN_DELTA {
                    let mut monotonic = true;
                    let mut strict_inc = 0u16;
                    for i in 1..clen {
                        let prev = self.child_at(i - 1);
                        let curr = self.child_at(i);
                        if curr < prev {
                            monotonic = false;
                            break;
                        }
                        if curr > prev {
                            strict_inc += 1;
                        }
                    }
                    if monotonic && strict_inc >= 4 {
                        return Some((
                            LeakKind::ChildProcesses,
                            first as u64,
                            last as u64,
                            delta as u64,
                            clen as u16,
                        ));
                    }
                }
            }
        }

        None
    }
}

/// Tracks per-process resource trends and surfaces monotonic leaks or child pile-ups.
pub struct LeakDetector {
    pub enabled: bool,
    pub ignored_names: Vec<String>,
    trackers: HashMap<u32, ProcessTracker>,
    child_counts: HashMap<u32, u16>,
    alerts: Vec<LeakAlert>,
    epoch: u64,
}

impl Default for LeakDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl LeakDetector {
    pub fn new() -> Self {
        Self {
            enabled: true,
            ignored_names: Vec::new(),
            trackers: HashMap::new(),
            child_counts: HashMap::new(),
            alerts: Vec::new(),
            epoch: 0,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.alerts.clear();
            self.trackers.clear();
        }
    }

    pub fn set_ignored_names(&mut self, names: Vec<String>) {
        self.ignored_names = names;
        let ignored = &self.ignored_names;
        self.alerts
            .retain(|a| !ignored.iter().any(|n| n.eq_ignore_ascii_case(&a.name)));
    }

    pub fn ignore_process(&mut self, name: &str) -> bool {
        let trimmed = name.trim();
        if trimmed.is_empty() || self.is_ignored_name(trimmed) {
            return false;
        }
        self.ignored_names.push(trimmed.to_owned());
        let ignored = &self.ignored_names;
        self.alerts
            .retain(|a| !ignored.iter().any(|n| n.eq_ignore_ascii_case(&a.name)));
        true
    }

    pub fn unignore_process(&mut self, name: &str) -> bool {
        let before = self.ignored_names.len();
        self.ignored_names
            .retain(|n| !n.eq_ignore_ascii_case(name.trim()));
        self.ignored_names.len() != before
    }

    pub fn is_ignored_name(&self, name: &str) -> bool {
        self.ignored_names
            .iter()
            .any(|n| n.eq_ignore_ascii_case(name))
    }

    pub fn alerts(&self) -> &[LeakAlert] {
        &self.alerts
    }

    pub fn alert_for(&self, pid: u32) -> Option<&LeakAlert> {
        self.alerts.iter().find(|a| a.pid == pid)
    }

    pub fn update(&mut self, processes: &[ProcessSample]) {
        if !self.enabled {
            self.alerts.clear();
            self.trackers.clear();
            return;
        }
        self.epoch = self.epoch.wrapping_add(1);
        let epoch = self.epoch;

        self.child_counts.clear();
        let identities: HashMap<_, _> = processes.iter().map(|p| (p.pid, p.create_time)).collect();
        for p in processes {
            if p.ppid != 0
                && p.ppid != p.pid
                && identities
                    .get(&p.ppid)
                    .is_some_and(|&created| created <= p.create_time)
            {
                let entry = self.child_counts.entry(p.ppid).or_insert(0);
                *entry = entry.saturating_add(1);
            }
        }

        for p in processes {
            if p.pid == 0 || p.pid == 4 {
                continue;
            }
            let mem = if p.private_working_set > 0 {
                p.private_working_set
            } else {
                p.commit_bytes
            };
            let children = self.child_counts.get(&p.pid).copied().unwrap_or(0);
            let tracker = self
                .trackers
                .entry(p.pid)
                .or_insert_with(|| ProcessTracker::new(p.create_time, epoch));
            if tracker.create_time != p.create_time {
                self.alerts.retain(|a| a.pid != p.pid);
                *tracker = ProcessTracker::new(p.create_time, epoch);
            }
            tracker.push(mem, p.handles, children, epoch);
        }

        self.trackers.retain(|_, t| t.last_epoch == epoch);
        let trackers = &self.trackers;
        let ignored = &self.ignored_names;
        self.alerts.retain(|a| {
            trackers.contains_key(&a.pid)
                && !ignored.iter().any(|n| n.eq_ignore_ascii_case(&a.name))
        });

        for p in processes {
            if p.pid == 0 || p.pid == 4 || self.is_ignored_name(&p.name) {
                continue;
            }
            let Some(tracker) = self.trackers.get(&p.pid) else {
                continue;
            };
            if let Some((kind, baseline_value, current_value, delta_value, consecutive_samples)) =
                tracker.evaluate()
            {
                if let Some(existing) = self.alerts.iter_mut().find(|a| a.pid == p.pid) {
                    existing.kind = kind;
                    existing.baseline_value = baseline_value;
                    existing.current_value = current_value;
                    existing.delta_value = delta_value;
                    existing.consecutive_samples = consecutive_samples;
                } else {
                    self.alerts.push(LeakAlert {
                        pid: p.pid,
                        name: p.name.clone(),
                        kind,
                        baseline_value,
                        current_value,
                        delta_value,
                        consecutive_samples,
                    });
                }
            } else {
                self.alerts.retain(|a| a.pid != p.pid);
            }
        }
    }
}
