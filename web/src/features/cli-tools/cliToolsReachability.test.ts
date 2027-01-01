import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
import {
  ALWAYS_VISIBLE_NAV_IDS,
  isNavHidden,
  orderedNavGroups,
  UNSUPPORTED_NAV_IDS,
} from '../../shared/lib/nav'

// Regression guard (device, main 4f84b38): the CLI Tools page and
// `connect --<tool>` shipped, but 'cli-tools' stayed in
// UNSUPPORTED_NAV_IDS and App.svelte never imported CliToolsView, so
// the entry was invisible and its URL redirected to Endpoint.
const read = (...parts: string[]) => readFileSync(join(import.meta.dirname, ...parts), 'utf8')

describe('CLI Tools reachability', () => {
  it('cli-tools is a supported, visible nav entry under Tools', () => {
    expect(UNSUPPORTED_NAV_IDS).not.toContain('cli-tools')
    expect(isNavHidden('cli-tools', [])).toBe(false)
    // Stored hide lists from the force-hidden era (incl. the simple
    // preset) must not keep it invisible after landing.
    expect(ALWAYS_VISIBLE_NAV_IDS).toContain('cli-tools')
    expect(isNavHidden('cli-tools', { hidden: ['cli-tools'] })).toBe(false)
    const tools = orderedNavGroups({ hidden: ['cli-tools'] }, []).find(
      (group) => group.id === 'tools'
    )
    expect(tools?.entries.map((entry) => entry.id)).toContain('cli-tools')
  })

  it('App cli-tools tab lazy-loads and renders CliToolsView', () => {
    const app = read('..', '..', 'app', 'App.svelte')
    expect(app).toContain("import('../features/cli-tools/CliToolsView.svelte')")
    expect(app).toContain("activeTab === 'cli-tools'")
    expect(app).toContain('<CliToolsView')
  })
})
