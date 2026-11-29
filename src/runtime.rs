use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use larder::{
    CancellationToken, ElevationEnvelope, ElevationResult, ElevationUninstallOutcome,
    InstallOutcome, InstallPlan, ReceiptStore, Session, UpgradeStrategy,
};
use tokio::sync::oneshot;

use crate::error::{Error, Result};
use crate::models::{
    CatalogItemDto, EnvelopeDto, InstallReply, InstalledItemDto, OutcomeDto, RecoveryItemDto,
    RecoveryReply, RollbackReportDto, UninstallOutcomeDto, UninstallReply, UpgradeReply,
};

/// Senders used to answer in-flight approval requests from the WebView.
pub type ApprovalSenders = Arc<Mutex<HashMap<u64, oneshot::Sender<bool>>>>;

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
    uninstall_handoffs: Mutex<HashMap<String, larder::UninstallHandoff>>,
    receipt_store: Option<Arc<dyn ReceiptStore>>,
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
        self.catalog
            .read()
            .expect("catalog lock")
            .iter()
            .map(CatalogItemDto::from)
            .collect()
    }

    /// Adds a registered plan, or replaces the plan with the same software id.
    ///
    /// Hosts use this to publish a new version after fetching a remote
    /// catalog; the WebView still cannot register plans.
    pub fn upsert_catalog(&self, plan: InstallPlan) {
        let mut catalog = self.catalog.write().expect("catalog lock");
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
        self.catalog
            .read()
            .expect("catalog lock")
            .iter()
            .find(|plan| plan.software().id == software_id)
            .cloned()
            .ok_or_else(|| Error::UnknownSoftware(software_id.to_owned()))
    }

    fn session(&self) -> Session {
        self.state.read().expect("session lock").session.clone()
    }

    /// Installs a registered software, suspending when elevation is required.
    pub async fn install(&self, software_id: &str) -> Result<InstallReply> {
        let plan = self.plan_for(software_id)?;
        let session = self.session();
        match session.install_with_elevation(plan).await? {
            InstallOutcome::Done(outcome) => Ok(InstallReply::Done {
                outcome: OutcomeDto::from(outcome),
            }),
            InstallOutcome::AwaitingElevation(handoff) => {
                let install_id = handoff.install_id().to_owned();
                let envelope = EnvelopeDto::from(handoff.envelope());
                self.handoffs
                    .lock()
                    .expect("handoff lock")
                    .insert(install_id.clone(), *handoff);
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

    /// Upgrades a registered software with its configured strategy.
    pub async fn upgrade(&self, software_id: &str) -> Result<UpgradeReply> {
        let plan = self.plan_for(software_id)?;
        let strategy = self
            .strategies
            .get(software_id)
            .copied()
            .unwrap_or(UpgradeStrategy::SideBySide);
        let session = self.session();
        let outcome = session.upgrade_with(plan, strategy).await?;
        Ok(UpgradeReply::from(outcome))
    }

    /// Uninstalls one recorded install.
    pub async fn uninstall(&self, install_id: &str) -> Result<UninstallReply> {
        let session = self.session();
        match session.uninstall_with_elevation(install_id).await? {
            ElevationUninstallOutcome::Done(outcome) => Ok(UninstallReply::Done {
                outcome: UninstallOutcomeDto::from(outcome),
            }),
            ElevationUninstallOutcome::AwaitingElevation(handoff) => {
                let install_id = handoff.install_id().to_owned();
                let envelope = EnvelopeDto::from(handoff.envelope());
                self.uninstall_handoffs
                    .lock()
                    .expect("uninstall handoff lock")
                    .insert(install_id.clone(), *handoff);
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
        let sender = self
            .approvals
            .lock()
            .expect("approval lock")
            .remove(&request_id)
            .ok_or(Error::UnknownApproval(request_id))?;
        sender
            .send(approve)
            .map_err(|_| Error::UnknownApproval(request_id))
    }

    /// The full envelope for a suspended install, for the Rust host only.
    ///
    /// The WebView receives a redacted DTO; hosts use this to pass the envelope
    /// to an elevated helper and then call [`Self::resume_elevation`].
    pub fn pending_elevation(&self, install_id: &str) -> Option<ElevationEnvelope> {
        self.handoffs
            .lock()
            .expect("handoff lock")
            .get(install_id)
            .map(|handoff| handoff.envelope().clone())
    }

    /// Continues a suspended install after its envelope was executed.
    pub async fn resume_elevation(
        &self,
        install_id: &str,
        executed_actions: usize,
    ) -> Result<OutcomeDto> {
        let handoff = self
            .handoffs
            .lock()
            .expect("handoff lock")
            .remove(install_id)
            .ok_or_else(|| Error::MissingHandoff(install_id.to_owned()))?;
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
    /// `resume` needs the software id so the plan can be resolved from the
    /// catalog; `rollback` and `abandon` need nothing else. A resumed install
    /// that still needs privileges returns `AwaitingElevation` and the
    /// envelope is kept for `resume_elevation`.
    pub async fn recover(
        &self,
        install_id: &str,
        action: &str,
        software_id: Option<&str>,
    ) -> Result<RecoveryReply> {
        let session = self.session();
        match action {
            "abandon" => {
                session.abandon_recovery(install_id).await?;
                Ok(RecoveryReply::Abandoned)
            }
            "rollback" => {
                let report = session.rollback_recovery(install_id).await?;
                Ok(RecoveryReply::RolledBack {
                    report: RollbackReportDto::from(report),
                })
            }
            "resume" => {
                let software_id = software_id.ok_or(Error::MissingSoftwareId)?;
                let plan = self.plan_for(software_id)?;
                match session.resume_recovery(plan, install_id).await? {
                    InstallOutcome::Done(outcome) => Ok(RecoveryReply::Resumed {
                        outcome: OutcomeDto::from(outcome),
                    }),
                    InstallOutcome::AwaitingElevation(handoff) => {
                        let install_id = handoff.install_id().to_owned();
                        let envelope = EnvelopeDto::from(handoff.envelope());
                        self.handoffs
                            .lock()
                            .expect("handoff lock")
                            .insert(install_id.clone(), *handoff);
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
            other => Err(Error::UnsupportedRecoveryAction(other.to_owned())),
        }
    }

    /// Continues a suspended uninstall after its envelope was executed.
    pub async fn resume_uninstall_elevation(
        &self,
        install_id: &str,
        executed_actions: usize,
    ) -> Result<UninstallOutcomeDto> {
        let handoff = self
            .uninstall_handoffs
            .lock()
            .expect("uninstall handoff lock")
            .remove(install_id)
            .ok_or_else(|| Error::MissingHandoff(install_id.to_owned()))?;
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
        let mut state = self.state.write().expect("session lock");
        state.cancel.cancel();

        {
            let mut approvals = self.approvals.lock().expect("approval lock");
            for (_, sender) in approvals.drain() {
                let _ = sender.send(false);
            }
        }

        self.handoffs.lock().expect("handoff lock").clear();
        self.uninstall_handoffs
            .lock()
            .expect("uninstall handoff lock")
            .clear();

        if let Some(factory) = state.factory.clone() {
            let cancel = CancellationToken::new();
            let session = factory.build(cancel.clone())?;
            state.session = session;
            state.cancel = cancel;
        }

        Ok(())
    }
}
