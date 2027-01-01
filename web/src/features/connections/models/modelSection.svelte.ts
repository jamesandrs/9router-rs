// Provider model-list state: every $state/$derived field and the core
// actions both model cards share (load, probe, enable/disable, custom-model
// save/delete, caps/thinking refresh). Extracted verbatim from
// ProviderModelsSection.svelte (F15); the section component owns the
// effects and renders the cards, this class owns the state they read.
// Props arrive through a getter so a provider switch is seen live, exactly
// as the component's $props were.

import type { Snippet } from 'svelte'
import {
  api,
  type ProviderConnection,
  type ProviderNode,
  type ModelCaps,
} from '../../../api/client'
import { showAlertDialog, showConfirmDialog } from '../../../shared/lib/alertDialog'
import { PROVIDER_CATALOG_MAP } from '../../../shared/lib/providers'
import { getModelsByProviderId, PROVIDER_ID_TO_ALIAS } from '../../../shared/lib/models'
import { copyToClipboard } from '../../../shared/lib/clipboard'
import { parseModelIds } from '../../../shared/lib/bulk-models'
import { inferModelKind, customModelKeyFor } from '../../../shared/lib/modelKindInference'
import { buildEditedRow, pruneDisabledAfterDelete } from '../../../shared/lib/customModelEdit'
import type { CustomModelType } from '../modelTypeOptions'
import { notifyCustomModelsChanged } from '../../../shared/lib/customModels'
import { loadDeprecations, deprecationFor } from '../../../shared/lib/modelDeprecations.svelte'
import {
  buildAvailableModels,
  fetchProviderModelsData,
  fetchSuggestedModels,
  isChatModel,
  providerDisplayPrefix,
  type CustomModelData,
  type ModelItem,
  type SuggestedModel,
} from '../types'
import {
  formatCheckAllSummary,
  parseModelTestVerdict,
  type CheckAllSummary,
  type ModelTestStatus,
  type RequestDetailListRow,
} from '../modelCheckAll'
import {
  applyModelListFilter,
  EMPTY_MODEL_LIST_FILTER,
  selectionState,
  type ModelListFilter,
  type ModelRowView,
} from '../modelListFilter'
import { buildImportPreviewActiveIds, type ImportPreviewModel } from '../modelImportPreview'
import {
  builtinModelsFor,
  isBuiltinSyncProvider,
  isSyncedListProvider,
  isFreeModelRow,
  type SyncedModelRow,
} from './syncMode'
import { computeProviderThinkingOptions, resolveProviderThinkingSuffix } from '../providerThinking'

export interface ProviderModelsProps {
  providerId: string
  providerConnections: ProviderConnection[]
  selectedNode: ProviderNode | undefined
  catalogAlias?: string
  modelPrefix?: string
  modelsFetcher?: { url: string; type: string }
  isCompatibleNode: boolean
  isAnthropicCompatibleNode: boolean
  checkIsActiveSession: (modelId: string) => boolean
  freePiBanner?: Snippet
  freebuffBanner?: Snippet<[Array<{ id: string; name: string }>]>
}

// Each probe is a real completion that consumes account quota, so Test all
// runs at most 2 at once; a lower ceiling than the registry sweep's 6.
export const COMPATIBLE_TEST_CONCURRENCY = 2

// Providers whose /models the backend can enumerate
// (internal/providers.modelsListURL + compatible nodes + live-catalog
// providers). Kept in sync so the button only renders where it can work.
const ModelsListURLs = new Set([
  'tokenharbor',
  'sumopod',
  'helbi',
  'dahl',
  'atria',
  'agnes',
  'bai',
  'muse',
  // Command Code's Provider API publishes its whole catalogue — free tiers
  // included — on the standard OpenAI /v1/models shape. Its registry
  // catalog is a 22-model snapshot, so this is the only path that surfaces
  // models added after it (reflection/beam:free, minimax/minimax-m3.1-flash).
  'commandcode',
  // Five more keyless catalogues, each probed live at 200 with no
  // Authorization header. vercel-ai-gateway and chutes ship no static
  // catalog at all, so this is the only surface that can list a model for
  // either; nvidia and ollama carry 11 and 8 static rows against 84 and 23
  // live ones; openrouter already had a free-tier fetcher but no backend
  // entry, so its button never rendered.
  'vercel-ai-gateway',
  'chutes',
  'nvidia',
  'ollama',
  'openrouter',
])

// canListLiveModels mirrors the backend's list of providers with a live
// catalogue (HandleGetConnectionModels): a button that cannot work should
// not render.

export class ProviderModelsState {
  private getProps: () => ProviderModelsProps

