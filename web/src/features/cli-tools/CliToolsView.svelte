<script lang="ts">
  import { onMount } from 'svelte'
  import { Check, Copy, ExternalLink, Key, RefreshCw, Search, Terminal, X } from 'lucide-svelte'
  import { copyToClipboard } from '../../shared/lib/clipboard'
  import { api, type APIKey } from '../../api/client'
  import HermesToolCard from './HermesToolCard.svelte'
  import CliToolConfigForm from './CliToolConfigForm.svelte'
  import { pushEscapeHandler } from '../../shared/ui/escapeStack'
  import {
    ADAPTER_SUPPORTED_TOOLS,
    API_KEY_PLACEHOLDER,
    buildToolsCatalog,
    connectCommandFor,
  } from './toolsCatalog'

  interface Props {
    apiKeys?: APIKey[]
    onRefresh?: () => void
  }

  let { apiKeys = [] }: Props = $props()

  let statuses = $state<
    Record<string, { installed?: boolean; version?: string | null; has9Router?: boolean } | null>
  >({})
  let isLoading = $state(true)
  let searchQuery = $state('')
  let activeCategory = $state<'all' | 'cli' | 'ide' | 'mitm'>('all')
  let copiedSnippetId = $state<string | null>(null)
  // Modal target for the tool-detail dialog. d8aa5ec3 dropped this declaration
  // while leaving ~20 references behind, so the template threw
  // "ReferenceError: selectedTool is not defined" and the view never rendered
  // past the loading state. tsc does not typecheck .svelte files and the svelte
  // compiler does not scope-check templates, so nothing in CI noticed.
  let selectedToolId = $state<string | null>(null)
  // Picked model per tool per slot; the connect command and the manual
  // snippet both read these, so they can never disagree.
  let pickedModels = $state<Record<string, Record<string, string>>>({})
  // Live catalog for the pickers: GET /v1/models (the same listing the
  // clients themselves would discover). Manual entry stays possible.
  let liveModels = $state<string[]>([])

  // Escape closes the tool detail dialog, through the shared stack so a
  // dialog stacked above it is dismissed first.
  $effect(() => {
    if (!selectedTool) return
    return pushEscapeHandler(() => (selectedToolId = null))
  })

  // Claude Code specific settings
  let autoCompactWindow = $state<'default' | '100k' | '150k' | '180k'>('default')
  let enable1mContext = $state(false)
  // SSR fallback uses the Go default port 20128; live origin wins on mount.
  let localOrigin = $state(
    typeof window !== 'undefined' ? window.location.origin : 'http://localhost:20130'
  )
  onMount(() => {
    if (typeof window !== 'undefined') {
      localOrigin = window.location.origin
    }
    loadStatuses()
    loadLiveModels()
  })

  async function loadLiveModels() {
    try {
      const res = await fetch(`${localOrigin}/v1/models`, {
        headers: snippetApiKey && !noApiKey ? { Authorization: `Bearer ${snippetApiKey}` } : {},
      })
      if (!res.ok) return
      const body = await res.json()
      const ids = (body?.data ?? []).map((m: { id?: string }) => m.id).filter(Boolean)
      if (ids.length) liveModels = ids
    } catch {
      // Picker falls back to manual entry; the command still builds.
    }
  }

  let snippetApiKey = $derived(apiKeys[0]?.key || API_KEY_PLACEHOLDER)
  let noApiKey = $derived(!apiKeys[0]?.key)

  async function loadStatuses() {
    isLoading = true
    try {
      statuses = await api.getCliToolsStatuses()
    } finally {
      isLoading = false
    }
  }

  let toolsCatalog = $derived(
    buildToolsCatalog({
      localOrigin,
      snippetApiKey,
      noApiKey,
      autoCompactWindow,
      enable1mContext,
      selectedModels: selectedToolId ? (pickedModels[selectedToolId] ?? {}) : {},
    })
  )
  let selectedTool = $derived(toolsCatalog.find((t) => t.id === selectedToolId) ?? null)
  let filteredTools = $derived(
    toolsCatalog.filter((tool) => {
      const matchCategory = activeCategory === 'all' || tool.category === activeCategory
      const matchSearch =
        !searchQuery.trim() ||
        tool.name.toLowerCase().includes(searchQuery.toLowerCase()) ||
        tool.description.toLowerCase().includes(searchQuery.toLowerCase())
      return matchCategory && matchSearch
    })
  )

  let effectiveApiKey = $derived(apiKeys[0]?.key || '')

  function copyText(text: string, id: string) {
    copyToClipboard(text)
    copiedSnippetId = id
    setTimeout(() => {
      if (copiedSnippetId === id) copiedSnippetId = null
    }, 2000)
  }

  function getToolStatus(toolId: string) {
    const s = statuses[toolId]
    if (!s) {
      return {
        label: 'Guide',
        cls: 'bg-blue-500/10 text-blue-600 dark:text-blue-400 border-blue-500/20',
      }
    }
    if (s.installed) {
      if (s.has9Router) {
        return { label: 'Connected', cls: 'bg-success/10 text-success border-success/20' }
      }
      return { label: 'Not configured', cls: 'bg-warning/10 text-warning border-warning/20' }
    }
    return { label: 'Not installed', cls: 'bg-surface-2 text-text-subtle border-border' }
  }
