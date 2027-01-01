import { PROVIDER_CATALOG } from '../../shared/lib/providers'

export type MainTab = 'overview' | 'details'
export type PeriodPreset = 'today' | '24h' | '7d' | 'month' | '30d' | '60d' | 'all'
// A custom entry is "<n>d" or "<n>h"; the server parses both, so the selector is
// not limited to the presets below.
export type Period = PeriodPreset | (string & {})
export type TableView = 'model' | 'provider' | 'account' | 'apiKey' | 'endpoint'
export type ViewMode = 'costs' | 'tokens'

// ViewOption names one entry of a section's sub-view picker. The option carries
// its own icon so the closed control and the open list show the same mark.
export interface ViewOption {
  value: string
  label: string
  icon: string
}

export interface UsageItem {
  requests?: number
  promptTokens?: number
  completionTokens?: number
  cachedTokens?: number
  cost?: number
  lastUsed?: string
  rawModel?: string
  accountName?: string
  keyName?: string
  endpoint?: string
  provider?: string
  key?: string
  avgTps?: number | null
  avgSpeed?: number | null
}

export interface RecentRequestItem {
  status?: string
  model?: string
  provider?: string
  requestedModel?: string
  comboName?: string
  /** How long the request took, for completed requests only. */
  latencyMs?: number
  promptTokens?: number
  cachedTokens?: number
  completionTokens?: number
  timestamp?: string
  loopWarning?: string
}
export interface ActiveRequestItem {
  model?: string
  provider?: string
  account?: string
  count?: number
  /** What the client asked for: the combo name when a combo served it. */
  requestedModel?: string
  /** Set only when a combo served this request — the map animates on it. */
  comboName?: string
}

export interface FallbackAttemptItem {
  connectionId?: string
  account?: string
  provider?: string
  model?: string
  statusCode?: number | string
  error?: string
  latencyMs?: number
}

export interface LoopFindingItem {
  rule: string
  severity: 'warning' | 'critical'
  message: string
  tool?: string
  count?: number
}

/**
 * Model capabilities as the caps API spells them (`contextWindow`,
 * `maxOutput`, `thinkingLevels` — see dashboard/models/caps.rs). Every field
 * is optional: older rows and providers without a caps source omit them, and
 * the detail view must render gracefully instead of inventing limits.
 */
export interface RequestDetailCaps {
  contextWindow?: number
  maxOutput?: number
  /** Effort actually used for this request, when recorded. */
  effort?: string
  thinkingLevels?: string[]
  thinking?: boolean
  reasoning?: boolean
  vision?: boolean
  search?: boolean
  free?: boolean
}

/** One header line, already redacted for display. */
export interface DetailHeader {
  name: string
  value: string
  /** Which bag it came from: request | response | upstream | headers. */
  source: string
}

export interface RequestDetailItem {
  id?: string
  status?: string
  timestamp?: string
  startedAt?: string
  endedAt?: string
  provider?: string
  model?: string
  requestedModel?: string
  connectionId?: string
  connName?: string
  connEmail?: string
  account?: string
  apiKey?: string
  combo?: string
  protocol?: string
  cacheSource?: string
  cost?: number
  error?: string
  loopWarning?: string
  anomalies?: LoopFindingItem[]
  attempts?: FallbackAttemptItem[]
  latency?: {
    total?: number
    ttft?: number
  }
  tokens?: {
    prompt_tokens?: number
    completion_tokens?: number
    cached_tokens?: number
    cache_read_input_tokens?: number
    // Translators store usage in either OpenAI field names or Claude field
    // names (input_tokens/output_tokens) — upstream issue #3890.
    input_tokens?: number
    output_tokens?: number
    cache_creation_input_tokens?: number
    // Anthropic reports the cache-write split per window; absent when the
    // upstream does not send the cache_creation object.
    cache_creation_5m_input_tokens?: number
    cache_creation_1h_input_tokens?: number
    reasoning_tokens?: number
    original_input_tokens?: number
    compressed_input_tokens?: number
    saved_tokens?: number
    saved_percent?: number
  }
  request?: {
    messages?: Array<{ role?: string; content?: unknown }>
  }
  response?: {
    content?: string
    error?: string
    status?: number
  }
  // --- Detailed-log fields (all optional; absent on older rows) ---
  /** Caps snapshot for the model that served this request. */
  caps?: RequestDetailCaps
  modelCaps?: RequestDetailCaps
  capabilities?: RequestDetailCaps
  contextWindow?: number
  maxOutput?: number
  effort?: string
  reasoningEffort?: string
  thinkingLevels?: string[]
  /** HTTP status of the upstream call, when recorded separately. */
  statusCode?: number | string
  httpStatus?: number | string
  endpoint?: string
  stream?: boolean
  streaming?: boolean
  finishReason?: string
  /** Upstream error, as text or as the provider's error object. */
  upstreamError?:
    | string
    | { message?: string; status?: number | string; code?: string; type?: string }
  /** Header bags. Values are redacted again client-side before display. */
  headers?: Record<string, unknown> | Array<{ name?: string; value?: unknown }>
  requestHeaders?: Record<string, unknown> | Array<{ name?: string; value?: unknown }>
  responseHeaders?: Record<string, unknown> | Array<{ name?: string; value?: unknown }>
  upstreamHeaders?: Record<string, unknown> | Array<{ name?: string; value?: unknown }>
  providerRequestHeaders?: Record<string, unknown> | Array<{ name?: string; value?: unknown }>
  request?: { messages?: unknown; headers?: Record<string, unknown> }
  [key: string]: unknown
}

