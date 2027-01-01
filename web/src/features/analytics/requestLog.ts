// Pure logic for the detailed request log (RequestDetailsTab): filtering,
// sorting, toggleable columns, correlation grouping, pipeline payloads, and
// bounded JSON rendering. Kept out of the .svelte file so vitest can cover
// it without a DOM.
//
// The backend is adding detailed-log fields in parallel (correlationId,
// ttftMs, tps, streamChunks, cacheSource, client, apiKeyName, failoverFrom,
// toolCalls, tokensSaved on list rows; pipelinePayloads on the by-id read).
// Every accessor here is defensive: an absent or wrongly-typed field reads
// as undefined and the UI hides it / shows "—" instead of guessing. Snake
// spellings are accepted too, matching how the stored rows have spelled
// token fields both ways.

import {
  getInputTokens,
  getOutputTokens,
  redactedDetailForDisplay,
  type RequestDetailItem,
} from './types'

/** A list/detail row plus the detailed-log fields, all optional. */
export interface LogRow extends RequestDetailItem {
  correlationId?: string
  ttftMs?: number
  tps?: number
  streamChunks?: number
  client?: string
  apiKeyName?: string
  /** Provider/account this request failed over from, when it did. */
  failoverFrom?: string | { provider?: string; account?: string; model?: string }
  toolCalls?: number | unknown[]
  tokensSaved?: number
  pipelinePayloads?: {
    clientRequest?: unknown
    clientResponse?: unknown
    providerRequest?: unknown
    providerResponse?: unknown
  }
  pending?: boolean
  elapsedMs?: number
  attemptIndex?: number
  leg?: boolean
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null
}

function str(...values: unknown[]): string | undefined {
  for (const value of values) {
    if (typeof value === 'string' && value.trim()) return value.trim()
  }
  return undefined
}

function num(...values: unknown[]): number | undefined {
  for (const value of values) {
    const n = typeof value === 'string' ? Number(value) : value
    if (typeof n === 'number' && Number.isFinite(n)) return n
  }
  return undefined
}

function positive(...values: unknown[]): number | undefined {
  const n = num(...values)
  return n != null && n > 0 ? n : undefined
}

// ---------------------------------------------------------------------------
// Field accessors
// ---------------------------------------------------------------------------

export function correlationIdOf(row: LogRow | null | undefined): string | undefined {
  if (!row) return undefined
  return str(row.correlationId, row.correlation_id, row.correlation)
}

/** Short form for chips: first 8 chars, enough to match rows by eye. */
export function shortCorrelation(id: string | undefined): string {
  if (!id) return ''
  return id.length > 8 ? id.slice(0, 8) : id
}

/** Real TTFT: the new top-level field wins, legacy latency.ttft is fallback. */
export function ttftMsOf(row: LogRow | null | undefined): number | undefined {
  if (!row) return undefined
  return positive(row.ttftMs, row.ttft_ms, row.latency?.ttft)
}

export function durationMsOf(row: LogRow | null | undefined): number | undefined {
  if (!row) return undefined
  return positive(row.latency?.total, row.durationMs, row.duration_ms, row.latencyMs)
}

/**
 * Tokens/sec: the server-computed value when present, else derived from
 * output tokens over generation time (duration minus TTFT), matching the
 * speed the detail modal has always shown.
 */
export function tpsOf(row: LogRow | null | undefined): number | undefined {
  if (!row) return undefined
  const server = positive(row.tps, row.tokensPerSecond, row.tokens_per_second)
  if (server) return server
  const out = getOutputTokens(row.tokens)
  const total = durationMsOf(row)
  if (!out || !total) return undefined
  const ttft = ttftMsOf(row)
  const genMs = ttft && ttft < total ? total - ttft : total
  if (genMs <= 0) return undefined
  return out / (genMs / 1000)
}

export function cacheSourceOf(row: LogRow | null | undefined): string | undefined {
  if (!row) return undefined
  return str(row.cacheSource, row.cache_source)
}

export function clientOf(row: LogRow | null | undefined): string | undefined {
  if (!row) return undefined
  return str(row.client, row.clientName, row.client_name, row.userAgent, row.user_agent)
}

export function apiKeyNameOf(row: LogRow | null | undefined): string | undefined {
  if (!row) return undefined
  return str(row.apiKeyName, row.api_key_name, row.keyName)
}

