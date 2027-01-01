import { execFileSync } from 'node:child_process'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync } from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'

const webRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')

describe('service worker build output', () => {
  it('vite build emits unhashed dist/sw.js from src/sw.ts', () => {
    // Real build into a scratch outDir (workspace TMPDIR,
    // never /tmp): proves the emitted artifact, not just
    // config strings.
    const scratchBase = process.env.TMPDIR || path.join(webRoot, '..', '.tmp')
    mkdirSync(scratchBase, { recursive: true })
    const outDir = mkdtempSync(path.join(scratchBase, 'sw-build-'))
    try {
      execFileSync(
        'bun',
        ['x', 'vite', 'build', '--outDir', outDir, '--emptyOutDir'],
        { cwd: webRoot, stdio: 'pipe', timeout: 120_000 }
      )
      const swPath = path.join(outDir, 'sw.js')
      expect(existsSync(swPath)).toBe(true)
      const sw = readFileSync(swPath, 'utf-8')
      expect(sw).toContain('9router-rs-static')
      expect(sw).toContain('addEventListener')
      expect(existsSync(path.join(webRoot, 'public/sw.js'))).toBe(false)
    } finally {
      rmSync(outDir, { recursive: true, force: true })
    }
  }, 130_000)

  it('registration path unchanged', () => {
    const pwa = readFileSync(path.join(webRoot, 'src/shared/lib/pwa.ts'), 'utf-8')
    expect(pwa).toContain(".register('/sw.js')")
  })
})
