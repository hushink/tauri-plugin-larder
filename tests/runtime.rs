use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use larder::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, CancellationToken, ElevationAction,
    ElevationPlan, Error as LarderError, InstallCtx, InstallPlan, InstalledArtifact, Installer,
    Journal, JsonReceiptStore, Manifest, Receipt, ReceiptStore, RiskKind, RiskLevel, RiskPolicy,
    Scope, Session,
};
use larder_testkit::{FakeFetcher, RecordingInstaller, RecordingSink};
use tauri_plugin_larder::{
    ApprovalGateway, ApprovalRequestDto, ApprovalSenders, BatchInstallItem, Error, EventDto,
    GatewayApprovalBroker, InstallReply, LarderRuntime, RecoveryAction, RecoveryReply,
    SessionFactory, UninstallReply, UpgradeReply,
};

const ARCHIVE_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

const MSI_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.msi" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "windows.msi", product_code = "{GUID}" }
"#;

const PKG_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.pkg" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "macos.pkg" }
"#;

const OTHER_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "other-app"
name = "Other App"
version = "2.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/other.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

const ELEVATED_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "elevated-app"
name = "Elevated App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/elevated.pkg" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "macos.pkg" }
"#;

const ELEVATED_OLD_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "elevated-app"
name = "Elevated App"
version = "0.9.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/elevated-old.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

const UNSUPPORTED_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "unsupported-app"
name = "Unsupported App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/unsupported.bin" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "custom", name = "missing" }
"#;

struct FixedGateway {
    approve: bool,
    requests: Mutex<Vec<ApprovalRequest>>,
}

