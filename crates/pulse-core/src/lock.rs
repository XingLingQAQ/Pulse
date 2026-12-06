use windows::Win32::Foundation::{ERROR_INVALID_PARAMETER, ERROR_MORE_DATA};
use windows::Win32::System::RestartManager::{
    CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RM_REBOOT_REASON, RmCritical, RmEndSession, RmGetList,
    RmMainWindow, RmOtherWindow, RmRegisterResources, RmService, RmStartSession,
};
use windows::core::{PCWSTR, PWSTR};

use crate::{CoreError, decode_utf16_nul};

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

pub fn find_file_lockers(path: &str) -> Result<Vec<FileLockerInfo>, CoreError> {
    let trimmed = path.trim().trim_matches('"');
    if trimmed.is_empty() {
        return Err(CoreError::Win32(ERROR_INVALID_PARAMETER.0));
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

    let wide_path: Vec<u16> = trimmed.encode_utf16().chain(std::iter::once(0)).collect();
    let resources = [PCWSTR(wide_path.as_ptr())];
    // SAFETY: resources holds a valid NUL-terminated UTF-16 file path.
    let reg_status = unsafe { RmRegisterResources(session_handle, Some(&resources), None, None) };
    if reg_status.0 != 0 {
        return Err(CoreError::Win32(reg_status.0));
    }

    let mut needed = 0u32;
    let mut count = 0u32;
    let mut reboot_reasons = RM_REBOOT_REASON::default();
    // SAFETY: querying required RM_PROCESS_INFO array length.
    let first = unsafe {
        RmGetList(
            session_handle,
            &mut needed,
            &mut count,
            None,
            &mut reboot_reasons.0 as *mut i32 as *mut u32,
        )
    };
    if first.0 == 0 && needed == 0 {
        return Ok(Vec::new());
    }
    if first.0 != 0 && first != ERROR_MORE_DATA {
        return Err(CoreError::Win32(first.0));
    }

    let mut infos = vec![RM_PROCESS_INFO::default(); needed as usize];
    count = infos.len() as u32;
    // SAFETY: infos is writable for `count` RM_PROCESS_INFO entries.
    let second = unsafe {
        RmGetList(
            session_handle,
            &mut needed,
            &mut count,
            Some(infos.as_mut_ptr()),
            &mut reboot_reasons.0 as *mut i32 as *mut u32,
        )
    };
    if second.0 != 0 {
        return Err(CoreError::Win32(second.0));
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
    Ok(result)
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
