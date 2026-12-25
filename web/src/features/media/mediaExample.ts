import type { ProviderCatalogItem } from '../../shared/lib/providers'
import { resolveQualifiedModel, type MediaModelChoice } from './mediaConfig'
import type { MediaKind } from './mediaTypes'

// Pure request/example builders for the media Example card: the default
// input per kind, the endpoint, the copyable curl, the placeholder
// response, and the live-test request. The card owns state and fetching;
// every string it shows or sends is assembled here from values alone.

export interface MediaExampleInputs {
  provider: ProviderCatalogItem
  kind: MediaKind
  mediaModels: MediaModelChoice[]
  selectedModelId: string
  selectedModelObj: MediaModelChoice | null
  activeApiKey: string
  exampleInput: string
  exampleQuestion: string
  selectedVoice: string
  ttsResponseFormat: string
  sttResponseFormat: string
  searchType: string
  maxResults: number
  country: string
  language: string
  fetchFormat: string
  fetchMaxChars: number
}

export function exampleInputDefault(kind: MediaKind): string {
  if (kind === 'video') return 'A serene lake at sunset'
  if (kind === 'image') return 'A cute cat wearing a hat'
  if (kind === 'tts') return 'Hello, this is a text to speech test.'
  if (kind === 'stt') return 'audio.mp3'
  if (kind === 'embedding') return 'The quick brown fox jumps over the lazy dog'
  if (kind === 'systemone')
    return 'My payments have failed for three days and I am losing sales. Please help now.'
  if (kind === 'webSearch') return 'What is the latest news about AI?'
  return 'https://example.com'
}

export function exampleEndpoint(kind: MediaKind, origin: string): string {
  if (kind === 'video') return `${origin}/v1/videos/generations`
  if (kind === 'image') return `${origin}/v1/images/generations`
  if (kind === 'tts') return `${origin}/v1/audio/speech`
  if (kind === 'stt') return `${origin}/v1/audio/transcriptions`
  if (kind === 'embedding') return `${origin}/v1/embeddings`
  if (kind === 'systemone') return `${origin}/v1/systemone`
  if (kind === 'webSearch') return `${origin}/v1/search`
  return `${origin}/v1/web/fetch`
}

function qualifiedModel(inputs: MediaExampleInputs): string {
  const defaultModel = inputs.selectedModelId || inputs.mediaModels[0]?.id || ''
  return resolveQualifiedModel(inputs.provider, defaultModel)
}

function systemoneBody(inputs: MediaExampleInputs, model: string): Record<string, unknown> {
  return inputs.selectedModelObj?.payloadShape === 'fields'
    ? {
        model,
        state: inputs.exampleInput,
        fields: { probe: { type: 'text', instructions: inputs.exampleQuestion } },
      }
    : {
        model,
        state: inputs.exampleInput,
        questions: { is_urgent: { type: 'noul', instructions: inputs.exampleQuestion } },
      }
}

function searchBody(inputs: MediaExampleInputs): Record<string, unknown> {
  const extra: Record<string, unknown> = {
    search_type: inputs.searchType,
    max_results: inputs.maxResults,
  }
  if (inputs.country.trim()) extra.country = inputs.country.trim()
  if (inputs.language.trim()) extra.language = inputs.language.trim()
  return {
    model: inputs.provider.alias || inputs.provider.id,
    query: inputs.exampleInput,
    ...extra,
  }
}

function fetchBody(inputs: MediaExampleInputs): Record<string, unknown> {
  const reqObj: Record<string, unknown> = {
    model: inputs.provider.alias || inputs.provider.id,
    url: inputs.exampleInput,
    format: inputs.fetchFormat,
  }
  if (inputs.fetchMaxChars > 0) reqObj.max_characters = inputs.fetchMaxChars
  return reqObj
}

export function buildExampleCurl(inputs: MediaExampleInputs, origin: string): string {
  const { kind, exampleInput, exampleQuestion, selectedVoice, sttResponseFormat } = inputs
  const key = inputs.activeApiKey || 'YOUR_KEY'
  const model = qualifiedModel(inputs)

  if (kind === 'video') {
    return `curl -X POST ${origin}/v1/videos/generations \\\n  -H "Content-Type: application/json" \\\n  -H "Authorization: Bearer ${key}" \\\n  -d '{"model":"${model}","prompt":"${exampleInput || 'A serene lake at sunset'}"}'`
  }
  if (kind === 'image') {
    return `curl -X POST ${origin}/v1/images/generations \\\n  -H "Content-Type: application/json" \\\n  -H "Authorization: Bearer ${key}" \\\n  -d '{"model":"${model}","prompt":"${exampleInput || 'A cute cat wearing a hat'}","n":1,"size":"auto","quality":"auto","background":"auto","image_detail":"high","output_format":"png"}'`
  }
  if (kind === 'embedding') {
    return `curl -X POST ${origin}/v1/embeddings \\\n  -H "Content-Type: application/json" \\\n  -H "Authorization: Bearer ${key}" \\\n  -d '{"model":"${model}","input":"${exampleInput || 'The quick brown fox jumps over the lazy dog'}"}'`
  }
  if (kind === 'tts') {
    return `curl -X POST ${origin}/v1/audio/speech \\\n  -H "Content-Type: application/json" \\\n  -H "Authorization: Bearer ${key}" \\\n  -d '{"model":"${model}/${selectedVoice || 'alloy'}","input":"${exampleInput || 'Hello, this is a text to speech test.'}"}' \\\n  --output speech.mp3`
  }
  if (kind === 'stt') {
    return `curl -X POST ${origin}/v1/audio/transcriptions \\\n  -H "Authorization: Bearer ${key}" \\\n  -F "file=@${exampleInput || 'audio.mp3'}" \\\n  -F "model=${model}" \\\n  -F "response_format=${sttResponseFormat}"`
  }
  if (kind === 'systemone') {
    if (inputs.selectedModelObj?.payloadShape === 'fields') {
      return `curl -X POST ${origin}/v1/systemone \\\n  -H "Content-Type: application/json" \\\n  -H "Authorization: Bearer ${key}" \\\n  -d '{"model":"${model}","state":"${exampleInput}","fields":{"probe":{"type":"text","instructions":"${exampleQuestion}"}}}'`
    }
    return `curl -X POST ${origin}/v1/systemone \\\n  -H "Content-Type: application/json" \\\n  -H "Authorization: Bearer ${key}" \\\n  -d '{"model":"${model}","state":"${exampleInput}","questions":{"is_urgent":{"type":"noul","instructions":"${exampleQuestion}"}}}'`
  }
  if (kind === 'webSearch') {
    return `curl -X POST ${origin}/v1/search \\\n  -H "Content-Type: application/json" \\\n  -H "Authorization: Bearer ${key}" \\\n  -d '${JSON.stringify(searchBody(inputs))}'`
  }
  if (kind === 'webFetch') {
    return `curl -X POST ${origin}/v1/web/fetch \\\n  -H "Content-Type: application/json" \\\n  -H "Authorization: Bearer ${key}" \\\n  -d '${JSON.stringify(fetchBody(inputs))}'`
  }
  return ''
}

