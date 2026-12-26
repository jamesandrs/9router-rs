<script lang="ts">
  import { onMount } from 'svelte'
  import {
    api,
    type APIKey,
    type Combo,
    type EvalRun,
    type EvalSuite,
  } from '../../api/client'
  import Button from '../../shared/ui/Button.svelte'
  import { showConfirmDialog } from '../../shared/lib/alertDialog'
  import { notifications } from '../../shared/lib/notifications'
  import RunResults from './RunResults.svelte'
  import SuiteEditor from './SuiteEditor.svelte'

  /**
   * Evals: golden-set suites graded against the production chat
   * path. A run dispatches every case sequentially through the
   * same routing/guardrails/governance a client request gets,
   * so it spends real usage (attributed to the picked API key
   * when one is chosen) and a failing case never aborts the
   * suite. Builtin suites are read-only; duplicate one to edit.
   */

  let suites = $state<EvalSuite[]>([])
  let recentRuns = $state<EvalRun[]>([])
  let selectedId = $state('')
  let loading = $state(true)
  let error = $state('')
  let editing = $state<EvalSuite | null | undefined>(undefined)
  let shownRun = $state<EvalRun | null>(null)
  let running = $state(false)

  let targetType = $state<'suite-default' | 'model' | 'combo'>('suite-default')
  let targetModel = $state('')
  let targetCombo = $state('')
  let apiKeyId = $state('')
  let combos = $state<Combo[]>([])
  let keys = $state<APIKey[]>([])
  let catalog = $state<string[]>([])

  const selected = $derived(suites.find((s) => s.id === selectedId) ?? null)
  const groups = $derived<{ heading: string; suites: EvalSuite[] }[]>([
    { heading: 'Builtin', suites: suites.filter((s) => s.source !== 'custom') },
    { heading: 'Custom', suites: suites.filter((s) => s.source === 'custom') },
  ])

  async function load(): Promise<void> {
    try {
      const index = await api.getEvals()
      suites = index.suites ?? []
      recentRuns = index.recentRuns ?? []
      if (!suites.some((s) => s.id === selectedId)) {
        selectedId = suites[0]?.id ?? ''
      }
      error = ''
    } catch (e) {
      error = e instanceof Error ? e.message : String(e)
    } finally {
      loading = false
    }
  }

  onMount(() => {
    void load()
    api.getCombos().then(
      (list) => (combos = Array.isArray(list) ? list : []),
      () => (combos = []),
    )
    api.getApiKeys().then(
      (list) => (keys = Array.isArray(list) ? list : []),
      () => (keys = []),
    )
    api.getJailbreakModelCatalog().then(
      (res) => (catalog = Array.isArray(res.models) ? res.models : []),
      () => (catalog = []),
    )
  })

  async function run(): Promise<void> {
    if (!selected || running) return
    const id =
      targetType === 'model'
        ? targetModel.trim()
        : targetType === 'combo'
          ? targetCombo
          : ''
    if (targetType !== 'suite-default' && !id) {
      error = `Pick a ${targetType} target first.`
      return
    }
    running = true
    error = ''
    try {
      shownRun = await api.runEvalSuite({
        suiteId: selected.id,
        target: { type: targetType, ...(id ? { id } : {}) },
        ...(apiKeyId ? { apiKeyId } : {}),
      })
      notifications.success(
        `${shownRun.suiteName}: ${shownRun.passed}/${shownRun.total} passed`,
      )
      await load()
    } catch (e) {
      error = e instanceof Error ? e.message : String(e)
    } finally {
      running = false
    }
  }

  async function remove(suite: EvalSuite): Promise<void> {
    const ok = await showConfirmDialog(
      `Delete custom suite “${suite.name}”? Its past runs stay in recent runs.`,
      { title: 'Delete suite', confirmLabel: 'Delete', destructive: true },
    )
    if (!ok) return
    try {
      await api.deleteEvalSuite(suite.id)
      notifications.success(`Suite “${suite.name}” deleted`)
      if (selectedId === suite.id) selectedId = ''
      await load()
    } catch (e) {
      error = e instanceof Error ? e.message : String(e)
    }
  }

  const inputClass =
    'w-full rounded-lg border border-border bg-surface px-2.5 py-2 text-sm text-text-main outline-none focus:border-brand-500/60'
  const labelClass =
    'font-code text-[10px] uppercase tracking-wider text-text-subtle'
</script>

