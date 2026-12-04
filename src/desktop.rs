use std::sync::Arc;

use async_trait::async_trait;
use larder::{ApprovalRequest, Event, EventSink, InstallPlan};
use tauri::{AppHandle, Emitter, Runtime};

use crate::gateway::ApprovalGateway;
use crate::models::{
    ApprovalRequestDto, BatchInstallItem, CatalogItemDto, ElevationRequiredDto, EnvelopeDto,
    EventDto, InstallReply, InstalledItemDto, OutcomeDto, RecoveryAction, RecoveryItemDto,
    RecoveryReply, UninstallOutcomeDto, UninstallReply, UpgradeReply,
};
use crate::runtime::{ApprovalSenders, LarderRuntime};

/// Access to the larder APIs from Rust.
pub struct Larder<R: Runtime> {
    app: AppHandle<R>,
    runtime: Arc<LarderRuntime>,
}

impl<R: Runtime> Larder<R> {
    pub(crate) fn new(app: AppHandle<R>, runtime: Arc<LarderRuntime>) -> Self {
        Self { app, runtime }
    }

    /// Software this plugin is allowed to install.
    pub fn catalog(&self) -> Vec<CatalogItemDto> {
        self.runtime.catalog()
    }

    /// Adds or replaces a registered plan from host code.
    ///
    /// Use this to publish a new version after fetching a remote catalog.
    pub fn upsert_catalog(&self, plan: InstallPlan) {
        self.runtime.upsert_catalog(plan);
    }

    /// Active installs recorded by the receipt store.
    pub async fn list_installed(&self) -> crate::Result<Vec<InstalledItemDto>> {
        self.runtime.list_installed().await
    }

    /// Installs a registered software.
    ///
    /// When elevation is required, the reply carries the approved envelope and
    /// a `larder://elevation-required` event is emitted.
    pub async fn install(&self, software_id: &str) -> crate::Result<InstallReply> {
        self.install_from(software_id, None).await
    }

    /// Installs a registered software on behalf of a window.
    pub(crate) async fn install_from(
        &self,
        software_id: &str,
        window: Option<&str>,
    ) -> crate::Result<InstallReply> {
        let reply = self.runtime.install_from(software_id, window).await?;
        if let InstallReply::AwaitingElevation {
            install_id,
            software_id,
            envelope,
        } = &reply
        {
            self.emit_elevation_required(
                "install",
                install_id,
                Some(software_id.clone()),
                envelope.clone(),
                window,
            );
        }
        Ok(reply)
    }

    /// Installs several registered software concurrently, preserving input order.
    pub async fn install_many(
        &self,
        software_ids: &[String],
    ) -> crate::Result<Vec<BatchInstallItem>> {
        self.install_many_from(software_ids, None).await
    }

    /// Installs several registered software on behalf of a window.
    pub(crate) async fn install_many_from(
        &self,
        software_ids: &[String],
        window: Option<&str>,
    ) -> crate::Result<Vec<BatchInstallItem>> {
        let items = self.runtime.install_many_from(software_ids, window).await?;
        for item in &items {
            if let BatchInstallItem::AwaitingElevation {
                software_id,
                install_id,
                envelope,
            } = item
            {
                self.emit_elevation_required(
                    "install",
                    install_id,
                    Some(software_id.clone()),
                    envelope.clone(),
                    window,
                );
            }
        }
        Ok(items)
    }

    /// Upgrades a registered software.
    pub async fn upgrade(&self, software_id: &str) -> crate::Result<UpgradeReply> {
        self.upgrade_from(software_id, None).await
    }

    /// Upgrades a registered software on behalf of a window.
    pub(crate) async fn upgrade_from(
        &self,
        software_id: &str,
        window: Option<&str>,
    ) -> crate::Result<UpgradeReply> {
        let reply = self.runtime.upgrade_from(software_id, window).await?;
        if let UpgradeReply::AwaitingElevation {
            install_id,
            software_id,
            envelope,
            ..
        } = &reply
        {
            self.emit_elevation_required(
                "upgrade",
                install_id,
                Some(software_id.clone()),
                envelope.clone(),
                window,
            );
        }
        Ok(reply)
    }

