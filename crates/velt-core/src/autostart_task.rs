//! Current-user, full-path-owned elevated logon task. No shell or stored credentials.

use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::{Component, Path, Prefix};

use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_INVALID_DATA,
    ERROR_INVALID_PARAMETER, ERROR_PATH_NOT_FOUND, HANDLE, HLOCAL, LocalFree, RPC_E_CHANGED_MODE,
};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenUser,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::System::TaskScheduler::{
    IExecAction, ILogonTrigger, IRegisteredTask, ITaskDefinition, ITaskFolder, ITaskService,
    TASK_ACTION_EXEC, TASK_CREATE, TASK_INSTANCES_IGNORE_NEW, TASK_LOGON_INTERACTIVE_TOKEN,
    TASK_RUNLEVEL_HIGHEST, TASK_TRIGGER_LOGON, TaskScheduler,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, Interface, PWSTR, Result};

const TASK_NAME: &str = "VeltElevatedAutostart";
const ARGUMENTS: &str = "--no-elevate";

fn validate_executable(path: &Path) -> Result<()> {
    let units: Vec<u16> = path.as_os_str().encode_wide().collect();
    if !path.is_absolute()
        || units.iter().any(|c| [0, 10, 13, 34].contains(c))
        || path.components().any(|c| matches!(c, Component::ParentDir))
        || !matches!(path.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::UNC(_, _)))
        || !path
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("velt.exe"))
        || path.to_str().is_none()
    {
        return Err(ERROR_INVALID_PARAMETER.into());
    }
    Ok(())
}

struct ComApartment(bool);
impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Balances this thread's successful CoInitializeEx after all COM interfaces drop.
            unsafe { CoUninitialize() };
        }
    }
}

fn current_user_sid(require_elevated: bool) -> Result<BSTR> {
    let mut token = HANDLE::default();
    // SAFETY: The current process is live; token receives a uniquely owned query handle.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }?;
    // SAFETY: OpenProcessToken transferred ownership of the successful handle.
    let _token = unsafe { OwnedHandle::from_raw_handle(token.0) };
    if require_elevated {
        let mut elevation = TOKEN_ELEVATION::default();
        let mut size = 0;
        // SAFETY: The token has query access; elevation is writable with its exact ABI size.
        unsafe {
            GetTokenInformation(
                token,
                TokenElevation,
                Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut size,
            )
        }?;
        if elevation.TokenIsElevated == 0 {
            return Err(ERROR_ACCESS_DENIED.into());
        }
    }
    let mut needed = 0;
    // SAFETY: Null storage requests the required TokenUser buffer size.
    let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut needed) };
    if (needed as usize) < size_of::<TOKEN_USER>() {
        return Err(ERROR_INVALID_DATA.into());
    }
    let mut buffer = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
    // SAFETY: The usize buffer is aligned for TOKEN_USER and has at least needed writable bytes.
    unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
    }?;
    // SAFETY: Successful TokenUser query initialized the aligned structure and its in-buffer SID.
    let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
    let mut sid = PWSTR::null();
    // SAFETY: The SID remains live in buffer; the API allocates the terminated output string.
    unsafe { ConvertSidToStringSidW(user.User.Sid, &mut sid) }?;
    // SAFETY: sid is the terminated allocation returned by ConvertSidToStringSidW.
    let result = unsafe { sid.to_string() };
    // SAFETY: ConvertSidToStringSidW transfers a LocalAlloc string freed exactly once.
    unsafe { LocalFree(Some(HLOCAL(sid.0.cast()))) };
    result
        .map(BSTR::from)
        .map_err(|_| ERROR_INVALID_DATA.into())
}

fn with_scheduler<T>(
    require_elevated: bool,
    f: impl FnOnce(&ITaskService, &ITaskFolder, &BSTR) -> Result<T>,
) -> Result<T> {
    // SAFETY: Initializes COM on the calling thread; an existing apartment is also supported.
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if hr.is_err() && hr != RPC_E_CHANGED_MODE {
        return Err(hr.into());
    }
    let _apartment = ComApartment(hr.is_ok());
    let sid = current_user_sid(require_elevated)?;
    // SAFETY: Creates the local Task Scheduler service in the initialized apartment.
    let service: ITaskService =
        unsafe { CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER) }?;
    let empty = VARIANT::default();
    // SAFETY: Live COM interface and empty variants select the local service and current token.
    unsafe { service.Connect(&empty, &empty, &empty, &empty) }?;
    // SAFETY: The service is connected; the root folder BSTR lives through the call.
    let folder = unsafe { service.GetFolder(&BSTR::from("\\")) }?;
    f(&service, &folder, &sid)
}

