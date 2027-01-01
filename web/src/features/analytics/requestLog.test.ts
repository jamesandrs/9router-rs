import { describe, expect, it } from 'vitest'
import {
  apiKeyNameOf,
  boundedJsonText,
  cacheSourceOf,
  clientOf,
  correlationCounts,
  correlationGroups,
  correlationGroupStatus,
  countNewRowIds,
  latestPerCorrelation,
  logFacetOptions,
  logStats,
  logTotals,
  parseRefreshInterval,
  isPendingRow,
  mergeRowsById,
  correlationIdOf,
  DEFAULT_COLUMNS,
  exportRowsJson,
  failoverFromOf,
  filterRows,
  isFailoverRow,
  parseVisibleColumns,
  pipelinePayloadsOf,
  pipelineSectionsOf,
  sseEventsOf,
  egressLabelOf,
  resetLabelOf,
  warpRoutedOf,
  serializeVisibleColumns,
  shortCorrelation,
  sortRows,
  nextSort,
  streamChunksOf,
  toggleColumn,
  tokensSavedOf,
  toolCallsOf,
  tpsOf,
  ttftMsOf,
  type LogRow,
} from './requestLog'

const rows: LogRow[] = [
  {
    id: 'a',
    status: 'success',
    timestamp: '2026-12-31T00:00:03Z',
    model: 'glm-4.7',
    provider: 'zcode',
    correlationId: 'corr-1234567890',
    ttftMs: 300,
    tps: 42.5,
    cacheSource: 'upstream',
    client: 'omp',
    apiKeyName: 'laptop',
    latency: { total: 2000, ttft: 999 },
    tokens: { prompt_tokens: 100, completion_tokens: 50 },
    cost: 0.01,
  },
  {
    id: 'b',
    status: 'error',
    timestamp: '2026-12-31T00:00:02Z',
    model: 'gpt-x',
    provider: 'codex',
    correlationId: 'corr-1234567890',
    failoverFrom: 'kiro',
    latency: { total: 500 },
    tokens: { prompt_tokens: 10, completion_tokens: 0 },
  },
  {
    id: 'c',
    status: 'ok',
    timestamp: '2026-12-31T00:00:01Z',
    model: 'claude-y',
    provider: 'kiro',
    attempts: [{ statusCode: 429 }, { statusCode: 200 }],
    latency: { total: 4000, ttft: 1000 },
    tokens: { prompt_tokens: 1000, completion_tokens: 300, saved_tokens: 25 },
  },
  { id: 'd', status: 'error', model: 'bare' },
]

describe('detailed-log accessors (defensive)', () => {
  it('prefers new fields and falls back to legacy spellings', () => {
    expect(ttftMsOf(rows[0])).toBe(300) // ttftMs beats latency.ttft
    expect(ttftMsOf(rows[2])).toBe(1000)
    expect(ttftMsOf(rows[3])).toBeUndefined()
    expect(correlationIdOf({ correlation_id: 'x1' } as LogRow)).toBe('x1')
    expect(cacheSourceOf({ cache_source: 'local' } as LogRow)).toBe('local')
    expect(clientOf({ user_agent: 'curl/8' } as LogRow)).toBe('curl/8')
    expect(apiKeyNameOf(rows[0])).toBe('laptop')
    expect(apiKeyNameOf({ apiKey: 'Default' })).toBeUndefined()
    expect(tokensSavedOf(rows[2])).toBe(25)
    expect(tokensSavedOf({ tokensSaved: 7 })).toBe(7)
  })

  it('reads tps from server, else derives from output over gen time', () => {
    expect(tpsOf(rows[0])).toBe(42.5)
    // 300 tokens over (4000-1000)ms = 100 tps
    expect(tpsOf(rows[2])).toBe(100)
    expect(tpsOf(rows[3])).toBeUndefined()
    expect(tpsOf({ tps: 0, tokens: { completion_tokens: 0 } })).toBeUndefined()
  })

  it('normalizes failover/toolCalls/chunks shapes', () => {
    expect(failoverFromOf(rows[1])).toBe('kiro')
    expect(failoverFromOf({ failoverFrom: { provider: 'warp' } })).toBe('warp')
    expect(failoverFromOf(rows[0])).toBeUndefined()
    expect(isFailoverRow(rows[1])).toBe(true)
    expect(isFailoverRow(rows[2])).toBe(true) // attempts > 1
    expect(isFailoverRow(rows[0])).toBe(false)
    expect(toolCallsOf({ toolCalls: 3 })).toBe(3)
    expect(toolCallsOf({ toolCalls: [{}, {}] })).toBe(2)
    expect(toolCallsOf({})).toBeUndefined()
    expect(streamChunksOf({ streamChunks: 12 })).toBe(12)
    expect(streamChunksOf({})).toBeUndefined()
    expect(shortCorrelation('corr-1234567890')).toBe('corr-123')
    expect(shortCorrelation(undefined)).toBe('')
  })

  it('ignores wrongly-typed fields instead of rendering them', () => {
    const junk = {
      correlationId: 42,
      ttftMs: 'fast',
      cacheSource: '',
      client: null,
    } as unknown as LogRow
    expect(correlationIdOf(junk)).toBeUndefined()
    expect(ttftMsOf(junk)).toBeUndefined()
    expect(cacheSourceOf(junk)).toBeUndefined()
    expect(clientOf(junk)).toBeUndefined()
  })
})

