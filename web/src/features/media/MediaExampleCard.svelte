<script lang="ts">
  import { onMount } from 'svelte'
  import { getStoredAPIKey, type APIKey, type ProviderConnection } from '../../api/client'
  import { emailPrivacy, formatEmailLabel } from '../../shared/lib/privacy'
  import { copyToClipboard } from '../../shared/lib/clipboard'
  import type { ProviderCatalogItem } from '../../shared/lib/providers'
  import type { MediaModelChoice } from './mediaConfig'
  import {
    buildExampleCurl,
    buildExampleRequest,
    defaultExampleResponse,
    exampleEndpoint as endpointFor,
    exampleInputDefault,
    type MediaExampleInputs,
  } from './mediaExample'
  import type { MediaKind } from './mediaTypes'

  interface Props {
    provider: ProviderCatalogItem
    kind: MediaKind
    mediaModels: MediaModelChoice[]
    selectedModelId: string
    selectedModelObj: MediaModelChoice | null
    providerConns: ProviderConnection[]
    apiKeys?: APIKey[]
  }

  let {
    provider,
    kind,
    mediaModels,
    selectedModelId = $bindable(),
    selectedModelObj,
    providerConns,
    apiKeys = [],
  }: Props = $props()

  let selectedVoice = $state('alloy')
  let ttsResponseFormat = $state('json')
  let sttResponseFormat = $state('json')
  let activeApiKey = $state('')
  let selectedConnId = $state('')
  let exampleInput = $state('')
  let exampleQuestion = $state('Does this request require urgent attention?')
  let searchType = $state('web')
  let maxResults = $state(5)
  let country = $state('')
  let language = $state('')
  let fetchFormat = $state('markdown')
  let fetchMaxChars = $state(0)
  let copiedCurl = $state(false)
  let isTestingExample = $state(false)
  let exampleResponse = $state<string | null>(null)
  let exampleLatency = $state<number | null>(null)

  $effect(() => {
    exampleInput = exampleInputDefault(kind)
  })

  $effect(() => {
    if (apiKeys && apiKeys.length > 0) {
      const active = apiKeys.find((k) => k.isActive === 1 && k.key)
      if (active?.key) activeApiKey = active.key
    }
  })

  onMount(() => {
    const stored = getStoredAPIKey()
    if (stored) activeApiKey = stored
  })

  const inputs = $derived<MediaExampleInputs>({
    provider,
    kind,
    mediaModels,
    selectedModelId,
    selectedModelObj,
    activeApiKey,
    exampleInput,
    exampleQuestion,
    selectedVoice,
    ttsResponseFormat,
    sttResponseFormat,
    searchType,
    maxResults,
    country,
    language,
    fetchFormat,
    fetchMaxChars,
  })

  const origin = () =>
    typeof window !== 'undefined' ? window.location.origin : 'http://localhost:20130'
  let exampleEndpoint = $derived(endpointFor(kind, origin()))
  let exampleCurl = $derived(buildExampleCurl(inputs, origin()))
  let defaultResponse = $derived(defaultExampleResponse(kind, selectedModelId))

  function copyCurl() {
    copyToClipboard(exampleCurl)
    copiedCurl = true
    setTimeout(() => {
      copiedCurl = false
    }, 2000)
  }

  async function handleTestExample() {
    isTestingExample = true
    exampleResponse = null
    const start = performance.now()
    try {
      const request = buildExampleRequest(inputs, selectedConnId)
      if (!request) return
      const res = await fetch(request.url, request.init)
      exampleLatency = Math.round(performance.now() - start)
      const cType = res.headers.get('content-type') || ''
      if (cType.includes('application/json')) {
        const json = await res.json()
        exampleResponse = JSON.stringify(json, null, 2)
      } else if (cType.includes('audio/') || cType.includes('octet-stream')) {
        const blob = await res.blob()
        exampleResponse = `// Received audio binary: ${blob.type || 'audio/mp3'} (${blob.size} bytes)`
      } else {
        const txt = await res.text()
        exampleResponse = txt || `Status: ${res.status} ${res.statusText}`
      }
    } catch (err) {
      exampleResponse = `Error: ${err instanceof Error ? err.message : String(err)}`
      exampleLatency = Math.round(performance.now() - start)
    } finally {
      isTestingExample = false
    }
  }
