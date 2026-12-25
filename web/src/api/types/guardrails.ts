export interface GuardrailPolicy {
  id: string
  tenantId: string
  scope: string
  scopeId: string
  name: string
  enabled: boolean
  config: string
  createdAt: string
  updatedAt: string
  effectiveAction?: string
  scopeNote?: string
}

export interface LoginLockout {
  ip: string
  fails: number
  lockLevel: number
  lockUntil: string
  lastFailAt: string
}

/** One ranked client IP on the spam ranking (issue #2661). */
export interface SpamIPRow {
  rank: number
  ip: string
  country: string
  flag: string
  requests: number
  errors: number
  rate429: number
  uniqueKeys: number
  keys: string[]
  firstSeen: string
  lastSeen: string
}

/** One ranked masked client key on the spam ranking. */
export interface SpamKeyRow {
  rank: number
  apiKeyMasked: string
  requests: number
  errors: number
  rate429: number
  uniqueIps: number
  firstSeen: string
  lastSeen: string
}

export interface SpamTotals {
  requests: number
  errors: number
  rate429: number
  uniqueIps: number
  uniqueKeys: number
}

/** One per-request row of the spam capture's recent log. Masked keys only. */
export interface SpamRecentRow {
  timestamp: string
  clientIp: string
  country: string
  flag: string
  apiKeyMasked: string
  status: string
  statusCode: number
}

export interface BlockedIPEntry {
  ip: string
  country: string
  blockedAt: string
  reason: string
  blockedBy: string
}

export type SpamPeriod = '24h' | '7d' | '30d' | 'all'

export interface SpamRankingResponse {
  period: SpamPeriod
  byIp: SpamIPRow[]
  byKey: SpamKeyRow[]
  totals: SpamTotals
  recent: SpamRecentRow[]
  blocked: BlockedIPEntry[]
}


export interface GuardrailLog {
  id: string
  tenantId: string
  apiKeyId?: string
  provider?: string
  model?: string
  detector: string
  direction: string
  action: string
  severity?: string
  reason?: string
  findings?: string
  createdAt: string
}

/** Read-only trigger statistics: one total per detector over the window. */
export interface GuardrailStats {
  days: number
  totals: Record<string, number>
}

export interface VaultStatus {
  enabled: boolean
  sealedCount: number
  plaintextCount: number
}