  constructor(getProps: () => ProviderModelsProps) {
    this.getProps = getProps
  }

  get providerId() {
    return this.getProps().providerId
  }
  get providerConnections() {
    return this.getProps().providerConnections
  }
  get selectedNode() {
    return this.getProps().selectedNode
  }
  get catalogAlias() {
    return this.getProps().catalogAlias
  }
  get modelPrefix() {
    return this.getProps().modelPrefix
  }
  get modelsFetcher() {
    return this.getProps().modelsFetcher
  }
  get isCompatibleNode() {
    return this.getProps().isCompatibleNode
  }
  get isAnthropicCompatibleNode() {
    return this.getProps().isAnthropicCompatibleNode
  }
  get checkIsActiveSession() {
    return this.getProps().checkIsActiveSession
  }

  storageAlias = $derived(
    this.selectedNode?.id ||
      this.catalogAlias ||
      PROVIDER_ID_TO_ALIAS[this.providerId] ||
      this.providerId
  )

  displayAlias(): string {
    return providerDisplayPrefix(this.providerId, this.selectedNode, this.modelPrefix)
  }

  providerThinking = $state<Record<string, { mode?: string }>>({})
  lastLoadedProviderId = ''

  // Models state
  customModels = $state<CustomModelData[]>([])
  disabledModelIds = $state<string[]>([])
  // Provider-direct synced lanes (U2): the gateway's synced free-only
  // list is the only model source. The static written registry, custom
  // rows and suggested-fetcher lists would resurrect dead/paid ids the
  // sync already replaced; pre-first-sync the gateway serves its
  // written free-only fallback from the same endpoint.
  isSyncedLane = $derived(this.providerId === 'opencode' || this.providerId === 'kilocode')
  // Built-in API-key providers sync all/free-only by operator choice;
  // synced list replaces the static registry once present.
  isBuiltinSync = $derived(isBuiltinSyncProvider(this.providerId))
  syncedModels = $state<SyncedModelRow[]>([])
  syncMeta = $state<import('./syncMode').SyncMeta | null>(null)
  builtInModels = $derived(
    this.isSyncedLane
      ? this.syncedModels
      : builtinModelsFor(
          this.providerId,
          this.syncedModels,
          getModelsByProviderId(this.providerId).filter(isChatModel)
        )
  )
  providerCustomModels = $derived(
    this.customModels.filter(
      (m) =>
        (m.providerAlias === this.storageAlias || m.providerAlias === this.providerId) &&
        isChatModel(m)
    )
  )
  allAvailableModels = $derived<ModelItem[]>(
    buildAvailableModels(this.builtInModels, this.isSyncedLane ? [] : this.providerCustomModels)
  )
  // Registry order, like upstream: `models` there is getModelsByProviderId()
  // verbatim (providers/[id]/page.js:158) with custom models appended after the
  // catalog, so the rows read in the same sequence on both dashboards.
  visibleModels = $derived(
    this.allAvailableModels.filter((m) => !this.disabledModelIds.includes(m.id))
  )
  // ── Model list toolbar state (search / filter / batch selection) ──
  // One filter object drives both lists below: the registered-provider grid
  // and the compatible-node list. Selection is id-based so it survives a
  // filter change; it is cleared on provider switch with the rest of the
  // model state (see the reset block below).
  compatibleRows = $derived.by(() => {
    const rows: Array<{
      id: string
      source: 'custom' | 'legacyAlias' | 'synced'
      alias?: string
      addedAt?: number
      kind?: string
    }> = []
    const seen = new Set<string>()
    for (const cm of this.customModels) {
      if (!cm.id || cm.providerAlias !== this.storageAlias) continue
      // Every custom row on this node is listed, whatever its kind. This list is
      // the only place a compatible node's custom models can be seen, tested or
      // deleted, so filtering out the non-LLM ones made an imported TTS or video
      // model unreachable: correctly absent from /v1/models, and equally absent
      // from the one screen that could remove it. The row carries its kind so
      // delete addresses the right key.
      const full = `${this.displayAlias()}/${cm.id}`
      if (seen.has(full)) continue
      seen.add(full)
      // The kv store carries no per-row timestamp, so the add date is the
      // position the row arrived in: the API returns the scope's keys in
      // insertion order, and the newest write is last. A later row with the
      // same key keeps its original position (the upsert does not move it),
      // which is what "when was this first registered" means.
      rows.push({
        id: cm.id,
        source: 'custom',
        addedAt: this.customModels.length - this.customModels.indexOf(cm),
        kind: cm.type || 'llm',
      })
    }
    // Auto-synced /models rows (the normal source, like
    // every other provider): merged under manual rows so
    // an operator-added row keeps its delete/caps, and a
    // synced-only model is visible/testable/disable-able
    // without any manual import step.
    for (const m of this.syncedModels) {
      if (!m.id) continue
      const full = `${this.displayAlias()}/${m.id}`
      if (seen.has(full)) continue
      seen.add(full)
      rows.push({ id: m.id, source: 'synced', kind: 'llm' })
    }
    const prefix = `${this.storageAlias}/`
    for (const [alias, full] of Object.entries(this.modelAliases || {})) {
      if (typeof full !== 'string' || !full.startsWith(prefix)) continue
      const id = full.slice(prefix.length)
      if (!id || seen.has(full)) continue
      seen.add(full)
      rows.push({ id, source: 'legacyAlias', alias })
    }
    // Display-only A–Z sort (case-insensitive) so the list order is stable
    // instead of following the API response object's key order, which varies
    // between requests. rows is created above on every evaluation, so the
    // in-place sort is safe.
    return rows.sort((a, b) => a.id.localeCompare(b.id, undefined, { sensitivity: 'base' }))
  })
  modelListFilter = $state<ModelListFilter>({ ...EMPTY_MODEL_LIST_FILTER })
  selectedModelIds = $state<Set<string>>(new Set())

