<script lang="ts">
  import { api } from '../../../api/client'

  interface Props {
    providerId: string
    kiroMethod?: string | null
    deviceUserCode: string
    isConnecting?: boolean
    onConnected: () => void
    onOpenDeviceFlow?: (authMethod: 'builder-id' | 'idc', startUrl: string, region: string) => void
    onError?: (message: string | null) => void
    onConnectingChange?: (value: boolean) => void
    onClose?: () => void
    onStopDevicePoll?: () => void
    resetSignal?: number
  }

  let {
    providerId,
    kiroMethod = $bindable(null),
    deviceUserCode,
    isConnecting = $bindable(false),
    onConnected,
    onOpenDeviceFlow,
    onError,
    onConnectingChange,
    onClose,
    onStopDevicePoll,
    resetSignal = 0,
  }: Props = $props()

  // Default-off ToS-risk gate (O2): no method is reachable
  // until the operator acknowledges the proxy risk.
  let kiroTosAck = $state(false)
  let kiroIdcStartUrl = $state('')
  let kiroIdcRegion = $state('us-east-1')
  let kiroApiKey = $state('')
  let kiroApiKeyRegion = $state('us-east-1')
  let kiroRefreshToken = $state('')
  let kiroCliProxyJson = $state('')
  let kiroSocialAuthUrl = $state('')
  let kiroSocialCallback = $state('')
  let kiroSocialCodeVerifier = $state('')
  let kiroSocialState = $state('')
  let kiroSocialDevice = $state('')
  let kiroSocialUserCode = $state('')
  let kiroSocialPolling = $state(false)

  function resetKiroMethod() {
    kiroMethod = null
    kiroIdcStartUrl = ''
    kiroIdcRegion = 'us-east-1'
    kiroApiKey = ''
    kiroApiKeyRegion = 'us-east-1'
    kiroRefreshToken = ''
    kiroCliProxyJson = ''
    kiroSocialAuthUrl = ''
    kiroSocialCodeVerifier = ''
    kiroSocialCallback = ''
  }

  function startKiroDeviceFlow(authMethod: 'builder-id' | 'idc') {
    onStopDevicePoll?.()
    onOpenDeviceFlow?.(authMethod, kiroIdcStartUrl.trim(), kiroIdcRegion.trim() || 'us-east-1')
  }

  // The parent clears the social verifier when the modal is dismissed; the
  // signal carries that dismissal (see closeOAuthModal in the parent).
  $effect(() => {
    if (resetSignal > 0) resetKiroMethod()
  })

  async function submitKiroApiKey() {
    if (!kiroApiKey.trim()) {
      onError?.('Enter your Kiro/CodeWhisperer API key')
      return
    }
    onError?.(null)
    isConnecting = true
    onConnectingChange?.(true)
    try {
      await api.kiroApiKey(kiroApiKey.trim(), kiroApiKeyRegion.trim() || 'us-east-1')
      onClose?.()
      resetKiroMethod()
      onConnected()
    } catch (err) {
      onError?.(err instanceof Error ? err.message : String(err))
    } finally {
      onConnectingChange?.(false)
    }
  }

  async function submitKiroImport() {
    if (!kiroRefreshToken.trim()) {
      onError?.('Enter the refresh token from Kiro IDE')
      return
    }
    onError?.(null)
    isConnecting = true
    onConnectingChange?.(true)
    try {
      await api.kiroImport(kiroRefreshToken.trim())
      onClose?.()
      resetKiroMethod()
      onConnected()
    } catch (err) {
      onError?.(err instanceof Error ? err.message : String(err))
    } finally {
      onConnectingChange?.(false)
    }
  }

  async function submitKiroCliProxyImport() {
    if (!kiroCliProxyJson.trim()) {
      onError?.('Paste CLIProxyAPI auth JSON')
      return
    }
    onError?.(null)
    isConnecting = true
    onConnectingChange?.(true)
    try {
      await api.kiroImportCliProxy(kiroCliProxyJson.trim())
      onClose?.()
      resetKiroMethod()
      onConnected()
    } catch (err) {
      onError?.(err instanceof Error ? err.message : String(err))
    } finally {
      onConnectingChange?.(false)
    }
  }

  async function startKiroAutoImport() {
    onError?.(null)
    isConnecting = true
    onConnectingChange?.(true)
    try {
      const res = await api.kiroAutoImport()
      if (res?.found && res?.refreshToken) {
        kiroRefreshToken = res.refreshToken as string
      } else {
        onError?.((res as { error?: string })?.error || 'No token detected on this host')
      }
    } catch (err) {
      onError?.(err instanceof Error ? err.message : String(err))
    } finally {
      onConnectingChange?.(false)
    }
  }

  async function startKiroSocial(provider: 'google' | 'github') {
    onError?.(null)
    kiroSocialAuthUrl = ''
    kiroSocialCodeVerifier = ''
    kiroSocialCallback = ''
    isConnecting = true
    onConnectingChange?.(true)
    try {
      const res = await api.kiroSocialAuthorize(provider)
      kiroSocialAuthUrl = res.authUrl || res.url || ''
      kiroSocialCodeVerifier = res.codeVerifier || ''
      kiroSocialState = res.state || ''
      kiroSocialDevice = res.deviceCode || ''
      kiroSocialUserCode = res.userCode || ''
      if (typeof window !== 'undefined' && kiroSocialAuthUrl) {
        window.open(kiroSocialAuthUrl, '_blank', 'width=600,height=700')
      }
      if (kiroSocialDevice) void pollKiroSocial(provider, res.interval || 5)
    } catch (err) {
      onError?.(err instanceof Error ? err.message : String(err))
    } finally {
      onConnectingChange?.(false)
    }
  }

  async function pollKiroSocial(provider: 'google' | 'github', intervalSec: number) {
    kiroSocialPolling = true
    const deadline = Date.now() + 10 * 60 * 1000
    try {
      while (Date.now() < deadline && kiroSocialDevice) {
        await new Promise((r) => setTimeout(r, Math.max(2, intervalSec) * 1000))
        const res = await api.kiroSocialExchange('', '', provider, kiroSocialState, kiroSocialDevice)
        if (res?.success || res?.status === 'authorized') {
          onClose?.()
          resetKiroMethod()
          onConnected()
          return
        }
      }
      onError?.('Kiro sign-in timed out; start again')
    } catch (err) {
      onError?.(err instanceof Error ? err.message : String(err))
    } finally {
      kiroSocialPolling = false
    }
  }

  async function submitKiroSocialCallback() {
    const raw = kiroSocialCallback.trim()
    if (!raw) {
      onError?.('Paste the callback URL / code from the browser')
      return
    }
    // Accept a full kiro:// callback URL or a bare code (upstream
    // KiroSocialOAuthModal parity: code + state query params).
    let code = raw
    let callbackState = kiroSocialState
    try {
      const url = new URL(raw)
      callbackState = url.searchParams.get('state') || callbackState
      const errParam = url.searchParams.get('error')
      if (errParam) {
        onError?.(url.searchParams.get('error_description') || errParam)
        return
      }
      code = url.searchParams.get('code') || raw
    } catch {
      // Not a URL — treat the input as a bare code.
    }
    if (!code) {
      onError?.('No authorization code found in the callback URL')
      return
    }
    onError?.(null)
    isConnecting = true
    onConnectingChange?.(true)
    try {
      await api.kiroSocialExchange(
        code,
        kiroSocialCodeVerifier,
        kiroMethod === 'social-github' ? 'github' : 'google',
        callbackState
      )
      onClose?.()
      resetKiroMethod()
      onConnected()
    } catch (err) {
      onError?.(err instanceof Error ? err.message : String(err))
    } finally {
      onConnectingChange?.(false)
    }
  }
