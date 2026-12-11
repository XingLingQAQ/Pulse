//! Full-path ownership checks for the Task Manager debugger registration.

use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::{TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ, RegDeleteValueW,
};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::core::{PCWSTR, w};

use crate::CoreError;
use crate::process::{open_process_token, query_token_buffer};
use crate::registry::{self, RegistryKey, decode_string, io_error};

const TASKMGR_IFEO: PCWSTR = w!(
    "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Image File Execution Options\\taskmgr.exe"
);
const IFEO_TASKMGR_ARG: &str = "--ifeo-taskmgr";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IfeoRemoveOutcome {
    Removed,
    Missing,
    Foreign,
}

pub fn is_elevated() -> bool {
    // SAFETY: the current-process pseudo-handle is always valid.
    let Ok(token) = open_process_token(unsafe { GetCurrentProcess() }, TOKEN_QUERY) else {
        return false;
    };
    let Ok(data) = query_token_buffer(HANDLE(token.as_raw_handle()), TokenElevation) else {
        return false;
    };
    if std::mem::size_of_val(data.as_slice()) < size_of::<TOKEN_ELEVATION>() {
        return false;
    }
    // SAFETY: query_token_buffer returned an aligned buffer at least TOKEN_ELEVATION in size.
    let elevation = unsafe { &*data.as_ptr().cast::<TOKEN_ELEVATION>() };
    elevation.TokenIsElevated != 0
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

fn parse_ifeo_debugger_exe(debugger: &str) -> Option<&str> {
    let mut rest = debugger.trim();
    if rest.len() > IFEO_TASKMGR_ARG.len() {
        let split = rest.len() - IFEO_TASKMGR_ARG.len();
        if rest.is_char_boundary(split)
            && rest[split..].eq_ignore_ascii_case(IFEO_TASKMGR_ARG)
            && rest[..split].ends_with(char::is_whitespace)
        {
            rest = rest[..split].trim_end();
        }
    }
    let path = rest
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .unwrap_or(rest);
    if path.is_empty()
        || path.contains(['"', '\0', '\r', '\n'])
        || !std::path::Path::new(path).is_absolute()
    {
        return None;
    }
    Some(path)
}

fn is_velt_portable_filename(name: &str) -> bool {
    name.eq_ignore_ascii_case("velt.exe")
        || (name.len() > 10
            && name[..6].eq_ignore_ascii_case("velt-v")
            && name[name.len() - 4..].eq_ignore_ascii_case(".exe"))
}

fn same_dir_portable_sibling(debugger_exe: &str, current_exe: &str) -> bool {
    let dbg_path = std::path::Path::new(debugger_exe);
    let cur_path = std::path::Path::new(current_exe);
    let (Some(dbg_dir), Some(cur_dir)) = (dbg_path.parent(), cur_path.parent()) else {
        return false;
    };
    let (Some(dbg_name), Some(cur_name)) = (
        dbg_path.file_name().and_then(|n| n.to_str()),
        cur_path.file_name().and_then(|n| n.to_str()),
    ) else {
        return false;
    };
    dbg_dir
        .to_string_lossy()
        .eq_ignore_ascii_case(&cur_dir.to_string_lossy())
        && is_velt_portable_filename(dbg_name)
        && is_velt_portable_filename(cur_name)
}

fn debugger_matches(debugger: &str, exe: &str) -> bool {
    std::path::Path::new(exe).is_absolute()
        && parse_ifeo_debugger_exe(debugger).is_some_and(|path| path.eq_ignore_ascii_case(exe))
}

fn debugger_owned_or_portable_sibling(debugger: &str, current_exe: &str) -> bool {
    std::path::Path::new(current_exe).is_absolute()
        && parse_ifeo_debugger_exe(debugger).is_some_and(|path| {
            path.eq_ignore_ascii_case(current_exe) || same_dir_portable_sibling(path, current_exe)
        })
}

fn format_ifeo_debugger(exe: &str) -> String {
    format!("\"{exe}\" {IFEO_TASKMGR_ARG}")
}

pub fn needs_ifeo_sync(debugger: &str, current_exe: &str) -> bool {
    if !debugger_owned_or_portable_sibling(debugger, current_exe) {
        return false;
    }
    debugger.trim() != format_ifeo_debugger(current_exe)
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

fn classify_remove_existing(existing: Option<(u32, &str)>, current_exe: &str) -> IfeoRemoveOutcome {
    let Some((kind, value)) = existing else {
        return IfeoRemoveOutcome::Missing;
    };
    if (kind != REG_SZ.0 && kind != REG_EXPAND_SZ.0)
        || !debugger_owned_or_portable_sibling(value, current_exe)
    {
        IfeoRemoveOutcome::Foreign
    } else {
        IfeoRemoveOutcome::Removed
    }
}

pub fn remove_taskmgr_replacement() -> Result<IfeoRemoveOutcome, CoreError> {
    let exe = std::env::current_exe().map_err(io_error)?;
    let Some(key) = RegistryKey::open(
        HKEY_LOCAL_MACHINE,
        TASKMGR_IFEO,
        KEY_QUERY_VALUE | KEY_SET_VALUE,
    )?
    else {
        return Ok(IfeoRemoveOutcome::Missing);
    };
    let Some((kind, data)) = key.value("Debugger")? else {
        return Ok(IfeoRemoveOutcome::Missing);
    };
    let decoded = decode_string(&data);
    if classify_remove_existing(Some((kind.0, &decoded)), &exe.to_string_lossy())
        != IfeoRemoveOutcome::Removed
    {
        return Ok(IfeoRemoveOutcome::Foreign);
    }
    // SAFETY: key has set-value access and the value name is static NUL-terminated UTF-16.
    let status = unsafe { RegDeleteValueW(key.0, w!("Debugger")) };
    if registry::is_missing(status) {
        Ok(IfeoRemoveOutcome::Missing)
    } else {
        status
            .ok()
            .map(|()| IfeoRemoveOutcome::Removed)
            .map_err(|_| registry::error(status))
    }
}

pub fn set_taskmgr_replacement(enable: bool) -> Result<(), CoreError> {
    if !enable {
        let _ = remove_taskmgr_replacement()?;
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(io_error)?;
    let exe_str = exe.to_string_lossy();
    // IFEO's Debugger is a command line; quote paths containing spaces and pass --ifeo-taskmgr.
    let data: Vec<_> = [b'"' as u16]
        .into_iter()
        .chain(exe.as_os_str().encode_wide())
        .chain("\" --ifeo-taskmgr".encode_utf16())
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    let key = RegistryKey::create(HKEY_LOCAL_MACHINE, TASKMGR_IFEO)?;
    if let Some((kind, data)) = key.value("Debugger")?
        && (kind != REG_SZ && kind != REG_EXPAND_SZ
            || !debugger_owned_or_portable_sibling(&decode_string(&data), &exe_str))
    {
        return Err(CoreError::Win32(
            windows::Win32::Foundation::ERROR_ALREADY_EXISTS.0,
        ));
    }
    key.set_value("Debugger", REG_SZ, &data)
}

#[cfg(test)]
mod tests;
