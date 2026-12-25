/**
 * Caveman selector is lite/full/ultra only (Jayden 2026-12-25):
 * original prompts verbatim, no wenyan levels, no language
 * selector. Source-scan pin, consistent with TokenSaverRtk.test.ts
 * (no DOM in the test env).
 */
import { describe, expect, it } from 'vite-plus/test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'

const SRC = readFileSync(join(import.meta.dirname, 'TokenSaverCaveman.svelte'), 'utf8')

describe('caveman selector', () => {
  it('offers exactly Lite/Full/Ultra', () => {
    const block = SRC.match(/const CAVEMAN_LEVELS = \[([\s\S]*?)\n {2}\]/)?.[1] ?? ''
    const options = [...block.matchAll(/id: '([^']+)', label: '([^']+)'/g)].map((m) => [
      m[1],
      m[2],
    ])
    expect(options).toEqual([
      ['lite', 'Lite'],
      ['full', 'Full'],
      ['ultra', 'Ultra'],
    ])
  })

  it('has no language selector or wenyan option', () => {
    expect(SRC).not.toContain('cavemanLanguage')
    expect(SRC).not.toContain('System Prompt Language')
    expect(SRC).not.toMatch(/id: 'wenyan/)
  })
})
