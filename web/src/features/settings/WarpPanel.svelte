<script lang="ts">
  import { onMount } from 'svelte'
  import { api } from '../../api/client'
  import {
    burntCountdown,
    quotaWindowLabel,
    warpHeadline,
    warpSettingsPayload,
    type WarpOptions,
    type WarpStatus,
  } from './warp'

  // Settings render immediately with defaults; status
  // fills in when the (now non-blocking) endpoint answers
  // — never gate the whole panel on a tunnel dial
  // (Harry device: stuck "checking warp status").
  const defaultOptions: WarpOptions = {
    proactive: true,
    reactive: true,
    lanes: ['zen', 'kilo'],
    maxHops: 3,
    proactiveTurns: 20,
    proactiveMinutes: 20,
    minRotateSeconds: 45,
    spareCount: 1,
    poolSize: 4,
    sampleAttempts: 4,
    sampleEgress: true,
    burntLedger: true,
    burntMinutes: 60,
    registrationCooldownMinutes: 15,
    transport: 'auto',
    endpoint: '',
    region: '',
    regionStrict: false,
    countries: [],
    idleMinutes: 0,
    maxConcurrent: 0,
    forceRegistration: false,
  }
  let status = $state<WarpStatus | null>(null)
  let options = $state<WarpOptions | null>({ ...defaultOptions })
  let lanesText = $state('zen, kilo')
  let countriesText = $state('')
  let statusLoading = $state(true)
  let busy = $state('')
  let error = $state('')
  let notice = $state('')

  let nowSeconds = $state(Math.floor(Date.now() / 1000))

  onMount(() => {
    void load()
    const timer = setInterval(() => {
      nowSeconds = Math.floor(Date.now() / 1000)
    }, 1000)
    return () => clearInterval(timer)
  })

  async function load() {
    error = ''
    try {
      status = await api.getWarpStatus()
      statusLoading = false
      if (status.building) setTimeout(() => void load(), 3000)
      options = { ...status.options }
      lanesText = status.options.lanes.join(', ')
      countriesText = (status.options.countries ?? []).join(', ')
    } catch (err) {
      statusLoading = false
      error = err instanceof Error ? err.message : String(err)
    }
  }

  async function apply(enabled: boolean, label: string) {
    if (!options) return
    busy = label
    error = ''
    notice = ''
    try {
      await api.patchSettings(warpSettingsPayload(enabled, options, lanesText, countriesText))
      notice = enabled ? 'Warp enabled — tunnel starts on first lane request.' : 'Warp disabled.'
      await load()
    } catch (err) {
      error = err instanceof Error ? err.message : String(err)
    } finally {
      busy = ''
    }
  }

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
    key: 'proactive' | 'reactive' | 'sampleEgress' | 'burntLedger' | 'forceRegistration'
    label: string
    hint: string
  }> = [
    {
      key: 'proactive',
      label: 'Proactive rotation',
      hint: 'Rotate ahead of quota (turns/minutes)',
    },
    { key: 'reactive', label: 'Reactive 429 rotation', hint: 'Burn egress + hop on quota 429' },
    { key: 'sampleEgress', label: 'Sample spare egress', hint: 'Verify spare IP before swapping' },
    {
      key: 'burntLedger',
      label: 'Burnt-egress ledger',
      hint: 'Automatic per-provider 5h/IP cooldown, shortest-first reuse',
    },
    {
      key: 'forceRegistration',
      label: 'Force fresh registration',
      hint: 'Every rotation registers a new device (/64 reset); registration cooldown fails closed',
    },
  ]
  const numbers: Array<{ key: keyof WarpOptions; label: string }> = [
    { key: 'maxHops', label: 'Max hops / request (default 3, max 5)' },
    { key: 'proactiveTurns', label: 'Proactive turns' },
    { key: 'proactiveMinutes', label: 'Proactive minutes' },
    { key: 'minRotateSeconds', label: 'Min rotate interval (s)' },
    { key: 'spareCount', label: 'Pre-warmed spares' },
    { key: 'poolSize', label: 'Registration pool' },
    { key: 'sampleAttempts', label: 'Sample attempts' },
    { key: 'registrationCooldownMinutes', label: 'Registration 429 cooldown (min)' },
    { key: 'idleMinutes', label: 'Idle drop (min, 0=keep)' },
    { key: 'maxConcurrent', label: 'Max concurrent streams' },
  ]
</script>

