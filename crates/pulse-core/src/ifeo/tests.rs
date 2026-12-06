use super::*;

#[test]
fn debugger_matching_trims_whitespace_and_outer_quotes() {
    assert!(debugger_matches(
        "  \"C:\\Pulse\\pulse.exe\"  ",
        "c:\\pulse\\pulse.exe"
    ));
    assert!(debugger_matches(
        "C:\\Pulse\\pulse.exe",
        "C:\\PULSE\\PULSE.EXE"
    ));
    assert!(!debugger_matches(
        "C:\\Pulse\\other.exe",
        "C:\\Pulse\\pulse.exe"
    ));
}

#[test]
fn needs_ifeo_sync_detects_unquoted_or_moved_pulse_paths() {
    let cur = r"C:\Program Files\Pulse\pulse.exe";
    assert!(!needs_ifeo_sync(
        r#""C:\Program Files\Pulse\pulse.exe""#,
        cur
    ));
    assert!(needs_ifeo_sync(r"C:\Program Files\Pulse\pulse.exe", cur));
    assert!(needs_ifeo_sync(r#""D:\Old\pulse.exe""#, cur));
    assert!(needs_ifeo_sync(
        r#""c:\program files\pulse\pulse.exe""#,
        cur
    ));
    assert!(!needs_ifeo_sync(r#""C:\Sysinternals\procexp64.exe""#, cur));
}

#[test]
fn is_pulse_debugger_value_handles_quoted_unquoted_and_moved_paths() {
    assert!(is_pulse_debugger_value(
        r#""C:\Program Files\Pulse\pulse.exe""#
    ));
    assert!(is_pulse_debugger_value(r"  D:\Portable\PULSE.EXE  "));
    assert!(!is_pulse_debugger_value(
        r#""C:\Sysinternals\procexp64.exe""#
    ));
    assert!(!is_pulse_debugger_value(""));
}

#[test]
fn elevation_and_ifeo_queries_are_read_only() {
    let _ = is_elevated();
    let _ = is_taskmgr_replaced();
    let _ = is_taskmgr_replaced_by_any_pulse();
}
