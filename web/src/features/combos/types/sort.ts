import type { Combo, ProviderNode } from '../../../api/client'
import { sortMembersByProvider } from './smart'

/** One entry in the combo editor's sort dropdown. */
export interface ComboSortOption {
  value: ComboSortKey
  label: string
  /** Shown as the control's title, so the trade-off is stated where it is used. */
  hint: string
}

export type ComboSortKey =
  | 'manual'
  | 'group-provider'
  | 'alphabetical'
  | 'alphabetical-desc'
  | 'latency'
  | 'shuffle'
  | 'context-window'
  | 'capabilities'
  | 'kind'

/**
 * Every sort the combo editor offers. "Manual" is first because it is the
 * default state — the order the operator arranged by dragging — and naming it
 * keeps the dropdown honest about what the other options replace.
 */
export const COMBO_SORT_OPTIONS: ComboSortOption[] = [
  {
    value: 'manual',
    label: 'Manual order',
    hint: 'Keep the order you arranged by dragging. This is the default.',
  },
  {
    value: 'group-provider',
    label: 'Group by provider',
    hint: 'Group members by provider, keeping the order inside each group.',
  },
  {
    value: 'alphabetical',
    label: 'Alphabetical',
    hint: 'Sort by the full "provider/model" id, ascending.',
  },
  {
    value: 'alphabetical-desc',
    label: 'Alphabetical (descending)',
    hint: 'Sort by the full "provider/model" id, descending.',
  },
  {
    value: 'latency',
    label: 'Latency (fastest first)',
    hint: 'Sort by observed mean time-to-first-token, then total latency. Models with no traffic yet go last — they are unproven, not slow.',
  },
  {
    value: 'shuffle',
    label: 'Shuffle once',
    hint: 'Randomise the order once and keep it. The result is deterministic afterwards, so the fallback chain stays debuggable.',
  },
  {
    value: 'context-window',
    label: 'Context window (largest first)',
    hint: 'Sort by declared context window, descending. Models with no declared window go last.',
  },
  {
    value: 'capabilities',
    label: 'Capabilities (vision, reasoning first)',
    hint: 'Float models with vision and reasoning to the front. Stable, so the order inside each tier is kept.',
  },
  {
    value: 'kind',
    label: 'Kind (chat first)',
    hint: 'Chat models first, then the media kinds. Useful when a rule was set to match all kinds.',
  },
]

/**
 * Per-model metadata keyed by "provider|model", as GET /api/models/meta
 * returns. Both spellings of a node are present — the node id the latency ring
 * records and the display prefix a combo member is spelled with — so a lookup
 * by the member's own spelling always hits.
 */
export type ModelMetaMap = Record<
  string,
  {
    provider: string
    model: string
    ttftMs: number
    totalMs: number
    samples: number
    contextWindow: number
    kind: string
    vision: boolean
    reasoning: boolean
    audioInput: boolean
  }
>

// metaLookup splits a "provider/model" member into the key the map uses. A
// member without a provider segment is looked up bare, so a hand-typed id
// still finds its row when the server published one.
function metaLookup(model: string, meta?: ModelMetaMap): ModelMetaMap[string] | undefined {
  if (!meta) return undefined
  const slash = model.indexOf('/')
  if (slash <= 0) return meta[model]
  return meta[`${model.slice(0, slash)}|${model.slice(slash + 1)}`]
}

// The capability score is a small ordinal rather than a boolean sum: a model
// with both vision and reasoning outranks one with either alone, and the tiers
// are what the operator asked for ("vision, reasoning first") rather than a
// claim that more flags always means a better fallback candidate.
function capabilityScore(model: string, meta?: ModelMetaMap): number {
  const entry = metaLookup(model, meta)
  if (!entry) return 0
  let score = 0
  if (entry.vision) score += 2
  if (entry.reasoning) score += 2
  if (entry.audioInput) score += 1
  return score
}

// The kind score puts chat first and the media kinds after it, in the order a
// fallback chain would rather not reach them. An unknown kind sorts with chat
// rather than last: a custom model whose kind the catalog has not learned yet
// is still a chat model in practice.
const KIND_ORDER: Record<string, number> = {
  llm: 0,
  chat: 0,
  image: 3,
  tts: 4,
  stt: 4,
  embedding: 5,
  video: 6
}