export interface StatsData {
  totalRequests?: number
  totalErrors?: number
  successRate?: number | null
  totalPromptTokens?: number
  totalCompletionTokens?: number
  totalCachedTokens?: number
  totalCost?: number
  byProvider?: Record<string, UsageItem>
  byModel?: Record<string, UsageItem>
  byAccount?: Record<string, UsageItem>
  byApiKey?: Record<string, UsageItem>
  byEndpoint?: Record<string, UsageItem>
  activeRequests?: ActiveRequestItem[]
  recentRequests?: RecentRequestItem[]
  errorProvider?: string
  pending?: unknown
}

export const PERIODS: { value: PeriodPreset; label: string }[] = [
  { value: 'today', label: 'Today' },
  { value: '24h', label: 'Last 24 hours' },
  { value: '7d', label: 'Last 7 days' },
  { value: 'month', label: 'This month' },
  { value: '30d', label: 'Last 30 days' },
  { value: '60d', label: 'Last 60 days' },
  { value: 'all', label: 'All time' },
]

const PERIOD_PATTERN = /^(\d{1,5})([dh])$/

// periodLabel names any window the server accepts, including a custom one. A
// value that is neither preset nor custom is still shown verbatim rather than
// blank, so the control can never render an empty selection.
export function periodLabel(period: Period): string {
  const preset = PERIODS.find((p) => p.value === period)
  if (preset) return preset.label
  const match = PERIOD_PATTERN.exec(period)
  if (!match) return period
  return match[2] === 'd' ? `Last ${match[1]} days` : `Last ${match[1]} hours`
}

// normalizeCustomPeriod turns free text into the <n>d / <n>h form the server
// understands. Returns null when the text is not a usable window, so the caller
// can reject the input instead of sending a period that silently means 7 days.
export function normalizeCustomPeriod(input: string): PeriodPreset | null {
  const text = input.trim().toLowerCase().replace(/^\s+/, '')
  if (!text) return null
  const match = PERIOD_PATTERN.exec(text)
  if (match && Number(match[1]) > 0) return `${Number(match[1])}${match[2]}` as PeriodPreset
  if (text === 'all') return 'all'
  if (text === 'month') return 'month'
  return null
}

export const TABLE_OPTIONS: { value: TableView; label: string }[] = [
  { value: 'model', label: 'Usage by Model' },
  { value: 'provider', label: 'Usage by Provider' },
  { value: 'account', label: 'Usage by Account' },
  { value: 'apiKey', label: 'Usage by API Key' },
  { value: 'endpoint', label: 'Usage by Endpoint' },
]

