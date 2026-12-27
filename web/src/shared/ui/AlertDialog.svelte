<script lang="ts">
  // Accessible replacement for window.alert() / confirm() /
  // prompt(): a modal alertdialog with one acknowledgement
  // action (notice), Cancel + confirm (confirm), or a text
  // input + Cancel + confirm (prompt). Mirrors Modal.svelte's
  // focus trap, topmost-only Escape (via escapeStack), backdrop
  // close, body scroll lock and return-focus, and adds
  // role="alertdialog" with aria-labelledby/aria-describedby.
  //
  // Focus on open: the prompt input (value selected), Cancel
  // for destructive confirms (so Enter/Space cannot fire the
  // destructive action by accident), otherwise the confirm
  // action. Escape, backdrop, header close and Cancel all take
  // the onClose path: notice resolves, confirm resolves false,
  // prompt resolves null.
  import { untrack } from 'svelte'
  import { pushEscapeHandler } from './escapeStack'

  let {
    isOpen = false,
    kind = 'notice',
    title = 'Notice',
    message = '',
    confirmText = 'OK',
    cancelText = 'Cancel',
    destructive = false,
    defaultValue = '',
    validate,
    onClose,
    onConfirm,
  }: {
    isOpen?: boolean
    kind?: 'notice' | 'confirm' | 'prompt'
    title?: string
    message?: string
    confirmText?: string
    cancelText?: string
    destructive?: boolean
    defaultValue?: string
    validate?: (value: string) => string | null
    onClose?: () => void
    onConfirm?: (value: string) => void
  } = $props()

  const baseId = $props.id()
  const titleId = `${baseId}-title`
  const messageId = `${baseId}-message`
  const inputId = `${baseId}-input`
  const errorId = `${baseId}-error`
  let panel: HTMLDivElement | undefined = $state()
  let confirmButton: HTMLButtonElement | undefined = $state()
  let cancelButton: HTMLButtonElement | undefined = $state()
  let promptInput: HTMLInputElement | undefined = $state()
  // The host keys this component per queue request, so the input
  // state starts at defaultValue for every prompt.
  let inputValue = $state(untrack(() => defaultValue))
  let inputError = $state<string | null>(null)

  $effect(() => {
    if (!isOpen || !panel) return
    const trigger = document.activeElement
    const previousOverflow = document.body.style.overflow
    document.body.style.overflow = 'hidden'
    if (kind === 'prompt' && promptInput) {
      promptInput.focus()
      promptInput.select()
    } else if (kind === 'confirm' && destructive && cancelButton) {
      // Destructive: Enter/Space land on Cancel, never on the
      // destructive action.
      cancelButton.focus()
    } else {
      confirmButton?.focus()
    }
    return () => {
      document.body.style.overflow = previousOverflow
      if (trigger instanceof HTMLElement && trigger !== document.body) {
        queueMicrotask(() => {
          if (trigger.isConnected && document.activeElement === document.body) trigger.focus()
        })
      }
    }
  })

  // Escape closes only the topmost dialog (escapeStack).
  $effect(() => {
    if (!isOpen) return
    return pushEscapeHandler(() => onClose?.())
  })

  function submit() {
    if (kind === 'prompt') {
      const error = validate?.(inputValue) ?? null
      if (error) {
        // Typed-confirmation mismatch: stay open, show the
        // error inline, keep the text for correction.
        inputError = error
        promptInput?.focus()
        promptInput?.select()
        return
      }
      onConfirm?.(inputValue)
    } else if (onConfirm) {
      onConfirm('')
    } else {
      onClose?.()
    }
  }

  function onInputKeydown(event: KeyboardEvent) {
    if (event.key === 'Enter') {
      event.preventDefault()
      submit()
    }
  }

  function keepTabInside(event: KeyboardEvent) {
    if (event.key !== 'Tab' || event.defaultPrevented || !panel) return
    const controls = [
      ...panel.querySelectorAll<HTMLElement>(
        'a[href], button, input, select, textarea, summary, [contenteditable="true"], [tabindex]'
      ),
    ].filter(
      (el) =>
        el.tabIndex >= 0 &&
        !el.matches(':disabled') &&
        el.getClientRects().length &&
        getComputedStyle(el).visibility === 'visible'
    )
    const first = controls[0]
    const last = controls.at(-1)
    const active = document.activeElement
    if (
      !first ||
      (event.shiftKey && (active === panel || active === first)) ||
      (!event.shiftKey && active === last)
    ) {
      event.preventDefault()
      const destination = event.shiftKey ? last : first
      destination?.focus()
    }
  }
