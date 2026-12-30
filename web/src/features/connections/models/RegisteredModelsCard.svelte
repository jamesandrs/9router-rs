<script lang="ts">
  // Registered-provider models card: header actions menu, status/error
  // banners, the shared search/filter/batch toolbar, the model grid, and
  // the latest/suggested/disabled lists. Markup extracted verbatim from
  // ProviderModelsSection.svelte (F15); all state and actions live in
  // models/modelSection.svelte.ts and the action modules beside it.
  import type { Snippet } from 'svelte'
  import Button from '../../../shared/ui/Button.svelte'
  import Menu from '../../../shared/ui/Menu.svelte'
  import MenuItem from '../../../shared/ui/MenuItem.svelte'
  import DeprecatedBadge from '../../../shared/ui/DeprecatedBadge.svelte'
  import ModelSearchBar from '../ModelSearchBar.svelte'
  import ModelFilterChips from '../ModelFilterChips.svelte'
  import ModelBatchBar from '../ModelBatchBar.svelte'
  import { formatThinkingOptionLabel } from '../providerThinking'
  import { getBlockedModelIds } from '../modelCheckAll'
  import type { ProviderModelsState } from './modelSection.svelte'
  import { handleImportLiveCatalogModels } from './compatibleModelActions'
  import { syncMetaLine } from './syncMode'
  import { capsLabel, effortLabel } from './capsLabel'
  import {
    toggleModelSelected,
    handleToolbarToggleAll,
    handleToolbarClearSelection,
    handleTestSelectedModels,
    handleDisableSelectedModels,
    handleEnableSelectedModels,
    handleDeleteSelectedModels,
    handleAutoDisableDeadModels,
    handleCheckAllModels,
    handleCheckLatestModels,
    handleAddLatestModel,
    handleRetryBlockedModels,
    handleSyncModelDeprecations,
    liveOutcomeFor,
    isRowProbeStale,
  } from './modelMaintenanceActions'

  interface Props {
    s: ProviderModelsState
    freePiBanner?: Snippet
    freebuffBanner?: Snippet<[Array<{ id: string; name: string }>]>
  }

  let { s, freePiBanner, freebuffBanner }: Props = $props()
</script>

<div
  class="bg-surface border border-border-subtle rounded-[10px] shadow-[var(--shadow-soft)] p-3.5"