</script>

<div class="flex flex-col gap-3">
  <!-- PAGE HEADER & FILTERS -->
  <div class="flex flex-col sm:flex-row sm:items-center justify-between gap-3">
    <div class="space-y-1">
      <div class="flex items-center gap-2">
        <div class="p-2 rounded-lg bg-brand-500/10 text-brand-500">
          <Terminal class="w-5 h-5" />
        </div>
        <div>
          <h1
            class="font-headline text-2xl sm:text-3xl font-bold text-text-main tracking-tight flex items-center gap-2"
          >
            CLI & IDE Tools
          </h1>
          <p class="font-body text-xs sm:text-sm text-text-muted">
            Configure Cursor, Claude Code, Cline, and terminal agents to connect to 9router-rs
          </p>
        </div>
      </div>
    </div>

    <button
      type="button"
      onclick={loadStatuses}
      disabled={isLoading}
      class="flex items-center gap-1.5 px-3 py-2 rounded-lg bg-surface-2 hover:bg-surface-3 text-text-main font-semibold text-xs border border-border transition cursor-pointer self-start sm:self-auto"
    >
      <RefreshCw
        class="w-3.5 h-3.5 {isLoading ? 'animate-spin text-brand-500' : 'text-text-muted'}"
      />
      <span>Scan Installed Tools</span>
    </button>
  </div>

  <!-- SEARCH & CATEGORY FILTER TABS -->
  <div class="flex flex-col sm:flex-row items-center justify-between gap-3">
    <!-- Category Tabs -->
    <div
      class="flex items-center gap-1.5 bg-surface-2 p-1 rounded-lg border border-border w-full sm:w-auto"
    >
      <button
        type="button"
        onclick={() => (activeCategory = 'all')}
        class="flex-1 sm:flex-initial px-3 py-1.5 rounded-lg text-xs font-semibold transition cursor-pointer {activeCategory ===
        'all'
          ? 'bg-surface text-brand-500 shadow-sm'
          : 'text-text-muted hover:text-text-main'}"
      >
        All Tools ({toolsCatalog.length})
      </button>
      <button
        type="button"
        onclick={() => (activeCategory = 'cli')}
        class="flex-1 sm:flex-initial px-3 py-1.5 rounded-lg text-xs font-semibold transition cursor-pointer {activeCategory ===
        'cli'
          ? 'bg-surface text-brand-500 shadow-sm'
          : 'text-text-muted hover:text-text-main'}"
      >
        CLI Agents
      </button>
      <button
        type="button"
        onclick={() => (activeCategory = 'ide')}
        class="flex-1 sm:flex-initial px-3 py-1.5 rounded-lg text-xs font-semibold transition cursor-pointer {activeCategory ===
        'ide'
          ? 'bg-surface text-brand-500 shadow-sm'
          : 'text-text-muted hover:text-text-main'}"
      >
        IDE & Editors
      </button>
      <button
        type="button"
        onclick={() => (activeCategory = 'mitm')}
        class="flex-1 sm:flex-initial px-3 py-1.5 rounded-lg text-xs font-semibold transition cursor-pointer {activeCategory ===
        'mitm'
          ? 'bg-surface text-brand-500 shadow-sm'
          : 'text-text-muted hover:text-text-main'}"
      >
        MITM Proxies
      </button>
    </div>

    <!-- Search Input -->
    <div class="relative w-full sm:w-64">
      <Search class="w-4 h-4 text-text-muted absolute left-3 top-1/2 -translate-y-1/2" />
      <input
        type="text"
        bind:value={searchQuery}
        placeholder="Filter tools..."
        class="w-full pl-9 pr-3 py-1.5 rounded-lg bg-surface-2 border border-border text-xs text-text-main focus:outline-none focus:border-brand-500"
      />
    </div>
  </div>

  <!-- TOOLS GRID -->
  <div class="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-3.5">
    {#each filteredTools as tool (tool.id)}
      {const status = $derived(getToolStatus(tool.id))}
      <div
        role="button"
        tabindex="0"
        onclick={() => (selectedToolId = tool.id)}
        onkeydown={(e) => e.key === 'Enter' && (selectedToolId = tool.id)}
        class="group p-3.5 rounded-lg bg-surface border border-border hover:border-brand-500/40 hover:shadow-sm transition cursor-pointer flex flex-col justify-between space-y-3"
      >
        <div class="space-y-2">
          <!-- Top Row: Icon, Name, Status Badge -->
          <div class="flex items-start justify-between gap-2">
            <div class="flex items-center gap-3 min-w-0">
              <div
                class="size-10 rounded-lg flex items-center justify-center shrink-0 overflow-hidden bg-surface-2 border border-border/50 p-1"
              >
                {#if tool.image}
                  <img
                    src={tool.image}
                    alt=""
                    class="size-8 object-contain rounded-lg"
                    onerror={(e) => {
                      const img = e.currentTarget as HTMLElement
                      img.style.display = 'none'
                      const fallback = img.nextElementSibling as HTMLElement
                      if (fallback) fallback.style.display = 'flex'
                    }}
                    loading="lazy"
                    decoding="async"
                  />
                  <div
                    class="size-8 rounded-lg hidden items-center justify-center font-bold text-white text-xs shadow-sm"
                    style="background-color: {tool.color}"
                  >
                    {tool.name.slice(0, 2).toUpperCase()}
                  </div>
                {:else if tool.icon}
                  <span class="material-symbols-outlined text-[24px]" style="color: {tool.color}">
                    {tool.icon}
                  </span>
                {:else}
                  <div
                    class="size-8 rounded-lg flex items-center justify-center font-bold text-white text-xs shadow-sm"
                    style="background-color: {tool.color}"
                  >
                    {tool.name.slice(0, 2).toUpperCase()}
                  </div>
                {/if}
              </div>
              <div>
                <h3
                  class="font-bold text-sm text-text-main group-hover:text-brand-500 transition-colors"
                >
                  {tool.name}
                </h3>
                <span class="text-[10px] font-mono text-text-subtle capitalize">
                  {tool.category} tool
                </span>
              </div>
            </div>

            <span
              class="text-[10px] font-semibold px-2 py-0.5 rounded border shrink-0 {status.cls}"
            >
              {status.label}
            </span>
          </div>

          <p class="text-xs text-text-muted line-clamp-2 leading-relaxed">
            {tool.description}
          </p>
        </div>

        <div class="flex items-center justify-between pt-2 border-t border-border/40 text-xs">
          <button
            type="button"
            onclick={() => (selectedToolId = tool.id)}
            class="inline-flex h-10 sm:h-7 items-center gap-1.5 px-3 rounded-lg border border-brand-500/40 bg-brand-500/10 text-[11px] font-semibold text-brand-600 transition-colors hover:bg-brand-500/20 dark:text-brand-400 cursor-pointer focus:outline-none focus-visible:ring-2 focus-visible:ring-brand-500/50"
          >
            <span>Configure</span>
            <ExternalLink class="w-3 h-3" />
          </button>

          <span class="text-[10px] font-mono text-text-subtle">
            {tool.configType === 'env'
              ? 'Environment'
              : tool.configType === 'mitm'
                ? 'Transparent'
                : 'Settings UI'}
          </span>
          {#if tool.url}
            <a
              href={tool.url}
              target="_blank"
              rel="noreferrer"
              aria-label="{tool.name} repository"
              onclick={(e) => e.stopPropagation()}
              onkeydown={(e) => e.stopPropagation()}
              class="inline-flex items-center gap-1 rounded text-[11px] font-semibold text-brand-500 hover:text-brand-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-brand-500/50"
            >
              GitHub
              <ExternalLink class="w-3 h-3" />
            </a>
          {/if}
        </div>
      </div>
    {/each}
  </div>
</div>

<!-- MODAL: Tool Configuration Detail -->
{#if selectedTool}
  {const status = $derived(getToolStatus(selectedTool.id))}
  <div class="fixed inset-0 z-50 flex items-center justify-center p-4">
    <div
      class="absolute inset-0 bg-black/75"
      role="presentation"
      onclick={() => (selectedToolId = null)}
    ></div>
    <div
      class="relative w-full max-w-xl min-w-0 max-h-[calc(100dvh-2rem)] overflow-y-auto p-3.5 rounded-[10px] bg-surface border border-border shadow-sm space-y-3"
      role="dialog"
      aria-modal="true"
      aria-label="Tool configuration"
    >
      <!-- Modal Header -->
      <div class="flex items-start justify-between gap-2 card-title-row pb-2 border-b border-border">
        <div class="flex items-center gap-3">
          <div
            class="size-12 rounded-lg flex items-center justify-center shrink-0 overflow-hidden bg-surface-2 border border-border/50 p-1.5"
          >
            {#if selectedTool.image}
              <img
                src={selectedTool.image}
                alt=""
                class="size-9 object-contain rounded-lg"
                onerror={(e) => {
                  const img = e.currentTarget as HTMLElement
                  img.style.display = 'none'
                  const fallback = img.nextElementSibling as HTMLElement
                  if (fallback) fallback.style.display = 'flex'
                }}
                loading="lazy"
                decoding="async"
              />
              <div
                class="size-9 rounded-lg hidden items-center justify-center font-bold text-white text-sm shadow-sm"
                style="background-color: {selectedTool.color}"
              >
                {selectedTool.name.slice(0, 2).toUpperCase()}
              </div>
            {:else if selectedTool.icon}
              <span
                class="material-symbols-outlined text-[28px]"
                style="color: {selectedTool.color}"
              >
                {selectedTool.icon}
              </span>
            {:else}
              <div
                class="size-9 rounded-lg flex items-center justify-center font-bold text-white text-sm shadow-sm"
                style="background-color: {selectedTool.color}"
              >
                {selectedTool.name.slice(0, 2).toUpperCase()}
              </div>
            {/if}
          </div>
          <div>
            <h3 class="text-base font-bold text-text-main flex flex-wrap items-center gap-2">
              <span>{selectedTool.name}</span>
              <span class="text-[10px] font-semibold px-2 py-0.5 rounded border {status.cls}">
                {status.label}
              </span>
            </h3>
            <p class="text-xs text-text-muted break-words">{selectedTool.description}</p>
            {#if selectedTool.url}
              <a
                href={selectedTool.url}
                target="_blank"
                rel="noreferrer"
                class="mt-1 inline-flex items-center gap-1 rounded text-xs font-semibold text-brand-500 hover:text-brand-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-brand-500/50"
              >
                {selectedTool.name} repository
                <ExternalLink class="w-3 h-3" />
              </a>
            {/if}
          </div>
        </div>

        <button
          type="button"
          onclick={() => (selectedToolId = null)}
          class="text-text-muted hover:text-text-main cursor-pointer shrink-0"
        >
          <X class="w-4 h-4" />
        </button>
      </div>

      <!-- Connect command: real config writer + per-slot model picker.
           Discovery tools (omp) need no model; the rest get one picker
           per tier/role slot, sourced from live /v1/models. -->
      {#if selectedTool.connectFlag}
        {const command = $derived(
          connectCommandFor(selectedTool, pickedModels[selectedTool.id] ?? {})
        )}
        <div class="space-y-2 rounded-lg border border-border/60 bg-surface-2 p-2.5">
          <div class="flex items-center justify-between gap-2">
            <span class="text-xs font-bold text-text-main">Connect command</span>
            <span class="text-[10px] font-mono text-text-subtle">
              {selectedTool.discovery
                ? 'model discovery: yes (/v1/models)'
                : 'model discovery: no — pick per slot'}
            </span>
          </div>
          {#if selectedTool.modelSlots?.length}
            <div class="grid grid-cols-1 sm:grid-cols-2 gap-2">
              {#each selectedTool.modelSlots as slotDef (slotDef.key)}
                <label class="min-w-0 space-y-1">
                  <span class="text-[11px] font-semibold text-text-muted">{slotDef.label}</span>
                  <input
                    type="text"
                    list="cli-live-models"
                    placeholder={selectedTool.discovery ? 'optional role pin' : 'model id'}
                    value={pickedModels[selectedTool.id]?.[slotDef.key] ?? ''}
                    oninput={(e) => {
                      const value = (e.currentTarget as HTMLInputElement).value
                      pickedModels = {
                        ...pickedModels,
                        [selectedTool.id]: {
                          ...(pickedModels[selectedTool.id] ?? {}),
                          [slotDef.key]: value,
                        },
                      }
                    }}
                    class="w-full min-w-0 px-2 py-1.5 rounded-lg bg-surface border border-border text-xs font-mono text-text-main focus:outline-none focus:border-brand-500"
                  />
                </label>
              {/each}
            </div>
            <datalist id="cli-live-models">
              {#each liveModels as modelId (modelId)}
                <option value={modelId}></option>
              {/each}
            </datalist>
          {/if}
          <div
            class="flex items-center justify-between gap-2 rounded-lg bg-bg border border-border px-2.5 py-2"
          >
            <code class="min-w-0 break-all text-xs font-mono text-text-main select-all">{command}</code>
            <button
              type="button"
              onclick={() => command && copyText(command, 'connect-command')}
              class="p-1 text-text-subtle hover:text-text-main cursor-pointer shrink-0"
              title="Copy connect command"
            >
              {#if copiedSnippetId === 'connect-command'}
                <Check class="w-3.5 h-3.5 text-success" />
              {:else}
                <Copy class="w-3.5 h-3.5" />
              {/if}
            </button>
          </div>
          <p class="text-[11px] text-text-subtle">
            Writes/merges the tool's real config, preserving existing settings. Preview first with
            <code class="font-mono break-all">{command} --dry-run</code>. Manual config below reflects the
            same picks.
          </p>
        </div>
      {/if}

      <!-- Hermes has per-profile settings the generic env snippet cannot express. -->
      {#if selectedTool.id === 'hermes'}
        <HermesToolCard installed={!!statuses.hermes?.installed} {apiKeys} />
      {:else if ADAPTER_SUPPORTED_TOOLS.has(selectedTool.id)}
        <CliToolConfigForm
          toolId={selectedTool.id}
          toolName={selectedTool.name}
          {apiKeys}
          installed={!!statuses[selectedTool.id]?.installed}
          has9Router={!!statuses[selectedTool.id]?.has9Router}
          envVars={selectedTool.envVars}
          instructions={selectedTool.instructions}
          showManualAlongside={!!selectedTool.connectFlag}
          onStatusChange={loadStatuses}
        />
      {:else}
        <!-- Quick Copy Snippet (if env variables available) -->
        {#if selectedTool.envVars}
          <div class="space-y-2">
            <div class="flex items-center justify-between">
              <span class="text-xs font-bold text-text-main">One-Click Environment Setup</span>
              <button
                type="button"
                onclick={() => {
                  const lines = Object.entries(selectedTool?.envVars || {})
                    .map(([k, v]) => `export ${k}="${k.includes('KEY') ? snippetApiKey : v}"`)
                    .join('\n')
                  copyText(lines, 'all-env')
                }}
                class="flex items-center gap-1 text-xs font-semibold text-brand-500 hover:opacity-80 cursor-pointer"
              >
                {#if copiedSnippetId === 'all-env'}
                  <Check class="w-3.5 h-3.5 text-success" />
                  <span>Copied!</span>
                {:else}
                  <Copy class="w-3.5 h-3.5" />
                  <span>Copy Export Commands</span>
                {/if}
              </button>
            </div>

            <div
              class="p-3 rounded-lg bg-bg border border-border font-mono text-xs text-text-main space-y-1.5 select-all"
            >
              {#each Object.entries(selectedTool.envVars) as [key, val]}
                <div class="flex flex-wrap items-center justify-between gap-2">
                  <span class="min-w-0 break-all text-text-muted">
                    export {key}="<span class="text-brand-400">
                      {key.includes('KEY') ? snippetApiKey : val}
                    </span>"
                  </span>
                  <button
                    type="button"
                    onclick={() =>
                      copyText(`export ${key}="${key.includes('KEY') ? snippetApiKey : val}"`, key)
                    }
                    class="p-1 text-text-subtle hover:text-text-main cursor-pointer"
                    title="Copy single variable"
                  >
                    {#if copiedSnippetId === key}
                      <Check class="w-3 h-3 text-success" />
                    {:else}
                      <Copy class="w-3 h-3" />
                    {/if}
                  </button>
                </div>
              {/each}
            </div>
          </div>
        {/if}

        <!-- Step-by-Step Instructions -->
        {#if selectedTool.instructions}
          <div class="space-y-2">
            <span class="text-xs font-bold text-text-main">Setup Instructions</span>
            <div class="space-y-2 text-xs">
              {#each selectedTool.instructions as step, idx}
                <div
                  class="flex items-start gap-2.5 p-2.5 rounded-lg bg-surface-2 border border-border/60"
                >
                  <span
                    class="w-5 h-5 rounded-full bg-brand-500/10 text-brand-500 font-bold flex items-center justify-center text-[10px] shrink-0 mt-0.5"
                  >
                    {idx + 1}
                  </span>
                  <span class="text-text-muted leading-relaxed select-text flex-1 min-w-0 break-words">
                    {step}
                  </span>
                </div>
              {/each}
            </div>
          </div>
        {/if}
      {/if}

      <!-- Footer -->
      <div class="flex flex-wrap items-center justify-between gap-2 pt-3 border-t border-border">
        <div class="flex items-center gap-1.5 text-xs text-text-subtle font-mono">
          <Key class="w-3.5 h-3.5 text-brand-500" />
          <span>
            Active Token: {noApiKey ? 'none created' : `${effectiveApiKey.slice(0, 10)}••••`}
          </span>
        </div>

        <button
          type="button"
          onclick={() => (selectedToolId = null)}
          class="py-2 px-3.5 rounded-lg bg-brand-500 hover:bg-brand-600 text-white font-semibold text-xs transition cursor-pointer"
        >
          Done
        </button>
      </div>
    </div>
  </div>
{/if}
