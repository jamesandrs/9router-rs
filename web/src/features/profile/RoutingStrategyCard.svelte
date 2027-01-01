<script lang="ts">
  import { Sliders } from 'lucide-svelte'
  import Card from '../../shared/ui/Card.svelte'
  import Toggle from '../../shared/ui/Toggle.svelte'

  interface Props {
    comboStrategy: string
    totalRequestTimeoutMs: number
    disableFallback: boolean
    qoderCheckin: boolean
    minimaxCheckin: boolean
    codexPlanOrderEnabled: boolean
    codexPlanOrderTiers: string[]
    onDirty?: () => void
    onToggle?: (key: string, value: boolean) => void
  }

  let {
    comboStrategy = $bindable(),
    totalRequestTimeoutMs = $bindable(),
    disableFallback = $bindable(),
    qoderCheckin = $bindable(),
    minimaxCheckin = $bindable(),
    codexPlanOrderEnabled = $bindable(),
    codexPlanOrderTiers = $bindable(),
    onDirty,
    onToggle,
  }: Props = $props()

  function markUnsaved() {
    onDirty?.()
  }
</script>

<!-- SECTION 4: Routing Strategy & Limits -->
<Card padding="md" class="space-y-3">
  <div class="flex items-center gap-2 card-title-row pb-2 border-b border-border">
    <Sliders class="w-4 h-4 text-brand-500" />
    <h2 class="text-sm font-bold text-text-main">Default Routing Strategy</h2>
  </div>

  <div class="space-y-3 text-xs">
    <div class="space-y-1">
      <label for="combo-strat" class="block font-semibold text-text-main">Combo Routing Mode</label>
      <select
        id="combo-strat"
        bind:value={comboStrategy}
        disabled={disableFallback}
        class="w-full px-3 py-2 rounded-lg bg-bg border border-border text-xs text-text-main focus:outline-none focus:border-brand-500 disabled:opacity-50"
      >
        <option value="first-model">First Model (Always try primary model first)</option>
        <option value="round-robin">Round Robin (Rotate starting model)</option>
      </select>
      {#if disableFallback}
        <p class="text-[11px] text-text-subtle">
          Ignored while Disable Fallback is on: combos always start at their stored first model.
        </p>
      {/if}
    </div>

    <div class="space-y-1">
      <label for="total-request-timeout" class="block font-semibold text-text-main">
        Total Request Timeout (ms)
      </label>
      <input
        id="total-request-timeout"
        type="number"
        bind:value={totalRequestTimeoutMs}
        min="0"
        step="1000"
        class="w-full px-3 py-2 rounded-lg bg-bg border border-border text-xs font-mono text-text-main focus:outline-none focus:border-brand-500"
      />
      <p class="text-[11px] text-text-subtle">
        How long one chat request may run end to end, headers plus body.
        <strong>0 (default) means off.</strong> This exists to reclaim a hung upstream, not to cut a
        slow one: reasoning models legitimately stream for many minutes, so keep this well above any
        real generation. A request cut by it fails with HTTP 504.
      </p>
    </div>

    <!-- Toggle renders only the switch; its label prop is the aria-label.
         Every switch here needs visible label text beside it, like the
         other Settings cards, or the option is unfindable. -->
    <div class="flex items-start justify-between gap-3">
      <div class="min-w-0">
        <p class="font-semibold text-text-main">Disable Fallback</p>
        <p class="text-[11px] text-text-subtle">
          Global: one model, one account, one endpoint. Each request makes a single attempt: the
          stored first combo model (no round-robin, smart, or fusion ordering), its first-priority
          account/connection even if cooling down, and one host/endpoint — no account, host, or
          endpoint failover, no auth moved-system or forced-refresh redial, no Warp
          reactive/proactive rotation, and no Zen identity rotation. The one exception is a
          same-endpoint shape repair: a bare Antigravity 429 content refusal retries once with the
          system instruction folded into the first user turn. Media requests likewise use the first
          model and connection only. The attempt's error surfaces as-is. Pre-dial token
          refresh-if-due still runs.
        </p>
      </div>
      <Toggle
        checked={disableFallback}
        size="sm"
        label="Disable Fallback (one model, one account, one endpoint)"
        onChange={(v: boolean) => {
          disableFallback = v
          onToggle?.('disableFallback', v)
        }}
      />
    </div>

    <div class="flex items-start justify-between gap-3">
      <div class="min-w-0">
        <p class="font-semibold text-text-main">Qoder daily credit check-in</p>
        <p class="text-[11px] text-text-subtle">
          Claim Qoder and Qoder CN daily credits automatically every 30 minutes. Last result per
          account is available at <code>GET /api/qoder/checkins</code>.
        </p>
      </div>
      <Toggle
        checked={qoderCheckin}
        size="sm"
        label="Qoder daily credit check-in"
        onChange={(v: boolean) => {
          qoderCheckin = v
          onToggle?.('qoderCheckin', v)
        }}
      />
    </div>

    <div class="flex items-start justify-between gap-3">
      <div class="min-w-0">
        <p class="font-semibold text-text-main">MiniMax Code daily check-in</p>
        <p class="text-[11px] text-text-subtle">
          Claim MiniMax Code daily check-in credits automatically every 30 minutes. Last result per
          account is available at <code>GET /api/minimax/checkins</code>.
        </p>
      </div>
      <Toggle
        checked={minimaxCheckin}
        size="sm"
        label="MiniMax Code daily check-in"
        onChange={(v: boolean) => {
          minimaxCheckin = v
          onToggle?.('minimaxCheckin', v)
        }}
      />
    </div>

    <div class="flex items-start justify-between gap-3">
      <div class="min-w-0">
        <p class="font-semibold text-text-main">Codex plan order</p>
        <p class="text-[11px] text-text-subtle">
          Rank eligible Codex connections by the tier order below before the manual priority order.
          <strong>Off (default) changes nothing.</strong> While on, it replaces the rotation
          strategy for Codex: tier order instead of round-robin spread. Explicit pins and session
          affinity still win, and stored priorities are never rewritten.
        </p>
      </div>
      <Toggle
        checked={codexPlanOrderEnabled}
        size="sm"
        label="Codex plan order"
        onChange={(v: boolean) => (codexPlanOrderEnabled = v)}
      />
    </div>

    {#if codexPlanOrderEnabled}
      <div class="space-y-1">
        <label for="codex-plan-order-tiers" class="block font-semibold text-text-main">
          Codex tier order (most preferred first)
        </label>
        <input
          id="codex-plan-order-tiers"
          type="text"
          value={codexPlanOrderTiers.join(', ')}
          onchange={(e: Event) => {
            const raw = (e.currentTarget as HTMLInputElement).value
            codexPlanOrderTiers = raw
              .split(',')
              .map((t) => t.trim().toLowerCase())
              .filter((t) => t.length > 0)
            markUnsaved()
          }}
          placeholder="pro, plus, free"
          class="w-full px-3 py-2 rounded-lg bg-bg border border-border text-xs font-mono text-text-main focus:outline-none focus:border-brand-500"
        />
        <p class="text-[11px] text-text-subtle">
          Comma-separated tiers, most preferred first. Known tiers:
          <code>free</code>, <code>plus</code>, <code>pro</code>, <code>team</code>,
          <code>enterprise</code>, <code>edu</code>, and <code>go</code> for accounts whose own
          stored plan says so. Tiers you leave out stay eligible and rank after the listed ones, in
          manual order.
        </p>
      </div>
    {/if}
  </div>
</Card>