impl FixedGateway {
    fn new(approve: bool) -> Self {
        Self {
            approve,
            requests: Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<ApprovalRequest> {
        self.requests.lock().expect("requests lock").clone()
    }
}

#[async_trait]
impl ApprovalGateway for FixedGateway {
    async fn approve(&self, request: &ApprovalRequest) -> bool {
        self.requests
            .lock()
            .expect("requests lock")
            .push(request.clone());
        self.approve
    }
}

struct CancellingGateway {
    cancel: CancellationToken,
}

#[async_trait]
impl ApprovalGateway for CancellingGateway {
    async fn approve(&self, _request: &ApprovalRequest) -> bool {
        self.cancel.cancel();
        true
    }
}

struct SlowGateway;

#[async_trait]
impl ApprovalGateway for SlowGateway {
    async fn approve(&self, _request: &ApprovalRequest) -> bool {
        tokio::time::sleep(Duration::from_secs(60)).await;
        true
    }
}

async fn approval_request() -> ApprovalRequest {
    let fixture = fixture(&[MSI_MANIFEST], true);
    fixture.runtime.install("demo-app").await.expect("install");
    fixture
        .gateway
        .requests()
        .into_iter()
        .next()
        .expect("approval request")
}

struct ElevatingInstaller;

#[async_trait]
impl Installer for ElevatingInstaller {
    fn kind(&self) -> &'static str {
        "macos.pkg"
    }

    fn elevation_actions(
        &self,
        ctx: &InstallCtx<'_>,
    ) -> Result<Option<ElevationPlan>, LarderError> {
        Ok(Some(ElevationPlan::new(vec![ElevationAction::CreateDir {
            path: std::env::temp_dir().join(format!("larder-plugin-{}", ctx.artifact.id)),
        }])))
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, LarderError> {
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: Vec::new(),
            directories: Vec::new(),
        })
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    _receipts: tempfile::TempDir,
    _work: tempfile::TempDir,
    root: PathBuf,
    runtime: LarderRuntime,
    approvals: ApprovalSenders,
    gateway: Arc<FixedGateway>,
    sink: Arc<RecordingSink>,
    session: Session,
    store: Arc<JsonReceiptStore>,
    cancel: CancellationToken,
}

fn fixture(manifests: &[&str], approve: bool) -> Fixture {
    fixture_with_ttl(manifests, approve, None)
}

fn fixture_with_ttl(manifests: &[&str], approve: bool, elevation_ttl: Option<Duration>) -> Fixture {
    let root = tempfile::tempdir().expect("root");
    let receipts = tempfile::tempdir().expect("receipts");
    let work = tempfile::tempdir().expect("work");
    let gateway = Arc::new(FixedGateway::new(approve));
    let sink = Arc::new(RecordingSink::default());
    let approvals = ApprovalSenders::default();
    let store = Arc::new(JsonReceiptStore::new(receipts.path()));
    let cancel = CancellationToken::new();

    let mut builder = Session::builder()
        .fetcher(Arc::new(FakeFetcher::new(b"hello")))
        .installer(Arc::new(RecordingInstaller::new("archive.zip")))
        .installer(Arc::new(RecordingInstaller::new("windows.msi")))
        .installer(Arc::new(ElevatingInstaller))
        .receipt_store(store.clone())
        .event_sink(sink.clone())
        .approval_broker(Arc::new(GatewayApprovalBroker::new(gateway.clone())))
        .risk_policy(
            RiskPolicy::default()
                .with(RiskKind::DestructiveDelete, RiskLevel::Allow)
                .with(RiskKind::RunScript, RiskLevel::Allow),
        )
        .work_dir(work.path())
        .cancel_token(cancel.clone());
    if let Some(ttl) = elevation_ttl {
        builder = builder.elevation_ttl(ttl);
    }
    let session = builder.build().expect("session");

    let plans: Vec<_> = manifests
        .iter()
        .map(|manifest| {
            let manifest = Manifest::from_toml(manifest).expect("manifest");
            let software_id = manifest.software.first().expect("software").id.clone();
            manifest
                .plan(&software_id)
                .expect("software")
                .private_root(root.path())
        })
        .collect();

    let runtime = LarderRuntime::new(
        session.clone(),
        cancel.clone(),
        plans,
        approvals.clone(),
        HashMap::new(),
        Some(store.clone()),
    );

    Fixture {
        root: root.path().to_path_buf(),
        _root: root,
        _receipts: receipts,
        _work: work,
        runtime,
        approvals,
        gateway,
        sink,
        session,
        store,
        cancel,
    }
}

struct TestSessionFactory {
    work: PathBuf,
    store: Arc<JsonReceiptStore>,
    gateway: Arc<FixedGateway>,
}

impl SessionFactory for TestSessionFactory {
    fn build(&self, cancel: CancellationToken) -> tauri_plugin_larder::Result<Session> {
        Session::builder()
            .fetcher(Arc::new(FakeFetcher::new(b"hello")))
            .installer(Arc::new(RecordingInstaller::new("archive.zip")))
            .installer(Arc::new(RecordingInstaller::new("windows.msi")))
            .installer(Arc::new(ElevatingInstaller))
            .receipt_store(self.store.clone())
            .approval_broker(Arc::new(GatewayApprovalBroker::new(self.gateway.clone())))
            .risk_policy(RiskPolicy::default().with(RiskKind::DestructiveDelete, RiskLevel::Allow))
            .work_dir(self.work.clone())
            .cancel_token(cancel)
            .build()
            .map_err(Into::into)
    }
}

struct FactoryFixture {
    _root: tempfile::TempDir,
    _receipts: tempfile::TempDir,
    _work: tempfile::TempDir,
    runtime: LarderRuntime,
}

fn factory_fixture(manifests: &[&str]) -> FactoryFixture {
    let root = tempfile::tempdir().expect("root");
    let receipts = tempfile::tempdir().expect("receipts");
    let work = tempfile::tempdir().expect("work");
    let store = Arc::new(JsonReceiptStore::new(receipts.path()));
    let gateway = Arc::new(FixedGateway::new(true));
    let approvals = ApprovalSenders::default();
    let factory = Arc::new(TestSessionFactory {
        work: work.path().to_path_buf(),
        store: store.clone(),
        gateway,
    });

    let plans: Vec<_> = manifests
        .iter()
        .map(|manifest| {
            let manifest = Manifest::from_toml(manifest).expect("manifest");
            let software_id = manifest.software.first().expect("software").id.clone();
            manifest
                .plan(&software_id)
                .expect("software")
                .private_root(root.path())
        })
        .collect();

    let runtime = LarderRuntime::with_factory(
        factory,
        CancellationToken::new(),
        plans,
        approvals,
        HashMap::new(),
        Some(store.clone()),
    )
    .expect("runtime");

    FactoryFixture {
        _root: root,
        _receipts: receipts,
        _work: work,
        runtime,
    }
}

#[tokio::test]
async fn catalog_lists_registered_plans_in_order() {
    let fixture = fixture(&[ARCHIVE_MANIFEST, MSI_MANIFEST], true);

    let catalog = fixture.runtime.catalog();

    assert_eq!(catalog.len(), 2);
    assert_eq!(catalog[0].software_id, "demo-app");
    assert_eq!(catalog[0].version, "1.0.0");
    assert_eq!(catalog[0].scope, "private");
    assert_eq!(catalog[0].artifacts.len(), 1);
    assert_eq!(catalog[0].artifacts[0].kind, "archive.zip");
    assert_eq!(catalog[1].software_id, "demo-app");
}

#[tokio::test]
async fn install_returns_done_with_a_receipt() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);

    let reply = fixture.runtime.install("demo-app").await.expect("install");

    let InstallReply::Done { outcome } = reply else {
        panic!("expected a completed install");
    };
    assert_eq!(outcome.installed, vec!["app".to_owned()]);
    assert!(outcome.receipt_id.is_some());
    assert!(
        outcome.paths.install_root.ends_with("demo-app/1.0.0")
            || outcome.paths.install_root.ends_with("demo-app\\1.0.0")
    );
}

