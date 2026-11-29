use std::collections::BTreeMap;
use std::time::SystemTime;

use larder::{
    ApprovalRequest, ElevationAction, ElevationEnvelope, EnvironmentPlan, Event, EventSeverity,
    InstallPlan, InstalledPaths, Journal, JournalPhase, Outcome, Phase, PreviousVersion,
    ProcessUsage, Progress, Receipt, RollbackReport, Scope, UninstallOutcome, UpgradeOutcome,
};
use serde::Serialize;

/// One artifact summary inside a catalog entry.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactSummaryDto {
    pub id: String,
    pub kind: &'static str,
    /// Declared artifact size, when the manifest provides one.
    pub size_bytes: Option<u64>,
}

/// One software entry the plugin can install.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogItemDto {
    pub software_id: String,
    pub name: String,
    pub version: String,
    pub scope: &'static str,
    pub artifacts: Vec<ArtifactSummaryDto>,
}

impl From<&InstallPlan> for CatalogItemDto {
    fn from(plan: &InstallPlan) -> Self {
        let software = plan.software();
        Self {
            software_id: software.id.clone(),
            name: software.name.clone(),
            version: software.version.to_string(),
            scope: scope_name(plan.scope()),
            artifacts: software
                .artifacts
                .iter()
                .map(|artifact| ArtifactSummaryDto {
                    id: artifact.id.clone(),
                    kind: artifact.installer.kind(),
                    size_bytes: artifact.verify.size,
                })
                .collect(),
        }
    }
}

/// One active install recorded by the receipt store.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledItemDto {
    pub install_id: String,
    pub software_id: String,
    pub software_version: String,
    pub scope: &'static str,
    pub install_root: String,
    pub installed_at_unix: u64,
}

impl From<&Receipt> for InstalledItemDto {
    fn from(receipt: &Receipt) -> Self {
        Self {
            install_id: receipt.install_id.clone(),
            software_id: receipt.software_id.clone(),
            software_version: receipt.software_version.clone(),
            scope: scope_name(receipt.scope),
            install_root: receipt.install_root.display().to_string(),
            installed_at_unix: receipt.installed_at_unix,
        }
    }
}

/// A download progress update.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressDto {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
}

/// A phase/progress event forwarded to the WebView.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventDto {
    pub seq: u64,
    pub timestamp_ms: u64,
    pub phase: &'static str,
    pub severity: &'static str,
    pub software_id: String,
    pub artifact_id: Option<String>,
    pub message: Option<String>,
    pub progress: Option<ProgressDto>,
}

impl From<&Event> for EventDto {
    fn from(event: &Event) -> Self {
        Self {
            seq: event.seq,
            timestamp_ms: event
                .timestamp
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
                .unwrap_or_default(),
            phase: phase_name(event.phase),
            severity: severity_name(event.severity),
            software_id: event.software_id.clone(),
            artifact_id: event.artifact_id.clone(),
            message: event.message.clone(),
            progress: event.progress.as_ref().map(ProgressDto::from),
        }
    }
}

impl From<&Progress> for ProgressDto {
    fn from(progress: &Progress) -> Self {
        Self {
            downloaded_bytes: progress.downloaded_bytes,
            total_bytes: progress.total_bytes,
        }
    }
}

/// One risk item shown in an approval request.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RiskItemDto {
    pub kind: String,
    pub detail: String,
}

/// An approval request forwarded to the WebView.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRequestDto {
    pub id: u64,
    pub install_id: Option<String>,
    pub software_id: String,
    pub summary: String,
    pub risks: Vec<RiskItemDto>,
}

impl From<&ApprovalRequest> for ApprovalRequestDto {
    fn from(request: &ApprovalRequest) -> Self {
        Self {
            id: request.id,
            install_id: request.install_id.clone(),
            software_id: request.software_id.clone(),
            summary: request.summary.clone(),
            risks: request
                .risks
                .iter()
                .map(|risk| RiskItemDto {
                    kind: risk.kind.to_string(),
                    detail: risk.detail.clone(),
                })
                .collect(),
        }
    }
}

/// One action inside an approved elevation envelope.
///
/// File contents are never forwarded to the WebView; only the target path.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum ActionDto {
    CreateDir {
        path: String,
    },
    WriteFile {
        path: String,
    },
    RunProgram {
        program: String,
        args: Vec<String>,
        sha256: String,
    },
}

