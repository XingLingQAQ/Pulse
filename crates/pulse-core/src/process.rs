use std::collections::{HashMap, HashSet};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows::Win32::Foundation::{ERROR_INVALID_DATA, ERROR_INVALID_PARAMETER, HANDLE};
use windows::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, GetPriorityClass,
    GetProcessAffinityMask, HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
    OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_CREATION_FLAGS, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION, PROCESS_SUSPEND_RESUME,
    QueryFullProcessImageNameW, REALTIME_PRIORITY_CLASS, SetPriorityClass, SetProcessAffinityMask,
};
use windows::core::PWSTR;

use crate::{CoreError, ProcessSample, nt, terminate_process, win32_error};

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

#[derive(Debug, Clone)]
pub struct ProcessDetail {
    pub pid: u32,
    pub exe_path: String,
    pub command_line: String,
    pub affinity_mask: usize,
    pub system_affinity_mask: usize,
    pub priority_class: PriorityClass,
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

pub fn inspect_process(pid: u32) -> Result<ProcessDetail, CoreError> {
    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let handle = HANDLE(process.as_raw_handle());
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
    })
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

#[cfg(test)]
mod tests;