fn get_task(folder: &ITaskFolder) -> Result<Option<IRegisteredTask>> {
    // SAFETY: folder is a connected local COM interface; name is a live BSTR.
    match unsafe { folder.GetTask(&BSTR::from(TASK_NAME)) } {
        Ok(task) => Ok(Some(task)),
        Err(e)
            if e.code() == ERROR_FILE_NOT_FOUND.to_hresult()
                || e.code() == ERROR_PATH_NOT_FOUND.to_hresult() =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

fn binding_matches(path: &str, args: &str, user: &str, expected: &Path, sid: &str) -> bool {
    validate_executable(Path::new(path)).is_ok()
        && path.to_lowercase() == expected.to_string_lossy().to_lowercase()
        && args == ARGUMENTS
        && user == sid
}

fn owns_definition(def: &ITaskDefinition, exe: &Path, sid: &BSTR) -> Result<bool> {
    // SAFETY: All interfaces originate from this task; out parameters are initialized writable values.
    unsafe {
        let actions = def.Actions()?;
        let mut count = 0;
        actions.Count(&mut count)?;
        if count != 1 {
            return Ok(false);
        }
        let action = actions.get_Item(1)?;
        let mut kind = Default::default();
        action.Type(&mut kind)?;
        if kind != TASK_ACTION_EXEC {
            return Ok(false);
        }
        let exec: IExecAction = action.cast()?;
        let mut path = BSTR::new();
        let mut args = BSTR::new();
        let mut user = BSTR::new();
        exec.Path(&mut path)?;
        exec.Arguments(&mut args)?;
        def.Principal()?.UserId(&mut user)?;
        Ok(binding_matches(
            &path.to_string(),
            &args.to_string(),
            &user.to_string(),
            exe,
            &sid.to_string(),
        ))
    }
}

fn configuration_matches(def: &ITaskDefinition, sid: &BSTR) -> Result<bool> {
    // SAFETY: Live COM interfaces populate typed stack outputs; collections are indexed only after Count.
    unsafe {
        let principal = def.Principal()?;
        let mut level = Default::default();
        let mut logon = Default::default();
        principal.RunLevel(&mut level)?;
        principal.LogonType(&mut logon)?;
        let triggers = def.Triggers()?;
        let mut count = 0;
        triggers.Count(&mut count)?;
        if count != 1 || level != TASK_RUNLEVEL_HIGHEST || logon != TASK_LOGON_INTERACTIVE_TOKEN {
            return Ok(false);
        }
        let trigger = triggers.get_Item(1)?;
        let mut kind = Default::default();
        let mut enabled = Default::default();
        trigger.Type(&mut kind)?;
        trigger.Enabled(&mut enabled)?;
        if kind != TASK_TRIGGER_LOGON || !enabled.as_bool() {
            return Ok(false);
        }
        let trigger: ILogonTrigger = trigger.cast()?;
        let mut user = BSTR::new();
        trigger.UserId(&mut user)?;
        let settings = def.Settings()?;
        let mut disallow_battery = Default::default();
        let mut stop_battery = Default::default();
        settings.DisallowStartIfOnBatteries(&mut disallow_battery)?;
        settings.StopIfGoingOnBatteries(&mut stop_battery)?;
        Ok(user == *sid && !disallow_battery.as_bool() && !stop_battery.as_bool())
    }
}

/// Queries only this executable's task for the current user; never changes the host.
pub fn is_enabled(exe: &Path) -> Result<bool> {
    validate_executable(exe)?;
    with_scheduler(false, |_, folder, sid| {
        let Some(task) = get_task(folder)? else {
            return Ok(false);
        };
        // SAFETY: task is a live interface returned by the connected scheduler.
        let def = unsafe { task.Definition() }?;
        if !owns_definition(&def, exe, sid)? || !configuration_matches(&def, sid)? {
            return Ok(false);
        }
        // SAFETY: task remains live for the property query.
        Ok(unsafe { task.Enabled() }?.as_bool())
    })
}

/// Registers ONLOGON / HighestAvailable with the current user's interactive token.
/// Existing tasks owned by another installation or user are never overwritten.
pub fn enable(exe: &Path) -> Result<()> {
    validate_executable(exe)?;
    with_scheduler(true, |service, folder, sid| {
        if let Some(task) = get_task(folder)? {
            // SAFETY: task is live and returns an owned definition interface.
            let def = unsafe { task.Definition() }?;
            if !owns_definition(&def, exe, sid)? {
                return Err(ERROR_ALREADY_EXISTS.into());
            }
            if !configuration_matches(&def, sid)? {
                return Err(ERROR_INVALID_DATA.into());
            }
            // SAFETY: Only the full-path-owned task is enabled.
            return unsafe { task.SetEnabled(true.into()) };
        }
        // SAFETY: Connected interfaces and live BSTR/VARIANT arguments; no borrowed pointers escape.
        unsafe {
            let def = service.NewTask(0)?;
            let principal = def.Principal()?;
            principal.SetUserId(sid)?;
            principal.SetLogonType(TASK_LOGON_INTERACTIVE_TOKEN)?;
            principal.SetRunLevel(TASK_RUNLEVEL_HIGHEST)?;
            let trigger = def.Triggers()?.Create(TASK_TRIGGER_LOGON)?;
            trigger.SetEnabled(true.into())?;
            let logon: ILogonTrigger = trigger.cast()?;
            logon.SetUserId(sid)?;
            let settings = def.Settings()?;
            settings.SetEnabled(true.into())?;
            settings.SetDisallowStartIfOnBatteries(false.into())?;
            settings.SetStopIfGoingOnBatteries(false.into())?;
            settings.SetRunOnlyIfIdle(false.into())?;
            settings.SetRunOnlyIfNetworkAvailable(false.into())?;
            settings.SetExecutionTimeLimit(&BSTR::from("PT0S"))?;
            settings.SetMultipleInstances(TASK_INSTANCES_IGNORE_NEW)?;
            let exec: IExecAction = def.Actions()?.Create(TASK_ACTION_EXEC)?.cast()?;
            exec.SetPath(&BSTR::from(exe.to_string_lossy().as_ref()))?;
            exec.SetArguments(&BSTR::from(ARGUMENTS))?;
            let empty = VARIANT::default();
            folder.RegisterTaskDefinition(
                &BSTR::from(TASK_NAME),
                &def,
                TASK_CREATE.0,
                &VARIANT::from(sid.clone()),
                &empty,
                TASK_LOGON_INTERACTIVE_TOKEN,
                &empty,
            )?;
        }
        Ok(())
    })
}

/// Re-reads the task and removes it only if its complete executable path and user match.
pub fn remove(exe: &Path) -> Result<()> {
    validate_executable(exe)?;
    with_scheduler(false, |_, folder, sid| {
        let Some(task) = get_task(folder)? else {
            return Ok(());
        };
        // SAFETY: The task is live; ownership is verified immediately before deletion.
        let def = unsafe { task.Definition() }?;
        if owns_definition(&def, exe, sid)? {
            // SAFETY: Only the task just verified for this installation and current SID is removed.
            unsafe { folder.DeleteTask(&BSTR::from(TASK_NAME), 0) }?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_absolute_executable_without_command_line_syntax() {
        for path in [
            "velt.exe",
            "C:velt.exe",
            r"\Apps\velt.exe",
            r"C:\Apps\..\velt.exe",
            r"C:\Apps\other.exe",
            "C:\\Apps\\bad\"\\velt.exe",
            "C:\\Apps\\bad\0\\velt.exe",
            "C:\\Apps\\bad\r\n\\velt.exe",
            r"\\?\C:\Apps\velt.exe",
        ] {
            assert!(validate_executable(Path::new(path)).is_err(), "{path:?}");
        }
        for path in [
            r"C:\Program Files\Velt\velt.exe",
            r"\\server\share\Velt\velt.exe",
            r"C:\工具 & 监控\velt.exe",
        ] {
            assert!(validate_executable(Path::new(path)).is_ok(), "{path}");
        }
    }

    #[test]
    fn task_binding_requires_full_path_arguments_and_current_user() {
        let exe = Path::new(r"C:\Apps\Velt\velt.exe");
        assert!(binding_matches(
            r"c:\apps\velt\VELT.EXE",
            ARGUMENTS,
            "S-1-5-21-1",
            exe,
            "S-1-5-21-1"
        ));
        for (path, args, user) in [
            (r"D:\Apps\Velt\velt.exe", ARGUMENTS, "S-1-5-21-1"),
            (r"C:\Apps\Velt\velt.exe", "--other", "S-1-5-21-1"),
            (r"C:\Apps\Velt\velt.exe", ARGUMENTS, "S-1-5-21-2"),
            (r#""C:\Apps\Velt\velt.exe""#, ARGUMENTS, "S-1-5-21-1"),
        ] {
            assert!(!binding_matches(path, args, user, exe, "S-1-5-21-1"));
        }
    }
}
