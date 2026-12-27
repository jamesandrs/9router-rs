<script lang="ts">
  import { Plus, Search, Trash2 } from 'lucide-svelte'
  import type { APIKey } from '../../api/client'
  import { compactTokens } from './keyPresentation'
  import { cyclePill, keyListMetrics, type KeySortKey, type PillPhase } from './keyListView'
  import { isBatchBusy } from './tableActions'

  interface Props {
    apiKeys: APIKey[]
    activePill: PillPhase
    requestsPill: PillPhase
    tokensPill: PillPhase
    unusedPill: PillPhase
    searchTerm: string
    sortKey: KeySortKey
    isFiltered: boolean
    batchSelection: string[]
    batchBusy: boolean
    onCreate?: () => void
    onBatchEnable: () => void
    onBatchPause: () => void
    onBatchDelete: () => void
    onClearSelection: () => void
  }

  let {
    apiKeys,
    activePill = $bindable(),
    requestsPill = $bindable(),
    tokensPill = $bindable(),
    unusedPill = $bindable(),
    searchTerm = $bindable(),
    sortKey = $bindable(),
    isFiltered,
    batchSelection,
    batchBusy,
    onCreate,
    onBatchEnable,
    onBatchPause,
    onBatchDelete,
    onClearSelection,
  }: Props = $props()
</script>

<!-- Metrics ribbon, and on a phone it doubles as the filter control.

     Each pill is a count an operator would otherwise get by reading the
     table and adding up rows. The four questions they answer are the ones
     that actually come up on a personal deployment: is it live, is it busy,
     what is it costing, and is anything sitting idle. Tokens and Unused
     replaced Expiring and Expired, and all four replaced Limited and
     Unrestricted — which always read 0 and 4 here, because a pill that
     never changes tells you nothing.
     Every pill cycles three phases: off, then the natural order, then the
     reverse. That makes one tap target enough for both directions of a
     comparison — "busiest" and "idlest" are the same question asked twice.

     Two lines per pill: label above, value below. Side by side they were
     two short strings fighting for a 216px-wide phone card; stacked, the
     value gets the emphasis it deserves.
     Every count is a total over the whole list, never over the filtered
     view: the ribbon is the operator's fixed frame of reference while they
     narrow the table, so filtering to "paused" must not make Active
     read 0. -->
{const metrics = $derived(keyListMetrics(apiKeys))}
<div class="grid grid-cols-2 sm:grid-cols-4 gap-2">
  <!-- Active: filters to live keys on a phone. -->
  <button
    type="button"
    onclick={() => (activePill = cyclePill(activePill))}
    aria-pressed={activePill !== 'off'}
    class="rounded-lg border px-3 py-2 text-left transition-colors cursor-pointer {activePill !==
    'off'
      ? 'border-brand-500/50 bg-brand-500/10'
      : 'border-border bg-surface-2/60 hover:bg-surface-2'}"
  >
    <span class="block text-[11px] text-text-muted">Active</span>
    <span class="mt-0.5 flex items-center gap-1.5">
      <span class="w-1.5 h-1.5 rounded-full bg-success"></span>
      <span class="text-sm font-semibold font-mono text-text-main">{metrics.activeCount}</span>
    </span>
  </button>
  <!-- Requests: a count that is also the sort control. Pressing it orders by
       traffic — most first, then least, then hands ordering back to the
       select. The number stays visible in every phase because it is a total
       for the whole list, not for the current filter. -->
  <button
    type="button"
    onclick={() => (requestsPill = cyclePill(requestsPill))}
    aria-pressed={requestsPill !== 'off'}
    class="rounded-lg border px-3 py-2 text-left transition-colors cursor-pointer {requestsPill !==
    'off'
      ? 'border-brand-500/50 bg-brand-500/10'
      : 'border-border bg-surface-2/60 hover:bg-surface-2'}"
  >
    <span class="block text-[11px] text-text-muted">Requests</span>
    <span class="mt-0.5 flex items-center gap-1">
      <span class="text-sm font-semibold font-mono text-text-main">
        {metrics.totalReqs.toLocaleString()}
      </span>
      {#if requestsPill === 'forward'}
        <span class="material-symbols-outlined text-[12px] text-brand-500" aria-hidden="true">
          arrow_downward
        </span>
      {:else if requestsPill === 'reverse'}
        <span class="material-symbols-outlined text-[12px] text-brand-500" aria-hidden="true">
          arrow_upward
        </span>
      {/if}
    </span>
  </button>
  <!-- Tokens: the spend figure. A personal operator's first question about
       a key list is which one is consuming the quota, and the spread is
       wide enough to be worth seeing — a deployment with four keys can have
       one idle, one at a hundred thousand and one at two billion. Forward is
       the heaviest first, reverse the lightest, and either way the number is
       the total across every key, not the rows currently showing. -->
  <button
    type="button"
    onclick={() => {
      tokensPill = cyclePill(tokensPill)
      /* Requests and Tokens both order by a spend figure, so engaging one
         releases the other: two spend sorts at once would leave the
         comparator ambiguous. */
      if (tokensPill !== 'off') requestsPill = 'off'
    }}
    aria-pressed={tokensPill !== 'off'}
    class="rounded-lg border px-3 py-2 text-left transition-colors cursor-pointer {tokensPill !==
    'off'
      ? 'border-brand-500/50 bg-brand-500/10'
      : 'border-border bg-surface-2/60 hover:bg-surface-2'}"
  >
    <span class="block text-[11px] text-text-muted">Tokens</span>
    <span class="mt-0.5 block text-sm font-semibold font-mono text-text-main">
      {compactTokens(metrics.totalTokens)}
    </span>
  </button>
  <!-- Unused: never spent. Half of a personal deployment can be keys that
       were minted for a tool that never got configured, and each one is a
       credential that grants access to nothing while still being something
       to leak. This pill is the cleanup list. -->
  <button
    type="button"
    onclick={() => (unusedPill = cyclePill(unusedPill))}
    aria-pressed={unusedPill !== 'off'}
    class="rounded-lg border px-3 py-2 text-left transition-colors cursor-pointer {unusedPill !==
    'off'
      ? 'border-brand-500/50 bg-brand-500/10'
      : 'border-border bg-surface-2/60 hover:bg-surface-2'}"
  >
    <span class="block text-[11px] text-text-muted">Unused</span>
    <span
      class="mt-0.5 block text-sm font-semibold font-mono {metrics.unusedCount > 0
        ? 'text-warning'
        : 'text-text-subtle'}"
    >
      {metrics.unusedCount}
    </span>
  </button>
