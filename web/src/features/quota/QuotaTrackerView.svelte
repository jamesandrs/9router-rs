<script lang="ts">
  import { showAlertDialog } from '../../shared/lib/alertDialog'
  // Port of Next.js ProviderLimits page logic for the Go dashboard quota page.
  // Matches upstream behavior: paginated provider fetch, per-connection quota
  // fetch + localStorage cache, auto-refresh w/ countdown + page visibility,
  // Claude throttling, provider/account filters, codex sort, expiring-first,
  // bulk turn off empty / on available, quota hide/show via settings,
  // and per-connection refresh/toggle/delete actions.
  import { onMount, untrack } from 'svelte'
  import {
    api,
    type AutoClawCheckinResult,
    type ConnectionUsageResponse,
    type MiniMaxCheckinResult,
    type ProviderConnection,
  } from '../../api/client'
  import EditConnectionModal, {
    type ConnectionUpdate,
  } from '../connections/EditConnectionModal.svelte'
  import QuotaTrackerControls from './QuotaTrackerControls.svelte'
  import AutoClawCreditsCard from '../analytics/AutoClawCreditsCard.svelte'
  import AutoPingScheduleModal, {
    type AutoPingSaveResult,
    type AutoPingSchedule,
  } from './AutoPingScheduleModal.svelte'
  import QuotaResetModals from './QuotaResetModals.svelte'
  import QuotaProviderGroups from './QuotaProviderGroups.svelte'
  import QuotaPaginationFooter from './QuotaPaginationFooter.svelte'
  import {
    AUTO_PING_SETTINGS_KEYS,
    isActiveConn,
    isConnectionDepleted,
    isConnectionEligibleForBulkEnable,
    providerLabel,
    AUTO_REFRESH_STORAGE_KEY,
    CLAUDE_REFRESH_INTERVAL_MS,
    PROVIDER_ORDER_STORAGE_KEY,
    REFRESH_INTERVAL_MS,
    buildLoadingState,
    filterQuotaStateByConnections,
    getConnectionsEmptyMessage,
    groupConnectionsByProvider,
    orderProviderGroups,
    getProviderOptions,
    getQuotaCache,
    getSafePagination,
    getSafeTotals,
    parseQuotaData,
    setQuotaCache,
    shouldResetPage,
    sortVisibleConnections,
    type AutoPingProvider,
    type AutoPingScheduleEntry,
    type Pagination,
    type QuotaEntry,
    type QuotaVisibility,
    type Totals,
  } from './types'
  import { QUOTA_FETCH_CONCURRENCY, runQuotaFetchCycle, type QuotaFetchTarget } from './fetch'
  import { filterQuotaSupported, isQuotaReadAllowed } from './connections'

  const CONNECTIONS_PAGE_SIZE = 20

  /**
   * The shape one provider's auto-ping settings key holds on the server.
   *
   * Two independent halves, exactly as upstream stores them
   * (src/shared/services/quotaAutoPing.js:289-290): `connections` says which
   * accounts opt into the reactive ping, `schedules` says when each account is
   * pinged on its own wall-clock slots. The dashboard only edits the first
   * half today, so the second is carried along verbatim on every write.
   */
  interface AutoPingSettings {
    connections?: Record<string, boolean>
    schedules?: Record<string, unknown>
  }

  interface Props {
    connections?: ProviderConnection[]
  }

  let { connections: initialConns = [] }: Props = $props()

  // ─── State ─────────────────────────────────────────────────────────────────
  let connections = $state<ProviderConnection[]>([])
  let quotaData = $state<Record<string, QuotaEntry>>({})
  let quotaCache = $state<Record<string, QuotaEntry>>({})
  function readQuotaCache(): Record<string, QuotaEntry> {
    try {
      return getQuotaCache()
    } catch {
      return {}
    }
  }
  let quotaLoading = $state<Record<string, boolean>>({})
  let quotaErrors = $state<Record<string, string>>({})
  // MiniMax Code daily check-in: last outcome per account + per-row busy flag.
  let minimaxCheckins = $state<Record<string, MiniMaxCheckinResult>>({})
  let minimaxCheckinBusy = $state<Record<string, boolean>>({})
  // AutoClaw daily sign-in: last manually-claimed outcome per account + busy flag.
  // Reactive, but written ONLY by the operator's own click below — never by a
  // mount-time load. The mount load's extra request disturbed the quota fetch
  // cycle and detached every card button (autoPingSchedule failed 5/5 with
  // it, passed 5/5 without); a click happens after the cycle settles, so
  // updating the label then is safe.
  let autoclawCheckins = $state<Record<string, AutoClawCheckinResult>>({})
  let autoclawCheckinBusy = $state<Record<string, boolean>>({})
  let autoRefresh = $state(true)
  let hasHydratedAutoRefresh = $state(false)
  let refreshingAll = $state(false)
  let countdown = $state(60)
  let connectionsLoading = $state(true)
  let deletingId = $state<string | null>(null)
  let togglingId = $state<string | null>(null)
  let bulkToggling = $state(false)

  // Filters
  let providerFilter = $state('all')
  let providerOptions = $state<string[]>([])

  let accountFilter = $state('all')
  let quotaSortMode = $state('default')
  let expiringFirst = $state(false)

  // Pagination
  let page = $state(1)
  let pageSize = $state(CONNECTIONS_PAGE_SIZE)
  let customPageSizeInput = $state(String(CONNECTIONS_PAGE_SIZE))
  let pagination = $state<Pagination>({
    page: 1,
    pageSize: CONNECTIONS_PAGE_SIZE,
    total: 0,
    totalPages: 1,
  })
  let totals = $state<Totals>({ eligibleConnections: 0, providerFilteredConnections: 0 })

  // Quota visibility (hidden rows), persisted via /api/settings quotaVisibility
  let quotaVisibility = $state<QuotaVisibility>({})
  // Provider section order, kept per-browser: which provider the operator cares
  // about first is a reading preference for this screen, not a gateway policy.
  // Unknown ids are ignored at render time and new providers append, so a stale
  // list degrades instead of hiding a section.
  let providerOrder = $state<string[]>(readProviderOrder())
  let autoPingMaps = $state<Record<AutoPingProvider, Record<string, boolean>>>({
    claude: {},
    codex: {},
    'commandcode-goat': {},
  })
  // The schedule half of the same settings key. It is kept apart from
  // autoPingMaps because the two are independent: the switch says "ping this
  // account when its window resets", the schedule says "ping it at 09:30 /
  // 14:30 / 19:30". Writing one must not delete the other.
  let autoPingSchedules = $state<Record<AutoPingProvider, Record<string, AutoPingScheduleEntry>>>({
    claude: {},
    codex: {},
    'commandcode-goat': {},
  })

  // The connection whose auto-ping settings are being edited. Null closes the
  // modal; the modal seeds its own fields from the same two maps the row reads,
  // so opening it twice in a row cannot show a stale schedule.
  let autoPingEditing = $state<ProviderConnection | null>(null)

  // The operator's own zone for the schedule preview. The browser is the only
  // place that knows it, and it must not be the process default: the dashboard
  // and the scheduler can run in different zones (a container in UTC, a browser
  // in Asia/Ho_Chi_Minh), and a preview labelled with the wrong zone is worse
  // than no preview.
  const localTimezone = $derived(
    (() => {
      try {
        return Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC'
      } catch {
        return 'UTC'
      }
    })()
  )

  // Edit modal state. The modal itself owns its fields and payload (issue #158).
  let editingConnection = $state<ProviderConnection | null>(null)

  // Timers
  let intervalTimer: ReturnType<typeof setInterval> | null = null
  let countdownTimer: ReturnType<typeof setInterval> | null = null
  let tickCount = 0
  let mounted = $state(false)

  // ─── Helpers ───────────────────────────────────────────────────────────────

  // One controller covers both the connection list and its quota requests.
  let quotaCycleController: AbortController | null = null

  async function fetchQuotasFor(
    targets: QuotaFetchTarget[],
    visible: ProviderConnection[],
    force: boolean,
    signal: AbortSignal
  ): Promise<void> {
    const targetsToFetch = targets.filter((t) => isQuotaReadAllowed(t))
    quotaErrors = filterQuotaStateByConnections(quotaErrors, visible)
    quotaData = filterQuotaStateByConnections(quotaData, visible)
    quotaLoading = buildLoadingState(targetsToFetch)

    await runQuotaFetchCycle<ConnectionUsageResponse>({
      targets: targetsToFetch,
      signal,
      concurrency: QUOTA_FETCH_CONCURRENCY,
      force,
      fetch: (target, isForced) => api.getConnectionUsage(target.id, isForced, signal),
      onResult: (target, data) => {
        const quotaEntry: QuotaEntry = {
          quotas: parseQuotaData(target.provider, data),
          plan: data?.plan || null,
          message: data?.message || null,
          raw: data,
        }
        quotaData = { ...quotaData, [target.id]: quotaEntry }
        quotaErrors = { ...quotaErrors, [target.id]: '' }
        quotaLoading = { ...quotaLoading, [target.id]: false }
        setQuotaCache(target.id, quotaEntry)
        quotaCache = readQuotaCache()
      },
      onError: (target, error) => {
        quotaLoading = { ...quotaLoading, [target.id]: false }
        const message = error instanceof Error ? error.message : String(error)
        // 404-style: the connection was deleted underneath the page, which is
        // not a failure worth showing on a row that is about to disappear.
        if (message.toLowerCase().includes('not found')) return
        // A turned-off connection is refused by the backend (PR #2538); that
        // is operator state, not a quota failure. Keep the retained reading.
        if (/turned off/i.test(message)) return
        quotaErrors = { ...quotaErrors, [target.id]: message || 'Failed to fetch quota' }
      },
    })
  }

  let resetRequest = $state<{
    kind: 'codex' | 'glm' | 'zcode'
    conn: ProviderConnection | null
    n: number
  }>({
    kind: 'codex',
    conn: null,
    n: 0,
  })

  let resetCreditConsuming = $state(false)
  let glmResetCardConsuming = $state(false)
  let zcodeClaimConsuming = $state(false)

  // Saving the schedule modal writes BOTH halves in one payload: the mode radio
  // decides the reactive switch and the schedule entry together, so a save that
  // only sent `schedules` would leave the switch on and let the reactive ping
  // keep firing alongside the schedule the operator just chose.
  async function saveAutoPingSchedule(result: AutoPingSaveResult) {
    const conn = autoPingEditing
    autoPingEditing = null
    if (!conn) return

    const provider = conn.provider as AutoPingProvider
    const key = AUTO_PING_SETTINGS_KEYS[provider]
    if (!key) return

    const nextConnections = { ...autoPingMaps[provider], [conn.id]: result.reactive }
    const nextSchedules = { ...autoPingSchedules[provider], [conn.id]: result.schedule }

    autoPingMaps = { ...autoPingMaps, [provider]: nextConnections }
    autoPingSchedules = { ...autoPingSchedules, [provider]: nextSchedules }

    try {
      await api.updateSettings({
        [key]: { connections: nextConnections, schedules: nextSchedules },
      })
    } catch (err) {
      console.error('Failed to update autoPing schedule:', err)
    }
  }

  // Edit modal. Fields, probe and payload live in EditConnectionModal (issue
  // #158); this only decides when it opens and who refreshes the list.
  function openEditModal(conn: ProviderConnection) {
    editingConnection = conn
  }

  async function saveEditingConnection(payload: ConnectionUpdate) {
    if (!editingConnection) return
    await api.updateConnection(editingConnection.id, payload)
    editingConnection = null
    await loadQuotaPage()
  }

  // ─── Data loading ──────────────────────────────────────────────────────────
  async function fetchConnections(
    targetPage: number,
    signal: AbortSignal
  ): Promise<ProviderConnection[]> {
    try {
      const params = new URLSearchParams({
        page: String(targetPage),
        pageSize: String(pageSize),
        accountStatus: accountFilter,
        sort: 'priority',
      })
      if (providerFilter !== 'all') {
        params.set('provider', providerFilter)
      }
      const data = await api.getProvidersClientPage(params.toString(), signal)
      if (signal.aborted) return []
      const connectionList = filterQuotaSupported(data.connections || [])
      connections = connectionList
      providerOptions = getProviderOptions(data.providerOptions).filter((p) =>
        connectionList.some((c) => c.provider === p)
      )
      pagination = getSafePagination(data.pagination, pageSize)
      totals = getSafeTotals(data.totals, connectionList.length, pagination.total)
      page = data.pagination?.page || targetPage
      return connectionList
    } catch (error) {
      if (signal.aborted) return []
      console.error('Error fetching connections:', error)
      connections = []
      providerOptions = []
      pagination = { page: 1, pageSize, total: 0, totalPages: 1 }
      totals = { eligibleConnections: 0, providerFilteredConnections: 0 }
      return []
    }
  }

  // Refreshes one connection on its own. The per-row button must not cancel the
  // page-wide pass still working through the other rows, so this read owns its
  // controller and nothing else aborts it.
  async function fetchQuota(
    connectionId: string,
    provider: string,
    { force = false }: { force?: boolean } = {}
  ): Promise<void> {
    const target = { id: connectionId, provider }
    const conn = connections.find((c) => c.id === connectionId)
    if (!conn || !isQuotaReadAllowed(conn)) {
      quotaLoading = { ...quotaLoading, [connectionId]: false }
      return
    }
    quotaLoading = { ...quotaLoading, [connectionId]: true }
    quotaErrors = { ...quotaErrors, [connectionId]: '' }
    const controller = new AbortController()

    await runQuotaFetchCycle<ConnectionUsageResponse>({
      targets: [target],
      signal: controller.signal,
      force,
      fetch: (target, isForced) => api.getConnectionUsage(target.id, isForced, controller.signal),
      onResult: (target, data) => {
        const quotaEntry: QuotaEntry = {
          quotas: parseQuotaData(target.provider, data),
          plan: data?.plan || null,
          message: data?.message || null,
          raw: data,
        }
        quotaData = { ...quotaData, [target.id]: quotaEntry }
        quotaErrors = { ...quotaErrors, [target.id]: '' }
        quotaLoading = { ...quotaLoading, [target.id]: false }
        setQuotaCache(target.id, quotaEntry)
        quotaCache = readQuotaCache()
      },
      onError: (target, error) => {
        quotaLoading = { ...quotaLoading, [target.id]: false }
        const message = error instanceof Error ? error.message : String(error)
        if (message.toLowerCase().includes('not found')) return
        if (/turned off/i.test(message)) return
        quotaErrors = { ...quotaErrors, [target.id]: message || 'Failed to fetch quota' }
      },
    })
  }

  async function refreshProvider(connectionId: string, provider: string): Promise<void> {
    await fetchQuota(connectionId, provider, { force: true })
  }

  // MiniMax Code daily check-in (magpie's /checkin). The background loop claims
  // every 30 minutes when enabled; this reads the last outcome and lets the
  // operator claim one account right away.
  async function loadMiniMaxCheckins(): Promise<void> {
    try {
      const res = await api.getMiniMaxCheckins()
      minimaxCheckins = res.checkins || {}
    } catch {
      // The ledger is best-effort; a missing file just means no outcome yet.
    }
  }

  async function loadQuotaPage(
    force = false,
    shouldFetch?: (conn: ProviderConnection) => boolean
  ): Promise<void> {
    quotaCycleController?.abort()
    const controller = new AbortController()
    quotaCycleController = controller
    const { signal } = controller

    try {
      const visible = await fetchConnections(page, signal)
      if (signal.aborted) return
      connectionsLoading = false
      const targets = shouldFetch ? visible.filter(shouldFetch) : visible
      await fetchQuotasFor(targets, visible, force, signal)
    } catch (error) {
      console.error('Error loading quota page:', error)
    } finally {
      if (quotaCycleController === controller) {
        quotaCycleController = null
        refreshingAll = false
      }
    }
  }

  async function refreshAll(force = false): Promise<void> {
    if (refreshingAll || (!force && quotaCycleController)) return
    refreshingAll = true
    countdown = REFRESH_INTERVAL_MS / 1000

    // Throttle Claude: poll its quota every Nth auto-tick (manual force bypasses)
    const tick = ++tickCount
    const claudeEvery = Math.round(CLAUDE_REFRESH_INTERVAL_MS / REFRESH_INTERVAL_MS)
    await loadQuotaPage(
      force,
      (conn) => force || conn.provider !== 'claude' || tick % claudeEvery === 0
    )
  }

  // ─── Connection actions ────────────────────────────────────────────────────

  async function bulkSetActive(targetIds: string[], nextActive: boolean): Promise<void> {
    if (!targetIds.length || bulkToggling) return
    bulkToggling = true
    try {
      await Promise.allSettled(
        targetIds.map((id) =>
          api.updateConnection(id, { isActive: nextActive ? 1 : 0 }).then(() => {
            connections = connections.map((c) =>
              c.id === id ? { ...c, isActive: nextActive ? 1 : 0 } : c
            )
          })
        )
      )
      // Refetch only connections that are active after the toggle; off rows
      // keep their retained reading and are never read while disabled.
      const activeIds = targetIds.filter(
        (id) => connections.find((c) => c.id === id)?.isActive === 1
      )
      await Promise.all(
        activeIds.map((id) =>
          fetchQuota(id, connections.find((c) => c.id === id)?.provider || '', { force: true })
        )
      )
    } catch (error) {
      console.error('Error bulk toggling connections:', error)
    } finally {
      bulkToggling = false
    }
  }

  function handleDisableDepleted(): void {
    const ids = connections
      .filter((c) => isActiveConn(c) && isConnectionDepleted(c, quotaData))
      .map((c) => c.id)
    void bulkSetActive(ids, false)
  }

  function handleEnableAvailable(): void {
    const ids = connections
      .filter((c) => !isActiveConn(c) && isConnectionEligibleForBulkEnable(c, quotaData))
      .map((c) => c.id)
    void bulkSetActive(ids, true)
  }

  // ─── Quota visibility ──────────────────────────────────────────────────────

  // ─── Derived ───────────────────────────────────────────────────────────────
  let sortedConnections = $derived.by<ProviderConnection[]>(() =>
    sortVisibleConnections(connections, quotaData, expiringFirst, providerFilter, quotaSortMode)
  )

  // Group the sorted rows by provider so the tracker reads as collapsible
  // sections instead of one long flat list. Until the operator toggles a
  // section, the first provider opens and the rest start collapsed.
  let groupedConnections = $derived(
    orderProviderGroups(groupConnectionsByProvider(sortedConnections), providerOrder)
  )

  // ─── Provider section order ────────────────────────────────────────────────
  function readProviderOrder(): string[] {
    try {
      const raw = window.localStorage.getItem(PROVIDER_ORDER_STORAGE_KEY)
      const parsed: unknown = raw ? JSON.parse(raw) : null
      if (!Array.isArray(parsed)) return []
      return parsed.filter((id): id is string => typeof id === 'string')
    } catch {
      // A corrupt entry must not break the page: no saved order reads the same
      // as a never-arranged one.
      return []
    }
  }

  let hasEligibleConnections = $derived(totals.eligibleConnections > 0)
  let hasVisibleConnections = $derived(sortedConnections.length > 0)
  let emptyState = $derived(getConnectionsEmptyMessage(totals, providerFilter, accountFilter))
  let selectedProviderLabel = $derived(
    providerFilter === 'all' ? 'All providers' : providerLabel(providerFilter)
  )

  // ─── Auto-refresh lifecycle ────────────────────────────────────────────────
  function stopTimers(): void {
    if (intervalTimer) {
      clearInterval(intervalTimer)
      intervalTimer = null
    }
    if (countdownTimer) {
      clearInterval(countdownTimer)
      countdownTimer = null
    }
  }

  function startTimers(): void {
    stopTimers()
    intervalTimer = setInterval(() => {
      void refreshAll()
    }, REFRESH_INTERVAL_MS)
    countdownTimer = setInterval(() => {
      countdown = countdown <= 1 ? REFRESH_INTERVAL_MS / 1000 : countdown - 1
    }, 1000)
  }

  // Persist auto-refresh preference
  $effect(() => {
    if (!hasHydratedAutoRefresh) return
    window.localStorage.setItem(AUTO_REFRESH_STORAGE_KEY, String(autoRefresh))
  })

  // Start/stop timers on auto-refresh changes
  $effect(() => {
    if (!hasHydratedAutoRefresh) return
    if (autoRefresh) {
      startTimers()
    } else {
      stopTimers()
    }
    return () => stopTimers()
  })

  // Like upstream, load quotas for the visible accounts on mount and whenever
  // pagination or filters change.
  $effect(() => {
    if (!mounted) return
    void page
    void pageSize
    void accountFilter
    void providerFilter
    untrack(() => {
      void loadQuotaPage()
    })
  })

  // A filter is not navigation, so the URL is rewritten rather than pushed:
  // the back button must not walk through every provider the operator clicked
  // through. 'all' removes the parameter instead of pinning it.
  $effect(() => {
    void providerFilter
    if (!mounted) return
    const url = new URL(window.location.href)
    if (providerFilter && providerFilter !== 'all') {
      url.searchParams.set('provider', providerFilter)
    } else {
      url.searchParams.delete('provider')
    }
    if (url.href !== window.location.href) {
      window.history.replaceState(window.history.state, '', url)
    }
  })

  // An unknown provider yields an empty list and an empty dropdown, so the
  // deep link is released once the real option list is known.
  $effect(() => {
    if (!mounted || providerFilter === 'all') return
    if (providerOptions.length === 0) return
    if (providerOptions.includes(providerFilter)) return
    providerFilter = 'all'
  })

  // Hydrate quota cache so turned-off cards show the last known reading
  // instead of a stale empty state until the next fetch rewrites localStorage.
  quotaCache = readQuotaCache()

  onMount(() => {
    // Seed from props to avoid a flash of empty state
    if (initialConns.length > 0 && connections.length === 0) {
      connections = initialConns
    }

    // A ?provider= deep link must survive a reload and be shareable, so the
    // filter starts from the URL rather than always 'all'. An unknown value is
    // kept until the option list arrives, then dropped — ignoring it up front
    // would silently un-filter the page for anyone holding an old bookmark.
    const deepLinkProvider = new URLSearchParams(window.location.search).get('provider')
    if (deepLinkProvider) providerFilter = deepLinkProvider

    // Hydrate auto-refresh preference
    const stored = window.localStorage.getItem(AUTO_REFRESH_STORAGE_KEY)
    autoRefresh = stored === null ? true : stored === 'true'
    hasHydratedAutoRefresh = true

    // Load quota visibility settings
    api
      .getSettings()
      .then((s) => {
        const raw = s as unknown as Record<string, unknown>
        quotaVisibility = (raw?.quotaVisibility as QuotaVisibility) || {}
        // Nested shape from the server (Node parity): the settings key holds
        // two independent halves — the connections switch and the schedule map.
        const claudeConfig = raw?.claudeAutoPing as AutoPingSettings | undefined
        const codexConfig = raw?.codexAutoPing as AutoPingSettings | undefined
        const commandCodeConfig = raw?.['commandcode-goatAutoPing'] as AutoPingSettings | undefined

        autoPingMaps = {
          claude: claudeConfig?.connections || {},
          codex: codexConfig?.connections || {},
          'commandcode-goat': commandCodeConfig?.connections || {},
        }
        autoPingSchedules = {
          claude: claudeConfig?.schedules || {},
          codex: codexConfig?.schedules || {},
          'commandcode-goat': commandCodeConfig?.schedules || {},
        }
      })
      .catch(() => {})

    mounted = true
    void loadMiniMaxCheckins()
    // No AutoClaw ledger load here: the extra request on mount disturbed the
    // quota fetch cycle enough to detach every card button (autoPingSchedule
    // failed 5/5 with it, 5/5 without). The Claim label starts idle and is
    // filled by the operator's own click result.

    // Pause auto-refresh when tab hidden (Page Visibility API)
    function handleVisibilityChange(): void {
      if (document.hidden) {
        stopTimers()
      } else if (autoRefresh && hasHydratedAutoRefresh) {
        startTimers()
      }
    }
    document.addEventListener('visibilitychange', handleVisibilityChange)

    return () => {
      quotaCycleController?.abort()
      stopTimers()
      document.removeEventListener('visibilitychange', handleVisibilityChange)
    }
  })

  function handleAccountFilterChange(): void {
    page = 1
  }

  function selectProviderFilter(next: string): void {
    if (shouldResetPage(providerFilter, next)) page = 1
    providerFilter = next
  }
