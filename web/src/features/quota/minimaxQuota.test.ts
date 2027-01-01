import { describe, expect, it } from 'vitest'
import { parseQuotaData } from './types'

// Backend MiniMax usage answers a name-keyed quotas map:
// credits balance plus M Plan percent windows. The card was
// missing entirely (provider filtered out web-side) and the
// old array shape rendered rows named "0".
describe('minimax quota rows', () => {
  it('renders credits first, then M Plan windows', () => {
    const rows = parseQuotaData('minimax-code', {
      plan: 'M Plan Pro',
      quotas: {
        'MiniMax-M3 · 5 hours': {
          name: 'MiniMax-M3 · 5 hours',
          used: 20,
          total: 100,
          remaining: 80,
          remainingPercentage: 80,
          resetAt: '2027-01-01T20:00:00Z',
        },
        Credits: {
          name: 'Credits',
          used: 0,
          total: 1234.5,
          remaining: 1234.5,
          remainingPercentage: 100,
          resetAt: null,
          isCreditBalance: true,
          currency: 'credits',
        },
      },
    })
    expect(rows.map((r) => r.name)).toEqual(['Credits', 'MiniMax-M3 · 5 hours'])
    expect(rows[0].isCreditBalance).toBe(true)
    expect(rows[0].total).toBe(1234.5)
    expect(rows[1].remainingPercentage).toBe(80)
  })

  it('keeps the free-plan message row', () => {
    const rows = parseQuotaData('minimax-code-global', {
      plan: 'Free',
      quotas: {
        Plan: {
          name: 'Plan',
          used: 0,
          total: 0,
          resetAt: null,
          message: 'Free account (no M Plan)',
        },
      },
    })
    expect(rows).toHaveLength(1)
    expect(rows[0].message).toBe('Free account (no M Plan)')
  })
})