#[tokio::test]
async fn install_many_reports_done_and_awaiting_elevation_items() {
    let fixture = fixture(&[ARCHIVE_MANIFEST, ELEVATED_MANIFEST], true);

    let items = fixture
        .runtime
        .install_many(&["demo-app".to_owned(), "elevated-app".to_owned()])
        .await
        .expect("batch install");

    assert_eq!(items.len(), 2);
    let BatchInstallItem::Done {
        software_id,
        outcome,
    } = &items[0]
    else {
        panic!("expected a completed item: {:?}", items[0]);
    };
    assert_eq!(software_id, "demo-app");
    assert!(outcome.receipt_id.is_some());

    let BatchInstallItem::AwaitingElevation {
        software_id,
        install_id,
        envelope,
    } = &items[1]
    else {
        panic!("expected an elevation item: {:?}", items[1]);
    };
    assert_eq!(software_id, "elevated-app");
    assert!(!envelope.actions.is_empty());
    assert!(fixture.runtime.pending_elevation(install_id).is_some());

    let outcome = fixture
        .runtime
        .resume_elevation(install_id, envelope.actions.len())
        .await
        .expect("resume");
    assert_eq!(outcome.installed, ["app"]);
}

#[tokio::test]
async fn install_many_reports_per_item_failures_in_order() {
    let fixture = fixture(&[ARCHIVE_MANIFEST, UNSUPPORTED_MANIFEST], true);

    let items = fixture
        .runtime
        .install_many(&["demo-app".to_owned(), "unsupported-app".to_owned()])
        .await
        .expect("batch install");

    assert_eq!(items.len(), 2);
    assert!(matches!(
        &items[0],
        BatchInstallItem::Done { software_id, .. } if software_id == "demo-app"
    ));
    let BatchInstallItem::Failed { software_id, error } = &items[1] else {
        panic!("expected a failed item: {:?}", items[1]);
    };
    assert_eq!(software_id, "unsupported-app");
    assert_eq!(error.code, "unsupportedInstaller");
}

#[tokio::test]
async fn install_many_rejects_unknown_software_before_starting() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);

    let error = fixture
        .runtime
        .install_many(&["missing".to_owned(), "demo-app".to_owned()])
        .await
        .expect_err("unknown ids must be rejected");

    assert!(
        matches!(error, Error::UnknownSoftware(ref id) if id == "missing"),
        "unexpected error: {error}"
    );
    assert!(
        fixture
            .runtime
            .list_installed()
            .await
            .expect("list installed")
            .is_empty(),
        "no job may start when the batch contains an unknown id"
    );
}

#[tokio::test]
async fn event_dto_maps_engine_events() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);
    fixture.runtime.install("demo-app").await.expect("install");
    let event = fixture
        .sink
        .events()
        .into_iter()
        .next()
        .expect("engine event");

    let dto = EventDto::from(&event);

    assert_eq!(dto.seq, event.seq);
    assert_eq!(dto.software_id, event.software_id);
    assert_eq!(dto.install_id, event.install_id);
    assert_eq!(dto.artifact_id, event.artifact_id);
    assert_eq!(dto.code, event.code);
    assert_eq!(dto.message, event.message);
    assert_ne!(dto.phase, "unknown");
    assert_ne!(dto.severity, "unknown");
    if let Some(progress) = &event.progress {
        let dto_progress = dto.progress.as_ref().expect("progress");
        assert_eq!(dto_progress.downloaded_bytes, progress.downloaded_bytes);
        assert_eq!(dto_progress.total_bytes, progress.total_bytes);
    }
}

#[tokio::test]
async fn unknown_software_is_rejected_without_side_effects() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);

    let error = fixture
        .runtime
        .install("missing")
        .await
        .expect_err("unknown ids must be rejected");

    assert!(
        matches!(error, Error::UnknownSoftware(ref id) if id == "missing"),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn approval_requests_reach_the_gateway() {
    let fixture = fixture(&[MSI_MANIFEST], true);

    fixture.runtime.install("demo-app").await.expect("install");

    let requests = fixture.gateway.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].software_id, "demo-app");
    assert!(
        requests[0]
            .risks
            .iter()
            .any(|risk| risk.kind == RiskKind::SystemPackageManager)
    );

    let dto = ApprovalRequestDto::from(&requests[0]);
    assert_eq!(dto.id, requests[0].id);
    assert_eq!(dto.install_id, requests[0].install_id);
    assert_eq!(dto.software_id, requests[0].software_id);
    assert_eq!(dto.summary_code, requests[0].summary_code);
    assert_eq!(dto.summary, requests[0].summary);
    assert_eq!(dto.risks.len(), requests[0].risks.len());
    assert_eq!(dto.risks[0].kind, requests[0].risks[0].kind.to_string());
    assert_eq!(dto.risks[0].detail, requests[0].risks[0].detail);
}

