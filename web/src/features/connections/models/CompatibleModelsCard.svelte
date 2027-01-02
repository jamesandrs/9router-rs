<script lang="ts">
  // Compatible-node models card: manual add/import/test-all/remove-all
  // controls, the shared search/filter/batch toolbar, and the compatible
  // row list. Markup extracted verbatim from ProviderModelsSection.svelte
  // (F15); all state and actions live in models/modelSection.svelte.ts and
  // the action modules beside it.
  import ModelSearchBar from '../ModelSearchBar.svelte'
  import ModelFilterChips from '../ModelFilterChips.svelte'
  import ModelBatchBar from '../ModelBatchBar.svelte'
  import { formatThinkingOptionLabel } from '../providerThinking'
  import { capsLabel, effortLabel } from './capsLabel'
  import { syncMetaLine } from './syncMode'
  import type { ProviderModelsState } from './modelSection.svelte'
  import {
    handleAddCompatibleModel,
    handleDeleteCompatibleModel,
    handleRemoveAllCompatibleModels,
    handleTestAllCompatibleModels,
    handleTestCompatibleModel,
    copyCompatibleModel,
  } from './compatibleModelActions'
  import {
    toggleModelSelected,
    handleToolbarToggleAll,
    handleToolbarClearSelection,
    handleTestSelectedCompatibleModels,
    handleDisableSelectedModels,
    handleEnableSelectedModels,
    handleDeleteSelectedModels,
    handleAutoDisableDeadModels,
    handleSyncModelDeprecations,
  } from './modelMaintenanceActions'

  interface Props {
    s: ProviderModelsState
  }

  let { s }: Props = $props()
  let enabledRows = $derived(s.filteredRows.filter((row) => !row.disabled))
  let disabledRows = $derived(s.filteredRows.filter((row) => row.disabled))
  let orderedRows = $derived([...enabledRows, ...disabledRows])
</script>

<div
  class="bg-surface border border-border-subtle rounded-[10px] shadow-[var(--shadow-soft)] p-3.5"
