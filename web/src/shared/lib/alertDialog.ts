// Shared alert-dialog queue: the single replacement for blocking
// window.alert() across the dashboard (Jayden 2026-12-25).
//
// showAlertDialog() enqueues a notice and resolves when the user
// acknowledges it, so `await showAlertDialog(...)` in an async
// handler preserves the old alert() sequencing exactly (code after
// the call — refresh, modal close, reload, finally blocks — still
// runs only after OK). Fire-and-forget callers in sync callbacks
// use `void showAlertDialog(...)`; the queue still shows notices
// one at a time, FIFO, never overwriting an open dialog.
//
// Rendering lives in shared/ui/AlertDialogHost.svelte, mounted
// once in the app shell; it renders the queue head through
// shared/ui/AlertDialog.svelte (role=alertdialog, focus trap,
// Escape/backdrop close, scroll lock, return focus).
import { writable } from 'svelte/store'

export interface AlertDialogRequest {
  id: number
  title: string
  message: string
  resolve: () => void
}

let nextId = 0
const queue = writable<AlertDialogRequest[]>([])

/** Queue head is the open dialog; subscribe to render it. */
export const alertDialogQueue = { subscribe: queue.subscribe }

/**
 * Show a modal notice. Resolves on acknowledgement (OK, Close,
 * Escape or backdrop). Title defaults to AlertDialog's 'Notice';
 * message text is shown verbatim.
 */
export function showAlertDialog(message: string, title = 'Notice'): Promise<void> {
  return new Promise<void>((resolve) => {
    const request: AlertDialogRequest = { id: ++nextId, title, message, resolve }
    queue.update((list) => [...list, request])
  })
}

/**
 * Acknowledge the open dialog: removes it from the queue head
 * (the next queued notice, if any, opens) and resolves its
 * promise. A stale id — already closed or not at the head — is
 * a no-op, so a double close cannot dismiss the next dialog.
 */
export function closeAlertDialog(id: number): void {
  let closed: AlertDialogRequest | undefined
  queue.update((list) => {
    if (list[0]?.id !== id) return list
    closed = list[0]
    return list.slice(1)
  })
  closed?.resolve()
}
