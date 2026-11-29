use std::sync::Arc;

use async_trait::async_trait;
use larder::{ApprovalRequest, Event, EventSink, InstallPlan};
use tauri::{AppHandle, Emitter, Runtime};

use crate::gateway::ApprovalGateway;
use crate::models::{
    ApprovalRequestDto, CatalogItemDto, ElevationRequiredDto, EnvelopeDto, EventDto, InstallReply,
    InstalledItemDto, OutcomeDto, RecoveryItemDto, RecoveryReply, UninstallOutcomeDto,
    UninstallReply, UpgradeReply,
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
        let reply = self.runtime.install(software_id).await?;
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
            );
        }
        Ok(reply)
    }

    /// Upgrades a registered software.
    pub async fn upgrade(&self, software_id: &str) -> crate::Result<UpgradeReply> {
        self.runtime.upgrade(software_id).await
    }

    /// Uninstalls one recorded install.
    pub async fn uninstall(&self, install_id: &str) -> crate::Result<UninstallReply> {
        let reply = self.runtime.uninstall(install_id).await?;
        if let UninstallReply::AwaitingElevation {
            install_id,
            envelope,
        } = &reply
        {
            self.emit_elevation_required("uninstall", install_id, None, envelope.clone());
        }
        Ok(reply)
    }

    /// Answers a pending approval request.
    pub fn resolve_approval(&self, request_id: u64, approve: bool) -> crate::Result<()> {
        self.runtime.resolve_approval(request_id, approve)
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
        self.runtime
            .resume_elevation(install_id, executed_actions)
            .await
    }

    /// Continues a suspended uninstall after its envelope was executed.
    pub async fn resume_uninstall_elevation(
        &self,
        install_id: &str,
        executed_actions: usize,
    ) -> crate::Result<UninstallOutcomeDto> {
        self.runtime
            .resume_uninstall_elevation(install_id, executed_actions)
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
        action: &str,
        software_id: Option<&str>,
    ) -> crate::Result<RecoveryReply> {
        let reply = self
            .runtime
            .recover(install_id, action, software_id)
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
    ) {
        let _ = self.app.emit(
            crate::EVENT_ELEVATION_REQUIRED,
            ElevationRequiredDto {
                kind,
                install_id: install_id.to_owned(),
                software_id,
                envelope,
            },
        );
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

#[async_trait]
impl<R: Runtime> ApprovalGateway for TauriApprovalGateway<R> {
    async fn approve(&self, request: &ApprovalRequest) -> bool {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.pending
            .lock()
            .expect("approval lock")
            .insert(request.id, sender);
        let _ = self.app.emit(
            crate::EVENT_APPROVAL_REQUEST,
            ApprovalRequestDto::from(request),
        );
        receiver.await.unwrap_or(false)
    }
}