export function defaultExampleResponse(kind: MediaKind, selectedModelId: string): string {
  if (kind === 'video') return `{\n  "data": [\n    { "url": "https://..." }\n  ]\n}`
  if (kind === 'image')
    return `{\n  "data": [\n    { "url": "https://...", "b64_json": "..." }\n  ]\n}`
  if (kind === 'tts')
    return `// Audio generated (binary MP3)\n// Or response_format=json:\n{\n  "format": "mp3",\n  "audio": "//NExAANa..."\n}`
  if (kind === 'stt') return `{\n  "text": "Hello world..."\n}`
  if (kind === 'embedding')
    return `{\n  "object": "list",\n  "data": [{\n    "object": "embedding",\n    "index": 0,\n    "embedding": [0.002301, -0.019212, 0.004815, ...]\n  }],\n  "model": "${selectedModelId || 'default'}",\n  "usage": { "prompt_tokens": 9, "total_tokens": 9 }\n}`
  if (kind === 'systemone')
    return `{\n  "model": "${selectedModelId || 'jev-1.13'}",\n  "answers": {\n    "is_urgent": { "type": "noul", "noul": 0.99 }\n  },\n  "usage": { "input_tokens": 312, "output_tokens": 48 }\n}`
  if (kind === 'webSearch')
    return `{\n  "results": [\n    { "title": "Example Domain", "url": "https://example.com", "snippet": "Hello world..." }\n  ]\n}`
  return `{\n  "title": "Example Domain",\n  "text": "Hello world..."\n}`
}

export interface MediaExampleRequest {
  url: string
  init: RequestInit
}

// The live-test request for the kind, or null for a kind with no runner.
// Headers carry the dashboard key and the pinned connection when chosen.
export function buildExampleRequest(
  inputs: MediaExampleInputs,
  selectedConnId: string
): MediaExampleRequest | null {
  const { kind, exampleInput, selectedVoice, ttsResponseFormat, sttResponseFormat } = inputs
  const model = qualifiedModel(inputs)
  const headers: Record<string, string> = {}
  if (inputs.activeApiKey) headers['Authorization'] = `Bearer ${inputs.activeApiKey}`
  if (selectedConnId) {
    headers['x-connection-id'] = selectedConnId
    headers['x-provider-connection-id'] = selectedConnId
  }
  const json = (url: string, body: Record<string, unknown>): MediaExampleRequest => ({
    url,
    init: {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
    },
  })

  if (kind === 'video') {
    return json('/v1/videos/generations', { model, prompt: exampleInput })
  }
  if (kind === 'image') {
    return json('/v1/images/generations', {
      model,
      prompt: exampleInput,
      n: 1,
      size: 'auto',
      quality: 'auto',
      background: 'auto',
      image_detail: 'high',
      output_format: 'png',
    })
  }
  if (kind === 'tts') {
    return json(`/v1/audio/speech?response_format=${ttsResponseFormat || 'json'}`, {
      model: `${model}/${selectedVoice || 'alloy'}`,
      input: exampleInput,
      voice: selectedVoice || 'alloy',
      response_format: ttsResponseFormat || 'json',
    })
  }
  if (kind === 'stt') {
    const formData = new FormData()
    formData.append('model', model)
    formData.append('response_format', sttResponseFormat || 'json')
    const dummyBlob = new Blob(['ID3...'], { type: 'audio/mp3' })
    formData.append('file', dummyBlob, exampleInput || 'audio.mp3')
    return {
      url: '/v1/audio/transcriptions',
      init: { method: 'POST', headers, body: formData },
    }
  }
  if (kind === 'embedding') {
    return json('/v1/embeddings', { model, input: exampleInput })
  }
  if (kind === 'systemone') {
    return json('/v1/systemone', systemoneBody(inputs, model))
  }
  if (kind === 'webSearch') {
    return json('/v1/search', searchBody(inputs))
  }
  if (kind === 'webFetch') {
    return json('/v1/web/fetch', fetchBody(inputs))
  }
  return null
}