  // Both lists as the toolbar's row shape. The registered grid maps
  // registry + custom models; the compatible list maps custom + legacy
  // alias rows.
  //
  // Caps come from GET /api/models/caps, which resolves BOTH branches: the
  // static registry catalog for a registered provider, and the custom rows
  // a compatible node carries (model_caps.go customModelCaps — a node with
  // only imported models has no static catalog, so that path publishes the
  // saved flags and the capability registry's own resolution). The row's
  // static caps are the fallback for a model the endpoint has not answered
  // yet, so the chips never read all-false on a model that does have them.
  registeredRows = $derived<ModelRowView[]>(
    this.allAvailableModels.map((m) => {
      const caps = this.modelCaps[m.id] ?? m.caps
      return {
        id: m.id,
        name: m.name,
        source: m.isCustom ? 'custom' : 'registry',
        caps: {
          vision: !!caps?.vision,
          reasoning: !!caps?.reasoning,
          search: !!caps?.search,
          free:
            !!caps?.free || isFreeModelRow(this.syncedModels.find((row) => row.id === m.id) ?? m),
          jailbreak: !!caps?.jailbreak,
          contextWindow: caps?.contextWindow ?? 0,
          maxOutput: caps?.maxOutput ?? 0,
          thinkingLevels: caps?.thinkingLevels ?? [],
        },
        thinkingLevels: this.modelCaps[m.id]?.thinkingLevels ?? [],
        deprecated: deprecationFor(this.providerId, m.id) !== null,
        disabled: this.disabledModelIds.includes(m.id),
        testStatus: this.modelTestStatuses[m.id],
        latencyMs: this.modelTestLatency[m.id],
      }
    })
  )

  compatibleRowViews = $derived<ModelRowView[]>(
    this.compatibleRows.map((r) => {
      // A custom row's saved flags arrive through the same caps endpoint;
      // a legacy alias row has no saved block, so the capability registry's
      // own id-based resolution is the only source left.
      const caps = this.modelCaps[r.id] ?? this.modelCaps[`${this.displayAlias()}/${r.id}`]
      return {
        id: r.id,
        source: r.source,
        caps: {
          vision: !!caps?.vision,
          reasoning: !!caps?.reasoning,
          search: !!caps?.search,
          free: !!caps?.free,
          jailbreak: !!caps?.jailbreak,
          contextWindow: caps?.contextWindow ?? 0,
          maxOutput: caps?.maxOutput ?? 0,
          thinkingLevels: caps?.thinkingLevels ?? [],
        },
        thinkingLevels: caps?.thinkingLevels ?? [],
        deprecated: deprecationFor(this.providerId, r.id) !== null,
        // The disabledModels KV scope is keyed by the node's storage alias,
        // which for a compatible node is the node id — the same key the
        // registered branch uses. The gate itself already hides these rows
        // from /v1/models (see models_list.go appendConnectionModels); this
        // flag is what makes them selectable and filterable in the UI.
        disabled: this.disabledModelIds.includes(r.id),
        testStatus: this.compatibleTestResults[r.id],
        latencyMs: this.compatibleTestLatency[r.id],
        addedAt: r.addedAt,
      }
    })
  )

