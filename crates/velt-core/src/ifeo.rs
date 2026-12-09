//! Full-path ownership checks for the Task Manager debugger registration.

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

fn debugger_matches(debugger: &str, exe: &str) -> bool {
    let debugger = debugger.trim();
    let debugger = debugger
        .strip_prefix('"')
        .and_then(|path| path.strip_suffix('"'))
        .unwrap_or(debugger);
    std::path::Path::new(exe).is_absolute()
        && !debugger.contains(['"', '\0', '\r', '\n'])
        && debugger.to_lowercase() == exe.to_lowercase()
}

pub fn needs_ifeo_sync(debugger: &str, current_exe: &str) -> bool {
    if !debugger_matches(debugger, current_exe) {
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
    let exe = std::env::current_exe().map_err(io_error)?;
    if enable {
        // IFEO's Debugger is a command line; quote paths containing spaces.
        let data: Vec<_> = [b'"' as u16]
            .into_iter()
            .chain(exe.as_os_str().encode_wide())
            .chain([b'"' as u16, 0])
            .flat_map(u16::to_le_bytes)
            .collect();
        let key = RegistryKey::create(HKEY_LOCAL_MACHINE, TASKMGR_IFEO)?;
        if let Some((kind, data)) = key.value("Debugger")?
            && (kind != REG_SZ && kind != REG_EXPAND_SZ
                || !debugger_matches(&decode_string(&data), &exe.to_string_lossy()))
        {
            return Err(CoreError::Win32(
                windows::Win32::Foundation::ERROR_ALREADY_EXISTS.0,
            ));
        }
        return key.set_value("Debugger", REG_SZ, &data);
    }
    let Some(key) = RegistryKey::open(
        HKEY_LOCAL_MACHINE,
        TASKMGR_IFEO,
        KEY_QUERY_VALUE | KEY_SET_VALUE,
    )?
    else {
        return Ok(());
    };
    let Some((kind, data)) = key.value("Debugger")? else {
        return Ok(());
    };
    if (kind != REG_SZ && kind != REG_EXPAND_SZ)
        || !debugger_matches(&decode_string(&data), &exe.to_string_lossy())
    {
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