>
  <!-- Header -->
  <div class="mb-3 flex flex-wrap items-center justify-between gap-3">
    <div class="flex items-center gap-3">
      <h2 class="text-lg font-semibold">Available Models</h2>
      {#if s.modelDeprecationCount > 0}
        <span
          class="inline-flex items-center gap-1 rounded-full bg-warning/10 px-2 py-0.5 text-[11px] font-medium text-warning border border-warning/25"
          title="These models were retired by the provider and cannot serve a request"
        >
          <span class="material-symbols-outlined text-[13px] leading-none" aria-hidden="true">
            error
          </span>
          {s.modelDeprecationCount} deprecated
        </span>
      {/if}
      {#if s.providerThinkingLevels}
        <select
          aria-label="Provider thinking mode"
          title="Sets per-provider thinking override (and appends (level) suffix to copied model names when supported)"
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

    <div class="flex flex-wrap items-center gap-2">
      <Button
        variant="primary"
        size="sm"
        icon="add"
        onclick={() => {
          s.editingModel = null
          s.showAddCustomModelModal = true
        }}
      >
        Add Model
      </Button>
      <Menu label="Model actions" triggerIcon="more_vert" hideLabel iconOnly compact>
        {#if
          (s.providerId === 'cline' ||
            s.providerId === 'clinepass' ||
            s.providerId === 'qoder' ||
            s.providerId === 'qoder-cn' ||
            s.providerId === 'qoder-team' ||
            s.providerId === 'commandcode' ||
            s.providerId === 'commandcode-goat' ||
            s.providerId === 'vercel-ai-gateway' ||
            s.providerId === 'chutes' ||
            s.providerId === 'nvidia' ||
            s.providerId === 'ollama' ||
            s.providerId === 'openrouter') &&
          s.providerConnections.some((c) => c.isActive !== 0)
        }
          <MenuItem
            label={
              s.providerId === 'qoder' ||
              s.providerId === 'qoder-cn' ||
              s.providerId === 'qoder-team'
                ? 'Fetch Qoder Models'
                : 'Import from /models'
            }
            icon="download"
            disabled={s.isImportingLiveCatalogModels}
            onSelect={() => handleImportLiveCatalogModels(s)}
          />
        {/if}
        {#if s.visibleModels.length > 0}
          <MenuItem
            label={`Check All Models (${s.visibleModels.length})`}
            icon="troubleshoot"
            disabled={s.isCheckingAll}
            onSelect={() => handleCheckAllModels(s)}
          />
        {/if}
        {#if s.providerConnections.some((c) => c.isActive !== 0)}
          {#if s.canListLiveModels}
            <MenuItem
              label="Check Latest Models"
              icon="cached"
              disabled={s.isCheckingLatest}
              onSelect={() => handleCheckLatestModels(s)}
            />
          {/if}
          {#if s.isBuiltinSync}
            <MenuItem
              label="Sync all latest models"
              icon="sync"
              disabled={s.isSyncingModels}
              onSelect={() => handleSyncModelDeprecations(s, false)}
            />
            <MenuItem
              label="Sync free models only"
              icon="sync"
              disabled={s.isSyncingModels}
              onSelect={() => handleSyncModelDeprecations(s, true)}
            />
          {:else}
            <MenuItem
              label="Sync Models"
              icon="sync"
              disabled={s.isSyncingModels}
              onSelect={() => handleSyncModelDeprecations(s)}
            />
          {/if}
        {/if}
        <div role="separator" class="my-1 border-t border-border-subtle"></div>
        {#if s.visibleModels.length > 0}
          <MenuItem
            label="Disable dead models"
            icon="heart_broken"
            danger
            disabled={s.isCheckingAll}
            onSelect={() => handleAutoDisableDeadModels(s)}
          />
        {/if}
        <MenuItem
          label={s.allDisabled ? 'Enable All' : 'Disable All'}
          icon={s.allDisabled ? 'check' : 'block'}
          danger={!s.allDisabled}
          onSelect={() => s.handleToggleAllModels()}
        />
      </Menu>
    </div>
  </div>

  {#if syncMetaLine(s.providerId, s.syncMeta)}
    <p class="mb-3 text-xs text-text-muted">{syncMetaLine(s.providerId, s.syncMeta)}</p>
  {/if}

  {#if s.isCheckingAll || s.isCheckingLatest || s.isImportingLiveCatalogModels || s.isSyncingModels}
    <p role="status" class="mb-3 text-xs text-text-muted">
      {#if s.isCheckingAll}
        Checking models ({s.checkAllProgress.done}/{s.checkAllProgress.total}).
      {/if}
      {#if s.isCheckingLatest}Checking for new models.{/if}
      {#if s.isImportingLiveCatalogModels}Fetching the model catalog.{/if}
      {#if s.isSyncingModels}
        Syncing models… (bounded, max 60s; last good list kept on failure)
        <button type="button" class="ml-2 underline" onclick={() => s.cancelSyncModels()}>
          Cancel sync
        </button>
      {/if}
    </p>
  {/if}

  {#if s.activeModelTestReply}
    <div
      class="mb-3 flex items-start gap-2.5 rounded-lg border border-emerald-500/30 bg-emerald-500/10 p-3 text-xs text-emerald-600 dark:text-emerald-400"
    >
      <span class="material-symbols-outlined shrink-0 text-base">check_circle</span>
      <span class="min-w-0 flex-1 break-words">{s.activeModelTestReply}</span>
      <button
        type="button"
        aria-label="Dismiss model test reply"
        onclick={() => (s.activeModelTestReply = null)}
      >
        <span class="material-symbols-outlined text-base">close</span>
      </button>
    </div>
  {/if}

  {#if s.activeModelTestError}
    {const isBlockedSeverity = $derived(s.checkAllSummary?.severity === 'blocked')}
    {const blockedCount = $derived(getBlockedModelIds(s.modelTestStatuses).length)}
    <div
      class="mb-3 flex items-start gap-2.5 rounded-lg border {isBlockedSeverity
        ? 'border-amber-500/30 bg-amber-500/10 text-amber-600 dark:text-amber-400'
        : 'border-red-500/30 bg-red-500/10 text-red-600 dark:text-red-400'} p-3 text-xs"
    >
      <span class="material-symbols-outlined shrink-0 text-base">
        {isBlockedSeverity ? 'schedule' : 'error'}
      </span>
      <div
        class="flex-1 font-medium leading-relaxed flex items-center justify-between gap-2 flex-wrap"
      >
        <span>{s.activeModelTestError}</span>
        {#if blockedCount > 0}
          <button
            type="button"
            onclick={() => handleRetryBlockedModels(s)}
            disabled={s.isCheckingAll}
            class="px-2 py-0.5 rounded bg-amber-500/20 hover:bg-amber-500/30 text-amber-700 dark:text-amber-300 font-semibold text-xs cursor-pointer disabled:opacity-50"
          >
            Retry blocked ({blockedCount})
          </button>
        {/if}
      </div>
      <button
        type="button"
        onclick={() => {
          s.activeModelTestError = null
          s.checkAllSummary = null
        }}
        class="hover:opacity-75 cursor-pointer shrink-0"
        title="Dismiss"
      >
        <span class="material-symbols-outlined text-sm">close</span>
      </button>
    </div>
  {/if}
  {@render freePiBanner?.()}
  {@render freebuffBanner?.(s.visibleModels.map((m) => ({ id: m.id, name: m.name ?? m.id })))}
  <!-- Toolbar: search / filter / batch selection over the grid below.
         One bordered panel instead of three loose blocks: the search field,
         the two chip rows and the batch bar are one control surface, and
         separating them made the grid look like it started twice. -->
  <div
    class="mb-3 flex flex-col gap-2 rounded-lg border border-border-subtle bg-surface-2/40 p-2.5"
  >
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
      busy={s.isCheckingAll}
      canDisable
      canDelete={s.selectedRowsHaveCustom}
      onToggleAll={() => handleToolbarToggleAll(s)}
      onTest={() => handleTestSelectedModels(s)}
      onDisable={() => handleDisableSelectedModels(s)}
      onEnable={() => handleEnableSelectedModels(s)}
      onDelete={() => handleDeleteSelectedModels(s)}
      onClear={() => handleToolbarClearSelection(s)}
    />
  </div>
  {#if s.gridModels.length === 0 && s.allAvailableModels.length > 0}
    <p class="mb-3 text-xs text-text-muted">No models match the current search and filters.</p>
  {/if}
  <!-- Models flex-wrap list matching upstream -->
  <div class="flex flex-wrap gap-3">
    {#each s.gridModels as model (model.id)}
      {const level = $derived(s.resolveThinkingSuffix(model.id))}
      {const fullModelId = $derived(`${s.displayAlias()}/${model.id}${level ? `(${level})` : ''}`)}
      {const rowCaps = $derived(s.modelCaps[model.id] ?? model.caps)}
      {const testStatus = $derived(s.modelTestStatuses[model.id])}
      {const isTestingThis = $derived(testStatus === 'testing')}
      {const probeStale = $derived(testStatus === 'ok' && isRowProbeStale(s, model.id))}
      {const liveOutcome = $derived(liveOutcomeFor(s, model.id))}
      {const isSessionActive = $derived(s.checkIsActiveSession(model.id))}
      <div
        class="group min-w-0 w-full max-w-full rounded-lg border px-3 py-2 {probeStale
          ? 'border-amber-500/40'
          : testStatus === 'ok'
            ? 'border-green-500/40'
            : testStatus === 'blocked'
              ? 'border-amber-500/40'
              : testStatus === 'error'
                ? 'border-red-500/40'
                : 'border-border'} hover:bg-sidebar/50 transition-colors sm:w-auto"
      >
        <div class="flex min-w-0 flex-col gap-1.5 sm:flex-row sm:items-center sm:gap-2">
          <div class="flex min-w-0 flex-1 items-start gap-2 sm:items-center">
            <input
              type="checkbox"
              checked={s.selectedModelIds.has(model.id)}
              onchange={() => toggleModelSelected(s, model.id)}
              class="mt-1 sm:mt-0 size-3.5 shrink-0 accent-brand-500 cursor-pointer"
              aria-label="Select {model.id}"
            />
            <span class="material-symbols-outlined shrink-0 text-base text-text-muted">
              smart_toy
            </span>
            <div class="flex min-w-0 flex-1 flex-col gap-1">
              <div class="flex items-center gap-1.5 flex-wrap">
                <code
                  class="min-w-0 max-w-full truncate rounded bg-sidebar px-1 py-0.5 font-mono text-xs text-text-muted sm:max-w-[360px] sm:px-1.5"
                  title={fullModelId}
                  aria-label={fullModelId}
                >
                  <span class="hidden sm:inline">{s.displayAlias()}/</span>{model.id}{level
                    ? `(${level})`
                    : ''}
                </code>
                {#if rowCaps?.free}
                  <span
                    class="inline-flex items-center text-[10px] font-semibold px-1.5 py-0.5 rounded bg-emerald-500/15 text-emerald-600 dark:text-emerald-400 border border-emerald-500/30"
                  >
                    FREE
                  </span>
                {/if}
                {#if isSessionActive}
                  <span
                    class="inline-flex items-center gap-1 text-[10px] font-semibold px-2 py-0.5 rounded-full bg-emerald-500/15 text-emerald-600 dark:text-emerald-400 border border-emerald-500/30"
                  >
                    <span class="w-1.5 h-1.5 rounded-full bg-emerald-500 animate-pulse"></span>
                    Active Session
                  </span>
                {/if}
                <DeprecatedBadge provider={s.providerId} model={model.id} />
                {#if probeStale}
                  <span
                    data-testid="latest-request-failed"
                    class="inline-flex items-center text-[10px] font-semibold px-1.5 py-0.5 rounded bg-amber-500/15 text-amber-600 dark:text-amber-400 border border-amber-500/30"
                    title={`Latest real request failed at ${liveOutcome?.at ?? ''} — the passed probe is stale. Re-test to re-check.`}
                  >
                    Last failed · probe stale
                  </span>
                {/if}
              </div>
              <span class="flex min-w-0 items-center text-[9px] gap-1 pl-1">
                <span class="truncate text-[9px] italic text-text-muted/70">{model.name}</span>
                <span class="inline-flex items-center gap-0.5">
                  {#if rowCaps?.vision}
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
                  {#if rowCaps?.reasoning}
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
                  {#if capsLabel(rowCaps)}
                    <span
                      class="inline-flex items-center text-[9px] font-medium px-1 py-px rounded bg-sidebar text-text-muted border border-border"
                      title="Context window · max output tokens"
                    >
                      {capsLabel(rowCaps)}
                    </span>
                  {/if}
                  {#if effortLabel(rowCaps)}
                    <span class="text-[9px] text-text-muted/70">{effortLabel(rowCaps)}</span>
                  {/if}
                  {#if rowCaps?.jailbreak}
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
                </span>
              </span>
              {#if s.modelTestErrors[model.id]}
                <span
                  class="text-[9px] {testStatus === 'blocked'
                    ? 'text-amber-500 dark:text-amber-400'
                    : 'text-red-500 dark:text-red-400'} font-medium break-words pl-1"
                  title={s.modelTestErrors[model.id]}
                >
                  {s.modelTestErrors[model.id]}
                </span>
              {/if}
            </div>
          </div>
          <div class="flex min-w-0 shrink-0 flex-wrap items-center justify-end gap-1">
            <!-- Test button -->
            <div class="relative shrink-0 group/btn">
              <button
                type="button"
                onclick={() => s.testModel(model.id)}
                disabled={isTestingThis}
                class="rounded p-0.5 text-text-muted transition-opacity hover:bg-sidebar hover:text-primary opacity-100 sm:opacity-0 sm:group-hover:opacity-100 cursor-pointer"
                title={
                  s.modelTestErrors[model.id] || (testStatus === 'ok' ? 'Test Passed' : 'Test')
                }
              >
                {#if isTestingThis}
                  <span class="material-symbols-outlined text-sm animate-spin text-primary">
                    progress_activity
                  </span>
                {:else if testStatus === 'ok'}
                  <span class="material-symbols-outlined text-sm text-green-500">check</span>
                {:else if testStatus === 'blocked'}
                  <span class="material-symbols-outlined text-sm text-amber-500">schedule</span>
                {:else if testStatus === 'error'}
                  <span class="material-symbols-outlined text-sm text-red-500">error</span>
                {:else}
                  <span class="material-symbols-outlined text-sm">science</span>
                {/if}
              </button>
              <span
                class="pointer-events-none absolute mt-1 top-5 left-1/2 -translate-x-1/2 text-[10px] text-text-muted whitespace-nowrap opacity-0 group-hover/btn:opacity-100 transition-opacity z-20 bg-surface-2 px-1 rounded shadow border border-border"
              >
                {#if isTestingThis}
                  Testing...
                {:else if testStatus === 'ok'}
                  Passed
                {:else if testStatus === 'blocked'}
                  {s.modelTestErrors[model.id] || 'Blocked — account in cooldown'}
                {:else if testStatus === 'error'}
                  {s.modelTestErrors[model.id] || 'Failed'}
                {:else}
                  Test
                {/if}
              </span>
            </div>
            <!-- Copy button -->
            <div class="relative shrink-0 group/btn">
              <button
                type="button"
                onclick={() => s.copyModelId(model.id)}
                class="rounded p-0.5 text-text-muted hover:bg-sidebar hover:text-primary cursor-pointer"
              >
                {#if s.copiedModelId === model.id}
                  <span class="material-symbols-outlined text-sm text-green-500">check</span>
                {:else}
                  <span class="material-symbols-outlined text-sm">content_copy</span>
                {/if}
              </button>
              <span
                class="pointer-events-none absolute mt-1 top-5 left-1/2 -translate-x-1/2 text-[10px] text-text-muted whitespace-nowrap opacity-0 group-hover/btn:opacity-100 transition-opacity"
              >
                Copy
              </span>
            </div>

            {#if model.isCustom}
              <button
                type="button"
                onclick={() => {
                  s.editingModel = s.providerCustomModels.find((c) => c.id === model.id) ?? null
                  s.showAddCustomModelModal = !!s.editingModel
                }}
                class="shrink-0 rounded p-0.5 text-text-muted hover:bg-sidebar hover:text-primary cursor-pointer"
                title="Edit model"
              >
                <span class="material-symbols-outlined text-sm">edit</span>
              </button>
            {/if}
            <!-- Capability editor: works on registry models too, which have no
                   custom row. Pinning a field here outranks every detection
                   level, so it is the way to correct a model the tables get
                   wrong without editing the catalog. -->
            <button
              type="button"
              onclick={() => {
                s.capsEditorProvider = s.providerId
                s.capsEditorModel = model.id
                s.showCapsEditor = true
              }}
              class="shrink-0 rounded p-0.5 text-text-muted hover:bg-sidebar hover:text-primary cursor-pointer"
              title="Edit capabilities"
            >
              <span class="material-symbols-outlined text-sm">tune</span>
            </button>
            <!-- Disable button -->
            <button
              type="button"
              onclick={() =>
                model.isCustom ? s.handleDeleteModel(model.id) : s.handleDisableModel(model.id)
              }
              class="rounded p-0.5 text-text-muted opacity-100 transition-opacity hover:bg-red-500/10 hover:text-red-500 sm:opacity-0 sm:group-hover:opacity-100 cursor-pointer"
              title={model.isCustom ? 'Delete this custom model' : 'Disable this model'}
            >
              <span class="material-symbols-outlined text-sm">close</span>
            </button>
            {#if testStatus === 'error'}
              <!-- Unusable model: delete it. Custom models are removed from the
                     store; built-in registry models are static, so those are
                     disabled instead (the closest equivalent). -->
              <button
                type="button"
                onclick={() => s.handleDeleteModel(model.id)}
                class="rounded p-0.5 text-red-500 opacity-100 transition-opacity hover:bg-red-500/10 hover:text-red-600 sm:opacity-0 sm:group-hover:opacity-100 cursor-pointer"
                title={
                  model.isCustom
                    ? 'Delete unusable model'
                    : 'Unusable — disable this registry model'
                }
              >
                <span class="material-symbols-outlined text-sm">delete</span>
              </button>
            {/if}
          </div>
        </div>
      </div>
    {/each}
  </div>

  {#if s.latestModels.length > 0 || s.latestError}
    <div class="w-full mt-2 rounded-lg border border-border bg-surface-2 p-3">
      {#if s.latestModels.length > 0}
        <p class="text-xs text-text-muted mb-2">
          {s.latestModels.length} new model(s) not yet added:
        </p>
        <div class="flex flex-col gap-1.5">
          {#each s.latestModels as m (m.id)}
            <div class="flex items-center gap-2">
              <code
                class="flex-1 min-w-0 break-all sm:truncate text-xs font-mono bg-sidebar px-1.5 py-1 rounded"
              >
                {m.id}
              </code>
              <button
                type="button"
                onclick={() => handleAddLatestModel(s, m.id, m.name)}
                class="shrink-0 inline-flex items-center gap-1 rounded px-2 py-1 text-xs text-primary hover:bg-primary/10 border border-primary/40 cursor-pointer"
              >
                <span class="material-symbols-outlined text-[13px]">add</span>
                Add
              </button>
            </div>
          {/each}
        </div>
      {:else}
        <p class="text-xs text-text-muted">{s.latestError}</p>
      {/if}
    </div>
  {/if}
  <!-- Suggested models from provider API — show only models not yet added -->
  {#if s.suggestedNotAdded.length > 0}
    <div class="w-full mt-2">
      <p class="text-xs text-text-muted mb-2">Suggested free models (≥200k context):</p>
      <div class="flex flex-wrap gap-2">
        {#each s.suggestedNotAdded as m (m.id)}
          <button
            type="button"
            onclick={() => s.submitAddCustomModel(m.id)}
            class="flex items-center gap-1 px-2.5 py-1.5 rounded-lg border border-black/10 dark:border-white/10 text-xs text-text-muted hover:text-primary hover:border-primary/40 hover:bg-primary/5 transition-colors cursor-pointer"
            title={
              m.contextLength
                ? `${m.name || m.id} · ${Math.round(m.contextLength / 1000)}k ctx`
                : m.name || m.id
            }
          >
            <span class="material-symbols-outlined text-[13px]">add</span>
            {m.id.split('/').pop()}
          </button>
        {/each}
      </div>
    </div>
  {/if}

  <!-- Disabled Models pills: live synced models only. Dead
         disabled ids are stripped server-side, never shown. -->
  {#if s.liveDisabledIds.length > 0}
    <div class="w-full mt-3">
      <p class="text-xs text-text-muted mb-2">Disabled models ({s.liveDisabledIds.length}):</p>
      <div class="flex flex-wrap gap-2">
        {#each s.liveDisabledIds as dId}
          <button
            type="button"
            onclick={() => s.handleEnableModel(dId)}
            class="flex items-center gap-1 px-2.5 py-1.5 rounded-lg border border-black/10 dark:border-white/10 text-xs text-text-muted hover:text-primary hover:border-primary/40 hover:bg-primary/5 transition-colors cursor-pointer"
          >
            <span class="material-symbols-outlined text-[13px]">add</span>
            {dId.split('/').pop()}
          </button>
        {/each}
      </div>
    </div>
  {/if}
</div>
