/**
 * Shared alert-dialog queue (Jayden 2026-12-25): every former
 * window.alert() site enqueues here; the app-shell host renders
 * the head. Queue semantics are pinned directly; dialog
 * accessibility wiring is pinned in
 * shared/ui/alertDialogWiring.test.ts.
 */
import { get } from 'svelte/store'
import { describe, expect, test } from 'vite-plus/test'
import { alertDialogQueue, closeAlertDialog, showAlertDialog } from './alertDialog'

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
})