    /// Continues a suspended upgrade after its envelope was executed.
    pub async fn resume_upgrade_elevation(
        &self,
        install_id: &str,
        executed_actions: usize,
    ) -> crate::Result<UpgradeReply> {
        self.resume_upgrade_elevation_from(install_id, executed_actions, None)
            .await
    }

    /// Continues a suspended upgrade on behalf of a window.
    pub(crate) async fn resume_upgrade_elevation_from(
        &self,
        install_id: &str,
        executed_actions: usize,
        window: Option<&str>,
    ) -> crate::Result<UpgradeReply> {
        let reply = self
            .runtime
            .resume_upgrade_elevation_from(install_id, executed_actions, window)
            .await?;
        if let UpgradeReply::AwaitingElevation {
            install_id,
            software_id,
            envelope,
            ..
        } = &reply
        {
            self.emit_elevation_required(
                "upgrade",
                install_id,
                Some(software_id.clone()),
                envelope.clone(),
                window,
            );
        }
        Ok(reply)
    }

    /// Uninstalls one recorded install.
    pub async fn uninstall(&self, install_id: &str) -> crate::Result<UninstallReply> {
        self.uninstall_from(install_id, None).await
    }

    /// Uninstalls one recorded install on behalf of a window.
    pub(crate) async fn uninstall_from(
        &self,
        install_id: &str,
        window: Option<&str>,
    ) -> crate::Result<UninstallReply> {
        let reply = self.runtime.uninstall_from(install_id, window).await?;
        if let UninstallReply::AwaitingElevation {
            install_id,
            envelope,
        } = &reply
        {
            self.emit_elevation_required("uninstall", install_id, None, envelope.clone(), window);
        }
        Ok(reply)
    }

    /// Answers a pending approval request.
    pub fn resolve_approval(&self, request_id: u64, approve: bool) -> crate::Result<()> {
        self.runtime.resolve_approval(request_id, approve)
    }

    /// Answers a pending approval request on behalf of a window.
    pub(crate) fn resolve_approval_from(
        &self,
        request_id: u64,
        approve: bool,
        window: &str,
    ) -> crate::Result<()> {
        self.runtime
            .resolve_approval_from(request_id, approve, window)
    }

    /// Rejects approvals owned by a window that is going away.
    pub(crate) fn reject_window_approvals(&self, window: &str) {
        self.runtime.reject_window_approvals(window);
    }

    /// The full envelope for a suspended install, for the Rust host only.
    pub fn pending_elevation(&self, install_id: &str) -> Option<larder::ElevationEnvelope> {
        self.runtime.pending_elevation(install_id)
    }

    /// Continues a suspended install after its envelope was executed.
    pub async fn resume_elevation(
        &self,
        install_id: &str,
        executed_actions: usize,
    ) -> crate::Result<OutcomeDto> {
        self.resume_elevation_from(install_id, executed_actions, None)
            .await
    }

    /// Continues a suspended install on behalf of a window.
    pub(crate) async fn resume_elevation_from(
        &self,
        install_id: &str,
        executed_actions: usize,
        window: Option<&str>,
    ) -> crate::Result<OutcomeDto> {
        self.runtime
            .resume_elevation_from(install_id, executed_actions, window)
            .await
    }

    /// Continues a suspended uninstall after its envelope was executed.
    pub async fn resume_uninstall_elevation(
        &self,
        install_id: &str,
        executed_actions: usize,
    ) -> crate::Result<UninstallOutcomeDto> {
        self.resume_uninstall_elevation_from(install_id, executed_actions, None)
            .await
    }

    /// Continues a suspended uninstall on behalf of a window.
    pub(crate) async fn resume_uninstall_elevation_from(
        &self,
        install_id: &str,
        executed_actions: usize,
        window: Option<&str>,
    ) -> crate::Result<UninstallOutcomeDto> {
        self.runtime
            .resume_uninstall_elevation_from(install_id, executed_actions, window)
            .await
    }

