<script lang="ts">
  import type { Snippet } from 'svelte'
  import { RefreshCw, X } from 'lucide-svelte'
  import Badge from '../../shared/ui/Badge.svelte'
  import Button from '../../shared/ui/Button.svelte'
  import Card from '../../shared/ui/Card.svelte'
  import ProviderArtwork from '../providers/ProviderArtwork.svelte'
  import { api, normalizeLastError, type ProviderConnection } from '../../api/client'
  import UsageDashboard from './UsageDashboard.svelte'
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
    countNewRowIds,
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
    serializeVisibleColumns,
    shortCorrelation,
    sortRows,
    STATUS_FILTERS,
    streamChunksOf,
    toggleColumn,
    tokensSavedOf,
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
      }, 5000)
      return () => clearInterval(id)
    }
    const id = setInterval(() => {
      if (detailsPage === 1) onRefresh(true)
    }, 5000)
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
  async function openDetail(item: RequestDetailItem) {
    // The payload modal is one of the panels Settings can hide; the row keeps
    // its cursor and click handler, so the guard is what stops an invisible
    // dialog from opening behind a hidden section.
    if (!isPanelVisible('details.payload')) return
    selectedDetail = item
    detailTab = 'overview'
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

  let displayDetails = $derived(
    sortRows(
      filterRows(
        details as LogRow[],
        {
          query: searchFilter,
          status: statusFilter,
          correlationId: correlationFilter || undefined,
        },
        (item) => resolveAccount(item).name
      ),
      sortKey,
      sortDir
    )
  )
  // Group sizes are counted over the whole page, not the filtered view, so
  // the ×N badge stays truthful while a filter is narrowing the list.
  let correlationGroupCounts = $derived(correlationCounts(details as LogRow[]))
  let hasActiveFilter = $derived(
    Boolean(searchFilter.trim() || correlationFilter || statusFilter !== 'all')
  )
</script>

{#snippet rowChips(item: LogRow)}
  {const corr = $derived(correlationIdOf(item))}
  {const cache = $derived(cacheSourceOf(item))}
  {const failover = $derived(failoverFromOf(item))}
  {const tools = $derived(toolCallsOf(item))}
  {const chunks = $derived(streamChunksOf(item))}
  {#if
    corr ||
    cache ||
    failover ||
    item.combo ||
    tools ||
    chunks ||
    isPendingRow(item) ||
    item.attemptIndex
  }
    <div class="mt-0.5 flex flex-wrap items-center gap-1 font-sans">
      {#if isPendingRow(item)}
        <span
          class="rounded-full bg-amber-500/10 border border-amber-500/25 px-1.5 py-px text-[10px] text-amber-600 dark:text-amber-300"
        >
          pending{item.elapsedMs ? ` · ${formatDuration(item.elapsedMs)}` : ''}
        </span>
      {/if}
      {#if item.attemptIndex}
        <span
          class="rounded-full bg-surface-2 border border-border px-1.5 py-px text-[10px] text-text-muted"
          title="Provider attempt index in this turn"
        >
          attempt {item.attemptIndex}{item.leg ? ' (leg)' : ''}
        </span>
      {/if}
      {#if corr}
        {const groupSize = $derived(correlationGroupCounts.get(corr) ?? 1)}
        <button
          type="button"
          title={`Correlation ${corr}${groupSize > 1 ? ` (${groupSize} requests)` : ''} — click to filter`}
          onclick={(e) => {
            e.stopPropagation()
            correlationFilter = correlationFilter === corr ? '' : corr
          }}
          class="inline-flex items-center gap-0.5 rounded-full border border-border bg-surface-2 px-1.5 py-px text-[10px] font-code text-text-muted hover:text-text-main cursor-pointer"
        >
          <span class="material-symbols-outlined text-[11px]">hub</span>
          {shortCorrelation(corr)}{#if groupSize > 1}×{groupSize}{/if}
        </button>
      {/if}
      {#if cache}
        <span
          class="rounded-full bg-cyan-500/10 border border-cyan-500/20 px-1.5 py-px text-[10px] text-cyan-600 dark:text-cyan-300"
          title="Cache source"
        >
          cache: {cache}
        </span>
      {/if}
      {#if failover || isFailoverRow(item)}
        <span
          class="rounded-full bg-amber-500/10 border border-amber-500/25 px-1.5 py-px text-[10px] text-amber-600 dark:text-amber-300"
          title={failover ? `Failed over from ${failover}` : 'Served after failover'}
        >
          failover{failover ? ` ← ${failover}` : ''}
        </span>
      {/if}
      {#if item.combo}
        <span
          class="rounded-full bg-purple-500/10 border border-purple-500/20 px-1.5 py-px text-[10px] font-code text-purple-500"
        >
          {item.combo}
        </span>
      {/if}
      {#if tools}
        <span
          class="rounded-full bg-surface-2 border border-border px-1.5 py-px text-[10px] text-text-muted"
        >
          {tools} tool{tools === 1 ? '' : 's'}
        </span>
      {/if}
      {#if chunks}
        <span
          class="rounded-full bg-surface-2 border border-border px-1.5 py-px text-[10px] text-text-muted"
        >
          {fmt(chunks)} chunks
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
    <div class="px-3 py-2 border-b border-border flex flex-col gap-2 bg-surface-2">
      <div class="flex flex-wrap items-center gap-x-3 gap-y-1">
        <p class="font-body text-xs text-text-muted">
          Stored: {detailsTotal.toLocaleString()} requests
          {#if hasActiveFilter}
            · showing {displayDetails.length} of {details.length} on this page
          {/if}
        </p>
        {#if toolbar}
          <div class="ml-auto">{@render toolbar()}</div>
        {/if}
      </div>

      <div class="flex flex-wrap items-center gap-2">
        <!-- Status filter -->
        <div
          class="flex items-center rounded-lg border border-border bg-surface p-0.5"
          role="group"
          aria-label="Filter by status"
        >
          {#each STATUS_FILTERS as option (option.value)}
            <button
              type="button"
              onclick={() => (statusFilter = option.value)}
              aria-pressed={statusFilter === option.value}
              class="rounded-md px-2 py-1 text-[11px] font-medium transition-colors cursor-pointer {statusFilter ===
              option.value
                ? 'bg-surface-3 text-text-main'
                : 'text-text-muted hover:text-text-main'}"
            >
              {option.label}
            </button>
          {/each}
        </div>
        <!-- Search Filter -->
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
            class="w-full sm:w-60 rounded-lg border border-border bg-surface pl-8 pr-3 py-1 text-xs text-text-main focus:outline-none focus:border-brand-500"
          />
        </div>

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

        <!-- Icon-only on mobile so the toolbar stays one
             compact row beside the status filter + search. -->
        <Button
          variant="secondary"
          size="sm"
          onclick={() => {
            liveTail = !liveTail
            if (liveTail) onRefresh()
          }}
          aria-label={liveTail ? 'Pause live tail' : 'Resume live tail'}
        >
          <span class="material-symbols-outlined text-[14px] sm:mr-1" aria-hidden="true">
            {liveTail ? 'pause' : 'play_arrow'}
          </span>
          <span class="hidden sm:inline">
            {liveTail ? 'Pause' : `Resume${newRows ? ` (${newRows} new)` : ''}`}
          </span>
        </Button>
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

        <Button
          variant="secondary"
          size="sm"
          onclick={onRefresh}
          disabled={detailsLoading}
          aria-label="Refresh request logs"
        >
          <RefreshCw class="w-3.5 h-3.5 sm:mr-1 {detailsLoading ? 'animate-spin' : ''}" />
          <span class="hidden sm:inline">Refresh</span>
        </Button>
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
          onclick={() => (correlationFilter = '')}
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
      <div class="p-3.5 text-center text-text-muted text-sm font-body">
        {#if detailsError}
          Nothing to show: the read failed, so Request Logs are unknown.
        {:else if hasActiveFilter}
          No requests match the current filter{searchFilter ? ` "${searchFilter}"` : ''}.
        {:else}
          No requests recorded yet.
        {/if}
      </div>
    {:else}
      <!-- Mobile: single-column cards (the table needs horizontal room) -->
      <ul class="divide-y divide-border/60 sm:hidden">
        {#each displayDetails as item, i (item.id ?? i)}
          <li>
            <button
              type="button"
              onclick={() => openDetail(item)}
              class="w-full px-3.5 py-2.5 text-left cursor-pointer"
            >
              <div class="flex items-center gap-2">
                <span
                  class="block w-2 h-2 shrink-0 rounded-full {isPendingRow(item)
                    ? 'bg-amber-500 animate-pulse'
                    : isOkRow(item)
                      ? 'bg-success'
                      : 'bg-danger'}"
                ></span>
                <span class="min-w-0 flex-1 truncate font-code text-[12px] text-text-main">
                  {item.model}
                </span>
                <span class="shrink-0 text-[11px] text-text-muted">{timeAgo(item.timestamp)}</span>
              </div>
              <div
                class="mt-1 flex flex-wrap gap-x-3 gap-y-0.5 text-[11px] text-text-muted font-code"
              >
                <span>{providerDisplayName(item.provider, providerNodes)}</span>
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
            class="bg-surface-2 border-b border-border text-text-muted uppercase text-[10px] font-semibold tracking-wider"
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
                        class="block w-2 h-2 rounded-full {isPendingRow(item)
                          ? 'bg-amber-500 animate-pulse'
                          : isOkRow(item)
                            ? 'bg-success'
                            : 'bg-danger'}"
                        title={formatDetailStatus(item)}
                      ></span>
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
                correlationFilter = correlationIdOf(selectedDetail) || ''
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
            { id: 'pipeline', label: 'Pipeline' },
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

          <!-- Resilience / routing chips: only what the row actually recorded -->
          {#if
            cacheSourceOf(selectedDetail) ||
            failoverFromOf(selectedDetail) ||
            isFailoverRow(selectedDetail) ||
            streamChunksOf(selectedDetail) != null ||
            toolCallsOf(selectedDetail) ||
            tokensSavedOf(selectedDetail)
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
          <div class="flex items-center justify-between gap-2">
            <p class="text-[11px] text-text-muted">
              Client payloads are what the caller sent/got back; provider payloads are the
              9router→provider leg, shown only where that lane captured them.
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
              Loading pipeline payloads...
            </div>
          {:else if detailError}
            <div
              role="alert"
              class="p-3 rounded-lg bg-red-500/10 border border-red-500/25 text-[11px] text-red-600 dark:text-red-400 break-words"
            >
              {detailError}
            </div>
          {:else if
            pipeline.clientRequest === undefined &&
            pipeline.clientResponse === undefined &&
            pipeline.providerRequest === undefined &&
            pipeline.providerResponse === undefined
          }
            <p
              class="p-3.5 rounded-lg bg-surface-2/60 border border-border text-[11px] text-text-muted"
            >
              No pipeline payloads recorded for this request — they appear here once the server
              stores the client request/response pair with the row.
            </p>
          {:else}
            {#each
              [
                { label: 'Client request', value: pipeline.clientRequest },
                { label: 'Client response', value: pipeline.clientResponse },
                { label: 'Provider request (9router→provider)', value: pipeline.providerRequest },
                { label: 'Provider response', value: pipeline.providerResponse },
              ] as section (section.label)
            }
              {#if section.value !== undefined}
                {const rendered = $derived(boundedJsonText(section.value, payloadMode))}
                <div class="space-y-1.5">
                  <div class="flex items-center justify-between text-[11px] text-text-muted">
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
                        onclick={() => copyToClipboard(payloadCopyText(section.value))}
                        class="flex items-center gap-1 hover:text-text-main transition-colors cursor-pointer"
                      >
                        <span class="material-symbols-outlined text-[13px]">content_copy</span>
                        copy
                      </button>
                    </span>
                  </div>
                  <pre
                    class="font-code text-[11px] p-3 rounded-lg bg-surface-3/80 border border-border-subtle max-h-80 overflow-y-auto overflow-x-auto text-text-main whitespace-pre-wrap break-words"
                    >{rendered.text}{rendered.truncated ? '\n… truncated for display' : ''}</pre>
                </div>
              {/if}
            {/each}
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
