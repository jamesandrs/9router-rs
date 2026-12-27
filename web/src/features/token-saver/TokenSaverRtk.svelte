<script lang="ts">
  import { onMount } from 'svelte'
  import Toggle from '../../shared/ui/Toggle.svelte'
  import { copyToClipboard } from '../../shared/lib/clipboard'
  import { api, type Settings } from '../../api/client'

  interface Props {
    settings?: Settings
    onRefresh?: () => void
  }

  let { settings = {}, onRefresh }: Props = $props()

  // Original RTK (rtk-ai/rtk) is on/off: no intensity
  // levels or modes in the engine. R7 adds the
  // per-filter enable map (default all enabled) and
  // gain-style stats. Command metadata selects a
  // handler family or TOML filter; unknown commands
  // pass through verbatim.
  let rtkEnabled = $state(false)
  let rtkExpanded = $state(false)
  let rtkFiltersList = $state<
    Array<{
      id: string
      label: string
      category: string
      description: string
      priority: number
      enabled: boolean
      kind?: string
      matchCommand?: string
    }>
  >([])
  let rtkFiltersLoading = $state(false)
  let catalogFilter = $state('')
  let catalogKind = $state<'all' | 'toml' | 'handler' | 'custom' | 'disabled'>('all')
  // R8 custom TOML sources + SHA-256 trust status.
  let rtkSources = $state<
    Array<{
      source: 'user' | 'project'
      path?: string | null
      status: string
      hashPrefix?: string | null
      trustedHashPrefix?: string | null
      filterCount: number
      filters: Array<{ id: string; name: string }>
      warnings: Array<{ code: string; filter?: string | null; detail?: string | null }>
    }>
  >([])
  let rtkProjectPath = $state('')
  let rtkTrustBusy = $state('')
  let rtkGain = $state<{
    totalTokensSaved: number
    runs: number
    avgSavingsPct: number
    byFilter: Array<{ filter: string; count: number; tokensSaved: number }>
    discontinuity: string
  } | null>(null)

  let rtkTestCommand = $state('cargo test')
  let rtkTestInput = $state('')
  let rtkTestLoading = $state(false)
  let rtkTestResult = $state<{
    originalTokens: number
    compressedTokens: number
    savedTokens: number
    savedPct: number
    text: string
    detectedCategory: string
    techniquesUsed: string[]
    matchedFilter?: string
    source?: string | null
    passthrough?: string | null
  } | null>(null)

  $effect(() => {
    if (settings && typeof settings.rtkEnabled === 'boolean') {
      rtkEnabled = settings.rtkEnabled
    }
  })

  const visibleFilters = $derived(
    rtkFiltersList.filter((f) => {
      if (catalogKind === 'disabled' && f.enabled) return false
      if (
        (catalogKind === 'toml' || catalogKind === 'handler' || catalogKind === 'custom') &&
        f.kind !== catalogKind
      )
        return false
      const q = catalogFilter.trim().toLowerCase()
      return !q || `${f.id} ${f.category} ${f.description}`.toLowerCase().includes(q)
    })
  )
  const disabledCount = $derived(rtkFiltersList.filter((f) => !f.enabled).length)

  async function handleToggleFilter(id: string, kind: string | undefined, value: boolean) {
    rtkFiltersList = rtkFiltersList.map((f) =>
      f.id === id && f.kind === kind ? { ...f, enabled: value } : f
    )
    // Sparse map: only disabled ids are stored.
    const sparse: Record<string, boolean> = {}
    for (const f of rtkFiltersList) if (!f.enabled) sparse[f.id] = false
    try {
      await api.updateSettings({ rtkFilterEnabled: sparse })
      onRefresh?.()
    } catch (error) {
      console.log('Error updating RTK filter toggle:', error)
    }
  }

  async function reloadRtkFilters() {
    const res = await api.getRTKFilters()
    if (res?.filters) rtkFiltersList = res.filters
    if (res?.sources) rtkSources = res.sources
  }

  async function handleTrustSource(source: 'user' | 'project', action: 'trust' | 'revoke') {
    rtkTrustBusy = source
    try {
      await api.trustRtkSource({ source, action })
      await reloadRtkFilters()
      onRefresh?.()
    } catch (error) {
      console.log('Error updating RTK source trust:', error)
    } finally {
      rtkTrustBusy = ''
    }
  }

  async function handleSaveProjectPath() {
    try {
      await api.updateSettings({ rtkProjectFiltersPath: rtkProjectPath.trim() })
      await reloadRtkFilters()
      onRefresh?.()
    } catch (error) {
      console.log('Error saving RTK project path:', error)
    }
  }

  async function handleToggleRTK(value: boolean) {
    rtkEnabled = value
    try {
      await api.updateSettings({ rtkEnabled: value })
      onRefresh?.()
    } catch (error) {
      console.log('Error updating setting:', error)
    }
  }

  function handleSetRtkPreset(type: 'git' | 'test' | 'docker') {
    if (type === 'git') {
      rtkTestCommand = 'git diff'
      rtkTestInput = `diff --git a/src/lib.rs b/src/lib.rs
index 89abcde..1234567 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -10,6 +10,12 @@
 fn main() {
-    old();
+    new();
 }`
    } else if (type === 'test') {
      rtkTestCommand = 'cargo test'
      rtkTestInput = `running 15 tests
test a ... ok
test b ... ok

test result: ok. 15 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s`
    } else {
      rtkTestCommand = 'docker ps'
      rtkTestInput = `CONTAINER ID   IMAGE          COMMAND                  CREATED         STATUS         PORTS                    NAMES
a1b2c3d4e5f6   postgres:16    "docker-entrypoint.s…"   2 hours ago     Up 2 hours     0.0.0.0:5432->5432/tcp   db-primary
f6e5d4c3b2a1   redis:7-alpine "docker-entrypoint.s…"   2 hours ago     Up 2 hours     0.0.0.0:6379->6379/tcp   cache-redis`
    }
    rtkTestResult = null
  }

  async function handleRunRtkTest() {
    if (!rtkTestInput.trim()) return
    rtkTestLoading = true
    try {
      rtkTestResult = await api.testRtk({
        text: rtkTestInput,
        command: rtkTestCommand.trim(),
      })
    } catch (e: any) {
      console.error('Failed to run RTK test', e)
    } finally {
      rtkTestLoading = false
    }
  }

  onMount(async () => {
    try {
      const data = await api.getSettings()
      if (data) {
        rtkEnabled = data.rtkEnabled === true
        rtkProjectPath = data.rtkProjectFiltersPath ?? ''
      }
    } catch {}

    try {
      rtkFiltersLoading = true
      const res = await api.getRTKFilters()
      if (res && res.filters) rtkFiltersList = res.filters
      if (res?.sources) rtkSources = res.sources
    } catch (e) {
      console.log('Error fetching RTK filters:', e)
    } finally {
      rtkFiltersLoading = false
    }

    try {
      const analytics = await api.getCompressionAnalytics('all')
      if (analytics?.rtkGain) rtkGain = analytics.rtkGain
    } catch {}
  })
