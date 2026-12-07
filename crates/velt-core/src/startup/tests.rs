use super::*;

#[test]
fn approval_bytes_follow_windows_enabled_convention() {
    assert!(!approval_enabled(REG_BINARY, &[0x01, 0, 0]));
    assert!(!approval_enabled(REG_BINARY, &[0x03, 0, 0]));
    assert!(approval_enabled(REG_BINARY, &[0x02, 0, 0]));
    assert!(approval_enabled(REG_BINARY, &[]));
    assert!(approval_enabled(REG_SZ, &[0x03]));
}

#[test]
fn startup_items_sort_by_case_insensitive_name_then_id() {
    let mut items = vec![
        StartupItem {
            id: "z".to_owned(),
            name: "alpha".to_owned(),
            command: String::new(),
            source: StartupSource::StartupFolder,
            enabled: true,
        },
        StartupItem {
            id: "a".to_owned(),
            name: "Alpha".to_owned(),
            command: String::new(),
            source: StartupSource::StartupFolder,
            enabled: true,
        },
        StartupItem {
            id: "b".to_owned(),
            name: "beta".to_owned(),
            command: String::new(),
            source: StartupSource::StartupFolder,
            enabled: true,
        },
    ];
    sort_items(&mut items);
    assert_eq!(
        items
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        ["a", "z", "b"]
    );
}

#[test]
fn format_startup_command_quotes_paths_with_spaces_once() {
    assert_eq!(
        format_startup_command(r"C:\Tools\app.exe"),
        r"C:\Tools\app.exe"
    );
    assert_eq!(
        format_startup_command(r"  C:\Program Files\My App\app.exe  "),
        r#""C:\Program Files\My App\app.exe""#
    );
    assert_eq!(
        format_startup_command(r#""C:\Program Files\My App\app.exe""#),
        r#""C:\Program Files\My App\app.exe""#
    );
}

#[test]
fn startup_name_from_path_strips_extension_and_handles_edge_cases() {
    assert_eq!(
        startup_name_from_path(r"C:\Program Files\MyApp\launcher.exe"),
        "launcher"
    );
    assert_eq!(startup_name_from_path(r#""D:\Scripts\sync.ps1""#), "sync");
    assert_eq!(startup_name_from_path("   "), "StartupApp");
}

#[test]
fn remove_startup_item_rejects_non_hkcu_sources() {
    let hklm = StartupItem {
        id: "hklm".to_owned(),
        name: "Sys".to_owned(),
        command: r"C:\Windows\sys.exe".to_owned(),
        source: StartupSource::RegistryLocalMachine,
        enabled: true,
    };
    assert!(remove_startup_item(&hklm).is_err());
}
