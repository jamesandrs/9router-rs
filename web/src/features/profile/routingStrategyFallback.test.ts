/**
 * Global Disable Fallback must be findable in Settings >
 * Default Routing Strategy: Toggle renders only the switch
 * (label prop is aria-label), so the card must print visible
 * label text, and ProfileSettingsView must load, bind and
 * save disableFallback. No component harness, so the wiring
 * is pinned by source scan.
 */
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, test } from 'vitest'

const card = readFileSync(join(import.meta.dirname, 'RoutingStrategyCard.svelte'), 'utf8')
const settings = readFileSync(join(import.meta.dirname, 'ProfileSettingsView.svelte'), 'utf8')

describe('global disable fallback in Settings routing strategy', () => {
  test('card prints a visible Disable Fallback label beside the switch', () => {
    expect(card).toContain('<p class="font-semibold text-text-main">Disable Fallback</p>')
    expect(card).toContain('checked={disableFallback}')
    expect(card).toContain('disableFallback = v')
  })

  test('every routing switch has visible label text', () => {
    for (const label of [
      'Disable Fallback',
      'Qoder daily credit check-in',
      'MiniMax Code daily check-in',
      'Codex plan order',
    ]) {
      expect(card).toContain(`<p class="font-semibold text-text-main">${label}</p>`)
    }
  })

  test('settings loads, binds and saves disableFallback', () => {
    expect(settings).toContain('bind:disableFallback')
    expect(settings).toContain('disableFallback = settings.disableFallback')
    expect(settings).toContain('disableFallback = s.disableFallback')
    expect(settings).toMatch(/updateSettings\(\{[\s\S]*?disableFallback,/)
  })
})
