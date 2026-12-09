//! WTS session enumeration and login-bound actions.

use std::ffi::c_void;

use windows::Win32::System::RemoteDesktop::{
    WTS_CONNECTSTATE_CLASS, WTS_CURRENT_SERVER_HANDLE, WTS_SESSION_INFOW, WTSActive, WTSConnected,
    WTSDisconnectSession, WTSDisconnected, WTSEnumerateSessionsW, WTSFreeMemory, WTSINFOW, WTSIdle,
    WTSListen, WTSLogoffSession, WTSQuerySessionInformationW, WTSSessionInfo,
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
    pub logon_time: i64,
}

impl UserSession {
    /// Unknown logon times cannot authorize a destructive action.
    pub fn same_login(&self, other: &Self) -> bool {
        self.logon_time > 0
            && self.session_id == other.session_id
            && self.logon_time == other.logon_time
            && self.username == other.username
            && self.domain == other.domain
    }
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

fn query_login(session_id: u32) -> Result<UserSession, CoreError> {
    let mut ptr = PWSTR::null();
    let mut bytes = 0u32;
    // SAFETY: WTS allocates the requested info buffer and writes its size to bytes.
    unsafe {
        WTSQuerySessionInformationW(
            Some(WTS_CURRENT_SERVER_HANDLE),
            session_id,
            WTSSessionInfo,
            &mut ptr,
            &mut bytes,
        )
    }
    .map_err(win32_error)?;
    let _guard = WtsMemory(ptr.0.cast::<c_void>());
    if ptr.is_null() || (bytes as usize) < size_of::<WTSINFOW>() {
        return Err(CoreError::NotFound);
    }
    // SAFETY: The WTS-owned buffer contains at least one WTSINFOW and remains live under _guard.
    let info = unsafe { ptr.0.cast::<WTSINFOW>().read_unaligned() };
    Ok(UserSession {
        session_id: info.SessionId,
        username: decode_utf16_nul(&info.UserName),
        domain: decode_utf16_nul(&info.Domain),
        session_name: decode_utf16_nul(&info.WinStationName),
        state: SessionState::from_raw(info.State),
        logon_time: info.LogonTime,
    })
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
        if let Ok(session) = query_login(info.SessionId)
            && !session.username.is_empty()
        {
            sessions.push(session);
        }
    }
    Ok(sessions)
}

pub fn disconnect_session(session_id: u32) -> Result<(), CoreError> {
    // SAFETY: WTSDisconnectSession disconnects the specified local WTS session.
    unsafe { WTSDisconnectSession(Some(WTS_CURRENT_SERVER_HANDLE), session_id, false) }
        .map_err(win32_error)
}

/// Rechecks the confirmed login immediately before requesting logoff.
pub fn logoff_session_for_instance(expected: &UserSession) -> Result<(), CoreError> {
    let current = query_login(expected.session_id)?;
    if !expected.same_login(&current) {
        return Err(CoreError::NotFound);
    }
    logoff_session(expected.session_id)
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
    fn login_identity_rejects_reused_ids_and_unknown_logons() {
        let original = UserSession {
            session_id: 7,
            username: "Example".into(),
            domain: "HOST".into(),
            session_name: "Console".into(),
            state: SessionState::Active,
            logon_time: 100,
        };
        assert!(original.same_login(&original));
        for changed in [
            UserSession {
                username: "Other".into(),
                ..original.clone()
            },
            UserSession {
                domain: "Other".into(),
                ..original.clone()
            },
            UserSession {
                logon_time: 200,
                ..original.clone()
            },
            UserSession {
                logon_time: 0,
                ..original.clone()
            },
            UserSession {
                session_id: 8,
                ..original.clone()
            },
        ] {
            assert!(!original.same_login(&changed));
        }
    }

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
