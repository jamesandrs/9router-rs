<script lang="ts">
  import {
    normalizeLastError,
    type FreebuffSessionStatusResponse,
    type ProviderConnection,
    type ProxyPool,
  } from '../../api/client'
  import { emailPrivacy, formatEmailLabel } from '../../shared/lib/privacy'
  import Menu from '../../shared/ui/Menu.svelte'
  import MenuItem from '../../shared/ui/MenuItem.svelte'
  import { appealUrl } from '../../shared/lib/ban'
  import { planLabel } from '../../shared/lib/planBadge'
  import { proxyBadgeInfo } from './proxyBadge'
  import { badgeFor, type ProbeStatus } from './connectionProbe'
  import { secondaryConnLabel, type CooldownInfo } from './connectionCooldown'

  interface Props {
    conn: ProviderConnection
    idx: number
    totalConnections: number
    providerId: string
    isFreebuff: boolean
    freebuffSessions: Record<string, FreebuffSessionStatusResponse>
    proxyPools: ProxyPool[]
    isSelected: boolean
    status: ProbeStatus | undefined
    cooldown: CooldownInfo | null
    isTestingOneByOne: boolean
    isDeepSeekWeb: boolean
    supportsReconnect: boolean
    renewingConnId: string | null
    reorderingConnId: string | null
    updatingProxyConnId: string | null
    activeProxyDropdownId: string | null
    dropdownPos: { top: number; right: number }
    onToggleSelect: (id: string) => void
    onSwapPriority: (idx: number, delta: -1 | 1) => void
    onAssignProxyPool: (conn: ProviderConnection, poolId: string | null) => void
    onSelectFreebuffAccount: (connId: string) => void
    onRefreshOne: (conn: ProviderConnection) => void
    onRenewDeepSeek: (conn: ProviderConnection) => void
    onReconnectOAuth: (conn: ProviderConnection) => void
    onEdit: (conn: ProviderConnection) => void
    onDelete: (conn: ProviderConnection) => void
    onToggleActive: (conn: ProviderConnection) => void
  }

  let {
    conn,
    idx,
    totalConnections,
    providerId,
    isFreebuff,
    freebuffSessions,
    proxyPools,
    isSelected,
    status,
    cooldown: cooldownInfo,
    isTestingOneByOne,
    isDeepSeekWeb,
    supportsReconnect,
    renewingConnId,
    reorderingConnId,
    updatingProxyConnId,
    activeProxyDropdownId = $bindable(),
    dropdownPos = $bindable(),
    onToggleSelect,
    onSwapPriority,
    onAssignProxyPool,
    onSelectFreebuffAccount,
    onRefreshOne,
    onRenewDeepSeek,
    onReconnectOAuth,
    onEdit,
    onDelete,
    onToggleActive,
  }: Props = $props()

  let isFirst = $derived(idx === 0)
  let isLast = $derived(idx === totalConnections - 1)
  let specificData = $derived(conn.providerSpecificData as Record<string, unknown> | undefined)
  let assignedPoolId = $derived(typeof specificData?.proxyPoolId === 'string' ? specificData.proxyPoolId : null)
  let proxyBadge = $derived(proxyBadgeInfo(conn, proxyPools))
  let lastErr = $derived(normalizeLastError(conn.lastError || status?.error) || '')
  let priorityNum = $derived(conn.priority ?? idx + 1)
  let isConnActive = $derived(conn.isActive === 1)
  // badgeFor owns the precedence between the live probe and the
  // connection's persisted testStatus; the markup below only renders
  // the verdict it returns.
  let connBadge = $derived(badgeFor(status, conn.testStatus, lastErr))
  let appeal = $derived(appealUrl(conn))

  function openAppeal(url: string) {
    window.open(url, '_blank', 'noopener,noreferrer')
  }