export function failoverFromOf(row: LogRow | null | undefined): string | undefined {
  if (!row) return undefined
  const raw = row.failoverFrom ?? row.failover_from
  if (typeof raw === 'string') return str(raw)
  const bag = asRecord(raw)
  if (bag) return str(bag.provider, bag.account, bag.model, bag.name)
  return undefined
}

export function toolCallsOf(row: LogRow | null | undefined): number | undefined {
  if (!row) return undefined
  const raw = row.toolCalls ?? row.tool_calls ?? row.toolCallCount
  if (Array.isArray(raw)) return raw.length
  return num(raw)
}

export function tokensSavedOf(row: LogRow | null | undefined): number | undefined {
  if (!row) return undefined
  return positive(row.tokensSaved, row.tokens_saved, row.tokens?.saved_tokens)
}

export function streamChunksOf(row: LogRow | null | undefined): number | undefined {
  if (!row) return undefined
  return num(row.streamChunks, row.stream_chunks, row.chunkCount, row.chunks)
}

export function totalTokensOf(row: LogRow | null | undefined): number {
  if (!row) return 0
  return getInputTokens(row.tokens) + getOutputTokens(row.tokens)
}

export function isOkRow(row: LogRow | null | undefined): boolean {
  return row?.status === 'success' || row?.status === 'ok'
}

export function isPendingRow(row: LogRow | null | undefined): boolean {
  return row?.status === 'pending' || row?.pending === true
}

/**
 * Merge a silent-refresh page into the rows on screen by id:
 * server order wins, unchanged rows keep object identity (so
 * keyed rendering, scroll and selection survive), pending
 * rows update in place and vanish when they complete (the
 * completed row arrives under its own id).
 */
export function mergeRowsById<T extends LogRow>(prev: T[], next: T[]): T[] {
  const byId = new Map(prev.filter((r) => r.id).map((r) => [r.id as string, r]))
  const seen = new Set<string>()
  const out: T[] = []
  for (const row of next) {
    if (row.id) {
      if (seen.has(row.id)) continue
      seen.add(row.id)
      const old = byId.get(row.id)
      out.push(old && JSON.stringify(old) === JSON.stringify(row) ? old : row)
    } else {
      out.push(row)
    }
  }
  return out
}

/** New-row count while paused, by id delta (cap-proof: the
 *  stored total stops growing at the retention maximum). */
export function countNewRowIds(seenIds: ReadonlySet<string>, rows: LogRow[]): number {
  return rows.filter((r) => r.id && !seenIds.has(r.id)).length
}

/** Failed over: an explicit failoverFrom, or more than one recorded attempt. */
export function isFailoverRow(row: LogRow | null | undefined): boolean {
  if (!row) return false
  return failoverFromOf(row) != null || (row.attempts?.length ?? 0) > 1
}

// ---------------------------------------------------------------------------
// Filtering + sorting
// ---------------------------------------------------------------------------

export type StatusFilter = 'all' | 'pending' | 'error' | 'ok' | 'failover'

export const STATUS_FILTERS: { value: StatusFilter; label: string }[] = [
  { value: 'all', label: 'All' },
  { value: 'pending', label: 'Pending' },
  { value: 'ok', label: 'OK' },
  { value: 'error', label: 'Errors' },
  { value: 'failover', label: 'Failover' },
]

export interface LogFilter {
  query?: string
  status?: StatusFilter
  /** Exact correlation id to isolate one correlated group. */
  correlationId?: string
}

/**
 * Text search covers model / requested model / provider / correlation /
 * client / API-key name / combo / protocol / cache source / failover
 * origin / account / row id. The account label is resolved by the caller
 * (it needs the connections list), so it arrives via `accountLabel`.
 */
export function rowMatchesQuery(row: LogRow, query: string, accountLabel?: string): boolean {
  const q = query.trim().toLowerCase()
  if (!q) return true
  const haystacks = [
    row.model,
    row.requestedModel,
    row.provider,
    correlationIdOf(row),
    clientOf(row),
    apiKeyNameOf(row),
    row.combo,
    row.protocol,
    cacheSourceOf(row),
    failoverFromOf(row),
    row.account,
    accountLabel,
    row.id,
    row.endpoint,
  ]
  return haystacks.some((h) => typeof h === 'string' && h.toLowerCase().includes(q))
}

