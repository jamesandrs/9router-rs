// Compatible-node model actions: manual add (single id or pasted list),
// delete, probe/test-all, remove-all, copy, and the import entry points
// that stage through the shared preview panel. Extracted verbatim from
// ProviderModelsSection.svelte (F15).

import { api } from '../../../api/client'
import { showConfirmDialog } from '../../../shared/lib/alertDialog'
import { copyToClipboard } from '../../../shared/lib/clipboard'
import { parseModelIds } from '../../../shared/lib/bulk-models'
import { inferModelKind, customModelKeyFor } from '../../../shared/lib/modelKindInference'
import { notifyCustomModelsChanged } from '../../../shared/lib/customModels'
import { isChatModel } from '../types'
import { parseModelTestVerdict } from '../modelCheckAll'
import { COMPATIBLE_TEST_CONCURRENCY, type ProviderModelsState } from './modelSection.svelte'
import { openImportPreview } from './modelImportActions'
import { compatibleDeletePlan, exclusionAfterDelete } from './compatibleDelete'

export async function handleAddCompatibleModel(s: ProviderModelsState) {
  const plan = parseModelIds(s.newCompatibleModel.trim(), s.storageAlias)
  if (plan.ids.length === 0 || s.isAddingCompatibleModel) return
  if (plan.ids.length === 1) {
    await addOneCompatibleModel(s, plan.ids[0])
    return
  }
  s.isAddingCompatibleModel = true
  try {
    // One request for the list, so a refused line cannot stop the ones after it, and
    // the response says which lines landed instead of leaving it to the refresh.
    const out = await api.saveCustomModelsBulk({
      providerAlias: s.storageAlias,
      models: plan.ids.map((id) => ({ id, type: inferModelKind(id) })),
    })
    s.newCompatibleModel = ''
    await s.refreshCompatibleModels()
    notifyCustomModelsChanged()
    if (out.skipped.length > 0) {
      s.showAlert(
        `Added ${out.added.length} of ${plan.ids.length}.\n\nNot added:\n` +
          out.skipped.map((skip) => `${skip.id} — ${skip.reason}`).join('\n')
      )
    }
  } catch (err) {
    s.showAlert(err instanceof Error ? err.message : 'Failed to add models')
    console.error('Error adding models:', err)
  } finally {
    s.isAddingCompatibleModel = false
  }
}

export async function addOneCompatibleModel(s: ProviderModelsState, modelId: string) {
  if (s.compatibleRows.some((r) => r.id === modelId)) {
    s.showAlert('Model already exists for this provider.')
    return
  }
  s.isAddingCompatibleModel = true
  try {
    await api.saveCustomModel(customModelKeyFor(s.storageAlias, modelId), {
      id: modelId,
      providerAlias: s.storageAlias,
      type: inferModelKind(modelId),
    })
    s.newCompatibleModel = ''
    await s.refreshCompatibleModels()
    notifyCustomModelsChanged()
  } catch (err) {
    // A refusal (the id cannot be an address, or it already means something else) has
    // to reach the user, like the other import paths on this page.
    s.showAlert(err instanceof Error ? err.message : 'Failed to add model')
    console.error('Error adding model:', err)
  } finally {
    s.isAddingCompatibleModel = false
  }
}

export async function handleDeleteCompatibleModel(
  s: ProviderModelsState,
  row: { id: string; source: string; alias?: string; kind?: string }
) {
  try {
    const plan = compatibleDeletePlan(
      row,
      s.syncedModels.map((m) => m.id)
    )
    if (plan.deleteManual) {
      await api.deleteCustomModel(customModelKeyFor(s.storageAlias, row.id, row.kind))
    } else if (row.source === 'legacyAlias' && row.alias) {
      await api.deleteModelAlias(row.alias)
    }
    if (plan.excludeSynced) {
      // Synced rows have no manual record: a persistent
      // disabledModels exclusion removes them from
      // /v1/models and survives resync. Also covers a
      // manual row whose id is still synced.
      const updated = exclusionAfterDelete(s.disabledModelIds, row.id)
      await api.saveDisabledModels(s.storageAlias, updated)
      s.disabledModelIds = updated
    }
    await s.refreshCompatibleModels()
    notifyCustomModelsChanged()
  } catch (err) {
    s.showAlert(`Failed to delete model: ${err instanceof Error ? err.message : String(err)}`)
    console.error('Error deleting model:', err)
  }
}

