<script lang="ts">
  import Badge from '../../shared/ui/Badge.svelte'
  import Button from '../../shared/ui/Button.svelte'
  import Card from '../../shared/ui/Card.svelte'
  import Toggle from '../../shared/ui/Toggle.svelte'
  import CountedSelect from '../../shared/ui/CountedSelect.svelte'
  import type { ProxyPool } from '../../api/client'
  import {
    filterProxyPools,
    formatDateTime,
    getLatencyBadge,
    getStatusVariant,
    hasMeasuredLatency,
    poolStatusCounts,
    sortProxyPools,
    updateProxyPoolSelection,
    type PoolSortOption,
    type PoolStatusFilter,
  } from './helpers'

  interface Props {
    proxyPools: ProxyPool[]
    loadError: string
    testingId: string | null
    selectedIds: string[]
    healthChecking: boolean
    healthProgress: { current: number; total: number }
    bulkBusy: boolean
    onRefreshPools: () => Promise<void>
    onClearSelection: () => void
    onCreatePool: (tab: 'single' | 'bulk') => void
    onEditPool: (pool: ProxyPool) => void
    onDeletePool: (pool: ProxyPool) => void
    onTestPool: (poolId: string) => Promise<void>
    onTogglePool: (pool: ProxyPool) => Promise<void>
    onBulkSetActive: (isActive: boolean) => Promise<void>
    onBulkDelete: () => void
    onHealthCheck: (forceAll?: boolean) => Promise<void>
    onDisableFailed: () => Promise<void>
    onDeleteFailed: () => void
  }

  let {
    proxyPools,
    loadError,
    testingId,
    selectedIds = $bindable(),
    healthChecking,
    healthProgress,
    bulkBusy,
    onRefreshPools,
    onClearSelection,
    onCreatePool,
    onEditPool,
    onDeletePool,
    onTestPool,
    onTogglePool,
    onBulkSetActive,
    onBulkDelete,
    onHealthCheck,
    onDisableFailed,
    onDeleteFailed,
  }: Props = $props()

  // Anchor for shift-click range selection: the last row clicked without
  // shift (upstream proxyPoolSelection.js anchorId).
  let lastSelectedId = $state<string | null>(null)
  // MouseEvent.shiftKey stashed by the checkbox's onclick for the change
  // handler that fires in the same interaction (change carries no modifiers).
  let lastShiftKey = $state(false)

  let statusFilter = $state<PoolStatusFilter>('all')
  let sortOption = $state<PoolSortOption>('default')

  let counts = $derived(poolStatusCounts(proxyPools))
  let activeCount = $derived(counts.active)
  let failedCount = $derived(counts.failed)

  let filteredPools = $derived(filterProxyPools(proxyPools, statusFilter))
  let displayedPools = $derived(sortProxyPools(filteredPools, sortOption))

  // The status filter is a dropdown rather than four pills with the count in
  // brackets: beside the sort picker and the two bulk-cleanup buttons that row
  // was the widest fixed thing left on the page, and it wrapped to three lines
  // on a phone (issue #261).
  let statusOptions = $derived([
    { value: 'all', label: 'All', count: proxyPools.length },
    { value: 'active', label: 'Active', count: counts.active },
    { value: 'passed', label: 'Passed', count: counts.passed },
    { value: 'failed', label: 'Failed', count: counts.failed }
  ] satisfies { value: PoolStatusFilter; label: string; count: number }[])

  let allSelected = $derived(
    displayedPools.length > 0 && displayedPools.every((p) => selectedIds.includes(p.id))
  )

  function toggleSelect(id: string, shiftKey = false) {
    selectedIds = updateProxyPoolSelection(proxyPools, selectedIds, {
      id,
      // The anchor is the last row clicked without shift; shift-clicks
      // themselves never move it, so extend-from-anchor keeps working across
      // consecutive shift-clicks.
      anchorId: shiftKey ? lastSelectedId ?? undefined : id,
      checked: !selectedIds.includes(id) || shiftKey,
      shiftKey,
    })
    if (!shiftKey) lastSelectedId = id
  }

  function toggleSelectAll() {
    if (allSelected) {
      const displayedIdSet = new Set(displayedPools.map((p) => p.id))
      selectedIds = selectedIds.filter((id) => !displayedIdSet.has(id))
    } else {
      const set = new Set([...selectedIds, ...displayedPools.map((p) => p.id)])
      selectedIds = Array.from(set)
    }
  }