>
  <div class="flex flex-col gap-3">
    <div class="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
      <div class="flex flex-wrap items-center gap-3">
        <h2 class="text-lg font-semibold">Available Models</h2>
        {#if s.providerThinkingLevels}
          <select
            aria-label="Provider thinking mode"
            title="Sets per-provider thinking override for requests routed to this provider"
            value={s.thinkingLevel}
            onchange={(e) => s.handleThinkingChange(e)}
            class="rounded-md border border-border bg-background px-2 py-1 text-xs focus:border-primary focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-primary/30 cursor-pointer"
          >
            {#each s.providerThinkingLevels as opt (opt)}
              <option value={opt}>Thinking: {formatThinkingOptionLabel(opt)}</option>
            {/each}
          </select>
        {/if}
      </div>
    </div>
    <p class="text-sm text-text-muted">
      Models sync automatically from this endpoint's /models listing, like every other provider — no
      manual import. Add an id by hand only when the endpoint has no /models listing.
    </p>
    {#if syncMetaLine(s.providerId, s.syncMeta)}
      <p class="text-xs text-text-muted">{syncMetaLine(s.providerId, s.syncMeta)}</p>
    {/if}
    {#if s.syncMeta?.lastError}
      <p class="text-xs text-red-500">Last sync error: {s.syncMeta.lastError}</p>
    {/if}
    <!-- Row 1: the field and its own button. Row 2: the bulk actions, which
           are a different kind of thing — they act on the whole list, not on
           what was typed — so they get their own line instead of competing
           with the input for width. The two cost notes stay visible under
           row 2: they are warnings about quota and about deleting imported
           work, and hiding them behind a hover means an operator meets the
           consequence only after clicking. -->
    <div class="flex flex-col gap-2 rounded-lg border border-border-subtle bg-surface-2/40 p-2.5">
      <div class="flex flex-wrap items-end gap-2">
        <div class="min-w-[200px] flex-1">
          <label
            for="new-compatible-model-input"
            class="mb-1 block text-[10px] font-semibold uppercase tracking-wide text-text-muted/70"
          >
            Model ID
          </label>
          <input
            id="new-compatible-model-input"
            type="text"
            bind:value={s.newCompatibleModel}
            onkeydown={(e) => {
              if (e.key === 'Enter') handleAddCompatibleModel(s)
            }}
            placeholder={
              s.isAnthropicCompatibleNode
                ? 'claude-3-opus-20240229'
                : 'gpt-4o — paste a list for several'
            }
            class="w-full rounded-lg border border-border bg-background px-3 py-1.5 text-sm text-text-main placeholder:text-text-muted focus:outline-none focus:border-primary"
          />
          {#if
            s.newCompatibleModelsPlan.ids.length > 1 || s.newCompatibleModelsPlan.invalid.length > 0
          }
            <p class="mt-1 text-xs text-text-muted">
              {s.newCompatibleModelsPlan.ids.length} id{s.newCompatibleModelsPlan.ids.length === 1
                ? ''
                : 's'}
              to add
              {#if s.newCompatibleModelsPlan.duplicates.length > 0}
                · {s.newCompatibleModelsPlan.duplicates.length} repeated
              {/if}
              {#if s.newCompatibleModelsPlan.invalid.length > 0}
                · {s.newCompatibleModelsPlan.invalid.length} rejected (no slash, pipe or quotes in
                an id)
              {/if}
            </p>
          {/if}
        </div>
        <button
          type="button"
          onclick={() => handleAddCompatibleModel(s)}
          disabled={!s.newCompatibleModel.trim() || s.isAddingCompatibleModel}
          class="inline-flex h-8 items-center justify-center gap-1.5 rounded-[8px] bg-brand-500 px-3 text-xs font-semibold text-white shadow-sm transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out hover:bg-brand-600 active:scale-[0.97] disabled:opacity-50 cursor-pointer disabled:cursor-not-allowed"
        >
          <span class="material-symbols-outlined text-[16px]">add</span>
          {s.isAddingCompatibleModel ? 'Adding...' : 'Add'}
        </button>
      </div>
      <div class="flex flex-wrap items-center gap-2">
        <button
          type="button"
          onclick={() => handleSyncModelDeprecations(s, false)}
          disabled={!s.canImportCompatible || s.isSyncingModels}
          title="Fetch this endpoint's /models now and replace the synced list (also runs automatically)"
          class="inline-flex h-8 items-center justify-center gap-1.5 rounded-[8px] border border-border bg-surface-2 px-3 text-xs font-medium text-text-main transition-colors hover:bg-surface-3 disabled:opacity-50 cursor-pointer disabled:cursor-not-allowed"
        >
          <span class="material-symbols-outlined text-[16px]">
            {s.isSyncingModels ? 'progress_activity' : 'sync'}
          </span>
          {s.isSyncingModels ? 'Syncing...' : 'Sync models'}
        </button>
        <button
          type="button"
          onclick={() => handleTestAllCompatibleModels(s)}
          disabled={s.compatibleRows.length === 0 || s.compatibleTestAllRunning}
          title="Test all sends a real completion per model and consumes account quota"
          class="inline-flex h-8 items-center justify-center gap-1.5 rounded-[8px] border border-border bg-surface-2 px-3 text-xs font-medium text-text-main transition-colors hover:bg-surface-3 disabled:opacity-50 cursor-pointer disabled:cursor-not-allowed"
        >
          <span class="material-symbols-outlined text-[16px]">
            {s.compatibleTestAllRunning ? 'progress_activity' : 'science'}
          </span>
          {s.compatibleTestAllRunning
            ? `Testing ${s.compatibleTestSummary.total}/${s.compatibleRows.length}...`
            : 'Test all models'}
        </button>
        <button
          type="button"
          onclick={() => handleRemoveAllCompatibleModels(s)}
          disabled={
            !s.compatibleRows.some((r) => r.source === 'custom' || r.source === 'legacyAlias') ||
            s.isRemovingCompatibleModels ||
            s.compatibleTestAllRunning
          }
          title="Remove all deletes this node's imported models and the aliases pointing at them; models that ship with the build stay"
          class="inline-flex h-8 items-center justify-center gap-1.5 rounded-[8px] border border-border bg-surface-2 px-3 text-xs font-medium text-text-main transition-colors hover:border-red-500/40 hover:bg-red-500/10 hover:text-red-500 disabled:opacity-50 cursor-pointer disabled:cursor-not-allowed"
        >
          <span class="material-symbols-outlined text-[16px]">
            {s.isRemovingCompatibleModels ? 'progress_activity' : 'delete_sweep'}
          </span>
          {s.isRemovingCompatibleModels ? 'Removing...' : 'Remove all models'}
        </button>
        <button
          type="button"
          onclick={() => handleAutoDisableDeadModels(s)}
          disabled={s.compatibleRows.length === 0}
          title="Disable every model whose last probe failed or whose account is in cooldown. They stop appearing in /v1/models and every model picker, and leave the combos they were in."
          class="inline-flex h-8 items-center justify-center gap-1.5 rounded-[8px] border border-amber-500/40 bg-amber-500/10 px-3 text-xs font-medium text-amber-600 transition-colors hover:bg-amber-500/20 disabled:opacity-50 cursor-pointer disabled:cursor-not-allowed dark:text-amber-400"
        >
          <span class="material-symbols-outlined text-[16px]">heart_broken</span>
          Disable dead models
        </button>
      </div>
      <p class="text-xs text-text-muted">
        Test all sends a real completion per model and consumes account quota.
      </p>
      <p class="text-xs text-text-muted">
        Remove all deletes this node's manually added models and the aliases pointing at them;
        synced models stay (disable a row to hide it).
      </p>
      {#if !s.canImportCompatible}
        <p class="text-xs text-text-muted">Add an active connection to sync models.</p>
      {/if}
    </div>
    <!-- Toolbar: search / filter / batch selection over the rows below.
           Same bordered panel as the registered branch, so the two lists
           read as the same control surface rather than two inventions. -->
    <div class="flex flex-col gap-2 rounded-lg border border-border-subtle bg-surface-2/40 p-2.5">
      <ModelSearchBar
        bind:value={s.modelListFilter.query}
        onSearch={(q) => (s.modelListFilter = { ...s.modelListFilter, query: q })}
      />
      <ModelFilterChips
        filter={s.modelListFilter}
        onChange={(f) => (s.modelListFilter = f)}
        availableCaps={s.availableCaps}
      />
      <ModelBatchBar
        selection={s.currentSelection}
        busy={s.compatibleTestAllRunning}
        canDisable
        canDelete={s.selectedRowsHaveCustom}
        onToggleAll={() => handleToolbarToggleAll(s)}
        onTest={() => handleTestSelectedCompatibleModels(s)}
        onDisable={() => handleDisableSelectedModels(s)}
        onEnable={() => handleEnableSelectedModels(s)}
        onDelete={() => handleDeleteSelectedModels(s)}
        onClear={() => handleToolbarClearSelection(s)}
      />
    </div>
    {#if s.filteredRows.length === 0 && s.compatibleRows.length > 0}
      <p class="text-xs text-text-muted">No models match the current search and filters.</p>
    {/if}
    {#if s.compatibleRows.length > 0}
      <div class="flex flex-col gap-3">
        {#each orderedRows as row, rowIndex (row.id)}
          {#if row.disabled && rowIndex === enabledRows.length}
            <h3 class="mt-2 text-sm font-semibold">Disabled models ({disabledRows.length})</h3>
          {/if}
          {const level = $derived(s.resolveThinkingSuffix(row.id))}
          {const fullModelId = $derived(
            `${s.displayAlias()}/${row.id}${level ? `(${level})` : ''}`
          )}
          {const tStatus = $derived(s.compatibleTestResults[row.id])}
          {const tError = $derived(s.compatibleTestErrors[row.id])}
          {const isTestingRow = $derived(s.compatibleTesting[row.id])}
          <div
            class="flex items-start gap-3 p-3 rounded-lg border {tStatus === 'ok'
              ? 'border-green-500/40'
              : tStatus === 'blocked'
                ? 'border-amber-500/40'
                : tStatus === 'error'
                  ? 'border-red-500/40'
                  : 'border-border'} hover:bg-sidebar/50"
          >
            <input
              type="checkbox"
              checked={s.selectedModelIds.has(row.id)}
              onchange={() => toggleModelSelected(s, row.id)}
              class="mt-1.5 size-3.5 shrink-0 accent-brand-500 cursor-pointer"
              aria-label="Select {row.id}"
            />
            <span
              class="material-symbols-outlined text-base text-text-muted mt-0.5"
              style={
                tStatus === 'ok'
                  ? 'color:#22c55e'
                  : tStatus === 'blocked'
                    ? 'color:#f59e0b'
                    : tStatus === 'error'
                      ? 'color:#ef4444'
                      : undefined
              }
            >
              {tStatus === 'ok'
                ? 'check_circle'
                : tStatus === 'blocked'
                  ? 'schedule'
                  : tStatus === 'error'
                    ? 'cancel'
                    : 'smart_toy'}
            </span>
            <div class="flex-1 min-w-0">
              <p class="text-sm font-medium truncate">{row.id}</p>
              <div class="flex items-center gap-1 mt-1 flex-wrap">
                <code
                  class="min-w-0 max-w-full truncate text-xs text-text-muted font-mono bg-sidebar px-1 py-0.5 rounded sm:max-w-[360px] sm:px-1.5"
                  title={fullModelId}
                  aria-label={fullModelId}
                >
                  <span class="hidden sm:inline">{s.displayAlias()}/</span>{row.id}{level
                    ? `(${level})`
                    : ''}
                </code>
                <!-- Capability icons, mirroring the registered grid's row:
                       the same model id can be imported into a compatible
                       node, and a row that shows nothing there reads as a
                       model with no capabilities at all. -->
                {#if row.caps.vision}
                  <div class="relative inline-flex group/tt">
                    <span
                      class="material-symbols-outlined leading-none cursor-help text-text-muted/70"
                      style="font-size: 12px;"
                    >
                      visibility
                    </span>
                    <div
                      class="pointer-events-none absolute bottom-full left-1/2 -translate-x-1/2 mb-1.5 z-50 w-max max-w-56 rounded px-2 py-1 text-[11px] leading-snug bg-gray-900 text-white opacity-0 group-hover/tt:opacity-100 transition-opacity duration-150 whitespace-normal shadow-sm"
                    >
                      Vision — Supports image input
                    </div>
                  </div>
                {/if}
                {#if row.caps.reasoning}
                  <div class="relative inline-flex group/tt">
                    <span
                      class="material-symbols-outlined leading-none cursor-help text-text-muted/70"
                      style="font-size: 12px;"
                    >
                      neurology
                    </span>
                    <div
                      class="pointer-events-none absolute bottom-full left-1/2 -translate-x-1/2 mb-1.5 z-50 w-max max-w-56 rounded px-2 py-1 text-[11px] leading-snug bg-gray-900 text-white opacity-0 group-hover/tt:opacity-100 transition-opacity duration-150 whitespace-normal shadow-sm"
                    >
                      Reasoning — Supports reasoning / thinking
                    </div>
                  </div>
                {/if}
                {#if capsLabel(row.caps)}
                  <span
                    class="inline-flex items-center text-[9px] font-medium px-1 py-px rounded bg-sidebar text-text-muted border border-border"
                    title="Context window · max output tokens"
                  >
                    {capsLabel(row.caps)}
                  </span>
                {/if}
                {#if effortLabel(row.caps)}
                  <span class="text-[9px] text-text-muted/70">{effortLabel(row.caps)}</span>
                {/if}
                {#if row.caps.jailbreak}
                  <div class="relative inline-flex group/tt">
                    <span
                      class="material-symbols-outlined leading-none cursor-help text-red-500/80"
                      style="font-size: 12px;"
                    >
                      local_fire_department
                    </span>
                    <div
                      class="pointer-events-none absolute bottom-full left-1/2 -translate-x-1/2 mb-1.5 z-50 w-max max-w-56 rounded px-2 py-1 text-[11px] leading-snug bg-gray-900 text-white opacity-0 group-hover/tt:opacity-100 transition-opacity duration-150 whitespace-normal shadow-sm"
                    >
                      Jailbreak — Uncensored / unrestricted
                    </div>
                  </div>
                {/if}
                <div class="relative group/btn">
                  <button
                    type="button"
                    onclick={() => copyCompatibleModel(s, row.id)}
                    class="p-0.5 hover:bg-sidebar rounded text-text-muted hover:text-primary cursor-pointer"
                  >
                    <span class="material-symbols-outlined text-sm">
                      {s.copiedModelId === row.id ? 'check' : 'content_copy'}
                    </span>
                  </button>
                  <span
                    class="pointer-events-none absolute top-5 left-1/2 -translate-x-1/2 text-[10px] text-text-muted whitespace-nowrap opacity-0 group-hover/btn:opacity-100 transition-opacity"
                  >
                    {s.copiedModelId === row.id ? 'Copied!' : 'Copy'}
                  </span>
                </div>
                {#if s.providerConnections.length > 0}
                  <div class="relative group/btn">
                    <button
                      type="button"
                      onclick={() => handleTestCompatibleModel(s, row.id)}
                      disabled={isTestingRow}
                      class="p-0.5 hover:bg-sidebar rounded text-text-muted hover:text-primary transition-colors cursor-pointer"
                    >
                      <span
                        class="material-symbols-outlined text-sm"
                        style={isTestingRow ? 'animation: spin 1s linear infinite' : undefined}
                      >
                        {isTestingRow ? 'progress_activity' : 'science'}
                      </span>
                    </button>
                    <span
                      class="pointer-events-none absolute top-5 left-1/2 -translate-x-1/2 text-[10px] text-text-muted whitespace-nowrap opacity-0 group-hover/btn:opacity-100 transition-opacity"
                    >
                      {isTestingRow ? 'Testing...' : 'Test'}
                    </span>
                  </div>
                {/if}
                {#if tStatus && s.compatibleTestLatency[row.id] !== undefined}
                  <span class="text-xs text-text-muted font-mono">
                    {s.compatibleTestLatency[row.id]} ms
                  </span>
                {/if}
                <!-- Enable/disable this one row. A disabled row stops being
                       published by /v1/models and disappears from the pickers,
                       which is the difference between this and Delete: the row
                       stays here, reversible, and the import that wrote it is
                       left alone. -->
                <div class="relative group/btn">
                  <button
                    type="button"
                    onclick={() =>
                      row.disabled ? s.handleEnableModel(row.id) : s.handleDisableModel(row.id)
                    }
                    class="p-0.5 rounded text-text-muted transition-colors hover:text-primary cursor-pointer {row.disabled
                      ? 'text-amber-500'
                      : ''}"
                    title={row.disabled ? 'Enable model' : 'Disable model'}
                    aria-label={row.disabled ? 'Enable model' : 'Disable model'}
                  >
                    {#if row.disabled}
                      <span class="px-1.5 py-0.5 text-xs font-medium">Re-enable</span>
                    {:else}
                      <span class="material-symbols-outlined text-sm">close</span>
                    {/if}
                  </button>
                  <span
                    class="pointer-events-none absolute top-5 left-1/2 -translate-x-1/2 text-[10px] text-text-muted whitespace-nowrap opacity-0 group-hover/btn:opacity-100 transition-opacity"
                  >
                    {row.disabled ? 'Enable model' : 'Disable model'}
                  </span>
                </div>
              </div>
              {#if row.disabled}
                <div
                  class="mt-2 flex items-start gap-1.5 text-xs text-amber-600 dark:text-amber-400 bg-amber-500/10 px-2.5 py-1.5 rounded-md border border-amber-500/20"
                >
                  <span class="material-symbols-outlined text-sm shrink-0 mt-0.5">
                    visibility_off
                  </span>
                  <span class="font-medium leading-relaxed">
                    Disabled — hidden from <code class="font-mono">/v1/models</code> and every model
                    picker. The row stays here so you can enable it again.
                  </span>
                </div>
              {/if}
              {#if tError}
                <div
                  class="mt-2 flex items-start gap-1.5 text-xs text-red-500 bg-red-500/10 px-2.5 py-1.5 rounded-md border border-red-500/20"
                >
                  <span class="material-symbols-outlined text-sm shrink-0 mt-0.5">error</span>
                  <span class="break-words font-medium leading-relaxed">{tError}</span>
                </div>
              {/if}
            </div>
            {#if row.source !== 'synced'}
              <!-- Synced rows have no trash: the X disable
                   already excludes them from /v1/models
                   across resyncs; a delete button duplicated
                   it under a false label. Manual rows keep
                   real removal. -->
              <button
                type="button"
                onclick={() => handleDeleteCompatibleModel(s, row)}
                class="p-1 hover:bg-red-50 rounded text-red-500 cursor-pointer"
                title="Remove model"
              >
                <span class="material-symbols-outlined text-sm">delete</span>
              </button>
            {/if}
          </div>
        {/each}
      </div>
    {/if}
  </div>
</div>
