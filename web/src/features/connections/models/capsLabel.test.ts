import { describe, expect, it } from 'vitest'
import { capsLabel, effortLabel, formatTokens } from './capsLabel'

describe('capsLabel', () => {
  it('formats context + max output like bansos rows', () => {
    expect(formatTokens(262144)).toBe('262k')
    expect(formatTokens(1048576)).toBe('1M')
    expect(capsLabel({ contextWindow: 200000, maxOutput: 64000 })).toBe('200k ctx · 64k out')
    expect(capsLabel({ contextWindow: 128000 })).toBe('128k ctx')
    expect(capsLabel({})).toBe('')
    expect(capsLabel(null)).toBe('')
  })

  it('labels thinking effort range for reasoning models', () => {
    expect(
      effortLabel({ reasoning: true, thinkingLevels: ['none', 'low', 'medium', 'high'] })
    ).toBe('effort low–high')
    expect(effortLabel({ reasoning: false, thinkingLevels: ['low'] })).toBe('')
  })
})
