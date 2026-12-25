<script lang="ts">
  import { emailPrivacy } from '../../shared/lib/privacy'

  interface Props {
    selectedCount: number
    hasConnections: boolean
    hasProxyPools: boolean
    isTestingOneByOne: boolean
    isStoppingOneByOne: boolean
    oneByOneSummary: {
      total: number
      completed: number
      passed: number
      failed: number
      stopped: boolean
    } | null
    oneByOneCurrentId: string | null
    runningLabel: string
    isRoundRobin: boolean
    stickyLimit: string
    isAllSelected: boolean
    connTab: 'active' | 'error' | 'banned'
    tabCounts: { active: number; error: number; banned: number }
    onDeleteSelected: () => void
    onApplyProxy: () => void
    onRunOneByOne: () => void
    onStopOneByOne: () => void
    onToggleRoundRobin: () => void
    onStickyLimitChange: () => void
    onCustomHeaders: () => void
    onToggleSelectAll: () => void
  }

  let {
    selectedCount,
    hasConnections,
    hasProxyPools,
    isTestingOneByOne,
    isStoppingOneByOne,
    oneByOneSummary,
    oneByOneCurrentId,
    runningLabel,
    isRoundRobin,
    stickyLimit = $bindable(),
    isAllSelected,
    connTab = $bindable(),
    tabCounts,
    onDeleteSelected,
    onApplyProxy,
    onRunOneByOne,
    onStopOneByOne,
    onToggleRoundRobin,
    onStickyLimitChange,
    onCustomHeaders,
    onToggleSelectAll,
  }: Props = $props()
