<script lang="ts">
  import { onMount } from 'svelte'
  import { Radio } from 'lucide-svelte'
  import { api, type APIKey, type Settings } from '../../api/client'
  import type { ActiveTab } from '../../shared/lib/router'
  import Card from '../../shared/ui/Card.svelte'
  import Menu from '../../shared/ui/Menu.svelte'
  import MenuItem from '../../shared/ui/MenuItem.svelte'
  import { copyToClipboard } from '../../shared/lib/clipboard'
  import ApiKeysTable from '../keys/ApiKeysTable.svelte'
  import ApiKeyCreateModal from '../keys/ApiKeyCreateModal.svelte'
  import EndpointUrlRow from './EndpointUrlRow.svelte'
  import OmpGuideCard from './OmpGuideCard.svelte'
  import TunnelSection from './TunnelSection.svelte'
  interface Props {
    apiKeys?: APIKey[]
    settings?: Settings
    onRefresh?: () => void
    navigate?: (tab: ActiveTab) => void
  }

  let { apiKeys = [], settings = {}, onRefresh, navigate }: Props = $props()

  // Access flags for the endpoint card. The key list owns its own state in
  // ApiKeysTable (issue #199); nothing here mirrors it any more.
  let requireApiKey = $state(false)
  let requireLogin = $state(true)
  let hasPassword = $state(true)

  // URL visibility. An endpoint URL is a credential in practice: anyone who can
  // read it can call the gateway, so the rows default to masked and reveal on
  // demand rather than the other way round.
  // Local gets the same toggle. Its URL is the least sensitive of the three —
  // it only resolves on the machine itself — but the row used to be the one
  // that could not be masked at all, which made the other two look optional.
  let showLocalUrl = $state(true)

  // Origin resolution (SSR fallback uses the Go default port 20128)
  let localOrigin = $state('http://localhost:20130')
  let localEndpoint = $derived(`${localOrigin}/v1`)
  onMount(() => {
    if (typeof window !== 'undefined') {
      localOrigin = window.location.origin
      loadAccessSettings()
    }
  })

  // Create-key modal state. The table drives every other key action itself;
  // only issuing a new key still belongs to the endpoint page, because it is
  // what the integration snippets above point an operator at.
  let isCreateKeyOpen = $state(false)
  let tunnelSettingsRequest = $state(0)

  $effect(() => {
    if (settings) {
      requireApiKey = !!settings.requireApiKey
      if (typeof settings.requireLogin === 'boolean') requireLogin = settings.requireLogin
      if (typeof settings.hasPassword === 'boolean') hasPassword = settings.hasPassword
    }
  })

  // Load the access flags the endpoint card and tunnel warnings read.
  async function loadAccessSettings() {
    try {
      const settingsRes = await api.getSettings().catch(() => null)
      if (!settingsRes) return
      requireApiKey = !!settingsRes.requireApiKey
      if (typeof settingsRes.requireLogin === 'boolean') requireLogin = settingsRes.requireLogin
      if (typeof settingsRes.hasPassword === 'boolean') hasPassword = settingsRes.hasPassword
    } catch {
      // silent
    }
  }

  function copy(text: string) {
    copyToClipboard(text)
  }
</script>

