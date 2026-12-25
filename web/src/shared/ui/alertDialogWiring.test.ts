/**
 * Model-sync notices used blocking window.alert(). They now render
 * in shared/ui/AlertDialog (Jayden 2026-12-25). No component-test
 * harness mounts Svelte views under bun:test, so the accessibility
 * wiring is pinned by a source scan, same pattern as
 * combosSaveWiring.test.ts.
 */

import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, test } from 'vite-plus/test'

const dialog = readFileSync(join(import.meta.dirname, 'AlertDialog.svelte'), 'utf8')
const modelsSection = readFileSync(
  join(import.meta.dirname, '..', '..', 'features', 'connections', 'ProviderModelsSection.svelte'),
  'utf8'
)

describe('AlertDialog semantics', () => {
  test('alertdialog role with labelledby/describedby and modal', () => {
    expect(dialog).toContain('role="alertdialog"')
    expect(dialog).toContain('aria-modal="true"')
    expect(dialog).toContain('aria-labelledby={titleId}')
    expect(dialog).toContain('aria-describedby={messageId}')
  })

  test('focus: OK autofocus, Tab trap, return focus', () => {
    expect(dialog).toContain('confirmButton?.focus()')
    expect(dialog).toContain('keepTabInside')
    expect(dialog).toContain('trigger.focus()')
  })

  test('Escape via topmost stack and backdrop click close', () => {
    expect(dialog).toContain('pushEscapeHandler')
    expect(dialog).toContain('onclick={() => onClose?.()}')
  })
})

describe('ProviderModelsSection notices', () => {
  test('no window.alert anywhere in the sync/models flow', () => {
    // The one remaining "alert(" mention is the explanatory comment.
    const code = modelsSection.replace(/window\.alert\(\)/g, '')
    expect(code).not.toMatch(/(?<![\w.])alert\(/)
    expect(modelsSection).toContain('<AlertDialog')
    expect(modelsSection).toContain('function showAlert(')
  })

  test('sync dialog message carries synced/failed/revived counts', () => {
    expect(modelsSection).toContain('Synced ${res.synced} lane(s)')
    expect(modelsSection).toContain('${res.failed} failed')
    expect(modelsSection).toContain('${res.revived} model(s) revived')
    expect(modelsSection).toContain("'Model sync'")
  })
})
