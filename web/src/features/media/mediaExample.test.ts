import { describe, expect, it } from 'vite-plus/test'
import type { ProviderConnection } from '../../api/client'
import type { ProviderCatalogItem } from '../../shared/lib/providers'
import {
  effectiveMediaConfig,
  isConnKindActive,
  mediaConfigRows,
  mergeMediaModels,
  resolveQualifiedModel,
  type MediaProviderItem,
} from './mediaConfig'
import {
  buildExampleCurl,
  buildExampleRequest,
  defaultExampleResponse,
  exampleEndpoint,
  exampleInputDefault,
  type MediaExampleInputs,
} from './mediaExample'

const provider = {
  id: 'acme',
  name: 'Acme',
  alias: 'ac',
  category: 'apikey',
} as ProviderCatalogItem

function inputs(partial: Partial<MediaExampleInputs> = {}): MediaExampleInputs {
  return {
    provider,
    kind: 'embedding',
    mediaModels: [{ id: 'embed-1' }],
    selectedModelId: 'embed-1',
    selectedModelObj: { id: 'embed-1' },
    activeApiKey: 'sk-test',
    exampleInput: 'hello',
    exampleQuestion: 'Urgent?',
    selectedVoice: 'alloy',
    ttsResponseFormat: 'json',
    sttResponseFormat: 'json',
    searchType: 'web',
    maxResults: 5,
    country: '',
    language: '',
    fetchFormat: 'markdown',
    fetchMaxChars: 0,
    ...partial,
  }
}

describe('mediaExample builders', () => {
  it('defaults input and endpoint per kind', () => {
    expect(exampleInputDefault('image')).toBe('A cute cat wearing a hat')
    expect(exampleInputDefault('webFetch')).toBe('https://example.com')
    expect(exampleEndpoint('tts', 'http://x')).toBe('http://x/v1/audio/speech')
    expect(exampleEndpoint('webSearch', 'http://x')).toBe('http://x/v1/search')
  })

  it('builds the embedding curl with qualified model and key', () => {
    const curl = buildExampleCurl(inputs(), 'http://localhost:20130')
    expect(curl).toContain('curl -X POST http://localhost:20130/v1/embeddings')
    expect(curl).toContain('"model":"ac/embed-1"')
    expect(curl).toContain('Authorization: Bearer sk-test')
    expect(curl).toContain('"input":"hello"')
  })

  it('builds search curl from typed extras, omitting blank filters', () => {
    const curl = buildExampleCurl(
      inputs({ kind: 'webSearch', exampleInput: 'news', country: ' ID ' }),
      'http://x'
    )
    expect(curl).toContain('"model":"ac"')
    expect(curl).toContain('"search_type":"web"')
    expect(curl).toContain('"country":"ID"')
    expect(curl).not.toContain('language')
  })

  it('systemone fields shape follows payloadShape', () => {
    const fields = buildExampleCurl(
      inputs({
        kind: 'systemone',
        selectedModelObj: { id: 'jev', payloadShape: 'fields' },
      }),
      'http://x'
    )
    expect(fields).toContain('"fields":{"probe"')
    const questions = buildExampleCurl(inputs({ kind: 'systemone' }), 'http://x')
    expect(questions).toContain('"questions":{"is_urgent"')
  })

  it('placeholder response names the selected model', () => {
    expect(defaultExampleResponse('embedding', 'embed-1')).toContain('"model": "embed-1"')
    expect(defaultExampleResponse('systemone', '')).toContain('"model": "jev-1.13"')
  })

  it('live request carries auth and pinned connection headers', () => {
    const req = buildExampleRequest(inputs(), 'conn-1')
    expect(req?.url).toBe('/v1/embeddings')
    expect(req?.init.method).toBe('POST')
    expect(req?.init.headers).toMatchObject({
      Authorization: 'Bearer sk-test',
      'x-connection-id': 'conn-1',
      'Content-Type': 'application/json',
    })
    expect(typeof req?.init.body).toBe('string')
    if (typeof req?.init.body === 'string') {
      expect(JSON.parse(req.init.body)).toEqual({ model: 'ac/embed-1', input: 'hello' })
    }
  })

  it('stt live request is multipart without a JSON content type', () => {
    const req = buildExampleRequest(inputs({ kind: 'stt', exampleInput: 'a.mp3' }), '')
    expect(req?.url).toBe('/v1/audio/transcriptions')
    expect(req?.init.body).toBeInstanceOf(FormData)
    expect(req?.init.headers).not.toHaveProperty('Content-Type')
  })
})

describe('mediaConfig', () => {
  it('resolves qualified model ids once', () => {
    expect(resolveQualifiedModel(provider, 'embed-1')).toBe('ac/embed-1')
    expect(resolveQualifiedModel(provider, 'ac/embed-1')).toBe('ac/embed-1')
    expect(resolveQualifiedModel(provider, 'acme/embed-1')).toBe('acme/embed-1')
    expect(resolveQualifiedModel(provider, '')).toBe('ac')
  })

  it('merges live/custom models without duplicating builtin ids', () => {
    const merged = mergeMediaModels(
      [{ id: 'a' }, { id: 'b' }],
      [{ id: 'b' }, { id: 'c' }],
      [{ id: 'c' }, { id: 'd' }]
    )
    // Custom 'c' duplicates the live entry by design of the original merge:
    // dedupe is against builtin ids only.
    expect(merged.map((m) => m.id)).toEqual(['a', 'b', 'c', 'c', 'd'])
  })

  it('connection kind-active honors global, media and per-kind switches', () => {
    const base = { isActive: 1 } as ProviderConnection
    expect(isConnKindActive(base, 'tts')).toBe(true)
    expect(isConnKindActive({ ...base, isActive: 0 }, 'tts')).toBe(false)
    expect(isConnKindActive({ ...base, mediaEnabled: false }, 'tts')).toBe(false)
    expect(
      isConnKindActive({ ...base, providerSpecificData: { disabledKinds: ['tts'] } }, 'tts')
    ).toBe(false)
    expect(
      isConnKindActive({ ...base, providerSpecificData: { disabledKinds: ['stt'] } }, 'tts')
    ).toBe(true)
  })

  it('effective config prefers declared per-kind config, rows format values', () => {
    const item = {
      ...provider,
      ttsConfig: { mode: 'api', costPerQuery: 0, baseUrl: 'https://api.example' },
    } as MediaProviderItem
    const config = effectiveMediaConfig(item, 'tts', [])
    const rows = mediaConfigRows(config)
    expect(rows.map((r) => [r.label, r.value])).toEqual([
      ['Mode', 'api'],
      ['Endpoint', 'https://api.example'],
      ['Cost / call', 'Free'],
    ])
    expect(rows[1].isLink).toBe(true)
    expect(rows[1].raw).toBe('https://api.example')
  })

  it('webSearch falls back to chat-completions with first model', () => {
    const config = effectiveMediaConfig(provider as MediaProviderItem, 'webSearch', [
      { id: 'search-1' },
    ])
    expect(config).toEqual({ mode: 'chat-completions', defaultModel: 'search-1' })
  })
})
