use super::*;

#[test]
fn debugger_matching_trims_whitespace_and_outer_quotes() {
    assert!(debugger_matches(
        "  \"C:\\Velt\\velt.exe\"  ",
        "c:\\velt\\velt.exe"
    ));
    assert!(debugger_matches("C:\\Velt\\velt.exe", "C:\\VELT\\VELT.EXE"));
    assert!(!debugger_matches(
        "C:\\Velt\\other.exe",
        "C:\\Velt\\velt.exe"
    ));
}

#[test]
fn needs_ifeo_sync_detects_unquoted_moved_or_legacy_pulse_paths() {
    let cur = r"C:\Program Files\Velt\velt.exe";
    assert!(!needs_ifeo_sync(r#""C:\Program Files\Velt\velt.exe""#, cur));
    assert!(needs_ifeo_sync(r"C:\Program Files\Velt\velt.exe", cur));
    assert!(needs_ifeo_sync(r#""D:\Old\velt.exe""#, cur));
    assert!(needs_ifeo_sync(
        r#""C:\Program Files\Pulse\pulse.exe""#,
        cur
    ));
    assert!(needs_ifeo_sync(r#""c:\program files\velt\velt.exe""#, cur));
    assert!(!needs_ifeo_sync(r#""C:\Sysinternals\procexp64.exe""#, cur));
}

#[test]
fn is_velt_debugger_value_handles_quoted_unquoted_moved_and_legacy_paths() {
    assert!(is_velt_debugger_value(
        r#""C:\Program Files\Velt\velt.exe""#
    ));
    assert!(is_velt_debugger_value(r"  D:\Portable\VELT.EXE  "));
    assert!(is_velt_debugger_value(
        r#""C:\Program Files\Pulse\pulse.exe""#
    ));
    assert!(!is_velt_debugger_value(
        r#""C:\Sysinternals\procexp64.exe""#
    ));
    assert!(!is_velt_debugger_value(""));
}

#[test]
fn elevation_and_ifeo_queries_are_read_only() {
    let _ = is_elevated();
    let _ = is_taskmgr_replaced();
    let _ = is_taskmgr_replaced_by_any_velt();
}
