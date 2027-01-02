export interface WarpOptions {
  proactive: boolean
  reactive: boolean
  lanes: string[]
  maxHops: number
  proactiveTurns: number
  proactiveMinutes: number
  minRotateSeconds: number
  spareCount: number
  poolSize: number
  sampleAttempts: number
  sampleEgress: boolean
  burntLedger: boolean
  burntMinutes: number
  registrationCooldownMinutes: number
  transport: string
  endpoint: string
  idleMinutes: number
  maxConcurrent: number
  forceRegistration: boolean
}

export interface WarpStatus {
  enabled: boolean
  // Null on a degraded (lock-timeout) snapshot: live
  // state unknown, never guessed server-side.
  running: boolean | null
  building?: boolean | null
  degraded?: boolean
  lastError?: string
  options: WarpOptions
  active: {
    egressIp: string
    egressKey?: string
    country: string
    colo: string
    region: string
    coloRegion: string
    coloCountry: string
    warpOn: boolean
    transport: string
    endpoint: string
    handshakeMs: number
    poolIndex: number
    ageSeconds: number
    turns: number
  } | null
  sparesReady: number
  poolReady: number
  benchReady?: number
  bench?: Array<{
    rank: number
    score: number
    colo: string
    coloRegion: string
    transport: string
    poolIndex: number
    handshakeMs: number
    ageSeconds: number
  }>
  keypoolReady?: number
  keypool?: Array<{
    rank: number
    poolIndex: number
    score: number
    successes: number
    failures: number
    latencyEwmaMs: number
    cooldownSeconds: number
  }>
  autoHops?: {
    maxHops: number
    deadlineSeconds: number
    benchReady: number
    keypoolReady: number
  }
  bestColo: string
  bestRegion: string
  bestRegionSource?: string
  quotaWindows?: Record<
    string,
    {
      provider: string
      scope: string
      windowSeconds: number
      burntCount: number
      nextResetUnix: number
      resetInSeconds: number
      byModel?: Array<{
        model: string
        burntCount: number
        nextResetUnix: number
        resetInSeconds: number
      }>
    }
  >
  quotaInventory?: Array<{
    key: string
    provider: string
    model: string
    servedRequests: number
    state: string
    resetUnix: number
    resetInSeconds: number
  }>
  quotaResetUnix: number
  quotaResetInSeconds: number
  lastEgress: { ip: string; country: string; colo: string; transport: string }
  counters: {
    requests: number
    rotations: number
    reactiveRotations: number
    proactiveRotations: number
    burntEgresses: number
  }
  registrationCooldownUntilUnix: number
  cooldownQueue?: Array<{
    rank: number
    score: number
    provider?: string
    model?: string
    kind: string
    value: string
    exact?: boolean
    reason?: string
    servedRequests?: number
    state?: string
    resetSource?: string
    expiresUnix: number
    expiresInSeconds: number
  }>
  burnt?: Array<{
    key: string
    provider?: string
    model?: string
    kind: string
    value: string
    exact?: boolean
    reason?: string
    servedRequests?: number
    state?: string
    resetSource?: string
    burntAtUnix: number
    expiresUnix: number
    expiresInSeconds: number
  }>
}

/** Countdown label for one burnt-ledger entry. */
export function burntCountdown(expiresUnix: number, nowSeconds: number): string {
  const left = Math.max(0, expiresUnix - nowSeconds)
  const h = Math.floor(left / 3600)
  const m = Math.floor((left % 3600) / 60)
  const sec = left % 60
  return h > 0 ? `${h}h ${m}m ${sec}s` : m > 0 ? `${m}m ${sec}s` : `${sec}s`
}

/** Full warp object for settings PATCH (server replaces warp whole, then normalizes/clamps). */
/** Broken manual override (Harry SIN cert loop) heals to automatic. */
export function clearBrokenWarpEndpoint(endpoint: string): string {
  const text = endpoint.trim()
  return text === '162.159.198.2' || text === '162.159.198.2:443' ? '' : text
}

/** Zero-config headline state for the automatic panel. */
export function automaticWarpState(status: WarpStatus | null): string {
  if (!status) return 'Automatic · checking'
  if (!status.enabled) return 'Automatic · off'
  if (status.degraded) return 'Automatic · status unknown (supervisor busy)'
  if (status.building) return 'Automatic · building tunnel'
  if (status.active) return 'Automatic · connected'
  if (status.lastError) return 'Automatic · recovering'
  return 'Automatic · idle (starts on first Zen/Kilo request)'
}

export interface CooldownRow {
  rank: number
  provider: string
  model: string
  kind: string
  value: string
  exact: boolean
  reason: string
  servedRequests: number
  state: string
  resetSource: string
  expiresUnix: number
}

