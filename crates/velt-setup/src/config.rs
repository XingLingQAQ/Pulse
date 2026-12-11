use std::path::{Path, PathBuf};

pub const APP_NAME: &str = "Velt";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APP_PUBLISHER: &str = "XingLingQAQ";
pub const DEFAULT_INSTALL_DIR: &str = r"C:\Program Files\Velt";
pub const UNINSTALL_REG_SUBKEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Velt";
pub const RUN_REG_SUBKEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
pub const TASKMGR_IFEO_SUBKEY: &str =
    r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliOptions {
    pub uninstall: bool,
    pub install_dir: Option<String>,
}

pub fn parse_args<I, S>(args: I) -> Result<CliOptions, &'static str>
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
        let s = arg.as_ref();
        if s.eq_ignore_ascii_case("--uninstall") || s.eq_ignore_ascii_case("/uninstall") {
            opts.uninstall = true;
        } else if let Some(val) = s
            .strip_prefix("--install-dir=")
            .or_else(|| s.strip_prefix("--dir="))
        {
            validate_install_dir(val)?;
            let norm = normalize_install_dir(val);
            if !norm.is_empty() {
                opts.install_dir = Some(norm);
            }
        } else if s.eq_ignore_ascii_case("--install-dir") || s.eq_ignore_ascii_case("--dir") {
            let next = iter.next().ok_or("请提供安装目录的完整路径")?;
            validate_install_dir(next.as_ref())?;
            let norm = normalize_install_dir(next.as_ref());
            if !norm.is_empty() {
                opts.install_dir = Some(norm);
            }
        }
    }
    Ok(opts)
}

pub fn validate_install_dir(raw: &str) -> Result<(), &'static str> {
    let path = Path::new(raw);
    if raw.contains(['"', '\0', '\r', '\n'])
        || !path.is_absolute()
        || path.file_name().is_none()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        || !matches!(path.components().next(), Some(std::path::Component::Prefix(p))
            if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::UNC(_, _)))
    {
        return Err("请选择有效的绝对目录，路径不能包含引号或换行");
    }
    Ok(())
}

pub fn normalize_install_dir(raw: &str) -> String {
    if raw.contains(['"', '\0', '\r', '\n']) {
        return raw.to_owned();
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return DEFAULT_INSTALL_DIR.to_string();
    }
    let replaced = trimmed.replace('/', "\\");
    // Preserve drive root like "C:\"
    if replaced.len() == 3 && replaced.as_bytes()[1] == b':' && replaced.ends_with('\\') {
        return replaced;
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
    let exe_path = Path::new(&dir).join("velt.exe");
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

pub fn format_ifeo_debugger_command(exe_path: &Path) -> String {
    format!("\"{}\" --ifeo-taskmgr", exe_path.display())
}

pub fn unquote_command_path(raw: &str) -> &str {
    let mut trimmed = raw.trim();
    const IFE_ARG: &str = "--ifeo-taskmgr";
    if trimmed.len() > IFE_ARG.len() {
        let split = trimmed.len() - IFE_ARG.len();
        if trimmed.is_char_boundary(split)
            && trimmed[split..].eq_ignore_ascii_case(IFE_ARG)
            && trimmed[..split].ends_with(char::is_whitespace)
        {
            trimmed = trimmed[..split].trim_end();
        }
    }
    trimmed
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(trimmed)
}

pub fn is_velt_ifeo_debugger(debugger: &str, install_dir: &str) -> bool {
    let clean = unquote_command_path(debugger);
    let expected = PathBuf::from(normalize_install_dir(install_dir)).join("velt.exe");
    validate_install_dir(install_dir).is_ok()
        && clean.eq_ignore_ascii_case(&expected.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_handles_uninstall_and_dir() {
        let opts = parse_args([
            "velt-setup.exe",
            "--uninstall",
            "--install-dir",
            r"D:\Apps\Velt\",
        ])
        .unwrap();
        assert!(opts.uninstall);
        assert_eq!(opts.install_dir.as_deref(), Some(r"D:\Apps\Velt"));

        let opts2 = parse_args(["--dir=E:/Tools/Velt/"]).unwrap();
        assert!(!opts2.uninstall);
        assert_eq!(opts2.install_dir.as_deref(), Some(r"E:\Tools\Velt"));

        let opts3 = parse_args(["velt-setup.exe"]).unwrap();
        assert!(!opts3.uninstall);
        assert_eq!(opts3.install_dir, None);
    }

    #[test]
    fn normalize_install_dir_trims_and_preserves_drive_root() {
        assert_eq!(normalize_install_dir(""), DEFAULT_INSTALL_DIR);
        assert_eq!(normalize_install_dir("   "), DEFAULT_INSTALL_DIR);
        assert_eq!(
            normalize_install_dir("  C:/Program Files/Velt/  "),
            r"C:\Program Files\Velt"
        );
        assert!(validate_install_dir("D:").is_err());
        assert_eq!(normalize_install_dir(r"D:\"), r"D:\");
    }

    #[test]
    fn build_uninstall_entry_populates_standard_fields() {
        let entry = build_uninstall_entry(r"C:\Program Files\Velt\", 2_097_152);
        assert_eq!(entry.display_name, "Velt");
        assert_eq!(entry.display_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(entry.publisher, "XingLingQAQ");
        assert_eq!(entry.install_location, r"C:\Program Files\Velt");
        assert_eq!(entry.display_icon, r"C:\Program Files\Velt\velt.exe,0");
        assert_eq!(
            entry.uninstall_string,
            r#""C:\Program Files\Velt\uninstall.exe" --uninstall"#
        );
        assert_eq!(entry.estimated_size_kb, 2048);
    }

    #[test]
    fn rejects_unsafe_or_relative_install_paths() {
        for dir in [
            "relative",
            "D:relative",
            r"\rooted",
            r"C:\",
            r"C:\Apps\..\Windows",
            "C:\\Apps\\bad\"name",
            "C:\\Apps\\nul\0x",
            "C:\\Apps\\line\r\nx",
        ] {
            assert!(validate_install_dir(dir).is_err(), "{dir:?}");
            assert!(parse_args(["--dir", dir]).is_err());
        }
        assert!(parse_args(["--dir"]).is_err());
        assert!(validate_install_dir(r"C:\Program Files\Velt").is_ok());
        assert!(validate_install_dir(r"\\server\share\Velt").is_ok());
    }

    #[test]
    fn ifeo_debugger_matching_works() {
        assert!(is_velt_ifeo_debugger(
            r#""C:\Program Files\Velt\velt.exe""#,
            r"C:\Program Files\Velt"
        ));
        assert!(is_velt_ifeo_debugger(
            r#""C:\Program Files\Velt\velt.exe" --ifeo-taskmgr"#,
            r"C:\Program Files\Velt"
        ));
        assert_eq!(
            format_ifeo_debugger_command(Path::new(r"C:\Program Files\Velt\velt.exe")),
            r#""C:\Program Files\Velt\velt.exe" --ifeo-taskmgr"#
        );
        assert!(!is_velt_ifeo_debugger(
            r"D:\Custom\velt.exe",
            r"C:\Program Files\Velt"
        ));
        assert!(!is_velt_ifeo_debugger(
            r"C:\Tools\procexp64.exe",
            r"C:\Program Files\Velt"
        ));
    }
}
