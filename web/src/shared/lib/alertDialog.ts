// Shared dialog queue: the single replacement for blocking
// window.alert() / confirm() / prompt() across the dashboard
// (Jayden 2026-12-25).
//
// showAlertDialog() enqueues a notice and resolves when the user
// acknowledges it, so `await showAlertDialog(...)` in an async
// handler preserves the old alert() sequencing exactly (code after
// the call — refresh, modal close, reload, finally blocks — still
// runs only after OK). Fire-and-forget callers in sync callbacks
// use `void showAlertDialog(...)`; the queue still shows dialogs
// one at a time, FIFO, never overwriting an open dialog.
//
// showConfirmDialog() resolves true only on the confirm action;
// Cancel, the header close, Escape and backdrop all resolve
// false, exactly like confirm() returning false.
// showPromptDialog() resolves the entered text on confirm/Enter
// and null on cancel/Escape/backdrop, exactly like prompt().
// Callers keep their typed-confirmation checks (`!== 'PRUNE'`)
// unchanged: cancel, empty and wrong text all fail them alike.
//
// Rendering lives in shared/ui/AlertDialogHost.svelte, mounted
// once in the app shell; it renders the queue head through
// shared/ui/AlertDialog.svelte (role=alertdialog, focus trap,
// Escape/backdrop cancel, scroll lock, return focus).
import { writable } from 'svelte/store'

interface DialogRequestBase {
  id: number
  title: string
  message: string
  confirmLabel: string
  cancelLabel: string
  destructive: boolean
}

export interface NoticeDialogRequest extends DialogRequestBase {
  kind: 'notice'
  resolve: () => void
}

export interface ConfirmDialogRequest extends DialogRequestBase {
  kind: 'confirm'
  resolve: (confirmed: boolean) => void
}

export interface PromptDialogRequest extends DialogRequestBase {
  kind: 'prompt'
  defaultValue: string
  validate?: (value: string) => string | null
  resolve: (value: string | null) => void
}

export type AlertDialogRequest = NoticeDialogRequest | ConfirmDialogRequest | PromptDialogRequest

export interface ConfirmDialogOptions {
  title?: string
  confirmLabel?: string
  cancelLabel?: string
  destructive?: boolean
}

export interface PromptDialogOptions {
  title?: string
  confirmLabel?: string
  cancelLabel?: string
  destructive?: boolean
  /** Initial input text; focused and selected on open. */
  defaultValue?: string
  /**
   * Inline validation for typed confirmations: return an error
   * message to keep the dialog open showing it, or null to
   * accept. Cancel/Escape/backdrop still resolve null without
   * validating, so the caller's own check stays authoritative.
   */
  validate?: (value: string) => string | null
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
    const request: NoticeDialogRequest = {
      id: ++nextId,
      kind: 'notice',
      title,
      message,
      confirmLabel: 'OK',
      cancelLabel: 'Cancel',
      destructive: false,
      resolve,
    }
    queue.update((list) => [...list, request])
  })
}

/**
 * Show a modal confirmation. Resolves true only when the confirm
 * action is chosen; Cancel, Close, Escape and backdrop resolve
 * false. Destructive confirms render the confirm action in the
 * danger style and focus Cancel first, so a stray Enter cannot
 * fire the destructive action.
 */
export function showConfirmDialog(
  message: string,
  options: ConfirmDialogOptions = {}
): Promise<boolean> {
  return new Promise<boolean>((resolve) => {
    const request: ConfirmDialogRequest = {
      id: ++nextId,
      kind: 'confirm',
      title: options.title ?? 'Confirm',
      message,
      confirmLabel: options.confirmLabel ?? 'Confirm',
      cancelLabel: options.cancelLabel ?? 'Cancel',
      destructive: options.destructive ?? false,
      resolve,
    }
    queue.update((list) => [...list, request])
  })
}

/**
 * Show a modal text prompt. Resolves the entered text on the
 * confirm action or Enter in the input; Cancel, Close, Escape
 * and backdrop resolve null. The input is focused first.
 */
export function showPromptDialog(
  message: string,
  options: PromptDialogOptions = {}
): Promise<string | null> {
  return new Promise<string | null>((resolve) => {
    const request: PromptDialogRequest = {
      id: ++nextId,
      kind: 'prompt',
      title: options.title ?? 'Confirm',
      message,
      confirmLabel: options.confirmLabel ?? 'Confirm',
      cancelLabel: options.cancelLabel ?? 'Cancel',
      destructive: options.destructive ?? false,
      defaultValue: options.defaultValue ?? '',
      validate: options.validate,
      resolve,
    }
    queue.update((list) => [...list, request])
  })
}

/**
 * Answer the open dialog and remove it from the queue head (the
 * next queued dialog, if any, opens). `value` is the confirm
 * boolean or the prompt text; notices ignore it. A stale id —
 * already answered or not at the head — is a no-op, so a double
 * answer cannot dismiss the next dialog.
 */
export function answerAlertDialog(id: number, value: boolean | string | null): void {
  let answered: AlertDialogRequest | undefined
  queue.update((list) => {
    if (list[0]?.id !== id) return list
    answered = list[0]
    return list.slice(1)
  })
  if (!answered) return
  if (answered.kind === 'notice') answered.resolve()
  else if (answered.kind === 'confirm') answered.resolve(value === true)
  else answered.resolve(typeof value === 'string' ? value : null)
}

/**
 * Dismiss the open dialog without confirming: notices resolve,
 * confirms resolve false, prompts resolve null. This is the
 * Escape / backdrop / header-close / Cancel path. A stale id is
 * a no-op.
 */
export function closeAlertDialog(id: number): void {
  answerAlertDialog(id, null)
}