  // The list the toolbar filters and both grids render. Registered providers
  // and compatible nodes now share the same rule: the full row set is
  // filtered, and a disabled row stays visible only while the operator is
  // asking to see disabled or unavailable ones.
  toolbarRows = $derived<ModelRowView[]>(
    this.isCompatibleNode ? this.compatibleRowViews : this.registeredRows
  )
  filteredRows = $derived(applyModelListFilter(this.toolbarRows, this.modelListFilter))
  // The grid iterates in the toolbar's order — a Set would silently fall
  // back to registry order and the A–Z / Z–A pick would do nothing. The
  // grid keeps its own membership rule (visible = not disabled) unless the
  // operator asked to see the unusable ones, and still iterates ModelItem
  // because its template reads isCustom and the static caps.
  gridModels = $derived<ModelItem[]>(
    this.filteredRows
      .map((r) => this.allAvailableModels.find((m) => m.id === r.id))
      .filter(
        (m): m is ModelItem =>
          !!m &&
          (this.modelListFilter.status.disabled ||
            this.modelListFilter.status.unavailable ||
            !this.disabledModelIds.includes(m.id))
      )
  )
  currentSelection = $derived(selectionState(this.selectedModelIds, this.filteredRows))
  // Which capabilities the current rows actually carry, so the chips can
  // hide the ones that would empty the list. Computed from this.toolbarRows —
  // the unfiltered set — so turning a chip on never makes its siblings
  // disappear mid-interaction.
  availableCaps = $derived({
    thinking: this.toolbarRows.some((r) => r.caps.reasoning || r.thinkingLevels.length > 0),
    vision: this.toolbarRows.some((r) => r.caps.vision),
    search: this.toolbarRows.some((r) => r.caps.search),
    free: this.toolbarRows.some((r) => r.caps.free),
    jailbreak: this.toolbarRows.some((r) => r.caps.jailbreak),
  })
  selectedRowsHaveCustom = $derived(
    this.toolbarRows.some(
      (r) =>
        this.selectedModelIds.has(r.id) &&
        (r.source === 'custom' || r.source === 'legacyAlias' || r.source === 'synced')
    )
  )
  // Suggested free models from the provider's public catalog (upstream parity).
  suggestedModels = $state<SuggestedModel[]>([])
  suggestedNotAdded = $derived(
    this.suggestedModels.filter(
      (m) =>
        !this.builtInModels.some((b) => b.id === m.id) &&
        !this.providerCustomModels.some((c) => c.id === m.id)
    )
  )
  // Disabled ids: live synced models the operator switched off.
  // Dead disabled ids are stripped server-side on sync/load and
  // never render here.
  liveDisabledIds = $derived(
    this.disabledModelIds.filter((id) => this.allAvailableModels.some((m) => m.id === id))
  )
  allDisabled = $derived(
    this.allAvailableModels.length > 0 &&
      this.liveDisabledIds.length >= this.allAvailableModels.length
  )
  isSyncingModels = $state(false)
  syncStartedAt = $state(0)
  syncAbort: AbortController | null = null
  cancelSyncModels() {
    this.syncAbort?.abort()
  }
  // Post-action notices render in the shared accessible
  // AlertDialog queue instead of blocking window.alert()
  // (Jayden 2026-12-25); host is mounted once in App.svelte.
  showAlert(message: string, title = 'Models') {
    void showAlertDialog(message, title)
  }
  modelDeprecationCount = $state(0)

  // Capabilities + thinking levels are resolved server-side (GET /api/models/caps):
  // the catalog ships as a static bundle, but caps depend on the provider
  // registry, the capability tables and the synced models.dev catalog.
  modelCaps = $state<Record<string, ModelCaps>>({})
  // Options for the per-provider "Thinking:" picker: compatible nodes always
  // offer auto/off/on even with no model capability metadata, and built-in
  // providers include "off" whenever at least one model can disable thinking.
  providerThinkingLevels = $derived.by(() =>
    computeProviderThinkingOptions({
      modelThinkingLevels: this.toolbarRows.map((r) => r.thinkingLevels),
      isCompatibleNode: this.isCompatibleNode,
      currentMode: this.thinkingLevel,
    })
  )
  // A picked level only applies to a model that actually supports it, so the
  // displayed id and the copied id never carry a level the provider rejects
  // or a switch mode like auto/off/on.
  resolveThinkingSuffix(modelId: string): string | null {
    return resolveProviderThinkingSuffix(
      this.thinkingLevel,
      this.modelCaps[modelId]?.thinkingLevels
    )
  }
  // Compatible nodes (upstream CompatibleModelsSection): rows = custom models
  // + legacy aliases, both keyed by the node row id; display = node prefix.
  modelAliases = $state<Record<string, string>>({})
  newCompatibleModel = $state('')
  isAddingCompatibleModel = $state(false)
  isImportingCompatibleModels = $state(false)
  isImportingLiveCatalogModels = $state(false)
  compatibleTesting = $state<Record<string, boolean>>({})
  compatibleTestResults = $state<Record<string, ModelTestStatus>>({})
  compatibleTestErrors = $state<Record<string, string | null>>({})
  compatibleTestLatency = $state<Record<string, number>>({})
  compatibleTestAllRunning = $state(false)
  isRemovingCompatibleModels = $state(false)
  canImportCompatible = $derived(this.providerConnections.some((c) => c.isActive !== 0))