describe('filterRows', () => {
  it('filters by status kind', () => {
    expect(filterRows(rows, { status: 'all' })).toHaveLength(4)
    expect(filterRows(rows, { status: 'ok' }).map((r) => r.id)).toEqual(['a', 'c'])
    expect(filterRows(rows, { status: 'error' }).map((r) => r.id)).toEqual(['b', 'd'])
    expect(filterRows(rows, { status: 'failover' }).map((r) => r.id)).toEqual(['b', 'c'])
    // Warn = succeeded but degraded (failover/retries); error-warn unions.
    expect(filterRows(rows, { status: 'warn' }).map((r) => r.id)).toEqual(['c'])
    expect(filterRows(rows, { status: 'error-warn' }).map((r) => r.id)).toEqual(['b', 'c', 'd'])
  })

  it('searches model/provider/correlation/client/api-key/account', () => {
    expect(filterRows(rows, { query: 'GLM' }).map((r) => r.id)).toEqual(['a'])
    expect(filterRows(rows, { query: 'corr-1234' }).map((r) => r.id)).toEqual(['a', 'b'])
    expect(filterRows(rows, { query: 'omp' }).map((r) => r.id)).toEqual(['a'])
    expect(filterRows(rows, { query: 'laptop' }).map((r) => r.id)).toEqual(['a'])
    expect(filterRows(rows, { query: 'kiro' }).map((r) => r.id)).toEqual(['b', 'c'])
    expect(
      filterRows(rows, { query: 'harry' }, (r) => (r.id === 'd' ? 'Harry' : '')).map((r) => r.id)
    ).toEqual(['d'])
    expect(filterRows(rows, { query: 'nope' })).toHaveLength(0)
  })

  it('combines status, correlation group, and query', () => {
    expect(
      filterRows(rows, { status: 'error', correlationId: 'corr-1234567890' }).map((r) => r.id)
    ).toEqual(['b'])
    expect(filterRows(rows, { correlationId: 'other' })).toHaveLength(0)
  })

  it('counts correlation groups', () => {
    const counts = correlationCounts(rows)
    expect(counts.get('corr-1234567890')).toBe(2)
    expect(counts.size).toBe(1)
  })
})

describe('sortRows', () => {
  it('sorts by time/duration/tokens/ttft with blanks last both ways', () => {
    expect(sortRows(rows, 'time', 'desc').map((r) => r.id)).toEqual(['a', 'b', 'c', 'd'])
    expect(sortRows(rows, 'time', 'asc').map((r) => r.id)).toEqual(['c', 'b', 'a', 'd'])
    expect(sortRows(rows, 'duration', 'desc').map((r) => r.id)).toEqual(['c', 'a', 'b', 'd'])
    expect(sortRows(rows, 'tokens', 'desc').map((r) => r.id)).toEqual(['c', 'a', 'b', 'd'])
    expect(sortRows(rows, 'ttft', 'asc').map((r) => r.id)).toEqual(['a', 'c', 'b', 'd'])
    expect(sortRows(rows, 'tps', 'desc').map((r) => r.id)).toEqual(['c', 'a', 'b', 'd'])
  })

  it('does not mutate the input and nextSort flips/toggles', () => {
    const before = rows.map((r) => r.id)
    sortRows(rows, 'duration', 'asc')
    expect(rows.map((r) => r.id)).toEqual(before)
    expect(nextSort({ key: 'time', dir: 'desc' }, 'time')).toEqual({ key: 'time', dir: 'asc' })
    expect(nextSort({ key: 'time', dir: 'asc' }, 'duration')).toEqual({
      key: 'duration',
      dir: 'desc',
    })
  })
})

