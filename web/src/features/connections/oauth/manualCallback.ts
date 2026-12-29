import { api } from '../../../api/client'
import { loadPendings, matchPending } from '../../../shared/lib/oauth-handoff'

export type ManualCallbackOutcome =
  | { kind: 'connected' }
  | { kind: 'freebuff-connected' }
  | { kind: 'error'; message: string }
  | { kind: 'noop' }

export interface ManualCallbackInput {
  providerId: string
  providerName: string
  raw: string
  callbackInput: string
  specialToken: string
  specialExtra: string
  specialBaseUrl: string
  isClineOAuth: boolean
  isPKCEOAuth: boolean
  isAuthCodeOAuth: boolean
  isCustomOAuth: boolean
  isSpecialOAuth: boolean
  clineCodeVerifier: string
  clineRedirectUri: string
  pkceCodeVerifier: string
  pkceState: string
  pkceRedirectUri: string
  pkceNonce: string
  autoclawDeviceId: string
  customState: string
  customVerifier: string
  customSystemId: string
  commandCodeGoState: string
  gitlabBaseUrl: string
  gitlabClientId: string
  gitlabClientSecret: string
  reconnectConnectionId: string | null
  currentFreebuffInit: {
    fingerprintId: string
    fingerprintHash: string
    expiresAt: string | number
    loginUrl: string
  } | null
  onModalClose?: () => void
  loopbackCallback: () => string
}

/**
 * Exchange a pasted callback/token for a connection. Pure outcome: the
 * caller owns modal state, timers and the connected callbacks, and applies
 * the returned outcome in the same order this flow used to mutate them.
 */
