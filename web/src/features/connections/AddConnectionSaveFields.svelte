<script lang="ts">
  import Button from '../../shared/ui/Button.svelte'
  import type { ProxyPool } from '../../api/client'
  interface Props {
    error: string
    isCompatible: boolean
    formPriority: number
    formProxyPoolId: string
    proxyPools: ProxyPool[]
    formIgnoreRateLimit: boolean
    saving: boolean
    saveDisabled: boolean
    labelCls: string
    inputCls: string
    selectWrapCls: string
    selectCls: string
    noneProxyPoolValue: string
    onClose: () => void
  }
  let {
    error,
    isCompatible,
    formPriority = $bindable(1),
    formProxyPoolId = $bindable(''),
    proxyPools,
    formIgnoreRateLimit = $bindable(false),
    saving,
    saveDisabled,
    labelCls,
    inputCls,
    selectWrapCls,
    selectCls,
    noneProxyPoolValue,
    onClose,
  }: Props = $props()
</script>

{#if error}
  <p class="text-xs text-red-500 break-words">{error}</p>
{/if}

{#if isCompatible}
  <p class="text-xs text-text-muted">
    Enter the model ID exactly as your compatible endpoint expects it. This model will be saved as the
    connection default.
  </p>
{/if}

<div>
  <label for="connPriority" class={labelCls}>Priority</label>
  <input
    id="connPriority"
    type="number"
    min="1"
    bind:value={formPriority}
    class={inputCls}
  />
</div>

<div>
  <label for="connProxyPool" class={labelCls}>Proxy Pool</label>
  <div class={selectWrapCls}>
    <select
      id="connProxyPool"
      bind:value={formProxyPoolId}
      class={selectCls}
    >
      <option value={noneProxyPoolValue}>None</option>
      {#each proxyPools as pool (pool.id)}
        <option value={pool.id}>{pool.name}</option>
      {/each}
    </select>
    <div class="absolute inset-y-0 right-0 flex items-center pr-3 pointer-events-none text-text-muted">
      <span class="material-symbols-outlined text-[20px]">expand_more</span>
    </div>
  </div>
</div>

{#if proxyPools.length === 0}
  <p class="text-xs text-text-muted">
    No active proxy pools available. Create one in Proxy Pools page first.
  </p>
{/if}

<div>
  <label class="flex items-center gap-2 text-xs text-text-main">
    <input
      type="checkbox"
      checked={formIgnoreRateLimit}
      onchange={() => (formIgnoreRateLimit = !formIgnoreRateLimit)}
      class="accent-primary"
    />
    <span class="font-medium">Ignore rate limit</span>
  </label>
  <p class="mt-1 text-[11px] text-text-subtle">
    Keep serving this connection while its rate-limit cooldown is active, instead of
    waiting the window out. Model locks and OAuth re-login parks still apply.
  </p>
</div>

<div class="flex gap-2">
  <Button type="submit" fullWidth disabled={saveDisabled}>
    {saving ? 'Saving...' : 'Save'}
  </Button>
  <Button onclick={onClose} variant="ghost" fullWidth>Cancel</Button>
</div>