describe('toggleable columns', () => {
  it('defaults when storage is absent/corrupt/unknown-only', () => {
    expect(parseVisibleColumns(null)).toEqual(DEFAULT_COLUMNS)
    expect(parseVisibleColumns('not json')).toEqual(DEFAULT_COLUMNS)
    expect(parseVisibleColumns('["bogus"]')).toEqual(DEFAULT_COLUMNS)
    expect(parseVisibleColumns('[]')).toEqual(DEFAULT_COLUMNS)
    expect(parseVisibleColumns('{"time":true}')).toEqual(DEFAULT_COLUMNS)
  })

  it('parses a stored set in canonical column order and round-trips', () => {
    const visible = parseVisibleColumns('["cost","time","correlation"]')
    expect(visible).toEqual(['time', 'correlation', 'cost'])
    expect(parseVisibleColumns(serializeVisibleColumns(visible))).toEqual(visible)
  })

  it('toggles, keeps canonical order, and refuses to hide the last column', () => {
    const withClient = toggleColumn(DEFAULT_COLUMNS, 'client')
    expect(withClient).toContain('client')
    expect(withClient.indexOf('client')).toBeLessThan(withClient.indexOf('ttft'))
    expect(toggleColumn(withClient, 'client')).toEqual(DEFAULT_COLUMNS)
    expect(toggleColumn(['time'], 'time')).toEqual(['time'])
  })
})

describe('pipeline payloads + bounded JSON + export', () => {
  it('prefers pipelinePayloads, falls back to request/response', () => {
    expect(
      pipelinePayloadsOf({
        pipelinePayloads: { clientRequest: { a: 1 }, clientResponse: { b: 2 } },
        request: { messages: [] },
      })
    ).toEqual({ clientRequest: { a: 1 }, clientResponse: { b: 2 } })
    expect(pipelinePayloadsOf({ request: { messages: [] } })).toEqual({
      clientRequest: { messages: [] },
    })
    expect(pipelinePayloadsOf({})).toEqual({})
    expect(pipelinePayloadsOf(null)).toEqual({})
  })

  it('orders OmniRoute stages JSON in to sent, omitting uncaptured', () => {
    const sections = pipelineSectionsOf({
      pipelinePayloads: {
        clientRawRequest: { system: 'raw' },
        clientRequest: { system: 'raw' },
        openaiRequest: { messages: [] },
        providerRequest: { contents: [] },
        providerResponse: null,
        openaiResponse: 'usage limit reached',
        clientResponse: { type: 'error' },
        error: { message: 'usage limit reached', status: 429 },
        streamChunks: { provider: 'data: {"a":1}\n\n', client: null },
      },
    })
    expect(sections.map((section) => section.key)).toEqual([
      'clientRawRequest',
      'openaiRequest',
      'providerRequest',
      'openaiResponse',
      'clientResponse',
      'error',
    ])
    expect(sections[0].label).toContain('JSON in')
    expect(sseEventsOf('data: {"a":1}\n\ndata: [DONE]\n')).toEqual([{ a: 1 }])
    expect(sseEventsOf({ a: 1 })).toBeNull()
  })

  it('bounds rendering and reports the true size', () => {
    const small = boundedJsonText({ a: 1 }, 'pretty')
    expect(small).toEqual({ text: '{\n  "a": 1\n}', truncated: false, totalChars: 12 })
    expect(boundedJsonText({ a: 1 }, 'raw').text).toBe('{"a":1}')
    const big = boundedJsonText({ blob: 'x'.repeat(5000) }, 'raw', 100)
    expect(big.truncated).toBe(true)
    expect(big.text).toHaveLength(100)
    expect(big.totalChars).toBeGreaterThan(5000)
  })

  it('exports filtered rows with header credentials redacted', () => {
    const out = exportRowsJson([
      { id: 'a', requestHeaders: { Authorization: 'Bearer secret-token' } } as LogRow,
    ])
    expect(out).not.toContain('secret-token')
    expect(JSON.parse(out)).toHaveLength(1)
  })
})

