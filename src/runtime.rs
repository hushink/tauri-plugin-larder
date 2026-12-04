use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use larder::{
    CancellationToken, ElevationEnvelope, ElevationResult, ElevationUninstallOutcome,
    InstallOutcome, InstallPlan, ReceiptStore, Session, UpgradeStrategy,
};
use tokio::sync::oneshot;

use crate::error::{Error, Result};
use crate::lock;
use crate::models::{
    BatchErrorDto, BatchInstallItem, CatalogItemDto, EnvelopeDto, InstallReply, InstalledItemDto,
    OutcomeDto, RecoveryAction, RecoveryItemDto, RecoveryReply, RollbackReportDto,
    UninstallOutcomeDto, UninstallReply, UpgradeReply,
};

/// Tracks in-flight approval requests and which window owns each one.
///
/// The default WebView gateway binds approvals to the window that started the
/// job; other windows (and the Rust host) cannot answer them. Hosts that use a
/// native dialog can leave the map unused.
#[derive(Clone, Default)]
pub struct ApprovalSenders {
    pending: Arc<Mutex<HashMap<u64, PendingApproval>>>,
    origins: Arc<Mutex<HashMap<String, Vec<OriginEntry>>>>,
}

pub(crate) struct PendingApproval {
    sender: oneshot::Sender<bool>,
    owner: Option<String>,
}

struct OriginEntry {
    window: String,
    token: u64,
}

/// Removes a job's window binding when the job finishes.
pub(crate) struct ApprovalOriginGuard {
    approvals: ApprovalSenders,
    key: String,
    token: u64,
}

impl Drop for ApprovalOriginGuard {
    fn drop(&mut self) {
        let mut origins = lock::lock(&self.approvals.origins);
        let empty = if let Some(entries) = origins.get_mut(&self.key) {
            entries.retain(|entry| entry.token != self.token);
            entries.is_empty()
        } else {
            false
        };
        if empty {
            origins.remove(&self.key);
        }
    }
}

impl ApprovalSenders {
    /// Registers a pending approval sender.
    ///
    /// The default WebView gateway calls this; Rust hosts normally do not.
    pub fn insert(&self, request_id: u64, sender: oneshot::Sender<bool>, owner: Option<String>) {
        lock::lock(&self.pending).insert(request_id, PendingApproval { sender, owner });
    }

    /// Whether no approval request is waiting for an answer.
    pub fn is_empty(&self) -> bool {
        lock::lock(&self.pending).is_empty()
    }

    /// Removes a request if `window` is allowed to answer it.
    ///
    /// `None` means privileged Rust host code, which may answer any request.
    pub(crate) fn take_for(
        &self,
        request_id: u64,
        window: Option<&str>,
    ) -> Option<PendingApproval> {
        let mut pending = lock::lock(&self.pending);
        let entry = pending.get(&request_id)?;
        if let (Some(owner), Some(window)) = (entry.owner.as_deref(), window)
            && owner != window
        {
            return None;
        }
        pending.remove(&request_id)
    }

    /// Removes one request without an ownership check.
    pub(crate) fn remove(&self, request_id: u64) -> Option<PendingApproval> {
        lock::lock(&self.pending).remove(&request_id)
    }

    /// Rejects every pending request (fail closed).
    pub(crate) fn reject_all(&self) {
        let mut pending = lock::lock(&self.pending);
        for (_, entry) in pending.drain() {
            let _ = entry.sender.send(false);
        }
    }

