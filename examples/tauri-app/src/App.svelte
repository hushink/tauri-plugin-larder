<script>
  import { onMount } from 'svelte'
  import {
    cancel,
    install,
    listCatalog,
    listInstalled,
    onApprovalRequest,
    onElevationRequired,
    onEvent,
    respondApproval,
    recover,
    recoveryStatus,
    uninstall,
  } from 'tauri-plugin-larder'

  /** Display metadata owned by the host UI; the plugin never sends this. */
  const META = {
    'runtime-vc': { category: '运行库 · 系统级', type: 'RUNTIME', size: '24 MB' },
    opencv: { category: '运行库 · 系统级', type: 'LIB', size: '8 MB' },
    'vision-engine': { category: '运行库 · 系统级', type: 'LIB', size: '2 MB' },
    'ppocr-model': { category: '模型文件 · 可替换', type: 'MODEL', size: '42 MB' },
    'yolo-model': { category: '模型文件 · 可替换', type: 'MODEL', size: '88 MB' },
    'qwen-model': { category: '模型文件 · 可替换', type: 'MODEL', size: '2.1 GB' },
    'voice-optional': { category: '可选 · 未启用', type: 'OPTIONAL', size: '12 MB' },
  }

  let rows = $state([])
  let approvals = $state([])
  let recoveries = $state([])
  let log = $state([])

  let pending = $derived(rows.filter((row) => row.status === 'downloading').length)

  function push(line) {
    log = [`[${new Date().toLocaleTimeString()}] ${line}`, ...log].slice(0, 100)
  }

  function rowFor(softwareId) {
    return rows.find((row) => row.key === softwareId)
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
          push(`warning: ${event.message}`)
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
        push(
          `elevation required for ${payload.kind} ${payload.installId} ` +
            `(${payload.envelope.actions.length} action(s))`,
        )
        push('run the envelope in an elevated process, then call resumeElevation')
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
        push(`install suspended for elevation: ${reply.installId}`)
      }
    } catch (error) {
      if (String(error).toLowerCase().includes('cancelled')) {
        row.status = row.receiptId ? 'ready' : 'notInstalled'
        row.percent = row.receiptId ? 100 : 0
        push('install cancelled')
      } else {
        row.status = 'error'
        push(`install failed: ${error}`)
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
      if (String(error).toLowerCase().includes('cancelled')) {
        push('uninstall cancelled')
      } else {
        push(`uninstall failed: ${error}`)
      }
    }
  }

  async function answer(request, approve) {
    try {
      await respondApproval(request.id, approve)
      approvals = approvals.filter((item) => item.id !== request.id)
      push(`${approve ? 'approved' : 'rejected'} request ${request.id}`)
    } catch (error) {
      push(`approval failed: ${error}`)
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
      push(`resume failed: ${error}`)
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
      push(`rollback failed: ${error}`)
    }
  }

  async function abandonRecovery(installId) {
    try {
      await recover(installId, 'abandon')
      recoveries = recoveries.filter((item) => item.installId !== installId)
      push(`abandoned recovery ${installId}`)
    } catch (error) {
      push(`recovery failed: ${error}`)
    }
  }

  async function cancelAll() {
    try {
      await cancel()
      approvals = []
      for (const row of rows) {
        if (row.status === 'downloading') {
          row.status = row.receiptId ? 'ready' : 'notInstalled'
          row.percent = row.receiptId ? 100 : 0
        }
      }
      push('cancellation requested')
    } catch (error) {
      push(`cancel failed: ${error}`)
    }
  }
</script>

<main class="shell">
  <header class="bar">
    <h1><span class="slash">//</span> 组件与模型 <span class="en">COMPONENTS</span></h1>
    <span class="counts">{rows.length} ITEMS · {pending} PENDING</span>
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
            <span class="state ok">● 已就绪 · 校验通过</span>
          {:else if row.status === 'awaitingElevation'}
            <span class="state warn">● 等待提权</span>
          {:else if row.status === 'error'}
            <span class="state err">● 失败</span>
          {:else}
            <span class="state idle">● 未安装</span>
          {/if}
        </div>

        <div class="act">
          {#if row.status === 'ready'}
            <button onclick={() => runUninstall(row)}>卸载</button>
          {:else if row.status === 'downloading'}
            <button onclick={cancelAll}>取消</button>
          {:else if row.status === 'awaitingElevation'}
            <button disabled>等待提权</button>
          {:else}
            <button class="install" onclick={() => runInstall(row)}>安装</button>
          {/if}
        </div>
      </div>
    {/each}
  </section>

  <button class="add" disabled>+ add component / 添加自定义组件或模型文件</button>

  {#if approvals.length > 0}
    <section class="approvals">
      {#each approvals as request (request.id)}
        <div class="approval">
          <div class="approval-head">
            <strong>{request.summary}</strong>
            <span class="mono dim">#{request.id}</span>
          </div>
          <ul>
            {#each request.risks as risk}
              <li><span class="mono">{risk.kind}</span> — {risk.detail}</li>
            {/each}
          </ul>
          <div class="approval-actions">
            <button class="install" onclick={() => answer(request, true)}>批准</button>
            <button onclick={() => answer(request, false)}>拒绝</button>
          </div>
        </div>
      {/each}
    </section>
  {/if}

  {#if log.length > 0}
    <section class="log">
      <pre>{log.join('\n')}</pre>
    </section>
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
    align-items: baseline;
    padding-bottom: 1rem;
    border-bottom: 1px solid #1c1c1c;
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

  .approvals {
    margin-top: 2rem;
    display: flex;
    flex-direction: column;
    gap: 1rem;
  }

  .approval {
    border: 1px solid #3f2f0a;
    background: #14100a;
    border-radius: 3px;
    padding: 1rem 1.25rem;
  }

  .approval-head {
    display: flex;
    justify-content: space-between;
    margin-bottom: 0.5rem;
  }

  .approval ul {
    margin: 0 0 0.75rem 1.1rem;
    padding: 0;
    color: #a3a3a3;
    font-size: 0.82rem;
  }

  .approval-actions {
    display: flex;
    gap: 0.6rem;
  }

  .log {
    margin-top: 2.5rem;
    border-top: 1px solid #141414;
    padding-top: 1rem;
  }
</style>
