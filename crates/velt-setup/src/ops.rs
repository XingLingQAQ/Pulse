use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, FILETIME, HANDLE, HWND, LPARAM,
    MAX_PATH, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize, IPersistFile,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD,
    REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW,
    RegDeleteKeyW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess,
    WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    FOLDERID_CommonPrograms, FOLDERID_Desktop, FOLDERID_Programs, FOLDERID_PublicDesktop,
    FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellLinkW,
    KF_FLAG_DEFAULT, SHGetKnownFolderPath, SIGDN_FILESYSPATH, ShellExecuteW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, PostMessageW, SW_SHOWNORMAL, WM_CLOSE,
};
use windows_core::{BOOL, GUID, Interface, PCWSTR, PWSTR, w};

use crate::config::{
    APP_NAME, DEFAULT_INSTALL_DIR, RUN_REG_SUBKEY, TASKMGR_IFEO_SUBKEY, UNINSTALL_REG_SUBKEY,
    UninstallEntry, build_uninstall_entry, format_ifeo_debugger_command, format_quoted_command,
    is_velt_ifeo_debugger, normalize_install_dir, validate_install_dir,
};
use crate::payload;

#[path = "../../velt-core/src/file_ops.rs"]
mod file_ops;

#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub install_dir: String,
    pub desktop_shortcut: bool,
    pub start_menu_shortcut: bool,
    pub autostart: bool,
    pub replace_taskmgr: bool,
}

#[derive(Debug, Clone)]
pub struct UninstallOptions {
    pub install_dir: String,
    pub delete_user_data: bool,
}

pub fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn reg_sz_bytes(s: &str) -> Vec<u8> {
    to_wide(s).into_iter().flat_map(u16::to_le_bytes).collect()
}

fn decode_reg_sz(buf: &[u8]) -> Option<String> {
    if buf.len() < 2 || !buf.len().is_multiple_of(2) {
        return None;
    }
    let words: Vec<u16> = buf
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let end = words.iter().position(|&w| w == 0).unwrap_or(words.len());
    String::from_utf16(&words[..end]).ok()
}

struct RegHandle(HKEY);

impl Drop for RegHandle {
    fn drop(&mut self) {
        // SAFETY: self.0 is an open registry key handle owned by this wrapper.
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn open_reg_key(root: HKEY, subkey: &str, access: u32) -> Result<Option<RegHandle>, String> {
    let wide = to_wide(subkey);
    let mut hkey = HKEY::default();
    // SAFETY: wide is NUL-terminated UTF-16; hkey receives the opened handle.
    let status = unsafe {
        RegOpenKeyExW(
            root,
            PCWSTR(wide.as_ptr()),
            Some(0),
            windows::Win32::System::Registry::REG_SAM_FLAGS(access),
            &mut hkey,
        )
    };
    if status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
        return Ok(None);
    }
    status.ok().map_err(|e| e.to_string())?;
    Ok(Some(RegHandle(hkey)))
}

fn create_reg_key(root: HKEY, subkey: &str) -> Result<RegHandle, String> {
    let wide = to_wide(subkey);
    let mut hkey = HKEY::default();
    // SAFETY: wide is NUL-terminated UTF-16; hkey receives the created/opened handle.
    let status = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(wide.as_ptr()),
            Some(0),
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE | KEY_QUERY_VALUE,
            None,
            &mut hkey,
            None,
        )
    };
    status
        .ok()
        .map(|_| RegHandle(hkey))
        .map_err(|e| format!("无法打开注册表项 {subkey}: {e}"))
}

fn query_reg_sz(root: HKEY, subkey: &str, name: &str) -> Option<String> {
    let key = open_reg_key(root, subkey, KEY_QUERY_VALUE.0).ok()??;
    query_reg_sz_from_key(&key, name).ok().flatten()
}

