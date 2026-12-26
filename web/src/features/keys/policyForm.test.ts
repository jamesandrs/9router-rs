import { describe, expect, it } from 'vite-plus/test'
import type { APIKey } from '../../api/client'
import {
  alertPctValid,
  budgetMicrosFromUsd,
  buildApiKeyPolicy,
  initialBudgetUsd,
  keyCouldBeArmed,
  metadataError,
  nonNegative,
  toLocalInput,
  toRFC3339,
  tokenAmount,
  tokenAmountError,
} from './policyForm'

describe('policyForm amounts', () => {
  it('reads token shorthand and blank as unlimited', () => {
    expect(tokenAmount('')).toBe(0)
    expect(tokenAmount(' 500K ')).toBe(500_000)
    expect(tokenAmount('2M')).toBe(2_000_000)
  })

  it('refuses unparseable token amounts instead of storing 0', () => {
    expect(tokenAmount('lots')).toBeNull()
    expect(tokenAmountError('Context limit')).toBe(
      'Context limit is not a token amount. Use a number, or a scale like 500K, 2M or 1B.'
    )
  })

  it('reads dollar budgets into micros, blank as explicit clear', () => {
    expect(budgetMicrosFromUsd('')).toBe(0)
    expect(budgetMicrosFromUsd('25.50')).toBe(25_500_000)
    expect(budgetMicrosFromUsd('-1')).toBeNull()
    expect(budgetMicrosFromUsd('abc')).toBeNull()
  })

  it('validates alert percentage bounds', () => {
    expect(alertPctValid(0)).toBe(true)
    expect(alertPctValid(100)).toBe(true)
    expect(alertPctValid(101)).toBe(false)
    expect(alertPctValid(Number.NaN)).toBe(false)
  })

  it('floors non-negative limits and zeroes the rest', () => {
    expect(nonNegative(3.9)).toBe(3)
    expect(nonNegative(-2)).toBe(0)
    expect(nonNegative(Number.NaN)).toBe(0)
  })
})

describe('policyForm metadata and expiry', () => {
  it('accepts blank and object metadata only', () => {
    expect(metadataError('')).toBeNull()
    expect(metadataError('{"customerId":"acme"}')).toBeNull()
    expect(metadataError('[1]')).toContain('must be a JSON object')
    expect(metadataError('nope')).toBe('Metadata is not valid JSON')
  })

  it('round-trips expiry through datetime-local shape', () => {
    expect(toLocalInput(undefined)).toBe('')
    expect(toLocalInput('not-a-date')).toBe('')
    expect(toRFC3339('')).toBe('')
    const local = toLocalInput('2030-01-02T03:04:00.000Z')
    expect(local).toMatch(/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}$/)
    expect(new Date(toRFC3339(local)).getTime()).toBe(
      new Date('2030-01-02T03:04:00.000Z').getTime()
    )
  })
})

describe('policyForm seeding and payload', () => {
  const key = { limitMicros: 25_500_000, limitTokens: 0, planId: '' } as APIKey

  it('seeds the dollar field from stored micros', () => {
    expect(initialBudgetUsd(key)).toBe('25.5')
    expect(initialBudgetUsd({} as APIKey)).toBe('')
  })

  it('arms the spend read from columns or a plan', () => {
    expect(keyCouldBeArmed(key)).toBe(true)
    expect(keyCouldBeArmed({ planId: 'p1' } as APIKey)).toBe(true)
    expect(keyCouldBeArmed({} as APIKey)).toBe(false)
  })

  it('assembles the policy with explicit clears preserved', () => {
    const policy = buildApiKeyPolicy({
      rpm: 10.7,
      tpm: 0,
      rph: -1,
      rpd: 0,
      concurrency: 2,
      tokenQuota: 0,
      contextLimit: 0,
      queueTimeoutMs: 0,
      expiresLocal: '',
      metadata: '',
      name: '  Resale  ',
      planId: '',
      limitMicros: 0,
      limitTokens: 0,
      budgetPeriod: 'monthly',
      alertPct: 80,
      hardCutoff: true,
      tempBudgetIncreaseMicros: 4_000_000,
      tempBudgetExpiryLocal: '2027-01-01T00:00',
      maxBudgetPerSession: 2_500_000,
      maxIterations: 200,
      requireSessionID: true,
    })
    expect(policy.rateLimitRpm).toBe(10)
    expect(policy.rateLimitRph).toBe(0)
    expect(policy.name).toBe('Resale')
    expect(policy.limitMicros).toBe(0)
    expect(policy.expiresAt).toBe('')
    expect(policy.hardCutoff).toBe(true)
    expect(policy.tempBudgetIncreaseMicros).toBe(4_000_000)
    expect(policy.tempBudgetExpiry).toBe(new Date('2027-01-01T00:00').toISOString())
    expect(policy.maxBudgetPerSession).toBe(2_500_000)
    expect(policy.maxIterations).toBe(200)
    expect(policy.requireSessionID).toBe(true)
  })
})