export async function submitManualCallback(
  input: ManualCallbackInput
): Promise<ManualCallbackOutcome> {
  const {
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
  } = input
  try {
    if (providerId === 'freebuff') {
      // Direct manual token input
      if (
        raw &&
        !raw.includes('http') &&
        !raw.includes('auth_code=') &&
        raw.length >= 24 &&
        !raw.includes('/')
      ) {
        await api.createConnection({
          provider: 'freebuff',
          authType: 'oauth',
          name: 'Freebuff (manual)',
          apiKey: raw,
        })
        return { kind: 'freebuff-connected' }
      }

      // Immediate poll verification
      if (currentFreebuffInit) {
        const res = await api.pollFreebuff(
          currentFreebuffInit.fingerprintId,
          currentFreebuffInit.fingerprintHash,
          currentFreebuffInit.expiresAt
        )
        const status: string = res?.status || 'pending'
        if (res?.status === 'authorized') {
          return { kind: 'freebuff-connected' }
        } else if (res?.status === 'pending') {
          return {
            kind: 'error',
            message:
              'Status is still pending. If the Freebuff tab opened on the /onboard page, finish the onboarding step in that tab, then click Check & Connect again.',
          }
        } else if (res?.status === 'expired') {
          return {
            kind: 'error',
            message:
              'The authorization session has expired. Close this modal and click Authorize Freebuff CLI again.',
          }
        } else {
          return {
            kind: 'error',
            message: `Status: ${status}. Make sure the browser login is complete.`,
          }
        }
      } else {
        return {
          kind: 'error',
          message:
            'The Freebuff session has not been started yet. Click Authorize Freebuff CLI again.',
        }
      }
    }

    if (!raw) return { kind: 'noop' }
    let code = raw.trim()
    let redirectUri: string | undefined
    let callbackState: string | undefined
    // ChatGPT (SIWC): a pasted callback URL carries the client_id OpenAI
    // issued for this host's registration. The exchange must send that id
    // back, or the grant is refused — the server-side loopback listener
    // normally consumes this redirect itself, and this is its fallback.
    let chatgptClientId: string | undefined
    if (providerId === 'chatgpt' && raw.includes('://')) {
      try {
        const pasted = new URL(raw.trim())
        const callbackError = pasted.searchParams.get('error')
        if (callbackError) {
          throw new Error(pasted.searchParams.get('error_description') || callbackError)
        }
        const callbackCode = pasted.searchParams.get('code') || ''
        if (!callbackCode) throw new Error('No authorization code found in URL')
        code = callbackCode
        redirectUri = `${pasted.origin}${pasted.pathname}`
        const issuedClientId = pasted.searchParams.get('client_id')
        if (issuedClientId) chatgptClientId = issuedClientId
      } catch (err) {
        return { kind: 'error', message: err instanceof Error ? err.message : String(err) }
      }
    }
    if (code.includes('code=')) {
      try {
        const u = new URL(code)
        code = u.searchParams.get('code') || code
        redirectUri = `${u.origin}${u.pathname}`
        callbackState = u.searchParams.get('state') || undefined
      } catch {
        const match = code.match(/code=([^&]+)/)
        if (match) code = decodeURIComponent(match[1])
      }
    }
    while (code.includes('%')) {
      try {
        const decoded = decodeURIComponent(code)
        if (decoded === code) break
        code = decoded
      } catch {
        break
      }
    }
    if (isClineOAuth) {
      if (!clineCodeVerifier) {
        return {
          kind: 'error',
          message:
            'The authorization session has not been started yet. Close this modal and click Log in again.',
        }
      }
      try {
        const res = await api.clineExchange(
          providerId,
          code,
          clineCodeVerifier,
          redirectUri || clineRedirectUri || undefined
        )
        if (
          !res ||
          (res as { error?: string })?.error ||
          (res as { status?: string })?.status === 'error'
        ) {
          return {
            kind: 'error',
            message: (res as { error?: string })?.error || 'Authorization failed',
          }
        }
        return { kind: 'connected' }
      } catch (err) {
        return { kind: 'error', message: err instanceof Error ? err.message : String(err) }
      }
    }
    if (isPKCEOAuth) {
      if (!pkceCodeVerifier) {
        return {
          kind: 'error',
          message:
            'The authorization session has not been started yet. Close this modal and click Log in again.',
        }
      }
      try {
        const res = await api.pkceExchange({
          provider: providerId,
          code,
          codeVerifier: pkceCodeVerifier,
          redirectUri: redirectUri || pkceRedirectUri || undefined,
          state: pkceState || undefined,
          baseUrl: providerId === 'gitlab' ? gitlabBaseUrl.trim() || undefined : undefined,
          clientId:
            providerId === 'chatgpt'
              ? chatgptClientId
              : providerId === 'gitlab'
                ? gitlabClientId.trim() || undefined
                : undefined,
          clientSecret:
            providerId === 'gitlab' ? gitlabClientSecret.trim() || undefined : undefined,
          nonce: providerId === 'chatgpt' ? pkceNonce || undefined : undefined,
        })
        if (
          !res ||
          (res as { error?: string })?.error ||
          (res as { status?: string })?.status === 'error'
        ) {
          return {
            kind: 'error',
            message: (res as { error?: string })?.error || 'Authorization failed',
          }
        }
        return { kind: 'connected' }
      } catch (err) {
        return { kind: 'error', message: err instanceof Error ? err.message : String(err) }
      }
    }
    if (providerId === 'autoclaw') {
      try {
        const res = await api.autoclawExchange({
          code,
          redirectUri: redirectUri || pkceRedirectUri || undefined,
          state: pkceState || undefined,
          deviceId: autoclawDeviceId || undefined,
        })
        if (
          !res ||
          (res as { error?: string })?.error ||
          (res as { status?: string })?.status === 'error'
        ) {
          return {
            kind: 'error',
            message: (res as { error?: string })?.error || 'Authorization failed',
          }
        }
        return { kind: 'connected' }
      } catch (err) {
        return { kind: 'error', message: err instanceof Error ? err.message : String(err) }
      }
    }
    if (isAuthCodeOAuth) {
      // The reconnect id is single-use: it rides this one exchange and is
      // cleared the moment it is consumed, so a later ordinary login on the
      // same page can never replay it onto an unrelated connection.
      const reconnectId = reconnectConnectionId
      if (reconnectId) onModalClose?.()
      try {
        const res = await api.authcodeExchange({
          provider: providerId,
          code,
          redirectUri: redirectUri || pkceRedirectUri || undefined,
          state: pkceState || undefined,
          reconnectConnectionId: reconnectId || undefined,
        })
        if (
          !res ||
          (res as { error?: string })?.error ||
          (res as { status?: string })?.status === 'error'
        ) {
          return {
            kind: 'error',
            message: (res as { error?: string })?.error || 'Authorization failed',
          }
        }
        return { kind: 'connected' }
      } catch (err) {
        return { kind: 'error', message: err instanceof Error ? err.message : String(err) }
      }
    }
    if (isCustomOAuth) {
      if (!raw) return { kind: 'noop' }
      try {
        const res = await api.customExchange(providerId as 'trae' | 'windsurf' | 'zed', {
          code: raw,
          state: customState || undefined,
          codeVerifier: customVerifier || undefined,
          systemId: customSystemId || undefined,
        })
        if (
          !res ||
          (res as { error?: string })?.error ||
          (res as { status?: string })?.status === 'error'
        ) {
          return {
            kind: 'error',
            message: (res as { error?: string })?.error || 'Authorization failed',
          }
        }
        return { kind: 'connected' }
      } catch (err) {
        return { kind: 'error', message: err instanceof Error ? err.message : String(err) }
      }
    }
    if (isSpecialOAuth) {
      const tok = (specialToken || callbackInput).trim()
      if (!tok && providerId !== 'cursor') {
        return { kind: 'error', message: 'Tempel token / callback terlebih dahulu.' }
      }
      try {
        let res: { success?: boolean; status?: string; error?: string } | null = null
        if (providerId === 'cursor') {
          if (!tok || !specialExtra.trim()) {
            return { kind: 'error', message: 'Enter the access token and machine ID.' }
          }
          res = await api.cursorImport(tok, specialExtra.trim())
        } else if (providerId === 'kimchi') {
          res = await api.kimchiExchange(tok)
        } else if (providerId === 'commandcode-go') {
          res = await api.commandCodeGoExchange({
            code: tok,
            state: commandCodeGoState || undefined,
          })
        } else if (providerId === 'xiaomi-mimo') {
          if (!customVerifier) {
            return {
              kind: 'error',
              message:
                'The authorization session has not been started yet. Close this modal and click Log in again.',
            }
          }
          res = await api.mimoExchange(tok, customVerifier)
        }
        if (!res || res?.error || (res.status && res.status === 'error')) {
          return { kind: 'error', message: res?.error || 'Authorization failed' }
        }
        return { kind: 'connected' }
      } catch (err) {
        return { kind: 'error', message: err instanceof Error ? err.message : String(err) }
      }
    }
    if (providerId === 'gitlab' && specialToken.trim()) {
      // GitLab PAT mode (disamping OAuth PKCE).
      try {
        const res = await api.gitlabPAT(specialToken.trim(), specialBaseUrl.trim() || undefined)
        if (
          !res ||
          (res as { error?: string })?.error ||
          !(res as { success?: boolean })?.success
        ) {
          return {
            kind: 'error',
            message: (res as { error?: string })?.error || 'Authorization failed',
          }
        }
        return { kind: 'connected' }
      } catch (err) {
        return { kind: 'error', message: err instanceof Error ? err.message : String(err) }
      }
    }
    if (providerId === 'iflow' && specialToken.trim()) {
      // iFlow cookie mode (disamping OAuth authcode).
      try {
        const res = await api.iflowCookie(specialToken.trim())
        if (
          !res ||
          (res as { error?: string })?.error ||
          !(res as { success?: boolean })?.success
        ) {
          return {
            kind: 'error',
            message: (res as { error?: string })?.error || 'Authorization failed',
          }
        }
        return { kind: 'connected' }
      } catch (err) {
        return { kind: 'error', message: err instanceof Error ? err.message : String(err) }
      }
    }
    if (providerId === 'kiro' && (raw.includes('code=') || raw.includes('://'))) {
      // Kiro social portal callback pasted into the generic field:
      // http://localhost:3128/oauth/callback?login_option=google&code=…&state=…
      // Extract code+state and exchange (verifier is server-side by state).
      try {
        const u = new URL(raw.trim())
        const errParam = u.searchParams.get('error')
        if (errParam) throw new Error(u.searchParams.get('error_description') || errParam)
        const cbCode = u.searchParams.get('code') || ''
        if (!cbCode) throw new Error('No authorization code found in callback URL')
        const loginOption = u.searchParams.get('login_option') === 'github' ? 'github' : 'google'
        const res = await api.kiroSocialExchange(
          cbCode,
          '',
          loginOption,
          u.searchParams.get('state') || undefined
        )
        if (!res || (res as { error?: string })?.error) {
          return {
            kind: 'error',
            message: (res as { error?: string })?.error || 'Authorization failed',
          }
        }
        return { kind: 'connected' }
      } catch (err) {
        return { kind: 'error', message: err instanceof Error ? err.message : String(err) }
      }
    }
    if (providerId !== 'antigravity' && providerId !== 'agy-acp') {
      if (raw.includes('code=') || raw.includes('http')) {
        return {
          kind: 'error',
          message: `Direct OAuth login is not supported for ${providerName}. Paste an access token / refresh token instead.`,
        }
      }
      try {
        const res = await api.importOAuthToken(providerId, raw)
        if (!res || (res as { error?: string })?.error) {
          return {
            kind: 'error',
            message: (res as { error?: string })?.error || 'Token import failed',
          }
        }
        return { kind: 'connected' }
      } catch (err) {
        return { kind: 'error', message: err instanceof Error ? err.message : String(err) }
      }
    }
    let pending = null
    try {
      pending = matchPending(loadPendings(window.localStorage), providerId, callbackState || '')
    } catch {
      pending = null
    }
    const exchangeRedirectUri = pending?.redirectUri || redirectUri || loopbackCallback()
    const exchangeState = callbackState || pending?.state
    const res =
      providerId === 'agy-acp'
        ? await api.agyACPExchange(code, exchangeRedirectUri, exchangeState)
        : await api.antigravityExchange(code, exchangeRedirectUri, exchangeState)
    if (res?.success === false || (res as { error?: string })?.error) {
      return {
        kind: 'error',
        message: (res as { error?: string })?.error || 'Authorization failed',
      }
    }
    return { kind: 'connected' }
  } catch (err) {
    return { kind: 'error', message: err instanceof Error ? err.message : String(err) }
  }
}
