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
  region: string
  regionStrict: boolean
  countries: string[]
  idleMinutes: number
  maxConcurrent: number
  forceRegistration: boolean
}

export interface WarpStatus {
  enabled: boolean
  running: boolean
  building?: boolean
  lastError?: string
  options: WarpOptions
  active: {
    egressIp: string
    country: string
    colo: string
    region: string
    coloRegion: string
    coloCountry: string
    preferredRegion: string
    regionMatch: boolean
    preferredCountry: string
    nextCountry: string
    countryMatch: boolean
    countryReason: string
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
  currentCountry: string
  nextCountry: string
  bestColo: string
  bestRegion: string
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
  burnt?: Array<{
    key: string
    kind: string
    value: string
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
export function warpSettingsPayload(
  enabled: boolean,
  options: WarpOptions,
  lanesText: string,
  countriesText = ''
) {
  return {
    warp: {
      ...options,
      enabled,
      lanes: lanesText
        .split(',')
        .map((lane) => lane.trim().toLowerCase())
        .filter(Boolean),
      countries: countriesText
        .split(',')
        .map((code) => code.trim().toUpperCase())
        .filter(Boolean),
    },
  }
}

export function warpHeadline(status: WarpStatus | null): string {
  if (!status) return 'unknown'
  if (!status.enabled) return 'off'
  if (!status.active) return 'enabled · idle (starts on first lane request)'
  const a = status.active
  return `${a.egressIp} · ${a.region || a.country || '—'} · ${a.transport}${a.warpOn ? ' · warp=on' : ''}`
}
