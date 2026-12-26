export interface ProviderStrategyConfig {
  proxyPoolId?: string
  rotateStrategy?: string
  strictModelAssignment?: boolean
  [key: string]: unknown
}

export interface Settings {
  appName?: string
  appLogoUrl?: string
  requireApiKey?: boolean
  appDescription?: string
  appTagline?: string
  loginLogo?: string
  trayAppName?: string
  trayIcon?: string
  tunnelDashboardAccess?: boolean
  tunnelWatchdogEnabled?: boolean
  tailscaleWatchdogEnabled?: boolean
  hideUnusedTunnel?: boolean
  tunnelWorkerUrl?: string
  rtkEnabled?: boolean
  /** Deprecated compat (R6): original RTK is on/off, no levels. Server heals to 'standard'. */
  rtkIntensity?: 'minimal' | 'standard' | 'aggressive' | (string & {})
  /** R7 sparse enable map: absent id = enabled, only false entries stored. */
  rtkFilterEnabled?: Record<string, boolean>
  /** R7 disabled catalog ids (derived server-side from rtkFilterEnabled). */
  rtkDisabledFilters?: string[]
  /** R7 stats discontinuity marker; null until first healed write. */
  rtkStatsMarker?: { version: number; estimator: string; sinceMs: number } | null
  /** R8 project custom filters file (filters.toml path; relative = under data dir). */
  rtkProjectFiltersPath?: string
  /** Folds a tool result that repeats an identical earlier one in the same conversation. */
  toolDedupEnabled?: boolean
  /**
   * Context compaction: folds tool outputs behind the protected head and tail
   * of the conversation into head/tail stubs once the request outgrows the
   * serving model's context budget.
   */
  compactEnabled?: boolean
  /** Injection guard (default on): flag-only warn audit via guardrails injection detector. */
  injectionGuardEnabled?: boolean
  /**
   * Safe deterministic cleanup: merges blank-line runs and strips trailing
   * line whitespace (fenced code stays byte-identical) and drops a later
   * system/developer message equal to an earlier one.
   */
  safeCleanupEnabled?: boolean
  /** Provider-direct model auto-sync (U2), default on. */
  modelAutoSync?: boolean
  /** Auto-sync interval minutes, 15..1440, default 360. */
  modelSyncIntervalMinutes?: number
  /** Per-lane auto-sync toggles keyed by canonical lane id. */
  modelAutoSyncProviders?: Record<string, boolean>
  cavemanEnabled?: boolean
  cavemanMode?: 'simple' | 'advance' | (string & {})
  cavemanLevel?: string
  cavemanAutoClarity?: boolean
  cavemanInputMode?: boolean
  cavemanPreserveKeywords?: string
  ponytailEnabled?: boolean
  ponytailLevel?: string
  adhdEnabled?: boolean
  adhdLevel?: string
  headroomEnabled?: boolean
  headroomAutostart?: boolean
  headroomEngine?: 'builtin' | 'external'
  headroomUrl?: string
  headroomTimeoutMs?: number
  headroomKompress?: boolean
  /** Qoder / Qoder CN daily-credit check-in. */
  qoderCheckin?: boolean
  /** MiniMax Code daily check-in (每日签到). */
  minimaxCheckin?: boolean
  semanticCacheEnabled?: boolean
  /**
   * Exact-match response cache: a byte-identical request is answered from the
   * gateway without a provider call. Independent of the semantic cache — no
   * similarity matching, only identity.
   */
  promptCacheEnabled?: boolean
  semanticCacheTTL?: number
  // Prompt-cache window 9router pins on Claude head anchors: "5m" (default) or "1h".
  claudeCacheTtl?: '5m' | '1h'
  semanticCacheMaxEntries?: number
  autoUpdate?: boolean
  /** Dashboard security & SSO (profile page, Next parity). */
  requireLogin?: boolean
  defaultPassword?: boolean
  hasPassword?: boolean
  authMode?: string
  ssoType?: string
  oidcIssuerUrl?: string
  oidcClientId?: string
  /**
   * OIDC client secret for confidential clients. The server strips it from
   * GET /api/settings responses, so it is write-only here: the form never
   * pre-fills it and only sends it when the operator typed a new value.
   */
  oidcClientSecret?: string
  oidcScopes?: string
  oidcLoginLabel?: string
  samlEntryPoint?: string
  samlIssuer?: string
  samlCert?: string
  samlLoginLabel?: string
  samlAttributeEmail?: string
  samlAttributeName?: string
  /** Routing and network preferences (profile page). */
  fallbackStrategy?: string
  comboStrategy?: string
  stickyRoundRobinLimit?: number
  comboStickyRoundRobinLimit?: number
  /** Serve requests from the account that frees up first when all are cooling down. */
  forceFallback?: boolean
  enableObservability?: boolean
  /** Global system prompt: prefix leads the system prompt, suffix ends it. */
  systemPromptEnabled?: boolean
  systemPromptPrefix?: string
  systemPromptSuffix?: string
  outboundProxyEnabled?: boolean
  outboundProxyUrl?: string
  outboundNoProxy?: string
  providerStrategies?: Record<string, ProviderStrategyConfig>
  /**
   * Codex plan order: rank eligible Codex connections by the operator's tier
   * list before the manual `priority` order. Off by default; the stored
   * priority rows are never rewritten (internal/handlers/chat/codex_plan_order.go).
   */
  codexPlanOrderEnabled?: boolean
  codexPlanOrderTiers?: string[]
  /**
   * Sidebar layout: the entry ids the operator hid, and the arrangement they
   * moved the entries into. The canonical id list lives in web/src/shared/lib/nav.ts;
   * the server only checks the shape
   * (internal/handlers/dashboard/navvisibility.go).
   */
  navVisibility?: { hidden?: string[]; order?: string[] }
  /**
   * Display currency for every cost surface. Costs themselves are stored in USD;
   * see web/src/shared/lib/currency.ts for the catalog and the formatting rules.
   */
  displayCurrency?: {
    code?: string
    rates?: Record<string, number>
    showBoth?: boolean
    updatedAt?: string
  }
  [key: string]: unknown
}

/**
 * One provider's outbound header overrides. `builtinHeaders` is what the
 * registry already sends on this provider's requests; `blockedHeaders` is the
 * set an override may never carry (credentials, framing, destination), so the
 * UI can disable those fields instead of discovering them through a 400.
 */
export interface ProviderOverridesResponse {
  provider: string
  headers: Record<string, string>
  builtinHeaders: Record<string, string>
  blockedHeaders: string[]
}

/** One editable capability field, as the server describes it. */
export interface ModelCapsField {
  key: string
  label: string
  desc: string
  type: 'boolean' | 'number'
}

/**
 * The per-model capability editor's payload. `capsOverride` holds only what the
 * operator pinned (absent key = Auto); `detected` is what the gateway currently
 * resolves, so an Auto field shows the real number rather than a placeholder.
 */
export interface ModelCapsOverrideResponse {
  provider: string
  model: string
  capsOverride: Record<string, boolean | number>
  detected: Record<string, unknown>
  fields: ModelCapsField[]
  maxTokens: number
}
