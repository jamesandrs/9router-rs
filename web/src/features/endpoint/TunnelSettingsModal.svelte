<script lang="ts">
  import { showAlertDialog } from '../../shared/lib/alertDialog'
  import { api } from '../../api/client'
  import { copyToClipboard } from '../../shared/lib/clipboard'
  import Toggle from '../../shared/ui/Toggle.svelte'
  import TunnelCloudflareTab from './TunnelCloudflareTab.svelte'
  import {
    AlertCircle,
    Check,
    CloudUpload,
    Copy,
    ExternalLink,
    Eye,
    EyeOff,
    Settings as SettingsIcon,
    Shield,
    X,
  } from 'lucide-svelte'

  interface Props {
    showTunnelSettingsModal: boolean
    tunnelSettingsTab: 'global' | 'cloudflare' | 'tailscale'
    showDisableTunnelModal: boolean
    showDisableTailscaleModal: boolean
    tunnelEnabled: boolean
    tunnelRunning: boolean
    publicUrl: string
    tunnelUrl: string
    localOrigin: string
    tunnelMode: 'quick' | 'named' | 'auto'
    currentTunnelMode: string
    tunnelShortId: string
    tunnelWorkerUrl: string
    tunnelToken: string
    tunnelCustomDomain: string
    tunnelCfApiToken: string
    tunnelCfAccountId: string
    tunnelCfZone: string
    tunnelConfigChanged: boolean
    tailscaleEnabled: boolean
    tailscaleRunning: boolean
    tailscaleUrl: string
    tailscaleInstalled: boolean | null
    tailscaleError: string | null
    tailscaleAuthMode: 'interactive' | 'key'
    tailscaleAuthKey: string
    isTailscaleLoading: boolean
    tailscaleAuthUrl: string
    tunnelDashboardAccess: boolean
    tunnelWatchdogEnabled: boolean
    tailscaleWatchdogEnabled: boolean
    hideUnusedTunnel: boolean
    isTunnelLoading: boolean
    tunnelStarting: boolean
    onStartTunnel: () => void
    onStartTailscale: () => void
    onRefresh?: () => void
  }

  let {
    showTunnelSettingsModal = $bindable(false),
    tunnelSettingsTab = $bindable('cloudflare'),
    showDisableTunnelModal = $bindable(false),
    showDisableTailscaleModal = $bindable(false),
    tunnelEnabled,
    tunnelRunning,
    publicUrl,
    tunnelUrl,
    localOrigin,
    tunnelMode = $bindable('quick'),
    currentTunnelMode,
    tunnelShortId = $bindable(''),
    tunnelWorkerUrl = $bindable(''),
    tunnelToken = $bindable(''),
    tunnelCustomDomain = $bindable(''),
    tunnelCfApiToken = $bindable(''),
    tunnelCfAccountId = $bindable(''),
    tunnelCfZone = $bindable(''),
    tunnelConfigChanged,
    tailscaleEnabled,
    tailscaleRunning,
    tailscaleUrl,
    tailscaleInstalled,
    tailscaleError,
    tailscaleAuthMode = $bindable('interactive'),
    tailscaleAuthKey = $bindable(''),
    isTailscaleLoading,
    tailscaleAuthUrl,
    tunnelDashboardAccess = $bindable(false),
    tunnelWatchdogEnabled = $bindable(true),
    tailscaleWatchdogEnabled = $bindable(true),
    hideUnusedTunnel = $bindable(false),
    isTunnelLoading,
    tunnelStarting,
    onStartTunnel,
    onStartTailscale,
    onRefresh,
  }: Props = $props()

  // Token fields are plain text so the operator can see what they typed — a
  // password field hides typos, and a mistyped token fails at connect time with
  // nothing pointing at the field. Visibility is opt-out per field instead.
  let showTailscaleKey = $state(false)

  let copiedId = $state<string | null>(null)

  function copy(text: string, id: string) {
    copyToClipboard(text)
    copiedId = id
    setTimeout(() => {
      if (copiedId === id) copiedId = null
    }, 2000)
  }

  // Toggle Tunnel Dashboard Access

  async function toggleTunnelDashboardAccess(value: boolean) {
    tunnelDashboardAccess = value
    try {
      await api.updateSettings({ tunnelDashboardAccess: value })
      onRefresh?.()
    } catch (err) {
      tunnelDashboardAccess = !value
      await showAlertDialog(
        `Failed to update tunnelDashboardAccess: ${err instanceof Error ? err.message : String(err)}`
      )
    }
  }

  // Toggle the Cloudflare watchdog. Persisted immediately: the running
  // watchdog reads the setting on its next tick, so the change takes effect
  // without a gateway restart.
  async function toggleTunnelWatchdog(value: boolean) {
    tunnelWatchdogEnabled = value
    try {
      await api.updateSettings({ tunnelWatchdogEnabled: value })
    } catch (err) {
      tunnelWatchdogEnabled = !value
      await showAlertDialog(
        `Failed to update Cloudflare auto-reconnect: ${err instanceof Error ? err.message : String(err)}`
      )
    }
  }

  // Toggle the Tailscale watchdog. A separate setting from the Cloudflare one:
  // an operator may supervise one expose path themselves and want the other
  // looked after, and a single switch would force both on or both off.
  async function toggleTailscaleWatchdog(value: boolean) {
    tailscaleWatchdogEnabled = value
    try {
      await api.updateSettings({ tailscaleWatchdogEnabled: value })
    } catch (err) {
      tailscaleWatchdogEnabled = !value
      await showAlertDialog(
        `Failed to update Tailscale auto-reconnect: ${err instanceof Error ? err.message : String(err)}`
      )
    }
  }

  // Toggle whether an idle expose row disappears. The optimistic flip and the
  // rollback match the watchdog toggles: the switch moves the moment it is
  // pressed, and a failed write puts it back rather than leaving the UI
  // claiming a state the server never stored.
  async function toggleHideUnusedTunnel(value: boolean) {
    hideUnusedTunnel = value
    try {
      await api.updateSettings({ hideUnusedTunnel: value })
      onRefresh?.()
    } catch (err) {
      hideUnusedTunnel = !value
      await showAlertDialog(
        `Failed to update hide unused tunnel: ${err instanceof Error ? err.message : String(err)}`
      )
    }
  }

  // Pick how this machine authenticates to the tailnet. The key is kept when
  // leaving the key mode: it is stored so the gateway can re-authenticate on
  // its own, and clearing it here would discard that for no reason. The enable
  // call decides which path to take from the mode, not from whether the field
  // happens to be empty.
  function selectTailscaleAuthMode(mode: 'interactive' | 'key') {
    tailscaleAuthMode = mode
  }
