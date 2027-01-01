export interface CompressionModeStats {
  count: number
  tokensSaved: number
  avgSavingsPct: number
  skipped?: number
}

export interface CompressionProviderStats {
  count: number
  tokensSaved: number
}

export interface CompressionModelStats {
  count: number
  tokensSaved: number
  avgSavingsPct: number
}

export interface CompressionHourBucket {
  hour: string
  count: number
  tokensSaved: number
}

export interface CompressionRealUsage {
  requestsWithReceipts: number
  promptTokens: number
  completionTokens: number
  totalTokens: number
  cacheReadTokens: number
  cacheWriteTokens: number
  estimatedUsdSaved: number
  bySource?: Record<string, number>
}

export interface CompressionRecentFilter {
  filter: string
  count: number
  tokensSaved: number
  compressedOutputs: number
}

export interface CompressionRecentRequest {
  requestId: string
  timestamp: string
  provider: string
  model: string
  /** Saver group: rtk | dedup | compact | headroom | mixed | unattributed. */
  mode: string
  filters: CompressionRecentFilter[]
  originalTokens: number
  compressedTokens: number
  tokensSaved: number
  savingsPct: number
  durationMs: number
  estimatedUsd: number
}

export interface CompressionAnalyticsSummary {
  totalRequests: number
  totalTokensSaved: number
  avgSavingsPct: number
  avgDurationMs: number
  byMode: Record<string, CompressionModeStats>
  byProvider: Record<string, CompressionProviderStats>
  byModel?: Record<string, CompressionModelStats>
  /** The window these numbers describe, echoed from the request. */
  period?: string
  /** Hourly series over `period`. */
  trend: CompressionHourBucket[]
  /** Distinct providers/models left out of the breakdowns by the server cap. */
  truncatedProviders?: number
  truncatedModels?: number
  totalSkipped?: number
  bySkipReason?: Record<string, number>
  validationFallbacks: number
  realUsage: CompressionRealUsage
  roiTokensPerMs?: number
  /** Latest 20 savers, newest first. */
  recentRequests?: CompressionRecentRequest[]
  /** R7 gain-style RTK summary (original `rtk gain` equivalent). */
  rtkGain?: {
    estimator: string
    totalTokensSaved: number
    runs: number
    avgSavingsPct: number
    byFilter: Array<{
      filter: string
      count: number
      tokensSaved: number
      compressedOutputs: number
    }>
    discontinuity: string
  }
}
