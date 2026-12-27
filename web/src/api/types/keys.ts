export interface APIKey {
  id: string
  /**
   * The stored secret. Empty for a caller authenticated with an engine client
   * key, and for rows created before #199, whose plaintext was hashed away and
   * cannot be recovered — the UI falls back to `keyDisplay` in both cases.
   */
  key: string
  name: string | null
  /**
   * Operator-facing free-text note on the key (#2626). Empty or null when
   * unset; the server trims it and stores a blank one as cleared.
   */
  note?: string | null
  machineId: string | null
  isActive: number
  createdAt: string
  /** Masked secret, same length as the key itself, e.g. `sk-6••008f`. Always present. */
  keyDisplay?: string
  /** Rate limits. 0 means unlimited. */
  rateLimitRpm?: number
  rateLimitRph?: number
  rateLimitRpd?: number
  rateLimitTpm?: number
  rateLimitConcurrency?: number
  /** Lifetime prompt+completion token budget. 0 means unlimited. */
  tokenQuota?: number
  /** Context window one request from this key may use, in tokens. 0 means the model's own window. */
  contextLimit?: number
  /** Spend recorded against tokenQuota since the budget was last reset (#365). */
  usedTokens?: number
  /** How long a request waits for a free concurrency slot, in ms. 0 uses the server default. */
  queueTimeoutMs?: number
  /** RFC3339 UTC. Empty means the key never expires. */
  expiresAt?: string
  lastUsedAt?: string
  usedCount?: number
  /** Free-form JSON object, e.g. { customerId, priceCents }. */
  metadata?: string
  /** Plan template this key inherits from. Empty means no plan. */
  planId?: string
  /** Per-period cost budget, in integer USD micros (1e-6 of a dollar). 0 means no cost limit. */
  limitMicros?: number
  /** Per-period token budget. 0 means no token limit. */
  limitTokens?: number
  /** Window the budget resets on. Empty means monthly — the engine's default. */
  budgetPeriod?: PlanPeriod
  /** Warn at this percentage of the period budget, 0-100. 0 means no warning. */
  alertPct?: number
  /** True when exhausted requests are refused with 402; false when they only carry a warning header. */
  hardCutoff?: boolean
  /** Temporary budget top-up in USD micros; effective ceiling is limitMicros + raise while unexpired. 0 = no raise. */
  tempBudgetIncreaseMicros?: number
  /** RFC3339 expiry of the temp raise; empty = no raise. Reverts at read time. */
  tempBudgetExpiry?: string
  /** Per-session spend ceiling, USD micros. 0 = off. In-memory, 24h idle evict. */
  maxBudgetPerSession?: number
  /** Per-session admitted-call ceiling. 0 = off. */
  maxIterations?: number
  /** Refuse calls naming no session id. */
  requireSessionID?: boolean
}

export interface APIKeyPolicy {
  rateLimitRpm?: number
  rateLimitRph?: number
  rateLimitRpd?: number
  rateLimitTpm?: number
  rateLimitConcurrency?: number
  /** Lifetime token budget. 0 means unlimited. */
  tokenQuota?: number
  /** Context window one request from this key may use, in tokens. 0 means the model's own window. */
  contextLimit?: number
  /** Concurrency queue timeout in ms. 0 uses the server default. */
  queueTimeoutMs?: number
  expiresAt?: string
  metadata?: string
  /** Renames the key. An empty string clears the stored name. */
  name?: string
  /**
   * Operator-facing free-text note. Always sent as a string — empty clears
   * the stored note, because the server reads a missing field as "leave it
   * alone" and null would leave the note in place.
   */
  note?: string
  /** Plan template to inherit. An empty string detaches the key. */
  planId?: string
  /**
   * Per-period cost budget, in integer USD micros (1e-6 of a dollar). Always send
   * a number: the server treats an omitted field as "keep stored value" and an
   * explicit 0 as "disable", so 0 is how the operator clears a cost limit.
   */
  limitMicros?: number
  /** Per-period token budget. 0 means no token limit. */
  limitTokens?: number
  /** Window the budget resets on: "daily" | "weekly" | "monthly" | "total". Always sent; empty means monthly. */
  budgetPeriod?: string
  /** Warn at this percentage of the period budget, 0-100. 0 means no warning. */
  alertPct?: number
  /** True when exhausted requests are refused with 402; false when they only carry a warning header. */
  hardCutoff?: boolean
  /** Temporary budget top-up in USD micros. Explicit 0 clears; replaces, never stacks. */
  tempBudgetIncreaseMicros?: number
  /** RFC3339 expiry of the temp raise. Empty clears. */
  tempBudgetExpiry?: string
  /** Per-session spend ceiling, USD micros. Explicit 0 clears. */
  maxBudgetPerSession?: number
  /** Per-session admitted-call ceiling. Explicit 0 clears. */
  maxIterations?: number
  /** Refuse calls naming no session id. */
  requireSessionID?: boolean
  /** Model allowlist, in the shape the policy route writes it whole.
   *  `restricted` accompanies `allow`: an omitted flag means "unrestricted", so
   *  sending only `allow` does not restrict a key. */
  access?: { restricted?: boolean; allow: string[] }
}