    /// Rejects every request owned by `window` (for example, on window close).
    pub(crate) fn reject_owner(&self, window: &str) {
        let mut pending = lock::lock(&self.pending);
        let ids: Vec<u64> = pending
            .iter()
            .filter(|(_, entry)| entry.owner.as_deref() == Some(window))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if let Some(entry) = pending.remove(&id) {
                let _ = entry.sender.send(false);
            }
        }
    }

    /// Binds one job key (install id or software id) to the requesting window.
    pub(crate) fn bind(&self, key: &str, window: &str) -> ApprovalOriginGuard {
        static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);
        let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
        lock::lock(&self.origins)
            .entry(key.to_owned())
            .or_default()
            .push(OriginEntry {
                window: window.to_owned(),
                token,
            });
        ApprovalOriginGuard {
            approvals: self.clone(),
            key: key.to_owned(),
            token,
        }
    }

    /// The window that should receive an approval request.
    ///
    /// Install ids are more specific than software ids, so they win when both
    /// are bound.
    pub(crate) fn owner_for(&self, install_id: Option<&str>, software_id: &str) -> Option<String> {
        let origins = lock::lock(&self.origins);
        install_id
            .and_then(|id| origins.get(id))
            .or_else(|| origins.get(software_id))
            .and_then(|entries| entries.first())
            .map(|entry| entry.window.clone())
    }
}

/// Builds a fresh [`Session`] with a fresh cancellation token.
///
/// The plugin uses this to recover from a global cancel: the cancelled
/// session stays cancelled forever, so the next install needs a new one.
pub trait SessionFactory: Send + Sync {
    fn build(&self, cancel: CancellationToken) -> Result<Session>;
}

struct RuntimeSession {
    session: Session,
    cancel: CancellationToken,
    factory: Option<Arc<dyn SessionFactory>>,
}

/// The Tauri-independent core of the plugin.
///
/// Commands are thin wrappers over these methods, so the install/approval/
/// elevation flow can be tested without a WebView.
pub struct LarderRuntime {
    state: RwLock<RuntimeSession>,
    catalog: RwLock<Vec<InstallPlan>>,
    strategies: HashMap<String, UpgradeStrategy>,
    approvals: ApprovalSenders,
    handoffs: Mutex<HashMap<String, larder::ElevationHandoff>>,
    upgrade_handoffs: Mutex<HashMap<String, UpgradePending>>,
    uninstall_handoffs: Mutex<HashMap<String, larder::UninstallHandoff>>,
    receipt_store: Option<Arc<dyn ReceiptStore>>,
}

/// A suspended upgrade plus the software id needed to rebuild UI state
/// after the caller executes its envelope.
struct UpgradePending {
    handoff: larder::UpgradeInstallHandoff,
    software_id: String,
}

impl LarderRuntime {
    /// Creates a runtime around an existing session.
    ///
    /// This constructor cannot rebuild the session after [`Self::cancel`];
    /// use [`Self::with_factory`] when cancellation should be recoverable.
    pub fn new(
        session: Session,
        cancel: CancellationToken,
        catalog: impl IntoIterator<Item = InstallPlan>,
        approvals: ApprovalSenders,
        strategies: HashMap<String, UpgradeStrategy>,
        receipt_store: Option<Arc<dyn ReceiptStore>>,
    ) -> Self {
        Self {
            state: RwLock::new(RuntimeSession {
                session,
                cancel,
                factory: None,
            }),
            catalog: RwLock::new(catalog.into_iter().collect()),
            strategies,
            approvals,
            handoffs: Mutex::new(HashMap::new()),
            upgrade_handoffs: Mutex::new(HashMap::new()),
            uninstall_handoffs: Mutex::new(HashMap::new()),
            receipt_store,
        }
    }

    /// Creates a runtime that can rebuild its session after a cancel.
    pub fn with_factory(
        factory: Arc<dyn SessionFactory>,
        cancel: CancellationToken,
        catalog: impl IntoIterator<Item = InstallPlan>,
        approvals: ApprovalSenders,
        strategies: HashMap<String, UpgradeStrategy>,
        receipt_store: Option<Arc<dyn ReceiptStore>>,
    ) -> Result<Self> {
        let session = factory.build(cancel.clone())?;

        Ok(Self {
            state: RwLock::new(RuntimeSession {
                session,
                cancel,
                factory: Some(factory),
            }),
            catalog: RwLock::new(catalog.into_iter().collect()),
            strategies,
            approvals,
            handoffs: Mutex::new(HashMap::new()),
            upgrade_handoffs: Mutex::new(HashMap::new()),
            uninstall_handoffs: Mutex::new(HashMap::new()),
            receipt_store,
        })
    }

