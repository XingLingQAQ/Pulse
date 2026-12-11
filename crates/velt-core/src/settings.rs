//! User preferences, missing-field defaults, and JSON persistence.

use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD, REG_SZ, REG_VALUE_TYPE,
    RegDeleteValueW, RegQueryValueExW,
};
use windows::core::{PCWSTR, w};

use crate::registry::{self, RegistryKey, decode_string, io_error};
use crate::{CoreError, HotkeyConfig, MemoryCleanTargets};

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const PERSONALIZE_KEY: PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
const APPS_USE_LIGHT_THEME_VALUE: PCWSTR = w!("AppsUseLightTheme");
const SYSTEM_USES_LIGHT_THEME_VALUE: PCWSTR = w!("SystemUsesLightTheme");

pub const METRIC_CPU: u8 = 1 << 0;
pub const METRIC_MEM: u8 = 1 << 1;
pub const METRIC_NET: u8 = 1 << 2;
pub const METRIC_GPU: u8 = 1 << 3;
pub const METRIC_DISK: u8 = 1 << 4;
pub const METRIC_ALL_MASK: u8 = METRIC_CPU | METRIC_MEM | METRIC_NET | METRIC_GPU | METRIC_DISK;

/// Compact bitmask selecting which performance metrics are shown in a monitor surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorMetrics(pub u8);

impl MonitorMetrics {
    pub const DEFAULT_FLOATING: Self = Self(METRIC_CPU | METRIC_MEM | METRIC_NET | METRIC_GPU);
    pub const DEFAULT_TASKBAR: Self = Self(METRIC_CPU | METRIC_MEM | METRIC_NET);

    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & METRIC_ALL_MASK)
    }

    pub const fn bits(self) -> u8 {
        self.0 & METRIC_ALL_MASK
    }

    pub const fn has(self, bit: u8) -> bool {
        (self.0 & bit) != 0
    }

    pub fn toggle(&mut self, bit: u8) {
        self.0 = (self.0 ^ bit) & METRIC_ALL_MASK;
    }
}

pub const EXTRA_COL_RUNTIME: u32 = 1 << 0;
pub const EXTRA_COL_KERNEL_USER_CPU: u32 = 1 << 1;
pub const EXTRA_COL_CONTEXT_SWITCHES: u32 = 1 << 2;
pub const EXTRA_COL_HARD_FAULTS: u32 = 1 << 3;
pub const EXTRA_COL_PAGED_POOL: u32 = 1 << 4;
pub const EXTRA_COL_NON_PAGED_POOL: u32 = 1 << 5;
pub const EXTRA_COL_GPU_DEDICATED: u32 = 1 << 6;
pub const EXTRA_COL_GPU_SHARED: u32 = 1 << 7;
pub const EXTRA_COL_COMMAND_LINE: u32 = 1 << 8;
pub const EXTRA_COL_ARCH: u32 = 1 << 9;
pub const EXTRA_COL_ELEVATED: u32 = 1 << 10;
pub const EXTRA_COL_FILE_VERSION: u32 = 1 << 11;
pub const EXTRA_COL_POWER_USAGE: u32 = 1 << 12;
pub const EXTRA_COL_ALL_MASK: u32 = (1 << 13) - 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ByteUnit {
    #[default]
    Legacy,
    BinaryIec,
    DecimalSi,
}

