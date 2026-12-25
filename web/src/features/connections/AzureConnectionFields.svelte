<script lang="ts">
  interface Props {
    isAzure: boolean
    azureEndpoint: string
    apiVersion: string
    deployment: string
    deploymentMode: string
    deploymentNames: string
    organization: string
    labelCls: string
    inputCls: string
  }
  let {
    isAzure,
    azureEndpoint = $bindable(''),
    apiVersion = $bindable(''),
    deployment = $bindable(''),
    deploymentMode = $bindable('fixed'),
    deploymentNames = $bindable(''),
    organization = $bindable(''),
    labelCls,
    inputCls,
  }: Props = $props()
</script>

{#if isAzure}
  <div class="bg-sidebar/50 p-3.5 rounded-lg border border-accent/20">
    <h3 class="font-semibold mb-3 text-sm">Azure OpenAI Configuration</h3>
    <div class="flex flex-col gap-3">
      <div>
        <label for="azureEndpoint" class={labelCls}>Azure Endpoint</label>
        <input
          id="azureEndpoint"
          type="text"
          bind:value={azureEndpoint}
          placeholder="https://your-resource.openai.azure.com"
          class="{inputCls} font-mono"
        />
      </div>
      <div>
        <label for="azureDeploymentMode" class={labelCls}>Deployment Routing</label>
        <select
          id="azureDeploymentMode"
          bind:value={deploymentMode}
          class="{inputCls}"
        >
          <option value="fixed">Single deployment</option>
          <option value="pool">Deployment pool</option>
        </select>
      </div>
      {#if deploymentMode === 'pool'}
        <div>
          <label for="azureDeploymentNames" class={labelCls}>Deployment Names</label>
          <input
            id="azureDeploymentNames"
            type="text"
            bind:value={deploymentNames}
            placeholder="assistant-a, assistant-b"
            class="{inputCls} font-mono"
          />
          <p class="mt-1 text-xs text-text-muted">Enter the Azure deployment names separated by commas.</p>
        </div>
      {:else}
        <div>
          <label for="azureDeployment" class={labelCls}>Deployment Name</label>
          <input
            id="azureDeployment"
            type="text"
            bind:value={deployment}
            placeholder="gpt-4"
            class="{inputCls} font-mono"
          />
        </div>
      {/if}
      <div>
        <label for="azureApiVersion" class={labelCls}>API Version</label>
        <input
          id="azureApiVersion"
          type="text"
          bind:value={apiVersion}
          placeholder="2024-10-01-preview"
          class="{inputCls} font-mono"
        />
      </div>
      <div>
        <label for="azureOrganization" class={labelCls}>Organization</label>
        <input
          id="azureOrganization"
          type="text"
          bind:value={organization}
          placeholder="Organization ID"
          class="{inputCls} font-mono"
        />
      </div>
    </div>
  </div>
{/if}
