<script lang="ts">
  import {
    api,
    type GuardrailLog,
    type GuardrailPolicy,
    type GuardrailStats,
    type LoginLockout,
    type TotpStatus,
    type VaultStatus,
  } from '../../api/client'
  import Badge from '../../shared/ui/Badge.svelte'
  import Button from '../../shared/ui/Button.svelte'
  import Card from '../../shared/ui/Card.svelte'
  import ConfirmModal from '../../shared/ui/ConfirmModal.svelte'
  import Input from '../../shared/ui/Input.svelte'
  import Modal from '../../shared/ui/Modal.svelte'
  import Toggle from '../../shared/ui/Toggle.svelte'
  import LoginLockouts from './LoginLockouts.svelte'
  import PrivacyMaskingToggle from './PrivacyMaskingToggle.svelte'
  import SpamRanking from './SpamRanking.svelte'
  import TotpCard from './TotpCard.svelte'
  import {
    ACTIONS,
    DETECTORS,
    SCOPES,
    actionTone,
    detectorLabel,
    formatWhen,
    parseConfig,
    scopeLabel,
    scopeRank,
  } from './guardrailCatalog'
  import {
    Activity,
    AlertTriangle,
    KeyRound,
    Lock,
    Pencil,
    Plus,
    RefreshCw,
    ShieldCheck,
    Trash2,
  } from 'lucide-svelte'

  let vault = $state<VaultStatus | null>(null)
  let policies = $state<GuardrailPolicy[]>([])
  let logs = $state<GuardrailLog[]>([])
  let lockouts = $state<LoginLockout[]>([])
  let stats = $state<GuardrailStats | null>(null)
  let isLoading = $state(false)
  let error = $state<string | null>(null)
  let notice = $state<string | null>(null)
  let totp = $state<TotpStatus | null>(null)

  // Mirrors settings.guardrailsEnabled. Default false: the tap is
  // opt-in, so an unwritten setting reads as off. Stored
  // warn/mask/block policies enforce immediately once on.
  let guardrailsEnabled = $state(false)
  let privacyMaskingEnabled = $state(false)
  let isToggling = $state(false)

  let scopeFilter = $state('all')
  let isEditorOpen = $state(false)
  let formName = $state('')
  let formScope = $state('global')
  let formScopeId = $state('')
  let formDetectors = $state<string[]>(['pii'])
  let formAction = $state('log_only')
  let isCreating = $state(false)
  let editingPolicy = $state<GuardrailPolicy | null>(null)

  let formCustomPatterns = $state<Array<{ name: string; regex: string; replacement?: string }>>([])
  let customName = $state('')
  let customRegex = $state('')
  let customReplacement = $state('')

  let rotateKey = $state('')
  let isRotating = $state(false)
  let pendingDelete = $state<GuardrailPolicy | null>(null)
  let isRotateConfirmOpen = $state(false)

  let visiblePolicies = $derived(
    scopeFilter === 'all' ? policies : policies.filter((p) => p.scope === scopeFilter)
  )
  let formActionHint = $derived(ACTIONS.find((a) => a.id === formAction)?.hint ?? '')
  let formScopeHint = $derived(SCOPES.find((s) => s.id === formScope)?.hint ?? '')

  async function load() {
    isLoading = true
    error = null
    try {
      const [vaultRes, logRes, settingsRes, lockoutRes, statsRes, totpRes] = await Promise.all([
        api.getVaultStatus(),
        api.getGuardrailLogs(50),
        api.getSettings(),
        api.getLoginLockouts(),
        api.getGuardrailStats(),
        api.totpStatus(),
      ])
      // Every scope is listed, because a policy scoped to one provider or one
      // key lives under its own scope id and is invisible to a scope-wide read.
      const groups = await Promise.all(SCOPES.map((s) => api.getGuardrailPolicies(s.id)))
      vault = vaultRes
      logs = logRes ?? []
      lockouts = lockoutRes?.lockouts ?? []
      stats = statsRes ?? null
      totp = totpRes
      policies = groups
        .flatMap((group) => group ?? [])
        .sort((a, b) => scopeRank(a.scope) - scopeRank(b.scope) || a.name.localeCompare(b.name))
      const raw = (settingsRes as Record<string, unknown> | undefined)?.guardrailsEnabled
      guardrailsEnabled = raw === true
      privacyMaskingEnabled =
        (settingsRes as Record<string, unknown> | undefined)?.privacyMaskingEnabled === true
    } catch (err) {
      error = err instanceof Error ? err.message : String(err)
    } finally {
      isLoading = false
    }
  }

  $effect(() => {
    load()
  })

  // The switch stops inbound + outbound enforcement without deleting the policy,
  // because deleting the policy also deletes the audit trail that explains why
  // it was turned on in the first place.
  async function toggleGuardrails(next: boolean) {
    isToggling = true
    error = null
    try {
      await api.updateSettings({ guardrailsEnabled: next })
      guardrailsEnabled = next
      notice = next
        ? 'Guardrails enforcing inbound + outbound non-stream (warn/mask/block).'
        : 'Guardrails paused — policies kept.'
    } catch (err) {
      error = err instanceof Error ? err.message : String(err)
    } finally {
      isToggling = false
    }
  }

  async function togglePrivacy(next: boolean) {
    isToggling = true
    error = null
    try {
      await api.updateSettings({ privacyMaskingEnabled: next })
      privacyMaskingEnabled = next
      notice = next
        ? 'Privacy masking on — placeholders restored in reply.'
        : 'Privacy masking off.'
    } catch (err) {
      error = err instanceof Error ? err.message : String(err)
    } finally {
      isToggling = false
    }
  }

  function openEditor(policy: GuardrailPolicy | null = null) {
    if (policy) {
      const cfg = parseConfig(policy.config)
      editingPolicy = policy
      formName = policy.name
      formScope = policy.scope
      formScopeId = policy.scopeId
      formDetectors = cfg.detectors
      formAction = cfg.action
      formCustomPatterns = cfg.customPatterns.map((p) => ({ ...p }))
    } else {
      editingPolicy = null
      formName = ''
      formScope = scopeFilter === 'all' ? 'global' : scopeFilter
      formScopeId = ''
      formDetectors = ['pii']
      formAction = 'log_only'
      formCustomPatterns = []
    }
    customName = ''
    customRegex = ''
    customReplacement = ''
    error = null
    notice = null
    isEditorOpen = true
  }

  function toggleFormDetector(id: string) {
    formDetectors = formDetectors.includes(id)
      ? formDetectors.filter((d) => d !== id)
      : [...formDetectors, id]
  }

  function addCustomPattern() {
    if (!customRegex.trim()) {
      error = 'Regex pattern is required'
      return
    }
    formCustomPatterns = [
      ...formCustomPatterns,
      {
        name: customName.trim() || 'custom',
        regex: customRegex.trim(),
        replacement: customReplacement.trim() || undefined,
      },
    ]
    customName = ''
    customRegex = ''
    customReplacement = ''
    error = null
  }

  function removeCustomPattern(index: number) {
    formCustomPatterns = formCustomPatterns.filter((_, i) => i !== index)
  }

  async function savePolicy() {
    error = null
    notice = null
    if (!formName.trim()) {
      error = 'A policy needs a name'
      return
    }
    if (formScope !== 'global' && !formScopeId.trim()) {
      error = `A ${formScope}-scoped policy needs the ${formScope} it applies to`
      return
    }
    if (formDetectors.length === 0) {
      error = 'Select at least one detector'
      return
    }
    if (
      formDetectors.includes('custom') &&
      formCustomPatterns.length === 0 &&
      customRegex.trim() !== ''
    ) {
      addCustomPattern()
    }
    if (formDetectors.includes('custom') && formCustomPatterns.length === 0) {
      error = 'Custom pattern detector requires at least one pattern'
      return
    }
    try {
      isCreating = true
      const config: Record<string, unknown> = {
        detectors: formDetectors,
        action: formAction,
      }
      if (formDetectors.includes('custom') && formCustomPatterns.length > 0) {
        config.customPatterns = formCustomPatterns
      }
      if (editingPolicy) {
        await api.updateGuardrailPolicy(editingPolicy.id, {
          name: formName.trim(),
          scope: formScope,
          scopeId: formScope === 'global' ? '' : formScopeId.trim(),
          enabled: editingPolicy.enabled,
          config: JSON.stringify(config),
        })
        notice = `Updated ${formName.trim()}`
      } else {
        await api.createGuardrailPolicy({
          name: formName.trim(),
          scope: formScope,
          scopeId: formScope === 'global' ? '' : formScopeId.trim(),
          config: JSON.stringify(config),
        })
        notice = 'Policy created'
      }
      isEditorOpen = false
      await load()
    } catch (err) {
      error = err instanceof Error ? err.message : String(err)
    } finally {
      isCreating = false
    }
  }

  async function deletePolicy() {
    const policy = pendingDelete
    if (!policy) return
    error = null
    try {
      await api.deleteGuardrailPolicy(policy.id)
      pendingDelete = null
      notice = `Deleted ${policy.name}`
      await load()
    } catch (err) {
      pendingDelete = null
      error = err instanceof Error ? err.message : String(err)
    }
  }

  async function rotateMasterKey() {
    error = null
    notice = null
    if (!rotateKey.trim()) return
    try {
      isRotating = true
      const res = await api.rotateVault(rotateKey.trim())
      rotateKey = ''
      isRotateConfirmOpen = false
      if (res.failures?.length) {
        error = `${res.rewrapped} re-wrapped, ${res.failures.length} failed: ${res.failures.join(', ')}`
      } else {
        notice = `${res.rewrapped} data key(s) re-wrapped under the new master key`
      }
      await load()
    } catch (err) {
      error = err instanceof Error ? err.message : String(err)
    } finally {
      isRotating = false
    }
  }
