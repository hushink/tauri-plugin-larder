import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'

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

export interface LarderEvent {
  seq: number
  timestampMs: number
  phase: string
  severity: 'info' | 'warning' | 'error'
  softwareId: string
  artifactId: string | null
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
  mac: number[] | null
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

export interface UpgradeReply {
  outcome: Outcome
  previous: PreviousVersion | null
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
  kind: 'install' | 'uninstall'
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

/** Upgrades a registered software with its configured strategy. */
export async function upgrade(softwareId: string): Promise<UpgradeReply> {
  return invoke<UpgradeReply>('plugin:larder|upgrade', { softwareId })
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