  // Staging panel for "Import from /models": the fetched catalog lives here,
  // not in the active list, until the operator adds a chip. Both import
  // buttons (compatible nodes and the live-catalog providers) share it.
  showImportPreview = $state(false)
  isImportPreviewLoading = $state(false)
  importPreviewModels = $state<ImportPreviewModel[]>([])
  importPreviewSearch = $state('')
  importPreviewActiveIds = $derived(
    buildImportPreviewActiveIds(
      this.compatibleRows.map((r) => r.id),
      this.providerCustomModels.map((c) => c.id),
      this.builtInModels.map((b) => b.id)
    )
  )
  importPreviewTestStatuses = $state<Record<string, ModelTestStatus>>({})
  importPreviewTestErrors = $state<Record<string, string | null>>({})
  importPreviewTestLatency = $state<Record<string, number | undefined>>({})
  isImportPreviewTesting = $state(false)

  thinkingLevel = $state('auto')

  copiedModelId = $state<string | null>(null)
  modelTestStatuses = $state<Record<string, ModelTestStatus>>({})
  modelTestErrors = $state<Record<string, string | null>>({})
  // Round-trip time of each probe, in ms. Absent means "never measured" —
  // which the latency sort reads as "put this row last", so it must stay
  // absent rather than default to 0.
  modelTestLatency = $state<Record<string, number | undefined>>({})
  // Probe verdicts are point-in-time: a short probe can pass while a later
  // real request to the same model is refused. The verdict keeps its own
  // timestamp so a newer real failure can paint the row stale instead of green.
  modelTestAt = $state<Record<string, number>>({})
  // Newest real-request rows (provider/model/status/timestamp) for the
  // stale overlay. Refreshed on mount/poll and after each sweep; a failed
  // read keeps the last page rather than blanking rows.
  latestRequestDetails = $state<RequestDetailListRow[]>([])
  activeModelTestError = $state<string | null>(null)
  activeModelTestReply = $state<string | null>(null)
  checkAllSummary = $state<CheckAllSummary | null>(null)

  showAddCustomModelModal = $state(false)
  editingModel = $state<CustomModelData | null>(null)
  // Per-model capability editor (the model editor): one modal, pointed at
  // whichever row's tune button was pressed.
  showCapsEditor = $state(false)
  capsEditorProvider = $state('')
  capsEditorModel = $state('')

  // list, so it takes one id or a whole list. Splitting happens on the same separators
  // the Add Model dialog uses (spaces, commas, semicolons, newlines), because "paste
  // three ids and get one model whose id contains the spaces" is what this field did
  // before — a row nothing can address without reproducing them exactly.
  newCompatibleModelsPlan = $derived(parseModelIds(this.newCompatibleModel, this.storageAlias))
  compatibleTestSummary = $derived(formatCheckAllSummary(this.compatibleTestResults))
  // --- Feature: check latest models / accessibility / prune unusable ----------

  latestModels = $state<Array<{ id: string; name?: string }>>([])
  isCheckingLatest = $state(false)
  latestError = $state<string | null>(null)
  isCheckingAll = $state(false)
  checkAllProgress = $state({ done: 0, total: 0 })
  canListLiveModels = $derived(
    this.providerId.startsWith('openai-compatible-') ||
      this.isCompatibleNode ||
      [
        'antigravity-cli',
        'antigravity',
        'gemini-cli',
        'cline',
        'clinepass',
        'qoder',
        'qoder-cn',
        'qoder-team',
        'zed',
        'claude',
        'anthropic',
        'gemini',
        'tokenharbor',
        'kiro',
        'cf',
        'glm',
        'ollama-local',
        'minimax-code',
        'minimax-code-global',
      ].includes(this.providerId) ||
      ModelsListURLs.has(this.providerId)
  )

  // After an edit the pinned fields outrank detection, so the row's capability
  // chips are now stale. One read of the provider's capability map refreshes
  // every row on this view, which is cheaper than a per-model endpoint and is
  // the same call the initial load makes.
  async refreshModelCaps(provider: string) {
    if (!provider) return
    try {
      const data = await api.getModelCaps(provider)
      const next = data?.caps || {}
      // Only overlay entries the server returned; a model absent from the map
      // keeps its previous chips rather than blinking to all-false.
      this.modelCaps = { ...this.modelCaps, ...next }
    } catch {
      // A failed refresh leaves the last known chips in place. The edit itself
      // already succeeded, so a stale icon is better than an error state.
    }
  }