#[tokio::test]
async fn gateway_rejection_fails_the_install() {
    let fixture = fixture(&[MSI_MANIFEST], false);

    let error = fixture
        .runtime
        .install("demo-app")
        .await
        .expect_err("rejected approval must fail");

    assert!(
        matches!(error, Error::Larder(LarderError::ApprovalDenied { .. })),
        "unexpected error: {error}"
    );
    assert_eq!(fixture.gateway.requests().len(), 1);
}

#[tokio::test]
async fn cancelled_session_broker_rejects_before_asking_the_gateway() {
    let gateway = Arc::new(FixedGateway::new(true));
    let cancel = CancellationToken::new();
    let broker = GatewayApprovalBroker::with_cancel(gateway.clone(), cancel.clone());
    cancel.cancel();

    let decision = broker.request(approval_request().await).await;

    assert_eq!(decision, ApprovalDecision::Reject);
    assert!(
        gateway.requests().is_empty(),
        "a cancelled session must not reach the UI"
    );
}

#[tokio::test]
async fn cancelled_session_broker_rejects_after_the_gateway_approves() {
    let cancel = CancellationToken::new();
    let broker = GatewayApprovalBroker::with_cancel(
        Arc::new(CancellingGateway {
            cancel: cancel.clone(),
        }),
        cancel,
    );

    let decision = broker.request(approval_request().await).await;

    assert_eq!(decision, ApprovalDecision::Reject);
}

#[tokio::test]
async fn approval_timeout_rejects_unanswered_requests() {
    let broker = GatewayApprovalBroker::new(Arc::new(SlowGateway))
        .with_timeout(Some(Duration::from_millis(10)));

    let decision = broker.request(approval_request().await).await;

    assert_eq!(decision, ApprovalDecision::Reject);
}

#[tokio::test]
async fn resolve_approval_answers_pending_requests() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);
    let (sender, receiver) = tokio::sync::oneshot::channel();
    fixture.approvals.insert(7, sender, None);

    fixture
        .runtime
        .resolve_approval(7, true)
        .expect("resolve pending approval");

    assert!(receiver.await.expect("decision"));
}

#[tokio::test]
async fn resolve_approval_rejects_unknown_ids() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);

    let error = fixture
        .runtime
        .resolve_approval(99, true)
        .expect_err("unknown approval ids must be rejected");

    assert!(
        matches!(error, Error::UnknownApproval(99)),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn elevation_install_requests_elevation_approval() {
    let fixture = fixture(&[PKG_MANIFEST], true);

    let reply = fixture.runtime.install("demo-app").await.expect("install");

    assert!(
        matches!(reply, InstallReply::AwaitingElevation { .. }),
        "expected an elevation handoff"
    );
    let requests = fixture.gateway.requests();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0]
            .risks
            .iter()
            .any(|risk| risk.kind == RiskKind::Elevation),
        "elevation installs must ask for elevation approval"
    );
    assert!(
        requests[0]
            .risks
            .iter()
            .any(|risk| risk.kind == RiskKind::SystemPackageManager)
    );
}

