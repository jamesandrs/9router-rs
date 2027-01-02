/**
 * Observability capture modes: full / errors_warnings / off.
 * No component harness, so the option + load/save wiring is
 * pinned by source scan.
 */
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, test } from 'vitest'

const card = readFileSync(join(import.meta.dirname, 'ObservabilityCard.svelte'), 'utf8')
const settings = readFileSync(join(import.meta.dirname, 'ProfileSettingsView.svelte'), 'utf8')

describe('observability errors_warnings mode', () => {
  test('card offers warn/error-only option', () => {
    expect(card).toContain('<option value="errors_warnings">')
    expect(card).toContain("'full' | 'errors_warnings' | 'off'")
  })

  test('settings loads and saves the mode', () => {
    expect(settings).toContain("'full' | 'errors_warnings' | 'off'")
    expect(settings).toContain("settings.observabilityMode === 'errors_warnings'")
    expect(settings).toMatch(/updateSettings\(\{[\s\S]*?observabilityMode,/)
  })
})
