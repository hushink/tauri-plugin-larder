//! Tauri 2 plugin exposing the larder installer engine to desktop apps.
//!
//! Security model: the WebView is untrusted. The host registers install plans
//! in Rust through [`LarderBuilder::catalog`]; commands only accept software
//! ids and install (receipt) ids. Manifests, URLs, installers, paths, and
//! elevation envelopes never come from the WebView.
//!
//! Events emitted to the frontend:
//!
//! - `larder://event` — phase/progress events.
//! - `larder://approval-request` — risks waiting for [`commands::respond_approval`].
//! - `larder://elevation-required` — an approved envelope the host must execute
//!   in an elevated process before calling `resume_elevation`.
//!
//! The `resume_elevation` and `resume_uninstall_elevation` commands are not
//! part of the default permission set. Grant them explicitly when a WebView is
//! allowed to drive the elevation handoff.

use std::collections::HashMap;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use larder::{
    ApprovalBroker, CancellationToken, Clock, CodesignPolicy, ConflictResolver, EnvironmentStore,
    EventSink, Fetcher, InstallPlan, Installer, InstallerFactory, JsonReceiptStore, KnownFolders,
    Logger, Observer, ProcessInspector, ReceiptStore, RiskPolicy, RootLock, RootPolicy, Session,
    SessionBuilder, UpgradeStrategy, UserDataBroker,
};
use tauri::plugin::{Builder, TauriPlugin};
use tauri::{Manager, Runtime};

/// Re-exported so hosts can implement larder traits without a second dependency.
pub use larder;

mod commands;
mod desktop;
mod error;
mod gateway;
mod lock;
mod models;
mod runtime;

pub use desktop::Larder;
pub use error::{Error, Result};
pub use gateway::{ApprovalGateway, GatewayApprovalBroker};
pub use models::{
    ActionDto, ApprovalRequestDto, ArtifactSummaryDto, BatchErrorDto, BatchInstallItem,
    CatalogItemDto, ElevationRequiredDto, EnvelopeDto, EnvironmentDto, EventDto, InstallReply,
    InstalledItemDto, InstalledPathsDto, OutcomeDto, PreviousVersionDto, ProcessUsageDto,
    ProgressDto, RecoveryAction, RecoveryItemDto, RecoveryReply, RiskItemDto, RollbackReportDto,
    UninstallOutcomeDto, UninstallReply, UpgradeReply,
};
pub use runtime::{ApprovalSenders, LarderRuntime, SessionFactory};

/// The event name for phase/progress events.
pub const EVENT_EVENT: &str = "larder://event";
/// The event name for approval requests.
pub const EVENT_APPROVAL_REQUEST: &str = "larder://approval-request";
/// The event name for approved envelopes that need an elevated process.
pub const EVENT_ELEVATION_REQUIRED: &str = "larder://elevation-required";

/// How long an approval request waits for an answer before it is rejected.
pub const DEFAULT_APPROVAL_TIMEOUT: Duration = Duration::from_secs(300);

/// Extensions to [`tauri::App`], [`tauri::AppHandle`] and [`tauri::Window`] to access the larder APIs.
pub trait LarderExt<R: Runtime> {
    fn larder(&self) -> &Larder<R>;
}

impl<R: Runtime, T: Manager<R>> LarderExt<R> for T {
    fn larder(&self) -> &Larder<R> {
        self.state::<Larder<R>>().inner()
    }
}

/// The default receipt and work directories under the app data directory.
pub(crate) fn default_state_dirs(app_data_dir: &Path) -> (PathBuf, PathBuf) {
    (
        app_data_dir.join("larder").join("receipts"),
        app_data_dir.join("larder").join("work"),
    )
}

/// Customizes larder's [`SessionBuilder`] before a session is created.
///
/// The plugin's own options are applied first, so a configurator can add or
/// override any larder option without waiting for a plugin release.
pub trait SessionConfigurator: Send + Sync {
    /// Applies custom options to a freshly created builder.
    fn configure(&self, builder: SessionBuilder) -> SessionBuilder;
}