#[tokio::test]
async fn elevation_handoff_is_stored_and_resumable() {
    let fixture = fixture(&[PKG_MANIFEST], true);

    let reply = fixture.runtime.install("demo-app").await.expect("install");

    let InstallReply::AwaitingElevation {
        install_id,
        software_id,
        envelope,
    } = reply
    else {
        panic!("expected an elevation handoff");
    };
    assert_eq!(software_id, "demo-app");
    assert_eq!(envelope.actions.len(), 1);

    let error = fixture
        .runtime
        .resume_elevation(&install_id, 0)
        .await
        .expect_err("a mismatched action count must be rejected");
    assert!(
        matches!(error, Error::Larder(LarderError::Elevation(_))),
        "unexpected error: {error}"
    );

    let error = fixture
        .runtime
        .resume_elevation(&install_id, envelope.actions.len())
        .await
        .expect_err("a rejected resume consumes its handoff");
    assert!(
        matches!(error, Error::MissingHandoff(ref id) if id == &install_id),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn expired_elevation_handoffs_are_dropped() {
    let fixture = fixture_with_ttl(&[PKG_MANIFEST], true, Some(Duration::ZERO));
    let reply = fixture.runtime.install("demo-app").await.expect("install");
    let InstallReply::AwaitingElevation {
        install_id,
        envelope,
        ..
    } = reply
    else {
        panic!("expected an elevation handoff");
    };

    assert!(
        fixture.runtime.pending_elevation(&install_id).is_none(),
        "an expired handoff must not be readable"
    );

    let error = fixture
        .runtime
        .resume_elevation(&install_id, envelope.actions.len())
        .await
        .expect_err("an expired handoff must not resume");
    assert!(
        matches!(error, Error::MissingHandoff(ref id) if id == &install_id),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn pending_elevation_returns_the_approval_envelope_to_the_host() {
    let fixture = fixture(&[PKG_MANIFEST], true);
    let reply = fixture.runtime.install("demo-app").await.expect("install");
    let InstallReply::AwaitingElevation {
        install_id,
        envelope,
        ..
    } = reply
    else {
        panic!("expected an elevation handoff");
    };

    let pending = fixture
        .runtime
        .pending_elevation(&install_id)
        .expect("pending envelope");

    assert_eq!(pending.plan_digest, envelope.plan_digest);
    assert_eq!(pending.plan.actions.len(), envelope.actions.len());
    assert!(fixture.runtime.pending_elevation("missing").is_none());

    fixture.runtime.cancel().expect("cancel");
    assert!(
        fixture.runtime.pending_elevation(&install_id).is_none(),
        "cancel must drop the handoff"
    );
}

#[tokio::test]
async fn resumed_elevation_completes_the_install() {
    let fixture = fixture(&[PKG_MANIFEST], true);

    let reply = fixture.runtime.install("demo-app").await.expect("install");
    let InstallReply::AwaitingElevation {
        install_id,
        envelope,
        ..
    } = &reply
    else {
        panic!("expected an elevation handoff");
    };
    let executed_actions = envelope.actions.len();

    let outcome = fixture
        .runtime
        .resume_elevation(install_id, executed_actions)
        .await
        .expect("resume");

    assert_eq!(outcome.installed, vec!["app".to_owned()]);
    assert!(outcome.receipt_id.is_some());
}

#[tokio::test]
async fn elevated_upgrade_suspends_and_resumes() {
    let fixture = fixture(&[ELEVATED_MANIFEST], true);
    let old_plan = Manifest::from_toml(ELEVATED_OLD_MANIFEST)
        .expect("manifest")
        .plan("elevated-app")
        .expect("software")
        .private_root(fixture.root.clone());
    let old = fixture
        .session
        .install(old_plan)
        .await
        .expect("seed old version");
    let old_receipt = old.receipt_id.expect("old receipt");

    let reply = fixture
        .runtime
        .upgrade("elevated-app")
        .await
        .expect("upgrade");
    let UpgradeReply::AwaitingElevation {
        install_id,
        software_id,
        previous_receipt_id,
        previous_version,
        envelope,
    } = reply
    else {
        panic!("expected an elevation handoff: {reply:?}");
    };
    assert_eq!(software_id, "elevated-app");
    assert_eq!(previous_receipt_id.as_deref(), Some(old_receipt.as_str()));
    assert_eq!(previous_version.as_deref(), Some("0.9.0"));
    assert!(fixture.runtime.pending_elevation(&install_id).is_some());

    let reply = fixture
        .runtime
        .resume_upgrade_elevation(&install_id, envelope.actions.len())
        .await
        .expect("resume upgrade");
    let UpgradeReply::Done { outcome, previous } = reply else {
        panic!("expected a completed upgrade");
    };
    assert_eq!(outcome.installed, ["app"]);
    let previous = previous.expect("previous version");
    assert_eq!(previous.receipt_id, old_receipt);
    assert!(previous.removed);

    let installed = fixture
        .runtime
        .list_installed()
        .await
        .expect("list installed");
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].software_version, "1.0.0");
}

#[tokio::test]
async fn expired_upgrade_handoffs_are_dropped() {
    let fixture = fixture_with_ttl(&[ELEVATED_MANIFEST], true, Some(Duration::ZERO));
    let old_plan = Manifest::from_toml(ELEVATED_OLD_MANIFEST)
        .expect("manifest")
        .plan("elevated-app")
        .expect("software")
        .private_root(fixture.root.clone());
    fixture
        .session
        .install(old_plan)
        .await
        .expect("seed old version");

    let reply = fixture
        .runtime
        .upgrade("elevated-app")
        .await
        .expect("upgrade");
    let UpgradeReply::AwaitingElevation {
        install_id,
        envelope,
        ..
    } = reply
    else {
        panic!("expected an elevation handoff");
    };

    assert!(
        fixture.runtime.pending_elevation(&install_id).is_none(),
        "an expired upgrade handoff must not be readable"
    );
    let error = fixture
        .runtime
        .resume_upgrade_elevation(&install_id, envelope.actions.len())
        .await
        .expect_err("an expired upgrade handoff must not resume");
    assert!(
        matches!(error, Error::MissingHandoff(ref id) if id == &install_id),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn cancel_clears_upgrade_handoffs() {
    let fixture = fixture(&[ELEVATED_MANIFEST], true);
    let old_plan = Manifest::from_toml(ELEVATED_OLD_MANIFEST)
        .expect("manifest")
        .plan("elevated-app")
        .expect("software")
        .private_root(fixture.root.clone());
    fixture
        .session
        .install(old_plan)
        .await
        .expect("seed old version");

    let reply = fixture
        .runtime
        .upgrade("elevated-app")
        .await
        .expect("upgrade");
    let UpgradeReply::AwaitingElevation {
        install_id,
        envelope,
        ..
    } = reply
    else {
        panic!("expected an elevation handoff");
    };

    fixture.runtime.cancel().expect("cancel");

    let error = fixture
        .runtime
        .resume_upgrade_elevation(&install_id, envelope.actions.len())
        .await
        .expect_err("cancel must drop pending upgrade handoffs");
    assert!(
        matches!(error, Error::MissingHandoff(ref id) if id == &install_id),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn resume_upgrade_rejects_unknown_handoffs() {
    let fixture = fixture(&[ELEVATED_MANIFEST], true);

    let error = fixture
        .runtime
        .resume_upgrade_elevation("missing", 0)
        .await
        .expect_err("unknown upgrade handoffs must be rejected");

    assert!(
        matches!(error, Error::MissingHandoff(ref id) if id == "missing"),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn uninstall_completes_without_elevation_for_private_installs() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);
    let reply = fixture.runtime.install("demo-app").await.expect("install");
    let InstallReply::Done { outcome } = reply else {
        panic!("expected a completed install");
    };
    let receipt_id = outcome.receipt_id.expect("receipt id");

    let reply = fixture
        .runtime
        .uninstall(&receipt_id)
        .await
        .expect("uninstall");

    let UninstallReply::Done { outcome } = reply else {
        panic!("private uninstalls must not suspend");
    };
    assert!(outcome.install_root_removed);
}

#[tokio::test]
async fn upgrade_reports_the_previous_version() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);
    let old = fixture
        .session
        .install(
            Manifest::from_toml(ARCHIVE_MANIFEST)
                .expect("manifest")
                .plan("demo-app")
                .expect("software")
                .private_root(fixture._root.path()),
        )
        .await
        .expect("seed install");
    let old_receipt = old.receipt_id.expect("old receipt");

    let upgraded_manifest = ARCHIVE_MANIFEST.replace("version = \"1.0.0\"", "version = \"1.1.0\"");
    let upgrade_plan = Manifest::from_toml(&upgraded_manifest)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(fixture._root.path());
    let runtime = LarderRuntime::new(
        fixture.session.clone(),
        fixture.cancel.clone(),
        vec![upgrade_plan],
        fixture.approvals.clone(),
        HashMap::new(),
        Some(fixture.store.clone()),
    );

    let reply = runtime.upgrade("demo-app").await.expect("upgrade");

    let UpgradeReply::Done { outcome, previous } = reply else {
        panic!("expected a completed upgrade");
    };
    assert_eq!(outcome.installed, vec!["app".to_owned()]);
    let previous = previous.expect("previous version");
    assert_eq!(previous.receipt_id, old_receipt);
    assert_eq!(previous.version, "1.0.0");
    assert!(previous.removed);
}

fn orphan_journal(install_id: &str) -> Journal {
    Journal::new(install_id, "demo-app", "1.0.0", 0)
}

#[tokio::test]
async fn recovery_status_lists_orphan_journals() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);
    fixture
        .store
        .save_journal(&orphan_journal("install-leftover"))
        .await
        .expect("save journal");

    let status = fixture
        .runtime
        .recovery_status()
        .await
        .expect("recovery status");

    assert_eq!(status.len(), 1);
    assert_eq!(status[0].install_id, "install-leftover");
    assert_eq!(status[0].software_id, "demo-app");
    assert_eq!(status[0].software_version, "1.0.0");
    assert_eq!(status[0].phase, "started");
}

#[tokio::test]
async fn abandon_recovery_clears_the_journal() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);
    fixture
        .store
        .save_journal(&orphan_journal("install-leftover"))
        .await
        .expect("save journal");

    fixture
        .runtime
        .recover("install-leftover", RecoveryAction::Abandon, None)
        .await
        .expect("abandon recovery");

    assert!(
        fixture
            .runtime
            .recovery_status()
            .await
            .expect("recovery status")
            .is_empty()
    );
}

