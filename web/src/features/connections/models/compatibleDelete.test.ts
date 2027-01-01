import { describe, expect, test } from 'vitest'
import {
  compatibleDeletePlan,
  exclusionAfterDelete,
  pruneDeletedExclusions,
} from './compatibleDelete'

describe('compatibleDeletePlan', () => {
  test('synced-only row deletes via persistent exclusion', () => {
    expect(compatibleDeletePlan({ id: 'm1', source: 'synced' }, ['m1'])).toEqual({
      deleteManual: false,
      excludeSynced: true,
    })
  })

  test('manual row also synced deletes manual and excludes synced', () => {
    expect(compatibleDeletePlan({ id: 'm1', source: 'custom' }, ['m1', 'm2'])).toEqual({
      deleteManual: true,
      excludeSynced: true,
    })
  })

  test('manual-only row needs no exclusion', () => {
    expect(compatibleDeletePlan({ id: 'm1', source: 'custom' }, ['m2'])).toEqual({
      deleteManual: true,
      excludeSynced: false,
    })
  })
})

describe('exclusionAfterDelete', () => {
  test('unions without duplicates', () => {
    expect(exclusionAfterDelete(['m2'], 'm1')).toEqual(['m2', 'm1'])
    expect(exclusionAfterDelete(['m1'], 'm1')).toEqual(['m1'])
  })
})

describe('pruneDeletedExclusions', () => {
  test('synced exclusion survives batch delete prune, manual-only drops', () => {
    expect(pruneDeletedExclusions(['m1', 'm2', 'keep'], ['m1', 'm2'], ['m1'])).toEqual([
      'm1',
      'keep',
    ])
  })
})
