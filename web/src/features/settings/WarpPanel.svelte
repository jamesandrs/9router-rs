<script lang="ts">
  import { onMount } from 'svelte'
  import { api } from '../../api/client'
  import {
    automaticWarpState,
    benchKeypoolLabel,
    burntCountdown,
    clearBrokenWarpEndpoint,
    cooldownQueueRows,
    filterWarpLaneOptions,
    quotaInventoryRows,
    quotaModelRows,
    quotaWindowLabel,
    toggleWarpLane,
    warpHeadline,
    warpReactiveWarning,
    warpLaneOptions,
    warpSettingsPayload,
    type WarpOptions,
    type WarpStatus,
  } from './warp'

  // Zero-config automatic Warp (Harry 2026-12-30: "UI
  // still old? moving to automatically warp?"). Main
  // view is status only — current egress, best region,
  // zen UTC-day/IP + kilo hourly/IP exact-reset countdown queue. Every manual knob
  // lives collapsed under Advanced; defaults are the
  // automatic logic, no setup needed. Settings render
  // immediately; status fills in non-blocking.
  const defaultOptions: WarpOptions = {
    proactive: false,
    reactive: true,
    lanes: ['zen', 'kilo'],
    maxHops: 60,
    proactiveTurns: 20,
    proactiveMinutes: 20,
    minRotateSeconds: 45,
    spareCount: 3,
    poolSize: 8,
    sampleAttempts: 8,
    sampleEgress: true,
    burntLedger: true,
    burntMinutes: 60,
    registrationCooldownMinutes: 15,
    transport: 'auto',
    endpoint: '',
    idleMinutes: 0,
    maxConcurrent: 64,
    forceRegistration: false,
  }
  // Pending warp payload owned by the Settings page's single
  // Save button — this panel never persists on its own.
  let { pendingWarp = $bindable(null) }: { pendingWarp?: { warp: unknown } | null } = $props()
  let enabledIntent = $state<boolean | null>(null)
  let status = $state<WarpStatus | null>(null)
  let options = $state<WarpOptions | null>({ ...defaultOptions })
  // Provider selector like the combo model picker
  // (Harry): searchable grouped checklist + chips,
  // replacing the comma-slugs text input.
  let selectedLanes = $state<string[]>(['zen', 'kilo'])
  let laneNodes = $state<Array<{ name?: string; prefix?: string }>>([])
  let laneSearch = $state('')
  const laneOptions = $derived(warpLaneOptions(laneNodes, selectedLanes))
  const visibleLaneOptions = $derived(filterWarpLaneOptions(laneOptions, laneSearch))
  const laneGroups = $derived([...new Set(visibleLaneOptions.map((option) => option.group))])
  let statusLoading = $state(true)
  let busy = $state('')
  let error = $state('')
  let notice = $state('')
  let nowSeconds = $state(Math.floor(Date.now() / 1000))

  const queueRows = $derived(cooldownQueueRows(status))
  const queueTotal = $derived(status?.cooldownQueue?.length ?? status?.burnt?.length ?? 0)
  const zenModelRows = $derived(quotaModelRows(status, 'zen', nowSeconds))
  const kiloModelRows = $derived(quotaModelRows(status, 'kilo', nowSeconds))
  const inventoryRows = $derived(quotaInventoryRows(status))
  const inventoryTotal = $derived(status?.quotaInventory?.length ?? 0)

  onMount(() => {
    void load()
    const timer = setInterval(() => {
      nowSeconds = Math.floor(Date.now() / 1000)
    }, 1000)
    return () => clearInterval(timer)
  })

  let buildingPolls = 0
  async function load(poll = false) {
    error = ''
    try {
      // Polls are read-only (probe=0: never spawn an
      // ensure build) and bounded — a stuck build must
      // not poll status + provider nodes forever.
      status = await api.getWarpStatus(!poll)
      statusLoading = false
      if (status.building && buildingPolls < 20) {
        buildingPolls += 1
        setTimeout(() => void load(true), 3000)
      } else if (!status.building) {
        buildingPolls = 0
      }
      const endpoint = clearBrokenWarpEndpoint(status.options.endpoint)
      if (endpoint !== status.options.endpoint) {
        notice = 'Cleared broken endpoint override — automatic anycast restored.'
      }
      options = { ...status.options, endpoint }
      selectedLanes = [...status.options.lanes]
      // Custom providers join the selector by prefix;
      // failure leaves built-ins + saved lanes selectable.
      if (!poll) laneNodes = await api.getProviderNodes().catch(() => laneNodes)
    } catch (err) {
      statusLoading = false
      error = err instanceof Error ? err.message : String(err)
    }
  }

  // Enable/disable and option edits only stage the pending
  // payload; the Settings page Save persists everything in
  // one request.
  function apply(enabled: boolean) {
    enabledIntent = enabled
    // Enabling Warp enables reactive 429 rotation.
    if (enabled && options) options = { ...options, reactive: true }
    notice = enabled
      ? 'Warp will turn on when you Save System State (top of page).'
      : 'Warp will turn off when you Save System State (top of page).'
  }

  $effect(() => {
    if (!options || !status) return
    pendingWarp = warpSettingsPayload(enabledIntent ?? status.enabled, options, selectedLanes) as {
      warp: unknown
    }
  })

  async function rotate(fresh = false) {
    busy = fresh ? 'rotate-fresh' : 'rotate'
    error = ''
    notice = ''
    try {
      status = await api.rotateWarp(fresh)
      notice = `Rotated: ${warpHeadline(status)}`
    } catch (err) {
      error = err instanceof Error ? err.message : String(err)
    } finally {
      busy = ''
    }
  }

  const toggles: Array<{
    key: 'proactive' | 'reactive' | 'sampleEgress' | 'burntLedger'
    label: string
    hint: string
  }> = [
    {
      key: 'proactive',
      label: 'Proactive rotation',
      hint: 'Rotate ahead of quota (turns/minutes)',
    },
    {
      key: 'reactive',
      label: 'Reactive 429 rotation',
      hint: 'Burn egress + hop on quota 429 (always on while Warp is enabled)',
    },
    {
      key: 'sampleEgress',
      label: 'Sample spare egress',
      hint: 'Verify spare egress before swapping',
    },
    {
      key: 'burntLedger',
      label: 'Burnt-egress ledger',
      hint: 'Automatic per-egress cooldown (Zen UTC-day, Kilo hourly, exact upstream reset), shortest-first reuse',
    },
  ]
  const numbers: Array<{ key: keyof WarpOptions; label: string }> = [
    { key: 'maxHops', label: 'Auto-hops / request (default 60, max 60, 180s deadline)' },
    { key: 'proactiveTurns', label: 'Proactive turns' },
    { key: 'proactiveMinutes', label: 'Proactive minutes' },
    { key: 'minRotateSeconds', label: 'Min rotate interval (s)' },
    { key: 'spareCount', label: 'Bench spares (pre-verified, best first)' },
    { key: 'poolSize', label: 'Keypool registrations' },
    { key: 'sampleAttempts', label: 'Sample attempts' },
    { key: 'registrationCooldownMinutes', label: 'Registration 429 cooldown (min)' },
    { key: 'idleMinutes', label: 'Idle drop (min, 0=keep)' },
    { key: 'maxConcurrent', label: 'Max concurrent streams' },
  ]
