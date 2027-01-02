import { api, getAuthHeaders, type ProviderConnection } from '../../api/client'
import { parseCustomModelsResponse, parseDisabledModelsMap } from '../../shared/lib/customModels'
import { getModelCaps, getModelKind, PROVIDER_ID_TO_ALIAS } from '../../shared/lib/models'
import {
  PROVIDER_CATALOG,
  PROVIDER_CATALOG_MAP,
  type ProviderCatalogItem,
} from '../../shared/lib/providers'
import { isBannedConnection } from '../../shared/lib/ban'

export { getIconPath } from '../../shared/lib/providerIcons'

export const MEDIA_KINDS: Record<string, true> = {
  image: true,
  tts: true,
  stt: true,
  embedding: true,
  video: true,
}

/**
 * The prefix a provider's model ids are published under.
 *
 * A registered provider publishes the prefix the gateway serves it under
 * ("oc" for opencode, "cmc" for commandcode); a compatible node publishes the
 * prefix the operator chose for it. Upstream resolves this the same way
 * (providers/[id]/page.js:217): `isCompatible ? (providerNode?.prefix ||
 * providerId) : providerAlias`.
 *
 * Returning the provider's internal id instead published "opencode/<model>"
 * where the gateway serves "oc/<model>", so a copied model id did not resolve
 * at the router. The published prefix is what /v1/models serves, so it is
 * what a copied id has to be.
 */
export function providerDisplayPrefix(
  providerId: string,
  node?: { prefix?: string },
  publishedPrefix?: string
): string {
  if (node) return node.prefix || providerId
  // Legacy published prefix heals to canonical `agy`.
  const published =
    publishedPrefix === 'ag' || publishedPrefix === 'antigravity' ? 'agy' : publishedPrefix
  return published || PROVIDER_ID_TO_ALIAS[providerId] || providerId
}

export function isChatModel(m: unknown): boolean {
  const kind = getModelKind(m)
  if (!kind || kind === 'llm' || kind === 'chat') {
    const obj = typeof m === 'object' && m !== null ? (m as { kind?: string; type?: string }) : null
    return !(obj?.kind && MEDIA_KINDS[obj.kind]) && !(obj?.type && MEDIA_KINDS[obj.type])
  }
  return false
}

export interface ProviderStats {
  total: number
  connected: number
  errorCount: number
  allDisabled: boolean
  latestError?: string | null
  connections: ProviderConnection[]
}

export interface ModelItem {
  id: string
  name?: string
  isCustom?: boolean
  caps: { vision: boolean; reasoning: boolean }
  kind?: string
}

export interface CustomModelData {
  id: string
  name?: string
  providerAlias?: string
  type?: string
  /** Capability flags saved from the Add Custom Model modal (upstream parity). */
  caps?: { vision?: boolean; reasoning?: boolean; jailbreak?: boolean; free?: boolean }
  contextWindow?: number
  maxOutput?: number
  extraBody?: unknown
}

// Provider initials badge, used when a provider has no shipped PNG. The
// catalog already carries a brand colour for every entry, so the badge is drawn
// in the provider's own colour rather than a neutral grey — the tile reads as
// intentional instead of as a failed image load.
export function getProviderGlyph(id?: string | null): {
  name: string
  color: string
  initials: string
} {
  const clean = id?.trim()
  const entry = clean
    ? (PROVIDER_CATALOG_MAP.get(clean) ?? PROVIDER_CATALOG.find((p) => p.alias === clean))
    : undefined
  const name = entry?.name ?? clean ?? 'OpenAI'
  // Take the initials of the leading words, so "B.AI" reads "BA" rather than
  // collapsing to a single letter, and "Dahl Inference" reads "DI".
  const words = name.split(/[\s._/-]+/).filter(Boolean)
  const initials = (
    words.length > 1 ? words[0][0] + words[1][0] : (words[0]?.slice(0, 2) ?? '?')
  ).toUpperCase()
  return { name, color: entry?.color ?? '#6B7280', initials }
}

