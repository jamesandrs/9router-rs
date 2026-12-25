<script lang="ts">
  import Button from '../../shared/ui/Button.svelte'
  import Input from '../../shared/ui/Input.svelte'
  import Modal from '../../shared/ui/Modal.svelte'
  import Toggle from '../../shared/ui/Toggle.svelte'
  import type { ProxyPool } from '../../api/client'
  import type { PoolForm } from './helpers'

  interface Props {
    showFormModal: boolean
    formTab: 'single' | 'bulk'
    editingPool: ProxyPool | null
    formData: PoolForm
    batchImportText: string
    saving: boolean
    importing: boolean
    onClose: () => void
    onSave: () => Promise<void>
    onBatchImport: () => Promise<void>
  }

  let {
    showFormModal,
    formTab = $bindable(),
    editingPool,
    formData = $bindable(),
    batchImportText = $bindable(),
    saving,
    importing,
    onClose,
    onSave,
    onBatchImport,
  }: Props = $props()
</script>

<!-- The one-pool form is shared by the Single tab and the edit dialog, so the
     fields live in one snippet rather than being written twice. -->
{#snippet singleFields()}
  <Input label="Name" bind:value={formData.name} placeholder="Office Proxy" />
  <Input label="Proxy URL" bind:value={formData.proxyUrl} placeholder="http://127.0.0.1:7897" />
  <Input
    label="No Proxy"
    bind:value={formData.noProxy}
    placeholder="localhost,127.0.0.1,.internal"
    hint="Comma-separated hosts/domains to bypass proxy"
  />

  <div
    class="flex flex-col gap-3 rounded-lg border border-border/50 p-3 sm:flex-row sm:items-center sm:justify-between"
  >
    <div>
      <p class="font-medium text-sm">Active</p>
      <p class="text-xs text-text-muted">Inactive pools are ignored by runtime resolution.</p>
    </div>
    <Toggle
      checked={formData.isActive === true}
      onChange={() => (formData.isActive = !formData.isActive)}
      disabled={saving}
    />
  </div>

  <div
    class="flex flex-col gap-3 rounded-lg border border-border/50 p-3 sm:flex-row sm:items-center sm:justify-between"
  >
    <div>
      <p class="font-medium text-sm">Strict Proxy</p>
      <p class="text-xs text-text-muted">
        Fail request if proxy is unreachable instead of falling back to direct.
      </p>
    </div>
    <Toggle
      checked={formData.strictProxy === true}
      onChange={() => (formData.strictProxy = !formData.strictProxy)}
      disabled={saving}
    />
  </div>
{/snippet}

    <Modal
      isOpen={showFormModal}
      title={editingPool ? 'Edit Proxy Pool' : 'Add Proxy Pools'}
      onClose={onClose}
    >
      <div class="flex flex-col gap-3">
        {#if editingPool}
          {@render singleFields()}
          <div class="grid grid-cols-1 gap-2 sm:grid-cols-2">
            <Button
              fullWidth
              onclick={onSave}
              disabled={!formData.name.trim() || !formData.proxyUrl.trim() || saving}
            >
              {saving ? 'Saving...' : 'Save'}
            </Button>
            <Button fullWidth variant="ghost" onclick={onClose} disabled={saving}>
              Cancel
            </Button>
          </div>
        {:else}
          <!-- Adding one pool by hand and adding a pasted list were two modals
               behind two buttons (issue #224). They are one task, so they are
               one dialog with two tabs: the Batch Import button opens this same
               dialog on the Bulk Add tab rather than a second window. -->
          <div class="flex gap-1 rounded-lg border border-border/50 bg-surface-2 p-1">
            {#each [{ value: 'single', label: 'Single' }, { value: 'bulk', label: 'Bulk Add' }] as tab (tab.value)}
              <button
                type="button"
                role="tab"
                aria-selected={formTab === tab.value}
                onclick={() => (formTab = tab.value as 'single' | 'bulk')}
                class="flex-1 rounded-md px-3 py-2.5 sm:py-1.5 text-xs font-medium transition-colors {formTab ===
                tab.value
                  ? 'bg-brand-500 text-white shadow-sm'
                  : 'text-text-muted hover:text-text-main'}"
              >
                {tab.label}
              </button>
            {/each}
          </div>

          {#if formTab === 'single'}
            {@render singleFields()}
            <div class="grid grid-cols-1 gap-2 sm:grid-cols-2">
              <Button
                fullWidth
                onclick={onSave}
                disabled={!formData.name.trim() || !formData.proxyUrl.trim() || saving}
              >
                {saving ? 'Saving...' : 'Save'}
              </Button>
              <Button fullWidth variant="ghost" onclick={onClose} disabled={saving}>
                Cancel
              </Button>
            </div>
          {:else}
            <div>
              <label for="bulk-proxies" class="text-sm font-medium text-text-main mb-1 block">
                Paste Proxy List (One per line)
              </label>
              <textarea
                id="bulk-proxies"
                bind:value={batchImportText}
                placeholder={'http://user:pass@127.0.0.1:7897\n127.0.0.1:7897:user:pass'}
                class="w-full min-h-[180px] py-2 px-3 text-sm text-text-main bg-surface-2 border border-transparent rounded-[10px] focus:ring-1 focus:ring-primary/30 focus:border-primary/50 focus:outline-none transition-[color,background-color,border-color,opacity,transform] font-mono"
              ></textarea>
              <p class="text-xs text-text-muted mt-1">
                Supported formats: protocol://user:pass@host:port, host:port:user:pass
              </p>
            </div>

            <div class="grid grid-cols-1 gap-2 sm:grid-cols-2">
              <Button fullWidth onclick={onBatchImport} disabled={!batchImportText.trim() || importing}>
                {importing ? 'Importing...' : 'Import'}
              </Button>
              <Button fullWidth variant="ghost" onclick={onClose} disabled={importing}>
                Cancel
              </Button>
            </div>
          {/if}
        {/if}
      </div>
    </Modal>