/// Everything needed to build a fresh larder session.
///
/// `SessionBuilder` is consumed by `build`, so the plugin keeps the individual
/// pieces instead; that lets a cancel replace the session later.
#[derive(Default)]
struct SessionConfig {
    fetcher: Option<Arc<dyn Fetcher>>,
    installers: Vec<Arc<dyn Installer>>,
    installer_factory: Option<Arc<dyn InstallerFactory>>,
    receipt_store: Option<Arc<dyn ReceiptStore>>,
    root_policy: Option<Arc<dyn RootPolicy>>,
    root_lock: Option<Arc<dyn RootLock>>,
    risk_policy: Option<RiskPolicy>,
    codesign_policy: Option<CodesignPolicy>,
    environment_store: Option<Arc<dyn EnvironmentStore>>,
    known_folders: Option<Arc<dyn KnownFolders>>,
    user_data_broker: Option<Arc<dyn UserDataBroker>>,
    process_inspector: Option<Arc<dyn ProcessInspector>>,
    conflict_resolver: Option<Arc<dyn ConflictResolver>>,
    clock: Option<Arc<dyn Clock>>,
    logger: Option<Arc<dyn Logger>>,
    observer: Option<Arc<dyn Observer>>,
    max_concurrency: Option<usize>,
    elevation_ttl: Option<Duration>,
    elevation_mac_key: Option<Vec<u8>>,
    trusted_artifact_keys: Vec<String>,
    allow_downgrade: Option<bool>,
    allow_insecure_transport: Option<bool>,
    auto_rollback: Option<bool>,
    strip_quarantine: Option<bool>,
    work_dir: Option<PathBuf>,
    approval_timeout: Option<Duration>,
    configurator: Option<Arc<dyn SessionConfigurator>>,
}

impl SessionConfig {
    fn build(
        &self,
        cancel: CancellationToken,
        broker: Arc<dyn ApprovalBroker>,
        sink: Arc<dyn EventSink>,
    ) -> Result<Session> {
        let mut builder = Session::builder()
            .approval_broker(broker)
            .event_sink(sink)
            .cancel_token(cancel);

        if let Some(fetcher) = &self.fetcher {
            builder = builder.fetcher(fetcher.clone());
        }
        for installer in &self.installers {
            builder = builder.installer(installer.clone());
        }
        if let Some(factory) = &self.installer_factory {
            builder = builder.installer_factory(factory.clone());
        }
        if let Some(store) = &self.receipt_store {
            builder = builder.receipt_store(store.clone());
        }
        if let Some(policy) = &self.root_policy {
            builder = builder.root_policy(policy.clone());
        }
        if let Some(lock) = &self.root_lock {
            builder = builder.root_lock(lock.clone());
        }
        if let Some(policy) = &self.risk_policy {
            builder = builder.risk_policy(policy.clone());
        }
        if let Some(policy) = &self.codesign_policy {
            builder = builder.codesign_policy(*policy);
        }
        if let Some(store) = &self.environment_store {
            builder = builder.environment_store(store.clone());
        }
        if let Some(folders) = &self.known_folders {
            builder = builder.known_folders(folders.clone());
        }
        if let Some(broker) = &self.user_data_broker {
            builder = builder.user_data_broker(broker.clone());
        }
        if let Some(inspector) = &self.process_inspector {
            builder = builder.process_inspector(inspector.clone());
        }
        if let Some(resolver) = &self.conflict_resolver {
            builder = builder.conflict_resolver(resolver.clone());
        }
        if let Some(clock) = &self.clock {
            builder = builder.clock(clock.clone());
        }
        if let Some(logger) = &self.logger {
            builder = builder.logger(logger.clone());
        }
        if let Some(observer) = &self.observer {
            builder = builder.observer(observer.clone());
        }
        if let Some(max) = self.max_concurrency {
            builder = builder.max_concurrency(max);
        }
        if let Some(ttl) = self.elevation_ttl {
            builder = builder.elevation_ttl(ttl);
        }
        if let Some(key) = &self.elevation_mac_key {
            builder = builder.elevation_mac_key(key.clone());
        }
        for key in &self.trusted_artifact_keys {
            builder = builder.trusted_artifact_key(key.clone());
        }
        if let Some(allow) = self.allow_downgrade {
            builder = builder.allow_downgrade(allow);
        }
        if let Some(allow) = self.allow_insecure_transport {
            builder = builder.allow_insecure_transport(allow);
        }
        if let Some(rollback) = self.auto_rollback {
            builder = builder.auto_rollback(rollback);
        }
        if let Some(strip) = self.strip_quarantine {
            builder = builder.strip_quarantine(strip);
        }
        if let Some(dir) = &self.work_dir {
            builder = builder.work_dir(dir.clone());
        }
        if let Some(configurator) = &self.configurator {
            builder = configurator.configure(builder);
        }

        builder.build().map_err(Into::into)
    }
}

