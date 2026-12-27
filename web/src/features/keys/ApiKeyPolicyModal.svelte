<script lang="ts">
  import { untrack } from 'svelte'
  import {
    api,
    type APIKey,
    type ApiKeyBudget,
    type Combo,
    type Plan,
    type ProviderConnection,
    type ProviderNode,
  } from '../../api/client'
  import { Loader2, Save, X } from 'lucide-svelte'
  import { isNavEntryHidden } from '../../shared/lib/navVisibility.svelte'
  import { formatTokenAmount } from '../../shared/lib/tokenUnits'
  import {
    ALERT_PCT_ERROR,
    BUDGET_STATUS_CLASSES as statusClasses,
    BUDGET_STATUS_LABEL as statusLabel,
    BUDGET_USD_ERROR,
    alertPctValid,
    allowlistLoadError,
    budgetMicrosFromUsd,
    buildApiKeyPolicy,
    fetchAllowlist,
    fetchKeyBudget,
    fetchPickerSources,
    fetchPlans,
    fmtMicros,
    fmtTokens,
    initialBudgetUsd,
    initialSessionBudgetUsd,
    initialTempRaiseUsd,
    keyCouldBeArmed,
    metadataError,
    toLocalInput,
    tokenAmount,
    tokenAmountError,
  } from './policyForm'
  import ModelPickerModal from '../combos/ModelPickerModal.svelte'
  import ApiKeyModelAccess from './ApiKeyModelAccess.svelte'
  import ApiKeySessionCaps from './ApiKeySessionCaps.svelte'

  interface Props {
    apiKey: APIKey
    onClose: () => void
    onSaved: () => void
  }

  let { apiKey, onClose, onSaved }: Props = $props()

  // Form fields are seeded once from the key on mount (untrack: later prop
  // changes must not overwrite edits in progress).
  // 0 means unlimited everywhere, so the initial value of an unset column is
  // 0 rather than blank: the operator sees "no limit" without guessing.
  let rpm = $state(untrack(() => apiKey.rateLimitRpm ?? 0))
  let tpm = $state(untrack(() => apiKey.rateLimitTpm ?? 0))
  let rph = $state(untrack(() => apiKey.rateLimitRph ?? 0))
  let rpd = $state(untrack(() => apiKey.rateLimitRpd ?? 0))
  let concurrency = $state(untrack(() => apiKey.rateLimitConcurrency ?? 0))
  // The lifetime budget and the concurrency wait are the two governance columns
  // the modal gained alongside the per-window rates. Both read 0 as "unset":
  // no quota, and the server's default queue timeout.
  //
  // The two token amounts are text, not numbers: a budget of ten million is
  // written "10M", and a seven-digit number field is unreadable. The parser
  // is decimal, so 1M is a million tokens.
  let tokenQuota = $state(untrack(() => formatTokenAmount(apiKey.tokenQuota ?? 0)))
  let contextLimit = $state(untrack(() => formatTokenAmount(apiKey.contextLimit ?? 0)))
  let queueTimeoutMs = $state(untrack(() => apiKey.queueTimeoutMs ?? 0))
  // The per-period budget (F-2). Cost is a text dollar amount read into
  // integer micros on save; tokens reuse the lifetime shorthand parser. A
  // blank cost means "no cost limit", so 0 is the explicit clear and never a
  // typo that silently removes the ceiling. hardCutoff starts armed (true)
  // only when the key already spends against a budget, else it keeps whatever
  // is stored.
  let budgetLimitUsd = $state(untrack(() => initialBudgetUsd(apiKey)))
  let budgetLimitTokens = $state(untrack(() => formatTokenAmount(apiKey.limitTokens ?? 0)))
  let budgetPeriod = $state<string>(untrack(() => apiKey.budgetPeriod || 'monthly'))
  let alertPct = $state(untrack(() => apiKey.alertPct ?? 0))
  // hardCutoff initialises from the stored value, full stop: the list returns
  // the key's own hardCutoff, so forcing true here would silently flip a
  // warn-only key to refuse-at-ceiling the moment the operator pressed Save on
  // this dialog for any other reason. The `?? true` default only covers rows
  // minted before the column existed, which the server reads the same way.
  let hardCutoff = $state(untrack(() => apiKey.hardCutoff ?? true))
  // Temporary budget top-up (V4): dollar amount + local expiry; blank/empty
  // clears. Effective ceiling is base + raise while unexpired, then the
  // base reverts at read time (no reset job).
  let tempRaiseUsd = $state(untrack(() => initialTempRaiseUsd(apiKey)))
  let tempRaiseExpiryLocal = $state(untrack(() => toLocalInput(apiKey.tempBudgetExpiry)))
  // Per-session caps (V5): spend $ per client session, admitted calls
  // per session, and refusing sessionless calls. Counters are
  // in-memory with a 24h idle evict; blank/0/false = off.
  let sessionBudgetUsd = $state(untrack(() => initialSessionBudgetUsd(apiKey)))
  let maxIterations = $state(untrack(() => apiKey.maxIterations ?? 0))
  let requireSessionID = $state(untrack(() => apiKey.requireSessionID ?? false))
  // The spend read is paid when the key could be budgeted: a column on the
  // key, or a plan assigned to it (a plan can arm the budget while every
  // column reads zero). The endpoint then resolves plan-then-key like the
  // limiter and its `armed` field is the truth for what the panel shows.
  let couldBeArmed = $derived(keyCouldBeArmed(apiKey))
  let budget = $state<ApiKeyBudget | null>(null)
  let budgetLoadError = $state(false)

  // expiresAt is stored as RFC3339. The input is a plain datetime-local because
  // the browser needs a local time and the server needs UTC; convert at the edge
  // instead of asking the operator to type a timezone.
  let expiresLocal = $state(untrack(() => toLocalInput(apiKey.expiresAt)))
  let metadata = $state(untrack(() => apiKey.metadata ?? ''))
  // Renaming lives here rather than in the table's row menu: the issue asked
  // for one dialog per key that edits the name and shows the policy, so
  // splitting it across two dialogs would undo that.
  let name = $state(untrack(() => apiKey.name ?? ''))
  let models = $state<string[]>([])
  let isModelPickerOpen = $state(false)
  // The picker lists what the gateway publishes, which is a question about the
  // whole deployment rather than about this key. The three sources are read
  // when the picker opens, not when the dialog opens: an operator who never
  // touches the allowlist should not pay for the reads.
  let pickerConnections = $state<ProviderConnection[]>([])
  let pickerProviderNodes = $state<ProviderNode[]>([])
  let pickerCombos = $state<Combo[]>([])
  let isLoadingModels = $state(false)
  let isSaving = $state(false)
  let error = $state<string | null>(null)
  // Whether the stored allowlist has been fetched. A key's allowlist is part of
  // the policy this modal edits, so it has to be present on open rather than
  // behind a button press.
  let hasLoadedModels = $state(false)
  // F-3 plan assignment. The plan is part of this same policy, so it is loaded
  // on open next to the allowlist rather than behind a second dialog.
  let planId = $state(untrack(() => apiKey.planId ?? ''))
  let plans = $state<Plan[]>([])
  let isLoadingPlans = $state(false)

  // The Plan field belongs to the Advanced usage feature: with the sidebar
  // entry hidden, the plans page is unreachable, so the field is not offered.
  let plansHidden = $derived(isNavEntryHidden('plans'))

  async function loadModels() {
    isLoadingModels = true
    try {
      models = await fetchAllowlist(apiKey.id)
      // Only a fetch that actually returned may unblock the save. Marking it
      // on failure too would leave `models` empty while the save believed the
      // list was authoritative — and "Save Policy" would then write that empty
      // list, deleting a real allowlist. A failed load must block the write and
      // say so, not silently replace a restriction with "allow everything".
      hasLoadedModels = true
      error = null
    } catch (err) {
      error = allowlistLoadError(err)
    } finally {
      isLoadingModels = false
    }
  }

  // openModelPicker reads what the gateway publishes and opens the picker.
  //
  // The nodes and their connections are what put a custom endpoint's own
  // models in the list: without them the picker offers only the catalog's
  // providers, and a model served by a custom node — the one a reseller is
  // most likely to be selling — cannot be picked at all.
  //
  // Each source catches on its own: one failing request must not leave the
  // picker empty, which would read as "this gateway publishes nothing".
  async function openModelPicker() {
    isModelPickerOpen = true
    const sources = await fetchPickerSources()
    pickerProviderNodes = sources.nodes
    pickerConnections = sources.connections
    pickerCombos = sources.combos
  }

  // A model picked in the picker joins the allowlist. It is not written
  // straight away: the allowlist is one part of the policy this dialog saves,
  // and a half-finished dialog must not leave half of it behind.
  function selectModel(value: string) {
    if (!models.includes(value)) {
      models = [...models, value]
    }
  }

  function deselectModel(value: string) {
    models = models.filter((m) => m !== value)
  }

  // An existing allowlist is part of the policy this modal edits, exactly like
  // the rate limits, so it has to be fetched on open. The list used to start
  // empty and only filled after "Load" was pressed, so the modal claimed "every
  // model is allowed" for a key that was in fact restricted — and the empty
  // draft that resulted then overwrote the stored list on the next save.
  // Plans are the templates this key can inherit from. They are read once on
  // open: a failed read leaves the select empty but does NOT block the save,
  // because the plan is only written when the operator picks one — an omitted
  // planId leaves the stored assignment alone.
  $effect(() => {
    if (!hasLoadedModels) loadModels()
    if (!plansHidden) void loadPlans()
    // Open-window spend is read-only context, so a failed read must not block
    // the save or clobber the shared error banner the save path owns. Both
    // guards keep it to a single fetch: `budget === null` skips a refetch once
    // it loaded, and `!budgetLoadError` skips a retry when it failed (leaving
    // `budget` null would otherwise loop forever). The gate is couldBeArmed,
    // not the endpoint's armed flag: a plan can arm the budget while the key's
    // columns read zero, and only the read itself knows for sure — it reports
    // `armed` and the panel renders on that.
    if (couldBeArmed && budget === null && !budgetLoadError) void loadKeyBudget()
  })

  async function loadPlans() {
    isLoadingPlans = true
    try {
      plans = await fetchPlans()
    } finally {
      isLoadingPlans = false
    }
  }

  async function loadKeyBudget() {
    try {
      budget = await fetchKeyBudget(apiKey.id)
      budgetLoadError = false
    } catch {
      budgetLoadError = true
    }
  }

  async function save(e: SubmitEvent) {
    e.preventDefault()
    error = null
    const metadataValue = metadata.trim()
    const metadataProblem = metadataError(metadataValue)
    if (metadataProblem) {
      error = metadataProblem
      return
    }

    // The allowlist may only be written once it has actually been read back.
    // That covers both an in-flight fetch (nothing loaded yet) and a failed one
    // (the list is empty because we never got it, not because the key is
    // unrestricted). In either case writing `models` would replace a real
    // restriction with an empty list, so the save is refused and the operator is
    // told to retry rather than being shown a success that lost data.
    if (!hasLoadedModels) {
      error = isLoadingModels
        ? 'Still loading the model allowlist — try Save again in a moment.'
        : 'The model allowlist could not be read, so saving now could erase it. Press Reload, then Save.'
      return
    }

    try {
      isSaving = true
      const quota = tokenAmount(tokenQuota)
      if (quota === null) {
        error = tokenAmountError('Lifetime token quota')
        isSaving = false
        return
      }
      const context = tokenAmount(contextLimit)
      if (context === null) {
        error = tokenAmountError('Context limit')
        isSaving = false
        return
      }
      const budgetMicros = budgetMicrosFromUsd(budgetLimitUsd)
      if (budgetMicros === null) {
        error = BUDGET_USD_ERROR
        isSaving = false
        return
      }
      const tempRaiseMicros = budgetMicrosFromUsd(tempRaiseUsd)
      if (tempRaiseMicros === null) {
        error = 'Temporary budget raise is not a dollar amount. Use a number like 5 or 5.50.'
        isSaving = false
        return
      }
      const sessionBudgetMicros = budgetMicrosFromUsd(sessionBudgetUsd)
      if (sessionBudgetMicros === null) {
        error = 'Per-session budget is not a dollar amount. Use a number like 5 or 5.50.'
        isSaving = false
        return
      }
      const periodTokens = tokenAmount(budgetLimitTokens)
      if (periodTokens === null) {
        error = tokenAmountError('Period token budget')
        isSaving = false
        return
      }
      if (!alertPctValid(alertPct)) {
        error = ALERT_PCT_ERROR
        isSaving = false
        return
      }
      const policy = buildApiKeyPolicy({
        rpm,
        tpm,
        rph,
        rpd,
        concurrency,
        tokenQuota: quota,
        contextLimit: context,
        queueTimeoutMs,
        expiresLocal,
        metadata: metadataValue,
        name,
        planId,
        limitMicros: budgetMicros,
        limitTokens: periodTokens,
        budgetPeriod,
        alertPct,
        hardCutoff,
        tempBudgetIncreaseMicros: tempRaiseMicros,
        tempBudgetExpiryLocal: tempRaiseExpiryLocal,
        maxBudgetPerSession: sessionBudgetMicros,
        maxIterations,
        requireSessionID,
      })
      await api.updateApiKeyPolicy(apiKey.id, policy)
      // The allowlist is part of the same policy the operator pressed Save for.
      // Leaving it out meant a pattern added in this dialog was accepted with a
      // 200 and then never stored, and — because the list started empty — the
      // very next save also wiped whatever was already configured.
      await api.setApiKeyModels(apiKey.id, models)
      onSaved()
      onClose()
    } catch (err) {
      error = err instanceof Error ? err.message : String(err)
    } finally {
      isSaving = false
    }
  }

  // Escape closes the dialog, matching every other modal in this dashboard.
  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') onClose()
  }
