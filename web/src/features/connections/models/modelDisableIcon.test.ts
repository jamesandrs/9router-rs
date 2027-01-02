import { readFileSync } from 'node:fs'
import { describe, expect, test } from 'vitest'

const compatible = readFileSync(new URL('./CompatibleModelsCard.svelte', import.meta.url), 'utf8')

describe('model disable UX', () => {
  test('compatible: X disable, disabled section below enabled, re-enable', () => {
    expect(compatible).toContain('<span class="material-symbols-outlined text-sm">close</span>')
    expect(compatible).toContain("title={row.disabled ? 'Enable model' : 'Disable model'}")
    expect(compatible).toContain("aria-label={row.disabled ? 'Enable model' : 'Disable model'}")
    expect(compatible).toContain('Disabled models ({disabledRows.length})')
    expect(compatible).toContain('orderedRows = $derived([...enabledRows, ...disabledRows])')
    expect(compatible).toContain('Re-enable')
    expect(compatible).not.toContain("{row.disabled ? 'visibility_off' : 'visibility'}")
  })
})
