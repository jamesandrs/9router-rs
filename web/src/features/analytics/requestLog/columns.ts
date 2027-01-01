// Refresh cadence, toggleable columns, pipeline payloads and
// bounded JSON rendering, split from requestLog.ts (>800 cap).
// Re-exported by ../requestLog so callers keep one import path.

import { redactedDetailForDisplay } from '../types'
import { asRecord, type LogRow } from '../requestLog'


/** Live-tail refresh cadence choices (seconds), OmniRoute-style. */
export const REFRESH_INTERVALS = [2, 5, 10, 30] as const
export const REFRESH_INTERVAL_STORAGE_KEY = '9router_request_log_refresh_sec'

export function parseRefreshInterval(stored: string | null | undefined): number {
  const value = Number(stored)
  return (REFRESH_INTERVALS as readonly number[]).includes(value) ? value : 5
}

// ---------------------------------------------------------------------------
// Toggleable columns (persisted)
// ---------------------------------------------------------------------------

export type ColumnId =
  | 'status'
  | 'time'
  | 'account'
  | 'provider'
  | 'model'
  | 'requested'
  | 'protocol'
  | 'client'
  | 'apiKey'
  | 'combo'
  | 'correlation'
  | 'cache'
  | 'ttft'
  | 'tps'
  | 'duration'
  | 'prompt'
  | 'completion'
  | 'cached'
  | 'saved'
  | 'toolCalls'
  | 'chunks'
  | 'cost'

export interface ColumnDef {
  id: ColumnId
  label: string
  align: 'left' | 'right'
  /** Sort key this header controls, when sortable. */
  sort?: SortKey
}

export const LOG_COLUMNS: ColumnDef[] = [
  { id: 'status', label: 'Status', align: 'left' },
  { id: 'time', label: 'Time', align: 'left', sort: 'time' },
  { id: 'account', label: 'Account', align: 'left' },
  { id: 'provider', label: 'Provider', align: 'left' },
  { id: 'model', label: 'Model', align: 'left' },
  { id: 'requested', label: 'Requested', align: 'left' },
  { id: 'protocol', label: 'Protocol', align: 'left' },
  { id: 'client', label: 'Client', align: 'left' },
  { id: 'apiKey', label: 'API Key', align: 'left' },
  { id: 'combo', label: 'Combo', align: 'left' },
  { id: 'correlation', label: 'Correlation', align: 'left' },
  { id: 'cache', label: 'Cache', align: 'left' },
  { id: 'ttft', label: 'TTFT', align: 'right', sort: 'ttft' },
  { id: 'tps', label: 'TPS', align: 'right', sort: 'tps' },
  { id: 'duration', label: 'Duration', align: 'right', sort: 'duration' },
  { id: 'prompt', label: 'Prompt', align: 'right', sort: 'tokens' },
  { id: 'completion', label: 'Completion', align: 'right', sort: 'tokens' },
  { id: 'cached', label: 'Cached', align: 'right' },
  { id: 'saved', label: 'Saved', align: 'right' },
  { id: 'toolCalls', label: 'Tools', align: 'right' },
  { id: 'chunks', label: 'Chunks', align: 'right' },
  { id: 'cost', label: 'Cost', align: 'right', sort: 'cost' },
]

/** The set the table has always shown, plus TPS. */
export const DEFAULT_COLUMNS: ColumnId[] = [
  'status',
  'time',
  'account',
  'provider',
  'model',
  'ttft',
  'tps',
  'duration',
  'prompt',
  'completion',
  'cached',
  'cost',
]

export const COLUMNS_STORAGE_KEY = '9router_request_log_columns'

const COLUMN_IDS = new Set<string>(LOG_COLUMNS.map((c) => c.id))

/**
 * Parse the persisted column set. Anything unusable (absent, corrupt JSON,
 * unknown ids only, empty) falls back to the defaults, so a stale stored
 * value can never blank the table. Order follows LOG_COLUMNS, not storage.
 */
