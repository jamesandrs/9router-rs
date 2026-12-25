import { api } from '../../../api/client'
import {
  CHATGPT_REDIRECT_URI,
  CODEX_REDIRECT_URI,
} from '../../../shared/lib/oauth-handoff'
import { runAutoclawCaptcha, type AutoclawCaptchaConfig } from '../../../shared/lib/autoclawCaptcha'

/** Session fields an authorize flow minted; the modal applies the patch. */
export interface OAuthPatch {
  oauthAuthUrl?: string
  clineCodeVerifier?: string
  clineRedirectUri?: string
  pkceCodeVerifier?: string
  pkceState?: string
  pkceRedirectUri?: string
  pkceNonce?: string
  autoclawDeviceId?: string
  customState?: string
  customVerifier?: string
  customSystemId?: string
  commandCodeGoState?: string
  deviceUserCode?: string
  deviceCode?: string
  deviceSession?: Record<string, unknown>
  deviceInterval?: number
  callbackInput?: string
  gitlabBaseUrl?: string
  gitlabClientId?: string
  gitlabClientSecret?: string
}

export interface PendingOAuth {
  state: string
  verifier?: string
  redirectUri?: string
  extra?: Record<string, string>
}

export type RememberPending = (pending: PendingOAuth) => void

export async function authorizeGoogle(
  providerId: string,
  redirectUri: string,
  remember: RememberPending
): Promise<OAuthPatch> {
    // Behind a reverse proxy the dashboard origin carries no listener port,
    // so the browser would send the code to localhost:80/443 where nothing
    // listens. Ask the gateway to pin the loopback redirect to its own port;
    // its /callback page records the code and the modal polls it back
    // cross-origin through /api/oauth/callback-result.
    const behindProxy = !['localhost', '127.0.0.1', '[::1]'].includes(window.location.hostname)
    const res =
      providerId === 'agy-acp'
        ? await api.getAGYACPAuthorizeUrl(redirectUri, behindProxy)
        : await api.getAntigravityAuthorizeUrl(redirectUri, behindProxy)
    const authUrl = res.authUrl || res.url || res.redirectUrl
    if (res.state) {
      remember({
        state: res.state,
        redirectUri: res.redirectUri || redirectUri,
      })
    }
    if (typeof window !== 'undefined' && authUrl) {
      window.open(authUrl, '_blank', 'width=600,height=700')
    }
    return { oauthAuthUrl: authUrl }
}

export async function authorizePkce(input: {
  providerId: string
  gitlabBaseUrl: string
  gitlabClientId: string
  gitlabClientSecret: string
  dashboardCallback: () => string
  loopbackCallback: () => string
  remember: RememberPending
  onLoopback: (session: { state: string; codeVerifier: string; nonce: string }) => Promise<void>
}): Promise<OAuthPatch> {
  const {
    providerId,
    gitlabBaseUrl,
    gitlabClientId,
    gitlabClientSecret,
    dashboardCallback,
    loopbackCallback,
    remember,
    onLoopback,
  } = input
    // Codex cannot use the dashboard callback: OpenAI only accepts the
    // redirect URI registered for the Codex CLI client.
    // Claude's public client only registers loopback callbacks, so a custom
    // domain /callback is refused ("Redirect URI ... is not supported").
    // ChatGPT (SIWC) authorizes only on its own registered loopback URI,
    // and the token exchange needs the client_id that redirect carries.
    const cb =
      providerId === 'chatgpt'
        ? CHATGPT_REDIRECT_URI
        : providerId === 'codex'
          ? CODEX_REDIRECT_URI
          : providerId === 'claude'
            ? loopbackCallback()
            : dashboardCallback()
    const res = await api.pkceAuthorize(
      providerId,
      providerId === 'gitlab'
        ? {
            redirectUri: cb,
            baseUrl: gitlabBaseUrl.trim() || undefined,
            clientId: gitlabClientId.trim() || undefined,
          }
        : { redirectUri: cb }
    )
    const authUrl = res.url || res.authUrl
    const codeVerifier = res.codeVerifier || ''
    const state = res.state || ''
    const redirectUri = res.redirectUri || cb
    const nonce = res.nonce || ''
    if (providerId === 'chatgpt' || providerId === 'codex') {
      await onLoopback({ state, codeVerifier, nonce })
    }
    remember({
      state,
      verifier: codeVerifier,
      redirectUri,
      extra: {
        state,
        baseUrl: gitlabBaseUrl.trim(),
        clientId: gitlabClientId.trim(),
        clientSecret: gitlabClientSecret.trim(),
      },
    })
    if (typeof window !== 'undefined' && authUrl) {
      window.open(authUrl, '_blank', 'width=600,height=700')
    }
    return {
      oauthAuthUrl: authUrl,
      pkceCodeVerifier: codeVerifier,
      pkceState: state,
      pkceRedirectUri: redirectUri,
      pkceNonce: nonce,
    }
}

