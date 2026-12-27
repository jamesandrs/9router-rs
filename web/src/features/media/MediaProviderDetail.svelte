<script lang="ts">
  import { showAlertDialog, showConfirmDialog } from '../../shared/lib/alertDialog'
  import { api, type APIKey, type ProviderConnection, type Settings } from '../../api/client'
  import { emailPrivacy, formatEmailLabel } from '../../shared/lib/privacy'
  import { copyToClipboard } from '../../shared/lib/clipboard'
  import {
    getModelKind,
    getModelsByProviderId,
    PROVIDER_ID_TO_ALIAS,
  } from '../../shared/lib/models'
  import {
    parseCustomModelsResponse,
    subscribeCustomModelsChanged,
  } from '../../shared/lib/customModels'
  import type { ProviderCatalogItem } from '../../shared/lib/providers'
  import Badge from '../../shared/ui/Badge.svelte'
  import ProviderArtwork from '../providers/ProviderArtwork.svelte'
  import { pushEscapeHandler } from '../../shared/ui/escapeStack'
  import { type MediaKind, MEDIA_KIND_INFO } from './mediaTypes'
  import NoAuthProxyCard from './NoAuthProxyCard.svelte'
  import MediaExampleCard from './MediaExampleCard.svelte'
  import {
    KIND_LABELS,
    KIND_PATHS,
    effectiveMediaConfig,
    isConnKindActive as connKindActive,
    mediaConfigRows,
    mergeMediaModels,
    resolveQualifiedModel as qualifiedModel,
  } from './mediaConfig'
  import TtsExampleCard from './TtsExampleCard.svelte'
  import SttExampleCard from './SttExampleCard.svelte'

  interface Props {
    provider: ProviderCatalogItem
    kind: MediaKind
    connections?: ProviderConnection[]
    apiKeys?: APIKey[]
    settings?: Settings
    onBack: () => void
    onRefresh: () => void
  }

  let {
    provider,
    kind,
    connections = [],
    apiKeys = [],
    settings = {},
    onBack,
    onRefresh,
  }: Props = $props()

  let kindTitle = $derived(KIND_LABELS[kind] || MEDIA_KIND_INFO[kind]?.title || kind)
  let parentPath = $derived(KIND_PATHS[kind] || `/dashboard/media-providers/${kind}`)

  // Strategy & Round Robin
  let isRoundRobin = $state(false)
  let stickyLimit = $state('1')

  $effect(() => {
    const strategy = settings?.providerStrategies?.[provider.id]
    isRoundRobin = strategy?.fallbackStrategy === 'round-robin'
    stickyLimit = String(strategy?.stickyRoundRobinLimit ?? 1)
  })

  async function toggleRoundRobin() {
    isRoundRobin = !isRoundRobin
    const current = settings?.providerStrategies || {}
    const updated = {
      ...current,
      [provider.id]: {
        ...current[provider.id],
        fallbackStrategy: isRoundRobin ? 'round-robin' : 'priority',
        stickyRoundRobinLimit: Number(stickyLimit) || 1,
      },
    }
    try {
      await api.updateSettings({ providerStrategies: updated })
      onRefresh()
    } catch (e) {
      console.error('Failed to toggle round robin', e)
    }
  }

  async function handleStickyLimitChange() {
    if (!isRoundRobin) return
    const current = settings?.providerStrategies || {}
    const updated = {
      ...current,
      [provider.id]: {
        ...current[provider.id],
        fallbackStrategy: 'round-robin',
        stickyRoundRobinLimit: Number(stickyLimit) || 1,
      },
    }
    try {
      await api.updateSettings({ providerStrategies: updated })
      onRefresh()
    } catch (e) {
      console.error('Failed to update sticky limit', e)
    }
  }

  // Connections state
  let providerConns = $derived(connections.filter((c) => c.provider === provider.id))
  let showAddConnModal = $state(false)
  // Escape on the shared stack, so a dialog opened over this one closes first.
  $effect(() => {
    if (!showAddConnModal) return
    return pushEscapeHandler(() => (showAddConnModal = false))
  })
  let newConnKey = $state('')
  let newConnName = $state('')
  let newConnError = $state('')
  let isSavingConn = $state(false)

  let editingConn = $state<ProviderConnection | null>(null)
  let editConnName = $state('')
  let isEditingActive = $state(true)
  // Non-null while a reorder request is in flight.
  let reorderingConnId = $state<string | null>(null)

  function isConnKindActive(conn: ProviderConnection): boolean {
    return connKindActive(conn, kind)
  }

  async function handleToggleConnActive(conn: ProviderConnection) {
    if (conn.isActive !== 1) {
      // Locked: connection was disabled globally on Providers page
      return
    }
    const currentActive = isConnKindActive(conn)
    const psd = conn.providerSpecificData || {}
    const currentDisabled = Array.isArray(psd.disabledKinds)
      ? [...psd.disabledKinds]
      : [...(conn.disabledKinds || [])]
    const nextDisabled = currentActive
      ? Array.from(new Set([...currentDisabled, kind]))
      : currentDisabled.filter((k) => k !== kind)
    try {
      await api.updateConnection(conn.id, {
        providerSpecificData: {
          ...psd,
          disabledKinds: nextDisabled,
        },
      })
      onRefresh()
    } catch (e) {
      console.error('Failed to toggle connection media active', e)
    }
  }

  async function handleDeleteConn(id: string) {
    if (
      !(await showConfirmDialog('Are you sure you want to delete this connection?', {
        title: 'Delete connection',
        confirmLabel: 'Delete',
        destructive: true,
      }))
    )
      return
    try {
      await api.deleteConnection(id)
      onRefresh()
    } catch (e) {
      console.error('Failed to delete connection', e)
    }
  }

  // Single server-side transactional call instead of two independent PUTs:
  // a partial failure between those two writes left two rows sharing a
  // priority, and a stable sort over tied priorities made every later click a
  // literal no-op. The in-flight flag also stops a second click from firing a
  // swap computed from the same stale list.
  async function handleMovePriority(idx: number, delta: -1 | 1) {
    const conn = providerConns[idx]
    if (!conn || reorderingConnId) return
    const target = providerConns[idx + delta]
    if (!target) return
    reorderingConnId = conn.id
    try {
      await api.reorderConnection(conn.id, delta < 0 ? 'up' : 'down')
      onRefresh()
    } catch (e) {
      await showAlertDialog(`Reorder failed: ${e instanceof Error ? e.message : String(e)}`)
    } finally {
      reorderingConnId = null
    }
  }

  async function handleSaveNewConnection() {
    if (!newConnKey.trim()) {
      newConnError = 'API Key is required.'
      return
    }
    isSavingConn = true
    newConnError = ''
    try {
      await api.createConnection({
        provider: provider.id,
        authType: 'apikey',
        apiKey: newConnKey.trim(),
        name: newConnName.trim() || undefined,
      })
      showAddConnModal = false
      newConnKey = ''
      newConnName = ''
      onRefresh()
    } catch (err) {
      newConnError = err instanceof Error ? err.message : String(err)
    } finally {
      isSavingConn = false
    }
  }

  function handleOpenEditConn(conn: ProviderConnection) {
    editingConn = conn
    editConnName = formatEmailLabel(conn.displayName || conn.name, $emailPrivacy) || ''
    isEditingActive = conn.isActive === 1
  }

  async function handleSaveEditedConn() {
    if (!editingConn) return
    try {
      const payload: { name?: string; isActive?: number } = {
        isActive: isEditingActive ? 1 : 0,
      }
      const trimmed = editConnName.trim()
      const original = (editingConn.displayName || editingConn.name || '').trim()
      const masked = formatEmailLabel(original, $emailPrivacy).trim()
      if (trimmed !== original && trimmed !== masked) {
        payload.name = trimmed || undefined
      }
      await api.updateConnection(editingConn.id, payload)
      editingConn = null
      onRefresh()
    } catch (err) {
      await showAlertDialog(`Save failed: ${err instanceof Error ? err.message : String(err)}`)
    }
  }

  // Models state — upstream parity (ModelsCard kindFilter): builtin filtered by
  // kind + custom models for this provider+kind (providerAlias match, builtin dedupe).
  let customKindModels = $state<Array<{ id: string; name?: string }>>([])
  // Live ElevenLabs account catalog (24h server-side cache) — upstream parity:
  // TtsExampleCard model choices come from the live /models list, not a static one.
  let liveTTSModels = $state<Array<{ id: string; name?: string }>>([])
  let rawModels = $derived(getModelsByProviderId(provider.id))
  let mediaModels = $derived.by(() => {
    const builtin = rawModels.filter((m) => getModelKind(m) === kind)
    const live = kind === 'tts' && provider.id === 'elevenlabs' ? liveTTSModels : []
    return mergeMediaModels(builtin, live, customKindModels)
  })
  let selectedModelId = $state('')
  let selectedModelObj = $derived(mediaModels.find((m) => m.id === selectedModelId) ?? null)

  // Custom media models — upstream SttExampleCard parity: (d.models || [])
  // filtered by kind + providerAlias (alias or id), reload on focus/changed.
  // $effect tracks provider.id/kind so navigation between providers reloads.
  $effect(() => {
    const pid = provider.id
    const k = kind
    const storageAlias = provider.alias || PROVIDER_ID_TO_ALIAS[pid] || pid
    const loadCustom = () => {
      api
        .getCustomModels()
        .then((d) => {
          customKindModels = parseCustomModelsResponse(d).filter(
            (m) =>
              getModelKind(m) === k && (m.providerAlias === storageAlias || m.providerAlias === pid)
          )
        })
        .catch(() => {})
    }
    loadCustom()
    // Live ElevenLabs TTS catalog from the account (24h server-side cache).
    if (k === 'tts' && pid === 'elevenlabs') {
      fetch('/api/media-providers/tts/elevenlabs/models')
        .then(async (r) => {
          if (!r.ok) return
          const d: unknown = await r.json()
          const raw =
            d && typeof d === 'object' && 'models' in d && Array.isArray(d.models) ? d.models : []
          liveTTSModels = raw.flatMap((m: unknown) =>
            m && typeof m === 'object' && 'id' in m && typeof m.id === 'string'
              ? [
                  {
                    id: m.id,
                    name: 'name' in m && typeof m.name === 'string' ? m.name : undefined,
                  },
                ]
              : []
          )
        })
        .catch(() => {})
    } else {
      liveTTSModels = []
    }
    const unsub = subscribeCustomModelsChanged(loadCustom)
    return unsub
  })
  let copiedModelId = $state<string | null>(null)
  let testingModelId = $state<string | null>(null)
  let modelTestResults = $state<
    Record<string, { ok: boolean; error?: string; note?: string; latency?: number }>
  >({})

  $effect(() => {
    if (mediaModels.length > 0 && !selectedModelId) {
      selectedModelId = mediaModels[0].id
    }
  })

  function resolveQualifiedModel(rawModelId: string): string {
    return qualifiedModel(provider, rawModelId)
  }

  function handleCopyModel(id: string) {
    const full = resolveQualifiedModel(id)
    copyToClipboard(full)
    copiedModelId = id
    setTimeout(() => {
      copiedModelId = null
    }, 2000)
  }

  async function handleTestModel(modelId: string) {
    const full = resolveQualifiedModel(modelId)
    testingModelId = modelId
    const start = performance.now()
    try {
      // The kind picks the endpoint the probe travels on, exactly like the Run
      // button below it — probing a System One model through chat completions
      // is what made this button fail while the button beside it worked.
      const res = await api.testModel(full, kind)
      modelTestResults[modelId] = {
        ok: res.ok,
        error: res.error,
        note: res.note,
        latency: res.latencyMs ?? Math.round(performance.now() - start),
      }
    } catch (err) {
      modelTestResults[modelId] = {
        ok: false,
        error: err instanceof Error ? err.message : 'Error',
        latency: Math.round(performance.now() - start),
      }
    } finally {
      testingModelId = null
    }
  }

  let configRows = $derived(mediaConfigRows(effectiveMediaConfig(provider, kind, mediaModels)))