</script>

<svelte:window onkeydown={onKeydown} />

<div class="fixed inset-0 z-50 flex items-center justify-center p-4">
  <div class="absolute inset-0 bg-black/80" role="presentation" onclick={onClose}></div>
  <div
    class="relative w-full max-w-2xl max-h-[90vh] overflow-y-auto rounded-[10px] bg-surface-2 border border-border shadow-sm"
    role="dialog"
    aria-modal="true"
    aria-label="API key policy"
  >
    <div
      class="sticky top-0 bg-surface-2 border-b border-border px-3.5 py-3 flex items-center justify-between z-10"
    >
      <div class="min-w-0">
        <h2 class="font-headline text-sm font-bold text-text-main truncate">
          Policy — {apiKey.name || apiKey.keyDisplay || apiKey.key}
        </h2>
        <p class="font-code text-[10px] text-text-subtle truncate">{apiKey.id}</p>
      </div>
      <button
        type="button"
        onclick={onClose}
        aria-label="Close policy dialog"
        class="p-1.5 rounded-lg text-text-subtle hover:text-text-main hover:bg-surface-3 transition cursor-pointer"
      >
        <X class="w-4 h-4" />
      </button>
    </div>

    <form onsubmit={save} class="px-3.5 py-3 space-y-3 font-body text-xs">
      <!-- Governance honesty banner: enforced vs 501. -->
      <p class="text-text-subtle text-[11px] border border-border rounded-lg px-3 py-2">
        Enforced: expiry, model allowlist, requests/minute, tokens/minute, requests/hour,
        requests/day, concurrency, context limit (history trimmed to fit), queue timeout (FIFO wait;
        0 with a concurrency cap = 60s default), token quota, period budget (UTC window;
        free/unpriced turns cost $0), temporary budget raise (base + raise until its expiry, then
        reverts), per-session caps (spend / calls per client session, in-memory, 24h idle evict),
        plan templates (global defaults, then plan, then this key's own limits), key templates
        (create-time policy snapshots).
      </p>

      <!-- Rename. The name is dashboard-only, and an empty value clears it so
           the row falls back to the masked token. -->
      <section class="space-y-3">
        <div>
          <h3 class="font-headline text-xs font-bold text-text-main">Name</h3>
          <p class="text-text-subtle mt-0.5">
            Shown in this dashboard only. Clearing it falls back to the masked token.
          </p>
        </div>
        <input
          id="key-name"
          type="text"
          bind:value={name}
          maxlength="200"
          placeholder="Client Token"
          aria-label="Key name"
          class="w-full bg-surface border border-border rounded-lg px-3 py-2 text-xs text-text-main focus:outline-none focus:border-brand-500"
        />
      </section>

      <!-- F-3 plan template. Part of the Advanced usage feature: with the
           sidebar entry hidden the plans page is unreachable, so the field goes
           with it instead of pointing at a page that redirects. -->
      {#if !plansHidden}
        <section class="space-y-3">
          <div>
            <h3 class="font-headline text-xs font-bold text-text-main">Plan</h3>
            <p class="text-text-subtle mt-0.5">
              The key inherits this plan's limits as defaults. Any limit set below overrides the
              plan. Choose <span class="font-code">No plan</span> to detach the key.
            </p>
          </div>
          <select
            bind:value={planId}
            aria-label="Plan"
            class="w-full bg-surface border border-border rounded-lg px-3 py-2 text-xs text-text-main focus:outline-none focus:border-brand-500"
          >
            <option value="">No plan — this key's own columns only</option>
            {#each plans as plan (plan.id)}
              <option value={plan.id}>{plan.name}</option>
            {/each}
          </select>
          {#if isLoadingPlans}
            <p class="text-text-subtle text-[11px]">Loading plans…</p>
          {:else if plans.length === 0}
            <p class="text-text-subtle text-[11px]">
              No plans defined yet. Create one on the Plans page.
            </p>
          {/if}
        </section>
      {/if}

      <!-- Rate limits -->
      <section class="space-y-3">
        <div>
          <h3 class="font-headline text-xs font-bold text-text-main">Rate limits</h3>
          <p class="text-text-subtle mt-0.5">
            Applied per key. <span class="font-code">0</span> means unlimited — a rejected request
            returns 429 with <span class="font-code">Retry-After</span> and never reaches the
            provider.
          </p>
        </div>

        <div class="grid grid-cols-1 sm:grid-cols-3 gap-3">
          <div>
            <label for="pol-rpm" class="block font-semibold text-text-muted mb-1">
              Requests / minute
            </label>
            <input
              id="pol-rpm"
              type="number"
              min="0"
              step="1"
              bind:value={rpm}
              class="w-full bg-surface border border-border rounded-lg px-3 py-2 font-code text-xs text-text-main focus:outline-none focus:border-brand-500"
            />
          </div>
          <div>
            <label for="pol-tpm" class="block font-semibold text-text-muted mb-1">
              Tokens / minute
            </label>
            <input
              id="pol-tpm"
              type="number"
              min="0"
              step="1"
              bind:value={tpm}
              class="w-full bg-surface border border-border rounded-lg px-3 py-2 font-code text-xs text-text-main focus:outline-none focus:border-brand-500"
            />
          </div>
          <div>
            <label for="pol-rph" class="block font-semibold text-text-muted mb-1">
              Requests / hour
            </label>
            <input
              id="pol-rph"
              type="number"
              min="0"
              step="1"
              bind:value={rph}
              class="w-full bg-surface border border-border rounded-lg px-3 py-2 font-code text-xs text-text-main focus:outline-none focus:border-brand-500"
            />
          </div>
          <div>
            <label for="pol-rpd" class="block font-semibold text-text-muted mb-1">
              Requests / day
            </label>
            <input
              id="pol-rpd"
              type="number"
              min="0"
              step="1"
              bind:value={rpd}
              class="w-full bg-surface border border-border rounded-lg px-3 py-2 font-code text-xs text-text-main focus:outline-none focus:border-brand-500"
            />
          </div>
          <div>
            <label for="pol-conc" class="block font-semibold text-text-muted mb-1">
              Concurrency
            </label>
            <input
              id="pol-conc"
              type="number"
              min="0"
              step="1"
              bind:value={concurrency}
              class="w-full bg-surface border border-border rounded-lg px-3 py-2 font-code text-xs text-text-main focus:outline-none focus:border-brand-500"
            />
          </div>
        </div>

        <div class="grid grid-cols-1 sm:grid-cols-2 gap-3">
          <div>
            <label for="pol-quota" class="block font-semibold text-text-muted mb-1">
              Lifetime token quota
            </label>
            <input
              id="pol-quota"
              type="text"
              inputmode="text"
              placeholder="1M"
              bind:value={tokenQuota}
              class="w-full bg-surface border border-border rounded-lg px-3 py-2 font-code text-xs text-text-main focus:outline-none focus:border-brand-500"
            />
            <p class="text-text-subtle mt-1">
              Total prompt + completion tokens for the key's lifetime. Accepts a number or a scale
              (500K, 2M, 1B). Once spent, requests are refused with 429.
            </p>
          </div>
          <div>
            <label for="pol-queue" class="block font-semibold text-text-muted mb-1">
              Queue timeout (ms)
            </label>
            <input
              id="pol-queue"
              type="number"
              min="0"
              step="1"
              bind:value={queueTimeoutMs}
              class="w-full bg-surface border border-border rounded-lg px-3 py-2 font-code text-xs text-text-main focus:outline-none focus:border-brand-500"
            />
            <p class="text-text-subtle mt-1">
              How long a request waits in queue for admission (concurrency / rate windows) before it
              is refused with 429. Leave 0 for the 60s default when a concurrency cap is set.
            </p>
          </div>
        </div>

        <!-- Per-period budget (F-2). Cost and token ceilings reset on the
             period below; open-window spend is read-only context loaded once
             on open. -->
        <div class="space-y-3">
          <div class="grid grid-cols-1 sm:grid-cols-2 gap-3">
            <div>
              <label for="pol-bud-usd" class="block font-semibold text-text-muted mb-1">
                Cost budget ($)
              </label>
              <input
                id="pol-bud-usd"
                type="text"
                inputmode="decimal"
                placeholder="25.00"
                bind:value={budgetLimitUsd}
                class="w-full bg-surface border border-border rounded-lg px-3 py-2 font-code text-xs text-text-main focus:outline-none focus:border-brand-500"
              />
              <p class="text-text-subtle mt-1">
                USD the key may spend each {budgetPeriod}. Blank = no cost limit.
              </p>
            </div>
            <div>
              <label for="pol-bud-tok" class="block font-semibold text-text-muted mb-1">
                Token budget
              </label>
              <input
                id="pol-bud-tok"
                type="text"
                placeholder="1M"
                bind:value={budgetLimitTokens}
                class="w-full bg-surface border border-border rounded-lg px-3 py-2 font-code text-xs text-text-main focus:outline-none focus:border-brand-500"
              />
              <p class="text-text-subtle mt-1">
                Prompt + completion tokens per period. Blank = no token limit.
              </p>
            </div>
          </div>

          <div class="grid grid-cols-1 sm:grid-cols-2 gap-3">
            <div>
              <label for="pol-bud-period" class="block font-semibold text-text-muted mb-1">
                Period
              </label>
              <select
                id="pol-bud-period"
                bind:value={budgetPeriod}
                class="w-full bg-surface border border-border rounded-lg px-3 py-2 text-xs text-text-main focus:outline-none focus:border-brand-500"
              >
                <option value="daily">Daily</option>
                <option value="weekly">Weekly</option>
                <option value="monthly">Monthly</option>
                <option value="total">Total — never resets</option>
              </select>
            </div>
            <div>
              <label for="pol-bud-alert" class="block font-semibold text-text-muted mb-1">
                Alert at (%)
              </label>
              <input
                id="pol-bud-alert"
                type="number"
                min="0"
                max="100"
                bind:value={alertPct}
                class="w-full bg-surface border border-border rounded-lg px-3 py-2 font-code text-xs text-text-main focus:outline-none focus:border-brand-500"
              />
              <p class="text-text-subtle mt-1">Warn at this share of the budget. 0 = no warning.</p>
            </div>
          </div>

          <label class="flex items-start gap-2 cursor-pointer">
            <input type="checkbox" bind:checked={hardCutoff} class="mt-0.5" />
            <span>
              <span class="block font-semibold text-text-muted">Refuse when exhausted (402)</span>
              <span class="text-text-subtle block">
                Off = keep serving past the limit with a warning header only.
              </span>
            </span>
          </label>

          <div class="grid grid-cols-1 sm:grid-cols-2 gap-3">
            <div>
              <label for="pol-temp-raise" class="block font-semibold text-text-muted mb-1">
                Temporary budget raise ($)
              </label>
              <input
                id="pol-temp-raise"
                type="text"
                inputmode="decimal"
                placeholder="5.00"
                bind:value={tempRaiseUsd}
                class="w-full bg-surface border border-border rounded-lg px-3 py-2 font-code text-xs text-text-main focus:outline-none focus:border-brand-500"
              />
              <p class="text-text-subtle mt-1">
                Added to the cost budget until the expiry below, then the base budget applies again.
                Blank = no raise.
              </p>
            </div>
            <div>
              <label for="pol-temp-expiry" class="block font-semibold text-text-muted mb-1">
                Raise expires
              </label>
              <input
                id="pol-temp-expiry"
                type="datetime-local"
                bind:value={tempRaiseExpiryLocal}
                class="w-full bg-surface border border-border rounded-lg px-3 py-2 font-code text-xs text-text-main focus:outline-none focus:border-brand-500"
              />
              <p class="text-text-subtle mt-1">
                After this instant the raise no longer applies. Empty = no raise.
              </p>
            </div>
          </div>

          {#if couldBeArmed}
            {#if budgetLoadError}
              <p class="text-text-subtle text-[11px]">Could not load period spend.</p>
            {:else if budget?.armed}
              <div
                class="mt-2 space-y-1 rounded-lg border border-border bg-surface-2 px-3 py-2 font-code text-[11px] text-text-main"
              >
                <p>
                  {#if budget!.limitMicros === 0}
                    Spent {fmtMicros(budget!.spentMicros)} (no cost limit)
                  {:else}
                    Spent {fmtMicros(budget!.spentMicros)} of {fmtMicros(budget!.limitMicros)}
                  {/if}
                </p>
                <p>
                  {#if budget!.limitTokens === 0}
                    Spent {fmtTokens(budget!.spentTokens)} (no token limit)
                  {:else}
                    Spent {fmtTokens(budget!.spentTokens)} of {fmtTokens(budget!.limitTokens)}
                  {/if}
                </p>
                <p class="flex items-center gap-1.5">
                  <span
                    class="inline-flex items-center rounded-full border px-2 py-0.5 text-[10px] font-medium {statusClasses[
                      budget!.status
                    ]}"
                  >
                    {statusLabel[budget!.status]}
                  </span>
                </p>
                {#if budget!.note}
                  <p class="text-text-subtle">{budget!.note}</p>
                {/if}
              </div>
            {/if}
          {/if}
        </div>

        <ApiKeySessionCaps bind:sessionBudgetUsd bind:maxIterations bind:requireSessionID />

        <div>
          <label for="pol-context" class="block font-semibold text-text-muted mb-1">
            Context limit per request
          </label>
          <input
            id="pol-context"
            type="text"
            inputmode="text"
            placeholder="200K"
            bind:value={contextLimit}
            class="w-full bg-surface border border-border rounded-lg px-3 py-2 font-code text-xs text-text-main focus:outline-none focus:border-brand-500"
          />
          <p class="text-text-subtle mt-1">
            The largest context one request may use. Accepts a number or a scale (200K, 1M). A
            conversation longer than this is trimmed to fit, and the answer's budget is capped to
            what is left. Leave empty for the model's own window.
          </p>
        </div>
      </section>

      <!-- Expiry -->
      <section class="space-y-3">
        <div>
          <h3 class="font-headline text-xs font-bold text-text-main">Contract expiry</h3>
          <p class="text-text-subtle mt-0.5">
            After this instant the key is rejected with 401. Leave empty for a key that never
            expires.
          </p>
        </div>
        <input
          type="datetime-local"
          bind:value={expiresLocal}
          aria-label="Expiry date and time"
          class="w-full sm:w-64 bg-surface border border-border rounded-lg px-3 py-2 font-code text-xs text-text-main focus:outline-none focus:border-brand-500"
        />
      </section>

      <!-- Metadata -->
      <section class="space-y-3">
        <div>
          <h3 class="font-headline text-xs font-bold text-text-main">Resale metadata</h3>
          <p class="text-text-subtle mt-0.5">
            JSON object kept with the key. Accepted keys:
            <span class="font-code">customerId</span>,
            <span class="font-code">priceCents</span> (whole cents),
            <span class="font-code">billingCycle</span> (one-off, monthly, quarterly, yearly),
            <span class="font-code">contact</span>,
            <span class="font-code">notes</span>
            — up to 2 KB. Any other key is refused, so a typo cannot silently drop the key out of
            the resale report.
          </p>
        </div>
        <textarea
          bind:value={metadata}
          rows="3"
          spellcheck="false"
          placeholder={
            '{\n  "customerId": "acme",\n  "priceCents": 5000,\n  "billingCycle": "monthly"\n}'
          }
          class="w-full bg-surface border border-border rounded-lg px-3 py-2 font-code text-[11px] text-text-main focus:outline-none focus:border-brand-500 resize-y"
        ></textarea>
      </section>

      <ApiKeyModelAccess
        bind:models
        {isLoadingModels}
        onReload={loadModels}
        onOpenPicker={openModelPicker}
      />

      {#if error}
        <p class="text-danger text-[11px] border border-danger/30 bg-danger/5 rounded-lg px-3 py-2">
          {error}
        </p>
      {/if}

      <div class="flex justify-end gap-2 pt-3 border-t border-border">
        <button
          type="button"
          onclick={onClose}
          class="px-3.5 py-2 rounded-lg text-text-muted hover:text-text-main cursor-pointer"
        >
          Cancel
        </button>
        <button
          type="submit"
          disabled={isSaving}
          class="flex items-center gap-1.5 px-3.5 py-2 rounded-lg bg-brand-500 hover:bg-brand-600 text-white font-bold shadow-md shadow-brand-500/25 transition cursor-pointer disabled:opacity-60"
        >
          {#if isSaving}
            <Loader2 class="w-3.5 h-3.5 animate-spin" />
          {:else}
            <Save class="w-3.5 h-3.5" />
          {/if}
          <span>Save Policy</span>
        </button>
      </div>
    </form>
  </div>
</div>

<ModelPickerModal
  isOpen={isModelPickerOpen}
  target="key"
  connections={pickerConnections}
  providerNodes={pickerProviderNodes}
  combos={pickerCombos}
  addedModelValues={models}
  onSelect={selectModel}
  onDeselect={deselectModel}
  onClose={() => (isModelPickerOpen = false)}
/>
