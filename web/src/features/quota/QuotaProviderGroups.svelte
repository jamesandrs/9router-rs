<script lang="ts">
  import { showConfirmDialog } from '../../shared/lib/alertDialog'
  import {
    api,
    type AutoClawCheckinResult,
    type MiniMaxCheckinResult,
    type ProviderConnection,
  } from '../../api/client'
  import { moveBeforeInList, moveInList } from '../../shared/lib/orderList'
  import { getIconPath } from '../connections/types'
  import ClaudeCacheTtl from './ClaudeCacheTtl.svelte'
  import QuotaConnectionCard from './QuotaConnectionCard.svelte'
  import {
    PROVIDER_ORDER_STORAGE_KEY,
    getQuotaCache,
    providerLabel,
    type AutoPingProvider,
    type AutoPingScheduleEntry,
    type ProviderConnectionGroup,
    type QuotaEntry,
    type QuotaVisibility,
  } from './types'

  interface Props {
    groupedConnections: ProviderConnectionGroup<ProviderConnection>[]
    providerOrder: string[]
    connections: ProviderConnection[]
    quotaData: Record<string, QuotaEntry>
    quotaCache: Record<string, QuotaEntry>
    quotaLoading: Record<string, boolean>
    quotaErrors: Record<string, string>
    minimaxCheckins: Record<string, MiniMaxCheckinResult>
    minimaxCheckinBusy: Record<string, boolean>
    autoclawCheckins: Record<string, AutoClawCheckinResult>
    autoclawCheckinBusy: Record<string, boolean>
    deletingId: string | null
    togglingId: string | null
    quotaSortMode: string
    quotaVisibility: QuotaVisibility
    autoPingMaps: Record<AutoPingProvider, Record<string, boolean>>
    autoPingSchedules: Record<AutoPingProvider, Record<string, AutoPingScheduleEntry>>
    autoPingEditing: ProviderConnection | null
    resetRequest: { kind: 'codex' | 'glm' | 'zcode'; conn: ProviderConnection | null; n: number }
    resetCreditConsuming: boolean
    glmResetCardConsuming: boolean
    zcodeClaimConsuming: boolean
    onEditConnection: (conn: ProviderConnection) => void
    onRefreshProvider: (connectionId: string, provider: string) => Promise<void>
    onLoadQuotaPage: () => Promise<void>
    onFetchQuota: (connectionId: string, provider: string, options?: { force?: boolean }) => Promise<void>
  }

  let {
    groupedConnections,
    providerOrder = $bindable(),
    connections = $bindable(),
    quotaData,
    quotaCache,
    quotaLoading,
    quotaErrors,
    minimaxCheckins = $bindable(),
    minimaxCheckinBusy = $bindable(),
    autoclawCheckins = $bindable(),
    autoclawCheckinBusy = $bindable(),
    deletingId = $bindable(),
    togglingId = $bindable(),
    quotaSortMode,
    quotaVisibility = $bindable(),
    autoPingMaps = $bindable(),
    autoPingSchedules = $bindable(),
    autoPingEditing = $bindable(),
    resetRequest = $bindable(),
    resetCreditConsuming,
    glmResetCardConsuming,
    zcodeClaimConsuming,
    onEditConnection,
    onRefreshProvider,
    onLoadQuotaPage,
    onFetchQuota,
  }: Props = $props()

  let dragProvider = $state<string | null>(null)
  let dragTargetProvider = $state<{ id: string; before: boolean } | null>(null)

  async function handleDeleteConnection(id: string): Promise<void> {
    if (!(await showConfirmDialog('Delete this connection?', { title: 'Delete connection', confirmLabel: 'Delete', destructive: true }))) return
    deletingId = id
    try {
      await api.deleteConnection(id)
      const cache = getQuotaCache()
      if (cache[id]) {
        delete cache[id]
        try {
          window.localStorage.setItem('quotaCacheData', JSON.stringify(cache))
        } catch (e) {
          console.error('Error deleting cache entry:', e)
        }
      }
      // Reconcile page after delete (stay on page or move back if empty)
      await onLoadQuotaPage()
    } catch (error) {
      console.error('Error deleting connection:', error)
    } finally {
      deletingId = null
    }
  }

  async function handleToggleConnectionActive(id: string, nextActive: boolean): Promise<void> {
    togglingId = id
    try {
      await api.updateConnection(id, { isActive: nextActive ? 1 : 0 })
      connections = connections.map((c) =>
        c.id === id ? { ...c, isActive: nextActive ? 1 : 0 } : c,
      )
      // A toggle changes what the row's quota means: a newly enabled account
      // has no reading yet, and a disabled one stops spending. Refetch this
      // row now instead of leaving it empty or stale until auto-refresh
      // (9router-pro v0.5.109-pro.16).
      // Turned-off connections keep their last cached reading; nothing to
      // fetch. Turning back on: refetch immediately (force).
      if (nextActive) await onFetchQuota(id, connections.find((c) => c.id === id)?.provider || '', { force: true })
    } catch (error) {
      console.error('Error updating connection status:', error)
    } finally {
      togglingId = null
    }
  }

  let collapsedProviders = $state<Record<string, boolean> | null>(null)
  let groupCollapsed = $derived.by<Record<string, boolean>>(() => {
    if (collapsedProviders !== null) return collapsedProviders
    const initial: Record<string, boolean> = {}
    groupedConnections.forEach((group, index) => {
      initial[group.provider] = index !== 0
    })
    return initial
  })
  function toggleProviderGroup(provider: string): void {
    const base = groupCollapsed
    collapsedProviders = { ...base, [provider]: !base[provider] }
  }

  // ─── Provider section order ────────────────────────────────────────────────
  function saveProviderOrder(next: string[]): void {
    providerOrder = next
    try {
      window.localStorage.setItem(PROVIDER_ORDER_STORAGE_KEY, JSON.stringify(next))
    } catch {
      // Private mode or a full quota: the sections still reorder for this visit.
    }
  }
  // The rendered list is the arrangement's source of truth: it already carries
  // every provider on screen in the operator's saved order, so a move is one
  // step over the list they can see and the result is saved whole.
  function currentProviderList(): string[] {
    return groupedConnections.map((group) => group.provider)
  }
  function moveProvider(provider: string, delta: -1 | 1): void {
    const list = currentProviderList()
    if (list.indexOf(provider) < 0) return
    saveProviderOrder(moveInList(list, provider, delta))
  }
  function startProviderDrag(event: DragEvent, provider: string): void {
    dragProvider = provider
    dragTargetProvider = null
    if (event.dataTransfer) {
      event.dataTransfer.effectAllowed = 'move'
      event.dataTransfer.setData('text/plain', provider)
    }
  }
  // Which half of the header the pointer is over decides whether the section
  // lands above or below it, which is the only drop feedback the list needs.
  function trackProviderDrop(event: DragEvent, provider: string): void {
    if (!dragProvider || dragProvider === provider) return
    event.preventDefault()
    if (event.dataTransfer) event.dataTransfer.dropEffect = 'move'
    const rect = (event.currentTarget as HTMLElement).getBoundingClientRect()
    dragTargetProvider = { id: provider, before: event.clientY < rect.top + rect.height / 2 }
  }
  function leaveProviderDrop(event: DragEvent, provider: string): void {
    const row = event.currentTarget as HTMLElement
    if (dragTargetProvider?.id === provider && !row.contains(event.relatedTarget as Node | null)) {
      dragTargetProvider = null
    }
  }
  function dropOnProvider(event: DragEvent, provider: string): void {
    if (!dragProvider) return
    event.preventDefault()
    const before = dragTargetProvider?.id === provider ? dragTargetProvider.before : true
    saveProviderOrder(moveBeforeInList(currentProviderList(), dragProvider, provider, before))
    endProviderDrag()
  }
  function endProviderDrag(): void {
    dragProvider = null
    dragTargetProvider = null
  }