</script>

    <!-- Header -->
    <div class="mb-3 flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
      <h2 class="text-lg font-semibold">Connections</h2>
      <div class="flex flex-col gap-3 sm:flex-row sm:items-center sm:gap-3">
        {#if selectedCount > 0}
          <button
            type="button"
            onclick={onDeleteSelected}
            class="inline-flex items-center justify-center gap-2 font-semibold transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] bg-red-500/10 hover:bg-red-500/20 text-red-600 dark:text-red-400 border border-red-500/30 h-7 px-3 text-xs rounded-[8px]"
          >
            <span class="material-symbols-outlined text-[18px]">delete</span>
            Delete Selected ({selectedCount})
          </button>
        {/if}

        {#if hasConnections && hasProxyPools}
          <button
            type="button"
            onclick={onApplyProxy}
            class="inline-flex items-center justify-center gap-2 font-semibold transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] disabled:opacity-50 disabled:cursor-not-allowed bg-surface-2 hover:bg-surface-3 text-text-main border border-border h-7 px-3 text-xs rounded-[8px]"
          >
            <span class="material-symbols-outlined text-[18px]">lan</span>
            Apply Proxy
          </button>
        {/if}

        <button
          type="button"
          onclick={onRunOneByOne}
          disabled={isTestingOneByOne || !hasConnections}
          class="inline-flex items-center justify-center gap-2 font-semibold transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] disabled:opacity-50 disabled:cursor-not-allowed bg-surface-2 hover:bg-surface-3 text-text-main border border-border h-7 px-3 text-xs rounded-[8px]"
        >
          <span class="material-symbols-outlined text-[18px] {isTestingOneByOne ? 'animate-spin text-primary' : ''}">sync</span>
          {isTestingOneByOne ? 'Testing Connection One-by-One...' : 'Test Connection One-by-One'}
        </button>

        {#if isTestingOneByOne}
          <button
            type="button"
            onclick={onStopOneByOne}
            disabled={isStoppingOneByOne}
            class="inline-flex items-center justify-center gap-2 font-semibold transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] disabled:opacity-50 disabled:cursor-not-allowed bg-transparent hover:bg-surface-2 text-text-muted hover:text-text-main h-7 px-3 text-xs rounded-[8px]"
          >
            <span class="material-symbols-outlined text-[18px]">stop</span>
            {isStoppingOneByOne ? 'Stopping...' : 'Stop'}
          </button>
        {/if}

        <div class="flex flex-wrap items-center gap-2">
          <span class="text-xs text-text-muted font-medium">Round Robin</span>
          <button
            type="button"
            role="switch"
            aria-label="Toggle Round Robin"
            aria-checked={isRoundRobin}
            onclick={onToggleRoundRobin}
            class="relative inline-flex shrink-0 cursor-pointer rounded-full transition-colors duration-150 ease-in-out focus:outline-none focus:ring-2 focus:ring-brand-500/30 {isRoundRobin ? 'bg-brand-500' : 'bg-surface-3'} w-11 h-6"
          >
            <span
              class="pointer-events-none inline-block rounded-full bg-white shadow-sm transform transition duration-150 ease-in-out {isRoundRobin ? 'translate-x-5' : 'translate-x-0.5'} size-5 mt-0.5"
            ></span>
          </button>
          {#if isRoundRobin}
            <div class="flex items-center gap-1.5">
              <span class="text-xs text-text-muted">Sticky:</span>
              <input
                type="number"
                min="1"
                bind:value={stickyLimit}
                onchange={onStickyLimitChange}
                placeholder="1"
                class="w-14 px-2 py-1 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary"
              />
            </div>
          {/if}

          <button
            type="button"
            onclick={onCustomHeaders}
            class="inline-flex h-7 items-center gap-1.5 rounded-[8px] px-3 text-xs font-medium text-text-muted transition-colors hover:bg-surface-2 hover:text-text-main"
          >
            <span class="material-symbols-outlined text-[18px]" aria-hidden="true">tune</span>
            Custom headers
          </button>
        </div>
      </div>
    </div>

    <!-- One-by-One summary (upstream parity) -->
    {#if oneByOneSummary}
      <div class="mb-3 rounded-lg border border-black/10 bg-black/[0.02] px-3 py-2 text-xs text-text-muted dark:border-white/10 dark:bg-white/[0.03]">
        <div class="flex flex-wrap items-center gap-3">
          <span>Total: {oneByOneSummary.total}</span>
          <span>Completed: {oneByOneSummary.completed}</span>
          <span>Passed: {oneByOneSummary.passed}</span>
          <span>Failed: {oneByOneSummary.failed}</span>
          {#if oneByOneSummary.stopped}
            <span class="text-amber-600 dark:text-amber-400">Stopped</span>
          {/if}
          {#if isTestingOneByOne && oneByOneCurrentId}
            <span>
              Running: {runningLabel}
            </span>
          {/if}
        </div>
      </div>
    {/if}

    <!-- Select All Checkbox & Sensor Email Toggle -->
    {#if hasConnections}
      <div class="mb-3 flex items-center justify-between gap-2 border-b border-black/[0.03] pb-2 dark:border-white/[0.03]">
        <label class="flex cursor-pointer items-center gap-1.5 text-xs text-text-muted hover:text-primary">
          <input
            type="checkbox"
            checked={isAllSelected}
            onchange={onToggleSelectAll}
            class="h-3.5 w-3.5 rounded border-gray-300 text-primary focus:ring-primary cursor-pointer"
          />
          Select All
        </label>

        <!-- Sensor Email Toggle Button -->
        <button
          type="button"
          onclick={() => emailPrivacy.toggle()}
          class="flex items-center gap-1.5 rounded-lg border px-2.5 py-1 text-xs transition-colors cursor-pointer {$emailPrivacy ? 'border-brand-500/40 bg-brand-500/10 text-brand-500 font-medium' : 'border-border-subtle bg-surface text-text-muted hover:text-text-main hover:bg-surface-2'}"
          title={$emailPrivacy ? 'Tampilkan email lengkap' : 'Sensor / sembunyikan email'}
        >
          <span class="material-symbols-outlined text-[15px]">
            {$emailPrivacy ? 'visibility_off' : 'visibility'}
          </span>
          <span>{$emailPrivacy ? 'Email Disensor' : 'Sensor Email'}</span>
        </button>
      </div>
    {/if}

    <!-- Connection tabs: Active / Error / Banned. Every connection belongs to
         exactly one tab; banned connections are excluded from Error. -->
    <div class="flex gap-1 border border-border rounded-lg bg-surface px-1 py-1 sm:px-2">
      <button
        type="button"
        onclick={() => (connTab = 'active')}
        class="px-3 py-1.5 text-xs font-medium rounded-md transition-colors {connTab === 'active'
          ? 'bg-primary text-white shadow-[var(--shadow-soft)]'
          : tabCounts.active === 0
            ? 'text-text-muted/40 pointer-events-none'
            : 'text-text-main hover:text-text-main hover:bg-surface-2'}"
        disabled={tabCounts.active === 0}
      >
        Active <span class="ml-1">{tabCounts.active}</span>
      </button>
      <button
        type="button"
        onclick={() => (connTab = 'error')}
        class="px-3 py-1.5 text-xs font-medium rounded-md transition-colors {connTab === 'error'
          ? 'bg-red-500/10 text-red-600 dark:text-red-400 shadow-[var(--shadow-soft)]'
          : tabCounts.error === 0
            ? 'text-text-muted/40 pointer-events-none'
            : 'text-text-main hover:text-text-main hover:bg-surface-2'}"
        disabled={tabCounts.error === 0}
      >
        Error <span class="ml-1">{tabCounts.error}</span>
      </button>
      <button
        type="button"
        onclick={() => (connTab = 'banned')}
        class="px-3 py-1.5 text-xs font-medium rounded-md transition-colors {connTab === 'banned'
          ? 'bg-orange-500/10 text-orange-600 dark:text-orange-400 shadow-[var(--shadow-soft)]'
          : tabCounts.banned === 0
            ? 'text-text-muted/40 pointer-events-none'
            : 'text-text-main hover:text-text-main hover:bg-surface-2'}"
        disabled={tabCounts.banned === 0}
      >
        <span class="material-symbols-outlined text-[14px] mr-1">block</span>
        Banned <span class="ml-1">{tabCounts.banned}</span>
      </button>
    </div>
