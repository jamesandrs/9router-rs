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
