//! Persistent watchdog rules and per-instance application tracking.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{
    CoreError, PriorityClass, ProcessSample, set_efficiency_mode_for_instance,
    set_process_priority_for_instance,
};

static LAST_RULE_ID: AtomicU64 = AtomicU64::new(0);

/// Allocates above the persisted high-water mark, including deleted rules.
pub fn allocate_rule_id(rules: &[WatchdogRule]) -> Option<u64> {
    LAST_RULE_ID.fetch_max(
        rules.iter().map(|r| r.id).max().unwrap_or(0),
        Ordering::Relaxed,
    );
    LAST_RULE_ID
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .ok()
        .and_then(|id| id.checked_add(1))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleAction {
    Priority(PriorityClass),
    EcoQoS(bool),
    MemoryAlertMb(u64),
}

impl RuleAction {
    pub fn label(self) -> String {
        let mut out = String::new();
        self.write_label(&mut out);
        out
    }

    pub fn write_label(self, out: &mut String) {
        out.clear();
        match self {
            Self::Priority(PriorityClass::Idle) => out.push_str("优先级: 低"),
            Self::Priority(PriorityClass::BelowNormal) => out.push_str("优先级: 低于正常"),
            Self::Priority(PriorityClass::Normal) => out.push_str("优先级: 正常"),
            Self::Priority(PriorityClass::AboveNormal) => out.push_str("优先级: 高于正常"),
            Self::Priority(PriorityClass::High) => out.push_str("优先级: 高"),
            Self::Priority(PriorityClass::Realtime) => out.push_str("优先级: 实时"),
            Self::EcoQoS(true) => out.push_str("开启 EcoQoS"),
            Self::EcoQoS(false) => out.push_str("关闭 EcoQoS"),
            Self::MemoryAlertMb(mb) => {
                let _ = write!(out, "内存告警 ≥ {mb} MB");
            }
        }
    }

    fn serialize(self) -> String {
        match self {
            Self::Priority(PriorityClass::Idle) => "prio:idle".to_owned(),
            Self::Priority(PriorityClass::BelowNormal) => "prio:below".to_owned(),
            Self::Priority(PriorityClass::Normal) => "prio:normal".to_owned(),
            Self::Priority(PriorityClass::AboveNormal) => "prio:above".to_owned(),
            Self::Priority(PriorityClass::High) => "prio:high".to_owned(),
            Self::Priority(PriorityClass::Realtime) => "prio:realtime".to_owned(),
            Self::EcoQoS(v) => format!("eco:{v}"),
            Self::MemoryAlertMb(mb) => format!("mem_mb:{mb}"),
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "prio:idle" => Some(Self::Priority(PriorityClass::Idle)),
            "prio:below" => Some(Self::Priority(PriorityClass::BelowNormal)),
            "prio:normal" => Some(Self::Priority(PriorityClass::Normal)),
            "prio:above" => Some(Self::Priority(PriorityClass::AboveNormal)),
            "prio:high" => Some(Self::Priority(PriorityClass::High)),
            "prio:realtime" => Some(Self::Priority(PriorityClass::Realtime)),
            "eco:true" => Some(Self::EcoQoS(true)),
            "eco:false" => Some(Self::EcoQoS(false)),
            other => other
                .strip_prefix("mem_mb:")
                .and_then(|v| v.parse::<u64>().ok())
                .map(Self::MemoryAlertMb),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchdogRule {
    pub id: u64,
    pub process_pattern: String,
    pub action: RuleAction,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleAlert {
    pub pid: u32,
    pub process_name: String,
    pub message: String,
}

pub fn rules_file_path() -> Option<PathBuf> {
    crate::settings::app_data_dir().map(|dir| dir.join("rules.json"))
}

pub(crate) fn serialize_rules(rules: &[WatchdogRule]) -> String {
    LAST_RULE_ID.fetch_max(
        rules.iter().map(|r| r.id).max().unwrap_or(0),
        Ordering::Relaxed,
    );
    let last_id = LAST_RULE_ID.load(Ordering::Relaxed);
    let mut out = format!("{{\"last_id\":{last_id},\n\"rules\":[\n");
    for (idx, r) in rules.iter().enumerate() {
        let pat = r.process_pattern.replace('\\', "\\\\").replace('"', "\\\"");
        let act = r.action.serialize();
        let comma = if idx + 1 < rules.len() { "," } else { "" };
        out.push_str(&format!(
            "  {{\"id\":{},\"pattern\":\"{}\",\"action\":\"{}\",\"enabled\":{}}}{}\n",
            r.id, pat, act, r.enabled, comma
        ));
    }
    out.push_str("]\n}");
    out
}

fn extract_json_str(line: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":\"");
    let start = line.find(&needle)? + needle.len();
    let rest = &line[start..];
    let mut out = String::new();
    let mut escape = false;
    for ch in rest.chars() {
        if escape {
            out.push(ch);
            escape = false;
        } else if ch == '\\' {
            escape = true;
        } else if ch == '"' {
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

fn extract_json_token<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\":");
    let start = line.find(&needle)? + needle.len();
    let rest = line[start..].trim_start();
    let end = rest.find([',', '}']).unwrap_or(rest.len());
    Some(rest[..end].trim())
}

pub(crate) fn parse_rules(content: &str) -> Vec<WatchdogRule> {
    let mut rules = Vec::new();
    let mut ids = HashSet::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(id) = extract_json_token(trimmed, "last_id").and_then(|s| s.parse::<u64>().ok())
        {
            LAST_RULE_ID.fetch_max(id, Ordering::Relaxed);
        }
        if !trimmed.starts_with('{') {
            continue;
        }
        let Some(id) = extract_json_token(trimmed, "id").and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };
        LAST_RULE_ID.fetch_max(id, Ordering::Relaxed);
        let Some(pattern) = extract_json_str(trimmed, "pattern") else {
            continue;
        };
        let Some(action) = extract_json_str(trimmed, "action").and_then(|a| RuleAction::parse(&a))
        else {
            continue;
        };
        if !ids.insert(id) {
            continue;
        }
        let enabled = extract_json_token(trimmed, "enabled").is_none_or(|s| s == "true");
        rules.push(WatchdogRule {
            id,
            process_pattern: pattern,
            action,
            enabled,
        });
    }
    rules
}

pub fn load_rules() -> Vec<WatchdogRule> {
    let Some(path) = rules_file_path() else {
        return Vec::new();
    };
    let Ok(content) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    parse_rules(&content)
}

pub fn save_rules(rules: &[WatchdogRule]) -> Result<(), CoreError> {
    let Some(path) = rules_file_path() else {
        return Ok(());
    };
    save_rules_to(&path, rules).map_err(|e| CoreError::Win32(e.raw_os_error().unwrap_or(5) as u32))
}

fn save_rules_to(path: &Path, rules: &[WatchdogRule]) -> std::io::Result<()> {
    crate::atomic_write_file(path, serialize_rules(rules).as_bytes())
}

#[derive(Default)]
pub struct RuleEvaluator {
    applied: HashSet<(u32, i64, u64)>,
    rules: HashMap<u64, WatchdogRule>,
}

impl RuleEvaluator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Discards application records for removed, disabled, or edited rules.
    pub fn update_rules(&mut self, rules: &[WatchdogRule]) {
        if self.rules.len() == rules.len() && rules.iter().all(|r| self.rules.get(&r.id) == Some(r))
        {
            return;
        }
        let next: HashMap<_, _> = rules.iter().map(|r| (r.id, r.clone())).collect();
        self.applied.retain(|(_, _, id)| {
            next.get(id)
                .is_some_and(|r| r.enabled && self.rules.get(id) == Some(r))
        });
        self.rules = next;
    }

    pub fn evaluate(
        &mut self,
        rules: &[WatchdogRule],
        processes: &[ProcessSample],
    ) -> Vec<RuleAlert> {
        self.update_rules(rules);
        let mut alerts = Vec::new();
        if rules.is_empty() {
            return alerts;
        }
        let live: HashSet<(u32, i64)> = processes.iter().map(|p| (p.pid, p.create_time)).collect();
        self.applied
            .retain(|(pid, ct, _)| live.contains(&(*pid, *ct)));

        for p in processes {
            if p.pid <= 4 {
                continue;
            }
            let pname = p.name.to_lowercase();
            for rule in rules {
                if !rule.enabled || rule.process_pattern.trim().is_empty() {
                    continue;
                }
                let pat = rule.process_pattern.trim().to_lowercase();
                if pname != pat && !pname.contains(&pat) {
                    continue;
                }
                let key = (p.pid, p.create_time, rule.id);
                if self.applied.contains(&key) {
                    continue;
                }
                match rule.action {
                    RuleAction::Priority(class) => {
                        if set_process_priority_for_instance(p.pid, Some(p.create_time), class)
                            .is_ok()
                        {
                            self.applied.insert(key);
                        }
                    }
                    RuleAction::EcoQoS(enabled) => {
                        if set_efficiency_mode_for_instance(p.pid, Some(p.create_time), enabled)
                            .is_ok()
                        {
                            self.applied.insert(key);
                        }
                    }
                    RuleAction::MemoryAlertMb(mb) => {
                        if p.private_working_set >= mb.saturating_mul(1024 * 1024) {
                            self.applied.insert(key);
                            alerts.push(RuleAlert {
                                pid: p.pid,
                                process_name: p.name.clone(),
                                message: format!(
                                    "规则告警: {} (PID {}) 内存超过 {mb} MB",
                                    p.name, p.pid
                                ),
                            });
                        }
                    }
                }
            }
        }
        alerts
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceOp {
    Start,
    Stop,
    Restart,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteCommand {
    Empty,
    KillPort(u16),
    FindLock(String),
    ServiceControl { op: ServiceOp, name: String },
    EcoMode(String),
    TrimMemory(String),
    CleanMemory { deep: bool },
    FlushDns,
    SetThemeDark(bool),
    Elevate,
    RunTask,
    RestartExplorer,
    FuzzyJump(String),
}

pub fn parse_palette_command(input: &str) -> PaletteCommand {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return PaletteCommand::Empty;
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let head = parts.next().unwrap_or("").to_lowercase();
    let rest = parts.next().unwrap_or("").trim();

    match head.as_str() {
        "kill" => {
            if let Some(port) = rest.strip_prefix(':').and_then(|p| p.parse::<u16>().ok()) {
                return PaletteCommand::KillPort(port);
            }
            PaletteCommand::FuzzyJump(trimmed.to_owned())
        }
        "lock" if !rest.is_empty() => PaletteCommand::FindLock(rest.trim_matches('"').to_owned()),
        "svc" => {
            let mut sub = rest.splitn(2, char::is_whitespace);
            let op_str = sub.next().unwrap_or("").to_lowercase();
            let name = sub.next().unwrap_or("").trim();
            if !name.is_empty() {
                match op_str.as_str() {
                    "start" => {
                        return PaletteCommand::ServiceControl {
                            op: ServiceOp::Start,
                            name: name.to_owned(),
                        };
                    }
                    "stop" => {
                        return PaletteCommand::ServiceControl {
                            op: ServiceOp::Stop,
                            name: name.to_owned(),
                        };
                    }
                    "restart" => {
                        return PaletteCommand::ServiceControl {
                            op: ServiceOp::Restart,
                            name: name.to_owned(),
                        };
                    }
                    _ => {}
                }
            }
            PaletteCommand::FuzzyJump(trimmed.to_owned())
        }
        "eco" if !rest.is_empty() => PaletteCommand::EcoMode(rest.to_owned()),
        "trim" if !rest.is_empty() => PaletteCommand::TrimMemory(rest.to_owned()),
        "clean" => match rest.to_lowercase().as_str() {
            "mem" => PaletteCommand::CleanMemory { deep: false },
            "mem deep" => PaletteCommand::CleanMemory { deep: true },
            _ => PaletteCommand::FuzzyJump(trimmed.to_owned()),
        },
        "flush" if rest.eq_ignore_ascii_case("dns") => PaletteCommand::FlushDns,
        "theme" => match rest.to_lowercase().as_str() {
            "dark" => PaletteCommand::SetThemeDark(true),
            "light" => PaletteCommand::SetThemeDark(false),
            _ => PaletteCommand::FuzzyJump(trimmed.to_owned()),
        },
        "elevate" => PaletteCommand::Elevate,
        "run" => PaletteCommand::RunTask,
        "restart" if rest.eq_ignore_ascii_case("explorer") => PaletteCommand::RestartExplorer,
        "explorer" => PaletteCommand::RestartExplorer,
        _ => PaletteCommand::FuzzyJump(trimmed.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_rule_ids_keep_only_the_first_valid_rule() {
        let rules = [
            WatchdogRule {
                id: 77,
                process_pattern: "one.exe".into(),
                action: RuleAction::MemoryAlertMb(100),
                enabled: true,
            },
            WatchdogRule {
                id: 77,
                process_pattern: "two.exe".into(),
                action: RuleAction::MemoryAlertMb(200),
                enabled: false,
            },
        ];
        let decoded = parse_rules(&serialize_rules(&rules));
        assert_eq!(decoded, rules[..1]);
    }
    use crate::ProcessGroup;

    #[test]
    fn rules_replace_atomically_and_remove_failed_temporary_files() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("velt-rules-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("rules.json");
        std::fs::write(&path, b"old rules")?;
        let rules = vec![WatchdogRule {
            id: 1,
            process_pattern: "test.exe".into(),
            action: RuleAction::EcoQoS(true),
            enabled: true,
        }];
        save_rules_to(&path, &rules)?;
        assert_eq!(parse_rules(&std::fs::read_to_string(&path)?), rules);
        save_rules_to(&path, &[])?;
        assert!(parse_rules(&std::fs::read_to_string(&path)?).is_empty());
        let blocked = dir.join("directory.json");
        std::fs::create_dir_all(&blocked)?;
        assert!(save_rules_to(&blocked, &rules).is_err());
        assert!(blocked.is_dir());
        assert_eq!(std::fs::read_dir(&dir)?.count(), 2);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn rule_ids_are_not_reused_after_deletion_or_reload() {
        let first = allocate_rule_id(&[]).unwrap();
        let second = allocate_rule_id(&[]).unwrap();
        assert!(second > first);
        let saved = serialize_rules(&[]);
        assert!(parse_rules(&saved).is_empty());
        assert!(allocate_rule_id(&[]).unwrap() > second);
        let legacy =
            "[\n{\"id\":1000,\"pattern\":\"a.exe\",\"action\":\"mem_mb:1\",\"enabled\":true}\n]";
        let loaded = parse_rules(legacy);
        assert_eq!(loaded.len(), 1);
        assert!(allocate_rule_id(&loaded).unwrap() > 1000);
    }

    #[test]
    fn rules_round_trip_serialization_and_parsing() {
        let rules = vec![
            WatchdogRule {
                id: 1,
                process_pattern: "chrome.exe".to_owned(),
                action: RuleAction::EcoQoS(true),
                enabled: true,
            },
            WatchdogRule {
                id: 2,
                process_pattern: "node.exe".to_owned(),
                action: RuleAction::MemoryAlertMb(1024),
                enabled: false,
            },
            WatchdogRule {
                id: 3,
                process_pattern: "rust-analyzer.exe".to_owned(),
                action: RuleAction::Priority(PriorityClass::BelowNormal),
                enabled: true,
            },
        ];
        let json = serialize_rules(&rules);
        let parsed = parse_rules(&json);
        assert_eq!(parsed, rules);
    }

    #[test]
    fn rule_evaluator_fires_memory_alert_once_per_process_instance() {
        let mut eval = RuleEvaluator::new();
        let rules = vec![WatchdogRule {
            id: 7,
            process_pattern: "heavy.exe".to_owned(),
            action: RuleAction::MemoryAlertMb(500),
            enabled: true,
        }];
        let sample = ProcessSample {
            pid: 9999,
            ppid: 4,
            name: "heavy.exe".to_owned(),
            group: ProcessGroup::App,
            cpu_percent: 1.0,
            private_working_set: 600 * 1024 * 1024,
            disk_bytes_per_sec: 0,
            net_bps: 0,
            threads: 1,
            handles: 1,
            priority_base: 8,
            is_suspended: false,
            session_id: 1,
            commit_bytes: 0,
            kernel_percent: 0.0,
            user_percent: 0.0,
            read_total_bytes: 0,
            write_total_bytes: 0,
            create_time: 12345,
            exe_path: Default::default(),
            file_description: Default::default(),
            window_title: String::new(),
            subprocess_role: String::new(),
            semantic_tag: String::new(),
            user: Default::default(),
            arch: String::new(),
            integrity: String::new(),
            is_efficiency_mode: false,
            is_hung: false,
            has_visible_window: false,
            category: crate::ProcessCategory::Background,
            gpu_percent: 0.0,
            context_switches: 0,
            hard_faults: 0,
            paged_pool_bytes: 0,
            non_paged_pool_bytes: 0,
            gpu_dedicated_bytes: 0,
            gpu_shared_bytes: 0,
            command_line: std::sync::Arc::from(""),
            file_version: std::sync::Arc::from(""),
        };
        let first = eval.evaluate(&rules, std::slice::from_ref(&sample));
        assert_eq!(first.len(), 1);
        let second = eval.evaluate(&rules, std::slice::from_ref(&sample));
        assert!(second.is_empty());
        let mut edited = rules.clone();
        edited[0].action = RuleAction::MemoryAlertMb(550);
        assert_eq!(
            eval.evaluate(&edited, std::slice::from_ref(&sample)).len(),
            1
        );
        edited[0].enabled = false;
        eval.update_rules(&edited);
        assert!(eval.applied.is_empty());
        edited[0].enabled = true;
        assert_eq!(
            eval.evaluate(&edited, std::slice::from_ref(&sample)).len(),
            1
        );
        eval.update_rules(&[]);
        assert!(eval.applied.is_empty());
        edited.push(WatchdogRule {
            id: 8,
            ..edited[0].clone()
        });
        assert_eq!(
            eval.evaluate(&edited, std::slice::from_ref(&sample)).len(),
            2
        );
        assert!(eval.evaluate(&edited, &[sample]).is_empty());
    }

    #[test]
    fn palette_command_parser_recognizes_all_verbs() {
        assert_eq!(
            parse_palette_command("kill :8080"),
            PaletteCommand::KillPort(8080)
        );
        assert_eq!(
            parse_palette_command("lock \"C:\\Temp\\a.log\""),
            PaletteCommand::FindLock("C:\\Temp\\a.log".to_owned())
        );
        assert_eq!(
            parse_palette_command("svc restart Spooler"),
            PaletteCommand::ServiceControl {
                op: ServiceOp::Restart,
                name: "Spooler".to_owned()
            }
        );
        assert_eq!(
            parse_palette_command("eco chrome.exe"),
            PaletteCommand::EcoMode("chrome.exe".to_owned())
        );
        assert_eq!(
            parse_palette_command("trim 1234"),
            PaletteCommand::TrimMemory("1234".to_owned())
        );
        assert_eq!(
            parse_palette_command("theme dark"),
            PaletteCommand::SetThemeDark(true)
        );
        assert_eq!(parse_palette_command("elevate"), PaletteCommand::Elevate);
        assert_eq!(
            parse_palette_command("clean mem"),
            PaletteCommand::CleanMemory { deep: false }
        );
        assert_eq!(
            parse_palette_command("clean mem deep"),
            PaletteCommand::CleanMemory { deep: true }
        );
        assert_eq!(parse_palette_command("flush dns"), PaletteCommand::FlushDns);
        assert_eq!(parse_palette_command("run"), PaletteCommand::RunTask);
        assert_eq!(
            parse_palette_command("restart explorer"),
            PaletteCommand::RestartExplorer
        );
        assert_eq!(
            parse_palette_command("explorer"),
            PaletteCommand::RestartExplorer
        );
    }
}
