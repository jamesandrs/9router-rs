import { describe, expect, it } from 'vitest'
import {
  automaticWarpState,
  benchKeypoolLabel,
  burntCountdown,
  clearBrokenWarpEndpoint,
  cooldownQueueRows,
  filterWarpLaneOptions,
  quotaInventoryRows,
  quotaModelRows,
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
    expect(payload.warp).not.toHaveProperty('region')
    expect(payload.warp).not.toHaveProperty('countries')
  })

  it('headlines off, idle and live egress', () => {
    const base: WarpStatus = {
      enabled: false,
      running: false,
      options,
      active: null,
      sparesReady: 0,
      poolReady: 0,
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
          egressIp: 'egress#1a2b3c4d',
          country: 'US',
          colo: 'SEA',
          region: 'US (SEA)',
          coloRegion: 'north-america',
          coloCountry: 'US',
          warpOn: true,
          transport: 'h2-connect-ip',
          endpoint: '162.159.198.2:443',
          handshakeMs: 300,
          poolIndex: 0,
          ageSeconds: 5,
          turns: 1,
        },
      })
    ).toBe('egress#1a2b3c4d · US (SEA) · h2-connect-ip · warp=on')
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
      'antigravity-cli',
      'particle-ai',
      'legacy-lane',
    ])
    expect(options.find((option) => option.id === 'particle-ai')?.group).toBe('Custom providers')
    expect(options.find((option) => option.id === 'legacy-lane')?.group).toBe('Saved lanes')
    // Kiro/Antigravity: Auth group, inference only.
    for (const id of ['kiro', 'antigravity-cli']) {
      const option = options.find((entry) => entry.id === id)
      expect(option?.group).toBe('Auth')
      expect(option?.hint).toContain('inference only')
    }
    expect(options.find((option) => option.id === 'kiro')?.hint).toContain('kr/ models')
    expect(options.find((option) => option.id === 'antigravity-cli')?.hint).toContain('agy/ models')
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
    // Selector payload: canonical lanes preserved,
    // kr/ag/agy/antigravity aliases heal to stored slugs.
    const authPayload = warpSettingsPayload(true, optionsFixture(), [
      'kiro',
      'antigravity-cli',
      'antigravity',
      'kr',
      'ag',
      'agy',
    ])
    expect(authPayload.warp.lanes).toEqual(['kiro', 'antigravity-cli'])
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
      autoHops: { maxHops: 60, deadlineSeconds: 180, benchReady: 3, keypoolReady: 8 },
    } as unknown as WarpStatus
    expect(benchKeypoolLabel(status)).toBe(
      'bench 3 ready · keypool 8 registrations · auto-hops up to 60 in 180s until 200'
    )
    expect(benchKeypoolLabel(null)).toContain('auto-hops up to 60 in 180s')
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
  it('labels zen UTC-day and kilo hourly per-IP cooldowns separately', () => {
    const status = {
      quotaWindows: {
        zen: {
          provider: 'zen',
          scope: 'per-ip-utc-day',
          windowSeconds: 86_400,
          burntCount: 2,
          nextResetUnix: 10_000,
          resetInSeconds: 9_000,
        },
        kilo: {
          provider: 'kilo',
          scope: 'per-ip-hour',
          windowSeconds: 3_600,
          burntCount: 0,
          nextResetUnix: 0,
          resetInSeconds: 0,
        },
      },
    } as unknown as WarpStatus
    expect(quotaWindowLabel(status, 'zen', 1_000)).toContain('zen UTC-day/IP · 2 burnt')
    expect(quotaWindowLabel(status, 'kilo', 1_000)).toBe('kilo hourly/IP · no cooldown')
  })
})