impl From<&ElevationAction> for ActionDto {
    fn from(action: &ElevationAction) -> Self {
        match action {
            ElevationAction::CreateDir { path } => Self::CreateDir {
                path: path.display().to_string(),
            },
            ElevationAction::WriteFile { path, .. } => Self::WriteFile {
                path: path.display().to_string(),
            },
            ElevationAction::RunProgram {
                program,
                args,
                sha256,
            } => Self::RunProgram {
                program: program.display().to_string(),
                args: args.clone(),
                sha256: sha256.clone(),
            },
        }
    }
}

/// A serializable view of an elevation envelope.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvelopeDto {
    pub plan_digest: String,
    pub nonce: String,
    pub expires_at_unix: u64,
    pub actions: Vec<ActionDto>,
    pub mac: Option<Vec<u8>>,
}

impl From<&ElevationEnvelope> for EnvelopeDto {
    fn from(envelope: &ElevationEnvelope) -> Self {
        Self {
            plan_digest: envelope.plan_digest.clone(),
            nonce: envelope.nonce.clone(),
            expires_at_unix: envelope.expires_at_unix,
            actions: envelope.plan.actions.iter().map(ActionDto::from).collect(),
            mac: envelope.mac.clone(),
        }
    }
}

/// Environment additions produced by an install.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentDto {
    pub path: Vec<String>,
    pub vars: BTreeMap<String, String>,
}

impl From<&EnvironmentPlan> for EnvironmentDto {
    fn from(environment: &EnvironmentPlan) -> Self {
        Self {
            path: environment
                .path
                .iter()
                .map(|path| path.display().to_string())
                .collect(),
            vars: environment.vars.clone(),
        }
    }
}

/// Absolute paths created by an install.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledPathsDto {
    pub install_root: String,
    pub files: Vec<String>,
}

impl From<&InstalledPaths> for InstalledPathsDto {
    fn from(paths: &InstalledPaths) -> Self {
        Self {
            install_root: paths.install_root.display().to_string(),
            files: paths
                .files
                .iter()
                .map(|path| path.display().to_string())
                .collect(),
        }
    }
}

/// The result of a successful install.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeDto {
    pub installed: Vec<String>,
    pub receipt_id: Option<String>,
    pub environment: EnvironmentDto,
    pub warnings: Vec<String>,
    pub paths: InstalledPathsDto,
}

impl From<Outcome> for OutcomeDto {
    fn from(outcome: Outcome) -> Self {
        Self {
            installed: outcome.installed,
            receipt_id: outcome.receipt_id,
            environment: EnvironmentDto::from(&outcome.environment),
            warnings: outcome.warnings,
            paths: InstalledPathsDto::from(&outcome.paths),
        }
    }
}

/// A process that used an install's files.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessUsageDto {
    pub pid: u32,
    pub name: Option<String>,
}

impl From<ProcessUsage> for ProcessUsageDto {
    fn from(usage: ProcessUsage) -> Self {
        Self {
            pid: usage.pid,
            name: usage.name,
        }
    }
}

/// The result of an uninstall.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UninstallOutcomeDto {
    pub deleted: Vec<String>,
    pub kept: Vec<String>,
    pub missing: Vec<String>,
    pub removed_directories: Vec<String>,
    pub install_root_removed: bool,
    pub environment_reverted: Vec<String>,
    pub environment_conflicts: Vec<String>,
    pub user_data_deleted: Vec<String>,
    pub user_data_kept: Vec<String>,
    pub processes_using: Vec<ProcessUsageDto>,
}

impl From<UninstallOutcome> for UninstallOutcomeDto {
    fn from(outcome: UninstallOutcome) -> Self {
        fn display(paths: Vec<std::path::PathBuf>) -> Vec<String> {
            paths
                .into_iter()
                .map(|path| path.display().to_string())
                .collect()
        }

        Self {
            deleted: display(outcome.deleted),
            kept: display(outcome.kept),
            missing: display(outcome.missing),
            removed_directories: display(outcome.removed_directories),
            install_root_removed: outcome.install_root_removed,
            environment_reverted: outcome.environment_reverted,
            environment_conflicts: outcome.environment_conflicts,
            user_data_deleted: display(outcome.user_data_deleted),
            user_data_kept: display(outcome.user_data_kept),
            processes_using: outcome
                .processes_using
                .into_iter()
                .map(ProcessUsageDto::from)
                .collect(),
        }
    }
}