</script>

<!-- Compress tool output (RTK) -->
<div class="pt-2 card-title-row pb-2 border-b border-border">
  <div class="flex items-center justify-between gap-3">
    <div class="flex min-w-0 flex-wrap items-center gap-2">
      <p class="font-medium">
        Compress tool output{' '}
        <a
          href="https://github.com/rtk-ai/rtk"
          target="_blank"
          rel="noreferrer"
          class="text-xs font-normal text-primary underline hover:opacity-80"
        >
          (RTK)
        </a>
      </p>
      <span
        class="text-xs px-2 py-0.5 rounded font-medium {rtkEnabled
          ? 'bg-success/15 text-success'
          : 'bg-surface-3 text-text-muted'}"
      >
        {rtkEnabled ? 'Active' : 'Disabled'}
      </span>
    </div>
    <div class="flex shrink-0 items-center gap-2">
      {#if rtkEnabled}
        <button
          type="button"
          onclick={() => (rtkExpanded = !rtkExpanded)}
          class="tap-target p-1.5 -m-1 rounded text-text-muted hover:text-text-main cursor-pointer transition-colors"
          title={rtkExpanded ? 'Hide settings' : 'Configure'}
          aria-label={rtkExpanded ? 'Hide RTK settings' : 'Configure RTK'}
          aria-expanded={rtkExpanded}
        >
          <span
            class="material-symbols-outlined text-base transition-transform {rtkExpanded
              ? 'rotate-180'
              : ''}"
          >
            expand_more
          </span>
        </button>
      {/if}
      <Toggle checked={rtkEnabled} onChange={() => handleToggleRTK(!rtkEnabled)} />
    </div>
  </div>
  <p class="text-sm text-text-muted mt-1">
    Original RTK handlers + {rtkFiltersList.filter((f) => f.kind === 'toml').length || 62} TOML
    filters; command-matched, unknown commands pass through verbatim. On/off only — no intensity
    levels.
  </p>
