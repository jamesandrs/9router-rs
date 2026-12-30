import { describe, expect, it } from 'vitest'
import { buildOmpGuide, ompBaseUrl } from './ompGuide'

describe('omp guide builder', () => {
  it('keyed variant names the env var, never a real key', () => {
    const guide = buildOmpGuide({ origin: 'http://127.0.0.1:20128', hasApiKey: true })
    expect(guide.baseUrl).toBe('http://127.0.0.1:20128/v1')
    expect(guide.yaml).toContain('    apiKey: NINEROUTER_API_KEY')
    expect(guide.yaml).not.toContain('auth: none')
    expect(guide.exportLine).toBe('export NINEROUTER_API_KEY=<your-9router-api-key>')
    const text = guide.instructions.join('\n')
    expect(text).toContain('Bearer $NINEROUTER_API_KEY')
    expect(text).not.toMatch(/sk-[A-Za-z0-9]/)
  })

  it('no-key variant uses auth: none with no apiKey line', () => {
    const guide = buildOmpGuide({ origin: 'http://localhost:20130', hasApiKey: false })
    expect(guide.baseUrl).toBe('http://127.0.0.1:20130/v1')
    expect(guide.yaml).toContain('    auth: none')
    expect(guide.yaml).not.toContain('apiKey:')
    expect(guide.exportLine).toBeNull()
  })

  it('both variants: discovery, authHeader, no static models list', () => {
    for (const hasApiKey of [true, false]) {
      const guide = buildOmpGuide({ origin: 'https://router.example.ts.net:8443', hasApiKey })
      // Loopback host, origin port — omp is local even
      // when the dashboard came via a tunnel name.
      expect(guide.baseUrl).toBe('http://127.0.0.1:8443/v1')
      expect(guide.yaml).toContain('    api: openai-completions')
      expect(guide.yaml).toContain('    authHeader: true')
      expect(guide.yaml).toContain('      type: openai-models-list')
      expect(guide.yaml).not.toContain('models:')
      expect(guide.instructions.join('\n')).toContain('ollama-local/')
      expect(guide.instructions.join('\n')).toContain('omp models refresh 9router')
    }
  })

  it('falls back to the default port without an origin port', () => {
    expect(ompBaseUrl('http://127.0.0.1')).toBe('http://127.0.0.1:20128/v1')
    expect(ompBaseUrl('not a url')).toBe('http://127.0.0.1:20128/v1')
  })
})
