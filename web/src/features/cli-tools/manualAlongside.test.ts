import { readFileSync } from 'node:fs'
import { describe, expect, test } from 'vitest'
const view = readFileSync(new URL('./CliToolsView.svelte', import.meta.url), 'utf8')
const form = readFileSync(new URL('./CliToolConfigForm.svelte', import.meta.url), 'utf8')
describe('CLI tools manual alongside connect command', () => {
  test('both shown, not either/or', () => {
    expect(view).toContain('showManualAlongside={!!selectedTool.connectFlag}')
    expect(form).toContain("activeTab === 'manual' || showManualAlongside")
    expect(form).toContain('Manual configuration')
  })
})
