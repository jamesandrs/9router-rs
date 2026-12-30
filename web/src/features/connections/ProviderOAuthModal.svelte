<script lang="ts">
  import { showAlertDialog } from '../../shared/lib/alertDialog'
  import { onMount, tick } from 'svelte'
  import { api } from '../../api/client'
  import {
    dashboardCallbackURL,
    oauthLoopbackCallbackURL,
    savePending,
  } from '../../shared/lib/oauth-handoff'
  import { copyToClipboard } from '../../shared/lib/clipboard'
  import OAuthModalBody from './oauth/OAuthModalBody.svelte'
  import {
    authorizeAuthCode,
    authorizeCline,
    authorizeCustom,
    authorizeGoogle,
    authorizePkce,
    authorizeSpecial,
    cursorAutoImport,
    initiateFreebuff,
    startDeviceFlow,
    type OAuthPatch,
  } from './oauth/authorize'
  import {
    pollChatgptStatus as pollChatgptListener,
    pollCodexStatus as pollCodexListener,
    startChatgptLoopback as startChatgptListener,
    startCodexLoopback as startCodexListener,
  } from './oauth/loopback'
  import { submitManualCallback as submitManualCallbackCore } from './oauth/manualCallback'
  import { setupCallbackHandoff } from './oauth/callbackHandoff'

  interface Props {
    providerId: string
    providerName: string
    isOAuth: boolean
    request: { kind: 'oauth' | 'freebuff'; n: number }
    onConnected: () => void
    onRiskNotice: () => void
    onAddKey: () => void
    onFreePiConnect: () => void
    onAuthorizingChange: (value: boolean) => void
    onFreebuffAuthorized: () => void
    /**
     * The id of the OAuth row the operator asked to reconnect, or null for an
     * ordinary login. It rides the exchange so the server renews that row in
     * place instead of minting a second one for the new token.
     */
    reconnectConnectionId?: string | null
    /** Called whenever this modal closes itself, so the caller can clear state. */
    onModalClose?: () => void
  }

  let {
    providerId,
    providerName,
    isOAuth,
    request,
    onConnected,
    onRiskNotice,
    onAddKey,
    onFreePiConnect,
    onAuthorizingChange,
    onFreebuffAuthorized,
    reconnectConnectionId = null,
    onModalClose,
  }: Props = $props()

  let isOpen = $state(false)
  let specialToken = $state('')
  let specialExtra = $state('')
  let specialBaseUrl = $state('')
  let agClientId = $state('')
  let agClientSecret = $state('')
  let agRefreshToken = $state('')
  let agProjectId = $state('')

  function setAuthorizing(value: boolean) {
    onAuthorizingChange(value)
  }

  let isClineOAuth = $derived(providerId === 'cline' || providerId === 'clinepass')
  let isPKCEOAuth = $derived(
    providerId === 'claude' ||
      providerId === 'codex' ||
      providerId === 'xai' ||
      providerId === 'gitlab' ||
      providerId === 'chatgpt'
  )
  let isAuthCodeOAuth = $derived(
    providerId === 'gemini-cli' || providerId === 'iflow' || providerId === 'autoclaw'
  )
  let isCustomOAuth = $derived(
    providerId === 'trae' || providerId === 'windsurf' || providerId === 'zed'
  )
  let isDeviceOAuth = $derived(
    providerId === 'qoder' ||
      providerId === 'qoder-cn' ||
      providerId === 'qoder-team' ||
      providerId === 'kilocode' ||
      providerId === 'grok-cli' ||
      providerId === 'github' ||
      providerId === 'kiro' ||
      providerId === 'kimi' ||
      providerId === 'kimi-coding' ||
      providerId === 'codebuddy-cn' ||
      providerId === 'codebuddy-intl' ||
      providerId === 'minimax-code' ||
      providerId === 'minimax-code-global' ||
      providerId === 'muse' ||
      providerId === 'nous' ||
      providerId === 'glm' ||
      providerId === 'zcode' ||
      providerId === 'workbuddy' ||
      providerId === 'opencode-go' ||
      providerId === 'opencode-zen'
  )
  let isSpecialOAuth = $derived(
    providerId === 'cursor' ||
      providerId === 'kimchi' ||
      providerId === 'xiaomi-mimo' ||
      providerId === 'commandcode-go'
  )

  let oauthAuthUrl = $state('')
  let copiedAuthUrl = $state(false)
  let callbackInput = $state('')
  let oauthError = $state<string | null>(null)
  let isConnecting = $state(false)
  let clineCodeVerifier = $state('')
  let clineRedirectUri = $state('')
  let pkceCodeVerifier = $state('')
  let pkceState = $state('')
  let pkceRedirectUri = $state('')
  // ChatGPT (SIWC) binds its returned id_token to this attempt with a nonce
  // the authorize step minted; the exchange sends it back.
  let pkceNonce = $state('')
  let autoclawDeviceId = $state('')
  let autoclawCaptchaHost = $state<HTMLElement | null>(null)
  let autoclawCaptchaBusy = $state(false)
  let gitlabBaseUrl = $state('')
  let gitlabClientId = $state('')
  let gitlabClientSecret = $state('')
  let customState = $state('')
  let customVerifier = $state('')
  let customSystemId = $state('')
  // Command Code Go remembers the CSRF state it minted at authorize time; the
  // exchange echoes it so a callback from another flow cannot land here.
  let commandCodeGoState = $state('')
  let deviceUserCode = $state('')
  let deviceCode = $state('')
  let deviceSession: Record<string, unknown> = $state({})
  let deviceInterval = $state(5)
  let devicePollTimer: ReturnType<typeof setInterval> | null = $state(null)
  // Kiro method selection (upstream KiroAuthModal/KiroOAuthWrapper parity):
  // builder-id | idc | api-key | import | import-cli-proxy | social-google | social-github
  let kiroMethod = $state<string | null>(null)
  let kiroResetSignal = $state(0)
  // Codex completes its login on a server-owned loopback listener, so the
  // modal watches the server instead of the browser callback page.
  let codexPollTimer: ReturnType<typeof setInterval> | null = $state(null)
  // ChatGPT (SIWC) completes on its own server-owned loopback listener
  // (port 1456); the modal watches it exactly like the codex listener.
  let chatgptPollTimer: ReturnType<typeof setInterval> | null = $state(null)

  let isPollingDevice = $state(false)

  function dashboardCallback(): string {
    return dashboardCallbackURL(dashboardOrigin())
  }

  function loopbackCallback(): string {
    if (typeof window === 'undefined') return 'http://localhost:8080/callback'
    return oauthLoopbackCallbackURL(window.location.port, window.location.protocol === 'https:')
  }

  function rememberPending(p: {
    state: string
    verifier?: string
    redirectUri?: string
    extra?: Record<string, string>
  }) {
    if (typeof window === 'undefined') return
    try {
      savePending(window.localStorage, { provider: providerId, ...p })
    } catch {
      /* storage blocked — degrade to manual paste */
    }
  }

  // Authorize/handoff flows mint session fields in oauth/* modules and hand
  // back a patch; the modal stays the single owner of the state itself.
  function applyPatch(patch: OAuthPatch) {
    if (patch.oauthAuthUrl !== undefined) oauthAuthUrl = patch.oauthAuthUrl
    if (patch.clineCodeVerifier !== undefined) clineCodeVerifier = patch.clineCodeVerifier
    if (patch.clineRedirectUri !== undefined) clineRedirectUri = patch.clineRedirectUri
    if (patch.pkceCodeVerifier !== undefined) pkceCodeVerifier = patch.pkceCodeVerifier
    if (patch.pkceState !== undefined) pkceState = patch.pkceState
    if (patch.pkceRedirectUri !== undefined) pkceRedirectUri = patch.pkceRedirectUri
    if (patch.pkceNonce !== undefined) pkceNonce = patch.pkceNonce
    if (patch.autoclawDeviceId !== undefined) autoclawDeviceId = patch.autoclawDeviceId
    if (patch.customState !== undefined) customState = patch.customState
    if (patch.customVerifier !== undefined) customVerifier = patch.customVerifier
    if (patch.customSystemId !== undefined) customSystemId = patch.customSystemId
    if (patch.commandCodeGoState !== undefined) commandCodeGoState = patch.commandCodeGoState
    if (patch.deviceUserCode !== undefined) deviceUserCode = patch.deviceUserCode
    if (patch.deviceCode !== undefined) deviceCode = patch.deviceCode
    if (patch.deviceSession !== undefined) deviceSession = patch.deviceSession
    if (patch.deviceInterval !== undefined) deviceInterval = patch.deviceInterval
    if (patch.callbackInput !== undefined) callbackInput = patch.callbackInput
    if (patch.gitlabBaseUrl !== undefined) gitlabBaseUrl = patch.gitlabBaseUrl
    if (patch.gitlabClientId !== undefined) gitlabClientId = patch.gitlabClientId
    if (patch.gitlabClientSecret !== undefined) gitlabClientSecret = patch.gitlabClientSecret
  }

  // Listen for the callback tab while the OAuth modal is open.
  $effect(() => {
    if (!isOpen || typeof window === 'undefined') return
    return setupCallbackHandoff({
      providerId: () => providerId,
      isOpen: () => isOpen,
      isConnecting: () => isConnecting,
      flowKind: () =>
        isClineOAuth ? 'cline' : isPKCEOAuth ? 'pkce' : isCustomOAuth ? 'custom' : 'other',
      apply: applyPatch,
      setError: (message) => (oauthError = message),
      submit: () => void submitManualCallback(),
      onAntigravityConnected: () => {
        isOpen = false
        onConnected()
      },
      loopbackCallback,
    })
  })

  let freebuffPollTimer = $state<ReturnType<typeof setInterval> | null>(null)
  let currentFreebuffInit = $state<{
    fingerprintId: string
    fingerprintHash: string
    expiresAt: string | number
    loginUrl: string
  } | null>(null)

  let lastRequest = 0
  $effect(() => {
    const req = request
    if (!req || req.n === lastRequest) return
    lastRequest = req.n
    if (req.kind === 'freebuff') void startFreebuffFlow()
    else openFlow()
  })

  onMount(() => () => {
    if (freebuffPollTimer) clearInterval(freebuffPollTimer)
    stopDevicePoll()
    stopCodexPoll()
  })

  function openFlow() {
    if (providerId === 'antigravity' || providerId === 'agy-acp') {
      const riskKey = providerId === 'agy-acp' ? 'agcpy_risk_confirmed' : 'ag_risk_confirmed'
      const confirmed = typeof window !== 'undefined' && localStorage.getItem(riskKey) === 'true'
      if (!confirmed) {
        onRiskNotice()
      } else {
        openGoogleConsumerOAuth()
      }
    } else if (providerId === 'freebuff') {
      void startFreebuffFlow()
    } else if (isClineOAuth) {
      openClineOAuth()
    } else if (isPKCEOAuth) {
      openPKCEOAuth()
    } else if (isAuthCodeOAuth) {
      openAuthCodeOAuth()
    } else if (isCustomOAuth) {
      openCustomOAuth()
    } else if (providerId === 'free-pi') {
      onFreePiConnect()
    } else if (providerId === 'kiro') {
      openKiroOAuth()
    } else if (isDeviceOAuth) {
      // Device-code providers (qoder, grok-cli, github, kilocode, kimi,
      // codebuddy-*) have no authorize endpoint to redirect to: the backend
      // mints a PKCE/nonce pair locally and hands back a verification URL to
      // open, then polls for the token. Without this branch they fell through
      // to openGenericOAuth and the user was asked to paste a token by hand
      // instead of getting the login page — isDeviceOAuth was computed but
      // never read, and openDeviceOAuth was never called.
      openDeviceOAuth()
    } else if (isSpecialOAuth) {
      openSpecialOAuth()
    } else if (isOAuth) {
      openGenericOAuth()
    } else {
      onAddKey()
    }
  }

  async function startFreebuffFlow() {
    try {
      setAuthorizing(true)
      oauthError = null
      callbackInput = ''
      copiedAuthUrl = false
      const { init, authUrl } = await initiateFreebuff()
      currentFreebuffInit = init
      oauthAuthUrl = authUrl
      isOpen = true

      if (typeof window !== 'undefined' && authUrl) {
        window.open(authUrl, '_blank')
      }

      if (freebuffPollTimer) clearInterval(freebuffPollTimer)
      freebuffPollTimer = setInterval(async () => {
        try {
          if (!isOpen) {
            if (freebuffPollTimer) {
              clearInterval(freebuffPollTimer)
              freebuffPollTimer = null
            }
            setAuthorizing(false)
            return
          }
          const res = await api.pollFreebuff(
            init.fingerprintId,
            init.fingerprintHash,
            init.expiresAt
          )
          if (res?.status === 'authorized') {
            if (freebuffPollTimer) {
              clearInterval(freebuffPollTimer)
              freebuffPollTimer = null
            }
            setAuthorizing(false)
            isOpen = false
            onConnected()
            onFreebuffAuthorized()
          }
        } catch {}
      }, 2500)
    } catch (err) {
      setAuthorizing(false)
      await showAlertDialog(
        `Failed to start Freebuff flow: ${err instanceof Error ? err.message : String(err)}`
      )
    }
  }

  async function openGoogleConsumerOAuth() {
    oauthError = null
    callbackInput = ''
    copiedAuthUrl = false
    if (providerId === 'antigravity') {
      // Dialog first: client pair / refresh import fields live
      // there; authorize starts from its button, never env-only.
      isOpen = true
      return
    }
    try {
      applyPatch(await authorizeGoogle(providerId, loopbackCallback(), rememberPending))
      isOpen = true
    } catch (err) {
      await showAlertDialog(
        `Failed to initiate authorization: ${err instanceof Error ? err.message : String(err)}`
      )
    }
  }

  async function startAntigravityLogin() {
    oauthError = null
    try {
      applyPatch(
        await authorizeGoogle(
          providerId,
          loopbackCallback(),
          rememberPending,
          agClientId.trim(),
          agClientSecret.trim(),
          agProjectId.trim()
        )
      )
    } catch (err) {
      oauthError = err instanceof Error ? err.message : String(err)
    }
  }

  async function saveAntigravityProject() {
    if (!reconnectConnectionId) return
    oauthError = null
    isConnecting = true
    try {
      const res = await api.antigravitySetProject(reconnectConnectionId, agProjectId.trim())
      if (res?.error) throw new Error(res.error)
      isOpen = false
      onConnected()
    } catch (err) {
      oauthError = err instanceof Error ? err.message : String(err)
    } finally {
      isConnecting = false
    }
  }

  async function importAntigravityRefresh() {
    oauthError = null
    isConnecting = true
    try {
      const res = await api.antigravityImport(
        agRefreshToken.trim(),
        agClientId.trim(),
        agClientSecret.trim(),
        agProjectId.trim()
      )
      if (res?.error) throw new Error(res.error)
      isOpen = false
      onConnected()
    } catch (err) {
      oauthError = err instanceof Error ? err.message : String(err)
    } finally {
      isConnecting = false
    }
  }

  async function openPKCEOAuth() {
    oauthError = null
    callbackInput = ''
    copiedAuthUrl = false
    try {
      applyPatch(
        await authorizePkce({
          providerId,
          gitlabBaseUrl,
          gitlabClientId,
          gitlabClientSecret,
          dashboardCallback,
          loopbackCallback,
          remember: rememberPending,
          onLoopback: async ({ state, codeVerifier, nonce }) => {
            if (providerId === 'chatgpt') {
              await startChatgptLoopback(state, codeVerifier, nonce)
            } else if (providerId === 'codex') {
              await startCodexLoopback(state, codeVerifier)
            }
          },
        })
      )
      isOpen = true
    } catch (err) {
      await showAlertDialog(
        `Failed to initiate authorization: ${err instanceof Error ? err.message : String(err)}`
      )
    }
  }

  async function startCodexLoopback(state: string, codeVerifier: string) {
    stopCodexPoll()
    await startCodexListener(state, codeVerifier)
    codexPollTimer = setInterval(pollCodexStatus, 1500)
  }

  async function pollCodexStatus() {
    const outcome = await pollCodexListener(pkceState)
    if (outcome.kind === 'done') {
      stopCodexPoll()
      isOpen = false
      onConnected()
    } else if (outcome.kind === 'error') {
      stopCodexPoll()
      oauthError = outcome.message
    }
  }

  function stopCodexPoll() {
    if (codexPollTimer) {
      clearInterval(codexPollTimer)
      codexPollTimer = null
    }
  }

  async function startChatgptLoopback(state: string, codeVerifier: string, nonce: string) {
    stopChatgptPoll()
    await startChatgptListener(state, codeVerifier, nonce)
    chatgptPollTimer = setInterval(pollChatgptStatus, 1500)
  }

  async function pollChatgptStatus() {
    const outcome = await pollChatgptListener(pkceState)
    if (outcome.kind === 'done') {
      stopChatgptPoll()
      isOpen = false
      onConnected()
    } else if (outcome.kind === 'error') {
      stopChatgptPoll()
      oauthError = outcome.message
    }
  }

  function stopChatgptPoll() {
    if (chatgptPollTimer) {
      clearInterval(chatgptPollTimer)
      chatgptPollTimer = null
    }
  }

  // Dismissing the modal abandons the login, so any loopback listener and
  // poll loop it started have to be released with it.
  function closeOAuthModal() {
    isOpen = false
    stopDevicePoll()
    stopCodexPoll()
    stopChatgptPoll()
    kiroResetSignal++
    if (freebuffPollTimer) {
      clearInterval(freebuffPollTimer)
      freebuffPollTimer = null
    }
    setAuthorizing(false)
    onModalClose?.()
    if (providerId === 'codex') {
      void api.codexStopProxy().catch(() => {})
    } else if (providerId === 'chatgpt') {
      void api.chatgptStopProxy().catch(() => {})
    }
  }

  async function openAuthCodeOAuth() {
    oauthError = null
    callbackInput = ''
    try {
      applyPatch(
        await authorizeAuthCode({
          providerId,
          reconnectConnectionId,
          dashboardCallback,
          remember: rememberPending,
          onCaptchaStart: async () => {
            autoclawCaptchaBusy = true
            isOpen = true
            await tick()
            return autoclawCaptchaHost
          },
          onCaptchaDone: () => (autoclawCaptchaBusy = false),
        })
      )
      isOpen = true
    } catch (err) {
      await showAlertDialog(
        `Failed to initiate authorization: ${err instanceof Error ? err.message : String(err)}`
      )
    }
  }

  async function openCustomOAuth() {
    oauthError = null
    callbackInput = ''
    copiedAuthUrl = false
    try {
      applyPatch(await authorizeCustom(providerId, dashboardCallback, rememberPending))
      isOpen = true
    } catch (err) {
      await showAlertDialog(
        `Failed to initiate authorization: ${err instanceof Error ? err.message : String(err)}`
      )
    }
  }

  function resetKiroMethod() {
    kiroMethod = null
  }

  async function openKiroOAuth() {
    oauthError = null
    callbackInput = ''
    copiedAuthUrl = false
    stopDevicePoll()
    resetKiroMethod()
    isOpen = true
  }

  async function startKiroDeviceFlow(
    authMethod: 'builder-id' | 'idc',
    startUrl = '',
    region = 'us-east-1'
  ) {
    oauthError = null
    copiedAuthUrl = false
    stopDevicePoll()
    isConnecting = true
    try {
      applyPatch(await startDeviceFlow({ providerId: 'kiro', authMethod, startUrl, region }))
      pollDeviceOnce()
      devicePollTimer = setInterval(pollDeviceOnce, deviceInterval * 1000)
    } catch (err) {
      oauthError = err instanceof Error ? err.message : String(err)
    } finally {
      isConnecting = false
    }
  }

  async function openDeviceOAuth() {
    oauthError = null
    callbackInput = ''
    copiedAuthUrl = false
    stopDevicePoll()
    try {
      applyPatch(await startDeviceFlow({ providerId }))
      isOpen = true
      devicePollTimer = setInterval(pollDeviceOnce, deviceInterval * 1000)
    } catch (err) {
      oauthError = err instanceof Error ? err.message : String(err)
      isOpen = true
    }
  }

  async function pollDeviceOnce() {
    if (!isOpen || !deviceCode || isPollingDevice) return
    isPollingDevice = true
    try {
      const res = await api.devicePoll(providerId, deviceCode, deviceSession)
      if (res?.interval && res.interval > deviceInterval) {
        deviceInterval = res.interval
        if (devicePollTimer) {
          clearInterval(devicePollTimer)
          devicePollTimer = setInterval(pollDeviceOnce, deviceInterval * 1000)
        }
      }
      if (res?.status === 'authorized') {
        stopDevicePoll()
        isOpen = false
        onConnected()
      } else if (res?.status === 'error') {
        stopDevicePoll()
        oauthError = res?.error || 'Authorization failed'
      }
    } catch {
      // Biarkan polling berikutnya mencoba lagi.
    } finally {
      isPollingDevice = false
    }
  }

  function stopDevicePoll() {
    if (devicePollTimer) {
      clearInterval(devicePollTimer)
      devicePollTimer = null
    }
    deviceUserCode = ''
    deviceCode = ''
  }

  function openSpecialOAuth() {
    // cursor (import/auto-import), kimchi (browser token), xiaomi-mimo (ECDH).
    // gitlab PAT & iflow cookie reuse the generic modal + special submit.
    oauthError = null
    callbackInput = ''
    copiedAuthUrl = false
    specialToken = ''
    specialExtra = ''
    specialBaseUrl = ''
    customVerifier = ''
    oauthAuthUrl = ''
    if (
      providerId === 'kimchi' ||
      providerId === 'xiaomi-mimo' ||
      providerId === 'commandcode-go'
    ) {
      openSpecialAuthorize()
      return
    }
    isOpen = true
  }

  async function openSpecialAuthorize() {
    try {
      applyPatch(await authorizeSpecial(providerId, dashboardCallback, rememberPending))
      isOpen = true
    } catch (err) {
      oauthError = err instanceof Error ? err.message : String(err)
      isOpen = true
    }
  }

  async function cursorAutoImportNow() {
    oauthError = null
    isConnecting = true
    try {
      const outcome = await cursorAutoImport()
      if (outcome.kind === 'error') {
        oauthError = outcome.message
      } else {
        isOpen = false
        onConnected()
      }
    } finally {
      isConnecting = false
    }
  }

  function dashboardOrigin(): string {
    if (typeof window !== 'undefined' && window.location?.origin) return window.location.origin
    return 'http://localhost:20130'
  }

  function openGenericOAuth() {
    // No generic authorize endpoint: never redirect to Google/Antigravity.
    // Show the modal with manual-token import instructions instead.
    oauthError = null
    oauthAuthUrl = ''
    callbackInput = ''
    copiedAuthUrl = false
    clineCodeVerifier = ''
    clineRedirectUri = ''
    isOpen = true
  }

  async function openClineOAuth() {
    oauthError = null
    callbackInput = ''
    copiedAuthUrl = false
    try {
      applyPatch(await authorizeCline(providerId, dashboardCallback, rememberPending))
      isOpen = true
    } catch (err) {
      await showAlertDialog(
        `Failed to initiate authorization: ${err instanceof Error ? err.message : String(err)}`
      )
    }
  }

  function copyAuthUrl() {
    if (!oauthAuthUrl) return
    copyToClipboard(oauthAuthUrl)
    copiedAuthUrl = true
    setTimeout(() => (copiedAuthUrl = false), 2000)
  }

  async function submitManualCallback() {
    const raw = callbackInput.trim()
    isConnecting = true
    oauthError = null
    try {
      const outcome = await submitManualCallbackCore({
        providerId,
        providerName,
        raw,
        callbackInput,
        specialToken,
        specialExtra,
        specialBaseUrl,
        isClineOAuth,
        isPKCEOAuth,
        isAuthCodeOAuth,
        isCustomOAuth,
        isSpecialOAuth,
        clineCodeVerifier,
        clineRedirectUri,
        pkceCodeVerifier,
        pkceState,
        pkceRedirectUri,
        pkceNonce,
        autoclawDeviceId,
        customState,
        customVerifier,
        customSystemId,
        commandCodeGoState,
        gitlabBaseUrl,
        gitlabClientId,
        gitlabClientSecret,
        reconnectConnectionId,
        currentFreebuffInit,
        onModalClose,
        loopbackCallback,
      })
      if (outcome.kind === 'freebuff-connected') {
        if (freebuffPollTimer) {
          clearInterval(freebuffPollTimer)
          freebuffPollTimer = null
        }
        setAuthorizing(false)
        isOpen = false
        onConnected()
        onFreebuffAuthorized()
      } else if (outcome.kind === 'connected') {
        isOpen = false
        onConnected()
      } else if (outcome.kind === 'error') {
        oauthError = outcome.message
      }
    } finally {
      isConnecting = false
    }
  }
