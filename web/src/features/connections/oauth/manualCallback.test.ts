import { describe, expect, it, vi } from 'vitest'
import { submitManualCallback, type ManualCallbackInput } from './manualCallback'

function input(raw: string): ManualCallbackInput {
  return {
    providerId: 'kiro',
    providerName: 'Kiro AI',
    raw,
    callbackInput: '',
    specialToken: '',
    specialExtra: '',
    specialBaseUrl: '',
    isClineOAuth: false,
    isPKCEOAuth: false,
    isAuthCodeOAuth: false,
    isCustomOAuth: false,
    isSpecialOAuth: false,
    clineCodeVerifier: '',
    clineRedirectUri: '',
    pkceCodeVerifier: '',
    pkceState: '',
    pkceRedirectUri: '',
    pkceNonce: '',
    autoclawDeviceId: '',
    customState: '',
    customVerifier: '',
    customSystemId: '',
    commandCodeGoState: '',
    gitlabBaseUrl: '',
    gitlabClientId: '',
    gitlabClientSecret: '',
    reconnectConnectionId: null,
    currentFreebuffInit: null,
    loopbackCallback: () => '',
  }
}

describe('Kiro social callback paste', () => {
  it('exchanges a pasted localhost:3128 callback URL', async () => {
    const seen: { url: string; body: string }[] = []
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string, init?: RequestInit) => {
        seen.push({ url: String(url), body: String(init?.body ?? '') })
        return new Response(JSON.stringify({ success: true, id: 'kiro-1' }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        })
      })
    )
    const outcome = await submitManualCallback(
      input(
        'http://localhost:3128/oauth/callback?login_option=google&code=abc-123&state=xyz'
      )
    )
    expect(outcome).toEqual({ kind: 'connected' })
    expect(seen[0]?.url).toContain('/api/oauth/kiro/social-exchange')
    expect(JSON.parse(seen[0]?.body ?? '{}')).toMatchObject({
      code: 'abc-123',
      provider: 'google',
      state: 'xyz',
      tosAck: true,
    })
    vi.unstubAllGlobals()
  })

  it('reports callback error params instead of unsupported', async () => {
    const outcome = await submitManualCallback(
      input('http://localhost:3128/oauth/callback?error=access_denied&state=xyz')
    )
    expect(outcome).toEqual({ kind: 'error', message: 'access_denied' })
  })
})
