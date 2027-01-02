<script lang="ts">
  import {
    showAlertDialog,
    showConfirmDialog,
    showPromptDialog,
  } from '../../shared/lib/alertDialog'
  import { Zap } from 'lucide-svelte'
  import Card from '../../shared/ui/Card.svelte'
  import Toggle from '../../shared/ui/Toggle.svelte'
  import { api, type DatabaseStats } from '../../api/client'

  interface Props {
    observabilityMode: 'full' | 'errors_warnings' | 'off'
    retentionDays: number
    maxRequestRecords: number
    // Optional until ProfileSettingsView wires it: 0 = unlimited.
    maxStorageMb?: number
    usageHistoryRetentionDays: number
    dbStats: DatabaseStats | null
    dbStatsError: string | null
    onLoadDbStats: () => Promise<void>
  }

  let {
    observabilityMode = $bindable(),
    retentionDays = $bindable(),
    maxRequestRecords = $bindable(),
    maxStorageMb = $bindable(0),
    usageHistoryRetentionDays = $bindable(),
    dbStats,
    dbStatsError,
    onLoadDbStats,
  }: Props = $props()

  type ExtendedDbStats = DatabaseStats & {
    walSizeBytes?: number
    rollupSizeBytes?: number
    activityDirSizeBytes?: number
    usedBytes?: number
    requestDetailsPayloadBytes?: number
    usageHistoryPayloadBytes?: number
    overStorageCap?: boolean
    lastRetentionAt?: string
    lastPruned?: number
  }
  const extStats = $derived(dbStats as ExtendedDbStats | null)

  let isPruning = $state(false)
  let isPruningUsage = $state(false)
  let isVacuuming = $state(false)

  async function handlePrune() {
    if (
      !(await showConfirmDialog(
        'Prune Request Log details older than the retention age or over the record/storage caps? The usage ledger is not touched.',
        {
          title: 'Prune Request Logs',
          confirmLabel: 'Prune',
          destructive: true,
        }
      ))
    )
      return
    try {
      isPruning = true
      const res = await api.pruneDatabase()
      // The prune routes answer 200 with success:false on a failed
      // delete; that must not read as a completed prune.
      if (res.success === false) {
        await showAlertDialog(`Failed to prune${res.error ? `: ${res.error}` : '.'}`)
      } else {
        await showAlertDialog(
          `Pruned ${res.pruned} record(s) and compacted the database${res.databaseSizeBytes ? ` (${formatBytes(res.databaseSizeBytes)} now)` : ''}.`
        )
      }
      await onLoadDbStats()
    } catch (err) {
      await showAlertDialog(`Failed to prune: ${err instanceof Error ? err.message : String(err)}`)
    } finally {
      isPruning = false
    }
  }

  async function handlePruneUsage() {
    const daysLabel =
      usageHistoryRetentionDays > 0 ? `${usageHistoryRetentionDays} days` : '30 days'
    const effectiveDays = usageHistoryRetentionDays > 0 ? usageHistoryRetentionDays : 30
    try {
      isPruningUsage = true
      const preview = await api.pruneUsageHistory({ days: effectiveDays, dryRun: true })
      if (preview.success === false) {
        await showAlertDialog(
          `Failed to prune usage history${preview.error ? `: ${preview.error}` : '.'}`
        )
        return
      }
      const oldest = dbStats?.usageHistoryOldestTimestamp
        ? ` (oldest row: ${dbStats.usageHistoryOldestTimestamp.slice(0, 10)})`
        : ''
      const prompt = `Prune usage history older than ${daysLabel}${oldest}?\n\nThis will permanently delete ${preview.wouldDelete?.toLocaleString() ?? 0} request records before ${preview.cutoff.slice(0, 10)}. Per-key token budgets will be carried over.\n\nType "PRUNE" to confirm:`
      const answer = await showPromptDialog(prompt, {
        title: 'Prune usage history',
        confirmLabel: 'Prune',
        destructive: true,
        validate: (value) => (value === 'PRUNE' ? null : 'Type "PRUNE" to confirm.'),
      })
      if (answer !== 'PRUNE') return

      const res = await api.pruneUsageHistory({ days: effectiveDays })
      if (res.success === false) {
        await showAlertDialog(`Failed to prune usage history${res.error ? `: ${res.error}` : '.'}`)
      } else {
        await showAlertDialog(
          `Pruned ${res.pruned?.toLocaleString() ?? 0} ledger record(s) and compacted the database${res.databaseSizeBytes ? ` (${formatBytes(res.databaseSizeBytes)} now)` : ''}. ${res.carriedTokens?.toLocaleString() ?? 0} tokens carried into per-key budgets.`
        )
      }
      await onLoadDbStats()
    } catch (err) {
      await showAlertDialog(
        `Failed to prune usage history: ${err instanceof Error ? err.message : String(err)}`
      )
    } finally {
      isPruningUsage = false
    }
  }
  async function handleVacuum() {
    if (
      !(await showConfirmDialog(
        'Compact SQLite database (VACUUM)? This will return unallocated pages back to disk.',
        { title: 'Compact database', confirmLabel: 'Compact' }
      ))
    )
      return
    try {
      isVacuuming = true
      const res = await api.vacuumDatabase()
      if (res.success === false) {
        await showAlertDialog(
          'Failed to vacuum: the database reported the VACUUM did not complete.'
        )
      } else {
        await showAlertDialog('Database vacuumed successfully!')
      }
      await onLoadDbStats()
    } catch (err) {
      await showAlertDialog(`Failed to vacuum: ${err instanceof Error ? err.message : String(err)}`)
    } finally {
      isVacuuming = false
    }
  }

  function formatBytes(bytes?: number): string {
    if (!bytes || bytes <= 0) return '0 B'
    const units = ['B', 'KB', 'MB', 'GB']
    const i = Math.floor(Math.log(bytes) / Math.log(1024))
    return `${(bytes / Math.pow(1024, i)).toFixed(i > 0 ? 1 : 0)} ${units[i]}`
  }