/** Cooldown queue rows, shortest countdown first, bounded for render. */
export function cooldownQueueRows(status: WarpStatus | null, limit = 8): CooldownRow[] {
  const source = status?.cooldownQueue?.length ? status.cooldownQueue : (status?.burnt ?? [])
  return [...source]
    .sort((a, b) => a.expiresUnix - b.expiresUnix)
    .slice(0, limit)
    .map((entry, index) => ({
      rank: index + 1,
      provider: entry.provider ?? '',
      model: entry.model ?? '',
      kind: entry.kind,
      value: entry.value,
      exact: entry.exact ?? false,
      reason: entry.reason ?? '',
      servedRequests: entry.servedRequests ?? 0,
      state: entry.state ?? (entry.exact ? 'parked' : 'cooling'),
      resetSource: entry.resetSource ?? '',
      expiresUnix: entry.expiresUnix,
    }))
}

/** One selectable Warp provider lane (combo-picker style). */
export interface WarpLaneOption {
  /** Lane slug stored in warp.lanes (= model source). */
  id: string
  label: string
  group: string
  hint: string
}

/**
 * Providers whose send path actually dials through Warp
 * today: zen/kilo lanes, custom-node prefixes
 * (gemini/tokenharbor materialize as custom nodes), and
 * Kiro/Antigravity inference only (auth/sync/usage stay
 * direct; their 429 is account quota, never rotated).
 */
export const BUILTIN_WARP_LANES: WarpLaneOption[] = [
  { id: 'zen', label: 'OpenCode Zen', group: 'Free', hint: 'oc/ free lane · UTC-day/IP' },
  { id: 'kilo', label: 'Kilo Code', group: 'Free', hint: 'kc/ free lane · hourly/IP' },
  { id: 'gemini', label: 'Google Gemini API', group: 'API Key', hint: 'gemini/ models' },
  { id: 'tokenharbor', label: 'TokenHarbor', group: 'API Key', hint: 'tokenharbor/ models' },
  { id: 'kiro', label: 'Kiro', group: 'Auth', hint: 'kr/ models · inference only' },
  {
    id: 'antigravity-cli',
    label: 'Antigravity',
    group: 'Auth',
    hint: 'agy/ models · inference only',
  },
]

/**
 * Selector options: built-ins, then custom provider
 * nodes by prefix, then any saved lane with no matching
 * provider (preserved, never silently dropped).
 */
export function warpLaneOptions(
  nodes: Array<{ name?: string; prefix?: string }>,
  selected: string[]
): WarpLaneOption[] {
  const options = [...BUILTIN_WARP_LANES]
  const seen = new Set(options.map((option) => option.id))
  for (const node of nodes) {
    const prefix = (node.prefix ?? '').trim().toLowerCase()
    if (!prefix || seen.has(prefix)) continue
    seen.add(prefix)
    options.push({
      id: prefix,
      label: node.name?.trim() || prefix,
      group: 'Custom providers',
      hint: `${prefix}/ models`,
    })
  }
  for (const lane of selected) {
    const raw = lane.trim().toLowerCase()
    const id =
      raw === 'ag' || raw === 'agy' || raw === 'antigravity'
        ? 'antigravity-cli'
        : raw === 'kr'
          ? 'kiro'
          : raw
    if (!id || seen.has(id)) continue
    seen.add(id)
    options.push({ id, label: id, group: 'Saved lanes', hint: 'no matching provider found' })
  }
  return options
}

/** Combo-picker style search over label/id/group/hint. */
export function filterWarpLaneOptions(options: WarpLaneOption[], query: string): WarpLaneOption[] {
  const needle = query.trim().toLowerCase()
  if (!needle) return options
  return options.filter((option) =>
    `${option.label} ${option.id} ${option.group} ${option.hint}`.toLowerCase().includes(needle)
  )
}

/** Toggle one lane, preserving selection order. */
export function toggleWarpLane(selected: string[], lane: string): string[] {
  const id = lane.trim().toLowerCase()
  return selected.includes(id) ? selected.filter((entry) => entry !== id) : [...selected, id]
}

export function warpSettingsPayload(
  enabled: boolean,
  options: WarpOptions,
  lanes: string | string[]
) {
  const laneList = (Array.isArray(lanes) ? lanes : lanes.split(','))
    .map((lane) => lane.trim().toLowerCase())
    .map((lane) =>
      lane === 'kr'
        ? 'kiro'
        : lane === 'ag' || lane === 'agy' || lane === 'antigravity'
          ? 'antigravity-cli'
          : lane
    )
    .filter(Boolean)
  return {
    warp: {
      ...options,
      // Enabling Warp enables reactive 429 rotation —
      // a stored reactive:false must never persist
      // beside enabled:true (hop budget inactive, 429
      // surfaces direct). Proactive stays as chosen.
      reactive: enabled ? true : options.reactive,
      endpoint: clearBrokenWarpEndpoint(options.endpoint),
      enabled,
      lanes: [...new Set(laneList)],
    },
  }
}