{#snippet localMenu()}
  <!-- Local now renders through the same Menu as Tunnel and Tailscale.
       It used to be a bare copy button, on the reasoning that a one-item menu
       costs a click to reach the same action. But Local is the only row whose
       URL is shown in full with no way to hide it, so the button left the
       address on screen permanently — and three rows carrying two different
       action controls read as three different components rather than one list.
       The menu also gives Local somewhere to put the mask toggle the other two
       already had. -->
  <Menu label="Local actions" hideLabel iconOnly align="right" minWidth="12rem">
    <MenuItem
      label={showLocalUrl ? 'Hide URL' : 'Show URL'}
      icon={showLocalUrl ? 'visibility_off' : 'visibility'}
      checkbox
      pressed={showLocalUrl}
      onSelect={() => (showLocalUrl = !showLocalUrl)}
    />
    <MenuItem label="Copy URL" icon="content_copy" onSelect={() => copy(localEndpoint)} />
    <!-- Local is the only row that is not a tunnel, so it has no tunnel of its
         own to configure — but it is the row an operator lands on first, and
         the Global tab is where both tunnels' behaviour and dashboard access
         live. Without this entry the only way in was the gear on a row that
         might not be connected at all. -->
    <MenuItem label="Settings" icon="tune" onSelect={() => (tunnelSettingsRequest += 1)} />
  </Menu>
{/snippet}

<div class="flex flex-col gap-3">
  <!-- TOP SECTION: API Endpoint Card -->
  <Card padding="xs">
    <!-- Compact single-line header: icon + title + inline muted
         subtitle, 4px to the first row. The old stacked
         title/subtitle block + 8px title-block margin + 32px label
         bar read as a big gap before the Local URL. -->
    <div class="mb-1 flex h-6 items-center gap-1.5">
      <Radio class="w-4 h-4 shrink-0 text-brand-500" />
      <h2 class="shrink-0 text-sm font-semibold text-text-main leading-none">API Endpoint</h2>
      <p class="hidden min-w-0 truncate text-xs text-text-muted leading-none sm:block">
        Direct, secure connection points to your local AI router
      </p>
    </div>

    <!-- min-w-0 is load-bearing: inside the card's block flow this column would
         otherwise size to its widest child, and the endpoint row below measures
         itself against that inflated width instead of the card's. Without it the
         input collapses to ~190px on a narrow viewport while the card still has
         room to spare. -->
    <div class="flex flex-col gap-1.5 min-w-0">
      <!-- Local Endpoint Field. Same box as Tunnel and Tailscale below: a label
         bar with its action, then the URL on the line beneath it, inside one
         rounded rectangle.

         Local was the shape the other two were brought to. Its URL is stable,
         so there is no state dot — but it now carries the same menu as the
         other two, including the mask toggle. -->
      <EndpointUrlRow
        label="Local"
        active={true}
        menuLabel="Local actions"
        urlValue={localOrigin}
        revealed={showLocalUrl}
        menu={localMenu}
      />

      <!-- Tunnel (Cloudflare) and Tailscale (Serve / Funnel).
           Both render through EndpointUrlRow, the same row Local uses, so all
           three rows are one visual control: a label bar with its action
           button, and the URL on the line beneath it inside the same rounded
           box.

           They used to be laid out differently from Local — a coloured bar for
           the label, then a separate input with its own border and background,
           and four icon buttons squeezed beside the URL on desktop. The result
           was three rows that looked like three different components. Sharing
           the snippet makes the difference between them what it actually is:
           which endpoint it is, and what state it is in.

           The state colour moves to the label text and a dot rather than
           filling the whole bar. A filled bar made a running tunnel look like a
           selected row, and it was the only row on the card carrying a
           background — so the card read as three zones instead of one list. -->
      <TunnelSection
        {settings}
        bind:requireApiKey
        {requireLogin}
        {hasPassword}
        {navigate}
        {onRefresh}
        settingsRequest={tunnelSettingsRequest}
        {localOrigin}
      />
      <!-- Dashboard access and both tunnels' behaviour moved to the Tunnel
         Settings modal's Global tab. They are questions about the tunnels as a
         pair, so they are asked once, in one place, rather than twice on a card
         that only one of the two tunnels owns. -->
    </div>
  </Card>

  <!-- omp setup: copy/download models.yml (discovery). -->
  <OmpGuideCard {localOrigin} hasApiKey={apiKeys.length > 0} />

  <!-- BOTTOM SECTION: API Keys. The key list lives here (issue #199) so the
       endpoint a client calls and the token that authorises it are managed in
       one place; the standalone "API Keys" tab was a duplicate of this card. -->
  <ApiKeysTable {apiKeys} {onRefresh} onCreate={() => (isCreateKeyOpen = true)} />
</div>

<ApiKeyCreateModal
  bind:isOpen={isCreateKeyOpen}
  {apiKeys}
  {onRefresh}
  onStatusRefresh={loadAccessSettings}
/>
