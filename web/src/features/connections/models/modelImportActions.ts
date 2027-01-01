// Import-preview staging actions: fetch a connection's /models into the
// staging panel, add/remove chips (single and bulk), probe staged models.
// Extracted verbatim from ProviderModelsSection.svelte (F15); state lives
// in ProviderModelsState, these functions are its import-preview verbs.

import { api } from '../../../api/client'
import { showConfirmDialog } from '../../../shared/lib/alertDialog'
import { inferModelKind, customModelKeyFor } from '../../../shared/lib/modelKindInference'
import { notifyCustomModelsChanged } from '../../../shared/lib/customModels'
import { parseModelTestVerdict } from '../modelCheckAll'
import { COMPATIBLE_TEST_CONCURRENCY, type ProviderModelsState } from './modelSection.svelte'

export function closeImportPreview(s: ProviderModelsState) {
  s.showImportPreview = false
  s.importPreviewSearch = ''
  s.importPreviewModels = []
  s.importPreviewTestStatuses = {}
  s.importPreviewTestErrors = {}
  s.importPreviewTestLatency = {}
  s.isImportPreviewTesting = false
}

export async function openImportPreview(s: ProviderModelsState, freeOnly = false) {
  if (s.isImportPreviewLoading) return
  const active = s.providerConnections.find((c) => c.isActive !== 0)
  if (!active) return
  // Open first, fill second. The panel appears on the click, showing its
  // loading state, instead of the button sitting inert for the length of an
  // upstream fetch (2.6 s for a 460-model catalogue). s.isImportPreviewLoading
  // drives that state, and the fetch below replaces it with chips.
  s.isImportPreviewLoading = true
  s.showImportPreview = true
  try {
    const res = await api.getConnectionModels(active.id)
    const models = res.models || []
    if (models.length === 0) {
      closeImportPreview(s)
      s.showAlert('No models returned from /models.')
      return
    }
    const list: typeof s.importPreviewModels = []
    for (const m of models) {
      const modelId = typeof m === 'string' ? m : m.id || m.name || m.model || ''
      if (!modelId) continue
      const providerFree = typeof m === 'object' && m !== null && 'isFree' in m && m.isFree === true
      if (freeOnly && !isFreeTierModelId(modelId) && !providerFree) continue
      let caps =
        typeof m === 'object' && m !== null && 'capabilities' in m && m.capabilities
          ? { ...(m.capabilities as { vision?: boolean; reasoning?: boolean; free?: boolean }) }
          : undefined
      // Qoder does not suffix free models with "-free"; its catalog carries
      // an is_free flag instead. Carry it into caps so the staged add writes
      // the flag /api/models/caps uses for the Free badge.
      if (providerFree) {
        if (caps) caps.free = true
        else caps = { free: true }
      }
      const obj = typeof m === 'object' && m !== null ? m : ({} as Record<string, unknown>)
      // Bake only listing-declared limits into the manual
      // row: resolved values include the 128k/4k defaults,
      // and storing those as a declaration froze wrong caps
      // (128k ctx · 786k out) over later sync recognition.
      const ctxLen =
        typeof obj.declaredContextWindow === 'number' ? obj.declaredContextWindow : undefined
      const maxOut = typeof obj.declaredMaxOutput === 'number' ? obj.declaredMaxOutput : undefined
      list.push({
        id: modelId,
        contextWindow: ctxLen || undefined,
        maxOutput: maxOut || undefined,
        ...(caps ? { caps } : {}),
      })
    }
    list.sort((a, b) => a.id.localeCompare(b.id, undefined, { sensitivity: 'base' }))
    s.importPreviewModels = list
  } catch (err) {
    closeImportPreview(s)
    s.showAlert(err instanceof Error ? err.message : 'Failed to fetch models')
  } finally {
    s.isImportPreviewLoading = false
  }
}

// A chip add writes the same row the old import-all path wrote: the kind is
// inferred from the id, and the endpoint-reported limits travel with it so
// /v1/models keeps publishing them after the row outlives the panel.
export async function handlePreviewAdd(s: ProviderModelsState, modelId: string) {
  const meta = s.importPreviewModels.find((m) => m.id === modelId)
  try {
    await api.saveCustomModel(customModelKeyFor(s.storageAlias, modelId), {
      id: modelId,
      providerAlias: s.storageAlias,
      type: inferModelKind(modelId),
      ...(meta?.caps ? { caps: meta.caps } : {}),
      ...(meta?.contextWindow ? { contextWindow: meta.contextWindow } : {}),
      ...(meta?.maxOutput ? { maxOutput: meta.maxOutput } : {}),
    })
    await s.refreshCompatibleModels()
    notifyCustomModelsChanged()
  } catch (err) {
    s.showAlert(err instanceof Error ? err.message : 'Failed to add model')
  }
}

export async function handlePreviewRemove(s: ProviderModelsState, modelId: string) {
  const row = s.compatibleRows.find((r) => r.id === modelId)
  try {
    if (row?.source === 'legacyAlias' && row.alias) {
      await api.deleteModelAlias(row.alias)
    } else {
      await api.deleteCustomModel(customModelKeyFor(s.storageAlias, modelId, row?.kind))
      await s.pruneDeletedFromDisabled([modelId])
    }
    await s.refreshCompatibleModels()
    notifyCustomModelsChanged()
  } catch (err) {
    s.showAlert(`Failed to remove model: ${err instanceof Error ? err.message : String(err)}`)
  }
}