struct ConfigSessionFactory {
    config: SessionConfig,
    gateway: Arc<dyn ApprovalGateway>,
    sink: Arc<dyn EventSink>,
}

impl SessionFactory for ConfigSessionFactory {
    fn build(&self, cancel: CancellationToken) -> Result<Session> {
        let broker: Arc<dyn ApprovalBroker> = Arc::new(
            GatewayApprovalBroker::with_cancel(self.gateway.clone(), cancel.clone())
                .with_timeout(self.config.approval_timeout),
        );
        self.config.build(cancel, broker, self.sink.clone())
    }
}

/// Builds the larder plugin.
///
/// A plugin needs at least a [`Fetcher`] and a `work_dir`; the receiving app
/// usually also registers installers and a receipt store. When they are not
/// supplied, receipts and work files default to
/// `app_data_dir/larder/{receipts,work}`.
pub struct LarderBuilder<R: Runtime> {
    config: SessionConfig,
    catalog: Vec<InstallPlan>,
    strategies: HashMap<String, UpgradeStrategy>,
    gateway: Option<Arc<dyn ApprovalGateway>>,
    cancel: Option<CancellationToken>,
    receipt_store: Option<Arc<dyn ReceiptStore>>,
    _marker: PhantomData<R>,
}

impl<R: Runtime> Default for LarderBuilder<R> {
    fn default() -> Self {
        Self::new()
    }
}

impl<R: Runtime> LarderBuilder<R> {
    pub fn new() -> Self {
        let config = SessionConfig {
            approval_timeout: Some(DEFAULT_APPROVAL_TIMEOUT),
            ..SessionConfig::default()
        };
        Self {
            config,
            catalog: Vec::new(),
            strategies: HashMap::new(),
            gateway: None,
            cancel: None,
            receipt_store: None,
            _marker: PhantomData,
        }
    }

    /// Registers an install plan the WebView may request by software id.
    pub fn catalog(mut self, plan: InstallPlan) -> Self {
        self.catalog.push(plan);
        self
    }

    /// Sets the strategy `upgrade` uses for one software.
    pub fn upgrade_strategy(
        mut self,
        software_id: impl Into<String>,
        strategy: UpgradeStrategy,
    ) -> Self {
        self.strategies.insert(software_id.into(), strategy);
        self
    }

    /// Overrides the WebView approval bridge (for example, with a native dialog).
    pub fn approval_gateway(mut self, gateway: Arc<dyn ApprovalGateway>) -> Self {
        self.gateway = Some(gateway);
        self
    }

    /// How long an approval request waits for an answer before it is rejected.
    ///
    /// Defaults to [`DEFAULT_APPROVAL_TIMEOUT`]. A dropped or unavailable UI
    /// also rejects immediately (fail closed).
    pub fn approval_timeout(mut self, timeout: Duration) -> Self {
        self.config.approval_timeout = Some(timeout);
        self
    }