    /// Journals left behind by crashed jobs, with the software they belong to.
    pub async fn recovery_status(&self) -> crate::Result<Vec<RecoveryItemDto>> {
        self.runtime.recovery_status().await
    }

    /// Abandons, rolls back, or resumes one orphan journal.
    ///
    /// A resume that still needs privileges emits `larder://elevation-required`
    /// and must be continued through [`Self::resume_elevation`].
    pub async fn recover(
        &self,
        install_id: &str,
        action: RecoveryAction,
        software_id: Option<&str>,
    ) -> crate::Result<RecoveryReply> {
        self.recover_from(install_id, action, software_id, None)
            .await
    }

    /// Abandons, rolls back, or resumes one orphan journal on behalf of a window.
    pub(crate) async fn recover_from(
        &self,
        install_id: &str,
        action: RecoveryAction,
        software_id: Option<&str>,
        window: Option<&str>,
    ) -> crate::Result<RecoveryReply> {
        let reply = self
            .runtime
            .recover_from(install_id, action, software_id, window)
            .await?;
        if let RecoveryReply::AwaitingElevation {
            install_id,
            software_id,
            envelope,
        } = &reply
        {
            self.emit_elevation_required(
                "install",
                install_id,
                Some(software_id.clone()),
                envelope.clone(),
                window,
            );
        }
        Ok(reply)
    }

    /// Cancels every in-flight job and rebuilds the session when possible.
    pub fn cancel(&self) -> crate::Result<()> {
        self.runtime.cancel()
    }

    fn emit_elevation_required(
        &self,
        kind: &'static str,
        install_id: &str,
        software_id: Option<String>,
        envelope: EnvelopeDto,
        window: Option<&str>,
    ) {
        let payload = ElevationRequiredDto {
            kind,
            install_id: install_id.to_owned(),
            software_id,
            envelope,
        };
        let _ = match window {
            Some(window) => self.app.emit_to(
                tauri::EventTarget::labeled(window),
                crate::EVENT_ELEVATION_REQUIRED,
                payload,
            ),
            None => self.app.emit(crate::EVENT_ELEVATION_REQUIRED, payload),
        };
    }
}

/// Forwards larder events to the WebView without blocking the engine.
pub(crate) struct TauriEventSink<R: Runtime> {
    pub(crate) app: AppHandle<R>,
}

impl<R: Runtime> EventSink for TauriEventSink<R> {
    fn emit(&self, event: Event) {
        let _ = self.app.emit(crate::EVENT_EVENT, EventDto::from(&event));
    }
}

/// Routes approvals to the WebView and waits for `respond_approval`.
///
/// A dropped responder (window closed, no answer) rejects: fail closed.
pub(crate) struct TauriApprovalGateway<R: Runtime> {
    pub(crate) app: AppHandle<R>,
    pub(crate) pending: ApprovalSenders,
}

/// Removes a pending request when the approval future is dropped or answered.
struct PendingApprovalGuard {
    pending: ApprovalSenders,
    request_id: u64,
}

impl Drop for PendingApprovalGuard {
    fn drop(&mut self) {
        let _ = self.pending.remove(self.request_id);
    }
}

#[async_trait]
impl<R: Runtime> ApprovalGateway for TauriApprovalGateway<R> {
    async fn approve(&self, request: &ApprovalRequest) -> bool {
        let owner = self
            .pending
            .owner_for(request.install_id.as_deref(), &request.software_id);
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.pending.insert(request.id, sender, owner.clone());
        let _guard = PendingApprovalGuard {
            pending: self.pending.clone(),
            request_id: request.id,
        };

        let payload = ApprovalRequestDto::from(request);
        let emitted = match &owner {
            Some(owner) => self.app.emit_to(
                tauri::EventTarget::labeled(owner),
                crate::EVENT_APPROVAL_REQUEST,
                payload,
            ),
            None => self.app.emit(crate::EVENT_APPROVAL_REQUEST, payload),
        };
        if emitted.is_err() {
            // No UI can answer: fail closed instead of waiting for a timeout.
            return false;
        }

        receiver.await.unwrap_or(false)
    }
}