<div class="space-y-3">
  <p class="font-body text-xs text-text-muted max-w-2xl leading-relaxed">
    Cloudflare WARP MASQUE egress rotation for allowlisted lanes (Zen/Kilo by default, custom
    providers opt in by slug). Fail-closed: warp on + tunnel down never falls back to direct.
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
    <p class="text-xs text-text-muted">Checking warp status… settings below are editable now.</p>
  {/if}
  {#if status?.building}
    <p class="text-xs text-text-muted">Warp tunnel building in background…</p>
  {/if}
  {#if status?.lastError}
    <p class="text-xs text-red-500">Last warp error: {status.lastError}</p>
  {/if}
  {#if options}
    <div class="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
      <div class="rounded-lg border border-border bg-surface-2/40 p-3 space-y-1.5">
        <h4 class="text-[10px] font-semibold uppercase tracking-wide text-text-muted/70">
          Current egress
        </h4>
        <p class="font-code text-[11px] text-text-main">{warpHeadline(status)}</p>
        {#if status?.active}
          <p class="text-[11px] text-text-muted">
            endpoint {status?.active?.endpoint} · handshake {status?.active?.handshakeMs}ms · pool
            #{status?.active?.poolIndex} · age {status?.active?.ageSeconds}s · turns
            {status?.active?.turns}
          </p>
        {:else if status?.lastEgress.colo}
          <p class="text-[11px] text-text-muted">
            last {status?.lastEgress?.country} ({status?.lastEgress?.colo}) ·
            {status?.lastEgress?.transport}
          </p>
        {/if}
        <p class="text-[11px] text-text-muted">
          spares ready {status?.sparesReady ?? 0} · pool ready {status?.poolReady ?? 0}
          {#if (status?.registrationCooldownUntilUnix ?? 0) > Date.now() / 1000}
            · registration cooldown until
            {new Date((status?.registrationCooldownUntilUnix ?? 0) * 1000).toLocaleTimeString()}
          {/if}
        </p>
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
        <div class="flex flex-wrap gap-2 pt-1">
          {#if status?.enabled}
            <button
              type="button"
              disabled={!!busy}
              onclick={() => apply(false, 'disable')}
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
              {busy === 'rotate' ? 'Rotating…' : 'Rotate now'}
            </button>
            <button
              type="button"
              disabled={!!busy}
              onclick={() => rotate(true)}
              class="px-3 py-1.5 rounded-lg bg-surface-2 hover:bg-surface-3 text-text-main text-xs font-bold border border-border cursor-pointer disabled:opacity-50"
            >
              {busy === 'rotate-fresh' ? 'Registering…' : 'Rotate fresh /64'}
            </button>
          {:else}
            <button
              type="button"
              disabled={!!busy}
              onclick={() => apply(true, 'enable')}
              class="px-3 py-1.5 rounded-lg bg-brand-500 hover:bg-brand-600 text-white text-xs font-bold cursor-pointer disabled:opacity-50"
            >
              Enable warp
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
      <div class="rounded-lg border border-border bg-surface-2/40 p-3 space-y-2">
        <h4 class="text-[10px] font-semibold uppercase tracking-wide text-text-muted/70">
          Lanes & transport
        </h4>
        <label class="block text-[11px] text-text-muted">
          Provider lanes (comma slugs)
          <input
            bind:value={lanesText}
            class="mt-1 w-full px-2 py-1.5 rounded-md bg-bg border border-border font-code text-xs text-text-main"
          />
        </label>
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
        {#if status?.active}
          <p class="text-[11px] text-text-muted">
            colo region {status?.active?.coloRegion} · anycast nearest (region picker removed —
            egress follows client location)
          </p>
        {/if}
        <!-- Best-region + per-provider 5h/IP labels render even with no
             active tunnel (cert failure / building): gating them on
             status.active made the panel look like the old UI exactly
             when Warp was down (Harry device 2026-12-30). -->
        <p class="text-[11px] text-text-muted">
          best region {status?.bestRegion || 'none probed'} ({status?.bestColo ||
            '-'}{status?.bestRegionSource ? `, ${status.bestRegionSource}` : ''})
        </p>
        <p class="text-[11px] text-text-muted">
          {quotaWindowLabel(status, 'zen', nowSeconds)} ·
          {quotaWindowLabel(status, 'kilo', nowSeconds)}
        </p>
        {#if status?.burnt && status.burnt.length > 0}
          <div class="text-[11px] text-text-muted">
            <p class="font-bold text-text-main">429 cooldown queue (shortest first)</p>
            {#each status?.burnt ?? [] as entry (entry.key)}
              <p class="font-code">
                {entry.provider ? `${entry.provider} ` : ''}{entry.kind} {entry.value} · burnt
                {entry.burntAtUnix ? new Date(entry.burntAtUnix * 1000).toLocaleTimeString() : '—'}
                · expires in {burntCountdown(entry.expiresUnix, nowSeconds)}
              </p>
            {/each}
          </div>
        {/if}
        <label class="block text-[11px] text-text-muted">
          Endpoint override ip[:port] (empty = anycast failover)
          <input
            bind:value={options.endpoint}
            placeholder="162.159.198.2"
            class="mt-1 w-full px-2 py-1.5 rounded-md bg-bg border border-border font-code text-xs text-text-main"
          />
        </label>
      </div>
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
    <button
      type="button"
      disabled={!!busy}
      onclick={() => apply(status?.enabled ?? false, 'save')}
      class="px-3.5 py-2 rounded-lg bg-brand-500 hover:bg-brand-600 text-white text-xs font-bold cursor-pointer disabled:opacity-50"
    >
      {busy === 'save' ? 'Saving…' : 'Save warp options'}
    </button>
    <span class="text-[11px] text-text-muted">
      Server normalizes/clamps every value; CLI parity: <code class="font-code">warp set</code>.
    </span>
  {/if}
</div>
