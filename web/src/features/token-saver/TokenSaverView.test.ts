/**
 * Regression: `reaAllowEnabled` was read/assigned in the view but
 * never declared, so first render threw ReferenceError and the
 * lazy-route spinner never cleared ("Token Saver keeps loading").
 * Svelte compiles an undeclared identifier as a global reference,
 * so a compile-only check cannot catch it — assert the $state
 * declaration exists beside its use sites.
 */
import { describe, expect, it } from 'vitest'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { compile } from 'svelte/compiler'

const VIEW_SRC = readFileSync(join(import.meta.dirname, 'TokenSaverView.svelte'), 'utf8')

describe('TokenSaverView REA allow toggle', () => {
  it('declares reaAllowEnabled state before use', () => {
    expect(VIEW_SRC).toContain('let reaAllowEnabled = $state(false)')
    expect(VIEW_SRC.indexOf('let reaAllowEnabled')).toBeLessThan(
      VIEW_SRC.indexOf('checked={reaAllowEnabled}')
    )
  })

  it('compiles', () => {
    const js = compile(VIEW_SRC, { filename: 'TokenSaverView.svelte', generate: 'client' }).js.code
    expect(js.length).toBeGreaterThan(0)
  })
})
