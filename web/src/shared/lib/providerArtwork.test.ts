/**
 * The provider artwork in `public/providers/` is rendered at 32×32
 * (`size-8 object-contain` in CliToolsView), so anything larger than that is
 * bytes the browser downloads and throws away — and the dashboard is served by
 * the same 1-vCPU box that streams LLM responses, usually to a phone (§6.F).
 *
 * `crush.png` was a 2700×1392 screenshot at 792 KB, 19× the next-largest
 * asset, displayed in that 32×32 box: 99.98% of its bytes were discarded. It
 * is now 128×66 at 9 KB, and the rendered result is indistinguishable — the
 * two versions differ on 1.7% of pixels when both are scaled to display size,
 * which is below the threshold of a visible change.
 *
 * The exact-icon sweep ships every asset as `.svg`: reference PNGs embedded
 * as SVG data-URI wrappers (the `pi.svg` precedent) and real SVGs copied
 * as-is. The budget therefore applies to the embedded PNG inside each
 * wrapper exactly as it did to a bare `.png` — base64 inflates the bytes by
 * a third, which the per-file ceiling already absorbs (the largest wrapper,
 * sensenova, is 52 KB) — and to the directory total, which now carries the
 * full exact set (169 files, ~1.6 MB) instead of a handful of placeholders.
 *
 * The test pins the size so a screenshot pasted into this directory again
 * fails here rather than reaching a phone.
 */
import { existsSync, readFileSync, statSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'

const PROVIDERS_DIR = join(import.meta.dirname, '..', '..', '..', 'public', 'providers')

/** Rendered at 32×32, so 512×512 is 256× the pixels the browser draws. */
const MAX_EDGE_PX = 512
/**
 * 60 KB is generous for a 512×512 icon and still catches a screenshot: the
 * point of the budget is bytes on the wire, and a 512×512 PNG that compresses
 * to 4 KB costs nothing. A screenshot of a dashboard at 2700×1392 does not.
 */
const MAX_BYTES = 60 * 1024
/**
 * Directory ceiling for the full exact set: 169 wrappers at ~9.5 KB average
 * is ~1.6 MB, fetched per tile and cached, never whole. 1.75 MB leaves room
 * for a few more exact icons while still catching a screenshot-class asset
 * (crush.png alone was 792 KB) landing in the long tail.
 */
const MAX_TOTAL_BYTES = 1792 * 1024

function readPngSize(b: Buffer, file: string): { width: number; height: number } {
  // PNG signature, then IHDR: width and height are big-endian uint32 at 16 and 20.
  if (b.length < 24 || b.readUInt32BE(0) !== 0x89504e47) {
    throw new Error(`${file} is not a PNG`)
  }
  return { width: b.readUInt32BE(16), height: b.readUInt32BE(20) }
}

/** The PNG inside an SVG data-URI wrapper, or null for a real vector SVG. */
function embeddedPng(file: string): Buffer | null {
  const text = readFileSync(file, 'utf8')
  const match = text.match(/data:image\/png;base64,([A-Za-z0-9+/=]+)/)
  return match ? Buffer.from(match[1], 'base64') : null
}

describe('provider artwork budget', () => {
  it('keeps every asset within the display budget', () => {
    if (!existsSync(PROVIDERS_DIR)) return
    // The directory must not be empty (that would mean the artwork was
    // pruned by accident), and every asset is an `.svg` wrapper or vector.
    const files = readdirSync(PROVIDERS_DIR)
    expect(files.length).toBeGreaterThan(0)
    expect(files.filter((f) => !f.endsWith('.svg'))).toEqual([])

    const offenders: string[] = []
    for (const f of files) {
      const path = join(PROVIDERS_DIR, f)
      const bytes = statSync(path).size
      if (bytes > MAX_BYTES) {
        offenders.push(`${f}: ${(bytes / 1024).toFixed(1)} KB on the wire`)
        continue
      }
      const png = embeddedPng(path)
      if (!png) continue
      const { width, height } = readPngSize(png, f)
      if (Math.max(width, height) > MAX_EDGE_PX) {
        offenders.push(
          `${f}: embedded ${width}x${height} (${(bytes / 1024).toFixed(1)} KB) — rendered at 32x32, so ${(
            (1 - (32 * 32) / (width * height)) *
            100
          ).toFixed(2)}% of its bytes are discarded`
        )
      }
    }
    expect(offenders.join('\n')).toBe('')
  })

  it('keeps the directory small enough to serve on a slow uplink', () => {
    if (!existsSync(PROVIDERS_DIR)) return
    const files = readdirSync(PROVIDERS_DIR)
    const total = files.reduce((sum, f) => sum + statSync(join(PROVIDERS_DIR, f)).size, 0)
    expect(total).toBeLessThan(MAX_TOTAL_BYTES)
  })
})
