# Tauri Plugin larder

一个 Tauri 2 插件，把 [larder](https://crates.io/crates/larder) 安装引擎暴露给桌面 WebView UI。

[English](README.md)

npm 包与 Rust crate 同名 `tauri-plugin-larder`，分别发布到 npmjs.com 与 crates.io，名称不冲突。

- **WebView** 只能指定已注册的软件 id，并回答审批请求。
- **Rust 宿主** 负责注册 install plan、fetcher、installer、安装根，并执行提权信封。

## 安全模型

| 层 | 职责 |
| --- | --- |
| WebView | `list_catalog`、`list_installed`、按 id 调用 `install` / `upgrade` / `uninstall`、批准或拒绝风险、展示事件。 |
| Rust 宿主 | `LarderBuilder::catalog(plan)`、`fetcher`、`installer`、`receipt_store`、`work_dir`、提权执行。 |

manifest、URL、installer、安装根目录和提权动作永远不从前端传入。未知 id 会在触碰磁盘之前失败，
错误为 `unknown software` / `no pending elevation handoff`。

审批是 fail-closed 的：

- WebView 发起的请求绑定到发起任务的窗口，只有该窗口收到审批/提权事件并能回答；宿主发起的任务
  没有窗口归属；
- 窗口销毁时立即拒绝它拥有的待审批请求；
- 超过 `approval_timeout`（默认 5 分钟）没有回答则拒绝；
- 审批事件投递失败时立即拒绝。

Rust 宿主始终可以通过 `Larder::resolve_approval` 回答任意请求；窗口归属检查只作用于 WebView
命令。超时时间用 `LarderBuilder::approval_timeout(Duration)` 配置；调用
`disable_approval_timeout()` 可无限等待。

`resume_elevation` 与 `resume_uninstall_elevation` **不在默认权限集中**。只有允许 WebView 驱动
宿主提权辅助进程时才显式授予；Rust API 始终可用。

## 快速开始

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

如果未提供 `receipt_store` 或 `work_dir`，插件会在 Tauri 的 app data 目录下创建
`larder/receipts` 与 `larder/work`；宿主显式传入时覆盖。

### larder 选项

- `allow_insecure_transport(true)` 允许非 HTTPS 构件源（本地 HTTP demo 服务或 `file://` URL）。
  默认只接受 HTTPS。
- `auto_rollback(true)` 让失败的安装在可证明文件未被篡改时自动删除；默认保留 journal，交给
  `recovery_status` / `recover` 处理。
- `logger(...)` 与 `observer(...)` 转发 larder 的结构化诊断。启用 `tracing` feature 后可以使用
  `tauri_plugin_larder::larder::TracingLogger` / `TracingObserver`。
- 插件转发 larder 的 `cache`、`sources`、`sevenz` feature。宿主可以构造 `CachingFetcher`、通过
  `session_configurator` 注册 `Source`，或注册 sevenz installer。

demo 的构件由本地 HTTP 服务提供，因此显式开启了 `allow_insecure_transport(true)`。

在 capability 中授予默认命令：

```json
{ "permissions": ["larder:default"] }
```

默认权限集包含 `list_catalog`、`list_installed`、`install`、`install_many`、`upgrade`、
`uninstall`、`respond_approval`、`recovery_status`、`recover`、`cancel`。三个 resume 命令需要显式
开启：

```json
{
  "permissions": [
    "larder:allow-resume-elevation",
    "larder:allow-resume-upgrade-elevation",
    "larder:allow-resume-uninstall-elevation"
  ]
}
```

## 前端

```ts
import { install, listInstalled, onEvent } from 'tauri-plugin-larder'

const installed = await listInstalled()
await onEvent((event) => console.log(event.phase, event.message))

const reply = await install('demo-app')
if (reply.state === 'done') {
  console.log(reply.outcome.installed)
}
```

## 错误

命令失败时返回稳定的 `{ code, message }` 对象，而不是裸字符串：

```ts
import { install, larderErrorCode, larderErrorMessage } from 'tauri-plugin-larder'

try {
  await install('demo-app')
} catch (error) {
  if (larderErrorCode(error) === 'cancelled') {
    // 用户取消了所有在途任务
  }
  console.error(larderErrorMessage(error))
}
```

code 定义见 [`LarderErrorCode`](guest-js/index.ts)；后续可能新增，建议保留兜底分支。
`approvalDenied`、`cancelled`、`downgradeDenied`、`elevation`、`verificationFailed`、
`recoveryRequired` 覆盖了常见的 larder 失败。

## 定制 Session

类型化 setter 覆盖了常用 larder 选项。其余选项（包括未来 larder 新增的选项）用
`session_configurator`：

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

它在插件自身选项之后执行，并在 `cancel` 重建 Session 时再次执行。

## 命令

| 命令 | 参数 | 返回 |
| --- | --- | --- |
| `plugin:larder\|list_catalog` | — | 已注册的 `CatalogItem[]` |
| `plugin:larder\|list_installed` | — | 活动 `InstalledItem[]` |
| `plugin:larder\|install` | `softwareId` | `InstallReply`（`done` / `awaitingElevation`） |
| `plugin:larder\|install_many` | `softwareIds` | `BatchInstallItem[]` |
| `plugin:larder\|upgrade` | `softwareId` | `UpgradeReply`（`done` / `awaitingElevation`） |
| `plugin:larder\|uninstall` | `installId` | `UninstallReply` |
| `plugin:larder\|respond_approval` | `requestId`、`approve` | — |
| `plugin:larder\|resume_elevation` | `installId`、`executedActions` | `Outcome` |
| `plugin:larder\|resume_upgrade_elevation` | `installId`、`executedActions` | `UpgradeReply` |
| `plugin:larder\|resume_uninstall_elevation` | `installId`、`executedActions` | `UninstallOutcome` |
| `plugin:larder\|recovery_status` | — | `RecoveryItem[]` |
| `plugin:larder\|recover` | `installId`、`action`、`softwareId`（仅 resume） | `RecoveryReply` |
| `plugin:larder\|cancel` | — | — |

`list_installed` 返回活动 receipt 的 `installId`、`softwareId`、`softwareVersion`、`scope`、
`installRoot`、`installedAtUnix`，按 `softwareId`、再按 `installedAtUnix` 排序；没有 receipt store
时返回空数组。

`install_many` 并发安装给定的已注册 id，并按输入顺序返回结果。每项状态为 `done`、
`awaitingElevation` 或 `failed`；单项失败不会中断其他项。只要包含未知 id，整个命令会在启动任何
任务之前失败。

```ts
const items = await installMany(['runtime-vc', 'opencv'])
for (const item of items) {
  if (item.state === 'failed') console.error(item.softwareId, item.error.code)
}
```

`awaitingElevation` 项与单次安装一致：宿主执行信封后调用 `resumeElevation`。Rust 宿主可使用
`Larder::install_many`。

`recover` 处理崩溃或取消任务留下的 journal。action 使用类型化的 `RecoveryAction`
（`abandon`、`rollback`、`resume`）；其他值会在反序列化阶段被拒绝。

- `resume` 只重新下载并安装 journal 尚未记录的 artifact，然后写 receipt；需要 software id，可能返回
  `awaitingElevation`。
- `rollback` 只删除 journal 记录且哈希仍匹配的文件，只移除空目录；仍被活动 receipt 拥有的根目录会被
  拒绝。系统级 vendor 安装（MSI、PKG、Machine deb/rpm）无法仅凭文件记录撤销，会被拒绝。
- `abandon` 清空 journal，不触碰已安装文件。

## 事件

| 事件 | 载荷 |
| --- | --- |
| `larder://event` | phase、severity、software/install/artifact id、`code`、message、progress |
| `larder://approval-request` | approval id、install id、`summaryCode`、summary、risks |
| `larder://elevation-required` | `kind`（`install`/`upgrade`/`uninstall`）、install id、信封摘要 |

phase 取值：`preflight`、`fetching`、`verifying`、`staging`、`awaitingApproval`、
`awaitingElevation`、`warning`、`installing`、`verifyInstall`、`committing`、`cleanup`、
`uninstalling`、`done`、`failed`、`cancelled`、`recoveryRequired`；未来新增的未知 phase 会映射为
`unknown`。

`Event.code` 与 `ApprovalRequest.summaryCode` 是稳定的、与语言无关的标识（`install`、`uninstall`、
`persist_environment`、`rollback_recovery`、`user_data_delete` 以及 larder 的 warning code）。
请从 code 做本地化，把 `message` / `summary` 当作英文回退。

## 宿主更新 catalog

宿主拉取远程 catalog 后可以发布新版本：

```rust
use tauri_plugin_larder::LarderExt;

app.larder().upsert_catalog(new_plan);
```

`upsert_catalog` 会替换同一 software id 的 plan（或追加新软件）。这是 Rust-only API，WebView 仍然
不能注册 plan。`upgrade` 使用已注册的 plan 与 `larder:allow-upgrade` 权限（包含在
`larder:default` 中）。

## 提权流程

1. `install` / `uninstall` 返回 `state: "awaitingElevation"`，携带已批准的信封（actions、digest、
   过期时间、可选 MAC），并发出 `larder://elevation-required`。
2. Rust 宿主可以用 `Larder::pending_elevation(install_id)` 读取完整信封；WebView DTO 永远不包含
   `WriteFile` 的内容或信封 MAC。
3. 宿主在提权进程中执行信封（辅助进程调用 `larder::execute_elevation`），然后在 Rust 侧调用
   `Larder::resume_elevation`；如果 capability 已授权，也可以调用对应命令，并传入已执行的动作数。
4. 插件校验动作数，继续清理/receipt 处理，返回最终结果。

信封按 larder 的 `elevation_ttl` 过期（默认 10 分钟，可用 `LarderBuilder::elevation_ttl` 配置）。
过期的 handoff 会被丢弃：`pending_elevation` 返回 `None`，`resume_elevation` 返回
`missingHandoff`；每次存入新 handoff 时也会顺带清理过期条目。

WebView 永远不执行特权动作，只负责展示。

### 带提权的升级

`upgrade` 使用 larder 的提权升级路径。需要提权时返回 `state: "awaitingElevation"`，携带新版本的
信封以及 `previousReceiptId`、`previousVersion`。宿主执行信封后调用 `resumeUpgradeElevation`
（或 `resume_upgrade_elevation` 命令 / Rust API）并传入已执行动作数。新版本安装完成后会退休旧版本；
如果退休旧版本本身需要提权，`previous.removed` 为 `false`，`previous.error` 会说明原因，宿主可再
单独卸载该 receipt。

demo 的 `elevated-demo` 组件现在也会在“模拟发布新版本”后走这条流程。

## 取消

`cancel` 是全局的：在下一个取消点停止所有在途任务，拒绝待审批请求（fail-closed），丢弃待处理的
提权 handoff，并重建插件的 Session，使后续安装可以继续。被中断的安装会留下 journal，可用
`recovery_status` / `recover` 处理。

自定义 `cancel_token` 只控制第一个 Session；调用 `cancel` 之后请继续调用 `cancel()`，不要依赖
最初的 token。

## 默认状态目录

| 路径 | 用途 |
| --- | --- |
| `app_data_dir/larder/receipts` | 活动 receipt 与 journal |
| `app_data_dir/larder/work` | 下载与暂存 |

## 开发

```sh
cargo test
cargo test --features ts --test bindings
cargo clippy --all-targets -- -D warnings
pnpm install && pnpm build

cd examples/tauri-app
pnpm install
pnpm tauri dev
```

发布由 release-plz 管理：release PR 更新 `Cargo.toml`/`CHANGELOG.md`，并把 `package.json` 同步到
同一版本；默认分支推送先发布 crate，再发布 npm，成功后才创建对齐的 `vX.Y.Z` tag。首次令牌与后续
信任发布的配置见 [RELEASING.md](RELEASING.md)（英文）。

`guest-js/bindings.ts` 由 `ts-rs` 从 Rust DTO 生成；`bindings` 测试会在它过期时失败。修改 DTO 后
用下面的命令重新生成：

```sh
UPDATE_BINDINGS=1 cargo test --features ts --test bindings
```

`guest-js/index.ts` 还包含编译期检查，确保手写类型仍然覆盖生成的契约，因此类型漂移也会让
`pnpm build` 失败。

示例注册了 8 个组件，并由本地 HTTP 服务器提供带版本的 ZIP 构件。顶部的“批量安装未安装项”按钮
通过 `install_many` 并发安装所有尚未安装的组件。下载走 `larder-shaul`，安装使用
内置的 `ArchiveZipInstaller`。构件与安装根都位于持久化的 per-user 目录，因此 `list_installed`
在重启后仍能恢复状态。

顶部的“模拟发布新版本”按钮会把 catalog 版本加一，已安装的行随后显示“升级”入口；风险审批以样式化的
WebView 弹窗呈现。整个 demo 不需要外部网络。

`elevated-demo` 条目使用 `macos.pkg` 的 installer spec 注册，这样 larder 内置的风险映射会先请求
`elevation` 审批，再挂起任务。批准后，demo 的 `elevate_install` 宿主命令把完整信封写入临时文件，
并用 `runas` 以 `--elevate` 重新启动同一个 exe（Windows UAC）。提权 helper 用
`larder::execute_elevation` + `StdElevationActionExecutor` 执行信封并写入结果文件；主进程再调用
`Larder::resume_elevation`。信封会在 `C:\Program Files\LarderDemo\elevated.txt` 写入文件；
“清理提权产物”按钮通过同一个 UAC helper 删除它。插件的 resume 命令仍然不在默认权限集中。

## 许可证

Apache-2.0，见 [LICENSE](LICENSE)。