function kindScore(model: string, meta?: ModelMetaMap): number {
  const kind = metaLookup(model, meta)?.kind ?? ''
  return KIND_ORDER[kind] ?? 0
}

function contextWindowOf(model: string, meta?: ModelMetaMap): number {
  return metaLookup(model, meta)?.contextWindow ?? 0
}

/**
 * Apply one sort to a combo's member list. Every option is a one-shot: the
 * result is written back to the combo and the operator can drag anything
 * afterwards, so none of these is a standing order the gateway re-applies.
 *
 * `meta` is the map from GET /api/models/meta; the sorts that need it fall back
 * to a no-op ordering when it is absent, so a failed fetch degrades to "leave
 * the list alone" rather than to a wrong order.
 */
export function sortComboMembers(
  models: string[],
  key: ComboSortKey,
  meta?: ModelMetaMap
): string[] {
  const out = [...models]
  switch (key) {
    case 'manual':
      return out
    case 'group-provider':
      return sortMembersByProvider(out)
    case 'alphabetical':
      return out.sort((a, b) => (a < b ? -1 : a > b ? 1 : 0))
    case 'alphabetical-desc':
      return out.sort((a, b) => (b < a ? -1 : b > a ? 1 : 0))
    case 'latency': {
      const score = (m: string) => {
        const entry = metaLookup(m, meta)
        if (!entry || entry.samples <= 0) return null
        // TTFT leads because it is what the caller waits for before anything
        // appears; total latency breaks a tie between models that start
        // equally fast but finish differently.
        return entry.ttftMs > 0 ? entry.ttftMs : entry.totalMs
      }
      return out.sort((a, b) => {
        const sa = score(a)
        const sb = score(b)
        if (sa === null && sb === null) return 0
        if (sa === null) return 1
        if (sb === null) return -1
        return sa - sb
      })
    }
    case 'shuffle': {
      // Fisher-Yates over a copy. The shuffle happens once, on click, and the
      // result is stored — a chain that re-shuffled on every reconcile could
      // not be reasoned about after the fact.
      for (let i = out.length - 1; i > 0; i--) {
        const j = Math.floor(Math.random() * (i + 1))
        ;[out[i], out[j]] = [out[j], out[i]]
      }
      return out
    }
    case 'context-window':
      return out.sort((a, b) => contextWindowOf(b, meta) - contextWindowOf(a, meta))
    case 'capabilities':
      return out.sort((a, b) => capabilityScore(b, meta) - capabilityScore(a, meta))
    case 'kind':
      return out.sort((a, b) => kindScore(a, meta) - kindScore(b, meta))
    default:
      return out
  }
}

/**
 * Whether a list is already in the order a given sort would produce. The
 * dropdown uses it to show "already sorted" so an operator does not press the
 * same option repeatedly waiting for something to happen.
 *
 * `shuffle` is never "already sorted": any order is a valid shuffle, and
 * claiming otherwise would make the control look broken on the one option
 * whose whole point is that the result is arbitrary.
 */
export function isComboSorted(
  models: string[],
  key: ComboSortKey,
  meta?: ModelMetaMap
): boolean {
  if (key === 'manual' || key === 'shuffle' || models.length < 2) return true
  const sorted = sortComboMembers(models, key, meta)
  return sorted.every((m, i) => m === models[i])
}

/** Whether a member is owned by a rule rather than pinned by the operator. */
export function isAutoMember(combo: Combo, model: string): boolean {
  return Array.isArray(combo.autoMembers) && combo.autoMembers.includes(model)
}

/**
 * Combo members are stored as "<provider-or-node-id>/<model>". For a custom
 * provider node that prefix is the SQLite row id ("openai-compatible-chat-<uuid>")
 * or the user-chosen display prefix ("ocu"). When providerNodes is supplied,
 * a node's own prefix replaces the raw id; otherwise the stored value is
 * returned unchanged so nothing is hidden when the mapping is unavailable.
 * Issue #1258: badges on combo cards were rendering the raw row id.
 */
export function displayModelInCombo(model: string, providerNodes?: ProviderNode[]): string {
  const slash = model.indexOf('/')
  if (slash <= 0) return model
  const provider = model.slice(0, slash)
  const rest = model.slice(slash + 1)
  if (!provider || !rest) return model
  const node = providerNodes?.find((n) => n.id === provider)
  const display = node?.prefix || provider
  return `${display}/${rest}`
}
