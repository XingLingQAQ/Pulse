use std::ffi::c_void;

use crate::{CoreError, decode_utf16_nul, inspect_process_threads};

#[derive(Debug, Clone)]
pub struct WaitChainNode {
    pub tid: u32,
    pub object_type: &'static str,
    pub object_status: &'static str,
    pub object_name: String,
    pub is_deadlock: bool,
}

#[derive(Debug, Clone)]
pub struct WaitChainReport {
    pub pid: u32,
    pub is_deadlock: bool,
    pub nodes: Vec<WaitChainNode>,
    pub summary: String,
}

const WCT_SYNC_OPEN_FLAG: u32 = 0;
const WCT_OUT_OF_PROC_FLAG: u32 = 1;
const WCT_OUT_OF_PROC_COM_FLAG: u32 = 2;
const WCT_OUT_OF_PROC_CS_FLAG: u32 = 4;

#[repr(C)]
#[derive(Clone, Copy)]
struct WaitChainLockObject {
    object_name: [u16; 128],
    timeout: i64,
    alertable: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WaitChainThreadObject {
    process_id: u32,
    thread_id: u32,
    wait_time: u32,
    context_switches: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
union WaitChainObjectUnion {
    lock_object: WaitChainLockObject,
    thread_object: WaitChainThreadObject,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WaitChainNodeInfo {
    object_type: u32,
    object_status: u32,
    union_data: WaitChainObjectUnion,
}

impl Default for WaitChainNodeInfo {
    fn default() -> Self {
        // SAFETY: zero-initialized WaitChainNodeInfo is valid for output buffer.
        unsafe { std::mem::zeroed() }
    }
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn OpenThreadWaitChainSession(flags: u32, callback: *const c_void) -> *mut c_void;
    fn CloseThreadWaitChainSession(wct_handle: *mut c_void);
    fn GetThreadWaitChain(
        wct_handle: *mut c_void,
        context: usize,
        flags: u32,
        thread_id: u32,
        node_count: *mut u32,
        node_info_array: *mut WaitChainNodeInfo,
        is_cycle: *mut i32,
    ) -> i32;
}

struct WctSession(*mut c_void);
impl Drop for WctSession {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: self.0 was opened by OpenThreadWaitChainSession.
            unsafe {
                CloseThreadWaitChainSession(self.0);
            }
        }
    }
}

fn object_type_label(ty: u32) -> &'static str {
    match ty {
        1 => "CriticalSection",
        2 => "SendMessage",
        3 => "Mutex",
        4 => "ALPC",
        5 => "COM",
        6 => "ThreadWait",
        7 => "ProcessWait",
        8 => "Thread",
        9 => "ComActivation",
        10 => "Unknown",
        11 => "SocketIO",
        12 => "SmbIO",
        _ => "Other",
    }
}

fn object_status_label(st: u32) -> &'static str {
    match st {
        1 => "NoAccess",
        2 => "Running",
        3 => "Blocked",
        4 => "PidOnly",
        5 => "PidOnlyRpcss",
        6 => "Owned",
        7 => "NotOwned",
        8 => "Abandoned",
        _ => "Unknown",
    }
}

pub fn analyze_wait_chain(pid: u32) -> Result<WaitChainReport, CoreError> {
    analyze_process_wait_chain(pid)
}

pub fn analyze_process_wait_chain(pid: u32) -> Result<WaitChainReport, CoreError> {
    if pid == 0 || pid == 4 {
        return Err(CoreError::AccessDenied);
    }
    let threads = inspect_process_threads(pid)?;
    // SAFETY: synchronous WCT session without callback.
    let raw = unsafe { OpenThreadWaitChainSession(WCT_SYNC_OPEN_FLAG, std::ptr::null()) };
    if raw.is_null() {
        return Err(crate::win32_error(windows::core::Error::from_thread()));
    }
    let session = WctSession(raw);

    let flags = WCT_OUT_OF_PROC_FLAG | WCT_OUT_OF_PROC_COM_FLAG | WCT_OUT_OF_PROC_CS_FLAG;
    let mut is_deadlock = false;
    let mut nodes = Vec::new();
    let max_threads = threads.len().min(64);

    for th in threads.iter().take(max_threads) {
        let mut raw_nodes = [WaitChainNodeInfo::default(); 16];
        let mut count = raw_nodes.len() as u32;
        let mut cycle = 0i32;
        // SAFETY: raw_nodes matches the 280-byte Win32 WAITCHAIN_NODE_INFO ABI and count == 16.
        let ok = unsafe {
            GetThreadWaitChain(
                session.0,
                0,
                flags,
                th.tid,
                &mut count,
                raw_nodes.as_mut_ptr(),
                &mut cycle,
            )
        };
        if ok == 0 {
            continue;
        }
        let thread_cycle = cycle != 0;
        is_deadlock |= thread_cycle;

        let n = (count as usize).min(raw_nodes.len());
        if n > 1 || thread_cycle {
            for node in &raw_nodes[..n] {
                let (node_tid, object_name) = if node.object_type == 8 {
                    // SAFETY: thread_object union variant is active when object_type == 8 (WctThreadType).
                    let tid = unsafe { node.union_data.thread_object.thread_id };
                    (tid, String::new())
                } else {
                    // SAFETY: lock_object union variant is active for non-thread WCT nodes.
                    let name =
                        unsafe { decode_utf16_nul(&node.union_data.lock_object.object_name) };
                    (th.tid, name)
                };
                nodes.push(WaitChainNode {
                    tid: node_tid,
                    object_type: object_type_label(node.object_type),
                    object_status: object_status_label(node.object_status),
                    object_name,
                    is_deadlock: thread_cycle,
                });
                if nodes.len() >= 24 {
                    break;
                }
            }
        }
        if nodes.len() >= 24 {
            break;
        }
    }

    let summary = if is_deadlock {
        format!("检测到死锁环！涉及 {} 个等待节点", nodes.len())
    } else if nodes.is_empty() {
        format!("已检查 {max_threads} 个线程，未发现阻塞等待链或死锁")
    } else {
        format!("未发现死锁，检测到 {} 个跨对象等待节点", nodes.len())
    };

    Ok(WaitChainReport {
        pid,
        is_deadlock,
        nodes,
        summary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waitchain_node_info_matches_windows_x64_abi_size() {
        assert_eq!(size_of::<WaitChainNodeInfo>(), 280);
    }

    #[test]
    fn analyzes_current_process_wait_chain_without_crash() -> Result<(), CoreError> {
        let report = analyze_wait_chain(std::process::id())?;
        assert_eq!(report.pid, std::process::id());
        assert!(!report.is_deadlock);
        assert!(!report.summary.is_empty());
        Ok(())
    }
}
