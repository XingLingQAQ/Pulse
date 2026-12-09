use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{
    ERROR_INVALID_DATA, ERROR_INVALID_PARAMETER, FILETIME, FreeLibrary, HANDLE, HMODULE, HWND,
    LPARAM, RECT,
};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Security::{
    GetLengthSid, GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, IsValidSid,
    LookupAccountSidW, SID_NAME_USE, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER,
    TokenIntegrityLevel, TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::ProcessStatus::{
    EmptyWorkingSet, EnumProcessModulesEx, GetModuleBaseNameW, GetModuleFileNameExW,
    GetModuleInformation, LIST_MODULES_ALL, MODULEINFO,
};
use windows::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, REG_EXPAND_SZ, REG_SZ,
};
use windows::Win32::System::SystemInformation::{
    IMAGE_FILE_MACHINE, IMAGE_FILE_MACHINE_ARM64, IMAGE_FILE_MACHINE_I386,
    IMAGE_FILE_MACHINE_UNKNOWN,
};
use windows::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess,
    GetCurrentThreadId, GetPriorityClass, GetProcessAffinityMask, GetProcessInformation,
    GetProcessTimes, HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, IsWow64Process2,
    NORMAL_PRIORITY_CLASS, OpenProcess, OpenProcessToken, OpenThread, PROCESS_ACCESS_RIGHTS,
    PROCESS_CREATION_FLAGS, PROCESS_NAME_WIN32, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION,
    PROCESS_SET_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_SUSPEND_RESUME, PROCESS_VM_READ,
    ProcessPowerThrottling, QueryFullProcessImageNameW, REALTIME_PRIORITY_CLASS, ResumeThread,
    SetPriorityClass, SetProcessAffinityMask, SetProcessInformation, SuspendThread,
    THREAD_SUSPEND_RESUME,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GW_OWNER, GWL_EXSTYLE, GetClassNameW, GetWindow, GetWindowLongW,
    GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsHungAppWindow, IsWindowVisible,
    SW_SHOWNORMAL, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, PCWSTR, PWSTR, s, w};

