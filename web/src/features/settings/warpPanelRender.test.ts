import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'

// Harry device 2026-12-30: Warp UI looked old / quota tracker row
// hidden / log jump unreachable. These guard the render gates.
const read = (rel: string) => readFileSync(join(import.meta.dirname, rel), 'utf8')

describe('warp/quota/log render gates', () => {
  it('best-region + 5h/IP labels render without an active tunnel', () => {
    const panel = read('WarpPanel.svelte')
    const activeGate = panel.indexOf('{#if status?.active}')
    const best = panel.indexOf('best region')
    const quota = panel.indexOf("quotaWindowLabel(status, 'zen'")
    expect(best).toBeGreaterThan(activeGate)
    // Labels sit after the active block closes, not inside it.
    expect(panel.slice(activeGate, best)).toContain('{/if}')
    expect(quota).toBeGreaterThan(best)
  })

  it('quota message does not hide quota rows', () => {
    const card = read('../quota/QuotaConnectionCard.svelte')
    expect(card).toContain('quota?.message && visibleQuotas.length === 0')
  })

  it('jump-to-latest sits outside the scroll viewport', () => {
    const stream = read('../terminal/ConsoleLogStream.svelte')
    const viewport = stream.indexOf('bind:this={viewport}')
    const jump = stream.indexOf('Jump to latest')
    // Viewport div closes before the button renders.
    expect(stream.slice(viewport, jump)).toContain('</div>')
    expect(stream).toContain('requestAnimationFrame')
  })
})
