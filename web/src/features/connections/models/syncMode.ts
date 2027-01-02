// Built-in API-key providers (Google Gemini, TokenHarbor) sync their
// model list from the provider's own /models listing, like the
// Zen/Kilo lanes — but with an operator-chosen mode: all latest
// models, or free models only. The static registry list is only the
// pre-first-sync fallback; once a sync lands, the synced list is the
// truth (a free-only sync must not resurrect static paid/:free ids
// the provider no longer lists).

// Providers whose sync menu offers the all/free-only choice.
// Cloudflare's curated set is free-allocation (paid=false), so
// both modes work; GLM (plan-paid) and Ollama (plan) would
// always fail a free-only sync, so they keep one Sync button.
export const BUILTIN_SYNC_PROVIDERS = [
  'gemini',
  'tokenharbor',
  'kiro',
  'antigravity-cli',
  'antigravity',
  'cf',
] as const

// Providers whose rendered model list is the server-synced
// list (Harry 2026-12-31: cf/glm/ollama synced server-side
// but the page never loaded it, so sync looked like a no-op
// and thinking caps keyed to synced ids never matched).
export const SYNCED_LIST_PROVIDERS = [
  ...BUILTIN_SYNC_PROVIDERS,
  'glm',
  'ollama',
  'ollama-local',
  // MiniMax Code CN/Global: server syncs per account
  // (paid list, so no free-only menu — one Sync button
  // like GLM/Ollama); without this the page never loaded
  // the synced list and Sync Models looked like a no-op.
  'minimax-code',
  'minimax-code-global',
  // Qoder sites: COSY-signed catalogue syncs per account;
  // without this the page never loaded the synced list.
  'qoder',
  'qoder-cn',
  'qoder-team',
  // WorkBuddy: per-account /v3/config catalogue syncs
  // server-side (paid list, one Sync button); without
  // this the page never loaded the synced list and Sync
  // Models looked like a no-op (device).
  'workbuddy',
  // OVHcloud AI free lane: server syncs /models per
  // connection (seeded fallback); without this the page
  // never loaded the synced list and Sync showed no models.
  'ovh',
] as const

/**
 * Built-in providers materialized as internal nodes
 * (gemini/tokenharbor) render only in their category
 * section — never as Custom Providers duplicates
 * (Harry 2026-12-29). Node prefix is the catalog id,
 * a reserved prefix user nodes cannot claim.
 */
export const BUILTIN_INTERNAL_NODE_PREFIXES = [
  'gemini',
  'tokenharbor',
  'kiro',
  'antigravity-cli',
  'antigravity',
  'cf',
  'glm',
  'ollama',
  'ollama-local',
  'openai',
  'anthropic',
  'openrouter',
  // OVHcloud AI materializes as openai-compatible-chat-ovh;
  // free-section card is the only display, never a Custom
  // Providers duplicate.
  'ovh',
] as const

export function isBuiltinInternalNode(node: { prefix?: string }): boolean {
  return (BUILTIN_INTERNAL_NODE_PREFIXES as readonly string[]).includes(node.prefix ?? '')
}

export function isBuiltinSyncProvider(providerId: string): boolean {
  return (BUILTIN_SYNC_PROVIDERS as readonly string[]).includes(providerId)
}

export function isSyncedListProvider(providerId: string): boolean {
  return (SYNCED_LIST_PROVIDERS as readonly string[]).includes(providerId)
}

/**
 * Custom compatible node id (`openai-compatible-chat-…`,
 * `anthropic-compatible-…`, `custom-embedding-…`): the
 * server auto-syncs its /models like every other lane
 * (on connection create/enable/edit + due loop), so its
 * page renders the synced list + meta the same way.
 * Without this the page showed only manually added rows
 * and auto-sync looked like it never happened.
 */
export function isCustomNodeId(providerId: string): boolean {
  return (
    providerId.startsWith('openai-compatible-') ||
    providerId.startsWith('anthropic-compatible-') ||
    providerId.startsWith('custom-embedding-')
  )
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
  if (isSyncedListProvider(providerId) && syncedModels.length > 0) {
    return syncedModels
  }
  return staticModels
}

/** Free evidence for one row: server flag, else the `:free` suffix. */
export function isFreeModelRow(row: { id: string; free?: boolean }): boolean {
  return row.free === true || row.id.endsWith(':free')
}

export interface SyncMeta {
  synced?: boolean
  freeOnly?: boolean
  lastSyncedAt?: string | null
  modelCount?: number
  planLimited?: boolean
  lastError?: string
  /** Per-connection sync truth (OAuth multi-account union). */
  connections?: Record<string, Omit<SyncMeta, 'connections'>>
}

/**
 * One-line sync truth under the model list. A sync-all whose
 * upstream listing is plan-scoped (Kiro free plan returns only
 * free-plan models) must say plan-limited + when it synced,
 * not silently show the same list as free-only.
 */
export function syncMetaLine(providerId: string, meta: SyncMeta | null | undefined): string | null {
  if (!meta || !(isSyncedListProvider(providerId) || isCustomNodeId(providerId))) return null
  if (!meta.synced)
    return isCustomNodeId(providerId)
      ? 'Not synced yet — models sync automatically from the endpoint /models once a connection is active. Use Sync models to fetch now.'
      : 'Not synced yet — showing the built-in list. Use Sync all latest models.'
  const when = meta.lastSyncedAt ? new Date(meta.lastSyncedAt).toLocaleString() : 'unknown time'
  const mode = meta.freeOnly ? 'free models only' : 'all latest models'
  const count = typeof meta.modelCount === 'number' ? ` · ${meta.modelCount} models` : ''
  const scopedLimited = Object.values(meta.connections ?? {}).filter(
    (conn) => conn.planLimited
  ).length
  const plan = meta.planLimited
    ? ' · Plan-limited: upstream returned only free-plan models for this account, so sync-all matches the free list.'
    : scopedLimited > 0
      ? ` · ${scopedLimited} connection${scopedLimited === 1 ? '' : 's'} plan-limited (free-plan listing); paid models come from the other connection(s).`
      : ''
  return `Last synced ${when} (${mode})${count}.${plan}`
}