</script>

<div
  class="bg-surface border border-border-subtle rounded-[10px] shadow-[var(--shadow-soft)] p-3.5"
>
  <h2 class="text-lg font-semibold text-text-main mb-3">Example</h2>
  <div class="flex flex-col gap-2.5">
    <!-- Model selector (if media models exist) -->
    {#if mediaModels.length > 0}
      <div class="flex min-w-0 flex-col gap-1.5 sm:flex-row sm:items-center sm:gap-3">
        <span class="w-full text-xs font-medium text-text-muted sm:w-20 sm:shrink-0">Model</span>
        <div class="w-full min-w-0 flex-1">
          <select
            bind:value={selectedModelId}
            class="w-full px-3 py-1.5 text-sm border border-border rounded-lg bg-background focus:outline-none focus:border-primary text-text-main"
          >
            {#each mediaModels as m}
              <option value={m.id}>{m.name || m.id}</option>
            {/each}
          </select>
        </div>
      </div>
    {/if}

    <!-- Endpoint -->
    <div class="flex min-w-0 flex-col gap-1.5 sm:flex-row sm:items-center sm:gap-3">
      <span class="w-full text-xs font-medium text-text-muted sm:w-20 sm:shrink-0">Endpoint</span>
      <div class="w-full min-w-0 flex-1">
        <span
          class="px-3 py-1.5 text-sm font-mono text-text-main bg-sidebar rounded-lg truncate block"
        >
          {exampleEndpoint}
        </span>
      </div>
    </div>

    <!-- API Key -->
    <div class="flex min-w-0 flex-col gap-1.5 sm:flex-row sm:items-center sm:gap-3">
      <span class="w-full text-xs font-medium text-text-muted sm:w-20 sm:shrink-0">API Key</span>
      <div class="w-full min-w-0 flex-1">
        <span
          class="px-3 py-1.5 text-sm font-mono text-text-main bg-sidebar rounded-lg truncate block"
        >
          {#if activeApiKey}
            {activeApiKey.slice(0, 8) +
              '•'.repeat(Math.min(20, Math.max(0, activeApiKey.length - 8)))}
          {:else}
            <span class="text-text-muted italic">No key configured</span>
          {/if}
        </span>
      </div>
    </div>

    <!-- Connection selector -->
    <div class="flex min-w-0 flex-col gap-1.5 sm:flex-row sm:items-center sm:gap-3">
      <span class="w-full text-xs font-medium text-text-muted sm:w-20 sm:shrink-0">Connection</span>
      <div class="w-full min-w-0 flex-1">
        <select
          bind:value={selectedConnId}
          class="w-full px-3 py-1.5 text-sm border border-border rounded-lg bg-background focus:outline-none focus:border-primary text-text-main"
        >
          <option value="">Auto (by priority)</option>
          {#each providerConns as conn}
            <option value={conn.id}>
              {formatEmailLabel(
                conn.displayName || conn.name || conn.email || conn.id.slice(0, 8),
                $emailPrivacy
              )}
            </option>
          {/each}
        </select>
      </div>
    </div>

    <!-- Kind-specific inputs -->
    {#if kind === 'video' || kind === 'image'}
      <div class="flex min-w-0 flex-col gap-1.5 sm:flex-row sm:items-center sm:gap-3">
        <span class="w-full text-xs font-medium text-text-muted sm:w-20 sm:shrink-0">Prompt</span>
        <div class="w-full min-w-0 flex-1 relative">
          <input
            bind:value={exampleInput}
            class="w-full px-3 py-1.5 pr-7 text-sm border border-border rounded-lg bg-background focus:outline-none focus:border-primary text-text-main font-mono"
          />
          {#if exampleInput}
            <button
              type="button"
              onclick={() => (exampleInput = '')}
              class="absolute right-2 top-1/2 -translate-y-1/2 text-text-muted hover:text-primary transition-colors cursor-pointer"
            >
              <span class="material-symbols-outlined text-[14px]">close</span>
            </button>
          {/if}
        </div>
      </div>
    {:else if kind === 'embedding'}
      <div class="flex min-w-0 flex-col gap-1.5 sm:flex-row sm:items-center sm:gap-3">
        <span class="w-full text-xs font-medium text-text-muted sm:w-20 sm:shrink-0">Input</span>
        <div class="w-full min-w-0 flex-1 relative">
          <input
            bind:value={exampleInput}
            class="w-full px-3 py-1.5 pr-7 text-sm border border-border rounded-lg bg-background focus:outline-none focus:border-primary text-text-main font-mono"
          />
          {#if exampleInput}
            <button
              type="button"
              onclick={() => (exampleInput = '')}
              class="absolute right-2 top-1/2 -translate-y-1/2 text-text-muted hover:text-primary transition-colors cursor-pointer"
            >
              <span class="material-symbols-outlined text-[14px]">close</span>
            </button>
          {/if}
        </div>
      </div>
    {:else if kind === 'systemone'}
      <div class="flex min-w-0 flex-col gap-1.5 sm:flex-row sm:items-center sm:gap-3">
        <span class="w-full text-xs font-medium text-text-muted sm:w-20 sm:shrink-0">State</span>
        <div class="w-full min-w-0 flex-1">
          <input
            bind:value={exampleInput}
            placeholder="Situation, support ticket, or text to evaluate"
            class="w-full px-3 py-1.5 text-sm border border-border rounded-lg bg-background focus:outline-none focus:border-primary text-text-main font-mono"
          />
        </div>
      </div>
      <div class="flex min-w-0 flex-col gap-1.5 sm:flex-row sm:items-center sm:gap-3">
        <span class="w-full text-xs font-medium text-text-muted sm:w-20 sm:shrink-0">Question</span>
        <div class="w-full min-w-0 flex-1">
          <input
            bind:value={exampleQuestion}
            placeholder="Enter evaluation question or criteria"
            class="w-full px-3 py-1.5 text-sm border border-border rounded-lg bg-background focus:outline-none focus:border-primary text-text-main font-mono"
          />
        </div>
      </div>
    {:else if kind === 'webSearch'}
      <div class="flex min-w-0 flex-col gap-1.5 sm:flex-row sm:items-center sm:gap-3">
        <span class="w-full text-xs font-medium text-text-muted sm:w-20 sm:shrink-0">Query</span>
        <div class="w-full min-w-0 flex-1 relative">
          <input
            bind:value={exampleInput}
            class="w-full px-3 py-1.5 text-sm border border-border rounded-lg bg-background focus:outline-none focus:border-primary text-text-main font-mono"
          />
        </div>
      </div>
      <div class="flex min-w-0 flex-col gap-1.5 sm:flex-row sm:items-center sm:gap-3">
        <span class="w-full text-xs font-medium text-text-muted sm:w-20 sm:shrink-0">Type</span>
        <div class="w-full min-w-0 flex-1">
          <select
            bind:value={searchType}
            class="w-full px-3 py-1.5 text-sm border border-border rounded-lg bg-background focus:outline-none focus:border-primary text-text-main"
          >
            <option value="web">web</option>
            <option value="news">news</option>
          </select>
        </div>
      </div>
      <div class="flex min-w-0 flex-col gap-1.5 sm:flex-row sm:items-center sm:gap-3">
        <span class="w-full text-xs font-medium text-text-muted sm:w-20 sm:shrink-0">
          Max results
        </span>
        <div class="w-full min-w-0 flex-1">
          <input
            type="number"
            min="1"
            max="100"
            bind:value={maxResults}
            class="w-full px-3 py-1.5 text-sm border border-border rounded-lg bg-background focus:outline-none focus:border-primary text-text-main font-mono"
          />
        </div>
      </div>
      <div class="flex min-w-0 flex-col gap-1.5 sm:flex-row sm:items-center sm:gap-3">
        <span class="w-full text-xs font-medium text-text-muted sm:w-20 sm:shrink-0">Country</span>
        <div class="w-full min-w-0 flex-1">
          <input
            type="text"
            bind:value={country}
            class="w-full px-3 py-1.5 text-sm border border-border rounded-lg bg-background focus:outline-none focus:border-primary text-text-main font-mono"
          />
        </div>
      </div>
      <div class="flex min-w-0 flex-col gap-1.5 sm:flex-row sm:items-center sm:gap-3">
        <span class="w-full text-xs font-medium text-text-muted sm:w-20 sm:shrink-0">Language</span>
        <div class="w-full min-w-0 flex-1">
          <input
            type="text"
            bind:value={language}
            class="w-full px-3 py-1.5 text-sm border border-border rounded-lg bg-background focus:outline-none focus:border-primary text-text-main font-mono"
          />
        </div>
      </div>
    {:else if kind === 'webFetch'}
      <div class="flex min-w-0 flex-col gap-1.5 sm:flex-row sm:items-center sm:gap-3">
        <span class="w-full text-xs font-medium text-text-muted sm:w-20 sm:shrink-0">URL</span>
        <div class="w-full min-w-0 flex-1">
          <input
            bind:value={exampleInput}
            class="w-full px-3 py-1.5 text-sm border border-border rounded-lg bg-background focus:outline-none focus:border-primary text-text-main font-mono"
          />
        </div>
      </div>
      <div class="flex min-w-0 flex-col gap-1.5 sm:flex-row sm:items-center sm:gap-3">
        <span class="w-full text-xs font-medium text-text-muted sm:w-20 sm:shrink-0">Format</span>
        <div class="w-full min-w-0 flex-1">
          <select
            bind:value={fetchFormat}
            class="w-full px-3 py-1.5 text-sm border border-border rounded-lg bg-background focus:outline-none focus:border-primary text-text-main"
          >
            <option value="markdown">markdown</option>
            <option value="text">text</option>
            <option value="html">html</option>
          </select>
        </div>
      </div>
      <div class="flex min-w-0 flex-col gap-1.5 sm:flex-row sm:items-center sm:gap-3">
        <span class="w-full text-xs font-medium text-text-muted sm:w-20 sm:shrink-0">
          Max chars
        </span>
        <div class="w-full min-w-0 flex-1">
          <input
            type="number"
            min="0"
            bind:value={fetchMaxChars}
            class="w-full px-3 py-1.5 text-sm border border-border rounded-lg bg-background focus:outline-none focus:border-primary text-text-main font-mono"
          />
        </div>
      </div>
    {/if}

    <!-- REQUEST Section -->
    <div class="mt-2">
      <div class="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between mb-1.5">
        <span class="text-xs font-semibold text-text-muted uppercase tracking-wider">Request</span>
        <div class="flex w-full flex-col gap-2 sm:w-auto sm:flex-row sm:items-center">
          <button
            type="button"
            onclick={copyCurl}
            class="inline-flex items-center gap-1 text-xs text-text-muted hover:text-primary transition-colors cursor-pointer mr-2"
          >
            <span class="material-symbols-outlined text-[14px]">content_copy</span>
            {copiedCurl ? 'Copied' : 'Copy'}
          </button>
          <button
            type="button"
            onclick={handleTestExample}
            disabled={isTestingExample}
            class="flex w-full sm:w-auto items-center justify-center gap-1.5 px-3 py-1 rounded-lg bg-primary text-white text-xs font-medium hover:bg-primary/90 transition-colors disabled:opacity-50 disabled:cursor-not-allowed cursor-pointer"
          >
            <span class="material-symbols-outlined text-[14px]">play_arrow</span>
            {isTestingExample ? 'Running...' : 'Run'}
          </button>
        </div>
      </div>
      <pre
        class="bg-sidebar rounded-lg px-3 py-2.5 text-xs font-mono text-text-main overflow-x-auto whitespace-pre-wrap break-all"
        >{exampleCurl}</pre>
    </div>

    <!-- RESPONSE Section -->
    <div>
      <div class="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between mb-1.5">
        <span class="text-xs font-semibold text-text-muted uppercase tracking-wider">
          Response {exampleLatency ? `(${exampleLatency}ms)` : ''}
        </span>
      </div>
      <pre
        class="bg-sidebar rounded-lg px-3 py-2.5 text-xs font-mono text-text-main overflow-x-auto whitespace-pre-wrap break-all opacity-70"
        >{exampleResponse || defaultResponse}</pre>
    </div>
  </div>
</div>
