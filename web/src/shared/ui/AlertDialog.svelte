<script lang="ts">
  // Accessible replacement for window.alert(): a modal
  // alertdialog with one acknowledgement action. Mirrors
  // Modal.svelte's focus trap, topmost-only Escape (via
  // escapeStack), backdrop close, body scroll lock and
  // return-focus, and adds role="alertdialog" with
  // aria-labelledby/aria-describedby plus OK autofocus
  // (Enter/Space on the focused button closes).
  import { pushEscapeHandler } from './escapeStack'

  let {
    isOpen = false,
    title = 'Notice',
    message = '',
    confirmText = 'OK',
    onClose,
  }: {
    isOpen?: boolean
    title?: string
    message?: string
    confirmText?: string
    onClose?: () => void
  } = $props()

  const baseId = $props.id()
  const titleId = `${baseId}-title`
  const messageId = `${baseId}-message`
  let panel: HTMLDivElement | undefined = $state()
  let confirmButton: HTMLButtonElement | undefined = $state()

  $effect(() => {
    if (!isOpen || !panel) return
    const trigger = document.activeElement
    const previousOverflow = document.body.style.overflow
    document.body.style.overflow = 'hidden'
    // Focus the acknowledgement action so Enter/Space and
    // screen-reader interaction land on it immediately.
    confirmButton?.focus()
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

  function keepTabInside(event: KeyboardEvent) {
    if (event.key !== 'Tab' || event.defaultPrevented || !panel) return
    const controls = [...panel.querySelectorAll<HTMLElement>(
      'a[href], button, input, select, textarea, summary, [contenteditable="true"], [tabindex]'
    )].filter((el) => el.tabIndex >= 0 && !el.matches(':disabled') && el.getClientRects().length
      && getComputedStyle(el).visibility === 'visible')
    const first = controls[0]
    const last = controls.at(-1)
    const active = document.activeElement
    if (!first || (event.shiftKey && (active === panel || active === first))
      || (!event.shiftKey && active === last)) {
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
      <header class="flex shrink-0 items-center justify-between gap-2 border-b border-border-subtle px-3.5 py-2">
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
      </div>

      <div class="flex shrink-0 flex-wrap items-center justify-end gap-2 border-t border-border-subtle px-3.5 py-3">
        <button
          bind:this={confirmButton}
          type="button"
          onclick={() => onClose?.()}
          class="inline-flex h-9 items-center justify-center gap-2 rounded-[10px] bg-brand-500 px-3.5 text-sm font-semibold text-white shadow-sm transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer hover:bg-brand-600 active:scale-[0.97]"
        >
          {confirmText}
        </button>
      </div>
    </div>
  </div>
{/if}
