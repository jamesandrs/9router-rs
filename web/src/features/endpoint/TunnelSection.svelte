<script lang="ts">
  import { showAlertDialog } from '../../shared/lib/alertDialog'
  import { onMount } from 'svelte'
  import { api, ApiError, type Settings, type TunnelStatusResponse } from '../../api/client'
  import type { ActiveTab } from '../../shared/lib/router'
  import { copyToClipboard } from '../../shared/lib/clipboard'
  import Menu from '../../shared/ui/Menu.svelte'
  import MenuItem from '../../shared/ui/MenuItem.svelte'
  import EndpointUrlRow from './EndpointUrlRow.svelte'
  import TunnelDisableModals from './TunnelDisableModals.svelte'
  import TunnelSettingsModal from './TunnelSettingsModal.svelte'
  import TunnelWarnings from './TunnelWarnings.svelte'
  import {
    clientPingUrl,
    tunnelConfigChangedFor,
    tunnelConnectingLabelFor,
    tunnelRotationFor,
  } from './tunnelStatus'
  import { AlertCircle, Loader2 } from 'lucide-svelte'

  interface Props {
    settings?: Settings
    requireApiKey?: boolean
    requireLogin: boolean
    hasPassword: boolean
    navigate?: (tab: ActiveTab) => void
    onRefresh?: () => void
    settingsRequest: number
    localOrigin: string
  }

  let {
    settings,
    requireApiKey = $bindable(false),
    requireLogin,
    hasPassword,
    navigate,
    onRefresh,
    settingsRequest,
    localOrigin,
  }: Props = $props()

  let tunnelDashboardAccess = $state(false)

  let showTunnelUrl = $state(false)
  let showTailscaleUrl = $state(false)

  // Tunnel state
  let tunnelEnabled = $state(false)
  let tunnelRunning = $state(false)
  let tunnelReachable = $state(false)
  // A start is running server-side (up to 90s). Any Start/Restart press while
  // this is true is rejected with 409, so the controls are disabled instead.
  let tunnelStarting = $state(false)
  let tunnelEverReachable = $state(false)
  let tunnelMissCount = 0
  let tunnelUrl = $state('')
  let publicUrl = $state('')
  // Rotation record. The gateway keeps the address the tunnel served before the
  // current one, so this survives a page refresh — an operator who reloads
  // still learns that the URL they handed out has changed.
  let tunnelPreviousUrl = $state('')
  let tunnelRotatedAt = $state('')
  let tunnelConnectionState = $state('')
  let isTunnelLoading = $state(false)
  let tunnelStatusText = $state('')
  let tunnelError = $state<string | null>(null)
  // One modal carries both expose paths, so there is a single visibility flag
  // and a tab selector. The six modals this replaced — enable, settings,
  // restart-confirm and disable for Cloudflare, plus connect and disable for
  // Tailscale — each needed their own flag, and the operator had to remember
  // which one held what.
  let showTunnelSettingsModal = $state(false)
  let tunnelSettingsTab = $state<'global' | 'cloudflare' | 'tailscale'>('cloudflare')
  // Confirmation dialogs stay separate: they interrupt a decision the operator
  // has already made, which is a different job from configuring the tunnel.
  let showDisableTunnelModal = $state(false)
  let showDisableTailscaleModal = $state(false)

  // Tunnel customization. Quick tunnel is the default and needs nothing; the
  // named mode is opt-in because it requires a Cloudflare token the operator
  // has to create first.
  let tunnelMode = $state<'quick' | 'named' | 'auto'>('quick')
  // The method the gateway reports as active. Kept apart from tunnelMode,
  // which is the modal's selection: the two differ the moment the operator
  // opens the switch dialog, and the confirmation must name the running one.
  let currentTunnelMode = $state('quick')
  // The configuration the running tunnel was started with. Start compares the
  // form against this snapshot: a tunnel that is already up and unchanged is
  // left alone, and one whose settings differ is rebuilt. Without the snapshot
  // every Start press would either silently no-op or tear down a healthy
  // tunnel for no reason.
  let activeTunnelConfig = $state<{
    mode: string
    shortId: string
    customDomain: string
    token: string
  } | null>(null)
  let tunnelShortId = $state('')
  let tunnelToken = $state('')
  let tunnelCustomDomain = $state('')
  // Auto mode lets the gateway create the tunnel and its DNS record from a
  // Cloudflare API token, so there is no manual dashboard step to remember.
  let tunnelCfApiToken = $state('')
  let tunnelCfAccountId = $state('')
  let tunnelCfZone = $state('')

  // Watchdog + mapping service. The watchdog is on by default because a
  // tunnel that dies silently is worse than one that restarts itself; the
  // worker URL is blank by default, which means "use the built-in service".
  let tunnelWatchdogEnabled = $state(true)
  let tailscaleWatchdogEnabled = $state(true)
  // Hiding an unused row is the opposite default: an operator who never touched
  // the setting must still see both rows, because a row that is not there
  // cannot be turned on. Absent therefore means off, not on.
  let hideUnusedTunnel = $state(false)
  let tunnelWorkerUrl = $state('')

  // Tailscale state

  let tailscaleEnabled = $state(false)
  let tailscaleRunning = $state(false)
  let tailscaleReachable = $state(false)
  let tailscaleEverReachable = $state(false)
  let tailscaleMissCount = 0
  let tailscaleUrl = $state('')
  let isTailscaleLoading = $state(false)
  let tailscaleStatusText = $state('')
  let tailscaleAuthUrl = $state('')
  let tailscaleError = $state<string | null>(null)
  // Auth key for a headless node. Left empty, the enable falls back to the
  // interactive browser login, which is the right default on a desktop and
  // impossible on a server.
  let tailscaleAuthKey = $state('')
  // Which way in the operator picked. Defaults to interactive because that is
  // what a desktop user expects, and the key path is the one that needs
  // explaining.
  let tailscaleAuthMode = $state<'interactive' | 'key'>('interactive')
  let tailscaleInstalled = $state<boolean | null>(null)

  // A row counts as in use while it is actually running, not merely while it is
  // switched on in settings. `enabled` only records that the operator asked for
  // it once — a Cloudflare tunnel that is enabled but has no connector is not
  // serving anything, and hiding it is the whole point of the switch. Tailscale
  // is the exception in practice: its funnel is what reconnects, so a row that
  // is enabled but momentarily down still belongs on screen.
  let showTunnelRow = $derived(!hideUnusedTunnel || tunnelRunning)
  let showTailscaleRow = $derived(!hideUnusedTunnel || tailscaleEnabled)

  function markReachable(ok: boolean, kind: 'tunnel' | 'tailscale') {
    // Debounce reachable=false: the server may briefly return false during a
    // background refresh, so only flip after 5 consecutive misses (upstream).
    if (kind === 'tunnel') {
      if (ok) {
        tunnelMissCount = 0
        tunnelReachable = true
        tunnelEverReachable = true
      } else if (++tunnelMissCount >= 5) {
        tunnelReachable = false
      }
    } else {
      if (ok) {
        tailscaleMissCount = 0
        tailscaleReachable = true
        tailscaleEverReachable = true
      } else if (++tailscaleMissCount >= 5) {
        tailscaleReachable = false
      }
    }
  }

  function applyTunnelStatus(status: TunnelStatusResponse) {
    if (status.tunnel) {
      tunnelEnabled = !!(status.tunnel.settingsEnabled ?? status.tunnel.enabled)
      tunnelRunning = !!status.tunnel.running
      tunnelUrl = status.tunnel.tunnelUrl || ''
      publicUrl = status.tunnel.publicUrl || ''
      tunnelPreviousUrl = status.tunnel.previousUrl || ''
      tunnelRotatedAt = status.tunnel.rotatedAt || ''
      tunnelConnectionState = status.tunnel.state || ''
      tunnelStarting = !!status.tunnel.reconnecting
      currentTunnelMode = status.tunnel.mode || 'quick'
      // Seed the mapping-service field with what the gateway is actually using.
      // An empty field reads as "nothing configured", which sends the operator
      // looking for a default they cannot see — and the placeholder alone does
      // not tell them whether the running tunnel is on the default service or
      // one they set earlier.
      if (status.tunnel.workerUrl) {
        tunnelWorkerUrl = status.tunnel.workerUrl
      }
      // Seed the comparison snapshot from what the gateway reports as running.
      // Without this a page refresh would lose the record and the next Start
      // press could not tell an unchanged form from a real change.
      if (tunnelRunning) {
        // Populate the form itself, not only the comparison snapshot. The
        // gateway knows the shortId and hostname it is running with; leaving
        // the inputs empty made an operator reopening the modal see blank
        // fields next to a connected tunnel, with no way to tell what it was
        // started with.
        if (status.tunnel.shortId) {
          tunnelShortId = status.tunnel.shortId
        }
        if (status.tunnel.customDomain) {
          tunnelCustomDomain = status.tunnel.customDomain
        }
        // The stored credentials are repopulated too. They are persisted so a
        // restored configuration works without being set up again, and the
        // operator needs to see what is actually stored before restarting a
        // tunnel — blank fields next to a connected tunnel read as "nothing
        // saved", which is the opposite of the truth.
        if (status.tunnel.token) {
          tunnelToken = status.tunnel.token
        }
        if (status.tunnel.cfApiToken) {
          tunnelCfApiToken = status.tunnel.cfApiToken
        }
        activeTunnelConfig = {
          mode: currentTunnelMode,
          shortId: status.tunnel.shortId || '',
          customDomain: status.tunnel.customDomain || '',
          token: '',
        }
        // The token is never echoed back by the API, so a named tunnel's token
        // cannot be compared. Treat it as matching: the operator re-typing the
        // same token is the common case, and a rotated one is caught by the
        // backend rejecting it.
        if (currentTunnelMode === 'named' && tunnelToken.trim()) {
          activeTunnelConfig.token = tunnelToken.trim()
        }
      } else {
        activeTunnelConfig = null
      }
    }
    if (status.tailscale) {
      tailscaleEnabled = !!(status.tailscale.settingsEnabled ?? status.tailscale.enabled)
      tailscaleRunning = !!status.tailscale.running
      tailscaleUrl = status.tailscale.tunnelUrl || ''
      // A stored key means the gateway can re-authenticate on its own, so the
      // dropdown should reflect that rather than defaulting to the interactive
      // path the operator already moved past.
      if (status.tailscale.authKey) {
        tailscaleAuthKey = status.tailscale.authKey
        tailscaleAuthMode = 'key'
      }
    }
  }

  let copiedId = $state<string | null>(null)

  function copy(text: string, id: string) {
    copyToClipboard(text)
    copiedId = id
    setTimeout(() => {
      if (copiedId === id) copiedId = null
    }, 2000)
  }

  async function loadTunnelState() {
    try {
      const [settingsRes, tunnelRes] = await Promise.all([
        api.getSettings().catch(() => null),
        api.getTunnelStatus().catch(() => null),
      ])
      if (settingsRes) {
        tunnelDashboardAccess = !!settingsRes.tunnelDashboardAccess
        tunnelWatchdogEnabled = settingsRes.tunnelWatchdogEnabled !== false
        tailscaleWatchdogEnabled = settingsRes.tailscaleWatchdogEnabled !== false
        hideUnusedTunnel = settingsRes.hideUnusedTunnel === true
        tunnelWorkerUrl = settingsRes.tunnelWorkerUrl || ''
      }
      if (tunnelRes) applyTunnelStatus(tunnelRes)
    } catch {
      // silent
    }
  }

  $effect(() => {
    if (!settings) return
    tunnelDashboardAccess = !!settings.tunnelDashboardAccess
    if (typeof settings.tunnelWatchdogEnabled === 'boolean') {
      tunnelWatchdogEnabled = settings.tunnelWatchdogEnabled
    }
    if (typeof settings.tailscaleWatchdogEnabled === 'boolean') {
      tailscaleWatchdogEnabled = settings.tailscaleWatchdogEnabled
    }
    hideUnusedTunnel = settings.hideUnusedTunnel === true
  })

  let lastSettingsRequest = 0
  $effect(() => {
    const request = settingsRequest
    if (request === lastSettingsRequest) return
    lastSettingsRequest = request
    openTunnelSettings('global')
  })

  onMount(() => {
    loadTunnelState()
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return
      if (showTunnelSettingsModal) showTunnelSettingsModal = false
      else if (showDisableTunnelModal) showDisableTunnelModal = false
      else if (showDisableTailscaleModal) showDisableTailscaleModal = false
    }
    window.addEventListener('keydown', onKey)
    const statusTimer = setInterval(async () => {
      if (typeof document !== 'undefined' && document.hidden) return
      const tunnelHealthy = !tunnelEnabled || tunnelReachable
      const tsHealthy = !tailscaleEnabled || tailscaleReachable
      if (tunnelHealthy && tsHealthy) return
      try {
        const res = await api.getTunnelStatus()
        if (res) applyTunnelStatus(res)
      } catch {}
    }, 5000)
    const pingTimer = setInterval(async () => {
      if (typeof document !== 'undefined' && document.hidden) return
      if (tunnelEnabled && (tunnelUrl || publicUrl)) {
        const direct = tunnelUrl ? clientPingUrl(tunnelUrl) : Promise.resolve(false)
        const pub = publicUrl ? clientPingUrl(publicUrl) : Promise.resolve(false)
        markReachable((await direct) || (await pub), 'tunnel')
      }
      if (tailscaleEnabled && tailscaleUrl) {
        markReachable(await clientPingUrl(tailscaleUrl), 'tailscale')
      }
    }, 10000)
    return () => {
      clearInterval(statusTimer)
      clearInterval(pingTimer)
      window.removeEventListener('keydown', onKey)
    }
  })

  async function toggleRequireApiKey(value: boolean) {
    requireApiKey = value
    try {
      await api.updateSettings({ requireApiKey: value })
      onRefresh?.()
    } catch (err) {
      requireApiKey = !value
      await showAlertDialog(
        `Failed to update requireApiKey: ${err instanceof Error ? err.message : String(err)}`
      )
    }
  }

  // Human-readable name of the method currently in use, for the switch
  // confirmation. Derived from the last status response rather than from the
  // modal's own selection, so the warning describes what is actually
  // connected rather than what the operator is about to pick.

  let tunnelRotation = $derived(tunnelRotationFor(tunnelPreviousUrl, tunnelUrl, tunnelRotatedAt))
  let tunnelConnectingLabel = $derived(
    tunnelConnectingLabelFor(
      tunnelStarting,
      tunnelEverReachable,
      tunnelConnectionState,
      tunnelRunning
    )
  )
  let tunnelConfigChanged = $derived(
    tunnelConfigChangedFor(
      activeTunnelConfig,
      tunnelEnabled,
      tunnelMode,
      tunnelShortId,
      tunnelCustomDomain,
      tunnelToken
    )
  )

  // Open the settings modal on a given tab. Both entry points — the gear on the
  // endpoint card and the Enable button on the tunnel row — land on the same
  // modal, so there is no origin to remember and no way to get lost.
  function openTunnelSettings(tab: 'global' | 'cloudflare' | 'tailscale' = 'cloudflare') {
    tunnelSettingsTab = tab
    showTunnelSettingsModal = true
  }

  // Security gate: block remote exposure while dashboard uses default
  // password or login is off (upstream isLoginUnsafe).
  let isLoginUnsafe = $derived(!requireLogin || !hasPassword)
  let unsafeReason = $derived(
    !requireLogin
      ? 'Enable "Require login" and set a custom password before activating the tunnel.'
      : 'Change the default dashboard password before activating the tunnel.'
  )

  // Start Cloudflare Tunnel. The confirmation for a restart lives inline in the
  // settings modal rather than in a dialog of its own: the operator is already
  // looking at the change they made, so a second modal only adds a layer
  // between them and the button they need.
  async function doStartTunnel() {
    // A second press during the up-to-90-second URL wait is rejected by the
    // backend with 409, but each attempt still races for the spawn slot and a
    // click storm is what earns a Cloudflare 429. Guard it here too.
    if (isTunnelLoading || tunnelStarting) return
    isTunnelLoading = true
    tunnelStatusText = 'Creating tunnel...'
    tunnelError = null

    try {
      const res = await api.enableTunnel({
        // shortId is quick-tunnel only: it feeds the mapping service's stable
        // alias. A named or auto-provisioned tunnel has a fixed hostname of the
        // operator's own, so sending a shortId would be meaningless — and the
        // backend would fall back to it if the field were left populated from
        // an earlier quick-tunnel attempt.
        shortId: tunnelMode === 'quick' ? tunnelShortId.trim() || undefined : undefined,
        token: tunnelMode === 'named' ? tunnelToken.trim() || undefined : undefined,
        customDomain: tunnelMode !== 'quick' ? tunnelCustomDomain.trim() || undefined : undefined,
        cfApiToken: tunnelMode === 'auto' ? tunnelCfApiToken.trim() || undefined : undefined,
        cfAccountId: tunnelMode === 'auto' ? tunnelCfAccountId.trim() || undefined : undefined,
        cfZone: tunnelMode === 'auto' ? tunnelCfZone.trim() || undefined : undefined,
      })
      if (res.error) {
        tunnelError = res.error
        return
      }
      if (res.tunnelUrl) {
        tunnelStarting = false
        tunnelUrl = res.tunnelUrl
        publicUrl = res.publicUrl || ''
        tunnelEnabled = true
        tunnelRunning = true
        // Snapshot what the tunnel is now running with, so the next Start
        // press can tell an unchanged form from a real change.
        activeTunnelConfig = {
          mode: res.mode || tunnelMode,
          shortId: res.shortId || (tunnelMode === 'quick' ? tunnelShortId.trim() : ''),
          customDomain: tunnelMode === 'quick' ? '' : tunnelCustomDomain.trim(),
          token: tunnelMode === 'named' ? tunnelToken.trim() : '',
        }
        currentTunnelMode = res.mode || tunnelMode
        // Probe both URLs immediately rather than waiting for the 10-second
        // browser ping. The tunnel is up and the operator is looking at the row;
        // making them wait ten seconds to find out whether it answers is a gap
        // the interval alone cannot close.
        const cfUrl = res.publicUrl || res.tunnelUrl
        if (cfUrl) {
          markReachable(await clientPingUrl(cfUrl), 'tunnel')
        }
      }
    } catch (err) {
      if (err instanceof ApiError && err.status === 409) {
        // A start is already running server-side. Not an error to shout
        // about: mark it and let the status poll report the outcome.
        tunnelStarting = true
      } else {
        tunnelError = err instanceof Error ? err.message : String(err)
      }
    } finally {
      isTunnelLoading = false
      tunnelStatusText = ''
    }
  }

  // Disable Cloudflare Tunnel
  async function stopTunnel() {
    showDisableTunnelModal = false
    isTunnelLoading = true
    try {
      await api.disableTunnel()
      tunnelEnabled = false
      tunnelRunning = false
      tunnelUrl = ''
      publicUrl = ''
      // Nothing is running, so there is no configuration to compare against.
      activeTunnelConfig = null
    } catch (err) {
      tunnelError = err instanceof Error ? err.message : String(err)
    } finally {
      isTunnelLoading = false
    }
  }

  // Tailscale handlers
  async function handleTailscaleClick() {
    if (isLoginUnsafe) {
      tailscaleError = `Security required: ${unsafeReason}`
      return
    }
    tailscaleError = null
    try {
      const check = await api.checkTailscale()
      tailscaleInstalled = !!check.installed
    } catch {
      // A failed check is not fatal: startTailscale reports the real reason
      // from the enable call, which is more specific than "could not check".
      tailscaleInstalled = null
    }
    startTailscale()
  }

  async function startTailscale() {
    // The settings modal stays open. It is where the operator pressed Connect,
    // and the interactive login needs a button they can reach — closing it
    // would leave the login URL only on the endpoint card, behind the overlay
    // they just dismissed.
    isTailscaleLoading = true
    tailscaleStatusText = 'Connecting to Tailscale...'
    tailscaleError = null

    try {
      const res = await api.enableTailscale({
        authKey: tailscaleAuthMode === 'key' ? tailscaleAuthKey.trim() || undefined : undefined,
      })
      if (res.error) {
        tailscaleError = res.error
        return
      }
      if (res.needsLogin && res.authUrl) {
        tailscaleAuthUrl = res.authUrl
        tailscaleStatusText = 'Login required'
        return
      }
      if (res.tunnelUrl) {
        tailscaleUrl = res.tunnelUrl
        tailscaleEnabled = true
        tailscaleRunning = true
        tailscaleAuthUrl = ''
        // Probe the new URL immediately. The browser ping runs on a 10-second
        // interval, so without this the row sits on "checking..." for up to ten
        // seconds after a connection that already succeeded — the operator has
        // a URL in hand and no confirmation it works.
        markReachable(await clientPingUrl(res.tunnelUrl), 'tailscale')
      }
    } catch (err) {
      tailscaleError = err instanceof Error ? err.message : String(err)
    } finally {
      isTailscaleLoading = false
      tailscaleStatusText = ''
    }
  }

  async function stopTailscale() {
    showDisableTailscaleModal = false
    isTailscaleLoading = true
    try {
      await api.disableTailscale()
      tailscaleEnabled = false
      tailscaleRunning = false
      tailscaleUrl = ''
    } catch (err) {
      tailscaleError = err instanceof Error ? err.message : String(err)
    } finally {
      isTailscaleLoading = false
    }
  }

  // maskUrl hides the whole URL, not part of it.
  //
  // The previous mask kept the scheme and the host's first label visible so an
  // operator could tell which endpoint a row was. That is a real need, but it
  // was being served by the wrong control: the label above the row already
  // names the endpoint, and the reveal toggle is one click away. What the
  // partial mask actually did was leak the hostname — the one part of a tunnel
  // URL that is not already on screen — to anyone reading over a shoulder.
  //
  // So it is all or nothing: a fixed-width run of bullets that does not vary
  // with the URL's length, because a mask whose length tracks the thing it hides
  // tells the reader how long the hidden value is.
