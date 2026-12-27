<script lang="ts">
  import Button from '../../shared/ui/Button.svelte'
  interface Props {
    isCloudflareAi: boolean
    providerId: string
    bulkPlaceholder: string
    bulkText: string
    bulkResult: { success: number; failed: number } | null
    saving: boolean
    onBulkSubmit: () => void
    onClose: () => void
  }
  let {
    isCloudflareAi,
    providerId,
    bulkPlaceholder,
    bulkText = $bindable(''),
    bulkResult,
    saving,
    onBulkSubmit,
    onClose,
  }: Props = $props()
</script>

<div class="flex flex-col gap-3">
  <p class="text-xs text-text-muted">
    {#if isCloudflareAi}
      One key per line. Format: <code>name|apiKey|accountId</code> or just
      <code>apiKey</code> (auto-named by index).
    {:else if providerId === 'qoder'}
      One PAT per line. Format: <code>name|pt-...</code> or just <code>pt-...</code> (auto-named by
      index).
    {:else}
      One key per line. Format: <code>name|apiKey</code> or just <code>apiKey</code> (auto-named by
      index).
    {/if}
  </p>
  <textarea
    class="w-full rounded border border-accent/30 bg-sidebar p-2 text-sm font-mono resize-y min-h-[140px] text-text-main focus:outline-none focus:ring-1 focus:ring-primary"
    placeholder={bulkPlaceholder}
    bind:value={bulkText}
  ></textarea>
  {#if bulkResult}
    <div class="text-sm font-medium {bulkResult.failed > 0 ? 'text-yellow-400' : 'text-green-400'}">
      ✓ {bulkResult.success} added{bulkResult.failed > 0 ? `, ✗ ${bulkResult.failed} failed` : ''}
    </div>
  {/if}
  <div class="flex gap-2">
    <Button onclick={onBulkSubmit} fullWidth disabled={saving || !bulkText.trim()}>
      {saving ? 'Adding...' : 'Add All Keys'}
    </Button>
    <Button onclick={onClose} variant="ghost" fullWidth>Cancel</Button>
  </div>
</div>
