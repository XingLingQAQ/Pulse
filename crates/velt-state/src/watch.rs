//! Cross-run process watch store, 30-day hourly heatmap aggregation, and anomaly detection.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use velt_core::{HistoryPoint, ProcessSample, app_data_dir};

const WATCH_MAGIC: &[u8; 4] = b"VLWT";
const WATCH_VERSION: u32 = 1;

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
    pub runs: VecDeque<ProcessWatchRun>,
}

impl WatchedProgram {
    fn matches(&self, exe_path: &str, name: &str) -> bool {
        let trimmed_exe = exe_path.trim();
        if !trimmed_exe.is_empty() {
            !self.exe_path.is_empty() && self.exe_path.eq_ignore_ascii_case(trimmed_exe)
        } else {
            self.exe_path.is_empty() && self.name.eq_ignore_ascii_case(name.trim())
        }
    }

    fn prune(&mut self, cutoff_secs: u64) {
        for run in &mut self.runs {
            while let Some(front) = run.samples.front() {
                if front.timestamp_secs < cutoff_secs {
                    run.samples.pop_front();
                } else {
                    break;
                }
            }
        }
        while let Some(front) = self.runs.front() {
            if (front.ended && front.last_seen_secs < cutoff_secs)
                || self.runs.len() > MAX_RUNS_PER_PROGRAM
            {
                self.runs.pop_front();
            } else {
                break;
            }
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ProcessWatchStore {
    pub programs: Vec<WatchedProgram>,
}

impl ProcessWatchStore {
    pub fn new() -> Self {
        Self::default()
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
    ) -> bool {
        let trimmed_exe = exe_path.trim();
        let trimmed_name = name.trim();
        if let Some(prog) = self
            .programs
            .iter_mut()
            .find(|p| p.matches(trimmed_exe, trimmed_name))
        {
            prog.watching = !prog.watching;
            if prog.watching
                && let Some(proc_item) = initial_proc
            {
                Self::record_program_sample(prog, &[proc_item], now_secs);
            } else if !prog.watching
                && let Some(last) = prog.runs.back_mut()
            {
                last.ended = true;
            }
            return prog.watching;
        }

        if self.programs.len() >= MAX_WATCHED_PROGRAMS {
            if let Some(idx) = self.programs.iter().position(|p| !p.watching) {
                self.programs.remove(idx);
            } else {
                self.programs.remove(0);
            }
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
        true
    }

    pub fn stop_watch_by_key(&mut self, key: &str) -> bool {
        let Some(prog) = self.programs.iter_mut().find(|p| p.key == key) else {
            return false;
        };
        prog.watching = false;
        if let Some(last) = prog.runs.back_mut() {
            last.ended = true;
        }
        true
    }

    pub fn remove_program_by_key(&mut self, key: &str) -> bool {
        let before = self.programs.len();
        self.programs.retain(|p| p.key != key);
        self.programs.len() != before
    }

    fn record_program_sample(
        prog: &mut WatchedProgram,
        matching: &[&ProcessSample],
        now_secs: u64,
    ) -> bool {
        let cutoff = now_secs.saturating_sub(WATCH_RETENTION_SECS);
        prog.prune(cutoff);

        if matching.is_empty() {
            if let Some(last) = prog.runs.back_mut()
                && !last.ended
            {
                last.ended = true;
                return true;
            }
            return false;
        }

        let need_new_run = match prog.runs.back() {
            None => true,
            Some(last) if last.ended => true,
            Some(last) => !matching
                .iter()
                .any(|p| p.pid == last.pid && p.create_time == last.create_time),
        };

        if need_new_run {
            if let Some(last) = prog.runs.back_mut() {
                last.ended = true;
            }
            let rep = matching
                .iter()
                .max_by_key(|p| p.private_working_set)
                .copied()
                .unwrap_or(matching[0]);
            let run_id = prog.next_run_id.max(1);
            prog.next_run_id = run_id.saturating_add(1);
            if prog.runs.len() >= MAX_RUNS_PER_PROGRAM {
                prog.runs.pop_front();
            }
            prog.runs.push_back(ProcessWatchRun {
                run_id,
                pid: rep.pid,
                create_time: rep.create_time,
                started_at_secs: now_secs,
                last_seen_secs: now_secs,
                ended: false,
                samples: VecDeque::new(),
            });
        }

        let mut cpu = 0.0_f32;
        let mut mem = 0_u64;
        let mut gpu = 0.0_f32;
        let mut disk = 0_u64;
        let mut threads = 0_u32;
        let mut handles = 0_u32;
        for p in matching {
            cpu += p.cpu_percent.max(0.0);
            mem = mem.saturating_add(p.private_working_set);
            gpu = gpu.max(p.gpu_percent.max(0.0));
            disk = disk.saturating_add(p.disk_bytes_per_sec);
            threads = threads.saturating_add(p.threads);
            handles = handles.saturating_add(p.handles);
        }

        if let Some(run) = prog.runs.back_mut() {
            run.push_sample(
                ProcessWatchSample {
                    timestamp_secs: now_secs,
                    cpu_percent: cpu.clamp(0.0, 100.0),
                    memory_bytes: mem,
                    gpu_percent: gpu.clamp(0.0, 100.0),
                    disk_bytes_per_sec: disk,
                    threads,
                    handles,
                },
                cutoff,
            );
        }
        true
    }

    pub fn record_snapshot(&mut self, processes: &[ProcessSample], now_secs: u64) -> bool {
        if self.programs.is_empty() {
            return false;
        }
        let mut changed = false;
        let mut matched: Vec<&ProcessSample> = Vec::new();
        for prog in &mut self.programs {
            if !prog.watching {
                continue;
            }
            matched.clear();
            for proc_item in processes {
                if proc_item.pid == 0 {
                    continue;
                }
                if prog.matches(&proc_item.exe_path, &proc_item.name) {
                    matched.push(proc_item);
                }
            }
            if Self::record_program_sample(prog, &matched, now_secs) {
                changed = true;
            }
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
        let Ok(bytes) = std::fs::read(path) else {
            return Self::new();
        };
        Self::decode(&bytes)
    }

    pub fn save_to_path(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("bin.tmp");
        std::fs::write(&tmp, self.encode())?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }

    pub fn save_async(&self) {
        let Some(path) = Self::default_file_path() else {
            return;
        };
        let bytes = self.encode();
        std::thread::spawn(move || {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let tmp = path.with_extension("bin.tmp");
            if std::fs::write(&tmp, &bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        });
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(256);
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

    pub fn decode(bytes: &[u8]) -> Self {
        let mut store = Self::new();
        let mut r = ByteReader::new(bytes);
        let Some(magic) = r.read_bytes(4) else {
            return store;
        };
        if magic != WATCH_MAGIC {
            return store;
        }
        let Some(ver) = r.read_u32() else {
            return store;
        };
        if ver != WATCH_VERSION {
            return store;
        }
        let Some(prog_count) = r.read_u32() else {
            return store;
        };
        for _ in 0..(prog_count as usize).min(MAX_WATCHED_PROGRAMS) {
            let Some(key) = r.read_str() else { break };
            let Some(name) = r.read_str() else { break };
            let Some(exe_path) = r.read_str() else { break };
            let Some(watching) = r.read_u8().map(|v| v != 0) else {
                break;
            };
            let Some(next_run_id) = r.read_u64() else {
                break;
            };
            let Some(run_count) = r.read_u32() else {
                break;
            };
            let mut runs = VecDeque::new();
            for _ in 0..(run_count as usize).min(MAX_RUNS_PER_PROGRAM) {
                let Some(run_id) = r.read_u64() else { break };
                let Some(pid) = r.read_u32() else { break };
                let Some(create_time) = r.read_i64() else {
                    break;
                };
                let Some(started_at_secs) = r.read_u64() else {
                    break;
                };
                let Some(last_seen_secs) = r.read_u64() else {
                    break;
                };
                let Some(ended) = r.read_u8().map(|v| v != 0) else {
                    break;
                };
                let Some(sample_count) = r.read_u32() else {
                    break;
                };
                let mut samples = VecDeque::new();
                for _ in 0..(sample_count as usize).min(MAX_SAMPLES_PER_RUN) {
                    let Some(timestamp_secs) = r.read_u64() else {
                        break;
                    };
                    let Some(cpu_percent) = r.read_f32() else {
                        break;
                    };
                    let Some(memory_bytes) = r.read_u64() else {
                        break;
                    };
                    let Some(gpu_percent) = r.read_f32() else {
                        break;
                    };
                    let Some(disk_bytes_per_sec) = r.read_u64() else {
                        break;
                    };
                    let Some(threads) = r.read_u32() else {
                        break;
                    };
                    let Some(handles) = r.read_u32() else {
                        break;
                    };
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
                runs.push_back(ProcessWatchRun {
                    run_id,
                    pid,
                    create_time,
                    started_at_secs,
                    last_seen_secs,
                    ended,
                    samples,
                });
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
        store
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
    tz_offset_secs: i64,
) -> HourlyHeatmap30d {
    let local_now = (now_secs as i64).saturating_add(tz_offset_secs);
    let today_day = local_now.div_euclid(DAY_SECS as i64);
    let first_day = today_day - (HEATMAP_DAYS as i64 - 1);
    let window_start_local = first_day * DAY_SECS as i64;
    let window_start_secs = window_start_local.saturating_sub(tz_offset_secs).max(0) as u64;

    let mut cells = Vec::with_capacity(HEATMAP_DAYS * HOURS_PER_DAY);
    let mut sum_cpu = vec![0.0_f64; HEATMAP_DAYS * HOURS_PER_DAY];
    let mut sum_mem = vec![0.0_f64; HEATMAP_DAYS * HOURS_PER_DAY];

    for d in 0..HEATMAP_DAYS {
        for h in 0..HOURS_PER_DAY {
            let bucket_local = (first_day + d as i64) * DAY_SECS as i64 + (h as i64) * 3600;
            let bucket_utc = bucket_local.saturating_sub(tz_offset_secs).max(0) as u64;
            cells.push(HeatmapCell {
                day_offset: d as u8,
                hour: h as u8,
                sample_count: 0,
                avg_cpu: 0.0,
                peak_cpu: 0.0,
                avg_mem: 0.0,
                peak_mem: 0.0,
                bucket_start_secs: bucket_utc,
            });
        }
    }

    for p in points {
        let local_ts = (p.timestamp_secs as i64).saturating_add(tz_offset_secs);
        let day = local_ts.div_euclid(DAY_SECS as i64);
        if day < first_day || day > today_day {
            continue;
        }
        let d_idx = (day - first_day) as usize;
        let h_idx = (local_ts.rem_euclid(DAY_SECS as i64) / 3600) as usize;
        let idx = d_idx * HOURS_PER_DAY + h_idx;
        let cell = &mut cells[idx];
        cell.sample_count = cell.sample_count.saturating_add(1);
        cell.peak_cpu = cell.peak_cpu.max(p.cpu_percent);
        cell.peak_mem = cell.peak_mem.max(p.memory_percent);
        sum_cpu[idx] += f64::from(p.cpu_percent);
        sum_mem[idx] += f64::from(p.memory_percent);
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
    let mut active: Option<(u64, u64, f32, f64, usize)> = None;
    for p in points {
        let v = value_of(p);
        if v >= threshold {
            match &mut active {
                Some((_, end_s, peak, sum, count)) => {
                    *end_s = (*end_s).max(p.timestamp_secs);
                    *peak = peak.max(v);
                    *sum += f64::from(v);
                    *count += 1;
                }
                None => {
                    active = Some((p.timestamp_secs, p.timestamp_secs, v, f64::from(v), 1));
                }
            }
        } else if let Some((start_secs, end_secs, peak_value, sum, sample_count)) = active.take()
            && sample_count >= ANOMALY_MIN_SAMPLES
        {
            out.push(AnomalyEvent {
                kind,
                start_secs,
                end_secs,
                peak_value,
                avg_value: (sum / sample_count as f64) as f32,
                sample_count,
            });
        }
    }
    if let Some((start_secs, end_secs, peak_value, sum, sample_count)) = active
        && sample_count >= ANOMALY_MIN_SAMPLES
    {
        out.push(AnomalyEvent {
            kind,
            start_secs,
            end_secs,
            peak_value,
            avg_value: (sum / sample_count as f64) as f32,
            sample_count,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use velt_core::{ProcessCategory, ProcessGroup, TopProcessStat};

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
        assert!(store.toggle_watch(&p1.exe_path, &p1.name, Some(&p1), 1_700_000_000));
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
        let decoded = ProcessWatchStore::decode(&encoded);
        assert_eq!(decoded, store);
    }

    #[test]
    fn process_watch_falls_back_to_name_when_exe_missing() {
        let mut store = ProcessWatchStore::new();
        let p = make_proc(303, 700, "SystemService.exe", "", 4.0, 64);
        assert!(store.toggle_watch("", "SystemService.exe", Some(&p), 1_700_000_000));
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
        let hm = build_30d_heatmap(&pts, now, 0);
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
