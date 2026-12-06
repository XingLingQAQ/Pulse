use std::path::PathBuf;

use crate::CoreError;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PulseSettings {
    pub auto_clean_mem_threshold: Option<u8>,
    pub floating_pill_enabled: bool,
    pub floating_pill_locked: bool,
    pub floating_pill_pos: Option<(i32, i32)>,
}

pub fn settings_file_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|dir| PathBuf::from(dir).join("Pulse").join("settings.json"))
}

pub(crate) fn serialize_settings(s: &PulseSettings) -> String {
    let thresh = s
        .auto_clean_mem_threshold
        .map_or_else(|| "null".to_owned(), |v| v.to_string());
    let (px, py) = match s.floating_pill_pos {
        Some((x, y)) => (x.to_string(), y.to_string()),
        None => ("null".to_owned(), "null".to_owned()),
    };
    format!(
        "{{\n  \"auto_clean_mem_threshold\": {},\n  \"floating_pill_enabled\": {},\n  \"floating_pill_locked\": {},\n  \"floating_pill_x\": {},\n  \"floating_pill_y\": {}\n}}\n",
        thresh, s.floating_pill_enabled, s.floating_pill_locked, px, py
    )
}

fn extract_token<'a>(content: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\":");
    let start = content.find(&needle)? + needle.len();
    let rest = content[start..].trim_start();
    let end = rest.find([',', '}', '\n', '\r']).unwrap_or(rest.len());
    Some(rest[..end].trim())
}

pub(crate) fn parse_settings(content: &str) -> PulseSettings {
    let auto_clean_mem_threshold = extract_token(content, "auto_clean_mem_threshold")
        .and_then(|v| v.parse::<u8>().ok())
        .filter(|&v| matches!(v, 80 | 85 | 90));
    let floating_pill_enabled =
        extract_token(content, "floating_pill_enabled").is_some_and(|v| v == "true");
    let floating_pill_locked =
        extract_token(content, "floating_pill_locked").is_some_and(|v| v == "true");
    let x = extract_token(content, "floating_pill_x").and_then(|v| v.parse::<i32>().ok());
    let y = extract_token(content, "floating_pill_y").and_then(|v| v.parse::<i32>().ok());
    PulseSettings {
        auto_clean_mem_threshold,
        floating_pill_enabled,
        floating_pill_locked,
        floating_pill_pos: x.zip(y),
    }
}

pub fn load_settings() -> PulseSettings {
    let Some(path) = settings_file_path() else {
        return PulseSettings::default();
    };
    let Ok(content) = std::fs::read_to_string(path) else {
        return PulseSettings::default();
    };
    parse_settings(&content)
}

pub fn save_settings(settings: &PulseSettings) -> Result<(), CoreError> {
    let Some(path) = settings_file_path() else {
        return Ok(());
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(path, serialize_settings(settings))
        .map_err(|e| CoreError::Win32(e.raw_os_error().unwrap_or(5) as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_serialization_and_parsing() {
        let s = PulseSettings {
            auto_clean_mem_threshold: Some(85),
            floating_pill_enabled: true,
            floating_pill_locked: true,
            floating_pill_pos: Some((1240, 24)),
        };
        let raw = serialize_settings(&s);
        assert_eq!(parse_settings(&raw), s);

        let def = PulseSettings::default();
        assert_eq!(parse_settings(&serialize_settings(&def)), def);
    }
}