</script>

<div class="space-y-3">
  {#if error}
    <div
      class="rounded-[10px] border border-error/40 bg-error/10 px-3.5 py-3 text-sm text-error"
      role="alert"
    >
      {error}
    </div>
  {/if}
  {#if notice}
    <div
      class="rounded-[10px] border border-success/40 bg-success/10 px-3.5 py-3 text-sm text-text-main"
    >
      {notice}
    </div>
  {/if}

  <!-- Summary -->
  <div class="grid grid-cols-2 gap-3 lg:grid-cols-4">
    <div class="rounded-[10px] border border-border bg-surface p-3.5 shadow-sm">
      <div class="font-code text-[10px] uppercase tracking-wider text-text-subtle">Vault</div>
      <div class="mt-2">
        {#if vault}
          <Badge tone={vault.enabled ? 'success' : 'neutral'} dot>
            {vault.enabled ? 'AES-256-GCM' : 'Plaintext'}
          </Badge>
        {:else}
          <span class="text-sm text-text-subtle">—</span>
        {/if}
      </div>
      <p class="mt-2 text-xs text-text-muted">Credentials at rest</p>
    </div>

    <div class="rounded-[10px] border border-border bg-surface p-3.5 shadow-sm">
      <div class="font-code text-[10px] uppercase tracking-wider text-text-subtle">Sealed</div>
      <div class="mt-1 text-2xl font-semibold text-success">{vault?.sealedCount ?? '—'}</div>
      <p class="mt-1 text-xs text-text-muted">Credential slots encrypted</p>
    </div>

    <div class="rounded-[10px] border border-border bg-surface p-3.5 shadow-sm">
      <div class="font-code text-[10px] uppercase tracking-wider text-text-subtle">Plaintext</div>
      <div
        class="mt-1 text-2xl font-semibold {vault && vault.plaintextCount > 0
          ? 'text-warning'
          : 'text-text-main'}"
      >
        {vault?.plaintextCount ?? '—'}
      </div>
      <p class="mt-1 text-xs text-text-muted">Rows awaiting sealing</p>
    </div>

    <div class="rounded-[10px] border border-border bg-surface p-3.5 shadow-sm">
      <div class="font-code text-[10px] uppercase tracking-wider text-text-subtle">Guardrails</div>
      <div class="mt-1 text-2xl font-semibold text-text-main">{policies.length}</div>
      <p class="mt-1 text-xs text-text-muted">
        {guardrailsEnabled
          ? 'Policies enforcing in + out (stream + non-stream)'
          : 'Policies paused'}
      </p>
      <p class="mt-1 text-xs text-text-muted">
        Operator HTTP hooks (preCallHooks/postCallHooks) are settings-JSON only — no editor here.
        Pre hooks run after tokensavers + inbound guardrails (mutations are not re-scanned); post
        hooks run after outbound guardrails and can rewrite the buffered reply.
      </p>
    </div>
  </div>

  <div class="grid grid-cols-1 gap-3 lg:grid-cols-2">
    <!-- Credential vault -->
    <Card
      title="Credential Vault"
      subtitle="Envelope encryption for provider secrets"
      padding="md"
      elev
    >
      {#snippet icon()}
        <Lock size={16} />
      {/snippet}
      {#snippet action()}
        {#if vault}
          <Badge tone={vault.enabled ? 'success' : 'neutral'} dot>
            {vault.enabled ? 'Enabled' : 'Disabled'}
          </Badge>
        {/if}
      {/snippet}

      <div class="space-y-3">
        {#if vault && !vault.enabled}
          <div
            class="flex items-start gap-2.5 rounded-[10px] border border-warning/25 bg-warning/5 p-3"
          >
            <AlertTriangle class="mt-0.5 h-4 w-4 shrink-0 text-warning" />
            <p class="text-xs leading-relaxed text-text-muted">
              Credentials are stored in plaintext. Set
              <span class="font-code text-text-main">ROUTER_MASTER_KEY</span>
              to a base64 32-byte value and restart the gateway to encrypt them. This is opt-in —
              nothing changes until you set it.
            </p>
          </div>
        {:else if vault}
          <div class="space-y-2 border-t border-border-subtle pt-3">
            <Input
              id="rotate-key"
              label="Rotate master key"
              type="password"
              placeholder="base64 32-byte key"
              bind:value={rotateKey}
              hint="Re-wraps every data key without re-encrypting a secret. Keep ROUTER_MASTER_KEY_PREVIOUS on the old key so this can be undone."
            />
            <Button
              variant="primary"
              size="sm"
              disabled={!rotateKey.trim()}
              onclick={() => (isRotateConfirmOpen = true)}
            >
              Rotate key
            </Button>
          </div>
        {:else}
          <p class="text-sm text-text-muted">Vault status unavailable.</p>
        {/if}
      </div>
    </Card>

    <TotpCard {totp} bind:error bind:notice onReload={load} />

    <!-- Guardrails (inbound + outbound non-stream enforcement) -->
    <Card
      title="Guardrails"
      subtitle="Offline detection — inbound + outbound non-stream warn/mask/block"
      padding="md"
      elev
    >
      {#snippet icon()}
        <ShieldCheck size={16} />
      {/snippet}
      {#snippet action()}
        <Toggle
          checked={guardrailsEnabled}
          disabled={isToggling}
          label="Enable guardrails enforcement"
          onchange={toggleGuardrails}
        />
      {/snippet}

      <div class="space-y-3">
        <p class="text-sm text-text-muted">
          {guardrailsEnabled
            ? 'Policies enforce inbound and outbound (streaming and non-streaming): warn audits only, mask rewrites matches to [REDACTED], block rejects inbound with 400 before the provider, buffered outbound with 451, and streaming outbound by cutting the stream (plain 502 before any frame settles, lane terminal frame after). Streaming text, tool arguments, and thinking are scanned with a 512-character hold-back under mask/block. Stored warn/mask/block policies enforce immediately while this is on.'
            : 'Policies are kept but not scanning.'}
        </p>
        <p class="text-xs leading-relaxed text-text-subtle">
          Inbound resolution is global → API key (provider unknown pre-routing); outbound is global
          → provider → model → API key, provider being the actual final provider of the winning
          attempt. Chain scope is dropped: stored chain rows are tolerated and deletable but never
          resolved. Oversize bodies forward unscanned (fail-open, audited). Audit rows are retained
          90 days (max 10,000); matched text is never logged.
        </p>
        <PrivacyMaskingToggle
          checked={privacyMaskingEnabled}
          disabled={isToggling}
          onchange={togglePrivacy}
        />
      </div>
    </Card>
  </div>

  <LoginLockouts {lockouts} bind:error bind:notice onReload={load} />

  <SpamRanking bind:notice />

  <!-- Policies -->
  <div class="space-y-3">
    <div class="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
      <div>
        <h2 class="text-base font-semibold text-text-main">Guardrail policies</h2>
        <p class="mt-0.5 text-sm text-text-muted">
          One policy per scope — inbound global + API key, outbound global + provider + model + API
          key; chain dropped (stored rows deletable, never resolved).
        </p>
      </div>
      <div class="flex items-center gap-2">
        <select
          bind:value={scopeFilter}
          aria-label="Filter policies by scope"
          class="rounded-[10px] border border-border bg-surface px-3 py-2 text-sm text-text-main focus:outline-none focus:ring-2 focus:ring-brand-500/40 cursor-pointer"
        >
          <option value="all">All scopes</option>
          {#each SCOPES as option (option.id)}
            <option value={option.id}>{option.label}</option>
          {/each}
        </select>
        <Button
          variant="outline"
          size="md"
          loading={isLoading}
          onclick={load}
          title="Reload vault status, policies and audit log"
        >
          <RefreshCw size={15} />
          Refresh
        </Button>
        <Button variant="primary" size="md" onclick={() => openEditor()}>
          <Plus size={16} />
          New policy
        </Button>
      </div>
    </div>

    {#if isLoading && policies.length === 0}
      <div class="flex items-center gap-2 py-3 text-sm text-text-muted">
        <RefreshCw size={15} class="animate-spin" />
        Loading policies…
      </div>
    {:else if visiblePolicies.length === 0}
      <div class="rounded-[10px] border border-border-subtle bg-surface px-3.5 py-3 text-center">
        <p class="text-sm text-text-muted">
          No policy{scopeFilter === 'all' ? '' : ` at ${scopeLabel(scopeFilter)} scope`} — traffic
          passes through unscanned.
        </p>
      </div>
    {:else}
      <div class="overflow-hidden rounded-[10px] border border-border-subtle bg-surface">
        <table class="w-full text-sm">
          <thead class="bg-surface-2 text-text-muted">
            <tr>
              <th class="px-2.5 py-2 text-left font-medium">Name</th>
              <th class="px-2.5 py-2 text-left font-medium">Scope</th>
              <th class="px-2.5 py-2 text-left font-medium">Detectors</th>
              <th class="px-2.5 py-2 text-left font-medium">Action</th>
              <th class="hidden px-2.5 py-2 text-left font-medium md:table-cell">Created</th>
              <th class="px-2.5 py-2"></th>
            </tr>
          </thead>
          <tbody>
            {#each visiblePolicies as policy (policy.id)}
              {const cfg = $derived(parseConfig(policy.config))}
              <tr class="border-t border-border-subtle">
                <td class="px-2.5 py-2">
                  <div class="font-medium text-text-main">{policy.name}</div>
                  {#if policy.scopeId}
                    <div class="mt-0.5 font-code text-xs text-text-subtle">{policy.scopeId}</div>
                  {/if}
                </td>
                <td class="px-2.5 py-2">
                  <Badge tone="outline" size="sm">{scopeLabel(policy.scope)}</Badge>
                </td>
                <td class="px-2.5 py-2">
                  <div class="flex flex-wrap gap-1">
                    {#each cfg.detectors as detector (detector)}
                      <Badge tone="primary" size="sm">{detectorLabel(detector)}</Badge>
                    {/each}
                  </div>
                </td>
                <td class="px-2.5 py-2">
                  <Badge tone={actionTone(cfg.action)} size="sm">{cfg.action}</Badge>
                  {#if policy.effectiveAction && policy.effectiveAction !== cfg.action}
                    <div class="mt-0.5 text-xs text-text-subtle">
                      effective: {policy.effectiveAction}
                    </div>
                  {/if}
                  {#if policy.scopeNote && policy.scope !== 'global' && policy.scope !== 'apikey'}
                    <div class="mt-0.5 text-xs text-text-subtle">{policy.scopeNote}</div>
                  {/if}
                </td>
                <td class="hidden px-2.5 py-2 font-code text-xs text-text-subtle md:table-cell">
                  {formatWhen(policy.createdAt)}
                </td>
                <td class="px-2.5 py-2">
                  <div class="flex items-center justify-end gap-1">
                    <button
                      type="button"
                      onclick={() => openEditor(policy)}
                      title="Edit policy"
                      aria-label={`Edit ${policy.name}`}
                      class="rounded-lg p-1.5 text-text-muted transition-colors cursor-pointer hover:bg-brand-500/10 hover:text-brand-500"
                    >
                      <Pencil size={15} />
                    </button>
                    <button
                      type="button"
                      onclick={() => (pendingDelete = policy)}
                      title="Delete policy"
                      aria-label={`Delete ${policy.name}`}
                      class="rounded-lg p-1.5 text-text-muted transition-colors cursor-pointer hover:bg-error/10 hover:text-error"
                    >
                      <Trash2 size={15} />
                    </button>
                  </div>
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
  </div>

  <!-- Audit log -->
  <div class="space-y-3">
    <div class="flex flex-col gap-1 sm:flex-row sm:items-center sm:justify-between">
      <div class="flex items-center gap-2">
        <Activity size={16} class="text-text-muted" />
        <h2 class="text-base font-semibold text-text-main">Audit log</h2>
      </div>
      <span class="font-code text-xs text-text-subtle">Last {logs.length} decisions</span>
    </div>

    {#if stats && Object.keys(stats.totals).length > 0}
      <div class="flex flex-wrap items-center gap-1.5">
        {#each Object.entries(stats.totals) as [detector, count] (detector)}
          <Badge tone="outline" size="sm">{detectorLabel(detector)} · {count}</Badge>
        {/each}
        <span class="font-code text-[10px] text-text-subtle">last {stats.days}d</span>
      </div>
    {/if}

    {#if logs.length === 0}
      <div class="rounded-[10px] border border-border-subtle bg-surface px-3.5 py-3 text-center">
        <p class="inline-flex items-center gap-2 text-sm text-text-muted">
          <KeyRound size={15} />
          No guardrail decisions recorded yet.
        </p>
      </div>
    {:else}
      <div class="overflow-hidden rounded-[10px] border border-border-subtle bg-surface">
        <table class="w-full text-sm">
          <thead class="bg-surface-2 text-text-muted">
            <tr>
              <th class="px-2.5 py-2 text-left font-medium">When</th>
              <th class="px-2.5 py-2 text-left font-medium">Detector</th>
              <th class="px-2.5 py-2 text-left font-medium">Direction</th>
              <th class="px-2.5 py-2 text-left font-medium">Action</th>
              <th class="px-2.5 py-2 text-left font-medium">Severity</th>
            </tr>
          </thead>
          <tbody>
            {#each logs as entry (entry.id)}
              <tr class="border-t border-border-subtle">
                <td class="whitespace-nowrap px-2.5 py-2 font-code text-xs text-text-subtle">
                  {formatWhen(entry.createdAt)}
                </td>
                <td class="px-2.5 py-2 font-code text-xs text-text-main">{entry.detector}</td>
                <td class="px-2.5 py-2 text-text-muted">{entry.direction}</td>
                <td class="px-2.5 py-2">
                  <Badge tone={actionTone(entry.action)} size="sm">{entry.action}</Badge>
                </td>
                <td class="px-2.5 py-2 font-code text-xs text-text-subtle">
                  {entry.severity || '—'}
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
  </div>
</div>

<!-- Create / edit policy -->
<Modal
  isOpen={isEditorOpen}
  title={editingPolicy ? 'Edit guardrail policy' : 'New guardrail policy'}
  size="md"
  onClose={() => (isEditorOpen = false)}
>
  <form
    id="guardrail-policy-form"
    class="space-y-3"
    onsubmit={(e) => {
      e.preventDefault()
      savePolicy()
    }}
  >
    <Input
      id="policy-name"
      label="Name"
      placeholder="e.g. Block PII in prompts"
      bind:value={formName}
      required
    />

    <div class="flex flex-col gap-1.5">
      <label for="policy-scope" class="text-sm font-medium text-text-main">Scope</label>
      <select
        id="policy-scope"
        bind:value={formScope}
        class="w-full rounded-[10px] border border-transparent bg-surface-2 px-3 py-2.5 text-sm text-text-main focus:border-brand-500/40 focus:outline-none focus:ring-2 focus:ring-brand-500/30 cursor-pointer"
      >
        {#each SCOPES as option (option.id)}
          <option value={option.id}>{option.label}</option>
        {/each}
      </select>
      <p class="text-xs text-text-subtle">{formScopeHint}</p>
      {#if formScope === 'chain'}
        <p class="text-xs text-text-subtle">
          Chain scope is dropped: this stored policy never resolves. Saving keeps it stored
          (toggle/name/config only) — change scope or delete it to move on.
        </p>
      {/if}
    </div>

    {#if formScope !== 'global'}
      <Input
        id="policy-scope-id"
        label={formScope === 'apikey' ? 'API key id' : `${formScope} id`}
        placeholder={
          formScope === 'provider' ? 'zen' : formScope === 'model' ? 'big-pickle' : 'key id'
        }
        bind:value={formScopeId}
        required
      />
    {/if}

    <div>
      <span class="mb-1.5 block text-sm font-medium text-text-main">Detectors</span>
      <div class="flex flex-wrap gap-2">
        {#each DETECTORS as detector (detector.id)}
          <button
            type="button"
            onclick={() => toggleFormDetector(detector.id)}
            title={detector.hint}
            aria-pressed={formDetectors.includes(detector.id)}
            class="rounded-[10px] border px-3 py-1.5 text-sm transition-colors cursor-pointer {formDetectors.includes(
              detector.id
            )
              ? 'border-brand-500/30 bg-brand-500/10 text-brand-600 dark:text-brand-400'
              : 'border-border bg-surface-2 text-text-muted hover:text-text-main'}"
          >
            {detector.label}
          </button>
        {/each}
      </div>
    </div>

    {#if formDetectors.includes('custom')}
      <div class="space-y-3 border-t border-border-subtle pt-3">
        <h4 class="text-sm font-medium text-text-main">Custom patterns</h4>
        <div class="grid grid-cols-1 gap-3 sm:grid-cols-3">
          <Input id="custom-name" label="Name" placeholder="e.g. API key" bind:value={customName} />
          <Input
            id="custom-regex"
            label="Regex pattern"
            placeholder="e.g. sk-[a-zA-Z0-9]{32}"
            bind:value={customRegex}
          />
          <Input
            id="custom-replacement"
            label="Replacement (optional)"
            placeholder="e.g. [REDACTED]"
            bind:value={customReplacement}
          />
        </div>
        <Button
          variant="outline"
          size="sm"
          onclick={addCustomPattern}
          disabled={!customRegex.trim()}
        >
          <Plus size={14} />
          Add pattern
        </Button>
        {#if formCustomPatterns.length > 0}
          <div class="space-y-2">
            {#each formCustomPatterns as pattern, index (index)}
              <div
                class="flex items-center gap-2 rounded-[10px] border border-border bg-surface-2 px-3 py-2"
              >
                <div class="flex-1 min-w-0">
                  <div class="font-code text-xs text-text-main truncate">{pattern.name}</div>
                  <div class="font-code text-xs text-text-subtle truncate">{pattern.regex}</div>
                  {#if pattern.replacement}
                    <div class="font-code text-xs text-text-muted truncate">
                      → {pattern.replacement}
                    </div>
                  {/if}
                </div>
                <button
                  type="button"
                  onclick={() => removeCustomPattern(index)}
                  title="Remove pattern"
                  class="rounded-lg p-1 text-text-muted hover:text-error hover:bg-error/10 transition-colors"
                >
                  <Trash2 size={14} />
                </button>
              </div>
            {/each}
          </div>
        {/if}
      </div>
    {/if}

    <div class="flex flex-col gap-1.5">
      <label for="policy-action" class="text-sm font-medium text-text-main">Action</label>
      <select
        id="policy-action"
        bind:value={formAction}
        class="w-full rounded-[10px] border border-transparent bg-surface-2 px-3 py-2.5 text-sm text-text-main focus:border-brand-500/40 focus:outline-none focus:ring-2 focus:ring-brand-500/30 cursor-pointer"
      >
        {#each ACTIONS as option (option.id)}
          <option value={option.id}>{option.label}</option>
        {/each}
      </select>
      <p class="text-xs text-text-subtle">{formActionHint}</p>
    </div>
  </form>

  {#snippet footer()}
    <Button variant="ghost" onclick={() => (isEditorOpen = false)} disabled={isCreating}>
      Cancel
    </Button>
    <Button variant="primary" loading={isCreating} disabled={isCreating} onclick={savePolicy}>
      {editingPolicy ? 'Save changes' : 'Create policy'}
    </Button>
  {/snippet}
</Modal>

<ConfirmModal
  isOpen={!!pendingDelete}
  title="Delete policy"
  message={
    pendingDelete
      ? `Delete "${pendingDelete.name}"? Its audit history stays, but the rule stops applying immediately.`
      : ''
  }
  confirmText="Delete"
  onClose={() => (pendingDelete = null)}
  onConfirm={deletePolicy}
/>

<ConfirmModal
  isOpen={isRotateConfirmOpen}
  title="Rotate master key"
  message="Credentials are re-wrapped under the new key. Keep ROUTER_MASTER_KEY_PREVIOUS on the old key, otherwise sealed credentials become unreadable."
  confirmText="Rotate"
  variant="primary"
  loading={isRotating}
  onClose={() => (isRotateConfirmOpen = false)}
  onConfirm={rotateMasterKey}
/>