fn query_reg_sz_from_key(key: &RegHandle, name: &str) -> Result<Option<String>, String> {
    let wname = to_wide(name);
    let mut reg_type = REG_VALUE_TYPE::default();
    let mut size = 0u32;
    // SAFETY: The live key and terminated name query the value's required byte count.
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            PCWSTR(wname.as_ptr()),
            None,
            Some(&mut reg_type),
            None,
            Some(&mut size),
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    status.ok().map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; size as usize];
    // SAFETY: buf is writable for the queried size; concurrent growth returns an error.
    unsafe {
        RegQueryValueExW(
            key.0,
            PCWSTR(wname.as_ptr()),
            None,
            Some(&mut reg_type),
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        )
    }
    .ok()
    .map_err(|e| e.to_string())?;
    let bytes = buf.get(..size as usize).ok_or("读取启动设置失败，请重试")?;
    decode_owned_reg_string(reg_type, bytes).map(Some)
}

fn decode_owned_reg_string(kind: REG_VALUE_TYPE, bytes: &[u8]) -> Result<String, String> {
    if kind != REG_SZ && kind != REG_EXPAND_SZ {
        return Err("已有设置无法识别，未作更改".into());
    }
    decode_reg_sz(bytes).ok_or_else(|| "已有设置无法识别，未作更改".into())
}

fn set_reg_sz(key: &RegHandle, name: &str, value: &str) -> Result<(), String> {
    let wname = to_wide(name);
    let bytes = reg_sz_bytes(value);
    // SAFETY: wname is NUL-terminated UTF-16 and bytes is valid REG_SZ payload.
    let status =
        unsafe { RegSetValueExW(key.0, PCWSTR(wname.as_ptr()), Some(0), REG_SZ, Some(&bytes)) };
    status
        .ok()
        .map_err(|e| format!("写入注册表值 {name} 失败: {e}"))
}

fn set_reg_dword(key: &RegHandle, name: &str, value: u32) -> Result<(), String> {
    let wname = to_wide(name);
    let bytes = value.to_le_bytes();
    // SAFETY: wname is NUL-terminated UTF-16 and bytes is a 4-byte REG_DWORD.
    let status = unsafe {
        RegSetValueExW(
            key.0,
            PCWSTR(wname.as_ptr()),
            Some(0),
            REG_DWORD,
            Some(&bytes),
        )
    };
    status
        .ok()
        .map_err(|e| format!("写入注册表值 {name} 失败: {e}"))
}

fn delete_reg_key(root: HKEY, subkey: &str) -> Result<(), String> {
    let wsub = to_wide(subkey);
    // SAFETY: wsub is NUL-terminated UTF-16.
    let status = unsafe { RegDeleteKeyW(root, PCWSTR(wsub.as_ptr())) };
    if status.is_ok() || status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
        Ok(())
    } else {
        status
            .ok()
            .map_err(|e| format!("删除注册表项 {subkey} 失败: {e}"))
    }
}

pub fn detect_installed_dir() -> Option<String> {
    if let Some(loc) = query_reg_sz(HKEY_LOCAL_MACHINE, UNINSTALL_REG_SUBKEY, "InstallLocation") {
        let norm = normalize_install_dir(&loc);
        if Path::new(&norm).join("velt.exe").is_file() {
            return Some(norm);
        }
    }
    let default_exe = Path::new(DEFAULT_INSTALL_DIR).join("velt.exe");
    if default_exe.is_file() {
        return Some(DEFAULT_INSTALL_DIR.to_string());
    }
    None
}

pub fn is_installed_at(install_dir: &str) -> bool {
    let dir = normalize_install_dir(install_dir);
    Path::new(&dir).join("velt.exe").is_file()
}

/// Runs a modal message loop; the caller must release all window-state borrows first.
pub fn pick_folder_dialog(hwnd: HWND) -> Option<String> {
    // SAFETY: Standard STA COM FileOpenDialog with FOS_PICKFOLDERS; paired CoUninitialize on exit.
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let need_uninit = hr.is_ok();
        let result = (|| -> Option<String> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let opts = dialog.GetOptions().ok()?;
            dialog
                .SetOptions(opts | FOS_PICKFOLDERS | FOS_PATHMUSTEXIST)
                .ok()?;
            dialog.SetTitle(w!("选择 Velt 安装目录")).ok()?;
            if dialog.Show(Some(hwnd)).is_err() {
                return None;
            }
            let item = dialog.GetResult().ok()?;
            let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let path = pwstr.to_string().ok();
            CoTaskMemFree(Some(pwstr.0.cast()));
            path
        })();
        if need_uninit {
            CoUninitialize();
        }
        result
    }
}

