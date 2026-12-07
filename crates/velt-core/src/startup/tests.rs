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