export async function handleTestCompatibleModel(s: ProviderModelsState, modelId: string) {
  if (s.compatibleTesting[modelId]) return
  s.compatibleTesting[modelId] = true
  s.compatibleTestErrors[modelId] = null
  try {
    const res = await api.testModel(`${s.storageAlias}/${modelId}`)
    // Kept absent when the server reports nothing, so the latency sort
    // treats it as unmeasured rather than as the fastest model on the list.
    if (res.latencyMs !== undefined) s.compatibleTestLatency[modelId] = res.latencyMs
    const verdict = parseModelTestVerdict(res)
    s.compatibleTestResults[modelId] = verdict.status
    s.compatibleTestErrors[modelId] = verdict.error
  } catch (err) {
    s.compatibleTestResults[modelId] = 'error'
    s.compatibleTestErrors[modelId] = err instanceof Error ? err.message : 'Model test failed'
  } finally {
    s.compatibleTesting[modelId] = false
  }
}

// Bulk removal for a node whose list came from an import. The single-row
// delete beside each model is the same operation repeated, so this only adds
// the one-request path; the rows it removes are exactly the ones the import
// wrote (custom models + the aliases pointing at them), never the catalog.
export async function handleRemoveAllCompatibleModels(s: ProviderModelsState) {
  if (s.isRemovingCompatibleModels || s.compatibleTestAllRunning) return
  const total = s.compatibleRows.length
  if (total === 0) return
  if (
    !(await showConfirmDialog(
      `Remove all ${total} model(s) from ${s.displayAlias()}? Imported models and any aliases pointing at them are deleted. Models that ship with the build stay. This cannot be undone.`,
      { title: 'Remove models', confirmLabel: 'Remove', destructive: true }
    ))
  )
    return
  s.isRemovingCompatibleModels = true
  try {
    const res = await api.deleteProviderModels(s.storageAlias)
    s.compatibleTestResults = {}
    s.compatibleTestErrors = {}
    s.compatibleTestLatency = {}
    await s.refreshCompatibleModels()
    notifyCustomModelsChanged()
    if (!res || res.count === 0) {
      s.showAlert('Nothing was removed: this node has no imported models of its own.')
    }
  } catch (err) {
    s.showAlert(`Remove failed: ${err instanceof Error ? err.message : String(err)}`)
  } finally {
    s.isRemovingCompatibleModels = false
  }
}

// Bounded pool: see COMPATIBLE_TEST_CONCURRENCY above. Guarded the way
// runModelSweep is: a run that outlives its panel stops writing, because
// s.storageAlias may already belong to the next provider by then.
export async function handleTestAllCompatibleModels(s: ProviderModelsState) {
  if (s.compatibleTestAllRunning) return
  const pid = s.providerId
  // A probe is a chat request, so only chat rows are probed: a TTS or video
  // model answers one with an error, and reporting that as a dead model would
  // be a false failure for a model that works on its own lane.
  const ids = s.compatibleRows.filter((r) => isChatModel({ type: r.kind })).map((r) => r.id)
  if (ids.length === 0) return
  s.compatibleTestAllRunning = true
  s.compatibleTestResults = {}
  s.compatibleTestErrors = {}
  s.compatibleTestLatency = {}
  try {
    let cursor = 0
    const workers = Array.from(
      { length: Math.min(COMPATIBLE_TEST_CONCURRENCY, ids.length) },
      async () => {
        while (cursor < ids.length && pid === s.providerId) {
          await handleTestCompatibleModel(s, ids[cursor++])
        }
      }
    )
    await Promise.allSettled(workers)
  } finally {
    if (pid === s.providerId) s.compatibleTestAllRunning = false
  }
}

export function copyCompatibleModel(s: ProviderModelsState, modelId: string) {
  const level = s.resolveThinkingSuffix(modelId)
  void copyToClipboard(`${s.displayAlias()}/${modelId}${level ? `(${level})` : ''}`)
  s.copiedModelId = modelId
  setTimeout(() => (s.copiedModelId = null), 2000)
}

// The old import-all wrote every /models row at once; the panel stages them
// instead, so the operator filters and picks. "Import free only" keeps its
// meaning as the same fetch pre-filtered to free-tier ids.
export async function handleImportCompatibleModels(s: ProviderModelsState, freeOnly = false) {
  if (s.isImportingCompatibleModels) return
  const active = s.providerConnections.find((c) => c.isActive !== 0)
  if (!active) return
  s.isImportingCompatibleModels = true
  try {
    await openImportPreview(s, freeOnly)
  } finally {
    s.isImportingCompatibleModels = false
  }
}

// Live-catalog providers stage through the same panel: fetch first, add per
// chip. The per-model metadata (caps, context window, max output) travels
// with the add so a row keeps the limits the endpoint declared.
export async function handleImportLiveCatalogModels(s: ProviderModelsState) {
  if (s.isImportingLiveCatalogModels) return
  const active = s.providerConnections.find((c) => c.isActive !== 0)
  if (!active) {
    s.showAlert('Add an active connection first to fetch models.')
    return
  }
  s.isImportingLiveCatalogModels = true
  try {
    await openImportPreview(s, false)
  } finally {
    s.isImportingLiveCatalogModels = false
  }
}

// --- Feature: check latest models / accessibility / prune unusable ----------
