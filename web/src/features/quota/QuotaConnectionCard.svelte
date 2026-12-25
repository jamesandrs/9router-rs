<script lang="ts">
  import {
    api,
    type AutoClawCheckinResult,
    type MiniMaxCheckinResult,
    type ProviderConnection,
  } from '../../api/client'
  import { formatPlanExpiry, getPlanBadge, planLabel } from '../../shared/lib/planBadge'
  import { copyToClipboard } from '../../shared/lib/clipboard'
  import { emailPrivacy, formatEmailLabel } from '../../shared/lib/privacy'
  import Toggle from '../../shared/ui/Toggle.svelte'
  import { getIconPath } from '../connections/types'
  import QuotaTable from './QuotaTable.svelte'
  import {
    ANTIGRAVITY_AMBIGUOUS_PLAN_TIP,
    AUTO_PING_SETTINGS_KEYS,
    AUTO_PING_TOOLTIPS,
    filterQuotasByVisibility,
    getCodexResetCreditCount,
    getConnectionLabel,
    getConnectionSecondaryLabel,
    getHiddenQuotaRows,
    getQuotaVisibilityKey,
    isActiveConn,
    isAmbiguousPlan,
    kiroMethodLabel,
    kiroRegion,
    providerLabel,
    supportsAutoPing,
    type AutoPingProvider,
    type AutoPingScheduleEntry,
    type QuotaEntry,
    type QuotaVisibility,
  } from './types'
  import { describeOffQuota, getOfflineQuotaView } from './connections'

  interface Props {
    conn: ProviderConnection
    quotaData: Record<string, QuotaEntry>
    quotaCache: Record<string, QuotaEntry>
    quotaLoading: Record<string, boolean>
    quotaErrors: Record<string, string>
    minimaxCheckins: Record<string, MiniMaxCheckinResult>
    minimaxCheckinBusy: Record<string, boolean>
    autoclawCheckins: Record<string, AutoClawCheckinResult>
    autoclawCheckinBusy: Record<string, boolean>
    deletingId: string | null
    togglingId: string | null
    quotaSortMode: string
    quotaVisibility: QuotaVisibility
    autoPingMaps: Record<AutoPingProvider, Record<string, boolean>>
    autoPingSchedules: Record<AutoPingProvider, Record<string, AutoPingScheduleEntry>>
    autoPingEditing: ProviderConnection | null
    resetRequest: { kind: 'codex' | 'glm' | 'zcode'; conn: ProviderConnection | null; n: number }
    resetCreditConsuming: boolean
    glmResetCardConsuming: boolean
    zcodeClaimConsuming: boolean
    onEditConnection: (conn: ProviderConnection) => void
    onRefreshProvider: (connectionId: string, provider: string) => Promise<void>
    onDeleteConnection: (id: string) => Promise<void>
    onToggleConnectionActive: (id: string, nextActive: boolean) => Promise<void>
  }

  let {
    conn,
    quotaData,
    quotaCache,
    quotaLoading,
    quotaErrors,
    minimaxCheckins = $bindable(),
    minimaxCheckinBusy = $bindable(),
    autoclawCheckins = $bindable(),
    autoclawCheckinBusy = $bindable(),
    deletingId,
    togglingId,
    quotaSortMode,
    quotaVisibility = $bindable(),
    autoPingMaps = $bindable(),
    autoPingSchedules = $bindable(),
    autoPingEditing = $bindable(),
    resetRequest = $bindable(),
    resetCreditConsuming,
    glmResetCardConsuming,
    zcodeClaimConsuming,
    onEditConnection,
    onRefreshProvider,
    onDeleteConnection,
    onToggleConnectionActive,
  }: Props = $props()

  let copiedArnId = $state<string | null>(null)

  // planBadgeOf reads the plan block off one connection's usage response. The
  // tier and, where the provider reports one, its end date are not quota
  // windows, so they are drawn as a badge in the card header rather than as a
  // row in the table. Only Codex carries an expiry: Anthropic's OAuth profile
  // reports the seat and never when it lapses.
  function planBadgeOf(connectionId: string) {
    return getPlanBadge(quotaData[connectionId]?.raw)
  }

  function openResetCredits(conn: ProviderConnection) {
    resetRequest = { kind: 'codex', conn, n: resetRequest.n + 1 }
  }

  function openGlmResetCards(conn: ProviderConnection) {
    resetRequest = { kind: 'glm', conn, n: resetRequest.n + 1 }
  }

  function openZcodeClaims(conn: ProviderConnection) {
    resetRequest = { kind: 'zcode', conn, n: resetRequest.n + 1 }
  }



  async function toggleAutoPing(connId: string, provider: string, enabled: boolean) {
    const key = AUTO_PING_SETTINGS_KEYS[provider]
    if (!key) return

    const currentConnections = autoPingMaps[provider as AutoPingProvider] || {}
    const nextConnections = { ...currentConnections, [connId]: enabled }
    const nextSchedules = autoPingSchedules[provider as AutoPingProvider] || {}

    autoPingMaps = {
      ...autoPingMaps,
      [provider]: nextConnections,
    }

    // Nested shape, Node parity (upstream quotaAutoPing.js:289-290): the
    // connections switch and the schedule map are two independent halves of
    // one settings key. The schedule half is carried along verbatim so
    // flipping a switch never deletes the schedule configured for that
    // account — and the server merges the two halves the same way.
    const payload = {
      [key]: {
        connections: nextConnections,
        schedules: nextSchedules,
      },
    }

    try {
      await api.updateSettings(payload)
    } catch (err) {
      console.error('Failed to update autoPing:', err)
    }
  }

  function copyArn(text?: string, id?: string) {
    if (!text || !id) return
    copyToClipboard(text)
    copiedArnId = id
    setTimeout(() => {
      if (copiedArnId === id) copiedArnId = null
    }, 2000)
  }



  // AutoClaw daily sign-in claim. Manual by design (see the endpoints
  // comment): the operator claims one account with one click — no
  // background polling reaches the vendor, and no mount-time ledger read
  // either (it disturbed the quota cycle; see the state comment above).
  async function checkInAutoClawNow(conn: ProviderConnection): Promise<void> {
    if (autoclawCheckinBusy[conn.id]) return
    autoclawCheckinBusy = { ...autoclawCheckinBusy, [conn.id]: true }
    try {
      const result = await api.autoClawCheckinNow(conn.id)
      autoclawCheckins = { ...autoclawCheckins, [conn.id]: result }
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err)
      autoclawCheckins = {
        ...autoclawCheckins,
        [conn.id]: {
          outcome: 'failed',
          credit: 0,
          message,
          provider: conn.provider,
          account: conn.name || conn.email || conn.id,
          accountId: conn.id,
          checkedAt: new Date().toISOString(),
        },
      }
    } finally {
      autoclawCheckinBusy = { ...autoclawCheckinBusy, [conn.id]: false }
    }
  }

  async function checkInMiniMaxNow(conn: ProviderConnection): Promise<void> {
    if (minimaxCheckinBusy[conn.id]) return
    minimaxCheckinBusy = { ...minimaxCheckinBusy, [conn.id]: true }
    try {
      const result = await api.miniMaxCheckinNow(conn.id)
      minimaxCheckins = { ...minimaxCheckins, [conn.id]: result }
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err)
      minimaxCheckins = {
        ...minimaxCheckins,
        [conn.id]: {
          outcome: 'failed',
          credit: 0,
          streak: 0,
          message,
          provider: conn.provider,
          account: conn.name || conn.email || conn.id,
          accountId: conn.id,
          checkedAt: new Date().toISOString(),
        },
      }
    } finally {
      minimaxCheckinBusy = { ...minimaxCheckinBusy, [conn.id]: false }
    }
  }

  async function updateQuotaVisibility(
    nextVisibility: QuotaVisibility,
    previousVisibility: QuotaVisibility,
  ): Promise<void> {
    quotaVisibility = nextVisibility
    try {
      await api.patchSettings({ quotaVisibility: nextVisibility })
    } catch (error) {
      console.error('Error updating quota visibility:', error)
      quotaVisibility = previousVisibility
    }
  }

  function antigravityFamilyUnhide(hidden: Set<string>, key: string): void {
    // Hiding an antigravity family row unhides its member rows
    if (key === 'gemini') {
      for (const k of hidden) {
        if (k.startsWith('gemini-') && !k.includes('image')) hidden.delete(k)
      }
    } else if (key === 'claude') {
      for (const k of hidden) {
        if (k.startsWith('claude-')) hidden.delete(k)
      }
    }
  }

  function handleHideQuota(provider: string, quotaRow: { modelKey?: string; name?: string }): void {
    const key = getQuotaVisibilityKey(quotaRow)
    if (!provider || !key) return
    const previous = quotaVisibility
    const providerVisibility = previous[provider] || {}
    const hidden = new Set(providerVisibility.hidden || [])
    hidden.add(key)
    antigravityFamilyUnhide(hidden, key)
    const next: QuotaVisibility = {
      ...previous,
      [provider]: { ...providerVisibility, hidden: [...hidden] },
    }
    void updateQuotaVisibility(next, previous)
  }

  function handleShowQuota(provider: string, quotaRow: { modelKey?: string; name?: string }): void {
    const key = getQuotaVisibilityKey(quotaRow)
    if (!provider || !key) return
    const previous = quotaVisibility
    const providerVisibility = previous[provider] || {}
    const hidden = new Set(providerVisibility.hidden || [])
    hidden.delete(key)
    antigravityFamilyUnhide(hidden, key)
    const next: QuotaVisibility = {
      ...previous,
      [provider]: { ...providerVisibility, hidden: [...hidden] },
    }
    void updateQuotaVisibility(next, previous)
  }
