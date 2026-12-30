import { describe, expect, it } from 'vitest'
import {
  automaticWarpState,
  benchKeypoolLabel,
  burntCountdown,
  clearBrokenWarpEndpoint,
  cooldownQueueRows,
  filterWarpLaneOptions,
  quotaWindowLabel,
  toggleWarpLane,
  warpHeadline,
  warpLaneOptions,
  warpSettingsPayload,
  type WarpOptions,
  type WarpStatus,
} from './warp'

const options: WarpOptions = {
  proactive: true,
  reactive: true,
  lanes: ['zen', 'kilo'],
  maxHops: 2,
  proactiveTurns: 20,
  proactiveMinutes: 20,
  minRotateSeconds: 45,
  spareCount: 1,
  poolSize: 4,
  sampleAttempts: 3,
  sampleEgress: true,
  burntLedger: true,
  burntMinutes: 60,
  registrationCooldownMinutes: 15,
  transport: 'auto',
  endpoint: '',
  region: 'apac',
  regionStrict: false,
  countries: ['ID', 'SG', 'MY'],
  idleMinutes: 0,
  maxConcurrent: 64,
  forceRegistration: false,
}

describe('warp panel helpers', () => {
  it('builds full settings payload with parsed lanes', () => {
    const payload = warpSettingsPayload(true, options, 'Zen, kilo , custom-1', 'id, sg ,my')
    expect(payload.warp.enabled).toBe(true)
    expect(payload.warp.lanes).toEqual(['zen', 'kilo', 'custom-1'])
    expect(payload.warp.maxHops).toBe(2)
    expect(payload.warp.region).toBe('apac')
    expect(payload.warp.countries).toEqual(['ID', 'SG', 'MY'])
  })

  it('headlines off, idle and live egress', () => {
    const base: WarpStatus = {
      enabled: false,
      running: false,
      options,
      active: null,
      sparesReady: 0,
      poolReady: 0,
      currentCountry: 'ID',
      nextCountry: 'SG',
      lastEgress: { ip: '', country: '', colo: '', transport: '' },
      counters: {
        requests: 0,
        rotations: 0,
        reactiveRotations: 0,
        proactiveRotations: 0,
        burntEgresses: 0,
      },
      bestColo: '',
      bestRegion: '',
      quotaResetUnix: 0,
      quotaResetInSeconds: 0,
      registrationCooldownUntilUnix: 0,
    }
    expect(warpHeadline(base)).toBe('off')
    expect(warpHeadline({ ...base, enabled: true })).toContain('idle')
    expect(
      warpHeadline({
        ...base,
        enabled: true,
        running: true,
        active: {
          egressIp: '104.28.1.2',
          country: 'US',
          colo: 'SEA',
          region: 'US (SEA)',
          coloRegion: 'north-america',
          coloCountry: 'US',
          preferredRegion: 'apac',
          regionMatch: false,
          preferredCountry: 'ID',
          nextCountry: 'SG',
          countryMatch: false,
          countryReason: 'ID unmet',
          warpOn: true,
          transport: 'h2-connect-ip',
          endpoint: '162.159.198.2:443',
          handshakeMs: 300,
          poolIndex: 0,
          ageSeconds: 5,
          turns: 1,
        },
      })
    ).toBe('104.28.1.2 · US (SEA) · h2-connect-ip · warp=on')
  })
})

