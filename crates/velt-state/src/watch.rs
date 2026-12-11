//! Cross-run process watch store, 30-day hourly heatmap aggregation, and anomaly detection.

use std::collections::VecDeque;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use velt_core::{HistoryPoint, ProcessSample, app_data_dir};

const WATCH_MAGIC: &[u8; 4] = b"VLWT";
const WATCH_VERSION: u32 = 2;
const MAX_WATCH_FILE_BYTES: u64 = 16 * 1024 * 1024;

pub const WATCH_RETENTION_SECS: u64 = 7 * 24 * 3600;
pub const MAX_WATCHED_PROGRAMS: usize = 32;
pub const MAX_RUNS_PER_PROGRAM: usize = 16;
pub const MAX_SAMPLES_PER_RUN: usize = 360;

pub const HEATMAP_DAYS: usize = 30;
pub const HOURS_PER_DAY: usize = 24;
pub const DAY_SECS: u64 = 86_400;

pub const ANOMALY_CPU_THRESHOLD: f32 = 85.0;
pub const ANOMALY_MEM_THRESHOLD: f32 = 88.0;
pub const ANOMALY_MIN_SAMPLES: usize = 2;

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessWatchSample {
    pub timestamp_secs: u64,
    pub cpu_percent: f32,
    pub memory_bytes: u64,
    pub gpu_percent: f32,
    pub disk_bytes_per_sec: u64,
    pub threads: u32,
    pub handles: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessWatchRun {
    pub run_id: u64,
    pub pid: u32,
    pub create_time: i64,
    pub started_at_secs: u64,
    pub last_seen_secs: u64,
    pub ended: bool,
    pub samples: VecDeque<ProcessWatchSample>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RunStats {
    pub sample_count: usize,
    pub duration_secs: u64,
    pub peak_cpu: f32,
    pub avg_cpu: f32,
    pub peak_memory_bytes: u64,
    pub avg_memory_bytes: u64,
    pub peak_gpu: f32,
    pub avg_gpu: f32,
    pub peak_disk_bps: u64,
    pub avg_disk_bps: u64,
    pub peak_threads: u32,
    pub avg_threads: f32,
    pub peak_handles: u32,
    pub avg_handles: f32,
}

impl ProcessWatchRun {
    pub fn stats(&self) -> RunStats {
        if self.samples.is_empty() {
            return RunStats {
                duration_secs: self.last_seen_secs.saturating_sub(self.started_at_secs),
                ..RunStats::default()
            };
        }
        let mut peak_cpu = 0.0_f32;
        let mut sum_cpu = 0.0_f64;
        let mut peak_mem = 0_u64;
        let mut sum_mem = 0_u128;
        let mut peak_gpu = 0.0_f32;
        let mut sum_gpu = 0.0_f64;
        let mut peak_disk = 0_u64;
        let mut sum_disk = 0_u128;
        let mut peak_threads = 0_u32;
        let mut sum_threads = 0_u64;
        let mut peak_handles = 0_u32;
        let mut sum_handles = 0_u64;

        for s in &self.samples {
            peak_cpu = peak_cpu.max(s.cpu_percent);
            sum_cpu += f64::from(s.cpu_percent);
            peak_mem = peak_mem.max(s.memory_bytes);
            sum_mem += u128::from(s.memory_bytes);
            peak_gpu = peak_gpu.max(s.gpu_percent);
            sum_gpu += f64::from(s.gpu_percent);
            peak_disk = peak_disk.max(s.disk_bytes_per_sec);
            sum_disk += u128::from(s.disk_bytes_per_sec);
            peak_threads = peak_threads.max(s.threads);
            sum_threads += u64::from(s.threads);
            peak_handles = peak_handles.max(s.handles);
            sum_handles += u64::from(s.handles);
        }
        let n = self.samples.len() as f64;
        let n_u128 = self.samples.len() as u128;
        RunStats {
            sample_count: self.samples.len(),
            duration_secs: self.last_seen_secs.saturating_sub(self.started_at_secs),
            peak_cpu,
            avg_cpu: (sum_cpu / n) as f32,
            peak_memory_bytes: peak_mem,
            avg_memory_bytes: (sum_mem / n_u128) as u64,
            peak_gpu,
            avg_gpu: (sum_gpu / n) as f32,
            peak_disk_bps: peak_disk,
            avg_disk_bps: (sum_disk / n_u128) as u64,
            peak_threads,
            avg_threads: (sum_threads as f64 / n) as f32,
            peak_handles,
            avg_handles: (sum_handles as f64 / n) as f32,
        }
    }

    fn push_sample(&mut self, sample: ProcessWatchSample, cutoff_secs: u64) {
        while let Some(front) = self.samples.front() {
            if front.timestamp_secs < cutoff_secs || self.samples.len() >= MAX_SAMPLES_PER_RUN {
                self.samples.pop_front();
            } else {
                break;
            }
        }
        self.last_seen_secs = self.last_seen_secs.max(sample.timestamp_secs);
        self.samples.push_back(sample);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WatchedProgram {
    pub key: String,
    pub name: String,
    pub exe_path: String,
    pub watching: bool,
    pub next_run_id: u64,
    pub runs: VecDeque<Arc<ProcessWatchRun>>,
}

impl WatchedProgram {
    fn matches(&self, exe_path: &str, name: &str) -> bool {
        if self.exe_path.is_empty() {
            self.name.eq_ignore_ascii_case(name.trim())
        } else {
            self.exe_path.eq_ignore_ascii_case(exe_path.trim())
        }
    }

    fn matches_process(&self, p: &ProcessSample) -> bool {
        self.matches(&p.exe_path, &p.name)
            || (p.exe_path.is_empty()
                && self
                    .runs
                    .iter()
                    .any(|r| !r.ended && r.pid == p.pid && r.create_time == p.create_time))
    }

    fn prune(&mut self, cutoff_secs: u64) -> bool {
        let mut changed = false;
        for run in &mut self.runs {
            if run.last_seen_secs >= cutoff_secs
                && run.samples.iter().any(|s| s.timestamp_secs < cutoff_secs)
            {
                Arc::make_mut(run)
                    .samples
                    .retain(|s| s.timestamp_secs >= cutoff_secs);
                changed = true;
            }
        }
        let before = self.runs.len();
        self.runs.retain(|r| r.last_seen_secs >= cutoff_secs);
        changed || before != self.runs.len()
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ProcessWatchStore {
    pub programs: Vec<WatchedProgram>,
    pub dirty: bool,
    sample_revision: u64,
}

impl ProcessWatchStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// In-memory revision; advances even when a full sample queue keeps its length.
    pub fn sample_revision(&self) -> u64 {
        self.sample_revision
    }

    pub fn normalize_key(exe_path: &str, name: &str) -> String {
        let trimmed_exe = exe_path.trim();
        if !trimmed_exe.is_empty() {
            trimmed_exe.to_ascii_lowercase()
        } else {
            format!("name:{}", name.trim().to_ascii_lowercase())
        }
    }

    pub fn is_watching(&self, exe_path: &str, name: &str) -> bool {
        if self.programs.is_empty() {
            return false;
        }
        self.programs
            .iter()
            .any(|p| p.watching && p.matches(exe_path, name))
    }

    pub fn toggle_watch(
        &mut self,
        exe_path: &str,
        name: &str,
        initial_proc: Option<&ProcessSample>,
        now_secs: u64,
    ) -> Result<bool, WatchLimitReached> {
        let trimmed_exe = exe_path.trim();
        let trimmed_name = name.trim();
        if let Some(prog) = self.programs.iter_mut().find(|p| {
            p.matches(trimmed_exe, trimmed_name)
                || initial_proc.is_some_and(|sample| p.matches_process(sample))
        }) {
            prog.prune(now_secs.saturating_sub(WATCH_RETENTION_SECS));
            prog.watching = !prog.watching;
            if prog.watching
                && let Some(proc_item) = initial_proc
            {
                Self::record_program_sample(prog, &[proc_item], now_secs);
            } else if !prog.watching {
                for run in prog.runs.iter_mut().filter(|r| !r.ended) {
                    Arc::make_mut(run).ended = true;
                }
            }
            self.dirty = true;
            self.sample_revision = self.sample_revision.wrapping_add(1);
            return Ok(prog.watching);
        }

        if self.programs.len() >= MAX_WATCHED_PROGRAMS {
            return Err(WatchLimitReached);
        }
        let mut prog = WatchedProgram {
            key: Self::normalize_key(trimmed_exe, trimmed_name),
            name: trimmed_name.to_owned(),
            exe_path: trimmed_exe.to_owned(),
            watching: true,
            next_run_id: 1,
            runs: VecDeque::new(),
        };
        if let Some(proc_item) = initial_proc {
            Self::record_program_sample(&mut prog, &[proc_item], now_secs);
        }
        self.programs.push(prog);
        self.dirty = true;
        self.sample_revision = self.sample_revision.wrapping_add(1);
        Ok(true)
    }

    pub fn stop_watch_by_key(&mut self, key: &str) -> bool {
        let Some(prog) = self.programs.iter_mut().find(|p| p.key == key) else {
            return false;
        };
        prog.watching = false;
        for run in prog.runs.iter_mut().filter(|r| !r.ended) {
            Arc::make_mut(run).ended = true;
        }
        self.dirty = true;
        self.sample_revision = self.sample_revision.wrapping_add(1);
        true
    }

    pub fn remove_program_by_key(&mut self, key: &str) -> bool {
        let before = self.programs.len();
        self.programs.retain(|p| p.key != key || p.watching);
        let changed = self.programs.len() != before;
        self.dirty |= changed;
        if changed {
            self.sample_revision = self.sample_revision.wrapping_add(1);
        }
        changed
    }

    fn record_program_sample(
        prog: &mut WatchedProgram,
        matching: &[&ProcessSample],
        now_secs: u64,
    ) -> bool {
        let cutoff = now_secs.saturating_sub(WATCH_RETENTION_SECS);
        let mut changed = false;
        for run in &mut prog.runs {
            if !run.ended
                && !matching
                    .iter()
                    .any(|p| p.pid == run.pid && p.create_time == run.create_time)
            {
                Arc::make_mut(run).ended = true;
                changed = true;
            }
        }
        for p in matching {
            let existing = prog
                .runs
                .iter()
                .position(|r| !r.ended && r.pid == p.pid && r.create_time == p.create_time);
            let index = if let Some(index) = existing {
                index
            } else {
                if prog.runs.len() >= MAX_RUNS_PER_PROGRAM {
                    let Some(index) = prog.runs.iter().position(|r| r.ended) else {
                        continue;
                    };
                    prog.runs.remove(index);
                }
                let run_id = prog.next_run_id.max(1);
                prog.next_run_id = run_id.saturating_add(1);
                prog.runs.push_back(Arc::new(ProcessWatchRun {
                    run_id,
                    pid: p.pid,
                    create_time: p.create_time,
                    started_at_secs: now_secs,
                    last_seen_secs: now_secs,
                    ended: false,
                    samples: VecDeque::new(),
                }));
                prog.runs.len() - 1
            };
            if let Some(run) = prog.runs.get_mut(index) {
                Arc::make_mut(run).push_sample(
                    ProcessWatchSample {
                        timestamp_secs: now_secs,
                        cpu_percent: p.cpu_percent.clamp(0.0, 100.0),
                        memory_bytes: p.private_working_set,
                        gpu_percent: p.gpu_percent.clamp(0.0, 100.0),
                        disk_bytes_per_sec: p.disk_bytes_per_sec,
                        threads: p.threads,
                        handles: p.handles,
                    },
                    cutoff,
                );
                changed = true;
            }
        }
        changed
    }

    pub fn record_snapshot(&mut self, processes: &[ProcessSample], now_secs: u64) -> bool {
        let mut changed = false;
        let mut matched = Vec::new();
        for prog in &mut self.programs {
            if prog.watching
                && prog.exe_path.is_empty()
                && let Some(p) = processes.iter().find(|p| {
                    !p.exe_path.is_empty()
                        && prog
                            .runs
                            .iter()
                            .any(|r| !r.ended && r.pid == p.pid && r.create_time == p.create_time)
                })
            {
                prog.exe_path = p.exe_path.trim().to_owned();
                prog.key = Self::normalize_key(&prog.exe_path, &prog.name);
                changed = true;
            }
        }
        changed |= self.merge_duplicate_programs();
        for prog in &mut self.programs {
            changed |= prog.prune(now_secs.saturating_sub(WATCH_RETENTION_SECS));
            if !prog.watching {
                continue;
            }
            matched.clear();
            matched.extend(
                processes
                    .iter()
                    .filter(|p| p.pid != 0 && prog.matches_process(p)),
            );
            changed |= Self::record_program_sample(prog, &matched, now_secs);
        }
        self.dirty |= changed;
        if changed {
            self.sample_revision = self.sample_revision.wrapping_add(1);
        }
        changed
    }

    fn merge_duplicate_programs(&mut self) -> bool {
        let mut changed = false;
        let mut index = 0;
        while index < self.programs.len() {
            let duplicate = self.programs[..index]
                .iter()
                .position(|p| p.key == self.programs[index].key);
            let Some(target) = duplicate else {
                index += 1;
                continue;
            };
            let other = self.programs.remove(index);
            let program = &mut self.programs[target];
            program.watching |= other.watching;
            for mut run in other.runs {
                Arc::make_mut(&mut run).run_id = program.next_run_id;
                program.next_run_id = program.next_run_id.saturating_add(1);
                program.runs.push_back(run);
            }
            while program.runs.len() > MAX_RUNS_PER_PROGRAM {
                let oldest = program
                    .runs
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, r)| (!r.ended, r.last_seen_secs))
                    .map_or(0, |(i, _)| i);
                program.runs.remove(oldest);
            }
            changed = true;
        }
        changed
    }

    pub fn default_file_path() -> Option<PathBuf> {
        app_data_dir().map(|dir| dir.join("process_watch.bin"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::default_file_path() else {
            return Self::new();
        };
        Self::load_from_path(&path)
    }

    pub fn load_from_path(path: &Path) -> Self {
        let Ok(file) = std::fs::File::open(path) else {
            return Self::new();
        };
        if file
            .metadata()
            .map_or(true, |m| m.len() > MAX_WATCH_FILE_BYTES)
        {
            return Self::new();
        }
        let mut bytes = Vec::new();
        if file
            .take(MAX_WATCH_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() as u64 > MAX_WATCH_FILE_BYTES
        {
            return Self::new();
        }
        Self::decode(&bytes).unwrap_or_default()
    }

    pub fn save_to_path(&self, path: &Path) -> io::Result<()> {
        velt_core::atomic_write_file(path, &self.encode())
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut estimated = 12usize;
        for prog in &self.programs {
            estimated = estimated
                .saturating_add(25)
                .saturating_add(prog.key.len())
                .saturating_add(prog.name.len())
                .saturating_add(prog.exe_path.len());
            for run in &prog.runs {
                estimated = estimated
                    .saturating_add(41)
                    .saturating_add(run.samples.len().saturating_mul(40));
            }
        }
        let mut out = Vec::with_capacity(estimated);
        out.extend_from_slice(WATCH_MAGIC);
        out.extend_from_slice(&WATCH_VERSION.to_le_bytes());
        out.extend_from_slice(&(self.programs.len() as u32).to_le_bytes());
        for prog in &self.programs {
            write_str(&mut out, &prog.key);
            write_str(&mut out, &prog.name);
            write_str(&mut out, &prog.exe_path);
            out.push(u8::from(prog.watching));
            out.extend_from_slice(&prog.next_run_id.to_le_bytes());
            out.extend_from_slice(&(prog.runs.len() as u32).to_le_bytes());
            for run in &prog.runs {
                out.extend_from_slice(&run.run_id.to_le_bytes());
                out.extend_from_slice(&run.pid.to_le_bytes());
                out.extend_from_slice(&run.create_time.to_le_bytes());
                out.extend_from_slice(&run.started_at_secs.to_le_bytes());
                out.extend_from_slice(&run.last_seen_secs.to_le_bytes());
                out.push(u8::from(run.ended));
                out.extend_from_slice(&(run.samples.len() as u32).to_le_bytes());
                for s in &run.samples {
                    out.extend_from_slice(&s.timestamp_secs.to_le_bytes());
                    out.extend_from_slice(&s.cpu_percent.to_le_bytes());
                    out.extend_from_slice(&s.memory_bytes.to_le_bytes());
                    out.extend_from_slice(&s.gpu_percent.to_le_bytes());
                    out.extend_from_slice(&s.disk_bytes_per_sec.to_le_bytes());
                    out.extend_from_slice(&s.threads.to_le_bytes());
                    out.extend_from_slice(&s.handles.to_le_bytes());
                }
            }
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        let decoded = (|| -> Option<Self> {
            let mut store = Self::new();
            let mut r = ByteReader::new(bytes);
            let magic = r.read_bytes(4)?;
            if magic != WATCH_MAGIC {
                return None;
            }
            let ver = r.read_u32()?;
            if !matches!(ver, 1 | WATCH_VERSION) {
                return None;
            }
            let prog_count = r.read_u32()?;
            if prog_count as usize > MAX_WATCHED_PROGRAMS {
                return None;
            }
            store.programs.reserve_exact(prog_count as usize);
            for _ in 0..prog_count {
                let key = r.read_str()?;
                let name = r.read_str()?;
                let exe_path = r.read_str()?;
                let watching = r.read_u8().map(|v| v != 0)?;
                let next_run_id = r.read_u64()?;
                let run_count = r.read_u32()?;
                if run_count as usize > MAX_RUNS_PER_PROGRAM {
                    return None;
                }
                let mut runs = VecDeque::with_capacity(run_count as usize);
                for _ in 0..run_count {
                    let run_id = r.read_u64()?;
                    let pid = r.read_u32()?;
                    let create_time = r.read_i64()?;
                    let started_at_secs = r.read_u64()?;
                    let last_seen_secs = r.read_u64()?;
                    let ended = r.read_u8().map(|v| v != 0)?;
                    let sample_count = r.read_u32()?;
                    if sample_count as usize > MAX_SAMPLES_PER_RUN {
                        return None;
                    }
                    let mut samples = VecDeque::with_capacity(sample_count as usize);
                    for _ in 0..sample_count {
                        let timestamp_secs = r.read_u64()?;
                        let cpu_percent = r.read_f32()?;
                        let memory_bytes = r.read_u64()?;
                        let gpu_percent = r.read_f32()?;
                        let disk_bytes_per_sec = r.read_u64()?;
                        let threads = r.read_u32()?;
                        let handles = r.read_u32()?;
                        samples.push_back(ProcessWatchSample {
                            timestamp_secs,
                            cpu_percent,
                            memory_bytes,
                            gpu_percent,
                            disk_bytes_per_sec,
                            threads,
                            handles,
                        });
                    }
                    runs.push_back(Arc::new(ProcessWatchRun {
                        run_id,
                        pid,
                        create_time,
                        started_at_secs,
                        last_seen_secs,
                        // Version 1 could aggregate several processes into one run.
                        ended: ended || ver == 1,
                        samples,
                    }));
                }
                store.programs.push(WatchedProgram {
                    key,
                    name,
                    exe_path,
                    watching,
                    next_run_id,
                    runs,
                });
            }
            store.dirty = store.merge_duplicate_programs() || ver == 1;
            (r.pos == bytes.len()).then_some(store)
        })();
        decoded
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid process watch data"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchLimitReached;

impl std::fmt::Display for WatchLimitReached {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "watch limit of {MAX_WATCHED_PROGRAMS} programs reached")
    }
}

impl std::error::Error for WatchLimitReached {}

#[derive(Default)]
struct PendingWatchSave {
    latest: Option<ProcessWatchStore>,
    stopping: bool,
    error: Option<io::Error>,
}

/// One writer per watch file; pending snapshots coalesce and shutdown drains the latest one.
pub struct ProcessWatchWriter {
    pending: Arc<(Mutex<PendingWatchSave>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl ProcessWatchWriter {
    pub fn new(path: PathBuf) -> io::Result<Self> {
        Self::start(move |store| store.save_to_path(&path))
    }

    fn start(
        mut save: impl FnMut(&ProcessWatchStore) -> io::Result<()> + Send + 'static,
    ) -> io::Result<Self> {
        let pending = Arc::new((Mutex::new(PendingWatchSave::default()), Condvar::new()));
        let shared = pending.clone();
        let thread = std::thread::Builder::new()
            .name("velt-watch-save".into())
            .spawn(Box::new(move || {
                let (lock, ready) = &*shared;
                loop {
                    let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                    while state.latest.is_none() && !state.stopping {
                        state = ready.wait(state).unwrap_or_else(|e| e.into_inner());
                    }
                    let Some(store) = state.latest.take() else {
                        break;
                    };
                    drop(state);
                    let result = save(&store);
                    let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                    state.error = result.err();
                }
            }) as Box<dyn FnOnce() + Send>)?;
        Ok(Self {
            pending,
            thread: Some(thread),
        })
    }

    /// Encoding and file I/O run only on the writer thread.
    pub fn save_async(&self, store: &mut ProcessWatchStore) {
        let snapshot = store.clone();
        let (lock, ready) = &*self.pending;
        let replaced = {
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            state.latest.replace(snapshot)
        };
        store.dirty = false;
        ready.notify_one();
        drop(replaced);
    }

    pub fn take_error(&self) -> Option<io::Error> {
        self.pending
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .error
            .take()
    }

    pub fn finish(&mut self) -> io::Result<()> {
        {
            let (lock, ready) = &*self.pending;
            lock.lock().unwrap_or_else(|e| e.into_inner()).stopping = true;
            ready.notify_one();
        }
        if let Some(thread) = self.thread.take() {
            thread
                .join()
                .map_err(|_| io::Error::other("watch writer stopped unexpectedly"))?;
        }
        self.take_error().map_or(Ok(()), Err)
    }
}

impl Drop for ProcessWatchWriter {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

fn write_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    let len = bytes.len().min(u16::MAX as usize) as u16;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&bytes[..len as usize]);
}

struct ByteReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn read_bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        if end > self.buf.len() {
            return None;
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Some(slice)
    }

    fn read_u8(&mut self) -> Option<u8> {
        Some(self.read_bytes(1)?[0])
    }

    fn read_u32(&mut self) -> Option<u32> {
        let b = self.read_bytes(4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u64(&mut self) -> Option<u64> {
        let b = self.read_bytes(8)?;
        Some(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_i64(&mut self) -> Option<i64> {
        let b = self.read_bytes(8)?;
        Some(i64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_f32(&mut self) -> Option<f32> {
        let b = self.read_bytes(4)?;
        Some(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_str(&mut self) -> Option<String> {
        let b = self.read_bytes(2)?;
        let len = u16::from_le_bytes([b[0], b[1]]) as usize;
        let sbytes = self.read_bytes(len)?;
        Some(String::from_utf8_lossy(sbytes).into_owned())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HeatmapCell {
    pub day_offset: u8,
    pub hour: u8,
    pub sample_count: u32,
    pub avg_cpu: f32,
    pub peak_cpu: f32,
    pub avg_mem: f32,
    pub peak_mem: f32,
    pub bucket_start_secs: u64,
    pub bucket_end_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct HourlyHeatmap30d {
    pub cells: Vec<HeatmapCell>,
    pub window_start_secs: u64,
    pub active_days: usize,
    pub active_hours: usize,
}

pub fn build_30d_heatmap(
    points: &[HistoryPoint],
    now_secs: u64,
    offset_at: impl Fn(u64) -> i64,
) -> HourlyHeatmap30d {
    let tz_offset_secs = offset_at(now_secs);
    let local_now = (now_secs as i64).saturating_add(tz_offset_secs);
    let today_day = local_now.div_euclid(DAY_SECS as i64);
    let first_day = today_day - (HEATMAP_DAYS as i64 - 1);
    let window_start_local = first_day * DAY_SECS as i64;
    let utc_from_local = |local: i64| {
        let estimate = local.saturating_sub(tz_offset_secs).max(0) as u64;
        local.saturating_sub(offset_at(estimate)).max(0) as u64
    };
    let window_start_secs = utc_from_local(window_start_local);

    let mut cells = Vec::with_capacity(HEATMAP_DAYS * HOURS_PER_DAY);
    let mut sum_cpu = vec![0.0_f64; HEATMAP_DAYS * HOURS_PER_DAY];
    let mut sum_mem = vec![0.0_f64; HEATMAP_DAYS * HOURS_PER_DAY];

    for d in 0..HEATMAP_DAYS {
        for h in 0..HOURS_PER_DAY {
            let bucket_local = (first_day + d as i64) * DAY_SECS as i64 + (h as i64) * 3600;
            let bucket_utc = utc_from_local(bucket_local);
            cells.push(HeatmapCell {
                day_offset: d as u8,
                hour: h as u8,
                sample_count: 0,
                avg_cpu: 0.0,
                peak_cpu: 0.0,
                avg_mem: 0.0,
                peak_mem: 0.0,
                bucket_start_secs: bucket_utc,
                bucket_end_secs: bucket_utc.saturating_add(3600),
            });
        }
    }

    for p in points {
        let local_ts = (p.timestamp_secs as i64).saturating_add(offset_at(p.timestamp_secs));
        let day = local_ts.div_euclid(DAY_SECS as i64);
        if day < first_day || day > today_day {
            continue;
        }
        let d_idx = (day - first_day) as usize;
        let h_idx = (local_ts.rem_euclid(DAY_SECS as i64) / 3600) as usize;
        let idx = d_idx * HOURS_PER_DAY + h_idx;
        let cell = &mut cells[idx];
        let bucket_start = p
            .timestamp_secs
            .saturating_sub(local_ts.rem_euclid(3600) as u64);
        let bucket_end = bucket_start.saturating_add(3600);
        if cell.sample_count == 0 {
            cell.bucket_start_secs = bucket_start;
            cell.bucket_end_secs = bucket_end;
        } else {
            cell.bucket_start_secs = cell.bucket_start_secs.min(bucket_start);
            cell.bucket_end_secs = cell.bucket_end_secs.max(bucket_end);
        }
        cell.sample_count = cell.sample_count.saturating_add(1);
        let cpu = velt_core::round_history_percent(p.cpu_percent);
        let mem = velt_core::round_history_percent(p.memory_percent);
        cell.peak_cpu = cell.peak_cpu.max(cpu);
        cell.peak_mem = cell.peak_mem.max(mem);
        sum_cpu[idx] += f64::from(cpu);
        sum_mem[idx] += f64::from(mem);
    }

    let mut day_active = [false; HEATMAP_DAYS];
    let mut active_hours = 0_usize;
    for (idx, cell) in cells.iter_mut().enumerate() {
        if cell.sample_count > 0 {
            let n = f64::from(cell.sample_count);
            cell.avg_cpu = (sum_cpu[idx] / n) as f32;
            cell.avg_mem = (sum_mem[idx] / n) as f32;
            day_active[cell.day_offset as usize] = true;
            active_hours += 1;
        }
    }
    let active_days = day_active.iter().filter(|&&v| v).count();

    HourlyHeatmap30d {
        cells,
        window_start_secs,
        active_days,
        active_hours,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnomalyKind {
    CpuHigh,
    MemoryTight,
}

impl AnomalyKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::CpuHigh => "CPU 持续高负载",
            Self::MemoryTight => "内存紧张",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnomalyEvent {
    pub kind: AnomalyKind,
    pub start_secs: u64,
    pub end_secs: u64,
    pub peak_value: f32,
    pub avg_value: f32,
    pub sample_count: usize,
}

pub fn detect_anomalies(points: &[HistoryPoint]) -> Vec<AnomalyEvent> {
    let mut events = Vec::new();
    collect_threshold_runs(
        points,
        AnomalyKind::CpuHigh,
        ANOMALY_CPU_THRESHOLD,
        |p| p.cpu_percent,
        &mut events,
    );
    collect_threshold_runs(
        points,
        AnomalyKind::MemoryTight,
        ANOMALY_MEM_THRESHOLD,
        |p| p.memory_percent,
        &mut events,
    );
    events.sort_unstable_by(|a, b| {
        b.end_secs
            .cmp(&a.end_secs)
            .then_with(|| b.start_secs.cmp(&a.start_secs))
    });
    events
}

fn collect_threshold_runs(
    points: &[HistoryPoint],
    kind: AnomalyKind,
    threshold: f32,
    value_of: fn(&HistoryPoint) -> f32,
    out: &mut Vec<AnomalyEvent>,
) {
    let mut active: Option<AnomalyEvent> = None;
    let finish = |active: &mut Option<AnomalyEvent>, out: &mut Vec<AnomalyEvent>| {
        if let Some(event) = active.take()
            && event.sample_count >= ANOMALY_MIN_SAMPLES
        {
            out.push(event);
        }
    };
    for p in points {
        if active.as_ref().is_some_and(|e| {
            p.timestamp_secs <= e.end_secs
                || p.timestamp_secs - e.end_secs > velt_core::HISTORY_SAMPLE_SECS * 2
        }) {
            finish(&mut active, out);
        }
        let v = velt_core::round_history_percent(value_of(p));
        if v < threshold {
            finish(&mut active, out);
            continue;
        }
        if let Some(event) = &mut active {
            event.end_secs = p.timestamp_secs;
            event.peak_value = event.peak_value.max(v);
            event.avg_value = ((f64::from(event.avg_value) * event.sample_count as f64
                + f64::from(v))
                / (event.sample_count + 1) as f64) as f32;
            event.sample_count += 1;
        } else {
            active = Some(AnomalyEvent {
                kind,
                start_secs: p.timestamp_secs,
                end_secs: p.timestamp_secs,
                peak_value: v,
                avg_value: v,
                sample_count: 1,
            });
        }
    }
    finish(&mut active, out);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_aggregate_runs_are_sealed_before_instance_sampling() {
        let mut store = ProcessWatchStore::new();
        let process = make_proc(10, 100, "worker.exe", "", 10.0, 100);
        store
            .toggle_watch("", &process.name, Some(&process), 1000)
            .unwrap();
        let mut bytes = store.encode();
        bytes[4..8].copy_from_slice(&1_u32.to_le_bytes());
        let mut migrated = ProcessWatchStore::decode(&bytes).unwrap();
        assert!(migrated.dirty);
        assert!(migrated.programs[0].runs[0].ended);
        migrated.record_snapshot(&[process], 1060);
        assert_eq!(migrated.programs[0].runs.len(), 2);
        assert_eq!(migrated.programs[0].runs[0].samples.len(), 1);
        assert!(!migrated.programs[0].runs[1].ended);
        assert_eq!(&migrated.encode()[4..8], &WATCH_VERSION.to_le_bytes());
    }

    #[test]
    fn path_upgrade_merges_disabled_history_and_keeps_run_ids_unique() {
        let mut store = ProcessWatchStore::new();
        let old = make_proc(9, 90, "worker.exe", r"C:\Apps\worker.exe", 10.0, 100);
        store
            .toggle_watch(&old.exe_path, &old.name, Some(&old), 900)
            .unwrap();
        store.stop_watch_by_key(&ProcessWatchStore::normalize_key(&old.exe_path, &old.name));
        let mut process = make_proc(10, 100, "worker.exe", "", 10.0, 100);
        store
            .toggle_watch("", &process.name, Some(&process), 1000)
            .unwrap();
        process.exe_path = old.exe_path.clone();
        store.record_snapshot(&[process], 1060);
        assert_eq!(store.programs.len(), 1);
        let program = &store.programs[0];
        assert!(program.watching);
        assert_eq!(program.runs.len(), 2);
        assert_ne!(program.runs[0].run_id, program.runs[1].run_id);
        assert!(program.runs[0].ended);
        assert_eq!(program.runs[1].samples.len(), 2);
        assert_eq!(
            ProcessWatchStore::decode(&store.encode()).unwrap().programs,
            store.programs
        );
    }

    #[test]
    fn removing_only_stopped_programs_frees_a_watch_slot() {
        let mut store = ProcessWatchStore::new();
        for i in 0..MAX_WATCHED_PROGRAMS {
            store
                .toggle_watch("", &format!("p{i}"), None, 1000)
                .unwrap();
        }
        assert!(!store.remove_program_by_key("name:p0"));
        store.stop_watch_by_key("name:p0");
        let revision = store.sample_revision();
        assert!(store.remove_program_by_key("name:p0"));
        assert!(store.sample_revision() > revision);
        assert_eq!(store.toggle_watch("", "extra", None, 1000), Ok(true));
        assert_eq!(store.programs.len(), MAX_WATCHED_PROGRAMS);
    }

    #[test]
    fn save_snapshot_shares_sealed_runs_and_isolates_live_samples() {
        let mut store = ProcessWatchStore::new();
        let old = make_proc(9, 90, "worker.exe", "", 10.0, 100);
        store.toggle_watch("", &old.name, Some(&old), 900).unwrap();
        let live = make_proc(10, 100, "worker.exe", "", 10.0, 100);
        store.record_snapshot(std::slice::from_ref(&live), 1000);
        let saved = store.clone();
        assert!(Arc::ptr_eq(
            &store.programs[0].runs[0],
            &saved.programs[0].runs[0]
        ));
        store.record_snapshot(&[live], 1060);
        assert!(Arc::ptr_eq(
            &store.programs[0].runs[0],
            &saved.programs[0].runs[0]
        ));
        assert_eq!(saved.programs[0].runs[1].samples.len(), 1);
        assert_eq!(store.programs[0].runs[1].samples.len(), 2);
    }

    #[test]
    fn heatmap_uses_each_samples_offset_across_both_dst_transitions() {
        let transition = 40 * DAY_SECS + 7 * 3600;
        let spring = [
            make_history(transition - 1800, 20.0, 30.0),
            make_history(transition + 1800, 40.0, 50.0),
        ];
        let heatmap = build_30d_heatmap(&spring, transition + DAY_SECS, |ts| {
            if ts < transition {
                -5 * 3600
            } else {
                -4 * 3600
            }
        });
        assert_eq!(heatmap.cells[28 * 24 + 1].sample_count, 1);
        assert_eq!(heatmap.cells[28 * 24 + 2].sample_count, 0);
        assert_eq!(heatmap.cells[28 * 24 + 3].sample_count, 1);

        let fall_transition = 40 * DAY_SECS + 6 * 3600;
        let fall = [
            make_history(fall_transition - 1800, 20.0, 30.0),
            make_history(fall_transition + 1800, 40.0, 50.0),
        ];
        let heatmap = build_30d_heatmap(&fall, fall_transition + DAY_SECS, |ts| {
            if ts < fall_transition {
                -4 * 3600
            } else {
                -5 * 3600
            }
        });
        let repeated = &heatmap.cells[28 * 24 + 1];
        assert_eq!(repeated.sample_count, 2);
        assert_eq!(repeated.bucket_start_secs, fall_transition - 3600);
        assert_eq!(repeated.bucket_end_secs, fall_transition + 3600);
    }

    use velt_core::{ProcessCategory, ProcessGroup, TopProcessStat};

    #[test]
    fn sample_revision_advances_at_capacity_even_with_repeated_timestamps() {
        let mut store = ProcessWatchStore::new();
        let p = make_proc(10, 100, "worker.exe", "worker.exe", 10.0, 100);
        store
            .toggle_watch("worker.exe", "worker.exe", Some(&p), 1000)
            .unwrap();
        for _ in 1..MAX_SAMPLES_PER_RUN {
            assert!(store.record_snapshot(std::slice::from_ref(&p), 1000));
        }
        let before = store.sample_revision();
        assert_eq!(store.programs[0].runs[0].samples.len(), MAX_SAMPLES_PER_RUN);
        assert!(store.record_snapshot(&[p], 1000));
        assert!(store.sample_revision() > before);
        assert_eq!(store.programs[0].runs[0].samples.len(), MAX_SAMPLES_PER_RUN);
        let decoded = ProcessWatchStore::decode(&store.encode()).unwrap();
        assert_eq!(decoded.programs, store.programs);
        assert_eq!(decoded.sample_revision(), 0);
    }

    #[test]
    fn instances_are_recorded_independently_and_end_independently() {
        let mut store = ProcessWatchStore::new();
        let a = make_proc(10, 100, "worker.exe", "worker.exe", 10.0, 100);
        let b = make_proc(11, 110, "worker.exe", "worker.exe", 20.0, 200);
        store
            .toggle_watch("worker.exe", "worker.exe", Some(&a), 1000)
            .unwrap();
        store.record_snapshot(&[a.clone(), b.clone()], 1060);
        let runs = &store.programs[0].runs;
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].stats().peak_memory_bytes, 100 * 1024 * 1024);
        assert_eq!(runs[1].stats().peak_memory_bytes, 200 * 1024 * 1024);
        store.record_snapshot(&[b], 1120);
        assert!(store.programs[0].runs[0].ended);
        assert!(!store.programs[0].runs[1].ended);
        let restarted = make_proc(10, 200, "worker.exe", "worker.exe", 5.0, 50);
        store.record_snapshot(&[restarted], 1180);
        assert_eq!(store.programs[0].runs.len(), 3);
        assert_eq!(store.programs[0].runs[2].create_time, 200);
    }

    #[test]
    fn missing_path_upgrades_without_splitting_the_run() {
        let mut store = ProcessWatchStore::new();
        let mut p = make_proc(10, 100, "worker.exe", "", 10.0, 100);
        store.toggle_watch("", &p.name, Some(&p), 1000).unwrap();
        p.exe_path = Arc::from(r"C:\Apps\worker.exe");
        store.record_snapshot(&[p.clone()], 1060);
        assert_eq!(store.programs.len(), 1);
        assert_eq!(store.programs[0].runs.len(), 1);
        assert_eq!(store.programs[0].runs[0].samples.len(), 2);
        assert!(store.is_watching(r"c:\apps\worker.exe", "worker.exe"));
        p.exe_path = Arc::from("");
        store.record_snapshot(&[p], 1120);
        assert!(!store.programs[0].runs[0].ended);
        assert_eq!(store.programs[0].runs[0].samples.len(), 3);
    }

    #[test]
    fn exit_stays_dirty_until_saved_and_stopped_programs_expire() {
        let mut store = ProcessWatchStore::new();
        let p = make_proc(10, 100, "worker.exe", "", 10.0, 100);
        store.toggle_watch("", &p.name, Some(&p), 1000).unwrap();
        store.dirty = false;
        assert!(store.record_snapshot(&[], 1001));
        assert!(!store.record_snapshot(&[], 1002));
        assert!(store.dirty);
        store.stop_watch_by_key("name:worker.exe");
        store.dirty = false;
        assert!(store.record_snapshot(&[], 1001 + WATCH_RETENTION_SECS));
        assert!(store.programs[0].runs.is_empty());
        assert!(store.dirty);
    }

    #[test]
    fn watch_limit_rejects_without_removing_any_history() {
        let mut store = ProcessWatchStore::new();
        for i in 0..MAX_WATCHED_PROGRAMS {
            store
                .toggle_watch("", &format!("p{i}.exe"), None, 1000)
                .unwrap();
        }
        let before = store.programs.clone();
        assert_eq!(
            store.toggle_watch("", "extra.exe", None, 1000),
            Err(WatchLimitReached)
        );
        assert_eq!(store.programs, before);
        assert_eq!(store.toggle_watch("", "p0.exe", None, 1000), Ok(false));
    }

    #[test]
    fn decode_rejects_oversized_counts_and_truncated_records() {
        let mut store = ProcessWatchStore::new();
        let p = make_proc(10, 100, "worker.exe", "", 10.0, 100);
        store.toggle_watch("", &p.name, Some(&p), 1000).unwrap();
        let encoded = store.encode();
        let prog = &store.programs[0];
        let run_count_offset =
            12 + 6 + prog.key.len() + prog.name.len() + prog.exe_path.len() + 1 + 8;
        for (offset, count) in [
            (8, MAX_WATCHED_PROGRAMS + 1),
            (run_count_offset, MAX_RUNS_PER_PROGRAM + 1),
            (run_count_offset + 41, MAX_SAMPLES_PER_RUN + 1),
        ] {
            let mut bytes = encoded.clone();
            bytes[offset..offset + 4].copy_from_slice(&(count as u32).to_le_bytes());
            assert_eq!(
                ProcessWatchStore::decode(&bytes).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        for end in 0..encoded.len() {
            assert!(ProcessWatchStore::decode(&encoded[..end]).is_err());
        }
    }

    #[test]
    fn oversized_watch_file_is_not_loaded() -> io::Result<()> {
        let path =
            std::env::temp_dir().join(format!("velt-watch-limit-{}.bin", std::process::id()));
        let file = std::fs::File::create(&path)?;
        file.set_len(MAX_WATCH_FILE_BYTES + 1)?;
        drop(file);
        assert!(ProcessWatchStore::load_from_path(&path).programs.is_empty());
        std::fs::remove_file(path)
    }

    #[test]
    fn async_writer_coalesces_in_order_and_flushes_exit_state() {
        let path =
            std::env::temp_dir().join(format!("velt-watch-order-{}.bin", std::process::id()));
        let output = path.clone();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let (written_tx, written_rx) = std::sync::mpsc::channel();
        let caller = std::thread::current().id();
        let mut first = true;
        let mut writer = ProcessWatchWriter::start(move |store| {
            assert_ne!(std::thread::current().id(), caller);
            if first {
                first = false;
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            }
            store.save_to_path(&output)?;
            written_tx
                .send(store.programs[0].runs[0].samples.len())
                .unwrap();
            Ok(())
        })
        .unwrap();
        let mut store = ProcessWatchStore::new();
        let p = make_proc(10, 100, "worker.exe", "", 10.0, 100);
        store.toggle_watch("", &p.name, Some(&p), 1000).unwrap();
        writer.save_async(&mut store);
        entered_rx.recv().unwrap();
        store.record_snapshot(&[p], 1001);
        writer.save_async(&mut store);
        store.record_snapshot(&[], 1002);
        assert!(store.dirty);
        writer.save_async(&mut store);
        release_tx.send(()).unwrap();
        writer.finish().unwrap();
        assert_eq!(written_rx.into_iter().collect::<Vec<_>>(), [1, 2]);
        let saved = ProcessWatchStore::load_from_path(&path);
        assert!(saved.programs[0].runs[0].ended);
        assert_eq!(saved.programs, store.programs);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn writer_reports_save_failure_on_shutdown() {
        let mut writer = ProcessWatchWriter::start(|_| Err(io::Error::other("disk full"))).unwrap();
        writer.save_async(&mut ProcessWatchStore::new());
        assert!(writer.finish().is_err());
    }

    #[test]
    fn anomaly_runs_break_at_gaps_and_clock_rollback() {
        let points = [1000, 1060, 2000, 2060, 500, 560].map(|t| make_history(t, 90.0, 30.0));
        let events = detect_anomalies(&points);
        assert_eq!(events.len(), 3);
        assert!(
            events
                .iter()
                .all(|e| e.sample_count == 2 && e.end_secs - e.start_secs == 60)
        );
    }

    #[test]
    fn thresholds_match_persisted_tenths() {
        let points = [
            make_history(1000, 84.96, 87.96),
            make_history(1060, 84.96, 87.96),
        ];
        let events = detect_anomalies(&points);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].peak_value, 85.0);
        assert_eq!(events[1].peak_value, 88.0);
        let heatmap = build_30d_heatmap(&points, 1060, |_| 0);
        let cell = heatmap.cells.iter().find(|c| c.sample_count != 0).unwrap();
        assert_eq!(cell.peak_cpu, 85.0);
        assert_eq!(cell.peak_mem, 88.0);
    }

    #[test]
    fn heatmap_uses_positive_negative_and_half_hour_offsets() {
        let now = 40 * DAY_SECS;
        for offset in [8 * 3600, -5 * 3600, 5 * 3600 + 1800] {
            let points = [make_history(now, 20.0, 30.0)];
            let hm = build_30d_heatmap(&points, now, |_| offset);
            let cell = hm.cells.iter().find(|c| c.sample_count == 1).unwrap();
            let local = now as i64 + offset;
            assert_eq!(
                i64::from(cell.hour),
                local.rem_euclid(DAY_SECS as i64) / 3600
            );
            assert!(now >= cell.bucket_start_secs && now < cell.bucket_start_secs + 3600);
            assert_eq!((cell.bucket_start_secs as i64 + offset).rem_euclid(3600), 0);
        }
    }

    fn make_proc(
        pid: u32,
        create_time: i64,
        name: &str,
        exe_path: &str,
        cpu: f32,
        mem_mb: u64,
    ) -> ProcessSample {
        ProcessSample {
            pid,
            ppid: 1,
            name: name.to_owned(),
            group: ProcessGroup::App,
            cpu_percent: cpu,
            private_working_set: mem_mb * 1024 * 1024,
            working_set_size: 0,
            disk_bytes_per_sec: 4096,
            net_bps: 0,
            threads: 8,
            handles: 120,
            priority_base: 8,
            is_suspended: false,
            session_id: 1,
            commit_bytes: mem_mb * 1024 * 1024,
            kernel_percent: 0.0,
            user_percent: cpu,
            read_total_bytes: 0,
            write_total_bytes: 0,
            create_time,
            exe_path: exe_path.to_owned().into(),
            file_description: String::new().into(),
            window_title: String::new(),
            subprocess_role: String::new(),
            semantic_tag: String::new(),
            user: String::new().into(),
            arch: "x64".to_owned(),
            integrity: String::new(),
            is_efficiency_mode: false,
            is_hung: false,
            has_visible_window: true,
            category: ProcessCategory::App,
            gpu_percent: 12.5,
            context_switches: 0,
            hard_faults: 0,
            paged_pool_bytes: 0,
            non_paged_pool_bytes: 0,
            gpu_dedicated_bytes: 0,
            gpu_shared_bytes: 0,
            command_line: String::new().into(),
            file_version: String::new().into(),
        }
    }

    fn make_history(ts: u64, cpu: f32, mem: f32) -> HistoryPoint {
        HistoryPoint {
            timestamp_secs: ts,
            cpu_percent: cpu,
            memory_percent: mem,
            disk_kbps: 100,
            net_kbps: 50,
            top_processes: [
                TopProcessStat::default(),
                TopProcessStat::default(),
                TopProcessStat::default(),
                TopProcessStat::default(),
                TopProcessStat::default(),
            ],
        }
    }

    #[test]
    fn process_watch_tracks_multiple_runs_and_persists() {
        let mut store = ProcessWatchStore::new();
        let p1 = make_proc(1001, 5000, "worker.exe", r"C:\Apps\worker.exe", 18.0, 200);
        assert_eq!(
            store.toggle_watch(&p1.exe_path, &p1.name, Some(&p1), 1_700_000_000),
            Ok(true)
        );
        assert!(store.is_watching(r"c:\apps\worker.exe", "worker.exe"));

        // Second tick of same instance
        let p1_b = make_proc(1001, 5000, "worker.exe", r"C:\Apps\worker.exe", 32.0, 240);
        store.record_snapshot(&[p1_b], 1_700_000_060);
        assert_eq!(store.programs[0].runs.len(), 1);
        assert_eq!(store.programs[0].runs[0].samples.len(), 2);
        assert!(!store.programs[0].runs[0].ended);

        // Process exits
        store.record_snapshot(&[], 1_700_000_120);
        assert!(store.programs[0].runs[0].ended);

        // Process restarts with new PID & create_time -> opens run #2, preserves run #1
        let p2 = make_proc(2002, 9000, "worker.exe", r"C:\Apps\worker.exe", 55.0, 310);
        store.record_snapshot(&[p2], 1_700_000_180);
        assert_eq!(store.programs[0].runs.len(), 2);
        assert!(store.programs[0].runs[0].ended);
        assert!(!store.programs[0].runs[1].ended);

        let stats1 = store.programs[0].runs[0].stats();
        assert!((stats1.peak_cpu - 32.0).abs() < 0.01);
        assert!((stats1.avg_cpu - 25.0).abs() < 0.01);

        let stats2 = store.programs[0].runs[1].stats();
        assert!((stats2.peak_cpu - 55.0).abs() < 0.01);

        // Binary round-trip persistence
        let encoded = store.encode();
        let decoded = ProcessWatchStore::decode(&encoded).unwrap();
        assert_eq!(decoded.programs, store.programs);
    }

    #[test]
    fn process_watch_falls_back_to_name_when_exe_missing() {
        let mut store = ProcessWatchStore::new();
        let p = make_proc(303, 700, "SystemService.exe", "", 4.0, 64);
        assert_eq!(
            store.toggle_watch("", "SystemService.exe", Some(&p), 1_700_000_000),
            Ok(true)
        );
        assert!(store.is_watching("", "systemservice.exe"));
        assert_eq!(store.programs[0].key, "name:systemservice.exe");
    }

    #[test]
    fn heatmap_30d_aggregates_days_and_hours() {
        let now = 30 * DAY_SECS + 15 * 3600;
        let pts = vec![
            make_history(30 * DAY_SECS + 10 * 3600 + 60, 20.0, 40.0),
            make_history(30 * DAY_SECS + 10 * 3600 + 120, 60.0, 50.0),
            make_history(29 * DAY_SECS + 8 * 3600, 90.0, 70.0),
        ];
        let hm = build_30d_heatmap(&pts, now, |_| 0);
        assert_eq!(hm.cells.len(), 30 * 24);
        assert_eq!(hm.active_days, 2);
        assert_eq!(hm.active_hours, 2);

        let today_10h = &hm.cells[29 * 24 + 10];
        assert_eq!(today_10h.sample_count, 2);
        assert!((today_10h.avg_cpu - 40.0).abs() < 0.01);
        assert!((today_10h.peak_cpu - 60.0).abs() < 0.01);

        let yesterday_8h = &hm.cells[28 * 24 + 8];
        assert_eq!(yesterday_8h.sample_count, 1);
        assert!((yesterday_8h.peak_cpu - 90.0).abs() < 0.01);
    }

    #[test]
    fn anomaly_detection_identifies_sustained_cpu_and_memory_events() {
        let pts = vec![
            make_history(1000, 40.0, 50.0),
            make_history(1060, 86.0, 52.0),
            make_history(1120, 92.0, 55.0),
            make_history(1180, 35.0, 89.0),
            make_history(1240, 30.0, 91.0),
            make_history(1300, 88.0, 40.0), // single-point spike, not sustained
        ];
        let events = detect_anomalies(&pts);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, AnomalyKind::MemoryTight);
        assert_eq!(events[0].start_secs, 1180);
        assert_eq!(events[0].end_secs, 1240);
        assert!((events[0].peak_value - 91.0).abs() < 0.01);
        assert_eq!(events[1].kind, AnomalyKind::CpuHigh);
        assert_eq!(events[1].start_secs, 1060);
        assert_eq!(events[1].end_secs, 1120);
        assert!((events[1].peak_value - 92.0).abs() < 0.01);
    }
}