// Bulk add for the filtered set: one request for the whole list so a refused
// id cannot stop the ones after it, and the response names what landed. Each
// entry carries the same caps and limits a single chip add forwards, or the
// bulk path would store rows the rest of the gateway cannot size while the
// one-by-one path sized them correctly.
export async function handlePreviewAddAll(s: ProviderModelsState, modelIds: string[]) {
  if (s.isImportPreviewLoading || modelIds.length === 0) return
  s.isImportPreviewLoading = true
  try {
    const byId = new Map(s.importPreviewModels.map((m) => [m.id, m]))
    const out = await api.saveCustomModelsBulk({
      providerAlias: s.storageAlias,
      models: modelIds.map((id) => {
        const meta = byId.get(id)
        return {
          id,
          type: inferModelKind(id),
          ...(meta?.caps?.vision ? { vision: true } : {}),
          ...(meta?.caps?.reasoning ? { reasoning: true } : {}),
          ...(meta?.contextWindow ? { contextWindow: meta.contextWindow } : {}),
          ...(meta?.maxOutput ? { maxOutput: meta.maxOutput } : {}),
        }
      }),
    })
    await s.refreshCompatibleModels()
    notifyCustomModelsChanged()
    if (out.skipped.length > 0) {
      s.showAlert(
        `Added ${out.added.length} of ${modelIds.length}.\n\nNot added:\n` +
          out.skipped.map((skip) => `${skip.id} — ${skip.reason}`).join('\n')
      )
    }
  } catch (err) {
    s.showAlert(err instanceof Error ? err.message : 'Failed to add models')
  } finally {
    s.isImportPreviewLoading = false
  }
}

// Bulk remove for the filtered set. Each id is its own row (or legacy alias),
// so the deletes are collected and reported together rather than aborting on
// the first failure.
export async function handlePreviewRemoveAll(s: ProviderModelsState, modelIds: string[]) {
  if (s.isImportPreviewLoading || modelIds.length === 0) return
  if (
    !(await showConfirmDialog(
      `Remove ${modelIds.length} model(s) from ${s.displayAlias()}? This cannot be undone.`,
      { title: 'Remove models', confirmLabel: 'Remove', destructive: true }
    ))
  )
    return
  s.isImportPreviewLoading = true
  const failures: string[] = []
  try {
    for (const id of modelIds) {
      const row = s.compatibleRows.find((r) => r.id === id)
      try {
        if (row?.source === 'legacyAlias' && row.alias) {
          await api.deleteModelAlias(row.alias)
        } else {
          await api.deleteCustomModel(customModelKeyFor(s.storageAlias, id, row?.kind))
        }
      } catch (err) {
        failures.push(`${id} — ${err instanceof Error ? err.message : String(err)}`)
      }
    }
    await s.pruneDeletedFromDisabled(
      s.compatibleRows
        .filter((r) => r.source === 'custom' && modelIds.includes(r.id))
        .map((r) => r.id)
    )
    await s.refreshCompatibleModels()
    notifyCustomModelsChanged()
    if (failures.length > 0) {
      s.showAlert(
        `Removed ${modelIds.length - failures.length} of ${modelIds.length}.\n\nNot removed:\n` +
          failures.join('\n')
      )
    }
  } finally {
    s.isImportPreviewLoading = false
  }
}

// Batch probe for the panel's selection. Bounded like Test all
// (COMPATIBLE_TEST_CONCURRENCY): each probe is a real completion that
// consumes account quota, so this does not fan out per selected chip.
export async function handlePreviewTestSelected(s: ProviderModelsState, modelIds: string[]) {
  if (s.isImportPreviewTesting || modelIds.length === 0) return
  const pid = s.providerId
  s.isImportPreviewTesting = true
  try {
    let cursor = 0
    const workers = Array.from(
      { length: Math.min(COMPATIBLE_TEST_CONCURRENCY, modelIds.length) },
      async () => {
        while (cursor < modelIds.length && pid === s.providerId) {
          await handlePreviewTest(s, modelIds[cursor++])
        }
      }
    )
    await Promise.allSettled(workers)
  } finally {
    if (pid === s.providerId) s.isImportPreviewTesting = false
  }
}

// Same probe as the row-level Test button, but the verdict is stored in the
// panel's own maps so it survives a chip moving between state A and B.
export async function handlePreviewTest(s: ProviderModelsState, modelId: string) {
  if (s.importPreviewTestStatuses[modelId] === 'testing') return
  const pid = s.providerId
  s.importPreviewTestStatuses[modelId] = 'testing'
  s.importPreviewTestErrors[modelId] = null
  try {
    const res = await api.testModel(`${s.storageAlias}/${modelId}`)
    if (pid !== s.providerId) return
    if (res.latencyMs !== undefined) s.importPreviewTestLatency[modelId] = res.latencyMs
    const verdict = parseModelTestVerdict(res)
    s.importPreviewTestStatuses[modelId] = verdict.status
    s.importPreviewTestErrors[modelId] = verdict.error
  } catch (err) {
    if (pid !== s.providerId) return
    s.importPreviewTestStatuses[modelId] = 'error'
    s.importPreviewTestErrors[modelId] = err instanceof Error ? err.message : 'Model test failed'
  }
}

// After an edit the pinned fields outrank detection, so the row's capability
// chips are now stale. One read of the provider's capability map refreshes
// every row on this view, which is cheaper than a per-model endpoint and is

// Mirrors providers.IsFreeTierModel (internal/providers/registry_models.go).
function isFreeTierModelId(id: string): boolean {
  return id.endsWith(':free') || id.endsWith('/free') || id.endsWith('-free')
}
