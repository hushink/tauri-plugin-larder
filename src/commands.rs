use tauri::{AppHandle, Runtime, command};

use crate::LarderExt;
use crate::Result;
use crate::models::{
    CatalogItemDto, InstallReply, InstalledItemDto, OutcomeDto, RecoveryItemDto, RecoveryReply,
    UninstallOutcomeDto, UninstallReply, UpgradeReply,
};

/// Lists the software registered by the host's Rust code.
#[command]
pub(crate) async fn list_catalog<R: Runtime>(app: AppHandle<R>) -> Result<Vec<CatalogItemDto>> {
    Ok(app.larder().catalog())
}

/// Lists the active installs recorded by the receipt store.
#[command]
pub(crate) async fn list_installed<R: Runtime>(app: AppHandle<R>) -> Result<Vec<InstalledItemDto>> {
    app.larder().list_installed().await
}

/// Installs one registered software by id.
///
/// The WebView can only name an id; manifests, URLs, installers, and paths are
/// supplied by the host through `LarderBuilder::catalog`.
#[command]
pub(crate) async fn install<R: Runtime>(
    app: AppHandle<R>,
    software_id: String,
) -> Result<InstallReply> {
    app.larder().install(&software_id).await
}

/// Upgrades one registered software by id.
#[command]
pub(crate) async fn upgrade<R: Runtime>(
    app: AppHandle<R>,
    software_id: String,
) -> Result<UpgradeReply> {
    app.larder().upgrade(&software_id).await
}

/// Uninstalls one recorded install by receipt id.
#[command]
pub(crate) async fn uninstall<R: Runtime>(
    app: AppHandle<R>,
    install_id: String,
) -> Result<UninstallReply> {
    app.larder().uninstall(&install_id).await
}

/// Answers a pending approval request.
#[command]
pub(crate) async fn respond_approval<R: Runtime>(
    app: AppHandle<R>,
    request_id: u64,
    approve: bool,
) -> Result<()> {
    app.larder().resolve_approval(request_id, approve)
}

/// Continues a suspended install after the host executed its envelope.
#[command]
pub(crate) async fn resume_elevation<R: Runtime>(
    app: AppHandle<R>,
    install_id: String,
    executed_actions: usize,
) -> Result<OutcomeDto> {
    app.larder()
        .resume_elevation(&install_id, executed_actions)
        .await
}

/// Continues a suspended uninstall after the host executed its envelope.
#[command]
pub(crate) async fn resume_uninstall_elevation<R: Runtime>(
    app: AppHandle<R>,
    install_id: String,
    executed_actions: usize,
) -> Result<UninstallOutcomeDto> {
    app.larder()
        .resume_uninstall_elevation(&install_id, executed_actions)
        .await
}

/// Lists journals left behind by crashed jobs, with their software ids.
#[command]
pub(crate) async fn recovery_status<R: Runtime>(app: AppHandle<R>) -> Result<Vec<RecoveryItemDto>> {
    app.larder().recovery_status().await
}

/// Abandons, rolls back, or resumes one orphan journal.
///
/// `action` is `abandon`, `rollback`, or `resume`; `resume` also needs
/// `softwareId`.
#[command]
pub(crate) async fn recover<R: Runtime>(
    app: AppHandle<R>,
    install_id: String,
    action: String,
    software_id: Option<String>,
) -> Result<RecoveryReply> {
    app.larder()
        .recover(&install_id, &action, software_id.as_deref())
        .await
}

/// Cancels every in-flight job at its next cancellation point.
#[command]
pub(crate) async fn cancel<R: Runtime>(app: AppHandle<R>) -> Result<()> {
    app.larder().cancel()
}
