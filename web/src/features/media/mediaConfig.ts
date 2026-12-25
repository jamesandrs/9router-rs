import type { ProviderConnection } from '../../api/client'
import type { ProviderModel } from '../../shared/lib/models'
import type { ProviderCatalogItem } from '../../shared/lib/providers'
import type { MediaKind } from './mediaTypes'

// Pure catalog/config logic for MediaProviderDetail: kind labels and paths,
// connection media-active resolution, model-list merging, qualified model
// ids, and the config-card rows. The component owns state and fetching.

export const KIND_LABELS: Record<string, string> = {
  video: 'Video',
  embedding: 'Embedding',
  tts: 'Text To Speech',
  stt: 'Speech To Text',
  image: 'Text to Image',
  systemone: 'System One',
  webSearch: 'Web Search',
  webFetch: 'Web Fetch',
}

export const KIND_PATHS: Record<string, string> = {
  video: '/dashboard/media-providers/video',
  embedding: '/dashboard/media-providers/embedding',
  tts: '/dashboard/media-providers/tts',
  stt: '/dashboard/media-providers/stt',
  image: '/dashboard/media-providers/image',
  systemone: '/dashboard/media-providers/systemone',
  webSearch: '/dashboard/media-providers/web',
  webFetch: '/dashboard/media-providers/web',
}

// The registry carries per-kind config objects the catalog item type does
// not declare for tts/stt/embedding (search/fetch/systemone are declared).
// Naming them here keeps the reads typed instead of cast through any.
export type MediaProviderItem = ProviderCatalogItem & {
  ttsConfig?: Record<string, unknown>
  sttConfig?: Record<string, unknown>
  embeddingConfig?: Record<string, unknown>
}

export function isConnKindActive(conn: ProviderConnection, kind: MediaKind): boolean {
  if (conn.isActive !== 1) return false
  if (conn.mediaEnabled === false || conn.isMediaActive === false) return false
  const psd = conn.providerSpecificData || {}
  if (psd.mediaEnabled === false || psd.isMediaActive === false) return false
  const disabled = Array.isArray(psd.disabledKinds) ? psd.disabledKinds : conn.disabledKinds || []
  return !disabled.includes(kind) && !disabled.includes('media')
}

export interface MediaModelChoice {
  id: string
  name?: string
  payloadShape?: unknown
  [key: string]: unknown
}

// Builtin models for the kind, then live/custom entries whose id is not
// already published by the builtin catalog.
export function mergeMediaModels(
  builtin: ProviderModel[],
  live: MediaModelChoice[],
  custom: MediaModelChoice[]
): MediaModelChoice[] {
  const seen = new Set(builtin.map((m) => m.id))
  return [
    ...builtin,
    ...live.filter((m) => m.id && !seen.has(m.id)),
    ...custom.filter((m) => m.id && !seen.has(m.id)),
  ]
}

export function resolveQualifiedModel(provider: ProviderCatalogItem, rawModelId: string): string {
  const p = provider.alias || provider.id
  if (!rawModelId) return p
  if (
    rawModelId.startsWith(`${provider.id}/`) ||
    (provider.alias && rawModelId.startsWith(`${provider.alias}/`))
  ) {
    return rawModelId
  }
  return `${p}/${rawModelId}`
}

// Config attributes
const FIELD_SCHEMA: Record<
  string,
  { label: string; format: (v: unknown) => string; isLink?: boolean; mono?: boolean }
> = {
  mode: { label: 'Mode', format: (v) => String(v) },
  defaultModel: { label: 'Model', format: (v) => String(v), mono: true },
  baseUrl: { label: 'Endpoint', format: (v) => String(v), isLink: true, mono: true },
  costPerQuery: {
    label: 'Cost / call',
    format: (v) => (v === 0 ? 'Free' : `$${Number(v).toFixed(4)}`),
  },
  pricingUrl: { label: 'Pricing', format: () => 'View pricing', isLink: true },
  freeTier: { label: 'Free tier', format: (v) => String(v) },
  freeMonthlyQuota: {
    label: 'Free quota',
    format: (v) =>
      v === 0 ? '—' : Number(v) >= 999999 ? 'Unlimited' : `${Number(v).toLocaleString()} / mo`,
  },
  searchTypes: { label: 'Types', format: (v) => (Array.isArray(v) ? v.join(', ') : String(v)) },
  formats: { label: 'Formats', format: (v) => (Array.isArray(v) ? v.join(', ') : String(v)) },
  maxMaxResults: { label: 'Max results', format: (v) => String(v) },
  maxCharacters: { label: 'Max chars', format: (v) => Number(v).toLocaleString() },
}

export function effectiveMediaConfig(
  provider: MediaProviderItem,
  kind: MediaKind,
  mediaModels: MediaModelChoice[]
): Record<string, unknown> | null {
  if (kind === 'webFetch') {
    return provider.fetchConfig || null
  }
  if (kind === 'tts') {
    return provider.ttsConfig || null
  }
  if (kind === 'stt') {
    return provider.sttConfig || null
  }
  if (kind === 'embedding') {
    return provider.embeddingConfig || null
  }
  if (kind === 'systemone') {
    return provider.systemoneConfig ? { ...provider.systemoneConfig } : null
  }
  if (kind === 'webSearch') {
    if (provider.searchConfig) {
      return provider.searchConfig
    }
    if (provider.searchViaChat) {
      const svc = provider.searchViaChat
      return {
        mode: 'chat-completions',
        defaultModel: svc.defaultModel,
        pricingUrl: svc.pricingUrl,
        freeTier: svc.freeTier,
      }
    }
    return {
      mode: 'chat-completions',
      defaultModel: mediaModels[0]?.id || provider.alias || provider.id,
    }
  }
  if (kind === 'video' || kind === 'image') {
    return {
      mode: 'chat-completions',
      defaultModel: mediaModels[0]?.id || provider.alias || provider.id,
    }
  }
  return null
}

export interface MediaConfigRow {
  key: string
  label: string
  value: string
  isLink?: boolean
  mono?: boolean
  raw: string
}

export function mediaConfigRows(config: Record<string, unknown> | null): MediaConfigRow[] {
  if (!config) return []
  return Object.entries(FIELD_SCHEMA)
    .filter(([key]) => config[key] !== undefined && config[key] !== null && config[key] !== '')
    .map(([key, schema]) => ({
      key,
      label: schema.label,
      value: schema.format(config[key]),
      isLink: schema.isLink,
      mono: schema.mono,
      raw: String(config[key]),
    }))
}
