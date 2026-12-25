<script lang="ts">
  import Button from '../../shared/ui/Button.svelte'
  import Menu from '../../shared/ui/Menu.svelte'
  import MenuItem from '../../shared/ui/MenuItem.svelte'
  import type { ProxyPool } from '../../api/client'

  interface Props {
    proxyPools: ProxyPool[]
    healthChecking: boolean
    healthProgress: { current: number; total: number }
    onCreatePool: (tab: 'single' | 'bulk') => void
    onOpenVercel: () => void
    onOpenCloudflare: () => void
    onOpenDeno: () => void
    onOpenNetlify: () => void
    onHealthCheck: (forceAll?: boolean) => Promise<void>
  }

  let {
    proxyPools,
    healthChecking,
    healthProgress,
    onCreatePool,
    onOpenVercel,
    onOpenCloudflare,
    onOpenDeno,
    onOpenNetlify,
    onHealthCheck,
  }: Props = $props()

  let showRelayMenu = $state(false)
  let relayMenuRef = $state<HTMLDivElement | null>(null)

  // Close the Deploy Relay menu on outside click (upstream parity).
  $effect(() => {
    if (!showRelayMenu || typeof document === 'undefined') return
    const onDown = (e: MouseEvent) => {
      if (relayMenuRef && !relayMenuRef.contains(e.target as Node)) showRelayMenu = false
    }
    document.addEventListener('mousedown', onDown)
    return () => document.removeEventListener('mousedown', onDown)
  })
</script>

    <div class="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
      <div class="min-w-0">
        <h1 class="text-xl font-semibold sm:text-2xl">Proxy Pools</h1>
      </div>

      <!-- Test All, Batch Import and Add Proxy Pool moved into one menu: the
           header held four controls and wrapped on a phone (issue #261). The
           relay deployer keeps its own trigger — it is a separate task with
           its own submenu, not one more verb in this list. -->
      <div class="flex flex-wrap items-center gap-2">

        <div class="relative" bind:this={relayMenuRef}>
          <Button
            size="sm"
            variant="secondary"
            onclick={() => (showRelayMenu = !showRelayMenu)}
          >
            <span class="material-symbols-outlined text-[18px]">rocket_launch</span>
            Deploy Relay
            <span class="material-symbols-outlined ml-1 text-[18px]">
              {showRelayMenu ? 'expand_less' : 'expand_more'}
            </span>
          </Button>

          {#if showRelayMenu}
            <div
              class="absolute left-0 top-full z-50 mt-1 w-48 rounded-lg border border-black/10 bg-white p-1 shadow-sm dark:border-white/10 dark:bg-zinc-900 sm:left-auto sm:right-0"
            >
              <button
                type="button"
                onclick={() => {
                  onOpenCloudflare()
                  showRelayMenu = false
                }}
                class="flex w-full items-center gap-2 rounded-lg px-3 py-2 text-sm text-text-main transition-colors hover:bg-black/5 dark:hover:bg-white/5 cursor-pointer"
              >
                <span class="material-symbols-outlined text-[20px] text-orange-500">cloud</span>
                Cloudflare Relay
              </button>
              <button
                type="button"
                onclick={() => {
                  onOpenVercel()
                  showRelayMenu = false
                }}
                class="flex w-full items-center gap-2 rounded-lg px-3 py-2 text-sm text-text-main transition-colors hover:bg-black/5 dark:hover:bg-white/5 cursor-pointer"
              >
                <span class="material-symbols-outlined text-[20px] text-blue-500">cloud_upload</span>
                Vercel Relay
              </button>
              <button
                type="button"
                onclick={() => {
                  onOpenDeno()
                  showRelayMenu = false
                }}
                class="flex w-full items-center gap-2 rounded-lg px-3 py-2 text-sm text-text-main transition-colors hover:bg-black/5 dark:hover:bg-white/5 cursor-pointer"
              >
                <span class="material-symbols-outlined text-[20px] text-green-500">terminal</span>
                Deno Relay
              </button>
              <button
                type="button"
                onclick={() => {
                  onOpenNetlify()
                  showRelayMenu = false
                }}
                class="flex w-full items-center gap-2 rounded-lg px-3 py-2 text-sm text-text-main transition-colors hover:bg-black/5 dark:hover:bg-white/5 cursor-pointer"
              >
                <span class="material-symbols-outlined text-[20px] text-teal-500">deployed_code</span>
                Netlify Relay
              </button>
            </div>
          {/if}
        </div>

        <Menu label="Proxy pool actions" triggerIcon="menu" minWidth="15rem">
          <MenuItem
            label={healthChecking
              ? `Testing ${healthProgress.current}/${healthProgress.total}`
              : 'Test All'}
            icon={healthChecking ? 'progress_activity' : 'speed'}
            disabled={healthChecking || proxyPools.length === 0}
            onSelect={() => onHealthCheck(true)}
          />

          <div class="my-1 border-t border-border-subtle" role="separator"></div>

          <MenuItem label="Add Proxy Pool" icon="add" onSelect={() => onCreatePool('single')} />
          <MenuItem label="Batch Import" icon="upload" onSelect={() => onCreatePool('bulk')} />
        </Menu>
      </div>
    </div>

