import { describe, expect, it } from 'vitest'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
const read = (p: string) => readFileSync(join(import.meta.dirname, p), 'utf8')
describe('mobile overflow', () => {
  it('global clip + cli wrap', () => {
    expect(read('../../styles/base.css')).toContain('overflow-x: clip')
    const cli = read('../../features/cli-tools/CliToolConfigForm.svelte')
    expect(cli).toContain('break-all')
    expect(cli).toContain('flex-wrap')
    expect(read('../ui/Modal.svelte')).toContain('min-w-0')
  })
  it('cli tools dialog fits 360px: bounded scroll, min-w-0 children', () => {
    const view = read('../../features/cli-tools/CliToolsView.svelte')
    // Dialog itself: never wider/taller than viewport, scrolls inside.
    expect(view).toContain('max-w-xl min-w-0 max-h-[calc(100dvh-2rem)] overflow-y-auto')
    // Tier slot grid + inputs can shrink below intrinsic size.
    expect(view).toContain('label class="min-w-0 space-y-1"')
    expect(view).toContain('class="w-full min-w-0 px-2 py-1.5')
    // Connect command + env exports break instead of forcing width.
    expect(view).toContain('min-w-0 break-all')
    const form = read('../../features/cli-tools/CliToolConfigForm.svelte')
    expect(form).not.toContain('class="w-48 ')
    expect(form).toContain('w-full max-w-48 min-w-0')
  })
})
