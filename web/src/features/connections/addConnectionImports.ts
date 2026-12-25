import { api } from '../../api/client'

export interface CredentialImportOutcome {
  status: 'done' | 'failed'
  apiKey?: string
  cookie?: string
  note: string
}

/**
 * Command Code CLI credential (upstream decolua/9router@b114fa9f): the
 * gateway reads ~/.commandcode/auth.json on its own host and returns the
 * apiKey, which lands in the form above for the operator to save.
 */
export async function commandcodeAutoImport(): Promise<CredentialImportOutcome> {
  try {
    const res = await api.commandcodeAutoImport()
    const r = res as { found?: boolean; apiKey?: string; error?: string } | null
    if (!r || r.error || !r.found || !r.apiKey) {
      return { status: 'failed', note: r?.error || '' }
    }
    return { status: 'done', apiKey: r.apiKey, note: '' }
  } catch (err) {
    return { status: 'failed', note: err instanceof Error ? err.message : String(err) }
  }
}

/**
 * Open a throwaway browser, sign in to Gemini Web there, and take the
 * session it captured.
 *
 * The browser closes and its profile is deleted as soon as the session is
 * read, so nothing is left running that could rotate the same cookies the
 * router is about to use. That is the whole reason this exists: a session
 * taken from a browser that keeps running is a session that expires, and
 * a sign-out that looks unexplained.
 */
export async function geminiBrowserLogin(): Promise<CredentialImportOutcome> {
  try {
    const res = await api.geminiWebBrowserLogin()
    return {
      status: 'done',
      cookie: res.cookie,
      note: 'Signed in. The cookie is filled in below — save the connection.',
    }
  } catch (err) {
    return { status: 'failed', note: err instanceof Error ? err.message : String(err) }
  }
}

/**
 * Open a throwaway browser, sign in to DeepSeek Web there, and take the
 * credential it captured.
 *
 * DeepSeek's credential is two things: the userToken the API authenticates
 * with, and the site's own cookies the WAF reads. Only a real sign-in
 * issues the first, and only a browser running the WAF's JavaScript
 * challenge renews the second — so the browser sign-in is what makes
 * refreshing the credential a button instead of a DevTools ritual.
 *
 * The browser closes and its profile is deleted as soon as the credential
 * is read, so nothing is left running that could rotate the same session
 * the router is about to use.
 */
export async function deepSeekBrowserLogin(): Promise<CredentialImportOutcome> {
  try {
    const res = await api.deepSeekWebBrowserLogin()
    return {
      status: 'done',
      apiKey: res.userToken,
      cookie: res.cookie,
      note: 'Signed in. The credential is filled in below — save the connection.',
    }
  } catch (err) {
    return { status: 'failed', note: err instanceof Error ? err.message : String(err) }
  }
}

/**
 * Read the credential out of a browser that is already signed in to
 * DeepSeek.
 *
 * This is the convenient way in, and it is the one that matches how the
 * credential is actually held: the site keeps the API's userToken in
 * localStorage and the WAF's cookie in the cookie jar, and a browser the
 * operator is already signed in to has both.
 *
 * The trade is the one the server states: a browser that is running keeps
 * the same session the router renews, and the two cancel each other out.
 */
export async function deepSeekChromeImport(): Promise<CredentialImportOutcome> {
  try {
    const res = await api.deepSeekWebImportChrome()
    return {
      status: 'done',
      apiKey: res.userToken,
      cookie: res.cookie,
      note: res.warning || 'The credential is filled in below — save the connection.',
    }
  } catch (err) {
    return { status: 'failed', note: err instanceof Error ? err.message : String(err) }
  }
}

/**
 * Read the session out of a browser that is already signed in.
 *
 * This is the convenient way in, and it carries a trade the throwaway
 * browser does not: a browser that is running keeps rotating the same
 * session this router renews, and the two cancel each other out. The
 * server says so when it finds one, and the note is shown here.
 */
export async function geminiChromeImport(): Promise<CredentialImportOutcome> {
  try {
    const res = await api.geminiWebImportChrome()
    return {
      status: 'done',
      cookie: res.cookie,
      note: res.warning || 'The session is filled in below — save the connection.',
    }
  } catch (err) {
    return { status: 'failed', note: err instanceof Error ? err.message : String(err) }
  }
}
