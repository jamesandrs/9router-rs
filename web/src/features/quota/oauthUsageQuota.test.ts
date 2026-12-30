import { describe, expect, it } from 'vitest'
import { parseQuotaData } from './types'

// Backend `GET /api/usage/{connectionId}` shapes for the OAuth
// providers (Harry device 2026-12-30: kiro-<id> answered 404).
// Kiro credits and Antigravity 5h/weekly buckets must render as
// quota-card rows, not vanish.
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

  it('renders Antigravity gemini session/weekly summary rows', () => {
    const rows = parseQuotaData('antigravity', {
      plan: 'free-tier',
      quotas: {
        gemini_session: {
          displayName: 'Gemini 5h',
          used: 50,
          total: 100,
          remainingPercentage: 50,
          window: '5h',
          resetAt: '2026-12-30T00:00:00Z',
        },
        gemini_weekly: {
          displayName: 'Gemini Weekly',
          used: 10,
          total: 100,
          remainingPercentage: 90,
          window: 'weekly',
          resetAt: null,
        },
      },
    })
    expect(rows.map((r) => r.modelKey)).toEqual(['gemini_session', 'gemini_weekly'])
    expect(rows[0].remainingPercentage).toBe(50)
    expect(rows[1].remainingPercentage).toBe(90)
  })

  it('renders unknown Antigravity families and per-model fallback rows', () => {
    const rows = parseQuotaData('antigravity', {
      quotas: {
        gemini_session: {
          displayName: 'Gemini 5h',
          used: 75,
          total: 100,
          remainingPercentage: 25,
          window: '5h',
        },
        all_models_weekly: {
          displayName: 'All Models Weekly',
          used: 40,
          total: 100,
          remainingPercentage: 60,
          window: 'weekly',
        },
      },
    })
    expect(rows.map((r) => r.modelKey)).toContain('all_models_weekly')
    const fallback = parseQuotaData('antigravity', {
      quotas: {
        'gemini-3-flash': { displayName: 'Flash', used: 50, total: 100, remainingPercentage: 50 },
      },
    })
    expect(fallback.map((r) => r.modelKey)).toContain('gemini')
  })
})
