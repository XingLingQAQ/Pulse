use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA};
use windows::Win32::System::RestartManager::{
    CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RM_REBOOT_REASON, RmCritical, RmEndSession, RmGetList,
    RmMainWindow, RmOtherWindow, RmRegisterResources, RmService, RmStartSession,
};
use windows::core::{PCWSTR, PWSTR};

use crate::{CoreError, ProcessSample, decode_utf16_nul};

#[derive(Debug, Clone)]
pub struct FileLockerInfo {
    pub pid: u32,
    pub process_name: String,
    pub service_name: String,
    pub app_type: &'static str,
}

struct RmSession(u32);
impl Drop for RmSession {
    fn drop(&mut self) {
        // SAFETY: self.0 is a valid Restart Manager session handle opened by RmStartSession.
        unsafe {
            let _ = RmEndSession(self.0);
        }
    }
}

fn app_type_label(app_type: windows::Win32::System::RestartManager::RM_APP_TYPE) -> &'static str {
    if app_type == RmMainWindow {
        "窗口应用"
    } else if app_type == RmOtherWindow {
        "后台窗口"
    } else if app_type == RmService {
        "Windows 服务"
    } else if app_type == RmCritical {
        "关键进程"
    } else {
        "其他"
    }
}

pub fn normalize_lock_path(raw: &str) -> String {
    raw.trim_matches(|c: char| c.is_whitespace() || c == '"' || c == '\'')
        .to_owned()
}

fn collect_dir_files(dir: &Path, max_files: usize, max_depth: usize) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut queue = VecDeque::new();
    queue.push_back((dir.to_path_buf(), 0usize));

    while let Some((cur, depth)) = queue.pop_front() {
        if files.len() >= max_files {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if depth < max_depth {
                    queue.push_back((path, depth + 1));
                }
            } else {
                files.push(path);
                if files.len() >= max_files {
                    break;
                }
            }
        }
    }
    files
}

fn rm_query_files(file_paths: &[String]) -> Result<Vec<FileLockerInfo>, CoreError> {
    if file_paths.is_empty() {
        return Ok(Vec::new());
    }

    let mut session_handle = 0u32;
    let mut session_key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
    // SAFETY: session_handle and session_key are writable buffers of required sizes.
    let status = unsafe {
        RmStartSession(
            &mut session_handle,
            Some(0),
            PWSTR(session_key.as_mut_ptr()),
        )
    };
    if status.0 != 0 {
        return Err(CoreError::Win32(status.0));
    }
    let _session = RmSession(session_handle);

    for chunk in file_paths.chunks(64) {
        let wide_paths: Vec<Vec<u16>> = chunk
            .iter()
            .map(|p| p.encode_utf16().chain(std::iter::once(0)).collect())
            .collect();
        let resources: Vec<PCWSTR> = wide_paths.iter().map(|w| PCWSTR(w.as_ptr())).collect();
        // SAFETY: resources holds valid NUL-terminated UTF-16 file paths.
        let reg_status =
            unsafe { RmRegisterResources(session_handle, Some(&resources), None, None) };
        if reg_status.0 != 0 {
            if reg_status == ERROR_ACCESS_DENIED {
                return Err(CoreError::AccessDenied);
            }
            return Err(CoreError::Win32(reg_status.0));
        }
    }

    let mut needed;
    let mut count;
    let mut reboot_reasons = RM_REBOOT_REASON::default();
    let mut infos: Vec<RM_PROCESS_INFO> = Vec::new();

    for _ in 0..4 {
        needed = 0;
        count = infos.len() as u32;
        let buf_ptr = if infos.is_empty() {
            None
        } else {
            Some(infos.as_mut_ptr())
        };
        // SAFETY: infos is writable for `count` RM_PROCESS_INFO entries.
        let status = unsafe {
            RmGetList(
                session_handle,
                &mut needed,
                &mut count,
                buf_ptr,
                &mut reboot_reasons.0 as *mut i32 as *mut u32,
            )
        };
        if status.0 == 0 {
            if needed == 0 && count == 0 {
                return Ok(Vec::new());
            }
            let result = infos
                .into_iter()
                .take(count as usize)
                .map(|info| FileLockerInfo {
                    pid: info.Process.dwProcessId,
                    process_name: decode_utf16_nul(&info.strAppName),
                    service_name: decode_utf16_nul(&info.strServiceShortName),
                    app_type: app_type_label(info.ApplicationType),
                })
                .collect();
            return Ok(result);
        }
        if status == ERROR_MORE_DATA {
            infos.resize(needed as usize, RM_PROCESS_INFO::default());
            continue;
        }
        if status == ERROR_ACCESS_DENIED {
            return Err(CoreError::AccessDenied);
        }
        return Err(CoreError::Win32(status.0));
    }

    Ok(Vec::new())
}

pub fn find_file_lockers(path: &str) -> Result<Vec<FileLockerInfo>, CoreError> {
    let normalized = normalize_lock_path(path);
    if normalized.is_empty() {
        return Err(CoreError::Win32(ERROR_INVALID_PARAMETER.0));
    }

    let target = Path::new(&normalized);
    if target.is_dir() {
        let dir_files = collect_dir_files(target, 256, 4);
        let file_strings: Vec<String> = dir_files
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        rm_query_files(&file_strings)
    } else {
        rm_query_files(&[normalized])
    }
}