impl ByteUnit {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Legacy => "legacy",
            Self::BinaryIec => "iec",
            Self::DecimalSi => "si",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().trim_matches('"').to_ascii_lowercase().as_str() {
            "iec" | "binary" | "binary_iec" => Self::BinaryIec,
            "si" | "decimal" | "decimal_si" => Self::DecimalSi,
            _ => Self::Legacy,
        }
    }

    pub fn base(self) -> f64 {
        match self {
            Self::Legacy | Self::BinaryIec => 1024.0,
            Self::DecimalSi => 1000.0,
        }
    }

    pub fn size_units(self) -> [&'static str; 5] {
        match self {
            Self::Legacy => ["B", "KB", "MB", "GB", "TB"],
            Self::BinaryIec => ["B", "KiB", "MiB", "GiB", "TiB"],
            Self::DecimalSi => ["B", "kB", "MB", "GB", "TB"],
        }
    }

    pub fn rate_units(self) -> [&'static str; 4] {
        match self {
            Self::Legacy => ["B/s", "KB/s", "MB/s", "GB/s"],
            Self::BinaryIec => ["B/s", "KiB/s", "MiB/s", "GiB/s"],
            Self::DecimalSi => ["B/s", "kB/s", "MB/s", "GB/s"],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrayIconStyle {
    #[default]
    AppIcon = 0,
    Sparkline = 1,
    Bar = 2,
    Number = 3,
}

impl TrayIconStyle {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Sparkline,
            2 => Self::Bar,
            3 => Self::Number,
            _ => Self::AppIcon,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AppIcon => "app_icon",
            Self::Sparkline => "sparkline",
            Self::Bar => "bar",
            Self::Number => "number",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().trim_matches('"').to_ascii_lowercase().as_str() {
            "sparkline" => Self::Sparkline,
            "bar" | "1" => Self::Bar,
            "number" | "2" | "3" => Self::Number,
            _ => Self::AppIcon,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaskbarDockSide {
    #[default]
    Left,
    Right,
}

impl TaskbarDockSide {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().trim_matches('"').to_ascii_lowercase().as_str() {
            "right" => Self::Right,
            _ => Self::Left,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CloseBehavior {
    #[default]
    Ask,
    MinimizeToTray,
    Exit,
}

impl CloseBehavior {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::MinimizeToTray => "minimize_to_tray",
            Self::Exit => "exit",
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        match token.trim().trim_matches('"') {
            "ask" => Some(Self::Ask),
            "minimize_to_tray" => Some(Self::MinimizeToTray),
            "exit" => Some(Self::Exit),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VeltSettings {
    pub auto_clean_mem_threshold: Option<u8>,
    pub auto_clean_interval_mins: Option<u16>,
    pub mem_clean_targets: MemoryCleanTargets,
    pub floating_pill_enabled: bool,
    pub floating_pill_metrics: MonitorMetrics,
    pub floating_pill_locked: bool,
    pub floating_pill_pos: Option<(i32, i32)>,
    pub floating_pill_style: u8,
    pub floating_pill_opacity: u8,
    pub floating_pill_show_bars: bool,
    pub floating_pill_snap_edge: bool,
    pub floating_pill_auto_hide_fullscreen: bool,
    pub pill_click_through: bool,
    pub taskbar_display_enabled: bool,
    pub taskbar_display_metrics: MonitorMetrics,
    pub taskbar_display_side: TaskbarDockSide,
    pub taskbar_display_auto_hide_fullscreen: bool,
    pub launch_at_startup: bool,
    pub close_behavior: CloseBehavior,
    pub esc_closes_window: bool,
    pub memory_clean_hotkey: Option<HotkeyConfig>,
    pub always_on_top: bool,
    pub default_tab: u8,
    pub tray_icon_style: TrayIconStyle,
    pub theme_dark: bool,
    pub theme_follow_system: bool,
    pub accent_color: u8,
    pub custom_accent_hex: Option<u32>,
    pub row_density: u8,
    pub font_scale_pct: u8,
    pub sample_interval_ms: u64,
    pub auto_check_update: bool,
    pub auto_update: bool,
    pub selected_net_adapter_luid: Option<u64>,
    pub cpu_use_utility: bool,
    pub leak_detection_enabled: bool,
    pub leak_ignored_processes: Vec<String>,
    pub hover_pause_sort: bool,
    pub proc_col_status: bool,
    pub proc_col_gpu: bool,
    pub proc_col_disk: bool,
    pub proc_col_net: bool,
    pub proc_col_threads: bool,
    pub proc_extra_cols: u32,
    pub byte_unit: ByteUnit,
    pub trim_on_tray_hide: bool,
    pub hardware_acceleration: bool,
}

impl Default for VeltSettings {
    fn default() -> Self {
        Self {
            auto_clean_mem_threshold: None,
            auto_clean_interval_mins: None,
            mem_clean_targets: MemoryCleanTargets::gentle(),
            floating_pill_enabled: false,
            floating_pill_metrics: MonitorMetrics::DEFAULT_FLOATING,
            floating_pill_locked: false,
            floating_pill_pos: None,
            floating_pill_style: 0,
            floating_pill_opacity: 100,
            floating_pill_show_bars: true,
            floating_pill_snap_edge: true,
            floating_pill_auto_hide_fullscreen: true,
            pill_click_through: false,
            taskbar_display_enabled: false,
            taskbar_display_metrics: MonitorMetrics::DEFAULT_TASKBAR,
            taskbar_display_side: TaskbarDockSide::Left,
            taskbar_display_auto_hide_fullscreen: true,
            launch_at_startup: false,
            close_behavior: CloseBehavior::Ask,
            esc_closes_window: true,
            memory_clean_hotkey: None,
            always_on_top: false,
            default_tab: 0,
            tray_icon_style: TrayIconStyle::Sparkline,
            theme_dark: false,
            theme_follow_system: false,
            accent_color: 0,
            custom_accent_hex: None,
            row_density: 1,
            font_scale_pct: 100,
            sample_interval_ms: 1000,
            auto_check_update: true,
            auto_update: false,
            selected_net_adapter_luid: None,
            cpu_use_utility: false,
            leak_detection_enabled: true,
            leak_ignored_processes: Vec::new(),
            hover_pause_sort: true,
            proc_col_status: true,
            proc_col_gpu: true,
            proc_col_disk: true,
            proc_col_net: true,
            proc_col_threads: false,
            proc_extra_cols: 0,
            byte_unit: ByteUnit::Legacy,
            trim_on_tray_hide: true,
            hardware_acceleration: true,
        }
    }
}

impl VeltSettings {
    pub fn reset_proc_columns(&mut self) {
        let defaults = Self::default();
        self.proc_col_status = defaults.proc_col_status;
        self.proc_col_gpu = defaults.proc_col_gpu;
        self.proc_col_disk = defaults.proc_col_disk;
        self.proc_col_net = defaults.proc_col_net;
        self.proc_col_threads = defaults.proc_col_threads;
        self.proc_extra_cols = defaults.proc_extra_cols;
    }
}

pub(crate) fn migrate_legacy_data_dir(velt_dir: &std::path::Path, legacy_dir: &std::path::Path) {
    if velt_dir.exists() || !legacy_dir.is_dir() {
        return;
    }
    if std::fs::rename(legacy_dir, velt_dir).is_ok() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(legacy_dir) else {
        return;
    };
    let files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    if files.is_empty() {
        return;
    }
    if std::fs::create_dir_all(velt_dir).is_err() {
        return;
    }
    let mut copied_any = false;
    for src in files {
        if let Some(name) = src.file_name()
            && std::fs::copy(&src, velt_dir.join(name)).is_ok()
        {
            copied_any = true;
        }
    }
    if !copied_any {
        let _ = std::fs::remove_dir(velt_dir);
    }
}

pub fn app_data_dir() -> Option<PathBuf> {
    let dir = std::env::var_os("APPDATA")?;
    let velt_dir = PathBuf::from(&dir).join("Velt");
    let legacy_dir = PathBuf::from(&dir).join("Pulse");
    migrate_legacy_data_dir(&velt_dir, &legacy_dir);
    Some(velt_dir)
}

pub fn settings_file_path() -> Option<PathBuf> {
    app_data_dir().map(|dir| dir.join("settings.json"))
}

fn startup_command_matches(command: &str, exe: &std::path::Path) -> bool {
    let path = exe.to_string_lossy();
    let command = command.trim();
    let quoted = format!("\"{path}\"");
    [
        path.as_ref(),
        &quoted,
        &format!("{quoted} --minimized"),
        &format!("{quoted} --no-elevate"),
        &format!("{quoted} --no-elevate --minimized"),
    ]
    .iter()
    .any(|expected| command.eq_ignore_ascii_case(expected))
}

fn startup_command_is_current(command: &str, exe: &std::path::Path) -> bool {
    let expected = format!("\"{}\" --no-elevate --minimized", exe.to_string_lossy());
    command.trim().eq_ignore_ascii_case(&expected)
}

fn needs_run_at_startup_sync(value_name: &str, command: &str, exe: &std::path::Path) -> bool {
    startup_command_matches(command, exe)
        && (value_name != "Velt" || !startup_command_is_current(command, exe))
}

/// Migrates legacy `Run` autostart entries for this executable so logon starts minimized.
pub fn sync_run_at_startup_if_needed() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Ok(Some(key)) = RegistryKey::open(HKEY_CURRENT_USER, RUN_KEY, KEY_QUERY_VALUE) else {
        return;
    };
    for value_name in ["Velt", "Pulse"] {
        if let Ok(Some((REG_SZ, data))) = key.value(value_name)
            && needs_run_at_startup_sync(value_name, &decode_string(&data), &exe)
        {
            let _ = set_run_at_startup(true);
            return;
        }
    }
}

/// Missing entries are off; registry and executable-path failures remain errors.
pub fn is_run_at_startup() -> Result<bool, CoreError> {
    let exe = std::env::current_exe().map_err(io_error)?;
    let Some(key) = RegistryKey::open(HKEY_CURRENT_USER, RUN_KEY, KEY_QUERY_VALUE)? else {
        return Ok(false);
    };
    for value_name in ["Velt", "Pulse"] {
        if let Some((REG_SZ, data)) = key.value(value_name)?
            && startup_command_matches(&decode_string(&data), &exe)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn set_run_at_startup(enable: bool) -> Result<(), CoreError> {
    let exe = std::env::current_exe().map_err(io_error)?;
    if enable {
        let data: Vec<u8> = [b'"' as u16]
            .into_iter()
            .chain(exe.as_os_str().encode_wide())
            .chain("\" --no-elevate --minimized".encode_utf16())
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        let key = RegistryKey::create(HKEY_CURRENT_USER, RUN_KEY)?;
        if let Some((kind, value)) = key.value("Velt")?
            && (kind != REG_SZ || !startup_command_matches(&decode_string(&value), &exe))
        {
            return Err(CoreError::Win32(
                windows::Win32::Foundation::ERROR_ALREADY_EXISTS.0,
            ));
        }
        remove_owned_startup_value(&key, "Pulse", &exe)?;
        return key.set_value("Velt", REG_SZ, &data);
    }
    let Some(key) = RegistryKey::open(HKEY_CURRENT_USER, RUN_KEY, KEY_QUERY_VALUE | KEY_SET_VALUE)?
    else {
        return Ok(());
    };
    remove_owned_startup_value(&key, "Pulse", &exe)?;
    remove_owned_startup_value(&key, "Velt", &exe)
}

fn remove_owned_startup_value(
    key: &RegistryKey,
    name: &str,
    exe: &std::path::Path,
) -> Result<(), CoreError> {
    let Some((kind, value)) = key.value(name)? else {
        return Ok(());
    };
    if kind != REG_SZ || !startup_command_matches(&decode_string(&value), exe) {
        return Ok(());
    }
    let name = crate::to_wide_null(name);
    // SAFETY: The same queried key has set-value access; name is NUL-terminated and live.
    let status = unsafe { RegDeleteValueW(key.0, PCWSTR(name.as_ptr())) };
    if registry::is_missing(status) {
        Ok(())
    } else {
        status.ok().map_err(|_| registry::error(status))
    }
}

pub(crate) fn serialize_settings(s: &VeltSettings) -> String {
    let thresh = s
        .auto_clean_mem_threshold
        .map_or_else(|| "null".to_owned(), |v| v.to_string());
    let interval_mins = s
        .auto_clean_interval_mins
        .map_or_else(|| "null".to_owned(), |v| v.to_string());
    let (px, py) = match s.floating_pill_pos {
        Some((x, y)) => (x.to_string(), y.to_string()),
        None => ("null".to_owned(), "null".to_owned()),
    };
    let net_luid = s
        .selected_net_adapter_luid
        .map_or_else(|| "null".to_owned(), |v| v.to_string());
    let custom_hex = s
        .custom_accent_hex
        .map_or_else(|| "null".to_owned(), |v| v.to_string());
    let ignored_json = serialize_string_array(&s.leak_ignored_processes);
    let t = s.mem_clean_targets;
    format!(
        "{{\n  \"auto_clean_mem_threshold\": {},\n  \"auto_clean_interval_mins\": {},\n  \"mem_target_working_sets\": {},\n  \"mem_target_low_standby\": {},\n  \"mem_target_full_standby\": {},\n  \"mem_target_combine\": {},\n  \"mem_target_file_cache\": {},\n  \"mem_target_modified\": {},\n  \"floating_pill_enabled\": {},\n  \"floating_pill_metrics\": {},\n  \"floating_pill_locked\": {},\n  \"floating_pill_x\": {},\n  \"floating_pill_y\": {},\n  \"floating_pill_style\": {},\n  \"floating_pill_opacity\": {},\n  \"floating_pill_show_bars\": {},\n  \"floating_pill_snap_edge\": {},\n  \"floating_pill_auto_hide_fullscreen\": {},\n  \"pill_click_through\": {},\n  \"taskbar_display_enabled\": {},\n  \"taskbar_display_metrics\": {},\n  \"taskbar_display_side\": \"{}\",\n  \"taskbar_display_auto_hide_fullscreen\": {},\n  \"launch_at_startup\": {},\n  \"close_behavior\": \"{}\",\n  \"esc_closes_window\": {},\n  \"memory_clean_hotkey\": {},\n  \"always_on_top\": {},\n  \"default_tab\": {},\n  \"tray_icon_style\": \"{}\",\n  \"theme_dark\": {},\n  \"theme_follow_system\": {},\n  \"accent_color\": {},\n  \"custom_accent_hex\": {},\n  \"row_density\": {},\n  \"font_scale_pct\": {},\n  \"sample_interval_ms\": {},\n  \"auto_check_update\": {},\n  \"auto_update\": {},\n  \"selected_net_adapter_luid\": {},\n  \"cpu_use_utility\": {},\n  \"leak_detection_enabled\": {},\n  \"leak_ignored_processes\": {},\n  \"hover_pause_sort\": {},\n  \"proc_col_status\": {},\n  \"proc_col_gpu\": {},\n  \"proc_col_disk\": {},\n  \"proc_col_net\": {},\n  \"proc_col_threads\": {},\n  \"proc_extra_cols\": {},\n  \"byte_unit\": \"{}\",\n  \"trim_on_tray_hide\": {},\n  \"hardware_acceleration\": {}\n}}\n",
        thresh,
        interval_mins,
        t.working_sets,
        t.low_priority_standby,
        t.standby_list,
        t.combine_pages,
        t.system_file_cache,
        t.modified_page_list,
        s.floating_pill_enabled,
        s.floating_pill_metrics.bits(),
        s.floating_pill_locked,
        px,
        py,
        s.floating_pill_style,
        s.floating_pill_opacity,
        s.floating_pill_show_bars,
        s.floating_pill_snap_edge,
        s.floating_pill_auto_hide_fullscreen,
        s.pill_click_through,
        s.taskbar_display_enabled,
        s.taskbar_display_metrics.bits(),
        s.taskbar_display_side.as_str(),
        s.taskbar_display_auto_hide_fullscreen,
        s.launch_at_startup,
        s.close_behavior.as_str(),
        s.esc_closes_window,
        s.memory_clean_hotkey
            .map_or_else(|| "null".to_owned(), |h| h.encode().to_string()),
        s.always_on_top,
        s.default_tab,
        s.tray_icon_style.as_str(),
        s.theme_dark,
        s.theme_follow_system,
        s.accent_color,
        custom_hex,
        s.row_density,
        s.font_scale_pct,
        s.sample_interval_ms,
        s.auto_check_update,
        s.auto_update,
        net_luid,
        s.cpu_use_utility,
        s.leak_detection_enabled,
        ignored_json,
        s.hover_pause_sort,
        s.proc_col_status,
        s.proc_col_gpu,
        s.proc_col_disk,
        s.proc_col_net,
        s.proc_col_threads,
        s.proc_extra_cols & EXTRA_COL_ALL_MASK,
        s.byte_unit.as_str(),
        s.trim_on_tray_hide,
        s.hardware_acceleration
    )
}

fn serialize_string_array(items: &[String]) -> String {
    let mut out = String::from("[");
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push('"');
        for ch in item.chars() {
            match ch {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                _ => out.push(ch),
            }
        }
        out.push('"');
    }
    out.push(']');
    out
}

fn find_json_value_start<'a>(content: &'a str, key: &str) -> Option<&'a str> {
    let key_bytes = key.as_bytes();
    let bytes = content.as_bytes();
    let mut i = 0;
    let mut in_str = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            let key_start = i + 1;
            let key_end = key_start + key_bytes.len();
            if key_end < bytes.len()
                && &bytes[key_start..key_end] == key_bytes
                && bytes[key_end] == b'"'
            {
                let mut j = key_end + 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b':' {
                    return Some(content[j + 1..].trim_start());
                }
            }
            in_str = true;
        }
        i += 1;
    }
    None
}

fn parse_string_array(content: &str, key: &str) -> Option<Vec<String>> {
    let rest = find_json_value_start(content, key)?;
    if !rest.starts_with('[') {
        return None;
    }
    let mut out = Vec::new();
    let mut in_str = false;
    let mut escaped = false;
    let mut cur = String::new();
    for ch in rest[1..].chars() {
        if in_str {
            if escaped {
                let mapped = match ch {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    other => other,
                };
                cur.push(mapped);
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
                let trimmed = cur.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_owned());
                }
                cur.clear();
            } else {
                cur.push(ch);
            }
        } else if ch == '"' {
            in_str = true;
        } else if ch == ']' {
            return Some(out);
        }
    }
    None
}

fn extract_token<'a>(content: &'a str, key: &str) -> Option<&'a str> {
    let rest = find_json_value_start(content, key)?;
    let end = rest.find([',', '}', '\n', '\r']).unwrap_or(rest.len());
    Some(rest[..end].trim())
}