</script>

          <div class="flex min-w-0 items-stretch">
            <!-- Multi-select checkbox -->
            <div class="flex shrink-0 items-center pl-1 sm:pl-2">
              <input
                type="checkbox"
                checked={isSelected}
                onchange={() => onToggleSelect(conn.id)}
                class="h-4 w-4 rounded border-gray-300 text-primary focus:ring-primary cursor-pointer"
              />
            </div>

            <!-- Connection Row Content -->
            <div class="flex-1 min-w-0">
              <div class="group flex min-w-0 flex-col gap-3 rounded-lg p-2 transition-colors hover:bg-black/[0.02] dark:hover:bg-white/[0.02] sm:flex-row sm:items-center sm:justify-between">
                <!-- Left info -->
                <div class="flex min-w-0 flex-1 items-start gap-2 sm:items-center sm:gap-3">
                  <!-- Reorder buttons. z-[60] sits above the row proxy
                       dropdown's fixed inset-0 click-away backdrop (z-40): a
                       positioned backdrop paints above unpositioned content, so
                       without this the first chevron click after opening a
                       dropdown is always swallowed. -->
                  <div class="relative z-[60] flex shrink-0 flex-col">
                    <button
                      type="button"
                      disabled={isFirst || !!reorderingConnId}
                      title={isFirst ? 'Already first' : 'Move up'}
                      onclick={() => onSwapPriority(idx, -1)}
                      class="p-1 rounded disabled:opacity-40 {isFirst || reorderingConnId ? 'text-text-muted/30 cursor-not-allowed' : 'hover:bg-sidebar text-text-muted hover:text-primary cursor-pointer'}"
                    >
                      <span class="material-symbols-outlined text-sm">keyboard_arrow_up</span>
                    </button>
                    <button
                      type="button"
                      disabled={isLast || !!reorderingConnId}
                      title={isLast ? 'Already last' : 'Move down'}
                      onclick={() => onSwapPriority(idx, 1)}
                      class="p-1 rounded disabled:opacity-40 {isLast || reorderingConnId ? 'text-text-muted/30 cursor-not-allowed' : 'hover:bg-sidebar text-text-muted hover:text-primary cursor-pointer'}"
                    >
                      <span class="material-symbols-outlined text-sm">keyboard_arrow_down</span>
                    </button>
                  </div>

                  <!-- Lock icon -->
                  <span class="material-symbols-outlined shrink-0 text-base text-text-muted">lock</span>

                  <!-- Title & badges -->
                  <div class="flex-1 min-w-0">
                    <div class="flex items-center gap-2 flex-wrap">
                      <p class="text-sm font-medium truncate">
                        {formatEmailLabel(conn.name || conn.email || (conn.authType === 'oauth' ? 'OAuth Account' : 'API Key Slot'), $emailPrivacy)}
                      </p>
                      {#if providerId === 'mistral'}
                        {#if specificData?.usageLane === 'vibe' || (conn.name && conn.name.toLowerCase().includes('vibe'))}
                          <span class="inline-flex items-center gap-1 rounded font-semibold bg-purple-500/10 text-purple-600 dark:text-purple-400 border border-purple-500/20 px-1.5 py-0.5 text-[10px]">
                            VIBE CODE
                          </span>
                        {:else if specificData?.usageLane === 'api' || (conn.name && conn.name.toLowerCase().includes('api'))}
                          <span class="inline-flex items-center gap-1 rounded font-semibold bg-blue-500/10 text-blue-600 dark:text-blue-400 border border-blue-500/20 px-1.5 py-0.5 text-[10px]">
                            API PAYG
                          </span>
                        {/if}
                      {/if}
                    </div>
                    <!-- Secondary label: upstream ConnectionRow shows the email
                         under a name, or the displayName when the stored name is
                         the email (which is what the Qoder device flow writes). -->
                    {#if secondaryConnLabel(conn)}
                      <p class="truncate text-xs text-text-muted">{formatEmailLabel(secondaryConnLabel(conn), $emailPrivacy)}</p>
                    {/if}
                    <div class="mt-1 flex min-w-0 flex-wrap items-center gap-1.5 sm:gap-2">
                      {#if connBadge === 'queued'}
                        <span
                          class="inline-flex items-center gap-1.5 rounded-full font-semibold bg-surface-2 text-text-muted px-2 py-0.5 text-[10px]"
                          title="Waiting for its turn"
                        >
                          <span class="size-1.5 rounded-full bg-text-muted/50"></span>
                          queued
                        </span>
                      {:else if connBadge === 'testing'}
                        <span class="inline-flex items-center gap-1.5 rounded-full font-semibold bg-blue-500/10 text-blue-600 dark:text-blue-400 px-2 py-0.5 text-[10px]">
                          <span class="material-symbols-outlined text-[10px] animate-spin">progress_activity</span>
                          testing
                        </span>
                      {:else if connBadge === 'error'}
                        <span
                          class="inline-flex items-center gap-1.5 rounded-full font-semibold bg-red-500/10 text-red-600 dark:text-red-400 px-2 py-0.5 text-[10px]"
                          title={status?.state === 'failed' && status.error ? `failed: ${status.error}` : undefined}
                        >
                          <span class="size-1.5 rounded-full bg-red-500"></span>
                          error
                        </span>
                      {:else}
                        <span
                          class="inline-flex items-center gap-1.5 rounded-full font-semibold bg-green-500/10 text-green-600 dark:text-green-400 px-2 py-0.5 text-[10px]"
                          title={status?.state === 'success' ? 'last probe passed' : undefined}
                        >
                          <span class="size-1.5 rounded-full bg-green-500"></span>
                          active
                        </span>
                      {/if}
                      <!-- Cooldown & Exhausted Quota badge with live timer -->
                      {#if cooldownInfo}
                        {#if cooldownInfo.isLock}
                          <span class="text-xs text-orange-500 font-mono" title={cooldownInfo.title}>
                            {cooldownInfo.label}
                          </span>
                        {:else}
                          <span
                            class="inline-flex items-center gap-1 rounded-full font-semibold px-2 py-0.5 text-[10px] border {cooldownInfo.isExhausted
                              ? 'bg-rose-500/10 text-rose-600 dark:text-rose-400 border-rose-500/30'
                              : 'bg-amber-500/10 text-amber-600 dark:text-amber-400 border-amber-500/30'}"
                            title={cooldownInfo.title}
                          >
                            <span class="material-symbols-outlined text-[12px] animate-pulse">hourglass_top</span>
                            {cooldownInfo.label}
                          </span>
                        {/if}
                      {/if}

                      <!-- Auth type badge -->
                      <span class="inline-flex items-center gap-1.5 rounded-full font-semibold bg-surface-2 text-text-muted px-2 py-0.5 text-[10px]">
                        {conn.authType === 'oauth' ? 'OAuth' : 'API Key'}
                      </span>
                      <!-- Codex plan badge: display-only, the resolved tier the
                           router ranks on (token claim first, stored value
                           second). Absent when the tier is unknown — the badge
                           never guesses. -->
                      {#if providerId === 'codex'}
                        {const codexPlan = $derived(planLabel(typeof specificData?.chatgptPlanType === 'string' ? specificData.chatgptPlanType : null))}
                        {#if codexPlan}
                          <span
                            data-codex-plan-badge
                            class="inline-flex items-center gap-1 rounded-full font-semibold px-2 py-0.5 text-[10px] bg-brand-500/10 text-brand-600 dark:text-brand-400 border border-brand-500/25"
                            title="ChatGPT plan this connection is seated on"
                          >
                            {codexPlan}
                          </span>
                        {/if}
                      {/if}
                      <!-- Freebuff Session status badge -->
                      {#if isFreebuff}
                        {const fbSess = $derived(freebuffSessions[conn.id])}
                        {const boundModel = $derived(fbSess?.currentModel || (specificData?.freebuffModel as string) || (specificData?.assignedModel as string))}
                        {#if fbSess?.status === 'active' || boundModel}
                          <span
                            class="inline-flex items-center gap-1 rounded-full font-semibold px-2 py-0.5 text-[10px] bg-emerald-500/10 text-emerald-600 dark:text-emerald-400 border border-emerald-500/20"
                            title="Active session bound to {boundModel}"
                          >
                            <span>🔒</span>
                            <span class="font-mono">{boundModel}</span>
                          </span>
                        {:else if fbSess?.status === 'queued'}
                          <span
                            class="inline-flex items-center gap-1 rounded-full font-semibold px-2 py-0.5 text-[10px] bg-amber-500/10 text-amber-600 dark:text-amber-400 border border-amber-500/20"
                            title="Waiting in queue"
                          >
                            <span>⏳</span> queued
                          </span>
                        {:else if fbSess?.status === 'banned'}
                          <span
                            class="inline-flex items-center gap-1 rounded-full font-semibold px-2 py-0.5 text-[10px] bg-red-500/10 text-red-600 dark:text-red-400 border border-red-500/20"
                            title="Account banned"
                          >
                            <span>🚫</span> banned
                          </span>
                        {:else if fbSess}
                          <span
                            class="inline-flex items-center gap-1 rounded-full font-normal px-2 py-0.5 text-[10px] bg-surface-2 text-text-muted border border-border/50"
                            title="No active session held"
                          >
                            no session
                          </span>
                        {/if}
                      {/if}
                      <!-- Proxy badge (upstream: green when the bound pool is active,
                           red when bound to a missing/inactive pool or a legacy proxy) -->
                      {#if proxyBadge.hasAnyProxy}
                        <span
                          class="inline-flex items-center gap-1.5 rounded-full font-semibold px-2 py-0.5 text-[10px] {proxyBadge.variant === 'success'
                            ? 'bg-green-500/10 text-green-600 dark:text-green-400'
                            : 'bg-red-500/10 text-red-600 dark:text-red-400'}"
                          title={proxyBadge.displayText}
                        >
                          <span class="size-1.5 rounded-full {proxyBadge.variant === 'success' ? 'bg-green-500' : 'bg-red-500'}"></span>
                          Proxy
                        </span>
                      {/if}
                      <!-- Last error tooltip -->
                      {#if lastErr && lastErr !== 'Provider test not supported'}
                        {const isModelScoped = $derived(Boolean(conn.lastErrorModel))}
                        {const isHealthy = $derived(connBadge !== 'error')}
                        <div
                          class="flex items-center gap-1 min-w-0 max-w-full sm:max-w-[360px]"
                          title={isModelScoped ? `[${conn.lastErrorModel}] ${lastErr}` : lastErr}
                        >
                          {#if isModelScoped}
                            <span class="font-mono text-[11px] text-text-muted shrink-0">[{conn.lastErrorModel}]</span>
                          {/if}
                          <span class="truncate text-xs {isHealthy ? 'text-text-muted' : 'text-red-500'}">
                            {lastErr.length > 50 ? lastErr.slice(0, 50) + '...' : lastErr}
                          </span>
                        </div>
                      {/if}

                      <!-- Priority tag -->
                      <span class="text-xs text-text-muted">#{priorityNum}</span>
                    </div>
                    <!-- Error message block -->
                    {#if lastErr && lastErr !== 'Provider test not supported' && (status?.state === 'failed' || conn.testStatus === 'failed' || conn.testStatus === 'error')}
                      <div class="mt-1.5 flex items-start gap-1.5 text-xs text-red-500 bg-red-500/10 px-2.5 py-1.5 rounded-md border border-red-500/20 max-w-full">
                        <span class="material-symbols-outlined text-sm shrink-0 mt-0.5">error</span>
                        <span class="break-words font-medium leading-relaxed">
                          {#if conn.lastErrorModel}
                            <span class="font-mono text-[11px] mr-1">[{conn.lastErrorModel}]</span>
                          {/if}
                          {lastErr}
                        </span>
                      </div>
                    {/if}
                    <!-- Proxy detail line: pool/legacy label, masked endpoint, no_proxy -->
                    {#if proxyBadge.hasAnyProxy}
                      <div class="mt-1 flex min-w-0 flex-wrap items-center gap-2">
                        <span
                          class="max-w-full truncate text-[11px] text-text-muted sm:max-w-[420px]"
                          title={proxyBadge.displayText}
                        >
                          {proxyBadge.displayText}
                        </span>
                        {#if proxyBadge.maskedProxyUrl}
                          <code
                            class="max-w-full truncate rounded bg-black/5 px-1 py-0.5 font-mono text-[10px] text-text-muted dark:bg-white/5 sm:max-w-[260px]"
                          >
                            {proxyBadge.maskedProxyUrl}
                          </code>
                        {/if}
                        {#if proxyBadge.noProxyText}
                          <span
                            class="max-w-full truncate text-[11px] text-text-muted sm:max-w-[320px]"
                            title={proxyBadge.noProxyText}
                          >
                            no_proxy: {proxyBadge.noProxyText}
                          </span>
                        {/if}
                      </div>
                    {/if}
                  </div>
                </div>

                <!-- Right actions -->
                <div class="flex w-full items-center justify-between gap-2 sm:w-auto sm:justify-end">
                  <!-- The proxy picker stays a control of its own: it is a
                       two-tap choice between pools, not a verb. Everything that
                       runs and is done moved into one menu, because four to five
                       labelled buttons in a row left the connection name almost
                       no width (issue #224). -->
                  <div class="grid flex-1 grid-flow-col auto-cols-fr gap-1 sm:flex sm:flex-none">
                    <!-- Proxy dropdown -->
                    <div class="relative">
                      <button
                        type="button"
                        onclick={(e) => {
                          e.stopPropagation()
                          if (activeProxyDropdownId === conn.id) {
                            activeProxyDropdownId = null
                          } else {
                            activeProxyDropdownId = conn.id
                            const rect = e.currentTarget.getBoundingClientRect()
                            dropdownPos = {
                              top: rect.bottom + 4,
                              right: Math.max(8, window.innerWidth - rect.right)
                            }
                          }
                        }}
                        disabled={updatingProxyConnId === conn.id}
                        class="flex w-full flex-col items-center rounded px-2 py-1 transition-colors hover:bg-black/5 dark:hover:bg-white/5 disabled:opacity-60 {proxyBadge.hasAnyProxy ? 'text-primary' : 'text-text-muted hover:text-primary'} cursor-pointer"
                      >
                        <span class="material-symbols-outlined text-[18px] {updatingProxyConnId === conn.id ? 'animate-spin' : ''}">
                          {updatingProxyConnId === conn.id ? 'progress_activity' : 'lan'}
                        </span>
                        <span class="text-[10px] leading-tight">Proxy</span>
                      </button>

                      {#if activeProxyDropdownId === conn.id}
                        <!-- Backdrop -->
                        <div
                          class="fixed inset-0 z-[80]"
                          onclick={() => (activeProxyDropdownId = null)}
                          role="presentation"
                        ></div>
                        <div
                          class="fixed z-[85] max-w-[78vw] min-w-[180px] rounded-lg border border-border bg-bg py-1 shadow-sm"
                          style="top: {dropdownPos.top}px; right: {dropdownPos.right}px;"
                        >
                          {#if proxyPools.length === 0}
                            <div class="px-3 py-2 text-xs text-text-muted">
                              <p>No proxy pools available.</p>
                              <a
                                href="/dashboard/proxypools"
                                class="mt-1.5 inline-flex items-center gap-1 font-medium text-primary hover:underline"
                              >
                                <span class="material-symbols-outlined text-sm">add</span>
                                Create proxy pool
                              </a>
                            </div>
                          {:else}
                            <button
                              type="button"
                              onclick={() => onAssignProxyPool(conn, null)}
                              class="flex w-full items-center px-3 py-1.5 text-xs hover:bg-surface-2 transition-colors cursor-pointer {!assignedPoolId ? 'text-primary font-medium' : 'text-text-main'}"
                            >
                              None
                            </button>
                            {#each proxyPools as pool}
                              <button
                                type="button"
                                onclick={() => onAssignProxyPool(conn, pool.id)}
                                class="flex w-full items-center gap-2 px-3 py-1.5 text-xs hover:bg-surface-2 transition-colors cursor-pointer {assignedPoolId === pool.id ? 'text-primary font-medium' : 'text-text-main'}"
                              >
                                <span class="truncate">{pool.name}</span>
                                {#if !pool.isActive}
                                  <span class="text-[10px] text-text-muted shrink-0">(inactive)</span>
                                {/if}
                              </button>
                            {/each}
                          {/if}
                        </div>
                      {/if}
                    </div>
                    <Menu
                      label="Actions for this connection"
                      triggerIcon="more_horiz"
                      hideLabel
                      minWidth="13rem"
                    >
                      {#if isFreebuff}
                        <MenuItem
                          label="Manage session"
                          icon="lock_clock"
                          onSelect={() => onSelectFreebuffAccount(conn.id)}
                        />
                        <div class="my-1 border-t border-border-subtle" role="separator"></div>
                      {/if}

                      <MenuItem
                        label="Refresh"
                        icon="sync"
                        disabled={isTestingOneByOne || status?.state === 'testing'}
                        onSelect={() => onRefreshOne(conn)}
                      />
                      {#if isDeepSeekWeb}
                        <MenuItem
                          label="Renew credential"
                          icon="lock_reset"
                          disabled={renewingConnId === conn.id}
                          onSelect={() => onRenewDeepSeek(conn)}
                        />
                      {/if}
                      {#if supportsReconnect && conn.authType === 'oauth'}
                        <MenuItem
                          label="Reconnect"
                          icon="sync_lock"
                          onSelect={() => onReconnectOAuth(conn)}
                        />
                      {/if}
                      <MenuItem label="Edit" icon="edit" onSelect={() => onEdit(conn)} />

                      {#if appeal}
                        <MenuItem
                          label="Submit Appeal"
                          icon="open_in_new"
                          onSelect={() => openAppeal(appeal)}
                        />
                      {/if}

                      <div class="my-1 border-t border-border-subtle" role="separator"></div>

                      <MenuItem label="Delete" icon="delete" danger onSelect={() => onDelete(conn)} />
                    </Menu>
                  </div>

                  <!-- Active toggle switch -->
                  <div class="flex items-center gap-3">
                    <button
                      type="button"
                      role="switch"
                      aria-label="Toggle connection active"
                      aria-checked={isConnActive}
                      onclick={() => onToggleActive(conn)}
                      class="relative inline-flex shrink-0 cursor-pointer rounded-full transition-colors duration-150 ease-in-out focus:outline-none focus:ring-2 focus:ring-brand-500/30 {isConnActive ? 'bg-brand-500' : 'bg-surface-3'} w-8 h-4"
                    >
                      <span
                        class="pointer-events-none inline-block rounded-full bg-white shadow-sm transform transition duration-150 ease-in-out {isConnActive ? 'translate-x-4' : 'translate-x-0.5'} size-3 mt-0.5"
                      ></span>
                    </button>
                  </div>
                </div>
              </div>
            </div>
          </div>
