<script lang="ts">
  interface Props {
    providerId: string
    /** Catalog flow is OAuth-only; API-key providers add a key instead. */
    isOAuth: boolean
    isCompatibleNode: boolean
    isAuthorizingFreebuff: boolean
    isLeaseProvider: boolean
    isLeaseConnecting: boolean
    leaseError: string
    hasDualAuthModes: boolean
    oauthButtonLabel: string
    apiKeyButtonLabel: string
    hasConnections: boolean
    onFreebuffAuthorize: () => void
    onAddOAuth: () => void
    onAddKey: () => void
    onLeaseConnect: () => void
    onExportKeys: () => void
    onShare: () => void
  }

  let {
    providerId,
    isOAuth,
    isCompatibleNode,
    isAuthorizingFreebuff,
    isLeaseProvider,
    isLeaseConnecting,
    leaseError,
    hasDualAuthModes,
    oauthButtonLabel,
    apiKeyButtonLabel,
    hasConnections,
    onFreebuffAuthorize,
    onAddOAuth,
    onAddKey,
    onLeaseConnect,
    onExportKeys,
    onShare,
  }: Props = $props()
</script>

<!-- Bottom Add Button (upstream: compatible nodes add keys only via the details card) -->
{#if !isCompatibleNode}
  <div class="mt-3 grid grid-cols-1 gap-2 sm:flex">
    {#if providerId === 'freebuff'}
      <button
        type="button"
        onclick={onFreebuffAuthorize}
        disabled={isAuthorizingFreebuff}
        class="inline-flex items-center justify-center gap-2 font-semibold transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] bg-brand-500 hover:bg-brand-600 text-white shadow-sm h-7 px-3 text-xs rounded-[8px] w-full sm:w-auto"
      >
        <span class="material-symbols-outlined text-[18px]">vpn_key</span>
        {isAuthorizingFreebuff ? 'Polling Authorization...' : 'Authorize Freebuff CLI'}
      </button>
    {:else if providerId === 'kiro'}
      <button
        type="button"
        onclick={onAddOAuth}
        class="inline-flex items-center justify-center gap-2 font-semibold transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] bg-brand-500 hover:bg-brand-600 text-white shadow-sm h-7 px-3 text-xs rounded-[8px] w-full sm:w-auto"
      >
        <span class="material-symbols-outlined text-[18px]">login</span>
        Connect Kiro
      </button>
    {:else if isLeaseProvider}
      <button
        type="button"
        onclick={onAddOAuth}
        class="inline-flex items-center justify-center gap-2 font-semibold transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] bg-surface-2 hover:bg-surface-3 text-text-main border border-border h-7 px-3 text-xs rounded-[8px] w-full sm:w-auto"
      >
        <span class="material-symbols-outlined text-[18px]">login</span>
        Sign In
      </button>
      <button
        type="button"
        onclick={onLeaseConnect}
        disabled={isLeaseConnecting}
        title="Borrow the signed-in MiniMax Code desktop app's login — no second sign-in, refresh stays with the desktop app"
        class="inline-flex items-center justify-center gap-2 font-semibold transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] bg-brand-500 hover:bg-brand-600 text-white shadow-sm h-7 px-3 text-xs rounded-[8px] w-full sm:w-auto disabled:opacity-60 disabled:cursor-not-allowed"
      >
        <span class="material-symbols-outlined text-[18px]">desktop_windows</span>
        {isLeaseConnecting ? 'Connecting...' : 'Use Desktop App'}
      </button>
      {#if leaseError}
        <p class="w-full text-xs text-error break-words">{leaseError}</p>
      {/if}
    {:else if hasDualAuthModes}
      <button
        type="button"
        onclick={onAddOAuth}
        class="inline-flex items-center justify-center gap-2 font-semibold transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] bg-surface-2 hover:bg-surface-3 text-text-main border border-border h-7 px-3 text-xs rounded-[8px] w-full sm:w-auto"
      >
        <span class="material-symbols-outlined text-[18px]">lock</span>
        {oauthButtonLabel}
      </button>
      <button
        type="button"
        onclick={onAddKey}
        class="inline-flex items-center justify-center gap-2 font-semibold transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] bg-brand-500 hover:bg-brand-600 text-white shadow-sm h-7 px-3 text-xs rounded-[8px] w-full sm:w-auto"
      >
        <span class="material-symbols-outlined text-[18px]">key</span>
        {apiKeyButtonLabel}
      </button>
    {:else}
      <button
        type="button"
        onclick={isOAuth ? onAddOAuth : onAddKey}
        class="inline-flex items-center justify-center gap-2 font-semibold transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] bg-brand-500 hover:bg-brand-600 text-white shadow-sm h-7 px-3 text-xs rounded-[8px] w-full sm:w-auto"
      >
        <span class="material-symbols-outlined text-[18px]">{isOAuth ? 'add' : 'key'}</span>
        {isOAuth ? 'Add' : `Add ${apiKeyButtonLabel}`}
      </button>
    {/if}
    {#if hasConnections}
      <button
        type="button"
        onclick={onExportKeys}
        class="inline-flex items-center justify-center gap-2 font-semibold transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] bg-surface-2 hover:bg-surface-3 text-text-main border border-border h-7 px-3 text-xs rounded-[8px] w-full sm:w-auto"
      >
        <span class="material-symbols-outlined text-[18px]">download</span>
        Export Keys
      </button>
      <button
        type="button"
        onclick={onShare}
        class="inline-flex items-center justify-center gap-2 font-semibold transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out cursor-pointer active:scale-[0.97] bg-surface-2 hover:bg-surface-3 text-text-main border border-border h-7 px-3 text-xs rounded-[8px] w-full sm:w-auto"
      >
        <span class="material-symbols-outlined text-[18px]">link</span>
        Share
      </button>
    {/if}
  </div>
{/if}
