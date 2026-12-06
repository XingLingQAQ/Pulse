use std::path::{Path, PathBuf};

pub const APP_NAME: &str = "Pulse";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APP_PUBLISHER: &str = "XingLingQAQ";
pub const DEFAULT_INSTALL_DIR: &str = r"C:\Program Files\Pulse";
pub const UNINSTALL_REG_SUBKEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Pulse";
pub const RUN_REG_SUBKEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
pub const TASKMGR_IFEO_SUBKEY: &str =
    r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliOptions {
    pub uninstall: bool,
    pub install_dir: Option<String>,
}

pub fn parse_args<I, S>(args: I) -> CliOptions
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut opts = CliOptions {
        uninstall: false,
        install_dir: None,
    };
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let s = arg.as_ref().trim();
        if s.eq_ignore_ascii_case("--uninstall") || s.eq_ignore_ascii_case("/uninstall") {
            opts.uninstall = true;
        } else if let Some(val) = s
            .strip_prefix("--install-dir=")
            .or_else(|| s.strip_prefix("--dir="))
        {
            let norm = normalize_install_dir(val);
            if !norm.is_empty() {
                opts.install_dir = Some(norm);
            }
        } else if s.eq_ignore_ascii_case("--install-dir") || s.eq_ignore_ascii_case("--dir") {
            if let Some(next) = iter.next() {
                let norm = normalize_install_dir(next.as_ref());
                if !norm.is_empty() {
                    opts.install_dir = Some(norm);
                }
            }
        }
    }
    opts
}

pub fn normalize_install_dir(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return DEFAULT_INSTALL_DIR.to_string();
    }
    let replaced = trimmed.replace('/', "\\");
    // Preserve drive root like "C:\"
    if replaced.len() == 3 && replaced.as_bytes()[1] == b':' && replaced.ends_with('\\') {
        return replaced;
    }
    if replaced.len() == 2 && replaced.as_bytes()[1] == b':' {
        return format!("{replaced}\\");
    }
    let stripped = replaced.trim_end_matches('\\');
    if stripped.is_empty() {
        DEFAULT_INSTALL_DIR.to_string()
    } else {
        stripped.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UninstallEntry {
    pub display_name: String,
    pub display_version: String,
    pub publisher: String,
    pub display_icon: String,
    pub install_location: String,
    pub uninstall_string: String,
    pub estimated_size_kb: u32,
}

pub fn build_uninstall_entry(install_dir: &str, total_bytes: u64) -> UninstallEntry {
    let dir = normalize_install_dir(install_dir);
    let exe_path = Path::new(&dir).join("pulse.exe");
    let uninstall_exe = Path::new(&dir).join("uninstall.exe");
    let estimated_size_kb = ((total_bytes.saturating_add(1023)) / 1024).max(1) as u32;
    UninstallEntry {
        display_name: APP_NAME.to_string(),
        display_version: APP_VERSION.to_string(),
        publisher: APP_PUBLISHER.to_string(),
        display_icon: format!("{},0", exe_path.display()),
        install_location: dir,
        uninstall_string: format!("\"{}\" --uninstall", uninstall_exe.display()),
        estimated_size_kb,
    }
}

pub fn format_quoted_command(exe_path: &Path) -> String {
    format!("\"{}\"", exe_path.display())
}

pub fn unquote_command_path(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(trimmed)
}

pub fn is_pulse_ifeo_debugger(debugger: &str, install_dir: &str) -> bool {
    let clean = unquote_command_path(debugger);
    let expected = PathBuf::from(normalize_install_dir(install_dir)).join("pulse.exe");
    if clean.eq_ignore_ascii_case(&expected.to_string_lossy()) {
        return true;
    }
    Path::new(clean)
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("pulse.exe"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_handles_uninstall_and_dir() {
        let opts = parse_args([
            "pulse-setup.exe",
            "--uninstall",
            "--install-dir",
            r"D:\Apps\Pulse\",
        ]);
        assert!(opts.uninstall);
        assert_eq!(opts.install_dir.as_deref(), Some(r"D:\Apps\Pulse"));

        let opts2 = parse_args(["--dir=E:/Tools/Pulse/"]);
        assert!(!opts2.uninstall);
        assert_eq!(opts2.install_dir.as_deref(), Some(r"E:\Tools\Pulse"));

        let opts3 = parse_args(["pulse-setup.exe"]);
        assert!(!opts3.uninstall);
        assert_eq!(opts3.install_dir, None);
    }

    #[test]
    fn normalize_install_dir_trims_and_preserves_drive_root() {
        assert_eq!(normalize_install_dir(""), DEFAULT_INSTALL_DIR);
        assert_eq!(normalize_install_dir("   "), DEFAULT_INSTALL_DIR);
        assert_eq!(
            normalize_install_dir(r#"  "C:/Program Files/Pulse/"  "#),
            r"C:\Program Files\Pulse"
        );
        assert_eq!(normalize_install_dir("D:"), r"D:\");
        assert_eq!(normalize_install_dir(r"D:\"), r"D:\");
    }

    #[test]
    fn build_uninstall_entry_populates_standard_fields() {
        let entry = build_uninstall_entry(r"C:\Program Files\Pulse\", 2_097_152);
        assert_eq!(entry.display_name, "Pulse");
        assert_eq!(entry.display_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(entry.publisher, "XingLingQAQ");
        assert_eq!(entry.install_location, r"C:\Program Files\Pulse");
        assert_eq!(entry.display_icon, r"C:\Program Files\Pulse\pulse.exe,0");
        assert_eq!(
            entry.uninstall_string,
            r#""C:\Program Files\Pulse\uninstall.exe" --uninstall"#
        );
        assert_eq!(entry.estimated_size_kb, 2048);
    }

    #[test]
    fn ifeo_debugger_matching_works() {
        assert!(is_pulse_ifeo_debugger(
            r#""C:\Program Files\Pulse\pulse.exe""#,
            r"C:\Program Files\Pulse"
        ));
        assert!(is_pulse_ifeo_debugger(
            r"D:\Custom\pulse.exe",
            r"C:\Program Files\Pulse"
        ));
        assert!(!is_pulse_ifeo_debugger(
            r"C:\Tools\procexp64.exe",
            r"C:\Program Files\Pulse"
        ));
    }
}