/**
 * A key's period budget as the budget engine sees it: the ceiling, what has
 * already been spent against it in the open window, and where the two stand
 * relative to each other.
 */
export interface ApiKeyBudget {
  id: string
  /** Cost ceiling for the open window, integer USD micros. 0 means no cost limit. */
  limitMicros: number
  /** Stored temp raise in USD micros (already folded into limitMicros while live). */
  tempBudgetIncreaseMicros?: number
  /** RFC3339 expiry of the temp raise; empty = none. */
  tempBudgetExpiry?: string
  /** Token ceiling for the open window. 0 means no token limit. */
  limitTokens: number
  /** Window the numbers reset on. */
  period: PlanPeriod
  /** Warning threshold, 0-100. 0 means no warning. */
  alertPct: number
  /** True when exhausted requests are refused with 402; false when they only carry a warning header. */
  hardCutoff: boolean
  /** A budget is armed when at least one axis has a nonzero ceiling. */
  armed: boolean
  /** Spend recorded in the open window, integer USD micros. */
  spentMicros: number
  /** Spend recorded in the open window, tokens. */
  spentTokens: number
  /** What is left on each axis before the window resets. */
  remainingMicros: number
  remainingTokens: number
  /** RFC3339 UTC. Empty for the "total" period, which never resets. */
  resetAt: string
  /** "ok", "approaching" (past alertPct) or "exhausted". */
  status: 'ok' | 'approaching' | 'exhausted'
  /** Present when spend cannot be measured — e.g. a key whose secret was hashed away. */
  note?: string
}
/** A reusable policy template (F-3). Keys inherit its limits as defaults. */
export interface Plan {
  id: string
  name: string
  description: string
  limitMicros: number
  limitTokens: number
  rpmLimit: number
  tpmLimit: number
  rphLimit: number
  rpdLimit: number
  concurrencyLimit: number
  period: PlanPeriod
  alertPct: number
  hardCutoff: boolean
  allowedModels: string[]
  createdAt: string
  updatedAt: string
}

export type PlanPeriod = 'daily' | 'weekly' | 'monthly' | 'total'

/** A plan write. Omitted fields keep their stored value on update. */
export type PlanInput = Partial<Omit<Plan, 'id' | 'createdAt' | 'updatedAt'>>

/** A named key-policy snapshot (V7). Create-time preset only:
 * applying it stamps the policy onto the new key; later
 * template edits never reach existing keys. */
export interface KeyTemplatePolicy {
  schemaVersion: 1
  rateLimit: { rpm: number; tpm: number; rph: number; rpd: number; concurrency: number }
  tokenQuota: number
  queueTimeoutMs: number
  budget: {
    limitMicros: number
    limitTokens: number
    period: PlanPeriod
    alertPct: number
    hardCutoff: boolean
  }
  contextLimit: number
  expiry: { mode: 'none' | 'relative'; ttlSeconds?: number }
  planId?: string
  allowedModels: string[]
}

export interface KeyTemplate {
  id: string
  name: string
  description: string
  policy: KeyTemplatePolicy
  sourceKeyId: string
  createdAt: string
  updatedAt: string
}