fn crashed_journal(fixture: &Fixture, install_id: &str) -> Journal {
    let install_root = fixture.root.join("demo-app").join("1.0.0");
    std::fs::create_dir_all(&install_root).expect("install root");
    Journal::new(install_id, "demo-app", "1.0.0", 0).with_roots(fixture.root.clone(), install_root)
}

#[tokio::test]
async fn recover_resumes_a_crashed_install() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);
    fixture
        .store
        .save_journal(&crashed_journal(&fixture, "install-crashed"))
        .await
        .expect("save journal");

    let reply = fixture
        .runtime
        .recover("install-crashed", RecoveryAction::Resume, Some("demo-app"))
        .await
        .expect("resume recovery");
    let RecoveryReply::Resumed { outcome } = reply else {
        panic!("resume must finish");
    };

    assert_eq!(outcome.installed, ["app"]);
    assert_eq!(outcome.receipt_id.as_deref(), Some("install-crashed"));
    assert!(
        fixture
            .runtime
            .recovery_status()
            .await
            .expect("status")
            .is_empty(),
        "a successful resume clears the journal"
    );
}

#[tokio::test]
async fn recover_rolls_back_a_crashed_install() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);
    let journal = crashed_journal(&fixture, "install-crashed");
    let install_root = journal.install_root.clone().expect("install root");
    fixture
        .store
        .save_journal(&journal)
        .await
        .expect("save journal");

    let reply = fixture
        .runtime
        .recover("install-crashed", RecoveryAction::Rollback, None)
        .await
        .expect("rollback recovery");
    let RecoveryReply::RolledBack { report } = reply else {
        panic!("rollback must report");
    };

    assert!(report.install_root_removed);
    assert!(!install_root.exists());
    assert!(
        fixture
            .runtime
            .recovery_status()
            .await
            .expect("status")
            .is_empty()
    );
}

