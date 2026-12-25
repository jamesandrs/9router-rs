/**
 * R6/R7: original RTK is on/off — the panel must not
 * resurrect intensity/mode/category controls the
 * engine no longer has; R7 adds per-filter enable
 * toggles (sparse rtkFilterEnabled map), catalog
 * search/kind filter, and gain stats. The test bench
 * must send the command (command metadata required;
 * no content-detect). Source-level assertions,
 * consistent with the compiled-module tests here.
 */
import { describe, expect, it } from 'vite-plus/test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { compile } from 'svelte/compiler'

const RTK_SRC = readFileSync(join(import.meta.dirname, 'TokenSaverRtk.svelte'), 'utf8')

describe('TokenSaverRtk original-RTK panel (R7)', () => {
  it('compiles and has no deprecated level/mode/category state', () => {
    const js = compile(RTK_SRC, { filename: 'TokenSaverRtk.svelte', generate: 'client' }).js.code
    expect(js.length).toBeGreaterThan(0)
    for (const dead of [
      'rtkIntensity',
      'rtkMode',
      'rtkCategories',
      'rtkMaxLines',
      'rtkDeduplicate',
      'rtkRawRetention',
      'DEFAULT_RTK_CATEGORIES',
    ]) {
      expect(RTK_SRC).not.toContain(dead)
    }
  })

  it('test bench sends command metadata', () => {
    expect(RTK_SRC).toContain('command: rtkTestCommand.trim()')
    expect(RTK_SRC).toContain('rtkEnabled: value')
  })

  it('catalog toggles write the sparse enable map and gain loads', () => {
    expect(RTK_SRC).toContain('rtkFilterEnabled: sparse')
    expect(RTK_SRC).toContain("catalogKind === 'disabled'")
    expect(RTK_SRC).toContain("api.getCompressionAnalytics('all')")
    expect(RTK_SRC).toContain('rtkGain.discontinuity')
    expect(RTK_SRC).toContain('rtkStatsMarker')
  })
})
