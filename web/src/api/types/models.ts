/** Resolved server-side capabilities for one catalog model. */
export interface ModelCaps {
  vision: boolean
  search: boolean
  reasoning: boolean
  /** Uncensored / unrestricted — accepts prompts a filtered model refuses. */
  jailbreak: boolean
  contextWindow: number
  maxOutput: number
  /** Selectable thinking levels, or empty for a model without reasoning. */
  thinkingLevels: string[]
  free?: boolean
}

/** One model row on the Models page. */
export interface ModelInventoryEntry {
  id: string
  name?: string
  custom?: boolean
  disabled: boolean
}

/**
 * One provider group on the Models page. `provider` is the storage alias the
 * disabledModels list is written under — the same key the provider detail page
 * uses, so both surfaces edit one list.
 */
/**
 * Provider-direct model sync state for one lane (U2): the
 * served list's source — synced from the provider's own
 * /models, stale last-good, static pre-first-sync fallback,
 * or disabled — plus last sync and named error.
 */
export interface ModelSyncLane {
  provider: string
  enabled: boolean
  autoSync: boolean
  source: 'synced' | 'stale' | 'static' | 'disabled' | (string & {})
  stale: boolean
  modelCount: number
  syncedCount: number
  syncedAt?: string
  ageSeconds?: number
  lastError?: string
}

/** Whole-router model sync state (catalogState shape). */
export interface ModelSyncState {
  running: boolean
  syncing?: string[]
  modelCount: number
  autoSync: boolean
  intervalMinutes: number
  providers: Record<string, ModelSyncLane>
  lastSync?: string
  lastError?: string
}

export interface ModelInventoryProvider {
  provider: string
  id: string
  /** Provider-direct sync state; absent for the combos group. */
  sync?: ModelSyncLane
  /** "combos" for the synthetic combo group; absent for a provider group. */
  kind?: 'combos' | (string & {})
  label?: string
  connected: boolean
  active: boolean
  models: ModelInventoryEntry[]
}

/** Pre-flight verdict from GET /api/models/route-check. */
export interface ModelRouteCheck {
  routable: boolean
  provider?: string
  reason?: 'no_active_connection' | 'unresolved' | (string & {})
}

/**
 * A model the gateway has confirmed is gone upstream.
 *
 * `status` is "gone" when a live request drew an HTTP 410 naming the model,
 * "retired" when a catalogue sync found it absent from a complete list, and
 * "cooldown" when a live failure marked it temporarily unavailable for a
 * fixed window (5 minutes). A cooldown is transient: it never overwrites a
 * permanent "gone" or "retired" record, and it lapses on its own.
 */
export interface ModelDeprecation {
  provider: string
  model: string
  status: 'gone' | 'retired' | 'cooldown' | ''
  message?: string
  /** The upstream's own replacement, when it named one. */
  successor?: string
  detectedAt?: string
  /** RFC3339 UTC. Only set for status "cooldown"; the badge lapses after it. */
  cooldownUntil?: string
}

/** Deprecations keyed "<provider>/<model>" — the same key a combo entry uses. */
export type ModelDeprecationMap = Record<string, ModelDeprecation>