#[tokio::test]
async fn resume_recovery_requires_a_software_id() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);
    fixture
        .store
        .save_journal(&crashed_journal(&fixture, "install-crashed"))
        .await
        .expect("save journal");

    let error = fixture
        .runtime
        .recover("install-crashed", RecoveryAction::Resume, None)
        .await
        .expect_err("resume needs the software id");
    assert!(
        matches!(error, Error::MissingSoftwareId),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn list_installed_lists_active_receipts() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);
    let reply = fixture.runtime.install("demo-app").await.expect("install");
    let InstallReply::Done { outcome } = reply else {
        panic!("expected a completed install");
    };
    let receipt_id = outcome.receipt_id.expect("receipt id");

    let installed = fixture
        .runtime
        .list_installed()
        .await
        .expect("list installed");

    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].install_id, receipt_id);
    assert_eq!(installed[0].software_id, "demo-app");
    assert_eq!(installed[0].software_version, "1.0.0");
    assert_eq!(installed[0].scope, "private");
    assert!(installed[0].installed_at_unix > 0);
}

#[tokio::test]
async fn list_installed_is_empty_without_a_store() {
    let root = tempfile::tempdir().expect("root");
    let cancel = CancellationToken::new();
    let session = Session::builder()
        .fetcher(Arc::new(FakeFetcher::new(b"hello")))
        .installer(Arc::new(RecordingInstaller::new("archive.zip")))
        .cancel_token(cancel.clone())
        .build()
        .expect("session");
    let plan = Manifest::from_toml(ARCHIVE_MANIFEST)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());
    let runtime = LarderRuntime::new(
        session,
        cancel,
        vec![plan],
        ApprovalSenders::default(),
        HashMap::new(),
        None,
    );

    assert!(
        runtime
            .list_installed()
            .await
            .expect("list installed")
            .is_empty()
    );
}

fn receipt(install_id: &str, software_id: &str, installed_at_unix: u64) -> Receipt {
    Receipt {
        schema_version: larder::RECEIPT_SCHEMA_VERSION,
        install_id: install_id.to_owned(),
        software_id: software_id.to_owned(),
        software_version: "1.0.0".to_owned(),
        scope: Scope::Private,
        install_root: PathBuf::from("receipts-test").join(software_id),
        files: Vec::new(),
        directories: Vec::new(),
        uninstall: Vec::new(),
        installed_at_unix,
    }
}

#[tokio::test]
async fn list_installed_sorts_by_software_id_then_installed_at() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);
    fixture
        .store
        .save(&receipt("install-z", "zeta", 20))
        .await
        .expect("save zeta");
    fixture
        .store
        .save(&receipt("install-a", "alpha", 30))
        .await
        .expect("save alpha");
    fixture
        .store
        .save(&receipt("install-a-old", "alpha", 10))
        .await
        .expect("save old alpha");

    let installed = fixture
        .runtime
        .list_installed()
        .await
        .expect("list installed");
    let ids: Vec<_> = installed
        .iter()
        .map(|item| item.install_id.as_str())
        .collect();

    assert_eq!(ids, ["install-a-old", "install-a", "install-z"]);
}

