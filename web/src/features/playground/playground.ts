import type { ModelCaps, ModelInventoryProvider } from '../../api/client'
import { matchesSearch, parseSearchQuery } from '../../shared/lib/modelSearchFilter'

/**
 * Pure playground logic: picker grouping/search, thinking levels and header
 * redaction. Kept out of the .svelte file so it is unit-testable without a
 * DOM (same split as combos/pickerData.ts).
 */

export interface PlaygroundModelOption {
  /** The model id sent to the gateway (published spelling, e.g. `oc/x`). */
  value: string
  label: string
  /** Provider id for the caps lookup (`GET /api/models/caps?provider=`). */
  providerId: string
  providerLabel: string
  /** Spellings the caps map may key this model under, most specific first. */
  capsKeys: string[]
}

export interface PlaygroundModelGroup {
  id: string
  label: string
  models: PlaygroundModelOption[]
}

/**
 * Provider → model groups for the picker.
 *
 * The inventory (`GET /api/models/inventory`) is the primary source: it is
 * what `/v1/models` publishes, already grouped, with disabled rows marked
 * (excluded here — a disabled model cannot be routed, offering it would
 * only produce an error turn). The flat routable catalog the playground
 * used before is merged underneath, grouped by id prefix, so a provider
 * the inventory does not list (an OAuth lane with no inventory group)
 * does not disappear from the playground. First spelling wins on a
 * duplicate value.
 */
export function buildModelGroups(
  inventory: ModelInventoryProvider[],
  catalog: string[]
): PlaygroundModelGroup[] {
  const seen = new Set<string>()
  const groups: PlaygroundModelGroup[] = []

  for (const group of inventory) {
    const label = group.label || group.provider || group.id
    const models: PlaygroundModelOption[] = []
    for (const entry of group.models ?? []) {
      if (!entry?.id || entry.disabled) continue
      const value = publishedValue(group, entry.id)
      if (seen.has(value)) continue
      seen.add(value)
      models.push({
        value,
        label: entry.name || entry.id,
        providerId: group.id,
        providerLabel: label,
        capsKeys: capsKeysFor(value, entry.id),
      })
    }
    if (models.length > 0) groups.push({ id: group.id, label, models })
  }

  const extras = new Map<string, PlaygroundModelOption[]>()
  for (const raw of catalog) {
    const id = raw?.trim()
    if (!id || seen.has(id)) continue
    seen.add(id)
    const prefix = id.includes('/') ? id.slice(0, id.indexOf('/')) : ''
    const groupId = prefix || 'models'
    const list = extras.get(groupId) ?? []
    list.push({
      value: id,
      label: id,
      providerId: prefix,
      providerLabel: prefix || 'Models',
      capsKeys: capsKeysFor(id, id),
    })
    extras.set(groupId, list)
  }
  for (const groupId of [...extras.keys()].sort()) {
    const models = (extras.get(groupId) ?? []).sort((a, b) => a.value.localeCompare(b.value))
    groups.push({ id: `catalog:${groupId}`, label: models[0]?.providerLabel ?? groupId, models })
  }
  return groups
}

/**
 * The id dispatch resolves for one inventory row. Combos publish as
 * `combo/<name>`; lane rows carry bare ids and publish under the lane
 * prefix (`oc/…`, `kc/…`); a row already carrying its provider prefix
 * (custom nodes) is left alone.
 */
function publishedValue(group: ModelInventoryProvider, id: string): string {
  if (group.kind === 'combos') return id.startsWith('combo/') ? id : `combo/${id}`
  const prefix = group.provider
  if (!prefix || id.startsWith(`${prefix}/`) || id.startsWith(`${group.id}/`)) return id
  return `${prefix}/${id}`
}

function capsKeysFor(value: string, id: string): string[] {
  const keys = [value, id]
  const bare = value.includes('/') ? value.slice(value.indexOf('/') + 1) : ''
  if (bare) keys.push(bare)
  return [...new Set(keys)]
}

/**
 * Search over the groups, with the combo picker's query syntax (terms,
 * `-term`/`!term` exclusion, `/regex/`). A query naming the provider
 * keeps that provider's whole list, mirroring `resolveFilteredGroups`.
 */