export function parseVisibleColumns(stored: string | null | undefined): ColumnId[] {
  if (!stored) return [...DEFAULT_COLUMNS]
  try {
    const parsed: unknown = JSON.parse(stored)
    if (!Array.isArray(parsed)) return [...DEFAULT_COLUMNS]
    const wanted = new Set(parsed.filter((v): v is string => typeof v === 'string'))
    const visible = LOG_COLUMNS.map((c) => c.id).filter((id) => wanted.has(id))
    return visible.length > 0 ? visible : [...DEFAULT_COLUMNS]
  } catch {
    return [...DEFAULT_COLUMNS]
  }
}

export function serializeVisibleColumns(visible: ColumnId[]): string {
  return JSON.stringify(LOG_COLUMNS.map((c) => c.id).filter((id) => visible.includes(id)))
}

/** Toggle one column; the last visible column cannot be hidden. */
export function toggleColumn(visible: ColumnId[], id: ColumnId): ColumnId[] {
  if (!COLUMN_IDS.has(id)) return visible
  if (visible.includes(id)) {
    if (visible.length <= 1) return visible
    return visible.filter((v) => v !== id)
  }
  return LOG_COLUMNS.map((c) => c.id).filter((c) => c === id || visible.includes(c))
}

// ---------------------------------------------------------------------------
// Pipeline payloads + bounded JSON
// ---------------------------------------------------------------------------

export interface PipelinePayloads {
  clientRawRequest?: unknown
  clientRequest?: unknown
  openaiRequest?: unknown
  providerRequest?: unknown
  providerResponse?: unknown
  openaiResponse?: unknown
  clientResponse?: unknown
  error?: unknown
  streamChunks?: { provider?: unknown; openai?: unknown; client?: unknown }
}

export interface PipelineSection {
  key: keyof PipelinePayloads
  label: string
  value: unknown
}

/**
 * OmniRoute payload stages in wire order: exact JSON
 * the caller sent, translated OpenAI request, exact
 * JSON sent to the provider, provider response,
 * normalized OpenAI response, exact body sent back.
 * Stages the lane did not capture are omitted, never
 * another stage relabelled.
 */
export function pipelineSectionsOf(row: LogRow | null | undefined): PipelineSection[] {
  const pipeline = pipelinePayloadsOf(row)
  const stages: [keyof PipelinePayloads, string][] = [
    ['clientRawRequest', 'Client raw request (JSON in)'],
    ['clientRequest', 'Client request'],
    ['openaiRequest', 'OpenAI request (translated)'],
    ['providerRequest', 'Provider request (JSON sent)'],
    ['providerResponse', 'Provider response'],
    ['openaiResponse', 'OpenAI response (normalized)'],
    ['clientResponse', 'Client response (sent)'],
    ['error', 'Pipeline error'],
  ]
  const seen = new Set<string>()
  const sections: PipelineSection[] = []
  for (const [key, label] of stages) {
    const value = pipeline[key]
    if (value === undefined || value === null) continue
    // Raw and client request are the same object on
    // rows where the server aliased them; show once.
    const fingerprint = typeof value === 'object' ? JSON.stringify(value) : String(value)
    if ((key === 'clientRequest' || key === 'openaiRequest') && seen.has(fingerprint)) continue
    seen.add(fingerprint)
    sections.push({ key, label, value })
  }
  return sections
}

/**
 * The pipeline payload bag. Prefers pipelinePayloads;
 * older rows fall back to the stored request/response
 * fields so the tab still shows something real.
 */
