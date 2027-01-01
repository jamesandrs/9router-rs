export interface DatabaseStats {
  databaseSizeBytes: number
  reclaimableBytes: number
  requestDetailsCount: number
  usageHistoryCount: number
  usageHistoryOldestTimestamp?: string
  usageHistoryNewestTimestamp?: string
  walSizeBytes?: number
  shmSizeBytes?: number
  rollupSizeBytes?: number
  activityDirSizeBytes?: number
  usedBytes?: number
  usageDailyCount?: number
  requestDetailsPayloadBytes?: number
  usageHistoryPayloadBytes?: number
  dbState?: string
  readSource?: string
  writeFailures?: number
  overStorageCap?: boolean
  lastPruned?: number
  lastRetentionAt?: string
  observabilityMode?: string
  enableObservability?: boolean
  retentionDays?: number
  maxRequestRecords?: number
  maxStorageMb?: number
  usageHistoryRetentionDays?: number
}

export interface PruneUsageResult {
  success: boolean
  error?: string
  dryRun: boolean
  wouldDelete?: number
  pruned?: number
  carriedTokens?: number
  cutoff: string
  databaseSizeBytes?: number
  reclaimableBytes?: number
}
