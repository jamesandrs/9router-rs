import { describe, expect, it } from 'vitest'
import {
  builtinModelsFor,
  isBuiltinInternalNode,
  isBuiltinSyncProvider,
  isSyncedListProvider,
  isFreeModelRow,
  isCustomNodeId,
  syncMetaLine,
} from './syncMode'

describe('builtin sync providers', () => {
  it('covers gemini and tokenharbor only', () => {
    expect(isBuiltinSyncProvider('gemini')).toBe(true)
    expect(isBuiltinSyncProvider('tokenharbor')).toBe(true)
    expect(isBuiltinSyncProvider('kiro')).toBe(true)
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

describe('builtin internal nodes (Harry 2026-12-29)', () => {
  it('excludes gemini/tokenharbor/kiro internal nodes from Custom Providers', () => {
    expect(isBuiltinInternalNode({ prefix: 'gemini' })).toBe(true)
    expect(isBuiltinInternalNode({ prefix: 'tokenharbor' })).toBe(true)
    expect(isBuiltinInternalNode({ prefix: 'kiro' })).toBe(true)
    expect(isBuiltinInternalNode({ prefix: 'cf' })).toBe(true)
    expect(isBuiltinInternalNode({ prefix: 'glm' })).toBe(true)
    expect(isBuiltinInternalNode({ prefix: 'ollama' })).toBe(true)
    expect(isBuiltinInternalNode({ prefix: 'ollama-local' })).toBe(true)
    expect(isBuiltinInternalNode({ prefix: 'openai' })).toBe(true)
    expect(isBuiltinInternalNode({ prefix: 'anthropic' })).toBe(true)
    expect(isBuiltinInternalNode({ prefix: 'openrouter' })).toBe(true)
    expect(isBuiltinInternalNode({ prefix: 'ovh' })).toBe(true)
    expect(isBuiltinInternalNode({ prefix: 'myproxy' })).toBe(false)
    expect(isBuiltinInternalNode({})).toBe(false)
  })
})

describe('sync meta line (Harry Kiro sync-all)', () => {
  it('says plan-limited + last synced when sync-all matches free list', () => {
    const line = syncMetaLine('kiro', {
      synced: true,
      freeOnly: false,
      lastSyncedAt: '2026-12-30T01:00:00Z',
      modelCount: 7,
      planLimited: true,
    })
    expect(line).toContain('all latest models')
    expect(line).toContain('7 models')
    expect(line).toContain('Plan-limited')
  })
  it('paid+free union scopes plan-limited to the free connection', () => {
    const line = syncMetaLine('kiro', {
      synced: true,
      freeOnly: false,
      lastSyncedAt: '2026-12-30T01:00:00Z',
      modelCount: 9,
      planLimited: false,
      connections: {
        'kiro-free': { synced: true, planLimited: true, modelCount: 7 },
        'kiro-paid': { synced: true, planLimited: false, modelCount: 9 },
      },
    })
    expect(line).toContain('9 models')
    expect(line).toContain('1 connection plan-limited')
    expect(line).not.toContain('sync-all matches the free list')
  })
  it('free-only and never-synced read honestly', () => {
    expect(syncMetaLine('kiro', { synced: true, freeOnly: true, modelCount: 7 })).toContain(
      'free models only'
    )
    expect(syncMetaLine('kiro', { synced: false })).toContain('Not synced yet')
    expect(syncMetaLine('openrouter', { synced: true })).toBeNull()
    expect(syncMetaLine('kiro', null)).toBeNull()
  })
})

describe('cf/glm/ollama synced list (Harry 2026-12-31)', () => {
  it('renders the synced list and meta for cf/glm/ollama', () => {
    for (const id of ['cf', 'glm', 'ollama', 'ollama-local']) {
      expect(isSyncedListProvider(id)).toBe(true)
      const synced = [{ id: 'm1', free: true }]
      expect(builtinModelsFor(id, synced, [{ id: 'static' }])).toEqual(synced)
      expect(syncMetaLine(id, { synced: true, freeOnly: false, modelCount: 1 })).toContain(
        '1 models'
      )
    }
    // Free-only menu only where it can succeed.
    expect(isBuiltinSyncProvider('cf')).toBe(true)
    expect(isBuiltinSyncProvider('glm')).toBe(false)
    expect(isBuiltinSyncProvider('ollama')).toBe(false)
  })

  it('renders the synced list and meta for WorkBuddy', () => {
    expect(isSyncedListProvider('workbuddy')).toBe(true)
    const synced = [{ id: 'glm-5.2' }]
    expect(builtinModelsFor('workbuddy', synced, [{ id: 'static' }])).toEqual(synced)
    expect(syncMetaLine('workbuddy', { synced: true, freeOnly: false, modelCount: 1 })).toContain(
      '1 models'
    )
    // Paid list: no free-only menu, one Sync button.
    expect(isBuiltinSyncProvider('workbuddy')).toBe(false)
  })

  it('renders the synced list and meta for MiniMax Code CN/Global', () => {
    for (const id of ['minimax-code', 'minimax-code-global']) {
      expect(isSyncedListProvider(id)).toBe(true)
      const synced = [{ id: 'MiniMax-M3' }]
      expect(builtinModelsFor(id, synced, [{ id: 'static' }])).toEqual(synced)
      expect(syncMetaLine(id, { synced: true, freeOnly: false, modelCount: 4 })).toContain(
        '4 models'
      )
      // Paid list: no free-only menu, one Sync button.
      expect(isBuiltinSyncProvider(id)).toBe(false)
    }
  })
})

describe('ovh free lane', () => {
  it('renders synced list, no custom duplicate', () => {
    expect(isSyncedListProvider('ovh')).toBe(true)
    const synced = [{ id: 'Qwen3.5-397B-A17B', free: true }]
    expect(builtinModelsFor('ovh', synced, [])).toEqual(synced)
    expect(isBuiltinSyncProvider('ovh')).toBe(false)
  })
})

describe('custom compatible node auto-sync', () => {
  it('recognizes custom node ids and renders sync meta', () => {
    for (const id of [
      'openai-compatible-chat-adaptionlabs-ai',
      'anthropic-compatible-mine',
      'custom-embedding-voy',
    ]) {
      expect(isCustomNodeId(id)).toBe(true)
      expect(syncMetaLine(id, { synced: true, freeOnly: false, modelCount: 3 })).toContain(
        '3 models'
      )
      expect(syncMetaLine(id, { synced: false })).toContain('sync automatically')
    }
    expect(isCustomNodeId('openrouter')).toBe(false)
  })
})