export function pipelinePayloadsOf(row: LogRow | null | undefined): PipelinePayloads {
  if (!row) return {}
  const bag = asRecord(row.pipelinePayloads) ?? asRecord(row.pipeline_payloads)
  const pick = (...keys: string[]) => {
    for (const key of keys) {
      if (bag?.[key] !== undefined && bag?.[key] !== null) return bag[key]
    }
    return undefined
  }
  const out: PipelinePayloads = {}
  const assign = (key: keyof PipelinePayloads, value: unknown) => {
    if (value !== undefined && value !== null) out[key] = value
  }
  assign('clientRawRequest', pick('clientRawRequest', 'client_raw_request'))
  assign('clientRequest', pick('clientRequest', 'client_request') ?? row.request)
  assign('openaiRequest', pick('openaiRequest', 'openai_request'))
  assign('providerRequest', pick('providerRequest', 'provider_request'))
  assign('providerResponse', pick('providerResponse', 'provider_response'))
  assign('openaiResponse', pick('openaiResponse', 'openai_response'))
  assign('clientResponse', pick('clientResponse', 'client_response') ?? row.response)
  assign('error', pick('error'))
  const chunks = asRecord(bag?.streamChunks) ?? asRecord(bag?.stream_chunks)
  if (chunks) {
    const streamChunks: NonNullable<PipelinePayloads['streamChunks']> = {}
    for (const key of ['provider', 'openai', 'client'] as const) {
      if (chunks[key] !== undefined && chunks[key] !== null) streamChunks[key] = chunks[key]
    }
    if (Object.keys(streamChunks).length > 0) out.streamChunks = streamChunks
  }
  return out
}

/**
 * Parse an SSE payload into its JSON events for tree
 * rendering; non-SSE / non-JSON values return null so
 * the caller renders the value itself.
 */
export function sseEventsOf(value: unknown): unknown[] | null {
  if (typeof value !== 'string' || !value.includes('data:')) return null
  const events: unknown[] = []
  for (const line of value.split('\n')) {
    const trimmed = line.trim()
    if (!trimmed.startsWith('data:')) continue
    const data = trimmed.slice(5).trim()
    if (!data || data === '[DONE]') continue
    try {
      events.push(JSON.parse(data) as unknown)
    } catch {
      events.push(data)
    }
  }
  return events.length > 0 ? events : null
}

export interface BoundedJson {
  text: string
  truncated: boolean
  totalChars: number
}

/**
 * Render a payload as JSON without letting a multi-MB body freeze the
 * modal: pretty (2-space) or raw (compact), cut at `maxChars` with the
 * true size reported so the UI can say what was elided. Copy-all uses
 * the unbounded string, not this.
 */
export function boundedJsonText(
  value: unknown,
  mode: 'pretty' | 'raw',
  maxChars = 60_000
): BoundedJson {
  let full: string
  if (typeof value === 'string') {
    try {
      const parsed: unknown = JSON.parse(value)
      full = JSON.stringify(parsed, null, mode === 'pretty' ? 2 : 0) ?? value
    } catch {
      full = value
    }
  } else {
    try {
      full = JSON.stringify(value, null, mode === 'pretty' ? 2 : 0) ?? String(value)
    } catch {
      full = String(value)
    }
  }
  if (full.length <= maxChars) return { text: full, truncated: false, totalChars: full.length }
  return { text: full.slice(0, maxChars), truncated: true, totalChars: full.length }
}

/** Full JSON for copy-all / export. Header bags are redacted first. */
export function payloadCopyText(value: unknown): string {
  if (typeof value === 'string') {
    try {
      return JSON.stringify(JSON.parse(value) as unknown, null, 2)
    } catch {
      return value
    }
  }
  try {
    return JSON.stringify(value, null, 2) ?? String(value)
  } catch {
    return String(value)
  }
}

/**
 * Export the currently filtered rows as a JSON document. Rows go through
 * the same header redaction as the on-screen inspector, so an exported
 * file never carries a credential the UI would have hidden.
 */
export function exportRowsJson<T extends LogRow>(rows: T[]): string {
  return JSON.stringify(
    rows.map((row) => redactedDetailForDisplay(row)),
    null,
    2
  )
}
