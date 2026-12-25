<script lang="ts">
  // Port of upstream src/app/(dashboard)/dashboard/proxy-pools/page.js
  import { onMount } from 'svelte'
  import Button from '../../shared/ui/Button.svelte'
  import Modal from '../../shared/ui/Modal.svelte'
  import { api, getAuthHeaders, type ProxyPool } from '../../api/client'
  import { notifications } from '../../shared/lib/notifications'
  import { parseProxyLine } from '../../shared/lib/proxy-import'
  import {
    importDedupeKey,
    isFailedStatus,
    normalizeFormData,
    sortPools,
    type PoolForm,
  } from './helpers'
  import ProxyPoolsHeader from './ProxyPoolsHeader.svelte'
  import ProxyPoolListCard from './ProxyPoolListCard.svelte'
  import RelayDeployModals from './RelayDeployModals.svelte'
  import ProxyPoolFormModal from './ProxyPoolFormModal.svelte'

  interface BulkOutcome {
    ok: number
    blocked: number
    failed: number
  }

  let proxyPools = $state<ProxyPool[]>([])
  let loading = $state(true)
  let loadError = $state('')
  let showFormModal = $state(false)
  // Which half of the add dialog is showing. Adding one pool by hand and adding
  // a pasted list were two separate modals opened by two separate buttons; they
  // are one task, so they became one dialog with two tabs (issue #224).
  let formTab = $state<'single' | 'bulk'>('single')
  let showVercelModal = $state(false)
  let showCloudflareModal = $state(false)
  let showDenoModal = $state(false)
  let showNetlifyModal = $state(false)
  let editingPool = $state<ProxyPool | null>(null)
  let formData = $state<PoolForm>(normalizeFormData())
  let batchImportText = $state('')
  let vercelForm = $state({ vercelToken: '', projectName: 'vercel-relay' })
  let cloudflareForm = $state({ accountId: '', apiToken: '', projectName: 'cloudflare-relay' })
  let denoForm = $state({ denoToken: '', orgDomain: '', projectName: '' })
  let netlifyForm = $state({ netlifyToken: '', projectName: 'netlify-relay' })
  let saving = $state(false)
  let importing = $state(false)
  let testingId = $state<string | null>(null)
  let selectedIds = $state<string[]>([])
  let healthChecking = $state(false)
  let healthProgress = $state({ current: 0, total: 0 })
  let bulkBusy = $state(false)
  let confirmState = $state<{
    title: string
    message: string
    confirmText?: string
    onConfirm: () => Promise<void> | void
  } | null>(null)


  async function fetchProxyPools() {
    loadError = ''
    try {
      proxyPools = sortPools(await api.getProxyPools(true))
    } catch (err) {
      // Distinguish a failed load from a genuine empty 200: the endpoint no
      // longer swallows errors, so the banner below is the only way the
      // operator learns the dashboard cannot reach the server.
      loadError = 'Could not load proxy pools.'
      console.log('Error fetching proxy pools:', err)
    } finally {
      loading = false
    }
  }

  onMount(() => {
    fetchProxyPools()
  })


  // Drop selections for pools that no longer exist.
  // Guard the write: assigning a fresh array unconditionally would retrigger
  // this effect forever (new identity each run) and freeze the page on loading.
  $effect(() => {
    const ids = new Set(proxyPools.map((p) => p.id))
    if (selectedIds.some((id) => !ids.has(id))) {
      selectedIds = selectedIds.filter((id) => ids.has(id))
    }
  })


  function clearSelection() {
    selectedIds = []
  }

  function resetForm() {
    editingPool = null
    formData = normalizeFormData()
  }

  function openCreateModal(tab: 'single' | 'bulk' = 'single') {
    resetForm()
    batchImportText = ''
    formTab = tab
    showFormModal = true
  }

  function openEditModal(pool: ProxyPool) {
    editingPool = pool
    formData = normalizeFormData(pool)
    formTab = 'single'
    showFormModal = true
  }

  function closeFormModal() {
    // A save or a bulk import already running writes rows, so dismissing the
    // dialog mid-flight would leave the operator with no view of what landed.
    if (saving || importing) return
    showFormModal = false
    resetForm()
    batchImportText = ''
    formTab = 'single'
  }

  function openVercelModal() {
    vercelForm = { vercelToken: '', projectName: 'vercel-relay' }
    showVercelModal = true
  }


  function openCloudflareModal() {
    cloudflareForm = { accountId: '', apiToken: '', projectName: 'cloudflare-relay' }
    showCloudflareModal = true
  }


  function openDenoModal() {
    denoForm = { denoToken: '', orgDomain: '', projectName: '' }
    showDenoModal = true
  }


  function openNetlifyModal() {
    netlifyForm = { netlifyToken: '', projectName: 'netlify-relay' }
    showNetlifyModal = true
  }


  async function handleSave() {
    const payload = {
      name: formData.name.trim(),
      proxyUrl: formData.proxyUrl.trim(),
      noProxy: formData.noProxy.trim(),
      isActive: formData.isActive === true,
      strictProxy: formData.strictProxy === true,
    }
    if (!payload.name || !payload.proxyUrl) return
    saving = true
    try {
      if (editingPool) {
        await api.updateProxyPool(editingPool.id, payload)
      } else {
        await api.createProxyPool(payload)
      }
      await fetchProxyPools()
      closeFormModal()
      notifications.success(editingPool ? 'Proxy pool updated' : 'Proxy pool created')
    } catch (err) {
      console.log('Error saving proxy pool:', err)
      notifications.error(err instanceof Error ? err.message : 'Failed to save proxy pool')
    } finally {
      saving = false
    }
  }

  function handleDelete(pool: ProxyPool) {
    confirmState = {
      title: 'Delete Proxy Pool',
      message: `Delete proxy pool "${pool.name}"?`,
      onConfirm: async () => {
        confirmState = null
        try {
          const res = await fetch(`/api/proxy-pools/${encodeURIComponent(pool.id)}`, {
            method: 'DELETE',
            headers: getAuthHeaders(),
          })
          if (res.ok) {
            proxyPools = proxyPools.filter((item) => item.id !== pool.id)
            notifications.success('Proxy pool deleted')
            return
          }
          const data = await res.json().catch(() => ({}))
          if (res.status === 409) {
            notifications.warning(
              `Cannot delete: ${data.boundConnectionCount || 0} connection(s) are still using this pool.`
            )
          } else {
            notifications.error(data.error || data?.error?.message || 'Failed to delete proxy pool')
          }
        } catch (err) {
          console.log('Error deleting proxy pool:', err)
          notifications.error('Failed to delete proxy pool')
        }
      },
    }
  }

  async function handleTest(poolId: string) {
    testingId = poolId
    try {
      const data = await api.testProxyPool(poolId)
      proxyPools = proxyPools.map((p) =>
        p.id === poolId
          ? {
              ...p,
              testStatus: data.status || (data.success ? 'passed' : 'failed'),
              latency: typeof data.latency === 'number' ? data.latency : p.latency,
              lastTestedAt: new Date().toISOString(),
            }
          : p
      )
      await fetchProxyPools()
      if (data.success) {
        notifications.success('Proxy test passed')
      } else {
        notifications.error(data.error || 'Proxy test failed')
      }
    } catch (err) {
      console.log('Error testing proxy pool:', err)
      notifications.error('Failed to test proxy')
    } finally {
      testingId = null
    }
  }

  async function handleToggleActive(pool: ProxyPool) {
    const next = !pool.isActive
    proxyPools = proxyPools.map((p) => (p.id === pool.id ? { ...p, isActive: next } : p))
    try {
      await api.updateProxyPool(pool.id, { isActive: next })
    } catch (err) {
      console.log('Error toggling active:', err)
      proxyPools = proxyPools.map((p) => (p.id === pool.id ? { ...p, isActive: pool.isActive } : p))
      notifications.error('Failed to update active state')
    }
  }

  async function bulkSetActive(isActive: boolean) {
    const targets = selectedIds.length > 0 ? selectedIds : proxyPools.map((p) => p.id)
    if (targets.length === 0) return
    bulkBusy = true
    try {
      let ok = 0
      let failed = 0
      for (const id of targets) {
        try {
          await api.updateProxyPool(id, { isActive })
          ok += 1
        } catch {
          failed += 1
        }
      }
      await fetchProxyPools()
      notifications.success(
        `${isActive ? 'Activated' : 'Deactivated'} ${ok}${failed ? `, failed ${failed}` : ''}`
      )
    } finally {
      bulkBusy = false
    }
  }

  function bulkDelete() {
    if (selectedIds.length === 0) return
    const count = selectedIds.length
    confirmState = {
      title: 'Delete Proxy Pools',
      message: `Delete ${count} proxy pool(s)?`,
      onConfirm: async () => {
        confirmState = null
        bulkBusy = true
        try {
          const outcome = await deletePools(selectedIds)
          await fetchProxyPools()
          clearSelection()
          reportBulk(outcome, 'Deleted')
        } finally {
          bulkBusy = false
        }
      },
    }
  }

  // The raw fetch is deliberate here: the gateway answers 409 while a pool is
  // still bound, and the caller has to tell that apart from a real failure
  // instead of collapsing both into one thrown Error.
  async function deletePools(ids: string[]): Promise<BulkOutcome> {
    const outcome: BulkOutcome = { ok: 0, blocked: 0, failed: 0 }
    for (const id of ids) {
      try {
        const res = await fetch(`/api/proxy-pools/${encodeURIComponent(id)}`, {
          method: 'DELETE',
          headers: getAuthHeaders(),
        })
        if (res.ok) outcome.ok += 1
        else if (res.status === 409) outcome.blocked += 1
        else outcome.failed += 1
      } catch {
        outcome.failed += 1
      }
    }
    return outcome
  }

  async function disablePools(ids: string[]): Promise<BulkOutcome> {
    const outcome: BulkOutcome = { ok: 0, blocked: 0, failed: 0 }
    for (const id of ids) {
      try {
        await api.updateProxyPool(id, { isActive: false })
        outcome.ok += 1
      } catch {
        outcome.failed += 1
      }
    }
    return outcome
  }

  // A bulk action must never claim more than the server confirmed: a pool left
  // active keeps carrying live traffic, and the user needs to see that.
  function reportBulk(outcome: BulkOutcome, verb: string) {
    const parts = [`${verb} ${outcome.ok}`]
    if (outcome.blocked > 0) parts.push(`${outcome.blocked} bound to active connections`)
    if (outcome.failed > 0) parts.push(`${outcome.failed} failed`)
    const summary = parts.join(', ')
    if (outcome.blocked === 0 && outcome.failed === 0) notifications.success(summary)
    else notifications.warning(summary)
  }

  async function handleHealthCheck(forceAll = false) {
    const targets =
      !forceAll && selectedIds.length > 0
        ? proxyPools.filter((p) => selectedIds.includes(p.id))
        : proxyPools
    if (targets.length === 0) return
    healthChecking = true
    healthProgress = { current: 0, total: targets.length }
    let alive = 0
    const deadIds: string[] = []
    let done = 0
    const CONCURRENCY = 10
    const queue = [...targets]

    const worker = async () => {
      while (queue.length > 0) {
        const pool = queue.shift()
        if (!pool) break
        try {
          const data = await api.testProxyPool(pool.id)
          if (data.success) {
            alive += 1
          } else {
            deadIds.push(pool.id)
          }
          proxyPools = proxyPools.map((p) =>
            p.id === pool.id
              ? {
                  ...p,
                  testStatus: data.status || (data.success ? 'passed' : 'failed'),
                  latency: typeof data.latency === 'number' ? data.latency : p.latency,
                  lastTestedAt: new Date().toISOString(),
                }
              : p
          )
        } catch {
          deadIds.push(pool.id)
          proxyPools = proxyPools.map((p) =>
            p.id === pool.id
              ? {
                  ...p,
                  testStatus: 'failed',
                  latency: 0,
                  lastTestedAt: new Date().toISOString(),
                }
              : p
          )
        } finally {
          done += 1
          healthProgress = { current: done, total: targets.length }
        }
      }
    }

    await Promise.all(
      Array.from({ length: Math.min(CONCURRENCY, targets.length) }, () => worker())
    )
    await fetchProxyPools()
    healthChecking = false
    healthProgress = { current: 0, total: 0 }

    if (deadIds.length > 0) {
      const dead = deadIds.length
      confirmState = {
        title: 'Disable Dead Proxies',
        message: `Alive: ${alive}, Dead: ${dead}.\n\nDisable ${dead} dead ${dead === 1 ? 'proxy' : 'proxies'}?`,
        confirmText: 'Disable Dead',
        onConfirm: async () => {
          confirmState = null
          bulkBusy = true
          try {
            const outcome = await disablePools(deadIds)
            await fetchProxyPools()
            reportBulk(outcome, 'Disabled')
          } finally {
            bulkBusy = false
          }
        },
      }
    } else {
      notifications.success(`Health check done. Alive: ${alive}, Dead: ${deadIds.length}`)
    }
  }

  async function handleDisableFailed() {
    const failed = proxyPools.filter((p) => isFailedStatus(p) && p.isActive !== false)
    if (failed.length === 0) {
      notifications.info('No active failed proxies found')
      return
    }
    bulkBusy = true
    try {
      const outcome = await disablePools(failed.map((p) => p.id))
      await fetchProxyPools()
      reportBulk(outcome, 'Disabled')
    } finally {
      bulkBusy = false
    }
  }

  function handleDeleteFailed() {
    const failed = proxyPools.filter(isFailedStatus)
    if (failed.length === 0) {
      notifications.info('No failed proxies to delete')
      return
    }
    confirmState = {
      title: 'Delete Failed Proxies',
      message: `Are you sure you want to delete ${failed.length} failed proxy pool${failed.length === 1 ? '' : 's'}? This action cannot be undone.`,
      confirmText: 'Delete Failed',
      onConfirm: async () => {
        confirmState = null
        bulkBusy = true
        try {
          const outcome = await deletePools(failed.map((p) => p.id))
          await fetchProxyPools()
          reportBulk(outcome, 'Deleted')
        } finally {
          bulkBusy = false
        }
      },
    }
  }

  async function handleBatchImport() {
    const lines = batchImportText
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter(Boolean)

    if (lines.length === 0) {
      notifications.warning('Please paste at least one proxy line.')
      return
    }

    const parsedEntries: { proxyUrl: string; name: string }[] = []
    const invalidLines: string[] = []

    lines.forEach((line, index) => {
      try {
        const parsed = parseProxyLine(line)
        if (parsed) parsedEntries.push(parsed)
      } catch (err) {
        invalidLines.push(`Line ${index + 1}: ${err instanceof Error ? err.message : 'Invalid'}`)
      }
    })

    if (invalidLines.length > 0) {
      notifications.error(`Invalid proxy format:\n${invalidLines.join('\n')}`)
      return
    }

    importing = true
    try {
      const existingKeys = new Set(
        proxyPools.map((pool) => importDedupeKey(pool.proxyUrl, pool.noProxy))
      )

      let created = 0
      let skipped = 0
      let failed = 0

      for (const entry of parsedEntries) {
        const dedupeKey = importDedupeKey(entry.proxyUrl)
        if (existingKeys.has(dedupeKey)) {
          skipped += 1
          continue
        }
        try {
          await api.createProxyPool({
            name: entry.name,
            proxyUrl: entry.proxyUrl,
            noProxy: '',
            isActive: true,
          })
          created += 1
          existingKeys.add(dedupeKey)
        } catch {
          failed += 1
        }
      }

      await fetchProxyPools()
      // The import ran to completion, so the dialog can close now. closeFormModal
      // refuses while `importing` is still true, which is why this clears the
      // draft directly instead of going through it.
      showFormModal = false
      batchImportText = ''
      formTab = 'single'
      notifications.success(
        `Batch import completed: Created ${created}, Skipped ${skipped}, Failed ${failed}`
      )
    } catch (err) {
      console.log('Error batch importing proxies:', err)
      notifications.error('Batch import failed')
    } finally {
      importing = false
    }
  }

