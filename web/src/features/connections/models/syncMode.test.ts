import { describe, expect, it } from 'vitest'
import { builtinModelsFor, isBuiltinSyncProvider, isFreeModelRow } from './syncMode'

describe('builtin sync providers', () => {
  it('covers gemini and tokenharbor only', () => {
    expect(isBuiltinSyncProvider('gemini')).toBe(true)
    expect(isBuiltinSyncProvider('tokenharbor')).toBe(true)
    expect(isBuiltinSyncProvider('opencode')).toBe(false)
    expect(isBuiltinSyncProvider('openrouter')).toBe(false)
  })

  it('synced list replaces the static registry once present', () => {
    const staticModels = [
      { id: 'claude-opus-5.5' },
      { id: 'mimo-v2.6-flash:free' },
      { id: 'mimo-v2.5:free' },
      { id: 'qwen3.8-flash:free' },
      { id: 'deepseek-v4.1-flash:free' },
      { id: 'deepseek-v4-flash:free' },
    ]
    // Pre-first-sync: static fallback.
    expect(builtinModelsFor('tokenharbor', [], staticModels)).toBe(staticModels)
    // Free-only sync truth: exactly the 2 listed free models, the
    // other static :free ids do not resurrect.
    const synced = [
      { id: 'deepseek-v4.1-flash:free', free: true },
      { id: 'mimo-v2.6-flash:free', free: true },
    ]
    expect(builtinModelsFor('tokenharbor', synced, staticModels)).toEqual(synced)
    // Non-builtin providers keep their static list.
    expect(builtinModelsFor('openrouter', synced, staticModels)).toBe(staticModels)
  })

  it('free rows come from the server flag or :free suffix', () => {
    expect(isFreeModelRow({ id: 'a:free' })).toBe(true)
    expect(isFreeModelRow({ id: 'zero-priced', free: true })).toBe(true)
    expect(isFreeModelRow({ id: 'claude-opus-5.5' })).toBe(false)
    expect(isFreeModelRow({ id: 'claude-opus-5.5', free: false })).toBe(false)
  })
})
