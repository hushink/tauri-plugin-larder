const DEFAULT_PERMISSIONS: &str = include_str!("../permissions/default.toml");

#[test]
fn default_permissions_exclude_elevation_resume_commands() {
    assert!(!DEFAULT_PERMISSIONS.contains("allow-resume-elevation"));
    assert!(!DEFAULT_PERMISSIONS.contains("allow-resume-upgrade-elevation"));
    assert!(!DEFAULT_PERMISSIONS.contains("allow-resume-uninstall-elevation"));
}

#[test]
fn default_permissions_include_install_state_queries() {
    assert!(DEFAULT_PERMISSIONS.contains("allow-list-catalog"));
    assert!(DEFAULT_PERMISSIONS.contains("allow-list-installed"));
    assert!(DEFAULT_PERMISSIONS.contains("allow-install"));
    assert!(DEFAULT_PERMISSIONS.contains("allow-install-many"));
    assert!(DEFAULT_PERMISSIONS.contains("allow-uninstall"));
    assert!(DEFAULT_PERMISSIONS.contains("allow-cancel"));
}
