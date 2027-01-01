<script lang="ts">
  import { showAlertDialog, showConfirmDialog } from '../../shared/lib/alertDialog'
  import { onMount, untrack } from 'svelte'
  import {
    api,
    type ConnectionUsageResponse,
    type FreebuffSessionStatusResponse,
    type ProviderConnection,
    type ProxyPool,
    type Settings,
  } from '../../api/client'
  import { emailPrivacy, formatEmailLabel } from '../../shared/lib/privacy'
  import { isConnectionError } from './types'
  import { isBannedConnection } from '../../shared/lib/ban'
  import {
    canProbeRow,
    probeOutcomeFrom,
    probeOutcomeFromError,
    testingStatus,
    type ProbeStatus,
  } from './connectionProbe'
  import EditConnectionModal, { type ConnectionUpdate } from './EditConnectionModal.svelte'
  import ApplyProxyModal from './ApplyProxyModal.svelte'
  import ConnectionsHeader from './ConnectionsHeader.svelte'
  import ConnectionRow from './ConnectionRow.svelte'
  import ConnectionAddActions from './ConnectionAddActions.svelte'
  import { cooldownInfo } from './connectionCooldown'

  interface Props {
    providerId: string
    providerConnections: ProviderConnection[]
    proxyPools: ProxyPool[]
    activeProxyPools: ProxyPool[]
    settings: Settings | null
    isOAuth: boolean
    isCompatibleNode: boolean
    isLeaseProvider: boolean
    hasDualAuthModes: boolean
    oauthButtonLabel: string
    apiKeyButtonLabel: string
    isFreebuff: boolean
    isAuthorizingFreebuff: boolean
    freebuffSessions: Record<string, FreebuffSessionStatusResponse>
    onRefresh: () => void
    onAddOAuth: () => void
    onAddKey: () => void
    onFreebuffAuthorize: () => void
    onCustomHeaders: () => void
    onExportKeys: () => void
    onShare: () => void
    /** Renew the selected OAuth row in place, through the sign-in flow. */
    onReconnectOAuth: (conn: ProviderConnection) => void
    onSelectFreebuffAccount: (connId: string) => void
    onStrategiesChange: (strategies: Settings['providerStrategies']) => void
  }

  let {
    providerId,
    providerConnections,
    proxyPools,
    activeProxyPools,
    settings,
    isOAuth,
    isCompatibleNode,
    isLeaseProvider,
    hasDualAuthModes,
    oauthButtonLabel,
    apiKeyButtonLabel,
    isFreebuff,
    isAuthorizingFreebuff,
    freebuffSessions,
    onRefresh,
    onAddOAuth,
    onAddKey,
    onFreebuffAuthorize,
    onCustomHeaders,
    onExportKeys,
    onShare,
    onReconnectOAuth,
    onSelectFreebuffAccount,
    onStrategiesChange,
  }: Props = $props()

  let isDeepSeekWeb = $derived(providerId === 'deepseek-web')
  // Only the authorization-code sign-in flow can renew a row in place: the
  // exchange verifies the signed-in account against the stored one and rewrites
  // the same row. An API-key row, a device-code flow or a manual import has no
  // account identity to check, so Reconnect stays unavailable there.
  let supportsReconnect = $derived(
    (providerId === 'gemini-cli' || providerId === 'iflow') && !isCompatibleNode
  )

  let renewingConnId = $state<string | null>(null)
  let isLeaseConnecting = $state(false)
  let leaseError = $state('')

  // Connection tab partition: every connection appears in exactly one tab.
  let connTab = $state<'active' | 'error' | 'banned'>('active')
  let bannedConnections = $derived(providerConnections.filter(isBannedConnection))
  let errorConnections = $derived(
    providerConnections.filter((c) => !isBannedConnection(c) && isConnectionError(c))
  )
  let activeConnections = $derived(
    providerConnections.filter((c) => !isBannedConnection(c) && !isConnectionError(c))
  )
  let tabConnections = $derived(
    connTab === 'banned'
      ? bannedConnections
      : connTab === 'error'
        ? errorConnections
        : activeConnections
  )
  let tabCounts = $derived({
    active: activeConnections.length,
    error: errorConnections.length,
    banned: bannedConnections.length,
  })
  function tabMatches(c: ProviderConnection): boolean {
    if (connTab === 'banned') return isBannedConnection(c)
    if (connTab === 'error') return !isBannedConnection(c) && isConnectionError(c)
    return !isBannedConnection(c) && !isConnectionError(c)
  }

  // Quota & Cooldown tracking state
  let connectionQuotas = $state<Record<string, ConnectionUsageResponse>>({})
  let currentTime = $state(Date.now())

  let isRoundRobin = $state(false)
  let stickyLimit = $state('1')

  // Selection state
  let selectedConnIds = $state<string[]>([])
  let isAllSelected = $derived(
    providerConnections.length > 0 && selectedConnIds.length === providerConnections.length
  )

  // One-by-One Health Check state
  // ONE_BY_ONE_DELAY_MS mirrors upstream: a pause between connections so a
  // provider is not hit with back-to-back probes.
  const ONE_BY_ONE_DELAY_MS = 1000
  let isTestingOneByOne = $state(false)
  let isStoppingOneByOne = $state(false)
  let isStopTesting = $state(false)
  let oneByOneCurrentId = $state<string | null>(null)
  let oneByOneSummary = $state<{
    total: number
    completed: number
    passed: number
    failed: number
    stopped: boolean
  } | null>(null)
  // Written by both the sweep and the per-row refresh (PR #196); the shared
  // ProbeStatus keeps those two writers from drifting apart.
  let oneByOneStatuses = $state<Record<string, ProbeStatus>>({})

  // Row UI state
  let activeProxyDropdownId = $state<string | null>(null)
  let dropdownPos = $state<{ top: number; right: number }>({ top: 0, right: 0 })
  let updatingProxyConnId = $state<string | null>(null)

  let showApplyProxyModal = $state(false)
  // Non-null while a reorder request is in flight; the chevrons disable on it
  // so a second click cannot fire a swap computed from a stale list.
  let reorderingConnId = $state<string | null>(null)

  // The connection whose Edit Connection modal is open; null when closed. The
  // modal owns its own fields and payload (issue #158).
  let editingConnection = $state<ProviderConnection | null>(null)

  onMount(() => {
    const timer = setInterval(() => {
      currentTime = Date.now()
    }, 1000)
    return () => clearInterval(timer)
  })

  // Quotas belong to the connection list, so the card reads them when the list
  // changes instead of making the page load carry them.
  $effect(() => {
    const conns = providerConnections
    untrack(() => {
      const live = new Set(conns.map((c) => c.id))
      for (const id of Object.keys(connectionQuotas)) {
        if (!live.has(id)) delete connectionQuotas[id]
      }
      for (const c of conns) {
        api
          .getConnectionUsage(c.id)
          .then((usage) => {
            if (usage && !usage.error) {
              connectionQuotas[c.id] = usage
            }
          })
          .catch(() => {})
      }
    })
  })

  // Round-robin is a provider setting: mirror it when the settings object
  // arrives, then save through the parent so its copy stays current.
  $effect(() => {
    const strategy = settings?.providerStrategies?.[providerId]
    isRoundRobin = strategy?.fallbackStrategy === 'round-robin'
    stickyLimit = String(strategy?.stickyRoundRobinLimit ?? 1)
  })

  function getCooldownInfo(conn: ProviderConnection) {
    return cooldownInfo(conn, connectionQuotas[conn.id], currentTime)
  }

  // Strategy saves
  async function saveProviderStrategy(fallback: 'round-robin' | null, sticky: string) {
    try {
      const current = settings?.providerStrategies || {}
      const updated = { ...current }
      if (fallback === 'round-robin') {
        // Upstream saves `Number(sticky) || 3`; the entry is merged (not
        // replaced) so the proxy/rotate keys saved by the free-provider card
        // survive a round-robin toggle.
        updated[providerId] = {
          ...updated[providerId],
          fallbackStrategy: 'round-robin',
          stickyRoundRobinLimit: Number(sticky) || 3,
        }
      } else {
        delete updated[providerId]
      }
      onStrategiesChange(updated)
      await api.updateSettings({ providerStrategies: updated })
    } catch (err) {
      console.error('Error saving provider strategy:', err)
    }
  }

  async function toggleRoundRobin() {
    isRoundRobin = !isRoundRobin
    if (isRoundRobin && !stickyLimit) {
      stickyLimit = '1'
    }
    await saveProviderStrategy(isRoundRobin ? 'round-robin' : null, stickyLimit)
  }

  async function handleStickyLimitChange() {
    if (isRoundRobin) {
      await saveProviderStrategy('round-robin', stickyLimit)
    }
  }

  // Selection handlers
  function toggleSelectAll() {
    if (isAllSelected) {
      selectedConnIds = []
    } else {
      selectedConnIds = providerConnections.map((c) => c.id)
    }
  }

  function toggleSelect(id: string) {
    if (selectedConnIds.includes(id)) {
      selectedConnIds = selectedConnIds.filter((x) => x !== id)
    } else {
      selectedConnIds = [...selectedConnIds, id]
    }
  }

  async function handleDeleteSelected() {
    if (selectedConnIds.length === 0) return
    if (
      !(await showConfirmDialog(
        `Delete ${selectedConnIds.length} selected connection(s)? This cannot be undone.`,
        { title: 'Delete connections', confirmLabel: 'Delete', destructive: true }
      ))
    )
      return
    let failed = 0
    for (const id of selectedConnIds) {
      try {
        await api.deleteConnection(id)
      } catch (e) {
        console.error('Error deleting connection:', e)
        failed++
      }
    }
    selectedConnIds = []
    onRefresh()
    if (failed > 0) {
      await showAlertDialog(`Deleted with ${failed} failed request(s).`)
    }
  }

  // One-by-One Health Test (upstream handleRunOneByOneTest): sequential probes
  // with a pause between them, a live summary, and a cooperative stop.
  async function runOneByOneTest() {
    if (isTestingOneByOne || providerConnections.length === 0) return

    const queued: Record<
      string,
      { state: 'queued' | 'testing' | 'success' | 'failed'; error?: string | null }
    > = {}
    for (const c of providerConnections) {
      queued[c.id] = { state: 'queued', error: null }
    }

    isStopTesting = false
    isStoppingOneByOne = false
    oneByOneCurrentId = null
    oneByOneStatuses = queued
    oneByOneSummary = {
      total: providerConnections.length,
      completed: 0,
      passed: 0,
      failed: 0,
      stopped: false,
    }
    isTestingOneByOne = true

    let passed = 0
    let failed = 0

    try {
      for (let index = 0; index < providerConnections.length; index += 1) {
        if (isStopTesting) {
          oneByOneSummary = {
            total: providerConnections.length,
            completed: index,
            passed,
            failed,
            stopped: true,
          }
          break
        }

        const conn = providerConnections[index]
        oneByOneCurrentId = conn.id
        oneByOneStatuses = { ...oneByOneStatuses, [conn.id]: testingStatus() }

        try {
          const res = await api.testConnection(conn.id)
          if (res?.valid) {
            passed += 1
          } else {
            failed += 1
          }
          oneByOneStatuses = { ...oneByOneStatuses, [conn.id]: probeOutcomeFrom(res) }
        } catch (err) {
          failed += 1
          oneByOneStatuses = { ...oneByOneStatuses, [conn.id]: probeOutcomeFromError(err) }
        }

        oneByOneSummary = {
          total: providerConnections.length,
          completed: index + 1,
          passed,
          failed,
          stopped: false,
        }

        if (index < providerConnections.length - 1) {
          await new Promise((r) => setTimeout(r, ONE_BY_ONE_DELAY_MS))
        }
      }
    } finally {
      oneByOneCurrentId = null
      isTestingOneByOne = false
      isStoppingOneByOne = false
      isStopTesting = false
      onRefresh()
    }
  }

  function stopOneByOneTest() {
    if (!isTestingOneByOne) return
    isStopTesting = true
    isStoppingOneByOne = true
  }

  // Per-row refresh: probe one account straight from its row instead of
  // opening the edit modal. Reuses the one-by-one badge state so the row
  // shows the live testing/success/failed indicator for free.
  async function refreshOneConnection(conn: ProviderConnection) {
    if (!canProbeRow(isTestingOneByOne, oneByOneStatuses[conn.id])) return
    oneByOneStatuses = { ...oneByOneStatuses, [conn.id]: testingStatus() }
    try {
      const res = await api.testConnection(conn.id)
      oneByOneStatuses = { ...oneByOneStatuses, [conn.id]: probeOutcomeFrom(res) }
    } catch (err) {
      oneByOneStatuses = { ...oneByOneStatuses, [conn.id]: probeOutcomeFromError(err) }
    } finally {
      onRefresh()
    }
  }

  /**
   * Renew one DeepSeek Web connection's credential.
   *
   * A browser opens and waits for the sign-in, so the operator has to be
   * there for it. The credential that comes back is written to the row, so
   * there is nothing to paste.
   */
  async function renewDeepSeekCredential(conn: ProviderConnection) {
    if (renewingConnId) return
    renewingConnId = conn.id
    try {
      await api.renewDeepSeekCredential(conn.id)
      await showAlertDialog('The credential was renewed.')
      onRefresh()
    } catch (err) {
      await showAlertDialog(
        `The renewal failed: ${err instanceof Error ? err.message : String(err)}`
      )
    } finally {
      renewingConnId = null
    }
  }

  // Priority reordering.
  // Single server-side transactional call instead of two independent PUTs:
  // a partial failure between those two writes left two rows sharing a
  // priority, and a stable sort over tied priorities made every later click a
  // literal no-op — the pair became permanently un-reorderable through the UI.
  // The in-flight flag also stops a second click from firing a swap computed
  // from the same stale list (last-write-wins, so the list appeared frozen).
  // Reorder by connection id: the row index is tab-filtered,
  // providerConnections is not — indexing one with the other
  // swapped the wrong pair whenever a tab hid rows.
  async function swapPriority(connId: string, delta: -1 | 1) {
    const idx = providerConnections.findIndex((c) => c.id === connId)
    const conn = providerConnections[idx]
    if (!conn || reorderingConnId) return
    const target = providerConnections[idx + delta]
    if (!target) return

    reorderingConnId = conn.id
    try {
      await api.reorderConnection(conn.id, delta < 0 ? 'up' : 'down')
      onRefresh()
    } catch (err) {
      await showAlertDialog(`Reorder failed: ${err instanceof Error ? err.message : String(err)}`)
    } finally {
      reorderingConnId = null
    }
  }

  // Single connection toggling & deleting
  async function toggleConnectionActive(conn: ProviderConnection) {
    try {
      await api.updateConnection(conn.id, { isActive: conn.isActive === 1 ? 0 : 1 })
      onRefresh()
    } catch (err) {
      await showAlertDialog(`Toggle failed: ${err instanceof Error ? err.message : String(err)}`)
    }
  }

  async function handleDeleteConnection(conn: ProviderConnection) {
    if (
      !(await showConfirmDialog(
        `Delete connection "${formatEmailLabel(conn.name || conn.id, $emailPrivacy)}"? This cannot be undone.`,
        { title: 'Delete connection', confirmLabel: 'Delete', destructive: true }
      ))
    )
      return
    try {
      await api.deleteConnection(conn.id)
      onRefresh()
    } catch (err) {
      await showAlertDialog(`Delete failed: ${err instanceof Error ? err.message : String(err)}`)
    }
  }

  // Proxy assignment
  // The payload carries the binding in both places: upstream stores it under
  // providerSpecificData.proxyPoolId, while this backend's proxy resolver reads
  // the top-level field.
  function proxyAssignmentPayload(poolId: string | null) {
    return {
      proxyPoolId: poolId,
      providerSpecificData: { proxyPoolId: poolId },
    }
  }

  async function assignProxyPool(conn: ProviderConnection, poolId: string | null) {
    activeProxyDropdownId = null
    updatingProxyConnId = conn.id
    try {
      await api.updateConnection(conn.id, proxyAssignmentPayload(poolId))
      onRefresh()
    } catch (err) {
      await showAlertDialog(
        `Failed to update proxy: ${err instanceof Error ? err.message : String(err)}`
      )
    } finally {
      updatingProxyConnId = null
    }
  }

  // Edit connection modal. Every field, the probe and the payload live in
  // EditConnectionModal; this only decides when it opens and who refreshes.
  function openEditConnection(conn: ProviderConnection) {
    editingConnection = conn
  }

  async function saveEditingConnection(payload: ConnectionUpdate) {
    if (!editingConnection) return
    await api.updateConnection(editingConnection.id, payload)
    editingConnection = null
    onRefresh()
  }

  // MiniMax Code lease: probe the desktop broker, then create a connection
  // that borrows its sign-in. The broker's own code is shown verbatim, so an
  // operator is told to sign in to the desktop app rather than "something
  // went wrong".
  async function handleLeaseConnect() {
    isLeaseConnecting = true
    leaseError = ''
    try {
      const status = await api.minimaxLeaseStatus(providerId)
      if (!status.found) {
        leaseError = status.message || 'Could not reach the MiniMax Code desktop app'
        return
      }
      const res = await api.minimaxLeaseConnect(providerId)
      if (!res.success) {
        leaseError = 'Could not create the lease connection'
        return
      }
      onRefresh()
    } catch (err) {
      leaseError =
        err instanceof Error ? err.message : 'Could not reach the MiniMax Code desktop app'
    } finally {
      isLeaseConnecting = false
    }
  }
  // Add Connection Button flow
