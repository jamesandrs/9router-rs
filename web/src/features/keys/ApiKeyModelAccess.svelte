<script lang="ts">
  import { Loader2, X } from 'lucide-svelte'

  interface Props {
    models: string[]
    isLoadingModels: boolean
    onReload: () => void
    onOpenPicker: () => void
  }

  let { models = $bindable(), isLoadingModels, onReload, onOpenPicker }: Props = $props()

  let modelDraft = $state('')
  // The pattern field is the fallback for the glob and deny syntax the picker
  // cannot express. It stays out of the way until it is asked for.
  let showPatternInput = $state(false)

  function addModel() {
    const value = modelDraft.trim()
    if (!value || models.includes(value)) return
    models = [...models, value]
    modelDraft = ''
  }
</script>

<!-- Model allowlist -->
<section class="space-y-3">
  <div class="flex items-start justify-between gap-3">
    <div>
      <h3 class="font-headline text-xs font-bold text-text-main">Model access</h3>
      <p class="text-text-subtle mt-0.5">
        The models this key may call. An empty list allows every model.
      </p>
    </div>
    <button
      type="button"
      onclick={onReload}
      disabled={isLoadingModels}
      class="shrink-0 px-2.5 py-1.5 rounded-lg border border-border text-[11px] text-text-muted hover:text-text-main hover:border-brand-500/40 transition cursor-pointer disabled:opacity-50"
    >
      {#if isLoadingModels}
        <Loader2 class="w-3.5 h-3.5 animate-spin inline" />
      {:else}
        Reload
      {/if}
    </button>
  </div>

  <!-- The picker is the way in: what a reseller sells is a set of models
       they can see, and typing a pattern to name one of them is
       guesswork. The pattern field below stays for the glob and deny
       syntax the store understands. -->
  <button
    type="button"
    onclick={onOpenPicker}
    class="w-full px-3 py-2 rounded-lg bg-surface-2 border border-border text-[11px] text-text-main hover:border-brand-500/40 transition cursor-pointer"
  >
    Choose from the models this gateway publishes
  </button>

  {#if models.length > 0}
    <div class="flex flex-wrap gap-1.5">
      {#each models as pattern, i (pattern)}
        <span
          class="inline-flex items-center gap-1.5 px-2 py-1 rounded-lg bg-brand-500/10 border border-brand-500/25 font-code text-[11px] text-brand-500"
        >
          {pattern}
          <button
            type="button"
            onclick={() => (models = models.filter((_, idx) => idx !== i))}
            aria-label="Remove {pattern}"
            class="hover:text-danger transition cursor-pointer"
          >
            <X class="w-3 h-3" />
          </button>
        </span>
      {/each}
    </div>
  {:else}
    <p class="text-text-subtle font-code text-[11px]">
      {#if isLoadingModels}Loading allowlist…{:else}No allowlist — every model is allowed.{/if}
    </p>
  {/if}

  <button
    type="button"
    onclick={() => (showPatternInput = !showPatternInput)}
    class="self-start text-[11px] text-text-subtle hover:text-text-main transition cursor-pointer"
  >
    {showPatternInput ? 'Hide pattern input' : 'Add a pattern instead'}
  </button>

  {#if showPatternInput}
    <div class="flex gap-2">
      <input
        type="text"
        bind:value={modelDraft}
        onkeydown={(e) => e.key === 'Enter' && (e.preventDefault(), addModel())}
        placeholder="e2e/allowed-*"
        class="flex-1 bg-surface border border-border rounded-lg px-3 py-2 font-code text-[11px] text-text-main focus:outline-none focus:border-brand-500"
      />
      <button
        type="button"
        onclick={addModel}
        class="px-3 py-2 rounded-lg bg-surface-3 border border-border text-[11px] text-text-main hover:border-brand-500/40 transition cursor-pointer"
      >
        Add
      </button>
    </div>
    <p class="text-text-subtle text-[11px]">
      Patterns may use <span class="font-code">*</span> per segment, e.g.
      <span class="font-code">e2e/allowed-*</span>, and
      <span class="font-code">!</span> or <span class="font-code">-</span> denies a model.
    </p>
  {/if}
</section>