</script>

{#snippet tunnelStatus()}
  {#if isTunnelLoading}
    <Loader2 class="w-3.5 h-3.5 animate-spin text-brand-500" />
    <span class="truncate">{tunnelStatusText || 'Creating tunnel...'}</span>
  {:else if tunnelError}
    <AlertCircle class="w-3.5 h-3.5 shrink-0 text-danger" />
    <span class="truncate">{tunnelError}</span>
  {:else if tunnelEnabled}
    <Loader2 class="w-3.5 h-3.5 animate-spin text-amber-500" />
    <span class="truncate">{tunnelConnectingLabel}</span>
  {:else}
    <span>Not connected</span>
  {/if}
{/snippet}

{#snippet tailscaleStatus()}
  {#if isTailscaleLoading}
    <Loader2 class="w-3.5 h-3.5 animate-spin text-indigo-400" />
    <span class="truncate">{tailscaleStatusText || 'Connecting...'}</span>
  {:else if tailscaleError}
    <AlertCircle class="w-3.5 h-3.5 shrink-0 text-danger" />
    <span class="truncate">{tailscaleError}</span>
  {:else if tailscaleEnabled}
    <Loader2 class="w-3.5 h-3.5 animate-spin text-amber-500" />
    <span class="truncate">
      {tailscaleEverReachable ? 'Tailscale reconnecting...' : 'Tailscale checking...'}
    </span>
  {:else}
    <span>Not connected</span>
  {/if}
{/snippet}

{#if showTunnelRow}
  <EndpointUrlRow
    label="Tunnel"
    active={tunnelRunning && !!tunnelUrl}
    menuLabel="Tunnel actions"
    urlValue={publicUrl || tunnelUrl}
    revealed={showTunnelUrl}
    menu={tunnelMenu}
    status={tunnelStatus}
  />
  {#if tunnelRotation}
    <div class="rounded-lg border border-warning/30 bg-warning/10 p-2.5 space-y-1.5">
      <p class="text-xs font-semibold text-text-main">Tunnel URL changed</p>
      <p class="text-[11px] text-text-muted leading-relaxed">
        The tunnel reconnected and now serves a new address
        {tunnelRotation.when ? ` (${tunnelRotation.when})` : ''}. Anything still pointed at
        <span class="font-mono break-all">{tunnelRotation.previous}</span> will fail until it is
        updated. The stable URL above keeps working.
      </p>
    </div>
  {/if}
{/if}

{#if showTailscaleRow}
  <EndpointUrlRow
    label="Tailscale"
    labelClass="text-indigo-400"
    active={tailscaleRunning && !!tailscaleUrl}
    menuLabel="Tailscale actions"
    urlValue={tailscaleUrl}
    revealed={showTailscaleUrl}
    menu={tailscaleMenu}
    status={tailscaleStatus}
  />
{/if}

<TunnelWarnings
  {isLoginUnsafe}
  {unsafeReason}
  {tunnelEnabled}
  {tailscaleEnabled}
  {requireApiKey}
  {requireLogin}
  {navigate}
  onEnableApiKey={() => toggleRequireApiKey(true)}
/>
{#snippet tunnelMenu()}
  <Menu label="Tunnel actions" hideLabel iconOnly align="right" minWidth="12rem">
    {#if tunnelEnabled && tunnelUrl}
      <MenuItem
        label={showTunnelUrl ? 'Hide URL' : 'Show URL'}
        icon={showTunnelUrl ? 'visibility_off' : 'visibility'}
        checkbox
        pressed={showTunnelUrl}
        onSelect={() => (showTunnelUrl = !showTunnelUrl)}
      />
      <MenuItem
        label="Copy URL"
        icon="content_copy"
        onSelect={() => copy(`${publicUrl || tunnelUrl}/v1`, 'tunnel_url')}
      />
    {/if}
    {#if tunnelEnabled}
      <!-- Always enabled. It used to be gated on tunnelConfigChanged, on the
           theory that a restart with nothing to apply would tear down a healthy
           tunnel for no reason. But restarting is itself a reason: an operator
           whose tunnel is answering slowly, or who just wants a clean connector,
           has no change to make and no way to say so. The gate turned a
           legitimate action into a dead menu item labelled "no changes". -->
      <MenuItem
        label="Restart"
        icon="restart_alt"
        disabled={isTunnelLoading || tunnelStarting}
        onSelect={doStartTunnel}
      />
      <MenuItem label="Settings" icon="tune" onSelect={() => openTunnelSettings('cloudflare')} />
      <div class="my-1 border-t border-border-subtle" role="separator"></div>
      <MenuItem
        label="Disable"
        icon="power_settings_new"
        danger
        onSelect={() => (showDisableTunnelModal = true)}
      />
    {:else}
      <MenuItem
        label="Enable"
        icon="shield"
        disabled={isTunnelLoading || tunnelStarting}
        onSelect={doStartTunnel}
      />
    {/if}
  </Menu>
{/snippet}

{#snippet tailscaleMenu()}
  <Menu label="Tailscale actions" hideLabel iconOnly align="right" minWidth="12rem">
    {#if tailscaleEnabled && tailscaleUrl}
      <MenuItem
        label={showTailscaleUrl ? 'Hide URL' : 'Show URL'}
        icon={showTailscaleUrl ? 'visibility_off' : 'visibility'}
        checkbox
        pressed={showTailscaleUrl}
        onSelect={() => (showTailscaleUrl = !showTailscaleUrl)}
      />
      <MenuItem
        label="Copy URL"
        icon="content_copy"
        onSelect={() => copy(`${tailscaleUrl}/v1`, 'ts_url')}
      />
    {/if}
    {#if tailscaleEnabled}
      <MenuItem label="Restart" icon="restart_alt" onSelect={startTailscale} />
      <MenuItem label="Settings" icon="tune" onSelect={() => openTunnelSettings('tailscale')} />
      <div class="my-1 border-t border-border-subtle" role="separator"></div>
      <MenuItem
        label="Disable"
        icon="power_settings_new"
        danger
        onSelect={() => (showDisableTailscaleModal = true)}
      />
    {:else}
      <MenuItem label="Enable" icon="shield" onSelect={handleTailscaleClick} />
    {/if}
  </Menu>
{/snippet}

<TunnelSettingsModal
  bind:showTunnelSettingsModal
  bind:tunnelSettingsTab
  bind:showDisableTunnelModal
  bind:showDisableTailscaleModal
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
  {tailscaleEnabled}
  {tailscaleRunning}
  {tailscaleUrl}
  {tailscaleInstalled}
  {tailscaleError}
  bind:tailscaleAuthMode
  bind:tailscaleAuthKey
  {isTailscaleLoading}
  {tailscaleAuthUrl}
  bind:tunnelDashboardAccess
  bind:tunnelWatchdogEnabled
  bind:tailscaleWatchdogEnabled
  bind:hideUnusedTunnel
  {isTunnelLoading}
  {tunnelStarting}
  onStartTunnel={doStartTunnel}
  onStartTailscale={startTailscale}
  {onRefresh}
/>
<TunnelDisableModals
  bind:showDisableTunnelModal
  bind:showDisableTailscaleModal
  onStopTunnel={stopTunnel}
  onStopTailscale={stopTailscale}
/>