</script>

<div class="space-y-3">
  <div class="flex flex-wrap items-center gap-2">
    <h3 class="text-sm font-bold text-text-main">Automatic Warp</h3>
    <span
      class="rounded-full border border-border bg-surface-2/60 px-2 py-0.5 text-[11px] font-semibold text-text-main"
    >
      {automaticWarpState(status)}
    </span>
  </div>
  <p class="font-body text-xs text-text-muted max-w-2xl leading-relaxed">
    Zero-config: Zen/Kilo egress rotates automatically on quota 429 until 200 — reset-account
    automatic (new registration, first egress accepted), quota-/64 per-egress cooldown (Zen UTC-day,
    Kilo hourly, exact upstream reset), shortest-countdown reuse, bench/keypool fallback only. No
    endpoint or tuning needed. Fail-closed: warp on + tunnel down never falls back to direct.
  </p>

  {#if error}
    <p
      class="rounded-md border border-red-500/30 bg-red-500/10 px-2.5 py-1.5 text-xs text-red-600 dark:text-red-400"
      role="alert"
    >
      {error}
    </p>
  {/if}
  {#if notice}
    <p
      class="rounded-md border border-success/30 bg-success/10 px-2.5 py-1.5 text-xs text-success"
      role="status"
    >
      {notice}
    </p>
  {/if}
  {#if statusLoading && !status}
    <p class="text-xs text-text-muted">Checking automatic warp status…</p>
  {/if}
  {#if status?.building}
    <p class="text-xs text-text-muted">Warp tunnel building in background…</p>
  {/if}
  {#if status?.lastError}
    <p class="text-xs text-red-500">Last warp error: {status.lastError}</p>
  {/if}
  {#if warpReactiveWarning(enabledIntent ?? status?.enabled ?? false, options)}
    <p
      class="rounded-md border border-amber-500/30 bg-amber-500/10 px-2.5 py-1.5 text-xs text-amber-600 dark:text-amber-400"
      role="alert"
    >
      {warpReactiveWarning(enabledIntent ?? status?.enabled ?? false, options)}
    </p>
  {/if}

  {#if options}
    <div class="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
      <div class="rounded-lg border border-border bg-surface-2/40 p-3 space-y-1.5">
        <h4 class="text-[10px] font-semibold uppercase tracking-wide text-text-muted/70">
          Current egress
        </h4>
        {#if status?.active}
          <p class="font-code text-sm font-bold text-text-main">{status.active.egressIp}</p>
          <p class="text-[11px] text-text-muted">
            colo {status.active.colo} · region {status.active.coloRegion} · country
            {status.active.country} ({status.active.coloCountry})
          </p>
          <p class="text-[11px] text-text-muted">
            {status.active.transport}{status.active.warpOn ? ' · warp=on' : ''} · endpoint
            {status.active.endpoint} · handshake {status.active.handshakeMs}ms · age
            {status.active.ageSeconds}s · turns {status.active.turns}
          </p>
        {:else if status?.lastEgress.colo}
          <p class="font-code text-[11px] text-text-main">{warpHeadline(status)}</p>
          <p class="text-[11px] text-text-muted">
            last colo {status.lastEgress.colo} · country {status.lastEgress.country} ·
            {status.lastEgress.transport}
          </p>
        {:else}
          <p class="font-code text-[11px] text-text-main">{warpHeadline(status)}</p>
        {/if}
        <p class="text-[11px] text-text-muted">
          {benchKeypoolLabel(status)}
          {#if (status?.registrationCooldownUntilUnix ?? 0) > nowSeconds}
            · registration cooldown until
            {new Date((status?.registrationCooldownUntilUnix ?? 0) * 1000).toLocaleTimeString()}
          {/if}
        </p>
        <div class="flex flex-wrap gap-2 pt-1">
          {#if status?.enabled}
            <button
              type="button"
              disabled={!!busy}
              onclick={() => apply(false)}
              class="px-3 py-1.5 rounded-lg bg-surface-2 hover:bg-surface-3 text-text-main text-xs font-bold border border-border cursor-pointer disabled:opacity-50"
            >
              Disable
            </button>
            <button
              type="button"
              disabled={!!busy}
              onclick={() => rotate()}
              class="px-3 py-1.5 rounded-lg bg-brand-500 hover:bg-brand-600 text-white text-xs font-bold cursor-pointer disabled:opacity-50"
            >
              {busy === 'rotate' ? 'Resetting…' : 'Reset account + rotate'}
            </button>
          {:else}
            <button
              type="button"
              disabled={!!busy}
              onclick={() => apply(true)}
              class="px-3 py-1.5 rounded-lg bg-brand-500 hover:bg-brand-600 text-white text-xs font-bold cursor-pointer disabled:opacity-50"
            >
              Enable automatic warp
            </button>
          {/if}
          <button
            type="button"
            disabled={!!busy}
            onclick={load}
            class="px-3 py-1.5 rounded-lg bg-surface-2 hover:bg-surface-3 text-text-main text-xs font-bold border border-border cursor-pointer disabled:opacity-50"
          >
            Refresh
          </button>
        </div>
      </div>

      <div class="rounded-lg border border-border bg-surface-2/40 p-3 space-y-1.5">
        <h4 class="text-[10px] font-semibold uppercase tracking-wide text-text-muted/70">
          429 cooldown · automatic
        </h4>
        <p class="text-[11px] text-text-muted">
          best region {status?.bestRegion || 'none probed'} ({status?.bestColo ||
            '-'}{status?.bestRegionSource ? `, ${status.bestRegionSource}` : ''})
        </p>
        <p class="text-[11px] text-text-muted">{quotaWindowLabel(status, 'zen', nowSeconds)}</p>
        {#each zenModelRows as row (row.model)}
          <p class="font-code text-[11px] text-text-muted">
            zen {row.model} · {row.burntCount} burnt · resets in
            {burntCountdown(row.nextResetUnix, nowSeconds)}
          </p>
        {/each}
        <p class="text-[11px] text-text-muted">{quotaWindowLabel(status, 'kilo', nowSeconds)}</p>
        {#each kiloModelRows as row (row.model)}
          <p class="font-code text-[11px] text-text-muted">
            kilo {row.model} · {row.burntCount} burnt · resets in
            {burntCountdown(row.nextResetUnix, nowSeconds)}
          </p>
        {/each}
        {#if inventoryRows.length > 0}
          <div class="text-[11px] text-text-muted">
            <p class="font-bold text-text-main">
              Quota-unit inventory{inventoryTotal > inventoryRows.length
                ? ` · showing ${inventoryRows.length}/${inventoryTotal}${inventoryTotal >= 256 ? ' (server-capped)' : ''}`
                : ''}
            </p>
            {#each inventoryRows as row (row.key)}
              <p class="font-code">
                {row.provider} {row.model} · {row.key} · {row.state} · served
                {row.servedRequests}{row.resetUnix > nowSeconds
                  ? ` · resets in ${burntCountdown(row.resetUnix, nowSeconds)}`
                  : ''}
              </p>
            {/each}
          </div>
        {/if}
        {#if queueRows.length > 0}
          <div class="text-[11px] text-text-muted">
            <p class="font-bold text-text-main">
              429 cooldown queue (shortest first){queueTotal > queueRows.length
                ? ` · showing ${queueRows.length}/${queueTotal}`
                : ''}
            </p>
            {#each queueRows as entry (entry.rank)}
              <p class="font-code">
                #{entry.rank} {entry.provider ? `${entry.provider} ` : ''}{entry.model
                  ? `${entry.model} `
                  : ''}{entry.kind} {entry.value} · {entry.state} · reusable in
                {burntCountdown(entry.expiresUnix, nowSeconds)} ({entry.exact
                  ? 'exact reset'
                  : 'nominal window'}{entry.reason ? `, ${entry.reason}` : ''}{entry.servedRequests
                  ? `, served ${entry.servedRequests}`
                  : ''})
              </p>
            {/each}
          </div>
        {:else}
          <p class="text-[11px] text-text-muted">
            No cooldown queue — current egress reusable now.
          </p>
        {/if}
      </div>

      <div class="rounded-lg border border-border bg-surface-2/40 p-3 space-y-1.5">
        <h4 class="text-[10px] font-semibold uppercase tracking-wide text-text-muted/70">
          Counters
        </h4>
        <p class="text-[11px] text-text-muted">
          requests
          <span class="font-semibold text-text-main">{status?.counters.requests ?? 0}</span> ·
          rotations
          <span class="font-semibold text-text-main">{status?.counters.rotations ?? 0}</span>
          (reactive {status?.counters.reactiveRotations ?? 0} · proactive
          {status?.counters.proactiveRotations ?? 0}) · burnt
          <span class="font-semibold text-text-main">{status?.counters.burntEgresses ?? 0}</span>
        </p>
        <p class="text-[11px] text-text-muted">
          Lanes {options.lanes.join(', ')} · transport {options.transport} · egress IPs masked
        </p>
        {#if status?.bench?.length}
          <div class="text-[11px] text-text-muted">
            <p class="font-bold text-text-main">Bench (best first)</p>
            {#each status.bench as entry (entry.rank)}
              <p class="font-code">
                #{entry.rank} slot {entry.poolIndex} · {entry.colo} · {entry.transport} · score
                {entry.score} · handshake {entry.handshakeMs}ms
              </p>
            {/each}
          </div>
        {/if}
        {#if status?.keypool?.length}
          <div class="text-[11px] text-text-muted">
            <p class="font-bold text-text-main">Keypool (proven first)</p>
            {#each status.keypool.slice(0, 8) as entry (entry.rank)}
              <p class="font-code">
                #{entry.rank} slot {entry.poolIndex} · {entry.successes} ok / {entry.failures} fail
                · {entry.latencyEwmaMs}ms{entry.cooldownSeconds > 0
                  ? ` · resting ${entry.cooldownSeconds}s`
                  : ''}
              </p>
            {/each}
          </div>
        {/if}
      </div>
    </div>

    <details class="rounded-lg border border-border bg-surface-2/40 p-3">
      <summary class="cursor-pointer text-xs font-bold text-text-main">
        Advanced options (optional — automatic defaults recommended)
      </summary>
      <div class="mt-3 space-y-3">
        <div class="rounded-lg border border-border bg-surface-2/40 p-3 space-y-2">
          <div class="flex flex-wrap items-center gap-2">
            <span class="text-[11px] font-bold text-text-main">Warp providers</span>
            <span class="text-[11px] text-text-muted">
              selected providers egress via Warp (like combo model selector)
            </span>
          </div>
          {#if selectedLanes.length > 0}
            <div class="flex flex-wrap gap-1.5">
              {#each selectedLanes as lane (lane)}
                <button
                  type="button"
                  onclick={() => (selectedLanes = toggleWarpLane(selectedLanes, lane))}
                  class="px-2 py-0.5 rounded-full bg-brand-500/15 border border-brand-500/40 text-[11px] font-semibold text-text-main cursor-pointer"
                  title="Remove provider"
                >
                  {laneOptions.find((option) => option.id === lane)?.label ?? lane} ×
                </button>
              {/each}
            </div>
          {:else}
            <p class="text-[11px] text-text-muted">
              None selected — server restores zen + kilo defaults on save.
            </p>
          {/if}
          <input
            bind:value={laneSearch}
            placeholder="Search providers…"
            class="w-full px-2 py-1.5 rounded-md bg-bg border border-border text-xs text-text-main"
          />
          <div class="max-h-56 overflow-y-auto space-y-2 pr-1">
            {#each laneGroups as group (group)}
              <div>
                <p class="text-[10px] font-semibold uppercase tracking-wide text-text-muted/70">
                  {group}
                </p>
                {#each
                  visibleLaneOptions.filter(
                    (option) => option.group === group
                  ) as option (option.id)
                }
                  <label
                    class="flex items-center justify-between gap-3 py-1 text-xs cursor-pointer"
                  >
                    <span>
                      <span class="font-bold text-text-main">{option.label}</span>
                      <span class="font-code text-[11px] text-text-muted">
                        {option.id}
                      </span><br /><span class="text-[11px] text-text-muted">{option.hint}</span>
                    </span>
                    <input
                      type="checkbox"
                      checked={selectedLanes.includes(option.id)}
                      onchange={() => (selectedLanes = toggleWarpLane(selectedLanes, option.id))}
                      class="w-4 h-4 accent-brand-500 cursor-pointer"
                    />
                  </label>
                {/each}
              </div>
            {/each}
            {#if visibleLaneOptions.length === 0}
              <p class="text-[11px] text-text-muted">No providers match “{laneSearch}”.</p>
            {/if}
          </div>
          <p class="text-[11px] text-text-muted">
            Kiro/Antigravity lanes cover inference only — auth, sync, and usage stay direct, and
            their 429 (account quota) never rotates egress.
          </p>
        </div>
        <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <label class="block text-[11px] text-text-muted">
            Transport
            <select
              bind:value={options.transport}
              class="mt-1 w-full px-2 py-1.5 rounded-md bg-bg border border-border font-code text-xs text-text-main"
            >
              <option value="auto">auto (H3, H2 fallback)</option>
              <option value="h3">h3 only</option>
              <option value="h2">h2 only</option>
            </select>
          </label>
          <label class="block text-[11px] text-text-muted sm:col-span-2">
            Endpoint override ip[:port] (empty = automatic anycast failover)
            <input
              bind:value={options.endpoint}
              placeholder="automatic"
              class="mt-1 w-full px-2 py-1.5 rounded-md bg-bg border border-border font-code text-xs text-text-main"
            />
          </label>
        </div>
        <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <div class="rounded-lg border border-border bg-surface-2/40 p-3 space-y-2">
            {#each toggles as toggle (toggle.key)}
              <label class="flex items-center justify-between gap-3 text-xs cursor-pointer">
                <span>
                  <span class="font-bold text-text-main">{toggle.label}</span><br /><span
                    class="text-[11px] text-text-muted"
                  >
                    {toggle.hint}
                  </span>
                </span>
                <input
                  type="checkbox"
                  bind:checked={options[toggle.key]}
                  class="w-4 h-4 accent-brand-500 cursor-pointer"
                />
              </label>
            {/each}
          </div>
          <div class="rounded-lg border border-border bg-surface-2/40 p-3 grid grid-cols-2 gap-2">
            {#each numbers as field (field.key)}
              <label class="block text-[11px] text-text-muted">
                {field.label}
                <input
                  type="number"
                  bind:value={options[field.key]}
                  class="mt-1 w-full px-2 py-1.5 rounded-md bg-bg border border-border font-code text-xs text-text-main"
                />
              </label>
            {/each}
          </div>
        </div>
        <div class="flex flex-wrap items-center gap-2">
          <span class="text-[11px] font-semibold text-text-muted">
            Warp options save with Save System State at the top of this page — one save.
          </span>
          {#if status?.enabled}
            <button
              type="button"
              disabled={!!busy}
              onclick={() => rotate(true)}
              class="px-3 py-1.5 rounded-lg bg-surface-2 hover:bg-surface-3 text-text-main text-xs font-bold border border-border cursor-pointer disabled:opacity-50"
            >
              {busy === 'rotate-fresh' ? 'Registering…' : 'Reset account + rotate'}
            </button>
          {/if}
          <span class="text-[11px] text-text-muted">
            Server normalizes/clamps every value; CLI parity:
            <code class="font-code">warp set</code>.
          </span>
        </div>
      </div>
    </details>
  {/if}
</div>
