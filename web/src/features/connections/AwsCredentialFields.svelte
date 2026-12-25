<script lang="ts">
  interface Props {
    usesAwsCredentialForm: boolean
    accessKeyId: string
    sessionToken: string
    profile: string
    region: string
    labelCls: string
    inputCls: string
  }
  let {
    usesAwsCredentialForm,
    accessKeyId = $bindable(''),
    sessionToken = $bindable(''),
    profile = $bindable(''),
    region = $bindable(''),
    labelCls,
    inputCls,
  }: Props = $props()
</script>

{#if usesAwsCredentialForm}
  <div class="bg-sidebar/50 p-3.5 rounded-lg border border-accent/20 flex flex-col gap-3">
    <h3 class="font-semibold text-sm">AWS Bedrock Credentials</h3>
    <div>
      <label for="awsAccessKeyId" class={labelCls}>Access Key ID</label>
      <input
        id="awsAccessKeyId"
        type="text"
        bind:value={accessKeyId}
        placeholder="AKIA… / ASIA…"
        class="{inputCls} font-mono"
      />
    </div>
    <div>
      <label for="awsSessionToken" class={labelCls}>Session Token</label>
      <input
        id="awsSessionToken"
        type="password"
        bind:value={sessionToken}
        placeholder="Only for temporary (ASIA…) keys"
        class="{inputCls} font-mono"
      />
    </div>
    <div>
      <label for="awsProfile" class={labelCls}>Profile</label>
      <input
        id="awsProfile"
        type="text"
        bind:value={profile}
        placeholder="Name from ~/.aws/config"
        class="{inputCls} font-mono"
      />
    </div>
    <div>
      <label for="awsRegion" class={labelCls}>Region</label>
      <input
        id="awsRegion"
        type="text"
        bind:value={region}
        placeholder="us-east-1"
        class="{inputCls} font-mono"
      />
    </div>
    <p class="text-xs text-text-muted mt-2">
      SSO / profile (recommended): fill in Profile and Region, leave the API key empty,
      then run <code>aws sso login --profile &lt;name&gt;</code> — credentials refresh
      automatically. Static keys: put the AWS secret access key above and the key id
      here, adding a Session Token for temporary keys. A profile, if set, takes
      precedence over static keys.
    </p>
  </div>
{/if}
