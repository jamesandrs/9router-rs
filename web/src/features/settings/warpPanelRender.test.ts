import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'

// Harry device 2026-12-30: Warp UI looked old / quota tracker row
// hidden / log jump unreachable. These guard the render gates.
const read = (rel: string) => readFileSync(join(import.meta.dirname, rel), 'utf8')

describe('warp/quota/log render gates', () => {
  it('best-region + UTC-day/IP labels render without an active tunnel', () => {
    const panel = read('WarpPanel.svelte').split('</script>')[1]
    const activeGate = panel.indexOf('{#if status?.active}')
    const best = panel.indexOf('best region {')
    const quota = panel.indexOf("quotaWindowLabel(status, 'zen'")
    expect(best).toBeGreaterThan(activeGate)
    // Labels sit after the active block closes, not inside it.
    expect(panel.slice(activeGate, best)).toContain('{/if}')
    expect(quota).toBeGreaterThan(best)
  })

  it('automatic status first, manual options collapsed in advanced', () => {
    const panel = read('WarpPanel.svelte').split('</script>')[1]
    expect(panel).toContain('Automatic Warp')
    expect(panel).toContain('Enable automatic warp')
    expect(panel).toContain('429 cooldown queue (shortest first)')
    expect(panel).toContain('benchKeypoolLabel(status)')
    expect(panel).toContain('Bench (best first)')
    expect(panel).toContain('Keypool (proven first)')
    expect(panel).toContain('Quota-unit inventory')
    expect(panel).toContain('zenModelRows')
    expect(panel).toContain('kiloModelRows')
    expect(panel).not.toContain('stored egress IPs')
    const advanced = panel.indexOf('<details')
    expect(advanced).toBeGreaterThan(panel.indexOf('429 cooldown queue'))
    // Manual knobs only inside the collapsed advanced block.
    for (const manual of ['Endpoint override', '{#each toggles', '{#each numbers']) {
      expect(panel.indexOf(manual)).toBeGreaterThan(advanced)
    }
    expect(panel).not.toContain('placeholder="162.159.198.2"')
    expect(read('WarpPanel.svelte')).toContain('clearBrokenWarpEndpoint')
    // Provider selector like combo model picker, not comma slugs.
    expect(panel).toContain('Warp providers')
    expect(panel).toContain('Search providers')
    expect(panel).not.toContain('Provider lanes (comma slugs)')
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
