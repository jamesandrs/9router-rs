<script lang="ts">
  import Button from '../../shared/ui/Button.svelte'
  import { OLLAMA_LOCAL_BASE, OVH_BASE_URL } from './addConnectionForm'
  interface Props {
    isOllamaLocal: boolean
    isOvh?: boolean
    ollamaLocalOptIn: boolean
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
    isOvh = false,
    ollamaLocalOptIn = $bindable(false),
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

{#if isOvh}
  <!-- Optional key: locked public base; blank key =
       anonymous, set key = Bearer + key failover. -->
  <div class="flex flex-col gap-2">
    <div>
      <span class={labelCls}>OVHcloud AI</span>
      <p class="{inputCls} font-mono break-all" aria-label="Locked OVHcloud AI base URL">
        {OVH_BASE_URL}
      </p>
    </div>
    <div class="flex gap-2">
      <div class="flex-1 min-w-0">
        <label for="connApiKey" class={labelCls}>
          API Key <span class="text-text-muted text-xs font-normal">(optional)</span>
        </label>
        <input
          id="connApiKey"
          type="password"
          bind:value={formApiKey}
          placeholder="Leave blank for anonymous"
          class="{inputCls} font-mono"
        />
      </div>
      <div class="pt-3">
        <Button variant="secondary" onclick={onValidate} disabled={validating || saving}>
          {validating ? 'Checking...' : 'Check'}
        </Button>
      </div>
    </div>
    <p class="text-xs text-text-muted">
      Blank connects anonymous with no account; a key is sent as Bearer and multiple keyed
      connections fail over in priority order. Direct only, never Warp or a relay.
    </p>
  </div>
{:else if isOllamaLocal}
  <!-- Locked loopback: the base is fixed server-side, so
       there is no host field to edit — only the explicit
       private-networking opt-in (dashboard login must
       also be on; the server refuses otherwise). -->
  <div class="flex flex-col gap-2">
    <div class="flex gap-2">
      <div class="flex-1">
        <span class={labelCls}>Ollama Local (this machine only)</span>
        <p class="{inputCls} font-mono" aria-label="Locked Ollama Local base URL">
          {OLLAMA_LOCAL_BASE}
        </p>
      </div>
      <div class="pt-3">
        <Button
          variant="secondary"
          onclick={onValidate}
          disabled={!ollamaLocalOptIn || validating || saving}
        >
          {validating ? 'Checking...' : 'Check'}
        </Button>
      </div>
    </div>
    <label class="flex items-start gap-2 text-sm text-text-main">
      <input type="checkbox" bind:checked={ollamaLocalOptIn} class="mt-0.5" />
      <span>
        Allow private networking for this connection. No API key is needed; dashboard login must be
        on. LAN/remote hosts and custom ports are not supported.
      </span>
    </label>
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
