use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA};
use windows::Win32::Storage::FileSystem::DELETE;
use windows::Win32::System::Services::{
    CloseServiceHandle, ControlService, DeleteService, ENUM_SERVICE_STATUS_PROCESSW,
    EnumServicesStatusExW, OpenSCManagerW, OpenServiceW, QUERY_SERVICE_CONFIGW,
    QueryServiceConfig2W, QueryServiceConfigW, QueryServiceStatus, SC_ENUM_PROCESS_INFO, SC_HANDLE,
    SC_MANAGER_CONNECT, SC_MANAGER_ENUMERATE_SERVICE, SERVICE_AUTO_START, SERVICE_BOOT_START,
    SERVICE_CONFIG_DELAYED_AUTO_START_INFO, SERVICE_CONFIG_DESCRIPTION, SERVICE_CONTROL_STOP,
    SERVICE_DELAYED_AUTO_START_INFO, SERVICE_DEMAND_START, SERVICE_DESCRIPTIONW, SERVICE_DISABLED,
    SERVICE_PAUSED, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START,
    SERVICE_START_PENDING, SERVICE_STATE_ALL, SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE,
    SERVICE_STOP, SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_SYSTEM_START, SERVICE_WIN32,
    StartServiceW,
};
use windows::core::PCWSTR;

use crate::{CoreError, decode_utf16_nul, win32_error};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceStatus {
    Running,
    Stopped,
    Paused,
    StartPending,
    StopPending,
    Other(u32),
}

