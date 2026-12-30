import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
import {
  ALWAYS_VISIBLE_NAV_IDS,
  isNavHidden,
  orderedNavGroups,
  UNSUPPORTED_NAV_IDS,
} from '../../shared/lib/nav'

// Regression guard (2026-12-30): the quota usage API shipped but the
// tracker itself was unreachable — 'quota' sat in UNSUPPORTED_NAV_IDS
// and App.svelte never imported QuotaTrackerView, so Harry saw no
// quota tracker at all. Assert nav + App render chain stay wired.
const read = (...parts: string[]) => readFileSync(join(import.meta.dirname, ...parts), 'utf8')

describe('quota tracker reachability', () => {
  it('quota is a supported, visible nav entry', () => {
    expect(UNSUPPORTED_NAV_IDS).not.toContain('quota')
    expect(isNavHidden('quota', [])).toBe(false)
    // Stored hide lists from the force-hidden era must not keep it
    // invisible after landing (Harry device, real Kiro/AG rows).
    expect(ALWAYS_VISIBLE_NAV_IDS).toContain('quota')
    expect(isNavHidden('quota', { hidden: ['quota'] })).toBe(false)
    const rendered = orderedNavGroups({ hidden: ['quota'] }, []).flatMap((group) =>
      group.entries.map((entry) => entry.id)
    )
    expect(rendered).toContain('quota')
  })

  it('provider groups start expanded so Kiro/Antigravity cards show', () => {
    const groups = read('QuotaProviderGroups.svelte')
    expect(groups).not.toContain('index !== 0')
    expect(groups).toContain('initial[group.provider] = false')
  })

  it('App quota tab lazy-loads and renders QuotaTrackerView', () => {
    const app = read('..', '..', 'app', 'App.svelte')
    expect(app).toContain("import('../features/quota/QuotaTrackerView.svelte')")
    expect(app).toContain("activeTab === 'quota'")
    expect(app).toContain('<QuotaTrackerView')
  })

  it('tracker reads the providers/client eligible list and per-connection usage', () => {
    const view = read('QuotaTrackerView.svelte')
    expect(view).toContain('getProvidersClientPage')
    expect(view).toContain('getConnectionUsage')
    expect(view).toContain('parseQuotaData')
  })
})