pub fn format_lock_error(err: &CoreError) -> String {
    match err {
        CoreError::AccessDenied => {
            "权限不足，无法检测受保护路径，请以管理员身份运行后重试".to_owned()
        }
        CoreError::Win32(code) if *code == ERROR_ACCESS_DENIED.0 => {
            "权限不足，无法检测受保护路径，请以管理员身份运行后重试".to_owned()
        }
        CoreError::Win32(code) if *code == ERROR_INVALID_PARAMETER.0 => {
            "路径无效或为空，请输入有效的文件或目录路径".to_owned()
        }
        CoreError::NotFound => "目标路径不存在，请检查路径是否正确".to_owned(),
        other => format!("查占用失败: {other}"),
    }
}

pub fn find_file_lockers_with_processes(
    path: &str,
    processes: &[ProcessSample],
) -> Result<Vec<FileLockerInfo>, String> {
    let normalized = normalize_lock_path(path);
    if normalized.is_empty() {
        return Err("路径无效或为空，请输入有效的文件或目录路径".to_owned());
    }

    let target = Path::new(&normalized);
    let is_dir = target.is_dir();
    let rm_res = find_file_lockers(&normalized);

    let norm_lower = normalized.to_lowercase();
    let dir_prefix = if norm_lower.ends_with('\\') || norm_lower.ends_with('/') {
        norm_lower.clone()
    } else {
        format!("{norm_lower}\\")
    };

    let mut matched: Vec<FileLockerInfo> = Vec::new();
    let mut seen_pids = HashSet::new();

    match rm_res {
        Ok(lockers) => {
            for item in lockers {
                if seen_pids.insert(item.pid) {
                    matched.push(item);
                }
            }
        }
        Err(err) => {
            let is_access_denied = matches!(err, CoreError::AccessDenied | CoreError::Win32(5));
            if !is_access_denied {
                return Err(format_lock_error(&err));
            }
            // Fallback: match running processes whose executable resides at or inside the target.
            for proc_item in processes {
                if proc_item.exe_path.is_empty() {
                    continue;
                }
                let exe_lower = proc_item.exe_path.to_lowercase();
                let hits = if is_dir {
                    exe_lower.starts_with(&dir_prefix)
                } else {
                    exe_lower == norm_lower
                };
                if hits && seen_pids.insert(proc_item.pid) {
                    matched.push(FileLockerInfo {
                        pid: proc_item.pid,
                        process_name: proc_item.name.clone(),
                        service_name: String::new(),
                        app_type: "进程映像",
                    });
                }
            }
            if matched.is_empty() {
                return Err(format_lock_error(&err));
            }
            return Ok(matched);
        }
    }

    if is_dir {
        for proc_item in processes {
            if proc_item.exe_path.is_empty() {
                continue;
            }
            let exe_lower = proc_item.exe_path.to_lowercase();
            if exe_lower.starts_with(&dir_prefix) && seen_pids.insert(proc_item.pid) {
                matched.push(FileLockerInfo {
                    pid: proc_item.pid,
                    process_name: proc_item.name.clone(),
                    service_name: String::new(),
                    app_type: "进程映像",
                });
            }
        }
    }

    Ok(matched)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_path_returns_invalid_parameter() {
        assert!(matches!(
            find_file_lockers("   "),
            Err(CoreError::Win32(code)) if code == ERROR_INVALID_PARAMETER.0
        ));
    }

    #[test]
    fn normalize_lock_path_strips_quotes_and_whitespace() {
        assert_eq!(
            normalize_lock_path(r#"  "D:\Project\pulse\test.txt"  "#),
            r"D:\Project\pulse\test.txt"
        );
        assert_eq!(
            normalize_lock_path("  'C:\\Windows\\System32' "),
            r"C:\Windows\System32"
        );
    }

    #[test]
    fn format_lock_error_maps_access_denied_to_chinese_message() {
        let msg = format_lock_error(&CoreError::Win32(ERROR_ACCESS_DENIED.0));
        assert!(msg.contains("权限不足"));
        assert!(!msg.contains("Windows error 5"));
        let msg2 = format_lock_error(&CoreError::AccessDenied);
        assert!(msg2.contains("权限不足"));
    }

    #[test]
    fn find_file_lockers_handles_directory_without_access_denied() {
        let dir = std::env::temp_dir().join(format!("pulse_dir_lock_test_{}", std::process::id()));
        let sub = dir.join("nested");
        let _ = std::fs::create_dir_all(&sub);
        let file = sub.join("sample.tmp");
        if let Ok(_f) = std::fs::File::create(&file) {
            let res = find_file_lockers(&dir.to_string_lossy());
            assert!(res.is_ok());
            drop(_f);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_file_lockers_queries_open_temp_file_without_panic() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("pulse_lock_test_{}.tmp", std::process::id()));
        if let Ok(_file) = std::fs::File::create(&path) {
            let res = find_file_lockers(&path.to_string_lossy());
            assert!(res.is_ok());
            drop(_file);
            let _ = std::fs::remove_file(&path);
        }
    }
}