pub(crate) fn parse_settings(content: &str) -> VeltSettings {
    let def = VeltSettings::default();
    let auto_clean_mem_threshold = extract_token(content, "auto_clean_mem_threshold")
        .and_then(|v| v.parse::<u8>().ok())
        .filter(|&v| matches!(v, 75 | 80 | 85 | 90));
    let auto_clean_interval_mins = extract_token(content, "auto_clean_interval_mins")
        .and_then(|v| v.parse::<u16>().ok())
        .filter(|&v| matches!(v, 15 | 30 | 60));
    let mem_clean_targets = MemoryCleanTargets {
        working_sets: extract_token(content, "mem_target_working_sets")
            .map_or(def.mem_clean_targets.working_sets, |v| v == "true"),
        low_priority_standby: extract_token(content, "mem_target_low_standby")
            .map_or(def.mem_clean_targets.low_priority_standby, |v| v == "true"),
        standby_list: extract_token(content, "mem_target_full_standby")
            .map_or(def.mem_clean_targets.standby_list, |v| v == "true"),
        combine_pages: extract_token(content, "mem_target_combine")
            .map_or(def.mem_clean_targets.combine_pages, |v| v == "true"),
        system_file_cache: extract_token(content, "mem_target_file_cache")
            .map_or(def.mem_clean_targets.system_file_cache, |v| v == "true"),
        modified_page_list: extract_token(content, "mem_target_modified")
            .map_or(def.mem_clean_targets.modified_page_list, |v| v == "true"),
    };
    let raw_floating_enabled = extract_token(content, "floating_pill_enabled")
        .map_or(def.floating_pill_enabled, |v| v == "true");
    let floating_pill_locked = extract_token(content, "floating_pill_locked")
        .map_or(def.floating_pill_locked, |v| v == "true");
    let x = extract_token(content, "floating_pill_x").and_then(|v| v.parse::<i32>().ok());
    let y = extract_token(content, "floating_pill_y").and_then(|v| v.parse::<i32>().ok());
    let floating_pill_style = extract_token(content, "floating_pill_style")
        .and_then(|v| v.parse::<u8>().ok())
        .filter(|&v| v <= 2)
        .unwrap_or(def.floating_pill_style);
    let floating_pill_opacity = extract_token(content, "floating_pill_opacity")
        .and_then(|v| v.parse::<u8>().ok())
        .filter(|&v| matches!(v, 100 | 92 | 82 | 72))
        .unwrap_or(def.floating_pill_opacity);
    let floating_pill_metrics = extract_token(content, "floating_pill_metrics")
        .and_then(|v| v.parse::<u8>().ok())
        .map(MonitorMetrics::from_bits)
        .unwrap_or_else(|| {
            let mut bits = 0u8;
            if extract_token(content, "floating_pill_show_cpu").is_none_or(|v| v == "true") {
                bits |= METRIC_CPU;
            }
            if extract_token(content, "floating_pill_show_mem").is_none_or(|v| v == "true") {
                bits |= METRIC_MEM;
            }
            if extract_token(content, "floating_pill_show_net").is_none_or(|v| v == "true") {
                bits |= METRIC_NET;
            }
            if extract_token(content, "floating_pill_show_gpu").is_none_or(|v| v == "true") {
                bits |= METRIC_GPU;
            }
            MonitorMetrics::from_bits(bits)
        });
    let floating_pill_show_bars = extract_token(content, "floating_pill_show_bars")
        .map_or(def.floating_pill_show_bars, |v| v == "true");
    let floating_pill_snap_edge = extract_token(content, "floating_pill_snap_edge")
        .map_or(def.floating_pill_snap_edge, |v| v == "true");
    let floating_pill_auto_hide_fullscreen =
        extract_token(content, "floating_pill_auto_hide_fullscreen")
            .map_or(def.floating_pill_auto_hide_fullscreen, |v| v == "true");
    let pill_click_through = extract_token(content, "pill_click_through")
        .map_or(def.pill_click_through, |v| v == "true");

    let (
        floating_pill_enabled,
        taskbar_display_enabled,
        taskbar_display_metrics,
        taskbar_display_side,
        taskbar_display_auto_hide_fullscreen,
    ) = if let Some(tb_enabled_tok) = extract_token(content, "taskbar_display_enabled") {
        (
            raw_floating_enabled,
            tb_enabled_tok == "true",
            extract_token(content, "taskbar_display_metrics")
                .and_then(|v| v.parse::<u8>().ok())
                .map_or(def.taskbar_display_metrics, MonitorMetrics::from_bits),
            extract_token(content, "taskbar_display_side")
                .or_else(|| extract_token(content, "pill_taskbar_side"))
                .map_or(def.taskbar_display_side, TaskbarDockSide::parse),
            extract_token(content, "taskbar_display_auto_hide_fullscreen")
                .map_or(def.taskbar_display_auto_hide_fullscreen, |v| v == "true"),
        )
    } else {
        // Seamless migration from legacy `dock_to_taskbar` configs.
        let legacy_dock = extract_token(content, "dock_to_taskbar").is_some_and(|v| v == "true");
        let legacy_side = extract_token(content, "pill_taskbar_side")
            .map_or(def.taskbar_display_side, TaskbarDockSide::parse);
        if legacy_dock {
            (
                false,
                raw_floating_enabled,
                floating_pill_metrics,
                legacy_side,
                floating_pill_auto_hide_fullscreen,
            )
        } else {
            (
                raw_floating_enabled,
                false,
                def.taskbar_display_metrics,
                legacy_side,
                def.taskbar_display_auto_hide_fullscreen,
            )
        }
    };
    let launch_at_startup =
        extract_token(content, "launch_at_startup").map_or(def.launch_at_startup, |v| v == "true");
    let memory_clean_hotkey = extract_token(content, "memory_clean_hotkey")
        .and_then(|v| v.parse::<u32>().ok())
        .and_then(HotkeyConfig::decode);
    let esc_closes_window =
        extract_token(content, "esc_closes_window").map_or(def.esc_closes_window, |v| v == "true");
    let close_behavior = extract_token(content, "close_behavior")
        .and_then(CloseBehavior::from_token)
        .unwrap_or(def.close_behavior);
    let always_on_top =
        extract_token(content, "always_on_top").map_or(def.always_on_top, |v| v == "true");
    let default_tab = extract_token(content, "default_tab")
        .and_then(|v| v.parse::<u8>().ok())
        .filter(|&v| v <= 7)
        .unwrap_or(def.default_tab);
    let tray_icon_style =
        extract_token(content, "tray_icon_style").map_or(def.tray_icon_style, TrayIconStyle::parse);
    let theme_dark = extract_token(content, "theme_dark").map_or(def.theme_dark, |v| v == "true");
    let theme_follow_system = extract_token(content, "theme_follow_system")
        .map_or(def.theme_follow_system, |v| v == "true");
    let accent_color = extract_token(content, "accent_color")
        .and_then(|v| v.parse::<u8>().ok())
        .filter(|&v| v <= 6)
        .unwrap_or(def.accent_color);
    let custom_accent_hex = extract_token(content, "custom_accent_hex")
        .and_then(|v| v.parse::<u32>().ok())
        .map(|v| v & 0x00FF_FFFF);
    let row_density = extract_token(content, "row_density")
        .and_then(|v| v.parse::<u8>().ok())
        .filter(|&v| v <= 2)
        .unwrap_or(def.row_density);
    let font_scale_pct = extract_token(content, "font_scale_pct")
        .and_then(|v| v.parse::<u8>().ok())
        .filter(|&v| matches!(v, 95 | 100 | 110))
        .unwrap_or(def.font_scale_pct);
    let sample_interval_ms = extract_token(content, "sample_interval_ms")
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&v| matches!(v, 500 | 1000 | 2000))
        .unwrap_or(def.sample_interval_ms);
    let auto_check_update =
        extract_token(content, "auto_check_update").map_or(def.auto_check_update, |v| v == "true");
    let auto_update =
        extract_token(content, "auto_update").map_or(def.auto_update, |v| v == "true");
    let selected_net_adapter_luid =
        extract_token(content, "selected_net_adapter_luid").and_then(|v| v.parse::<u64>().ok());
    let cpu_use_utility =
        extract_token(content, "cpu_use_utility").map_or(def.cpu_use_utility, |v| v == "true");
    let leak_detection_enabled = extract_token(content, "leak_detection_enabled")
        .map_or(def.leak_detection_enabled, |v| v == "true");
    let leak_ignored_processes =
        parse_string_array(content, "leak_ignored_processes").unwrap_or(def.leak_ignored_processes);
    let hover_pause_sort =
        extract_token(content, "hover_pause_sort").map_or(def.hover_pause_sort, |v| v == "true");
    let proc_col_status =
        extract_token(content, "proc_col_status").map_or(def.proc_col_status, |v| v == "true");
    let proc_col_gpu =
        extract_token(content, "proc_col_gpu").map_or(def.proc_col_gpu, |v| v == "true");
    let proc_col_disk =
        extract_token(content, "proc_col_disk").map_or(def.proc_col_disk, |v| v == "true");
    let proc_col_net =
        extract_token(content, "proc_col_net").map_or(def.proc_col_net, |v| v == "true");
    let proc_col_threads =
        extract_token(content, "proc_col_threads").map_or(def.proc_col_threads, |v| v == "true");
    let proc_extra_cols = extract_token(content, "proc_extra_cols")
        .and_then(|v| v.parse::<u32>().ok())
        .map_or(def.proc_extra_cols, |v| v & EXTRA_COL_ALL_MASK);
    let byte_unit = extract_token(content, "byte_unit").map_or(def.byte_unit, ByteUnit::parse);
    let trim_on_tray_hide =
        extract_token(content, "trim_on_tray_hide").map_or(def.trim_on_tray_hide, |v| v == "true");
    let hardware_acceleration = extract_token(content, "hardware_acceleration")
        .map_or(def.hardware_acceleration, |v| v == "true");

    VeltSettings {
        auto_clean_mem_threshold,
        auto_clean_interval_mins,
        mem_clean_targets,
        floating_pill_enabled,
        floating_pill_metrics,
        floating_pill_locked,
        floating_pill_pos: x.zip(y),
        floating_pill_style,
        floating_pill_opacity,
        floating_pill_show_bars,
        floating_pill_snap_edge,
        floating_pill_auto_hide_fullscreen,
        pill_click_through,
        taskbar_display_enabled,
        taskbar_display_metrics,
        taskbar_display_side,
        taskbar_display_auto_hide_fullscreen,
        launch_at_startup,
        close_behavior,
        esc_closes_window,
        memory_clean_hotkey,
        always_on_top,
        default_tab,
        tray_icon_style,
        theme_dark,
        theme_follow_system,
        accent_color,
        custom_accent_hex,
        row_density,
        font_scale_pct,
        sample_interval_ms,
        auto_check_update,
        auto_update,
        selected_net_adapter_luid,
        cpu_use_utility,
        leak_detection_enabled,
        leak_ignored_processes,
        hover_pause_sort,
        proc_col_status,
        proc_col_gpu,
        proc_col_disk,
        proc_col_net,
        proc_col_threads,
        proc_extra_cols,
        byte_unit,
        trim_on_tray_hide,
        hardware_acceleration,
    }
}

