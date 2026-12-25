<script lang="ts">
  import Button from '../../shared/ui/Button.svelte'
  type ImportState = 'running' | 'done' | 'failed' | null
  interface Props {
    providerId: string
    browserLogin: ImportState
    browserLoginNote: string
    chromeImport: ImportState
    chromeImportNote: string
    formDeepSeekCookie: string
    labelCls: string
    inputCls: string
    onBrowserLogin: () => void
    onChromeImport: () => void
    onDeepSeekBrowserLogin: () => void
    onDeepSeekChromeImport: () => void
  }
  let {
    providerId,
    browserLogin,
    browserLoginNote,
    chromeImport,
    chromeImportNote,
    formDeepSeekCookie = $bindable(''),
    labelCls,
    inputCls,
    onBrowserLogin,
    onChromeImport,
    onDeepSeekBrowserLogin,
    onDeepSeekChromeImport,
  }: Props = $props()
</script>

{#if providerId === 'gemini-web'}
  <!--
    The warning is here rather than only in the catalog hint because
    this is where the credential is pasted, and the mistake it warns
    about is the one that signs the account out.
  -->
  <div class="rounded-[10px] border border-warning/40 bg-warning/10 p-3">
    <p class="text-xs font-semibold text-text-main">
      Sign in through a throwaway browser
    </p>
    <p class="text-xs text-text-muted mt-1">
      Google rotates <span class="font-mono">__Secure-1PSIDTS</span> every few minutes, and the
      session is bound to it. A browser that is still open keeps rotating the same session this
      router is about to use, and the two cancel each other out — which signs the account out. The
      button below opens a browser with a profile of its own, reads the session out of it, then
      closes it and deletes the profile, so nothing is left running that could rotate it.
    </p>
    <div class="mt-2">
      <Button
        type="button"
        variant="secondary"
        onclick={onBrowserLogin}
        disabled={browserLogin === 'running'}
      >
        {browserLogin === 'running' ? 'Waiting for the sign-in...' : 'Open a throwaway browser'}
      </Button>
    </div>
    {#if browserLoginNote}
      <p
        class="text-xs mt-2 {browserLogin === 'failed' ? 'text-red-500' : 'text-text-muted'}"
      >
        {browserLoginNote}
      </p>
    {/if}
    <p class="text-xs text-text-muted mt-2">
      No browser to open? Open an Incognito window instead, sign in, copy the whole cookie header
      (DevTools → Application → Cookies, including
      <span class="font-mono">__Secure-1PSIDTS</span>), then close the Incognito window
      <span class="font-semibold">without signing out</span>.
    </p>
    <p class="text-xs text-text-muted mt-2">
      Already signed in a browser? Read the session out of it instead — that browser is running,
      so it keeps rotating the same session and the two will cancel each other out. Close it
      first, or use the throwaway browser above.
    </p>
    <div class="mt-2">
      <Button
        type="button"
        variant="secondary"
        onclick={onChromeImport}
        disabled={chromeImport === 'running'}
      >
        {chromeImport === 'running' ? 'Reading the browser...' : 'Read it from an open browser'}
      </Button>
    </div>
    {#if chromeImportNote}
      <p
        class="text-xs mt-2 {chromeImport === 'failed' ? 'text-red-500' : 'text-text-muted'}"
      >
        {chromeImportNote}
      </p>
    {/if}
    <p class="text-xs text-text-muted mt-2">
      To run the router without renewing anything at all, set
      <span class="font-mono">GEMINI_WEB_ROTATION=off</span> in the environment.
    </p>
  </div>
{/if}

{#if providerId === 'deepseek-web'}
  <!--
    DeepSeek's credential is two halves, and only a browser can
    produce them: the userToken the API authenticates with, and
    the site's own cookies the WAF reads. The warning is here
    rather than only in the catalog hint because this is where the
    credential is pasted.
  -->
  <div class="rounded-[10px] border border-warning/40 bg-warning/10 p-3">
    <p class="text-xs font-semibold text-text-main">
      Sign in through a throwaway browser
    </p>
    <p class="text-xs text-text-muted mt-1">
      The API authenticates with a <span class="font-mono">userToken</span> that only a real
      sign-in issues — there is no refresh token to exchange — and the site's WAF reads a cookie
      that only a browser running its JavaScript challenge renews. The button below opens a
      browser with a profile of its own, reads both out of it, then closes it and deletes the
      profile, so nothing is left running that could rotate them.
    </p>
    <div class="mt-2">
      <Button
        type="button"
        variant="secondary"
        onclick={onDeepSeekBrowserLogin}
        disabled={browserLogin === 'running'}
      >
        {browserLogin === 'running' ? 'Waiting for the sign-in...' : 'Open a throwaway browser'}
      </Button>
    </div>
    {#if browserLoginNote}
      <p
        class="text-xs mt-2 {browserLogin === 'failed' ? 'text-red-500' : 'text-text-muted'}"
      >
        {browserLoginNote}
      </p>
    {/if}
    <p class="text-xs text-text-muted mt-2">
      No browser to open? Open an Incognito window instead, sign in to
      chat.deepseek.com, copy the <span class="font-mono">userToken</span> from DevTools →
      Application → Local Storage, and copy the cookie header from DevTools → Application →
      Cookies, then close the Incognito window
      <span class="font-semibold">without signing out</span>.
    </p>
    <p class="text-xs text-text-muted mt-2">
      Already signed in a browser? Read the credential out of it instead — that browser is
      running, so it keeps the same session and the two will cancel each other out. Close it
      first, or use the throwaway browser above.
    </p>
    <div class="mt-2">
      <Button
        type="button"
        variant="secondary"
        onclick={onDeepSeekChromeImport}
        disabled={chromeImport === 'running'}
      >
        {chromeImport === 'running' ? 'Reading the browser...' : 'Read it from an open browser'}
      </Button>
    </div>
    {#if chromeImportNote}
      <p
        class="text-xs mt-2 {chromeImport === 'failed' ? 'text-red-500' : 'text-text-muted'}"
      >
        {chromeImportNote}
      </p>
    {/if}
  </div>
{/if}

{#if providerId === 'deepseek-web'}
  <div>
    <label for="connDeepSeekCookie" class={labelCls}>
      Session cookie <span class="text-text-muted text-xs font-normal">(the site's own)</span>
    </label>
    <input
      id="connDeepSeekCookie"
      type="text"
      bind:value={formDeepSeekCookie}
      placeholder="ds_session_id=…; aws-waf-token=…"
      class="{inputCls} font-mono"
    />
    <p class="text-xs text-text-muted mt-1">
      The WAF reads this cookie, so a request without it is a request the site does not
      recognise. It is sealed with the rest of the credential.
    </p>
  </div>
{/if}