    /// The active (non-retired) receipts, in stable display order.
    pub async fn list_installed(&self) -> Result<Vec<InstalledItemDto>> {
        let Some(store) = &self.receipt_store else {
            return Ok(Vec::new());
        };
        let mut receipts = store.list().await?;
        receipts.sort_by(|left, right| {
            left.software_id
                .cmp(&right.software_id)
                .then(left.installed_at_unix.cmp(&right.installed_at_unix))
        });
        Ok(receipts.iter().map(InstalledItemDto::from).collect())
    }

    /// Software the plugin is allowed to install, in registration order.
    pub fn catalog(&self) -> Vec<CatalogItemDto> {
        lock::read(&self.catalog)
            .iter()
            .map(CatalogItemDto::from)
            .collect()
    }

    /// Adds a registered plan, or replaces the plan with the same software id.
    ///
    /// Hosts use this to publish a new version after fetching a remote
    /// catalog; the WebView still cannot register plans.
    pub fn upsert_catalog(&self, plan: InstallPlan) {
        let mut catalog = lock::write(&self.catalog);
        if let Some(existing) = catalog
            .iter_mut()
            .find(|existing| existing.software().id == plan.software().id)
        {
            *existing = plan;
        } else {
            catalog.push(plan);
        }
    }

    fn plan_for(&self, software_id: &str) -> Result<InstallPlan> {
        lock::read(&self.catalog)
            .iter()
            .find(|plan| plan.software().id == software_id)
            .cloned()
            .ok_or_else(|| Error::UnknownSoftware(software_id.to_owned()))
    }

    fn session(&self) -> Session {
        lock::read(&self.state).session.clone()
    }

    /// Installs a registered software, suspending when elevation is required.
    pub async fn install(&self, software_id: &str) -> Result<InstallReply> {
        self.install_from(software_id, None).await
    }

    /// Installs a registered software on behalf of a window.
    pub(crate) async fn install_from(
        &self,
        software_id: &str,
        window: Option<&str>,
    ) -> Result<InstallReply> {
        let _origin = window.map(|window| self.approvals.bind(software_id, window));
        let plan = self.plan_for(software_id)?;
        let session = self.session();
        match session.install_with_elevation(plan).await? {
            InstallOutcome::Done(outcome) => Ok(InstallReply::Done {
                outcome: OutcomeDto::from(outcome),
            }),
            InstallOutcome::AwaitingElevation(handoff) => {
                let install_id = handoff.install_id().to_owned();
                let envelope = EnvelopeDto::from(handoff.envelope());
                self.prune_expired_handoffs();
                lock::lock(&self.handoffs).insert(install_id.clone(), *handoff);
                Ok(InstallReply::AwaitingElevation {
                    install_id,
                    software_id: software_id.to_owned(),
                    envelope,
                })
            }
            _ => Err(Error::Larder(larder::Error::Internal(
                "unexpected install outcome".to_owned(),
            ))),
        }
    }

    /// Installs several registered software concurrently, preserving input order.
    pub async fn install_many(&self, software_ids: &[String]) -> Result<Vec<BatchInstallItem>> {
        self.install_many_from(software_ids, None).await
    }