fn known_folder_path(folder_id: &GUID) -> Option<PathBuf> {
    // SAFETY: SHGetKnownFolderPath allocates a PWSTR freed via CoTaskMemFree.
    unsafe {
        let pwstr = SHGetKnownFolderPath(folder_id, KF_FLAG_DEFAULT, None).ok()?;
        let path = pwstr.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(pwstr.0.cast()));
        path
    }
}

fn create_shortcut(lnk_path: &Path, target_exe: &Path, description: &str) -> Result<(), String> {
    if let Some(parent) = lnk_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建快捷方式目录失败: {e}"))?;
    }
    // SAFETY: STA COM IShellLinkW + IPersistFile usage on valid NUL-terminated UTF-16 strings.
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let need_uninit = hr.is_ok();
        let res = (|| -> Result<(), String> {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("创建 ShellLink COM 对象失败: {e}"))?;
            let wtarget = to_wide(&target_exe.to_string_lossy());
            let wdir = to_wide(
                &target_exe
                    .parent()
                    .unwrap_or_else(|| Path::new(""))
                    .to_string_lossy(),
            );
            let wdesc = to_wide(description);
            link.SetPath(PCWSTR(wtarget.as_ptr()))
                .map_err(|e| format!("设置快捷方式路径失败: {e}"))?;
            link.SetWorkingDirectory(PCWSTR(wdir.as_ptr()))
                .map_err(|e| format!("设置快捷方式工作目录失败: {e}"))?;
            link.SetDescription(PCWSTR(wdesc.as_ptr()))
                .map_err(|e| format!("设置快捷方式描述失败: {e}"))?;
            link.SetIconLocation(PCWSTR(wtarget.as_ptr()), 0)
                .map_err(|e| format!("设置快捷方式图标失败: {e}"))?;
            let persist: IPersistFile = link
                .cast()
                .map_err(|e| format!("获取 IPersistFile 接口失败: {e}"))?;
            let wlnk = to_wide(&lnk_path.to_string_lossy());
            persist
                .Save(PCWSTR(wlnk.as_ptr()), true)
                .map_err(|e| format!("保存快捷方式 {} 失败: {e}", lnk_path.display()))?;
            Ok(())
        })();
        if need_uninit {
            CoUninitialize();
        }
        res
    }
}

unsafe extern "system" fn enum_close_pid_windows(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let target_pid = lparam.0 as u32;
    let mut pid = 0u32;
    // SAFETY: hwnd is enumerated by EnumWindows; pid receives the owner PID.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == target_pid {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    BOOL(1)
}

fn process_created(handle: HANDLE) -> Option<i64> {
    let mut created = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: handle has query rights; all time outputs are writable.
    unsafe { GetProcessTimes(handle, &mut created, &mut exit, &mut kernel, &mut user) }.ok()?;
    Some(((created.dwHighDateTime as i64) << 32) | created.dwLowDateTime as i64)
}

fn find_velt_pids_in_dir(install_dir: &str) -> Vec<(u32, i64)> {
    let target_exe = PathBuf::from(normalize_install_dir(install_dir)).join("velt.exe");
    let target_lower = target_exe.to_string_lossy().to_ascii_lowercase();
    let current_pid = std::process::id();
    let mut pids = Vec::new();

    // SAFETY: Toolhelp process snapshot enumerated cleanly and closed before return.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return pids;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                if entry.th32ProcessID != 0
                    && entry.th32ProcessID != current_pid
                    && let Ok(proc_handle) = OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION,
                        false,
                        entry.th32ProcessID,
                    )
                {
                    let mut buf = [0u16; MAX_PATH as usize * 2];
                    let mut len = buf.len() as u32;
                    if QueryFullProcessImageNameW(
                        proc_handle,
                        PROCESS_NAME_FORMAT(0),
                        PWSTR(buf.as_mut_ptr()),
                        &mut len,
                    )
                    .is_ok()
                    {
                        let path = String::from_utf16_lossy(&buf[..len as usize]);
                        if path.to_ascii_lowercase() == target_lower
                            && let Some(created) = process_created(proc_handle)
                        {
                            pids.push((entry.th32ProcessID, created));
                        }
                    }
                    let _ = CloseHandle(proc_handle);
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    pids
}

