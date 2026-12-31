/**
 * Request Logs toolbar regressions: the section/window row floated
 * detached above the card reading "Overview / All time" (USAGE_SECTIONS
 * has no details entry, so the menu fell back to Overview), the search
 * icon overlapped the placeholder (pl-4 under a left-2.5 icon), the
 * Columns button showed on mobile where rows are cards, and the
 * profile form defaulted maxRequestRecords to 5000 against the
 * backend's 1000 cap. No component harness mounts these views, so the
 * wiring is pinned by source scan (same shape as staleGuardWiring).
 */

import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, test } from 'vitest'

const analytics = readFileSync(join(import.meta.dirname, 'AnalyticsView.svelte'), 'utf8')
const detailsTab = readFileSync(join(import.meta.dirname, 'RequestDetailsTab.svelte'), 'utf8')
const profile = readFileSync(
  join(import.meta.dirname, '..', 'profile', 'ProfileSettingsView.svelte'),
  'utf8'
)

describe('request logs toolbar', () => {
  test('no detached section/window row on the request-logs section', () => {
    expect(analytics).toContain("{#if section === 'overview'}")
    expect(analytics).not.toContain("section === 'overview' || section === 'details'")
    // The window selector still exists, inside the card toolbar.
    expect(analytics).toContain('toolbar={detailsToolbar}')
    expect(detailsTab).toContain('{@render toolbar()}')
  })

  test('search input clears its icon and Columns is desktop-only', () => {
    expect(detailsTab).toContain('pl-8 pr-3')
    expect(detailsTab).not.toContain('pl-4 pr-3')
    expect(detailsTab).toContain('class="relative hidden sm:block" data-columns-menu')
    // Export/Refresh collapse to icon-only on mobile (labels
    // hidden, aria-labels carry the name) so the toolbar
    // stays compact beside the filter + search.
    expect(detailsTab).toContain('<span class="hidden sm:inline">Export</span>')
    expect(detailsTab).toContain('<span class="hidden sm:inline">Refresh</span>')
    expect(detailsTab).toContain('aria-label="Export filtered rows as JSON"')
    expect(detailsTab).toContain('aria-label="Refresh request logs"')
  })

  test('profile retention defaults match the backend cap', () => {
    expect(profile).toContain('let maxRequestRecords = $state<number>(1000)')
    expect(profile).toContain('let retentionDays = $state<number>(30)')
    expect(profile).not.toContain('$state<number>(5000)')
  })
})