    /// Installs several registered software on behalf of a window.
    pub(crate) async fn install_many_from(
        &self,
        software_ids: &[String],
        window: Option<&str>,
    ) -> Result<Vec<BatchInstallItem>> {
        let plans: Vec<InstallPlan> = software_ids
            .iter()
            .map(|software_id| self.plan_for(software_id))
            .collect::<Result<_>>()?;
        let _origins: Vec<_> = window
            .map(|window| {
                software_ids
                    .iter()
                    .map(|software_id| self.approvals.bind(software_id, window))
                    .collect()
            })
            .unwrap_or_default();

        let session = self.session();
        let results = session.install_many_with_elevation(plans).await;
        let mut items = Vec::with_capacity(results.len());
        for (software_id, result) in software_ids.iter().zip(results) {
            items.push(match result {
                Ok(InstallOutcome::Done(outcome)) => BatchInstallItem::Done {
                    software_id: software_id.clone(),
                    outcome: OutcomeDto::from(outcome),
                },
                Ok(InstallOutcome::AwaitingElevation(handoff)) => {
                    let install_id = handoff.install_id().to_owned();
                    let envelope = EnvelopeDto::from(handoff.envelope());
                    self.prune_expired_handoffs();
                    lock::lock(&self.handoffs).insert(install_id.clone(), *handoff);
                    BatchInstallItem::AwaitingElevation {
                        software_id: software_id.clone(),
                        install_id,
                        envelope,
                    }
                }
                Ok(_) => BatchInstallItem::Failed {
                    software_id: software_id.clone(),
                    error: batch_error(Error::Larder(larder::Error::Internal(
                        "unexpected batch install outcome".to_owned(),
                    ))),
                },
                Err(error) => BatchInstallItem::Failed {
                    software_id: software_id.clone(),
                    error: batch_error(Error::Larder(error)),
                },
            });
        }
        Ok(items)
    }

    /// Upgrades a registered software with its configured strategy.
    ///
    /// Suspends when elevation is required; continue with
    /// [`Self::resume_upgrade_elevation`].
    pub async fn upgrade(&self, software_id: &str) -> Result<UpgradeReply> {
        self.upgrade_from(software_id, None).await
    }

    /// Upgrades a registered software on behalf of a window.
    pub(crate) async fn upgrade_from(
        &self,
        software_id: &str,
        window: Option<&str>,
    ) -> Result<UpgradeReply> {
        let _origin = window.map(|window| self.approvals.bind(software_id, window));
        let plan = self.plan_for(software_id)?;
        let strategy = self
            .strategies
            .get(software_id)
            .copied()
            .unwrap_or(UpgradeStrategy::SideBySide);
        let session = self.session();
        match session.upgrade_with_elevation(plan, strategy).await? {
            larder::UpgradeElevationOutcome::Done(outcome) => Ok(UpgradeReply::from(outcome)),
            larder::UpgradeElevationOutcome::AwaitingElevation(handoff) => {
                let install_id = handoff.install_id().to_owned();
                let previous_receipt_id = handoff.previous_receipt_id().map(str::to_owned);
                let previous_version = handoff.previous_version().map(str::to_owned);
                let envelope = EnvelopeDto::from(handoff.envelope());
                self.prune_expired_handoffs();
                lock::lock(&self.upgrade_handoffs).insert(
                    install_id.clone(),
                    UpgradePending {
                        handoff: *handoff,
                        software_id: software_id.to_owned(),
                    },
                );
                Ok(UpgradeReply::AwaitingElevation {
                    install_id,
                    software_id: software_id.to_owned(),
                    previous_receipt_id,
                    previous_version,
                    envelope,
                })
            }
            _ => Err(Error::Larder(larder::Error::Internal(
                "unexpected upgrade outcome".to_owned(),
            ))),
        }
    }

    /// Continues a suspended upgrade after its envelope was executed.
    pub async fn resume_upgrade_elevation(
        &self,
        install_id: &str,
        executed_actions: usize,
    ) -> Result<UpgradeReply> {
        self.resume_upgrade_elevation_from(install_id, executed_actions, None)
            .await
    }