</script>

<!-- 2. OAuth / Antigravity Connect Modal -->
{#if isOpen}
  <OAuthModalBody
    {providerId}
    {providerName}
    {reconnectConnectionId}
    bind:kiroMethod
    {deviceUserCode}
    {deviceInterval}
    bind:isConnecting
    {isPollingDevice}
    {isClineOAuth}
    {oauthAuthUrl}
    {copiedAuthUrl}
    {oauthError}
    {autoclawCaptchaBusy}
    bind:autoclawCaptchaHost
    bind:specialToken
    bind:specialExtra
    bind:specialBaseUrl
    bind:callbackInput
    bind:gitlabBaseUrl
    bind:gitlabClientId
    bind:gitlabClientSecret
    bind:agClientId
    bind:agClientSecret
    bind:agRefreshToken
    bind:agProjectId
    onAntigravitySetProject={saveAntigravityProject}
    onAntigravityLogin={startAntigravityLogin}
    onAntigravityImport={importAntigravityRefresh}
    {kiroResetSignal}
    {dashboardCallback}
    onClose={closeOAuthModal}
    {onConnected}
    onStartKiroDeviceFlow={startKiroDeviceFlow}
    onError={(message) => (oauthError = message)}
    onConnectingChange={(value) => (isConnecting = value)}
    onDismissKiro={() => (isOpen = false)}
    onStopDevicePoll={stopDevicePoll}
    onCursorAutoImport={cursorAutoImportNow}
    onCopyAuthUrl={copyAuthUrl}
    onPollDevice={pollDeviceOnce}
    onSubmit={submitManualCallback}
  />
{/if}
