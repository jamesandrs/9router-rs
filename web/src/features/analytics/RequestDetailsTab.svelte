<script lang="ts">
  import type { Snippet } from 'svelte'
  import { RefreshCw, X } from 'lucide-svelte'
  import Badge from '../../shared/ui/Badge.svelte'
  import Button from '../../shared/ui/Button.svelte'
  import Card from '../../shared/ui/Card.svelte'
  import ProviderArtwork from '../providers/ProviderArtwork.svelte'
  import { api, normalizeLastError, type ProviderConnection } from '../../api/client'
  import UsageDashboard from './UsageDashboard.svelte'
  import JsonPayloadTree from './JsonPayloadTree.svelte'
  import {
    isPanelVisible,
    saveUsagePanels,
    setPanelVisible,
  } from '../../shared/lib/usagePanel.svelte'
  import { copyToClipboard } from '../../shared/lib/clipboard'
  import { showAlertDialog, showConfirmDialog } from '../../shared/lib/alertDialog'
  import {
    cachedTokensFor,
    calculateTPS,
    getInputTokens,
    getOutputTokens,
    fmt,
    formatDuration,
    providerDisplayName,
    timeAgo,
    formatLocalTimestamp,
    formatDetailStatus,
    extractDetailError,
    detailCaps,
    detailHeaders,
    redactedDetailForDisplay,
    type RequestDetailItem,
  } from './types'
  import {
    apiKeyNameOf,
    boundedJsonText,
    cacheSourceOf,
    clientOf,
    COLUMNS_STORAGE_KEY,
    correlationCounts,
    correlationGroups,
    correlationGroupStatus,
    countNewRowIds,
    latestPerCorrelation,
    logFacetOptions,
    logStats,
    logTotals,
    parseRefreshInterval,
    REFRESH_INTERVALS,
    REFRESH_INTERVAL_STORAGE_KEY,
    isPendingRow,
    correlationIdOf,
    exportRowsJson,
    failoverFromOf,
    filterRows,
    isFailoverRow,
    isOkRow,
    LOG_COLUMNS,
    nextSort,
    parseVisibleColumns,
    payloadCopyText,
    pipelinePayloadsOf,
    pipelineSectionsOf,
    sseEventsOf,
    serializeVisibleColumns,
    shortCorrelation,
    sortRows,
    STATUS_FILTERS,
    streamChunksOf,
    toggleColumn,
    tokensSavedOf,
    egressLabelOf,
    warpRoutedOf,
    toolCallsOf,
    tpsOf,
    ttftMsOf,
    type ColumnId,
    type LogRow,
    type SortDir,
    type SortKey,
    type StatusFilter,
  } from './requestLog'
  import { costIn } from '../../shared/lib/currency.svelte'
  import { pushEscapeHandler } from '../../shared/ui/escapeStack'

  interface Props {
    details?: RequestDetailItem[]
    detailsTotal?: number
    detailsPage?: number
    detailsLoading?: boolean
    onPageChange: (page: number) => void
    /** Set when the read failed, so the table below is not read as current. */
    detailsError?: string
    onRefresh: (silent?: boolean) => void
    onServerFilter?: (q: string, status: string) => void
    /** Custom provider nodes, so a synthetic id renders as its configured name. */
    providerNodes?: { id: string; name?: string }[]
    connections?: ProviderConnection[]
    /** Extra toolbar controls (the window selector) inside the card. */
    toolbar?: Snippet
  }

  let {
    details = [],
    detailsTotal = 0,
    detailsPage = 1,
    detailsLoading = false,
    detailsError = '',
    onPageChange,
    onRefresh,
    onServerFilter,
    providerNodes = [],
    connections = [],
    toolbar,
  }: Props = $props()

  let selectedDetail = $state<RequestDetailItem | null>(null)
  let searchFilter = $state('')
  let statusFilter = $state<StatusFilter>('all')
  let correlationFilter = $state('')
  let sortKey = $state<SortKey>('time')
  let sortDir = $state<SortDir>('desc')
  let columnsOpen = $state(false)
  let liveTail = $state(true)
  // OmniRoute grouped view: latest row per correlation group only.
  let groupedView = $state(false)
  let correlationDraft = $state('')
  // Facet selects/chips drive the one server query (q matches provider,
  // model, api-key name, correlation), so they filter before paging,
  // not just the loaded page. Last facet wins; the search box shows it.
  let facetValue = $state('')
  let refreshSec = $state(
    parseRefreshInterval(
      typeof localStorage !== 'undefined'
        ? localStorage.getItem(REFRESH_INTERVAL_STORAGE_KEY)
        : null
    )
  )

  function setFacet(value: string) {
    facetValue = value
    searchFilter = value
  }

  function setCorrelation(id: string) {
    correlationFilter = id
    correlationDraft = id
    // Server q carries the correlation id too, so the whole group
    // loads across pages instead of only this page's slice.
    facetValue = id
    searchFilter = id
  }

  function clearFilters() {
    searchFilter = ''
    facetValue = ''
    correlationFilter = ''
    correlationDraft = ''
    statusFilter = 'all'
    groupedView = false
  }
  // Pause badge by id delta, not total delta: at the retention
  // cap the total stops growing while new rows still arrive.
  let seenIds = $state<ReadonlySet<string>>(new Set())
  let pausedNew = $state(0)
  let newRows = $derived(liveTail ? 0 : pausedNew)
  $effect(() => {
    if (!liveTail) {
      seenIds = new Set(details.map((d) => d.id).filter(Boolean) as string[])
      pausedNew = 0
      const id = setInterval(async () => {
        try {
          const res = await api.getRequestDetails(50, 0)
          if (Array.isArray(res?.details)) pausedNew = countNewRowIds(seenIds, res.details)
        } catch {
          /* keep last count */
        }
      }, refreshSec * 1000)
      return () => clearInterval(id)
    }
    const id = setInterval(() => {
      if (detailsPage === 1) onRefresh(true)
    }, refreshSec * 1000)
    return () => clearInterval(id)
  })
  // Search/status go to the server (filters before paging);
  // the client filter still narrows the page instantly.
  $effect(() => {
    const q = searchFilter.trim()
    const status = statusFilter
    const id = setTimeout(() => onServerFilter?.(q, status), 300)
    return () => clearTimeout(id)
  })
  // Column set persists across visits; a corrupt/stale stored value falls
  // back to the defaults inside parseVisibleColumns.
  let visibleColumns = $state<ColumnId[]>(
    parseVisibleColumns(
      typeof localStorage !== 'undefined' ? localStorage.getItem(COLUMNS_STORAGE_KEY) : null
    )
  )
  let detailTab = $state<'overview' | 'pipeline' | 'headers' | 'error' | 'raw'>('overview')
  let payloadMode = $state<'pretty' | 'raw'>('pretty')
  let detailLoading = $state(false)
  let detailError = $state('')

  const visibleColumnDefs = $derived(LOG_COLUMNS.filter((c) => visibleColumns.includes(c.id)))

  function toggleVisibleColumn(id: ColumnId) {
    visibleColumns = toggleColumn(visibleColumns, id)
    try {
      localStorage.setItem(COLUMNS_STORAGE_KEY, serializeVisibleColumns(visibleColumns))
    } catch {
      // Private-mode storage failure: columns still toggle for this visit.
    }
  }

  function clickSort(key: SortKey) {
    const next = nextSort({ key: sortKey, dir: sortDir }, key)
    sortKey = next.key
    sortDir = next.dir
  }

  function exportFiltered() {
    const blob = new Blob([exportRowsJson(displayDetails)], { type: 'application/json' })
    const url = URL.createObjectURL(blob)
    const a = document.createElement('a')
    a.href = url
    a.download = `request-log-${new Date().toISOString().slice(0, 19).replace(/[:T]/g, '-')}.json`
    a.click()
    URL.revokeObjectURL(url)
  }

  // The list response carries only what the table renders — the request
  // messages and response body stay server-side until a row is opened, which
  // keeps a page at a few KB instead of a few hundred. Clicking View therefore
  // opens the modal on the summary fields and fills in the rest once the
  // by-id read lands.
  async function openDetail(item: RequestDetailItem, preserveTab = false) {
    // The payload modal is one of the panels Settings can hide; the row keeps
    // its cursor and click handler, so the guard is what stops an invisible
    // dialog from opening behind a hidden section.
    if (!isPanelVisible('details.payload')) return
    selectedDetail = item
    if (!preserveTab) detailTab = 'overview'
    payloadMode = 'pretty'
    detailError = ''
    const id = item.id
    if (!id) {
      detailError = 'This row has no id, so its full payload cannot be loaded.'
      return
    }
    detailLoading = true
    try {
      const res = await api.getRequestDetail(id)
      // A newer row opened while this read was in flight wins.
      if (selectedDetail?.id === id && res?.detail) {
        selectedDetail = { ...selectedDetail, ...(res.detail as RequestDetailItem) }
      }
    } catch (err) {
      if (selectedDetail?.id === id) {
        detailError = normalizeLastError(err) || 'The full payload could not be loaded.'
      }
    } finally {
      detailLoading = false
    }
  }

  // A pending detail stays live: poll its by-id read for
  // elapsed/JSON/headers, and when the flight ends (the
  // pending id 404s) follow the same correlation to the
  // completed/failed row instead of freezing on pending.
  $effect(() => {
    const current = selectedDetail
    if (!current || !isPendingRow(current as LogRow) || !current.id) return
    const pendingId = current.id
    const correlation = correlationIdOf(current as LogRow)
    let stopped = false
    const tick = async () => {
      try {
        const res = await api.getRequestDetail(pendingId)
        if (!stopped && selectedDetail?.id === pendingId && res?.detail) {
          selectedDetail = { ...selectedDetail, ...(res.detail as RequestDetailItem) }
          return
        }
      } catch {
        /* flight ended or transient: fall through to the row search */
      }
      if (stopped || selectedDetail?.id !== pendingId) return
      const done = details.find(
        (row) =>
          row.id !== pendingId &&
          !isPendingRow(row as LogRow) &&
          correlation &&
          correlationIdOf(row as LogRow) === correlation
      )
      if (done) {
        stopped = true
        void openDetail(done, true)
      } else {
        onRefresh(true)
      }
    }
    const id = setInterval(() => void tick(), 2000)
    return () => {
      stopped = true
      clearInterval(id)
    }
  })

  // Escape closes the detail dialog, through the shared stack so a dialog
  // stacked above it is dismissed first.
  $effect(() => {
    if (!selectedDetail) return
    return pushEscapeHandler(closeDetail)
  })

  function closeDetail() {
    selectedDetail = null
    detailError = ''
  }

  function resolveAccount(item: RequestDetailItem | null | undefined): {
    name: string
    email?: string
  } {
    if (!item) return { name: 'Default' }
    if (item.account) {
      if (item.account.includes('@')) {
        return { name: item.connName || item.account, email: item.account }
      }
      return { name: item.account, email: item.connEmail }
    }
    if (item.connName) return { name: item.connName, email: item.connEmail }
    if (item.connEmail) return { name: item.connEmail, email: item.connEmail }
    if (item.connectionId) {
      const conn = connections.find((c) => c.id === item.connectionId)
      if (conn?.name) return { name: conn.name, email: conn.email || undefined }
      if (conn?.email) return { name: conn.email, email: conn.email }
      return { name: item.connectionId }
    }
    return { name: 'Default' }
  }

  let filteredDetails = $derived(
    filterRows(
      details as LogRow[],
      {
        query: searchFilter,
        status: statusFilter,
        correlationId: correlationFilter || undefined,
      },
      (item) => resolveAccount(item).name
    )
  )
  let displayDetails = $derived(
    sortRows(
      groupedView ? latestPerCorrelation(filteredDetails) : filteredDetails,
      sortKey,
      sortDir
    )
  )
  // Header badges + facet options are page-scoped (the stored total is
  // the server's); totals follow the filtered view actually shown.
  let stats = $derived(logStats(details as LogRow[]))
  let facets = $derived(logFacetOptions(details as LogRow[]))
  let totals = $derived(logTotals(displayDetails))
  let groups = $derived(correlationGroups(details as LogRow[]))
  // Group sizes are counted over the whole page, not the filtered view, so
  // the ×N badge stays truthful while a filter is narrowing the list.
  let correlationGroupCounts = $derived(correlationCounts(details as LogRow[]))
  let hasActiveFilter = $derived(
    Boolean(searchFilter.trim() || correlationFilter || statusFilter !== 'all' || groupedView)
  )