    /// Continues a suspended upgrade on behalf of a window.
    pub(crate) async fn resume_upgrade_elevation_from(
        &self,
        install_id: &str,
        executed_actions: usize,
        window: Option<&str>,
    ) -> Result<UpgradeReply> {
        let pending = self.take_upgrade_handoff(install_id)?;
        let software_id = pending.software_id;
        let _install_origin = window.map(|window| self.approvals.bind(install_id, window));
        let _software_origin = window.map(|window| self.approvals.bind(&software_id, window));
        let previous_receipt_id = pending.handoff.previous_receipt_id().map(str::to_owned);
        let previous_version = pending.handoff.previous_version().map(str::to_owned);
        let session = self.session();
        match session
            .resume_upgrade_after_elevation(pending.handoff, ElevationResult { executed_actions })
            .await?
        {
            larder::UpgradeElevationOutcome::Done(outcome) => Ok(UpgradeReply::from(outcome)),
            larder::UpgradeElevationOutcome::AwaitingElevation(handoff) => {
                let install_id = handoff.install_id().to_owned();
                let envelope = EnvelopeDto::from(handoff.envelope());
                self.prune_expired_handoffs();
                lock::lock(&self.upgrade_handoffs).insert(
                    install_id.clone(),
                    UpgradePending {
                        handoff: *handoff,
                        software_id: software_id.clone(),
                    },
                );
                Ok(UpgradeReply::AwaitingElevation {
                    install_id,
                    software_id,
                    previous_receipt_id,
                    previous_version,
                    envelope,
                })
            }
            _ => Err(Error::Larder(larder::Error::Internal(
                "unexpected upgrade outcome".to_owned(),
            ))),
        }
    }

    /// Uninstalls one recorded install.
    pub async fn uninstall(&self, install_id: &str) -> Result<UninstallReply> {
        self.uninstall_from(install_id, None).await
    }

    /// Uninstalls one recorded install on behalf of a window.
    pub(crate) async fn uninstall_from(
        &self,
        install_id: &str,
        window: Option<&str>,
    ) -> Result<UninstallReply> {
        let _origin = window.map(|window| self.approvals.bind(install_id, window));
        let session = self.session();
        match session.uninstall_with_elevation(install_id).await? {
            ElevationUninstallOutcome::Done(outcome) => Ok(UninstallReply::Done {
                outcome: UninstallOutcomeDto::from(outcome),
            }),
            ElevationUninstallOutcome::AwaitingElevation(handoff) => {
                let install_id = handoff.install_id().to_owned();
                let envelope = EnvelopeDto::from(handoff.envelope());
                self.prune_expired_handoffs();
                lock::lock(&self.uninstall_handoffs).insert(install_id.clone(), *handoff);
                Ok(UninstallReply::AwaitingElevation {
                    install_id,
                    envelope,
                })
            }
            _ => Err(Error::Larder(larder::Error::Internal(
                "unexpected uninstall outcome".to_owned(),
            ))),
        }
    }

    /// Answers a pending approval request. Unknown ids are rejected.
    pub fn resolve_approval(&self, request_id: u64, approve: bool) -> Result<()> {
        self.resolve_approval_inner(request_id, approve, None)
    }

    /// Answers a pending approval on behalf of a window.
    ///
    /// A request owned by another window is treated as unknown.
    pub(crate) fn resolve_approval_from(
        &self,
        request_id: u64,
        approve: bool,
        window: &str,
    ) -> Result<()> {
        self.resolve_approval_inner(request_id, approve, Some(window))
    }

    fn resolve_approval_inner(
        &self,
        request_id: u64,
        approve: bool,
        window: Option<&str>,
    ) -> Result<()> {
        let pending = self
            .approvals
            .take_for(request_id, window)
            .ok_or(Error::UnknownApproval(request_id))?;
        pending
            .sender
            .send(approve)
            .map_err(|_| Error::UnknownApproval(request_id))
    }

    /// Rejects every approval owned by a window that is going away.
    pub(crate) fn reject_window_approvals(&self, window: &str) {
        self.approvals.reject_owner(window);
    }

