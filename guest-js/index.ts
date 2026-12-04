import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'

// `bindings.ts` is generated from the Rust DTOs by `cargo test --features ts`
// (`tests/bindings.rs`). Keep the hand-written types below in sync; the
// compile-time checks at the bottom of this file fail if they drift.
import type * as Bindings from './bindings'

/** Stable error codes returned by plugin commands. */
export type LarderErrorCode =
  | 'unknownSoftware'
  | 'unknownApproval'
  | 'missingHandoff'
  | 'missingSoftwareId'
  | 'cancelled'
  | 'approvalDenied'
  | 'riskDenied'
  | 'downgradeDenied'
  | 'elevation'
  | 'rebootRequired'
  | 'alreadyInstalled'
  | 'rootLocked'
  | 'recoveryRequired'
  | 'unsupportedInstaller'
  | 'verificationFailed'
  | 'larder'

/** The structured error shape Tauri rejects a command with. */
export interface LarderError {
  code: LarderErrorCode | (string & {})
  message: string
}

/** Returns the stable code of a rejected command, or `null` for other errors. */
export function larderErrorCode(error: unknown): string | null {
  if (typeof error === 'object' && error !== null && 'code' in error) {
    const code = (error as { code?: unknown }).code
    return typeof code === 'string' ? code : null
  }
  return null
}

/** Returns the message of a rejected command, or the value as a string. */
export function larderErrorMessage(error: unknown): string {
  if (typeof error === 'object' && error !== null && 'message' in error) {
    const message = (error as { message?: unknown }).message
    if (typeof message === 'string') {
      return message
    }
  }
  return String(error)
}

export interface ArtifactSummary {
  id: string
  kind: string
  sizeBytes: number | null
}

export interface CatalogItem {
  softwareId: string
  name: string
  version: string
  scope: 'private' | 'user' | 'machine'
  artifacts: ArtifactSummary[]
}

/** One active install recorded by the receipt store. */
export interface InstalledItem {
  installId: string
  softwareId: string
  softwareVersion: string
  scope: 'private' | 'user' | 'machine'
  installRoot: string
  installedAtUnix: number
}

export interface Progress {
  downloadedBytes: number
  totalBytes: number | null
}

/** Every phase the engine can report; `unknown` covers future additions. */
export type LarderPhase =
  | 'preflight'
  | 'fetching'
  | 'verifying'
  | 'staging'
  | 'awaitingApproval'
  | 'awaitingElevation'
  | 'warning'
  | 'installing'
  | 'verifyInstall'
  | 'committing'
  | 'cleanup'
  | 'uninstalling'
  | 'done'
  | 'failed'
  | 'cancelled'
  | 'recoveryRequired'
  | 'unknown'

export interface LarderEvent {
  seq: number
  timestampMs: number
  phase: LarderPhase
  severity: 'info' | 'warning' | 'error'
  softwareId: string
  installId: string | null
  artifactId: string | null
  /** Stable, locale-independent message code; localize from this. */
  code: string | null
  message: string | null
  progress: Progress | null
}

export interface RiskItem {
  kind: string
  detail: string
}

export interface ApprovalRequest {
  id: number
  installId: string | null
  softwareId: string
  /** Stable, locale-independent summary code; localize from this. */
  summaryCode: string
  summary: string
  risks: RiskItem[]
}

export type EnvelopeAction =
  | { action: 'create-dir'; path: string }
  | { action: 'write-file'; path: string }
  | { action: 'run-program'; program: string; args: string[]; sha256: string }

export interface ElevationEnvelope {
  planDigest: string
  nonce: string
  expiresAtUnix: number
  actions: EnvelopeAction[]
}

export interface EnvironmentInfo {
  path: string[]
  vars: Record<string, string>
}

export interface InstalledPaths {
  installRoot: string
  files: string[]
}

export interface Outcome {
  installed: string[]
  receiptId: string | null
  environment: EnvironmentInfo
  warnings: string[]
  paths: InstalledPaths
}

export interface ProcessUsage {
  pid: number
  name: string | null
}

export interface UninstallOutcome {
  deleted: string[]
  kept: string[]
  missing: string[]
  removedDirectories: string[]
  installRootRemoved: boolean
  environmentReverted: string[]
  environmentConflicts: string[]
  userDataDeleted: string[]
  userDataKept: string[]
  processesUsing: ProcessUsage[]
}

export interface PreviousVersion {
  receiptId: string
  version: string
  removed: boolean
  error: string | null
  processesUsing: ProcessUsage[]
}

export type UpgradeReply =
  | { state: 'done'; outcome: Outcome; previous: PreviousVersion | null }
  | {
      state: 'awaitingElevation'
      installId: string
      softwareId: string
      previousReceiptId: string | null
      previousVersion: string | null
      envelope: ElevationEnvelope
    }