  async handleThinkingChange(event: Event) {
    const select = event.target as HTMLSelectElement
    const prevLevel = this.thinkingLevel
    const prevThinking = this.providerThinking
    const val = select.value
    this.thinkingLevel = val
    const updated = { ...this.providerThinking }
    if (val && val !== 'auto') {
      updated[this.providerId] = { mode: val }
    } else {
      delete updated[this.providerId]
    }
    try {
      await api.updateSettings({ providerThinking: updated })
      this.providerThinking = updated
    } catch (err) {
      this.thinkingLevel = prevLevel
      this.providerThinking = prevThinking
      console.error('Error saving provider thinking:', err)
    }
  }

  async loadModels() {
    const pid = this.providerId
    try {
      const [modelsData, aliasesData, capsData, settingsData, laneModels] = await Promise.all([
        fetchProviderModelsData(this.providerId, this.storageAlias),
        api.getModelAliases().catch(() => ({ aliases: {} as Record<string, string> })),
        PROVIDER_CATALOG_MAP.has(this.providerId) ||
        PROVIDER_CATALOG_MAP.has(this.storageAlias) ||
        this.isCompatibleNode
          ? api
              .getModelCaps(this.providerId)
              .catch(() => ({ caps: {} as Record<string, ModelCaps> }))
          : Promise.resolve({ caps: {} as Record<string, ModelCaps> }),
        api.getSettings().catch((): Record<string, unknown> => ({})),
        this.providerId === 'opencode' ||
        this.providerId === 'kilocode' ||
        this.isCompatibleNode ||
        isSyncedListProvider(this.providerId)
          ? api.getConnectionModels(this.providerId).catch(() => null)
          : Promise.resolve(null),
      ])
      if (pid !== this.providerId) return
      const capsById = capsData?.caps || {}
      let capsMerged = capsById
      if (this.storageAlias && this.storageAlias !== this.providerId) {
        const aliasCaps = await api
          .getModelCaps(this.storageAlias)
          .catch(() => ({ caps: {} as Record<string, ModelCaps> }))
        if (pid !== this.providerId) return
        const aliasMap = aliasCaps?.caps || {}
        for (const [id, entry] of Object.entries(aliasMap)) {
          if (!capsMerged[id]) capsMerged[id] = entry
        }
      }
      this.syncedModels = (laneModels?.models ?? [])
        .map((m) =>
          typeof m === 'string'
            ? { id: m }
            : {
                id: m.id || m.slug || m.model || '',
                name: m.name,
                free: (m as { free?: boolean }).free,
              }
        )
        .filter((m) => m.id)
      this.syncMeta = laneModels?.sync ?? null
      this.customModels = modelsData.customModels
      this.disabledModelIds = modelsData.disabledModelIds
      this.modelAliases = aliasesData?.aliases || {}
      this.modelCaps = capsMerged

      const rawThinking = settingsData.providerThinking
      const thinkingMap: Record<string, { mode?: string }> =
        rawThinking && typeof rawThinking === 'object'
          ? (rawThinking as Record<string, { mode?: string }>)
          : {}
      this.providerThinking = thinkingMap
      this.thinkingLevel = thinkingMap[this.providerId]?.mode || 'auto'

      if (!this.isSyncedLane && this.modelsFetcher?.url && this.modelsFetcher?.type) {
        void fetchSuggestedModels(this.modelsFetcher).then((list) => {
          this.suggestedModels = list
        })
      } else {
        this.suggestedModels = []
      }
    } catch (err) {
      console.error('Failed to load provider models:', err)
    }
  }

  // Model actions
  copyModelId(modelId: string) {
    const level = this.resolveThinkingSuffix(modelId)
    const full = `${this.displayAlias()}/${modelId}${level ? `(${level})` : ''}`
    void copyToClipboard(full)
    this.copiedModelId = modelId
    setTimeout(() => (this.copiedModelId = null), 2000)
  }

  // Newest real-request rows for the stale overlay. One bounded page,
  // newest-first as the endpoint returns it; matching is exact provider+model.
  async refreshLatestRequestDetails() {
    const pid = this.providerId
    try {
      const res = await api.getRequestDetails(100, 0)
      if (pid !== this.providerId) return
      if (Array.isArray(res?.details)) this.latestRequestDetails = res.details
    } catch {
      // Keep the last page: a failed poll must not blank a stale chip that
      // was already true, nor paint one that was not.
    }
  }

