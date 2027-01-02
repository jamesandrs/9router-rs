/**
 * Exact provider artwork sweep.
 *
 * Every surface that draws a provider or CLI-tool tile asks for
 * `/providers/<stem>.svg`. The stems below are the exact asset names in the
 * 9router-go reference tree (`web/public/providers/`, 202 files): PNGs are
 * embedded as SVG data-URI wrappers (the `pi.svg` precedent, because the
 * connector rejects binary PNGs) and real SVGs are copied as-is, both keeping
 * the `.svg` name. A stem that is not on disk is a 404 per tile before the
 * initials-badge fallback, and a stem that resolves to a *different*
 * provider's mark (the old placeholder initials, or a brand alias where an
 * exact asset exists) is a wrong logo, not a fallback.
 */
import { existsSync, readFileSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
import { getIconPath } from './providerIcons'
import { buildToolsCatalog } from '../../features/cli-tools/toolsCatalog'
import { PROVIDER_ID_TO_ALIAS } from './models'

const PROVIDERS_DIR = join(import.meta.dirname, '..', '..', '..', 'public', 'providers')

function stemOf(path: string): string {
  return path.replace('/providers/', '').replace(/\.svg$/, '')
}

/** Runtime catalog providers with exact artwork (Antigravity lane removed). */
const CATALOG_ICONS: Record<string, string> = {
  opencode: 'opencode',
  kilocode: 'kilocode',
  'ollama-local': 'ollama-local',
  gemini: 'gemini',
  tokenharbor: 'tokenharbor',
  cf: 'cloudflare-ai',
  glm: 'glm',
  ollama: 'ollama',
  openai: 'openai',
  anthropic: 'anthropic',
  openrouter: 'openrouter',
  kiro: 'kiro',
  qoder: 'qoder',
  'minimax-code': 'minimax-code',
  'minimax-code-global': 'minimax-code-global',
  copilot: 'copilot',
  ovh: 'ovh',
  workbuddy: 'workbuddy',
}

/** CLI tools whose exact asset is filed under another stem. */
const CLI_ICON_EXCEPTIONS: Record<string, string> = {
  devin: 'devin-cli',
  'grok-build': 'grok-cli',
  kilo: 'kilocode',
  // Claude Cowork ships no asset of its own; it wears the Claude brand mark.
  cowork: 'claude',
}

/**
 * Model-publisher ids with no exact reference asset. They keep a brand alias
 * (zcode/chatgpt/qoder-team/antigravity spellings) or the initials badge
 * (totu-ai/nodecode/atlara) instead of a fabricated logo.
 */
const NO_EXACT_ASSET = new Set([
  'zcode',
  'totu-ai',
  'nodecode',
  'atlara',
  'antigravity-cli',
  'agy',
  'ag',
  'chatgpt',
  'qoder-team',
])

describe('exact provider icons', () => {
  it('ships the exact asset for every catalog provider', () => {
    const missing: string[] = []
    for (const [id, stem] of Object.entries(CATALOG_ICONS)) {
      const path = getIconPath(id)
      if (stemOf(path) !== stem || !existsSync(join(PROVIDERS_DIR, `${stem}.svg`))) {
        missing.push(`${id} -> ${path} (want /providers/${stem}.svg)`)
      }
    }
    expect(missing).toEqual([])
  })

  it('ships an exact image for all 28 CLI tools', () => {
    const tools = buildToolsCatalog({
      localOrigin: 'http://127.0.0.1:20128',
      snippetApiKey: 'sk-test',
      noApiKey: false,
      autoCompactWindow: 'default',
      enable1mContext: false,
    })
    expect(tools).toHaveLength(28)
    const missing: string[] = []
    for (const tool of tools) {
      const stem = CLI_ICON_EXCEPTIONS[tool.id] ?? tool.id
      if (
        tool.image !== `/providers/${stem}.svg` ||
        !existsSync(join(PROVIDERS_DIR, `${stem}.svg`))
      ) {
        missing.push(`${tool.id} -> ${tool.image ?? '(no image)'} (want /providers/${stem}.svg)`)
      }
    }
    expect(missing).toEqual([])
  })

  it('ships the exact asset for every model-publisher id that has one', () => {
    const missing: string[] = []
    for (const id of Object.keys(PROVIDER_ID_TO_ALIAS)) {
      if (NO_EXACT_ASSET.has(id)) continue
      const path = getIconPath(id)
      if (stemOf(path) !== id || !existsSync(join(PROVIDERS_DIR, `${id}.svg`))) {
        missing.push(`${id} -> ${path}`)
      }
    }
    expect(missing).toEqual([])
  })

  it('ships the exact OVHcloud mark for ovh/ovhcloud', () => {
    for (const id of ['ovh', 'ovhcloud']) {
      expect(getIconPath(id)).toBe(`/providers/${id}.svg`)
      expect(existsSync(join(PROVIDERS_DIR, `${id}.svg`)), id).toBe(true)
    }
  })

  it('resolves wb alias to the WorkBuddy mark', () => {
    expect(getIconPath('wb')).toBe('/providers/workbuddy.svg')
  })

  it('ships the workbuddy mark', () => {
    for (const id of ['workbuddy']) {
      expect(getIconPath(id)).toBe(`/providers/${id}.svg`)
      expect(existsSync(join(PROVIDERS_DIR, `${id}.svg`)), id).toBe(true)
    }
  })

  it('resolves the alias spellings to their exact marks', () => {
    expect(getIconPath('cf')).toBe('/providers/cloudflare-ai.svg')
    expect(getIconPath('cloudflare-ai')).toBe('/providers/cloudflare-ai.svg')
    expect(getIconPath('anthropic-compatible-x')).toBe('/providers/anthropic-m.svg')
    expect(getIconPath('anthropic-m')).toBe('/providers/anthropic-m.svg')
    expect(getIconPath('anthropic')).toBe('/providers/anthropic.svg')
    // Reachable even though neither is a runtime catalog row.
    expect(getIconPath('kilo-gateway')).toBe('/providers/kilo-gateway.svg')
    expect(getIconPath('opencode-zen')).toBe('/providers/opencode-zen.svg')
    // Qoder CN is a distinct mark, not the global Qoder logo.
    expect(getIconPath('qoder-cn')).toBe('/providers/qoder-cn.svg')
    expect(getIconPath('qdcn')).toBe('/providers/qoder-cn.svg')
    expect(getIconPath('qoder')).toBe('/providers/qoder.svg')
    expect(readFileSync(join(PROVIDERS_DIR, 'qoder-cn.svg'), 'utf8')).not.toBe(
      readFileSync(join(PROVIDERS_DIR, 'qoder.svg'), 'utf8')
    )
  })

  it('makes every shipped file reachable through getIconPath', () => {
    // Alias copies resolve to their target; every other stem is its own mark.
    const aliasCopies: Record<string, string> = {
      cf: 'cloudflare-ai',
      gh: 'copilot',
      'github-copilot': 'copilot',
      qd: 'qoder',
      qdcn: 'qoder-cn',
      qdteam: 'qoder',
      mmc: 'minimax-code',
      mmg: 'minimax-code-global',
    }
    const files = readdirSync(PROVIDERS_DIR)
    expect(files).toHaveLength(168)
    const unreachable = files
      .map((f) => f.replace(/\.svg$/, ''))
      .filter((stem) => getIconPath(stem) !== `/providers/${aliasCopies[stem] ?? stem}.svg`)
    expect(unreachable).toEqual([])
  })

  it('keeps the Antigravity mark for historical log labels only', () => {
    for (const id of ['antigravity', 'antigravity-cli', 'ag', 'agy']) {
      expect(getIconPath(id), id).toBe('/providers/antigravity.svg')
    }
    expect(existsSync(join(PROVIDERS_DIR, 'antigravity.svg'))).toBe(true)
    expect(existsSync(join(PROVIDERS_DIR, 'agy-acp.svg'))).toBe(false)
  })

  it('keeps the initials badge only where no exact asset exists', () => {
    for (const id of ['totu-ai', 'nodecode', 'atlara']) {
      expect(existsSync(join(PROVIDERS_DIR, `${id}.svg`)), id).toBe(false)
    }
  })
})
