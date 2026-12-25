/**
 * Shared alert-dialog queue (Jayden 2026-12-25): every former
 * window.alert() site enqueues here; the app-shell host renders
 * the head. Queue semantics are pinned directly; dialog
 * accessibility wiring is pinned in
 * shared/ui/alertDialogWiring.test.ts.
 */
import { get } from 'svelte/store'
import { describe, expect, test } from 'vite-plus/test'
import {
  alertDialogQueue,
  answerAlertDialog,
  closeAlertDialog,
  showAlertDialog,
  showConfirmDialog,
  showPromptDialog,
} from './alertDialog'

describe('alert dialog queue', () => {
  test('FIFO: a second notice queues behind the open one, never overwrites', async () => {
    const first = showAlertDialog('first')
    const second = showAlertDialog('second', 'Models')
    const queue = get(alertDialogQueue)
    expect(queue.map((r) => r.message)).toEqual(['first', 'second'])
    expect(queue[0].title).toBe('Notice')
    expect(queue[1].title).toBe('Models')

    let firstResolved = false
    let secondResolved = false
    void first.then(() => (firstResolved = true))
    void second.then(() => (secondResolved = true))

    closeAlertDialog(queue[0].id)
    await first
    expect(firstResolved).toBe(true)
    expect(secondResolved).toBe(false)
    expect(get(alertDialogQueue).map((r) => r.message)).toEqual(['second'])

    closeAlertDialog(get(alertDialogQueue)[0].id)
    await second
    expect(secondResolved).toBe(true)
    expect(get(alertDialogQueue)).toEqual([])
  })

  test('await sequencing: code after await runs only after acknowledgement', async () => {
    const order: string[] = []
    const pending = (async () => {
      order.push('before')
      await showAlertDialog('Database backup imported successfully! Reloading page...')
      order.push('reload')
    })()
    // Let the async fn reach the await; reload must not have run.
    await Promise.resolve()
    expect(order).toEqual(['before'])
    closeAlertDialog(get(alertDialogQueue)[0].id)
    await pending
    expect(order).toEqual(['before', 'reload'])
  })

  test('stale or non-head close is a no-op and cannot dismiss the next dialog', async () => {
    const first = showAlertDialog('one')
    const second = showAlertDialog('two')
    const [head, next] = get(alertDialogQueue)
    closeAlertDialog(next.id) // not at head
    closeAlertDialog(999_999) // unknown id
    expect(get(alertDialogQueue).map((r) => r.message)).toEqual(['one', 'two'])
    closeAlertDialog(head.id)
    closeAlertDialog(head.id) // double close
    expect(get(alertDialogQueue).map((r) => r.message)).toEqual(['two'])
    closeAlertDialog(next.id)
    await Promise.all([first, second])
    expect(get(alertDialogQueue)).toEqual([])
  })

  test('confirm: confirm action resolves true, cancel/close resolves false', async () => {
    const yes = showConfirmDialog('Delete it?', {
      title: 'Delete',
      confirmLabel: 'Delete',
      destructive: true,
    })
    const head = get(alertDialogQueue)[0]
    expect(head.kind).toBe('confirm')
    expect(head.confirmLabel).toBe('Delete')
    expect(head.cancelLabel).toBe('Cancel')
    expect(head.destructive).toBe(true)
    answerAlertDialog(head.id, true)
    await expect(yes).resolves.toBe(true)

    // Escape/backdrop/Cancel all take the close path -> false.
    const no = showConfirmDialog('Delete it?')
    closeAlertDialog(get(alertDialogQueue)[0].id)
    await expect(no).resolves.toBe(false)
    expect(get(alertDialogQueue)).toEqual([])
  })

  test('prompt: entered text, empty string and cancel null are distinct', async () => {
    const typed = showPromptDialog('Type "PRUNE" to confirm:', {
      confirmLabel: 'Prune',
      destructive: true,
      validate: (value) => (value === 'PRUNE' ? null : 'Type "PRUNE" to confirm.'),
    })
    const head = get(alertDialogQueue)[0]
    expect(head.kind).toBe('prompt')
    if (head.kind === 'prompt') {
      expect(head.defaultValue).toBe('')
      expect(head.validate?.('nope')).toBe('Type "PRUNE" to confirm.')
      expect(head.validate?.('PRUNE')).toBeNull()
    }
    answerAlertDialog(head.id, 'PRUNE')
    await expect(typed).resolves.toBe('PRUNE')

    const empty = showPromptDialog('Name?', { defaultValue: 'preset' })
    const emptyHead = get(alertDialogQueue)[0]
    if (emptyHead.kind === 'prompt') expect(emptyHead.defaultValue).toBe('preset')
    answerAlertDialog(emptyHead.id, '')
    await expect(empty).resolves.toBe('')

    const cancelled = showPromptDialog('Name?')
    closeAlertDialog(get(alertDialogQueue)[0].id)
    await expect(cancelled).resolves.toBeNull()
    expect(get(alertDialogQueue)).toEqual([])
  })

  test('FIFO mixed kinds resolve once, in order, double answer is a no-op', async () => {
    const order: string[] = []
    const notice = showAlertDialog('heads up').then(() => order.push('notice'))
    const confirm = showConfirmDialog('sure?').then((v) => order.push(`confirm:${v}`))
    const prompt = showPromptDialog('word?').then((v) => order.push(`prompt:${v}`))
    expect(get(alertDialogQueue).map((r) => r.kind)).toEqual(['notice', 'confirm', 'prompt'])

    const [n, c, pr] = get(alertDialogQueue)
    answerAlertDialog(c.id, true) // non-head: no-op
    closeAlertDialog(n.id)
    closeAlertDialog(n.id) // double: cannot dismiss confirm
    expect(get(alertDialogQueue).map((r) => r.kind)).toEqual(['confirm', 'prompt'])
    answerAlertDialog(c.id, true)
    answerAlertDialog(c.id, false) // already resolved once
    answerAlertDialog(pr.id, 'RESTART')
    await Promise.all([notice, confirm, prompt])
    expect(order).toEqual(['notice', 'confirm:true', 'prompt:RESTART'])
    expect(get(alertDialogQueue)).toEqual([])
  })
})