</div>
<!-- Search and sort, plus the create action.

     Status and Scope used to be selects here. On a phone they had no room
     beside a search field, and reaching them meant two taps into a menu to
     arrive at a state the pills above already express — so those pills are
     the filter now, and this bar keeps only what a pill cannot do: match on
     text, order the result, and start a new key.

     Create Key sits at the right end of the search row rather than in the
     card header. It is the one action an operator takes after reading the
     list, so it belongs where the reading ends rather than where it begins,
     and on a phone the header is the first thing to scroll away. -->
<div class="flex items-center gap-2 rounded-lg border border-border bg-surface-2/50 p-2.5">
  <div class="relative flex-1 min-w-0">
    <span
      class="absolute left-3 top-1/2 -translate-y-1/2 text-text-subtle pointer-events-none"
      aria-hidden="true"
    >
      <Search class="w-4 h-4" />
    </span>
    <input
      type="text"
      value={searchTerm}
      oninput={(e) => (searchTerm = e.currentTarget.value)}
      placeholder="Search keys or tokens..."
      aria-label="Search keys"
      class="w-full pl-9 pr-3 py-1.5 rounded-lg bg-bg border border-border font-mono text-xs text-text-main placeholder:text-text-subtle focus:outline-none focus:border-brand-500/50 transition-colors"
    />
  </div>
  <label
    class="flex items-center gap-1.5 rounded-lg border border-border bg-bg px-2.5 py-1.5 text-xs shrink-0"
  >
    <span class="text-text-subtle">Sort</span>
    <select
      value={sortKey}
      onchange={(e) => (sortKey = e.currentTarget.value as 'newest' | 'name' | 'requests')}
      aria-label="Sort keys"
      class="bg-transparent border-0 p-0 text-xs font-medium text-text-main focus:outline-none cursor-pointer"
    >
      <option value="newest">Newest</option>
      <option value="name">Name</option>
      <option value="requests">Requests</option>
    </select>
  </label>
  {#if isFiltered}
    <button
      type="button"
      onclick={() => {
        searchTerm = ''
        activePill = 'off'
        requestsPill = 'off'
        tokensPill = 'off'
        unusedPill = 'off'
      }}
      class="shrink-0 rounded-lg px-2.5 py-1.5 text-xs text-text-muted hover:text-text-main hover:bg-surface-2 transition-colors cursor-pointer"
    >
      Clear
    </button>
  {/if}
  <button
    type="button"
    onclick={() => onCreate?.()}
    aria-label="Create Key"
    class="shrink-0 inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-brand-500 hover:bg-brand-600 text-white text-xs font-semibold transition cursor-pointer"
  >
    <Plus class="w-3.5 h-3.5" />
    <!-- One label, not a responsive pair. "Create Key" on desktop and
         "New" on a phone gave the same control two accessible names, so
         getByRole('button', {name: 'Create Key'}) — what the e2e suite and
         any screen-reader user addresses it by — matched nothing below sm.
         aria-label pins one name at every width; the visible text is
         shortened with CSS, which changes what is read off the screen
         without changing what the control is called. -->
    <span class="hidden sm:inline">Create Key</span>
    <span class="sm:hidden" aria-hidden="true">New</span>
  </button>
</div>

<!-- Batch bar. It sits directly under the search row, above the list it
     acts on: selecting rows is the last thing an operator does before
     reaching for Enable, Pause or Delete, so the actions belong within a
     thumb of the selection rather than a screen away above the filters. -->
{#if batchSelection.length > 0}
  <div
    class="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-surface-2 px-3 py-2"
  >
    <span class="text-xs text-text-main">{batchSelection.length} selected</span>
    <div class="flex flex-wrap items-center gap-1.5">
      <button
        type="button"
        disabled={isBatchBusy(batchBusy, batchSelection)}
        onclick={onBatchEnable}
        class="flex items-center gap-1 rounded-lg border border-emerald-500/30 px-2.5 py-2 sm:py-1 text-[11px] text-emerald-600 transition-colors hover:bg-emerald-500/10 disabled:opacity-50 dark:text-emerald-400"
      >
        <span class="material-symbols-outlined text-[14px]">check_circle</span>
        Enable
      </button>
      <button
        type="button"
        disabled={isBatchBusy(batchBusy, batchSelection)}
        onclick={onBatchPause}
        class="flex items-center gap-1 rounded-lg border border-amber-500/30 px-2.5 py-2 sm:py-1 text-[11px] text-amber-600 transition-colors hover:bg-amber-500/10 disabled:opacity-50 dark:text-amber-400"
      >
        <span class="material-symbols-outlined text-[14px]">pause</span>
        Pause
      </button>
      <button
        type="button"
        disabled={isBatchBusy(batchBusy, batchSelection)}
        onclick={onBatchDelete}
        class="flex items-center gap-1 rounded-lg border border-red-500/30 px-2.5 py-2 sm:py-1 text-[11px] text-red-500 transition-colors hover:bg-red-500/10 disabled:opacity-50"
      >
        <Trash2 class="w-3 h-3" />
        Delete
      </button>
      <button
        type="button"
        onclick={onClearSelection}
        class="rounded-lg px-2 py-1 text-[11px] text-text-muted transition-colors hover:bg-surface-3 hover:text-text-main"
      >
        Clear
      </button>
    </div>
  </div>
{/if}