</div>

{#if rtkEnabled && rtkExpanded}
  <div class="py-3 border-b border-border space-y-3">
    {#if rtkGain}
      <div class="space-y-1.5 rounded-lg bg-surface-2/40 p-3.5 border border-border">
        <p class="text-xs font-semibold text-text-main">RTK gain (all time, bytes/4)</p>
        <p class="text-xs text-text-muted">
          {rtkGain.totalTokensSaved.toLocaleString()} tokens saved over {rtkGain.runs} runs, avg
          {Math.round(rtkGain.avgSavingsPct)}% per run
          {#if settings.rtkStatsMarker}
            · marker v{settings.rtkStatsMarker.version} since
            {new Date(settings.rtkStatsMarker.sinceMs).toLocaleDateString()}
          {/if}
        </p>
        {#if rtkGain.byFilter.length}
          <p class="text-[11px] font-mono text-text-muted">
            Top:
            {rtkGain.byFilter
              .slice(0, 5)
              .map((f) => `${f.filter}:${f.tokensSaved}`)
              .join(' · ')}
          </p>
        {/if}
        <p class="text-[10px] text-text-muted">{rtkGain.discontinuity}</p>
      </div>
    {/if}

    <div class="space-y-2 rounded-lg bg-surface-2/40 p-3.5 border border-border">
      <p class="text-xs font-semibold text-text-main">Custom TOML filters (SHA-256 trust)</p>
      <p class="text-[11px] text-text-muted">
        Project &gt; user &gt; builtin, first match wins. Untrusted or edited files are silently
        skipped until trusted here. User file: <span class="font-mono">rtk/filters.toml</span> in
        the data dir.
      </p>
      {#each rtkSources as src (src.source)}
        <div class="flex items-start gap-2 p-2 rounded border border-border/50 bg-surface-2/30">
          <span
            class="text-[9px] font-mono px-1 py-0.5 rounded bg-primary/10 text-primary shrink-0"
          >
            {src.source}
          </span>
          <div class="min-w-0 flex-1">
            <p class="text-xs font-medium text-text-main">
              {src.status}
              {#if src.hashPrefix}
                <span class="font-mono text-[10px] text-text-muted">sha256:{src.hashPrefix}…</span>
              {/if}
              <span class="text-text-muted font-normal">· {src.filterCount} filters</span>
            </p>
            {#if src.path}
              <p class="text-[10px] font-mono text-text-muted truncate">{src.path}</p>
            {/if}
            {#if src.filters.length}
              <p class="text-[10px] font-mono text-text-muted">
                {src.filters.map((f) => f.id).join(' · ')}
              </p>
            {/if}
            {#each src.warnings as w}
              <p class="text-[10px] text-warning">
                {w.code}{w.filter ? ` (${w.filter})` : ''}{w.detail ? `: ${w.detail}` : ''}
              </p>
            {/each}
          </div>
          {#if src.status === 'untrusted' || src.status === 'changed'}
            <button
              type="button"
              disabled={rtkTrustBusy === src.source}
              onclick={() => handleTrustSource(src.source, 'trust')}
              class="px-2 py-1 rounded text-[11px] bg-primary text-white disabled:opacity-50 cursor-pointer shrink-0"
            >
              {src.status === 'changed' ? 'Re-trust' : 'Trust'}
            </button>
          {:else if src.status === 'trusted'}
            <button
              type="button"
              disabled={rtkTrustBusy === src.source}
              onclick={() => handleTrustSource(src.source, 'revoke')}
              class="px-2 py-1 rounded text-[11px] bg-surface-1 border border-border disabled:opacity-50 cursor-pointer shrink-0"
            >
              Revoke
            </button>
          {/if}
        </div>
      {/each}
      <label class="block">
        <span class="text-[11px] text-text-muted">
          Project filters.toml path (absolute, or relative to data dir; empty = none)
        </span>
        <span class="mt-1 flex gap-2">
          <input
            bind:value={rtkProjectPath}
            placeholder="proj/.rtk/filters.toml"
            class="flex-1 px-3 py-1.5 text-xs font-mono rounded bg-surface-1 border border-border focus:outline-none focus:ring-1 focus:ring-primary text-text-main"
          />
          <button
            type="button"
            onclick={handleSaveProjectPath}
            class="px-3 py-1.5 rounded text-xs bg-surface-1 border border-border hover:bg-surface-2 cursor-pointer"
          >
            Save
          </button>
        </span>
      </label>
    </div>

    <div class="space-y-2 rounded-lg bg-surface-2/40 p-3.5 border border-border">
      <div class="flex items-center justify-between flex-wrap gap-2">
        <p class="text-xs font-semibold text-text-main">
          Catalog ({rtkFiltersList.length} entries{disabledCount
            ? `, ${disabledCount} disabled`
            : ''})
        </p>
        {#if rtkFiltersLoading}
          <span class="text-xs text-text-muted flex items-center gap-1">
            <span class="material-symbols-outlined text-xs animate-spin">refresh</span>
            Loading filters...
          </span>
        {/if}
      </div>
      <div class="flex gap-2">
        <input
          bind:value={catalogFilter}
          placeholder="Filter by name, kind, or description…"
          class="flex-1 px-3 py-1.5 text-xs rounded bg-surface-1 border border-border focus:outline-none focus:ring-1 focus:ring-primary text-text-main"
        />
        <select
          bind:value={catalogKind}
          aria-label="Catalog kind"
          class="px-2 py-1.5 text-xs rounded bg-surface-1 border border-border text-text-main"
        >
          <option value="all">All</option>
          <option value="toml">TOML</option>
          <option value="handler">Handlers</option>
          <option value="custom">Custom</option>
          <option value="disabled">Disabled</option>
        </select>
      </div>
      <div class="grid grid-cols-1 md:grid-cols-2 gap-1.5 max-h-56 overflow-auto">
        {#each visibleFilters as f (f.kind + ':' + f.id)}
          <div class="flex items-start gap-2 p-2 rounded border border-border/50 bg-surface-2/30">
            <span
              class="text-[9px] font-mono px-1 py-0.5 rounded bg-primary/10 text-primary shrink-0"
            >
              {f.kind ?? f.category}
            </span>
            <div class="min-w-0 flex-1">
              <p class="text-xs font-medium text-text-main truncate">{f.label}</p>
              {#if f.description}
                <p class="text-[10px] text-text-muted leading-tight">{f.description}</p>
              {/if}
            </div>
            <Toggle
              size="sm"
              checked={f.enabled}
              label={`Enable ${f.id}`}
              onChange={(value) => handleToggleFilter(f.id, f.kind, value)}
            />
          </div>
        {/each}
      </div>
    </div>

    <div class="space-y-2 rounded-lg bg-surface-2/40 p-3.5 border border-border">
      <div class="flex items-center justify-between flex-wrap gap-2">
        <span
          class="text-xs font-semibold uppercase tracking-wider text-primary flex items-center gap-1.5"
        >
          <span class="material-symbols-outlined text-sm">science</span>
          Live Test Bench
        </span>
        <div class="flex items-center gap-1.5">
          <span class="text-[11px] text-text-muted mr-1">Sample Presets:</span>
          <button
            type="button"
            onclick={() => handleSetRtkPreset('git')}
            class="px-2 py-0.5 rounded text-[11px] bg-surface-1 border border-border hover:bg-surface-2 cursor-pointer"
          >
            git diff
          </button>
          <button
            type="button"
            onclick={() => handleSetRtkPreset('test')}
            class="px-2 py-0.5 rounded text-[11px] bg-surface-1 border border-border hover:bg-surface-2 cursor-pointer"
          >
            cargo test
          </button>
          <button
            type="button"
            onclick={() => handleSetRtkPreset('docker')}
            class="px-2 py-0.5 rounded text-[11px] bg-surface-1 border border-border hover:bg-surface-2 cursor-pointer"
          >
            docker ps
          </button>
        </div>
      </div>

      <label class="block">
        <span class="text-[11px] text-text-muted">
          Command that produced the output (required — no command, no compression)
        </span>
        <input
          bind:value={rtkTestCommand}
          placeholder="e.g. cargo test"
          class="mt-1 w-full px-3 py-1.5 text-xs font-mono rounded bg-surface-1 border border-border focus:outline-none focus:ring-1 focus:ring-primary text-text-main"
        />
      </label>
      <textarea
        bind:value={rtkTestInput}
        rows={4}
        placeholder="Paste sample tool output here..."
        class="w-full px-3 py-2 text-xs font-mono rounded bg-surface-1 border border-border focus:outline-none focus:ring-1 focus:ring-primary text-text-main"
      ></textarea>

      <div class="flex justify-end gap-2">
        {#if rtkTestInput}
          <button
            type="button"
            onclick={() => {
              rtkTestInput = ''
              rtkTestResult = null
            }}
            class="px-3 py-1.5 rounded text-xs text-text-muted hover:text-text-main cursor-pointer"
          >
            Clear
          </button>
        {/if}
        <button
          type="button"
          onclick={handleRunRtkTest}
          disabled={rtkTestLoading || !rtkTestInput.trim()}
          class="px-3.5 py-1.5 rounded-lg text-xs font-medium bg-primary text-white hover:opacity-90 disabled:opacity-50 transition-opacity cursor-pointer flex items-center gap-1.5 shadow-sm"
        >
          {#if rtkTestLoading}
            <span class="material-symbols-outlined text-sm animate-spin">refresh</span>
            Compressing...
          {:else}
            <span class="material-symbols-outlined text-sm">compress</span>
            Compress Output
          {/if}
        </button>
      </div>

      {#if rtkTestResult}
        <div class="mt-3 p-3 rounded-lg bg-surface-1 border border-border space-y-3">
          <div class="flex items-center justify-between flex-wrap gap-2 text-xs">
            <div class="flex items-center gap-2">
              <span class="px-2 py-0.5 rounded bg-primary/20 text-primary font-mono font-medium">
                {rtkTestResult.matchedFilter || rtkTestResult.passthrough || 'passthrough'}
              </span>
              {#if rtkTestResult.source}
                <span
                  class="px-2 py-0.5 rounded bg-black/10 dark:bg-white/10 text-[11px] font-mono text-text-muted"
                >
                  source: {rtkTestResult.source}
                </span>
              {/if}
              {#each rtkTestResult.techniquesUsed as tech}
                <span
                  class="px-2 py-0.5 rounded bg-black/10 dark:bg-white/10 text-[11px] font-mono text-text-muted"
                >
                  {tech}
                </span>
              {/each}
            </div>
            <div class="flex items-center gap-2 font-mono text-xs">
              <span class="text-text-muted">Orig: {rtkTestResult.originalTokens} tok</span>
              <span>→</span>
              <span class="text-success font-medium">
                Comp: {rtkTestResult.compressedTokens} tok
              </span>
              <span class="px-2 py-0.5 rounded bg-success/20 text-success font-bold">
                -{Math.round(rtkTestResult.savedPct)}% saved
              </span>
            </div>
          </div>
          <div class="relative">
            <pre
              class="p-2.5 rounded bg-black/5 dark:bg-white/5 font-mono text-[11px] overflow-auto max-h-48 whitespace-pre-wrap"
              >{rtkTestResult.text}</pre>
            <button
              type="button"
              onclick={() => copyToClipboard(rtkTestResult?.text || '')}
              class="absolute top-2 right-2 px-2 py-1 rounded bg-surface-2 border border-border text-[10px] text-text-muted hover:text-text-main cursor-pointer"
            >
              Copy
            </button>
          </div>
        </div>
      {/if}
    </div>
  </div>
{/if}