</script>

        {const isActive = $derived(isActiveConn(conn))}
        {const quota = $derived(quotaData[conn.id])}
        {const isLoading = $derived(quotaLoading[conn.id])}
        {const error = $derived(quotaErrors[conn.id])}
        {const rowBusy = $derived(deletingId === conn.id || togglingId === conn.id)}
        {const offlineQuota = $derived(!isActive ? getOfflineQuotaView(conn, quotaCache, Date.now()) : null)}
        {const offDescription = $derived(offlineQuota ? describeOffQuota(offlineQuota, Date.now()) : null)}
        {const cachedRawQuotas = $derived(offlineQuota?.quotaEntry?.quotas || [])}
        {const cachedVisibleQuotas = $derived(filterQuotasByVisibility(conn.provider, cachedRawQuotas, quotaVisibility))}
        {const cachedHiddenQuotaRows = $derived(getHiddenQuotaRows(conn.provider, cachedRawQuotas, quotaVisibility))}
        {const rawQuotas = $derived(quota?.quotas || [])}
        {const visibleQuotas = $derived(filterQuotasByVisibility(conn.provider, rawQuotas, quotaVisibility))}
        {const hiddenQuotaRows = $derived(getHiddenQuotaRows(conn.provider, rawQuotas, quotaVisibility))}

        <div
          class="flex min-w-0 flex-col overflow-hidden rounded-[10px] border border-border-subtle bg-surface shadow-[var(--shadow-soft)] {isActive
            ? ''
            : 'opacity-60'}"
        >
          <!-- Card header -->
          <div class="border-b border-border-subtle px-3 py-2">
            <div class="flex items-center justify-between gap-2">
              <div class="flex min-w-0 items-center gap-2">
                <div
                  class="flex h-8 w-8 shrink-0 items-center justify-center overflow-hidden rounded-md"
                >
                  <img
                    src={getIconPath(conn.provider)}
                    alt={conn.provider}
                    class="size-8 object-contain"
                    onerror={(e) => {
                      ;(e.currentTarget as HTMLImageElement).style.display = 'none'
                    }}
                  />
                </div>
                <div class="min-w-0">
                  <h3 class="truncate text-sm font-semibold text-text-main">
                    {providerLabel(conn.provider)}
                  </h3>
                  {#if getConnectionLabel(conn)}
                    <p class="truncate text-xs text-text-muted">{formatEmailLabel(getConnectionLabel(conn), $emailPrivacy)}</p>
                  {/if}
                  {#if getConnectionSecondaryLabel(conn)}
                    <p class="truncate text-[11px] text-text-muted/80">{formatEmailLabel(getConnectionSecondaryLabel(conn), $emailPrivacy)}</p>
                  {/if}
                  {#if conn.provider === 'codex' || conn.provider === 'claude' || conn.provider === 'antigravity' || conn.provider === 'agy-acp'}
                    {const badge = $derived(planBadgeOf(conn.id))}
                    {const tierLabel = $derived(planLabel(badge?.plan))}
                    {const expiry = $derived(formatPlanExpiry(badge?.expiresAt))}
                    {const tierAmbiguous = $derived(isAmbiguousPlan(quotaData[conn.id]?.raw))}
                    {#if tierLabel || expiry.absolute}
                      <p
                        data-plan-badge
                        class="mt-0.5 flex flex-wrap items-center gap-x-1.5 text-[11px] text-text-muted/80"
                      >
                        {#if tierLabel}
                          {#if tierAmbiguous}
                            <!-- A button, not a focusable span: the explanation
                                 must be reachable by keyboard and screen reader
                                 without a pointer, and the trigger says so. -->
                            <button
                              type="button"
                              class="rounded-full bg-violet-500/10 px-2 py-0.5 text-[10px] font-semibold text-violet-600 dark:text-violet-300 transition-colors hover:bg-violet-500/20 focus:outline-none focus-visible:ring-2 focus-visible:ring-brand-500/50"
                              title={ANTIGRAVITY_AMBIGUOUS_PLAN_TIP}
                              data-plan-ambiguous
                              aria-describedby="agy-plan-tip-{conn.id}"
                            >
                              {tierLabel}
                            </button>
                            <span id="agy-plan-tip-{conn.id}" role="tooltip" class="sr-only">
                              {ANTIGRAVITY_AMBIGUOUS_PLAN_TIP}
                            </span>
                          {:else}
                            <span
                              class="rounded-full bg-violet-500/10 px-2 py-0.5 text-[10px] font-semibold text-violet-600 dark:text-violet-300"
                              title="Plan tier"
                            >
                              {tierLabel}
                            </span>
                          {/if}
                        {/if}
                        {#if expiry.absolute}
                          <span title={expiry.expired ? 'This plan has ended' : 'Plan end date'}>
                            {expiry.expired ? 'Ended' : 'Renews by'} {expiry.absolute}
                            {#if expiry.relative}
                              <span class="text-text-muted/60">· in {expiry.relative}</span>
                            {/if}
                          </span>
                        {/if}
                      </p>
                    {/if}
                  {/if}
                  {#if conn.provider === 'kiro'}
                    <div class="mt-1 flex flex-wrap items-center gap-1">
                      <span class="rounded-full bg-brand-500/10 px-2 py-0.5 text-[10px] font-semibold text-brand-600 dark:text-brand-300">
                        {kiroMethodLabel(conn)}
                      </span>
                      {#if kiroRegion(conn)}
                        <span class="rounded-full bg-blue-500/10 px-2 py-0.5 text-[10px] font-semibold text-blue-600 dark:text-blue-400">
                          {kiroRegion(conn)}
                        </span>
                      {/if}
                      <span
                        class="rounded-full px-2 py-0.5 text-[10px] font-semibold {!isActive
                          ? 'bg-surface-3 text-text-muted'
                          : conn.testStatus === 'active' || conn.testStatus === 'success'
                            ? 'bg-emerald-500/10 text-emerald-600 dark:text-emerald-400'
                            : conn.testStatus === 'error' ||
                                conn.testStatus === 'expired' ||
                                conn.testStatus === 'unavailable'
                              ? 'bg-red-500/10 text-red-600 dark:text-red-400'
                              : 'bg-surface-3 text-text-muted'}"
                      >
                        {!isActive ? 'disabled' : conn.testStatus || 'unknown'}
                      </span>
                      {#if (conn.providerSpecificData as Record<string, unknown> | undefined)?.profileArn}
                        {const profileArn = $derived(String((conn.providerSpecificData as Record<string, unknown>).profileArn))}
                        <button
                          type="button"
                          onclick={() => copyArn(profileArn, conn.id)}
                          title={profileArn}
                          class="inline-flex max-w-full items-center gap-1 rounded-full border border-border-subtle px-2.5 py-2 sm:py-0.5 text-[10px] text-text-muted transition-colors hover:text-primary cursor-pointer"
                        >
                          <span class="material-symbols-outlined text-[12px]">
                            {copiedArnId === conn.id ? 'check' : 'content_copy'}
                          </span>
                          <code class="truncate font-mono">{profileArn}</code>
                        </button>
                      {/if}
                    </div>
                  {/if}
                </div>
              </div>

              <div class="flex shrink-0 items-center gap-2 sm:gap-1">
                {#if conn.provider === 'codex' || conn.provider === 'claude'}
                  {const resetCreditCount = $derived(getCodexResetCreditCount(quota))}
                  <button
                    type="button"
                    disabled={isLoading || rowBusy || resetCreditConsuming}
                    onclick={() => openResetCredits(conn)}
                    aria-label="Redeem a {conn.provider === 'claude' ? 'Claude' : 'Codex'} reset credit"
                    title={resetCreditCount > 0
                      ? `Redeem a ${conn.provider === 'claude' ? 'Claude' : 'Codex'} reset credit (${resetCreditCount} available)`
                      : `Check ${conn.provider === 'claude' ? 'Claude' : 'Codex'} reset credits`}
                    class="flex h-11 sm:h-8 min-w-10 items-center justify-center gap-1 rounded-lg border px-2 text-[11px] font-medium tabular-nums transition-colors disabled:cursor-not-allowed disabled:opacity-60 {resetCreditCount > 0 ? 'border-primary/30 bg-primary/5 text-primary hover:bg-primary/10' : 'border-border-subtle bg-surface-2 text-text-muted'}"
                  >
                    <span class="material-symbols-outlined text-[15px]">restart_alt</span>
                    <span>{resetCreditCount}</span>
                  </button>
                {/if}

                {#if conn.provider === 'glm'}
                  {const resetCardsObj = $derived((quota?.raw as { resetCards?: { availableCount?: number } } | undefined)?.resetCards)}
                  {const resetCardCount = $derived(resetCardsObj?.availableCount ?? 0)}
                  <button
                    type="button"
                    disabled={isLoading || rowBusy || glmResetCardConsuming}
                    onclick={() => openGlmResetCards(conn)}
                    aria-label="Redeem a GLM reset card"
                    title={resetCardCount > 0
                      ? `Redeem a GLM reset card (${resetCardCount} available)`
                      : 'Check GLM reset cards'}
                    class="flex h-11 sm:h-8 min-w-10 items-center justify-center gap-1 rounded-lg border px-2 text-[11px] font-medium tabular-nums transition-colors disabled:cursor-not-allowed disabled:opacity-60 {resetCardCount > 0 ? 'border-primary/30 bg-primary/5 text-primary hover:bg-primary/10' : 'border-border-subtle bg-surface-2 text-text-muted'}"
                  >
                    <span class="material-symbols-outlined text-[15px]">restart_alt</span>
                    <span>{resetCardCount}</span>
                  </button>
                {/if}

                {#if conn.provider === 'zcode'}
                  {const claimableObj = $derived((quota?.raw as { claimable?: { planId: string; name: string }[] } | undefined)?.claimable)}
                  {const claimableCount = $derived(claimableObj?.length ?? 0)}
                  <button
                    type="button"
                    disabled={isLoading || rowBusy || zcodeClaimConsuming}
                    onclick={() => openZcodeClaims(conn)}
                    aria-label="Claim a ZCode plan"
                    title={claimableCount > 0
                      ? `Claim a ZCode plan (${claimableCount} available)`
                      : 'Check claimable ZCode plans'}
                    class="flex h-11 sm:h-8 min-w-10 items-center justify-center gap-1 rounded-lg border px-2 text-[11px] font-medium tabular-nums transition-colors disabled:cursor-not-allowed disabled:opacity-60 {claimableCount > 0 ? 'border-primary/30 bg-primary/5 text-primary hover:bg-primary/10' : 'border-border-subtle bg-surface-2 text-text-muted'}"
                  >
                    <span class="material-symbols-outlined text-[15px]">redeem</span>
                    <span>{claimableCount}</span>
                  </button>
                {/if}

                {#if (conn.provider === 'minimax-code' || conn.provider === 'minimax-code-global') && conn.authType === 'oauth'}
                  {const ci = $derived(minimaxCheckins[conn.id])}
                  {const ciBusy = $derived(minimaxCheckinBusy[conn.id] === true)}
                  {const ciLabel = $derived(ci
                    ? ci.outcome === 'claimed' || ci.outcome === 'done'
                      ? `+${ci.credit}`
                      : ci.outcome
                    : 'Check in')}
                  <button
                    type="button"
                    disabled={isLoading || rowBusy || ciBusy}
                    onclick={() => checkInMiniMaxNow(conn)}
                    aria-label="MiniMax Code daily check-in"
                    title={ci
                      ? `Daily check-in: ${ci.outcome}${ci.streak ? `, streak ${ci.streak}` : ''}${ci.message ? ` — ${ci.message}` : ''}`
                      : "Claim today's MiniMax Code check-in"}
                    class="flex h-11 sm:h-8 min-w-10 items-center justify-center gap-1 rounded-lg border px-2 text-[11px] font-medium tabular-nums transition-colors disabled:cursor-not-allowed disabled:opacity-60 {ci && (ci.outcome === 'claimed' || ci.outcome === 'done')
                      ? 'border-primary/30 bg-primary/5 text-primary hover:bg-primary/10'
                      : ci && ci.outcome === 'failed'
                        ? 'border-red-500/30 bg-red-500/5 text-red-600 dark:text-red-400'
                        : 'border-border-subtle bg-surface-2 text-text-muted'}"
                  >
                    <span class="material-symbols-outlined text-[15px] {ciBusy ? 'animate-spin' : ''}">
                      {ciBusy ? 'progress_activity' : 'event_available'}
                    </span>
                    <span>{ciLabel}</span>
                  </button>
                {/if}

                {#if conn.provider === 'autoclaw' && conn.authType === 'oauth'}
                  {const aci = $derived(autoclawCheckins[conn.id])}
                  {const aciBusy = $derived(autoclawCheckinBusy[conn.id] === true)}
                  {const aciLabel = $derived(aci
                    ? aci.outcome === 'claimed' || aci.outcome === 'done'
                      ? `+${aci.credit}`
                      : aci.outcome
                    : 'Claim')}
                  <button
                    type="button"
                    disabled={isLoading || rowBusy || aciBusy}
                    onclick={() => checkInAutoClawNow(conn)}
                    aria-label="AutoClaw daily sign-in claim"
                    title={aci
                      ? `Daily sign-in: ${aci.outcome}${aci.message ? ` — ${aci.message}` : ''}`
                      : "Claim today's AutoClaw sign-in credits"}
                    class="flex h-11 sm:h-8 min-w-10 items-center justify-center gap-1 rounded-lg border px-2 text-[11px] font-medium tabular-nums transition-colors disabled:cursor-not-allowed disabled:opacity-60 {aci && (aci.outcome === 'claimed' || aci.outcome === 'done')
                      ? 'border-primary/30 bg-primary/5 text-primary hover:bg-primary/10'
                      : aci && aci.outcome === 'failed'
                        ? 'border-red-500/30 bg-red-500/5 text-red-600 dark:text-red-400'
                        : 'border-border-subtle bg-surface-2 text-text-muted'}"
                  >
                    <span class="material-symbols-outlined text-[15px] {aciBusy ? 'animate-spin' : ''}">
                      {aciBusy ? 'progress_activity' : 'event_available'}
                    </span>
                    <span>{aciLabel}</span>
                  </button>
                {/if}

                {#if supportsAutoPing(conn)}
                  {const autoPingProvider = $derived(conn.provider as AutoPingProvider)}
                  {const isAutoPingActive = $derived(autoPingMaps[autoPingProvider]?.[conn.id] === true)}
                  {const hasSchedule = $derived((
                      autoPingSchedules[autoPingProvider]?.[conn.id] as
                        | { enabled?: boolean }
                        | undefined
                    )?.enabled === true)}
                  <button
                    type="button"
                    onclick={() => toggleAutoPing(conn.id, conn.provider, !isAutoPingActive)}
                    title={AUTO_PING_TOOLTIPS[conn.provider]}
                    aria-label="Toggle auto-ping"
                    class="tap-target flex h-11 sm:h-8 w-8 items-center justify-center rounded-lg transition-colors hover:bg-surface-3 cursor-pointer {isAutoPingActive ? 'text-primary' : 'text-text-muted'}"
                  >
                    <span class="material-symbols-outlined text-[18px]">bolt</span>
                  </button>
                  <button
                    type="button"
                    onclick={() => (autoPingEditing = conn)}
                    title="Auto-ping schedule"
                    aria-label="Configure auto-ping schedule"
                    class="tap-target flex h-11 sm:h-8 w-8 items-center justify-center rounded-lg transition-colors hover:bg-surface-3 cursor-pointer {hasSchedule
                      ? 'text-primary'
                      : 'text-text-muted'}"
                  >
                    <span class="material-symbols-outlined text-[18px]">schedule</span>
                  </button>
                {/if}

                <!-- Refresh quota -->
                <button
                  type="button"
                  onclick={() => onRefreshProvider(conn.id, conn.provider)}
                  disabled={isLoading || rowBusy}
                  aria-label="Refresh quota"
                  title="Refresh quota"
                  class="tap-target flex h-11 sm:h-8 w-8 items-center justify-center rounded-lg text-text-muted transition-colors hover:bg-surface-3 hover:text-text-main disabled:opacity-50 cursor-pointer"
                >
                  <span
                    class="material-symbols-outlined text-[18px] {isLoading
                      ? 'animate-spin'
                      : ''}">refresh</span
                  >
                </button>

                <!-- Edit connection -->
                <button
                  type="button"
                  onclick={() => onEditConnection(conn)}
                  disabled={rowBusy}
                  aria-label="Edit connection"
                  title="Edit connection"
                  class="tap-target flex h-11 sm:h-8 w-8 items-center justify-center rounded-lg text-text-muted transition-colors hover:bg-surface-3 hover:text-primary disabled:opacity-50 cursor-pointer"
                >
                  <span class="material-symbols-outlined text-[18px]">edit</span>
                </button>

                <!-- Delete connection -->
                <button
                  type="button"
                  onclick={() => onDeleteConnection(conn.id)}
                  disabled={rowBusy}
                  aria-label="Delete connection"
                  title="Delete connection"
                  class="tap-target flex h-11 sm:h-8 w-8 items-center justify-center rounded-lg text-text-muted transition-colors hover:bg-red-500/10 hover:text-red-500 disabled:opacity-50 cursor-pointer"
                >
                  <span
                    class="material-symbols-outlined text-[18px] {deletingId === conn.id
                      ? 'animate-pulse'
                      : ''}">delete</span
                  >
                </button>

                <div
                  class="inline-flex items-center pl-0.5"
                  title={isActive ? 'Disable connection' : 'Enable connection'}
                >
                  <Toggle
                    size="sm"
                    checked={isActive}
                    disabled={rowBusy}
                    onChange={(nextActive) => onToggleConnectionActive(conn.id, nextActive)}
                  />
                </div>
              </div>
            </div>
          </div>

          <!-- Card body: quota rows -->
          <div class="px-2 py-1.5">
            {#if !isActive && offlineQuota && offDescription}
              <div class="flex items-center gap-2 mb-1">
                <span class="material-symbols-outlined shrink-0 text-[14px] text-text-muted/60">pause</span>
                <span class="text-xs font-medium text-text-muted">{offDescription.status}</span>
              </div>
              <p class="text-[10px] text-text-muted/70 leading-tight">{offDescription.detail}</p>
              {#if offlineQuota.quotaEntry}
                <QuotaTable
                  quotas={cachedVisibleQuotas}
                  compact
                  sortMode={conn.provider === 'codex' && quotaSortMode !== 'default'
                    ? (quotaSortMode as 'remaining-asc' | 'remaining-desc')
                    : 'default'}
                  showSortLabel={conn.provider === 'codex' && quotaSortMode !== 'default'}
                  onHideQuota={(quotaRow) => handleHideQuota(conn.provider, quotaRow)}
                />
                {#if offDescription.staleReset}
                  <p class="text-[10px] text-text-warning/80 leading-tight mt-1">This reading is stale — the account is turned off, so it can't be refreshed until turned back on.</p>
                {/if}
              {/if}
            {:else}
              {#if isLoading}
                <div class="py-3 text-center text-text-muted">
                  <span class="material-symbols-outlined text-[28px] animate-spin">progress_activity</span>
                </div>
              {:else if error}
                <div class="py-3 text-center">
                  <p class="text-xs text-text-muted">{error}</p>
                </div>
              {:else if quota?.message}
                <div class="py-3 text-center">
                  <p class="text-xs text-text-muted">{quota.message}</p>
                </div>
              {:else}
                <QuotaTable
                  quotas={visibleQuotas}
                  compact
                  sortMode={conn.provider === 'codex' && quotaSortMode !== 'default'
                    ? (quotaSortMode as 'remaining-asc' | 'remaining-desc')
                    : 'default'}
                  showSortLabel={conn.provider === 'codex' && quotaSortMode !== 'default'}
                  onHideQuota={(quotaRow) => handleHideQuota(conn.provider, quotaRow)}
                />
                {#if visibleQuotas.length === 0 && rawQuotas.length === 0}
                  <div class="py-3 text-center text-xs text-text-muted">
                    Account active. No quota limits tracked.
                  </div>
                {/if}
              {/if}
            {/if}
            {#if (offlineQuota?.quotaEntry ? cachedHiddenQuotaRows : hiddenQuotaRows).length > 0}
              <div
                class="mt-2 flex min-w-0 items-center gap-1 border-t border-border-subtle/60 pt-2 text-[10px] text-text-muted"
              >
                <span class="material-symbols-outlined shrink-0 text-[14px]">visibility_off</span>
                <span class="shrink-0">Hidden:</span>
                <div
                  class="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto whitespace-nowrap pb-2"
                >
                  {#each hiddenQuotaRows as quotaRow (getQuotaVisibilityKey(quotaRow))}
                    <button
                      type="button"
                      onclick={() => handleShowQuota(conn.provider, quotaRow)}
                      class="shrink-0 rounded-md border border-border-subtle px-1.5 py-0.5 transition-colors hover:bg-surface-3 hover:text-text-main"
                      title="Show this quota row"
                    >
                      {quotaRow.name}
                    </button>
                  {/each}
                </div>
              </div>
            {/if}
          </div>
        </div>