    /// The full envelope for a suspended install, for the Rust host only.
    ///
    /// The WebView receives a redacted DTO; hosts use this to pass the envelope
    /// to an elevated helper and then call [`Self::resume_elevation`]. Expired
    /// envelopes are dropped and reported as missing.
    pub fn pending_elevation(&self, install_id: &str) -> Option<ElevationEnvelope> {
        let now = now_unix();
        {
            let mut handoffs = lock::lock(&self.handoffs);
            if handoffs
                .get(install_id)
                .is_some_and(|handoff| handoff.envelope().expires_at_unix <= now)
            {
                handoffs.remove(install_id);
                return None;
            }
            if let Some(handoff) = handoffs.get(install_id) {
                return Some(handoff.envelope().clone());
            }
        }

        let mut upgrades = lock::lock(&self.upgrade_handoffs);
        if upgrades
            .get(install_id)
            .is_some_and(|pending| pending.handoff.envelope().expires_at_unix <= now)
        {
            upgrades.remove(install_id);
            return None;
        }
        upgrades
            .get(install_id)
            .map(|pending| pending.handoff.envelope().clone())
    }

    /// Removes and returns a live install handoff.
    fn take_handoff(&self, install_id: &str) -> Result<larder::ElevationHandoff> {
        take_live_handoff(&self.handoffs, install_id)
    }

    /// Removes and returns a live upgrade handoff.
    fn take_upgrade_handoff(&self, install_id: &str) -> Result<UpgradePending> {
        take_live_handoff(&self.upgrade_handoffs, install_id)
    }

    /// Removes and returns a live uninstall handoff.
    fn take_uninstall_handoff(&self, install_id: &str) -> Result<larder::UninstallHandoff> {
        take_live_handoff(&self.uninstall_handoffs, install_id)
    }

    /// Drops expired handoffs so a long-running app cannot accumulate them.
    fn prune_expired_handoffs(&self) {
        let now = now_unix();
        lock::lock(&self.handoffs).retain(|_, handoff| handoff.envelope().expires_at_unix > now);
        lock::lock(&self.upgrade_handoffs)
            .retain(|_, pending| pending.handoff.envelope().expires_at_unix > now);
        lock::lock(&self.uninstall_handoffs)
            .retain(|_, handoff| handoff.envelope().expires_at_unix > now);
    }

    /// Continues a suspended install after its envelope was executed.
    pub async fn resume_elevation(
        &self,
        install_id: &str,
        executed_actions: usize,
    ) -> Result<OutcomeDto> {
        self.resume_elevation_from(install_id, executed_actions, None)
            .await
    }

    /// Continues a suspended install on behalf of a window.
    pub(crate) async fn resume_elevation_from(
        &self,
        install_id: &str,
        executed_actions: usize,
        window: Option<&str>,
    ) -> Result<OutcomeDto> {
        let _origin = window.map(|window| self.approvals.bind(install_id, window));
        let handoff = self.take_handoff(install_id)?;
        let session = self.session();
        let outcome = session
            .resume_after_elevation(handoff, ElevationResult { executed_actions })
            .await?;
        Ok(OutcomeDto::from(outcome))
    }

    /// Journals left behind by crashed jobs, with the software they belong to.
    pub async fn recovery_status(&self) -> Result<Vec<RecoveryItemDto>> {
        let Some(store) = &self.receipt_store else {
            return Ok(Vec::new());
        };
        Ok(store
            .orphan_journals()
            .await?
            .iter()
            .map(RecoveryItemDto::from)
            .collect())
    }

