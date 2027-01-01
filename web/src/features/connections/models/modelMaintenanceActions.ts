// Model-list maintenance actions: check-latest, the bounded probe sweep,
// toolbar selection and batch test/disable/enable/delete, auto-disable
// dead models, and provider-direct sync. Extracted verbatim from
// ProviderModelsSection.svelte (F15).

import { api } from '../../../api/client'
import { showConfirmDialog } from '../../../shared/lib/alertDialog'
import { customModelKeyFor } from '../../../shared/lib/modelKindInference'
import { notifyCustomModelsChanged } from '../../../shared/lib/customModels'
import { refreshDeprecations } from '../../../shared/lib/modelDeprecations.svelte'
import { fetchProviderModelsData } from '../types'
import {
  formatCheckAllSummary,
  getBlockedModelIds,
  isProbeStale,
  latestLiveRequestOutcome,
} from '../modelCheckAll'
import { selectedVisibleIds, toggleSelectAll as toggleSelectAllModels } from '../modelListFilter'
import { inferModelKind } from '../../../shared/lib/modelKindInference'
import { COMPATIBLE_TEST_CONCURRENCY, type ProviderModelsState } from './modelSection.svelte'
import { handleTestCompatibleModel } from './compatibleModelActions'
import { isSyncedListProvider } from './syncMode'
import { exclusionAfterDelete } from './compatibleDelete'

export async function handleCheckLatestModels(s: ProviderModelsState) {
  if (s.isCheckingLatest) return
  // Captured up front: a provider switch mid-fetch invalidates the response.
  const pid = s.providerId
  const active = s.providerConnections.find((c) => c.isActive !== 0)
  if (!active) {
    s.showAlert('Add an active connection first to fetch models.')
    return
  }
  s.isCheckingLatest = true
  s.latestError = null
  s.latestModels = []
  try {
    const res = await api.getConnectionModels(active.id)
    if (pid !== s.providerId) return
    const known = new Set<string>([
      ...s.builtInModels.map((m) => m.id),
      ...s.providerCustomModels.map((m) => m.id),
    ])
    for (const m of res.models || []) {
      const item =
        typeof m === 'string'
          ? { id: m }
          : {
              id: (m.id || m.model || m.name || '') as string,
              name: (m.name || '') as string | undefined,
            }
      if (!item.id || known.has(item.id)) continue
      s.latestModels.push(item)
    }
    s.latestModels.sort((a, b) => a.id.localeCompare(b.id))
    if (s.latestModels.length === 0) {
      s.latestError = 'Catalog is up to date — no new models found.'
    }
  } catch (err) {
    if (pid !== s.providerId) return
    s.latestError = err instanceof Error ? err.message : 'Failed to fetch models'
  } finally {
    if (pid === s.providerId) s.isCheckingLatest = false
  }
}

export async function handleAddLatestModel(s: ProviderModelsState, id: string, name?: string) {
  try {
    await api.saveCustomModel(customModelKeyFor(s.storageAlias, id), {
      id,
      providerAlias: s.storageAlias,
      type: inferModelKind(id),
      ...(name ? { name } : {}),
    })
    s.latestModels = s.latestModels.filter((m) => m.id !== id)
    const modelsData = await fetchProviderModelsData(s.providerId, s.storageAlias)
    s.customModels = modelsData.customModels
    notifyCustomModelsChanged()
  } catch (err) {
    s.showAlert(`Failed to add model: ${err instanceof Error ? err.message : String(err)}`)
  }
}

// Bounded concurrency pool: each probe is a real chat completion that can
// take seconds, so running all of them at once would hammer the provider and
// the browser (a ~30-model provider fires 30 simultaneous fetches).
const TEST_CONCURRENCY = 6

// Latest real-request outcome for one row, or null. Provider matching
// tries the canonical provider id first (what resolveModel logs), then
// the storage alias for node-prefix rows — both exact, never fuzzy.
export function liveOutcomeFor(s: ProviderModelsState, modelId: string) {
  const byCanonical = latestLiveRequestOutcome(s.latestRequestDetails, s.providerId, modelId)
  if (byCanonical) return byCanonical
  return latestLiveRequestOutcome(s.latestRequestDetails, s.storageAlias, modelId)
}

export function isRowProbeStale(s: ProviderModelsState, modelId: string): boolean {
  return isProbeStale(liveOutcomeFor(s, modelId), s.modelTestAt[modelId])
}