impl ServiceStatus {
    fn from_raw(state: SERVICE_STATUS_CURRENT_STATE) -> Self {
        match state {
            SERVICE_RUNNING => Self::Running,
            SERVICE_STOPPED => Self::Stopped,
            SERVICE_PAUSED => Self::Paused,
            SERVICE_START_PENDING => Self::StartPending,
            SERVICE_STOP_PENDING => Self::StopPending,
            other => Self::Other(other.0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceStartType {
    Auto,
    AutoDelayed,
    Manual,
    Disabled,
    Boot,
    System,
    Unknown,
}

impl ServiceStartType {
    fn from_raw(raw: u32, delayed: bool) -> Self {
        match raw {
            x if x == SERVICE_AUTO_START.0 => {
                if delayed {
                    Self::AutoDelayed
                } else {
                    Self::Auto
                }
            }
            x if x == SERVICE_DEMAND_START.0 => Self::Manual,
            x if x == SERVICE_DISABLED.0 => Self::Disabled,
            x if x == SERVICE_BOOT_START.0 => Self::Boot,
            x if x == SERVICE_SYSTEM_START.0 => Self::System,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ServiceInfo {
    pub name: String,
    pub display_name: String,
    pub pid: Option<u32>,
    pub status: ServiceStatus,
    pub start_type: ServiceStartType,
    pub description: String,
}

struct ScHandle(SC_HANDLE);
impl Drop for ScHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: self.0 is a valid SC_HANDLE owned by this wrapper.
            unsafe {
                let _ = CloseServiceHandle(self.0);
            }
        }
    }
}

fn read_wide_in_buffer(buffer: &[u8], ptr: *const u16) -> String {
    let Some(offset) = (ptr as usize).checked_sub(buffer.as_ptr() as usize) else {
        return String::new();
    };
    let Some(bytes) = buffer.get(offset..) else {
        return String::new();
    };
    let wide: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_ne_bytes([pair[0], pair[1]]))
        .take_while(|&ch| ch != 0)
        .collect();
    decode_utf16_nul(&wide)
}

pub fn list_services() -> Result<Vec<ServiceInfo>, CoreError> {
    // SAFETY: OpenSCManagerW opens local SCM for enumeration.
    let scm = ScHandle(
        unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ENUMERATE_SERVICE) }
            .map_err(win32_error)?,
    );

    let mut needed = 0u32;
    let mut count = 0u32;
    let mut resume = 0u32;
    // SAFETY: querying required buffer size with None buffer.
    let first = unsafe {
        EnumServicesStatusExW(
            scm.0,
            SC_ENUM_PROCESS_INFO,
            SERVICE_WIN32,
            SERVICE_STATE_ALL,
            None,
            &mut needed,
            &mut count,
            Some(&mut resume),
            PCWSTR::null(),
        )
    };
    if let Err(err) = first {
        let code = err.code().0 as u32 & 0xffff;
        if code != ERROR_MORE_DATA.0 && code != ERROR_INSUFFICIENT_BUFFER.0 {
            return Err(win32_error(err));
        }
    }

    let mut buffer = vec![0u8; needed.max(1) as usize];
    resume = 0;
    // SAFETY: buffer is writable for buffer.len() bytes.
    unsafe {
        EnumServicesStatusExW(
            scm.0,
            SC_ENUM_PROCESS_INFO,
            SERVICE_WIN32,
            SERVICE_STATE_ALL,
            Some(&mut buffer),
            &mut needed,
            &mut count,
            Some(&mut resume),
            PCWSTR::null(),
        )
    }
    .map_err(win32_error)?;

    let entry_size = size_of::<ENUM_SERVICE_STATUS_PROCESSW>();
    let total_bytes = (count as usize).saturating_mul(entry_size);
    let slice = buffer.get(..total_bytes).unwrap_or(&buffer);

    let mut config_buf = vec![0u8; 4096];
    let mut desc_buf = vec![0u8; 4096];
    let mut services = Vec::with_capacity(count as usize);

    for chunk in slice.chunks_exact(entry_size) {
        // SAFETY: chunk has exact size of ENUM_SERVICE_STATUS_PROCESSW.
        let entry = unsafe {
            chunk
                .as_ptr()
                .cast::<ENUM_SERVICE_STATUS_PROCESSW>()
                .read_unaligned()
        };
        let name = read_wide_in_buffer(&buffer, entry.lpServiceName.0);
        let display_name = read_wide_in_buffer(&buffer, entry.lpDisplayName.0);
        let pid = (entry.ServiceStatusProcess.dwProcessId != 0)
            .then_some(entry.ServiceStatusProcess.dwProcessId);
        let status = ServiceStatus::from_raw(entry.ServiceStatusProcess.dwCurrentState);
        let (start_type, description) =
            query_service_meta(scm.0, &name, &mut config_buf, &mut desc_buf);

        services.push(ServiceInfo {
            name,
            display_name,
            pid,
            status,
            start_type,
            description,
        });
    }

    services.sort_by(|a, b| {
        let a_run = matches!(a.status, ServiceStatus::Running);
        let b_run = matches!(b.status, ServiceStatus::Running);
        b_run
            .cmp(&a_run)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(services)
}

fn query_service_buffer(
    buffer: &mut Vec<u8>,
    mut query: impl FnMut(&mut [u8], &mut u32) -> windows::core::Result<()>,
) -> windows::core::Result<&[u8]> {
    let mut needed = 0;
    let mut result = query(buffer, &mut needed);
    if result
        .as_ref()
        .is_err_and(|e| e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult())
        && needed as usize > buffer.len()
    {
        buffer.resize(needed as usize, 0);
        result = query(buffer, &mut needed);
    }
    result?;
    Ok(buffer)
}

fn query_service_meta(
    scm: SC_HANDLE,
    name: &str,
    config_buf: &mut Vec<u8>,
    desc_buf: &mut Vec<u8>,
) -> (ServiceStartType, String) {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: wide is NUL-terminated; requesting read-only query config rights.
    let svc = match unsafe { OpenServiceW(scm, PCWSTR(wide.as_ptr()), SERVICE_QUERY_CONFIG) } {
        Ok(svc) => ScHandle(svc),
        Err(_) => return (ServiceStartType::Unknown, String::new()),
    };

    let config = query_service_buffer(config_buf, |buffer, needed| {
        // SAFETY: svc is live; the writable buffer and its byte length agree.
        unsafe {
            QueryServiceConfigW(
                svc.0,
                Some(buffer.as_mut_ptr().cast()),
                buffer.len() as u32,
                needed,
            )
        }
    });
    let mut start_type = ServiceStartType::Unknown;
    if let Ok(config) = config
        && config.len() >= size_of::<QUERY_SERVICE_CONFIGW>()
    {
        // SAFETY: The successful query returned a complete config header; no alignment is assumed.
        let cfg = unsafe {
            config
                .as_ptr()
                .cast::<QUERY_SERVICE_CONFIGW>()
                .read_unaligned()
        };
        let mut delayed = false;
        if cfg.dwStartType == SERVICE_AUTO_START {
            let mut dinfo = SERVICE_DELAYED_AUTO_START_INFO::default();
            let mut dneed = 0u32;
            // SAFETY: dinfo is writable for its exact size.
            if unsafe {
                QueryServiceConfig2W(
                    svc.0,
                    SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
                    Some(std::slice::from_raw_parts_mut(
                        (&mut dinfo as *mut SERVICE_DELAYED_AUTO_START_INFO).cast::<u8>(),
                        size_of::<SERVICE_DELAYED_AUTO_START_INFO>(),
                    )),
                    &mut dneed,
                )
            }
            .is_ok()
            {
                delayed = dinfo.fDelayedAutostart.as_bool();
            }
        }
        start_type = ServiceStartType::from_raw(cfg.dwStartType.0, delayed);
    }

    let description = query_service_buffer(desc_buf, |buffer, needed| {
        // SAFETY: svc is live; buffer is writable for its full length.
        unsafe { QueryServiceConfig2W(svc.0, SERVICE_CONFIG_DESCRIPTION, Some(buffer), needed) }
    });
    let description = if let Ok(buffer) = description
        && buffer.len() >= size_of::<SERVICE_DESCRIPTIONW>()
    {
        // SAFETY: Only a successful query exposes the complete description header.
        let desc = unsafe {
            buffer
                .as_ptr()
                .cast::<SERVICE_DESCRIPTIONW>()
                .read_unaligned()
        };
        read_wide_in_buffer(buffer, desc.lpDescription.0)
    } else {
        String::new()
    };

    (start_type, description)
}

pub fn start_service(name: &str) -> Result<(), CoreError> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: OpenSCManagerW opens local SCM for connecting to services.
    let scm = ScHandle(
        unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
            .map_err(win32_error)?,
    );
    // SAFETY: wide is NUL-terminated.
    let svc = ScHandle(
        unsafe { OpenServiceW(scm.0, PCWSTR(wide.as_ptr()), SERVICE_START) }
            .map_err(win32_error)?,
    );
    // SAFETY: svc is open with SERVICE_START.
    unsafe { StartServiceW(svc.0, None) }.map_err(win32_error)
}

pub fn stop_service(name: &str) -> Result<(), CoreError> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: OpenSCManagerW opens local SCM for connecting to services.
    let scm = ScHandle(
        unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
            .map_err(win32_error)?,
    );
    // SAFETY: wide is NUL-terminated.
    let svc = ScHandle(
        unsafe {
            OpenServiceW(
                scm.0,
                PCWSTR(wide.as_ptr()),
                SERVICE_STOP | SERVICE_QUERY_STATUS,
            )
        }
        .map_err(win32_error)?,
    );
    let mut status = SERVICE_STATUS::default();
    // SAFETY: svc is open with SERVICE_STOP and status is writable.
    unsafe { ControlService(svc.0, SERVICE_CONTROL_STOP, &mut status) }.map_err(win32_error)
}

pub fn restart_service(name: &str) -> Result<(), CoreError> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: OpenSCManagerW opens local SCM for connecting to services.
    let scm = ScHandle(
        unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
            .map_err(win32_error)?,
    );
    // SAFETY: wide is NUL-terminated.
    let svc = ScHandle(
        unsafe {
            OpenServiceW(
                scm.0,
                PCWSTR(wide.as_ptr()),
                SERVICE_START | SERVICE_STOP | SERVICE_QUERY_STATUS,
            )
        }
        .map_err(win32_error)?,
    );
    let mut status = SERVICE_STATUS::default();
    // SAFETY: svc has SERVICE_STOP; ignore if already stopped.
    let _ = unsafe { ControlService(svc.0, SERVICE_CONTROL_STOP, &mut status) };

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        // SAFETY: svc has SERVICE_QUERY_STATUS; status is writable.
        if unsafe { windows::Win32::System::Services::QueryServiceStatus(svc.0, &mut status) }
            .is_err()
        {
            break;
        }
        if status.dwCurrentState == SERVICE_STOPPED {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }

