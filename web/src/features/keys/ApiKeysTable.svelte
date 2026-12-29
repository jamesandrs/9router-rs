<!--
  ApiKeysTable — the gateway's client tokens.

  Two changes in issue #224 reshaped this table. The seven per-row controls
  (policy, rotate, reveal, copy, pause/resume, delete) collapsed into one "Menu"
  per row, and a selection checkbox per row added a batch bar, so an operator
  can pause, resume or delete many keys at once.

  Reveal and copy stay as inline controls next to the secret, because those are
  the verbs used constantly and hiding them behind a menu made the common path
  slower. The menu holds the verbs that are occasional or destructive.

  A key's policy modal renames the key; the note the operator leaves on it is
  edited from its own dialog (#2626) so the free-text does not share a screen
  with the rate limits. Both save through the same partial PUT, and the list
  shows the note under the key it belongs to.
-->
<script lang="ts">
  import { onDestroy } from 'svelte'
  import {
    Check,
    ChevronDown,
    Copy,
    Eye,
    EyeOff,
    Key,
    Plus,
    RotateCcw,
    RotateCw,
    Search,
  } from 'lucide-svelte'
  import { api, type APIKey } from '../../api/client'
  import { notifications } from '../../shared/lib/notifications'
  import { showConfirmDialog } from '../../shared/lib/alertDialog'
  import { copyToClipboard } from '../../shared/lib/clipboard'
  import Card from '../../shared/ui/Card.svelte'
  import Menu from '../../shared/ui/Menu.svelte'
  import MenuItem from '../../shared/ui/MenuItem.svelte'
  import ApiKeyPolicyModal from './ApiKeyPolicyModal.svelte'
  import ApiKeyEditModal from './ApiKeyEditModal.svelte'
  import ApiKeysToolbar from './ApiKeysToolbar.svelte'
  import {
    filterSortKeys,
    isListFiltered,
    renderedKey as renderedKeyFor,
    tokenChipWidth as chipWidthFor,
    type KeySortKey,
    type PillPhase,
  } from './keyListView'
  import {
    compactTokens,
    isActive,
    isRevealable,
    keyEditPayload,
    keyLabel,
    keyNote,
    maskSecret,
    policyBadges,
    secretOf,
    withRotatedSecret,
  } from './keyPresentation'
  import {
    batchSummary,
    runBatch,
    toggleOne,
    visibleSelection,
    type KeyOutcome,
  } from './tableActions'

  interface Props {
    apiKeys?: APIKey[]
    onRefresh?: () => void
    onCreate?: () => void
  }

  let { apiKeys = [], onRefresh, onCreate }: Props = $props()

  let shownKeyIds = $state<Set<string>>(new Set())
  // Full secrets from rotate responses, in memory only: the
  // server stores hash+mask, so this is the one copyable
  // moment. Never persisted to storage.
  let rotatedSecrets = $state<Record<string, string>>({})
  // Which cards are open. Empty by default: a list of keys is read as names and
  // status, and the secret, policy and usage are detail for the key being
  // worked on. An operator opening one key does not open the other eleven.
  let expandedIds = $state<Set<string>>(new Set())
  let copiedId = $state<string | null>(null)
  let policyKey = $state<APIKey | null>(null)
  // The name/note edit dialog (#2626). The policy modal edits the governance
  // fields; this one edits the two labels the list itself renders, through the
  // same PUT /api/keys/{id} path — there is no second route to keep in sync.
  let editKey = $state<APIKey | null>(null)
  let busyId = $state<string | null>(null)
  let selectedIds = $state<string[]>([])
  let batchBusy = $state(false)
  // Search, filter and sort. All three are client-side over the list this
  // component was already handed: a key list is small (tens, not thousands), so
  // a round trip per keystroke would cost more than the filtering does. The
  // derived list below is what both layouts render, so the table and the cards
  // can never disagree about which keys are showing.
  let searchTerm = $state('')
  let activePill = $state<PillPhase>('off')
  let requestsPill = $state<PillPhase>('off')
  let tokensPill = $state<PillPhase>('off')
  let unusedPill = $state<PillPhase>('off')
  let sortKey = $state<KeySortKey>('newest')
  const controls = $derived({
    searchTerm,
    activePill,
    requestsPill,
    tokensPill,
    unusedPill,
    sortKey,
  })
  const visibleKeys = $derived(filterSortKeys(apiKeys, controls))
  // The batch bar acts only on rows still on screen (#2938): a selection made
  // before a filter change keeps its hidden ids, and acting on those would hit
  // keys the operator cannot see. `selectedIds` itself is left untouched, so
  // clearing the filter restores the selection it had.
  const batchSelection = $derived(
    visibleSelection(
      visibleKeys.map((k) => k.id),
      selectedIds
    )
  )
  const isFiltered = $derived(isListFiltered(controls))
  const tokenChipWidth = $derived(chipWidthFor(visibleKeys))

  function renderedKey(k: APIKey): string {
    return renderedKeyFor(withRotatedSecret(k, rotatedSecrets), shownKeyIds)
  }

  // Issue #310: Copy used to take `renderedKey`, which resolves to the masked
  // `keyDisplay` for every row that was not already revealed — so copying a key
  // straight off a freshly loaded dashboard put `sk-c07…c93e` on the clipboard
  // and the pasted credential 401'd. Copying a secret must not depend on whether
  // it happened to be on screen, so it reads the plaintext and ignores the
  // reveal state.
  //
  // A row with no plaintext (an engine-key caller, or a pre-#199 row whose
  // secret was hashed away) has nothing to copy. Falling back to the mask would
  // put an unusable string on the clipboard silently, so it is reported instead.
  async function handleCopy(k: APIKey) {
    const secret = secretOf(withRotatedSecret(k, rotatedSecrets))
    if (!secret) {
      notifications.error(
        'The full key for this entry is not stored, so it cannot be copied. Regenerate it to get a usable secret.'
      )
      return
    }
    await copy(secret, k.id)
  }

  // Revealing a secret is temporary. An operator reveals a key to read it or
  // paste it, then walks away from the screen — and a plaintext left on a
  // dashboard is the failure mode this whole mask exists to prevent. So the
  // reveal closes itself after REVEAL_MS unless the operator hides it sooner.
  //
  // The timer is per key and replaced on each reveal, so revealing the same key
  // twice does not leave a stale timer that hides it mid-read.
  const REVEAL_MS = 5000
  let revealTimers = new Map<string, ReturnType<typeof setTimeout>>()
  function toggleShow(id: string) {
    const next = new Set(shownKeyIds)
    if (next.has(id)) {
      next.delete(id)
      clearRevealTimer(id)
    } else {
      next.add(id)
      clearRevealTimer(id)
      revealTimers.set(
        id,
        setTimeout(() => {
          const after = new Set(shownKeyIds)
          after.delete(id)
          shownKeyIds = after
          revealTimers.delete(id)
        }, REVEAL_MS)
      )
    }
    shownKeyIds = next
  }
  function clearRevealTimer(id: string) {
    const existing = revealTimers.get(id)
    if (existing !== undefined) {
      clearTimeout(existing)
      revealTimers.delete(id)
    }
  }
  // A reveal timer must not outlive the component: navigating away with a key
  // revealed would otherwise fire into an unmounted tree.
  onDestroy(() => {
    for (const timer of revealTimers.values()) clearTimeout(timer)
    revealTimers.clear()
  })
  function toggleExpanded(id: string) {
    const next = new Set(expandedIds)
    if (next.has(id)) next.delete(id)
    else next.add(id)
    expandedIds = next
  }

  async function copy(text: string, id: string) {
    const ok = await copyToClipboard(text)
    if (!ok) {
      notifications.error('Clipboard access was blocked by the browser.')
      return
    }
    copiedId = id
    setTimeout(() => {
      if (copiedId === id) copiedId = null
    }, 2000)
  }

  // Clearing a spent budget is the recoverable direction — the usage history
  // stays, the key just stops being charged for it — so it runs without a
  // confirmation, unlike a rotate or a delete.
  function handleResetQuota(k: APIKey) {
    return runExclusive(k.id, async () => {
      const res = await api.resetApiKeyQuota(k.id)
      notifications.success(
        `Token budget reset for "${keyLabel(k)}": ${compactTokens(res.usedTokens)} of ${compactTokens(res.tokenQuota)} spent.`
      )
      onRefresh?.()
    })
  }

  async function runExclusive(id: string, work: () => Promise<void>) {
    if (busyId !== null) return
    busyId = id
    try {
      await work()
    } catch (err) {
      notifications.error(err instanceof Error ? err.message : String(err))
    } finally {
      busyId = null
    }
  }

  function handleToggle(k: APIKey) {
    return runExclusive(k.id, async () => {
      await api.setApiKeyActive(k.id, !isActive(k))
      onRefresh?.()
    })
  }

  async function handleRotate(k: APIKey) {
    // Rotating invalidates the current secret immediately, so it is confirmed
    // rather than fired from a menu click.
    if (
      !(await showConfirmDialog(
        `Replace the secret for "${keyLabel(k)}"? The current key stops working immediately.`,
        { title: 'Replace secret', confirmLabel: 'Replace', destructive: true }
      ))
    )
      return
    await runExclusive(k.id, async () => {
      const res = await api.rotateApiKey(k.id)
      if (!res.key) throw new Error('Regenerate returned no secret; the key was not replaced.')
      rotatedSecrets = { ...rotatedSecrets, [k.id]: res.key }
      // Reveal the new secret once so it can be copied now;
      // the list refresh only ever returns the mask.
      if (!shownKeyIds.has(k.id)) toggleShow(k.id)
      notifications.success('New secret generated — copy it now; it is shown once.')
      onRefresh?.()
    })
  }

  async function handleDelete(k: APIKey) {
    if (
      !(await showConfirmDialog(`Permanently delete "${keyLabel(k)}"? This cannot be undone.`, {
        title: 'Delete key',
        confirmLabel: 'Delete',
        destructive: true,
      }))
    )
      return
    await runExclusive(k.id, async () => {
      await api.deleteApiKey(k.id)
      onRefresh?.()
    })
  }

  function handleEditKey(k: APIKey) {
    editKey = k
  }

  // Saves the key's display metadata through the policy PUT. The partial body
  // leaves every governance column alone; the list is stale until the parent
  // re-reads it, so the dialog closes and a refresh follows. A refused save
  // keeps the dialog open with the server's message, so nothing the operator
  // typed is lost to a 400.
  async function handleSaveKeyEdit(editName: string, editNote: string) {
    if (!editKey || editName.trim() === '') return
    const target = editKey
    try {
      await api.updateApiKeyPolicy(target.id, keyEditPayload(editName, editNote))
      editKey = null
      onRefresh?.()
    } catch (err) {
      notifications.error(err instanceof Error ? err.message : String(err))
    }
  }

  // Toggle batch actions stay one request per key — they have no bulk endpoint.
  // Delete rides the single bulk call (#2659), whose per-key failures surface
  // in the same tally, and a single rejected key still cannot roll back the
  // keys that already succeeded.
  function idLabel(id: string): string {
    const row = apiKeys.find((k) => k.id === id)
    return row ? keyLabel(row) : id
  }

  function finishBatch(verb: string, outcome: KeyOutcome) {
    selectedIds = outcome.failed > 0 ? outcome.failedIds : []
    const summary = batchSummary(verb, outcome)
    if (outcome.failed > 0) notifications.error(summary)
    else notifications.success(summary)
    onRefresh?.()
  }

  async function runBatchAction(verb: string, action: (id: string) => Promise<unknown>) {
    if (batchBusy) return
    batchBusy = true
    try {
      finishBatch(verb, await runBatch(batchSelection, action, idLabel))
    } finally {
      batchBusy = false
    }
  }

  async function batchDelete() {
    const names = batchSelection
      .map((id) => apiKeys.find((k) => k.id === id))
      .filter((k): k is APIKey => Boolean(k))
      .map(keyLabel)
    if (
      !(await showConfirmDialog(
        `Delete ${names.length} key(s)? ${names.join(', ')}. This cannot be undone.`,
        { title: 'Delete keys', confirmLabel: 'Delete', destructive: true }
      ))
    )
      return
    if (batchBusy) return
    batchBusy = true
    try {
      const { deleted, failed } = await api.bulkDeleteApiKeys([...batchSelection])
      finishBatch('deleted', {
        ok: deleted.length,
        failed: failed.length,
        failedIds: failed.map((f) => f.id),
        failedLabels: failed.map((f) => idLabel(f.id)),
      })
    } finally {
      batchBusy = false
    }
  }
</script>

<Card padding="xs" class="space-y-1.5">
  <!-- Compact single-line header, same stack as API Endpoint above. -->
  <div class="flex h-6 items-center gap-1.5">
    <Key class="w-4 h-4 shrink-0 text-brand-500" />
    <h2 class="shrink-0 text-sm font-semibold text-text-main leading-none">API Keys</h2>
    <p class="hidden min-w-0 truncate text-xs text-text-muted leading-none sm:block">
      Manage Bearer tokens for clients connecting to this endpoint
    </p>
  </div>

  {#if apiKeys.length === 0}
    <div class="text-center py-3 space-y-3">
      <div
        class="inline-flex items-center justify-center w-14 h-14 rounded-full bg-brand-500/10 text-brand-500"
      >
        <Key class="w-7 h-7" />
      </div>
      <div class="space-y-1">
        <p class="text-text-main font-medium text-sm">No API keys yet</p>
        <p class="text-xs text-text-muted">Create your first API key to get started</p>
      </div>
      <!-- The action the empty state invites. It used to live only in the
           populated branch, so an operator with no keys read "create your
           first API key" with no button to do it from — the ribbon, the search
           row and Create Key are all inside the {:else} below. -->
      <button
        type="button"
        onclick={() => onCreate?.()}
        aria-label="Create Key"
        class="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg bg-brand-500 hover:bg-brand-600 text-white text-xs font-semibold transition cursor-pointer"
      >
        <Plus class="w-3.5 h-3.5" />
        <span>Create Key</span>
      </button>
    </div>
  {:else}
    <ApiKeysToolbar
      {apiKeys}
      bind:activePill
      bind:requestsPill
      bind:tokensPill
      bind:unusedPill
      bind:searchTerm
      bind:sortKey
      {isFiltered}
      {batchSelection}
      {batchBusy}
      {onCreate}
      onBatchEnable={() => runBatchAction('enabled', (id) => api.setApiKeyActive(id, true))}
      onBatchPause={() => runBatchAction('paused', (id) => api.setApiKeyActive(id, false))}
      onBatchDelete={batchDelete}
      onClearSelection={() => (selectedIds = [])}
    />

    {#snippet keyActions(k: APIKey, fullWidth = false)}
      {const active = $derived(isActive(k))}
      <Menu
        label={`Actions for ${keyLabel(k)}`}
        triggerIcon="more_horiz"
        hideLabel={!fullWidth}
        {fullWidth}
        minWidth="13rem"
      >
        <MenuItem label="Edit name & note" icon="edit" onSelect={() => handleEditKey(k)} />
        <MenuItem label="Edit key & policy" icon="tune" onSelect={() => (policyKey = k)} />
        <MenuItem
          label="Regenerate secret"
          icon="autorenew"
          disabled={busyId !== null}
          onSelect={() => handleRotate(k)}
        />

        {#if (k.tokenQuota ?? 0) > 0}
          <!-- Metered keys get a reset (#365), and it is offered whether or not
               the budget is spent: an operator raising a ceiling for next month
               wants the same control as one clearing an exhausted key. The note
               says what will be cleared. -->
          <MenuItem
            label="Reset token quota"
            icon="restart_alt"
            note={compactTokens(k.usedTokens ?? 0)}
            disabled={busyId !== null}
            onSelect={() => handleResetQuota(k)}
          />
        {/if}

        <div class="my-1 border-t border-border-subtle" role="separator"></div>

        <MenuItem
          label={active ? 'Pause key' : 'Resume key'}
          icon={active ? 'pause' : 'play_arrow'}
          disabled={busyId !== null}
          onSelect={() => handleToggle(k)}
        />

        <div class="my-1 border-t border-border-subtle" role="separator"></div>

        <MenuItem
          label="Delete key"
          icon="delete"
          danger
          disabled={busyId !== null}
          onSelect={() => handleDelete(k)}
        />
      </Menu>
    {/snippet}

    <!-- Issue #199 collapses status, policy and created date into one
         multi-line cell. KeiRouter keeps plan/access as a single
         middot-separated line (Keys.tsx:206-212); the stacked layout here is
         the requested divergence, with the same rhythm: content line first,
         muted `Created …` beneath. -->

    <!--
      Keys render as a grid of collapsible cards, not a table.

      The table was five columns wide by construction, so at a phone width the
      scroll box held 500px of content with the policy and actions columns
      outside the viewport, and the secret cell broke one character per line.
      The card grid carries the same facts in the width a phone actually has,
      and it scales to desktop without a second layout to keep in sync.

      Each card collapses. An operator with a dozen keys reads the list as names
      and status; the secret, the policy badges and the usage meter are detail
      that only matters for the key being worked on. Collapsing keeps the list
      scannable without hiding anything behind a navigation step — the header
      is the toggle, so expanding is one click on the row already being read.

      The card uses this repo's own tokens throughout. The design it is ported
      from used an emerald accent and a purple secondary; both are dropped here
      because the dashboard has one accent (terracotta, --color-brand-500) and a
      second hue on one card type reads as a different kind of thing rather than
      a different environment.
    -->
    <!-- Cells shared by the desktop table and the mobile card. Both layouts
         show the same facts, so they render the same snippets — a card cannot
         drift from its table row. -->
    {#snippet secretCell(k: APIKey, chipWidth?: string)}
      {const shown = $derived(shownKeyIds.has(k.id))}
      <!-- One chip holding the secret and its two verbs. The token, the reveal
           toggle and copy were three separate elements before, which read as
           three controls and cost the token most of the column width on a
           narrow table. Inside one bordered chip they are one thing: the value
           with the two actions that apply to it.

           The two buttons sit at the right edge and never move: `ml-auto` on the
           first of them pushes the pair to the end regardless of how much room
           the token takes, so the eye and copy stay where an operator expects
           them on every row instead of drifting with the length of each secret.
           The token gets whatever is left and truncates.

           Reveal and copy stay inline rather than in the overflow menu because
           they are the verbs used constantly — hiding them behind a menu made
           the common path slower. -->
      <div
        class="flex items-center gap-1.5 min-w-0 bg-bg border border-border rounded-lg pl-2.5 pr-1 py-1 {chipWidth
          ? ''
          : 'w-full'}"
        style={chipWidth ? `width:${chipWidth}` : ''}
      >
        <code
          class="font-mono text-[11px] text-text-main break-all sm:truncate select-all min-w-0 flex-1"
        >
          {shown ? renderedKey(k) : maskSecret(renderedKey(k))}
        </code>
        {#if isRevealable(withRotatedSecret(k, rotatedSecrets))}
          <button
            type="button"
            onclick={() => toggleShow(k.id)}
            class="shrink-0 ml-auto p-2.5 sm:p-1 rounded-md text-text-muted hover:text-text-main hover:bg-surface-2 transition-colors cursor-pointer"
            aria-label={shown ? `Hide key ${keyLabel(k)}` : `Show key ${keyLabel(k)}`}
            title={shown ? 'Hide key' : 'Show key'}
          >
            {#if shown}
              <EyeOff class="w-3.5 h-3.5" />
            {:else}
              <Eye class="w-3.5 h-3.5" />
            {/if}
          </button>
        {/if}
        <button
          type="button"
          onclick={() => handleCopy(k)}
          class="shrink-0 p-2.5 sm:p-1 rounded-md text-text-muted hover:text-brand-500 hover:bg-surface-2 transition-colors cursor-pointer"
          aria-label={`Copy key ${keyLabel(k)}`}
          title="Copy key"
        >
          {#if copiedId === k.id}
            <Check class="w-3.5 h-3.5 text-success" />
          {:else}
            <Copy class="w-3.5 h-3.5" />
          {/if}
        </button>
      </div>
    {/snippet}
    {#snippet policyCell(k: APIKey)}
      {const badges = $derived(policyBadges(k))}
      <div class="flex flex-wrap items-center gap-1">
        {#if badges.length === 0}
          <span class="text-text-subtle text-[11px]">unrestricted</span>
        {:else}
          {#each badges as badge (badge.label)}
            <span
              class="px-1.5 py-0.5 rounded text-[10px] border {badge.tone === 'danger'
                ? 'bg-danger/10 text-danger border-danger/20'
                : 'bg-info/10 text-info border-info/20'}"
            >
              {badge.label}
            </span>
          {/each}
        {/if}
      </div>
      <p class="mt-0.5 text-[11px] text-text-subtle">
        Created {k.createdAt ? new Date(k.createdAt).toLocaleDateString() : '—'}
        {#if (k.usedCount ?? 0) > 0}
          · {(k.usedCount ?? 0).toLocaleString()} req
        {/if}
      </p>
    {/snippet}
    {#snippet usageCell(k: APIKey)}
      {const quota = $derived(k.tokenQuota ?? 0)}
      {const used = $derived(k.usedTokens ?? 0)}
      {#if quota > 0}
        <div class="space-y-1 min-w-[110px]">
          <div class="flex justify-between items-center text-[11px]">
            <span class="text-text-muted">Budget</span>
            <span class="text-text-main font-medium font-mono">
              {compactTokens(used)}
              <span class="text-text-subtle">/ {compactTokens(quota)}</span>
            </span>
          </div>
          <div
            class="w-full bg-surface-2 rounded-full h-1.5 overflow-hidden border border-border/50"
          >
            <div
              class="h-1.5 rounded-full transition-[color,background-color,border-color,opacity,transform] {used >=
              quota
                ? 'bg-danger'
                : 'bg-brand-500'}"
              style="width: {Math.min(100, Math.round((used / quota) * 100))}%"
            ></div>
          </div>
        </div>
      {:else}
        <span class="text-text-subtle text-[11px]">unmetered</span>
      {/if}
    {/snippet}
    {#snippet statusCell(k: APIKey)}
      {const active = $derived(isActive(k))}
      <span
        class="inline-flex items-center gap-1.5 text-[11px] font-medium {active
          ? 'text-success'
          : 'text-text-muted'}"
      >
        <span
          class="w-1.5 h-1.5 rounded-full {active ? 'bg-success' : 'bg-danger opacity-60'}"
        ></span>
        {active ? 'Active' : 'Paused'}
      </span>
    {/snippet}
    {#if visibleKeys.length === 0}
      <!-- No match. This is a different situation from having no keys at all,
           and the two need different actions: the first is "widen the search",
           the second is "create a key". Saying "no API keys yet" to someone who
           has twelve and typed the wrong name sends them to the wrong button. -->
      <div class="text-center py-3 space-y-3">
        <div
          class="inline-flex items-center justify-center w-12 h-12 rounded-full bg-surface-2 text-text-muted"
        >
          <Search class="w-6 h-6" />
        </div>
        <div class="space-y-1">
          <p class="text-text-main font-medium text-sm">No keys match</p>
          <p class="text-xs text-text-muted">Nothing matches the current search and filters.</p>
        </div>
        <button
          type="button"
          onclick={() => {
            searchTerm = ''
            activePill = 'off'
            requestsPill = 'off'
            tokensPill = 'off'
            unusedPill = 'off'
          }}
          class="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-border bg-surface-2 hover:bg-surface-3 text-xs font-semibold text-text-main transition cursor-pointer"
        >
          <RotateCcw class="w-3.5 h-3.5" />
          Clear filters
        </button>
      </div>
    {:else}
      <ul class="md:hidden grid grid-cols-1 gap-3">
        {#each visibleKeys as k (k.id)}
          {const active = $derived(isActive(k))}
          {const expanded = $derived(expandedIds.has(k.id))}
          <li
            class="rounded-lg border border-border bg-surface-2/40 overflow-hidden {active
              ? ''
              : 'opacity-70'}"
          >
            <!-- Header: the whole row is the toggle. A button rather than a div
               with onclick, so it is reachable by keyboard and announced as a
               control. -->
            <button
              type="button"
              onclick={() => toggleExpanded(k.id)}
              aria-expanded={expanded}
              class="w-full flex items-center gap-2 p-3 text-left cursor-pointer hover:bg-surface-2/60 transition-colors"
            >
              <input
                type="checkbox"
                checked={selectedIds.includes(k.id)}
                aria-label={`Select ${keyLabel(k)}`}
                onclick={(e) => e.stopPropagation()}
                onchange={() => (selectedIds = toggleOne(selectedIds, k.id))}
                class="size-3.5 shrink-0 rounded border-border/60 accent-[var(--primary)] cursor-pointer"
              />
              <span class="min-w-0 flex-1 flex flex-col">
                <span class="text-sm font-semibold text-text-main truncate">
                  {k.name || 'Client Token'}
                </span>
                <!-- The note lives under the name it annotates, on both layouts.
                   A whitespace-only note renders nothing rather than a blank
                   line, and the full text is the cell's tooltip. -->
                {#if keyNote(k)}
                  <span
                    class="max-w-[180px] truncate text-[11px] text-text-muted"
                    title={keyNote(k)}
                  >
                    {keyNote(k)}
                  </span>
                {/if}
              </span>
              <!-- KeiRouter's StatusPill: a bare dot plus a label, not a filled
                 badge. A paused key reads at a glance without spending a
                 column on it. -->
              <span
                class="inline-flex shrink-0 items-center gap-1.5 text-[11px] font-medium {active
                  ? 'text-success'
                  : 'text-text-muted'}"
              >
                <span
                  class="w-1.5 h-1.5 rounded-full {active ? 'bg-success' : 'bg-danger opacity-60'}"
                ></span>
                {active ? 'Active' : 'Paused'}
              </span>
              <span
                class="shrink-0 text-text-muted transition-transform {expanded ? 'rotate-180' : ''}"
                aria-hidden="true"
              >
                <ChevronDown class="w-4 h-4" />
              </span>
            </button>

            {#if expanded}
              <div class="px-3 pb-3 space-y-3 border-t border-border-subtle pt-3">
                <!-- The same cells the desktop table renders, so a card cannot
                   drift from its row. -->
                {@render secretCell(k)}
                {@render policyCell(k)}
                {@render usageCell(k)}
                <!-- Footer actions. Regenerate sits on the left because it is the
                   one verb an operator reaches for without reading the menu;
                   the rest stay behind the overflow menu. -->
                <div
                  class="flex items-center justify-between gap-2 pt-2 border-t border-border-subtle"
                >
                  <button
                    type="button"
                    onclick={() => handleRotate(k)}
                    class="text-[11px] text-text-muted hover:text-text-main px-2 py-1 rounded-lg hover:bg-surface-2 transition-colors inline-flex items-center gap-1.5 cursor-pointer"
                  >
                    <RotateCw class="w-3.5 h-3.5" />
                    Regenerate
                  </button>
                  {@render keyActions(k)}
                </div>
              </div>
            {/if}
          </li>
        {/each}
      </ul>

      <!-- Desktop: the table. It is the layout an operator with a dozen keys
         works in — one row per key, five columns, no expanding — because
         scanning a list of names and statuses is what the table is for and the
         card's collapse step is friction there.

         Below `md` the card grid takes over. A row is five columns wide by
         construction, so at a phone width (390px, ~292px of card width) the
         table's scroll box held 500px of content: the policy and actions
         columns sat outside the viewport with no way to reach them, and the
         secret cell broke one character per line.

         Both layouts render the same snippets, so a card cannot drift from its
         table row. -->
      <div class="hidden md:block overflow-x-auto">
        <table class="w-full text-left text-xs">
          <thead>
            <tr
              class="border-b border-border text-text-subtle font-code uppercase text-[10px] tracking-wider"
            >
              <th class="w-8 py-2 pl-3">
                <input
                  type="checkbox"
                  checked={
                    batchSelection.length > 0 && batchSelection.length === visibleKeys.length
                  }
                  aria-label="Select all keys"
                  onchange={() => {
                    selectedIds =
                      batchSelection.length === visibleKeys.length
                        ? []
                        : visibleKeys.map((k) => k.id)
                  }}
                  class="size-3.5 rounded border-border/60 accent-[var(--primary)] cursor-pointer"
                />
              </th>
              <th class="py-2 px-3">Key</th>
              <th class="py-2 px-3">Token</th>
              <th class="py-2 px-3">Policy &amp; created</th>
              <th class="py-2 px-3">Usage</th>
              <th class="py-2 px-3 text-right">Actions</th>
            </tr>
          </thead>
          <tbody class="divide-y divide-border/40">
            {#each visibleKeys as k (k.id)}
              {const active = $derived(isActive(k))}
              <tr class="align-top transition hover:bg-surface-2/40 {active ? '' : 'opacity-70'}">
                <td class="py-2 pl-3">
                  <input
                    type="checkbox"
                    checked={selectedIds.includes(k.id)}
                    aria-label={`Select ${keyLabel(k)}`}
                    onchange={() => (selectedIds = toggleOne(selectedIds, k.id))}
                    class="mt-1 size-3.5 rounded border-border/60 accent-[var(--primary)] cursor-pointer"
                  />
                </td>
                <td class="py-2 px-3">
                  <div class="flex items-center gap-2 min-w-0">
                    <p class="text-sm font-semibold text-text-main truncate max-w-[150px]">
                      {k.name || 'Client Token'}
                    </p>
                    {@render statusCell(k)}
                  </div>
                  <!-- The note under the key it annotates. The full text is the
                     cell's tooltip; a whitespace-only note renders nothing. -->
                  {#if keyNote(k)}
                    <p
                      class="mt-1 max-w-[220px] truncate text-[11px] text-text-muted"
                      title={keyNote(k)}
                    >
                      {keyNote(k)}
                    </p>
                  {/if}
                </td>
                <td class="py-2 px-3">
                  {@render secretCell(k, tokenChipWidth)}
                </td>
                <td class="py-2 px-3">
                  {@render policyCell(k)}
                </td>
                <td class="py-2 px-3">
                  {@render usageCell(k)}
                </td>
                <td class="py-2 px-3">
                  <div class="flex items-center justify-end">
                    {@render keyActions(k)}
                  </div>
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
  {/if}
</Card>

{#if policyKey}
  <ApiKeyPolicyModal
    apiKey={policyKey}
    onClose={() => (policyKey = null)}
    onSaved={() => {
      /* The rename lives in the same dialog, so the list is stale until the
         parent re-reads it. */
      policyKey = null
      onRefresh?.()
    }}
  />
{/if}

<ApiKeyEditModal {editKey} onClose={() => (editKey = null)} onSave={handleSaveKeyEdit} />