export type InstallReply =
  | { state: 'done'; outcome: Outcome }
  | {
      state: 'awaitingElevation'
      installId: string
      softwareId: string
      envelope: ElevationEnvelope
    }

export type UninstallReply =
  | { state: 'done'; outcome: UninstallOutcome }
  | { state: 'awaitingElevation'; installId: string; envelope: ElevationEnvelope }

export interface ElevationRequired {
  kind: 'install' | 'upgrade' | 'uninstall'
  installId: string
  softwareId: string | null
  envelope: ElevationEnvelope
}

/** Lists the software the host registered for installation. */
export async function listCatalog(): Promise<CatalogItem[]> {
  return invoke<CatalogItem[]>('plugin:larder|list_catalog')
}

/** Lists the active installs recorded by the receipt store. */
export async function listInstalled(): Promise<InstalledItem[]> {
  return invoke<InstalledItem[]>('plugin:larder|list_installed')
}

/**
 * Installs a registered software by id.
 *
 * The id must be one returned by {@link listCatalog}; manifests, URLs, and
 * installers never come from the frontend.
 */
export async function install(softwareId: string): Promise<InstallReply> {
  return invoke<InstallReply>('plugin:larder|install', { softwareId })
}

/**
 * Installs several registered software concurrently.
 *
 * Results preserve input order. A failed item does not stop the others; an
 * item that needs elevation is returned as `awaitingElevation` and must be
 * resumed like a single install.
 */
export async function installMany(softwareIds: string[]): Promise<BatchInstallItem[]> {
  return invoke<BatchInstallItem[]>('plugin:larder|install_many', { softwareIds })
}

/** Upgrades a registered software with its configured strategy. */
export async function upgrade(softwareId: string): Promise<UpgradeReply> {
  return invoke<UpgradeReply>('plugin:larder|upgrade', { softwareId })
}

/**
 * Continues a suspended upgrade after the host executed its envelope.
 *
 * The host must grant `larder:allow-resume-upgrade-elevation`; it is not part
 * of the default permission set.
 */
export async function resumeUpgradeElevation(
  installId: string,
  executedActions: number,
): Promise<UpgradeReply> {
  return invoke<UpgradeReply>('plugin:larder|resume_upgrade_elevation', {
    installId,
    executedActions,
  })
}

/** Uninstalls a recorded install by receipt id. */
export async function uninstall(installId: string): Promise<UninstallReply> {
  return invoke<UninstallReply>('plugin:larder|uninstall', { installId })
}

/** Answers a pending approval request. Unknown or stale ids are rejected. */
export async function respondApproval(requestId: number, approve: boolean): Promise<void> {
  return invoke('plugin:larder|respond_approval', { requestId, approve })
}

/**
 * Continues a suspended install after the host executed its envelope in an
 * elevated process. `executedActions` must equal the envelope's action count.
 *
 * The host must grant `larder:allow-resume-elevation`; it is not part of the
 * default permission set.
 */
export async function resumeElevation(
  installId: string,
  executedActions: number,
): Promise<Outcome> {
  return invoke<Outcome>('plugin:larder|resume_elevation', { installId, executedActions })
}

/**
 * Continues a suspended uninstall after its envelope was executed.
 *
 * The host must grant `larder:allow-resume-uninstall-elevation`; it is not part
 * of the default permission set.
 */
export async function resumeUninstallElevation(
  installId: string,
  executedActions: number,
): Promise<UninstallOutcome> {
  return invoke<UninstallOutcome>('plugin:larder|resume_uninstall_elevation', {
    installId,
    executedActions,
  })
}

/** One journal left behind by a crashed job. */
export interface RecoveryItem {
  installId: string
  softwareId: string
  softwareVersion: string
  phase: 'started' | 'installing' | 'committing' | string
}

/** The outcome of rolling back a crashed install. */
export interface RollbackReport {
  deleted: string[]
  kept: string[]
  missing: string[]
  removedDirectories: string[]
  installRootRemoved: boolean
}

export type RecoveryAction = 'abandon' | 'rollback' | 'resume'

/** A failure for one item of a batch install. */
export interface BatchError {
  code: LarderErrorCode | (string & {})
  message: string
}

/** One per-software result of {@link installMany}. */
export type BatchInstallItem =
  | { state: 'done'; softwareId: string; outcome: Outcome }
  | {
      state: 'awaitingElevation'
      softwareId: string
      installId: string
      envelope: ElevationEnvelope
    }
  | { state: 'failed'; softwareId: string; error: BatchError }