</script>

    <Card>
      <!-- Filter & Sort Controls & Quick Cleanup -->
      <div class="mb-3 flex flex-col gap-3 lg:flex-row lg:items-center lg:justify-between">
        <div class="flex items-center gap-1.5">
          <span class="text-xs text-text-muted shrink-0">Filter:</span>
          <CountedSelect
            value={statusFilter}
            options={statusOptions}
            ariaLabel="Filter proxy pools by status"
            onChange={(next) => (statusFilter = next as PoolStatusFilter)}
          />
        </div>

        <!-- Sort & Quick Cleanup -->
        <div class="flex items-center gap-2 flex-wrap">
          <div class="flex items-center gap-1.5">
            <span class="text-xs text-text-muted shrink-0">Sort:</span>
            <select
              bind:value={sortOption}
              class="h-8 rounded-lg border border-border-subtle bg-surface-2 px-2 text-xs text-text-main outline-none transition-colors hover:bg-surface-3 cursor-pointer"
              aria-label="Sort proxy pools"
            >
              <option value="default">Default</option>
              <option value="fastest">Fastest (Latency asc)</option>
              <option value="recently_tested">Recently Tested</option>
              <option value="name">Name (A-Z)</option>
            </select>
          </div>

          <Button
            size="sm"
            variant="secondary"
            onclick={onDisableFailed}
            disabled={failedCount === 0 || bulkBusy || healthChecking}
          >
            <span class="material-symbols-outlined text-[16px]">pause_circle</span>
            Disable Failed
          </Button>

          <Button
            size="sm"
            variant="danger"
            onclick={onDeleteFailed}
            disabled={failedCount === 0 || bulkBusy || healthChecking}
          >
            <span class="material-symbols-outlined text-[16px]">delete_sweep</span>
            Delete Failed
          </Button>
        </div>
      </div>

      <div class="mb-3 flex flex-wrap items-center justify-between gap-2 border-b border-black/[0.06] pb-3 dark:border-white/[0.06]">
        {#if displayedPools.length > 0}
          <label class="flex items-center gap-1.5 text-xs text-text-muted cursor-pointer">
            <input
              type="checkbox"
              checked={allSelected}
              onchange={toggleSelectAll}
              class="size-4 rounded border-black/20 dark:border-white/20 cursor-pointer"
            />
            {allSelected ? 'Unselect all' : 'Select all'}
          </label>
        {:else}
          <div></div>
        {/if}
        <div class="flex items-center gap-2">
          <Badge>Total: {proxyPools.length}</Badge>
          <Badge variant="success">Active: {activeCount}</Badge>
          {#if failedCount > 0}
            <Badge variant="error">Failed: {failedCount}</Badge>
          {/if}
        </div>
      </div>

      {#if selectedIds.length > 0 || healthChecking}
        <div
          class="mb-3 flex flex-wrap items-center gap-2 rounded-lg border border-primary/30 bg-primary/5 px-3 py-2"
        >
          <span class="material-symbols-outlined text-[18px] text-primary">checklist</span>
          <span class="text-xs font-medium text-primary">
            {selectedIds.length > 0 ? `${selectedIds.length} selected` : 'All pools'}
          </span>
          <div class="ml-auto flex flex-wrap items-center gap-2">
            <Button
              size="sm"
              onclick={() => onHealthCheck(false)}
              disabled={healthChecking || bulkBusy || proxyPools.length === 0}
            >
              <span
                class="material-symbols-outlined text-[18px]"
                style={healthChecking ? 'animation: spin 1s linear infinite' : undefined}
              >
                {healthChecking ? 'progress_activity' : 'health_and_safety'}
              </span>
              {healthChecking
                ? `Checking ${healthProgress.current}/${healthProgress.total}`
                : 'Health Check'}
            </Button>
            {#if selectedIds.length > 0}
              <Button
                size="sm"
                variant="secondary"
                onclick={() => onBulkSetActive(true)}
                disabled={bulkBusy || healthChecking}
              >
                <span class="material-symbols-outlined text-[18px]">toggle_on</span>
                Activate
              </Button>
              <Button
                size="sm"
                variant="secondary"
                onclick={() => onBulkSetActive(false)}
                disabled={bulkBusy || healthChecking}
              >
                <span class="material-symbols-outlined text-[18px]">toggle_off</span>
                Deactivate
              </Button>
              <Button
                size="sm"
                variant="danger"
                onclick={onBulkDelete}
                disabled={bulkBusy || healthChecking}
              >
                <span class="material-symbols-outlined text-[18px]">delete</span>
                Delete
              </Button>
              <Button size="sm" variant="ghost" onclick={onClearSelection} disabled={bulkBusy || healthChecking}>
                Clear
              </Button>
            {/if}
          </div>
        </div>
      {/if}

      {#if loadError}
        <div class="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-border bg-surface px-3.5 py-3">
          <p class="text-sm text-text-muted">{loadError}</p>
          <Button variant="secondary" size="sm" onclick={onRefreshPools}>Retry</Button>
        </div>
      {:else if proxyPools.length === 0}
        <div class="text-center py-3">
          <p class="text-text-main font-medium mb-1">No proxy pool entries yet</p>
          <p class="text-sm text-text-muted mb-3">
            Create a proxy pool entry, then assign it to connections.
          </p>
          <Button onclick={() => onCreatePool('single')}>
            <span class="material-symbols-outlined text-[18px]">add</span>
            Add Proxy Pool
          </Button>
        </div>
      {:else if displayedPools.length === 0}
        <div class="text-center py-3">
          <p class="text-text-main font-medium mb-1">No proxy pools match current filter</p>
          <p class="text-sm text-text-muted mb-3">
            Try selecting a different filter option or reset filters.
          </p>
          <Button variant="secondary" onclick={() => (statusFilter = 'all')}>
            Reset Filter
          </Button>
        </div>
      {:else}
        <div class="flex flex-col divide-y divide-black/[0.04] dark:divide-white/[0.05]">
          {#each displayedPools as pool (pool.id)}
            {const latencyBadge = $derived(hasMeasuredLatency(pool) ? getLatencyBadge(pool.latency) : null)}
            <div class="flex flex-col gap-3 py-3 sm:flex-row sm:items-center sm:justify-between">
              <div class="flex items-start gap-3 min-w-0 flex-1">
                <input
                  type="checkbox"
                  checked={selectedIds.includes(pool.id)}
                  onclick={(e) => {
                    // shiftKey lives on MouseEvent; change does not carry it.
                    // Stash it here and read it from the change handler that
                    // fires next for the same interaction.
                    lastShiftKey = e.shiftKey
                  }}
                  onchange={() => {
                    toggleSelect(pool.id, lastShiftKey)
                    lastShiftKey = false
                  }}
                  class="mt-1 size-4 shrink-0 rounded border-black/20 dark:border-white/20 cursor-pointer"
                />
                <div class="min-w-0 flex-1">
                  <div class="flex items-center gap-2 flex-wrap">
                    <p class="min-w-0 max-w-full truncate text-sm font-medium sm:max-w-[18rem]">
                      {pool.name}
                    </p>
                    <Badge variant={getStatusVariant(pool.testStatus)} size="sm" dot>
                      {pool.testStatus || 'unknown'}
                    </Badge>
                    {#if latencyBadge}
                      <Badge variant={latencyBadge.variant} size="sm">
                        {latencyBadge.text}
                      </Badge>
                    {/if}
                    <Badge variant={pool.isActive ? 'success' : 'default'} size="sm">
                      {pool.isActive ? 'active' : 'inactive'}
                    </Badge>
                    {#if pool.type === 'vercel'}
                      <Badge size="sm">vercel relay</Badge>
                    {/if}
                    {#if pool.type === 'cloudflare'}
                      <Badge size="sm">cloudflare relay</Badge>
                    {/if}
                    {#if pool.type === 'deno'}
                      <Badge size="sm">deno relay</Badge>
                    {/if}
                    {#if pool.type === 'netlify'}
                      <Badge size="sm">netlify relay</Badge>
                    {/if}
                    <Badge size="sm">
                      {pool.boundConnectionCount || 0} bound
                    </Badge>
                  </div>
                  <p class="text-xs text-text-muted truncate mt-1">{pool.proxyUrl}</p>
                  {#if pool.noProxy}
                    <p class="text-xs text-text-muted truncate">No proxy: {pool.noProxy}</p>
                  {/if}
                  <p class="text-[11px] text-text-muted mt-1">
                    Last tested: {formatDateTime(pool.lastTestedAt)}
                    {pool.lastError ? ` · ${pool.lastError}` : ''}
                  </p>
                </div>
              </div>

              <div class="flex items-center justify-end gap-1">
                <Toggle
                  size="sm"
                  checked={pool.isActive === true}
                  onChange={() => onTogglePool(pool)}
                  title={pool.isActive ? 'Disable' : 'Enable'}
                />
                <button
                  type="button"
                  onclick={() => onTestPool(pool.id)}
                  class="p-2 rounded hover:bg-black/5 dark:hover:bg-white/5 text-text-muted hover:text-primary cursor-pointer disabled:opacity-50"
                  title="Test proxy"
                  disabled={testingId === pool.id}
                >
                  <span
                    class="material-symbols-outlined text-[18px]"
                    style={testingId === pool.id ? 'animation: spin 1s linear infinite' : undefined}
                  >
                    {testingId === pool.id ? 'progress_activity' : 'science'}
                  </span>
                </button>
                <button
                  type="button"
                  onclick={() => onEditPool(pool)}
                  class="p-2 rounded hover:bg-black/5 dark:hover:bg-white/5 text-text-muted hover:text-primary cursor-pointer"
                  title="Edit"
                >
                  <span class="material-symbols-outlined text-[18px]">edit</span>
                </button>
                <button
                  type="button"
                  onclick={() => onDeletePool(pool)}
                  class="p-2 rounded hover:bg-red-500/10 text-red-500 cursor-pointer"
                  title="Delete"
                >
                  <span class="material-symbols-outlined text-[18px]">delete</span>
                </button>
              </div>
            </div>
          {/each}
        </div>
      {/if}
    </Card>
