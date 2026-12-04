# Tauri Plugin larder

A Tauri 2 plugin that exposes the [larder](https://crates.io/crates/larder) installer engine to a
desktop WebView UI.

Read this in [简体中文](README.zh-CN.md).

The npm package and the Rust crate are both named `tauri-plugin-larder`; they are published to
different registries (npmjs.com and crates.io), so the names do not collide.

- The **WebView** only names registered software ids and answers approvals.
- The **Rust host** registers install plans, fetchers, installers, roots, and executes elevation
  envelopes.

## Security model

| Layer | Responsibility |
| --- | --- |
| WebView | `list_catalog`, `list_installed`, `install` / `upgrade` / `uninstall` by id, approve or reject risks, display events. |
| Rust host | `LarderBuilder::catalog(plan)`, `fetcher`, `installer`, `receipt_store`, `work_dir`, elevation execution. |

Manifests, URLs, installers, install roots, and elevation actions never come from the WebView. A
command with an unknown id fails with `unknown software` / `no pending elevation handoff` before
touching the disk.

Approval is fail-closed:

- each WebView-initiated request is bound to the window that started the job; only that window
  receives the approval/elevation event and only it can answer;
- a destroyed window rejects its pending requests immediately;
- no answer within `approval_timeout` (default 5 minutes) rejects the request;
- if the approval event cannot be delivered, the request is rejected immediately.

The Rust host can answer any request through `Larder::resolve_approval`; the
window-scoped check only applies to WebView commands. Configure the timeout with
`LarderBuilder::approval_timeout(Duration)`, or call `disable_approval_timeout()` to wait
indefinitely.

`resume_elevation` and `resume_uninstall_elevation` are **not** part of the default permission set.
Grant them only when the WebView is allowed to drive the host's elevated helper. The Rust API is
always available.

## Quick start

```rust
use std::sync::Arc;
use tauri_plugin_larder::larder::Manifest;

let plan = Manifest::from_toml(MANIFEST)?
    .plan("demo-app")?
    .private_root(root);

let plugin = tauri_plugin_larder::LarderBuilder::new()
    .fetcher(Arc::new(my_fetcher))
    .installer(Arc::new(my_installer))
    .catalog(plan)
    .build();

tauri::Builder::default()
    .plugin(plugin)
    .run(tauri::generate_context!())?;
```

If `receipt_store` or `work_dir` is omitted, the plugin creates `larder/receipts` and `larder/work`
under the Tauri app data directory. Host overrides win.

### larder options

- `allow_insecure_transport(true)` accepts artifact sources that are not HTTPS (a local HTTP demo
  server or `file://` URLs). Sources must use HTTPS by default.
- `auto_rollback(true)` makes a failed install delete the files its journal still proves. The
  default leaves a journal for `recovery_status` / `recover`.
- `logger(...)` and `observer(...)` forward larder's structured diagnostics. With the `tracing`
  feature, `tauri_plugin_larder::larder::TracingLogger` / `TracingObserver` are available.
- The plugin forwards larder's `cache`, `sources`, and `sevenz` features. Hosts can build a
  `CachingFetcher`, register a `Source` through `session_configurator`, or register the sevenz
  installer.

The demo serves ZIPs from a local HTTP server, so it enables `allow_insecure_transport(true)`.

Grant the default commands in a capability:

```json
{ "permissions": ["larder:default"] }
```

The default set is `list_catalog`, `list_installed`, `install`, `install_many`, `upgrade`,
`uninstall`, `respond_approval`, `recovery_status`, `recover`, and `cancel`. The three resume
commands are opt-in:

```json
{
  "permissions": [
    "larder:allow-resume-elevation",
    "larder:allow-resume-upgrade-elevation",
    "larder:allow-resume-uninstall-elevation"
  ]
}
```

## Frontend

```ts
import { install, listInstalled, onEvent } from 'tauri-plugin-larder'

const installed = await listInstalled()
await onEvent((event) => console.log(event.phase, event.message))

const reply = await install('demo-app')
if (reply.state === 'done') {
  console.log(reply.outcome.installed)
}
```

## Errors

A rejected command carries a stable `{ code, message }` object instead of a bare string:

```ts
import { install, larderErrorCode, larderErrorMessage } from 'tauri-plugin-larder'

try {
  await install('demo-app')
} catch (error) {
  if (larderErrorCode(error) === 'cancelled') {
    // the user cancelled every in-flight job
  }
  console.error(larderErrorMessage(error))
}
```

Codes are defined by [`LarderErrorCode`](guest-js/index.ts); new codes may be added, so keep a
fallback branch. `approvalDenied`, `cancelled`, `downgradeDenied`, `elevation`,
`verificationFailed`, and `recoveryRequired` cover the common larder failures.

## Session customization

The typed setters cover the common larder options. For anything else, including options added by a
future larder release, use `session_configurator`:

```rust
use tauri_plugin_larder::SessionConfigurator;

struct Harden;

impl SessionConfigurator for Harden {
    fn configure(&self, builder: larder::SessionBuilder) -> larder::SessionBuilder {
        builder.max_concurrency(4)
    }
}

let plugin = LarderBuilder::new()
    .session_configurator(std::sync::Arc::new(Harden))
    // ...
```

It runs after the plugin's own options, and again whenever `cancel` rebuilds the session.

## Commands

| Command | Args | Returns |
| --- | --- | --- |
| `plugin:larder\|list_catalog` | — | registered `CatalogItem[]` |
| `plugin:larder\|list_installed` | — | active `InstalledItem[]` |
| `plugin:larder\|install` | `softwareId` | `InstallReply` (`done` / `awaitingElevation`) |
| `plugin:larder\|install_many` | `softwareIds` | `BatchInstallItem[]` |
| `plugin:larder\|upgrade` | `softwareId` | `UpgradeReply` (`done` / `awaitingElevation`) |
| `plugin:larder\|uninstall` | `installId` | `UninstallReply` |
| `plugin:larder\|respond_approval` | `requestId`, `approve` | — |
| `plugin:larder\|resume_elevation` | `installId`, `executedActions` | `Outcome` |
| `plugin:larder\|resume_upgrade_elevation` | `installId`, `executedActions` | `UpgradeReply` |
| `plugin:larder\|resume_uninstall_elevation` | `installId`, `executedActions` | `UninstallOutcome` |
| `plugin:larder\|recovery_status` | — | `RecoveryItem[]` |
| `plugin:larder\|recover` | `installId`, `action`, `softwareId` (resume only) | `RecoveryReply` |
| `plugin:larder\|cancel` | — | — |

`list_installed` returns active receipts as `installId`, `softwareId`, `softwareVersion`, `scope`,
`installRoot`, and `installedAtUnix`, sorted by `softwareId` then `installedAtUnix`. It returns an
empty array when no receipt store is configured.

`install_many` runs the given registered ids concurrently and preserves input order. Each item is
`done`, `awaitingElevation`, or `failed`; one failed item does not stop the others. Unknown ids fail
the whole command before any job starts.

```ts
const items = await installMany(['runtime-vc', 'opencv'])
for (const item of items) {
  if (item.state === 'failed') console.error(item.softwareId, item.error.code)
}
```

An `awaitingElevation` item behaves like a single install: execute its envelope, then call
`resumeElevation`. The Rust host can use `Larder::install_many` instead.

`recover` handles journals left by crashed or cancelled jobs. The action is the typed
`RecoveryAction` (`abandon`, `rollback`, or `resume`); the command rejects any other value during
deserialization.

- `resume` re-fetches and installs only the artifacts the journal has not recorded, then writes the
  receipt. It requires the software id and may return `awaitingElevation`.
- `rollback` deletes only files recorded by the journal whose hash still matches, and only removes
  empty directories. Roots still owned by an active receipt are refused. System-level vendor
  installs (MSI, PKG, Machine deb/rpm) cannot be undone from file records and are refused.
- `abandon` clears the journal without touching installed files.

## Events

| Event | Payload |
| --- | --- |
| `larder://event` | phase, severity, software/install/artifact id, `code`, message, progress |
| `larder://approval-request` | approval id, install id, `summaryCode`, summary, risks |
| `larder://elevation-required` | `kind` (`install`/`upgrade`/`uninstall`), install id, envelope summary |

Phases are `preflight`, `fetching`, `verifying`, `staging`, `awaitingApproval`,
`awaitingElevation`, `warning`, `installing`, `verifyInstall`, `committing`, `cleanup`,
`uninstalling`, `done`, `failed`, `cancelled`, and `recoveryRequired`. Unknown future phases map
to `unknown`.

`Event.code` and `ApprovalRequest.summaryCode` are stable, locale-independent identifiers
(`install`, `uninstall`, `persist_environment`, `rollback_recovery`, `user_data_delete`, and
larder's warning codes). Localize from the code and keep `message` / `summary` as the English
fallback.

## Host catalog updates

Hosts can publish a new version after fetching a remote catalog:

```rust
use tauri_plugin_larder::LarderExt;

app.larder().upsert_catalog(new_plan);
```

`upsert_catalog` replaces the plan with the same software id (or appends a new one). It is a
Rust-only API; the WebView still cannot register plans. `upgrade` uses the registered plan and the
`larder:allow-upgrade` permission (included in `larder:default`).

## Elevation flow

1. `install` / `uninstall` returns `state: "awaitingElevation"` with the approved envelope
   (actions, digest, expiry, optional MAC), and emits `larder://elevation-required`.
2. The Rust host can read the full envelope with `Larder::pending_elevation(install_id)`. The
   WebView DTO never carries `WriteFile` contents or the envelope MAC.
3. The host executes the envelope inside an elevated process (`larder::execute_elevation` in the
   helper), then calls `Larder::resume_elevation` in Rust — or the command, if the capability grants
   it — with the executed action count.
4. The plugin validates the count, continues cleanup/receipt handling, and returns the final
   outcome.

Envelopes expire after larder's `elevation_ttl` (10 minutes by default; configure with
`LarderBuilder::elevation_ttl`). Expired handoffs are dropped: `pending_elevation` returns `None`,
`resume_elevation` fails with `missingHandoff`, and stale entries are swept when a new handoff is
stored.

The WebView never executes privileged actions; it only displays them.

### Elevated upgrades

`upgrade` uses larder's elevated upgrade path. When elevation is required it returns
`state: "awaitingElevation"` with the new version's envelope plus `previousReceiptId` and
`previousVersion`. Execute the envelope, then call `resumeUpgradeElevation` (or the
`resume_upgrade_elevation` command / Rust API) with the executed action count. The previous version
is retired after the new version installs; if retiring it needs elevation, `previous.removed` is
`false` and `previous.error` explains why — uninstall that receipt separately.

The demo's `elevated-demo` component now goes through this flow when "模拟发布新版本" bumps it.

## Cancel

`cancel` is global: it cancels every in-flight job at its next cancellation point, rejects pending
approvals (fail-closed), drops pending elevation handoffs, and rebuilds the plugin's session so
later installs work again. Interrupted installs leave a journal; handle them with
`recovery_status` / `recover`.

A custom `cancel_token` controls the first session only. After `cancel`, call `cancel()` again
instead of relying on the original token.

## Default state directories

| Path | Purpose |
| --- | --- |
| `app_data_dir/larder/receipts` | active receipts and journals |
| `app_data_dir/larder/work` | downloads and staging |

## Development

```sh
cargo test
cargo test --features ts --test bindings
cargo clippy --all-targets -- -D warnings
pnpm install && pnpm build

cd examples/tauri-app
pnpm install
pnpm tauri dev
```

Releases are managed by release-plz: release PRs bump `Cargo.toml`/`CHANGELOG.md` and sync
`package.json`; a default-branch push publishes the crate, then npm, and only then creates the
aligned `vX.Y.Z` tag. See [RELEASING.md](RELEASING.md) for the first-publish token and
trusted-publishing setup.

`guest-js/bindings.ts` is generated from the Rust DTOs by `ts-rs`; the `bindings` test fails when
it is stale. Regenerate it after changing a DTO with:

```sh
UPDATE_BINDINGS=1 cargo test --features ts --test bindings
```

`guest-js/index.ts` also contains compile-time checks that its hand-written types still cover the
generated contract, so `pnpm build` fails on drift as well.

The demo registers eight components and serves versioned ZIP artifacts from a local HTTP server.
The header's batch-install button installs every not-yet-installed component through
`install_many`.
Downloads go through `larder-shaul`, and installs use the built-in `ArchiveZipInstaller`. Artifacts
and install roots live in persistent per-user directories, so `list_installed` survives restarts.

The header's “模拟发布新版本” button bumps the catalog; installed rows then show an “升级” action.
Risk approvals open in a styled WebView modal. No external network access is required.

The `elevated-demo` component is registered under the `macos.pkg` installer spec so larder's
built-in risk map asks for `elevation` approval before suspending. After approval, the demo's
`elevate_install` host command writes the full envelope to a temp file and relaunches the same
executable with `--elevate` through `runas` (Windows UAC). The elevated helper executes the
envelope with `larder::execute_elevation` and `StdElevationActionExecutor`, writes a result file,
and the main process calls `Larder::resume_elevation`. The envelope writes
`C:\Program Files\LarderDemo\elevated.txt`; the “清理提权产物” button removes it through the same
UAC helper. The plugin's resume commands stay out of the default permission set.

## License

Apache-2.0. See [LICENSE](LICENSE).
