import { describe, expect, it } from 'vitest'
import { buildToolsCatalog } from './toolsCatalog'

describe('omp guide', () => {
  it('uses discovery, not a static models list (docs/OMP.md shape)', () => {
    const omp = buildToolsCatalog({
      localOrigin: 'http://127.0.0.1:20128',
      snippetApiKey: 'sk-test',
      noApiKey: false,
      autoCompactWindow: 'default',
      enable1mContext: false,
    }).find((tool) => tool.id === 'omp')
    expect(omp).toBeDefined()
    const text = (omp?.instructions ?? []).join('\n')
    expect(text).toContain('discovery:')
    expect(text).toContain('type: openai-models-list')
    expect(text).toContain('authHeader: true')
    expect(text).toContain('apiKey: NINEROUTER_API_KEY')
    expect(text).toContain('baseUrl: http://127.0.0.1:20128/v1')
    expect(text).not.toContain('models:')
    expect(text).not.toContain('kr/claude-sonnet-4.5')
    expect(text).toContain('omp models refresh 9router')
    // The snippet key is never embedded in the omp card:
    // the env var name rides models.yml instead.
    expect(text).not.toContain('sk-test')
    expect(text).toContain('export NINEROUTER_API_KEY=<your-9router-api-key>')
  })

  it('no-key instance gets the auth: none variant', () => {
    const omp = buildToolsCatalog({
      localOrigin: 'http://127.0.0.1:20128',
      snippetApiKey: '<your-9router-api-key>',
      noApiKey: true,
      autoCompactWindow: 'default',
      enable1mContext: false,
    }).find((tool) => tool.id === 'omp')
    const text = (omp?.instructions ?? []).join('\n')
    expect(text).toContain('auth: none')
    expect(text).not.toContain('apiKey: NINEROUTER_API_KEY')
    expect(text).toContain('type: openai-models-list')
  })
})

import { connectCommandFor } from './toolsCatalog'

const base = {
  localOrigin: 'http://127.0.0.1:20128',
  snippetApiKey: 'sk-test',
  noApiKey: false,
  autoCompactWindow: 'default' as const,
  enable1mContext: false,
}

describe('connect commands + model slots', () => {
  it('claude tiers are separate slots passed as tier flags', () => {
    const claude = buildToolsCatalog(base).find((t) => t.id === 'claude')!
    expect(claude.discovery).toBe(false)
    expect(claude.modelSlots?.map((s) => s.key)).toEqual(
      expect.arrayContaining(['haiku', 'sonnet', 'opus'])
    )
    expect(
      connectCommandFor(claude, {
        haiku: 'kc/intellect',
        sonnet: 'kr/claude-sonnet-4.5',
        opus: 'agy/gemini-helium-high',
      })
    ).toBe(
      '9router-rs connect --claude-code --haiku kc/intellect --sonnet kr/claude-sonnet-4.5 --opus agy/gemini-helium-high'
    )
    const manual = buildToolsCatalog({
      ...base,
      selectedModels: {
        haiku: 'kc/intellect',
        sonnet: 'kr/claude-sonnet-4.5',
        opus: 'agy/gemini-helium-high',
      },
    }).find((t) => t.id === 'claude')!
    const text = (manual.instructions ?? []).join('\n')
    expect(text).toContain('ANTHROPIC_DEFAULT_HAIKU_MODEL')
    expect(text).toContain('kc/intellect')
    expect(text).toContain('ANTHROPIC_DEFAULT_OPUS_MODEL')
  })

  it('omp declares discovery and role slots; codex/opencode/pi slots are real', () => {
    const tools = buildToolsCatalog(base)
    const omp = tools.find((t) => t.id === 'omp')!
    expect(omp.discovery).toBe(true)
    expect(omp.modelSlots?.map((s) => s.key)).toEqual(['default', 'smol', 'slow'])
    expect(connectCommandFor(omp, { smol: 'kc/intellect' })).toBe(
      '9router-rs connect --omp --smol-model kc/intellect'
    )
    expect(tools.find((t) => t.id === 'codex')!.modelSlots?.map((s) => s.key)).toEqual([
      'model',
      'subagent',
    ])
    expect(tools.find((t) => t.id === 'opencode')!.modelSlots?.map((s) => s.key)).toEqual([
      'model',
      'small',
      'explorer',
    ])
    expect(tools.find((t) => t.id === 'cline')!.modelSlots?.map((s) => s.key)).toEqual([
      'model',
      'plan',
    ])
    // Antigravity: no connect writer, no MITM claim.
    const ag = tools.find((t) => t.id === 'antigravity')!
    expect(ag.connectFlag).toBeUndefined()
    expect(connectCommandFor(ag, {})).toBeNull()
    expect(ag.name).not.toContain('MITM')
    expect((ag.instructions ?? []).join('\n')).not.toMatch(/MITM|intercept|HTTP_PROXY/)
  })

  it('manual pi snippet reflects selected model; exact icons restored', () => {
    const tools = buildToolsCatalog({ ...base, selectedModels: { model: 'oc/big-pickle' } })
    const pi = tools.find((t) => t.id === 'pi')!
    expect((pi.instructions ?? []).join('\n')).toContain('oc/big-pickle')
    expect(pi.image).toBe('/providers/pi.svg')
    expect(tools.find((t) => t.id === 'omp')!.image).toBe('/providers/omp.svg')
    expect(tools.find((t) => t.id === 'claude')!.image).toBe('/providers/claude.svg')
    expect(tools.find((t) => t.id === 'cowork')!.image).toBe('/providers/claude.svg')
    expect(tools.find((t) => t.id === 'codex')!.image).toBe('/providers/codex.svg')
    expect(tools.find((t) => t.id === 'devin')!.image).toBe('/providers/devin-cli.svg')
    expect(tools.find((t) => t.id === 'grok-build')!.image).toBe('/providers/grok-cli.svg')
    expect(tools.find((t) => t.id === 'opencode')!.image).toBe('/providers/opencode.svg')
    expect(tools.find((t) => t.id === 'kilo')!.image).toBe('/providers/kilocode.svg')
  })
})