    /// Abandons, rolls back, or resumes one orphan journal.
    ///
    /// [`RecoveryAction::Resume`] needs the software id so the plan can be
    /// resolved from the catalog; rollback and abandon need nothing else. A
    /// resumed install that still needs privileges returns `AwaitingElevation`
    /// and the envelope is kept for `resume_elevation`.
    pub async fn recover(
        &self,
        install_id: &str,
        action: RecoveryAction,
        software_id: Option<&str>,
    ) -> Result<RecoveryReply> {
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
    ) -> Result<RecoveryReply> {
        let _install_origin = window.map(|window| self.approvals.bind(install_id, window));
        let _software_origin = match (window, software_id) {
            (Some(window), Some(software_id)) => Some(self.approvals.bind(software_id, window)),
            _ => None,
        };
        let session = self.session();
        match action {
            RecoveryAction::Abandon => {
                session.abandon_recovery(install_id).await?;
                Ok(RecoveryReply::Abandoned)
            }
            RecoveryAction::Rollback => {
                let report = session.rollback_recovery(install_id).await?;
                Ok(RecoveryReply::RolledBack {
                    report: RollbackReportDto::from(report),
                })
            }
            RecoveryAction::Resume => {
                let software_id = software_id.ok_or(Error::MissingSoftwareId)?;
                let plan = self.plan_for(software_id)?;
                match session.resume_recovery(plan, install_id).await? {
                    InstallOutcome::Done(outcome) => Ok(RecoveryReply::Resumed {
                        outcome: OutcomeDto::from(outcome),
                    }),
                    InstallOutcome::AwaitingElevation(handoff) => {
                        let install_id = handoff.install_id().to_owned();
                        let envelope = EnvelopeDto::from(handoff.envelope());
                        self.prune_expired_handoffs();
                        lock::lock(&self.handoffs).insert(install_id.clone(), *handoff);
                        Ok(RecoveryReply::AwaitingElevation {
                            install_id,
                            software_id: software_id.to_owned(),
                            envelope,
                        })
                    }
                    _ => Err(Error::Larder(larder::Error::Internal(
                        "unexpected resume outcome".to_owned(),
                    ))),
                }
            }
        }
    }

    /// Continues a suspended uninstall after its envelope was executed.
    pub async fn resume_uninstall_elevation(
        &self,
        install_id: &str,
        executed_actions: usize,
    ) -> Result<UninstallOutcomeDto> {
        self.resume_uninstall_elevation_from(install_id, executed_actions, None)
            .await
    }

    /// Continues a suspended uninstall on behalf of a window.
    pub(crate) async fn resume_uninstall_elevation_from(
        &self,
        install_id: &str,
        executed_actions: usize,
        window: Option<&str>,
    ) -> Result<UninstallOutcomeDto> {
        let _origin = window.map(|window| self.approvals.bind(install_id, window));
        let handoff = self.take_uninstall_handoff(install_id)?;
        let session = self.session();
        let outcome = session
            .resume_uninstall_after_elevation(handoff, ElevationResult { executed_actions })
            .await?;
        Ok(UninstallOutcomeDto::from(outcome))
    }

    /// Cancels every in-flight job and clears pending UI state.
    ///
    /// Pending approvals are rejected (fail closed), elevation handoffs are
    /// dropped, and, when a factory is available, a fresh session replaces the
    /// cancelled one so later installs work again.
    pub fn cancel(&self) -> Result<()> {
        let mut state = lock::write(&self.state);
        state.cancel.cancel();

        self.approvals.reject_all();

        lock::lock(&self.handoffs).clear();
        lock::lock(&self.upgrade_handoffs).clear();
        lock::lock(&self.uninstall_handoffs).clear();

        if let Some(factory) = state.factory.clone() {
            let cancel = CancellationToken::new();
            let session = factory.build(cancel.clone())?;
            state.session = session;
            state.cancel = cancel;
        }

        Ok(())
    }
}