export async function authorizeAuthCode(input: {
  providerId: string
  reconnectConnectionId: string | null
  dashboardCallback: () => string
  remember: RememberPending
  onCaptchaStart: () => Promise<HTMLElement | null>
  onCaptchaDone: () => void
}): Promise<OAuthPatch> {
  const { providerId, reconnectConnectionId, dashboardCallback, remember, onCaptchaStart, onCaptchaDone } =
    input
    let captchaProof: string | undefined
    if (providerId === 'autoclaw') {
      const captchaHost = await onCaptchaStart()
      try {
        const config = await api.autoclawCaptchaConfig()
        if (config.enabled && config.region && config.prefix && config.sceneId && captchaHost) {
          captchaProof = await runAutoclawCaptcha(config as AutoclawCaptchaConfig, captchaHost)
        }
      } finally {
        onCaptchaDone()
      }
    }
    const res = providerId === 'autoclaw'
      ? await api.autoclawAuthorize(dashboardCallback(), captchaProof)
      : await api.authcodeAuthorize(providerId, dashboardCallback(), reconnectConnectionId || undefined)
    const authUrl = res.url || res.authUrl
    const state = res.state || ''
    const redirectUri = res.redirectUri || ''
    const deviceId = typeof (res as unknown as { deviceId?: unknown }).deviceId === 'string' ? (res as unknown as { deviceId: string }).deviceId : ''
    remember({ state, redirectUri, extra: { state } })
    if (typeof window !== 'undefined' && authUrl) {
      window.open(authUrl, '_blank', 'width=600,height=700')
    }
    return {
      oauthAuthUrl: authUrl,
      pkceState: state,
      pkceRedirectUri: redirectUri,
      autoclawDeviceId: deviceId,
      pkceCodeVerifier: '',
    }
}

export async function authorizeCustom(
  providerId: string,
  dashboardCallback: () => string,
  remember: RememberPending
): Promise<OAuthPatch> {
    const res = await api.customAuthorize(providerId as 'trae' | 'windsurf' | 'zed', dashboardCallback())
    const authUrl = res.url || res.authUrl
    const state = res.state || res.loginTraceId || ''
    const verifier = res.codeVerifier || ''
    const systemId = res.systemId || ''
    const redirectUri = res.redirectUri || ''
    remember({
      state,
      verifier,
      redirectUri,
      extra: { state, systemId },
    })
    if (typeof window !== 'undefined' && authUrl) {
      window.open(authUrl, '_blank', 'width=600,height=700')
    }
    return {
      oauthAuthUrl: authUrl,
      customState: state,
      customVerifier: verifier,
      customSystemId: systemId,
      pkceRedirectUri: redirectUri,
    }
}

export async function authorizeCline(
  providerId: string,
  dashboardCallback: () => string,
  remember: RememberPending
): Promise<OAuthPatch> {
    const res = await api.getClineAuthorizeUrl(providerId, dashboardCallback())
    const authUrl = res.url || res.authUrl
    const codeVerifier = res.codeVerifier || ''
    const redirectUri = res.redirectUri || ''
    remember({ state: res.state || '', verifier: codeVerifier, redirectUri })
    if (typeof window !== 'undefined' && authUrl) {
      window.open(authUrl, '_blank', 'width=600,height=700')
    }
    return { oauthAuthUrl: authUrl, clineCodeVerifier: codeVerifier, clineRedirectUri: redirectUri }
}

export async function authorizeSpecial(
  providerId: string,
  dashboardCallback: () => string,
  remember: RememberPending
): Promise<OAuthPatch> {
    const cb = dashboardCallback()
    const res = providerId === 'kimchi'
      ? await api.kimchiAuthorize(cb)
      : providerId === 'commandcode-go'
        ? await api.commandCodeGoAuthorize(cb)
        : await api.mimoAuthorize(cb)
    const authUrl = res.url || res.authUrl
    const verifier = (res as { codeVerifier?: string }).codeVerifier || ''
    const commandCodeGoState = providerId === 'commandcode-go' ? (res as { state?: string }).state || '' : undefined
    remember({
      state: (res as { state?: string }).state || '',
      verifier: verifier || undefined,
    })
    if (typeof window !== 'undefined' && authUrl) {
      window.open(authUrl, '_blank')
    }
    return { oauthAuthUrl: authUrl, customVerifier: verifier, commandCodeGoState }
}

export async function cursorAutoImport(): Promise<
  { kind: 'connected' } | { kind: 'error'; message: string }
> {
  try {
    const res = await api.cursorAutoImport()
    if (!res || (res as { error?: string })?.error || !(res as { success?: boolean })?.success) {
      return {
        kind: 'error',
        message:
          (res as { error?: string })?.error ||
          'Auto-import failed. Make sure Cursor IDE is installed and signed in on this host.',
      }
    }
    return { kind: 'connected' }
  } catch (err) {
    return { kind: 'error', message: err instanceof Error ? err.message : String(err) }
  }
}

export async function startDeviceFlow(input: {
  providerId: string
  authMethod?: 'builder-id' | 'idc'
  startUrl?: string
  region?: string
}): Promise<OAuthPatch> {
  const { providerId, authMethod, startUrl = '', region = 'us-east-1' } = input
    const res =
      providerId === 'kiro'
        ? await api.deviceStart(
            'kiro',
            authMethod === 'idc'
              ? { startUrl, region, authMethod: 'idc' }
              : { authMethod: 'builder-id' }
          )
        : await api.deviceStart(providerId)
    const authUrl = res.verification_uri_complete || res.verification_uri || ''
    if (typeof window !== 'undefined' && authUrl) {
      window.open(authUrl, '_blank')
    }
    return {
      oauthAuthUrl: authUrl,
      deviceUserCode: res.user_code || '',
      deviceCode: res.device_code || '',
      deviceSession: res.session || {},
      deviceInterval: res.interval && res.interval > 0 ? res.interval : 5,
    }
}

export async function initiateFreebuff(): Promise<{
  init: {
    fingerprintId: string
    fingerprintHash: string
    expiresAt: string | number
    loginUrl: string
  }
  authUrl: string
}> {
  const init = await api.initiateFreebuff()
  return {
    init: {
      fingerprintId: init.fingerprintId,
      fingerprintHash: init.fingerprintHash,
      expiresAt: init.expiresAt,
      loginUrl: init.loginUrl,
    },
    authUrl: init.loginUrl,
  }
}