export type RecoveryReply =
  | { state: 'abandoned' }
  | { state: 'rolledBack'; report: RollbackReport }
  | { state: 'resumed'; outcome: Outcome }
  | {
      state: 'awaitingElevation'
      installId: string
      softwareId: string
      envelope: ElevationEnvelope
    }

/** Lists journals left behind by crashed jobs, with their software ids. */
export async function recoveryStatus(): Promise<RecoveryItem[]> {
  return invoke<RecoveryItem[]>('plugin:larder|recovery_status')
}

/**
 * Abandons, rolls back, or resumes one orphan journal.
 *
 * - `resume` re-downloads and installs only the artifacts the journal has not
 *   recorded yet, then writes the receipt. It needs the software id and may
 *   return `awaitingElevation`.
 * - `rollback` deletes only files recorded by the journal whose hash still
 *   matches; system-level vendor installs are refused. Destructive-delete
 *   policy applies, so the host may receive an approval request first.
 * - `abandon` clears the journal without touching installed files.
 */
export async function recover(
  installId: string,
  action: RecoveryAction,
  softwareId?: string,
): Promise<RecoveryReply> {
  return invoke<RecoveryReply>('plugin:larder|recover', { installId, action, softwareId })
}

/**
 * Cancels every in-flight job at its next cancellation point.
 *
 * Pending approvals are rejected and pending elevation handoffs are dropped.
 * The plugin rebuilds its session afterwards, so later installs work again.
 */
export async function cancel(): Promise<void> {
  return invoke('plugin:larder|cancel')
}

/** Listens for phase/progress events. */
export function onEvent(handler: (event: LarderEvent) => void): Promise<UnlistenFn> {
  return listen<LarderEvent>('larder://event', (event) => handler(event.payload))
}

/**
 * Listens for approval requests. Answer each with {@link respondApproval};
 * unanswered requests reject when the window closes.
 */
export function onApprovalRequest(
  handler: (request: ApprovalRequest) => void,
): Promise<UnlistenFn> {
  return listen<ApprovalRequest>('larder://approval-request', (event) => handler(event.payload))
}

/** Listens for approved envelopes that the host must execute elevated. */
export function onElevationRequired(
  handler: (payload: ElevationRequired) => void,
): Promise<UnlistenFn> {
  return listen<ElevationRequired>('larder://elevation-required', (event) =>
    handler(event.payload),
  )
}

/**
 * Compile-time contract check: every hand-written public type must still
 * cover the generated `bindings.ts` shape, and declare the same field names.
 * This fails when a Rust DTO gains, loses, or renames a field that the TS
 * surface missed.
 */
type MatchesContract<Local, Generated> = [Local] extends [Generated]
  ? [keyof Local] extends [keyof Generated]
    ? [keyof Generated] extends [keyof Local]
      ? true
      : never
    : never
  : never

const contractChecks: [
  MatchesContract<ArtifactSummary, Bindings.ArtifactSummary>,
  MatchesContract<CatalogItem, Bindings.CatalogItem>,
  MatchesContract<InstalledItem, Bindings.InstalledItem>,
  MatchesContract<Progress, Bindings.Progress>,
  MatchesContract<LarderEvent, Bindings.LarderEvent>,
  MatchesContract<RiskItem, Bindings.RiskItem>,
  MatchesContract<ApprovalRequest, Bindings.ApprovalRequest>,
  MatchesContract<EnvelopeAction, Bindings.EnvelopeAction>,
  MatchesContract<ElevationEnvelope, Bindings.ElevationEnvelope>,
  MatchesContract<EnvironmentInfo, Bindings.EnvironmentInfo>,
  MatchesContract<InstalledPaths, Bindings.InstalledPaths>,
  MatchesContract<Outcome, Bindings.Outcome>,
  MatchesContract<ProcessUsage, Bindings.ProcessUsage>,
  MatchesContract<UninstallOutcome, Bindings.UninstallOutcome>,
  MatchesContract<PreviousVersion, Bindings.PreviousVersion>,
  MatchesContract<UpgradeReply, Bindings.UpgradeReply>,
  MatchesContract<InstallReply, Bindings.InstallReply>,
  MatchesContract<UninstallReply, Bindings.UninstallReply>,
  MatchesContract<RecoveryAction, Bindings.RecoveryAction>,
  MatchesContract<BatchError, Bindings.BatchError>,
  MatchesContract<BatchInstallItem, Bindings.BatchInstallItem>,
  MatchesContract<RecoveryItem, Bindings.RecoveryItem>,
  MatchesContract<RollbackReport, Bindings.RollbackReport>,
  MatchesContract<RecoveryReply, Bindings.RecoveryReply>,
  MatchesContract<ElevationRequired, Bindings.ElevationRequired>,
] = [
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
]
void contractChecks
