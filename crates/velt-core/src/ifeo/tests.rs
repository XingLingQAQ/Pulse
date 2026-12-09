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
fn needs_ifeo_sync_only_repairs_current_installation() {
    let cur = r"C:\Program Files\Velt\velt.exe";
    assert!(!needs_ifeo_sync(r#""C:\Program Files\Velt\velt.exe""#, cur));
    assert!(needs_ifeo_sync(r"C:\Program Files\Velt\velt.exe", cur));
    assert!(!needs_ifeo_sync(r#""D:\Old\velt.exe""#, cur));
    assert!(!needs_ifeo_sync(
        r#""C:\Program Files\Pulse\pulse.exe""#,
        cur
    ));
    assert!(needs_ifeo_sync(r#""c:\program files\velt\velt.exe""#, cur));
    assert!(!needs_ifeo_sync(r#""C:\Sysinternals\procexp64.exe""#, cur));
}

#[test]
fn ownership_rejects_relative_paths_arguments_and_other_installations() {
    let current = r"C:\Velt\velt.exe";
    for debugger in [
        r"D:\Velt\velt.exe",
        "velt.exe",
        r#""C:\Velt\velt.exe" --debug"#,
        r"C:\Velt\pulse.exe",
        "",
    ] {
        assert!(!debugger_matches(debugger, current));
    }
    assert!(!debugger_matches("velt.exe", "velt.exe"));
}

#[test]
fn elevation_and_ifeo_queries_are_read_only() {
    let _ = is_elevated();
    let _ = is_taskmgr_replaced();
}