</script>

<div class="flex flex-col gap-3 animate-fade-in max-w-7xl mx-auto">
  <!-- 1. Header (Back button, Provider Avatar, Name, Get Key, Service Badges) -->
  <div>
    <a
      class="inline-flex items-center gap-1 text-sm text-text-muted hover:text-primary transition-colors mb-3 cursor-pointer"
      href={parentPath}
      onclick={(e) => {
        e.preventDefault()
        onBack()
      }}
    >
      <span class="material-symbols-outlined text-lg">arrow_back</span>
      {kindTitle}
    </a>
    <div class="flex flex-col gap-3 sm:flex-row sm:items-center sm:gap-3">
      <div
        class="size-12 rounded-lg flex items-center justify-center shrink-0 border border-border/40 overflow-hidden"
        style="background-color: {provider.color ? provider.color + '15' : '#88888815'}"
      >
        <ProviderArtwork
          id={provider.id}
          alt={provider.name}
          class="object-contain size-8 rounded text-sm leading-none font-semibold"
        />
      </div>
      <div class="min-w-0 flex-1">
        <div class="flex items-center gap-3">
          <h1 class="text-2xl sm:text-3xl font-semibold tracking-tight text-text-main">
            {provider.name}
          </h1>
          {#if provider.notice?.apiKeyUrl || provider.website}
            <a
              href={provider.notice?.apiKeyUrl || provider.website}
              target="_blank"
              rel="noopener noreferrer"
              class="text-xs text-primary hover:underline inline-flex items-center gap-1"
            >
              <span class="material-symbols-outlined text-sm">open_in_new</span>
              Get API Key
            </a>
          {/if}
          <!-- Media tabs never mount the Providers view, so without a toggle
               here the masking applied elsewhere is unreachable from the
               seven tabs that mount this component. -->
          <button
            type="button"
            onclick={() => emailPrivacy.toggle()}
            aria-pressed={$emailPrivacy}
            class="ml-auto flex h-8 shrink-0 items-center gap-1 rounded-lg border px-2 text-xs transition-colors cursor-pointer {$emailPrivacy
              ? 'border-brand-500/40 bg-brand-500/10 text-brand-500 font-medium'
              : 'border-border-subtle bg-surface text-text-muted hover:text-text-main hover:bg-surface-2'}"
            title={$emailPrivacy ? 'Show full email' : 'Mask / hide email'}
          >
            <span class="material-symbols-outlined text-[16px]">
              {$emailPrivacy ? 'visibility_off' : 'visibility'}
            </span>
            <span class="hidden sm:inline">{$emailPrivacy ? 'Email Masked' : 'Mask Email'}</span>
          </button>
        </div>
        <div class="flex items-center gap-1.5 mt-1 flex-wrap">
          {#each provider.serviceKinds || [] as sk}
            <Badge tone={sk.toLowerCase() === kind.toLowerCase() ? 'primary' : 'default'} size="sm">
              {sk.toUpperCase()}
            </Badge>
          {/each}
        </div>
      </div>
    </div>
  </div>

  <!-- 2. Notice Banner (Free tier / sign up) -->
  {#if provider.notice?.text}
    <div
      class="flex flex-col gap-2 rounded-lg border border-blue-500/30 bg-blue-500/10 px-3 py-2 sm:flex-row sm:items-center"
    >
      <span class="material-symbols-outlined text-[16px] text-blue-500 shrink-0">info</span>
      <p class="min-w-0 flex-1 text-xs leading-relaxed text-blue-600 dark:text-blue-400">
        {provider.notice.text}
      </p>
      {#if provider.notice.apiKeyUrl}
        <a
          href={provider.notice.apiKeyUrl}
          target="_blank"
          rel="noopener noreferrer"
          class="inline-flex justify-center rounded bg-blue-500 px-2 py-1 text-xs font-medium text-white transition-colors hover:bg-blue-600 sm:py-0.5"
        >
          Get API Key →
        </a>
      {/if}
    </div>
  {/if}

  <!-- 3. Connections Card / NoAuthProxyCard -->
  {#if provider.noAuth}
    <NoAuthProxyCard providerId={provider.id} />
  {:else}
    <div
      class="bg-surface border border-border-subtle rounded-[10px] shadow-[var(--shadow-soft)] p-3.5"
    >
      <div class="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between mb-3">
        <h2 class="text-lg font-semibold text-text-main">Connections</h2>
        <div class="flex flex-wrap items-center gap-2">
          <span class="text-xs text-text-muted font-medium">Round Robin</span>
          <div class="flex items-center gap-3">
            <button
              type="button"
              role="switch"
              aria-label="Round Robin"
              aria-checked={isRoundRobin}
              onclick={toggleRoundRobin}
              class="relative inline-flex shrink-0 cursor-pointer rounded-full transition-colors duration-150 ease-in-out focus:outline-none focus:ring-2 focus:ring-brand-500/30 {isRoundRobin
                ? 'bg-brand-500'
                : 'bg-surface-3'} w-11 h-6"
            >
              <span
                class="pointer-events-none inline-block rounded-full bg-white shadow-sm transform transition duration-150 ease-in-out {isRoundRobin
                  ? 'translate-x-5'
                  : 'translate-x-0.5'} size-5 mt-0.5"
              ></span>
            </button>
          </div>
          {#if isRoundRobin}
            <div class="flex flex-wrap items-center gap-1.5 ml-2">
              <span class="text-xs text-text-muted">Sticky:</span>
              <input
                type="number"
                min="1"
                bind:value={stickyLimit}
                onchange={handleStickyLimitChange}
                class="w-16 px-2 py-1 text-xs border border-border rounded-md bg-background text-text-main focus:outline-none focus:border-brand-500"
              />
            </div>
          {/if}
        </div>
      </div>

      {#if providerConns.length === 0}
        <div
          class="flex flex-col items-center justify-center py-3 border border-dashed border-border rounded-lg text-text-muted text-xs gap-2"
        >
          <span>No connections yet for {provider.name}.</span>
          <button
            type="button"
            onclick={() => (showAddConnModal = true)}
            class="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg bg-primary text-white font-medium hover:bg-primary/90 transition-colors cursor-pointer"
          >
            <span class="material-symbols-outlined text-sm">add</span>
            Add Connection
          </button>
        </div>
      {:else}
        <div class="flex flex-col gap-2">
          {#each providerConns as conn, idx (conn.id)}
            {const isLocked = $derived(conn.isActive !== 1)}
            {const isKindActive = $derived(isConnKindActive(conn))}
            <div
              class="flex flex-col gap-2 p-3 rounded-lg border border-border bg-sidebar/50 sm:flex-row sm:items-center sm:justify-between"
            >
              <div class="flex items-center gap-2 min-w-0">
                <div class="flex flex-col items-center gap-0.5 shrink-0">
                  <button
                    type="button"
                    disabled={idx === 0 || !!reorderingConnId}
                    onclick={() => handleMovePriority(idx, -1)}
                    class="p-1 text-text-muted hover:text-text-main disabled:opacity-30 disabled:cursor-not-allowed cursor-pointer"
                    title="Move Up"
                  >
                    <span class="material-symbols-outlined text-sm">keyboard_arrow_up</span>
                  </button>
                  <button
                    type="button"
                    disabled={idx === providerConns.length - 1 || !!reorderingConnId}
                    onclick={() => handleMovePriority(idx, 1)}
                    class="p-1 text-text-muted hover:text-text-main disabled:opacity-30 disabled:cursor-not-allowed cursor-pointer"
                    title="Move Down"
                  >
                    <span class="material-symbols-outlined text-sm">keyboard_arrow_down</span>
                  </button>
                </div>
                <span class="material-symbols-outlined text-base text-text-muted shrink-0">
                  key
                </span>
                <span class="text-sm font-medium text-text-main truncate">
                  {formatEmailLabel(
                    conn.displayName || conn.name || conn.email || conn.id,
                    $emailPrivacy
                  )}
                </span>
                <button
                  type="button"
                  disabled={isLocked}
                  onclick={() => handleToggleConnActive(conn)}
                  title={
                    isLocked
                      ? 'Disabled for all services on the Providers page'
                      : isKindActive
                        ? `Disable for ${kindTitle}`
                        : `Enable for ${kindTitle}`
                  }
                  class="px-2 py-0.5 rounded text-[11px] font-semibold cursor-pointer transition-colors disabled:opacity-50 disabled:cursor-not-allowed {isLocked
                    ? 'bg-surface-2 text-text-muted border border-border'
                    : isKindActive
                      ? 'bg-emerald-500/10 text-emerald-600 dark:text-emerald-400 border border-emerald-500/20'
                      : 'bg-surface-2 text-text-muted border border-border'}"
                >
                  {isLocked ? 'locked' : isKindActive ? 'active' : 'disabled'}
                </button>
                <span class="text-xs text-text-muted font-mono">#{idx + 1}</span>
              </div>
              <div class="flex items-center gap-1.5 shrink-0">
                <button
                  type="button"
                  onclick={() => handleOpenEditConn(conn)}
                  class="inline-flex items-center gap-1 px-2.5 py-1 text-xs rounded-lg border border-border hover:bg-surface-2 text-text-main transition-colors cursor-pointer"
                >
                  <span class="material-symbols-outlined text-sm">edit</span>
                  Edit
                </button>
                <button
                  type="button"
                  onclick={() => handleDeleteConn(conn.id)}
                  class="inline-flex items-center gap-1 px-2.5 py-1 text-xs rounded-lg border border-red-500/20 text-red-500 hover:bg-red-500/10 transition-colors cursor-pointer"
                >
                  <span class="material-symbols-outlined text-sm">delete</span>
                  Delete
                </button>
              </div>
            </div>
          {/each}
          <div class="pt-2">
            <button
              type="button"
              onclick={() => (showAddConnModal = true)}
              class="inline-flex items-center gap-1 px-3 py-1.5 text-xs font-semibold rounded-lg bg-primary text-white hover:bg-primary/90 transition-colors cursor-pointer"
            >
              <span class="material-symbols-outlined text-sm">add</span>
              Add
            </button>
          </div>
        </div>
      {/if}
    </div>
  {/if}

  <!-- 4. Models Card (for kinds that have models) -->
  {#if kind !== 'tts' && kind !== 'webSearch' && kind !== 'webFetch'}
    <div
      class="bg-surface border border-border-subtle rounded-[10px] shadow-[var(--shadow-soft)] p-3.5"
    >
      <div class="flex items-center justify-between mb-3">
        <h2 class="text-lg font-semibold text-text-main">Models — {kind.toUpperCase()}</h2>
      </div>
      {#if mediaModels.length === 0}
        <p class="text-xs text-text-muted italic">No models registered for this kind.</p>
      {:else}
        <div class="flex flex-wrap gap-3">
          {#each mediaModels as m (m.id)}
            {const verdict = $derived(modelTestResults[m.id])}
            <div
              class="group px-3 py-2 rounded-lg border flex items-center gap-2 hover:bg-sidebar/50
                {verdict?.ok
                ? 'border-green-500/40'
                : verdict
                  ? 'border-red-500/40'
                  : 'border-border'}"
            >
              <span
                class="material-symbols-outlined text-base text-text-muted"
                style="color: {verdict?.ok ? '#22c55e' : verdict ? '#ef4444' : 'inherit'}"
              >
                {verdict?.ok ? 'check_circle' : verdict ? 'cancel' : 'smart_toy'}
              </span>
              <div class="flex flex-col gap-1 min-w-0">
                <code class="text-xs text-text-muted font-mono bg-sidebar px-1.5 py-0.5 rounded">
                  {m.id}
                </code>
                <span class="text-[9px] text-text-muted/70 italic pl-1">{m.name || m.id}</span>
                {#if verdict}
                  <span
                    class="text-[9px] pl-1 max-w-[220px] truncate {verdict.ok
                      ? 'text-green-600 dark:text-green-400'
                      : 'text-red-500'}"
                    title={verdict.error || verdict.note || ''}
                  >
                    {verdict.ok
                      ? `${verdict.latency ?? 0} ms${verdict.note ? ` · ${verdict.note}` : ''}`
                      : verdict.error || 'Test failed'}
                  </span>
                {/if}
              </div>
              <div class="flex items-center gap-1 ml-2">
                <button
                  type="button"
                  onclick={() => handleTestModel(m.id)}
                  disabled={testingModelId === m.id}
                  class="p-1 hover:bg-surface-2 rounded text-text-muted hover:text-primary transition-colors cursor-pointer disabled:cursor-not-allowed"
                  title={
                    verdict?.error ||
                    (verdict?.ok ? `Test passed in ${verdict.latency ?? 0} ms` : 'Test Model')
                  }
                >
                  <span
                    class="material-symbols-outlined text-sm {testingModelId === m.id
                      ? 'animate-spin'
                      : ''}"
                  >
                    science
                  </span>
                </button>
                <button
                  type="button"
                  onclick={() => handleCopyModel(m.id)}
                  class="p-1 hover:bg-surface-2 rounded text-text-muted hover:text-primary transition-colors cursor-pointer"
                  title="Copy Model ID"
                >
                  <span class="material-symbols-outlined text-sm">
                    {copiedModelId === m.id ? 'check' : 'content_copy'}
                  </span>
                </button>
              </div>
            </div>
          {/each}
        </div>
      {/if}
    </div>
  {/if}

  <!-- 5. Config Card -->
  {#if configRows.length > 0 || provider.notice?.text}
    <div
      class="bg-surface border border-border-subtle rounded-[10px] shadow-[var(--shadow-soft)] p-3.5"
    >
      <div class="flex items-center justify-between mb-3">
        <h2 class="text-lg font-semibold text-text-main">{kindTitle} Config</h2>
        {#if provider.notice?.apiKeyUrl || provider.website}
          <a
            href={provider.notice?.apiKeyUrl || provider.website}
            target="_blank"
            rel="noopener noreferrer"
            class="text-xs text-primary hover:underline inline-flex items-center gap-1"
          >
            <span class="material-symbols-outlined text-sm">open_in_new</span>
            Get API Key
          </a>
        {/if}
      </div>
      <div class="grid grid-cols-1 sm:grid-cols-2 gap-x-3 gap-y-2">
        {#each configRows as r (r.key)}
          <div class="flex items-center gap-3 min-w-0">
            <span class="text-xs text-text-muted w-28 shrink-0">{r.label}</span>
            {#if r.isLink}
              <a
                href={r.raw}
                target="_blank"
                rel="noopener noreferrer"
                class="text-sm text-primary hover:underline truncate {r.mono ? 'font-mono' : ''}"
              >
                {r.value}
              </a>
            {:else}
              <span class="text-sm text-text-main truncate {r.mono ? 'font-mono' : ''}">
                {r.value}
              </span>
            {/if}
          </div>
        {/each}
        {#if provider.notice?.text}
          <div class="flex items-start gap-3 min-w-0 sm:col-span-2">
            <span class="text-xs text-text-muted w-28 shrink-0 mt-0.5">Notice</span>
            <span class="text-sm text-text-main leading-relaxed">{provider.notice.text}</span>
          </div>
        {/if}
      </div>
    </div>
  {/if}

  <!-- 6. Example Playground Card -->
  {#if kind === 'tts'}
    <TtsExampleCard providerId={provider.id} {apiKeys} {connections} />
  {:else if kind === 'stt'}
    <SttExampleCard providerId={provider.id} {apiKeys} {connections} />
  {:else}
    <MediaExampleCard
      {provider}
      {kind}
      {mediaModels}
      bind:selectedModelId
      {selectedModelObj}
      {providerConns}
      {apiKeys}
    />
  {/if}
</div>

<!-- Modal: Add Connection -->
{#if showAddConnModal}
  <div class="fixed inset-0 z-50 flex items-center justify-center p-4">
    <div
      class="absolute inset-0 bg-black/50-[2px] transition-opacity"
      onclick={() => (showAddConnModal = false)}
      role="presentation"
    ></div>
    <div
      class="relative w-full max-w-md bg-surface border border-border-subtle rounded-[10px] shadow-[var(--shadow-soft)] p-3.5 z-10 flex flex-col gap-3"
    >
      <div class="flex items-center justify-between">
        <h3 class="text-base font-semibold text-text-main">Add {provider.name} Connection</h3>
        <button
          type="button"
          onclick={() => (showAddConnModal = false)}
          class="p-1 rounded text-text-muted hover:text-text-main cursor-pointer"
        >
          <span class="material-symbols-outlined text-lg">close</span>
        </button>
      </div>
      {#if newConnError}
        <div class="p-2.5 rounded-lg bg-red-500/10 border border-red-500/30 text-red-500 text-xs">
          {newConnError}
        </div>
      {/if}
      <div class="flex flex-col gap-1.5">
        <label class="text-xs font-medium text-text-muted" for="media-new-conn-key">
          API Key / Token
        </label>
        <input
          id="media-new-conn-key"
          type="password"
          bind:value={newConnKey}
          placeholder="Enter API key"
          class="w-full px-3 py-2 text-sm border border-border rounded-lg bg-background text-text-main focus:outline-none focus:border-brand-500 font-mono"
        />
      </div>
      <div class="flex flex-col gap-1.5">
        <label class="text-xs font-medium text-text-muted" for="media-new-conn-name">
          Display Name (optional)
        </label>
        <input
          id="media-new-conn-name"
          type="text"
          bind:value={newConnName}
          placeholder="e.g. Primary Account"
          class="w-full px-3 py-2 text-sm border border-border rounded-lg bg-background text-text-main focus:outline-none focus:border-brand-500"
        />
      </div>
      <div class="flex items-center justify-end gap-2 pt-2 border-t border-border">
        <button
          type="button"
          onclick={() => (showAddConnModal = false)}
          class="px-3 py-1.5 text-xs font-semibold rounded-lg bg-surface-2 hover:bg-surface-3 text-text-main border border-border cursor-pointer"
        >
          Cancel
        </button>
        <button
          type="button"
          onclick={handleSaveNewConnection}
          disabled={isSavingConn}
          class="px-3 py-1.5 text-xs font-semibold rounded-lg bg-primary text-white hover:bg-primary/90 transition-colors cursor-pointer disabled:opacity-50"
        >
          {isSavingConn ? 'Saving...' : 'Add Connection'}
        </button>
      </div>
    </div>
  </div>
{/if}

<!-- Modal: Edit Connection -->
{#if editingConn}
  <div class="fixed inset-0 z-50 flex items-center justify-center p-4">
    <div
      class="absolute inset-0 bg-black/50-[2px] transition-opacity"
      onclick={() => (editingConn = null)}
      role="presentation"
    ></div>
    <div
      class="relative w-full max-w-md bg-surface border border-border-subtle rounded-[10px] shadow-[var(--shadow-soft)] p-3.5 z-10 flex flex-col gap-3"
    >
      <div class="flex items-center justify-between">
        <h3 class="text-base font-semibold text-text-main">Edit Connection</h3>
        <button
          type="button"
          onclick={() => (editingConn = null)}
          class="p-1 rounded text-text-muted hover:text-text-main cursor-pointer"
        >
          <span class="material-symbols-outlined text-lg">close</span>
        </button>
      </div>
      <div class="flex flex-col gap-1.5">
        <label class="text-xs font-medium text-text-muted" for="media-edit-conn-name">
          Display Name
        </label>
        <input
          id="media-edit-conn-name"
          type="text"
          bind:value={editConnName}
          class="w-full px-3 py-2 text-sm border border-border rounded-lg bg-background text-text-main focus:outline-none focus:border-brand-500"
        />
      </div>
      <div class="flex items-center justify-between py-1">
        <span class="text-xs font-medium text-text-muted">Active</span>
        <input
          type="checkbox"
          bind:checked={isEditingActive}
          class="size-4 rounded text-brand-500 focus:ring-brand-500"
        />
      </div>
      <div class="flex items-center justify-end gap-2 pt-2 border-t border-border">
        <button
          type="button"
          onclick={() => (editingConn = null)}
          class="px-3 py-1.5 text-xs font-semibold rounded-lg bg-surface-2 hover:bg-surface-3 text-text-main border border-border cursor-pointer"
        >
          Cancel
        </button>
        <button
          type="button"
          onclick={handleSaveEditedConn}
          class="px-3 py-1.5 text-xs font-semibold rounded-lg bg-primary text-white hover:bg-primary/90 transition-colors cursor-pointer"
        >
          Save
        </button>
      </div>
    </div>
  </div>
{/if}