pub fn terminate_velt_in_dir(install_dir: &str) {
    let pids = find_velt_pids_in_dir(install_dir);
    if pids.is_empty() {
        return;
    }
    for (pid, created) in pids {
        // SAFETY: OpenProcess validates the PID and requested rights.
        let Ok(handle) = (unsafe {
            OpenProcess(
                PROCESS_TERMINATE | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                false,
                pid,
            )
        }) else {
            continue;
        };
        // SAFETY: OpenProcess transferred a unique live handle to this guard.
        let _guard = unsafe {
            <std::os::windows::io::OwnedHandle as std::os::windows::io::FromRawHandle>::from_raw_handle(handle.0)
        };
        if process_created(handle) != Some(created) {
            continue;
        }
        // SAFETY: the retained process handle pins the checked identity through close/wait/termination.
        unsafe {
            if WaitForSingleObject(handle, 0) != WAIT_TIMEOUT {
                continue;
            }
            let _ = EnumWindows(Some(enum_close_pid_windows), LPARAM(pid as isize));
            if WaitForSingleObject(handle, 1000) == WAIT_TIMEOUT {
                let _ = TerminateProcess(handle, 0);
                let _ = WaitForSingleObject(handle, 1000);
            }
        }
    }
}

fn write_uninstall_registry(entry: &UninstallEntry) -> Result<(), String> {
    let key = create_reg_key(HKEY_LOCAL_MACHINE, UNINSTALL_REG_SUBKEY)?;
    set_reg_sz(&key, "DisplayName", &entry.display_name)?;
    set_reg_sz(&key, "DisplayVersion", &entry.display_version)?;
    set_reg_sz(&key, "Publisher", &entry.publisher)?;
    set_reg_sz(&key, "DisplayIcon", &entry.display_icon)?;
    set_reg_sz(&key, "InstallLocation", &entry.install_location)?;
    set_reg_sz(&key, "UninstallString", &entry.uninstall_string)?;
    set_reg_dword(&key, "EstimatedSize", entry.estimated_size_kb)?;
    set_reg_dword(&key, "NoModify", 1)?;
    set_reg_dword(&key, "NoRepair", 1)?;
    Ok(())
}

fn startup_value_matches(value: &str, exe_path: &Path) -> bool {
    let quoted = format_quoted_command(exe_path);
    [
        quoted.as_str(),
        &format!("{quoted} --minimized"),
        &format!("{quoted} --no-elevate"),
        &format!("{quoted} --no-elevate --minimized"),
    ]
    .iter()
    .any(|expected| value.trim().eq_ignore_ascii_case(expected))
        || value
            .trim()
            .eq_ignore_ascii_case(&exe_path.to_string_lossy())
}

