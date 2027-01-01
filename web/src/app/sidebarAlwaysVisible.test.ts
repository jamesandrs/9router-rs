/**
 * A collapsed System group must not hide always-visible
 * entries (Request Logs, Settings, Quota): the render gate
 * exempts ALWAYS_VISIBLE_NAV_IDS. No component harness, so
 * the wiring is pinned by source scan.
 */
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, test } from 'vitest'
import { ALWAYS_VISIBLE_NAV_IDS } from '../shared/lib/nav'

describe('sidebar collapsed-group exemption', () => {
  const source = readFileSync(join(import.meta.dirname, 'Sidebar.svelte'), 'utf8')
  test('render gate exempts always-visible ids', () => {
    expect(ALWAYS_VISIBLE_NAV_IDS).toContain('usage-details')
    expect(source).toContain('ALWAYS_VISIBLE_NAV_IDS.includes(entry.id)')
  })
})
