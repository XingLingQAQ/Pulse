use std::ffi::c_void;

use windows::Win32::System::RemoteDesktop::{
    WTS_CONNECTSTATE_CLASS, WTS_CURRENT_SERVER_HANDLE, WTS_SESSION_INFOW, WTSActive, WTSConnected,
    WTSDisconnectSession, WTSDisconnected, WTSDomainName, WTSEnumerateSessionsW, WTSFreeMemory,
    WTSIdle, WTSListen, WTSLogoffSession, WTSQuerySessionInformationW, WTSUserName,
};
use windows::core::PWSTR;

use crate::{CoreError, decode_utf16_nul, win32_error};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    Active,
    Connected,
    Disconnected,
    Idle,
    Listen,
    Other(i32),
}

impl SessionState {
    fn from_raw(state: WTS_CONNECTSTATE_CLASS) -> Self {
        if state == WTSActive {
            Self::Active
        } else if state == WTSConnected {
            Self::Connected
        } else if state == WTSDisconnected {
            Self::Disconnected
        } else if state == WTSIdle {
            Self::Idle
        } else if state == WTSListen {
            Self::Listen
        } else {
            Self::Other(state.0)
        }
    }
}

#[derive(Debug, Clone)]
pub struct UserSession {
    pub session_id: u32,
    pub username: String,
    pub domain: String,
    pub session_name: String,
    pub state: SessionState,
}

struct WtsMemory(*mut c_void);
impl Drop for WtsMemory {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: self.0 was allocated by a WTS API call and must be freed via WTSFreeMemory.
            unsafe {
                WTSFreeMemory(self.0);
            }
        }
    }
}

fn read_wide_ptr(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    // SAFETY: WTS strings are NUL-terminated UTF-16 buffers.
    unsafe {
        while *ptr.add(len) != 0 && len < 1024 {
            len += 1;
        }
        decode_utf16_nul(std::slice::from_raw_parts(ptr, len))
    }
}

fn query_session_string(
    session_id: u32,
    class: windows::Win32::System::RemoteDesktop::WTS_INFO_CLASS,
) -> String {
    let mut ptr = PWSTR::null();
    let mut bytes = 0u32;
    // SAFETY: WTSQuerySessionInformationW allocates a NUL-terminated UTF-16 buffer returned in ptr.
    let ok = unsafe {
        WTSQuerySessionInformationW(
            Some(WTS_CURRENT_SERVER_HANDLE),
            session_id,
            class,
            &mut ptr,
            &mut bytes,
        )
    };
    if ok.is_err() || ptr.is_null() {
        return String::new();
    }
    let _guard = WtsMemory(ptr.0.cast::<c_void>());
    let units = (bytes as usize) / 2;
    if units == 0 {
        return String::new();
    }
    // SAFETY: ptr is valid for `units` u16 elements per WTSQuerySessionInformationW.
    let slice = unsafe { std::slice::from_raw_parts(ptr.0, units) };
    decode_utf16_nul(slice)
}

pub fn list_user_sessions() -> Result<Vec<UserSession>, CoreError> {
    let mut ptr: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: WTSEnumerateSessionsW allocates an array of WTS_SESSION_INFOW in ptr.
    unsafe { WTSEnumerateSessionsW(Some(WTS_CURRENT_SERVER_HANDLE), 0, 1, &mut ptr, &mut count) }
        .map_err(win32_error)?;
    let _guard = WtsMemory(ptr.cast::<c_void>());
    if ptr.is_null() || count == 0 {
        return Ok(Vec::new());
    }
    // SAFETY: ptr is valid for `count` WTS_SESSION_INFOW elements.
    let infos = unsafe { std::slice::from_raw_parts(ptr, count as usize) };
    let mut sessions = Vec::new();
    for info in infos {
        let username = query_session_string(info.SessionId, WTSUserName);
        if username.is_empty() {
            continue;
        }
        let domain = query_session_string(info.SessionId, WTSDomainName);
        let session_name = read_wide_ptr(info.pWinStationName.0);
        sessions.push(UserSession {
            session_id: info.SessionId,
            username,
            domain,
            session_name,
            state: SessionState::from_raw(info.State),
        });
    }
    Ok(sessions)
}

pub fn disconnect_session(session_id: u32) -> Result<(), CoreError> {
    // SAFETY: WTSDisconnectSession disconnects the specified local WTS session.
    unsafe { WTSDisconnectSession(Some(WTS_CURRENT_SERVER_HANDLE), session_id, false) }
        .map_err(win32_error)
}

pub fn logoff_session(session_id: u32) -> Result<(), CoreError> {
    // SAFETY: WTSLogoffSession logs off the specified local WTS session.
    unsafe { WTSLogoffSession(Some(WTS_CURRENT_SERVER_HANDLE), session_id, false) }
        .map_err(win32_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_state_maps_correctly() {
        assert_eq!(SessionState::from_raw(WTSActive), SessionState::Active);
        assert_eq!(
            SessionState::from_raw(WTSDisconnected),
            SessionState::Disconnected
        );
        assert_eq!(
            SessionState::from_raw(WTSConnected),
            SessionState::Connected
        );
    }

    #[test]
    fn list_user_sessions_succeeds_read_only() -> Result<(), CoreError> {
        let sessions = list_user_sessions()?;
        for s in &sessions {
            assert!(!s.username.is_empty());
        }
        Ok(())
    }
}