#[tokio::test]
async fn cancel_rejects_pending_approvals() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);
    let (sender, receiver) = tokio::sync::oneshot::channel();
    fixture.approvals.insert(7, sender, None);

    fixture.runtime.cancel().expect("cancel");

    assert!(!receiver.await.expect("decision"));
    assert!(fixture.approvals.is_empty());
}

#[tokio::test]
async fn cancel_clears_elevation_handoffs() {
    let fixture = fixture(&[PKG_MANIFEST], true);
    let reply = fixture.runtime.install("demo-app").await.expect("install");
    let InstallReply::AwaitingElevation {
        install_id,
        envelope,
        ..
    } = reply
    else {
        panic!("expected an elevation handoff");
    };

    fixture.runtime.cancel().expect("cancel");

    let error = fixture
        .runtime
        .resume_elevation(&install_id, envelope.actions.len())
        .await
        .expect_err("cancel must drop pending handoffs");
    assert!(
        matches!(error, Error::MissingHandoff(ref id) if id == &install_id),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn cancel_without_a_factory_leaves_the_session_cancelled() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);

    fixture.runtime.cancel().expect("cancel");

    let error = fixture
        .runtime
        .install("demo-app")
        .await
        .expect_err("a cancelled session cannot install");
    assert!(
        matches!(error, Error::Larder(LarderError::Cancelled)),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn install_after_cancel_uses_a_fresh_session() {
    let fixture = factory_fixture(&[ARCHIVE_MANIFEST]);

    fixture.runtime.cancel().expect("cancel");
    let reply = fixture
        .runtime
        .install("demo-app")
        .await
        .expect("install after cancel");

    let InstallReply::Done { outcome } = reply else {
        panic!("expected a completed install after cancel");
    };
    assert_eq!(outcome.installed, vec!["app".to_owned()]);
    assert!(outcome.receipt_id.is_some());
}

fn upgraded_plan(fixture: &Fixture, version: &str) -> InstallPlan {
    let manifest =
        ARCHIVE_MANIFEST.replace("version = \"1.0.0\"", &format!("version = \"{version}\""));
    Manifest::from_toml(&manifest)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(fixture.root.clone())
}

#[tokio::test]
async fn upsert_catalog_replaces_the_plan_for_the_same_software() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);

    fixture
        .runtime
        .upsert_catalog(upgraded_plan(&fixture, "1.1.0"));

    let catalog = fixture.runtime.catalog();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].software_id, "demo-app");
    assert_eq!(catalog[0].version, "1.1.0");
}

#[tokio::test]
async fn upsert_catalog_adds_unknown_software() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);
    let other = Manifest::from_toml(OTHER_MANIFEST)
        .expect("manifest")
        .plan("other-app")
        .expect("software")
        .private_root(fixture.root.clone());

    fixture.runtime.upsert_catalog(other);

    let catalog = fixture.runtime.catalog();
    assert_eq!(catalog.len(), 2);
    assert_eq!(catalog[0].software_id, "demo-app");
    assert_eq!(catalog[1].software_id, "other-app");
}

#[tokio::test]
async fn upgrade_after_upsert_reports_the_previous_version() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);
    let old = fixture
        .session
        .install(
            Manifest::from_toml(ARCHIVE_MANIFEST)
                .expect("manifest")
                .plan("demo-app")
                .expect("software")
                .private_root(fixture._root.path()),
        )
        .await
        .expect("seed install");
    let old_receipt = old.receipt_id.expect("old receipt");

    fixture
        .runtime
        .upsert_catalog(upgraded_plan(&fixture, "1.1.0"));
    let reply = fixture.runtime.upgrade("demo-app").await.expect("upgrade");

    let UpgradeReply::Done { outcome, previous } = reply else {
        panic!("expected a completed upgrade");
    };
    assert_eq!(outcome.installed, vec!["app".to_owned()]);
    let previous = previous.expect("previous version");
    assert_eq!(previous.receipt_id, old_receipt);
    assert_eq!(previous.version, "1.0.0");
    assert!(previous.removed);
}

#[tokio::test]
async fn install_after_upsert_installs_the_new_version() {
    let fixture = fixture(&[ARCHIVE_MANIFEST], true);
    fixture
        .runtime
        .upsert_catalog(upgraded_plan(&fixture, "1.1.0"));

    let reply = fixture.runtime.install("demo-app").await.expect("install");

    let InstallReply::Done { outcome } = reply else {
        panic!("expected a completed install");
    };
    assert!(
        outcome.paths.install_root.ends_with("demo-app/1.1.0")
            || outcome.paths.install_root.ends_with("demo-app\\1.1.0")
    );
}
