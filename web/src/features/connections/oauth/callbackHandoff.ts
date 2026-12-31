import { api } from '../../../api/client'
import {
  clearCallback,
  clearPending,
  loadPendings,
  matchPending,
  OAUTH_CALLBACK_KEY,
  OAUTH_CHANNEL,
  readCallback,
  writeCallback,
} from '../../../shared/lib/oauth-handoff'
import type { OAuthPatch } from './authorize'

export interface CallbackHandoffDeps {
  providerId: () => string
  isOpen: () => boolean
  isConnecting: () => boolean
  flowKind: () => 'cline' | 'pkce' | 'custom' | 'other'
  apply: (patch: OAuthPatch) => void
  setError: (message: string) => void
  submit: () => void
  onAntigravityConnected: () => void
  loopbackCallback: () => string
}

/**
 * Listen for the callback tab while the OAuth modal is open: storage and
 * BroadcastChannel handoff plus the server callback poll. Returns the
 * cleanup the modal's effect runs on close/re-run; every listener, the
 * 1500ms interval and the in-flight guard are released exactly there.
 */
export function setupCallbackHandoff(deps: CallbackHandoffDeps): () => void {
  let autoSubmitted = false

  function consumeOAuthCallback(): boolean {
    if (typeof window === 'undefined' || autoSubmitted || deps.isConnecting() || !deps.isOpen())
      return false
    let cb
    try {
      cb = readCallback(window.localStorage)
    } catch {
      return false
    }
    if (!cb || (!cb.raw && !cb.error)) return false
    if (cb.error) {
      deps.setError(`Login failed: ${cb.error}${cb.errorDesc ? ` — ${cb.errorDesc}` : ''}}`)
      try {
        clearCallback(window.localStorage)
      } catch {
        /* noop */
      }
      return true
    }
    let pendings
    try {
      pendings = loadPendings(window.localStorage)
    } catch {
      return false
    }
    const pending = matchPending(pendings, deps.providerId(), cb.state)
    if (!pending || pending.provider !== deps.providerId()) return false
    const patch: OAuthPatch = {}
    // Restore session values saved at authorize time.
    if (pending.verifier) {
      if (deps.flowKind() === 'cline') patch.clineCodeVerifier = pending.verifier
      else if (deps.flowKind() === 'pkce') patch.pkceCodeVerifier = pending.verifier
      else patch.customVerifier = pending.verifier
    }
    // Command Code Go echoes the CSRF state back on exchange. The callback tab
    // hands the value over through localStorage, so it has to come back out of
    // the pending entry here — a fresh modal never ran openSpecialAuthorize and
    // would otherwise submit without it.
    if (deps.providerId() === 'commandcode-go' && pending.state)
      patch.commandCodeGoState = pending.state
    if (pending.redirectUri) {
      if (deps.flowKind() === 'cline') patch.clineRedirectUri = pending.redirectUri
      else patch.pkceRedirectUri = pending.redirectUri
    }
    const extra = pending.extra || {}
    if (extra.state) {
      if (deps.flowKind() === 'custom') patch.customState = extra.state
      else patch.pkceState = extra.state
    }
    if (deps.providerId() === 'gitlab') {
      if (extra.baseUrl) patch.gitlabBaseUrl = extra.baseUrl
      if (extra.clientId) patch.gitlabClientId = extra.clientId
      if (extra.clientSecret) patch.gitlabClientSecret = extra.clientSecret
    }
    if (extra.systemId) patch.customSystemId = extra.systemId
    // Carry state into submit: pending is cleared below, and
    // Antigravity exchange needs state to find its server-side
    // PKCE session (verifier). Raw code alone loses it.
    patch.callbackInput = cb.raw.includes('state=')
      ? cb.raw
      : cb.raw.includes('://')
        ? `${cb.raw}${cb.raw.includes('?') ? '&' : '?'}state=${encodeURIComponent(pending.state)}`
        : `${pending.redirectUri || deps.loopbackCallback()}?code=${encodeURIComponent(cb.raw)}&state=${encodeURIComponent(pending.state)}`
    try {
      clearPending(window.localStorage, pending.provider, pending.state)
      clearCallback(window.localStorage)
    } catch {
      /* noop */
    }
    autoSubmitted = true
    deps.apply(patch)
    deps.submit()
    return true
  }

  let cancelled = false
  let serverPollInFlight = false
  consumeOAuthCallback()

  async function pollServerCallback() {
    if (
      cancelled ||
      serverPollInFlight ||
      autoSubmitted ||
      deps.isConnecting() ||
      !deps.isOpen() ||
      deps.providerId() === 'codex'
    ) {
      return
    }
    let pending
    try {
      pending = matchPending(loadPendings(window.localStorage), deps.providerId(), '')
    } catch {
      return
    }
    if (!pending?.state) return
    serverPollInFlight = true
    try {
      const res = await api.getOAuthCallbackResult(pending.state)
      if (!cancelled && res.found && (res.raw || res.error)) {
        try {
          writeCallback(window.localStorage, {
            state: res.state || pending.state,
            raw: res.raw || '',
            error: res.error || '',
            errorDesc: res.errorDesc || '',
          })
        } catch {
          /* storage blocked */
        }
        consumeOAuthCallback()
      }
    } catch {
      /* retry on next poll */
    } finally {
      serverPollInFlight = false
    }
  }

  const onStorage = (e: StorageEvent) => {
    if (e.key === OAUTH_CALLBACK_KEY || e.key === null) consumeOAuthCallback()
  }
  window.addEventListener('storage', onStorage)
  const onWindowMessage = (e: MessageEvent) => {
    const trustedOrigin =
      e.origin === window.location.origin || e.origin === new URL(deps.loopbackCallback()).origin
    if (!trustedOrigin) return
    if (e.data?.type === 'oauth_callback' && e.data?.data) {
      const data = e.data.data as {
        code?: string
        token?: string
        raw?: string
        state?: string
        error?: string
        errorDescription?: string
      }
      if (data.error) {
        deps.setError(
          `Login failed: ${data.error}${data.errorDescription ? ` — ${data.errorDescription}` : ''}`
        )
        return
      }
      const raw = data.code || data.token || data.raw || ''
      if (raw) {
        try {
          writeCallback(window.localStorage, {
            state: data.state || '',
            raw,
            error: '',
            errorDesc: '',
          })
        } catch {
          /* storage blocked */
        }
        consumeOAuthCallback()
      }
      return
    }
    if (e.data?.type === '9router-oauth-success' && (e.data?.provider === 'antigravity-cli' || e.data?.provider === 'antigravity')) {
      deps.onAntigravityConnected()
    } else if (e.data?.type === '9router-oauth-error' && (e.data?.provider === 'antigravity-cli' || e.data?.provider === 'antigravity')) {
      deps.setError(`Login failed: ${e.data.error || 'Unknown error'}`)
    }
  }
  window.addEventListener('message', onWindowMessage)
  let bc: BroadcastChannel | null = null
  try {
    bc = new BroadcastChannel(OAUTH_CHANNEL)
    bc.onmessage = (e) => {
      if ((e.data?.provider === 'antigravity-cli' || e.data?.provider === 'antigravity') && e.data?.success) {
        deps.onAntigravityConnected()
        return
      }
      if ((e.data?.provider === 'antigravity-cli' || e.data?.provider === 'antigravity') && e.data?.error) {
        deps.setError(`Login failed: ${e.data.error}`)
        return
      }
      consumeOAuthCallback()
    }
  } catch {
    /* BroadcastChannel unavailable — poll covers it */
  }
  const timer = setInterval(() => {
    if (!consumeOAuthCallback()) void pollServerCallback()
  }, 1500)
  return () => {
    cancelled = true
    window.removeEventListener('storage', onStorage)
    window.removeEventListener('message', onWindowMessage)
    try {
      bc?.close()
    } catch {
      /* noop */
    }
    clearInterval(timer)
  }
}
