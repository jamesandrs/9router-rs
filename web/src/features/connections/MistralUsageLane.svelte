<script lang="ts">
  interface Props {
    isMistral: boolean
    formMistralUsageType: 'vibe' | 'api'
    formName: string
    labelCls: string
  }
  let {
    isMistral,
    formMistralUsageType = $bindable('vibe'),
    formName = $bindable(''),
    labelCls,
  }: Props = $props()
</script>

{#if isMistral}
  <div class="flex flex-col gap-1.5">
    <span class={labelCls}>Usage Lane / Key Type</span>
    <div class="grid grid-cols-2 gap-2">
      <button
        type="button"
        class="flex flex-col items-start p-2.5 rounded-lg border text-left transition-[color,background-color,border-color,opacity,transform] {formMistralUsageType ===
        'vibe'
          ? 'border-primary bg-primary/10 ring-1 ring-primary'
          : 'border-accent/20 bg-surface-2 hover:bg-surface-3'}"
        onclick={() => {
          formMistralUsageType = 'vibe'
          if (!formName || formName === 'Mistral API') formName = 'Mistral Vibe'
        }}
      >
        <div class="flex items-center gap-1.5 font-medium text-xs text-text-main">
          <span class="size-2 rounded-full bg-purple-500"></span>
          Vibe API Key
        </div>
        <span class="text-[11px] text-text-muted mt-0.5">$300/mo quota (Vibe Code)</span>
      </button>
      <button
        type="button"
        class="flex flex-col items-start p-2.5 rounded-lg border text-left transition-[color,background-color,border-color,opacity,transform] {formMistralUsageType ===
        'api'
          ? 'border-primary bg-primary/10 ring-1 ring-primary'
          : 'border-accent/20 bg-surface-2 hover:bg-surface-3'}"
        onclick={() => {
          formMistralUsageType = 'api'
          if (!formName || formName === 'Mistral Vibe') formName = 'Mistral API'
        }}
      >
        <div class="flex items-center gap-1.5 font-medium text-xs text-text-main">
          <span class="size-2 rounded-full bg-blue-500"></span>
          Standard API Key
        </div>
        <span class="text-[11px] text-text-muted mt-0.5">Pay-as-you-go per token (PAYG)</span>
      </button>
    </div>
    <div class="text-xs text-text-muted mt-0.5">
      {#if formMistralUsageType === 'vibe'}
        💡 Get key at:
        <a
          href="https://chat.mistral.ai/code/extensions"
          target="_blank"
          rel="noopener noreferrer"
          class="text-primary hover:underline"
        >
          chat.mistral.ai/code/extensions
        </a>
        (Advanced section)
      {:else}
        💡 Get key at:
        <a
          href="https://console.mistral.ai/api-keys"
          target="_blank"
          rel="noopener noreferrer"
          class="text-primary hover:underline"
        >
          console.mistral.ai/api-keys
        </a>
      {/if}
    </div>
  </div>
{/if}
