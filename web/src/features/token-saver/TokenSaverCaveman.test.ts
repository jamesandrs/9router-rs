/**
 * Caveman selector is v5.1.0 caveman/ultracave/megacave,
 * prompts embedded verbatim, no language selector.
 * Source-scan pin, consistent with TokenSaverRtk.test.ts
 * (no DOM in the test env).
 */
import { describe, expect, it } from 'vitest'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'

const SRC = readFileSync(join(import.meta.dirname, 'TokenSaverCaveman.svelte'), 'utf8')

describe('caveman selector', () => {
  it('offers exactly Caveman/Ultracave/Megacave', () => {
    const block = SRC.match(/const CAVEMAN_LEVELS = \[([\s\S]*?)\n {2}\]/)?.[1] ?? ''
    const options = [...block.matchAll(/id: '([^']+)', label: '([^']+)'/g)].map((m) => [m[1], m[2]])
    expect(options).toEqual([
      ['caveman', 'Caveman'],
      ['ultracave', 'Ultracave'],
      ['megacave', 'Megacave'],
    ])
  })

  it('has no language selector', () => {
    expect(SRC).not.toContain('cavemanLanguage')
    expect(SRC).not.toContain('System Prompt Language')
  })
})
