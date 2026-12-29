// Built-in API-key providers (Google Gemini, TokenHarbor) sync their
// model list from the provider's own /models listing, like the
// Zen/Kilo lanes — but with an operator-chosen mode: all latest
// models, or free models only. The static registry list is only the
// pre-first-sync fallback; once a sync lands, the synced list is the
// truth (a free-only sync must not resurrect static paid/:free ids
// the provider no longer lists).

export const BUILTIN_SYNC_PROVIDERS = ['gemini', 'tokenharbor', 'kiro', 'antigravity'] as const

/**
 * Built-in providers materialized as internal nodes
 * (gemini/tokenharbor) render only in their category
 * section — never as Custom Providers duplicates
 * (Harry 2026-12-29). Node prefix is the catalog id,
 * a reserved prefix user nodes cannot claim.
 */
export const BUILTIN_INTERNAL_NODE_PREFIXES = ['gemini', 'tokenharbor', 'kiro', 'antigravity'] as const

export function isBuiltinInternalNode(node: { prefix?: string }): boolean {
  return (BUILTIN_INTERNAL_NODE_PREFIXES as readonly string[]).includes(node.prefix ?? '')
}

export function isBuiltinSyncProvider(providerId: string): boolean {
  return (BUILTIN_SYNC_PROVIDERS as readonly string[]).includes(providerId)
}

export interface SyncedModelRow {
  id: string
  name?: string
  free?: boolean
}

/** Built-in rows to render: synced list once present, else static. */
export function builtinModelsFor<T extends { id: string }>(
  providerId: string,
  syncedModels: SyncedModelRow[],
  staticModels: T[]
): Array<T | SyncedModelRow> {
  if (isBuiltinSyncProvider(providerId) && syncedModels.length > 0) {
    return syncedModels
  }
  return staticModels
}

/** Free evidence for one row: server flag, else the `:free` suffix. */
export function isFreeModelRow(row: { id: string; free?: boolean }): boolean {
  return row.free === true || row.id.endsWith(':free')
}
