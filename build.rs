const COMMANDS: &[&str] = &[
    "list_catalog",
    "list_installed",
    "install",
    "install_many",
    "upgrade",
    "uninstall",
    "respond_approval",
    "resume_elevation",
    "resume_upgrade_elevation",
    "resume_uninstall_elevation",
    "recovery_status",
    "recover",
    "cancel",
];

fn main() {
    tauri_plugin::Builder::new(COMMANDS).build();
}