</script>

<!-- 3. Connections Card -->
<div
  class="bg-surface border border-border-subtle rounded-[10px] shadow-[var(--shadow-soft)] p-3.5"
>
  <ConnectionsHeader
    selectedCount={selectedConnIds.length}
    hasConnections={providerConnections.length > 0}
    hasProxyPools={proxyPools.length > 0}
    {isTestingOneByOne}
    {isStoppingOneByOne}
    {oneByOneSummary}
    {oneByOneCurrentId}
    runningLabel={formatEmailLabel(
      providerConnections.find((conn) => conn.id === oneByOneCurrentId)?.name ||
        oneByOneCurrentId ||
        '',
      $emailPrivacy
    )}
    {isRoundRobin}
    bind:stickyLimit
    {isAllSelected}
    bind:connTab
    {tabCounts}
    onDeleteSelected={handleDeleteSelected}
    onApplyProxy={() => (showApplyProxyModal = true)}
    onRunOneByOne={runOneByOneTest}
    onStopOneByOne={stopOneByOneTest}
    onToggleRoundRobin={toggleRoundRobin}
    onStickyLimitChange={handleStickyLimitChange}
    {onCustomHeaders}
    onToggleSelectAll={toggleSelectAll}
  />

  <!-- Connections List -->
  {#if tabConnections.length === 0}
    <div class="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
      <div class="flex items-center gap-3">
        <div
          class="inline-flex items-center justify-center w-9 h-9 rounded-full bg-primary/10 text-primary shrink-0"
        >
          <span class="material-symbols-outlined text-[18px]">{isOAuth ? 'lock' : 'key'}</span>
        </div>
        <div class="min-w-0">
          <p class="text-sm text-text-muted">No connections yet</p>
          {#if hasDualAuthModes}
            <p class="text-xs text-text-muted">Choose {oauthButtonLabel} or {apiKeyButtonLabel}.</p>
          {/if}
        </div>
      </div>
      <div class="flex gap-2">
        {#if providerId === 'freebuff'}
          <button
            type="button"
            onclick={onFreebuffAuthorize}
            disabled={isAuthorizingFreebuff}
            class="inline-flex items-center justify-center gap-2 font-semibold transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] bg-brand-500 hover:bg-brand-600 text-white shadow-sm h-8 px-3.5 text-xs rounded-[8px]"
          >
            <span class="material-symbols-outlined text-[18px]">vpn_key</span>
            {isAuthorizingFreebuff ? 'Polling Authorization...' : 'Authorize Freebuff CLI'}
          </button>
        {:else if providerId === 'antigravity-cli' || providerId === 'antigravity'}
          <button
            type="button"
            onclick={onAddOAuth}
            class="inline-flex items-center justify-center gap-2 font-semibold transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] bg-brand-500 hover:bg-brand-600 text-white shadow-sm h-8 px-3.5 text-xs rounded-[8px]"
          >
            <span class="material-symbols-outlined text-[18px]">login</span>
            Connect Google Account
          </button>
        {:else if providerId === 'kiro'}
          <button
            type="button"
            onclick={onAddOAuth}
            class="inline-flex items-center justify-center gap-2 font-semibold transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] bg-brand-500 hover:bg-brand-600 text-white shadow-sm h-8 px-3.5 text-xs rounded-[8px]"
          >
            <span class="material-symbols-outlined text-[18px]">login</span>
            Connect Kiro
          </button>
        {:else if hasDualAuthModes}
          <button
            type="button"
            onclick={onAddOAuth}
            class="inline-flex items-center justify-center gap-2 font-semibold transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] bg-surface-2 hover:bg-surface-3 text-text-main border border-border h-8 px-3.5 text-xs rounded-[8px]"
          >
            <span class="material-symbols-outlined text-[18px]">lock</span>
            {oauthButtonLabel}
          </button>
          <button
            type="button"
            onclick={onAddKey}
            class="inline-flex items-center justify-center gap-2 font-semibold transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] bg-brand-500 hover:bg-brand-600 text-white shadow-sm h-8 px-3.5 text-xs rounded-[8px]"
          >
            <span class="material-symbols-outlined text-[18px]">key</span>
            {apiKeyButtonLabel}
          </button>
        {:else}
          <button
            type="button"
            onclick={isOAuth ? onAddOAuth : onAddKey}
            class="inline-flex items-center justify-center gap-2 font-semibold transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] bg-brand-500 hover:bg-brand-600 text-white shadow-sm h-8 px-3.5 text-xs rounded-[8px]"
          >
            <span class="material-symbols-outlined text-[18px]">{isOAuth ? 'add' : 'key'}</span>
            {isOAuth ? 'Add Connection' : `Add ${apiKeyButtonLabel}`}
          </button>
        {/if}
      </div>
    </div>
  {:else}
    <!-- relative z-50: the open row proxy dropdown paints a fixed inset-0
           click-away backdrop over the whole viewport, which otherwise swallows
           the first click on any priority chevron. -->
    <div
      class="relative z-50 flex min-w-0 flex-col divide-y divide-black/[0.03] dark:divide-white/[0.03] max-h-[500px] overflow-y-auto pr-1"
    >
      {#each tabConnections as conn (conn.id)}
        {#if tabMatches(conn)}
          <ConnectionRow
            {conn}
            idx={providerConnections.findIndex((c) => c.id === conn.id)}
            totalConnections={providerConnections.length}
            {providerId}
            {isFreebuff}
            {freebuffSessions}
            {proxyPools}
            isSelected={selectedConnIds.includes(conn.id)}
            status={oneByOneStatuses[conn.id]}
            cooldown={getCooldownInfo(conn)}
            {isTestingOneByOne}
            {isDeepSeekWeb}
            {supportsReconnect}
            {renewingConnId}
            {reorderingConnId}
            {updatingProxyConnId}
            bind:activeProxyDropdownId
            bind:dropdownPos
            onToggleSelect={toggleSelect}
            onSwapPriority={swapPriority}
            onAssignProxyPool={assignProxyPool}
            {onSelectFreebuffAccount}
            onRefreshOne={refreshOneConnection}
            onRenewDeepSeek={renewDeepSeekCredential}
            {onReconnectOAuth}
            onEdit={openEditConnection}
            onDelete={handleDeleteConnection}
            onToggleActive={toggleConnectionActive}
          />
        {/if}
      {/each}
    </div>
  {/if}

  <ConnectionAddActions
    {providerId}
    {isOAuth}
    {isCompatibleNode}
    {isAuthorizingFreebuff}
    {isLeaseProvider}
    {isLeaseConnecting}
    {leaseError}
    {hasDualAuthModes}
    {oauthButtonLabel}
    {apiKeyButtonLabel}
    hasConnections={providerConnections.length > 0}
    {onFreebuffAuthorize}
    {onAddOAuth}
    {onAddKey}
    onLeaseConnect={handleLeaseConnect}
    {onExportKeys}
    {onShare}
  />
</div>

<ApplyProxyModal
  bind:show={showApplyProxyModal}
  {providerConnections}
  {proxyPools}
  {activeProxyPools}
  {onRefresh}
  {proxyAssignmentPayload}
/>

<!-- 4. Edit Connection Modal -->
{#if editingConnection}
  <EditConnectionModal
    connection={editingConnection}
    onClose={() => (editingConnection = null)}
    onSave={saveEditingConnection}
    onSaveError={(message) => void showAlertDialog(message)}
  />
{/if}
