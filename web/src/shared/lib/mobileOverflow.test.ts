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
})
