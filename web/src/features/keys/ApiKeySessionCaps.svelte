<script lang="ts">
  interface Props {
    sessionBudgetUsd: string
    maxIterations: number
    requireSessionID: boolean
  }
  let {
    sessionBudgetUsd = $bindable(),
    maxIterations = $bindable(),
    requireSessionID = $bindable(),
  }: Props = $props()
</script>

<!-- Per-session caps (V5): in-memory counters, 24h idle evict. -->
<div class="grid grid-cols-1 sm:grid-cols-2 gap-3">
  <div>
    <label for="pol-session-budget" class="block font-semibold text-text-muted mb-1">
      Budget per session ($)
    </label>
    <input
      id="pol-session-budget"
      type="text"
      inputmode="decimal"
      placeholder="5.00"
      bind:value={sessionBudgetUsd}
      class="w-full bg-surface border border-border rounded-lg px-3 py-2 font-code text-xs text-text-main focus:outline-none focus:border-brand-500"
    />
    <p class="text-text-subtle mt-1">
      USD one client session (x-session-id / metadata.session_id) may spend. Blank = off.
    </p>
  </div>
  <div>
    <label for="pol-session-iters" class="block font-semibold text-text-muted mb-1">
      Max calls per session
    </label>
    <input
      id="pol-session-iters"
      type="number"
      min="0"
      step="1"
      bind:value={maxIterations}
      class="w-full bg-surface border border-border rounded-lg px-3 py-2 font-code text-xs text-text-main focus:outline-none focus:border-brand-500"
    />
    <p class="text-text-subtle mt-1">
      Admitted calls one session may make before 429. 0 = off.
    </p>
  </div>
</div>
<label class="flex items-start gap-2 cursor-pointer">
  <input type="checkbox" bind:checked={requireSessionID} class="mt-0.5" />
  <span>
    <span class="block font-semibold text-text-muted">Require session id</span>
    <span class="text-text-subtle block">
      Refuse calls naming no session (400), so the caps above can be measured.
    </span>
  </span>
</label>

