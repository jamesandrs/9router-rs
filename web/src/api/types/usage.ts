import type { ZcodeClaimablePlan } from './quota-cards'

export interface ConnectionQuotaInfo {
  used?: number
  total?: number
  resetAt?: string
  remainingPercentage?: number
  remaining?: number
  unlimited?: boolean
  displayName?: string
  name?: string
  modelKey?: string
}

export interface ConnectionUsageResponse {
  plan?: string
  /** Server's own flag: the provider cannot separate the seats behind this label. */
  planAmbiguous?: boolean
  message?: string
  quotas?: Record<string, ConnectionQuotaInfo> | ConnectionQuotaInfo[]
  error?: string
  /** ZCode-only: plans the account may claim right now (e.g. Weekend Build). */
  claimable?: ZcodeClaimablePlan[]
}

// Usage dashboard (Details section): heatmap cells, lifetime cards, node health.
export interface UsageDailyPoint {
  date: string
  requests: number
  tokens: number
  cost: number
}
export interface UsageTopModel {
  model: string
  provider?: string
  tokens: number
}
export interface UsageLifetime {
  totalRequests: number
  totalTokens: number
  peakTokens: number
  peakDate: string
  currentStreak: number
  longestStreak: number
  topModel: UsageTopModel | null
  cacheHitRate: number | null
  successRate: number | null
}
export interface UsageNodeHealth {
  name?: string
  model?: string
  provider: string
  requests: number
  errors: number
  successRate: number
  avgLatencyMs: number | null
  avgTtftMs: number | null
  avgSpeed: number | null
  hasPerfData: boolean
  score: number | null
  promptTokens: number
  completionTokens: number
  cost: number
  lastUsed: string
}
export interface UsageDashboardResponse {
  daily: UsageDailyPoint[]
  nodes: UsageNodeHealth[]
  models: UsageNodeHealth[]
  lifetime: UsageLifetime | null
}

/** One client API key's spend inside the window. */
export interface UsageByAPIKeyItem {
  /** The apiKeys row the spend belongs to; empty when the key was deleted. */
  id: string
  name: string
  /** The masked key, in the form the usage ledger stores. */
  key: string
  /** The masked key in the API keys page's own form. */
  keyDisplay: string
  /** Whether the key is still enabled. */
  active: boolean
  requests: number
  errors: number
  promptTokens: number
  completionTokens: number
  cachedTokens: number
  cost: number
  /** When the key last made a request inside the window. */
  lastUsed: string
}

export interface UsageByAPIKeyTotals {
  requests: number
  errors: number
  promptTokens: number
  completionTokens: number
  cachedTokens: number
  cost: number
}

export interface UsageByAPIKeyResponse {
  period: string
  keys: UsageByAPIKeyItem[]
  totals: UsageByAPIKeyTotals
}

// Codex reset credits. `selectionToken` is the field the dashboard selects
// with; `code` carries the typed refusal the server raised (e.g. no_credit vs
// nothing_to_reset) so the modal can say which happened.
export interface CodexResetCredit {
  selectionToken: string
  resetType?: string
  status?: string
  grantedAt?: string
  expiresAt?: string
  title?: string
  description?: string
}

export interface CodexResetCreditListResponse {
  credits: CodexResetCredit[]
  availableCount: number
  error?: string
  code?: string
}

export interface CodexResetCreditConsumeResponse {
  outcome: 'reset' | 'alreadyRedeemed' | 'error'
  selectionToken?: string
  idempotencyKey?: string
  error?: string
  code?: string
}