</script>

<!-- SECTION 5: Observability & Storage Retention -->
<Card padding="md" class="space-y-3">
  <div class="flex items-center justify-between card-title-row pb-2 border-b border-border">
    <div class="flex items-center gap-2">
      <Zap class="w-4 h-4 text-brand-500" />
      <h2 class="text-sm font-bold text-text-main">Observability & Storage Retention</h2>
    </div>
    <Toggle
      checked={observabilityMode !== 'off'}
      size="sm"
      label="Enable Observability"
      onChange={(val) =>
        (observabilityMode = val
          ? observabilityMode === 'off'
            ? 'full'
            : observabilityMode
          : 'off')
      }
    />
  </div>

  <div class="space-y-3 text-xs">
    <p class="text-text-muted leading-relaxed">
      Request Logs are the diagnostic detail rows (payloads, headers, attempt legs), capped below.
      The usage ledger is the billing/quota history: it is never auto-pruned and only the manual
      ledger prune removes it. Full (the default) records every request in Request Logs, successes
      and failures alike; Errors + Warnings records only errors and degraded successes (failover or
      upstream error), clean successes keep only their usage-ledger row; Off records nothing,
      including no pending row.
    </p>

    <!-- Observability Mode & Retention Controls -->
    <div class="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-5 gap-3">
      <div class="space-y-1">
        <label class="text-[11px] font-medium text-text-muted" for="observability-mode">
          Observability Mode
        </label>
        <select
          id="observability-mode"
          bind:value={observabilityMode}
          class="w-full rounded-lg border border-border bg-surface-2 px-2.5 py-1.5 text-xs text-text-main focus:border-brand-500 focus:outline-none"
        >
          <option value="full">Full (Record all requests)</option>
          <option value="errors_warnings">Errors + Warnings only</option>
          <option value="off">Off (Record nothing)</option>
        </select>
      </div>

      <div class="space-y-1">
        <label class="text-[11px] font-medium text-text-muted" for="diagnostics-retention">
          Diagnostics Retention
        </label>
        <select
          id="diagnostics-retention"
          bind:value={retentionDays}
          class="w-full rounded-lg border border-border bg-surface-2 px-2.5 py-1.5 text-xs text-text-main focus:border-brand-500 focus:outline-none"
        >
          {#if ![0, 1, 3, 7, 14, 30].includes(retentionDays)}
            <option value={retentionDays}>{retentionDays} days</option>
          {/if}
          <option value={1}>1 day (low-memory)</option>
          <option value={3}>3 days</option>
          <option value={7}>7 days</option>
          <option value={14}>14 days</option>
          <option value={30}>30 days (default)</option>
          <option value={0}>Unlimited age</option>
        </select>
      </div>

      <div class="space-y-1">
        <label class="text-[11px] font-medium text-text-muted" for="max-request-records">
          Max Request Records (1–1000)
        </label>
        <input
          id="max-request-records"
          type="number"
          bind:value={maxRequestRecords}
          min="1"
          max="1000"
          step="1"
          class="w-full rounded-lg border border-border bg-surface-2 px-2.5 py-1.5 text-xs text-text-main focus:border-brand-500 focus:outline-none"
        />
      </div>

      <div class="space-y-1">
        <label class="text-[11px] font-medium text-text-muted" for="max-storage-mb">
          Max Storage (MB, 0 = unlimited)
        </label>
        <input
          id="max-storage-mb"
          type="number"
          bind:value={maxStorageMb}
          min="0"
          max="1000000"
          step="16"
          class="w-full rounded-lg border border-border bg-surface-2 px-2.5 py-1.5 text-xs text-text-main focus:border-brand-500 focus:outline-none"
        />
      </div>

      <div class="space-y-1">
        <label class="text-[11px] font-medium text-text-muted" for="usage-ledger-retention">
          Usage Ledger Retention
        </label>
        <select
          id="usage-ledger-retention"
          bind:value={usageHistoryRetentionDays}
          class="w-full rounded-lg border border-border bg-surface-2 px-2.5 py-1.5 text-xs text-text-main focus:border-brand-500 focus:outline-none"
        >
          {#if ![0, 30, 90, 180, 365].includes(usageHistoryRetentionDays)}
            <option value={usageHistoryRetentionDays}>{usageHistoryRetentionDays} days</option>
          {/if}
          <option value={0}>Keep forever (default)</option>
          <option value={30}>30 days</option>
          <option value={90}>90 days</option>
          <option value={180}>180 days</option>
          <option value={365}>365 days (1 year)</option>
        </select>
      </div>
    </div>

    <!-- Database Storage Stats & Actions. The numbers come from the
             admin-session stats endpoint, so an install whose dashboard is open
             without a session (requireLogin off) fails it while every other card
             works: the rows then read "—" and the reason is printed, instead of
             the whole block — buttons included — vanishing. -->
    <div class="p-3 rounded-lg bg-bg border border-border space-y-3">
      <div class="flex flex-wrap items-center justify-between gap-2 text-[11px]">
        <div>
          <span class="text-text-muted">Database File Size:</span>
          <span class="font-mono font-semibold text-text-main">
            {dbStats ? formatBytes(dbStats.databaseSizeBytes) : '—'}
          </span>
        </div>
        <div>
          <span class="text-text-muted">Request Logs (details, capped):</span>
          <span class="font-mono font-semibold text-text-main">
            {dbStats ? `${(dbStats.requestDetailsCount ?? 0).toLocaleString()} rows` : '—'}
          </span>
        </div>
        <div>
          <span class="text-text-muted">Usage Ledger (history, not auto-pruned):</span>
          <span class="font-mono font-semibold text-text-main">
            {dbStats ? `${(dbStats.usageHistoryCount ?? 0).toLocaleString()} rows` : '—'}
          </span>
          {#if dbStats?.usageHistoryOldestTimestamp}
            <span class="text-[10px] text-text-subtle font-mono ml-1">
              (since {dbStats.usageHistoryOldestTimestamp.slice(0, 10)})
            </span>
          {/if}
        </div>
        {#if extStats?.walSizeBytes}
          <div>
            <span class="text-text-muted">WAL:</span>
            <span class="font-mono font-semibold text-text-main">
              {formatBytes(extStats.walSizeBytes)}
            </span>
          </div>
        {/if}
        {#if extStats?.activityDirSizeBytes}
          <div>
            <span class="text-text-muted">Activity Dir:</span>
            <span class="font-mono font-semibold text-text-main">
              {formatBytes(extStats.activityDirSizeBytes)}
            </span>
          </div>
        {/if}
        {#if extStats?.overStorageCap}
          <div class="text-amber-500 font-semibold">
            Over storage cap — prune details or compact
          </div>
        {/if}
        {#if extStats?.lastRetentionAt}
          <div>
            <span class="text-text-muted">Last Retention:</span>
            <span class="font-mono font-semibold text-text-main">
              {extStats.lastRetentionAt.slice(0, 16).replace('T', ' ')}
              {#if extStats.lastPruned}({extStats.lastPruned} pruned){/if}
            </span>
          </div>
        {/if}
        {#if !dbStats || (dbStats.reclaimableBytes ?? 0) > 0}
          <div>
            <span class="text-text-muted">Reclaimable:</span>
            <span class="font-mono font-semibold text-amber-500">
              {dbStats ? formatBytes(dbStats.reclaimableBytes ?? 0) : '—'}
            </span>
          </div>
        {/if}
      </div>

      {#if dbStatsError}
        <div
          class="flex flex-wrap items-center gap-2 rounded-lg border border-amber-500/30 bg-amber-500/10 px-2.5 py-2 text-[11px] text-amber-500"
        >
          <span>Storage stats unavailable — {dbStatsError}</span>
          <button
            type="button"
            onclick={onLoadDbStats}
            class="rounded-md border border-amber-500/40 px-2 py-0.5 font-semibold transition-colors hover:bg-amber-500/20 cursor-pointer"
          >
            Retry
          </button>
        </div>
      {/if}

      <div class="flex flex-wrap gap-2 pt-1 border-t border-border-subtle/60">
        <button
          type="button"
          onclick={handlePrune}
          disabled={isPruning}
          class="flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-surface-2 hover:bg-surface-3 border border-border text-xs text-text-main font-medium transition cursor-pointer disabled:opacity-50"
        >
          <span>{isPruning ? 'Pruning...' : 'Prune Expired Records'}</span>
        </button>
        <button
          type="button"
          onclick={handlePruneUsage}
          disabled={isPruningUsage || (dbStats !== null && (dbStats.usageHistoryCount ?? 0) === 0)}
          class="flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-surface-2 hover:bg-surface-3 border border-border text-xs text-text-main font-medium transition cursor-pointer disabled:opacity-50"
        >
          <span>{isPruningUsage ? 'Pruning Ledger...' : 'Prune Usage History'}</span>
        </button>
        <button
          type="button"
          onclick={handleVacuum}
          disabled={isVacuuming}
          class="flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-brand-500/10 hover:bg-brand-500/20 border border-brand-500/30 text-xs text-brand-500 font-semibold transition cursor-pointer disabled:opacity-50"
        >
          <span>{isVacuuming ? 'Compacting...' : 'Compact Database (VACUUM)'}</span>
        </button>
      </div>
    </div>
  </div>
</Card>