describe('pending rows + live merge', () => {
  const pending: LogRow = {
    id: 'pending-1-m',
    status: 'pending',
    pending: true,
    model: 'm',
    elapsedMs: 5000,
  }
  it('filters pending separately from ok/error', () => {
    expect(isPendingRow(pending)).toBe(true)
    expect(filterRows([pending, ...rows], { status: 'pending' })).toEqual([pending])
    expect(filterRows([pending, ...rows], { status: 'error' })).not.toContain(pending)
  })
  it('merges by id preserving identity of unchanged rows', () => {
    const prev: LogRow[] = [{ id: 'a', status: 'success' }, pending]
    const next: LogRow[] = [
      { id: 'b', status: 'success' },
      { id: 'a', status: 'success' },
    ]
    const merged = mergeRowsById(prev, next)
    expect(merged.map((r) => r.id)).toEqual(['b', 'a'])
    expect(merged[1]).toBe(prev[0])
  })
  it('counts new rows by id delta at the retention cap', () => {
    expect(countNewRowIds(new Set(['a', 'b']), [{ id: 'a' }, { id: 'c' }, { id: 'd' }])).toBe(2)
  })
  it('marks Warp-routed rows only when recorded', () => {
    expect(warpRoutedOf({ warpRouted: true })).toBe(true)
    expect(warpRoutedOf({ warpRouted: false })).toBe(false)
    expect(warpRoutedOf({})).toBe(false)
    expect(warpRoutedOf(null)).toBe(false)
  })

  it('egress label shortens 48-bit epoch and shows reset countdown', () => {
    const row = { egressKey: 'egress#1a2b3c4d', egressEpoch: 0x123456789abc, resetAt: 4_600 }
    expect(egressLabelOf(row, 1_000)).toBe('egress#1a2b3c4d · epoch #789abc · resets in 1h 0m')
    expect(egressLabelOf({ egressKey: 'egress#1a2b3c4d' }, 1_000)).toBe('egress#1a2b3c4d')
    expect(egressLabelOf({}, 1_000)).toBe('')
    expect(egressLabelOf(null, 1_000)).toBe('')
    // resetAt is unix seconds, not ISO/ms: past/absent hides, never 1970.
    expect(resetLabelOf({ resetAt: 500 }, 1_000)).toBe('')
    expect(resetLabelOf({}, 1_000)).toBe('')
    expect(resetLabelOf({ resetAt: 1_090 }, 1_000)).toBe('resets in 1m 30s')
  })

  it('exposes provider payloads only when captured', () => {
    expect(
      pipelinePayloadsOf({
        pipelinePayloads: {
          clientRequest: { a: 1 },
          providerRequest: null,
          providerResponse: { e: 1 },
        },
      })
    ).toEqual({ clientRequest: { a: 1 }, providerResponse: { e: 1 } })
  })
})

describe('OmniRoute-style stats, facets, grouping, totals', () => {
  const grouped: LogRow[] = [
    {
      id: 'g2',
      status: 'success',
      model: 'm2',
      provider: 'oc',
      correlationId: 'c1',
      combo: 'free',
      apiKeyName: 'k1',
      latency: { total: 1000 },
      tokens: { prompt_tokens: 10, completion_tokens: 5, cached_tokens: 4 },
      cost: 0.02,
    },
    {
      id: 'g1',
      status: 'error',
      model: 'm1',
      provider: 'oc',
      correlationId: 'c1',
      apiKeyName: 'k1',
      latency: { total: 500 },
      tokens: { prompt_tokens: 10, completion_tokens: 0 },
    },
    { id: 'p1', status: 'pending', pending: true, model: 'm2', provider: 'kc' },
    {
      id: 'e1',
      status: 'error',
      model: 'm3',
      provider: 'kc',
      correlationId: 'c2',
      latency: { total: 300 },
    },
    {
      id: 'e0',
      status: 'error',
      model: 'm3',
      provider: 'kc',
      correlationId: 'c2',
      latency: { total: 200 },
    },
  ]

  it('counts header badges page-scoped', () => {
    expect(logStats(grouped)).toEqual({
      pending: 1,
      ok: 1,
      error: 3,
      failover: 0,
      combo: 1,
      apiKeys: 1,
    })
    expect(filterRows(grouped, { status: 'combo' }).map((r) => r.id)).toEqual(['g2'])
  })

  it('builds facet options most-frequent first', () => {
    const facets = logFacetOptions(grouped)
    expect(facets.providers).toEqual([
      { value: 'kc', count: 3 },
      { value: 'oc', count: 2 },
    ])
    expect(facets.models[0]).toEqual({ value: 'm2', count: 2 })
    expect(facets.apiKeys).toEqual([{ value: 'k1', count: 2 }])
  })

  it('grouped view keeps latest per correlation, singletons kept', () => {
    expect(latestPerCorrelation(grouped).map((r) => r.id)).toEqual(['g2', 'p1', 'e1'])
    const groups = correlationGroups(grouped)
    expect(correlationGroupStatus(groups.get('c1') ?? [])).toBe('healed')
    expect(correlationGroupStatus(groups.get('c2') ?? [])).toBe('failed')
    expect(correlationGroupStatus([grouped[2]])).toBeNull()
  })

  it('totals follow shown rows, pending excluded from avg/errors', () => {
    const totals = logTotals(grouped)
    expect(totals.shown).toBe(5)
    expect(totals.tokensIn).toBe(20)
    expect(totals.tokensOut).toBe(5)
    expect(totals.cached).toBe(4)
    expect(totals.cost).toBeCloseTo(0.02)
    expect(totals.avgDurationMs).toBe(500)
    expect(totals.errors).toBe(3)
  })

  it('sorts by model and status, refresh interval is allowlisted', () => {
    expect(sortRows(grouped, 'model', 'asc').map((r) => r.model)).toEqual([
      'm1',
      'm2',
      'm2',
      'm3',
      'm3',
    ])
    expect(sortRows(grouped, 'status', 'desc')[0].id).toBe('p1')
    expect(parseRefreshInterval('10')).toBe(10)
    expect(parseRefreshInterval('7')).toBe(5)
    expect(parseRefreshInterval(null)).toBe(5)
  })
})
