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
  // levels, modes, categories, or per-filter toggles in
  // the engine. Command metadata selects a handler
  // family or TOML filter; unknown commands pass
  // through verbatim.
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
    passthrough?: string | null
  } | null>(null)

  $effect(() => {
    if (settings && typeof settings.rtkEnabled === 'boolean') {
      rtkEnabled = settings.rtkEnabled
    }
  })

  const visibleFilters = $derived(
    catalogFilter.trim()
      ? rtkFiltersList.filter((f) =>
          `${f.id} ${f.category} ${f.description}`.toLowerCase().includes(catalogFilter.trim().toLowerCase())
        )
      : rtkFiltersList
  )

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
      if (data) rtkEnabled = data.rtkEnabled === true
    } catch {}

    try {
      rtkFiltersLoading = true
      const res = await api.getRTKFilters()
      if (res && res.filters) rtkFiltersList = res.filters
    } catch (e) {
      console.log('Error fetching RTK filters:', e)
    } finally {
      rtkFiltersLoading = false
    }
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
          <span class="text-xs px-2 py-0.5 rounded font-medium {rtkEnabled ? 'bg-success/15 text-success' : 'bg-surface-3 text-text-muted'}">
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
              <span class="material-symbols-outlined text-base transition-transform {rtkExpanded ? 'rotate-180' : ''}">
                expand_more
              </span>
            </button>
          {/if}
          <Toggle
            checked={rtkEnabled}
            onChange={() => handleToggleRTK(!rtkEnabled)}
          />
        </div>
      </div>
      <p class="text-sm text-text-muted mt-1">
        Original RTK handlers + {rtkFiltersList.filter((f) => f.kind === 'toml').length || 62} TOML filters;
        command-matched, unknown commands pass through verbatim. On/off only — no intensity levels.
      </p>
    </div>

    {#if rtkEnabled && rtkExpanded}
      <div class="py-3 border-b border-border space-y-3">
        <div class="space-y-2 rounded-lg bg-surface-2/40 p-3.5 border border-border">
          <div class="flex items-center justify-between flex-wrap gap-2">
            <p class="text-xs font-semibold text-text-main">
              Catalog ({rtkFiltersList.length} entries)
            </p>
            {#if rtkFiltersLoading}
              <span class="text-xs text-text-muted flex items-center gap-1">
                <span class="material-symbols-outlined text-xs animate-spin">refresh</span>
                Loading filters...
              </span>
            {/if}
          </div>
          <input
            bind:value={catalogFilter}
            placeholder="Filter by name, kind, or description…"
            class="w-full px-3 py-1.5 text-xs rounded bg-surface-1 border border-border focus:outline-none focus:ring-1 focus:ring-primary text-text-main"
          />
          <div class="grid grid-cols-1 md:grid-cols-2 gap-1.5 max-h-56 overflow-auto">
            {#each visibleFilters as f (f.kind + ':' + f.id)}
              <div class="flex items-start gap-2 p-2 rounded border border-border/50 bg-surface-2/30">
                <span class="text-[9px] font-mono px-1 py-0.5 rounded bg-primary/10 text-primary shrink-0">
                  {f.kind ?? f.category}
                </span>
                <div class="min-w-0">
                  <p class="text-xs font-medium text-text-main truncate">{f.label}</p>
                  {#if f.description}
                    <p class="text-[10px] text-text-muted leading-tight">{f.description}</p>
                  {/if}
                </div>
              </div>
            {/each}
          </div>
        </div>

        <div class="space-y-2 rounded-lg bg-surface-2/40 p-3.5 border border-border">
          <div class="flex items-center justify-between flex-wrap gap-2">
            <span class="text-xs font-semibold uppercase tracking-wider text-primary flex items-center gap-1.5">
              <span class="material-symbols-outlined text-sm">science</span>
              Live Test Bench
            </span>
            <div class="flex items-center gap-1.5">
              <span class="text-[11px] text-text-muted mr-1">Sample Presets:</span>
              <button type="button" onclick={() => handleSetRtkPreset('git')} class="px-2 py-0.5 rounded text-[11px] bg-surface-1 border border-border hover:bg-surface-2 cursor-pointer">git diff</button>
              <button type="button" onclick={() => handleSetRtkPreset('test')} class="px-2 py-0.5 rounded text-[11px] bg-surface-1 border border-border hover:bg-surface-2 cursor-pointer">cargo test</button>
              <button type="button" onclick={() => handleSetRtkPreset('docker')} class="px-2 py-0.5 rounded text-[11px] bg-surface-1 border border-border hover:bg-surface-2 cursor-pointer">docker ps</button>
            </div>
          </div>

          <label class="block">
            <span class="text-[11px] text-text-muted">Command that produced the output (required — no command, no compression)</span>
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
              <button type="button" onclick={() => { rtkTestInput = ''; rtkTestResult = null; }} class="px-3 py-1.5 rounded text-xs text-text-muted hover:text-text-main cursor-pointer">Clear</button>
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
                  {#each rtkTestResult.techniquesUsed as tech}
                    <span class="px-2 py-0.5 rounded bg-black/10 dark:bg-white/10 text-[11px] font-mono text-text-muted">{tech}</span>
                  {/each}
                </div>
                <div class="flex items-center gap-2 font-mono text-xs">
                  <span class="text-text-muted">Orig: {rtkTestResult.originalTokens} tok</span>
                  <span>→</span>
                  <span class="text-success font-medium">Comp: {rtkTestResult.compressedTokens} tok</span>
                  <span class="px-2 py-0.5 rounded bg-success/20 text-success font-bold">-{Math.round(rtkTestResult.savedPct)}% saved</span>
                </div>
              </div>
              <div class="relative">
                <pre class="p-2.5 rounded bg-black/5 dark:bg-white/5 font-mono text-[11px] overflow-auto max-h-48 whitespace-pre-wrap">{rtkTestResult.text}</pre>
                <button type="button" onclick={() => copyToClipboard(rtkTestResult?.text || '')} class="absolute top-2 right-2 px-2 py-1 rounded bg-surface-2 border border-border text-[10px] text-text-muted hover:text-text-main cursor-pointer">Copy</button>
              </div>
            </div>
          {/if}
        </div>
      </div>
    {/if}
