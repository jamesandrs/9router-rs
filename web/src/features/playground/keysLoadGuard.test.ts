import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'

// Regression (Harry 2026-12-29): GET /api/keys every ~11ms in the
// playground. The load effect guarded on `keys.length > 0`, so an
// empty key list reassigned [] and retriggered the effect forever.
// Every surface loading keys in an effect must guard on a loaded
// flag instead.
const SURFACES = [
  'features/playground/PlaygroundView.svelte',
  'features/jailbreak/JailbreakPlayground.svelte',
  'features/jailbreak/JailbreakTester.svelte',
]

describe('api keys load guard', () => {
  it('no surface guards the keys effect on list length', () => {
    for (const surface of SURFACES) {
      const source = readFileSync(join(import.meta.dirname, '..', '..', surface), 'utf8')
      expect(source, surface).not.toContain('if (keys.length > 0) return')
      expect(source, surface).toContain('if (keysLoaded) return')
    }
  })
})