</script>

{#snippet rowChips(item: LogRow)}
  {const corr = $derived(correlationIdOf(item))}
  {const groupSize = $derived(corr ? (correlationGroupCounts.get(corr) ?? 1) : 1)}
  {const groupStatus = $derived(
    corr && groupSize > 1 ? correlationGroupStatus(groups.get(corr) ?? []) : null
  )}
  {const failover = $derived(failoverFromOf(item))}
  {const tools = $derived(toolCallsOf(item))}
  <!-- Row chips carry only what changes the reading of the row
       (OmniRoute): pending, group outcome, failover, combo, tools.
       Attempt/cache/chunks/correlation-singleton live in the detail. -->
  {#if
    isPendingRow(item) ||
    groupStatus ||
    failover ||
    isFailoverRow(item) ||
    item.combo ||
    tools ||
    warpRoutedOf(item) ||
    (item.requestedModel && item.requestedModel !== item.model)
  }
    <div class="mt-0.5 flex flex-wrap items-center gap-1 font-sans">
      {#if isPendingRow(item)}
        <span
          class="rounded-full bg-amber-500/10 border border-amber-500/25 px-1.5 py-px text-[10px] text-amber-600 dark:text-amber-300"
        >
          pending{item.elapsedMs ? ` · ${formatDuration(item.elapsedMs)}` : ''}
        </span>
      {/if}
      {#if corr && groupSize > 1}
        <button
          type="button"
          title={`Correlation ${corr} (${groupSize} requests) — click to filter`}
          onclick={(e) => {
            e.stopPropagation()
            if (correlationFilter === corr) clearFilters()
            else setCorrelation(corr)
          }}
          class="inline-flex items-center gap-0.5 rounded-full border px-1.5 py-px text-[10px] font-code cursor-pointer {groupStatus ===
          'healed'
            ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-600 dark:text-emerald-300'
            : groupStatus === 'failed'
              ? 'border-red-500/30 bg-red-500/10 text-red-600 dark:text-red-300'
              : 'border-border bg-surface-2 text-text-muted hover:text-text-main'}"
        >
          <span class="material-symbols-outlined text-[11px]">hub</span>
          {shortCorrelation(corr)}×{groupSize}{groupStatus === 'healed'
            ? ' healed'
            : groupStatus === 'failed'
              ? ' failed'
              : ''}
        </button>
      {/if}
      {#if failover || isFailoverRow(item)}
        <span
          class="rounded-full bg-amber-500/10 border border-amber-500/25 px-1.5 py-px text-[10px] text-amber-600 dark:text-amber-300"
          title={failover ? `Failed over from ${failover}` : 'Served after failover'}
        >
          failover{failover ? ` ← ${failover}` : ''}
        </span>
      {/if}
      {#if item.requestedModel && item.requestedModel !== item.model}
        <span
          class="rounded-full bg-sky-500/10 border border-sky-500/25 px-1.5 py-px text-[10px] text-sky-600 dark:text-sky-300"
          title={`Requested ${item.requestedModel}, resolved ${item.model}`}
        >
          requested {item.requestedModel} → {item.model}
        </span>
      {/if}
      {#if item.combo}
        <span
          class="rounded-full bg-purple-500/10 border border-purple-500/20 px-1.5 py-px text-[10px] font-code text-purple-500"
        >
          {item.combo}
        </span>
      {/if}
      {#if warpRoutedOf(item)}
        <span
          class="inline-flex items-center gap-0.5 rounded-full bg-sky-500/10 border border-sky-500/25 px-1.5 py-px text-[10px] text-sky-600 dark:text-sky-300"
          title="Routed through Warp egress"
        >
          <span class="material-symbols-outlined text-[11px]">cloud</span>
          Warp
        </span>
      {/if}
      {#if tools}
        <span
          class="rounded-full bg-surface-2 border border-border px-1.5 py-px text-[10px] text-text-muted"
        >
          {tools} tool{tools === 1 ? '' : 's'}
        </span>
      {/if}
    </div>
  {/if}
{/snippet}

<svelte:window
  onclick={(e) => {
    if (columnsOpen && !(e.target as HTMLElement).closest('[data-columns-menu]')) {
      columnsOpen = false
    }
  }}
/>

<UsageDashboard />

{#if isPanelVisible('details.requests')}
  <Card padding="none" class="overflow-hidden border border-border">
    <!-- OmniRoute RequestLoggerV2 layout: live header + stat badges,
         facet filter row, quick-filter chips. No hard refresh: the
         live tail merges rows by id on the chosen cadence. -->
    <div class="px-3 py-2 border-b border-border flex flex-col gap-2 bg-surface-2">
      <div class="flex flex-wrap items-center gap-1.5">
        <button
          type="button"
          onclick={() => {
            liveTail = !liveTail
            if (liveTail) onRefresh()
          }}
          aria-pressed={liveTail}
          aria-label={liveTail ? 'Pause live tail' : 'Resume live tail'}
          class="inline-flex h-7 items-center gap-1.5 rounded-full border px-2.5 text-[11px] font-semibold cursor-pointer {liveTail
            ? 'border-red-500/30 bg-red-500/10 text-red-600 dark:text-red-300'
            : 'border-border bg-surface text-text-muted'}"
        >
          <span
            aria-hidden="true"
            class="h-2 w-2 rounded-full {liveTail ? 'bg-red-500 animate-pulse' : 'bg-text-muted'}"
          ></span>
          {liveTail ? 'Live' : `Paused${newRows ? ` · ${newRows} new` : ''}`}
        </button>
        <div
          class="flex flex-wrap items-center gap-1.5 font-code text-[11px]"
          title="Counts on this page; stored total is server-side"
        >
          <span class="rounded-full border border-border bg-surface px-2 py-0.5 text-text-main">
            {detailsTotal.toLocaleString()} stored
          </span>
          {#if stats.pending}
            <span
              class="rounded-full border border-amber-500/30 bg-amber-500/10 px-2 py-0.5 text-amber-600 dark:text-amber-300"
            >
              {stats.pending} running
            </span>
          {/if}
          <span
            class="rounded-full border border-emerald-500/25 bg-emerald-500/10 px-2 py-0.5 text-emerald-600 dark:text-emerald-300"
          >
            {stats.ok} ok
          </span>
          {#if stats.error}
            <span
              class="rounded-full border border-red-500/30 bg-red-500/10 px-2 py-0.5 text-red-600 dark:text-red-300"
            >
              {stats.error} err
            </span>
          {/if}
          {#if stats.combo}
            <span
              class="rounded-full border border-purple-500/25 bg-purple-500/10 px-2 py-0.5 text-purple-500"
            >
              {stats.combo} combo
            </span>
          {/if}
          {#if stats.apiKeys}
            <span class="rounded-full border border-border bg-surface px-2 py-0.5 text-text-muted">
              {stats.apiKeys} keys
            </span>
          {/if}
          {#if hasActiveFilter}
            <span class="text-text-muted">showing {displayDetails.length} of {details.length}</span>
          {/if}
        </div>
        <div class="ml-auto flex items-center gap-1.5">
          {#if toolbar}
            {@render toolbar()}
          {/if}
          <label class="flex items-center gap-1 text-[11px] text-text-muted">
            <span class="material-symbols-outlined text-[14px]" aria-hidden="true">timer</span>
            <select
              aria-label="Live refresh interval"
              title="Live refresh interval"
              value={String(refreshSec)}
              onchange={(e) => {
                refreshSec = parseRefreshInterval(e.currentTarget.value)
                try {
                  localStorage.setItem(REFRESH_INTERVAL_STORAGE_KEY, String(refreshSec))
                } catch {
                  /* cadence still applies this visit */
                }
              }}
              class="h-7 rounded-lg border border-border bg-surface px-1.5 text-[11px] text-text-main focus:outline-none focus:border-brand-500 cursor-pointer"
            >
              {#each REFRESH_INTERVALS as sec (sec)}
                <option value={String(sec)}>{sec}s</option>
              {/each}
            </select>
          </label>
          <Button
            variant="secondary"
            size="sm"
            onclick={() => onRefresh()}
            disabled={detailsLoading}
            aria-label="Refresh request logs"
          >
            <RefreshCw class="w-3.5 h-3.5 sm:mr-1 {detailsLoading ? 'animate-spin' : ''}" />
            <span class="hidden sm:inline">Refresh</span>
          </Button>
        </div>
      </div>

      <div class="flex flex-wrap items-center gap-2">
        <div class="relative min-w-40 flex-1 sm:flex-none">
          <span
            class="material-symbols-outlined pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-[15px] text-text-subtle"
            aria-hidden="true"
          >
            search
          </span>
          <input
            type="text"
            placeholder="Model, provider, correlation, client..."
            aria-label="Search request logs"
            bind:value={searchFilter}
            class="w-full sm:w-64 rounded-lg border border-border bg-surface pl-8 pr-3 py-1.5 text-xs text-text-main focus:outline-none focus:border-brand-500"
          />
        </div>
        <div class="relative min-w-32 flex-1 sm:flex-none">
          <span
            class="material-symbols-outlined pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-[15px] text-text-subtle"
            aria-hidden="true"
          >
            tag
          </span>
          <input
            type="text"
            placeholder="Correlation ID"
            aria-label="Filter by correlation ID"
            bind:value={correlationDraft}
            onkeydown={(e) => {
              if (e.key === 'Enter') setCorrelation(correlationDraft.trim())
            }}
            onchange={() => setCorrelation(correlationDraft.trim())}
            class="w-full sm:w-44 rounded-lg border border-border bg-surface pl-8 pr-3 py-1.5 font-code text-xs text-text-main focus:outline-none focus:border-brand-500"
          />
        </div>
        <button
          type="button"
          aria-pressed={groupedView}
          onclick={() => (groupedView = !groupedView)}
          title={groupedView ? 'Show all rows' : 'Grouped: latest row per correlation group'}
          class="inline-flex h-8 items-center gap-1 rounded-lg border px-2.5 text-[11px] font-medium cursor-pointer {groupedView
            ? 'border-purple-500/40 bg-purple-500/10 text-purple-500'
            : 'border-border bg-surface text-text-muted hover:text-text-main'}"
        >
          <span class="material-symbols-outlined text-[14px]" aria-hidden="true">
            {groupedView ? 'unfold_less' : 'unfold_more'}
          </span>
          {groupedView ? 'Grouped' : 'All rows'}
        </button>
        <select
          aria-label="Filter by provider"
          value={facets.providers.some((o) => o.value === facetValue) ? facetValue : ''}
          onchange={(e) => setFacet(e.currentTarget.value)}
          class="h-8 min-w-32 flex-1 sm:flex-none rounded-lg border border-border bg-surface px-2 text-xs text-text-main focus:outline-none focus:border-brand-500 cursor-pointer"
        >
          <option value="">All providers</option>
          {#each facets.providers as option (option.value)}
            <option value={option.value}>
              {providerDisplayName(option.value, providerNodes)} ({option.count})
            </option>
          {/each}
        </select>
        <select
          aria-label="Filter by model"
          value={facets.models.some((o) => o.value === facetValue) ? facetValue : ''}
          onchange={(e) => setFacet(e.currentTarget.value)}
          class="h-8 min-w-36 flex-1 sm:flex-none rounded-lg border border-border bg-surface px-2 text-xs text-text-main focus:outline-none focus:border-brand-500 cursor-pointer"
        >
          <option value="">All models</option>
          {#each facets.models as option (option.value)}
            <option value={option.value}>{option.value} ({option.count})</option>
          {/each}
        </select>
        <select
          aria-label="Filter by API key"
          value={facets.apiKeys.some((o) => o.value === facetValue) ? facetValue : ''}
          onchange={(e) => setFacet(e.currentTarget.value)}
          class="h-8 min-w-32 flex-1 sm:flex-none rounded-lg border border-border bg-surface px-2 text-xs text-text-main focus:outline-none focus:border-brand-500 cursor-pointer"
        >
          <option value="">All API keys</option>
          {#each facets.apiKeys as option (option.value)}
            <option value={option.value}>{option.value} ({option.count})</option>
          {/each}
        </select>
        <select
          aria-label="Sort request logs"
          title="Sort request logs"
          value={`${sortKey}:${sortDir}`}
          onchange={(e) => {
            const [key, dir] = e.currentTarget.value.split(':')
            sortKey = key as SortKey
            sortDir = dir as SortDir
          }}
          class="h-8 min-w-32 flex-1 sm:flex-none rounded-lg border border-border bg-surface px-2 text-xs text-text-main focus:outline-none focus:border-brand-500 cursor-pointer"
        >
          <option value="time:desc">Newest first</option>
          <option value="time:asc">Oldest first</option>
          <option value="tokens:desc">Tokens ↓</option>
          <option value="tokens:asc">Tokens ↑</option>
          <option value="duration:desc">Duration ↓</option>
          <option value="duration:asc">Duration ↑</option>
          <option value="ttft:desc">TTFT ↓</option>
          <option value="tps:desc">TPS ↓</option>
          <option value="cost:desc">Cost ↓</option>
          <option value="status:desc">Errors first</option>
          <option value="model:asc">Model A–Z</option>
          <option value="model:desc">Model Z–A</option>
        </select>
        <!-- Column toggles (persisted); desktop table only, so hidden
             on mobile where rows render as cards. -->
        <div class="relative hidden sm:block" data-columns-menu>
          <Button variant="secondary" size="sm" onclick={() => (columnsOpen = !columnsOpen)}>
            <span class="material-symbols-outlined text-[14px] mr-1">view_column</span>
            Columns
          </Button>
          {#if columnsOpen}
            <div
              class="absolute right-0 z-20 mt-1 w-48 max-h-72 overflow-y-auto rounded-lg border border-border bg-surface p-1.5 shadow-lg"
              role="menu"
              aria-label="Toggle columns"
            >
              {#each LOG_COLUMNS as col (col.id)}
                <label
                  class="flex items-center gap-2 rounded px-1.5 py-1 text-[11px] text-text-main hover:bg-surface-2 cursor-pointer"
                >
                  <input
                    type="checkbox"
                    checked={visibleColumns.includes(col.id)}
                    onchange={() => toggleVisibleColumn(col.id)}
                    class="accent-brand-500"
                  />
                  {col.label}
                </label>
              {/each}
            </div>
          {/if}
        </div>
      </div>

      <div class="flex items-center gap-1.5">
        <div
          class="flex min-w-0 flex-1 items-center gap-1.5 overflow-x-auto pb-0.5"
          role="group"
          aria-label="Quick filters"
        >
          {#each STATUS_FILTERS as option (option.value)}
            <button
              type="button"
              onclick={() => (statusFilter = statusFilter === option.value ? 'all' : option.value)}
              aria-pressed={statusFilter === option.value}
              class="inline-flex h-7 shrink-0 items-center gap-1 rounded-full border px-2.5 text-[11px] font-medium cursor-pointer {statusFilter ===
              option.value
                ? option.value === 'error' || option.value === 'error-warn'
                  ? 'border-red-500/40 bg-red-500/15 text-red-600 dark:text-red-300'
                  : option.value === 'warn'
                    ? 'border-amber-500/40 bg-amber-500/15 text-amber-600 dark:text-amber-300'
                    : option.value === 'ok'
                      ? 'border-emerald-500/40 bg-emerald-500/15 text-emerald-600 dark:text-emerald-300'
                      : option.value === 'combo' || option.value === 'failover'
                        ? 'border-purple-500/40 bg-purple-500/15 text-purple-500'
                        : option.value === 'pending'
                          ? 'border-amber-500/40 bg-amber-500/15 text-amber-600 dark:text-amber-300'
                          : 'border-brand-500/50 bg-brand-500/15 text-text-main'
                : 'border-border bg-surface text-text-muted hover:text-text-main'}"
            >
              {#if option.icon}
                <span class="material-symbols-outlined text-[13px]" aria-hidden="true">
                  {option.icon}
                </span>
              {/if}
              {option.label}
            </button>
          {/each}
          {#if facets.providers.length > 0}
            <span aria-hidden="true" class="mx-0.5 h-5 w-px shrink-0 bg-border"></span>
            {#each facets.providers as option (option.value)}
              {const active = $derived(
                facetValue === option.value && searchFilter === option.value
              )}
              <button
                type="button"
                aria-pressed={active}
                onclick={() => setFacet(active ? '' : option.value)}
                class="inline-flex h-7 shrink-0 items-center gap-1 rounded-full border px-2.5 text-[11px] font-medium uppercase cursor-pointer {active
                  ? 'border-brand-500/50 bg-brand-500/10 text-text-main'
                  : 'border-transparent text-text-muted hover:bg-surface hover:text-text-main'}"
              >
                {#if option.value}
                  <ProviderArtwork
                    id={option.value}
                    alt=""
                    class="h-3.5 w-3.5 shrink-0 rounded object-contain"
                  />
                {/if}
                {providerDisplayName(option.value, providerNodes)}
              </button>
            {/each}
          {/if}
        </div>
        <div class="flex shrink-0 items-center gap-1.5">
          {#if hasActiveFilter}
            <Button variant="secondary" size="sm" onclick={clearFilters} aria-label="Clear filters">
              <span class="material-symbols-outlined text-[14px] sm:mr-1" aria-hidden="true">
                filter_alt_off
              </span>
              <span class="hidden sm:inline">Clear filters</span>
            </Button>
          {/if}
          <Button
            variant="secondary"
            size="sm"
            onclick={async () => {
              if (!(await showConfirmDialog('Clean all captured request logs? Usage totals stay.')))
                return
              try {
                const res = await api.clearRequestDetails()
                if (!res.success) {
                  await showAlertDialog(res.error || 'Clean failed')
                  return
                }
                selectedDetail = null
                seenIds = new Set()
                pausedNew = 0
                onPageChange(1)
                onRefresh()
              } catch (e) {
                await showAlertDialog(e instanceof Error ? e.message : 'Clean failed')
              }
            }}
            aria-label="Clean request logs"
          >
            <span class="material-symbols-outlined text-[14px] sm:mr-1" aria-hidden="true">
              delete_sweep
            </span>
            <span class="hidden sm:inline">Clean</span>
          </Button>
          <Button
            variant="secondary"
            size="sm"
            onclick={exportFiltered}
            disabled={displayDetails.length === 0}
            title="Download the filtered rows as JSON (headers redacted)"
            aria-label="Export filtered rows as JSON"
          >
            <span class="material-symbols-outlined text-[14px] sm:mr-1" aria-hidden="true">
              download
            </span>
            <span class="hidden sm:inline">Export</span>
          </Button>
        </div>
      </div>
    </div>

    {#if correlationFilter}
      <div
        class="flex items-center gap-2 border-b border-border px-3.5 py-2 bg-surface-2/60 text-[11px] font-body text-text-muted"
      >
        <span class="material-symbols-outlined text-[14px]">hub</span>
        <span>
          Correlation group
          <span class="font-code text-text-main" title={correlationFilter}>
            {shortCorrelation(correlationFilter)}
          </span>
          — {displayDetails.length} request{displayDetails.length === 1 ? '' : 's'} on this page
        </span>
        <button
          type="button"
          onclick={clearFilters}
          class="ml-auto text-brand-500 hover:underline font-semibold cursor-pointer"
        >
          Clear
        </button>
      </div>
    {/if}

    {#if detailsError}
      <div
        role="alert"
        class="flex items-start gap-2 border-b border-red-500/30 px-3.5 py-3 bg-red-500/5"
      >
        <span
          class="material-symbols-outlined mt-px text-[18px] text-red-600 dark:text-red-400"
          aria-hidden="true"
        >
          error
        </span>
        <div class="min-w-0 flex-1">
          <p class="font-headline text-xs font-semibold text-red-600 dark:text-red-400">
            Failed to load Request Logs
          </p>
          <p class="mt-0.5 break-words font-body text-[11px] text-text-muted">{detailsError}</p>
        </div>
      </div>
    {/if}

    {#if detailsLoading && displayDetails.length === 0}
      <div class="p-3.5 text-center text-text-muted text-sm flex items-center justify-center gap-2">
        <RefreshCw class="w-4 h-4 animate-spin" />
        Loading Request Logs...
      </div>
    {:else if displayDetails.length === 0}
      <div
        class="flex min-h-40 flex-col items-center justify-center gap-2 p-6 text-center text-text-muted text-sm font-body"
      >
        <span class="material-symbols-outlined text-[28px] text-text-subtle" aria-hidden="true">
          {hasActiveFilter && !detailsError ? 'search_off' : 'receipt_long'}
        </span>
        <p>
          {#if detailsError}
            Nothing to show: the read failed, so Request Logs are unknown.
          {:else if hasActiveFilter}
            No requests match the current filter{searchFilter ? ` "${searchFilter}"` : ''}.
          {:else}
            No requests recorded yet.
          {/if}
        </p>
        {#if hasActiveFilter && !detailsError}
          <Button variant="secondary" size="sm" onclick={clearFilters}>Clear filters</Button>
        {/if}
      </div>
    {:else}
      <!-- Mobile: single-column cards (the table needs horizontal room) -->
      <ul class="divide-y divide-border/60 sm:hidden">
        {#each displayDetails as item, i (item.id ?? i)}
          {const corr = $derived(correlationIdOf(item))}
          {const isRetryChild = $derived(
            Boolean(
              corr &&
              (correlationGroupCounts.get(corr) ?? 1) > 1 &&
              groups.get(corr)?.[0]?.id !== item.id
            )
          )}
          <li class={isRetryChild ? 'border-l-2 border-l-purple-500/40 bg-surface-2/40' : ''}>
            <button
              type="button"
              onclick={() => openDetail(item)}
              class="w-full px-3.5 py-2.5 text-left cursor-pointer {isRetryChild ? 'pl-6' : ''}"
            >
              <div class="flex items-center gap-2">
                <span
                  class="block w-2 h-2 shrink-0 rounded-full {isPendingRow(item)
                    ? 'bg-amber-500 animate-pulse'
                    : isOkRow(item)
                      ? 'bg-success'
                      : 'bg-danger'}"
                  title={formatDetailStatus(item)}
                ></span>
                <span class="min-w-0 flex-1 truncate font-code text-[12px] text-text-main">
                  {item.model}
                </span>
                {#if !isOkRow(item) && !isPendingRow(item)}
                  <span
                    class="shrink-0 rounded border border-red-500/30 bg-red-500/10 px-1 py-px font-code text-[10px] font-bold text-red-600 dark:text-red-300"
                  >
                    {formatDetailStatus(item)}
                  </span>
                {/if}
                <span class="shrink-0 text-[11px] text-text-muted">{timeAgo(item.timestamp)}</span>
              </div>
              <div
                class="mt-1 flex flex-wrap items-center gap-x-3 gap-y-0.5 text-[11px] text-text-muted font-code"
              >
                <span class="inline-flex items-center gap-1 font-sans">
                  {#if item.provider}
                    <ProviderArtwork
                      id={item.provider}
                      alt=""
                      class="h-3.5 w-3.5 shrink-0 rounded object-contain"
                    />
                  {/if}
                  {providerDisplayName(item.provider, providerNodes)}
                </span>
                <span class="max-w-36 truncate font-sans" title={resolveAccount(item).name}>
                  {resolveAccount(item).name}
                </span>
                <span>dur {formatDuration(item.latency?.total)}</span>
                {#if ttftMsOf(item)}<span>ttft {formatDuration(ttftMsOf(item))}</span>{/if}
                {#if tpsOf(item)}<span>{tpsOf(item)?.toFixed(1)} tps</span>{/if}
                <span>
                  {fmt(getInputTokens(item.tokens))} → {fmt(getOutputTokens(item.tokens))} tok
                </span>
                {#if item.cost}<span>{costIn(item.cost, 4)}</span>{/if}
              </div>
              {@render rowChips(item)}
            </button>
          </li>
        {/each}
      </ul>

      <div class="hidden overflow-x-auto sm:block">
        <table class="w-full text-left border-collapse text-xs font-body">
          <thead
            class="sticky top-0 z-10 bg-surface-2 border-b border-border text-text-muted uppercase text-[10px] font-semibold tracking-wider"
          >
            <tr>
              {#each visibleColumnDefs as col (col.id)}
                <th class="py-2 px-2.5 {col.align === 'right' ? 'text-right' : ''}">
                  {#if col.sort}
                    <button
                      type="button"
                      onclick={() => col.sort && clickSort(col.sort)}
                      aria-label={`Sort by ${col.label}`}
                      class="inline-flex items-center gap-0.5 uppercase tracking-wider hover:text-text-main cursor-pointer {sortKey ===
                      col.sort
                        ? 'text-text-main'
                        : ''}"
                    >
                      {col.id === 'status' ? '' : col.label}
                      {#if sortKey === col.sort}
                        <span class="material-symbols-outlined text-[12px]">
                          {sortDir === 'desc' ? 'arrow_downward' : 'arrow_upward'}
                        </span>
                      {/if}
                    </button>
                  {:else}
                    {col.id === 'status' ? '' : col.label}
                  {/if}
                </th>
              {/each}
              {#if isPanelVisible('details.payload')}
                <th class="py-2 px-2.5 text-right">Actions</th>
              {/if}
            </tr>
          </thead>
          <tbody class="divide-y divide-border/60 font-code text-[11px]">
            {#each displayDetails as item, i (item.id ?? i)}
              {const acc = $derived(resolveAccount(item))}
              {const rowCaps = $derived(detailCaps(item))}
              <tr
                class="hover:bg-surface-2 transition-colors cursor-pointer"
                onclick={() => openDetail(item)}
              >
                {#each visibleColumnDefs as col (col.id)}
                  {#if col.id === 'status'}
                    <td class="py-2 px-2.5">
                      <span
                        class="inline-flex items-center gap-1.5 whitespace-nowrap"
                        title={formatDetailStatus(item)}
                      >
                        <span
                          class="block w-2 h-2 shrink-0 rounded-full {isPendingRow(item)
                            ? 'bg-amber-500 animate-pulse'
                            : isOkRow(item)
                              ? 'bg-success'
                              : 'bg-danger'}"
                        ></span>
                        <span
                          class="font-code text-[10px] font-bold {isPendingRow(item)
                            ? 'text-amber-600 dark:text-amber-300'
                            : isOkRow(item)
                              ? 'text-emerald-600 dark:text-emerald-300'
                              : 'text-red-600 dark:text-red-300'}"
                        >
                          {isPendingRow(item) ? '···' : formatDetailStatus(item).split(' ')[0]}
                        </span>
                      </span>
                    </td>
                  {:else if col.id === 'time'}
                    <td
                      class="py-2 px-2.5 text-text-muted whitespace-nowrap text-[11px]"
                      title={formatLocalTimestamp(item.timestamp)}
                    >
                      {timeAgo(item.timestamp)}
                    </td>
                  {:else if col.id === 'account'}
                    <td class="py-2 px-2.5">
                      <div
                        class="flex items-center gap-1.5 max-w-[130px] truncate"
                        title={acc.email ? `${acc.name} (${acc.email})` : acc.name}
                      >
                        <span
                          class="material-symbols-outlined text-[13px] text-text-subtle shrink-0"
                        >
                          person
                        </span>
                        <span class="truncate font-sans font-medium text-text-main text-[11px]">
                          {acc.name}
                        </span>
                      </div>
                    </td>
                  {:else if col.id === 'provider'}
                    <td class="py-2 px-2.5">
                      <div class="flex items-center gap-1.5">
                        {#if item.provider}
                          <ProviderArtwork
                            id={item.provider}
                            alt={item.provider}
                            class="w-3.5 h-3.5 object-contain rounded shrink-0"
                          />
                        {/if}
                        <span title={item.provider || undefined} class="font-sans">
                          {providerDisplayName(item.provider, providerNodes)}
                        </span>
                      </div>
                    </td>
                  {:else if col.id === 'model'}
                    <td class="py-2 px-2.5 font-mono text-[11px] text-text-muted">
                      <div
                        class="flex items-center gap-1 max-w-[180px] truncate"
                        title={
                          item.loopWarning ? `⚠️ ${item.loopWarning} · ${item.model}` : item.model
                        }
                      >
                        {#if item.loopWarning || (item.anomalies && item.anomalies.length > 0)}
                          <span
                            class="text-amber-500 text-[12px] shrink-0"
                            title={item.loopWarning || 'Possible loop detected'}
                          >
                            ⚠️
                          </span>
                        {/if}
                        <span class="truncate block">{item.model}</span>
                      </div>
                      {#if rowCaps}
                        <div class="mt-0.5 text-[10px] text-text-subtle whitespace-nowrap">
                          {#if rowCaps?.contextWindow}ctx {fmt(rowCaps.contextWindow)}{/if}
                          {#if rowCaps?.contextWindow && rowCaps?.maxOutput}·{/if}
                          {#if rowCaps?.maxOutput}out {fmt(rowCaps.maxOutput)}{/if}
                          {#if rowCaps?.effort}· effort {rowCaps.effort}{/if}
                        </div>
                      {/if}
                      {@render rowChips(item)}
                    </td>
                  {:else if col.id === 'requested'}
                    <td class="py-2 px-2.5 font-mono text-[11px] text-text-muted">
                      <span class="block max-w-[140px] truncate" title={item.requestedModel}>
                        {item.requestedModel || '—'}
                      </span>
                    </td>
                  {:else if col.id === 'protocol'}
                    <td class="py-2 px-2.5 text-text-muted">{item.protocol || '—'}</td>
                  {:else if col.id === 'client'}
                    <td class="py-2 px-2.5 text-text-muted">
                      <span class="block max-w-[120px] truncate" title={clientOf(item)}>
                        {clientOf(item) || '—'}
                      </span>
                    </td>
                  {:else if col.id === 'apiKey'}
                    <td class="py-2 px-2.5 text-text-muted">
                      <span class="block max-w-[120px] truncate" title={apiKeyNameOf(item)}>
                        {apiKeyNameOf(item) || '—'}
                      </span>
                    </td>
                  {:else if col.id === 'combo'}
                    <td class="py-2 px-2.5 text-purple-500">{item.combo || '—'}</td>
                  {:else if col.id === 'correlation'}
                    {const corr = $derived(correlationIdOf(item))}
                    <td class="py-2 px-2.5 text-text-muted" title={corr}>
                      {corr ? shortCorrelation(corr) : '—'}
                    </td>
                  {:else if col.id === 'cache'}
                    <td class="py-2 px-2.5 text-cyan-600 dark:text-cyan-300">
                      {cacheSourceOf(item) || '—'}
                    </td>
                  {:else if col.id === 'ttft'}
                    <td class="py-2 px-2.5 text-right">
                      {ttftMsOf(item) ? formatDuration(ttftMsOf(item)) : '—'}
                    </td>
                  {:else if col.id === 'tps'}
                    <td class="py-2 px-2.5 text-right text-emerald-500">
                      {tpsOf(item) ? `${tpsOf(item)?.toFixed(1)}` : '—'}
                    </td>
                  {:else if col.id === 'duration'}
                    <td class="py-2 px-2.5 text-right font-medium text-text-main">
                      {formatDuration(item.latency?.total)}
                    </td>
                  {:else if col.id === 'prompt'}
                    <td class="py-2 px-2.5 text-right">
                      <div class="flex flex-col items-end">
                        <span>{fmt(getInputTokens(item.tokens))}</span>
                        {#if item.tokens?.saved_tokens}
                          <span title={`Saved ${fmt(item.tokens.saved_tokens)} tokens`}>
                            <Badge
                              variant="success"
                              size="sm"
                              class="text-[10px] px-1.5 py-0 font-semibold"
                            >
                              {item.tokens.saved_percent
                                ? `-${item.tokens.saved_percent}% RTK`
                                : `saved ${fmt(item.tokens.saved_tokens)}`}
                            </Badge>
                          </span>
                        {/if}
                      </div>
                    </td>
                  {:else if col.id === 'completion'}
                    <td class="py-2 px-2.5 text-right text-success">
                      {fmt(getOutputTokens(item.tokens))}
                    </td>
                  {:else if col.id === 'cached'}
                    <td class="py-2 px-2.5 text-right text-info">
                      {fmt(cachedTokensFor(item))}
                    </td>
                  {:else if col.id === 'saved'}
                    <td class="py-2 px-2.5 text-right text-purple-500">
                      {tokensSavedOf(item) ? fmt(tokensSavedOf(item)) : '—'}
                    </td>
                  {:else if col.id === 'toolCalls'}
                    <td class="py-2 px-2.5 text-right">
                      {toolCallsOf(item) ?? '—'}
                    </td>
                  {:else if col.id === 'chunks'}
                    <td class="py-2 px-2.5 text-right">
                      {streamChunksOf(item) != null ? fmt(streamChunksOf(item)) : '—'}
                    </td>
                  {:else if col.id === 'cost'}
                    <td class="py-2 px-2.5 text-right font-mono text-emerald-500 text-[11px]">
                      {item.cost ? costIn(item.cost, 4) : '—'}
                    </td>
                  {/if}
                {/each}
                {#if isPanelVisible('details.payload')}
                  <td class="py-2 px-2.5 text-right">
                    <button
                      type="button"
                      onclick={(e) => {
                        e.stopPropagation()
                        openDetail(item)
                      }}
                      class="text-xs text-brand-500 hover:underline font-semibold cursor-pointer"
                    >
                      View
                    </button>
                  </td>
                {/if}
              </tr>
            {/each}
          </tbody>
        </table>
      </div>

      <!-- Totals over the shown (filtered) rows, OmniRoute footer -->
      <div
        class="flex flex-wrap items-center gap-x-4 gap-y-1 border-t border-border bg-surface-2 px-3.5 py-2 font-code text-[11px] text-text-muted"
        title="Totals for the rows shown, not all stored requests"
      >
        <span class="font-sans font-semibold text-text-main">{totals.shown} shown</span>
        <span>{fmt(totals.tokensIn)} → {fmt(totals.tokensOut)} tok</span>
        {#if totals.cached}
          <span class="text-cyan-600 dark:text-cyan-300">{fmt(totals.cached)} cached</span>
        {/if}
        {#if totals.cost}<span class="text-emerald-500">{costIn(totals.cost, 4)}</span>{/if}
        {#if totals.avgDurationMs != null}
          <span>avg {formatDuration(totals.avgDurationMs)}</span>
        {/if}
        {#if totals.errors}
          <span class="text-red-600 dark:text-red-300">{totals.errors} errors</span>
        {/if}
      </div>

      <!-- Pagination -->
      {#if detailsTotal > 50}
        <div
          class="px-3.5 py-3 border-t border-border flex items-center justify-between text-xs text-text-muted bg-surface-2 font-body"
        >
          <div>
            Showing {details.length} of {detailsTotal.toLocaleString()} requests (Page
            {detailsPage})
          </div>
          <div class="flex items-center gap-1.5">
            <Button
              variant="secondary"
              size="sm"
              disabled={detailsPage <= 1}
              onclick={() => onPageChange(detailsPage - 1)}
            >
              Previous
            </Button>
            <Button
              variant="secondary"
              size="sm"
              disabled={detailsPage * 50 >= detailsTotal}
              onclick={() => onPageChange(detailsPage + 1)}
            >
              Next
            </Button>
          </div>
        </div>
      {/if}
    {/if}
  </Card>
{/if}

{#if !isPanelVisible('details.requests')}
  <!-- A stored panel arrangement can hide this table; without a notice the
       Request Logs section is a blank page and the logs read as missing. -->
  <Card padding="md" class="border border-border">
    <div class="flex flex-col items-start gap-2 py-2">
      <h2 class="font-headline text-sm font-bold text-text-main">Request Logs table is hidden</h2>
      <p class="font-body text-xs text-text-muted">
        The request log table is turned off in your Usage panel arrangement (Settings &rsaquo; Usage
        Panels). Requests are still being recorded.
      </p>
      <Button
        variant="secondary"
        size="sm"
        onclick={() => {
          setPanelVisible('details.requests', true)
          saveUsagePanels()
          onRefresh()
        }}
      >
        Show request logs
      </Button>
    </div>
  </Card>
{/if}

<!-- Detail Modal (OmniRoute style) -->
{#if selectedDetail && isPanelVisible('details.payload')}
  {const acc = $derived(resolveAccount(selectedDetail))}
  <div class="fixed inset-0 z-50 flex items-end justify-center p-0 sm:items-center sm:p-4">
    <div class="absolute inset-0 bg-black/60" role="presentation" onclick={closeDetail}></div>
    <div
      class="relative w-full max-w-4xl lg:max-w-5xl h-[100dvh] max-h-[100dvh] rounded-none sm:h-auto sm:max-h-[90vh] sm:rounded-[10px] bg-surface border border-border shadow-sm flex flex-col overflow-hidden"
      role="dialog"
      aria-modal="true"
      aria-label="Request details"
    >
      <!-- Modal Header -->
      <div
        class="px-3.5 py-3 border-b border-border flex items-center justify-between bg-surface-2"
      >
        <div class="flex flex-wrap items-center gap-2">
          <span
            class="w-2.5 h-2.5 rounded-full {selectedDetail.status === 'success' ||
            selectedDetail.status === 'ok'
              ? 'bg-success'
              : 'bg-danger'}"
          ></span>
          <h3 class="font-headline text-base font-bold text-text-main">{selectedDetail.model}</h3>
          <span title={selectedDetail.provider || undefined}>
            <Badge variant="neutral" size="sm">
              {providerDisplayName(selectedDetail.provider, providerNodes)}
            </Badge>
          </span>
          <span
            class="inline-flex items-center gap-1 px-2.5 py-0.5 rounded-full bg-surface border border-border text-xs font-medium text-text-main"
            title={acc.email ? `${acc.name} (${acc.email})` : acc.name}
          >
            <span class="material-symbols-outlined text-[13px] text-brand-500">person</span>
            {acc.name}
          </span>
          {#if correlationIdOf(selectedDetail)}
            <button
              type="button"
              title={`Correlation ${correlationIdOf(selectedDetail)} — filter the log to this group`}
              onclick={() => {
                setCorrelation(correlationIdOf(selectedDetail) || '')
                closeDetail()
              }}
              class="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-surface border border-border text-[11px] font-code text-text-muted hover:text-text-main cursor-pointer"
            >
              <span class="material-symbols-outlined text-[12px]">hub</span>
              {shortCorrelation(correlationIdOf(selectedDetail))}
            </button>
          {/if}
          {#if clientOf(selectedDetail)}
            <span
              class="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-surface border border-border text-[11px] font-code text-text-muted"
              title="Client"
            >
              {clientOf(selectedDetail)}
            </span>
          {/if}
          {#if selectedDetail.combo}
            <span
              class="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-purple-500/10 border border-purple-500/20 text-[11px] font-mono font-medium text-purple-400"
            >
              <span class="material-symbols-outlined text-[12px]">layers</span>
              {selectedDetail.combo}
            </span>
          {/if}
          {#if warpRoutedOf(selectedDetail)}
            <span
              class="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-sky-500/10 border border-sky-500/25 text-[11px] font-medium text-sky-600 dark:text-sky-300"
              title="Routed through Warp egress"
            >
              <span class="material-symbols-outlined text-[12px]">cloud</span>
              Warp
            </span>
          {/if}
        </div>
        <button
          type="button"
          onclick={closeDetail}
          class="p-1 rounded-lg text-text-muted hover:text-text-main hover:bg-surface-3 transition-colors cursor-pointer"
          aria-label="Close"
        >
          <X class="w-5 h-5" />
        </button>
      </div>

      <!-- Detail tabs -->
      <div
        class="flex items-center gap-1 overflow-x-auto border-b border-border bg-surface px-3.5 py-1.5"
        role="tablist"
        aria-label="Request detail sections"
      >
        {#each
          [
            { id: 'overview', label: 'Overview' },
            { id: 'pipeline', label: 'Payloads' },
            { id: 'headers', label: 'Headers' },
            { id: 'error', label: 'Error' },
            { id: 'raw', label: 'Raw JSON' },
          ] as tab (tab.id)
        }
          <button
            type="button"
            role="tab"
            aria-selected={detailTab === tab.id}
            onclick={() => (detailTab = tab.id as typeof detailTab)}
            class="shrink-0 rounded-md px-2.5 py-1 text-[11px] font-medium transition-colors cursor-pointer {detailTab ===
            tab.id
              ? 'bg-surface-3 text-text-main'
              : 'text-text-muted hover:text-text-main'}"
          >
            {tab.label}
            {#if tab.id === 'error' && !isOkRow(selectedDetail)}
              <span
                class="ml-1 inline-block h-1.5 w-1.5 rounded-full bg-danger align-middle"
              ></span>
            {/if}
          </button>
        {/each}
        <div class="ml-auto flex shrink-0 items-center gap-1">
          <button
            type="button"
            onclick={() => (payloadMode = payloadMode === 'pretty' ? 'raw' : 'pretty')}
            class="rounded-md px-2 py-1 text-[11px] font-code text-text-muted hover:text-text-main cursor-pointer"
            title="Toggle pretty / raw JSON rendering"
          >
            {payloadMode === 'pretty' ? '{ } pretty' : '{ } raw'}
          </button>
        </div>
      </div>

      <!-- Modal Body -->
      <div class="flex-1 overflow-y-auto p-3.5 space-y-3 font-body text-xs">
        {#if detailTab === 'overview'}
          <!-- Top Metrics / Execution Summary (OmniRoute style) -->
          <div class="grid grid-cols-2 sm:grid-cols-4 gap-3">
            <div class="p-3 rounded-lg bg-surface-2 border border-border">
              <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">
                Duration
              </div>
              <div
                class="font-code text-sm font-bold text-text-main mt-1"
                title={
                  selectedDetail.latency?.total ? `${selectedDetail.latency.total}ms` : undefined
                }
              >
                {formatDuration(selectedDetail.latency?.total)}
              </div>
            </div>
            <div class="p-3 rounded-lg bg-surface-2 border border-border">
              <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">TTFT</div>
              <div
                class="font-code text-sm font-bold text-text-main mt-1"
                title={ttftMsOf(selectedDetail) ? `${ttftMsOf(selectedDetail)}ms` : undefined}
              >
                {ttftMsOf(selectedDetail)
                  ? formatDuration(ttftMsOf(selectedDetail))
                  : '— (non-stream)'}
              </div>
            </div>
            <div class="p-3 rounded-lg bg-surface-2 border border-border">
              <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">
                Speed
              </div>
              <div class="font-code text-sm font-bold text-emerald-500 mt-1">
                {tpsOf(selectedDetail)
                  ? `${tpsOf(selectedDetail)?.toFixed(1)} tps`
                  : calculateTPS(
                      getOutputTokens(selectedDetail.tokens),
                      selectedDetail.latency?.total,
                      ttftMsOf(selectedDetail)
                    ) || '—'}
              </div>
            </div>
            <div class="p-3 rounded-lg bg-surface-2 border border-border">
              <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">
                Status
              </div>
              <div
                class="font-code text-sm font-bold {selectedDetail.status === 'success' ||
                selectedDetail.status === 'ok'
                  ? 'text-success'
                  : 'text-danger'} mt-1"
              >
                {formatDetailStatus(selectedDetail)}
              </div>
            </div>
          </div>

          <!-- Timeline: wait-for-first-token vs generation split -->
          {#if selectedDetail.latency?.total}
            {const totalMs = $derived(selectedDetail.latency.total)}
            {const ttft = $derived(Math.min(ttftMsOf(selectedDetail) ?? 0, totalMs))}
            <div class="p-3.5 rounded-lg bg-surface-2/60 border border-border space-y-2">
              <div
                class="flex items-center justify-between text-[10px] text-text-muted uppercase font-bold tracking-wider"
              >
                <span>Timeline</span>
                <span class="font-code normal-case font-normal">
                  {formatLocalTimestamp(selectedDetail.startedAt || selectedDetail.timestamp)}
                </span>
              </div>
              <div
                class="flex h-2.5 w-full overflow-hidden rounded-full bg-surface-3"
                role="img"
                aria-label={`TTFT ${formatDuration(ttft)}, total ${formatDuration(totalMs)}`}
              >
                {#if ttft > 0}
                  <div
                    class="h-full bg-amber-500/70"
                    style="width: {Math.max(2, (ttft / totalMs) * 100)}%"
                    title="Wait for first token: {formatDuration(ttft)}"
                  ></div>
                {/if}
                <div
                  class="h-full flex-1 {isOkRow(selectedDetail)
                    ? 'bg-emerald-500/70'
                    : isPendingRow(selectedDetail)
                      ? 'bg-amber-500/50 animate-pulse'
                      : 'bg-red-500/70'}"
                  title="Generation: {formatDuration(totalMs - ttft)}"
                ></div>
              </div>
              <div class="flex flex-wrap gap-x-4 gap-y-0.5 font-code text-[11px] text-text-muted">
                {#if ttft > 0}
                  <span>
                    <span class="mr-1 inline-block h-2 w-2 rounded-sm bg-amber-500/70"></span>
                    TTFT {formatDuration(ttft)}
                  </span>
                {/if}
                <span>
                  <span
                    class="mr-1 inline-block h-2 w-2 rounded-sm {isOkRow(selectedDetail)
                      ? 'bg-emerald-500/70'
                      : 'bg-red-500/70'}"
                  ></span>
                  {ttft > 0 ? 'Generation' : 'Duration'} {formatDuration(totalMs - ttft)}
                </span>
                <span class="ml-auto">total {formatDuration(totalMs)}</span>
              </div>
            </div>
          {/if}

          <!-- Resilience / routing chips: only what the row actually recorded -->
          {#if
            cacheSourceOf(selectedDetail) ||
            failoverFromOf(selectedDetail) ||
            isFailoverRow(selectedDetail) ||
            streamChunksOf(selectedDetail) != null ||
            toolCallsOf(selectedDetail) ||
            tokensSavedOf(selectedDetail) ||
            warpRoutedOf(selectedDetail)
          }
            <div class="flex flex-wrap items-center gap-1.5">
              {#if cacheSourceOf(selectedDetail)}
                <span
                  class="rounded-full bg-cyan-500/10 border border-cyan-500/20 px-2 py-0.5 text-[11px] text-cyan-600 dark:text-cyan-300"
                >
                  cache: {cacheSourceOf(selectedDetail)}
                </span>
              {/if}
              {#if failoverFromOf(selectedDetail) || isFailoverRow(selectedDetail)}
                <span
                  class="rounded-full bg-amber-500/10 border border-amber-500/25 px-2 py-0.5 text-[11px] text-amber-600 dark:text-amber-300"
                >
                  failover{failoverFromOf(selectedDetail)
                    ? ` ← ${failoverFromOf(selectedDetail)}`
                    : ''}
                  {#if selectedDetail.attempts && selectedDetail.attempts.length > 1}
                    · {selectedDetail.attempts.length} attempts
                  {/if}
                </span>
              {/if}
              {#if streamChunksOf(selectedDetail) != null}
                <span
                  class="rounded-full bg-surface-2 border border-border px-2 py-0.5 text-[11px] text-text-muted"
                >
                  {fmt(streamChunksOf(selectedDetail))} stream chunks
                </span>
              {/if}
              {#if toolCallsOf(selectedDetail)}
                <span
                  class="rounded-full bg-surface-2 border border-border px-2 py-0.5 text-[11px] text-text-muted"
                >
                  {toolCallsOf(selectedDetail)} tool call{toolCallsOf(selectedDetail) === 1
                    ? ''
                    : 's'}
                </span>
              {/if}
              {#if warpRoutedOf(selectedDetail)}
                <span
                  class="rounded-full bg-sky-500/10 border border-sky-500/25 px-2 py-0.5 text-[11px] text-sky-600 dark:text-sky-300"
                >
                  routed via Warp{egressLabelOf(selectedDetail)
                    ? ` · ${egressLabelOf(selectedDetail)}`
                    : ''}
                </span>
              {/if}
              {#if tokensSavedOf(selectedDetail)}
                <span
                  class="rounded-full bg-purple-500/10 border border-purple-500/20 px-2 py-0.5 text-[11px] text-purple-500"
                >
                  {fmt(tokensSavedOf(selectedDetail))} tokens saved
                </span>
              {/if}
            </div>
          {/if}

          <!-- Model caps snapshot (context / max output / effort / thinking).
             Absent on rows recorded before caps were stored — say so rather
             than guessing a limit. -->
          {const caps = $derived(detailCaps(selectedDetail))}
          <div class="p-3.5 rounded-lg bg-surface-2/60 border border-border space-y-1.5">
            <div class="text-[10px] text-text-muted uppercase font-bold tracking-wider">
              Model Caps
            </div>
            {#if caps}
              <div class="flex flex-wrap items-center gap-1.5 font-code">
                {#if caps.contextWindow}
                  <span
                    class="px-2 py-0.5 rounded bg-blue-500/20 text-blue-700 dark:text-blue-300 text-xs font-bold"
                  >
                    Context: {fmt(caps.contextWindow)}
                  </span>
                {/if}
                {#if caps.maxOutput}
                  <span
                    class="px-2 py-0.5 rounded bg-emerald-500/20 text-emerald-700 dark:text-emerald-400 text-xs font-bold"
                  >
                    Max output: {fmt(caps.maxOutput)}
                  </span>
                {/if}
                {#if caps.effort}
                  <span
                    class="px-2 py-0.5 rounded bg-amber-500/20 text-amber-700 dark:text-amber-300 text-xs font-bold"
                  >
                    Effort: {caps.effort}
                  </span>
                {/if}
                {#if caps.thinkingLevels && caps.thinkingLevels.length > 0}
                  <span class="px-2 py-0.5 rounded bg-surface-3 text-text-muted text-xs">
                    Thinking: {caps.thinkingLevels.join(' · ')}
                  </span>
                {:else if caps.thinking != null || caps.reasoning != null}
                  <span class="px-2 py-0.5 rounded bg-surface-3 text-text-muted text-xs">
                    Thinking: {caps.thinking || caps.reasoning ? 'yes' : 'no'}
                  </span>
                {/if}
                {#if caps.vision}
                  <span class="px-2 py-0.5 rounded bg-surface-3 text-text-muted text-xs">
                    Vision
                  </span>
                {/if}
                {#if caps.free}
                  <span class="px-2 py-0.5 rounded bg-surface-3 text-text-muted text-xs">Free</span>
                {/if}
              </div>
            {:else}
              <p class="text-[11px] text-text-muted">
                Caps not recorded for this request — context window, max output, and effort appear
                here once the server stores them with the row.
              </p>
            {/if}
          </div>

          <!-- Loop & Anomaly Detection (when loop or anomalies detected) -->
          {#if selectedDetail.anomalies && selectedDetail.anomalies.length > 0}
            <div class="p-3.5 rounded-lg bg-amber-500/10 border border-amber-500/30 space-y-2">
              <div
                class="text-[10px] text-amber-600 dark:text-amber-400 uppercase font-bold tracking-wider flex items-center justify-between"
              >
                <span class="flex items-center gap-1.5">
                  <span class="material-symbols-outlined text-[16px]">warning</span>
                  Anomaly Detected: Possible Loop ({selectedDetail.anomalies.length})
                </span>
              </div>
              <div class="space-y-1.5 font-code text-xs">
                {#each selectedDetail.anomalies as anomaly}
                  <div
                    class="flex items-start gap-2 bg-surface/50 p-2 rounded-lg border border-amber-500/20"
                  >
                    <Badge
                      variant={anomaly.severity === 'critical' ? 'danger' : 'warning'}
                      size="sm"
                    >
                      {anomaly.rule}
                    </Badge>
                    <span class="text-text-main flex-1">{anomaly.message}</span>
                  </div>
                {/each}
              </div>
            </div>
          {:else if selectedDetail.loopWarning}
            <div class="p-3.5 rounded-lg bg-amber-500/10 border border-amber-500/30 space-y-1.5">
              <div
                class="text-[10px] text-amber-600 dark:text-amber-400 uppercase font-bold tracking-wider flex items-center gap-1.5"
              >
                <span class="material-symbols-outlined text-[16px]">warning</span>
                Anomaly Detected: Possible Loop
              </div>
              <div class="font-code text-xs text-amber-600 dark:text-amber-300">
                {selectedDetail.loopWarning}
              </div>
            </div>
          {/if}

          <!-- Error Details (when request failed) -->
          {#if selectedDetail.status !== 'success' && selectedDetail.status !== 'ok'}
            {const errInfo = $derived(extractDetailError(selectedDetail))}
            {#if errInfo}
              <div class="p-3.5 rounded-lg bg-red-500/10 border border-red-500/25 space-y-1.5">
                <div
                  class="text-[10px] text-red-600 dark:text-red-400 uppercase font-bold tracking-wider flex items-center justify-between"
                >
                  <span class="flex items-center gap-1.5">
                    <span class="material-symbols-outlined text-[15px]">error</span>
                    Error Details {#if errInfo.status}({errInfo.status}){/if}
                    {#if errInfo.code}<span class="normal-case font-code">{errInfo.code}</span>{/if}
                  </span>
                  {#if errInfo.message}
                    <button
                      type="button"
                      onclick={() => copyToClipboard(errInfo.message || '')}
                      class="text-red-500 hover:text-red-700 dark:hover:text-red-300 p-0.5 rounded hover:bg-red-500/20 transition-colors shrink-0 cursor-pointer"
                      title="Copy Error Message"
                    >
                      <span class="material-symbols-outlined text-[13px]">content_copy</span>
                    </button>
                  {/if}
                </div>
                {#if errInfo.message}
                  <div
                    class="font-code text-xs text-red-600 dark:text-red-300 break-words whitespace-pre-wrap select-all"
                  >
                    {errInfo.message}
                  </div>
                {/if}
              </div>
            {/if}
          {/if}

          <!-- Token Group: Input (OmniRoute style) -->
          {#if selectedDetail.tokens}
            {const promptTokens = $derived(getInputTokens(selectedDetail.tokens))}
            {const cacheRead = $derived(cachedTokensFor(selectedDetail))}
            {const cacheWrite5m = $derived(
              selectedDetail.tokens.cache_creation_5m_input_tokens ?? 0
            )}
            {const cacheWrite1h = $derived(
              selectedDetail.tokens.cache_creation_1h_input_tokens ?? 0
            )}
            {const savedTokens = $derived(selectedDetail.tokens.saved_tokens ?? 0)}
            {const fromTokens = $derived(
              savedTokens > 0 ? promptTokens + savedTokens : promptTokens
            )}
            {const savedPct = $derived(
              fromTokens > 0 ? Math.round((savedTokens / fromTokens) * 100) : 0
            )}
            {const compTokens = $derived(getOutputTokens(selectedDetail.tokens))}
            {const reasoningTokens = $derived(selectedDetail.tokens.reasoning_tokens ?? 0)}

            <div class="p-3.5 rounded-lg bg-surface-2/60 border border-border space-y-1.5">
              <div class="text-[10px] text-text-muted uppercase font-bold tracking-wider">
                Input
              </div>
              <div class="flex flex-wrap items-center gap-1.5 font-code">
                <span
                  class="px-2 py-0.5 rounded bg-blue-500/20 text-blue-700 dark:text-blue-300 text-xs font-bold"
                >
                  Total In: {fmt(promptTokens)}
                </span>
                {#if cacheRead > 0}
                  <span
                    class="px-2 py-0.5 rounded bg-cyan-500/20 text-cyan-700 dark:text-cyan-300 text-xs font-bold"
                  >
                    Cache Read: {fmt(cacheRead)}
                    {#if promptTokens > 0}
                      <span class="font-normal opacity-85 font-sans text-[11px]">
                        ({Math.min(100, Math.round((cacheRead / promptTokens) * 100))}%)
                      </span>
                    {/if}
                  </span>
                {/if}
                <span class="px-2 py-0.5 rounded bg-surface-3 text-text-muted text-xs">
                  Cache Write:
                  {selectedDetail.tokens.cache_creation_input_tokens
                    ? fmt(selectedDetail.tokens.cache_creation_input_tokens)
                    : 'N/A'}
                  {#if cacheWrite5m > 0 || cacheWrite1h > 0}
                    <span class="font-normal opacity-85 font-sans text-[11px]">
                      (5m: {fmt(cacheWrite5m)} &middot; 1h: {fmt(cacheWrite1h)})
                    </span>
                  {/if}
                </span>
                {#if savedTokens > 0}
                  <span
                    class="px-2 py-0.5 rounded bg-purple-500/20 text-purple-700 dark:text-purple-300 text-xs font-bold"
                  >
                    Compressed: {fmt(fromTokens)} &rarr; {fmt(promptTokens)} ({savedPct}% saved)
                  </span>
                {/if}
              </div>
            </div>

            <!-- Token Group: Output (OmniRoute style) -->
            <div class="p-3.5 rounded-lg bg-surface-2/60 border border-border space-y-1.5">
              <div class="text-[10px] text-text-muted uppercase font-bold tracking-wider">
                Output
              </div>
              <div class="flex flex-wrap items-center gap-1.5 font-code">
                <span
                  class="px-2 py-0.5 rounded bg-emerald-500/20 text-emerald-700 dark:text-emerald-400 text-xs font-bold"
                >
                  Total Out: {fmt(compTokens)}
                </span>
                {#if reasoningTokens > 0}
                  <span
                    class="px-2 py-0.5 rounded bg-amber-500/20 text-amber-700 dark:text-amber-300 text-xs font-bold"
                  >
                    Reasoning: {fmt(reasoningTokens)}
                  </span>
                {/if}
              </div>
            </div>
          {/if}

          {#if selectedDetail.attempts && selectedDetail.attempts.length > 1}
            <div class="p-3.5 rounded-lg bg-surface-2/60 border border-border space-y-2">
              <div class="text-[10px] text-text-muted uppercase font-bold tracking-wider">
                Account Failover Trail ({selectedDetail.attempts.length} attempts)
              </div>
              <div class="flex flex-wrap items-center gap-2">
                {#each selectedDetail.attempts as att, i}
                  {#if i > 0}
                    <span class="material-symbols-outlined text-[16px] text-text-subtle">
                      arrow_forward
                    </span>
                  {/if}
                  <div
                    class="flex items-center gap-2 rounded-lg border border-border bg-surface px-2.5 py-1.5"
                  >
                    <span
                      class="px-1.5 py-0.5 rounded border text-[10px] font-bold {att.statusCode ===
                        200 || att.statusCode === '200'
                        ? 'text-emerald-500 bg-emerald-500/10 border-emerald-500/20'
                        : 'text-red-500 bg-red-500/10 border-red-500/20'}"
                    >
                      {att.statusCode ?? '—'}
                    </span>
                    <span class="font-medium text-text-main text-xs">
                      {att.account || att.connectionId}
                    </span>
                    {#if att.latencyMs != null}
                      <span class="text-text-muted text-[11px]">({att.latencyMs}ms)</span>
                    {/if}
                    {#if att.error}
                      <span class="text-[11px] text-text-muted truncate max-w-[200px]">
                        {att.error}
                      </span>
                    {/if}
                  </div>
                {/each}
              </div>
            </div>
          {/if}

          <!-- Routing & Account Details (OmniRoute style) -->
          <div class="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-3 pt-1">
            <div class="p-3 rounded-lg bg-surface-2 border border-border space-y-1">
              <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">
                Started At
              </div>
              <div class="font-code text-xs text-text-main font-medium">
                {formatLocalTimestamp(selectedDetail.startedAt || selectedDetail.timestamp)}
              </div>
            </div>
            <div class="p-3 rounded-lg bg-surface-2 border border-border space-y-1">
              <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">
                Ended At
              </div>
              <div class="font-code text-xs text-text-main font-medium">
                {formatLocalTimestamp(selectedDetail.endedAt)}
              </div>
            </div>
            <div class="p-3 rounded-lg bg-surface-2 border border-border space-y-1">
              <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">
                Requested Model
              </div>
              <div class="font-code text-xs text-text-main break-all font-medium">
                {selectedDetail.requestedModel || selectedDetail.model}
              </div>
            </div>
            <div class="p-3 rounded-lg bg-surface-2 border border-border space-y-1">
              <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">
                Req Protocol
              </div>
              <div class="font-code text-xs text-text-main font-medium">
                {selectedDetail.protocol || 'OpenAI-Chat'}
              </div>
            </div>
            {#if selectedDetail.endpoint}
              <div class="p-3 rounded-lg bg-surface-2 border border-border space-y-1">
                <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">
                  Endpoint
                </div>
                <div class="font-code text-xs text-text-main break-all font-medium">
                  {selectedDetail.endpoint}
                </div>
              </div>
            {/if}
            {#if selectedDetail.stream != null || selectedDetail.streaming != null}
              <div class="p-3 rounded-lg bg-surface-2 border border-border space-y-1">
                <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">
                  Streaming
                </div>
                <div class="font-code text-xs text-text-main font-medium">
                  {(selectedDetail.stream ?? selectedDetail.streaming) ? 'Yes (SSE)' : 'No'}
                </div>
              </div>
            {/if}
            {#if selectedDetail.finishReason}
              <div class="p-3 rounded-lg bg-surface-2 border border-border space-y-1">
                <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">
                  Finish Reason
                </div>
                <div class="font-code text-xs text-text-main break-all font-medium">
                  {selectedDetail.finishReason}
                </div>
              </div>
            {/if}
            <div class="p-3 rounded-lg bg-surface-2 border border-border space-y-1">
              <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">
                Cache Source
              </div>
              <div class="font-code text-xs text-cyan-400 font-medium">
                {selectedDetail.cacheSource ||
                  (cachedTokensFor(selectedDetail) > 0 ? 'Upstream (Provider)' : 'None')}
              </div>
            </div>
            <div class="p-3 rounded-lg bg-surface-2 border border-border space-y-1">
              <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">
                Account
              </div>
              <div class="flex items-center justify-between gap-1">
                <div
                  class="font-code text-xs text-text-main break-all font-medium"
                  title={acc.name}
                >
                  {acc.name}
                </div>
                <button
                  type="button"
                  onclick={() => copyToClipboard(acc.name)}
                  class="text-text-subtle hover:text-text-main p-0.5 rounded hover:bg-surface-3 transition-colors shrink-0"
                  title="Copy Account"
                >
                  <span class="material-symbols-outlined text-[13px]">content_copy</span>
                </button>
              </div>
            </div>
            <div class="p-3 rounded-lg bg-surface-2 border border-border space-y-1">
              <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">
                API Key
              </div>
              <div
                class="font-code text-xs text-text-main break-all font-mono"
                title={apiKeyNameOf(selectedDetail) || 'Default'}
              >
                {apiKeyNameOf(selectedDetail) || 'Default'}
              </div>
            </div>
            <div class="p-3 rounded-lg bg-surface-2 border border-border space-y-1">
              <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">
                Combo
              </div>
              <div class="font-code text-xs text-purple-400 font-mono font-medium">
                {selectedDetail.combo || 'Direct (None)'}
              </div>
            </div>
            <div class="p-3 rounded-lg bg-surface-2 border border-border space-y-1">
              <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">
                Est. Cost
              </div>
              <div class="font-code text-xs text-emerald-500 font-bold">
                {costIn(selectedDetail.cost ?? 0, 4)}
              </div>
            </div>
            {#if correlationIdOf(selectedDetail)}
              <div class="p-3 rounded-lg bg-surface-2 border border-border space-y-1">
                <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">
                  Correlation
                </div>
                <div
                  class="font-code text-xs text-text-main break-all font-medium flex items-center justify-between gap-1"
                  title={correlationIdOf(selectedDetail)}
                >
                  <span class="break-all select-all">{correlationIdOf(selectedDetail)}</span>
                  <button
                    type="button"
                    onclick={() => copyToClipboard(correlationIdOf(selectedDetail) || '')}
                    class="text-text-subtle hover:text-text-main p-0.5 rounded hover:bg-surface-3 transition-colors shrink-0"
                    title="Copy correlation id"
                  >
                    <span class="material-symbols-outlined text-[13px]">content_copy</span>
                  </button>
                </div>
              </div>
            {/if}
            {#if clientOf(selectedDetail)}
              <div class="p-3 rounded-lg bg-surface-2 border border-border space-y-1">
                <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">
                  Client
                </div>
                <div class="font-code text-xs text-text-main break-all font-medium">
                  {clientOf(selectedDetail)}
                </div>
              </div>
            {/if}
            {#if streamChunksOf(selectedDetail) != null}
              <div class="p-3 rounded-lg bg-surface-2 border border-border space-y-1">
                <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">
                  Stream Chunks
                </div>
                <div class="font-code text-xs text-text-main font-medium">
                  {fmt(streamChunksOf(selectedDetail))}
                </div>
              </div>
            {/if}
            {#if selectedDetail.id}
              <div
                class="p-3 rounded-lg bg-surface-2 border border-border space-y-1 col-span-1 sm:col-span-2 lg:col-span-3"
              >
                <div class="text-text-muted text-[10px] uppercase font-bold tracking-wider">
                  Request ID
                </div>
                <div
                  class="font-code text-xs text-text-muted flex items-center justify-between gap-2"
                  title={selectedDetail.id}
                >
                  <span class="break-all select-all">{selectedDetail.id}</span>
                  <button
                    type="button"
                    onclick={() => copyToClipboard(selectedDetail?.id || '')}
                    class="text-text-subtle hover:text-text-main p-0.5 rounded hover:bg-surface-3 transition-colors shrink-0"
                    title="Copy Request ID"
                  >
                    <span class="material-symbols-outlined text-[14px]">content_copy</span>
                  </button>
                </div>
              </div>
            {/if}
          </div>
        {/if}

        {#if detailTab === 'pipeline'}
          {const pipeline = $derived(pipelinePayloadsOf(selectedDetail))}
          {const sections = $derived(pipelineSectionsOf(selectedDetail))}
          <div class="flex items-center justify-between gap-2">
            <p class="text-[11px] text-text-muted">
              JSON in / sent at each stage: caller → translated → provider → normalized → caller. A
              stage the lane did not capture is omitted, never relabelled.
            </p>
            <button
              type="button"
              onclick={() => copyToClipboard(payloadCopyText(pipeline))}
              class="flex shrink-0 items-center gap-1 text-[11px] text-text-muted hover:text-text-main transition-colors cursor-pointer"
            >
              <span class="material-symbols-outlined text-[13px]">content_copy</span>
              copy all
            </button>
          </div>
          {#if detailLoading}
            <div
              class="p-3.5 rounded-lg bg-bg border border-border flex items-center justify-center gap-2 text-[11px] text-text-muted"
            >
              <span
                class="w-3.5 h-3.5 border-2 border-brand-500 border-t-transparent rounded-full animate-spin"
              ></span>
              Loading payloads...
            </div>
          {:else if detailError}
            <div
              role="alert"
              class="p-3 rounded-lg bg-red-500/10 border border-red-500/25 text-[11px] text-red-600 dark:text-red-400 break-words"
            >
              {detailError}
            </div>
          {:else if sections.length === 0}
            <p
              class="p-3.5 rounded-lg bg-surface-2/60 border border-border text-[11px] text-text-muted"
            >
              No payloads recorded for this request — they appear here once the server stores the
              client/provider JSON with the row.
            </p>
          {:else}
            {#each sections as section (section.key)}
              {const rendered = $derived(boundedJsonText(section.value, payloadMode))}
              {const events = $derived(sseEventsOf(section.value))}
              <details open class="space-y-1.5">
                <summary
                  class="flex items-center justify-between text-[11px] text-text-muted cursor-pointer select-none"
                >
                  <span class="font-semibold text-text-main uppercase text-[10px] tracking-wider">
                    {section.label}
                  </span>
                  <span class="flex items-center gap-2">
                    {#if rendered.truncated}
                      <span title="Rendering is bounded; copy gets the full payload">
                        showing {fmt(rendered.text.length)} of {fmt(rendered.totalChars)} chars
                      </span>
                    {/if}
                    <button
                      type="button"
                      onclick={(e) => {
                        e.preventDefault()
                        copyToClipboard(payloadCopyText(section.value))
                      }}
                      class="flex items-center gap-1 hover:text-text-main transition-colors cursor-pointer"
                    >
                      <span class="material-symbols-outlined text-[13px]">content_copy</span>
                      copy
                    </button>
                  </span>
                </summary>
                {#if payloadMode === 'pretty'}
                  <div
                    class="font-code text-[11px] p-3 rounded-lg bg-surface-3/80 border border-border-subtle max-h-96 overflow-y-auto overflow-x-auto text-text-main"
                  >
                    <JsonPayloadTree value={events ?? section.value} />
                  </div>
                {:else}
                  <pre
                    class="font-code text-[11px] p-3 rounded-lg bg-surface-3/80 border border-border-subtle max-h-96 overflow-y-auto overflow-x-auto text-text-main whitespace-pre-wrap break-words"
                    >{rendered.text}{rendered.truncated ? '\n… truncated for display' : ''}</pre>
                {/if}
              </details>
            {/each}
            {#if pipeline.streamChunks}
              {#each
                [
                  ['provider', 'Provider event stream'],
                  ['openai', 'OpenAI event stream'],
                  ['client', 'Client event stream'],
                ] as [key, label] (key)
              }
                {const chunk = $derived(
                  pipeline.streamChunks?.[key as 'provider' | 'openai' | 'client']
                )}
                {#if chunk !== undefined}
                  {const rendered = $derived(boundedJsonText(chunk, payloadMode))}
                  {const events = $derived(sseEventsOf(chunk))}
                  <details class="space-y-1.5">
                    <summary
                      class="font-semibold text-text-main uppercase text-[10px] tracking-wider cursor-pointer select-none"
                    >
                      {label}
                    </summary>
                    {#if payloadMode === 'pretty' && events}
                      <div
                        class="font-code text-[11px] p-3 rounded-lg bg-surface-3/80 border border-border-subtle max-h-96 overflow-y-auto overflow-x-auto text-text-main"
                      >
                        <JsonPayloadTree value={events} />
                      </div>
                    {:else}
                      <pre
                        class="font-code text-[11px] p-3 rounded-lg bg-surface-3/80 border border-border-subtle max-h-96 overflow-y-auto overflow-x-auto text-text-main whitespace-pre-wrap break-words"
                        >{rendered.text}{rendered.truncated
                          ? '\n… truncated for display'
                          : ''}</pre>
                    {/if}
                  </details>
                {/if}
              {/each}
            {/if}
          {/if}
        {/if}

        {#if detailTab === 'error'}
          {const errInfo = $derived(extractDetailError(selectedDetail))}
          {#if errInfo}
            <div class="p-3.5 rounded-lg bg-red-500/10 border border-red-500/25 space-y-1.5">
              <div
                class="text-[10px] text-red-600 dark:text-red-400 uppercase font-bold tracking-wider flex items-center justify-between"
              >
                <span class="flex items-center gap-1.5">
                  <span class="material-symbols-outlined text-[15px]">error</span>
                  Error Details {#if errInfo.status}({errInfo.status}){/if}
                  {#if errInfo.code}<span class="normal-case font-code">{errInfo.code}</span>{/if}
                </span>
                {#if errInfo.message}
                  <button
                    type="button"
                    onclick={() => copyToClipboard(errInfo.message || '')}
                    class="text-red-500 hover:text-red-700 dark:hover:text-red-300 p-0.5 rounded hover:bg-red-500/20 transition-colors shrink-0 cursor-pointer"
                    title="Copy Error Message"
                  >
                    <span class="material-symbols-outlined text-[13px]">content_copy</span>
                  </button>
                {/if}
              </div>
              {#if errInfo.message}
                <div
                  class="font-code text-xs text-red-600 dark:text-red-300 break-words whitespace-pre-wrap select-all"
                >
                  {errInfo.message}
                </div>
              {/if}
              {#if failoverFromOf(selectedDetail) || isFailoverRow(selectedDetail)}
                <p class="text-[11px] text-text-muted">
                  This request failed over{failoverFromOf(selectedDetail)
                    ? ` from ${failoverFromOf(selectedDetail)}`
                    : ''}{selectedDetail.attempts && selectedDetail.attempts.length > 1
                    ? ` after ${selectedDetail.attempts.length} attempts`
                    : ''}
                  — see the Overview failover trail.
                </p>
              {/if}
            </div>
          {:else}
            <p
              class="p-3.5 rounded-lg bg-surface-2/60 border border-border text-[11px] text-text-muted"
            >
              No error recorded for this request{isOkRow(selectedDetail)
                ? ' — it completed successfully.'
                : '.'}
            </p>
          {/if}
        {/if}

        {#if detailTab === 'headers'}
          <!-- Headers, when the server recorded them. Values are redacted
             again here, so credentials never reach the screen. -->
          {const headers = $derived(detailHeaders(selectedDetail))}
          {#if headers.length === 0}
            <p
              class="p-3.5 rounded-lg bg-surface-2/60 border border-border text-[11px] text-text-muted"
            >
              No headers recorded for this request.
            </p>
          {/if}
          {#if headers.length > 0}
            <div class="p-3.5 rounded-lg bg-surface-2/60 border border-border space-y-2">
              <div class="text-[10px] text-text-muted uppercase font-bold tracking-wider">
                Headers (redacted)
              </div>
              <dl class="space-y-1 font-code text-[11px]">
                {#each headers as header (header.source + ':' + header.name)}
                  <div class="flex flex-col gap-0.5 sm:flex-row sm:gap-2">
                    <dt class="shrink-0 font-semibold text-text-main break-all">
                      <span class="text-text-subtle font-normal">{header.source}</span>
                      {header.name}:
                    </dt>
                    <dd class="min-w-0 break-all text-text-muted">{header.value}</dd>
                  </div>
                {/each}
              </dl>
            </div>
          {/if}
        {/if}

        {#if detailTab === 'raw'}
          <!-- Raw JSON details inspector with loading & error states -->
          <div class="space-y-1.5 pt-2 border-t border-border/60">
            <div class="flex items-center justify-between text-xs text-text-muted">
              <span class="font-semibold text-text-main uppercase text-[10px] tracking-wider">
                Payload
              </span>
              <button
                type="button"
                onclick={() =>
                  copyToClipboard(JSON.stringify(redactedDetailForDisplay(selectedDetail), null, 2))
                }
                class="flex items-center gap-1 text-text-muted hover:text-text-main transition-colors lowercase font-normal"
              >
                <span class="material-symbols-outlined text-[13px]">content_copy</span>
                copy json
              </button>
            </div>
            {#if detailError}
              <div
                role="alert"
                class="p-3 rounded-lg bg-red-500/10 border border-red-500/25 font-body text-[11px] text-red-600 dark:text-red-400 break-words"
              >
                {detailError}
              </div>
            {:else if detailLoading}
              <div
                class="p-3.5 rounded-lg bg-bg border border-border flex items-center justify-center gap-2 font-body text-[11px] text-text-muted"
              >
                <span
                  class="w-3.5 h-3.5 border-2 border-brand-500 border-t-transparent rounded-full animate-spin"
                ></span>
                Loading full payload...
              </div>
            {:else}
              {const rendered = $derived(
                boundedJsonText(redactedDetailForDisplay(selectedDetail), payloadMode)
              )}
              {#if rendered.truncated}
                <p class="text-[11px] text-text-muted">
                  Showing {fmt(rendered.text.length)} of {fmt(rendered.totalChars)} chars — copy
                  JSON gets the full row.
                </p>
              {/if}
              <pre
                class="font-code text-[11px] p-3 rounded-lg bg-surface-3/80 border border-border-subtle max-h-80 overflow-y-auto overflow-x-auto text-text-main whitespace-pre-wrap break-words"
                >{rendered.text}{rendered.truncated ? '\n… truncated for display' : ''}</pre>
            {/if}
          </div>
        {/if}
      </div>

      <!-- Modal Footer -->
      <div class="px-3.5 py-3 border-t border-border bg-surface-2 flex justify-end">
        <Button variant="secondary" size="sm" onclick={closeDetail}>Close</Button>
      </div>
    </div>
  </div>
{/if}
