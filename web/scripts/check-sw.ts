// Dist proof for sw.ts -> unhashed sw.js, outside vitest
// (full Vite build is too heavy for the unit suite).
// Run: bun scripts/check-sw.ts
import { execFileSync } from 'node:child_process'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync } from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const webRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const scratchBase = process.env.TMPDIR || path.join(webRoot, '..', '.tmp')
mkdirSync(scratchBase, { recursive: true })
const outDir = mkdtempSync(path.join(scratchBase, 'sw-build-'))
try {
  execFileSync('bun', ['x', 'vite', 'build', '--outDir', outDir, '--emptyOutDir'], {
    cwd: webRoot,
    stdio: 'pipe',
    timeout: 120_000,
  })
  const swPath = path.join(outDir, 'sw.js')
  if (!existsSync(swPath)) throw new Error('dist sw.js missing')
  const sw = readFileSync(swPath, 'utf-8')
  if (!sw.includes('9router-rs-static') || !sw.includes('addEventListener'))
    throw new Error('sw.js content unexpected')
  if (existsSync(path.join(webRoot, 'public/sw.js'))) throw new Error('public/sw.js must not exist')
  console.log('check-sw: dist/sw.js ok')
} finally {
  rmSync(outDir, { recursive: true, force: true })
}
