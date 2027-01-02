import { describe, expect, it } from 'vitest'
import { parseQuotaData } from './types'

// Backend `GET /api/usage/{connectionId}` shapes for the OAuth
// providers (Harry device 2026-12-30: kiro-<id> answered 404).
// Kiro credits must render as quota-card rows, not vanish. The
// removed Antigravity lane parses to no rows.
describe('oauth connection usage quota rows', () => {
  it('renders Kiro credits used/total/reset', () => {
    const rows = parseQuotaData('kiro', {
      plan: 'Kiro Free',
      quotas: {
        credits: {
          displayName: 'Credits',
          used: 12.5,
          total: 50,
          remaining: 37.5,
          remainingPercentage: 75,
          resetAt: '2026-01-01T00:00:00Z',
        },
      },
    })
    expect(rows).toHaveLength(1)
    expect(rows[0].used).toBe(12.5)
    expect(rows[0].total).toBe(50)
    expect(rows[0].resetAt).toBe('2026-01-01T00:00:00Z')
  })

  it('parses the removed Antigravity lane only as generic rows', () => {
    // No lane-specific summary semantics survive: rows carry no
    // modelKey/window, and filterQuotaSupported drops the provider
    // before a card could render them.
    for (const provider of ['antigravity', 'antigravity-cli']) {
      const rows = parseQuotaData(provider, {
        plan: 'free-tier',
        quotas: {
          gemini_session: { used: 50, total: 100, remainingPercentage: 50 },
          gemini_weekly: { used: 10, total: 100, remainingPercentage: 90 },
        },
      })
      expect(rows.map((r) => r.name)).toEqual(['gemini_session', 'gemini_weekly'])
      expect(rows.every((r) => r.modelKey === undefined && r.window === undefined)).toBe(true)
    }
  })
})