describe('automatic warp panel', () => {
  it('states automatic mode and clears the broken endpoint override', () => {
    expect(automaticWarpState(null)).toContain('Automatic')
    // Degraded lock-timeout snapshot: unknown, not
    // idle/building/recovering guesses.
    expect(
      automaticWarpState({
        enabled: true,
        running: null,
        building: null,
        degraded: true,
        active: null,
        lastError: 'warp status unavailable: supervisor busy, live state unknown',
      } as unknown as WarpStatus)
    ).toContain('status unknown')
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

describe('per-model quota + inventory wiring', () => {
  const status = {
    quotaWindows: {
      zen: {
        provider: 'zen',
        scope: 'per-ip-utc-day',
        windowSeconds: 86_400,
        burntCount: 3,
        nextResetUnix: 10_000,
        resetInSeconds: 9_000,
        byModel: [
          { model: 'big-pickle', burntCount: 2, nextResetUnix: 10_000, resetInSeconds: 9_000 },
          { model: '', burntCount: 1, nextResetUnix: 9_000, resetInSeconds: 8_000 },
          { model: 'stale', burntCount: 1, nextResetUnix: 500, resetInSeconds: 0 },
        ],
      },
    },
    quotaInventory: [
      {
        key: 'egress#aaaa',
        provider: 'kilo',
        model: 'prime',
        servedRequests: 5,
        state: 'available',
        resetUnix: 0,
        resetInSeconds: 0,
      },
      {
        key: 'egress#bbbb',
        provider: 'zen',
        model: '',
        servedRequests: 9,
        state: 'parked',
        resetUnix: 10_000,
        resetInSeconds: 9_000,
      },
      {
        key: 'egress#cccc',
        provider: 'zen',
        model: 'big-pickle',
        servedRequests: 3,
        state: 'cooling',
        resetUnix: 8_000,
        resetInSeconds: 7_000,
      },
    ],
  } as unknown as WarpStatus
  it('byModel rows live only, empty model labelled, soonest reset first', () => {
    expect(quotaModelRows(status, 'zen', 1_000)).toEqual([
      { model: 'all models', burntCount: 1, nextResetUnix: 9_000 },
      { model: 'big-pickle', burntCount: 2, nextResetUnix: 10_000 },
    ])
    expect(quotaModelRows(status, 'kilo', 1_000)).toEqual([])
    expect(quotaModelRows(null, 'zen', 1_000)).toEqual([])
  })
  it('inventory parked/cooling before available, bounded, labels healed', () => {
    const rows = quotaInventoryRows(status, 2)
    expect(rows.map((r) => r.key)).toEqual(['egress#bbbb', 'egress#cccc'])
    expect(rows[0].model).toBe('all models')
    expect(quotaInventoryRows(null)).toEqual([])
  })
})

import { mergeSettingsSave, warpReactiveWarning } from './warp'

describe('single settings save', () => {
  it('warp payload wins over stale warp in settings form, one payload', () => {
    const merged = mergeSettingsSave(
      { requireApiKey: true, warp: { enabled: false, maxHops: 1 } },
      { warp: { enabled: true, maxHops: 60 } }
    )
    expect(merged).toEqual({ requireApiKey: true, warp: { enabled: true, maxHops: 60 } })
  })
  it('enabling warp forces reactive on, proactive untouched, through single save', () => {
    const payload = warpSettingsPayload(true, { ...options, reactive: false, proactive: false }, [
      'zen',
      'kilo',
    ])
    expect(payload.warp.enabled).toBe(true)
    expect(payload.warp.reactive).toBe(true)
    expect(payload.warp.proactive).toBe(false)
    const merged = mergeSettingsSave({ warp: { enabled: false, reactive: false } }, payload)
    expect((merged.warp as { reactive: boolean }).reactive).toBe(true)
    // Disabled warp keeps the stored toggle as-is.
    expect(warpSettingsPayload(false, { ...options, reactive: false }, ['zen']).warp.reactive).toBe(
      false
    )
  })
  it('warns when warp is on but reactive is off', () => {
    expect(warpReactiveWarning(true, { ...options, reactive: false })).toContain('429')
    expect(warpReactiveWarning(true, options)).toBeNull()
    expect(warpReactiveWarning(false, { ...options, reactive: false })).toBeNull()
  })
  it('no warp edits: stale warp stripped so panel state is never clobbered', () => {
    expect(mergeSettingsSave({ requireApiKey: false, warp: { enabled: true } }, null)).toEqual({
      requireApiKey: false,
    })
  })
})