    // SAFETY: svc has SERVICE_START.
    unsafe { StartServiceW(svc.0, None) }.map_err(win32_error)
}

/// Stops the service if active, then marks it for deletion from SCM.
pub fn delete_service(name: &str) -> Result<(), CoreError> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: OpenSCManagerW opens local SCM for connecting to services.
    let scm = ScHandle(
        unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
            .map_err(win32_error)?,
    );
    // SAFETY: wide is NUL-terminated.
    let svc = ScHandle(
        unsafe {
            OpenServiceW(
                scm.0,
                PCWSTR(wide.as_ptr()),
                SERVICE_STOP | SERVICE_QUERY_STATUS | DELETE.0,
            )
        }
        .map_err(win32_error)?,
    );
    let mut status = SERVICE_STATUS::default();
    // SAFETY: svc has SERVICE_QUERY_STATUS; status is writable.
    if unsafe { QueryServiceStatus(svc.0, &mut status) }.is_ok()
        && status.dwCurrentState != SERVICE_STOPPED
    {
        // SAFETY: svc has SERVICE_STOP; best-effort stop before deletion.
        let _ = unsafe { ControlService(svc.0, SERVICE_CONTROL_STOP, &mut status) };
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            // SAFETY: svc has SERVICE_QUERY_STATUS; status is writable.
            if unsafe { QueryServiceStatus(svc.0, &mut status) }.is_err()
                || status.dwCurrentState == SERVICE_STOPPED
            {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
    // SAFETY: svc is open with DELETE access right.
    unsafe { DeleteService(svc.0) }.map_err(win32_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_queries_never_expose_reused_or_reallocated_buffers() {
        use windows::Win32::Foundation::ERROR_ACCESS_DENIED;
        let mut buffer = vec![0xff; 8];
        let mut calls = 0;
        let result = query_service_buffer(&mut buffer, |_, needed| {
            calls += 1;
            *needed = 8192;
            Err(if calls == 1 {
                ERROR_INSUFFICIENT_BUFFER
            } else {
                ERROR_ACCESS_DENIED
            }
            .into())
        });
        assert!(result.is_err());
        assert_eq!(calls, 2);
        assert_eq!(buffer.len(), 8192);

        let result = query_service_buffer(&mut buffer, |_, _| Err(ERROR_ACCESS_DENIED.into()));
        assert!(result.is_err());
        let result = query_service_buffer(&mut buffer, |bytes, _| {
            bytes.fill(0);
            Ok(())
        });
        assert!(result.unwrap().iter().all(|&byte| byte == 0));
    }

    #[test]
    fn service_query_retries_only_once_for_a_growing_buffer() {
        let mut buffer = vec![0; 8];
        let mut calls = 0;
        let result = query_service_buffer(&mut buffer, |bytes, needed| {
            calls += 1;
            *needed = bytes.len() as u32 + 8;
            Err(ERROR_INSUFFICIENT_BUFFER.into())
        });
        assert!(result.is_err());
        assert_eq!(calls, 2);
    }

    #[test]
    fn service_strings_stay_inside_the_current_buffer() {
        let bytes = [b'A', 0, 0, 0, b'B', 0];
        assert_eq!(read_wide_in_buffer(&bytes, bytes.as_ptr().cast()), "A");
        assert!(read_wide_in_buffer(&bytes, std::ptr::null()).is_empty());
        assert!(read_wide_in_buffer(&bytes, std::ptr::dangling()).is_empty());
        assert!(
            read_wide_in_buffer(&bytes, bytes.as_ptr().wrapping_add(bytes.len()).cast()).is_empty()
        );
    }

    #[test]
    fn service_status_and_start_type_map_correctly() {
        assert_eq!(
            ServiceStatus::from_raw(SERVICE_RUNNING),
            ServiceStatus::Running
        );
        assert_eq!(
            ServiceStatus::from_raw(SERVICE_STOPPED),
            ServiceStatus::Stopped
        );
        assert_eq!(
            ServiceStartType::from_raw(SERVICE_AUTO_START.0, false),
            ServiceStartType::Auto
        );
        assert_eq!(
            ServiceStartType::from_raw(SERVICE_AUTO_START.0, true),
            ServiceStartType::AutoDelayed
        );
        assert_eq!(
            ServiceStartType::from_raw(SERVICE_DEMAND_START.0, false),
            ServiceStartType::Manual
        );
        assert_eq!(
            ServiceStartType::from_raw(SERVICE_DISABLED.0, false),
            ServiceStartType::Disabled
        );
    }

    #[test]
    fn list_services_returns_local_windows_services() -> Result<(), CoreError> {
        let services = list_services()?;
        assert!(!services.is_empty());
        assert!(services.iter().any(|s| !s.name.is_empty()));
        Ok(())
    }
}