// providerDisplayName resolves a stored provider id to the label the dashboard
// shows. Custom compatible nodes persist under a synthetic id
// ("openai-compatible-chat-<suffix>") whose suffix can be mixed-case ("Wildy"),
// while the catalog carries the display name for everything else. Lookups fold
// case so a lowercased caller key ("...-wildy") still matches the stored node
// row. Unknown ids pass through unchanged.
export function providerDisplayName(
  providerId?: string | null,
  nodes?: { id: string; name?: string }[]
): string {
  const id = (providerId || '').trim()
  if (!id) return 'unknown'
  const lower = id.toLowerCase()
  const node = nodes?.find((n) => n?.id === id || n?.id?.toLowerCase().trim() === lower)
  if (node?.name) return node.name
  const cat = PROVIDER_CATALOG.find(
    (p) =>
      p.id === id ||
      p.alias === id ||
      p.id.toLowerCase() === lower ||
      p.alias?.toLowerCase() === lower
  )
  return cat?.name || id
}

export function fmt(n?: number): string {
  return (n || 0).toLocaleString()
}

export function cachedTokensFor(detail: RequestDetailItem): number {
  return detail.tokens?.cached_tokens ?? detail.tokens?.cache_read_input_tokens ?? 0
}

// Legacy Claude rows store 0 in the canonical columns, so a truthy `||`
// (matching upstream tokenDisplay.js) falls through to the Claude pair instead
// of rendering 0 for a request that did report usage. Upstream then reports the
// larger of prompt and cache-read, because a cache hit is already counted in
// prompt_tokens and reporting only that would understate the request.
export function getInputTokens(tokens?: RequestDetailItem['tokens']): number {
  const prompt = tokens?.prompt_tokens || tokens?.input_tokens || 0
  const cache = (tokens?.cached_tokens ?? tokens?.cache_read_input_tokens) || 0
  return prompt < cache ? cache : prompt
}

export function getOutputTokens(tokens?: RequestDetailItem['tokens']): number {
  return (tokens?.completion_tokens || tokens?.output_tokens) ?? 0
}

export function timeAgo(timestamp?: string): string {
  if (!timestamp) return 'just now'
  const diff = Math.floor((Date.now() - new Date(timestamp).getTime()) / 1000)
  if (diff < 60) return `${Math.max(1, diff)}s ago`
  if (diff < 3600) return `${Math.floor(diff / 60)}m ago`
  if (diff < 86400) return `${Math.floor(diff / 3600)}h ago`
  return `${Math.floor(diff / 86400)}d ago`
}

export function formatDuration(ms?: number | null): string {
  if (ms == null || isNaN(ms)) return '—'
  if (ms < 1000) return `${ms}ms`
  return `${(ms / 1000).toFixed(1)}s`
}

export function calculateTPS(
  completionTokens?: number | null,
  durationMs?: number | null,
  ttftMs?: number | null
): string | null {
  if (!completionTokens || completionTokens <= 0 || !durationMs || durationMs <= 0) return null
  const genTimeMs = ttftMs && ttftMs > 0 && ttftMs < durationMs ? durationMs - ttftMs : durationMs
  if (genTimeMs <= 0) return null
  const tps = (completionTokens / (genTimeMs / 1000)).toFixed(1)
  return `${tps} tps`
}

export function formatLocalTimestamp(ts?: string | null): string {
  if (!ts) return '—'
  try {
    const d = new Date(ts)
    if (isNaN(d.getTime())) return ts
    const dateStr = d.toLocaleDateString()
    const timeStr = d.toLocaleTimeString([], {
      hour: '2-digit',
      minute: '2-digit',
      second: '2-digit',
    })
    return `${dateStr} ${timeStr}`
  } catch {
    return ts
  }
}

export function formatDetailStatus(detail: RequestDetailItem | null | undefined): string {
  if (!detail) return '—'
  if (detail.status === 'pending') return 'Pending'
  if (detail.status === 'success' || detail.status === 'ok') return '200 OK'
  const code =
    detail.statusCode ??
    detail.httpStatus ??
    detail.response?.status ??
    (typeof detail.upstreamError === 'object' ? detail.upstreamError?.status : undefined) ??
    (detail.attempts?.length ? detail.attempts[detail.attempts.length - 1]?.statusCode : undefined)
  if (code != null) {
    const num = typeof code === 'string' ? parseInt(code, 10) : code
    if (!Number.isNaN(num)) {
      const reasons: Record<number, string> = {
        400: 'Bad Request',
        401: 'Unauthorized',
        402: 'Payment Required',
        403: 'Forbidden',
        404: 'Not Found',
        408: 'Request Timeout',
        409: 'Conflict',
        422: 'Unprocessable Entity',
        429: 'Too Many Requests',
        499: 'Client Closed',
        500: 'Internal Error',
        502: 'Bad Gateway',
        503: 'Service Unavailable',
        504: 'Gateway Timeout',
      }
      return reasons[num] ? `${num} ${reasons[num]}` : `${num} Error`
    }
  }
  return detail.status ? detail.status.charAt(0).toUpperCase() + detail.status.slice(1) : 'Error'
}