</script>

<div class="space-y-3">
  <QuotaTrackerControls
    bind:providerFilter
    bind:accountFilter
    bind:quotaSortMode
    bind:expiringFirst
    bind:autoRefresh
    {providerOptions}
    {selectedProviderLabel}
    {countdown}
    {refreshingAll}
    {bulkToggling}
    {providerLabel}
    onProviderFilterChange={selectProviderFilter}
    onAccountFilterChange={handleAccountFilterChange}
    onDisableDepleted={handleDisableDepleted}
    onEnableAvailable={handleEnableAvailable}
    onRefreshAll={() => refreshAll(true)}
  />

  <!-- Empty states -->
  {#if !connectionsLoading && !hasEligibleConnections}
    <div
      class="rounded-lg border border-border-subtle bg-surface p-3.5 text-center shadow-[var(--shadow-soft)]"
    >
      <span class="material-symbols-outlined text-[64px] text-text-muted opacity-20">
        {emptyState.icon}
      </span>
      <h3 class="mt-3 text-lg font-semibold text-text-main">{emptyState.title}</h3>
      <p class="mx-auto mt-2 max-w-md text-sm text-text-muted">{emptyState.description}</p>
    </div>
  {:else if !connectionsLoading && !hasVisibleConnections}
    <div
      class="rounded-lg border border-border-subtle bg-surface p-3.5 text-center shadow-[var(--shadow-soft)]"
    >
      <span class="material-symbols-outlined text-[64px] text-text-muted opacity-20">
        {emptyState.icon}
      </span>
      <h3 class="mt-3 text-lg font-semibold text-text-main">{emptyState.title}</h3>
      <p class="mx-auto mt-2 max-w-md text-sm text-text-muted">{emptyState.description}</p>
    </div>
  {:else}
    <QuotaProviderGroups
      {groupedConnections}
      bind:providerOrder
      bind:connections
      {quotaData}
      {quotaCache}
      {quotaLoading}
      {quotaErrors}
      bind:minimaxCheckins
      bind:minimaxCheckinBusy
      bind:autoclawCheckins
      bind:autoclawCheckinBusy
      bind:deletingId
      bind:togglingId
      {quotaSortMode}
      bind:quotaVisibility
      bind:autoPingMaps
      bind:autoPingSchedules
      bind:autoPingEditing
      bind:resetRequest
      {resetCreditConsuming}
      {glmResetCardConsuming}
      {zcodeClaimConsuming}
      onEditConnection={openEditModal}
      onRefreshProvider={refreshProvider}
      onLoadQuotaPage={loadQuotaPage}
      onFetchQuota={fetchQuota}
    />

    <QuotaPaginationFooter
      bind:page
      bind:pageSize
      bind:customPageSizeInput
      {pagination}
      {connectionsLoading}
      {refreshingAll}
    />
  {/if}
  <!-- AutoClaw credits: the desktop agent's Zai account points, from the local
       snapshot. Renders nothing when the snapshot is absent, so a host without
       AutoClaw never sees a broken panel. -->
  <AutoClawCreditsCard />
</div>

{#if editingConnection}
  <EditConnectionModal
    connection={editingConnection}
    onClose={() => (editingConnection = null)}
    onSave={saveEditingConnection}
    onSaveError={(message) => void showAlertDialog(message)}
    testLabel="Test"
  />
{/if}

{#if autoPingEditing}
  <AutoPingScheduleModal
    open
    connectionName={autoPingEditing.name ?? undefined}
    reactive={
      autoPingMaps[autoPingEditing.provider as AutoPingProvider]?.[autoPingEditing.id] === true
    }
    schedule={
      (autoPingSchedules[autoPingEditing.provider as AutoPingProvider]?.[
        autoPingEditing.id
      ] as AutoPingSchedule | null) ?? null
    }
    timezone={localTimezone}
    onClose={() => (autoPingEditing = null)}
    onSave={saveAutoPingSchedule}
  />
{/if}

<QuotaResetModals
  request={resetRequest}
  onQuotaRefresh={refreshProvider}
  bind:resetCreditConsuming
  bind:glmResetCardConsuming
  bind:zcodeClaimConsuming
/>
