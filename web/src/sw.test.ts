import { readFileSync } from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'

const webRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')

// Dist-output proof lives in scripts/check-sw.ts
// (bun run check:sw); full Vite build stays out of vitest.
describe('service worker', () => {
  it('registration path unchanged', () => {
    const pwa = readFileSync(path.join(webRoot, 'src/shared/lib/pwa.ts'), 'utf-8')
    expect(pwa).toContain(".register('/sw.js')")
  })
})
