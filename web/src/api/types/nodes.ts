/** Payload accepted by POST /api/connections (upstream POST /api/providers). */
export interface CreateConnectionPayload {
  id?: string
  provider: string
  authType: string
  name?: string
  displayName?: string
  apiKey?: string
  data?: string
  priority?: number
  testStatus?: 'active' | 'unknown' | (string & {})
  proxyPoolId?: string | null
  defaultModel?: string
  /** Operator flag: keep serving while the rate-limit cooldown is active. */
  ignoreRateLimit?: boolean
  /** Explicit per-connection private/loopback opt-in
   * (Ollama Local; server also requires dashboard login). */
  allowPrivateNetworking?: boolean
  providerSpecificData?: Record<string, unknown>
}

/** Result of POST /api/providers/validate. supported=false means this backend
 * has no probe for the provider, so the UI must not claim the key is invalid. */
export interface ValidateProviderResult {
  supported: boolean
  valid: boolean
  error?: string
  models?: string[]
}

export interface ProviderNode {
  id: string
  type: string
  name: string
  prefix?: string
  apiType?: string
  baseUrl?: string
  /**
   * The custom tail of the provider id, without the "openai-compatible-chat-"
   * literal in front of it. Empty for a node created before the field existed.
   */
  urlSuffix?: string
  /** True when the id tail is the random fallback rather than a chosen value. */
  urlSuffixGenerated?: boolean
  createdAt?: string
  updatedAt?: string
  /**
   * The node's capacity policy plus what it has spent against it. Filled by the
   * list endpoint, so the dashboard never has to make a second call to discover
   * what a node is currently allowed.
   */
  limits?: ProviderNodeLimits
}

/** Availability of a live candidate provider namespace or composed id. */
export interface ProviderNodeFieldAvailability {
  value: string
  status: 'available' | 'taken' | 'invalid' | 'automatic' | 'random'
  reason?: string
  providerId?: string
}

export interface ProviderNodeAvailability {
  prefix: ProviderNodeFieldAvailability
  urlSuffix: ProviderNodeFieldAvailability
}

/**
 * ProviderNodeLimits mirrors the Go side (ProviderNodeLimitsResponse). Live
 * figures (`rpmUsedWindow`, `activeConcurrency`) come from the gateway's own
 * limiter and read 0 when nothing has been metered yet.
 */
export interface ProviderNodeLimits {
  rpm: number
  tpm: number
  concurrency: number
  tokenQuota: number
  queueTimeoutMs: number
  /** Per-wait bound against the node's upstream (issue #2686). 0 inherits the global totalRequestTimeoutMs. */
  upstreamTimeoutMs: number
  quotaResetId: number
  contractExpiresAt?: string
  usedTokens: number
  expired: boolean
  rpmUsedWindow: number
  activeConcurrency: number
  /** Per-period spend budget (issue #2689), USD micros; 0 = no ceiling. */
  costLimitMicros: number
  /** daily | weekly | monthly | total; absent reads as the monthly default. */
  costPeriod?: string
  costAlertPct: number
  costHardCutoff: boolean
  /** The state the dispatch gate enforces right now. */
  budgetSpendMicros: number
  /** ok | approaching | exhausted; absent when no ceiling is set. */
  budgetStatus?: string
  budgetResetAt?: string
}

/**
 * ProviderNodeLimitsPatch is the write side. Every field is optional and an
 * omitted field keeps its stored value — sending `0` is what clears one, and the
 * distinction is the whole reason this is a separate call from updateProviderNode.
 */
export interface ProviderNodeLimitsPatch {
  rpm?: number
  tpm?: number
  concurrency?: number
  tokenQuota?: number
  queueTimeoutMs?: number
  /** Whole-call (non-stream) / per-chunk-gap (stream) bound in ms; 0 inherits the global. */
  upstreamTimeoutMs?: number
  /** RFC3339 or a date (YYYY-MM-DD); "" clears the expiry. */
  contractExpiresAt?: string
  /** USD micros; 0 clears the spend budget. */
  costLimitMicros?: number
  costPeriod?: string
  costAlertPct?: number
  costHardCutoff?: boolean
}
