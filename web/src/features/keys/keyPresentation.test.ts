// The edit dialog and the note line the table renders are two views of one
// contract (issue #2626): the server trims the name and the note, keeps a
// blank note as "cleared", and reads a missing field as "leave it alone". The
// helpers below are pinned here so the dialog cannot drift from that.
import { describe, expect, it } from 'vitest'
import type { APIKey } from '../../api/client'
import {
  API_KEY_NAME_MAX,
  API_KEY_NOTE_MAX,
  keyEditPayload,
  keyNote,
  secretOf,
  withRotatedSecret,
} from './keyPresentation'

function keyWith(note?: string | null): APIKey {
  return {
    id: 'k1',
    key: 'sk-test',
    name: 'Prod',
    machineId: null,
    isActive: 1,
    createdAt: '',
    note,
  }
}

describe('keyNote', () => {
  it('renders a stored note', () => {
    expect(keyNote(keyWith('for the cron job'))).toBe('for the cron job')
  })

  it('renders nothing for an unset or blank note', () => {
    expect(keyNote(keyWith())).toBe('')
    expect(keyNote(keyWith(null))).toBe('')
    expect(keyNote(keyWith('   '))).toBe('')
  })
})

describe('keyEditPayload', () => {
  it('trims both fields the way the server does', () => {
    expect(keyEditPayload('  Prod  ', '  nightly batch  ')).toEqual({
      name: 'Prod',
      note: 'nightly batch',
    })
  })

  it('sends an empty note so clearing it is deliberate, not an omission', () => {
    // The server treats a missing field as "keep the stored value", so a
    // dialog that dropped the key would leave the old note in place.
    expect(keyEditPayload('Prod', '  ')).toEqual({ name: 'Prod', note: '' })
  })

  it('holds the bounds the server rejects at', () => {
    expect(API_KEY_NAME_MAX).toBe(100)
    expect(API_KEY_NOTE_MAX).toBe(500)
    const payload = keyEditPayload('n'.repeat(API_KEY_NAME_MAX), 'x'.repeat(API_KEY_NOTE_MAX))
    expect(payload.name.length).toBe(API_KEY_NAME_MAX)
    expect(payload.note.length).toBe(API_KEY_NOTE_MAX)
  })
})

describe('withRotatedSecret (Harry regenerate copy)', () => {
  it('rotate response secret becomes the copyable row secret', () => {
    const masked = { ...keyWith(), key: '', keyDisplay: 'sk-abc…wxyz' }
    expect(secretOf(masked)).toBe('')
    const row = withRotatedSecret(masked, { k1: 'sk-full-secret' })
    expect(secretOf(row)).toBe('sk-full-secret')
    // Other rows untouched; no secret invented without rotate.
    expect(withRotatedSecret(masked, { other: 'sk-x' })).toBe(masked)
  })
})
