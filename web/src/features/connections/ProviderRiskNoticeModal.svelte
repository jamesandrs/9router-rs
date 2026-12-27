<script lang="ts">
  interface Props {
    isOpen: boolean
    onClose: () => void
    onConfirm: () => void
  }

  let { isOpen, onClose, onConfirm }: Props = $props()
</script>

{#if isOpen}
  <div class="fixed inset-0 z-50 flex items-center justify-center p-4">
    <div
      class="absolute inset-0 bg-black/50-[2px] fade-in"
      onclick={onClose}
      role="presentation"
    ></div>
    <div
      class="relative w-full bg-surface border border-border-subtle rounded-[10px] shadow-[var(--shadow-soft)] fade-in max-w-md p-3.5"
    >
      <div
        class="flex items-center justify-between card-title-row pb-2 border-b border-border-subtle mb-1"
      >
        <h2 class="text-lg font-semibold text-text-main">Risk Notice</h2>
        <button
          type="button"
          onclick={onClose}
          class="p-1 rounded text-text-muted hover:text-text-main cursor-pointer"
        >
          <span class="material-symbols-outlined text-lg">close</span>
        </button>
      </div>
      <p class="text-xs text-red-600 dark:text-yellow-400 leading-relaxed mb-3">
        ⚠️ Risk Notice: This provider uses a subscription/OAuth session not officially licensed for
        proxy/router use. Account may be restricted or banned. Use at your own risk.
      </p>
      <div class="flex gap-2 justify-end">
        <button
          type="button"
          onclick={onClose}
          class="px-3 py-1.5 text-xs font-semibold rounded-[8px] bg-surface-2 hover:bg-surface-3 text-text-main border border-border cursor-pointer"
        >
          Cancel
        </button>
        <button
          type="button"
          onclick={onConfirm}
          class="px-3 py-1.5 text-xs font-semibold rounded-[8px] bg-red-600 hover:bg-red-700 text-white shadow-sm cursor-pointer"
        >
          I Understand, Continue
        </button>
      </div>
    </div>
  </div>
{/if}