<div class="space-y-3">
  {#if error}
    <div
      class="rounded-[10px] border border-error/40 bg-error/10 px-3.5 py-3 text-sm text-error"
      role="alert"
    >
      {error}
    </div>
  {/if}

  {#if loading}
    <p class="text-sm text-text-muted">Loading eval suites…</p>
  {:else if editing !== undefined}
    <SuiteEditor
      suite={editing}
      onCancel={() => (editing = undefined)}
      onSaved={async (saved) => {
        editing = undefined
        selectedId = saved.id
        await load()
      }}
    />
  {:else}
    <div class="grid gap-3 lg:grid-cols-[280px_1fr]">
      <div class="space-y-3">
        {#each groups as { heading, suites: group } (heading)}
          <div class="rounded-[10px] border border-border bg-surface p-3.5 shadow-sm">
            <div class="flex items-center justify-between gap-2">
              <h3 class="text-sm font-semibold text-text-main">{heading}</h3>
              {#if heading === 'Custom'}
                <Button variant="secondary" size="sm" onclick={() => (editing = null)}>
                  New suite
                </Button>
              {/if}
            </div>
            {#if group.length === 0}
              <p class="mt-2 text-xs text-text-muted">
                No custom suites yet. Duplicate a builtin or start from scratch.
              </p>
            {:else}
              <ul class="mt-2 space-y-1">
                {#each group as suite (suite.id)}
                  <li>
                    <button
                      type="button"
                      class="w-full rounded-lg px-2.5 py-2 text-left transition hover:bg-surface-2 {suite.id ===
                      selectedId
                        ? 'bg-surface-2'
                        : ''}"
                      onclick={() => (selectedId = suite.id)}
                    >
                      <span class="block text-sm text-text-main">{suite.name}</span>
                      <span class="font-code text-xs text-text-subtle">
                        {suite.caseCount} cases
                      </span>
                    </button>
                  </li>
                {/each}
              </ul>
            {/if}
          </div>
        {/each}

        {#if recentRuns.length > 0}
          <div class="rounded-[10px] border border-border bg-surface p-3.5 shadow-sm">
            <h3 class="text-sm font-semibold text-text-main">Recent runs</h3>
            <ul class="mt-2 space-y-1">
              {#each recentRuns as recent (recent.id)}
                <li>
                  <button
                    type="button"
                    class="w-full rounded-lg px-2.5 py-2 text-left transition hover:bg-surface-2"
                    onclick={() => (shownRun = recent)}
                  >
                    <span class="block text-sm text-text-main">{recent.suiteName}</span>
                    <span
                      class="font-code text-xs {recent.failed === 0
                        ? 'text-success'
                        : 'text-error'}"
                    >
                      {recent.passed}/{recent.total} ({recent.passRate}%)
                    </span>
                    <span class="text-xs text-text-subtle">
                      · {recent.targetLabel} ·
                      {new Date(recent.createdAt).toLocaleString()}
                    </span>
                  </button>
                </li>
              {/each}
            </ul>
          </div>
        {/if}
      </div>

      <div class="space-y-3">
        {#if selected}
          <div class="rounded-[10px] border border-border bg-surface p-3.5 shadow-sm">
            <div class="flex flex-wrap items-start justify-between gap-2">
              <div>
                <h3 class="text-sm font-semibold text-text-main">{selected.name}</h3>
                {#if selected.description}
                  <p class="mt-0.5 text-xs leading-relaxed text-text-muted">
                    {selected.description}
                  </p>
                {/if}
                <p class="mt-1 font-code text-xs text-text-subtle">
                  {selected.source} · {selected.caseCount} cases
                </p>
              </div>
              <div class="flex gap-2">
                {#if selected.source === 'custom'}
                  <Button variant="secondary" size="sm" onclick={() => (editing = selected)}>
                    Edit
                  </Button>
                  <Button variant="ghost" size="sm" onclick={() => remove(selected)}>
                    Delete
                  </Button>
                {:else}
                  <Button variant="secondary" size="sm" onclick={() => (editing = selected)}>
                    Duplicate
                  </Button>
                {/if}
              </div>
            </div>

            <ul class="mt-3 space-y-1.5">
              {#each selected.cases as c (c.id + c.name)}
                <li class="flex flex-wrap items-baseline gap-x-2 text-sm">
                  <span class="text-text-main">{c.name}</span>
                  <span class="font-code text-xs text-text-subtle">
                    {c.expected.strategy}
                    {#if c.model}· {c.model}{/if}
                  </span>
                </li>
              {/each}
            </ul>

            <div class="mt-4 grid gap-2 border-t border-border-subtle pt-3 sm:grid-cols-3">
              <label class="block">
                <span class={labelClass}>Target</span>
                <select class={inputClass} bind:value={targetType}>
                  <option value="suite-default">Suite defaults</option>
                  <option value="model">Model</option>
                  <option value="combo">Combo</option>
                </select>
              </label>
              {#if targetType === 'model'}
                <label class="block">
                  <span class={labelClass}>Model id</span>
                  <input
                    class={inputClass}
                    bind:value={targetModel}
                    list="eval-model-catalog"
                    placeholder="provider/model"
                  />
                  <datalist id="eval-model-catalog">
                    {#each catalog as model (model)}
                      <option value={model}></option>
                    {/each}
                  </datalist>
                </label>
              {:else if targetType === 'combo'}
                <label class="block">
                  <span class={labelClass}>Combo</span>
                  <select class={inputClass} bind:value={targetCombo}>
                    <option value="">Pick a combo…</option>
                    {#each combos as combo (combo.id)}
                      <option value={combo.name}>{combo.name}</option>
                    {/each}
                  </select>
                </label>
              {/if}
              <label class="block">
                <span class={labelClass}>Attribute to API key</span>
                <select class={inputClass} bind:value={apiKeyId}>
                  <option value="">None (global scope)</option>
                  {#each keys as key (key.id)}
                    <option value={key.id}>{key.name || key.id}</option>
                  {/each}
                </select>
              </label>
            </div>
            <div class="mt-3 flex flex-wrap items-center gap-3">
              <Button size="sm" loading={running} disabled={running} onclick={run}>
                {running ? 'Running…' : 'Run suite'}
              </Button>
              <p class="text-xs text-text-muted">
                Cases run sequentially through the production chat path and spend
                real usage{apiKeyId ? ' against the picked key' : ''}.
              </p>
            </div>
          </div>
        {:else}
          <p class="text-sm text-text-muted">No suites available.</p>
        {/if}

        {#if shownRun}
          <RunResults run={shownRun} />
        {/if}
      </div>
    </div>
  {/if}
</div>
