/**
 * Prompt-cache metrics and breakdown rows for CacheAnalyticsView.
 *
 * Pure shaping of the cache-stats response: the view owns fetching and
 * rendering, these functions own the arithmetic so it can be read (and
 * tested) without the component.
 */
import type {
  CacheTrendPoint,
  PromptCacheMetrics,
  PromptCacheProviderStats,
} from '../../api/client'

export interface CacheBreakdownRow {
  name: string
  totalRequests: number
  cachedRequests: number
  inputTokens: number
  cachedTokens: number
  cacheCreationTokens: number
  rate: number
}

export function promptCacheRate(pc: PromptCacheMetrics | null | undefined): number {
  if (!pc || pc.totalRequests === 0) return 0
  return Math.min(100, Math.max(0, (pc.requestsWithCacheControl / pc.totalRequests) * 100))
}

export function promptCacheReuseRatio(pc: PromptCacheMetrics | null | undefined): number {
  if (!pc || pc.totalInputTokens === 0) return 0
  return Math.min(100, Math.max(0, (pc.totalCachedTokens / pc.totalInputTokens) * 100))
}

export function cacheBreakdownRows(
  by: Record<string, PromptCacheProviderStats> | undefined
): CacheBreakdownRow[] {
  if (!by) return []
  return Object.entries(by)
    .map(([name, data]) => {
      const totalReq = data.totalRequests ?? 0
      const cachedReq = data.cachedRequests ?? 0
      const rate = totalReq > 0 ? (cachedReq / totalReq) * 100 : 0
      return {
        name,
        totalRequests: totalReq,
        cachedRequests: cachedReq,
        inputTokens: data.inputTokens ?? 0,
        cachedTokens: data.cachedTokens ?? 0,
        cacheCreationTokens: data.cacheCreationTokens ?? 0,
        rate,
      }
    })
    .sort((a, b) => b.cachedTokens - a.cachedTokens)
}

export function maxTrendRequestCount(trend: CacheTrendPoint[] | undefined): number {
  if (!trend || trend.length === 0) return 1
  let m = 1
  for (const pt of trend) {
    if (pt.requests > m) m = pt.requests
  }
  return m
}

export function cacheBreakdownCsv(
  providerRows: CacheBreakdownRow[],
  modelRows: CacheBreakdownRow[]
): string {
  const lines = ['Category,Name,TotalRequests,CachedRequests,CachedTokens,CreationTokens,HitRate']
  for (const p of providerRows) {
    lines.push(
      `Provider,${p.name},${p.totalRequests},${p.cachedRequests},${p.cachedTokens},${p.cacheCreationTokens},${p.rate.toFixed(1)}%`
    )
  }
  for (const m of modelRows) {
    lines.push(
      `Model,${m.name},${m.totalRequests},${m.cachedRequests},${m.cachedTokens},${m.cacheCreationTokens},${m.rate.toFixed(1)}%`
    )
  }
  return lines.join('\n')
}
