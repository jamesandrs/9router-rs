import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
import { gettingStartedTutorial, resolveProviderTutorial } from './providerTutorial'

function allText(tutorial: ReturnType<typeof resolveProviderTutorial>): string {
  return [
    tutorial.title,
    tutorial.badge,
    tutorial.summary,
    ...tutorial.steps.flatMap((s) => [s.title, s.body]),
    ...tutorial.warnings,
  ].join('\n')
}

describe('provider setup tutorials', () => {
  it('free no-auth lanes (zen/opencode) say no key is needed and warn about 429', () => {
    for (const providerId of ['opencode', 'zen']) {
      const tutorial = resolveProviderTutorial({
        providerId,
        providerName: 'OpenCode',
        category: 'free',
        noAuth: true,
      })
      expect(tutorial.badge).toContain('no key')
      expect(allText(tutorial)).toContain('429')
      expect(allText(tutorial)).toContain('Sync Models')
    }
  })

  it('kilo free tier needs no key to start', () => {
    const tutorial = resolveProviderTutorial({
      providerId: 'kilocode',
      providerName: 'Kilo Code',
      category: 'freeTier',
    })
    expect(tutorial.badge).toContain('Free')
    expect(allText(tutorial)).toContain('Sync Models')
  })

  it('gemini and tokenharbor are API-key guides with the catalog key link', () => {
    const gemini = resolveProviderTutorial({
      providerId: 'gemini',
      providerName: 'Gemini',
      category: 'apikey',
      apiKeyUrl: 'https://example.invalid/gemini-key',
    })
    expect(gemini.badge).toBe('API Key')
    expect(gemini.keyUrl).toBe('https://example.invalid/gemini-key')
    expect(allText(gemini)).toContain('Google AI Studio')

    const harbor = resolveProviderTutorial({
      providerId: 'tokenharbor',
      providerName: 'TokenHarbor',
      category: 'apikey',
      signupUrl: 'https://example.invalid/harbor',
    })
    expect(harbor.keyUrl).toBe('https://example.invalid/harbor')
    expect(allText(harbor)).toContain('aggregator')
  })

  it('cf/glm/ollama guides name account id, plan limits and colon ids', () => {
    const cf = resolveProviderTutorial({
      providerId: 'cf',
      providerName: 'Cloudflare Workers AI',
      category: 'apikey',
      signupUrl: 'https://example.invalid/cf',
    })
    expect(cf.keyUrl).toBe('https://example.invalid/cf')
    expect(allText(cf)).toContain('10,000 Neurons')
    expect(allText(cf)).toContain('00:00 UTC')
    expect(allText(cf)).toContain('Account ID')
    expect(allText(cf)).toContain('cf/@cf/')

    const glm = resolveProviderTutorial({
      providerId: 'glm',
      providerName: 'GLM Coding Plan',
      category: 'apikey',
    })
    expect(allText(glm)).toContain('officially supported tools')
    expect(allText(glm)).toContain('glm/glm-5.4')
    expect(allText(glm)).toContain('pay-as-you-go')

    const ollama = resolveProviderTutorial({
      providerId: 'ollama',
      providerName: 'Ollama Cloud',
      category: 'apikey',
    })
    expect(allText(ollama)).toContain('ollama/qwen3:32b')
    expect(allText(ollama)).toContain(':cloud')
  })

  it('ollama-local is keyless loopback with login + opt-in, not cloud', () => {
    const tutorial = resolveProviderTutorial({
      providerId: 'ollama-local',
      providerName: 'Ollama Local',
      category: 'free',
    })
    const text = allText(tutorial)
    expect(tutorial.badge).toContain('no key')
    expect(text).toContain('http://127.0.0.1:11434/v1')
    expect(text).toContain('dashboard login')
    expect(text).toContain('private networking')
    expect(text).toContain('ollama-local/qwen3:32b')
    expect(text).not.toContain('create an API key')
  })

  it('kiro is honest about default-off ToS risk and its methods', () => {
    const tutorial = resolveProviderTutorial({
      providerId: 'kiro',
      providerName: 'Kiro',
      category: 'oauth',
    })
    const text = allText(tutorial)
    expect(tutorial.badge).toContain('default off')
    expect(text).toContain('acknowledgement')
    expect(text).toContain('AWS Builder ID')
    expect(text).toMatch(/terms/i)
    expect(text).toContain('50 credits')
  })

  it('antigravity is honest about default-off ToS risk and Google sign-in', () => {
    const tutorial = resolveProviderTutorial({
      providerId: 'antigravity',
      providerName: 'Antigravity',
      category: 'oauth',
    })
    const text = allText(tutorial)
    expect(tutorial.badge).toContain('default off')
    expect(text).toContain('Google')
    expect(text).toMatch(/restrict or ban/)
    expect(text).toContain('caps')
    // Sign-in method separation (board slice 1): Google OAuth
    // here, manual/Enterprise project here, API key elsewhere.
    expect(text).toContain('manual project')
    expect(text).toContain('separate Google Gemini provider')
    expect(text).toContain('Claude/GPT buckets')
  })

  it('custom nodes get the endpoint/prefix guide', () => {
    const tutorial = resolveProviderTutorial({
      providerId: 'openai-compatible-abc',
      providerName: 'My Gateway',
      isCustomNode: true,
    })
    const text = allText(tutorial)
    expect(tutorial.id).toBe('custom')
    expect(text).toContain('base URL')
    expect(text).toContain('prefix')
  })

  it('unknown providers fall back per category, never to nothing', () => {
    for (const category of ['freeTier', 'apikey', 'oauth', 'webCookie', undefined]) {
      const tutorial = resolveProviderTutorial({
        providerId: 'some-provider',
        providerName: 'Some Provider',
        category,
      })
      expect(tutorial.steps.length).toBeGreaterThanOrEqual(3)
      expect(allText(tutorial)).toContain('Sync Models')
    }
  })

  it('every specific tutorial ends in sync + test guidance', () => {
    for (const providerId of [
      'opencode',
      'kilocode',
      'gemini',
      'tokenharbor',
      'cf',
      'glm',
      'ollama',
      'kiro',
      'antigravity',
    ]) {
      const text = allText(resolveProviderTutorial({ providerId, providerName: providerId }))
      expect(text, providerId).toContain('Sync Models')
      expect(text, providerId).toMatch(/Playground|test/i)
    }
  })

  it('getting-started covers Free, API Key, OAuth, Custom in that order', () => {
    const tutorial = gettingStartedTutorial()
    const titles = tutorial.steps.map((s) => s.title)
    expect(titles[0]).toContain('Free')
    expect(titles[1]).toContain('API Key')
    expect(titles[2]).toContain('OAuth')
    expect(titles[3]).toContain('Custom')
    expect(allText(tutorial)).toContain('default-off')
  })
})

