// Delete semantics for compatible-node rows. A synced row has no
// manual record to remove: deleting it writes a persistent
// disabledModels exclusion, which the server consults for
// /v1/models and which survives resync (the prune keeps live
// synced ids). A manual row whose id is also synced needs both,
// or the synced row resurrects after the manual delete.

export interface CompatibleDeletePlan {
  deleteManual: boolean
  excludeSynced: boolean
}

export function compatibleDeletePlan(
  row: { id: string; source: string },
  syncedIds: readonly string[]
): CompatibleDeletePlan {
  const synced = row.source === 'synced' || syncedIds.includes(row.id)
  return {
    deleteManual: row.source === 'custom',
    excludeSynced: synced,
  }
}

export function exclusionAfterDelete(disabledIds: readonly string[], modelId: string): string[] {
  return disabledIds.includes(modelId) ? [...disabledIds] : [...disabledIds, modelId]
}

/** Batch-delete prune: drop exclusions for manual-only deletes,
 * keep the ones still excluding a synced row. */
export function pruneDeletedExclusions(
  disabledIds: readonly string[],
  deletedIds: readonly string[],
  syncedIds: readonly string[]
): string[] {
  return disabledIds.filter((id) => !deletedIds.includes(id) || syncedIds.includes(id))
}