  async testModel(modelId: string, silent = false) {
    // Probes take seconds; if the panel switches provider mid-flight the
    // verdict belongs to the old provider and must not be written here.
    const pid = this.providerId
    this.modelTestStatuses[modelId] = 'testing'
    this.modelTestErrors[modelId] = null
    if (!silent) {
      this.activeModelTestError = null
      this.activeModelTestReply = null
    }
    try {
      const res = await api.testModel(`${this.storageAlias}/${modelId}`)
      if (pid !== this.providerId) return
      const verdict = parseModelTestVerdict(res)
      this.modelTestStatuses[modelId] = verdict.status
      this.modelTestErrors[modelId] = verdict.error
      this.modelTestAt[modelId] = Date.now()
      // The round trip is what the latency sort orders by, so it is kept
      // next to the verdict it came from. A failed probe still reports a
      // latency (the request completed, the model refused), and that number
      // is worth having; a thrown request has none, so the previous
      // measurement is cleared rather than left stale.
      this.modelTestLatency[modelId] = res.latencyMs
      if (!silent && verdict.error) {
        this.activeModelTestError = `${modelId}: ${verdict.error}`
      } else if (!silent && res.content) {
        this.activeModelTestReply = `${modelId}: ${res.content}`
      }
    } catch (err) {
      if (pid !== this.providerId) return
      this.modelTestStatuses[modelId] = 'error'
      this.modelTestLatency[modelId] = undefined
      this.modelTestAt[modelId] = Date.now()
      const msg = err instanceof Error ? err.message : 'Model test failed'
      this.modelTestErrors[modelId] = msg
      if (!silent) this.activeModelTestError = `${modelId}: ${msg}`
    }
  }

  async handleDisableModel(modelId: string) {
    const updated = Array.from(new Set([...this.disabledModelIds, modelId]))
    this.disabledModelIds = updated
    try {
      await api.saveDisabledModels(this.storageAlias, updated)
    } catch (err) {
      console.error('Failed to disable model:', err)
    }
  }

  // The delete endpoint parks the id in disabledModels; drop it so a deleted
  // custom model does not show under "Disabled models".
  async pruneDeletedFromDisabled(deletedIds: string[]) {
    const fresh = await fetchProviderModelsData(this.providerId, this.storageAlias)
    this.customModels = fresh.customModels
    const kept = pruneDisabledAfterDelete(
      fresh.disabledModelIds,
      deletedIds,
      // Synced ids keep their exclusion: deleting the manual
      // row must not resurrect the synced row.
      [...this.builtInModels.map((m) => m.id), ...this.syncedModels.map((m) => m.id)]
    )
    this.disabledModelIds = kept
    if (kept.length !== fresh.disabledModelIds.length)
      await api.saveDisabledModels(this.storageAlias, kept)
  }

  async handleEnableModel(modelId: string) {
    const updated = this.disabledModelIds.filter((id) => id !== modelId)
    this.disabledModelIds = updated
    try {
      await api.saveDisabledModels(this.storageAlias, updated)
    } catch (err) {
      console.error('Failed to enable model:', err)
    }
  }

  async handleToggleAllModels() {
    if (this.allDisabled) {
      this.disabledModelIds = []
      try {
        await api.saveDisabledModels(this.storageAlias, [])
      } catch (err) {
        console.error('Failed to enable all models:', err)
      }
    } else {
      if (
        !(await showConfirmDialog(`Disable all ${this.allAvailableModels.length} model(s)?`, {
          title: 'Disable models',
          confirmLabel: 'Disable',
        }))
      )
        return
      const updated = this.allAvailableModels.map((m) => m.id)
      this.disabledModelIds = updated
      try {
        await api.saveDisabledModels(this.storageAlias, updated)
      } catch (err) {
        console.error('Failed to disable all models:', err)
      }
    }
  }