describe('warp provider selector', () => {
  it('lists built-ins + custom prefixes, preserves saved lanes, searches and toggles', () => {
    const options = warpLaneOptions(
      [
        { name: 'Particle AI', prefix: 'particle-ai' },
        { name: 'Gemini node', prefix: 'gemini' },
        { name: 'No prefix' },
      ],
      ['zen', 'legacy-lane']
    )
    expect(options.map((option) => option.id)).toEqual([
      'zen',
      'kilo',
      'gemini',
      'tokenharbor',
      'kiro',
      'antigravity',
      'particle-ai',
      'legacy-lane',
    ])
    expect(options.find((option) => option.id === 'particle-ai')?.group).toBe('Custom providers')
    expect(options.find((option) => option.id === 'legacy-lane')?.group).toBe('Saved lanes')
    // Kiro/Antigravity: Auth group, inference only.
    for (const id of ['kiro', 'antigravity']) {
      const option = options.find((entry) => entry.id === id)
      expect(option?.group).toBe('Auth')
      expect(option?.hint).toContain('inference only')
    }
    expect(options.find((option) => option.id === 'kiro')?.hint).toContain('kr/ models')
    expect(options.find((option) => option.id === 'antigravity')?.hint).toContain('ag/ models')
    expect(filterWarpLaneOptions(options, 'particle').map((option) => option.id)).toEqual([
      'particle-ai',
    ])
    expect(filterWarpLaneOptions(options, 'free').map((option) => option.id)).toEqual([
      'zen',
      'kilo',
    ])
    expect(toggleWarpLane(['zen', 'kilo'], 'gemini')).toEqual(['zen', 'kilo', 'gemini'])
    expect(toggleWarpLane(['zen', 'kilo'], 'zen')).toEqual(['kilo'])
    const payload = warpSettingsPayload(true, optionsFixture(), ['Zen', 'particle-ai', 'zen'])
    expect(payload.warp.lanes).toEqual(['zen', 'particle-ai'])
    // Selector payload: kiro/antigravity preserved,
    // kr/ag aliases heal to the stored lane slugs.
    const authPayload = warpSettingsPayload(true, optionsFixture(), [
      'kiro',
      'antigravity',
      'kr',
      'ag',
    ])
    expect(authPayload.warp.lanes).toEqual(['kiro', 'antigravity'])
  })
})

function optionsFixture(): WarpOptions {
  return options
}

describe('bench/keypool automatic label', () => {
  it('shows bench, keypool and bounded auto-hops', () => {
    const status = {
      benchReady: 3,
      keypoolReady: 8,
      autoHops: { maxHops: 15, deadlineSeconds: 75, benchReady: 3, keypoolReady: 8 },
    } as unknown as WarpStatus
    expect(benchKeypoolLabel(status)).toBe(
      'bench 3 ready · keypool 8 registrations · auto-hops up to 15 in 75s until 200'
    )
    expect(benchKeypoolLabel(null)).toContain('auto-hops up to 15 in 75s')
  })
})

describe('burnt ledger countdown', () => {
  it('ticks down to expiry', () => {
    expect(burntCountdown(1000, 900)).toBe('1m 40s')
    expect(burntCountdown(1000, 1000)).toBe('0s')
    expect(burntCountdown(10000, 0)).toBe('2h 46m 40s')
  })
})

describe('per-provider quota windows', () => {
  it('labels zen/kilo 5h per-IP cooldowns separately', () => {
    const status = {
      quotaWindows: {
        zen: {
          provider: 'zen',
          scope: 'per-ip',
          windowSeconds: 18_000,
          burntCount: 2,
          nextResetUnix: 10_000,
          resetInSeconds: 9_000,
        },
        kilo: {
          provider: 'kilo',
          scope: 'per-ip',
          windowSeconds: 18_000,
          burntCount: 0,
          nextResetUnix: 0,
          resetInSeconds: 0,
        },
      },
    } as unknown as WarpStatus
    expect(quotaWindowLabel(status, 'zen', 1_000)).toContain('zen 5h/IP · 2 burnt')
    expect(quotaWindowLabel(status, 'kilo', 1_000)).toBe('kilo 5h/IP · no cooldown')
  })
})

describe('automatic warp panel', () => {
  it('states automatic mode and clears the broken endpoint override', () => {
    expect(automaticWarpState(null)).toContain('Automatic')
    expect(clearBrokenWarpEndpoint('162.159.198.2')).toBe('')
    expect(clearBrokenWarpEndpoint('162.159.198.2:443')).toBe('')
    expect(clearBrokenWarpEndpoint('162.159.197.1')).toBe('162.159.197.1')
    const payload = warpSettingsPayload(true, { ...options, endpoint: '162.159.198.2' }, 'zen')
    expect(payload.warp.endpoint).toBe('')
  })

  it('orders the cooldown queue shortest first and bounds it', () => {
    const status = {
      cooldownQueue: [
        {
          rank: 1,
          score: 900,
          provider: 'zen',
          kind: 'colo',
          value: 'SIN',
          expiresUnix: 900,
          expiresInSeconds: 900,
        },
        {
          rank: 2,
          score: 100,
          provider: 'kilo',
          kind: 'egress',
          value: 'hidden',
          expiresUnix: 100,
          expiresInSeconds: 100,
        },
      ],
    } as unknown as WarpStatus
    const rows = cooldownQueueRows(status)
    expect(rows.map((row) => row.provider)).toEqual(['kilo', 'zen'])
    expect(rows[0].rank).toBe(1)
  })
})