export function extractDetailError(
  detail: RequestDetailItem | null | undefined
): { status?: number | string; message?: string; code?: string } | null {
  if (!detail || detail.status === 'success' || detail.status === 'ok') return null
  const upstream = typeof detail.upstreamError === 'object' ? detail.upstreamError : undefined
  const status =
    detail.statusCode ??
    detail.httpStatus ??
    detail.response?.status ??
    upstream?.status ??
    (detail.attempts?.length ? detail.attempts[detail.attempts.length - 1]?.statusCode : undefined)
  let lastAttemptErr: string | undefined
  if (detail.attempts?.length) {
    for (let i = detail.attempts.length - 1; i >= 0; i--) {
      if (detail.attempts[i]?.error) {
        lastAttemptErr = detail.attempts[i].error
        break
      }
    }
  }
  const message =
    (typeof detail.upstreamError === 'string' ? detail.upstreamError : upstream?.message) ||
    detail.response?.error ||
    detail.error ||
    lastAttemptErr ||
    detail.response?.content
  if (!status && !message) return null
  return { status, message, code: upstream?.code || upstream?.type }
}

// ---------------------------------------------------------------------------
// Detailed-log normalization (caps + headers)
//
// The by-id detail read is gaining caps/header fields server-side; until a
// row carries them these helpers return null/[] and the view says so instead
// of guessing. Alias spellings are accepted because the caps API, the
// /v1/models surface, and stored custom-model rows have each used their own
// (contextWindow vs context_window vs contextLength).
// ---------------------------------------------------------------------------

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null
}

function positiveNumber(...values: unknown[]): number | undefined {
  for (const value of values) {
    const n = typeof value === 'string' ? Number(value) : value
    if (typeof n === 'number' && Number.isFinite(n) && n > 0) return n
  }
  return undefined
}

function nonEmptyString(...values: unknown[]): string | undefined {
  for (const value of values) {
    if (typeof value === 'string' && value.trim()) return value.trim()
  }
  return undefined
}

function stringList(value: unknown): string[] | undefined {
  if (!Array.isArray(value)) return undefined
  const list = value.filter((v): v is string => typeof v === 'string' && v.trim() !== '')
  return list.length > 0 ? list : undefined
}

/**
 * The caps snapshot for a detail row, normalized from whichever spelling the
 * API used. Null when the row carries no caps at all — the caller renders an
 * honest "not recorded" note rather than a fabricated limit.
 */
export function detailCaps(detail: RequestDetailItem | null | undefined): RequestDetailCaps | null {
  if (!detail) return null
  const bag =
    asRecord(detail.caps) ?? asRecord(detail.modelCaps) ?? asRecord(detail.capabilities) ?? {}
  const caps: RequestDetailCaps = {
    contextWindow: positiveNumber(
      bag.contextWindow,
      bag.context_window,
      bag.contextLength,
      bag.context_length,
      bag.maxContext,
      detail.contextWindow
    ),
    maxOutput: positiveNumber(
      bag.maxOutput,
      bag.max_output,
      bag.maxOutputTokens,
      bag.max_output_tokens,
      detail.maxOutput
    ),
    effort: nonEmptyString(
      bag.effort,
      bag.reasoningEffort,
      bag.reasoning_effort,
      bag.thinkingEffort,
      detail.effort,
      detail.reasoningEffort
    ),
    thinkingLevels: stringList(bag.thinkingLevels ?? bag.thinking_levels ?? detail.thinkingLevels),
    thinking: typeof bag.thinking === 'boolean' ? bag.thinking : undefined,
    reasoning: typeof bag.reasoning === 'boolean' ? bag.reasoning : undefined,
    vision: typeof bag.vision === 'boolean' ? bag.vision : undefined,
    search: typeof bag.search === 'boolean' ? bag.search : undefined,
    free: typeof bag.free === 'boolean' ? bag.free : undefined,
  }
  return Object.values(caps).some((v) => v !== undefined) ? caps : null
}