impl VeltSettings {
    /// Resolves whether the UI should render in dark mode given the optional system preference.
    pub const fn effective_theme_dark(&self, system_dark: Option<bool>) -> bool {
        if self.theme_follow_system {
            match system_dark {
                Some(dark) => dark,
                None => self.theme_dark,
            }
        } else {
            self.theme_dark
        }
    }
}

/// Converts Windows `AppsUseLightTheme` DWORD (`0` = dark, `1` = light) into `Some(is_dark)`.
pub const fn parse_apps_use_light_theme(raw: u32) -> Option<bool> {
    match raw {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

fn query_personalize_dark(value_name: PCWSTR) -> Option<bool> {
    let key = RegistryKey::open(HKEY_CURRENT_USER, PERSONALIZE_KEY, KEY_QUERY_VALUE)
        .ok()
        .flatten()?;
    let mut buf = [0u8; 4];
    let mut len = buf.len() as u32;
    let mut kind = REG_VALUE_TYPE::default();
    // SAFETY: key.0 is an open HKEY, value_name is NUL-terminated, and buf has 4 writable bytes.
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            value_name,
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr()),
            Some(&mut len),
        )
    };
    if status.is_err() || kind != REG_DWORD || len != 4 {
        return None;
    }
    parse_apps_use_light_theme(u32::from_le_bytes(buf))
}