export function getProviderStats(
  connections: ProviderConnection[],
  providerId: string,
  authTypes?: string[]
): ProviderStats {
  // Legacy Antigravity rows count under the canonical id (and back).
  const canonical = (id: string) =>
    id === 'antigravity' || id === 'ag' || id === 'agy' ? 'antigravity-cli' : id
  const list = connections.filter((c) => {
    if (canonical(c.provider) !== canonical(providerId)) return false
    if (authTypes && authTypes.length > 0) {
      return authTypes.includes(c.authType)
    }
    return true
  })

  const total = list.length
  const isConnConnected = (c: ProviderConnection) =>
    c.isActive === 1 &&
    (c.testStatus === 'active' ||
      c.testStatus === 'passed' ||
      (c.testStatus !== 'error' && c.testStatus !== 'failed' && !c.lastError))

  const connected = list.filter(isConnConnected).length
  const errorCount = list.filter(isConnectionError).length
  const allDisabled = total > 0 && list.every((c) => c.isActive === 0)
  const latestError = list.find(isConnectionError)?.lastError

  return { total, connected, errorCount, allDisabled, latestError, connections: list }
}

export type ConnectionTab = 'active' | 'disabled' | 'error' | 'banned'

/** Tab partition: every connection in exactly one tab.
 * Disabled (toggle off) is its own tab — it must never
 * count or render under Active (device: Kiro account #2
 * off, badge active, header Active 2). Banned wins over
 * disabled; disabled wins over error. */
export function partitionConnections(connections: ProviderConnection[]): {
  active: ProviderConnection[]
  disabled: ProviderConnection[]
  error: ProviderConnection[]
  banned: ProviderConnection[]
} {
  const parts = {
    active: [] as ProviderConnection[],
    disabled: [] as ProviderConnection[],
    error: [] as ProviderConnection[],
    banned: [] as ProviderConnection[],
  }
  for (const c of connections) {
    if (isBannedConnection(c)) parts.banned.push(c)
    else if (c.isActive === 0) parts.disabled.push(c)
    else if (isConnectionError(c)) parts.error.push(c)
    else parts.active.push(c)
  }
  return parts
}

/** A connection is an error when it has a failed/errored persisted state, but a
 * banned connection is never an error — it belongs to the Banned tab instead. */
export function isConnectionError(c: ProviderConnection): boolean {
  if (isBannedConnection(c)) return false
  if (c.isActive === 0) return false
  return (
    c.testStatus === 'error' ||
    c.testStatus === 'failed' ||
    (c.testStatus !== 'active' && c.testStatus !== 'passed' && !!c.lastError)
  )
}

// providerAuthTypes returns the stored authType values a provider's card has to
// count, given the types its section is about.
//
// The card used to be handed one fixed list per section — ['apikey','api_key']
// for the providers the API Key section renders — and a credential stored under
// any other type was therefore counted as none. A browser-login provider is the
// case that made it visible: its add modal derives 'cookie' from the catalog's
// webCookie category, so `deepseek-web` held a live connection while its tile
// read "No connections" and the detail page listed it. The types the catalog
// declares are added to the section's list rather than replacing it, so this can
// only widen what a card counts — no provider that used to match stops matching.
export function providerAuthTypes(
  item: Pick<ProviderCatalogItem, 'authType' | 'authModes'> | undefined,
  sectionTypes: string[]
): string[] {
  // The registry is not consistent about which spelling it declares, and both
  // name the same credential, so the pair always travels together — normalized
  // first, because the sections already pass both.
  const types = sectionTypes.flatMap((type) =>
    type === 'apikey' || type === 'api_key' ? ['apikey', 'api_key'] : [type]
  )
  const widened = [...new Set(types)]
  for (const declared of [item?.authType, ...(item?.authModes ?? [])]) {
    if (declared && !widened.includes(declared)) widened.push(declared)
  }
  return widened
}

export function matchesFilter(
  stats: ProviderStats,
  statusFilter: string,
  noAuth?: boolean
): boolean {
  if (statusFilter === 'all') return true
  if (statusFilter === 'connected') return stats.connected > 0 || (!!noAuth && stats.total === 0)
  if (statusFilter === 'error') return stats.errorCount > 0
  if (statusFilter === 'disabled') return stats.allDisabled
  if (statusFilter === 'not_connected') return stats.total === 0 && !noAuth
  return true
}

