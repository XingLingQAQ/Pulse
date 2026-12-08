use std::os::windows::ffi::OsStrExt;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ, RegDeleteValueW,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{PCWSTR, w};

use crate::CoreError;
use crate::registry::{self, RegistryKey, decode_string, io_error};

const TASKMGR_IFEO: PCWSTR = w!(
    "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Image File Execution Options\\taskmgr.exe"
);

pub fn is_elevated() -> bool {
    let mut token = HANDLE::default();
    // SAFETY: the current-process pseudo-handle is valid; token is writable handle storage.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.is_err() {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION::default();
    let mut length = 0;
    // SAFETY: token has query access; elevation and length match the requested information.
    let result = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut length,
        )
    };
    // SAFETY: this function owns token and closes it exactly once.
    let _ = unsafe { CloseHandle(token) };
    result.is_ok() && elevation.TokenIsElevated != 0
}

fn query_ifeo_debugger() -> Option<String> {
    let key = RegistryKey::open(HKEY_LOCAL_MACHINE, TASKMGR_IFEO, KEY_QUERY_VALUE)
        .ok()
        .flatten()?;
    let (reg_type, data) = key.value("Debugger").ok().flatten()?;
    if reg_type != REG_SZ && reg_type != REG_EXPAND_SZ {
        return None;
    }
    Some(decode_string(&data))
}

pub fn is_taskmgr_replaced() -> bool {
    let Some(debugger) = query_ifeo_debugger() else {
        return false;
    };
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    debugger_matches(&debugger, &exe.to_string_lossy())
}

pub fn is_velt_debugger_value(debugger: &str) -> bool {
    let trimmed = debugger.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|path| path.strip_suffix('"'))
        .unwrap_or(trimmed);
    std::path::Path::new(unquoted)
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("velt.exe") || n.eq_ignore_ascii_case("pulse.exe"))
}

pub fn is_taskmgr_replaced_by_any_velt() -> bool {
    query_ifeo_debugger().is_some_and(|debugger| is_velt_debugger_value(&debugger))
}

fn debugger_matches(debugger: &str, exe: &str) -> bool {
    let debugger = debugger.trim();
    let debugger = debugger
        .strip_prefix('"')
        .and_then(|path| path.strip_suffix('"'))
        .unwrap_or(debugger);
    debugger.to_lowercase() == exe.to_lowercase()
}

pub fn needs_ifeo_sync(debugger: &str, current_exe: &str) -> bool {
    if !is_velt_debugger_value(debugger) {
        return false;
    }
    let expected = format!("\"{current_exe}\"");
    debugger.trim() != expected
}

pub fn sync_taskmgr_replacement_if_needed() {
    if !is_elevated() {
        return;
    }
    let Some(debugger) = query_ifeo_debugger() else {
        return;
    };
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if needs_ifeo_sync(&debugger, &exe.to_string_lossy()) {
        let _ = set_taskmgr_replacement(true);
    }
}

pub fn set_taskmgr_replacement(enable: bool) -> Result<(), CoreError> {
    if enable {
        let exe = std::env::current_exe().map_err(io_error)?;
        // IFEO's Debugger is a command line; quote paths containing spaces.
        let data: Vec<_> = [b'"' as u16]
            .into_iter()
            .chain(exe.as_os_str().encode_wide())
            .chain([b'"' as u16, 0])
            .flat_map(u16::to_le_bytes)
            .collect();
        let key = RegistryKey::create(HKEY_LOCAL_MACHINE, TASKMGR_IFEO)?;
        return key.set_value("Debugger", REG_SZ, &data);
    }
    let Some(key) = RegistryKey::open(HKEY_LOCAL_MACHINE, TASKMGR_IFEO, KEY_SET_VALUE)? else {
        return Ok(());
    };
    // SAFETY: key has set-value access and the value name is static NUL-terminated UTF-16.
    let status = unsafe { RegDeleteValueW(key.0, w!("Debugger")) };
    if registry::is_missing(status) {
        Ok(())
    } else {
        status.ok().map_err(|_| registry::error(status))
    }
}

#[cfg(test)]
mod tests;
