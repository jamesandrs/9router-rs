import { describe, expect, it } from 'vite-plus/test'
import type { APIKey } from '../../api/client'
import {
  cyclePill,
  filterSortKeys,
  isListFiltered,
  keyListMetrics,
  renderedKey,
  tokenChipWidth,
  type KeyListControls,
} from './keyListView'

const controls: KeyListControls = {
  searchTerm: '',
  activePill: 'off',
  requestsPill: 'off',
  tokensPill: 'off',
  unusedPill: 'off',
  sortKey: 'newest',
}

function key(partial: Partial<APIKey>): APIKey {
  return { id: 'k', isActive: 1, ...partial } as APIKey
}

const keys = [
  key({ id: 'a', name: 'Alpha', usedCount: 5, usedTokens: 100, createdAt: '2026-01-01T00:00:00Z' }),
  key({
    id: 'b',
    name: 'Beta',
    isActive: 0,
    usedCount: 0,
    usedTokens: 0,
    createdAt: '2026-02-01T00:00:00Z',
  }),
  key({ id: 'c', name: 'Gamma', usedCount: 50, usedTokens: 10, createdAt: '2025-01-01T00:00:00Z' }),
]

describe('keyListView pills and filtering', () => {
  it('cycles off -> forward -> reverse -> off', () => {
    expect(cyclePill('off')).toBe('forward')
    expect(cyclePill('forward')).toBe('reverse')
    expect(cyclePill('reverse')).toBe('off')
  })

  it('searches name and display, newest first by default', () => {
    expect(filterSortKeys(keys, controls).map((k) => k.id)).toEqual(['b', 'a', 'c'])
    expect(filterSortKeys(keys, { ...controls, searchTerm: 'alp' }).map((k) => k.id)).toEqual(['a'])
  })

  it('active pill narrows both directions', () => {
    expect(filterSortKeys(keys, { ...controls, activePill: 'forward' }).map((k) => k.id)).toEqual([
      'a',
      'c',
    ])
    expect(filterSortKeys(keys, { ...controls, activePill: 'reverse' }).map((k) => k.id)).toEqual([
      'b',
    ])
  })

  it('requests pill orders by spend and reverses', () => {
    expect(filterSortKeys(keys, { ...controls, requestsPill: 'forward' }).map((k) => k.id)).toEqual(
      ['c', 'a', 'b']
    )
    expect(filterSortKeys(keys, { ...controls, requestsPill: 'reverse' }).map((k) => k.id)).toEqual(
      ['b', 'a', 'c']
    )
  })

  it('unused forward keeps never-spent keys only', () => {
    expect(filterSortKeys(keys, { ...controls, unusedPill: 'forward' }).map((k) => k.id)).toEqual([
      'b',
    ])
  })

  it('reports filtered state from any engaged control', () => {
    expect(isListFiltered(controls)).toBe(false)
    expect(isListFiltered({ ...controls, tokensPill: 'forward' })).toBe(true)
    expect(isListFiltered({ ...controls, searchTerm: ' x ' })).toBe(true)
  })
})

describe('keyListView metrics and secret cell', () => {
  it('totals over the whole list', () => {
    expect(keyListMetrics(keys)).toEqual({
      activeCount: 2,
      totalReqs: 55,
      totalTokens: 110,
      unusedCount: 1,
    })
  })

  it('renders mask hidden and plaintext revealed', () => {
    const k = key({ id: 'a', key: 'sk-secret', keyDisplay: 'sk-••••et' })
    expect(renderedKey(k, new Set())).toBe('sk-••••et')
    expect(renderedKey(k, new Set(['a']))).toBe('sk-secret')
  })

  it('sizes the chip from the longest secret, undefined when empty', () => {
    expect(tokenChipWidth([])).toBeUndefined()
    expect(tokenChipWidth([key({ key: 'sk-1234567890' })])).toBe(
      `${Math.ceil(13 * 6.6 + (22 * 2 + 1.5 * 2 + 10 + 1 + 4))}px`
    )
  })
})
