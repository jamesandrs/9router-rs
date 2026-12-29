/**
 * Model-sync notices used blocking window.alert(). They now render
 * in shared/ui/AlertDialog (Jayden 2026-12-25). No component-test
 * harness mounts Svelte views under bun:test, so the accessibility
 * wiring is pinned by a source scan, same pattern as
 * combosSaveWiring.test.ts.
 */

import { readFileSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, test } from 'vitest'

const dialog = readFileSync(join(import.meta.dirname, 'AlertDialog.svelte'), 'utf8')
// F15: model state/actions extracted under features/connections/models/.
const modelsSection = [
  'ProviderModelsSection.svelte',
  join('models', 'modelSection.svelte.ts'),
  join('models', 'modelMaintenanceActions.ts'),
]
  .map((name) =>
    readFileSync(join(import.meta.dirname, '..', '..', 'features', 'connections', name), 'utf8')
  )
  .join('\n')
const host = readFileSync(join(import.meta.dirname, 'AlertDialogHost.svelte'), 'utf8')
const app = readFileSync(join(import.meta.dirname, '..', '..', 'app', 'App.svelte'), 'utf8')
// Prune/vacuum/restart handlers live in the extracted profile cards since F14.
const profile = [
  'ProfileSettingsView.svelte',
  'ObservabilityCard.svelte',
  'GatewayProcessCard.svelte',
]
  .map((name) =>
    readFileSync(join(import.meta.dirname, '..', '..', 'features', 'profile', name), 'utf8')
  )
  .join('\n')
const overview = readFileSync(
  join(import.meta.dirname, '..', '..', 'features', 'connections', 'ProvidersOverviewGrid.svelte'),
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

  test('focus: destructive confirm focuses Cancel so Enter cannot fire it', () => {
    expect(dialog).toContain("kind === 'confirm' && destructive && cancelButton")
    expect(dialog).toContain('cancelButton.focus()')
    expect(dialog).toContain('destructive')
    expect(dialog).toContain('bg-danger')
  })

  test('prompt: input autofocus+select, Enter submits, mismatch stays open inline', () => {
    expect(dialog).toContain('promptInput.focus()')
    expect(dialog).toContain('promptInput.select()')
    expect(dialog).toContain("event.key === 'Enter'")
    expect(dialog).toContain('validate?.(inputValue)')
    expect(dialog).toContain('inputError = error')
    expect(dialog).toContain('role="alert"')
    expect(dialog).toContain('aria-invalid')
  })

  test('Escape via topmost stack and backdrop click close', () => {
    expect(dialog).toContain('pushEscapeHandler')
    expect(dialog).toContain('onclick={() => onClose?.()}')
  })

  test('body scroll lock while open, restored on close', () => {
    expect(dialog).toContain("document.body.style.overflow = 'hidden'")
    expect(dialog).toContain('document.body.style.overflow = previousOverflow')
  })
})