    /// Disables the approval timeout and waits for an answer indefinitely.
    ///
    /// Prefer the default timeout for unattended or headless UIs; a dropped UI
    /// still fails closed even without a timeout.
    pub fn disable_approval_timeout(mut self) -> Self {
        self.config.approval_timeout = None;
        self
    }

    /// Customizes larder's [`SessionBuilder`] after the plugin's own options.
    ///
    /// Use this for larder features the plugin does not expose directly. It
    /// runs on every session build, including the rebuild after `cancel`.
    pub fn session_configurator(mut self, configurator: Arc<dyn SessionConfigurator>) -> Self {
        self.config.configurator = Some(configurator);
        self
    }

    /// Shares a cancellation token with the host; it controls the first session.
    ///
    /// After [`Larder::cancel`] rebuilds the session, call `cancel()` again
    /// instead of relying on the original token.
    pub fn cancel_token(mut self, token: CancellationToken) -> Self {
        self.cancel = Some(token);
        self
    }

    pub fn fetcher(mut self, fetcher: Arc<dyn Fetcher>) -> Self {
        self.config.fetcher = Some(fetcher);
        self
    }

    pub fn work_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.config.work_dir = Some(dir.into());
        self
    }

    pub fn installer(mut self, installer: Arc<dyn Installer>) -> Self {
        self.config.installers.push(installer);
        self
    }

    pub fn installer_factory(mut self, factory: Arc<dyn InstallerFactory>) -> Self {
        self.config.installer_factory = Some(factory);
        self
    }

    pub fn receipt_store(mut self, store: Arc<dyn ReceiptStore>) -> Self {
        self.config.receipt_store = Some(store.clone());
        self.receipt_store = Some(store);
        self
    }

    pub fn root_policy(mut self, policy: Arc<dyn RootPolicy>) -> Self {
        self.config.root_policy = Some(policy);
        self
    }

    pub fn root_lock(mut self, lock: Arc<dyn RootLock>) -> Self {
        self.config.root_lock = Some(lock);
        self
    }

    pub fn risk_policy(mut self, policy: RiskPolicy) -> Self {
        self.config.risk_policy = Some(policy);
        self
    }

    pub fn codesign_policy(mut self, policy: CodesignPolicy) -> Self {
        self.config.codesign_policy = Some(policy);
        self
    }

    pub fn environment_store(mut self, store: Arc<dyn EnvironmentStore>) -> Self {
        self.config.environment_store = Some(store);
        self
    }

    pub fn known_folders(mut self, folders: Arc<dyn KnownFolders>) -> Self {
        self.config.known_folders = Some(folders);
        self
    }

    pub fn user_data_broker(mut self, broker: Arc<dyn UserDataBroker>) -> Self {
        self.config.user_data_broker = Some(broker);
        self
    }

    pub fn process_inspector(mut self, inspector: Arc<dyn ProcessInspector>) -> Self {
        self.config.process_inspector = Some(inspector);
        self
    }

    pub fn conflict_resolver(mut self, resolver: Arc<dyn ConflictResolver>) -> Self {
        self.config.conflict_resolver = Some(resolver);
        self
    }

    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.config.clock = Some(clock);
        self
    }

    /// Receives larder's structured diagnostic logs.
    pub fn logger(mut self, logger: Arc<dyn Logger>) -> Self {
        self.config.logger = Some(logger);
        self
    }

    /// Receives larder's structured observations for metrics or tracing.
    pub fn observer(mut self, observer: Arc<dyn Observer>) -> Self {
        self.config.observer = Some(observer);
        self
    }

    pub fn max_concurrency(mut self, max: usize) -> Self {
        self.config.max_concurrency = Some(max);
        self
    }

    pub fn elevation_ttl(mut self, ttl: Duration) -> Self {
        self.config.elevation_ttl = Some(ttl);
        self
    }

    pub fn elevation_mac_key(mut self, key: impl Into<Vec<u8>>) -> Self {
        self.config.elevation_mac_key = Some(key.into());
        self
    }

    pub fn trusted_artifact_key(mut self, key: impl Into<String>) -> Self {
        self.config.trusted_artifact_keys.push(key.into());
        self
    }

    pub fn allow_downgrade(mut self, allow: bool) -> Self {
        self.config.allow_downgrade = Some(allow);
        self
    }

    /// Allows artifact sources that are not HTTPS, such as a local demo server.
    ///
    /// Sources must use HTTPS by default.
    pub fn allow_insecure_transport(mut self, allow: bool) -> Self {
        self.config.allow_insecure_transport = Some(allow);
        self
    }

    /// Rolls back files automatically when an install fails.
    ///
    /// Disabled by default: a failed install leaves a journal that the host can
    /// resume, roll back, or abandon through the recovery commands.
    pub fn auto_rollback(mut self, rollback: bool) -> Self {
        self.config.auto_rollback = Some(rollback);
        self
    }

    pub fn strip_quarantine(mut self, strip: bool) -> Self {
        self.config.strip_quarantine = Some(strip);
        self
    }

    /// Builds the plugin. The session is created during Tauri setup.
    pub fn build(self) -> TauriPlugin<R> {
        let LarderBuilder {
            mut config,
            catalog,
            strategies,
            gateway,
            cancel,
            receipt_store,
            _marker: _,
        } = self;
        let initial_cancel = cancel.unwrap_or_default();

        Builder::<R>::new("larder")
            .invoke_handler(tauri::generate_handler![
                commands::list_catalog,
                commands::list_installed,
                commands::install,
                commands::install_many,
                commands::upgrade,
                commands::uninstall,
                commands::respond_approval,
                commands::resume_elevation,
                commands::resume_upgrade_elevation,
                commands::resume_uninstall_elevation,
                commands::recovery_status,
                commands::recover,
                commands::cancel,
            ])
            .setup(move |app, _api| {
                let pending = ApprovalSenders::default();
                let gateway = gateway.unwrap_or_else(|| {
                    Arc::new(desktop::TauriApprovalGateway {
                        app: app.clone(),
                        pending: pending.clone(),
                    }) as Arc<dyn ApprovalGateway>
                });

                let needs_defaults = receipt_store.is_none() || config.work_dir.is_none();
                let (default_receipts, default_work) = if needs_defaults {
                    let app_data = app.path().app_data_dir()?;
                    let (receipts, work) = default_state_dirs(&app_data);
                    std::fs::create_dir_all(&receipts)?;
                    std::fs::create_dir_all(&work)?;
                    (Some(receipts), Some(work))
                } else {
                    (None, None)
                };

                let receipt_store: Option<Arc<dyn ReceiptStore>> = receipt_store.or_else(|| {
                    default_receipts
                        .map(|dir| Arc::new(JsonReceiptStore::new(dir)) as Arc<dyn ReceiptStore>)
                });
                config.receipt_store = receipt_store.clone();
                if config.work_dir.is_none() {
                    config.work_dir = default_work;
                }

                let sink: Arc<dyn EventSink> =
                    Arc::new(desktop::TauriEventSink { app: app.clone() });
                let factory = Arc::new(ConfigSessionFactory {
                    config,
                    gateway,
                    sink,
                });

                let runtime = LarderRuntime::with_factory(
                    factory,
                    initial_cancel,
                    catalog,
                    pending,
                    strategies,
                    receipt_store,
                )?;
                app.manage(Larder::new(app.clone(), Arc::new(runtime)));
                Ok(())
            })
            .on_event(|app, event| {
                if let tauri::RunEvent::WindowEvent {
                    label,
                    event: tauri::WindowEvent::Destroyed,
                    ..
                } = event
                    && let Some(larder) = app.try_state::<Larder<R>>()
                {
                    larder.reject_window_approvals(label);
                }
            })
            .build()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use async_trait::async_trait;
    use larder::{
        ApprovalBroker, ApprovalDecision, ApprovalRequest, CancellationToken, Event, EventSink,
        Manifest, SessionBuilder,
    };
    use larder_testkit::{FakeFetcher, RecordingInstaller};

    use super::{
        DEFAULT_APPROVAL_TIMEOUT, LarderBuilder, SessionConfig, SessionConfigurator,
        default_state_dirs,
    };

    const HTTP_ARCHIVE_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "http://example.com/app.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

    struct ApproveAll;

    #[async_trait]
    impl ApprovalBroker for ApproveAll {
        async fn request(&self, _request: ApprovalRequest) -> ApprovalDecision {
            ApprovalDecision::Approve
        }
    }

    struct DiscardEvents;

    impl EventSink for DiscardEvents {
        fn emit(&self, _event: Event) {}
    }

    struct ForceInsecureTransport;

    impl SessionConfigurator for ForceInsecureTransport {
        fn configure(&self, builder: SessionBuilder) -> SessionBuilder {
            builder.allow_insecure_transport(true)
        }
    }

    #[test]
    fn default_state_dirs_live_under_the_app_data_dir() {
        let base = PathBuf::from("app-data");

        let (receipts, work) = default_state_dirs(&base);

        assert_eq!(receipts, base.join("larder").join("receipts"));
        assert_eq!(work, base.join("larder").join("work"));
    }

    #[test]
    fn new_session_options_reach_the_config() {
        let builder = LarderBuilder::<tauri::Wry>::new()
            .allow_insecure_transport(true)
            .auto_rollback(true);

        assert_eq!(builder.config.allow_insecure_transport, Some(true));
        assert_eq!(builder.config.auto_rollback, Some(true));
    }

    struct RecordingLogger;

    impl larder::Logger for RecordingLogger {
        fn log(&self, _record: larder::LogRecord<'_>) {}
    }

    struct RecordingObserver;

    impl larder::Observer for RecordingObserver {
        fn observe(&self, _observation: larder::Observation<'_>) {}
    }

    #[tokio::test]
    async fn session_configurator_runs_after_plugin_options() {
        let root = tempfile::tempdir().expect("root");
        let work = tempfile::tempdir().expect("work");
        let config = SessionConfig {
            fetcher: Some(Arc::new(FakeFetcher::new(b"hello"))),
            installers: vec![
                Arc::new(RecordingInstaller::new("archive.zip")) as Arc<dyn larder::Installer>
            ],
            work_dir: Some(work.path().to_path_buf()),
            allow_insecure_transport: Some(false),
            configurator: Some(Arc::new(ForceInsecureTransport)),
            ..SessionConfig::default()
        };

        let session = config
            .build(
                CancellationToken::new(),
                Arc::new(ApproveAll),
                Arc::new(DiscardEvents),
            )
            .expect("session");

        let plan = Manifest::from_toml(HTTP_ARCHIVE_MANIFEST)
            .expect("manifest")
            .plan("demo-app")
            .expect("software")
            .private_root(root.path());

        let outcome = session
            .install(plan)
            .await
            .expect("the configurator must re-enable http sources");

        assert_eq!(outcome.installed, ["app"]);
    }

    #[test]
    fn approval_timeout_is_configurable() {
        let builder = LarderBuilder::<tauri::Wry>::new();
        assert_eq!(
            builder.config.approval_timeout,
            Some(DEFAULT_APPROVAL_TIMEOUT)
        );

        let builder = builder.approval_timeout(Duration::from_secs(1));
        assert_eq!(
            builder.config.approval_timeout,
            Some(Duration::from_secs(1))
        );
    }

    #[test]
    fn approval_timeout_can_be_disabled() {
        let builder = LarderBuilder::<tauri::Wry>::new().disable_approval_timeout();

        assert_eq!(builder.config.approval_timeout, None);
    }

    #[test]
    fn telemetry_sinks_reach_the_config() {
        let builder = LarderBuilder::<tauri::Wry>::new()
            .logger(Arc::new(RecordingLogger))
            .observer(Arc::new(RecordingObserver));

        assert!(builder.config.logger.is_some());
        assert!(builder.config.observer.is_some());
    }
}
