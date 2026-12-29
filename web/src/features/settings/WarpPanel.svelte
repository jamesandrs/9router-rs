<script lang="ts">
  import { onMount } from 'svelte'
  import { api } from '../../api/client'
  import { warpHeadline, warpSettingsPayload, type WarpOptions, type WarpStatus } from './warp'

  let status = $state<WarpStatus | null>(null)
  let options = $state<WarpOptions | null>(null)
  let lanesText = $state('')
  let countriesText = $state('')
  let busy = $state('')
  let error = $state('')
  let notice = $state('')

  onMount(load)

  async function load() {
    error = ''
    try {
      status = await api.getWarpStatus()
      options = { ...status.options }
      lanesText = status.options.lanes.join(', ')
      countriesText = (status.options.countries ?? []).join(', ')
    } catch (err) {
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
    key:
      | 'proactive'
      | 'reactive'
      | 'sampleEgress'
      | 'burntLedger'
      | 'regionStrict'
      | 'forceRegistration'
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
      hint: 'Skip burnt IPs for the expiry below',
    },
    {
      key: 'forceRegistration',
      label: 'Force fresh registration',
      hint: 'Every rotation registers a new device (/64 reset); registration cooldown fails closed',
    },
    {
      key: 'regionStrict',
      label: 'Strict region',
      hint: 'Fail closed if colo outside preferred region',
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
    { key: 'burntMinutes', label: 'Burnt expiry (min)' },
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

  {#if status && options}
    <div class="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
      <div class="rounded-lg border border-border bg-surface-2/40 p-3 space-y-1.5">
        <h4 class="text-[10px] font-semibold uppercase tracking-wide text-text-muted/70">
          Current egress
        </h4>
        <p class="font-code text-[11px] text-text-main">{warpHeadline(status)}</p>
        {#if status.active}
          <p class="text-[11px] text-text-muted">
            endpoint {status.active.endpoint} · handshake {status.active.handshakeMs}ms · pool #{
              status.active.poolIndex
            }
            · age {status.active.ageSeconds}s · turns {status.active.turns}
          </p>
        {:else if status.lastEgress.ip}
          <p class="text-[11px] text-text-muted">
            last {status.lastEgress.ip} · {status.lastEgress.country} ({status.lastEgress.colo}) ·
            {status.lastEgress.transport}
          </p>
        {/if}
        <p class="text-[11px] text-text-muted">
          spares ready {status.sparesReady} · pool ready {status.poolReady}
          {#if status.registrationCooldownUntilUnix > Date.now() / 1000}
            · registration cooldown until
            {new Date(status.registrationCooldownUntilUnix * 1000).toLocaleTimeString()}
          {/if}
        </p>
      </div>
      <div class="rounded-lg border border-border bg-surface-2/40 p-3 space-y-1.5">
        <h4 class="text-[10px] font-semibold uppercase tracking-wide text-text-muted/70">
          Counters
        </h4>
        <p class="text-[11px] text-text-muted">
          requests <span class="font-semibold text-text-main">{status.counters.requests}</span> ·
          rotations
          <span class="font-semibold text-text-main">{status.counters.rotations}</span> (reactive
          {status.counters.reactiveRotations} · proactive {status.counters.proactiveRotations}) ·
          burnt <span class="font-semibold text-text-main">{status.counters.burntEgresses}</span>
        </p>
        <div class="flex flex-wrap gap-2 pt-1">
          {#if status.enabled}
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
        <label class="block text-[11px] text-text-muted">
          Preferred egress region / location
          <select
            bind:value={options.region}
            class="mt-1 w-full px-2 py-1.5 rounded-md bg-bg border border-border font-code text-xs text-text-main"
          >
            <option value="any">any (fastest anycast)</option>
            <option value="auto">auto (nearest, APAC priority)</option>
            <optgroup label="Continental">
              <option value="apac">APAC (Asia-Pacific)</option>
              <option value="america">America</option>
              <option value="europe">Europe</option>
              <option value="africa">Africa</option>
              <option value="middle-east">Middle East</option>
            </optgroup>
            <optgroup label="Subregional">
              <option value="asia">Asia</option>
              <option value="southeast-asia">Southeast Asia</option>
              <option value="east-asia">East Asia</option>
              <option value="south-asia">South Asia</option>
              <option value="central-asia">Central Asia</option>
              <option value="oceania">Oceania</option>
              <option value="western-europe">Western Europe</option>
              <option value="central-europe">Central Europe</option>
              <option value="northern-europe">Northern Europe</option>
              <option value="southern-europe">Southern Europe</option>
              <option value="eastern-europe">Eastern Europe</option>
              <option value="north-america">North America</option>
              <option value="central-america">Central America</option>
              <option value="caribbean">Caribbean</option>
              <option value="south-america">South America</option>
              <option value="north-africa">North Africa</option>
              <option value="west-africa">West Africa</option>
              <option value="east-africa">East Africa</option>
              <option value="southern-africa">Southern Africa</option>
            </optgroup>
          </select>
        </label>
        {#if status.active}
          <p class="text-[11px] text-text-muted">
            colo region {status.active.coloRegion} · preferred {status.active.preferredRegion} ·
            {status.active.regionMatch ? 'match' : 'no match (best effort)'}
          </p>
          {#if status.currentCountry}
            <p class="text-[11px] text-text-muted">
              country loop current {status.currentCountry} · next {status.nextCountry} ·
              {status.active.countryReason}
            </p>
            <p class="text-[11px] text-text-muted">
              best region {status.bestRegion || 'none probed'} ({status.bestColo || '-'}) · free
              usage resets in {Math.round(status.quotaResetInSeconds / 360) / 10}h (UTC)
            </p>
          {/if}
        {/if}
        <label class="block text-[11px] text-text-muted">
          Country rotation loop (comma ISO codes, e.g. ID, SG, MY; empty = off)
          <input
            bind:value={countriesText}
            placeholder="ID, SG, MY"
            class="mt-1 w-full px-2 py-1.5 rounded-md bg-bg border border-border font-code text-xs text-text-main"
          />
        </label>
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
  {:else if !error}
    <p class="text-xs text-text-muted">Loading warp status…</p>
  {/if}
</div>