  // Custom Model & Node handlers
  async submitAddCustomModel(
    modelId: string,
    caps?: { vision?: boolean; reasoning?: boolean; jailbreak?: boolean },
    limits?: { contextWindow?: number; maxOutput?: number },
    modelType?: CustomModelType,
    extraBody?: Record<string, unknown>
  ) {
    // The modal picks the kind; the id is only consulted for a caller that adds
    // a model without going through it.
    const kind = modelType ?? inferModelKind(modelId)
    try {
      if (this.editingModel) {
        const stored = this.editingModel
        const renamed = modelId !== stored.id
        if (
          renamed &&
          this.customModels.some(
            (c) => c.id === modelId && (c.type || 'llm') === (stored.type || 'llm')
          )
        ) {
          this.showAlert(`A custom model "${modelId}" already exists`)
          return
        }
        // A rename is save-new then delete-old: the key embeds the id.
        await api.saveCustomModel(
          customModelKeyFor(this.storageAlias, modelId, stored.type),
          buildEditedRow(
            { ...stored, id: modelId },
            {
              caps: { vision: false, reasoning: false, jailbreak: false, ...caps },
              contextWindow: limits?.contextWindow ?? 0,
              maxOutput: limits?.maxOutput ?? 0,
              extraBody,
            }
          )
        )
        if (renamed) {
          await api.deleteCustomModel(customModelKeyFor(this.storageAlias, stored.id, stored.type))
          await this.pruneDeletedFromDisabled([stored.id])
        }
      } else
        await api.saveCustomModel(customModelKeyFor(this.storageAlias, modelId, kind), {
          id: modelId,
          providerAlias: this.storageAlias,
          type: kind,
          ...(kind !== 'llm' ? {} : caps ? { caps } : {}),
          ...(limits?.contextWindow ? { contextWindow: limits.contextWindow } : {}),
          ...(limits?.maxOutput ? { maxOutput: limits.maxOutput } : {}),
          ...(extraBody ? { extraBody } : {}),
        })
      this.showAddCustomModelModal = false
      this.editingModel = null
      const modelsData = await fetchProviderModelsData(this.providerId, this.storageAlias)
      this.customModels = modelsData.customModels
      await this.refreshModelCaps(this.providerId)
      notifyCustomModelsChanged()
    } catch (err) {
      this.showAlert(
        `Failed to save custom model: ${err instanceof Error ? err.message : String(err)}`
      )
    }
  }

  /**
   * A bulk paste writes rows the panel's own list has to show, so the reload is
   * the same one a single add does — the modal cannot do it, because the model
   * list belongs to this view.
   */
  async handleBulkModelsSaved() {
    try {
      const modelsData = await fetchProviderModelsData(this.providerId, this.storageAlias)
      this.customModels = modelsData.customModels
      await this.refreshModelCaps(this.providerId)
      notifyCustomModelsChanged()
    } catch (err) {
      this.showAlert(
        `Models were saved but the list could not be reloaded: ${err instanceof Error ? err.message : String(err)}`
      )
    }
  }

  async refreshCompatibleModels() {
    try {
      const [modelsData, aliasesData] = await Promise.all([
        fetchProviderModelsData(this.providerId, this.storageAlias),
        api.getModelAliases().catch(() => ({ aliases: {} })),
      ])
      this.customModels = modelsData.customModels
      this.disabledModelIds = modelsData.disabledModelIds
      this.modelAliases = aliasesData?.aliases || {}
      // Import/add changes resolved caps; refresh so stale
      // chips (baked ctx=out) clear without a page reload.
      await this.refreshModelCaps(this.providerId)
      if (this.storageAlias && this.storageAlias !== this.providerId) {
        await this.refreshModelCaps(this.storageAlias)
      }
    } catch (err) {
      console.error('Failed to refresh compatible models:', err)
    }
  }

  // The Model ID field above is where an operator actually pastes a provider's model
  // list, so it takes one id or a whole list. Splitting happens on the same separators
  // the Add Model dialog uses (spaces, commas, semicolons, newlines), because "paste
  // three ids and get one model whose id contains the spaces" is what this field did
  // before — a row nothing can address without reproducing them exactly.

  // Delete is only real for custom models; registry models are static, so an
  // unusable built-in model is disabled instead (the existing disable path).
  async handleDeleteModel(modelId: string) {
    const custom = this.providerCustomModels.find((m) => m.id === modelId)
    if (custom) {
      if (
        !(await showConfirmDialog(`Delete custom model "${modelId}"?`, {
          title: 'Delete model',
          confirmLabel: 'Delete',
          destructive: true,
        }))
      )
        return
      try {
        await api.deleteCustomModel(customModelKeyFor(this.storageAlias, modelId, custom.type))
        await this.pruneDeletedFromDisabled([modelId])
        notifyCustomModelsChanged()
      } catch (err) {
        this.showAlert(
          `Failed to delete model: ${err instanceof Error ? err.message : String(err)}`
        )
      }
      return
    }
    await this.handleDisableModel(modelId)
  }

  // Deprecated models of this provider, so the section can say how many of
  // the listed models are dead upstream instead of leaving the operator to
  // count the badges.
  async reloadDeprecations() {
    const pid = this.providerId
    const deps = await loadDeprecations()
    if (pid !== this.providerId) return
    this.modelDeprecationCount = Object.values(deps).filter(
      (d) => d.provider === this.providerId && this.visibleModels.some((m) => m.id === d.model)
    ).length
  }
}