describe('ProviderModelsSection notices', () => {
  test('no window.alert anywhere in the sync/models flow', () => {
    // The one remaining "alert(" mention is the explanatory comment.
    const code = modelsSection.replace(/window\.alert\(\)/g, '')
    expect(code).not.toMatch(/(?<![\w.])alert\(/)
    // Notices go through the shared queue; the single host in the
    // app shell renders them (no per-view dialog state).
    expect(modelsSection).toContain('showAlert(message: string')
    expect(modelsSection).toContain('void showAlertDialog(message, title)')
    expect(modelsSection).not.toContain('<AlertDialog')
  })

  test('sync dialog text matches provider-direct logic per branch', () => {
    // Success: own listing, mode named (all/free), wholesale replace.
    expect(modelsSection).toContain(
      "Model list updated from the provider's own listing (${modeText})"
    )
    expect(modelsSection).toContain("'all latest models'")
    expect(modelsSection).toContain('Models no longer listed were removed')
    // Partial: no success wording for failed lanes; last good kept.
    expect(modelsSection).toContain('Partial sync:')
    expect(modelsSection).toContain('Failed providers keep their last good list')
    expect(modelsSection).toContain('Last error: ${res.lastError}')
    // Failure (incl. thrown): last good kept, error reason shown.
    expect(modelsSection).toContain('Model sync failed; the last good list was kept.')
    // Revived = cleared Deprecated marks, only when nonzero.
    expect(modelsSection).toContain('previously Deprecated')
    expect(modelsSection).toContain('the Deprecated mark was cleared')
    // Non-lane providers: named not-available, no fake failure.
    expect(modelsSection).toContain('Provider-direct model sync is not available for this provider')
    // Stale pre-U2 claims must not return.
    expect(modelsSection).not.toContain('stay marked until a live request')
    expect(modelsSection).not.toContain('lane(s)')
    expect(modelsSection).toContain("'Model sync'")
  })

  test('Test All buttons do not claim a test that never runs', () => {
    expect(overview).not.toContain('Testing OAuth connections')
    expect(overview).not.toContain('Testing Free Tier connections')
    expect(overview).not.toContain('Testing API Key connections')
    expect(overview).toContain('Test All is not available for OAuth connections yet')
  })

  test('prune/vacuum success:false never reads as success', () => {
    expect(profile).toContain('if (res.success === false)')
    expect(profile).toContain('if (preview.success === false)')
    expect(profile).toContain('Failed to vacuum: the database reported')
  })
})

describe('shared alert-dialog host', () => {
  test('host renders queue head through AlertDialog, keyed per request', () => {
    expect(host).toContain('alertDialogQueue')
    expect(host).toContain('{#key current.id}')
    expect(host).toContain('<AlertDialog')
    expect(host).toContain('onClose={() => closeAlertDialog(current.id)}')
    expect(host).toContain('answerAlertDialog(current.id')
    expect(host).toContain('kind={current.kind}')
  })

  test('mounted once in the app shell', () => {
    expect(app).toContain("import AlertDialogHost from '../shared/ui/AlertDialogHost.svelte'")
    expect(app.match(/<AlertDialogHost \/>/g)).toHaveLength(1)
  })

  test('no plain alert() call site remains in any .svelte file', () => {
    // Remaining "alert(" mentions are comments only (AlertDialog,
    // AlertDialogHost, ProviderModelsSection); strip comment lines
    // and the window.alert() comment form before scanning.
    const srcRoot = join(import.meta.dirname, '..', '..')
    const offenders: string[] = []
    for (const entry of readdirSync(srcRoot, { recursive: true })) {
      const rel = String(entry)
      if (!rel.endsWith('.svelte')) continue
      const code = readFileSync(join(srcRoot, rel), 'utf8')
        .split('\n')
        .filter((line: string) => !line.trimStart().startsWith('//'))
        .join('\n')
        .replace(/window\.alert\(\)/g, '')
      if (/(?<![\w.])alert\(/.test(code)) offenders.push(rel)
    }
    expect(offenders).toEqual([])
  })

  test('no plain confirm()/prompt() call site remains in any source file', () => {
    const srcRoot = join(import.meta.dirname, '..', '..')
    const offenders: string[] = []
    let confirmSites = 0
    let promptSites = 0
    for (const entry of readdirSync(srcRoot, { recursive: true })) {
      const rel = String(entry)
      // F15 moved 7 confirm sites from ProviderModelsSection.svelte into
      // .ts action modules; scan both. The dialog definition module and
      // tests are not call sites.
      if (!rel.endsWith('.svelte') && !rel.endsWith('.ts')) continue
      if (rel.endsWith('.test.ts') || rel.endsWith(join('shared', 'lib', 'alertDialog.ts')))
        continue
      const code = readFileSync(join(srcRoot, rel), 'utf8')
        .split('\n')
        .filter((line: string) => !line.trimStart().startsWith('//'))
        .join('\n')
      // Plain-call offenders are a template concern (a .ts interface may
      // legitimately declare prompt()); converted-site counting below
      // covers both, since F15 moved confirm sites into .ts modules.
      if (rel.endsWith('.svelte') && /(?<![\w.])(confirm|prompt)\(/.test(code)) offenders.push(rel)
      if (/window\.(confirm|prompt)\(/.test(code)) offenders.push(rel)
      confirmSites += code.match(/showConfirmDialog\(/g)?.length ?? 0
      promptSites += code.match(/showPromptDialog\(/g)?.length ?? 0
    }
    expect(offenders).toEqual([])
    // 21 former confirm() + 2 former window.prompt() sites, all
    // converted (imports do not match the call pattern), plus the
    // evals suite-delete confirm added in G6.
    expect(confirmSites).toBe(22)
    expect(promptSites).toBe(2)
  })

  test('typed confirmations validate inline and keep the caller check', () => {
    expect(profile).toContain("validate: (value) => (value === 'PRUNE' ? null")
    expect(profile).toContain("if (answer !== 'PRUNE') return")
    expect(profile).toContain("validate: (value) => (value === 'RESTART' ? null")
    expect(profile).toContain("if (answer !== 'RESTART') return")
  })

  test('representative converted site awaits before reload (blocking semantics)', () => {
    expect(profile).toContain(
      "await showAlertDialog('Database backup imported successfully! Reloading page...')\n      window.location.reload()"
    )
  })
})