/// The version an upgrade replaced.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviousVersionDto {
    pub receipt_id: String,
    pub version: String,
    pub removed: bool,
    pub error: Option<String>,
    pub processes_using: Vec<ProcessUsageDto>,
}

impl From<PreviousVersion> for PreviousVersionDto {
    fn from(previous: PreviousVersion) -> Self {
        Self {
            receipt_id: previous.receipt_id,
            version: previous.version,
            removed: previous.removed,
            error: previous.error.map(|error| error.to_string()),
            processes_using: previous
                .processes_using
                .into_iter()
                .map(ProcessUsageDto::from)
                .collect(),
        }
    }
}

/// The result of an upgrade.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpgradeReply {
    pub outcome: OutcomeDto,
    pub previous: Option<PreviousVersionDto>,
}

impl From<UpgradeOutcome> for UpgradeReply {
    fn from(outcome: UpgradeOutcome) -> Self {
        Self {
            outcome: OutcomeDto::from(outcome.outcome),
            previous: outcome.previous.map(PreviousVersionDto::from),
        }
    }
}

/// The reply of an `install` command.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum InstallReply {
    Done {
        outcome: OutcomeDto,
    },
    AwaitingElevation {
        install_id: String,
        software_id: String,
        envelope: EnvelopeDto,
    },
}

/// The reply of an `uninstall` command.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum UninstallReply {
    Done {
        outcome: UninstallOutcomeDto,
    },
    AwaitingElevation {
        install_id: String,
        envelope: EnvelopeDto,
    },
}

/// One orphan journal reported by `recovery_status`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryItemDto {
    pub install_id: String,
    pub software_id: String,
    pub software_version: String,
    pub phase: &'static str,
}

impl From<&Journal> for RecoveryItemDto {
    fn from(journal: &Journal) -> Self {
        Self {
            install_id: journal.install_id.clone(),
            software_id: journal.software_id.clone(),
            software_version: journal.software_version.clone(),
            phase: journal_phase_name(journal.phase),
        }
    }
}

pub(crate) fn journal_phase_name(phase: JournalPhase) -> &'static str {
    match phase {
        JournalPhase::Started => "started",
        JournalPhase::Installing => "installing",
        JournalPhase::Committing => "committing",
        _ => "unknown",
    }
}

/// The outcome of rolling back a crashed install.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RollbackReportDto {
    pub deleted: Vec<String>,
    pub kept: Vec<String>,
    pub missing: Vec<String>,
    pub removed_directories: Vec<String>,
    pub install_root_removed: bool,
}

impl From<RollbackReport> for RollbackReportDto {
    fn from(report: RollbackReport) -> Self {
        fn display(paths: Vec<std::path::PathBuf>) -> Vec<String> {
            paths
                .into_iter()
                .map(|path| path.display().to_string())
                .collect()
        }

        Self {
            deleted: display(report.deleted),
            kept: display(report.kept),
            missing: display(report.missing),
            removed_directories: display(report.removed_directories),
            install_root_removed: report.install_root_removed,
        }
    }
}

/// The reply of a `recover` command.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum RecoveryReply {
    Abandoned,
    RolledBack {
        report: RollbackReportDto,
    },
    Resumed {
        outcome: OutcomeDto,
    },
    AwaitingElevation {
        install_id: String,
        software_id: String,
        envelope: EnvelopeDto,
    },
}

/// The payload of the `larder://elevation-required` event.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ElevationRequiredDto {
    pub kind: &'static str,
    pub install_id: String,
    pub software_id: Option<String>,
    pub envelope: EnvelopeDto,
}

pub(crate) fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::Private => "private",
        Scope::User => "user",
        Scope::Machine => "machine",
    }
}

pub(crate) fn phase_name(phase: Phase) -> &'static str {
    match phase {
        Phase::Preflight => "preflight",
        Phase::Fetching => "fetching",
        Phase::Verifying => "verifying",
        Phase::AwaitingApproval => "awaitingApproval",
        Phase::AwaitingElevation => "awaitingElevation",
        Phase::Warning => "warning",
        Phase::Installing => "installing",
        Phase::Done => "done",
        Phase::Cancelled => "cancelled",
        Phase::RecoveryRequired => "recoveryRequired",
        _ => "unknown",
    }
}

pub(crate) fn severity_name(severity: EventSeverity) -> &'static str {
    match severity {
        EventSeverity::Info => "info",
        EventSeverity::Warning => "warning",
        EventSeverity::Error => "error",
        _ => "unknown",
    }
}
