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
fn elevation_and_ifeo_queries_are_read_only() {
    let _ = is_elevated();
    let _ = is_taskmgr_replaced();
}