// Runs ids through the bounded pool, then publishes the sweep summary. A
// run that outlives its provider panel publishes nothing: the verdicts it
// produced belong to a provider this panel no longer shows.
export async function runModelSweep(s: ProviderModelsState, ids: string[]) {
  const pid = s.providerId
  s.isCheckingAll = true
  s.checkAllProgress = { done: 0, total: ids.length }
  try {
    let cursor = 0
    const workers = Array.from({ length: Math.min(TEST_CONCURRENCY, ids.length) }, async () => {
      while (cursor < ids.length && pid === s.providerId) {
        const i = cursor++
        await s.testModel(ids[i], true)
        if (pid !== s.providerId) return
        s.checkAllProgress = { ...s.checkAllProgress, done: s.checkAllProgress.done + 1 }
      }
    })
    await Promise.allSettled(workers)
    if (pid !== s.providerId) return
    const summary = formatCheckAllSummary(s.modelTestStatuses)
    s.checkAllSummary = summary
    s.activeModelTestError = summary.message
    void s.refreshLatestRequestDetails()
  } finally {
    if (pid === s.providerId) s.isCheckingAll = false
  }
}

export async function handleCheckAllModels(s: ProviderModelsState) {
  if (s.isCheckingAll) return
  // Reset previous verdicts so the run is not confused with stale ones.
  // Only the full sweep clears them — a retry must keep the passed and
  // failed verdicts it is not re-testing.
  s.modelTestStatuses = {}
  s.modelTestErrors = {}
  s.modelTestAt = {}
  s.checkAllSummary = null
  // s.visibleModels, not s.allAvailableModels: the table below renders exactly
  // this list, so probing a disabled model produced a verdict no row could
  // show and spent an upstream request on a model the operator switched off.
  await runModelSweep(
    s,
    s.visibleModels.map((m) => m.id)
  )
}

// A blocked model was never asked anything, so re-testing only those is
// cheap. It reuses the same bounded pool: a serial loop would leave the
// button looking hung for as long as the cooldown, which is exactly the
// wait the operator is sitting through.
export async function handleRetryBlockedModels(s: ProviderModelsState) {
  if (s.isCheckingAll) return
  const blockedIds = getBlockedModelIds(s.modelTestStatuses)
  if (blockedIds.length === 0) return
  await runModelSweep(s, blockedIds)
}

// ── Batch actions over the toolbar selection ──
// Every handler re-reads the selection at call time and guards on the
// provider captured up front: a switch mid-batch must not write the old
// provider's ids into the new one's store.

export function toggleModelSelected(s: ProviderModelsState, modelId: string) {
  const next = new Set(s.selectedModelIds)
  if (next.has(modelId)) next.delete(modelId)
  else next.add(modelId)
  s.selectedModelIds = next
}

export function handleToolbarToggleAll(s: ProviderModelsState) {
  const next = toggleSelectAllModels(
    s.selectedModelIds,
    s.filteredRows,
    !s.currentSelection.allSelected
  )
  s.selectedModelIds = next
}

export function handleToolbarClearSelection(s: ProviderModelsState) {
  s.selectedModelIds = new Set()
}