</script>

    <!-- Provider groups: collapsible sections, two columns per section -->
    <div class="space-y-3">
      {#each groupedConnections as group, groupIndex (group.provider)}
        <section>
          <!-- The section header is both the collapse toggle and the drag target:
               the handle on the left starts a drag, the rest of the row toggles.
               A drop lands the dragged section above or below this one. -->
          <div
            class="group/header relative mb-3 flex items-center gap-1 rounded-lg px-1 py-1 {dragProvider ===
            group.provider
              ? 'opacity-40'
              : ''}"
            data-provider={group.provider}
            role="group"
            aria-label="{providerLabel(group.provider)} section"
            ondragover={(event) => trackProviderDrop(event, group.provider)}
            ondragleave={(event) => leaveProviderDrop(event, group.provider)}
            ondrop={(event) => dropOnProvider(event, group.provider)}
          >
            {#if dragTargetProvider?.id === group.provider && dragProvider !== group.provider}
              <div
                class="pointer-events-none absolute inset-x-0 h-0.5 bg-primary {dragTargetProvider?.before
                  ? 'top-0'
                  : 'bottom-0'}"
              ></div>
            {/if}
            <span
              class="material-symbols-outlined cursor-grab text-[15px] text-text-subtle active:cursor-grabbing"
              title="Drag to reorder"
              aria-hidden="true"
              draggable="true"
              ondragstart={(event) => startProviderDrag(event, group.provider)}
              ondragend={endProviderDrag}>drag_indicator</span
            >
            <button
              type="button"
              onclick={() => toggleProviderGroup(group.provider)}
              aria-expanded={!groupCollapsed[group.provider]}
              class="flex min-w-0 flex-1 items-center gap-2 rounded-lg py-0.5 text-left transition-colors hover:text-primary"
            >
              <span
                class="material-symbols-outlined text-lg text-text-muted transition-transform {groupCollapsed[
                  group.provider
                ]
                  ? ''
                  : 'rotate-90'}"
              >
                chevron_right
              </span>
              <img src={getIconPath(group.provider)} alt="" class="h-5 w-5 rounded" />
              <span class="truncate text-sm font-semibold text-text-main"
                >{providerLabel(group.provider)}</span
              >
              <span
                class="rounded-full bg-surface-2 px-2 py-0.5 text-[11px] font-medium text-text-muted"
              >
                {group.connections.length}
              </span>
            </button>
            <!-- Arrow buttons are the keyboard path: a drag is mouse-only. -->
            <div
              class="flex items-center gap-0.5 opacity-0 transition-opacity group-hover/header:opacity-100 focus-within:opacity-100"
            >
              <button
                type="button"
                title="Move {providerLabel(group.provider)} up"
                aria-label="Move {providerLabel(group.provider)} up"
                disabled={groupIndex === 0}
                onclick={() => moveProvider(group.provider, -1)}
                class="rounded p-0.5 text-text-subtle transition-colors hover:text-primary disabled:cursor-default disabled:opacity-30 disabled:hover:text-text-subtle"
              >
                <span class="material-symbols-outlined text-[16px]">arrow_upward</span>
              </button>
              <button
                type="button"
                title="Move {providerLabel(group.provider)} down"
                aria-label="Move {providerLabel(group.provider)} down"
                disabled={groupIndex === groupedConnections.length - 1}
                onclick={() => moveProvider(group.provider, 1)}
                class="rounded p-0.5 text-text-subtle transition-colors hover:text-primary disabled:cursor-default disabled:opacity-30 disabled:hover:text-text-subtle"
              >
                <span class="material-symbols-outlined text-[16px]">arrow_downward</span>
              </button>
            </div>
          </div>
          {#if !groupCollapsed[group.provider]}
            {#if group.provider === 'claude'}
              <div class="mb-3">
                <ClaudeCacheTtl />
              </div>
            {/if}
            <div class="grid grid-cols-1 gap-3 md:grid-cols-2">
              {#each group.connections as conn (conn.id)}
              <QuotaConnectionCard
              {conn}
              {quotaData}
              {quotaCache}
              {quotaLoading}
              {quotaErrors}
              bind:minimaxCheckins
              bind:minimaxCheckinBusy
              bind:autoclawCheckins
              bind:autoclawCheckinBusy
              {deletingId}
              {togglingId}
              {quotaSortMode}
              bind:quotaVisibility
              bind:autoPingMaps
              bind:autoPingSchedules
              bind:autoPingEditing
              bind:resetRequest
              {resetCreditConsuming}
              {glmResetCardConsuming}
              {zcodeClaimConsuming}
                onEditConnection={onEditConnection}
                onRefreshProvider={onRefreshProvider}
                onDeleteConnection={handleDeleteConnection}
                onToggleConnectionActive={handleToggleConnectionActive}
              />
              {/each}
            </div>
          {/if}
        </section>
      {/each}
    </div>
