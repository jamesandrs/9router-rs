import type { APIKey } from '../../api/client'
import { dateValue, isActive, keyLabel, secretOf } from './keyPresentation'

// Pure list logic for ApiKeysTable: search/filter/sort, the metrics ribbon
// totals, and the secret chip width. The component owns the rune state; every
// derivation from values alone lives here.

// Each pill cycles three phases, which is what makes a single tap target
// enough for both directions of a comparison:
//
//   off      — no filter, the list is everything
//   forward  — the natural reading order (most requests first, active before
//              paused, limited before unrestricted)
//   reverse  — the same set, the other way round
//
// The third phase matters because "show me the busiest" and "show me the
// idle ones" are the same question asked twice, and a two-state toggle would
// need a second control to ask it.
export type PillPhase = 'off' | 'forward' | 'reverse'

export type KeySortKey = 'newest' | 'name' | 'requests'

export interface KeyListControls {
  searchTerm: string
  activePill: PillPhase
  requestsPill: PillPhase
  tokensPill: PillPhase
  unusedPill: PillPhase
  sortKey: KeySortKey
}

// off -> forward -> reverse -> off. A single helper so all four pills advance
// identically; a pill that skipped a phase would be a bug nobody could see
// from the UI.
export function cyclePill(current: PillPhase): PillPhase {
  if (current === 'off') return 'forward'
  if (current === 'forward') return 'reverse'
  return 'off'
}

// Sort direction is derived from the pill rather than held separately, so the
// two can never disagree: pressing Requests twice must reverse the list, and
// there is no state in which the pill says "reverse" while the list is
// forward.
export function sortDescending(requestsPill: PillPhase, tokensPill: PillPhase): boolean {
  return requestsPill === 'forward' || tokensPill === 'forward'
    ? true
    : requestsPill === 'reverse' || tokensPill === 'reverse'
      ? false
      : true
}

// The list after search, filter and sort. `apiKeys` stays untouched so the
// metrics ribbon and the select-all control still describe every key the
// operator has, not just the ones currently visible — otherwise filtering to
// "paused" would make the ribbon claim there are no active keys.
export function filterSortKeys(apiKeys: APIKey[], controls: KeyListControls): APIKey[] {
  const { searchTerm, activePill, requestsPill, tokensPill, unusedPill, sortKey } = controls
  const term = searchTerm.trim().toLowerCase()
  let list = apiKeys.filter((k) => {
    if (term) {
      const haystack = `${k.name || ''} ${k.keyDisplay || ''}`.toLowerCase()
      if (!haystack.includes(term)) return false
    }
    // Active: forward shows live keys, reverse shows paused ones. Both phases
    // narrow, because "which of my keys is dead" is as real a question as
    // "which are serving".
    if (activePill === 'forward' && !isActive(k)) return false
    if (activePill === 'reverse' && isActive(k)) return false
    // Tokens: forward is the heaviest spenders, reverse the lightest. A
    // personal operator reads this pill as "which key is eating my quota",
    // and the answer spans orders of magnitude on a real deployment — one key
    // idle, another at two billion tokens. Unused is the other end of the
    // same question: a credential that has never been spent is either a
    // spare or a key left behind, and both are worth seeing on their own.
    if (tokensPill === 'forward' && (k.usedTokens ?? 0) <= 0) return false
    if (tokensPill === 'reverse' && (k.usedTokens ?? 0) > 0) return false
    if (unusedPill === 'forward' && (k.usedCount ?? 0) > 0) return false
    if (unusedPill === 'reverse' && (k.usedCount ?? 0) === 0) return false
    return true
  })
  list = [...list]
  // The Requests pill owns the ordering while it is engaged; the select takes
  // over the moment the pill is off. That way pressing Requests is a sort, not
  // just a filter, and releasing it hands the list back to whatever the select
  // was already set to.
  // Requests and Tokens both order by a spend figure, so they share one
  // branch: whichever is engaged owns the comparator. Releasing both hands
  // ordering back to the select, so neither pill becomes a sort the operator
  // cannot get out of.
  if (requestsPill !== 'off' || tokensPill !== 'off') {
    const dir = sortDescending(requestsPill, tokensPill) ? -1 : 1
    const spend =
      requestsPill !== 'off' ? (k: APIKey) => k.usedCount ?? 0 : (k: APIKey) => k.usedTokens ?? 0
    list.sort((a, b) => (spend(a) - spend(b)) * dir)
  } else {
    switch (sortKey) {
      case 'name':
        list.sort((a, b) => keyLabel(a).localeCompare(keyLabel(b)))
        break
      case 'requests':
        list.sort((a, b) => (b.usedCount ?? 0) - (a.usedCount ?? 0))
        break
      default:
        // Newest first. A missing or unparseable date sorts last rather than
        // first: an unknown age is not "most recent".
        list.sort((a, b) => dateValue(b) - dateValue(a))
    }
  }
  return list
}

// Whether any control is narrowing or reordering the list, so the empty state
// can say "no match" instead of "you have no keys" — the two need different
// actions.
export function isListFiltered(controls: KeyListControls): boolean {
  return (
    controls.searchTerm.trim() !== '' ||
    controls.activePill !== 'off' ||
    controls.requestsPill !== 'off' ||
    controls.tokensPill !== 'off' ||
    controls.unusedPill !== 'off'
  )
}

// The width of the widest token chip, so every row's chip is the same size.
//
// Without this, revealing a key makes its row's chip wider than the others —
// the plaintext is longer than the mask — and the eye and copy buttons slide
// right as the text grows. An operator reaching for copy on the row below
// hits it in a different place than the row above, and the column stops
// reading as one thing.
//
// The width is measured from the longest value any row can show, which is the
// plaintext rather than the mask: a chip sized to the mask would still jump
// the first time anything is revealed. The two buttons and the chip's own
// padding are added because they occupy the same box as the text.
export function tokenChipWidth(visibleKeys: APIKey[]): string | undefined {
  let longest = 0
  for (const k of visibleKeys) {
    const raw = secretOf(k) || k.keyDisplay || ''
    if (raw.length > longest) longest = raw.length
  }
  if (longest === 0) return undefined
  // 11px mono at ~6.6px per character, plus the two 22px buttons, the gaps
  // between the three items, and the chip's horizontal padding and border.
  const textW = longest * 6.6
  const chromeW = 22 * 2 + 1.5 * 2 + 10 + 1 + 4
  return `${Math.ceil(textW + chromeW)}px`
}

// What the cell renders. Revealed, it is the plaintext; hidden, it is the
// row's own mask, so a hidden cell never renders a usable credential.
export function renderedKey(k: APIKey, shownKeyIds: Set<string>): string {
  if (shownKeyIds.has(k.id)) return secretOf(k) || k.keyDisplay || ''
  return k.keyDisplay || secretOf(k)
}

export interface KeyListMetrics {
  activeCount: number
  totalReqs: number
  totalTokens: number
  unusedCount: number
}

// Every count is a total over the whole list, never over the filtered view:
// the ribbon is the operator's fixed frame of reference while they narrow
// the table, so filtering to "paused" must not make Active read 0.
export function keyListMetrics(apiKeys: APIKey[]): KeyListMetrics {
  return {
    activeCount: apiKeys.filter((k) => isActive(k)).length,
    totalReqs: apiKeys.reduce((sum, k) => sum + (k.usedCount ?? 0), 0),
    totalTokens: apiKeys.reduce((sum, k) => sum + (k.usedTokens ?? 0), 0),
    unusedCount: apiKeys.filter((k) => (k.usedCount ?? 0) === 0).length,
  }
}
