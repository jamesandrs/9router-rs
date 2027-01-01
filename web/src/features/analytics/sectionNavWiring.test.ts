/**
 * Regression: Usage ⇄ Request Logs switching desynced — all four
 * analytics tabs share one component instance, but section was
 * mount-only $state with a one-way section→URL push effect, so
 * sidebar clicks changed URL/highlight/title while the body
 * stayed (or bounced back). Section must derive from the tab.
 */
import { describe, expect, it } from 'vitest'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'

const VIEW = readFileSync(join(import.meta.dirname, 'AnalyticsView.svelte'), 'utf8')
const APP = readFileSync(join(import.meta.dirname, '../../app/App.svelte'), 'utf8')

describe('analytics section navigation wiring', () => {
  it('derives section from tab, no mount-only state or push effect', () => {
    expect(VIEW).toContain(
      "const section = $derived<UsageSection>(USAGE_SECTION_BY_TAB[tab] ?? 'overview')"
    )
    expect(VIEW).not.toContain('let section = $state')
    expect(VIEW).not.toContain('onNavigate(desired)')
  })

  it('section menu navigates (overview owns the analytics tab)', () => {
    expect(VIEW).toContain("USAGE_SECTION_BY_VALUE[next] ?? 'analytics'")
  })

  it('lazy view rejection is not cached forever', () => {
    expect(APP).toContain('pending = undefined')
  })

  it('view branch has a tab-keyed error boundary', () => {
    expect(APP).toContain('{#key activeTab}')
    expect(APP).toContain('<svelte:boundary>')
  })
})
