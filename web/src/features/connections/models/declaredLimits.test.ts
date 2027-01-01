import { describe, expect, test } from 'vitest'
import { declaredLimits } from './declaredLimits'

describe('declaredLimits', () => {
  test('distinct declared limits bake independently', () => {
    expect(declaredLimits({ declaredContextWindow: 786432, declaredMaxOutput: 32768 })).toEqual({
      contextWindow: 786432,
      maxOutput: 32768,
    })
  })

  test('whole-window output is unknown, ctx-only', () => {
    expect(declaredLimits({ declaredContextWindow: 1048576, declaredMaxOutput: 1048576 })).toEqual(
      { contextWindow: 1048576 }
    )
    expect(declaredLimits({ declaredContextWindow: 256000, declaredMaxOutput: 300000 })).toEqual({
      contextWindow: 256000,
    })
  })

  test('omitted/invalid limits drop', () => {
    expect(declaredLimits({ declaredContextWindow: 262144 })).toEqual({ contextWindow: 262144 })
    expect(declaredLimits({ declaredContextWindow: -1, declaredMaxOutput: Infinity })).toEqual({})
  })
})
