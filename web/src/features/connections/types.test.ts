import { existsSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { beforeAll, describe, expect, test } from 'vitest'
import { __setProviderCatalogForTest } from '../../shared/lib/providers'
import { loadProviderCatalogForTest } from '../../shared/lib/providers.registry-test'
import { getIconPath, getProviderStats, partitionConnections, providerAuthTypes } from './types'
import type { ProviderConnection } from '../../api/client'

// Catalog: Go registry upstream, ./models-derived in 9router-rs.
const registryItems = loadProviderCatalogForTest()

beforeAll(() => {
  __setProviderCatalogForTest(registryItems)
})

function conn(overrides: Partial<ProviderConnection> = {}): ProviderConnection {
  return {
    id: 'conn-1',
    provider: 'antigravity',
    authType: 'oauth',
    isActive: 1,
    testStatus: 'active',
    lastError: null,
    createdAt: '2026-01-01T00:00:00Z',
    updatedAt: '2026-01-01T00:00:00Z',
    ...overrides,
  } as ProviderConnection
}

describe('providerAuthTypes', () => {
  test('counts a cookie connection rendered in the API key section', () => {
    // deepseek-web stores authType 'cookie' (its add modal derives it from the
    // catalog's webCookie category) while its card lives in the API Key
    // section, so a fixed ['apikey','api_key'] list matched nothing and the
    // tile read "No connections" beside a live connection.
    const types = providerAuthTypes({ authType: 'cookie', authModes: undefined }, [
      'apikey',
      'api_key',
    ])
    expect(types).toContain('cookie')

    const stats = getProviderStats(
      [conn({ provider: 'deepseek-web', authType: 'cookie', isActive: 1, testStatus: 'active' })],
      'deepseek-web',
      types
    )
    expect(stats.total).toBe(1)
    expect(stats.connected).toBe(1)
  })

  test('keeps the apikey and api_key spellings interchangeable', () => {
    expect(providerAuthTypes(undefined, ['apikey'])).toContain('api_key')
    expect(providerAuthTypes(undefined, ['api_key'])).toContain('apikey')
  })

  test('leaves a section list alone when the catalog declares nothing', () => {
    expect(providerAuthTypes(undefined, ['oauth'])).toEqual(['oauth'])
  })
})

describe('getProviderStats', () => {
  test('counts active connection as connected even when soft lastError is present', () => {
    const list = [
      conn({ id: 'c1', testStatus: 'active', lastError: 'Model mimo-v2.5-free is not supported' }),
      conn({ id: 'c2', testStatus: 'active', lastError: null }),
    ]
    const stats = getProviderStats(list, 'antigravity')
    expect(stats.connected).toBe(2)
    expect(stats.errorCount).toBe(0)
  })

  test('counts failed or error status in errorCount', () => {
    const list = [
      conn({ id: 'c1', testStatus: 'error', lastError: 'Invalid API key' }),
      conn({ id: 'c2', testStatus: 'failed', lastError: 'Network timeout' }),
      conn({ id: 'c3', testStatus: 'active', lastError: null }),
    ]
    const stats = getProviderStats(list, 'antigravity')
    expect(stats.connected).toBe(1)
    expect(stats.errorCount).toBe(2)
  })

  test('counts inactive connections correctly', () => {
    const list = [
      conn({ id: 'c1', isActive: 0, testStatus: 'active' }),
      conn({ id: 'c2', isActive: 0, testStatus: 'active' }),
    ]
    const stats = getProviderStats(list, 'antigravity')
    expect(stats.allDisabled).toBe(true)
    expect(stats.connected).toBe(0)
    expect(stats.errorCount).toBe(0)
  })
})

describe('getIconPath', () => {
  test('resolves a catalog alias to the id its artwork is filed under', () => {
    expect(getIconPath('ag')).toBe('/providers/antigravity.svg')
    expect(getIconPath('agy')).toBe('/providers/antigravity.svg')
    expect(getIconPath('antigravity')).toBe('/providers/antigravity.svg')
    expect(getIconPath('antigravity-cli')).toBe('/providers/antigravity.svg')
  })

  test('borrows another provider mark for an id that shares its brand', () => {
    // zai-search is a Go registry entry with no upstream counterpart, so
    // /providers/zai-search.png 404s; it resolves to GLM's mark instead.
    expect(getIconPath('zai-search')).toBe('/providers/glm.svg')
    // zcode is a real catalog id that shares Z.ai's mark. It resolves through
    // the alias too, which is why no second copy of glm.svg is committed: a
    // duplicate would never be requested and would silently drift.
    expect(getIconPath('zcode')).toBe('/providers/glm.svg')
    // Qoder Teams ships no artwork of its own; it wears the Qoder mark.
    // (It used to point at qoder-cn.png, which was never shipped.)
    expect(getIconPath('qoder-team')).toBe('/providers/qoder.svg')
    expect(getIconPath('qdteam')).toBe('/providers/qoder.svg')
    expect(getIconPath('qoder-cn')).toBe('/providers/qoder.svg')
    expect(getIconPath('qdcn')).toBe('/providers/qoder.svg')
    // Ollama Local ships no artwork of its own (no ollama-local.svg), so
    // /providers/ollama-local.png 404'd and the tile fell back to initials;
    // it wears the Ollama mark, as does the ollama-cloud spelling.
    expect(getIconPath('ollama-local')).toBe('/providers/ollama.svg')
    expect(getIconPath('ollama-cloud')).toBe('/providers/ollama.svg')
    expect(getIconPath('ollama')).toBe('/providers/ollama.svg')
  })

  test('resolves GitHub Copilot and Qoder under every spelling', () => {
    // Catalog: copilot (alias gh), qoder (alias qd). Neither shipped
    // artwork, so both tiles asked for an unshipped .png and 404'd, and
    // the `github` spelling fell through to the generic OpenAI glyph.
    for (const id of ['copilot', 'gh', 'github', 'github-copilot']) {
      expect(getIconPath(id)).toBe('/providers/copilot.svg')
    }
    for (const id of ['qoder', 'qd']) {
      expect(getIconPath(id)).toBe('/providers/qoder.svg')
    }
    expect(getIconPath('antigravity-cli')).toBe('/providers/antigravity.svg')
  })

  test('resolves MiniMax under every spelling', () => {
    // API rows minimax/minimax-cn, MiniMax Code minimax-code (mmc) and
    // minimax-code-global (mmg): no artwork shipped, so tiles 404'd.
    for (const id of [
      'minimax',
      'minimax-cn',
      'minimax-code',
      'mmc',
      'minimax-code-global',
      'mmg',
    ]) {
      expect(getIconPath(id)).toBe('/providers/minimax.svg')
    }
  })

  test('every catalog provider id and alias resolves to a shipped file', () => {
    // The runtime catalog (crates/router-server dashboard catalog_view +
    // providers/builtin BUILTINS): id and alias for each entry. A path
    // that is not on disk under public/ is a 404 per tile.
    const catalogIdsAndAliases = [
      'opencode',
      'oc',
      'kilocode',
      'kc',
      'ollama-local',
      'gemini',
      'tokenharbor',
      'cf',
      'glm',
      'ollama',
      'openai',
      'anthropic',
      'openrouter',
      'kiro',
      'kr',
      'antigravity',
      'ag',
      'agy',
      'antigravity-cli',
      'qoder',
      'qd',
      'copilot',
      'gh',
      'github',
      'minimax',
      'minimax-cn',
      'minimax-code',
      'mmc',
      'minimax-code-global',
      'mmg',
    ]
    const publicDir = join(import.meta.dirname, '..', '..', '..', 'public')
    // Install the runtime catalog shape so alias resolution runs the same
    // way it does in the app, not against the models-derived test catalog.
    __setProviderCatalogForTest([
      { id: 'opencode', name: 'OpenCode Free', category: 'free', alias: 'oc' },
      { id: 'kilocode', name: 'Kilo Code', category: 'free', alias: 'kc' },
      { id: 'ollama-local', name: 'Ollama Local', category: 'free', alias: 'ollama-local' },
      { id: 'gemini', name: 'Google Gemini API', category: 'apikey', alias: 'gemini' },
      { id: 'tokenharbor', name: 'TokenHarbor', category: 'apikey', alias: 'tokenharbor' },
      { id: 'cf', name: 'Cloudflare Workers AI', category: 'apikey', alias: 'cf' },
      { id: 'glm', name: 'GLM Coding Plan', category: 'apikey', alias: 'glm' },
      { id: 'ollama', name: 'Ollama Cloud', category: 'apikey', alias: 'ollama' },
      { id: 'openai', name: 'OpenAI', category: 'apikey', alias: 'openai' },
      { id: 'anthropic', name: 'Anthropic', category: 'apikey', alias: 'anthropic' },
      { id: 'openrouter', name: 'OpenRouter', category: 'apikey', alias: 'openrouter' },
      { id: 'kiro', name: 'Kiro AI', category: 'oauth', alias: 'kr' },
      { id: 'antigravity-cli', name: 'Antigravity', category: 'oauth', alias: 'agy' },
      { id: 'qoder', name: 'Qoder', category: 'oauth', alias: 'qd' },
      { id: 'copilot', name: 'GitHub Copilot', category: 'oauth', alias: 'gh' },
    ])
    try {
      for (const id of catalogIdsAndAliases) {
        const path = getIconPath(id)
        expect(path.endsWith('.svg'), `${id} -> ${path}`).toBe(true)
        expect(existsSync(join(publicDir, path)), `${id} -> ${path}`).toBe(true)
      }
      // Alias spellings also ship as files, so a request that names the
      // alias directly (gh.png/qd.png from a stale bundle, healed by the
      // server's png->svg sibling fallback) resolves too.
      for (const alias of ['gh', 'github', 'qd', 'mmc', 'mmg', 'minimax-cn', 'minimax-code']) {
        expect(existsSync(join(publicDir, 'providers', `${alias}.svg`)), alias).toBe(true)
      }
    } finally {
      __setProviderCatalogForTest(registryItems)
    }
    // App.svelte carries a duplicate getIconPath for the initial chunk;
    // it must carry the same aliases and shipped-svg list.
    const app = readFileSync(join(import.meta.dirname, '..', '..', 'app', 'App.svelte'), 'utf8')
    for (const needle of [
      "gh: 'copilot'",
      "github: 'copilot'",
      "qd: 'qoder'",
      "'copilot'",
      "'qoder'",
      "mmc: 'minimax'",
      "mmg: 'minimax'",
      "'minimax'",
    ]) {
      expect(app, `App.svelte missing ${needle}`).toContain(needle)
    }
  })

  test('keeps the generic glyphs for compatible nodes and unknown ids', () => {
    expect(getIconPath('openai-compatible-chat-x')).toBe('/providers/oai-cc.svg')
    expect(getIconPath('openai-compatible-chat-x', 'responses')).toBe('/providers/oai-r.svg')
    expect(getIconPath('anthropic-compatible-x')).toBe('/providers/anthropic.svg')
    expect(getIconPath('my-reverse-proxy')).toBe('/providers/oai-cc.svg')
    expect(getIconPath(undefined)).toBe('/providers/oai-cc.svg')
    expect(getIconPath('openai')).toBe('/providers/openai.svg')
    expect(getIconPath('anthropic')).toBe('/providers/anthropic.svg')
    expect(getIconPath('openrouter')).toBe('/providers/openrouter.svg')
  })
})

describe('partitionConnections', () => {
  test('disabled accounts leave the Active tab and count', () => {
    const parts = partitionConnections([
      conn({ id: 'a', provider: 'kiro', isActive: 1 }),
      conn({ id: 'b', provider: 'kiro', isActive: 0 }),
      conn({ id: 'c', provider: 'kiro', isActive: 0, testStatus: 'error', lastError: 'x' }),
      conn({ id: 'd', provider: 'kiro', isActive: 1, testStatus: 'error', lastError: 'x' }),
    ])
    expect(parts.active.map((c) => c.id)).toEqual(['a'])
    expect(parts.disabled.map((c) => c.id)).toEqual(['b', 'c'])
    expect(parts.error.map((c) => c.id)).toEqual(['d'])
    expect(parts.banned).toEqual([])
  })
})