const SENSITIVE_HEADER =
  /authorization|api[-_]?key|cookie|token|secret|password|credential|session|x-goog/i
const SECRET_VALUE = /^(bearer|basic)\s+\S+/i
const KEY_SHAPED_VALUE = /^(sk-|sk_|ghp_|github_pat_|AIza|xai-)/

export const REDACTED = '•••• redacted'

/**
 * Redact one header value for display. The server is expected to redact
 * before sending; this is the second line of defence so a raw credential
 * can never reach the screen, a screenshot, or the copy-JSON button.
 */
export function redactHeaderValue(name: string, value: unknown): string {
  const scalar = (v: unknown): string =>
    typeof v === 'string' || typeof v === 'number' || typeof v === 'boolean'
      ? String(v)
      : (JSON.stringify(v) ?? '')
  const text = Array.isArray(value) ? value.map(scalar).join(', ') : scalar(value ?? '')
  if (SENSITIVE_HEADER.test(name)) return REDACTED
  if (SECRET_VALUE.test(text.trim()) || KEY_SHAPED_VALUE.test(text.trim())) return REDACTED
  return text.length > 300 ? `${text.slice(0, 300)}…` : text
}

const HEADER_BAGS: Array<[keyof RequestDetailItem, string]> = [
  ['requestHeaders', 'request'],
  ['providerRequestHeaders', 'provider request'],
  ['responseHeaders', 'response'],
  ['upstreamHeaders', 'upstream'],
  ['headers', 'headers'],
]

/** All header lines a detail row carries, grouped by source, redacted. */
export function detailHeaders(detail: RequestDetailItem | null | undefined): DetailHeader[] {
  if (!detail) return []
  const out: DetailHeader[] = []
  const seen = new Set<string>()
  for (const [field, source] of HEADER_BAGS) {
    const bag = detail[field]
    if (Array.isArray(bag)) {
      for (const entry of bag) {
        const name = nonEmptyString(entry?.name)
        if (name && !seen.has(`${source}:${name.toLowerCase()}`)) {
          seen.add(`${source}:${name.toLowerCase()}`)
          out.push({ name, value: redactHeaderValue(name, entry?.value), source })
        }
      }
    } else {
      const record = asRecord(bag)
      if (!record) continue
      for (const [name, value] of Object.entries(record)) {
        if (name.trim() && !seen.has(`${source}:${name.toLowerCase()}`)) {
          seen.add(`${source}:${name.toLowerCase()}`)
          out.push({ name, value: redactHeaderValue(name, value), source })
        }
      }
    }
    if (out.length >= 64) break
  }
  // Nested request.headers is the same caller bag on
  // rows without a top-level requestHeaders field.
  const nested = asRecord(detail.request?.headers)
  if (nested && !detail.requestHeaders) {
    for (const [name, value] of Object.entries(nested)) {
      if (name.trim()) out.push({ name, value: redactHeaderValue(name, value), source: 'request' })
    }
  }
  return out.slice(0, 64)
}

/**
 * A copy of the detail row safe to render as raw JSON or copy to the
 * clipboard: every header bag is replaced by its redacted form. Without
 * this, the payload inspector would undo the header redaction above.
 */
export function redactedDetailForDisplay(
  detail: RequestDetailItem | null | undefined
): Record<string, unknown> {
  if (!detail) return {}
  const copy: Record<string, unknown> = { ...detail }
  for (const [field] of HEADER_BAGS) {
    const bag = detail[field]
    if (Array.isArray(bag)) {
      copy[field] = bag.map((entry) => ({
        name: entry?.name,
        value: entry?.name ? redactHeaderValue(entry.name, entry.value) : REDACTED,
      }))
    } else {
      const record = asRecord(bag)
      if (record) {
        copy[field] = Object.fromEntries(
          Object.entries(record).map(([name, value]) => [name, redactHeaderValue(name, value)])
        )
      }
    }
  }
  return copy
}