// Compatible nodes probe at concurrency 2 (each probe is a real
// completion that spends account quota), so the batch reuses that
// ceiling rather than the registry sweep's 6.
export async function handleTestSelectedCompatibleModels(s: ProviderModelsState) {
  if (s.compatibleTestAllRunning) return
  const pid = s.providerId
  const ids = selectedVisibleIds(s.selectedModelIds, s.filteredRows)
  if (ids.length === 0) return
  s.compatibleTestAllRunning = true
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

// Test selected reuses the same bounded sweep as Check All, so the
// concurrency ceiling and the pid guard are the ones already reviewed.
export async function handleTestSelectedModels(s: ProviderModelsState) {
  if (s.isCheckingAll) return
  const ids = selectedVisibleIds(s.selectedModelIds, s.filteredRows)
  if (ids.length === 0) return
  await runModelSweep(s, ids)
}

export async function handleDisableSelectedModels(s: ProviderModelsState) {
  const pid = s.providerId
  const ids = selectedVisibleIds(s.selectedModelIds, s.filteredRows)
  if (ids.length === 0) return
  if (
    !(await showConfirmDialog(
      `Disable ${ids.length} selected model(s)? They stop appearing in this provider's model list.`,
      { title: 'Disable models', confirmLabel: 'Disable' }
    ))
  )
    return
  const updated = Array.from(new Set([...s.disabledModelIds, ...ids]))
  s.disabledModelIds = updated
  try {
    await api.saveDisabledModels(s.storageAlias, updated)
  } catch (err) {
    console.error('Failed to disable selected models:', err)
    if (pid === s.providerId) {
      const modelsData = await fetchProviderModelsData(s.providerId, s.storageAlias)
      s.disabledModelIds = modelsData.disabledModelIds
    }
  }
}

export async function handleEnableSelectedModels(s: ProviderModelsState) {
  const pid = s.providerId
  const ids = new Set(selectedVisibleIds(s.selectedModelIds, s.filteredRows))
  if (ids.size === 0) return
  const updated = s.disabledModelIds.filter((id) => !ids.has(id))
  s.disabledModelIds = updated
  try {
    await api.saveDisabledModels(s.storageAlias, updated)
  } catch (err) {
    console.error('Failed to enable selected models:', err)
    if (pid === s.providerId) {
      const modelsData = await fetchProviderModelsData(s.providerId, s.storageAlias)
      s.disabledModelIds = modelsData.disabledModelIds
    }
  }
}

/**
 * Disables every model whose last probe failed or whose account is in
 * cooldown, in one request.
 *
 * The verdicts are already on screen from the sweep that produced them, so
 * this sends only the failures — the server merges them into the stored
 * list, which is what keeps two open tabs from disabling each other's
 * models. "Blocked" counts as dead here: the account is parked and the model
 * cannot serve until the cooldown lifts, which is the same operator-visible
 * outcome as a failure. A model that was never probed is not included —
 * nobody has evidence about it.
 */
export async function handleAutoDisableDeadModels(s: ProviderModelsState) {
  const pid = s.providerId
  const deadIds = s.isCompatibleNode
    ? s.compatibleRows
        .filter((r) => {
          const status = s.compatibleTestResults[r.id]
          return status === 'error' || status === 'blocked'
        })
        .map((r) => r.id)
    : s.allAvailableModels
        .filter((m) => {
          const status = s.modelTestStatuses[m.id]
          return status === 'error' || status === 'blocked'
        })
        .map((m) => m.id)
  if (deadIds.length === 0) {
    s.showAlert(
      'No dead models — every model that was probed either passed or has not been tested yet.'
    )
    return
  }
  const preview = await api.autoDisableModels(s.storageAlias, deadIds, true).catch(() => null)
  const alreadyOff = preview?.alreadyDisabled.length ?? 0
  const willDisable = preview?.disabled.length ?? deadIds.length
  const parts = [`Disable ${willDisable} dead model(s)?`]
  if (alreadyOff > 0) parts.push(`${alreadyOff} already disabled.`)
  parts.push(
    'They stop appearing in /v1/models and every model picker, and leave the combos they were in.'
  )
  if (
    !(await showConfirmDialog(parts.join(' '), {
      title: 'Disable models',
      confirmLabel: 'Disable',
    }))
  )
    return

  try {
    const res = await api.autoDisableModels(s.storageAlias, deadIds)
    if (pid !== s.providerId) return
    const modelsData = await fetchProviderModelsData(s.providerId, s.storageAlias)
    s.disabledModelIds = modelsData.disabledModelIds
    s.customModels = modelsData.customModels
    notifyCustomModelsChanged()
    s.selectedModelIds = new Set()
    const summary = [`${res.disabled.length} disabled`]
    if (res.alreadyDisabled.length > 0) summary.push(`${res.alreadyDisabled.length} already off`)
    s.showAlert(`${summary.join(', ')}.`)
  } catch (err) {
    s.showAlert(`Auto-disable failed: ${err instanceof Error ? err.message : String(err)}`)
  }
}

/**
 * Delete selected: custom models are removed from the store, registry
 * models are static and get disabled instead (the existing single-row
 * rule), and compatible legacy aliases lose their alias. One confirm for
 * the whole batch — the per-row confirm would be N dialogs.
 */
export async function handleDeleteSelectedModels(s: ProviderModelsState) {
  if (s.isCheckingAll) return
  const pid = s.providerId
  const rows = s.filteredRows.filter((r) => s.selectedModelIds.has(r.id))
  if (rows.length === 0) return
  const customCount = rows.filter((r) => r.source === 'custom' || r.source === 'legacyAlias').length
  const registryCount = rows.length - customCount
  const parts = [`Delete ${rows.length} selected model(s)?`]
  if (customCount > 0)
    parts.push(`${customCount} custom/imported model(s) are removed permanently.`)
  if (registryCount > 0)
    parts.push(
      `${registryCount} registry/synced model(s) will be removed via a persistent exclusion (hidden from /v1/models, survives resync).`
    )
  if (
    !(await showConfirmDialog(parts.join(' '), {
      title: 'Delete models',
      confirmLabel: 'Delete',
      destructive: true,
    }))
  )
    return

  let deleted = 0
  const deletedIds: string[] = []
  let disabledOnly = 0
  const failures: string[] = []
  for (const row of rows) {
    try {
      if (row.source === 'registry' || row.source === 'synced') {
        const updated = exclusionAfterDelete(s.disabledModelIds, row.id)
        await api.saveDisabledModels(s.storageAlias, updated)
        s.disabledModelIds = updated
        disabledOnly++
      } else if (row.source === 'legacyAlias') {
        const match = s.compatibleRows.find((r) => r.id === row.id)
        if (match?.alias) await api.deleteModelAlias(match.alias)
        else await api.deleteCustomModel(customModelKeyFor(s.storageAlias, row.id, match?.kind))
        deleted++
        deletedIds.push(row.id)
      } else {
        const stored =
          s.compatibleRows.find((r) => r.id === row.id)?.kind ??
          s.providerCustomModels.find((m) => m.id === row.id)?.type
        await api.deleteCustomModel(customModelKeyFor(s.storageAlias, row.id, stored))
        deleted++
        deletedIds.push(row.id)
      }
    } catch (err) {
      failures.push(`${row.id}: ${err instanceof Error ? err.message : String(err)}`)
    }
  }
  if (pid !== s.providerId) return
  await s
    .pruneDeletedFromDisabled(deletedIds)
    .catch((err) => console.error('prune disabled failed:', err))
  if (pid !== s.providerId) return
  notifyCustomModelsChanged()
  s.selectedModelIds = new Set()
  const summary = [`${deleted} deleted`]
  if (disabledOnly > 0) summary.push(`${disabledOnly} removed (excluded)`)
  if (failures.length > 0) summary.push(`${failures.length} failed`)
  s.showAlert(`${summary.join(', ')}.${failures.length > 0 ? `\n\n${failures.join('\n')}` : ''}`)
}

/**
 * Provider-direct sync (U2): re-reads this provider's own /models
 * listing (free models only), replaces the served list wholesale,
 * clears the Deprecated mark from models back in the listing, and
 * prunes/replaces dead entries. A failed sync keeps the last good
 * list. Only the Zen/Kilo lanes sync this way.
 */
export async function handleSyncModelDeprecations(s: ProviderModelsState, freeOnly?: boolean) {
  if (s.isSyncingModels) return
  const pid = s.providerId
  s.isSyncingModels = true
  s.syncStartedAt = Date.now()
  const abort = new AbortController()
  s.syncAbort = abort
  // Client bound: server onboard/sync is deadline-bounded,
  // but the spinner must never outlive 25s regardless.
  const timer = setTimeout(() => abort.abort(), 25_000)
  try {
    const res = await api.syncProviderModels(s.providerId, freeOnly, abort.signal)
    if (pid !== s.providerId) return
    await refreshDeprecations()
    await s.reloadDeprecations()
    // The synced list is the rendered list for lanes and built-in
    // API-key providers: reload it in place, no page refresh.
    await s.loadModels()
    if (pid !== s.providerId) return
    // res.synced/res.failed count provider lanes (this page syncs
    // one), res.revived counts cleared Deprecated marks. The API
    // returns no model or prune counts, so the text claims none.
    const modeText =
      freeOnly === true
        ? 'free models only'
        : freeOnly === false || !s.isSyncedLane
          ? 'all latest models'
          : 'free models only'
    const headline =
      res.synced > 0 && res.failed === 0
        ? `Model list updated from the provider's own listing (${modeText}). Models no longer listed were removed; dead entries were pruned or replaced.`
        : res.synced > 0
          ? `Partial sync: ${res.synced} provider listing${res.synced === 1 ? '' : 's'} updated, ${res.failed} failed. Failed providers keep their last good list.`
          : 'Model sync failed. The last good list was kept.'
    const revived =
      res.revived > 0
        ? `\n\n${res.revived} previously Deprecated ${res.revived === 1 ? 'model is' : 'models are'} in the listing again; the Deprecated mark was cleared.`
        : ''
    const failure = res.failed > 0 && res.lastError ? `\n\nLast error: ${res.lastError}` : ''
    const planLimited =
      freeOnly === false && s.syncMeta?.planLimited
        ? '\n\nPlan-limited: upstream returned only free-plan models for this account, so sync-all matches the free list. Paid models (e.g. Opus) need a paid plan.'
        : ''
    s.showAlert(`${headline}${revived}${failure}${planLimited}`, 'Model sync')
  } catch (err) {
    if (abort.signal.aborted) {
      s.showAlert(
        'Model sync cancelled or timed out after 25s. The last good list was kept; retry shortly (upstream may be rate-limiting).',
        'Model sync'
      )
      return
    }
    const syncable =
      s.isSyncedLane ||
      s.isBuiltinSync ||
      isSyncedListProvider(s.providerId) ||
      s.isCompatibleNode ||
      s.providerId.startsWith('openai-compatible-')
    s.showAlert(
      syncable
        ? `Model sync failed; the last good list was kept.\n\n${err instanceof Error ? err.message : String(err)}`
        : 'Provider-direct model sync is not available for this provider. Its model list was not changed.',
      'Model sync'
    )
  } finally {
    clearTimeout(timer)
    if (s.syncAbort === abort) s.syncAbort = null
    if (pid === s.providerId) s.isSyncingModels = false
  }
}
