<script lang="ts">
  import { X } from 'lucide-svelte'

  interface Props {
    showDisableTunnelModal: boolean
    showDisableTailscaleModal: boolean
    onStopTunnel: () => void
    onStopTailscale: () => void
  }

  let {
    showDisableTunnelModal = $bindable(false),
    showDisableTailscaleModal = $bindable(false),
    onStopTunnel,
    onStopTailscale,
  }: Props = $props()
</script>

<!-- MODAL: Disable Cloudflare Tunnel -->
{#if showDisableTunnelModal}
  <div class="fixed inset-0 z-[100] flex items-center justify-center p-4">
    <div
      class="absolute inset-0 bg-black/75"
      role="presentation"
      onclick={() => (showDisableTunnelModal = false)}
    ></div>
    <div
      class="relative w-full max-w-md p-3.5 rounded-[10px] bg-surface border border-border shadow-sm space-y-3"
      role="dialog"
      aria-modal="true"
      aria-label="Disable Tunnel"
    >
      <div class="flex items-center justify-between card-title-row pb-2 border-b border-border">
        <h3 class="text-base font-bold text-text-main">Disable Tunnel</h3>
        <button
          type="button"
          onclick={() => (showDisableTunnelModal = false)}
          class="text-text-muted hover:text-text-main cursor-pointer"
          aria-label="Close"
        >
          <X class="w-4 h-4" />
        </button>
      </div>
      <p class="text-sm text-text-muted leading-relaxed">
        The Cloudflare tunnel will be disconnected. Remote access via the tunnel URL will stop
        working.
      </p>
      <div class="flex gap-2 pt-2">
        <button
          type="button"
          onclick={onStopTunnel}
          class="flex-1 py-2 px-3.5 rounded-lg bg-danger hover:bg-danger/90 text-white font-semibold text-xs transition cursor-pointer"
        >
          Disable Tunnel
        </button>
        <button
          type="button"
          onclick={() => (showDisableTunnelModal = false)}
          class="flex-1 py-2 px-3.5 rounded-lg bg-surface-2 hover:bg-surface-3 text-text-main font-semibold text-xs transition cursor-pointer border border-border"
        >
          Cancel
        </button>
      </div>
    </div>
  </div>
{/if}
<!-- MODAL: Disable Tailscale -->
{#if showDisableTailscaleModal}
  <div class="fixed inset-0 z-[100] flex items-center justify-center p-4">
    <div
      class="absolute inset-0 bg-black/75"
      role="presentation"
      onclick={() => (showDisableTailscaleModal = false)}
    ></div>
    <div
      class="relative w-full max-w-md p-3.5 rounded-[10px] bg-surface border border-border shadow-sm space-y-3"
      role="dialog"
      aria-modal="true"
      aria-label="Disable Tailscale"
    >
      <div class="flex items-center justify-between card-title-row pb-2 border-b border-border">
        <h3 class="text-base font-bold text-text-main">Disable Tailscale</h3>
        <button
          type="button"
          onclick={() => (showDisableTailscaleModal = false)}
          class="text-text-muted hover:text-text-main cursor-pointer"
          aria-label="Close"
        >
          <X class="w-4 h-4" />
        </button>
      </div>
      <p class="text-sm text-text-muted leading-relaxed">
        Tailscale Funnel will be stopped. Remote access via Tailscale URL will stop working.
      </p>
      <div class="flex gap-2 pt-2">
        <button
          type="button"
          onclick={onStopTailscale}
          class="flex-1 py-2 px-3.5 rounded-lg bg-danger hover:bg-danger/90 text-white font-semibold text-xs transition cursor-pointer"
        >
          Disable Tailscale
        </button>
        <button
          type="button"
          onclick={() => (showDisableTailscaleModal = false)}
          class="flex-1 py-2 px-3.5 rounded-lg bg-surface-2 hover:bg-surface-3 text-text-main font-semibold text-xs transition cursor-pointer border border-border"
        >
          Cancel
        </button>
      </div>
    </div>
  </div>
{/if}
