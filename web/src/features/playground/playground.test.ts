import { describe, expect, it } from 'vitest'
import type { ModelCaps, ModelInventoryProvider } from '../../api/client'
import {
  buildModelGroups,
  filterModelGroups,
  redactHeaders,
  thinkingLabel,
  thinkingOptions,
} from './playground'

const inventory: ModelInventoryProvider[] = [
  {
    provider: 'combos',
    id: 'combos',
    kind: 'combos',
    label: 'Combos',
    connected: true,
    active: true,
    models: [
      { id: 'fast', disabled: false },
      { id: 'off', disabled: true },
    ],
  },
  {
    provider: 'oc',
    id: 'opencode',
    label: 'OpenCode Free',
    connected: true,
    active: true,
    models: [
      { id: 'big-pickle', name: 'Big Pickle', disabled: false },
      { id: 'gone', disabled: true },
    ],
  },
  {
    provider: 'kc',
    id: 'kilocode',
    label: 'Kilo Code',
    connected: true,
    active: true,
    models: [{ id: 'anthropic/claude-sonnet-4', disabled: false }],
  },
  {
    provider: 'kr',
    id: 'kiro-node',
    label: 'Kiro',
    connected: true,
    active: true,
    models: [{ id: 'kr/claude-sonnet', disabled: false }],
  },
]

describe('buildModelGroups', () => {
  it('groups by provider with published ids and drops disabled rows', () => {
    const groups = buildModelGroups(inventory, [])
    expect(groups.map((g) => g.label)).toEqual(['Combos', 'OpenCode Free', 'Kilo Code', 'Kiro'])
    expect(groups[0].models.map((m) => m.value)).toEqual(['combo/fast'])
    expect(groups[1].models.map((m) => m.value)).toEqual(['oc/big-pickle'])
    expect(groups[1].models[0].providerId).toBe('opencode')
    expect(groups[1].models[0].capsKeys).toContain('big-pickle')
    // Kilo rows already carry a vendor prefix; the lane prefix still applies.
    expect(groups[2].models[0].value).toBe('kc/anthropic/claude-sonnet-4')
    // A row already carrying its provider prefix is not double-prefixed.
    expect(groups[3].models[0].value).toBe('kr/claude-sonnet')
  })

  it('merges catalog ids the inventory lacks, grouped by prefix, deduped', () => {
    const groups = buildModelGroups(inventory, [
      'oc/big-pickle',
      'ag/gemini-3-flash',
      'ag/gemini-3-pro',
      'bare-model',
    ])
    const labels = groups.map((g) => g.label)
    expect(labels).toContain('ag')
    expect(labels).toContain('Models')
    const ag = groups.find((g) => g.label === 'ag')
    expect(ag?.models.map((m) => m.value)).toEqual(['ag/gemini-3-flash', 'ag/gemini-3-pro'])
    expect(ag?.models[0].providerId).toBe('ag')
    const all = groups.flatMap((g) => g.models.map((m) => m.value))
    expect(all.filter((v) => v === 'oc/big-pickle')).toHaveLength(1)
  })

  it('falls back to catalog-only groups when the inventory is empty', () => {
    const groups = buildModelGroups([], ['deepseek/deepseek-chat'])
    expect(groups).toHaveLength(1)
    expect(groups[0].models[0].value).toBe('deepseek/deepseek-chat')
  })
})

describe('filterModelGroups', () => {
  const groups = buildModelGroups(inventory, ['ag/gemini-3-flash'])

  it('matches model ids and labels across groups', () => {
    const filtered = filterModelGroups(groups, 'claude')
    expect(filtered.map((g) => g.label)).toEqual(['Kilo Code', 'Kiro'])
  })

  it('a provider name keeps that provider whole', () => {
    const filtered = filterModelGroups(groups, 'opencode')
    expect(filtered).toHaveLength(1)
    expect(filtered[0].models.map((m) => m.value)).toEqual(['oc/big-pickle'])
  })

  it('supports exclusion terms like the combo picker', () => {
    const filtered = filterModelGroups(groups, 'claude -sonnet-4')
    expect(filtered.map((g) => g.label)).toEqual(['Kiro'])
  })

  it('empty query returns everything', () => {
    expect(filterModelGroups(groups, '  ')).toBe(groups)
  })
})

const caps = (reasoning: boolean, thinkingLevels: string[]): ModelCaps => ({
  vision: false,
  search: false,
  reasoning,
  jailbreak: false,
  contextWindow: 0,
  maxOutput: 0,
  thinkingLevels,
})

describe('thinkingOptions', () => {
  it('uses per-model levels, ordered', () => {
    expect(thinkingOptions(caps(true, ['high', 'none', 'low', 'xhigh']), undefined)).toEqual({
      levels: ['none', 'low', 'high', 'xhigh'],
      source: 'model',
    })
  })

  it('a non-reasoning model is a definite none', () => {
    expect(thinkingOptions(caps(false, []), { a: caps(true, ['low']) })).toEqual({
      levels: [],
      source: 'none',
    })
  })

  it('falls back to the provider union when the model is unlisted', () => {
    expect(
      thinkingOptions(undefined, { a: caps(true, ['low', 'max']), b: caps(true, ['high']) })
    ).toEqual({ levels: ['low', 'high', 'max'], source: 'provider' })
  })

  it('no caps data is unknown, not none', () => {
    expect(thinkingOptions(undefined, undefined).source).toBe('unknown')
    expect(thinkingOptions(undefined, {}).source).toBe('unknown')
  })

  it('labels levels for display', () => {
    expect(thinkingLabel('xhigh')).toBe('XHigh')
    expect(thinkingLabel('none')).toBe('Off (none)')
    expect(thinkingLabel('low')).toBe('Low')
  })
})

describe('redactHeaders', () => {
  it('masks credentials, keeps the auth scheme and other headers verbatim', () => {
    expect(
      redactHeaders([
        ['Authorization', 'Bearer sk-secret-value'],
        ['x-api-key', 'sk-secret-value'],
        ['Cookie', 'auth_token=abc'],
        ['Set-Cookie', 'auth_token=abc; HttpOnly'],
        ['X-Custom-Token', 'abc'],
        ['Content-Type', 'text/event-stream'],
        ['x-request-id', 'req-123'],
      ])
    ).toEqual([
      ['Authorization', 'Bearer •••'],
      ['x-api-key', '•••'],
      ['Cookie', '•••'],
      ['Set-Cookie', '•••'],
      ['X-Custom-Token', '•••'],
      ['Content-Type', 'text/event-stream'],
      ['x-request-id', 'req-123'],
    ])
  })
})
