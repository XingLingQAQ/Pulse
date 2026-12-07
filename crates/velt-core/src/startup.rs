use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{ERROR_INVALID_DATA, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, REG_BINARY, REG_EXPAND_SZ,
    REG_SZ, REG_VALUE_TYPE, RegEnumValueW,
};
use windows::core::{PCWSTR, PWSTR, w};

use crate::CoreError;
use crate::registry::{self, RegistryKey, decode_string, io_error};

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const APPROVED_RUN: PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");
const APPROVED_FOLDER: PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\StartupFolder");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupSource {
    RegistryCurrentUser,
    RegistryLocalMachine,
    StartupFolder,
}

#[derive(Debug, Clone)]
pub struct StartupItem {
    pub id: String,
    pub name: String,
    pub command: String,
    pub source: StartupSource,
    pub enabled: bool,
}

pub fn list_startup_items() -> Result<Vec<StartupItem>, CoreError> {
    let mut items = Vec::new();
    for (root, source) in [
        (HKEY_CURRENT_USER, StartupSource::RegistryCurrentUser),
        (HKEY_LOCAL_MACHINE, StartupSource::RegistryLocalMachine),
    ] {
        if let Some(run) = RegistryKey::open(root, RUN, KEY_QUERY_VALUE)? {
            let approved = RegistryKey::open(root, APPROVED_RUN, KEY_QUERY_VALUE)?;
            collect_registry_items(&run, approved.as_ref(), source, &mut items)?;
        }
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let folder =
            PathBuf::from(appdata).join("Microsoft\\Windows\\Start Menu\\Programs\\Startup");
        let approved = RegistryKey::open(HKEY_CURRENT_USER, APPROVED_FOLDER, KEY_QUERY_VALUE)?;
        collect_folder_items(&folder, approved.as_ref(), &mut items)?;
    }
    sort_items(&mut items);
    Ok(items)
}

fn collect_registry_items(
    run: &RegistryKey,
    approved: Option<&RegistryKey>,
    source: StartupSource,
    items: &mut Vec<StartupItem>,
) -> Result<(), CoreError> {
    let mut index = 0;
    let mut name = vec![0u16; 256];
    loop {
        let mut length =
            u32::try_from(name.len()).map_err(|_| CoreError::Win32(ERROR_INVALID_DATA.0))?;
        // SAFETY: name has length writable UTF-16 units; only the value name is requested.
        let status = unsafe {
            RegEnumValueW(
                run.0,
                index,
                Some(PWSTR(name.as_mut_ptr())),
                &mut length,
                None,
                None,
                None,
                None,
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            return Ok(());
        }
        if status == ERROR_MORE_DATA {
            name.resize(name.len() * 2, 0);
            continue;
        }
        status.ok().map_err(|_| registry::error(status))?;
        let units = name
            .get(..length as usize)
            .ok_or(CoreError::Win32(ERROR_INVALID_DATA.0))?;
        let name = String::from_utf16_lossy(units);
        if let Some((kind, data)) = run.value(&name)?
            && (kind == REG_SZ || kind == REG_EXPAND_SZ)
        {
            let hive = match source {
                StartupSource::RegistryLocalMachine => "HKLM",
                _ => "HKCU",
            };
            items.push(StartupItem {
                id: format!("{hive}\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\\{name}"),
                command: decode_string(&data)?,
                enabled: read_enabled(approved, &name)?,
                name,
                source,
            });
        }
        index += 1;
    }
}

fn collect_folder_items(
    folder: &Path,
    approved: Option<&RegistryKey>,
    items: &mut Vec<StartupItem>,
) -> Result<(), CoreError> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error(error)),
    };
    for entry in entries {
        let entry = entry.map_err(io_error)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.eq_ignore_ascii_case("desktop.ini")
            || !entry.file_type().map_err(io_error)?.is_file()
        {
            continue;
        }
        let path = entry.path().to_string_lossy().into_owned();
        items.push(StartupItem {
            id: path.clone(),
            command: path,
            enabled: read_enabled(approved, &name)?,
            name,
            source: StartupSource::StartupFolder,
        });
    }
    Ok(())
}

fn read_enabled(approved: Option<&RegistryKey>, name: &str) -> Result<bool, CoreError> {
    let Some(approved) = approved else {
        return Ok(true);
    };
    Ok(approved
        .value(name)?
        .is_none_or(|(kind, data)| approval_enabled(kind, &data)))
}

fn approval_enabled(kind: REG_VALUE_TYPE, data: &[u8]) -> bool {
    kind != REG_BINARY || data.first().is_none_or(|byte| byte & 1 == 0)
}

fn sort_items(items: &mut [StartupItem]) {
    items.sort_by_cached_key(|item| (item.name.to_lowercase(), item.id.clone()));
}

fn approval_location(source: StartupSource) -> (HKEY, PCWSTR) {
    match source {
        StartupSource::RegistryCurrentUser => (HKEY_CURRENT_USER, APPROVED_RUN),
        StartupSource::RegistryLocalMachine => (HKEY_LOCAL_MACHINE, APPROVED_RUN),
        StartupSource::StartupFolder => (HKEY_CURRENT_USER, APPROVED_FOLDER),
    }
}

pub fn set_startup_enabled(item: &StartupItem, enabled: bool) -> Result<(), CoreError> {
    let (root, path) = approval_location(item.source);
    write_approval(root, path, &item.name, enabled)
}

fn write_approval(root: HKEY, path: PCWSTR, name: &str, enabled: bool) -> Result<(), CoreError> {
    let key = RegistryKey::create(root, path)?;
    let mut data = [0u8; 12];
    data[0] = if enabled { 0x02 } else { 0x03 };
    key.set_value(name, REG_BINARY, &data)
}

#[cfg(test)]
mod tests;