fn batch_error(error: Error) -> BatchErrorDto {
    BatchErrorDto {
        code: error.code().to_owned(),
        message: error.to_string(),
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}

trait ExpiringHandoff {
    fn expires_at_unix(&self) -> u64;
}

impl ExpiringHandoff for larder::ElevationHandoff {
    fn expires_at_unix(&self) -> u64 {
        self.envelope().expires_at_unix
    }
}

impl ExpiringHandoff for larder::UninstallHandoff {
    fn expires_at_unix(&self) -> u64 {
        self.envelope().expires_at_unix
    }
}

impl ExpiringHandoff for UpgradePending {
    fn expires_at_unix(&self) -> u64 {
        self.handoff.envelope().expires_at_unix
    }
}

fn take_live_handoff<H: ExpiringHandoff>(
    handoffs: &Mutex<HashMap<String, H>>,
    install_id: &str,
) -> Result<H> {
    let now = now_unix();
    let mut handoffs = lock::lock(handoffs);
    if handoffs
        .get(install_id)
        .is_some_and(|handoff| handoff.expires_at_unix() <= now)
    {
        handoffs.remove(install_id);
        return Err(Error::MissingHandoff(install_id.to_owned()));
    }
    handoffs
        .remove(install_id)
        .ok_or_else(|| Error::MissingHandoff(install_id.to_owned()))
}

#[cfg(test)]
mod tests {
    use tokio::sync::oneshot;

    use super::ApprovalSenders;

    #[test]
    fn poisoned_approval_locks_are_recovered() {
        let approvals = ApprovalSenders::default();
        let poisoned = approvals.clone();
        let _ = std::thread::spawn(move || {
            let _guard = poisoned.pending.lock().expect("initial lock");
            panic!("poison the approval lock");
        })
        .join();

        let (sender, _receiver) = oneshot::channel();
        approvals.insert(1, sender, None);
        assert!(!approvals.is_empty());
        approvals.reject_all();
    }

    #[test]
    fn approvals_are_bound_to_the_requesting_window() {
        let approvals = ApprovalSenders::default();
        let (sender, receiver) = oneshot::channel();
        approvals.insert(7, sender, Some("main".to_owned()));

        assert!(approvals.take_for(7, Some("settings")).is_none());
        assert!(
            !approvals.is_empty(),
            "a foreign window must not consume the request"
        );

        let pending = approvals
            .take_for(7, Some("main"))
            .expect("owner may answer");
        pending.sender.send(true).expect("decision");
        assert!(receiver.blocking_recv().expect("decision"));
    }

    #[test]
    fn host_code_can_answer_any_approval() {
        let approvals = ApprovalSenders::default();
        let (sender, _receiver) = oneshot::channel();
        approvals.insert(7, sender, Some("main".to_owned()));

        assert!(approvals.take_for(7, None).is_some());
    }

    #[test]
    fn rejecting_a_window_leaves_other_requests_pending() {
        let approvals = ApprovalSenders::default();
        let (main_sender, main_receiver) = oneshot::channel();
        let (settings_sender, mut settings_receiver) = oneshot::channel();
        approvals.insert(1, main_sender, Some("main".to_owned()));
        approvals.insert(2, settings_sender, Some("settings".to_owned()));

        approvals.reject_owner("main");

        assert_eq!(main_receiver.blocking_recv(), Ok(false));
        assert!(settings_receiver.try_recv().is_err());
        assert!(approvals.take_for(2, None).is_some());
    }

    #[test]
    fn concurrent_jobs_keep_the_oldest_window_binding() {
        let approvals = ApprovalSenders::default();
        let first = approvals.bind("software-a", "main");
        let second = approvals.bind("software-a", "settings");

        assert_eq!(
            approvals.owner_for(None, "software-a").as_deref(),
            Some("main")
        );

        drop(first);
        assert_eq!(
            approvals.owner_for(None, "software-a").as_deref(),
            Some("settings")
        );

        drop(second);
        assert_eq!(approvals.owner_for(None, "software-a"), None);
    }

    #[test]
    fn origins_resolve_by_install_id_then_software_id() {
        let approvals = ApprovalSenders::default();
        let software_origin = approvals.bind("software-a", "main");

        assert_eq!(
            approvals.owner_for(None, "software-a").as_deref(),
            Some("main")
        );

        let install_origin = approvals.bind("install-1", "settings");
        assert_eq!(
            approvals
                .owner_for(Some("install-1"), "software-a")
                .as_deref(),
            Some("settings")
        );

        drop(install_origin);
        drop(software_origin);
        assert_eq!(approvals.owner_for(Some("install-1"), "software-a"), None);
    }
}