describe('tutorial + request-log wiring (reachability)', () => {
  // No component-mount harness exists, so reachability is pinned by source
  // scan, matching the analytics wiring tests: the panel must be imported
  // AND rendered by both connections surfaces, and the detail tab must
  // consume the caps/header helpers rather than leaving them dead.
  const detail = readFileSync(join(import.meta.dirname, 'ProviderDetailView.svelte'), 'utf8')
  const overview = readFileSync(join(import.meta.dirname, 'ProvidersOverviewGrid.svelte'), 'utf8')
  const requestTab = readFileSync(
    join(import.meta.dirname, '..', 'analytics', 'RequestDetailsTab.svelte'),
    'utf8'
  )

  it('provider detail page renders the tutorial panel', () => {
    expect(detail).toContain("import ProviderTutorialPanel from './ProviderTutorialPanel.svelte'")
    expect(detail).toContain('<ProviderTutorialPanel')
    expect(detail).toContain('resolveProviderTutorial({')
    // Guides ship collapsed (wrapped), never auto-open (Harry 2026-12-31).
    expect(detail).not.toContain('defaultOpen')
  })

  it('connections overview renders the getting-started guide', () => {
    expect(overview).toContain("import ProviderTutorialPanel from './ProviderTutorialPanel.svelte'")
    expect(overview).toContain('gettingStartedTutorial()')
    expect(overview).not.toContain('defaultOpen')
  })

  it('request details tab renders caps and redacted headers', () => {
    expect(requestTab).toContain('detailCaps(selectedDetail)')
    expect(requestTab).toContain('detailHeaders(selectedDetail)')
    expect(requestTab).toContain('redactedDetailForDisplay(selectedDetail)')
    expect(requestTab).toContain('Model Caps')
    expect(requestTab).toContain('Headers (redacted)')
  })
})

describe('cf/glm/ollama guide reachability (Harry 2026-12-31)', () => {
  it('specific guide wins over materialized internal node', () => {
    for (const id of ['cf', 'glm', 'ollama']) {
      const t = resolveProviderTutorial({
        providerId: id,
        providerName: id,
        category: 'apikey',
        isCustomNode: true,
      })
      expect(t.id).toBe(id)
      expect(allText(t)).not.toContain('Add Custom Provider')
    }
    expect(allText(resolveProviderTutorial({ providerId: 'cf', isCustomNode: true }))).toContain(
      'Account ID'
    )
  })
})
