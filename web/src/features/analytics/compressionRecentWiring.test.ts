/**
 * Compression analytics lists the latest 20 requests newest-first
 * (recentRequests, with per-filter counts), not a Top 10 biggest
 * ranking; the panel id stays compression.topSavers so stored
 * panel arrangements keep working. Headroom extras
 * (code-aware/Kompress) have no backend and no UI surface.
 * No component-test harness mounts these views, so the wiring
 * is pinned by source scans; ordering/mode separation are
 * unit-tested server-side.
 */

import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, test } from 'vitest'

const view = readFileSync(join(import.meta.dirname, 'CompressionAnalyticsView.svelte'), 'utf8')
const panel = readFileSync(join(import.meta.dirname, '../../shared/lib/usagePanel.ts'), 'utf8')
const headroom = readFileSync(
  join(import.meta.dirname, '../token-saver/TokenSaverHeadroom.svelte'),
  'utf8'
)
const observability = readFileSync(
  join(import.meta.dirname, '../profile/ObservabilityCard.svelte'),
  'utf8'
)

describe('compression recent requests wiring', () => {
  test('recentRequests with filters, no biggest-savers surface', () => {
    expect(view).toContain('stats.recentRequests')
    expect(view).toContain('Recent Compression Requests')
    expect(view).toContain('s.filters')
    expect(view).not.toContain('Top 10 Biggest')
    expect(view).not.toContain('stats.topSavers')
    // Panel id is kept; only its label changed.
    expect(view).toContain("isPanelVisible('compression.topSavers')")
    expect(panel).toContain("label: 'Recent compression requests'")
  })

  test('headroom extras toggles are gone from the UI', () => {
    expect(headroom).not.toContain('headroomCodeAware')
    expect(headroom).not.toContain('headroomKompress')
    expect(headroom).not.toContain('installHeadroomExtras')
    expect(headroom).toContain('large tool results only')
  })

  test('max request records input is truthful (1-1000)', () => {
    expect(observability).toContain('Max Request Records (1–1000)')
    expect(observability).toContain('min="1"')
    expect(observability).toContain('max="1000"')
  })
})