use crate::registry::{RegistryKey, decode_string};
use crate::{
    CoreError, ListeningPort, ProcessSample, decode_utf16_nul, nt, terminate_process, win32_error,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PriorityClass {
    Idle,
    BelowNormal,
    Normal,
    AboveNormal,
    High,
    Realtime,
}

impl PriorityClass {
    fn windows_value(self) -> PROCESS_CREATION_FLAGS {
        match self {
            Self::Idle => IDLE_PRIORITY_CLASS,
            Self::BelowNormal => BELOW_NORMAL_PRIORITY_CLASS,
            Self::Normal => NORMAL_PRIORITY_CLASS,
            Self::AboveNormal => ABOVE_NORMAL_PRIORITY_CLASS,
            Self::High => HIGH_PRIORITY_CLASS,
            Self::Realtime => REALTIME_PRIORITY_CLASS,
        }
    }

    fn from_windows(value: u32) -> Result<Self, CoreError> {
        match PROCESS_CREATION_FLAGS(value) {
            IDLE_PRIORITY_CLASS => Ok(Self::Idle),
            BELOW_NORMAL_PRIORITY_CLASS => Ok(Self::BelowNormal),
            NORMAL_PRIORITY_CLASS => Ok(Self::Normal),
            ABOVE_NORMAL_PRIORITY_CLASS => Ok(Self::AboveNormal),
            HIGH_PRIORITY_CLASS => Ok(Self::High),
            REALTIME_PRIORITY_CLASS => Ok(Self::Realtime),
            _ => Err(CoreError::Win32(ERROR_INVALID_DATA.0)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IoPriority {
    VeryLow = 0,
    Low = 1,
    Normal = 2,
    High = 3,
}

impl IoPriority {
    pub const fn from_raw(value: u32) -> Option<Self> {
        match value {
            0 => Some(Self::VeryLow),
            1 => Some(Self::Low),
            2 => Some(Self::Normal),
            3 => Some(Self::High),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::VeryLow => "极低",
            Self::Low => "低",
            Self::Normal => "正常",
            Self::High => "高",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProcessDetail {
    pub pid: u32,
    pub exe_path: String,
    pub command_line: String,
    pub affinity_mask: usize,
    pub system_affinity_mask: usize,
    pub priority_class: PriorityClass,
    pub io_priority: Option<IoPriority>,
    pub memory_priority: Option<u32>,
}

fn open_process(pid: u32, rights: PROCESS_ACCESS_RIGHTS) -> Result<OwnedHandle, CoreError> {
    // SAFETY: OpenProcess validates the PID and requested rights.
    let handle = unsafe { OpenProcess(rights, false, pid) }.map_err(win32_error)?;
    // SAFETY: successful OpenProcess transfers a unique, valid handle to OwnedHandle.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle.0) })
}

fn check_control_pid(pid: u32) -> Result<(), CoreError> {
    if pid == 0 || pid == 4 || pid == std::process::id() {
        Err(CoreError::AccessDenied)
    } else {
        Ok(())
    }
}

pub(crate) fn process_create_time_from_handle(handle: HANDLE) -> Result<i64, CoreError> {
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: handle has query rights and all four FILETIME pointers are valid writable structs.
    unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) }
        .map_err(win32_error)?;
    Ok(((created.dwHighDateTime as i64) << 32) | (created.dwLowDateTime as i64))
}

fn verify_process_create_time(
    handle: HANDLE,
    expected_create_time: Option<i64>,
) -> Result<(), CoreError> {
    let Some(expected) = expected_create_time else {
        return Ok(());
    };
    if process_create_time_from_handle(handle)? != expected {
        return Err(CoreError::NotFound);
    }
    Ok(())
}

pub fn inspect_process(pid: u32) -> Result<ProcessDetail, CoreError> {
    inspect_process_for_instance(pid, None)
}

pub fn inspect_process_for_instance(
    pid: u32,
    expected_create_time: Option<i64>,
) -> Result<ProcessDetail, CoreError> {
    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let handle = HANDLE(process.as_raw_handle());
    verify_process_create_time(handle, expected_create_time)?;
    let mut path = vec![0u16; 32768];
    let mut length = path.len() as u32;
    // SAFETY: handle has query rights; path and length are writable for the supplied size.
    unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut length,
        )
    }
    .map_err(win32_error)?;
    let path = path
        .get(..length as usize)
        .ok_or(CoreError::Win32(ERROR_INVALID_DATA.0))?;
    let mut affinity_mask = 0;
    let mut system_affinity_mask = 0;
    // SAFETY: handle has query rights and both mask pointers are writable.
    unsafe { GetProcessAffinityMask(handle, &mut affinity_mask, &mut system_affinity_mask) }
        .map_err(win32_error)?;
    // SAFETY: handle is a live process handle with query rights.
    let priority = unsafe { GetPriorityClass(handle) };
    if priority == 0 {
        return Err(win32_error(windows::core::Error::from_thread()));
    }
    Ok(ProcessDetail {
        pid,
        exe_path: String::from_utf16_lossy(path),
        command_line: nt::command_line(handle).unwrap_or_default(),
        affinity_mask,
        system_affinity_mask,
        priority_class: PriorityClass::from_windows(priority)?,
        io_priority: nt::query_process_u32_info(handle, nt::PROCESS_IO_PRIORITY)
            .ok()
            .and_then(IoPriority::from_raw),
        memory_priority: nt::query_process_u32_info(handle, nt::PROCESS_PAGE_PRIORITY)
            .ok()
            .filter(|&p| (1..=5).contains(&p)),
    })
}

pub fn get_process_io_priority(pid: u32) -> Result<IoPriority, CoreError> {
    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let raw = nt::query_process_u32_info(HANDLE(process.as_raw_handle()), nt::PROCESS_IO_PRIORITY)?;
    IoPriority::from_raw(raw).ok_or(CoreError::Win32(ERROR_INVALID_DATA.0))
}

pub fn set_process_io_priority(pid: u32, priority: IoPriority) -> Result<(), CoreError> {
    check_control_pid(pid)?;
    let process = open_process(pid, PROCESS_SET_INFORMATION)?;
    nt::set_process_u32_info(
        HANDLE(process.as_raw_handle()),
        nt::PROCESS_IO_PRIORITY,
        priority as u32,
    )
}

pub fn get_process_memory_priority(pid: u32) -> Result<u32, CoreError> {
    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let raw =
        nt::query_process_u32_info(HANDLE(process.as_raw_handle()), nt::PROCESS_PAGE_PRIORITY)?;
    if (1..=5).contains(&raw) {
        Ok(raw)
    } else {
        Err(CoreError::Win32(ERROR_INVALID_DATA.0))
    }
}

pub fn set_process_memory_priority(pid: u32, priority: u32) -> Result<(), CoreError> {
    check_control_pid(pid)?;
    if !(1..=5).contains(&priority) {
        return Err(CoreError::Win32(ERROR_INVALID_PARAMETER.0));
    }
    let process = open_process(pid, PROCESS_SET_INFORMATION)?;
    nt::set_process_u32_info(
        HANDLE(process.as_raw_handle()),
        nt::PROCESS_PAGE_PRIORITY,
        priority,
    )
}

pub fn query_aedebug_command() -> Option<String> {
    let key = RegistryKey::open(
        HKEY_LOCAL_MACHINE,
        w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\AeDebug"),
        KEY_QUERY_VALUE,
    )
    .ok()??;
    let (ty, data) = key.value("Debugger").ok()??;
    if ty != REG_SZ && ty != REG_EXPAND_SZ {
        return None;
    }
    let decoded = decode_string(&data);
    let trimmed = decoded.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

pub fn format_aedebug_command(template: &str, pid: u32) -> Option<(String, String)> {
    let (exe, raw_args) = split_command_and_args(template)?;
    let mut args = String::with_capacity(raw_args.len() + 16);
    let mut rest = raw_args.as_str();
    let mut pid_substituted = false;
    while let Some(pos) = rest.find('%') {
        args.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        let spec_len = if after.starts_with("ld") || after.starts_with("lu") {
            2
        } else if after.starts_with('d') || after.starts_with('u') {
            1
        } else {
            0
        };
        if spec_len > 0 {
            if !pid_substituted {
                args.push_str(&pid.to_string());
                pid_substituted = true;
            } else {
                args.push('0');
            }
            rest = &after[spec_len..];
        } else {
            args.push('%');
            rest = after;
        }
    }
    args.push_str(rest);
    if !pid_substituted {
        if !args.is_empty() {
            args.push(' ');
        }
        args.push_str(&pid.to_string());
    }
    Some((exe, args.trim().to_owned()))
}

pub fn attach_debugger(pid: u32) -> Result<(), CoreError> {
    check_control_pid(pid)?;
    let template = query_aedebug_command().ok_or(CoreError::NotFound)?;
    let (exe, args) =
        format_aedebug_command(&template, pid).ok_or(CoreError::Win32(ERROR_INVALID_DATA.0))?;
    let mut cmd = std::process::Command::new(&exe);
    if !args.is_empty() {
        cmd.raw_arg(&args);
    }
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| CoreError::Win32(e.raw_os_error().unwrap_or(2) as u32))
}

pub fn suspend_process(pid: u32) -> Result<(), CoreError> {
    check_control_pid(pid)?;
    let process = open_process(pid, PROCESS_SUSPEND_RESUME)?;
    nt::suspend(HANDLE(process.as_raw_handle()))
}

pub fn resume_process(pid: u32) -> Result<(), CoreError> {
    check_control_pid(pid)?;
    let process = open_process(pid, PROCESS_SUSPEND_RESUME)?;
    nt::resume(HANDLE(process.as_raw_handle()))
}

fn setting_error(error: windows::core::Error) -> CoreError {
    if error.code().0 as u32 & 0xffff == ERROR_INVALID_PARAMETER.0 {
        CoreError::Win32(ERROR_INVALID_PARAMETER.0)
    } else {
        win32_error(error)
    }
}

pub fn set_process_priority(pid: u32, class: PriorityClass) -> Result<(), CoreError> {
    check_control_pid(pid)?;
    let process = open_process(pid, PROCESS_SET_INFORMATION)?;
    // SAFETY: process is live with set-information rights; class is a supported constant.
    unsafe { SetPriorityClass(HANDLE(process.as_raw_handle()), class.windows_value()) }
        .map_err(setting_error)
}

pub fn set_process_affinity(pid: u32, mask: usize) -> Result<(), CoreError> {
    if mask == 0 {
        return Err(CoreError::Win32(ERROR_INVALID_PARAMETER.0));
    }
    check_control_pid(pid)?;
    let process = open_process(pid, PROCESS_SET_INFORMATION)?;
    // SAFETY: process has set-information rights; Windows validates the affinity mask.
    unsafe { SetProcessAffinityMask(HANDLE(process.as_raw_handle()), mask) }.map_err(setting_error)
}

pub fn set_efficiency_mode(pid: u32, enabled: bool) -> Result<(), CoreError> {
    check_control_pid(pid)?;
    let process = open_process(pid, PROCESS_SET_LIMITED_INFORMATION)?;
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if enabled {
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED
        } else {
            0
        },
    };
    // SAFETY: process is open with PROCESS_SET_LIMITED_INFORMATION and state matches the Windows ABI.
    unsafe {
        SetProcessInformation(
            HANDLE(process.as_raw_handle()),
            ProcessPowerThrottling,
            (&state as *const PROCESS_POWER_THROTTLING_STATE).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    }
    .map_err(setting_error)
}

pub fn empty_working_set(pid: u32) -> Result<(), CoreError> {
    if pid == 0 || pid == 4 {
        return Err(CoreError::AccessDenied);
    }
    let process = open_process(pid, PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION)?;
    // SAFETY: process is open with PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION.
    unsafe { EmptyWorkingSet(HANDLE(process.as_raw_handle())) }.map_err(win32_error)
}

pub fn trim_current_working_set() -> Result<(), CoreError> {
    // SAFETY: the pseudo-handle always identifies this process and must not be closed.
    unsafe { EmptyWorkingSet(GetCurrentProcess()) }.map_err(win32_error)
}

struct OwnedLibrary(HMODULE);
impl Drop for OwnedLibrary {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: self.0 was loaded via LoadLibraryExW and is freed once.
            unsafe {
                let _ = FreeLibrary(self.0);
            }
        }
    }
}

static MINIDUMP_LOCK: Mutex<()> = Mutex::new(());
static MINIDUMP_SEQUENCE: AtomicUsize = AtomicUsize::new(0);

pub fn default_minidump_path(name: &str, pid: u32) -> PathBuf {
    let dir = std::env::temp_dir().join("Velt").join("dumps");
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let sequence = MINIDUMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let writer = std::process::id();
    dir.join(format!("{clean}_{pid}_{ts}_{writer}_{sequence}.dmp"))
}

pub fn write_minidump(pid: u32, output_path: &Path) -> Result<(), CoreError> {
    if pid == 0 || pid == 4 {
        return Err(CoreError::AccessDenied);
    }
    if let Some(parent) = output_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let process = open_process(pid, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ)?;
    let _guard = MINIDUMP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let file = std::fs::File::create_new(output_path)
        .map_err(|e| CoreError::Win32(e.raw_os_error().unwrap_or(5) as u32))?;

    // SAFETY: Only System32 is searched; the module remains loaded through dump_fn.
    let lib = OwnedLibrary(
        unsafe { LoadLibraryExW(w!("dbghelp.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
            .map_err(win32_error)?,
    );
    // SAFETY: resolving MiniDumpWriteDump from loaded dbghelp.dll.
    let proc =
        unsafe { GetProcAddress(lib.0, s!("MiniDumpWriteDump")) }.ok_or(CoreError::NotFound)?;

    type MiniDumpWriteDumpFn = unsafe extern "system" fn(
        hprocess: HANDLE,
        process_id: u32,
        hfile: HANDLE,
        dump_type: u32,
        exception_param: *const c_void,
        user_stream_param: *const c_void,
        callback_param: *const c_void,
    ) -> BOOL;

    // SAFETY: proc is the exact MiniDumpWriteDump symbol signature from dbghelp.dll.
    let dump_fn: MiniDumpWriteDumpFn = unsafe { std::mem::transmute(proc) };
    // SAFETY: process and file are live handles; MiniDumpNormal (0) writes a compact dump.
    let ok = unsafe {
        dump_fn(
            HANDLE(process.as_raw_handle()),
            pid,
            HANDLE(file.as_raw_handle()),
            0,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if ok.as_bool() {
        Ok(())
    } else {
        Err(win32_error(windows::core::Error::from_thread()))
    }
}

fn termination_order(pid: u32, processes: &[ProcessSample]) -> Result<Vec<u32>, CoreError> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for process in processes {
        children.entry(process.ppid).or_default().push(process.pid);
    }
    let mut visited = HashSet::new();
    let mut stack = vec![(pid, false)];
    let mut order = Vec::new();
    while let Some((pid, expanded)) = stack.pop() {
        if expanded {
            order.push(pid);
            continue;
        }
        if !visited.insert(pid) {
            continue;
        }
        check_control_pid(pid)?;
        stack.push((pid, true));
        if let Some(children) = children.get(&pid) {
            stack.extend(children.iter().rev().map(|&child| (child, false)));
        }
    }
    Ok(order)
}

pub fn terminate_process_tree(pid: u32, processes: &[ProcessSample]) -> Result<u32, CoreError> {
    let order = termination_order(pid, processes)?;
    let mut terminated = 0;
    for target in order {
        match terminate_process(target) {
            Ok(()) => terminated += 1,
            Err(CoreError::NotFound) if target != pid => {}
            Err(error) => return Err(error),
        }
    }
    Ok(terminated)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadState {
    Initialized,
    Ready,
    Running,
    Standby,
    Terminated,
    Waiting,
    Transition,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct ThreadInfo {
    pub tid: u32,
    pub state: ThreadState,
    pub wait_reason: &'static str,
    pub priority: i32,
    pub base_priority: i32,
    pub kernel_time_100ns: u64,
    pub user_time_100ns: u64,
    pub start_address: usize,
    pub context_switches: u32,
}

#[derive(Debug, Clone)]
pub struct ModuleInfo {
    pub name: String,
    pub path: String,
    pub base_addr: usize,
    pub size_bytes: u32,
}

#[derive(Debug, Clone)]
pub struct ProcessHandleItem {
    pub kind: String,
    pub target: String,
    pub handle_value: usize,
}

pub fn inspect_process_threads(pid: u32) -> Result<Vec<ThreadInfo>, CoreError> {
    inspect_process_threads_for_instance(pid, None)
}

pub fn inspect_process_threads_for_instance(
    pid: u32,
    expected_create_time: Option<i64>,
) -> Result<Vec<ThreadInfo>, CoreError> {
    nt::query_process_threads_for_instance(pid, expected_create_time)
}

pub fn suspend_thread(tid: u32) -> Result<(), CoreError> {
    // SAFETY: GetCurrentThreadId has no pointer arguments or preconditions.
    if tid == 0 || tid == unsafe { GetCurrentThreadId() } {
        return Err(CoreError::AccessDenied);
    }
    // SAFETY: OpenThread requests only THREAD_SUSPEND_RESUME on the target TID.
    let raw = unsafe { OpenThread(THREAD_SUSPEND_RESUME, false, tid) }.map_err(win32_error)?;
    // SAFETY: raw is a newly opened thread handle owned by this function.
    let owned = unsafe { OwnedHandle::from_raw_handle(raw.0) };
    // SAFETY: owned holds a valid thread handle with THREAD_SUSPEND_RESUME.
    let prev = unsafe { SuspendThread(HANDLE(owned.as_raw_handle())) };
    if prev == u32::MAX {
        return Err(win32_error(windows::core::Error::from_thread()));
    }
    Ok(())
}

pub fn resume_thread(tid: u32) -> Result<(), CoreError> {
    if tid == 0 {
        return Err(CoreError::AccessDenied);
    }
    // SAFETY: OpenThread requests only THREAD_SUSPEND_RESUME on the target TID.
    let raw = unsafe { OpenThread(THREAD_SUSPEND_RESUME, false, tid) }.map_err(win32_error)?;
    // SAFETY: raw is a newly opened thread handle owned by this function.
    let owned = unsafe { OwnedHandle::from_raw_handle(raw.0) };
    // SAFETY: owned holds a valid thread handle with THREAD_SUSPEND_RESUME.
    let prev = unsafe { ResumeThread(HANDLE(owned.as_raw_handle())) };
    if prev == u32::MAX {
        return Err(win32_error(windows::core::Error::from_thread()));
    }
    Ok(())
}

pub fn inspect_process_modules(pid: u32) -> Result<Vec<ModuleInfo>, CoreError> {
    inspect_process_modules_for_instance(pid, None)
}

pub fn inspect_process_modules_for_instance(
    pid: u32,
    expected_create_time: Option<i64>,
) -> Result<Vec<ModuleInfo>, CoreError> {
    let process = open_process(pid, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ)?;
    let handle = HANDLE(process.as_raw_handle());
    verify_process_create_time(handle, expected_create_time)?;
    let mut modules = vec![HMODULE::default(); 256];
    let mut needed = 0u32;
    loop {
        let cb = (modules.len() * size_of::<HMODULE>()) as u32;
        // SAFETY: handle has query+vm_read rights; modules is writable for cb bytes.
        unsafe {
            EnumProcessModulesEx(
                handle,
                modules.as_mut_ptr(),
                cb,
                &mut needed,
                LIST_MODULES_ALL,
            )
        }
        .map_err(win32_error)?;
        let count = needed as usize / size_of::<HMODULE>();
        if count <= modules.len() {
            modules.truncate(count);
            break;
        }
        modules.resize(count, HMODULE::default());
    }

    let mut result = Vec::with_capacity(modules.len());
    let mut name_buf = [0u16; 260];
    let mut path_buf = [0u16; 1024];
    for module in modules {
        // SAFETY: handle and module are valid; name_buf is writable.
        let nlen = unsafe { GetModuleBaseNameW(handle, Some(module), &mut name_buf) } as usize;
        let name = decode_utf16_nul(&name_buf[..nlen.min(name_buf.len())]);
        // SAFETY: handle and module are valid; path_buf is writable.
        let plen =
            unsafe { GetModuleFileNameExW(Some(handle), Some(module), &mut path_buf) } as usize;
        let path = decode_utf16_nul(&path_buf[..plen.min(path_buf.len())]);
        let mut info = MODULEINFO::default();
        // SAFETY: info is writable with exact struct size.
        let _ = unsafe {
            GetModuleInformation(handle, module, &mut info, size_of::<MODULEINFO>() as u32)
        };
        result.push(ModuleInfo {
            name,
            path,
            base_addr: info.lpBaseOfDll as usize,
            size_bytes: info.SizeOfImage,
        });
    }
    Ok(result)
}

pub fn inspect_process_handles(
    pid: u32,
    ports: &[ListeningPort],
) -> Result<Vec<ProcessHandleItem>, CoreError> {
    inspect_process_handles_for_instance(pid, None, ports)
}

pub fn inspect_process_handles_for_instance(
    pid: u32,
    expected_create_time: Option<i64>,
    ports: &[ListeningPort],
) -> Result<Vec<ProcessHandleItem>, CoreError> {
    if expected_create_time.is_some() {
        let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
        verify_process_create_time(HANDLE(process.as_raw_handle()), expected_create_time)?;
    }
    let mut items: Vec<ProcessHandleItem> = ports
        .iter()
        .filter(|p| p.pid == pid)
        .map(|p| ProcessHandleItem {
            kind: match p.protocol {
                crate::PortProtocol::Tcp => "TCP".to_owned(),
                crate::PortProtocol::Udp => "UDP".to_owned(),
            },
            target: format!("{}:{} ({})", p.local_addr, p.local_port, p.state),
            handle_value: 0,
        })
        .collect();
    if let Ok(mut kernel_handles) = nt::query_process_handles(pid) {
        items.append(&mut kernel_handles);
    }
    Ok(items)
}

pub(crate) fn split_command_and_args(input: &str) -> Option<(String, String)> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            let file = rest[..end].trim();
            if file.is_empty() {
                return None;
            }
            let args = rest[end + 1..].trim();
            return Some((file.to_owned(), args.to_owned()));
        }
        let file = rest.trim();
        return (!file.is_empty()).then(|| (file.to_owned(), String::new()));
    }
    match trimmed.split_once(char::is_whitespace) {
        Some((file, args)) => Some((file.to_owned(), args.trim().to_owned())),
        None => Some((trimmed.to_owned(), String::new())),
    }
}

pub fn run_new_task(command: &str, as_admin: bool) -> Result<(), CoreError> {
    let (file, args) =
        split_command_and_args(command).ok_or(CoreError::Win32(ERROR_INVALID_PARAMETER.0))?;
    let file_w: Vec<u16> = file.encode_utf16().chain(std::iter::once(0)).collect();
    let args_w: Vec<u16> = args.encode_utf16().chain(std::iter::once(0)).collect();
    let verb = if as_admin { w!("runas") } else { w!("open") };
    let params = if args.is_empty() {
        PCWSTR::null()
    } else {
        PCWSTR(args_w.as_ptr())
    };
    // SAFETY: verb, file_w, and params are valid NUL-terminated UTF-16 strings.
    let res = unsafe {
        ShellExecuteW(
            None,
            verb,
            PCWSTR(file_w.as_ptr()),
            params,
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = res.0 as isize;
    if code <= 32 {
        return match code {
            2 | 3 => Err(CoreError::NotFound),
            5 => Err(CoreError::AccessDenied),
            _ => Err(CoreError::Win32(code.max(0) as u32)),
        };
    }
    Ok(())
}

pub fn explorer_pids(processes: &[ProcessSample]) -> Vec<u32> {
    processes
        .iter()
        .filter(|p| p.pid > 4 && p.name.eq_ignore_ascii_case("explorer.exe"))
        .map(|p| p.pid)
        .collect()
}

pub fn restart_explorer(pids: &[u32]) -> Result<(), CoreError> {
    for &pid in pids {
        match terminate_process(pid) {
            Ok(()) | Err(CoreError::NotFound) => {}
            Err(err) => return Err(err),
        }
    }
    if !pids.is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    run_new_task("explorer.exe", false)
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ProcessMeta {
    pub exe_path: Arc<str>,
    pub file_description: Arc<str>,
    pub user: Arc<str>,
    pub arch: String,
    pub integrity: String,
    pub subprocess_role: String,
    pub semantic_tag: String,
}

pub fn classify_subprocess_role(cmd_line: &str) -> Option<&'static str> {
    let lower = cmd_line.to_lowercase();
    let idx = lower.find("--type=")?;
    let rest = &lower[idx + "--type=".len()..];
    let proc_type = rest
        .split(|c: char| c.is_whitespace() || c == '"' || c == '\'')
        .next()
        .unwrap_or("");
    match proc_type {
        "gpu-process" => Some("GPU 进程"),
        "renderer" => Some("渲染进程"),
        "utility" => {
            if lower.contains("network.mojom.networkservice") {
                Some("网络服务")
            } else if lower.contains("audio.mojom.audioservice") {
                Some("音频服务")
            } else if lower.contains("storage.mojom.storageservice") {
                Some("存储服务")
            } else {
                Some("实用工具")
            }
        }
        "crashpad-handler" => Some("崩溃报告"),
        "ppapi" => Some("插件进程"),
        "extension" => Some("扩展程序"),
        "zygote" => Some("Zygote 进程"),
        "broker" => Some("代理进程"),
        _ => None,
    }
}

pub(crate) fn query_process_meta(
    pid: u32,
    desc_cache: &mut HashMap<Arc<str>, Arc<str>>,
    sid_cache: &mut HashMap<Vec<u8>, Arc<str>>,
    user_cache: &mut HashSet<Arc<str>>,
) -> ProcessMeta {
    let Ok(process) = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
        return ProcessMeta::default();
    };
    let handle = HANDLE(process.as_raw_handle());

    let mut path_buf = vec![0u16; 1024];
    let mut path_len = path_buf.len() as u32;
    // SAFETY: handle has query rights; path_buf and path_len are writable.
    let exe_path = if unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(path_buf.as_mut_ptr()),
            &mut path_len,
        )
    }
    .is_ok()
    {
        decode_utf16_nul(&path_buf[..(path_len as usize).min(path_buf.len())])
    } else {
        String::new()
    };

    let (exe_path, file_description) = if exe_path.is_empty() {
        (Arc::default(), Arc::default())
    } else if let Some((path, desc)) = desc_cache.get_key_value(exe_path.as_str()) {
        (path.clone(), desc.clone())
    } else {
        let desc: Arc<str> = query_file_description(&exe_path).into();
        let exe_path: Arc<str> = exe_path.into();
        desc_cache.insert(exe_path.clone(), desc.clone());
        (exe_path, desc)
    };

    let (user, integrity) = query_token_info(handle, sid_cache, user_cache);
    let arch = query_process_arch(handle);
    let cmd_line = nt::command_line(handle).ok();
    let subprocess_role = cmd_line
        .as_deref()
        .and_then(classify_subprocess_role)
        .unwrap_or("")
        .to_owned();
    let semantic_tag = crate::semantic::extract_semantic_tag(&exe_path, cmd_line.as_deref(), None)
        .unwrap_or_default();

    ProcessMeta {
        exe_path,
        file_description,
        user,
        arch,
        integrity,
        subprocess_role,
        semantic_tag,
    }
}

fn query_process_arch(handle: HANDLE) -> String {
    let mut proc_machine = IMAGE_FILE_MACHINE::default();
    let mut native_machine = IMAGE_FILE_MACHINE::default();
    // SAFETY: handle has query rights; machine outputs are writable.
    if unsafe { IsWow64Process2(handle, &mut proc_machine, Some(&mut native_machine)) }.is_err() {
        return String::new();
    }
    let effective = if proc_machine != IMAGE_FILE_MACHINE_UNKNOWN {
        proc_machine
    } else {
        native_machine
    };
    match effective {
        IMAGE_FILE_MACHINE_I386 => "x86".to_owned(),
        IMAGE_FILE_MACHINE_ARM64 => "ARM64".to_owned(),
        _ => "x64".to_owned(),
    }
}

fn query_token_info(
    handle: HANDLE,
    sid_cache: &mut HashMap<Vec<u8>, Arc<str>>,
    user_cache: &mut HashSet<Arc<str>>,
) -> (Arc<str>, String) {
    let mut token = HANDLE::default();
    // SAFETY: handle is open; token receives a new token handle closed below.
    if unsafe { OpenProcessToken(handle, TOKEN_QUERY, &mut token) }.is_err() || token.is_invalid() {
        return (Arc::default(), String::new());
    }
    // SAFETY: token was just opened by OpenProcessToken.
    let _token_guard = unsafe { OwnedHandle::from_raw_handle(token.0) };

    let mut needed = 0u32;
    // SAFETY: token is valid; passing None/0 queries the required buffer size into needed.
    let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut needed) };
    let user: Arc<str> = if needed > 0 {
        let mut buf = vec![0u8; needed as usize];
        // SAFETY: token is valid and buf is sized to needed bytes for TokenUser.
        if unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                Some(buf.as_mut_ptr().cast::<c_void>()),
                needed,
                &mut needed,
            )
        }
        .is_ok()
            && buf.len() >= size_of::<TOKEN_USER>()
        {
            // SAFETY: buf holds TOKEN_USER returned by GetTokenInformation.
            let tu = unsafe { buf.as_ptr().cast::<TOKEN_USER>().read_unaligned() };
            // SAFETY: tu.User.Sid points inside buf; IsValidSid and GetLengthSid validate and bound it.
            let sid_bytes = unsafe {
                if IsValidSid(tu.User.Sid).as_bool() {
                    let len = GetLengthSid(tu.User.Sid) as usize;
                    let ptr = tu.User.Sid.0.cast::<u8>();
                    let buf_start = buf.as_ptr() as usize;
                    let buf_end = buf_start + buf.len();
                    let sid_start = ptr as usize;
                    if len > 0 && sid_start >= buf_start && sid_start + len <= buf_end {
                        Some(std::slice::from_raw_parts(ptr, len))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some(bytes) = sid_bytes
                && let Some(cached) = sid_cache.get(bytes)
            {
                Arc::clone(cached)
            } else {
                let mut name = [0u16; 128];
                let mut name_len = name.len() as u32;
                let mut domain = [0u16; 128];
                let mut dom_len = domain.len() as u32;
                let mut sid_use = SID_NAME_USE::default();
                // SAFETY: tu.User.Sid points inside buf; output buffers are writable.
                let resolved = if unsafe {
                    LookupAccountSidW(
                        PCWSTR::null(),
                        tu.User.Sid,
                        Some(PWSTR(name.as_mut_ptr())),
                        &mut name_len,
                        Some(PWSTR(domain.as_mut_ptr())),
                        &mut dom_len,
                        &mut sid_use,
                    )
                }
                .is_ok()
                {
                    decode_utf16_nul(&name[..(name_len as usize).min(name.len())])
                } else {
                    String::new()
                };
                let user: Arc<str> = if let Some(cached) = user_cache.get(resolved.as_str()) {
                    Arc::clone(cached)
                } else {
                    let user: Arc<str> = resolved.into();
                    user_cache.insert(Arc::clone(&user));
                    user
                };
                if let Some(bytes) = sid_bytes {
                    sid_cache.insert(bytes.to_vec(), Arc::clone(&user));
                }
                user
            }
        } else {
            Arc::default()
        }
    } else {
        Arc::default()
    };

    let mut ineeded = 0u32;
    // SAFETY: token is valid; passing None/0 queries the required buffer size into ineeded.
    let _ = unsafe { GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut ineeded) };
    let integrity = if ineeded > 0 {
        let mut buf = vec![0u8; ineeded as usize];
        // SAFETY: token is valid and buf is sized to ineeded bytes for TokenIntegrityLevel.
        if unsafe {
            GetTokenInformation(
                token,
                TokenIntegrityLevel,
                Some(buf.as_mut_ptr().cast::<c_void>()),
                ineeded,
                &mut ineeded,
            )
        }
        .is_ok()
            && buf.len() >= size_of::<TOKEN_MANDATORY_LABEL>()
        {
            // SAFETY: buf holds TOKEN_MANDATORY_LABEL returned by GetTokenInformation.
            let label = unsafe {
                buf.as_ptr()
                    .cast::<TOKEN_MANDATORY_LABEL>()
                    .read_unaligned()
            };
            // SAFETY: label.Label.Sid is a valid SID inside buf.
            let count = unsafe { *GetSidSubAuthorityCount(label.Label.Sid) } as u32;
            if count > 0 {
                // SAFETY: count - 1 is within subauthority bounds.
                let rid = unsafe { *GetSidSubAuthority(label.Label.Sid, count - 1) };
                if rid >= 0x4000 {
                    "系统".to_owned()
                } else if rid >= 0x3000 {
                    "高".to_owned()
                } else if rid >= 0x2000 {
                    "中".to_owned()
                } else {
                    "低".to_owned()
                }
            } else {
                String::new()
            }
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    (user, integrity)
}

fn query_file_description(exe_path: &str) -> String {
    let wide: Vec<u16> = exe_path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut dummy = 0u32;
    // SAFETY: wide is NUL-terminated.
    let size = unsafe { GetFileVersionInfoSizeW(PCWSTR(wide.as_ptr()), Some(&mut dummy)) };
    if size == 0 {
        return String::new();
    }
    let mut data = vec![0u8; size as usize];
    // SAFETY: data is writable for size bytes.
    if unsafe {
        GetFileVersionInfoW(
            PCWSTR(wide.as_ptr()),
            Some(0),
            size,
            data.as_mut_ptr().cast::<c_void>(),
        )
    }
    .is_err()
    {
        return String::new();
    }

    let mut trans_ptr: *mut c_void = std::ptr::null_mut();
    let mut trans_len = 0u32;
    let mut subblocks = Vec::new();
    // SAFETY: data holds valid version info resource.
    if unsafe {
        VerQueryValueW(
            data.as_ptr().cast::<c_void>(),
            w!("\\VarFileInfo\\Translation"),
            &mut trans_ptr,
            &mut trans_len,
        )
    }
    .as_bool()
        && !trans_ptr.is_null()
        && trans_len >= 4
    {
        // SAFETY: trans_ptr points to at least 4 bytes inside data.
        let lang_cp = unsafe { std::slice::from_raw_parts(trans_ptr.cast::<u16>(), 2) };
        subblocks.push(format!(
            "\\StringFileInfo\\{:04x}{:04x}\\FileDescription",
            lang_cp[0], lang_cp[1]
        ));
    }
    subblocks.push("\\StringFileInfo\\040904b0\\FileDescription".to_owned());
    subblocks.push("\\StringFileInfo\\080404b0\\FileDescription".to_owned());
    subblocks.push("\\StringFileInfo\\040904e4\\FileDescription".to_owned());
    subblocks.push("\\StringFileInfo\\080404e4\\FileDescription".to_owned());

    for block in subblocks {
        let block_w: Vec<u16> = block.encode_utf16().chain(std::iter::once(0)).collect();
        let mut val_ptr: *mut c_void = std::ptr::null_mut();
        let mut val_len = 0u32;
        // SAFETY: block_w is NUL-terminated; data is valid version info.
        if unsafe {
            VerQueryValueW(
                data.as_ptr().cast::<c_void>(),
                PCWSTR(block_w.as_ptr()),
                &mut val_ptr,
                &mut val_len,
            )
        }
        .as_bool()
            && !val_ptr.is_null()
            && val_len > 0
        {
            // SAFETY: val_ptr points to val_len UTF-16 code units inside data.
            let slice =
                unsafe { std::slice::from_raw_parts(val_ptr.cast::<u16>(), val_len as usize) };
            let desc = decode_utf16_nul(slice).trim().to_owned();
            if !desc.is_empty() {
                return desc;
            }
        }
    }
    String::new()
}

pub(crate) fn query_process_command_line(pid: u32) -> Result<String, CoreError> {
    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    nt::command_line(HANDLE(process.as_raw_handle()))
}

pub(crate) fn query_file_version(exe_path: &str) -> String {
    if exe_path.is_empty() {
        return String::new();
    }
    let wide: Vec<u16> = exe_path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut dummy = 0u32;
    // SAFETY: wide is NUL-terminated.
    let size = unsafe { GetFileVersionInfoSizeW(PCWSTR(wide.as_ptr()), Some(&mut dummy)) };
    if size == 0 {
        return String::new();
    }
    let mut data = vec![0u8; size as usize];
    // SAFETY: data is writable for size bytes.
    if unsafe {
        GetFileVersionInfoW(
            PCWSTR(wide.as_ptr()),
            Some(0),
            size,
            data.as_mut_ptr().cast::<c_void>(),
        )
    }
    .is_err()
    {
        return String::new();
    }
    #[repr(C)]
    struct VsFixedFileInfo {
        signature: u32,
        struc_version: u32,
        file_version_ms: u32,
        file_version_ls: u32,
    }
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let mut len = 0u32;
    // SAFETY: data holds valid version info resource; root block yields VS_FIXEDFILEINFO.
    if unsafe { VerQueryValueW(data.as_ptr().cast::<c_void>(), w!("\\"), &mut ptr, &mut len) }
        .as_bool()
        && !ptr.is_null()
        && len as usize >= size_of::<VsFixedFileInfo>()
    {
        // SAFETY: ptr points to at least size_of::<VsFixedFileInfo>() bytes inside data.
        let info = unsafe { ptr.cast::<VsFixedFileInfo>().read_unaligned() };
        if info.signature == 0xFEEF_04BD {
            let major = info.file_version_ms >> 16;
            let minor = info.file_version_ms & 0xFFFF;
            let build = info.file_version_ls >> 16;
            let rev = info.file_version_ls & 0xFFFF;
            return format!("{major}.{minor}.{build}.{rev}");
        }
    }
    String::new()
}

pub(crate) fn query_efficiency_mode(pid: u32) -> bool {
    let Ok(process) = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
        return false;
    };
    let mut state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ..Default::default()
    };
    // SAFETY: process is open with PROCESS_QUERY_LIMITED_INFORMATION and state matches the Windows ABI.
    let ok = unsafe {
        GetProcessInformation(
            HANDLE(process.as_raw_handle()),
            ProcessPowerThrottling,
            (&mut state as *mut PROCESS_POWER_THROTTLING_STATE).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    }
    .is_ok();
    ok && (state.ControlMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED) != 0
        && (state.StateMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED) != 0
}

pub(crate) fn is_noise_window_title(title: &str) -> bool {
    matches!(
        title,
        "Default IME"
            | "MSCTFIME UI"
            | "Chrome Legacy Window"
            | "GDI+ Window"
            | "OleMainThreadWndName"
            | "Program Manager"
    )
}

pub(crate) fn select_best_window_title(candidates: &[(i32, String)]) -> String {
    let mut best_score = i32::MIN;
    let mut best_title = String::new();
    let mut distinct_main = 0usize;
    let mut seen_main: Vec<&str> = Vec::new();
    for (score, title) in candidates {
        if title.is_empty() || is_noise_window_title(title) {
            continue;
        }
        if *score >= 30 && !seen_main.iter().any(|t| t.eq_ignore_ascii_case(title)) {
            seen_main.push(title.as_str());
            distinct_main += 1;
        }
        if *score > best_score {
            best_score = *score;
            best_title.clone_from(title);
        }
    }
    if distinct_main > 1 && !best_title.is_empty() {
        format!("{best_title} (+{} 窗口)", distinct_main - 1)
    } else {
        best_title
    }
}

pub(crate) struct WindowCollection {
    pub titles: HashMap<u32, (String, bool)>,
    pub visible_pids: HashSet<u32>,
}

fn is_shell_host_window_class(cls_name: &str) -> bool {
    matches!(
        cls_name,
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "NotifyIconOverflowWindow"
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn is_foreground_app_window(
    is_visible: bool,
    is_cloaked: bool,
    ex_style: u32,
    has_owner: bool,
    width: i32,
    height: i32,
    title: &str,
    cls_name: &str,
) -> bool {
    if !is_visible || is_cloaked || width <= 0 || height <= 0 {
        return false;
    }
    if title.is_empty() || is_noise_window_title(title) {
        return false;
    }
    if is_shell_host_window_class(cls_name) || cls_name == "ApplicationFrameWindow" {
        return false;
    }
    if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
        return false;
    }
    !has_owner || (ex_style & WS_EX_APPWINDOW.0) != 0
}

pub(crate) fn collect_window_info() -> WindowCollection {
    struct EnumState {
        candidates: HashMap<u32, Vec<(i32, String)>>,
        hung: HashMap<u32, bool>,
        visible_pids: HashSet<u32>,
    }

    struct UwpChildCtx {
        parent_pid: u32,
        title: String,
        score: i32,
        state: *mut EnumState,
    }

    unsafe extern "system" fn enum_child_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam is a valid UwpChildCtx owned by enum_cb during synchronous EnumChildWindows.
        unsafe {
            let ctx = &*(lparam.0 as *const UwpChildCtx);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid > 4 && pid != ctx.parent_pid {
                let mut cls = [0u16; 64];
                let clen = GetClassNameW(hwnd, &mut cls) as usize;
                let cls_name = String::from_utf16_lossy(&cls[..clen.min(cls.len())]);
                if cls_name == "Windows.UI.Core.CoreWindow" {
                    let st = &mut *ctx.state;
                    st.visible_pids.insert(pid);
                    st.candidates
                        .entry(pid)
                        .or_default()
                        .push((ctx.score + 5, ctx.title.clone()));
                    return BOOL(0);
                }
            }
            BOOL(1)
        }
    }

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam is a valid pointer to EnumState owned by collect_window_info.
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                return BOOL(1);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid <= 4 {
                return BOOL(1);
            }
            let mut cloaked: u32 = 0;
            if DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&raw mut cloaked).cast(),
                size_of::<u32>() as u32,
            )
            .is_ok()
                && cloaked != 0
            {
                return BOOL(1);
            }
            let mut buf = [0u16; 256];
            let len = GetWindowTextW(hwnd, &mut buf) as usize;
            let title = if len > 0 {
                String::from_utf16_lossy(&buf[..len.min(buf.len())])
                    .trim()
                    .to_owned()
            } else {
                String::new()
            };
            let hung = IsHungAppWindow(hwnd).as_bool();
            let st = &mut *(lparam.0 as *mut EnumState);
            if hung {
                *st.hung.entry(pid).or_insert(false) = true;
            }
            if title.is_empty() || is_noise_window_title(&title) {
                return BOOL(1);
            }

            let owner = GetWindow(hwnd, GW_OWNER).ok();
            let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            let mut rc = RECT::default();
            let (win_w, win_h) = if GetWindowRect(hwnd, &mut rc).is_ok() {
                (rc.right - rc.left, rc.bottom - rc.top)
            } else {
                (0, 0)
            };
            let has_area = win_w > 100 && win_h > 100;

            let mut score = 10;
            if owner.is_none() {
                score += 20;
            }
            if (ex_style & WS_EX_TOOLWINDOW.0) == 0 {
                score += 20;
            }
            if has_area {
                score += 10;
            }

            st.candidates
                .entry(pid)
                .or_default()
                .push((score, title.clone()));

            let mut cls = [0u16; 64];
            let clen = GetClassNameW(hwnd, &mut cls) as usize;
            let cls_name = if clen > 0 {
                String::from_utf16_lossy(&cls[..clen.min(cls.len())])
            } else {
                String::new()
            };
            let is_app_frame = cls_name == "ApplicationFrameWindow";
            if is_foreground_app_window(
                true,
                false,
                ex_style,
                owner.is_some(),
                win_w,
                win_h,
                &title,
                &cls_name,
            ) {
                st.visible_pids.insert(pid);
            }
            if is_app_frame {
                let ctx = UwpChildCtx {
                    parent_pid: pid,
                    title,
                    score,
                    state: st as *mut EnumState,
                };
                let _ = EnumChildWindows(
                    Some(hwnd),
                    Some(enum_child_cb),
                    LPARAM(&ctx as *const _ as isize),
                );
            }
            BOOL(1)
        }
    }

    let mut state = EnumState {
        candidates: HashMap::new(),
        hung: HashMap::new(),
        visible_pids: HashSet::new(),
    };
    // SAFETY: enum_cb only writes to `state` during the synchronous EnumWindows call.
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut state as *mut _ as isize));
    }

    let mut titles = HashMap::new();
    for (pid, list) in state.candidates {
        let best = select_best_window_title(&list);
        let hung = state.hung.remove(&pid).unwrap_or(false);
        if !best.is_empty() || hung {
            titles.insert(pid, (best, hung));
        }
    }
    for (pid, hung) in state.hung {
        if hung {
            titles.entry(pid).or_insert((String::new(), true));
        }
    }
    WindowCollection {
        titles,
        visible_pids: state.visible_pids,
    }
}

#[cfg(test)]
mod tests;