export function filterModelGroups(
  groups: PlaygroundModelGroup[],
  query: string
): PlaygroundModelGroup[] {
  const parsed = parseSearchQuery(query)
  if (parsed.isEmpty) return groups
  const out: PlaygroundModelGroup[] = []
  for (const group of groups) {
    const groupMatches = matchesSearch(group.label, parsed)
    const models = group.models.filter((m) => {
      if (matchesSearch(`${m.label} ${m.value}`, parsed)) return true
      if (!groupMatches) return false
      return parsed.negativeTerms.length > 0
        ? matchesSearch(`${m.label} ${m.value}`, { ...parsed, positiveTerms: [] })
        : true
    })
    if (models.length > 0) out.push({ ...group, models })
  }
  return out
}

export type ThinkingSource = 'model' | 'provider' | 'none' | 'unknown'

export interface ThinkingOptions {
  /** Selectable effort levels, excluding the implicit `auto`. */
  levels: string[]
  source: ThinkingSource
}

/**
 * Thinking/effort levels for the selected model.
 *
 * Per-model caps win. Caps that say the model does not reason are a
 * definite `none` (the control disables — offering levels would be a
 * lie). A model missing from its provider's caps map falls back to the
 * union of that provider's levels, labelled as provider-level. No caps
 * at all is `unknown`: also disabled, but for the honest reason that
 * nothing is known, not that the model cannot think.
 */
export function thinkingOptions(
  caps: ModelCaps | undefined,
  providerCaps: Record<string, ModelCaps> | undefined
): ThinkingOptions {
  if (caps) {
    const levels = cleanLevels(caps.thinkingLevels)
    if (levels.length > 0) return { levels, source: 'model' }
    if (!caps.reasoning) return { levels: [], source: 'none' }
    // Reasoning with no declared levels: fall through to the provider union.
  }
  if (providerCaps) {
    const union = new Set<string>()
    for (const entry of Object.values(providerCaps)) {
      for (const level of cleanLevels(entry?.thinkingLevels)) union.add(level)
    }
    if (union.size > 0) return { levels: sortLevels([...union]), source: 'provider' }
    if (caps) return { levels: [], source: 'unknown' }
    // A caps map with no reasoning model in it says nothing about a
    // model it does not list.
    return { levels: [], source: 'unknown' }
  }
  return { levels: [], source: 'unknown' }
}

const LEVEL_ORDER = ['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max']

function cleanLevels(levels: string[] | undefined): string[] {
  return sortLevels([...new Set((levels ?? []).map((l) => l.trim()).filter(Boolean))])
}

function sortLevels(levels: string[]): string[] {
  return levels.sort((a, b) => {
    const ai = LEVEL_ORDER.indexOf(a)
    const bi = LEVEL_ORDER.indexOf(b)
    if (ai === -1 && bi === -1) return a.localeCompare(b)
    if (ai === -1) return 1
    if (bi === -1) return -1
    return ai - bi
  })
}

/** Display label for one effort level (`xhigh` reads as `XHigh`). */
export function thinkingLabel(level: string): string {
  if (level === 'xhigh') return 'XHigh'
  if (level === 'none') return 'Off (none)'
  return level.charAt(0).toUpperCase() + level.slice(1)
}

export type HeaderEntry = [name: string, value: string]

const SENSITIVE_HEADER =
  /^(authorization|proxy-authorization|cookie|set-cookie|x-api-key|api-key|x-auth.*|.*(token|secret|password|credential).*)$/i

/**
 * Header entries safe to render: credential values are masked, keeping
 * only an auth scheme (`Bearer •••`) so the operator can see a key was
 * sent without the key itself entering the DOM. Everything else is
 * shown verbatim — that is the point of the headers view.
 */
export function redactHeaders(entries: HeaderEntry[]): HeaderEntry[] {
  return entries.map(([name, value]) => {
    if (!SENSITIVE_HEADER.test(name.trim())) return [name, value]
    const scheme = value.trim().match(/^([A-Za-z][A-Za-z0-9_-]*)\s+\S/)?.[1]
    return [name, scheme ? `${scheme} •••` : '•••']
  })
}

/** One turn's HTTP exchange with the gateway, as the browser saw it. */
export interface PlaygroundExchange {
  request: { method: string; url: string; headers: HeaderEntry[] }
  response?: { status: number; statusText: string; headers: HeaderEntry[] }
}