export function filterRows<T extends LogRow>(
  rows: T[],
  filter: LogFilter,
  accountLabel?: (row: T) => string
): T[] {
  const status = filter.status ?? 'all'
  return rows.filter((row) => {
    if (status === 'pending' && !isPendingRow(row)) return false
    if (status === 'ok' && !isOkRow(row)) return false
    if (status === 'error' && (isOkRow(row) || isPendingRow(row))) return false
    if (status === 'failover' && !isFailoverRow(row)) return false
    if (filter.correlationId && correlationIdOf(row) !== filter.correlationId) return false
    return rowMatchesQuery(row, filter.query ?? '', accountLabel?.(row))
  })
}

export type SortKey = 'time' | 'duration' | 'tokens' | 'ttft' | 'tps' | 'cost'
export type SortDir = 'asc' | 'desc'

function sortValue(row: LogRow, key: SortKey): number | undefined {
  switch (key) {
    case 'time': {
      const t = Date.parse(row.timestamp || row.startedAt || '')
      return Number.isNaN(t) ? undefined : t
    }
    case 'duration':
      return durationMsOf(row)
    case 'tokens':
      return totalTokensOf(row) || undefined
    case 'ttft':
      return ttftMsOf(row)
    case 'tps':
      return tpsOf(row)
    case 'cost':
      return num(row.cost)
  }
}

/**
 * Stable sort; rows missing the sort value always sink to the bottom,
 * whichever direction is chosen, so "slowest first" never leads with
 * blanks. The input array is not mutated.
 */
export function sortRows<T extends LogRow>(rows: T[], key: SortKey, dir: SortDir): T[] {
  const sign = dir === 'asc' ? 1 : -1
  return rows
    .map((row, index) => ({ row, index, value: sortValue(row, key) }))
    .sort((a, b) => {
      if (a.value == null && b.value == null) return a.index - b.index
      if (a.value == null) return 1
      if (b.value == null) return -1
      if (a.value !== b.value) return (a.value - b.value) * sign
      return a.index - b.index
    })
    .map((entry) => entry.row)
}

/** Clicking the active sort header flips it; a new header starts desc
 *  (newest / slowest / most first), except time which also starts desc. */
export function nextSort(
  current: { key: SortKey; dir: SortDir },
  clicked: SortKey
): { key: SortKey; dir: SortDir } {
  if (current.key === clicked) return { key: clicked, dir: current.dir === 'desc' ? 'asc' : 'desc' }
  return { key: clicked, dir: 'desc' }
}

/** Counts per correlation id, for the ×N group badge. Singletons included;
 *  the caller decides whether a group is worth badging. */
export function correlationCounts<T extends LogRow>(rows: T[]): Map<string, number> {
  const counts = new Map<string, number>()
  for (const row of rows) {
    const id = correlationIdOf(row)
    if (id) counts.set(id, (counts.get(id) ?? 0) + 1)
  }
  return counts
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
  clientRequest?: unknown
  clientResponse?: unknown
  providerRequest?: unknown
  providerResponse?: unknown
}

/**
 * The client-facing request/response pair. Prefers the new
 * pipelinePayloads bag; older rows fall back to the stored request /
 * response fields so the tab still shows something real.
 */
export function pipelinePayloadsOf(row: LogRow | null | undefined): PipelinePayloads {
  if (!row) return {}
  const bag = asRecord(row.pipelinePayloads) ?? asRecord(row.pipeline_payloads)
  const clientRequest = bag?.clientRequest ?? bag?.client_request ?? row.request
  const clientResponse = bag?.clientResponse ?? bag?.client_response ?? row.response
  const providerRequest = bag?.providerRequest ?? bag?.provider_request
  const providerResponse = bag?.providerResponse ?? bag?.provider_response
  return {
    ...(clientRequest !== undefined ? { clientRequest } : {}),
    ...(clientResponse !== undefined ? { clientResponse } : {}),
    ...(providerRequest !== undefined && providerRequest !== null ? { providerRequest } : {}),
    ...(providerResponse !== undefined && providerResponse !== null ? { providerResponse } : {}),
  }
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
