<script lang="ts">
  import Button from '../../shared/ui/Button.svelte'
  interface Props {
    isOllamaLocal: boolean
    formOllamaHostUrl: string
    credentialLabel: string
    credentialIsOptional: boolean
    isCookie: boolean
    formApiKey: string
    credentialPlaceholder: string
    validating: boolean
    saving: boolean
    labelCls: string
    inputCls: string
    onValidate: () => void
  }
  let {
    isOllamaLocal,
    formOllamaHostUrl = $bindable(''),
    credentialLabel,
    credentialIsOptional,
    isCookie,
    formApiKey = $bindable(''),
    credentialPlaceholder,
    validating,
    saving,
    labelCls,
    inputCls,
    onValidate,
  }: Props = $props()
</script>

{#if isOllamaLocal}
  <div class="flex gap-2">
    <div class="flex-1">
      <label for="ollamaHost" class={labelCls}>Ollama Host URL</label>
      <input
        id="ollamaHost"
        type="text"
        bind:value={formOllamaHostUrl}
        placeholder="http://localhost:11434"
        class="{inputCls} font-mono"
      />
    </div>
    <div class="pt-3">
      <Button variant="secondary" onclick={onValidate} disabled={validating || saving}>
        {validating ? 'Checking...' : 'Check'}
      </Button>
    </div>
  </div>
{:else}
  <div class="flex gap-2">
    <div class="flex-1">
      <label for="connApiKey" class={labelCls}>
        {credentialLabel}{#if credentialIsOptional}
          <span class="text-text-muted text-xs font-normal">(optional in profile mode)</span>
        {/if}
      </label>
      <input
        id="connApiKey"
        type={isCookie ? 'text' : 'password'}
        required={!credentialIsOptional}
        bind:value={formApiKey}
        placeholder={credentialPlaceholder}
        class="{inputCls} font-mono"
      />
    </div>
    <div class="pt-3">
      <Button
        variant="secondary"
        onclick={onValidate}
        disabled={!formApiKey || validating || saving}
      >
        {validating ? 'Checking...' : 'Check'}
      </Button>
    </div>
  </div>
{/if}