/// Queries the current Windows app light/dark preference without heap allocations.
pub fn query_system_dark_mode() -> Option<bool> {
    query_personalize_dark(APPS_USE_LIGHT_THEME_VALUE)
}

/// Queries the current Windows taskbar/shell light/dark preference without heap allocations.
pub fn query_system_taskbar_dark_mode() -> Option<bool> {
    query_personalize_dark(SYSTEM_USES_LIGHT_THEME_VALUE)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsLoadOutcome {
    Loaded(VeltSettings),
    Missing(VeltSettings),
    LoadError(VeltSettings),
}

impl SettingsLoadOutcome {
    pub fn into_settings(self) -> VeltSettings {
        match self {
            Self::Loaded(s) | Self::Missing(s) | Self::LoadError(s) => s,
        }
    }

    pub const fn is_error(&self) -> bool {
        matches!(self, Self::LoadError(_))
    }
}

/// Loads settings and distinguishes a missing file from a read or parse error.
pub fn load_settings_checked_from(path: &std::path::Path) -> SettingsLoadOutcome {
    let content = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return SettingsLoadOutcome::Missing(VeltSettings::default());
        }
        Err(_) => return SettingsLoadOutcome::LoadError(VeltSettings::default()),
    };
    let trimmed = content.trim();
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return SettingsLoadOutcome::LoadError(VeltSettings::default());
    }
    SettingsLoadOutcome::Loaded(parse_settings(trimmed))
}

