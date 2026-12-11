use super::*;

#[test]
fn debugger_matching_trims_whitespace_outer_quotes_and_ifeo_arg() {
    assert!(debugger_matches(
        "  \"C:\\Velt\\velt.exe\"  ",
        "c:\\velt\\velt.exe"
    ));
    assert!(debugger_matches(
        "\"C:\\Velt\\velt.exe\" --ifeo-taskmgr",
        "c:\\velt\\velt.exe"
    ));
    assert!(debugger_matches(
        "C:\\Velt\\velt.exe --IFEO-TASKMGR",
        "C:\\VELT\\VELT.EXE"
    ));
    assert!(debugger_matches("C:\\Velt\\velt.exe", "C:\\VELT\\VELT.EXE"));
    assert!(!debugger_matches(
        "C:\\Velt\\other.exe",
        "C:\\Velt\\velt.exe"
    ));
}

#[test]
fn needs_ifeo_sync_upgrades_legacy_and_portable_sibling_versions() {
    let cur = r"C:\Program Files\Velt\velt.exe";
    assert!(!needs_ifeo_sync(
        r#""C:\Program Files\Velt\velt.exe" --ifeo-taskmgr"#,
        cur
    ));
    assert!(needs_ifeo_sync(r#""C:\Program Files\Velt\velt.exe""#, cur));
    assert!(needs_ifeo_sync(r"C:\Program Files\Velt\velt.exe", cur));
    assert!(!needs_ifeo_sync(r#""D:\Old\velt.exe""#, cur));
    assert!(!needs_ifeo_sync(
        r#""C:\Program Files\Pulse\pulse.exe""#,
        cur
    ));
    assert!(needs_ifeo_sync(
        r#""c:\program files\velt\velt.exe" --ifeo-taskmgr"#,
        cur
    ));
    assert!(!needs_ifeo_sync(r#""C:\Sysinternals\procexp64.exe""#, cur));

    let portable_new = r"D:\Tools\velt-v0.2.8-x64.exe";
    assert!(needs_ifeo_sync(
        r#""D:\Tools\velt-v0.2.7-x64.exe" --ifeo-taskmgr"#,
        portable_new
    ));
    assert!(needs_ifeo_sync(
        r#""D:\Tools\velt-v0.2.7-x64.exe""#,
        portable_new
    ));
    assert!(!needs_ifeo_sync(
        r#""D:\Tools\velt-v0.2.8-x64.exe" --ifeo-taskmgr"#,
        portable_new
    ));
    assert!(!needs_ifeo_sync(
        r#""E:\Other\velt-v0.2.7-x64.exe" --ifeo-taskmgr"#,
        portable_new
    ));
}

#[test]
fn remove_classification_distinguishes_removed_missing_and_foreign() {
    let cur = r"D:\Tools\velt-v0.2.8-x64.exe";
    assert_eq!(
        classify_remove_existing(None, cur),
        IfeoRemoveOutcome::Missing
    );
    assert_eq!(
        classify_remove_existing(
            Some((REG_SZ.0, r#""D:\Tools\velt-v0.2.8-x64.exe" --ifeo-taskmgr"#)),
            cur
        ),
        IfeoRemoveOutcome::Removed
    );
    assert_eq!(
        classify_remove_existing(Some((REG_SZ.0, r#""D:\Tools\velt-v0.2.7-x64.exe""#)), cur),
        IfeoRemoveOutcome::Removed
    );
    assert_eq!(
        classify_remove_existing(Some((REG_SZ.0, r#""C:\Sysinternals\procexp64.exe""#)), cur),
        IfeoRemoveOutcome::Foreign
    );
    assert_eq!(
        classify_remove_existing(Some((REG_SZ.0, r#""C:\Other\velt.exe""#)), cur),
        IfeoRemoveOutcome::Foreign
    );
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