/**
 * Warning for the broken enabled-but-not-reactive
 * state (stored config or a just-toggled-off switch):
 * quota 429s surface direct instead of hopping.
 * Saving heals reactive back on while Warp is enabled.
 */
export function warpReactiveWarning(
  enabled: boolean,
  options: WarpOptions | null | undefined
): string | null {
  if (!enabled || !options || options.reactive) return null
  return 'Warp is on but reactive 429 rotation is off — quota 429s will surface instead of hopping egress. Saving re-enables reactive rotation while Warp is on.'
}

/**
 * The one Settings save payload: form fields plus the Warp
 * panel's pending payload. Stale `warp` inside the settings
 * form is always stripped — the panel owns warp state, and
 * saving settings must never clobber it (double-save bug:
 * two Save buttons, two persistence paths).
 */
export function mergeSettingsSave(
  formData: Record<string, unknown>,
  warpPayload: { warp: unknown } | null
): Record<string, unknown> {
  const { warp: _staleWarp, ...rest } = formData
  return warpPayload ? { ...rest, warp: warpPayload.warp } : rest
}

export function warpHeadline(status: WarpStatus | null): string {
  if (!status) return 'unknown'
  if (!status.enabled) return 'off'
  if (!status.active) return 'enabled · idle (starts on first lane request)'
  const a = status.active
  return `${a.egressIp} · ${a.region || a.country || '—'} · ${a.transport}${a.warpOn ? ' · warp=on' : ''}`
}

/** Automatic bench/keypool/auto-hops headline (no stored IPs). */
export function benchKeypoolLabel(status: WarpStatus | null): string {
  const bench = status?.benchReady ?? status?.sparesReady ?? 0
  const keypool = status?.keypoolReady ?? status?.poolReady ?? 0
  const hops = status?.autoHops?.maxHops ?? status?.options.maxHops ?? 60
  const deadline = status?.autoHops?.deadlineSeconds ?? 180
  return `bench ${bench} ready · keypool ${keypool} registrations · auto-hops up to ${hops} in ${deadline}s until 200`
}

/** Per-provider per-IP cooldown label: Zen UTC-day, Kilo hourly; countdown is the earliest exact per-IP reset. */
export function quotaWindowLabel(
  status: WarpStatus | null,
  provider: 'zen' | 'kilo',
  nowSeconds: number
): string {
  const window = status?.quotaWindows?.[provider]
  const scope = provider === 'zen' ? 'UTC-day/IP' : 'hourly/IP'
  if (!window || window.burntCount === 0 || window.nextResetUnix <= nowSeconds) {
    return `${provider} ${scope} · no cooldown`
  }
  return `${provider} ${scope} · ${window.burntCount} burnt · resets in ${burntCountdown(window.nextResetUnix, nowSeconds)}`
}

export interface QuotaModelRow {
  model: string
  burntCount: number
  nextResetUnix: number
}

/** Live per-model burnt rows for one provider, soonest reset first. */
export function quotaModelRows(
  status: WarpStatus | null,
  provider: 'zen' | 'kilo',
  nowSeconds: number
): QuotaModelRow[] {
  return [...(status?.quotaWindows?.[provider]?.byModel ?? [])]
    .filter((row) => row.burntCount > 0 && row.nextResetUnix > nowSeconds)
    .sort((a, b) => a.nextResetUnix - b.nextResetUnix)
    .map((row) => ({
      model: row.model || 'all models',
      burntCount: row.burntCount,
      nextResetUnix: row.nextResetUnix,
    }))
}

export interface QuotaInventoryRow {
  key: string
  provider: string
  model: string
  servedRequests: number
  state: string
  resetUnix: number
}

const INVENTORY_STATE_RANK: Record<string, number> = { parked: 0, cooling: 1, available: 2 }

/** Quota-unit inventory: parked/cooling first, then available; bounded. */
export function quotaInventoryRows(status: WarpStatus | null, limit = 8): QuotaInventoryRow[] {
  return [...(status?.quotaInventory ?? [])]
    .sort(
      (a, b) =>
        (INVENTORY_STATE_RANK[a.state] ?? 3) - (INVENTORY_STATE_RANK[b.state] ?? 3) ||
        (a.resetUnix || Number.MAX_SAFE_INTEGER) - (b.resetUnix || Number.MAX_SAFE_INTEGER) ||
        b.servedRequests - a.servedRequests
    )
    .slice(0, limit)
    .map((row) => ({
      key: row.key,
      provider: row.provider || '—',
      model: row.model || 'all models',
      servedRequests: row.servedRequests,
      state: row.state,
      resetUnix: row.resetUnix,
    }))
}
