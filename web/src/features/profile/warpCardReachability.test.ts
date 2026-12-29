import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'

// Regression guard (2026-12-29): WarpPanel lived only in
// features/settings/SettingsView.svelte, which nothing
// imports, so the Warp settings UI was unreachable in the
// shipped dashboard while API/CLI worked. Assert the
// import/render chain App -> ProfileSettingsView ->
// WarpCard -> WarpPanel stays wired.
const read = (...parts: string[]) => readFileSync(join(import.meta.dirname, ...parts), 'utf8')

describe('warp settings reachability', () => {
  it('App settings tab renders ProfileSettingsView', () => {
    const app = read('..', '..', 'app', 'App.svelte')
    expect(app).toContain("import('../features/profile/ProfileSettingsView.svelte')")
    expect(app).toContain('<ProfileSettingsView')
  })

  it('ProfileSettingsView renders WarpCard', () => {
    const view = read('ProfileSettingsView.svelte')
    expect(view).toContain("import WarpCard from './WarpCard.svelte'")
    expect(view).toContain('<WarpCard />')
  })

  it('WarpCard renders WarpPanel with its heading', () => {
    const card = read('WarpCard.svelte')
    expect(card).toContain("import WarpPanel from '../settings/WarpPanel.svelte'")
    expect(card).toContain('<WarpPanel />')
    expect(card).toContain('Warp 429 Rotation')
  })
})
