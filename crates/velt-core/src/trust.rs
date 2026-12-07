use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, INVALID_HANDLE_VALUE, TRUST_E_NOSIGNATURE};
use windows::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO,
    WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    WinVerifyTrust,
};
use windows::core::PCWSTR;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureStatus {
    Verified,
    Unsigned,
    Invalid(String),
    Unknown,
}

#[derive(Debug, Clone)]
pub struct TrustReport {
    pub status: SignatureStatus,
    pub path_anomaly: Option<String>,
}

const CORE_SYSTEM_BINARIES: &[&str] = &[
    "svchost.exe",
    "lsass.exe",
    "csrss.exe",
    "smss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "dwm.exe",
];

pub(crate) fn check_system_path_anomaly(exe_path: &str, process_name: &str) -> Option<String> {
    if exe_path.is_empty() {
        return None;
    }
    let pname = process_name.to_lowercase();
    if !CORE_SYSTEM_BINARIES.contains(&pname.as_str()) {
        return None;
    }
    let lower = exe_path.to_lowercase();
    if lower.starts_with("c:\\windows\\system32\\") || lower.starts_with("c:\\windows\\syswow64\\")
    {
        None
    } else {
        Some("非常规目录运行的系统同名进程".to_owned())
    }
}

pub fn verify_process_trust(exe_path: &str, process_name: &str) -> TrustReport {
    let path_anomaly = check_system_path_anomaly(exe_path, process_name);
    if exe_path.is_empty() {
        return TrustReport {
            status: SignatureStatus::Unknown,
            path_anomaly,
        };
    }

    let wide: Vec<u16> = exe_path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        ..Default::default()
    };

    let mut action_guid = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 {
            pFile: &mut file_info,
        },
        dwStateAction: WTD_STATEACTION_VERIFY,
        ..Default::default()
    };

    // SAFETY: WinVerifyTrust validates the file signature without UI; state is closed below.
    let result = unsafe {
        WinVerifyTrust(
            HWND(INVALID_HANDLE_VALUE.0),
            &mut action_guid,
            (&mut data as *mut WINTRUST_DATA).cast::<c_void>(),
        )
    };

    data.dwStateAction = WTD_STATEACTION_CLOSE;
    // SAFETY: closing the verification state opened above.
    let _ = unsafe {
        WinVerifyTrust(
            HWND(INVALID_HANDLE_VALUE.0),
            &mut action_guid,
            (&mut data as *mut WINTRUST_DATA).cast::<c_void>(),
        )
    };

    let status = if result == 0 {
        SignatureStatus::Verified
    } else if result == TRUST_E_NOSIGNATURE.0 {
        SignatureStatus::Unsigned
    } else {
        SignatureStatus::Invalid(format!("0x{:08X}", result as u32))
    };

    TrustReport {
        status,
        path_anomaly,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_system_binary_outside_system32() {
        assert!(
            check_system_path_anomaly("C:\\Windows\\System32\\svchost.exe", "svchost.exe")
                .is_none()
        );
        assert!(check_system_path_anomaly("C:\\Temp\\svchost.exe", "svchost.exe").is_some());
        assert!(check_system_path_anomaly("C:\\Temp\\notepad.exe", "notepad.exe").is_none());
    }

    #[test]
    fn verifies_signed_windows_binary_and_handles_missing_path() {
        let missing = verify_process_trust("", "test.exe");
        assert_eq!(missing.status, SignatureStatus::Unknown);

        let sys_dll = "C:\\Windows\\System32\\kernel32.dll";
        if std::path::Path::new(sys_dll).exists() {
            let report = verify_process_trust(sys_dll, "kernel32.dll");
            assert_eq!(report.status, SignatureStatus::Verified);
        }
    }
}
