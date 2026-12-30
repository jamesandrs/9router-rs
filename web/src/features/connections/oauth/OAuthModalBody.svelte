<script lang="ts">
  import KiroConnectPanel from './KiroConnectPanel.svelte'

  interface Props {
    providerId: string
    providerName: string
    reconnectConnectionId: string | null
    kiroMethod: string | null
    deviceUserCode: string
    deviceInterval: number
    isConnecting: boolean
    isPollingDevice: boolean
    isClineOAuth: boolean
    oauthAuthUrl: string
    copiedAuthUrl: boolean
    oauthError: string | null
    autoclawCaptchaBusy: boolean
    autoclawCaptchaHost: HTMLElement | null
    specialToken: string
    specialExtra: string
    specialBaseUrl: string
    callbackInput: string
    gitlabBaseUrl: string
    gitlabClientId: string
    gitlabClientSecret: string
    agClientId: string
    agClientSecret: string
    agRefreshToken: string
    agProjectId: string
    onAntigravitySetProject: () => void
    onAntigravityLogin: () => void
    onAntigravityImport: () => void
    kiroResetSignal: number
    dashboardCallback: () => string
    onClose: () => void
    onConnected: () => void
    onStartKiroDeviceFlow: (
      authMethod: 'builder-id' | 'idc',
      startUrl?: string,
      region?: string
    ) => Promise<void>
    onError: (message: string | null) => void
    onConnectingChange: (value: boolean) => void
    onDismissKiro: () => void
    onStopDevicePoll: () => void
    onCursorAutoImport: () => void
    onCopyAuthUrl: () => void
    onPollDevice: () => void
    onSubmit: () => void
  }

  let {
    providerId,
    providerName,
    reconnectConnectionId,
    kiroMethod = $bindable(),
    deviceUserCode,
    deviceInterval,
    isConnecting = $bindable(),
    isPollingDevice,
    isClineOAuth,
    oauthAuthUrl,
    copiedAuthUrl,
    oauthError,
    autoclawCaptchaBusy,
    autoclawCaptchaHost = $bindable(),
    specialToken = $bindable(),
    specialExtra = $bindable(),
    specialBaseUrl = $bindable(),
    callbackInput = $bindable(),
    gitlabBaseUrl = $bindable(),
    gitlabClientId = $bindable(),
    gitlabClientSecret = $bindable(),
    agClientId = $bindable(),
    agClientSecret = $bindable(),
    agRefreshToken = $bindable(),
    agProjectId = $bindable(),
    onAntigravitySetProject,
    onAntigravityLogin,
    onAntigravityImport,
    kiroResetSignal,
    dashboardCallback,
    onClose,
    onConnected,
    onStartKiroDeviceFlow,
    onError,
    onConnectingChange,
    onDismissKiro,
    onStopDevicePoll,
    onCursorAutoImport,
    onCopyAuthUrl,
    onPollDevice,
    onSubmit,
  }: Props = $props()
</script>

