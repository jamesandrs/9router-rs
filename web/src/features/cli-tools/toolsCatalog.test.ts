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
  })
})
