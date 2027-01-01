/**
 * The built-in Headroom engine runs in-process: the setup modal
 * must not show Proxy URL / Timeout fields for it (they read as
 * required setup). Those fields belong to the external engine
 * only. No component-test harness mounts this view, so the
 * wiring is pinned by a source scan.
 */

import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, test } from 'vitest'

const headroom = readFileSync(join(import.meta.dirname, 'TokenSaverHeadroom.svelte'), 'utf8')

describe('headroom setup modal', () => {
  test('proxy URL and timeout render only for the external engine', () => {
    const externalBlock = headroom.indexOf("{#if headroomEngine === 'external'}")
    const proxyUrl = headroom.indexOf('Proxy URL')
    const timeout = headroom.indexOf('Timeout (ms)')
    const blockEnd = headroom.indexOf('{/if}', timeout)
    expect(externalBlock).toBeGreaterThan(-1)
    expect(proxyUrl).toBeGreaterThan(externalBlock)
    expect(timeout).toBeGreaterThan(proxyUrl)
    expect(blockEnd).toBeGreaterThan(timeout)
    // Built-in copy says there is nothing to set, and no copy
    // points at a URL field that is not rendered.
    expect(headroom).toContain('proxy URL or timeout to set')
    expect(headroom).not.toContain('at the URL below')
  })
})
