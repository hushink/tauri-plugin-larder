<script>
  import { onMount } from 'svelte'
  import { invoke } from '@tauri-apps/api/core'
  import {
    cancel,
    install,
    installMany,
    larderErrorCode,
    larderErrorMessage,
    listCatalog,
    listInstalled,
    onApprovalRequest,
    onElevationRequired,
    onEvent,
    respondApproval,
    recover,
    recoveryStatus,
    uninstall,
    upgrade,
  } from 'tauri-plugin-larder'

  /** Localized approval labels; larder sends stable codes, not UI strings. */
  const APPROVAL_SUMMARY = {
    install: '安装',
    uninstall: '卸载',
    persist_environment: '持久化环境变量',
    rollback_recovery: '回滚未完成安装',
    user_data_delete: '删除用户数据',
  }

  /** Display metadata owned by the host UI; the plugin never sends this. */
  const META = {
    'runtime-vc': { category: '运行库 · 系统级', type: 'RUNTIME', size: '24 MB' },
    opencv: { category: '运行库 · 系统级', type: 'LIB', size: '8 MB' },
    'vision-engine': { category: '运行库 · 系统级', type: 'LIB', size: '2 MB' },
    'ppocr-model': { category: '模型文件 · 可替换', type: 'MODEL', size: '42 MB' },
    'yolo-model': { category: '模型文件 · 可替换', type: 'MODEL', size: '88 MB' },
    'qwen-model': { category: '模型文件 · 可替换', type: 'MODEL', size: '2.1 GB' },
    'voice-optional': { category: '可选 · 未启用', type: 'OPTIONAL', size: '12 MB' },
    'elevated-demo': { category: '系统组件 · 需要提权', type: 'ELEVATED', size: '1 MB' },
  }

  let rows = $state([])
  let approvals = $state([])
  let recoveries = $state([])
  let log = $state([])

  let pending = $derived(rows.filter((row) => row.status === 'downloading').length)
  let currentApproval = $derived(approvals[0] ?? null)
  let pendingElevation = $state(null)

  function push(line) {
    log = [`[${new Date().toLocaleTimeString()}] ${line}`, ...log].slice(0, 100)
  }

  function rowFor(softwareId) {
    return rows.find((row) => row.key === softwareId)
  }

  function actionTarget(action) {
    return action.action === 'run-program'
      ? `${action.program} ${action.args.join(' ')}`
      : action.path
  }

  function latestInstalls(installed) {
    const latest = new Map()
    for (const item of installed) {
      const current = latest.get(item.softwareId)
      if (!current || item.installedAtUnix >= current.installedAtUnix) {
        latest.set(item.softwareId, item)
      }
    }
    return latest
  }

  onMount(async () => {
    recoveries = await recoveryStatus()
    const [catalog, installed] = await Promise.all([listCatalog(), listInstalled()])
    const latest = latestInstalls(installed)

    rows = catalog.map((item) => {
      const receipt = latest.get(item.softwareId)
      return {
        key: item.softwareId,
        item,
        meta: META[item.softwareId] ?? {
          category: item.scope,
          type: 'APP',
          size: '—',
        },
        status: receipt ? 'ready' : 'notInstalled',
        percent: receipt ? 100 : 0,
        receiptId: receipt?.installId ?? null,
        installedVersion: receipt?.softwareVersion ?? null,
      }
    })

    const unlisten = await Promise.all([
      onEvent((event) => {
        if (
          event.phase === 'fetching' &&
          event.progress?.totalBytes &&
          event.progress.totalBytes > 0
        ) {
          const row = rowFor(event.softwareId)
          if (row && row.status === 'downloading') {
            row.percent = Math.min(
              100,
              Math.floor((event.progress.downloadedBytes / event.progress.totalBytes) * 100),
            )
          }
        } else if (event.phase === 'warning' && event.message) {
          push(`warning${event.code ? ` [${event.code}]` : ''}: ${event.message}`)
        } else if (event.phase === 'cancelled') {
          const row = rowFor(event.softwareId)
          if (row && row.status === 'downloading') {
            row.status = row.receiptId ? 'ready' : 'notInstalled'
            row.percent = row.receiptId ? 100 : 0
          }
          push('cancelled by request')
        } else if (event.phase === 'recoveryRequired') {
          push('recovery required; restart or use the recovery panel')
        }
      }),
      onApprovalRequest((request) => {
        approvals = [...approvals, request]
      }),
      onElevationRequired((payload) => {
        const row = payload.softwareId ? rowFor(payload.softwareId) : null
        if (row) {
          row.status = 'awaitingElevation'
          row.elevation = payload
        }
        pendingElevation = payload
        push(
          `elevation required for ${payload.kind} ${payload.installId} ` +
            `(${payload.envelope.actions.length} action(s))`,
        )
      }),
    ])

    return () => unlisten.forEach((fn) => fn())
  })

  async function runInstall(row) {
    row.status = 'downloading'
    row.percent = 0
    try {
      const reply = await install(row.key)
      if (reply.state === 'done') {
        row.status = 'ready'
        row.receiptId = reply.outcome.receiptId
        row.installedVersion = row.item.version
        row.percent = 100
        push(`installed ${row.item.name}`)
      } else {
        row.status = 'awaitingElevation'
        row.elevation = {
          kind: 'install',
          installId: reply.installId,
          softwareId: reply.softwareId,
          envelope: reply.envelope,
        }
        pendingElevation = row.elevation
        push(`install suspended for elevation: ${reply.installId}`)
      }
    } catch (error) {
      if (larderErrorCode(error) === 'cancelled') {
        row.status = row.receiptId ? 'ready' : 'notInstalled'
        row.percent = row.receiptId ? 100 : 0
        push('install cancelled')
      } else {
        row.status = 'error'
        push(`install failed: ${larderErrorMessage(error)}`)
      }
    }
  }

  async function runBatchInstall() {
    const targets = rows.filter(
      (row) => row.key !== 'elevated-demo' && row.status === 'notInstalled',
    )
    if (targets.length === 0) {
      push('no uninstalled components to batch install')
      return
    }
    for (const row of targets) {
      row.status = 'downloading'
      row.percent = 0
    }
    try {
      const items = await installMany(targets.map((row) => row.key))
      for (const item of items) {
        const row = rowFor(item.softwareId)
        if (!row) {
          continue
        }
        if (item.state === 'done') {
          row.status = 'ready'
          row.receiptId = item.outcome.receiptId
          row.installedVersion = row.item.version
          row.percent = 100
          push(`batch installed ${row.item.name}`)
        } else if (item.state === 'awaitingElevation') {
          row.status = 'awaitingElevation'
          row.elevation = {
            kind: 'install',
            installId: item.installId,
            softwareId: item.softwareId,
            envelope: item.envelope,
          }
          pendingElevation = row.elevation
          push(`batch item suspended for elevation: ${item.installId}`)
        } else {
          row.status = 'error'
          push(`batch item failed for ${row.item.name}: ${larderErrorMessage(item.error)}`)
        }
      }
    } catch (error) {
      for (const row of targets) {
        if (row.status === 'downloading') {
          row.status = row.receiptId ? 'ready' : 'notInstalled'
          row.percent = row.receiptId ? 100 : 0
        }
      }
      push(`batch install failed: ${larderErrorMessage(error)}`)
    }
  }

  async function runUpgrade(row) {
    row.status = 'downloading'
    row.percent = 0
    try {
      const reply = await upgrade(row.key)
      if (reply.state === 'awaitingElevation') {
        row.status = 'awaitingElevation'
        row.elevation = {
          kind: 'upgrade',
          installId: reply.installId,
          softwareId: reply.softwareId,
          envelope: reply.envelope,
        }
        pendingElevation = row.elevation
        push(`upgrade suspended for elevation: ${reply.installId}`)
        return
      }
      row.status = 'ready'
      row.receiptId = reply.outcome.receiptId ?? row.receiptId
      row.installedVersion = row.item.version
      row.percent = 100
      const previous = reply.previous
      push(
        previous
          ? `upgraded ${row.item.name} ${previous.version} → ${row.item.version}` +
              (previous.removed ? '' : ' (old version kept)')
          : `upgraded ${row.item.name}`,
      )
    } catch (error) {
      if (larderErrorCode(error) === 'cancelled') {
        row.status = 'ready'
        row.percent = 100
        push('upgrade cancelled')
      } else {
        row.status = 'ready'
        row.percent = 100
        push(`upgrade failed: ${larderErrorMessage(error)}`)
      }
    }
  }

  async function runUninstall(row) {
    if (!row.receiptId) {
      return
    }
    try {
      const reply = await uninstall(row.receiptId)
      if (reply.state === 'done') {
        row.status = 'notInstalled'
        row.receiptId = null
        row.installedVersion = null
        row.percent = 0
        push(`uninstalled ${row.item.name}`)
      } else {
        push(`uninstall suspended for elevation: ${reply.installId}`)
      }
    } catch (error) {
      if (larderErrorCode(error) === 'cancelled') {
        push('uninstall cancelled')
      } else {
        push(`uninstall failed: ${larderErrorMessage(error)}`)
      }
    }
  }

  async function answer(request, approve) {
    try {
      await respondApproval(request.id, approve)
      approvals = approvals.filter((item) => item.id !== request.id)
      push(`${approve ? 'approved' : 'rejected'} request ${request.id}`)
    } catch (error) {
      push(`approval failed: ${larderErrorMessage(error)}`)
    }
  }

  async function resumeRecovery(item) {
    try {
      const reply = await recover(item.installId, 'resume', item.softwareId)
      if (reply.state === 'resumed') {
        recoveries = recoveries.filter((entry) => entry.installId !== item.installId)
        const row = rowFor(item.softwareId)
        if (row) {
          row.status = 'ready'
          row.receiptId = reply.outcome.receiptId
          row.installedVersion = item.softwareVersion
          row.percent = 100
        }
        push(`resumed ${item.installId}`)
      } else if (reply.state === 'awaitingElevation') {
        push(`resume suspended for elevation: ${reply.installId}`)
      }
    } catch (error) {
      push(`resume failed: ${larderErrorMessage(error)}`)
    }
  }

  async function rollbackRecovery(item) {
    try {
      const reply = await recover(item.installId, 'rollback')
      if (reply.state === 'rolledBack') {
        recoveries = recoveries.filter((entry) => entry.installId !== item.installId)
        const row = rowFor(item.softwareId)
        if (row && !row.receiptId) {
          row.status = 'notInstalled'
          row.percent = 0
        }
        push(
          `rolled back ${item.installId}: ${reply.report.deleted.length} deleted, ` +
            `${reply.report.kept.length} kept`,
        )
      }
    } catch (error) {
      push(`rollback failed: ${larderErrorMessage(error)}`)
    }
  }

  async function abandonRecovery(installId) {
    try {
      await recover(installId, 'abandon')
      recoveries = recoveries.filter((item) => item.installId !== installId)
      push(`abandoned recovery ${installId}`)
    } catch (error) {
      push(`recovery failed: ${larderErrorMessage(error)}`)
    }
  }

  async function cancelAll() {
    try {
      await cancel()
      approvals = []
      pendingElevation = null
      for (const row of rows) {
        if (row.status === 'downloading' || row.status === 'awaitingElevation') {
          row.status = row.receiptId ? 'ready' : 'notInstalled'
          row.percent = row.receiptId ? 100 : 0
          row.elevation = null
        }
      }
      push('cancellation requested')
    } catch (error) {
      push(`cancel failed: ${larderErrorMessage(error)}`)
    }
  }

  async function simulateRelease() {
    try {
      await invoke('simulate_release')
      const catalog = await listCatalog()
      const byId = new Map(catalog.map((item) => [item.softwareId, item]))
      for (const row of rows) {
        const item = byId.get(row.key)
        if (item) {
          row.item = item
        }
      }
      push('simulated a new release; installed rows can now upgrade')
    } catch (error) {
      push(`simulate failed: ${larderErrorMessage(error)}`)
    }
  }

  function openElevation(row) {
    if (row.elevation) {
      pendingElevation = row.elevation
    }
  }

  function dismissElevation() {
    pendingElevation = null
  }

  async function executeElevation() {
    const elevation = pendingElevation
    if (!elevation) {
      return
    }
    try {
      const row = elevation.softwareId ? rowFor(elevation.softwareId) : null
      if (elevation.kind === 'upgrade') {
        const reply = await invoke('elevate_upgrade', { installId: elevation.installId })
        if (reply.state === 'awaitingElevation') {
          const next = {
            kind: 'upgrade',
            installId: reply.installId,
            softwareId: reply.softwareId,
            envelope: reply.envelope,
          }
          if (row) {
            row.status = 'awaitingElevation'
            row.elevation = next
          }
          pendingElevation = next
          push(`upgrade still awaiting elevation: ${reply.installId}`)
          return
        }
        if (row) {
          row.status = 'ready'
          row.receiptId = reply.outcome.receiptId
          row.installedVersion = row.item.version
          row.percent = 100
          row.elevation = null
        }
        pendingElevation = null
        push(`elevated upgrade finished for ${elevation.installId}`)
        if (reply.previous) {
          push(
            reply.previous.removed
              ? `retired previous version ${reply.previous.version}`
              : `previous version ${reply.previous.version} kept: ${reply.previous.error ?? 'unknown reason'}`,
          )
        }
        return
      }

      const outcome = await invoke('elevate_install', { installId: elevation.installId })
      if (row) {
        row.status = 'ready'
        row.receiptId = outcome.receiptId
        row.installedVersion = row.item.version
        row.percent = 100
        row.elevation = null
      }
      pendingElevation = null
      push(`elevation helper finished for ${elevation.installId}`)
      push('check C:\\Program Files\\LarderDemo\\elevated.txt')
    } catch (error) {
      push(`elevation failed: ${larderErrorMessage(error)}`)
    }
  }

  async function cleanupElevatedDemo() {
    try {
      await invoke('cleanup_elevated_demo')
      push('elevated demo artifacts cleaned')
    } catch (error) {
      push(`cleanup failed: ${larderErrorMessage(error)}`)
    }
  }