</script>

{#if isOpen}
  <div class="fixed inset-0 z-[110] flex items-center justify-center p-4">
    <div
      class="absolute inset-0 bg-black/50 fade-in"
      onclick={() => onClose?.()}
      role="presentation"
    ></div>

    <div
      bind:this={panel}
      role="alertdialog"
      aria-modal="true"
      aria-labelledby={titleId}
      aria-describedby={messageId}
      tabindex="-1"
      onkeydown={keepTabInside}
      class="relative flex max-h-full w-full max-w-sm flex-col rounded-[10px] border border-border-subtle bg-surface shadow-[var(--shadow-soft)] outline-none fade-in"
    >
      <header
        class="flex shrink-0 items-center justify-between gap-2 border-b border-border-subtle px-3.5 py-2"
      >
        <h2 id={titleId} class="min-w-0 text-base font-semibold text-text-main">{title}</h2>
        <button
          type="button"
          aria-label="Close"
          onclick={() => onClose?.()}
          class="inline-flex size-8 shrink-0 items-center justify-center rounded-lg text-text-muted hover:bg-surface-2 hover:text-text-main"
        >
          <span class="material-symbols-outlined text-[18px]" aria-hidden="true">close</span>
        </button>
      </header>

      <div class="min-h-0 overflow-y-auto p-3.5 custom-scrollbar">
        <p id={messageId} class="whitespace-pre-line text-sm text-text-muted">{message}</p>
        {#if kind === 'prompt'}
          <input
            bind:this={promptInput}
            bind:value={inputValue}
            id={inputId}
            type="text"
            aria-labelledby={titleId}
            aria-describedby={inputError ? `${messageId} ${errorId}` : messageId}
            aria-invalid={inputError ? 'true' : undefined}
            autocomplete="off"
            autocapitalize="characters"
            spellcheck="false"
            onkeydown={onInputKeydown}
            oninput={() => (inputError = null)}
            class="mt-3 w-full rounded-[10px] border border-transparent bg-surface-2 px-3 py-2.5 text-[16px] text-text-main placeholder-text-muted/70 transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out focus:border-brand-500/40 focus:outline-none focus:ring-2 focus:ring-brand-500/30 sm:text-sm {inputError
              ? 'border-red-500/40 ring-1 ring-red-500 focus:border-red-500/40 focus:ring-red-500/40'
              : ''}"
          />
          {#if inputError}
            <p id={errorId} role="alert" class="mt-2 text-sm text-danger">{inputError}</p>
          {/if}
        {/if}
      </div>

      <div
        class="flex shrink-0 flex-wrap items-center justify-end gap-2 border-t border-border-subtle px-3.5 py-3"
      >
        {#if kind !== 'notice'}
          <button
            bind:this={cancelButton}
            type="button"
            onclick={() => onClose?.()}
            class="inline-flex h-9 items-center justify-center gap-2 rounded-[10px] border border-border-subtle bg-surface px-3.5 text-sm font-semibold text-text-main transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer hover:bg-surface-2 active:scale-[0.97]"
          >
            {cancelText}
          </button>
        {/if}
        <button
          bind:this={confirmButton}
          type="button"
          onclick={submit}
          class="inline-flex h-9 items-center justify-center gap-2 rounded-[10px] px-3.5 text-sm font-semibold text-white shadow-sm transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] {destructive
            ? 'bg-danger hover:bg-danger/90'
            : 'bg-brand-500 hover:bg-brand-600'}"
        >
          {confirmText}
        </button>
      </div>
    </div>
  </div>
{/if}
