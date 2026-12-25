<script lang="ts">
  import type { Snippet } from 'svelte'

  interface Props {
    label: string
    labelClass?: string
    active: boolean
    menuLabel: string
    urlValue: string
    revealed: boolean
    menu: Snippet
    status?: Snippet
  }

  let { label, labelClass, active, menuLabel, urlValue, revealed, menu, status }: Props = $props()

  function maskUrl(_url: string): string {
    return '•'.repeat(24)
  }
</script>

<!-- One endpoint row, single line (32px): state dot, label, URL (or
     status), overflow menu — all on one row inside one rounded box.
     The old two-line shape (32px label bar + divider + URL line) made
     the title->content stack read as a big empty gap on the home
     card; Local/Tunnel/Tailscale now share this compact row. The URL
     is the address and nothing else; show/hide and copy live in the
     row's overflow menu so the address keeps the width on a phone. -->
<div class="flex h-8 items-center gap-1.5 rounded-lg bg-surface-2 border border-border px-2.5">
  <span class="w-1.5 h-1.5 rounded-full shrink-0 {active ? 'bg-success' : 'bg-text-subtle'}"></span>
  <span
    class="w-16 shrink-0 truncate text-xs font-mono text-left font-semibold sm:w-20 {active
      ? labelClass || 'text-text-main'
      : 'text-text-muted'}"
  >
    {label}
  </span>
  {#if urlValue}
    <input
      type="text"
      value={revealed ? `${urlValue}/v1` : maskUrl(`${urlValue}/v1`)}
      readonly
      aria-label="{menuLabel} URL"
      class="min-w-0 flex-1 font-mono text-sm bg-transparent border-0 rounded-none py-0 [min-height:0] text-text-main selection:bg-brand-500/30 focus:outline-none"
    />
  {:else}
    <div class="flex min-w-0 flex-1 items-center gap-1.5 text-[11px] text-text-muted">
      {@render status?.()}
    </div>
  {/if}
  <div class="relative z-10 flex h-8 w-9 shrink-0 items-center justify-center">
    {@render menu()}
  </div>
</div>