</script>

<!-- MODAL: Tunnel Settings — one modal, two tabs.
     Cloudflare and Tailscale are the two ways this gateway can be reached
     remotely, and their settings used to live in six separate modals: enable,
     settings, restart-confirm and disable for Cloudflare, plus connect and
     disable for Tailscale. Changing method meant walking through three of them
     in a row, and nothing on screen answered "what is my tunnel running right
     now". One modal with a tab per path puts status, configuration, action and
     recovery side by side, and the restart confirmation is inline rather than a
     dialog of its own. -->
{#if showTunnelSettingsModal}
  <!-- Clicking the backdrop closes, which is what every other overlay on this
       dashboard already does. The handler sits on the backdrop rather than the
       panel and compares the event target against itself, so a click that
       starts inside the panel — a Toggle, a select, a drag that ends on the
       backdrop — does not close the modal on its way out. -->
  <div class="fixed inset-0 z-[100] flex items-center justify-center p-4">
    <div
      class="absolute inset-0 bg-black/75"
      role="presentation"
      onclick={() => (showTunnelSettingsModal = false)}
    ></div>
    <div
      class="relative w-full max-w-lg rounded-[10px] bg-surface border border-border shadow-sm flex flex-col max-h-[90vh]"
      role="dialog"
      aria-modal="true"
      aria-label="Tunnel Settings"
    >
      <!-- Header: title, tabs, close. Fixed so the way out is always reachable. -->
      <div class="p-3.5 pb-0 border-b border-border shrink-0 space-y-3">
        <div class="flex items-center justify-between">
          <h3 class="text-base font-bold text-text-main">Tunnel Settings</h3>
          <button
            type="button"
            onclick={() => (showTunnelSettingsModal = false)}
            class="text-text-muted hover:text-text-main cursor-pointer"
            aria-label="Close tunnel settings"
          >
            <X class="w-4 h-4" />
          </button>
        </div>
        <div class="flex gap-1" role="tablist" aria-label="Expose path">
          <button
            type="button"
            role="tab"
            aria-selected={tunnelSettingsTab === 'global'}
            onclick={() => (tunnelSettingsTab = 'global')}
            class="flex-1 py-2 px-3 rounded-t-lg text-xs font-semibold transition cursor-pointer border-b-2 {tunnelSettingsTab ===
            'global'
              ? 'border-brand-500 text-brand-500'
              : 'border-transparent text-text-muted hover:text-text-main'}"
          >
            <span class="flex items-center justify-center gap-1.5">
              <SettingsIcon class="w-3.5 h-3.5" />
              Global
            </span>
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={tunnelSettingsTab === 'cloudflare'}
            onclick={() => (tunnelSettingsTab = 'cloudflare')}
            class="flex-1 py-2 px-3 rounded-t-lg text-xs font-semibold transition cursor-pointer border-b-2 {tunnelSettingsTab ===
            'cloudflare'
              ? 'border-brand-500 text-brand-500'
              : 'border-transparent text-text-muted hover:text-text-main'}"
          >
            <span class="flex items-center justify-center gap-1.5">
              <CloudUpload class="w-3.5 h-3.5" />
              Cloudflare
            </span>
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={tunnelSettingsTab === 'tailscale'}
            onclick={() => (tunnelSettingsTab = 'tailscale')}
            class="flex-1 py-2 px-3 rounded-t-lg text-xs font-semibold transition cursor-pointer border-b-2 {tunnelSettingsTab ===
            'tailscale'
              ? 'border-indigo-500 text-indigo-400'
              : 'border-transparent text-text-muted hover:text-text-main'}"
          >
            <span class="flex items-center justify-center gap-1.5">
              <Shield class="w-3.5 h-3.5" />
              Tailscale
            </span>
          </button>
        </div>
      </div>

      <!-- Body: scrolls, so a long configuration never pushes the footer away. -->
      <div class="p-3.5 space-y-3 overflow-y-auto flex-1 min-h-0">
        {#if tunnelSettingsTab === 'cloudflare'}
          <TunnelCloudflareTab
            {tunnelEnabled}
            {tunnelRunning}
            {publicUrl}
            {tunnelUrl}
            {localOrigin}
            bind:tunnelMode
            {currentTunnelMode}
            bind:tunnelShortId
            bind:tunnelWorkerUrl
            bind:tunnelToken
            bind:tunnelCustomDomain
            bind:tunnelCfApiToken
            bind:tunnelCfAccountId
            bind:tunnelCfZone
            {tunnelConfigChanged}
          />
        {/if}
        {#if tunnelSettingsTab === 'tailscale'}
          <!-- ── TAILSCALE TAB ──────────────────────────────────────── -->
          <section class="space-y-2">
            <h4 class="text-xs font-semibold text-text-main">Status</h4>
            {#if tailscaleEnabled && tailscaleRunning}
              <div class="rounded-lg border border-indigo-500/25 bg-indigo-500/5 p-3 space-y-2">
                <div class="flex items-center gap-2">
                  <span class="w-1.5 h-1.5 rounded-full bg-success shrink-0"></span>
                  <p class="text-xs font-semibold text-text-main">Funnel connected</p>
                </div>
                <div class="flex items-center gap-2">
                  <code
                    class="flex-1 min-w-0 font-mono text-xs bg-bg border border-border rounded-lg px-3 py-2 text-text-main break-all sm:truncate"
                  >
                    {tailscaleUrl}
                  </code>
                  <button
                    type="button"
                    onclick={() => copy(tailscaleUrl, 'ts_settings_url')}
                    class="p-2 hover:bg-surface-2 rounded-lg text-text-muted hover:text-indigo-400 transition-colors shrink-0 cursor-pointer border border-border"
                    title="Copy Tailscale URL"
                  >
                    {#if copiedId === 'ts_settings_url'}
                      <Check class="w-4 h-4 text-success" />
                    {:else}
                      <Copy class="w-4 h-4" />
                    {/if}
                  </button>
                </div>
              </div>
            {:else if tailscaleInstalled === false}
              <div class="rounded-lg border border-border bg-surface-2/50 p-3 space-y-2">
                <p class="text-xs text-text-muted leading-relaxed">
                  Tailscale CLI is not installed or detected on your system path. Install it to use
                  Funnel.
                </p>
                <div
                  class="p-2 rounded-lg bg-bg border border-border font-mono text-[11px] text-text-main select-all"
                >
                  curl -fsSL https://tailscale.com/install.sh | sh
                </div>
              </div>
            {:else}
              <div class="rounded-lg border border-border bg-surface-2/50 p-3">
                <p class="text-xs text-text-muted">Funnel not connected.</p>
              </div>
            {/if}
            <!-- A failed Connect is reported here, not only on the endpoint row.
                 The operator pressed the button in this modal, so the reason it
                 did not work has to appear where they are looking. -->
            {#if tailscaleError}
              <div
                class="rounded-lg border border-danger/30 bg-danger/10 p-3 flex items-start gap-2"
              >
                <AlertCircle class="w-4 h-4 shrink-0 mt-0.5 text-danger" />
                <p class="text-[11px] text-red-600 dark:text-red-400 leading-relaxed">
                  {tailscaleError}
                </p>
              </div>
            {/if}
          </section>
          <!-- A dropdown, matching the Cloudflare tab's method picker. Two
                 ways in, only one active, and the description of the chosen one
                 sits directly under it.

                 The label is the only heading here, for the same reason as the
                 Cloudflare tab: a section <h4> repeating the same word stacked
                 two titles over one field. -->
          <section class="space-y-3 pt-3 border-t border-border">
            <div class="space-y-1.5">
              <label for="tailscale-auth-mode" class="text-xs font-semibold text-text-main">
                Authentication
              </label>
              <select
                id="tailscale-auth-mode"
                value={tailscaleAuthMode}
                onchange={(e) =>
                  selectTailscaleAuthMode(e.currentTarget.value as 'interactive' | 'key')
                }
                class="w-full text-sm bg-bg border border-border rounded-lg px-3 py-2 text-text-main cursor-pointer focus:outline-none focus:border-indigo-500/50"
              >
                <option value="interactive">Interactive login</option>
                <option value="key">Auth key</option>
              </select>
              <p class="text-[11px] text-text-muted leading-relaxed">
                {#if tailscaleAuthMode === 'interactive'}
                  Opens a Tailscale login page in your browser to authorise this machine. Best for a
                  desktop or a laptop you can reach.
                {:else}
                  Authenticates without a browser. The only option on a headless gateway — a server,
                  a container, or a Pi has nowhere to open a login page.
                {/if}
              </p>
            </div>

            {#if tailscaleAuthMode === 'key'}
              <div class="space-y-1.5">
                <label for="tailscale-auth-key" class="text-xs font-semibold text-text-main">
                  Auth key
                </label>
                <div class="flex items-center gap-2">
                  <input
                    id="tailscale-auth-key"
                    type={showTailscaleKey ? 'text' : 'password'}
                    bind:value={tailscaleAuthKey}
                    placeholder="tskey-auth-..."
                    autocomplete="off"
                    class="flex-1 min-w-0 font-mono text-xs bg-bg border border-border rounded-lg px-3 py-2 text-text-main placeholder:text-text-subtle focus:outline-none focus:border-indigo-500/50"
                  />
                  <button
                    type="button"
                    onclick={() => (showTailscaleKey = !showTailscaleKey)}
                    class="p-2 hover:bg-surface-2 rounded-lg text-text-muted hover:text-indigo-400 transition-colors shrink-0 cursor-pointer border border-border"
                    title={showTailscaleKey ? 'Hide key' : 'Show key'}
                    aria-label={
                      showTailscaleKey ? 'Hide Tailscale auth key' : 'Show Tailscale auth key'
                    }
                  >
                    {#if showTailscaleKey}
                      <EyeOff class="w-4 h-4" />
                    {:else}
                      <Eye class="w-4 h-4" />
                    {/if}
                  </button>
                </div>
                <p class="text-[11px] text-text-subtle leading-relaxed">
                  From the Tailscale admin console → Settings → Keys. Stored once the connection
                  succeeds, so the gateway can re-authenticate on its own if the key expires.
                </p>
              </div>
            {/if}
            <!-- Login in progress. The endpoint card also carries a Login
                 button, but it is behind the modal — an operator who pressed
                 Connect here would see the modal close and have no way to
                 reach the URL the gateway is waiting on. -->
            {#if isTailscaleLoading && tailscaleAuthUrl}
              <div class="rounded-lg border border-indigo-500/25 bg-indigo-500/5 p-3 space-y-2">
                <p class="text-xs font-semibold text-text-main">Login required</p>
                <p class="text-[11px] text-text-muted leading-relaxed">
                  Open the Tailscale login page to authorise this machine, then come back — the
                  connection continues on its own.
                </p>
                <button
                  type="button"
                  onclick={() => window.open(tailscaleAuthUrl, '_blank')}
                  class="w-full py-2 px-3.5 rounded-lg bg-indigo-600 hover:bg-indigo-700 text-white font-semibold text-xs transition cursor-pointer flex items-center justify-center gap-1.5"
                >
                  <ExternalLink class="w-3.5 h-3.5" />
                  Open login page
                </button>
              </div>
            {/if}
          </section>
        {/if}
        {#if tunnelSettingsTab === 'global'}
          <section class="space-y-3">
            <div class="space-y-0.5">
              <h4 class="text-xs font-semibold text-text-main">Cloudflare behaviour</h4>
              <p class="text-[11px] text-text-muted leading-relaxed">
                Rebuild the Cloudflare tunnel after a network change, a wake from sleep, or an
                unexpected exit.
              </p>
            </div>
            <div class="flex items-center justify-between gap-3">
              <p class="text-xs text-text-main">Restart tunnel if it drops</p>
              <Toggle
                checked={tunnelWatchdogEnabled}
                label="Restart Cloudflare tunnel if it drops"
                onChange={toggleTunnelWatchdog}
              />
            </div>
          </section>

          <section class="space-y-3 pt-3 border-t border-border">
            <div class="space-y-0.5">
              <h4 class="text-xs font-semibold text-text-main">Tailscale behaviour</h4>
              <p class="text-[11px] text-text-muted leading-relaxed">
                Re-establish the funnel after a network change or a wake from sleep. The Tailscale
                daemon itself is left alone — it reconnects on its own and restarting it would
                discard your login.
              </p>
            </div>
            <div class="flex items-center justify-between gap-3">
              <p class="text-xs text-text-main">Restore funnel if it drops</p>
              <Toggle
                checked={tailscaleWatchdogEnabled}
                label="Restore Tailscale funnel if it drops"
                onChange={toggleTailscaleWatchdog}
              />
            </div>
          </section>

          <section class="space-y-3 pt-3 border-t border-border">
            <div class="space-y-0.5">
              <h4 class="text-xs font-semibold text-text-main">Dashboard access</h4>
              <p class="text-[11px] text-text-muted leading-relaxed">
                When enabled, the dashboard can be reached through whichever tunnel is running. A
                login is still required — the tunnel decides who can reach the door, not who gets
                in.
              </p>
            </div>
            <div class="flex items-center justify-between gap-3">
              <p class="text-xs text-text-main">Allow dashboard access via tunnel</p>
              <Toggle
                checked={tunnelDashboardAccess}
                label="Allow dashboard access via tunnel"
                onChange={toggleTunnelDashboardAccess}
              />
            </div>
          </section>
          <section class="space-y-3 pt-3 border-t border-border">
            <div class="space-y-0.5">
              <h4 class="text-xs font-semibold text-text-main">Visibility</h4>
              <p class="text-[11px] text-text-muted leading-relaxed">
                Hide the Tunnel and Tailscale rows while neither is running. They come back the
                moment one is enabled — this tidies the card, it does not remove the controls.
              </p>
            </div>
            <div class="flex items-center justify-between gap-3">
              <p class="text-xs text-text-main">Hide unused tunnel rows</p>
              <Toggle
                checked={hideUnusedTunnel}
                label="Hide unused tunnel rows"
                onChange={toggleHideUnusedTunnel}
              />
            </div>
          </section>
        {/if}
      </div>

      <!-- Footer: the primary action for the active tab, plus close. Fixed so
           the action is reachable without scrolling back up. -->
      <div class="p-3.5 pt-3 border-t border-border shrink-0">
        {#if tunnelSettingsTab === 'global'}
          <!-- Global has no primary action of its own: every switch on it saves
               the moment it is flipped, so a footer button would only close the
               modal. Close is already in the header, one row up. -->
          <p class="text-[11px] text-text-muted text-center leading-relaxed">
            Changes save as you make them.
          </p>
        {:else if tunnelSettingsTab === 'cloudflare'}
          {#if tunnelEnabled}
            <!-- Both actions on a running tunnel sit side by side. Restart is
                 always enabled: restarting is itself a reason to press it, and
                 an operator with a slow or flaky tunnel has no change to make
                 and no other way to ask for a clean connector. The button only
                 disables while a restart is already in flight, which is a
                 different thing — that one prevents a double teardown. -->
            <div class="flex gap-2">
              <button
                type="button"
                onclick={onStartTunnel}
                disabled={isTunnelLoading || tunnelStarting}
                class="flex-1 py-2 px-3.5 rounded-lg bg-brand-500 hover:bg-brand-600 text-white font-semibold text-xs transition cursor-pointer shadow-sm disabled:opacity-50 disabled:cursor-not-allowed"
              >
                {isTunnelLoading ? 'Restarting…' : 'Restart'}
              </button>
              <button
                type="button"
                onclick={() => {
                  showTunnelSettingsModal = false
                  showDisableTunnelModal = true
                }}
                class="flex-1 py-2 px-3.5 rounded-lg bg-danger hover:bg-danger/90 text-white font-semibold text-xs transition cursor-pointer"
              >
                Disable
              </button>
            </div>
          {:else}
            <button
              type="button"
              onclick={onStartTunnel}
              disabled={isTunnelLoading || tunnelStarting}
              class="w-full py-2 px-3.5 rounded-lg bg-brand-500 hover:bg-brand-600 text-white font-semibold text-xs transition cursor-pointer shadow-sm disabled:opacity-50 disabled:cursor-not-allowed"
            >
              {isTunnelLoading ? 'Starting…' : 'Start Tunnel'}
            </button>
          {/if}
        {:else if tailscaleEnabled}
          <button
            type="button"
            onclick={() => {
              showTunnelSettingsModal = false
              showDisableTailscaleModal = true
            }}
            class="w-full py-2 px-3.5 rounded-lg bg-danger hover:bg-danger/90 text-white font-semibold text-xs transition cursor-pointer"
          >
            Disable Tailscale
          </button>
        {:else}
          <!-- Calls startTailscale directly rather than opening the old
               connect modal. That modal's Connect button was gated on
               tailscaleInstalled, which is null until a check has run — so the
               modal opened with its explanatory text and no way to proceed.
               startTailscale is what the endpoint row already uses, and it
               handles the not-installed and needs-login cases itself. -->
          <button
            type="button"
            onclick={onStartTailscale}
            disabled={isTailscaleLoading}
            class="w-full py-2 px-3.5 rounded-lg bg-indigo-600 hover:bg-indigo-700 text-white font-semibold text-xs transition cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
          >
            {isTailscaleLoading ? 'Connecting…' : 'Connect Tailscale'}
          </button>
        {/if}
      </div>
    </div>
  </div>
{/if}