</script>

<main class="shell">
  <header class="bar">
    <h1><span class="slash">//</span> 组件与模型 <span class="en">COMPONENTS</span></h1>
    <div class="bar-actions">
      <button class="ghost" disabled={pending > 0} onclick={runBatchInstall}>
        批量安装未安装项
      </button>
      <button class="ghost" disabled={pending > 0} onclick={simulateRelease}>
        模拟发布新版本
      </button>
      <button class="ghost" onclick={cleanupElevatedDemo}>清理提权产物</button>
      <span class="counts">{rows.length} ITEMS · {pending} PENDING</span>
    </div>
  </header>

  {#if recoveries.length > 0}
    <section class="recovery">
      <div class="recovery-head">检测到未完成的安装，需先处理：</div>
      {#each recoveries as item (item.installId)}
        <div class="recovery-row">
          <span class="mono dim">
            {item.installId} · {item.softwareId} {item.softwareVersion} · {item.phase}
          </span>
          <div class="recovery-actions">
            <button class="install" onclick={() => resumeRecovery(item)}>继续安装</button>
            <button onclick={() => rollbackRecovery(item)}>回滚</button>
            <button onclick={() => abandonRecovery(item.installId)}>放弃</button>
          </div>
        </div>
      {/each}
    </section>
  {/if}

  <section class="table">
    <div class="row head">
      <span class="name"></span>
      <span>TYPE</span>
      <span>VER</span>
      <span>SIZE</span>
      <span class="status-col">PROGRESS / STATUS</span>
      <span class="act">ACT</span>
    </div>

    {#each rows as row (row.key)}
      <div class="row">
        <div class="name">
          <div class="title">{row.item.name}</div>
          <div class="sub">{row.meta.category}</div>
        </div>
        <span class="mono dim">{row.meta.type}</span>
        <span class="mono dim">{row.installedVersion ?? row.item.version}</span>
        <span class="mono dim">{row.meta.size}</span>

        <div class="status-col">
          {#if row.status === 'downloading'}
            <div class="progress">
              <div class="fill" style={`width: ${row.percent}%`}></div>
            </div>
            <div class="progress-meta">
              <span>{row.percent}%</span>
              <span>{row.item.artifacts.length} artifact(s)</span>
            </div>
          {:else if row.status === 'ready'}
            {#if row.installedVersion && row.installedVersion !== row.item.version}
              <span class="state warn">● 可升级至 {row.item.version}</span>
            {:else}
              <span class="state ok">● 已就绪 · 校验通过</span>
            {/if}
          {:else if row.status === 'awaitingElevation'}
            <span class="state warn">● 等待提权</span>
          {:else if row.status === 'error'}
            <span class="state err">● 失败</span>
          {:else}
            <span class="state idle">● 未安装</span>
          {/if}
        </div>

        <div class="act">
          {#if row.status === 'ready' && row.installedVersion && row.installedVersion !== row.item.version}
            <button class="install" onclick={() => runUpgrade(row)}>升级</button>
          {:else if row.status === 'ready'}
            <button onclick={() => runUninstall(row)}>卸载</button>
          {:else if row.status === 'downloading'}
            <button onclick={cancelAll}>取消</button>
          {:else if row.status === 'awaitingElevation'}
            <button class="install" onclick={() => openElevation(row)}>提权</button>
          {:else}
            <button class="install" onclick={() => runInstall(row)}>安装</button>
          {/if}
        </div>
      </div>
    {/each}
  </section>

  <button class="add" disabled>+ add component / 添加自定义组件或模型文件</button>

  {#if log.length > 0}
    <section class="log">
      <pre>{log.join('\n')}</pre>
    </section>
  {/if}

  {#if pendingElevation && !currentApproval}
    <div class="modal-backdrop">
      <div class="modal" role="dialog" aria-modal="true" aria-labelledby="elevation-title">
        <div class="modal-head">
          <div>
            <div class="modal-kicker">ELEVATION REQUIRED</div>
            <h2 id="elevation-title">{pendingElevation.softwareId ?? 'uninstall'}</h2>
          </div>
          <span class="mono dim">{pendingElevation.envelope.actions.length} action(s)</span>
        </div>
        <div class="modal-meta mono dim">
          {pendingElevation.kind} · {pendingElevation.installId}
        </div>
        <ul class="risks">
          {#each pendingElevation.envelope.actions as action}
            <li>
              <span class="mono risk-kind">{action.action}</span>
              <span class="mono action-target">{actionTarget(action)}</span>
            </li>
          {/each}
        </ul>
        <p class="elevation-note">
          Demo：宿主把完整信封写入临时文件，用同一个 exe 的 --elevate 模式经 UAC 以管理员执行，
          成功后再通过 Rust API 调用 resume_elevation。插件默认不把 resume 命令开放给 WebView。
          成功后会在 C:\Program Files\LarderDemo 写入 elevated.txt；右上角的“清理提权产物”会再次
          通过 UAC 删除它。
        </p>
        <div class="modal-actions">
          <button onclick={cancelAll}>取消安装</button>
          <button onclick={dismissElevation}>稍后</button>
          <button class="install" onclick={executeElevation}>执行提权（UAC）</button>
        </div>
      </div>
    </div>
  {/if}

  {#if currentApproval}
    <div class="modal-backdrop">
      <div class="modal" role="dialog" aria-modal="true" aria-labelledby="approval-title">
        <div class="modal-head">
          <div>
            <div class="modal-kicker">
              APPROVAL REQUIRED · {APPROVAL_SUMMARY[currentApproval.summaryCode] ??
                currentApproval.summaryCode}
            </div>
            <h2 id="approval-title">{currentApproval.summary}</h2>
          </div>
          <span class="mono dim">{approvals.length} pending</span>
        </div>
        <div class="modal-meta mono dim">
          request #{currentApproval.id}
          {#if currentApproval.installId} · {currentApproval.installId}{/if}
          · {currentApproval.softwareId}
        </div>
        <ul class="risks">
          {#each currentApproval.risks as risk}
            <li>
              <span class="mono risk-kind">{risk.kind}</span>
              <span>{risk.detail}</span>
            </li>
          {:else}
            <li class="dim">No risk details were provided.</li>
          {/each}
        </ul>
        <div class="modal-actions">
          <button onclick={() => answer(currentApproval, false)}>拒绝</button>
          <button class="install" onclick={() => answer(currentApproval, true)}>批准</button>
        </div>
      </div>
    </div>
  {/if}
</main>

<style>
  .shell {
    max-width: 1180px;
    margin: 0 auto;
    padding: 2.5rem 3rem 4rem;
  }

  .bar {
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding-bottom: 1rem;
    border-bottom: 1px solid #1c1c1c;
  }

  .bar-actions {
    display: flex;
    align-items: center;
    gap: 1rem;
  }

  .ghost {
    color: #a3a3a3;
    border-color: #2a2a2a;
    font-size: 0.72rem;
    padding: 0.35rem 0.7rem;
    letter-spacing: 0.04em;
  }

  h1 {
    font-family: 'JetBrains Mono', 'Cascadia Code', ui-monospace, monospace;
    font-size: 1.05rem;
    font-weight: 500;
    letter-spacing: 0.04em;
    margin: 0;
  }

  .slash {
    color: #4ade80;
    margin-right: 0.5rem;
  }

  .en {
    color: #737373;
    margin-left: 0.4rem;
    font-size: 0.9rem;
  }

  .counts {
    font-family: 'JetBrains Mono', 'Cascadia Code', ui-monospace, monospace;
    font-size: 0.72rem;
    color: #525252;
    letter-spacing: 0.08em;
  }

  .table {
    border-bottom: 1px solid #1c1c1c;
  }

  .row {
    display: grid;
    grid-template-columns: 2.1fr 0.7fr 0.7fr 0.7fr 2fr 0.7fr;
    gap: 1.5rem;
    align-items: center;
    padding: 1.05rem 0;
    border-bottom: 1px solid #141414;
  }

  .row.head {
    padding: 0.85rem 0;
    font-family: 'JetBrains Mono', 'Cascadia Code', ui-monospace, monospace;
    font-size: 0.68rem;
    letter-spacing: 0.12em;
    color: #525252;
  }

  .name .title {
    font-size: 1.02rem;
    color: #f5f5f5;
  }

  .name .sub {
    font-size: 0.78rem;
    color: #6b7280;
    margin-top: 0.15rem;
  }

  .mono {
    font-family: 'JetBrains Mono', 'Cascadia Code', ui-monospace, monospace;
  }

  .dim {
    color: #737373;
    font-size: 0.78rem;
  }

  .status-col {
    display: flex;
    flex-direction: column;
    gap: 0.3rem;
  }

  .progress {
    height: 5px;
    background: #1f1f1f;
    border-radius: 1px;
    overflow: hidden;
  }

  .fill {
    height: 100%;
    background: #4ade80;
    transition: width 0.15s linear;
  }

  .progress-meta {
    display: flex;
    justify-content: space-between;
    font-family: 'JetBrains Mono', 'Cascadia Code', ui-monospace, monospace;
    font-size: 0.72rem;
    color: #737373;
  }

  .state {
    font-size: 0.8rem;
  }

  .state.ok {
    color: #4ade80;
  }

  .state.idle {
    color: #6b7280;
  }

  .state.warn {
    color: #fbbf24;
  }

  .state.err {
    color: #f87171;
  }

  .act {
    display: flex;
    justify-content: flex-end;
  }

  .add {
    display: block;
    margin: 3rem auto 0;
    color: #6b7280;
    border: none;
    background: none;
    font-size: 0.82rem;
  }

  .recovery {
    margin: 1.2rem 0;
    border: 1px solid #3f2f0a;
    background: #14100a;
    border-radius: 3px;
    padding: 0.9rem 1.1rem;
  }

  .recovery-head {
    color: #fbbf24;
    font-size: 0.82rem;
    margin-bottom: 0.5rem;
  }

  .recovery-row {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 1rem;
  }

  .recovery-actions {
    display: flex;
    gap: 0.5rem;
  }

  .modal-backdrop {
    position: fixed;
    inset: 0;
    z-index: 50;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 2rem;
    background: rgba(0, 0, 0, 0.72);
  }

  .modal {
    width: min(560px, 100%);
    max-height: 80vh;
    overflow: auto;
    border: 1px solid #3f2f0a;
    background: #14100a;
    border-radius: 4px;
    padding: 1.4rem 1.6rem;
    box-shadow: 0 24px 70px rgba(0, 0, 0, 0.55);
  }

  .modal-head {
    display: flex;
    justify-content: space-between;
    align-items: baseline;
    gap: 1rem;
  }

  .modal-kicker {
    color: #fbbf24;
    font-family: 'JetBrains Mono', 'Cascadia Code', ui-monospace, monospace;
    font-size: 0.66rem;
    letter-spacing: 0.14em;
    margin-bottom: 0.35rem;
  }

  .modal h2 {
    margin: 0;
    font-size: 1rem;
    font-weight: 500;
    color: #f5f5f5;
  }

  .modal-meta {
    margin-top: 0.45rem;
    font-size: 0.72rem;
  }

  .risks {
    list-style: none;
    margin: 1.1rem 0 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 0.5rem;
  }

  .risks li {
    display: grid;
    grid-template-columns: 8rem 1fr;
    gap: 0.75rem;
    padding: 0.55rem 0.7rem;
    background: #0f0d08;
    border-left: 2px solid #3f2f0a;
    color: #a3a3a3;
    font-size: 0.82rem;
  }

  .risks li.dim {
    display: block;
  }

  .risk-kind {
    color: #fbbf24;
    font-size: 0.72rem;
  }

  .action-target {
    word-break: break-all;
  }

  .elevation-note {
    margin: 1rem 0 0;
    color: #a3a3a3;
    font-size: 0.78rem;
    line-height: 1.5;
  }

  .modal-actions {
    display: flex;
    justify-content: flex-end;
    gap: 0.6rem;
    margin-top: 1.2rem;
  }

  .log {
    margin-top: 2.5rem;
    border-top: 1px solid #141414;
    padding-top: 1rem;
  }
</style>