fn remove_owned_autostart(exe_path: &Path, name: &str) -> Result<(), String> {
    let Some(key) = open_reg_key(
        HKEY_CURRENT_USER,
        RUN_REG_SUBKEY,
        (KEY_QUERY_VALUE | KEY_SET_VALUE).0,
    )?
    else {
        return Ok(());
    };
    if query_reg_sz_from_key(&key, name)?
        .is_some_and(|value| startup_value_matches(&value, exe_path))
    {
        let name = to_wide(name);
        // SAFETY: The queried key has set-value access; the name buffer is terminated and live.
        unsafe { RegDeleteValueW(key.0, PCWSTR(name.as_ptr())) }
            .ok()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn set_autostart(enable: bool, exe_path: &Path) -> Result<(), String> {
    use crate::autostart_task::TaskStatus;
    let status = crate::autostart_task::repair_security(exe_path).map_err(|e| e.to_string())?;
    if enable
        && matches!(
            status,
            TaskStatus::Foreign | TaskStatus::InvalidConfiguration
        )
    {
        return Err("高权限自启存在冲突，请在原安装位置修复或关闭后重试".into());
    }
    if enable && status != TaskStatus::Enabled {
        let key = create_reg_key(HKEY_CURRENT_USER, RUN_REG_SUBKEY)?;
        if query_reg_sz_from_key(&key, APP_NAME)?
            .is_some_and(|value| !startup_value_matches(&value, exe_path))
        {
            return Err("另一位置的 Velt 正在使用自启动设置，请先在那里关闭".into());
        }
        let cmd = format!(
            "{} --no-elevate --minimized",
            format_quoted_command(exe_path)
        );
        set_reg_sz(&key, APP_NAME, &cmd)?;
    } else {
        remove_owned_autostart(exe_path, APP_NAME)?;
    }
    remove_owned_autostart(exe_path, "Pulse")
}

fn should_sync_ifeo_on_install(
    replace_taskmgr: bool,
    existing_debugger: Option<&str>,
    install_dir: &str,
) -> bool {
    if replace_taskmgr {
        return true;
    }
    existing_debugger.is_some_and(|dbg| is_velt_ifeo_debugger(dbg, install_dir))
}

fn should_recover_ifeo_on_install_failure(
    existing_debugger: Option<&str>,
    install_dir: &str,
    target_exe_exists: bool,
) -> bool {
    !target_exe_exists
        && existing_debugger.is_some_and(|dbg| is_velt_ifeo_debugger(dbg, install_dir))
}

fn should_cleanup_ifeo_on_uninstall(existing_debugger: Option<&str>, install_dir: &str) -> bool {
    existing_debugger.is_some_and(|dbg| is_velt_ifeo_debugger(dbg, install_dir))
}

fn set_ifeo(enable: bool, exe_path: &Path) -> Result<(), String> {
    if enable {
        let key = create_reg_key(HKEY_LOCAL_MACHINE, TASKMGR_IFEO_SUBKEY)?;
        let Some(dir) = exe_path.parent() else {
            return Err("缺少安装目录".into());
        };
        if query_reg_sz_from_key(&key, "Debugger")?
            .is_some_and(|value| !is_velt_ifeo_debugger(&value, &dir.to_string_lossy()))
        {
            return Err("任务管理器已由其他程序接管，请先关闭原设置".into());
        }
        set_reg_sz(&key, "Debugger", &format_ifeo_debugger_command(exe_path))
    } else {
        let Some(key) = open_reg_key(
            HKEY_LOCAL_MACHINE,
            TASKMGR_IFEO_SUBKEY,
            (KEY_QUERY_VALUE | KEY_SET_VALUE).0,
        )?
        else {
            return Ok(());
        };
        let Some(dir) = exe_path.parent() else {
            return Err("缺少安装目录".into());
        };
        if !query_reg_sz_from_key(&key, "Debugger")?
            .is_some_and(|value| is_velt_ifeo_debugger(&value, &dir.to_string_lossy()))
        {
            return Ok(());
        }
        // SAFETY: The same queried key has set-value access; the static value name is terminated.
        unsafe { RegDeleteValueW(key.0, w!("Debugger")) }
            .ok()
            .map_err(|e| e.to_string())
    }
}

fn remove_shortcuts() {
    let candidates = [
        known_folder_path(&FOLDERID_Desktop),
        known_folder_path(&FOLDERID_PublicDesktop),
        known_folder_path(&FOLDERID_Programs),
        known_folder_path(&FOLDERID_CommonPrograms),
    ];
    for dir in candidates.into_iter().flatten() {
        for name in ["Velt.lnk", "Pulse.lnk"] {
            let lnk = dir.join(name);
            if lnk.is_file() {
                let _ = fs::remove_file(lnk);
            }
        }
    }
}

pub fn run_install<F>(opts: &InstallOptions, mut on_progress: F) -> Result<(), String>
where
    F: FnMut(f32, &str),
{
    validate_install_dir(&opts.install_dir)?;
    let raw_bytes = payload::decompress_velt_exe()?;

    let install_dir = normalize_install_dir(&opts.install_dir);
    let dir_path = Path::new(&install_dir);
    let velt_exe = dir_path.join("velt.exe");
    let uninstall_exe = dir_path.join("uninstall.exe");
    let existing_debugger = query_reg_sz(HKEY_LOCAL_MACHINE, TASKMGR_IFEO_SUBKEY, "Debugger");

    let result = (|| -> Result<(), String> {
        on_progress(0.15, "正在结束运行中的 Velt 进程...");
        terminate_velt_in_dir(&install_dir);

        on_progress(0.35, "正在创建安装目录并写入程序文件...");
        fs::create_dir_all(dir_path).map_err(|e| format!("创建安装目录失败: {e}"))?;
        file_ops::atomic_write(&velt_exe, &raw_bytes)
            .map_err(|e| format!("写入 velt.exe 失败: {e}"))?;

        let current_exe =
            std::env::current_exe().map_err(|e| format!("获取安装程序路径失败: {e}"))?;
        if !current_exe
            .to_string_lossy()
            .eq_ignore_ascii_case(&uninstall_exe.to_string_lossy())
        {
            let bytes = fs::read(&current_exe).map_err(|e| format!("读取安装程序失败: {e}"))?;
            file_ops::atomic_write(&uninstall_exe, &bytes)
                .map_err(|e| format!("写入 uninstall.exe 失败: {e}"))?;
        }

        on_progress(0.60, "正在创建快捷方式...");
        if opts.desktop_shortcut
            && let Some(desktop) = known_folder_path(&FOLDERID_Desktop)
        {
            create_shortcut(&desktop.join("Velt.lnk"), &velt_exe, "Velt 任务管理器")?;
        }
        if opts.start_menu_shortcut
            && let Some(programs) = known_folder_path(&FOLDERID_Programs)
        {
            create_shortcut(&programs.join("Velt.lnk"), &velt_exe, "Velt 任务管理器")?;
        }

        on_progress(0.80, "正在注册 Windows 应用与卸载信息...");
        let uninstaller_size = fs::metadata(&uninstall_exe).map(|m| m.len()).unwrap_or(0);
        let total_bytes = raw_bytes.len() as u64 + uninstaller_size;
        let entry = build_uninstall_entry(&install_dir, total_bytes);
        write_uninstall_registry(&entry)?;

        on_progress(0.92, "正在应用启动与任务管理器选项...");
        set_autostart(opts.autostart, &velt_exe)?;
        if should_sync_ifeo_on_install(
            opts.replace_taskmgr,
            existing_debugger.as_deref(),
            &install_dir,
        ) {
            set_ifeo(true, &velt_exe)?;
        }
        Ok(())
    })();

    if result.is_err()
        && should_recover_ifeo_on_install_failure(
            existing_debugger.as_deref(),
            &install_dir,
            velt_exe.is_file(),
        )
    {
        let _ = set_ifeo(false, &velt_exe);
    }

    result?;
    on_progress(1.0, "安装完成");
    Ok(())
}

pub fn run_uninstall<F>(opts: &UninstallOptions, mut on_progress: F) -> Result<(), String>
where
    F: FnMut(f32, &str),
{
    validate_install_dir(&opts.install_dir)?;
    let install_dir = normalize_install_dir(&opts.install_dir);
    let dir_path = Path::new(&install_dir);
    file_ops::reject_reparse_path(dir_path).map_err(|e| e.to_string())?;
    if !dir_path.is_dir() {
        return Err("卸载目录无效，请选择 Velt 的安装目录".into());
    }
    let velt_exe = dir_path.join("velt.exe");

    on_progress(0.15, "正在恢复默认任务管理器与启动项...");
    match crate::autostart_task::remove(&velt_exe)
        .map_err(|e| format!("无法移除高权限自启动，请以管理员身份重试: {e}"))?
    {
        crate::autostart_task::RemoveOutcome::Removed
        | crate::autostart_task::RemoveOutcome::Missing => {}
        // Preserve another installation's task.
        crate::autostart_task::RemoveOutcome::Foreign => {}
    }
    let existing_debugger = query_reg_sz(HKEY_LOCAL_MACHINE, TASKMGR_IFEO_SUBKEY, "Debugger");
    if should_cleanup_ifeo_on_uninstall(existing_debugger.as_deref(), &install_dir) {
        set_ifeo(false, &velt_exe)?;
    }
    remove_owned_autostart(&velt_exe, APP_NAME)?;
    remove_owned_autostart(&velt_exe, "Pulse")?;

    on_progress(0.35, "正在清理快捷方式与卸载注册表...");
    remove_shortcuts();
    delete_reg_key(HKEY_LOCAL_MACHINE, UNINSTALL_REG_SUBKEY)?;

    on_progress(0.55, "正在结束运行中的 Velt 进程...");
    terminate_velt_in_dir(&install_dir);

    on_progress(0.78, "正在移除程序文件...");
    file_ops::reject_reparse_path(dir_path).map_err(|e| e.to_string())?;
    if velt_exe.is_file() {
        file_ops::reject_reparse_path(&velt_exe).map_err(|e| e.to_string())?;
        fs::remove_file(&velt_exe).map_err(|e| format!("删除 velt.exe 失败: {e}"))?;
    }

    if opts.delete_user_data {
        on_progress(0.90, "正在清理用户配置与历史记录...");
        if let Ok(appdata) = std::env::var("APPDATA") {
            for name in ["Velt", "Pulse"] {
                let user_dir = PathBuf::from(&appdata).join(name);
                if user_dir.is_dir() {
                    let _ = fs::remove_dir_all(user_dir);
                }
            }
        }
    }

    on_progress(1.0, "卸载完成");
    Ok(())
}

pub fn schedule_self_delete(install_dir: &str) {
    let Ok(current_exe) = std::env::current_exe() else {
        return;
    };
    if validate_install_dir(install_dir).is_err() {
        return;
    }
    let dir = PathBuf::from(normalize_install_dir(install_dir));
    if current_exe != dir.join("uninstall.exe")
        || file_ops::reject_reparse_path(&current_exe).is_err()
    {
        return;
    }
    for path in [&current_exe, &dir] {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: The checked absolute path is terminated; a null destination schedules deletion at reboot.
        unsafe {
            let _ = windows::Win32::Storage::FileSystem::MoveFileExW(
                PCWSTR(wide.as_ptr()),
                PCWSTR::null(),
                windows::Win32::Storage::FileSystem::MOVEFILE_DELAY_UNTIL_REBOOT,
            );
        }
    }
}

pub fn launch_velt(install_dir: &str) {
    let exe = PathBuf::from(normalize_install_dir(install_dir)).join("velt.exe");
    if !exe.is_file() {
        return;
    }
    let wexe = to_wide(&exe.to_string_lossy());
    let wdir = to_wide(&normalize_install_dir(install_dir));
    // SAFETY: Launches installed velt.exe via ShellExecuteW.
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wexe.as_ptr()),
            PCWSTR::null(),
            PCWSTR(wdir.as_ptr()),
            SW_SHOWNORMAL,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{
        should_cleanup_ifeo_on_uninstall, should_recover_ifeo_on_install_failure,
        should_sync_ifeo_on_install,
    };

    #[test]
    fn malformed_registry_values_never_authorize_replacement() {
        use windows::Win32::System::Registry::{REG_DWORD, REG_EXPAND_SZ, REG_SZ};
        let value = super::reg_sz_bytes(r#""C:\Apps\Velt\velt.exe""#);
        assert!(super::decode_owned_reg_string(REG_SZ, &value).is_ok());
        assert!(super::decode_owned_reg_string(REG_EXPAND_SZ, &value).is_ok());
        assert!(super::decode_owned_reg_string(REG_DWORD, &value).is_err());
        assert!(super::decode_owned_reg_string(REG_SZ, &[0]).is_err());
        assert!(super::decode_owned_reg_string(REG_SZ, &[0, 0xd8, 0, 0]).is_err());
    }

    #[test]
    fn uninstall_rejects_unchecked_directories_before_any_side_effect() {
        let missing = std::env::temp_dir().join(format!(
            "velt-missing-{}",
            super::file_ops::random_name().unwrap()
        ));
        let mut progress_called = false;
        let result = super::run_uninstall(
            &super::UninstallOptions {
                install_dir: missing.to_string_lossy().into_owned(),
                delete_user_data: true,
            },
            |_, _| progress_called = true,
        );
        assert!(result.is_err());
        assert!(!progress_called);
        assert!(!missing.exists());
    }

    #[test]
    fn uninstall_rejects_a_file_as_the_install_directory() {
        let path = std::env::temp_dir().join(format!(
            "velt-not-a-directory-{}",
            super::file_ops::random_name().unwrap()
        ));
        super::fs::write(&path, b"keep").unwrap();
        let result = super::run_uninstall(
            &super::UninstallOptions {
                install_dir: path.to_string_lossy().into_owned(),
                delete_user_data: true,
            },
            |_, _| panic!("invalid directory must not reach uninstall operations"),
        );
        assert!(result.is_err());
        assert_eq!(super::fs::read(&path).unwrap(), b"keep");
        super::fs::remove_file(path).unwrap();
    }

    #[test]
    fn startup_cleanup_preserves_other_installations_and_extra_arguments() {
        let exe = std::path::Path::new(r"C:\Apps\Velt\velt.exe");
        assert!(super::startup_value_matches(
            r#""C:\Apps\Velt\velt.exe" --no-elevate"#,
            exe
        ));
        assert!(!super::startup_value_matches(r#""D:\Other\velt.exe""#, exe));
        assert!(!super::startup_value_matches(
            r#""C:\Apps\Velt\velt.exe" --other"#,
            exe
        ));
    }

    #[test]
    fn overwrite_install_syncs_ifeo_when_velt_debugger_is_active() {
        assert!(should_sync_ifeo_on_install(
            true,
            None,
            r"C:\Program Files\Velt"
        ));
        assert!(!should_sync_ifeo_on_install(
            false,
            Some(r#""D:\Old\Velt\velt.exe""#),
            r"C:\Program Files\Velt"
        ));
        assert!(should_sync_ifeo_on_install(
            false,
            Some(r"C:\Program Files\Velt\velt.exe"),
            r"C:\Program Files\Velt"
        ));
        assert!(!should_sync_ifeo_on_install(
            false,
            Some(r#""C:\Sysinternals\procexp64.exe""#),
            r"C:\Program Files\Velt"
        ));
        assert!(!should_sync_ifeo_on_install(
            false,
            None,
            r"C:\Program Files\Velt"
        ));
    }

    #[test]
    fn install_failure_recovers_ifeo_only_when_target_exe_missing_and_velt_active() {
        assert!(should_recover_ifeo_on_install_failure(
            Some(r#""C:\Program Files\Velt\velt.exe""#),
            r"C:\Program Files\Velt",
            false
        ));
        assert!(!should_recover_ifeo_on_install_failure(
            Some(r"D:\Portable\velt.exe"),
            r"C:\Program Files\Velt",
            false
        ));
        assert!(!should_recover_ifeo_on_install_failure(
            Some(r#""C:\Program Files\Velt\velt.exe""#),
            r"C:\Program Files\Velt",
            true
        ));
        assert!(!should_recover_ifeo_on_install_failure(
            Some(r#""C:\Sysinternals\procexp64.exe""#),
            r"C:\Program Files\Velt",
            false
        ));
        assert!(!should_recover_ifeo_on_install_failure(
            None,
            r"C:\Program Files\Velt",
            false
        ));
    }

    #[test]
    fn uninstall_cleans_up_velt_ifeo_debugger_only() {
        assert!(should_cleanup_ifeo_on_uninstall(
            Some(r#""C:\Program Files\Velt\velt.exe""#),
            r"C:\Program Files\Velt"
        ));
        assert!(!should_cleanup_ifeo_on_uninstall(
            Some(r"D:\Old\velt.exe"),
            r"C:\Program Files\Velt"
        ));
        assert!(!should_cleanup_ifeo_on_uninstall(
            Some(r#""C:\Sysinternals\procexp64.exe""#),
            r"C:\Program Files\Velt"
        ));
        assert!(!should_cleanup_ifeo_on_uninstall(
            None,
            r"C:\Program Files\Velt"
        ));
    }
}
