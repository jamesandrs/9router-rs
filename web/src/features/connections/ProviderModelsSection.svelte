<script lang="ts">
  // Provider models section shell: owns the lifecycle effects and renders
  // the compatible-node or registered-provider card. All model state lives
  // in models/modelSection.svelte.ts (ProviderModelsState); import,
  // compatible-node and maintenance verbs live in the action modules
  // beside it, markup in the two card components (F15 extraction of the
  // former 2,395-line component, behavior unchanged).
  import { onMount, untrack } from 'svelte'
  import { EMPTY_MODEL_LIST_FILTER } from './modelListFilter'
  import { subscribeDeprecations } from '../../shared/lib/modelDeprecations.svelte'
  import ModelImportPreview from './ModelImportPreview.svelte'
  import AddCustomModelModal from './AddCustomModelModal.svelte'
  import ModelCapsEditorModal from './ModelCapsEditorModal.svelte'
  import {
    ProviderModelsState,
    type ProviderModelsProps,
  } from './models/modelSection.svelte'
  import {
    closeImportPreview,
    handlePreviewAdd,
    handlePreviewRemove,
    handlePreviewAddAll,
    handlePreviewRemoveAll,
    handlePreviewTestSelected,
    handlePreviewTest,
  } from './models/modelImportActions'
  import CompatibleModelsCard from './models/CompatibleModelsCard.svelte'
  import RegisteredModelsCard from './models/RegisteredModelsCard.svelte'

  let {
    providerId,
    providerConnections,
    selectedNode,
    catalogAlias,
    modelPrefix,
    modelsFetcher,
    isCompatibleNode,
    isAnthropicCompatibleNode,
    checkIsActiveSession,
    freePiBanner,
    freebuffBanner,
  }: ProviderModelsProps = $props()

  const s = new ProviderModelsState(() => ({
    providerId,
    providerConnections,
    selectedNode,
    catalogAlias,
    modelPrefix,
    modelsFetcher,
    isCompatibleNode,
    isAnthropicCompatibleNode,
    checkIsActiveSession,
  }))

  onMount(() => {
    void s.refreshLatestRequestDetails()
    const detailsTimer = setInterval(() => {
      void s.refreshLatestRequestDetails()
    }, 10_000)
    return () => clearInterval(detailsTimer)
  })

  $effect(() => {
    const pid = s.providerId
    if (!pid) return
    untrack(() => {
      if (s.lastLoadedProviderId !== pid) {
        s.lastLoadedProviderId = pid
        s.suggestedModels = []
        s.syncedModels = []
        s.thinkingLevel = 'auto'
      }
      void s.loadModels()
    })
  })


  // ConnectionsView renders this panel without a {#key s.providerId}, so the
  // instance survives a provider switch. Everything computed for the old
  // provider is dropped before the new provider's DOM commits — otherwise the
  // stale "new models" list stays clickable and Add would save a model from
  // provider A into provider B's store.
  $effect.pre(() => {
    if (!s.providerId) return
    s.latestModels = []
    s.latestError = null
    s.isCheckingLatest = false
    s.isCheckingAll = false
    s.checkAllProgress = { done: 0, total: 0 }
    s.modelTestStatuses = {}
    s.modelTestErrors = {}
    s.modelTestAt = {}
    s.latestRequestDetails = []
    s.checkAllSummary = null
    s.activeModelTestError = null
    // The compatible-model probes share this panel's lifetime too: without
    // these, a provider switch shows the previous provider's verdicts and
    // latencies against the new provider's model list.
    s.compatibleTesting = {}
    s.compatibleTestResults = {}
    s.compatibleTestErrors = {}
    s.compatibleTestLatency = {}
    s.compatibleTestAllRunning = false
    // The staging panel holds the previous provider's fetched catalog; on a
    // switch it would list ids the new node does not serve. Reset the fields
    // directly: calling closeImportPreview() here would read s.showImportPreview
    // inside this effect, making the effect depend on it and re-run the moment
    // the panel opens — closing it immediately after openImportPreview sets it.
    s.showImportPreview = false
    s.importPreviewSearch = ''
    s.importPreviewModels = []
    s.importPreviewTestStatuses = {}
    s.importPreviewTestErrors = {}
    s.importPreviewTestLatency = {}
    s.isImportPreviewTesting = false
    // The toolbar's filter and selection describe the previous provider's
    // rows; carrying them over would select ids that do not exist here and
    // hide the new provider's models behind a stale chip set.
    s.modelListFilter = { ...EMPTY_MODEL_LIST_FILTER }
    s.selectedModelIds = new Set()
  })

  $effect(() => {
    const unsubscribe = subscribeDeprecations(() => s.reloadDeprecations())
    void s.reloadDeprecations()
    return unsubscribe
  })
</script>

  <!-- 4. Models Card: compatible nodes use upstream CompatibleModelsSection layout -->
  {#if isCompatibleNode}
    <CompatibleModelsCard {s} />
  {:else}
    <RegisteredModelsCard {s} {freePiBanner} {freebuffBanner} />
  {/if}

<!-- Import from /models staging panel: the fetched catalog lives only here
     until the operator adds a chip; nothing is written on open. -->
{#if s.showImportPreview}
  <ModelImportPreview
    models={s.importPreviewModels}
    activeIds={s.importPreviewActiveIds}
    search={s.importPreviewSearch}
    busy={s.isImportPreviewLoading}
    testStatuses={s.importPreviewTestStatuses}
    testErrors={s.importPreviewTestErrors}
    testLatency={s.importPreviewTestLatency}
    onSearch={(q) => (s.importPreviewSearch = q)}
    onAdd={(id) => handlePreviewAdd(s, id)}
    onRemove={(id) => handlePreviewRemove(s, id)}
    onTest={(id) => handlePreviewTest(s, id)}
    onAddAll={(ids) => handlePreviewAddAll(s, ids)}
    onRemoveAll={(ids) => handlePreviewRemoveAll(s, ids)}
    onTestSelected={(ids) => handlePreviewTestSelected(s, ids)}
    testing={s.isImportPreviewTesting}
    onClose={() => closeImportPreview(s)}
  />
{/if}

<!-- 5. Add Custom Model Modal -->
{#if !s.isCompatibleNode}
<AddCustomModelModal
  isOpen={s.showAddCustomModelModal}
  providerAlias={s.storageAlias}
  editing={s.editingModel}
  onClose={() => {
    s.showAddCustomModelModal = false
    s.editingModel = null
  }}
  onSave={(...args) => s.submitAddCustomModel(...args)}
  onBulkSaved={() => s.handleBulkModelsSaved()}
/>
{/if}

<ModelCapsEditorModal
  isOpen={s.showCapsEditor}
  providerId={s.capsEditorProvider}
  model={s.capsEditorModel}
  onClose={() => (s.showCapsEditor = false)}
  onSaved={() => s.refreshModelCaps(s.providerId)}
/>