// matchesSearch matches a provider by display name, id, and alias.
// Matching the name alone made providers unsearchable by their own identifier:
// typing "bai" returned "Baidu Qianfan" (a substring collision) but never "B.AI",
// and "atria-asi" / "tokenharbor" returned nothing at all — the user then
// concluded the provider was missing and built a custom node instead.
export function matchesSearch(
  name: string,
  searchQuery: string,
  ...identifiers: (string | null | undefined)[]
): boolean {
  const q = searchQuery.trim().toLowerCase()
  if (!q) return true
  return [name, ...identifiers].some((v) => v && v.toLowerCase().includes(q))
}

export async function fetchProviderModelsData(
  providerId: string,
  storageAlias: string
): Promise<{ customModels: CustomModelData[]; disabledModelIds: string[] }> {
  try {
    const [customs, disabled] = await Promise.all([
      api.getCustomModels().catch(() => ({})),
      api.getDisabledModels().catch(() => ({})),
    ])
    // Upstream parity: GET /api/models/custom -> { models: [...] }.
    const customModels = parseCustomModelsResponse(customs) as CustomModelData[]
    // Upstream parity: disabled keyed by storage alias OR providerId.
    const disMap = parseDisabledModelsMap(disabled)
    const disArr = disMap[storageAlias] || disMap[providerId] || []
    return {
      customModels,
      disabledModelIds: Array.isArray(disArr) ? disArr : [],
    }
  } catch {
    return { customModels: [], disabledModelIds: [] }
  }
}

export interface SuggestedModel {
  id: string
  name: string
  contextLength?: number
}

// In-memory cache for suggested-model catalogs (upstream parity:
// providerModelsFetcher.js CACHE_TTL_MS).
const suggestedCache = new Map<string, { data: SuggestedModel[]; expiresAt: number }>()
const SUGGESTED_CACHE_TTL_MS = 5 * 60 * 1000

/** Port of fetchSuggestedModels (upstream providerModelsFetcher.js). */
export async function fetchSuggestedModels(fetcher: {
  url: string
  type: string
}): Promise<SuggestedModel[]> {
  if (!fetcher?.url || !fetcher?.type) return []
  const cached = suggestedCache.get(fetcher.url)
  if (cached && Date.now() < cached.expiresAt) return cached.data
  try {
    const params = new URLSearchParams({ url: fetcher.url, type: fetcher.type })
    const res = await fetch(`/api/providers/suggested-models?${params}`, {
      headers: getAuthHeaders(),
    })
    if (!res.ok) return []
    const json = await res.json()
    const data = Array.isArray(json?.data) ? json.data : []
    suggestedCache.set(fetcher.url, { data, expiresAt: Date.now() + SUGGESTED_CACHE_TTL_MS })
    return data
  } catch {
    return []
  }
}

/**
 * Catalog rows first, custom models appended after — upstream keeps the registry
 * list in its own order and treats custom models as additions to it.
 */
export function buildAvailableModels(
  builtInModels: Array<{ id: string; name?: string; kind?: string; type?: string }>,
  providerCustomModels: CustomModelData[]
): ModelItem[] {
  const list: ModelItem[] = []
  const seen = new Set<string>()

  for (const bm of builtInModels) {
    if (!bm.id || seen.has(bm.id)) continue
    seen.add(bm.id)
    list.push({
      id: bm.id,
      name: bm.name,
      isCustom: false,
      caps: getModelCaps(bm.id, bm),
      kind: getModelKind(bm),
    })
  }
  for (const cm of providerCustomModels) {
    if (!cm.id || seen.has(cm.id)) continue
    seen.add(cm.id)
    list.push({
      id: cm.id,
      name: cm.name || cm.id,
      isCustom: true,
      caps: getModelCaps(cm.id, cm),
      kind: getModelKind(cm),
    })
  }
  return list
}