</script>

{#if providerId === 'kiro' && !kiroTosAck && !deviceUserCode}
  <div class="mb-3 rounded-lg border border-amber-500/40 bg-amber-500/10 p-3">
    <p class="text-sm font-semibold mb-1">Kiro risk notice — default off</p>
    <p class="text-xs text-text-muted mb-2">
      Kiro is a proprietary AWS product. Routing it through a third-party proxy may violate Kiro/AWS
      terms and risk account action. Free tier is 50 credits/month. Connect only if you accept the
      risk.
    </p>
    <label class="flex items-start gap-2 text-xs cursor-pointer">
      <input type="checkbox" bind:checked={kiroTosAck} class="mt-0.5" />
      <span>I understand and accept the risk</span>
    </label>
  </div>
{:else if providerId === 'kiro' && !kiroMethod && !deviceUserCode}
  <p class="text-sm text-text-muted mb-3">Choose your authentication method:</p>
  <div class="space-y-2 mb-3">
    <button
      type="button"
      onclick={() => {
        kiroMethod = 'builder-id'
        startKiroDeviceFlow('builder-id')
      }}
      disabled={isConnecting}
      class="w-full p-3 text-left border border-border rounded-lg hover:bg-sidebar transition-colors disabled:opacity-50 cursor-pointer"
    >
      <div class="flex items-start gap-3">
        <span class="material-symbols-outlined text-primary mt-0.5">shield</span>
        <div class="flex-1">
          <h3 class="font-semibold text-sm mb-0.5">AWS Builder ID</h3>
          <p class="text-xs text-text-muted">Recommended. Free AWS account, device-code flow.</p>
        </div>
      </div>
    </button>
    <button
      type="button"
      onclick={() => {
        kiroMethod = 'idc'
      }}
      class="w-full p-3 text-left border border-border rounded-lg hover:bg-sidebar transition-colors cursor-pointer"
    >
      <div class="flex items-start gap-3">
        <span class="material-symbols-outlined text-primary mt-0.5">business</span>
        <div class="flex-1">
          <h3 class="font-semibold text-sm mb-0.5">AWS IAM Identity Center</h3>
          <p class="text-xs text-text-muted">Enterprise with your organization start URL.</p>
        </div>
      </div>
    </button>
    <button
      type="button"
      onclick={() => {
        kiroMethod = 'api-key'
      }}
      class="w-full p-3 text-left border border-border rounded-lg hover:bg-sidebar transition-colors cursor-pointer"
    >
      <div class="flex items-start gap-3">
        <span class="material-symbols-outlined text-primary mt-0.5">key</span>
        <div class="flex-1">
          <h3 class="font-semibold text-sm mb-0.5">API Key</h3>
          <p class="text-xs text-text-muted">Long-lived headless Kiro/CodeWhisperer key.</p>
        </div>
      </div>
    </button>
    <button
      type="button"
      onclick={() => {
        kiroMethod = 'social-google'
        startKiroSocial('google')
      }}
      disabled={isConnecting}
      class="w-full p-3 text-left border border-border rounded-lg hover:bg-sidebar transition-colors disabled:opacity-50 cursor-pointer"
    >
      <div class="flex items-start gap-3">
        <span class="material-symbols-outlined text-primary mt-0.5">account_circle</span>
        <div class="flex-1">
          <h3 class="font-semibold text-sm mb-0.5">Google Account</h3>
          <p class="text-xs text-text-muted">Log in with Google, paste callback manually.</p>
        </div>
      </div>
    </button>
    <button
      type="button"
      onclick={() => {
        kiroMethod = 'social-github'
        startKiroSocial('github')
      }}
      disabled={isConnecting}
      class="w-full p-3 text-left border border-border rounded-lg hover:bg-sidebar transition-colors disabled:opacity-50 cursor-pointer"
    >
      <div class="flex items-start gap-3">
        <span class="material-symbols-outlined text-primary mt-0.5">code</span>
        <div class="flex-1">
          <h3 class="font-semibold text-sm mb-0.5">GitHub Account</h3>
          <p class="text-xs text-text-muted">Log in with GitHub, paste callback manually.</p>
        </div>
      </div>
    </button>
    <button
      type="button"
      onclick={() => {
        kiroMethod = 'import'
      }}
      class="w-full p-3 text-left border border-border rounded-lg hover:bg-sidebar transition-colors cursor-pointer"
    >
      <div class="flex items-start gap-3">
        <span class="material-symbols-outlined text-primary mt-0.5">file_upload</span>
        <div class="flex-1">
          <h3 class="font-semibold text-sm mb-0.5">Import Token</h3>
          <p class="text-xs text-text-muted">Paste refresh token from Kiro IDE.</p>
        </div>
      </div>
    </button>
    <button
      type="button"
      onclick={() => {
        kiroMethod = 'import-cli-proxy'
      }}
      class="w-full p-3 text-left border border-border rounded-lg hover:bg-sidebar transition-colors cursor-pointer"
    >
      <div class="flex items-start gap-3">
        <span class="material-symbols-outlined text-primary mt-0.5">data_object</span>
        <div class="flex-1">
          <h3 class="font-semibold text-sm mb-0.5">Import CLIProxyAPI JSON</h3>
          <p class="text-xs text-text-muted">external_idp auth JSON (Microsoft login).</p>
        </div>
      </div>
    </button>
  </div>
{/if}
{#if providerId === 'kiro' && kiroMethod === 'idc' && !deviceUserCode}
  <div class="space-y-3 p-3 border border-border rounded-md bg-sidebar/50 mb-3">
    <div>
      <p class="text-xs font-medium mb-1">IDC Start URL <span class="text-red-500">*</span></p>
      <input
        bind:value={kiroIdcStartUrl}
        placeholder="https://your-org.awsapps.com/start"
        class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
      />
    </div>
    <div>
      <p class="text-xs font-medium mb-1">AWS Region</p>
      <input
        bind:value={kiroIdcRegion}
        placeholder="us-east-1"
        class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
      />
    </div>
    <div class="flex gap-2">
      <button
        type="button"
        onclick={() => {
          kiroMethod = null
        }}
        class="px-3 py-1.5 text-xs rounded-md border border-border bg-surface-2 hover:bg-surface-3 cursor-pointer"
      >
        Back
      </button>
      <button
        type="button"
        onclick={() => startKiroDeviceFlow('idc')}
        disabled={isConnecting || !kiroIdcStartUrl.trim()}
        class="px-3 py-1.5 text-xs font-semibold rounded-md bg-primary text-white disabled:opacity-50 cursor-pointer"
      >
        {isConnecting ? 'Connecting…' : 'Continue'}
      </button>
    </div>
  </div>
{/if}
{#if providerId === 'kiro' && kiroMethod === 'api-key'}
  <div class="space-y-3 p-3 border border-border rounded-md bg-sidebar/50 mb-3">
    <input
      bind:value={kiroApiKey}
      type="password"
      placeholder="Kiro / CodeWhisperer API key"
      class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
    />
    <input
      bind:value={kiroApiKeyRegion}
      placeholder="Region (default us-east-1)"
      class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
    />
    <div class="flex gap-2">
      <button
        type="button"
        onclick={() => {
          kiroMethod = null
        }}
        class="px-3 py-1.5 text-xs rounded-md border border-border bg-surface-2 hover:bg-surface-3 cursor-pointer"
      >
        Back
      </button>
      <button
        type="button"
        onclick={submitKiroApiKey}
        disabled={isConnecting}
        class="px-3 py-1.5 text-xs font-semibold rounded-md bg-primary text-white disabled:opacity-50 cursor-pointer"
      >
        {isConnecting ? 'Saving…' : 'Save'}
      </button>
    </div>
  </div>
{/if}
{#if providerId === 'kiro' && kiroMethod === 'import'}
  <div class="space-y-3 p-3 border border-border rounded-md bg-sidebar/50 mb-3">
    <button
      type="button"
      onclick={startKiroAutoImport}
      disabled={isConnecting}
      class="w-full py-1.5 text-xs font-semibold rounded-[8px] bg-surface-2 hover:bg-surface-3 border border-border disabled:opacity-50 cursor-pointer"
    >
      {isConnecting ? 'Reading…' : 'Auto-detect from this host'}
    </button>
    <input
      bind:value={kiroRefreshToken}
      placeholder="Refresh token (aorAAAAAG…)"
      class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
    />
    <div class="flex gap-2">
      <button
        type="button"
        onclick={() => {
          kiroMethod = null
        }}
        class="px-3 py-1.5 text-xs rounded-md border border-border bg-surface-2 hover:bg-surface-3 cursor-pointer"
      >
        Back
      </button>
      <button
        type="button"
        onclick={submitKiroImport}
        disabled={isConnecting}
        class="px-3 py-1.5 text-xs font-semibold rounded-md bg-primary text-white disabled:opacity-50 cursor-pointer"
      >
        {isConnecting ? 'Importing…' : 'Import'}
      </button>
    </div>
  </div>
{/if}
{#if providerId === 'kiro' && kiroMethod === 'import-cli-proxy'}
  <div class="space-y-3 p-3 border border-border rounded-md bg-sidebar/50 mb-3">
    <textarea
      bind:value={kiroCliProxyJson}
      rows={4}
      placeholder="Paste CLIProxyAPI auth JSON (external_idp)"
      class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
    ></textarea>
    <div class="flex gap-2">
      <button
        type="button"
        onclick={() => {
          kiroMethod = null
        }}
        class="px-3 py-1.5 text-xs rounded-md border border-border bg-surface-2 hover:bg-surface-3 cursor-pointer"
      >
        Back
      </button>
      <button
        type="button"
        onclick={submitKiroCliProxyImport}
        disabled={isConnecting}
        class="px-3 py-1.5 text-xs font-semibold rounded-md bg-primary text-white disabled:opacity-50 cursor-pointer"
      >
        {isConnecting ? 'Importing…' : 'Import'}
      </button>
    </div>
  </div>
{/if}
{#if providerId === 'kiro' && (kiroMethod === 'social-google' || kiroMethod === 'social-github')}
  <div class="space-y-3 p-3 border border-border rounded-md bg-sidebar/50 mb-3">
    {#if kiroSocialAuthUrl}
      <p class="text-xs text-text-muted">
        Open this URL, log in and approve{kiroSocialUserCode ? ` (code ${kiroSocialUserCode})` : ''}. 9router polls automatically — no callback paste needed. Paste fallback below only if polling fails:
      </p>
      <div class="flex gap-2">
        <input
          readonly
          value={kiroSocialAuthUrl}
          class="flex-1 px-2.5 py-1.5 text-xs border border-border rounded-md bg-background text-text-muted select-all font-mono"
        />
        <button
          type="button"
          onclick={() => window.open(kiroSocialAuthUrl, '_blank')}
          class="px-3 py-1.5 text-xs font-semibold rounded-md border border-border bg-surface-2 hover:bg-surface-3 cursor-pointer"
        >
          Open
        </button>
      </div>
    {/if}
    <input
      bind:value={kiroSocialCallback}
      placeholder="http://localhost:3128/oauth/callback?login_option=google&code=…&state=…"
      class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
    />
    <div class="flex gap-2">
      <button
        type="button"
        onclick={() => {
          kiroMethod = null
          kiroSocialAuthUrl = ''
          kiroSocialCodeVerifier = ''
        }}
        class="px-3 py-1.5 text-xs rounded-md border border-border bg-surface-2 hover:bg-surface-3 cursor-pointer"
      >
        Back
      </button>
      <button
        type="button"
        onclick={submitKiroSocialCallback}
        disabled={isConnecting}
        class="px-3 py-1.5 text-xs font-semibold rounded-md bg-primary text-white disabled:opacity-50 cursor-pointer"
      >
        {isConnecting ? 'Exchanging…' : 'Exchange code'}
      </button>
    </div>
  </div>
{/if}