</script>


{#if loading}
  <div class="mx-auto flex w-full max-w-5xl flex-col gap-3 px-1 sm:gap-3 sm:px-0">
    <div class="h-20 rounded-[10px] bg-surface border border-border-subtle animate-pulse"></div>
    <div class="h-64 rounded-[10px] bg-surface border border-border-subtle animate-pulse"></div>
  </div>
{:else}
  <div class="mx-auto flex w-full max-w-5xl flex-col gap-3 px-1 sm:gap-3 sm:px-0">
    <ProxyPoolsHeader
    {proxyPools}
    {healthChecking}
    {healthProgress}
    onCreatePool={openCreateModal}
    onOpenVercel={openVercelModal}
    onOpenCloudflare={openCloudflareModal}
    onOpenDeno={openDenoModal}
    onOpenNetlify={openNetlifyModal}
    onHealthCheck={handleHealthCheck}
  />
    <ProxyPoolListCard
      {proxyPools}
      {loadError}
      {testingId}
      bind:selectedIds
      {healthChecking}
      {healthProgress}
      {bulkBusy}
      onRefreshPools={fetchProxyPools}
      onClearSelection={clearSelection}
      onCreatePool={openCreateModal}
      onEditPool={openEditModal}
      onDeletePool={handleDelete}
      onTestPool={handleTest}
      onTogglePool={handleToggleActive}
      onBulkSetActive={bulkSetActive}
      onBulkDelete={bulkDelete}
      onHealthCheck={handleHealthCheck}
      onDisableFailed={handleDisableFailed}
      onDeleteFailed={handleDeleteFailed}
    />

    <RelayDeployModals
      bind:showVercelModal
      bind:showCloudflareModal
      bind:showDenoModal
      bind:showNetlifyModal
      bind:vercelForm
      bind:cloudflareForm
      bind:denoForm
      bind:netlifyForm
      onRefreshPools={fetchProxyPools}
    />

    <ProxyPoolFormModal
      {showFormModal}
      bind:formTab
      {editingPool}
      bind:formData
      bind:batchImportText
      {saving}
      {importing}
      onClose={closeFormModal}
      onSave={handleSave}
      onBatchImport={handleBatchImport}
    />

    <Modal
      isOpen={!!confirmState}
      title={confirmState?.title || 'Confirm'}
      size="sm"
      onClose={() => (confirmState = null)}
    >
      {#snippet footer()}
        <Button variant="ghost" onclick={() => (confirmState = null)}>Cancel</Button>
        <Button variant="danger" onclick={() => confirmState?.onConfirm()}>
          {confirmState?.confirmText || 'Confirm'}
        </Button>
      {/snippet}
      <p class="text-text-muted whitespace-pre-wrap">{confirmState?.message}</p>
    </Modal>
  </div>
{/if}
