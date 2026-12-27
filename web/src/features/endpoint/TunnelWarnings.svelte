<script lang="ts">
  import { AlertTriangle } from 'lucide-svelte'
  import type { ActiveTab } from '../../shared/lib/router'

  interface Props {
    isLoginUnsafe: boolean
    unsafeReason: string
    tunnelEnabled: boolean
    tailscaleEnabled: boolean
    requireApiKey: boolean
    requireLogin: boolean
    navigate?: (tab: ActiveTab) => void
    onEnableApiKey: () => void
  }

  let {
    isLoginUnsafe,
    unsafeReason,
    tunnelEnabled,
    tailscaleEnabled,
    requireApiKey,
    requireLogin,
    navigate,
    onEnableApiKey,
  }: Props = $props()
</script>

<!-- Pre-enable security gate banner (upstream isLoginUnsafe) -->
{#if isLoginUnsafe && !tunnelEnabled && !tailscaleEnabled}
  <div
    class="flex items-center gap-2 px-3 py-2 rounded-lg bg-amber-500/10 border border-amber-500/20 text-amber-700 dark:text-amber-400 text-xs"
  >
    <AlertTriangle class="w-4 h-4 shrink-0 text-amber-500" />
    <p class="flex-1 leading-relaxed">{unsafeReason}</p>
    <a
      href="/dashboard/profile"
      onclick={(e) => {
        if (navigate) {
          e.preventDefault()
          navigate('settings')
        }
      }}
      class="font-semibold underline hover:opacity-80 shrink-0"
    >
      Open settings
    </a>
  </div>
{/if}
<!-- Security warnings when tunnel or tailscale is active -->
{#if (tunnelEnabled || tailscaleEnabled) && (!requireApiKey || isLoginUnsafe)}
  <div class="flex flex-col gap-2">
    {#if !requireApiKey}
      <div
        class="flex items-center gap-2 px-3 py-2 rounded-lg bg-amber-500/10 border border-amber-500/20 text-amber-700 dark:text-amber-400 text-xs"
      >
        <AlertTriangle class="w-4 h-4 shrink-0 text-amber-500" />
        <p class="flex-1 leading-relaxed">
          Require API key is disabled — your endpoint is publicly accessible without authentication.
        </p>
        <button
          type="button"
          onclick={() => onEnableApiKey()}
          class="font-semibold underline hover:opacity-80 shrink-0 cursor-pointer"
        >
          Enable
        </button>
      </div>
    {/if}
    {#if isLoginUnsafe}
      <div
        class="flex items-center gap-2 px-3 py-2 rounded-lg bg-amber-500/10 border border-amber-500/20 text-amber-700 dark:text-amber-400 text-xs"
      >
        <AlertTriangle class="w-4 h-4 shrink-0 text-amber-500" />
        <p class="flex-1 leading-relaxed">
          {!requireLogin
            ? 'Require login is disabled — anyone can access your dashboard via tunnel.'
            : 'Dashboard uses the default password — change it in Profile settings.'}
        </p>
        <a
          href="/dashboard/profile"
          onclick={(e) => {
            if (navigate) {
              e.preventDefault()
              navigate('settings')
            }
          }}
          class="font-semibold underline hover:opacity-80 shrink-0"
        >
          {!requireLogin ? 'Enable' : 'Change password'}
        </a>
      </div>
    {/if}
  </div>
{/if}
