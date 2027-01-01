import { describe, expect, it } from 'vitest'
import { parseQuotaData } from './types'

describe('qoder quota normalization', () => {
  it('parses personal, organization and addOn quotas', () => {
    for (const provider of ['qoder', 'qoder-cn', 'qoder-team']) {
      const rows = parseQuotaData(provider, {
        quotas: {
          user: { used: 100, total: 1000, remaining: 900, resetAt: '2026-11-01T00:00:00Z' },
          organization: {
            used: 500,
            total: 5000,
            remaining: 4500,
            resetAt: '2026-11-01T00:00:00Z',
          },
          addOn: { used: 50, total: 2200, remaining: 2150, detailUrl: 'https://qoder.sh/wallet' },
        },
      })
      expect(rows).toHaveLength(3)
      expect(rows[0].name).toBe('Personal')
      expect(rows[1].name).toBe('Organization')
      expect(rows[2].name).toBe('Add-On Promo')
      expect(rows[0].remaining).toBe(900)
      expect(rows[2].total).toBe(2200)
      expect(rows[2].used).toBe(50)
      expect(rows[2].remaining).toBe(2150)
      expect(rows[2].detailUrl).toBe('https://qoder.sh/wallet')
    }
  })

  it('omits zeroed personal bucket and reads org cap as total', () => {
    const rows = parseQuotaData('qoder', {
      quotas: {
        user: { used: 0, total: 0, remaining: 0 },
        organization: { used: 1200, cap: 5000, remaining: 3800 },
      },
    })
    expect(rows).toHaveLength(1)
    expect(rows[0].name).toBe('Organization')
    expect(rows[0].total).toBe(5000)
    expect(rows[0].remaining).toBe(3800)
  })

  it('keeps explicit zero pool and named dedicated packages', () => {
    const rows = parseQuotaData('qoder', {
      quotas: {
        user: {
          used: 0,
          total: 0,
          remaining: 0,
          zeroPool: true,
          display: '0 credits left',
          remainingPercentage: 0,
        },
        dedicated1: { name: 'SOTA Exclusive Credits', used: 500, total: 2000, remaining: 1500 },
      },
    })
    expect(rows).toHaveLength(2)
    expect(rows[0].display).toBe('0 credits left')
    expect(rows[0].remainingPercentage).toBe(0)
    expect(rows[1].name).toBe('SOTA Exclusive Credits')
  })

  it('omits organization quota when total is zero', () => {
    const rows = parseQuotaData('qoder', {
      quotas: {
        user: { used: 10, total: 100 },
        organization: { used: 0, total: 0 },
      },
    })
    expect(rows).toHaveLength(1)
    expect(rows[0].name).toBe('Personal')
  })
})