<div class="fixed inset-0 z-50 flex items-center justify-center p-4">
  <div
    class="absolute inset-0 bg-black/50-[2px] fade-in"
    onclick={onClose}
    role="presentation"
  ></div>
  <div
    class="relative w-full bg-surface border border-border-subtle rounded-[10px] shadow-[var(--shadow-soft)] fade-in max-w-lg p-3.5"
  >
    <div
      class="flex items-center justify-between card-title-row pb-2 border-b border-border-subtle mb-1"
    >
      <h2 class="text-lg font-semibold text-text-main">
        {reconnectConnectionId ? 'Reconnect' : 'Connect'} {providerName}
      </h2>
      <button
        type="button"
        onclick={onClose}
        class="p-1 rounded text-text-muted hover:text-text-main cursor-pointer"
      >
        <span class="material-symbols-outlined text-lg">close</span>
      </button>
    </div>
    <KiroConnectPanel
      {providerId}
      bind:kiroMethod
      {deviceUserCode}
      bind:isConnecting
      {onConnected}
      onOpenDeviceFlow={onStartKiroDeviceFlow}
      {onError}
      {onConnectingChange}
      onClose={onDismissKiro}
      {onStopDevicePoll}
      resetSignal={kiroResetSignal}
    />
    {#if providerId !== 'kiro' || kiroMethod || deviceUserCode}
      <div
        class="flex items-center gap-2 px-3 py-2 border border-border rounded-lg bg-sidebar/50 mb-3"
      >
        <span class="material-symbols-outlined text-base text-primary animate-spin">
          progress_activity
        </span>
        <span class="text-sm">
          {providerId === 'freebuff'
            ? 'Waiting for Freebuff authorization… (auto-polling active)'
            : deviceUserCode
              ? `Waiting for device authorization… (auto-check every ${deviceInterval}s)`
              : 'Waiting for popup authorization…'}
        </span>
      </div>

      <div class="flex items-center gap-3 my-3">
        <div class="flex-1 h-px bg-border"></div>
        <span class="text-xs text-text-muted uppercase tracking-wider">
          {providerId === 'freebuff'
            ? 'Authorization link & manual check'
            : isClineOAuth
              ? 'Log in via Cline, then paste the callback'
              : oauthAuthUrl
                ? 'Or paste callback URL manually'
                : 'Manual token import'}
        </span>
        <div class="flex-1 h-px bg-border"></div>
      </div>

      <div class="space-y-3">
        {#if providerId === 'autoclaw'}
          <div
            bind:this={autoclawCaptchaHost}
            class="min-h-[40px]"
            aria-label="AutoClaw security verification"
          ></div>
          {#if autoclawCaptchaBusy}
            <p class="text-xs text-text-muted">Completing security verification…</p>
          {/if}
        {/if}
        {#if providerId === 'cursor'}
          <div class="space-y-2 p-3 border border-border rounded-md bg-sidebar/50">
            <p class="text-[11px] text-text-muted">
              Get it from Cursor IDE's <span class="font-mono">state.vscdb</span> (<span
                class="font-mono"
              >
                cursorAuth/accessToken
              </span>
              + <span class="font-mono">storage.serviceMachineId</span>):
            </p>
            <input
              bind:value={specialToken}
              placeholder="Access token (cursorAuth/accessToken)"
              class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
            />
            <input
              bind:value={specialExtra}
              placeholder="Machine ID (storage.serviceMachineId)"
              class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
            />
            <button
              type="button"
              onclick={onCursorAutoImport}
              disabled={isConnecting}
              class="w-full py-1.5 text-xs font-semibold rounded-[8px] bg-surface-2 hover:bg-surface-3 text-text-main border border-border disabled:opacity-50 cursor-pointer"
            >
              {isConnecting ? 'Reading…' : 'Auto-import from Cursor on this host'}
            </button>
          </div>
        {/if}
        {#if providerId === 'antigravity'}
          <div class="space-y-2 p-3 border border-border rounded-md bg-sidebar/50">
            <p class="text-[11px] text-text-muted">
              One-click: Log in with Google uses the embedded installed-app client (like OmniRoute).
              Optional: paste your own Client ID + Secret below to override (stored vault-sealed),
              or paste a refresh token and Import instead.
            </p>
            <input
              bind:value={agClientId}
              placeholder="OAuth Client ID (optional override)"
              class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
            />
            <input
              bind:value={agClientSecret}
              type="password"
              placeholder="OAuth Client Secret (optional override)"
              class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
            />
            <input
              bind:value={agProjectId}
              placeholder="Project ID (optional, e.g. aicode-consumers)"
              class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
            />
            <p class="text-[11px] text-text-muted">
              Only if model sync fails with onboardUser 429 / project unresolved: paste the Cloud
              Code project id (consumer accounts: aicode-consumers), then log in/import, or save it
              to the existing connection below.
            </p>
            {#if reconnectConnectionId}
              <button
                type="button"
                onclick={onAntigravitySetProject}
                disabled={isConnecting || !agProjectId.trim()}
                class="w-full py-1.5 text-xs font-semibold rounded-[8px] bg-surface-2 hover:bg-surface-3 border border-border disabled:opacity-50 cursor-pointer"
              >
                Save project ID to this connection
              </button>
            {/if}
            <button
              type="button"
              onclick={onAntigravityLogin}
              disabled={isConnecting}
              class="w-full py-1.5 text-xs font-semibold rounded-[8px] bg-brand-500 hover:bg-brand-600 text-white disabled:opacity-50 cursor-pointer"
            >
              Log in with Google
            </button>
            <input
              bind:value={agRefreshToken}
              type="password"
              placeholder="Refresh token (import instead of login)"
              class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
            />
            <button
              type="button"
              onclick={onAntigravityImport}
              disabled={isConnecting}
              class="w-full py-1.5 text-xs font-semibold rounded-[8px] bg-surface-2 hover:bg-surface-3 border border-border disabled:opacity-50 cursor-pointer"
            >
              Import refresh token
            </button>
          </div>
        {/if}
        {#if providerId === 'gitlab'}
          <div class="space-y-2 p-3 border border-border rounded-md bg-sidebar/50">
            <p class="text-[11px] text-text-muted">
              Or use a Personal Access Token (in addition to the OAuth login above):
            </p>
            <input
              bind:value={specialToken}
              type="password"
              placeholder="GitLab PAT (scope api, read_user)"
              class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
            />
            <input
              bind:value={specialBaseUrl}
              placeholder="Base URL (default https://gitlab.com)"
              class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
            />
          </div>
        {/if}
        {#if providerId === 'iflow'}
          <div class="space-y-2 p-3 border border-border rounded-md bg-sidebar/50">
            <p class="text-[11px] text-text-muted">
              Or use a platform.iflow.cn cookie (in addition to the OAuth login above):
            </p>
            <input
              bind:value={specialToken}
              placeholder="Cookie (must contain BXAuth=...)"
              class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
            />
          </div>
        {/if}
        {#if deviceUserCode}
          <div class="p-3 border border-border rounded-md bg-sidebar/50 text-center">
            <p class="text-[11px] text-text-muted mb-1">
              Enter this code on the login page that opened:
            </p>
            <p class="text-2xl font-mono font-bold tracking-[0.3em] text-text-main select-all">
              {deviceUserCode}
            </p>
          </div>
        {/if}
        {#if oauthAuthUrl}
          <div>
            <p class="text-sm font-medium mb-1">Step 1: Open this URL in your browser</p>
            <div class="flex gap-2">
              <input
                readonly
                value={oauthAuthUrl}
                class="flex-1 px-2.5 py-1.5 text-xs border border-border rounded-md bg-background text-text-muted select-all font-mono"
              />
              <button
                type="button"
                onclick={() => window.open(oauthAuthUrl, '_blank')}
                class="flex items-center gap-1 px-3 py-1.5 text-xs font-semibold rounded-md border border-border bg-surface-2 hover:bg-surface-3 text-text-main cursor-pointer"
              >
                <span class="material-symbols-outlined text-sm">open_in_new</span>
                Open
              </button>
              <button
                type="button"
                onclick={onCopyAuthUrl}
                class="flex items-center gap-1 px-3 py-1.5 text-xs font-semibold rounded-md border border-border bg-surface-2 hover:bg-surface-3 text-text-main cursor-pointer"
              >
                <span class="material-symbols-outlined text-sm">
                  {copiedAuthUrl ? 'check' : 'content_copy'}
                </span>
                {copiedAuthUrl ? 'Copied' : 'Copy'}
              </button>
            </div>
          </div>
        {/if}

        {#if providerId === 'gitlab'}
          <div
            class="grid grid-cols-1 gap-2 p-3 border border-border rounded-md bg-sidebar/50 mb-1"
          >
            <p class="text-[11px] text-text-muted">
              Self-hosted GitLab / own OAuth app (optional — defaults to gitlab.com without a
              client):
            </p>
            <input
              bind:value={gitlabBaseUrl}
              placeholder="Base URL (default https://gitlab.com)"
              class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
            />
            <div class="grid grid-cols-2 gap-2">
              <input
                bind:value={gitlabClientId}
                placeholder="OAuth Client ID (optional override)"
                class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
              />
              <input
                bind:value={gitlabClientSecret}
                type="password"
                placeholder="OAuth Client Secret (optional override)"
                class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
              />
            </div>
          </div>
        {/if}
        {#if !deviceUserCode}
          <div>
            <p class="text-sm font-medium mb-1">
              {providerId === 'freebuff'
                ? 'Step 2: Finish in the browser / paste URL / Code / Token'
                : isClineOAuth
                  ? 'Step 2: Paste the callback URL here'
                  : oauthAuthUrl
                    ? 'Step 2: Paste the callback URL here'
                    : 'Manual token import (no browser login for this provider)'}
            </p>
            <input
              bind:value={callbackInput}
              placeholder={
                providerId === 'freebuff'
                  ? 'https://freebuff.com/onboard?auth_code=... or paste authToken'
                  : providerId === 'commandcode-go'
                    ? 'http://localhost:20130/callback?apiKey=...&state=...&userId=...'
                    : `${dashboardCallback()}?code=...&state=...`
              }
              class="w-full px-2.5 py-1.5 text-xs border border-border rounded-md bg-background focus:outline-none focus:border-primary font-mono"
            />
            <p class="text-[11px] text-text-muted mt-1">
              {providerId === 'freebuff'
                ? 'If the browser lands on /onboard, finish onboarding in the Freebuff tab, then paste the URL above or click Check & Connect.'
                : isClineOAuth
                  ? 'Log in via the Cline tab that opened — the connection completes automatically. If it fails, copy the redirect URL (containing code=...) here and click Connect.'
                  : oauthAuthUrl
                    ? 'Complete the login in the browser tab — the connection completes automatically. If it fails, copy the full URL from the browser here.'
                    : 'Paste the access token here, then click Connect.'}
            </p>
          </div>
        {/if}

        {#if oauthError}
          <p class="text-xs text-red-500">{oauthError}</p>
        {/if}

        <div class="flex gap-2 pt-2">
          <button
            type="button"
            onclick={() => {
              if (deviceUserCode) {
                onPollDevice()
              } else {
                onSubmit()
              }
            }}
            disabled={isConnecting || isPollingDevice}
            class="flex-1 py-1.5 text-xs font-semibold rounded-[8px] bg-brand-500 hover:bg-brand-600 text-white shadow-sm disabled:opacity-50 cursor-pointer"
          >
            {isConnecting || isPollingDevice
              ? 'Checking…'
              : deviceUserCode
                ? 'Check now'
                : providerId === 'freebuff'
                  ? 'Check & Connect'
                  : 'Connect'}
          </button>
          <button
            type="button"
            onclick={onClose}
            class="flex-1 py-1.5 text-xs font-semibold rounded-[8px] bg-surface-2 hover:bg-surface-3 text-text-main border border-border cursor-pointer"
          >
            Cancel
          </button>
        </div>
      </div>
    {/if}
  </div>
</div>
