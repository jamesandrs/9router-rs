import { api } from '../../../api/client'
import { CHATGPT_REDIRECT_URI, CODEX_REDIRECT_URI } from '../../../shared/lib/oauth-handoff'

export type LoopbackPollOutcome =
  | { kind: 'done' }
  | { kind: 'error'; message: string }
  | { kind: 'pending' }

// Codex redirects the browser to a fixed loopback port, so the server needs
// that listener running before the popup opens — otherwise the callback dies
// on a closed port and the login can never complete. The modal owns the
// poll timer; this only starts the listener / reads one status.
export async function startCodexLoopback(state: string, codeVerifier: string): Promise<void> {
  const proxy = await api.codexStartProxy({
    appPort: window.location.port || (window.location.protocol === 'https:' ? '443' : '80'),
    state,
    codeVerifier,
    redirectUri: CODEX_REDIRECT_URI,
  })
  if (!proxy.success) {
    throw new Error(
      proxy.reason === 'port_busy'
        ? 'Port 1455 is in use; close the conflicting process and retry'
        : 'Could not start the local login listener'
    )
  }
}

export async function pollCodexStatus(state: string): Promise<LoopbackPollOutcome> {
  try {
    const res = await api.codexPollStatus(state)
    if (res.status === 'done') {
      return { kind: 'done' }
    } else if (res.status === 'error') {
      return { kind: 'error', message: res.error || 'Authorization failed' }
    } else if (res.status === 'unknown') {
      // The server no longer tracks this login. Stop polling, but say so:
      // silently freezing the modal on "Waiting for popup authorization…"
      // leaves the user with a login that can never finish and no way to
      // tell that apart from simply being slow.
      return {
        kind: 'error',
        message:
          'The local login listener is no longer running. Close this window and click Login again.',
      }
    }
  } catch {
    // Biarkan polling berikutnya mencoba lagi.
  }
  return { kind: 'pending' }
}

// ChatGPT (SIWC) redirects the browser to its own fixed loopback port, so
// the server needs that listener running before the popup opens — the
// token exchange also needs the client_id the callback carries, which only
// the server-side listener can capture.
export async function startChatgptLoopback(
  state: string,
  codeVerifier: string,
  nonce: string
): Promise<void> {
  const proxy = await api.chatgptStartProxy({
    appPort: window.location.port || (window.location.protocol === 'https:' ? '443' : '80'),
    state,
    codeVerifier,
    redirectUri: CHATGPT_REDIRECT_URI,
    nonce: nonce || undefined,
  })
  if (!proxy.success) {
    throw new Error(
      proxy.reason === 'port_busy'
        ? 'Port 1456 is in use; close the conflicting process and retry'
        : 'Could not start the local login listener'
    )
  }
}

export async function pollChatgptStatus(state: string): Promise<LoopbackPollOutcome> {
  try {
    const res = await api.chatgptPollStatus(state)
    if (res.status === 'done') {
      return { kind: 'done' }
    } else if (res.status === 'error') {
      return { kind: 'error', message: res.error || 'Authorization failed' }
    } else if (res.status === 'unknown') {
      return {
        kind: 'error',
        message:
          'The local login listener is no longer running. Close this window and click Login again.',
      }
    }
  } catch {
    // Let the next poll try again.
  }
  return { kind: 'pending' }
}