/// Loads settings without resolving or migrating the user's data directory.
pub fn load_settings_from(path: &std::path::Path) -> VeltSettings {
    load_settings_checked_from(path).into_settings()
}

pub fn save_settings_to(path: &std::path::Path, settings: &VeltSettings) -> Result<(), CoreError> {
    crate::atomic_write_file(path, serialize_settings(settings).as_bytes())
        .map_err(|e| CoreError::Win32(e.raw_os_error().unwrap_or(5) as u32))
}

pub fn load_settings() -> VeltSettings {
    let Some(path) = settings_file_path() else {
        return VeltSettings::default();
    };
    load_settings_from(&path)
}

pub fn save_settings(settings: &VeltSettings) -> Result<(), CoreError> {
    let path = settings_file_path().ok_or(CoreError::NotFound)?;
    save_settings_to(&path, settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_enable_passive_visibility_without_automatic_system_changes() {
        let s = VeltSettings::default();
        assert!(s.proc_col_status && s.proc_col_gpu && s.proc_col_disk && s.proc_col_net);
        assert_eq!(s.tray_icon_style, TrayIconStyle::Sparkline);
        assert!(s.hover_pause_sort && s.leak_detection_enabled);
        assert!(s.hardware_acceleration && s.trim_on_tray_hide && s.auto_check_update);
        assert_eq!(s.floating_pill_metrics, MonitorMetrics::DEFAULT_FLOATING);
        assert_eq!(s.taskbar_display_metrics, MonitorMetrics::DEFAULT_TASKBAR);
        assert!(s.floating_pill_show_bars);
        assert!(s.floating_pill_snap_edge && s.floating_pill_auto_hide_fullscreen);
        assert!(s.taskbar_display_auto_hide_fullscreen);
        assert!(!s.launch_at_startup && !s.auto_update);
        assert!(!s.floating_pill_enabled && !s.taskbar_display_enabled && !s.always_on_top);
        assert!(!s.floating_pill_locked && !s.pill_click_through);
        assert!(
            !s.cpu_use_utility && !s.proc_col_threads && !s.theme_dark && !s.theme_follow_system
        );
        assert_eq!(s.proc_extra_cols, 0);
        assert_eq!(s.auto_clean_mem_threshold, None);
        assert_eq!(s.auto_clean_interval_mins, None);
        assert_eq!(s.mem_clean_targets, MemoryCleanTargets::gentle());
        assert_eq!(s.sample_interval_ms, 1000);
        assert_eq!(s.close_behavior, CloseBehavior::Ask);
    }

    #[test]
    fn missing_display_preferences_use_defaults_but_saved_choices_win() {
        let defaults = VeltSettings::default();
        assert_eq!(parse_settings("{}"), defaults);
        let legacy = parse_settings(r#"{"theme_dark": true}"#);
        assert!(legacy.proc_col_gpu && legacy.proc_col_net && legacy.theme_dark);
        assert!(!legacy.theme_follow_system);
        assert_eq!(parse_apps_use_light_theme(0), Some(true));
        assert_eq!(parse_apps_use_light_theme(1), Some(false));
        assert_eq!(parse_apps_use_light_theme(2), None);
        assert!(legacy.effective_theme_dark(Some(false)));
        let follow = parse_settings(r#"{"theme_dark": false, "theme_follow_system": true}"#);
        assert!(follow.theme_follow_system);
        assert!(follow.effective_theme_dark(Some(true)));
        assert!(!follow.effective_theme_dark(Some(false)));
        assert!(!follow.effective_theme_dark(None));
        assert_eq!(legacy.tray_icon_style, defaults.tray_icon_style);

        for raw in [
            r#"{"proc_col_gpu": false, "proc_col_net": false, "tray_icon_style": "app_icon"}"#,
            r#"{"proc_col_gpu": false, "proc_col_net": false, "tray_icon_style": 0}"#,
        ] {
            let saved = parse_settings(raw);
            assert!(!saved.proc_col_gpu && !saved.proc_col_net);
            assert_eq!(saved.tray_icon_style, TrayIconStyle::AppIcon);
            assert_eq!(parse_settings(&serialize_settings(&saved)), saved);
        }
        let partial = parse_settings(r#"{"proc_col_gpu": false}"#);
        assert!(!partial.proc_col_gpu && partial.proc_col_net);
    }

    #[test]
    fn hotkey_settings_default_and_invalid_values_are_disabled() {
        for raw in [
            "{}",
            r#"{"memory_clean_hotkey": null}"#,
            r#"{"memory_clean_hotkey": 77}"#,
            r#"{"memory_clean_hotkey": -1}"#,
            r#"{"memory_clean_hotkey": 4294967295}"#,
        ] {
            assert_eq!(parse_settings(raw).memory_clean_hotkey, None);
        }
        let parsed = parse_settings(r#"{"memory_clean_hotkey": 845}"#);
        assert_eq!(parsed.memory_clean_hotkey, HotkeyConfig::new(3, 0x4D));
        assert_eq!(parse_settings(&serialize_settings(&parsed)), parsed);
    }

    #[test]
    fn escape_close_defaults_and_saved_choices() {
        assert!(parse_settings("{}").esc_closes_window);
        for enabled in [false, true] {
            let settings = VeltSettings {
                esc_closes_window: enabled,
                ..VeltSettings::default()
            };
            assert_eq!(parse_settings(&serialize_settings(&settings)), settings);
        }
    }

    #[test]
    fn startup_values_are_owned_by_full_executable_path() {
        let exe = std::path::Path::new(r"C:\Apps\Velt\velt.exe");
        assert!(startup_command_matches(
            r#""C:\Apps\Velt\velt.exe" --no-elevate"#,
            exe
        ));
        assert!(startup_command_matches(
            r#""c:\apps\velt\VELT.EXE" --minimized"#,
            exe
        ));
        assert!(needs_run_at_startup_sync(
            "Velt",
            r#""C:\Apps\Velt\velt.exe" --no-elevate"#,
            exe
        ));
        assert!(needs_run_at_startup_sync(
            "Velt",
            r#""C:\Apps\Velt\velt.exe""#,
            exe
        ));
        assert!(needs_run_at_startup_sync(
            "Pulse",
            r#""C:\Apps\Velt\velt.exe" --no-elevate --minimized"#,
            exe
        ));
        assert!(!needs_run_at_startup_sync(
            "Velt",
            r#""C:\Apps\Velt\velt.exe" --no-elevate --minimized"#,
            exe
        ));
        assert!(!needs_run_at_startup_sync(
            "Velt",
            r#""D:\Other\velt.exe""#,
            exe
        ));
        for command in [
            r#""D:\Other\velt.exe""#,
            r#""C:\Apps\Velt\velt.exe" --other"#,
            "velt.exe",
        ] {
            assert!(!startup_command_matches(command, exe));
        }
    }

    #[test]
    fn settings_round_trip_serialization_and_parsing() {
        let s = VeltSettings {
            auto_clean_mem_threshold: Some(75),
            auto_clean_interval_mins: Some(30),
            mem_clean_targets: MemoryCleanTargets::deep(),
            floating_pill_enabled: true,
            floating_pill_metrics: MonitorMetrics::from_bits(METRIC_CPU | METRIC_NET | METRIC_DISK),
            floating_pill_locked: true,
            floating_pill_pos: Some((1240, 24)),
            floating_pill_style: 1,
            floating_pill_opacity: 82,
            floating_pill_show_bars: false,
            floating_pill_snap_edge: false,
            floating_pill_auto_hide_fullscreen: false,
            pill_click_through: true,
            taskbar_display_enabled: true,
            taskbar_display_metrics: MonitorMetrics::from_bits(
                METRIC_MEM | METRIC_GPU | METRIC_DISK,
            ),
            taskbar_display_side: TaskbarDockSide::Right,
            taskbar_display_auto_hide_fullscreen: false,
            launch_at_startup: true,
            close_behavior: CloseBehavior::Exit,
            esc_closes_window: false,
            memory_clean_hotkey: HotkeyConfig::new(3, 0x4D),
            always_on_top: true,
            default_tab: 7,
            tray_icon_style: TrayIconStyle::Number,
            theme_dark: true,
            theme_follow_system: true,
            accent_color: 6,
            custom_accent_hex: Some(0x3B82F6),
            row_density: 0,
            font_scale_pct: 110,
            sample_interval_ms: 500,
            auto_check_update: false,
            auto_update: true,
            selected_net_adapter_luid: Some(0x0006_0000_0001_0000),
            cpu_use_utility: true,
            leak_detection_enabled: false,
            leak_ignored_processes: vec!["chrome.exe".to_owned(), "node.exe".to_owned()],
            hover_pause_sort: false,
            proc_col_status: false,
            proc_col_gpu: true,
            proc_col_disk: false,
            proc_col_net: true,
            proc_col_threads: true,
            proc_extra_cols: EXTRA_COL_RUNTIME | EXTRA_COL_COMMAND_LINE | EXTRA_COL_POWER_USAGE,
            byte_unit: ByteUnit::BinaryIec,
            trim_on_tray_hide: false,
            hardware_acceleration: false,
        };
        let raw = serialize_settings(&s);
        assert_eq!(parse_settings(&raw), s);

        let def = VeltSettings::default();
        assert_eq!(parse_settings(&serialize_settings(&def)), def);
        assert_eq!(parse_settings("{}"), def);
        assert_eq!(parse_settings(r#"{"default_tab": 8}"#).default_tab, 0);
        assert_eq!(parse_settings(r#"{"default_tab": 99}"#).default_tab, 0);
    }

    #[test]
    fn parser_handles_whitespace_before_colon_and_escaped_string_arrays() {
        let raw = r#"{
            "theme_dark"  :  true,
            "accent_color" : 6,
            "custom_accent_hex" : 11141375,
            "leak_ignored_processes" : [ "foo \"bar\".exe", "C:\\Tools\\app.exe" ]
        }"#;
        let parsed = parse_settings(raw);
        assert!(parsed.theme_dark);
        assert_eq!(parsed.accent_color, 6);
        assert_eq!(parsed.custom_accent_hex, Some(0xAA00FF));
        assert_eq!(
            parsed.leak_ignored_processes,
            vec!["foo \"bar\".exe".to_owned(), r"C:\Tools\app.exe".to_owned()]
        );
        assert!(
            parse_string_array(
                r#"{"leak_ignored_processes": ["unterminated""#,
                "leak_ignored_processes"
            )
            .is_none()
        );
    }

    #[test]
    fn load_settings_checked_distinguishes_loaded_missing_and_error() {
        let dir =
            std::env::temp_dir().join(format!("velt_settings_checked_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let missing = dir.join("missing.json");
        assert!(matches!(
            load_settings_checked_from(&missing),
            SettingsLoadOutcome::Missing(_)
        ));

        let corrupt = dir.join("corrupt.json");
        std::fs::write(&corrupt, "{ truncated").unwrap();
        assert!(matches!(
            load_settings_checked_from(&corrupt),
            SettingsLoadOutcome::LoadError(_)
        ));

        let valid = dir.join("valid.json");
        let expected = VeltSettings {
            accent_color: 6,
            custom_accent_hex: Some(0x123456),
            ..VeltSettings::default()
        };
        save_settings_to(&valid, &expected).unwrap();
        assert_eq!(
            load_settings_checked_from(&valid),
            SettingsLoadOutcome::Loaded(expected)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_file_save_and_load_round_trip_preserves_all_fields() {
        let dir = std::env::temp_dir().join(format!("velt_settings_test_{}", std::process::id()));
        let path = dir.join("settings.json");
        let _ = std::fs::remove_dir_all(&dir);

        let custom = VeltSettings {
            auto_clean_mem_threshold: Some(85),
            auto_clean_interval_mins: Some(60),
            mem_clean_targets: MemoryCleanTargets {
                working_sets: true,
                low_priority_standby: false,
                standby_list: true,
                combine_pages: true,
                system_file_cache: false,
                modified_page_list: true,
            },
            floating_pill_enabled: true,
            floating_pill_metrics: MonitorMetrics::from_bits(METRIC_MEM | METRIC_GPU),
            floating_pill_locked: true,
            floating_pill_pos: Some((-320, 480)),
            floating_pill_style: 2,
            floating_pill_opacity: 72,
            floating_pill_show_bars: false,
            floating_pill_snap_edge: false,
            floating_pill_auto_hide_fullscreen: false,
            pill_click_through: true,
            taskbar_display_enabled: true,
            taskbar_display_metrics: MonitorMetrics::from_bits(
                METRIC_CPU | METRIC_NET | METRIC_DISK,
            ),
            taskbar_display_side: TaskbarDockSide::Right,
            taskbar_display_auto_hide_fullscreen: false,
            launch_at_startup: true,
            close_behavior: CloseBehavior::MinimizeToTray,
            esc_closes_window: false,
            memory_clean_hotkey: HotkeyConfig::new(6, 0x76),
            always_on_top: true,
            default_tab: 7,
            tray_icon_style: TrayIconStyle::Sparkline,
            theme_dark: true,
            theme_follow_system: false,
            accent_color: 2,
            custom_accent_hex: None,
            row_density: 2,
            font_scale_pct: 95,
            sample_interval_ms: 2000,
            auto_check_update: false,
            auto_update: true,
            selected_net_adapter_luid: Some(123456789),
            cpu_use_utility: true,
            leak_detection_enabled: false,
            leak_ignored_processes: vec!["foo.exe".to_owned()],
            hover_pause_sort: false,
            proc_col_status: false,
            proc_col_gpu: true,
            proc_col_disk: false,
            proc_col_net: true,
            proc_col_threads: true,
            proc_extra_cols: EXTRA_COL_ALL_MASK,
            byte_unit: ByteUnit::DecimalSi,
            trim_on_tray_hide: false,
            hardware_acceleration: false,
        };

        save_settings_to(&path, &custom).expect("save settings");
        let loaded = load_settings_from(&path);
        assert_eq!(loaded, custom);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_dock_to_taskbar_migrates_seamlessly_to_independent_taskbar_display() {
        let legacy_docked = parse_settings(
            r#"{
              "floating_pill_enabled": true,
              "dock_to_taskbar": true,
              "pill_taskbar_side": "right",
              "floating_pill_show_cpu": true,
              "floating_pill_show_mem": false,
              "floating_pill_show_net": true,
              "floating_pill_show_gpu": false,
              "floating_pill_auto_hide_fullscreen": false
            }"#,
        );
        assert!(!legacy_docked.floating_pill_enabled);
        assert!(legacy_docked.taskbar_display_enabled);
        assert_eq!(legacy_docked.taskbar_display_side, TaskbarDockSide::Right);
        assert!(!legacy_docked.taskbar_display_auto_hide_fullscreen);
        assert_eq!(
            legacy_docked.taskbar_display_metrics,
            MonitorMetrics::from_bits(METRIC_CPU | METRIC_NET)
        );
        assert_eq!(
            legacy_docked.floating_pill_metrics,
            MonitorMetrics::from_bits(METRIC_CPU | METRIC_NET)
        );

        let legacy_floating = parse_settings(
            r#"{
              "floating_pill_enabled": true,
              "dock_to_taskbar": false,
              "floating_pill_show_cpu": true,
              "floating_pill_show_mem": true,
              "floating_pill_show_net": false,
              "floating_pill_show_gpu": true
            }"#,
        );
        assert!(legacy_floating.floating_pill_enabled);
        assert!(!legacy_floating.taskbar_display_enabled);
        assert_eq!(
            legacy_floating.floating_pill_metrics,
            MonitorMetrics::from_bits(METRIC_CPU | METRIC_MEM | METRIC_GPU)
        );
        assert_eq!(
            legacy_floating.taskbar_display_metrics,
            MonitorMetrics::DEFAULT_TASKBAR
        );

        let legacy_docked_but_off = parse_settings(
            r#"{
              "floating_pill_enabled": false,
              "dock_to_taskbar": true
            }"#,
        );
        assert!(!legacy_docked_but_off.floating_pill_enabled);
        assert!(!legacy_docked_but_off.taskbar_display_enabled);
    }

    #[test]
    fn floating_and_taskbar_metrics_stay_independent_when_both_enabled() {
        let mut s = VeltSettings {
            floating_pill_enabled: true,
            taskbar_display_enabled: true,
            floating_pill_metrics: MonitorMetrics::from_bits(METRIC_CPU | METRIC_GPU),
            taskbar_display_metrics: MonitorMetrics::from_bits(METRIC_NET | METRIC_DISK),
            ..VeltSettings::default()
        };
        s.floating_pill_metrics.toggle(METRIC_DISK);
        assert!(s.floating_pill_metrics.has(METRIC_DISK));
        assert!(!s.taskbar_display_metrics.has(METRIC_CPU));
        assert_eq!(parse_settings(&serialize_settings(&s)), s);
    }

    #[test]
    fn settings_replace_atomically_and_report_blocked_destinations() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("velt-settings-atomic-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("settings.json");
        let first = VeltSettings::default();
        assert!(save_settings_to(&path, &first).is_ok());
        let next = VeltSettings {
            theme_dark: !first.theme_dark,
            ..first
        };
        assert!(save_settings_to(&path, &next).is_ok());
        assert_eq!(load_settings_from(&path), next);
        let blocked = dir.join("blocked.json");
        std::fs::create_dir_all(&blocked)?;
        assert!(save_settings_to(&blocked, &next).is_err());
        assert_eq!(std::fs::read_dir(&dir)?.count(), 2);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn close_behavior_three_state_round_trip_and_legacy_fallback() {
        for behavior in [
            CloseBehavior::Ask,
            CloseBehavior::MinimizeToTray,
            CloseBehavior::Exit,
        ] {
            let s = VeltSettings {
                close_behavior: behavior,
                ..VeltSettings::default()
            };
            let raw = serialize_settings(&s);
            assert_eq!(parse_settings(&raw).close_behavior, behavior);
        }

        assert_eq!(
            parse_settings(r#"{"close_to_tray": true}"#).close_behavior,
            CloseBehavior::Ask
        );
        assert_eq!(
            parse_settings(r#"{"close_to_tray": false}"#).close_behavior,
            CloseBehavior::Ask
        );
        assert_eq!(
            parse_settings(r#"{"minimize_to_tray": true}"#).close_behavior,
            CloseBehavior::Ask
        );
        assert_eq!(
            parse_settings(r#"{"minimize_to_tray": false}"#).close_behavior,
            CloseBehavior::Ask
        );
        assert_eq!(
            parse_settings(r#"{"close_to_tray": true, "close_behavior": "exit"}"#).close_behavior,
            CloseBehavior::Exit
        );
        assert_eq!(VeltSettings::default().close_behavior, CloseBehavior::Ask);
    }

    #[test]
    fn migrates_legacy_pulse_data_dir_when_velt_dir_missing() {
        let root = std::env::temp_dir().join(format!("velt_migrate_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let legacy = root.join("Pulse");
        let velt = root.join("Velt");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("settings.json"), r#"{"theme_dark": true}"#).unwrap();

        migrate_legacy_data_dir(&velt, &legacy);

        assert!(velt.join("settings.json").is_file());
        assert_eq!(
            std::fs::read_to_string(velt.join("settings.json")).unwrap(),
            r#"{"theme_dark": true}"#
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reset_proc_columns_restores_defaults() {
        let mut s = VeltSettings {
            proc_col_status: false,
            proc_col_gpu: false,
            proc_col_disk: false,
            proc_col_net: false,
            proc_col_threads: true,
            proc_extra_cols: EXTRA_COL_ALL_MASK,
            ..VeltSettings::default()
        };
        s.reset_proc_columns();
        assert!(s.proc_col_status);
        assert!(s.proc_col_gpu);
        assert!(s.proc_col_disk);
        assert!(s.proc_col_net);
        assert!(!s.proc_col_threads);
        assert_eq!(s.proc_extra_cols, 0);
    }

    #[test]
    fn tray_icon_style_and_pill_click_through_persist_across_round_trip() {
        for style in [
            TrayIconStyle::AppIcon,
            TrayIconStyle::Sparkline,
            TrayIconStyle::Bar,
            TrayIconStyle::Number,
        ] {
            let s = VeltSettings {
                tray_icon_style: style,
                pill_click_through: style != TrayIconStyle::AppIcon,
                ..VeltSettings::default()
            };
            let raw = serialize_settings(&s);
            let parsed = parse_settings(&raw);
            assert_eq!(parsed.tray_icon_style, style);
            assert_eq!(parsed.pill_click_through, s.pill_click_through);
        }
        assert_eq!(
            parse_settings(r#"{"tray_icon_style": 0}"#).tray_icon_style,
            TrayIconStyle::AppIcon
        );
        assert_eq!(
            parse_settings(r#"{"tray_icon_style": 1}"#).tray_icon_style,
            TrayIconStyle::Bar
        );
        assert_eq!(
            parse_settings(r#"{"tray_icon_style": 2}"#).tray_icon_style,
            TrayIconStyle::Number
        );
    }
}
