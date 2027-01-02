<script lang="ts">
  // Port of upstream src/app/(dashboard)/dashboard/providers/[id]/AddApiKeyModal.js
  // Single/Bulk add, credential label per provider, Check (validate) button,
  // Priority + Proxy Pool, provider-specific sub-forms (Azure, Cloudflare
  // Workers AI, Ollama Local opt-in, Region) and Save/Cancel footer.
  import Button from '../../shared/ui/Button.svelte'
  import { pushEscapeHandler } from '../../shared/ui/escapeStack'
  import { api, type CreateConnectionPayload, type ProxyPool } from '../../api/client'
  import { PROVIDER_CATALOG } from '../../shared/lib/providers'
  import { planBulkAdd } from '../../shared/lib/bulk-add'
  import AddConnectionSaveFields from './AddConnectionSaveFields.svelte'
  import AddConnectionWebLogin from './AddConnectionWebLogin.svelte'
  import AwsCredentialFields from './AwsCredentialFields.svelte'
  import BulkAddForm from './BulkAddForm.svelte'
  import AzureConnectionFields from './AzureConnectionFields.svelte'
  import CredentialField from './CredentialField.svelte'
  import MistralUsageLane from './MistralUsageLane.svelte'
  import OpenDesignSignInSection from './OpenDesignSignInSection.svelte'
  import {
    buildProviderSpecificData as buildSpecificData,
    bulkPlaceholderFor,
    credentialLabelFor,
    credentialPlaceholderFor,
    providerSpecificDataForSave as specificDataForSave,
    type AddConnectionFormInput,
  } from './addConnectionForm'
  import {
    commandcodeAutoImport,
    deepSeekBrowserLogin,
    deepSeekChromeImport,
    geminiBrowserLogin,
    geminiChromeImport,
  } from './addConnectionImports'

  interface Props {
    isOpen: boolean
    providerId?: string
    providerName?: string
    /** Custom OpenAI/Anthropic-compatible node — asks for a default model. */
    isCompatible?: boolean
    isAnthropic?: boolean
    /** Names of already saved connections, so bulk auto-naming never collides. */
    existingNames?: string[]
    proxyPools?: ProxyPool[]
    /** Save error reported by the parent. */
    error?: string
    /**
     * Called after the OpenDesign device sign-in created the connection
     * server-side, so the parent refreshes its list behind the modal.
     */
    onSignedIn?: () => void
    onClose: () => void
    onSubmit: (payload: CreateConnectionPayload) => Promise<void> | void
    onBulkDone?: () => void
  }

  let {
    isOpen,
    providerId = '',
    providerName = '',
    isCompatible = false,
    isAnthropic = false,
    existingNames = [],
    proxyPools = [],
    error = '',
    onSignedIn,
    onClose,
    onSubmit,
    onBulkDone,
  }: Props = $props()

  const NONE_PROXY_POOL_VALUE = '__none__'
  const BULK_PLACEHOLDER = 'name1|sk-key1\nname2|sk-key2\nsk-key-only-auto-named'

  // Field styling mirrors upstream shared Input/Select (bg-surface-2, rounded 10px).
  const labelCls = 'block text-sm font-medium text-text-main mb-1.5'
  const inputCls =
    'w-full py-2.5 px-3 text-sm text-text-main bg-surface-2 rounded-[10px] border border-transparent placeholder:text-text-muted/70 focus:outline-none focus:ring-2 focus:ring-brand-500/30 focus:border-brand-500/40 transition-[color,background-color,border-color,opacity,transform] duration-150 ease-out'
  const selectWrapCls = 'relative'
  const selectCls =
    'w-full py-2.5 px-3 pr-4 text-sm text-text-main bg-surface-2 border border-transparent rounded-[10px] appearance-none focus:outline-none focus:ring-2 focus:ring-brand-500/30 focus:border-brand-500/40 transition-[color,background-color,border-color,opacity,transform] duration-150'

  // Provider-specific branches (upstream AddApiKeyModal).
  let catalogItem = $derived(PROVIDER_CATALOG.find((p) => p.id === providerId))
  let providerAuthType = $derived(catalogItem?.authType || '')
  let providerAuthHint = $derived(catalogItem?.authHint || '')
  let providerWebsite = $derived(catalogItem?.website || '')
  let isCookie = $derived(providerAuthType === 'cookie' || catalogItem?.category === 'webCookie')
  // A browser-login provider stores a pasted session credential, not an API key.
  // The dashboard probe dispatcher already branches on authType 'cookie'
  // (connection_probe.go), so persisting 'apikey' here made every cookie
  // provider take the wrong probe path. Both submit paths read this one value.
  let connectionAuthType = $derived(isCookie && !isCompatible ? 'cookie' : 'apikey')
  let isOllamaLocal = $derived(providerId === 'ollama-local')
  let isOvh = $derived(providerId === 'ovh')
  let isMistral = $derived(providerId === 'mistral')
  let formMistralUsageType = $state<'vibe' | 'api'>('vibe')
  let isXaiApiKey = $derived(providerId === 'xai' && !isCookie)
  let isAzure = $derived(providerId === 'azure')
  let isCloudflareAi = $derived(providerId === 'cf' || providerId === 'cloudflare-ai')
  // Gate on the catalog flag, not the provider id: keying off `providerId === 'bedrock'`
  // silently left every later AWS entry with no way to enter a profile at all.
  let usesAwsCredentialForm = $derived(catalogItem?.credentialForm === 'aws')
  let providerRegions = $derived(catalogItem?.regions || null)
  // opendesign pairs a runtime key with a separate account sign-in (control key)
  // for the Design Plan allowance; the control key is sealed into providerSpecificData.
  let isOpenDesign = $derived(providerId === 'opendesign')
  let formOpenDesignControlKey = $state('')
  // OpenDesign device sign-in (upstream decolua/9router@d64241e6): the vendor
  // web console only ever shows the runtime key, so the device flow is the
  // only way to capture the control key for the Design Plan allowance read.
  // The manual control-key field below stays as the fallback.
  let openDesignSignIn = $state<'idle' | 'starting' | 'waiting' | 'signed-in' | 'error'>('idle')
  let openDesignAuthUrl = $state('')
  let openDesignUserCode = $state('')
  let openDesignSignInError = $state('')
  let openDesignSignedInAs = $state('')
  let openDesignPollTimer: ReturnType<typeof setInterval> | null = null

  // DeepSeek's credential is a userToken, not a cookie, so it gets its own
  // label — the field holds a token and calling it a cookie would send the
  // operator to the wrong place in DevTools.
  let isDeepSeekWeb = $derived(providerId === 'deepseek-web')
  let credentialLabel = $derived(
    credentialLabelFor({ isMistral, formMistralUsageType, isDeepSeekWeb, isCookie, providerId })
  )
  let credentialPlaceholder = $derived(
    credentialPlaceholderFor({
      isMistral,
      formMistralUsageType,
      isDeepSeekWeb,
      isCookie,
      providerId,
      isXaiApiKey,
      usesAwsCredentialForm,
    })
  )
  let modalTitle = $derived(`Add ${providerName || providerId} ${credentialLabel}`)

  // Form state (single mode)
  let mode = $state<'single' | 'bulk'>('single')
  let formName = $state('')
  let formApiKey = $state('')
  let formDefaultModel = $state('')
  let formPriority = $state(1)
  let formProxyPoolId = $state(NONE_PROXY_POOL_VALUE)
  let formIgnoreRateLimit = $state(false)
  let ollamaLocalOptIn = $state(false)
  let azureData = $state({
    azureEndpoint: '',
    apiVersion: '2024-10-01-preview',
    deployment: '',
    deploymentMode: 'fixed',
    deploymentNames: '',
    organization: '',
  })
  let cloudflareAccountId = $state('')
  let region = $state('')
  // The AWS region lives here rather than in the shared `region` state: it is a
  // credential-scoped setting, not one of the catalog's fixed region choices, and the
  // AWS form has to keep working for a provider that declares no `regions` list.
  let awsData = $state({ accessKeyId: '', sessionToken: '', profile: '', region: '' })
  // In profile/SSO mode the connection carries no API key at all — the credential lives
  // in the local AWS config. Declared after awsData so the dependency is real rather
  // than a forward reference.
  let apiKeyOptionalWith = $derived(catalogItem?.apiKeyOptionalWith || '')
  let credentialIsOptional = $derived(apiKeyOptionalWith === 'profile' && !!awsData.profile.trim())

  let validating = $state(false)
  let validation = $state<'success' | 'failed' | null>(null)
  /** Set when the backend has no probe for this provider — no Valid/Invalid claim. */
  let validationNote = $state('')
  let saving = $state(false)
  /** The throwaway-browser sign-in is running, or its outcome. */
  let browserLogin = $state<'running' | 'done' | 'failed' | null>(null)
  let commandcodeImport = $state<'running' | 'done' | 'failed' | null>(null)
  let commandcodeImportNote = $state('')
  let browserLoginNote = $state('')
  /** The session read out of a browser that was already signed in. */
  let chromeImport = $state<'running' | 'done' | 'failed' | null>(null)
  let chromeImportNote = $state('')
  /** The site's own session cookie, for the providers whose WAF reads one. */
  let formDeepSeekCookie = $state('')

  // Bulk state
  let bulkText = $state('')
  let bulkResult = $state<{ success: number; failed: number } | null>(null)

  let bulkPlaceholder = $derived(bulkPlaceholderFor(isCloudflareAi, providerId, BULK_PLACEHOLDER))

  $effect(() => {
    if (isOpen) {
      resetForm()
    }
  })

  // Upstream Modal parity: Escape closes, overlay click closes (see markup
  // below). Escape goes through the shared stack, so a dialog opened over this
  // one is dismissed first.
  $effect(() => {
    if (!isOpen) return
    return pushEscapeHandler(onClose)
  })

  function resetForm() {
    mode = 'single'
    stopOpenDesignPoll()
    openDesignSignIn = 'idle'
    openDesignAuthUrl = ''
    openDesignUserCode = ''
    openDesignSignInError = ''
    openDesignSignedInAs = ''
    formMistralUsageType = 'vibe'
    formName = isMistral ? 'Mistral Vibe' : ''
    formApiKey = ''
    formDefaultModel = ''
    formPriority = 1
    formProxyPoolId = NONE_PROXY_POOL_VALUE
    formIgnoreRateLimit = false
    ollamaLocalOptIn = false
    azureData = {
      azureEndpoint: '',
      apiVersion: '2024-10-01-preview',
      deployment: '',
      deploymentMode: 'fixed',
      deploymentNames: '',
      organization: '',
    }
    cloudflareAccountId = ''
    region = catalogItem?.defaultRegion || catalogItem?.regions?.[0]?.id || ''
    awsData = { accessKeyId: '', sessionToken: '', profile: '', region: region }
    validating = false
    validation = null
    validationNote = ''
    saving = false
    bulkText = ''
    bulkResult = null
  }

  function formInput(): AddConnectionFormInput {
    return {
      providerId,
      isMistral,
      formMistralUsageType,
      isOllamaLocal,
      ollamaLocalOptIn,
      isAzure,
      azureData,
      usesAwsCredentialForm,
      awsData,
      isCloudflareAi,
      cloudflareAccountId,
      hasProviderRegions: !!providerRegions,
      region,
      formDeepSeekCookie,
      isOpenDesign,
      formOpenDesignControlKey,
      isCompatible,
      formDefaultModel,
    }
  }

  function buildProviderSpecificData(): Record<string, unknown> | undefined {
    return buildSpecificData(formInput())
  }

  function providerSpecificDataForSave(): Record<string, unknown> | undefined {
    return specificDataForSave(formInput())
  }

  async function runValidation(): Promise<boolean> {
    validating = true
    validationNote = ''
    try {
      const res = await api.validateProvider({
        provider: providerId,
        ...(isOllamaLocal ? { allowPrivateNetworking: ollamaLocalOptIn } : {}),
        apiKey: formApiKey,
        providerSpecificData: buildProviderSpecificData(),
      })
      if (!res.supported) {
        validation = null
        validationNote = 'Auto-check is not available for this provider — the key is saved as-is.'
        return false
      }
      validation = res.valid ? 'success' : 'failed'
      validationNote = res.valid
        ? res.models?.length
          ? `${res.models.length} models: ${res.models.slice(0, 8).join(', ')}${res.models.length > 8 ? '…' : ''}`
          : ''
        : res.error ||
          (isOllamaLocal
            ? 'Ollama Local unreachable'
            : isOvh
              ? 'OVHcloud AI unreachable'
              : 'Invalid API key')
      return res.valid
    } catch (err) {
      validation = 'failed'
      validationNote = err instanceof Error ? err.message : String(err)
      return false
    } finally {
      validating = false
    }
  }

  async function handleValidate() {
    await runValidation()
  }

  /**
   * OpenDesign device sign-in: one flow returns the runtime key AND the
   * control key, and the server saves the connection itself with the control
   * key sealed in providerSpecificData (the manual field below covers an
   * out-of-band key). A transient poll error keeps polling; only a terminal
   * answer (authorized / denied / expired) stops the loop.
   */
  async function startOpenDesignSignIn() {
    openDesignSignIn = 'starting'
    openDesignSignInError = ''
    openDesignSignedInAs = ''
    try {
      const res = await api.deviceStart('opendesign')
      openDesignAuthUrl = res.verification_uri_complete || res.verification_uri || ''
      openDesignUserCode = res.user_code || ''
      openDesignSignIn = 'waiting'
      if (typeof window !== 'undefined' && openDesignAuthUrl) {
        window.open(openDesignAuthUrl, '_blank')
      }
      await pollOpenDesignOnce(res.device_code, res.session || {})
      const interval = res.interval && res.interval > 0 ? res.interval : 2
      if (openDesignPollTimer) clearInterval(openDesignPollTimer)
      openDesignPollTimer = setInterval(() => {
        void pollOpenDesignOnce(res.device_code, res.session || {})
      }, interval * 1000)
    } catch (err) {
      openDesignSignIn = 'error'
      openDesignSignInError = err instanceof Error ? err.message : String(err)
    }
  }

  async function pollOpenDesignOnce(deviceCode: string, session: Record<string, unknown>) {
    if (openDesignSignIn !== 'waiting' || !deviceCode) return
    try {
      const res = await api.devicePoll('opendesign', deviceCode, session)
      if (res?.status === 'authorized') {
        stopOpenDesignPoll()
        openDesignSignIn = 'signed-in'
        openDesignSignedInAs = [res.name, res.email].filter(Boolean).join(' · ')
        onSignedIn?.()
      } else if (res?.status === 'error') {
        stopOpenDesignPoll()
        openDesignSignIn = 'error'
        openDesignSignInError = res.error || 'Authorization failed'
      }
    } catch {
      // A transient network failure is not the end of the sign-in: the next
      // poll retries, exactly like the backend treats it as pending.
    }
  }

  function stopOpenDesignPoll() {
    if (openDesignPollTimer) {
      clearInterval(openDesignPollTimer)
      openDesignPollTimer = null
    }
  }

  async function handleCommandcodeAutoImport() {
    commandcodeImport = 'running'
    commandcodeImportNote = ''
    const outcome = await commandcodeAutoImport()
    if (outcome.status === 'done' && outcome.apiKey) {
      formApiKey = outcome.apiKey
      validation = null
      validationNote = ''
      commandcodeImport = 'done'
    } else {
      commandcodeImport = 'failed'
      commandcodeImportNote = outcome.note
    }
  }

  async function handleBrowserLogin() {
    browserLogin = 'running'
    browserLoginNote = 'A browser window is opening — sign in to Google there. It closes by itself.'
    const outcome = await geminiBrowserLogin()
    if (outcome.status === 'done' && outcome.cookie !== undefined) {
      formApiKey = outcome.cookie
      browserLogin = 'done'
      validation = null
      validationNote = ''
    } else {
      browserLogin = 'failed'
    }
    browserLoginNote = outcome.note
  }

  async function handleDeepSeekBrowserLogin() {
    browserLogin = 'running'
    browserLoginNote =
      'A browser window is opening — sign in to DeepSeek there. It closes by itself.'
    const outcome = await deepSeekBrowserLogin()
    if (outcome.status === 'done' && outcome.apiKey !== undefined && outcome.cookie !== undefined) {
      formApiKey = outcome.apiKey
      formDeepSeekCookie = outcome.cookie
      browserLogin = 'done'
      validation = null
      validationNote = ''
    } else {
      browserLogin = 'failed'
    }
    browserLoginNote = outcome.note
  }

  async function handleDeepSeekChromeImport() {
    chromeImport = 'running'
    chromeImportNote = 'Reading the browser…'
    const outcome = await deepSeekChromeImport()
    if (outcome.status === 'done' && outcome.apiKey !== undefined && outcome.cookie !== undefined) {
      formApiKey = outcome.apiKey
      formDeepSeekCookie = outcome.cookie
      chromeImport = 'done'
    } else {
      chromeImport = 'failed'
    }
    chromeImportNote = outcome.note
  }

  async function handleChromeImport() {
    chromeImport = 'running'
    chromeImportNote = 'Reading the browser…'
    const outcome = await geminiChromeImport()
    if (outcome.status === 'done' && outcome.cookie !== undefined) {
      formApiKey = outcome.cookie
      chromeImport = 'done'
    } else {
      chromeImport = 'failed'
    }
    chromeImportNote = outcome.note
  }
  let saveDisabled = $derived(
    saving ||
      openDesignSignIn === 'signed-in' ||
      (!isOllamaLocal && !formName.trim()) ||
      (isOllamaLocal && !ollamaLocalOptIn) ||
      (!isOllamaLocal && !isOvh && !credentialIsOptional && !formApiKey.trim()) ||
      (isCompatible && !formDefaultModel.trim()) ||
      (isAzure &&
        (!azureData.azureEndpoint ||
          !azureData.organization ||
          (azureData.deploymentMode === 'pool'
            ? !azureData.deploymentNames.trim()
            : !azureData.deployment))) ||
      (isCloudflareAi && !cloudflareAccountId.trim()) ||
      // Static mode needs both halves of the key pair; profile mode needs a name to
      // resolve, and the API key becomes optional there.
      (usesAwsCredentialForm &&
        (credentialIsOptional
          ? !awsData.profile.trim() || !awsData.region.trim()
          : !awsData.accessKeyId.trim() || !awsData.region.trim()))
  )

  async function handleSubmit(e: SubmitEvent) {
    e.preventDefault()
    if (saveDisabled) return
    saving = true
    try {
      // Validate before saving so the connection gets a real test status.
      const isValid = await runValidation()
      await onSubmit({
        provider: providerId,
        authType: connectionAuthType,
        name: formName.trim(),
        apiKey: formApiKey,
        priority: formPriority,
        proxyPoolId: formProxyPoolId === NONE_PROXY_POOL_VALUE ? null : formProxyPoolId,
        ignoreRateLimit: formIgnoreRateLimit,
        ...(isOllamaLocal ? { allowPrivateNetworking: true } : {}),
        testStatus: isValid ? 'active' : 'unknown',
        providerSpecificData: providerSpecificDataForSave(),
        ...(isCompatible ? { defaultModel: formDefaultModel.trim() } : {}),
      })
    } finally {
      saving = false
    }
  }

  async function handleBulkSubmit() {
    const plan = planBulkAdd(bulkText.split('\n'), existingNames, { isCloudflareAi })
    if (!plan.length) return
    saving = true
    bulkResult = null
    let success = 0
    let failed = 0
    for (const entry of plan) {
      try {
        // Validate each key so bulk-added connections get a real status too.
        const res = await api.validateProvider({
          provider: providerId,
          apiKey: entry.apiKey,
          ...(entry.providerSpecificData
            ? { providerSpecificData: entry.providerSpecificData }
            : {}),
        })
        await api.createConnection({
          provider: providerId,
          authType: connectionAuthType,
          name: entry.name,
          apiKey: entry.apiKey,
          priority: 1,
          ignoreRateLimit: formIgnoreRateLimit,
          testStatus: res.supported && res.valid ? 'active' : 'unknown',
          ...(entry.providerSpecificData
            ? { providerSpecificData: entry.providerSpecificData }
            : {}),
        })
        success += 1
      } catch {
        failed += 1
      }
    }
    saving = false
    bulkResult = { success, failed }
    if (success > 0) onBulkDone?.()
  }
</script>

{#if isOpen}
  <div class="fixed inset-0 z-50 flex items-center justify-center p-4">
    <div
      class="absolute inset-0 bg-black/50-[2px] fade-in"
      onclick={onClose}
      role="presentation"
    ></div>
    <div
      class="relative w-full bg-surface border border-border-subtle rounded-[10px] shadow-[var(--shadow-soft)] fade-in max-w-md"
    >
      <div class="flex items-center justify-between p-2 border-b border-border-subtle">
        <div class="flex items-center">
          <div class="hidden md:flex items-center gap-2 mr-4 ml-2">
            <button
              type="button"
              onclick={onClose}
              aria-label="Close"
              title="Close"
              class="w-4 h-4 rounded-full bg-[#FF5F56] hover:brightness-90 transition-[color,background-color,border-color,opacity,transform] cursor-pointer flex items-center justify-center group/dot"
            >
              <span
                class="text-[9px] font-bold text-white opacity-0 group-hover/dot:opacity-100 transition-opacity leading-none"
              >
                ✕
              </span>
            </button>
            <div
              class="w-4 h-4 rounded-full bg-[#3a3a3a]/20 dark:bg-white/15 cursor-not-allowed"
            ></div>
            <div
              class="w-4 h-4 rounded-full bg-[#3a3a3a]/20 dark:bg-white/15 cursor-not-allowed"
            ></div>
          </div>
          <h2 class="text-lg font-semibold text-text-main">
            {modalTitle}
          </h2>
        </div>
        <button
          type="button"
          onclick={onClose}
          aria-label="Close"
          class="md:hidden p-1.5 rounded-[10px] text-text-muted hover:bg-surface-2 hover:text-text-main transition-colors cursor-pointer"
        >
          <span class="material-symbols-outlined text-[20px]">close</span>
        </button>
      </div>

      <div class="p-3.5 max-h-[calc(85vh-100px)] overflow-y-auto custom-scrollbar">
        <div class="flex flex-col gap-3">
          <!-- Mode switcher (bulk is key-shaped; Ollama Local is single keyless) -->
          {#if !isOllamaLocal && !isOvh}
            <div class="flex gap-2">
              <Button
                size="sm"
                variant={mode === 'single' ? 'primary' : 'ghost'}
                onclick={() => {
                  mode = 'single'
                  bulkResult = null
                }}
              >
                Single
              </Button>
              <Button
                size="sm"
                variant={mode === 'bulk' ? 'primary' : 'ghost'}
                onclick={() => {
                  mode = 'bulk'
                  bulkResult = null
                }}
              >
                Bulk Add
              </Button>
            </div>
          {/if}

          {#if mode === 'bulk'}
            <BulkAddForm
              {isCloudflareAi}
              {providerId}
              {bulkPlaceholder}
              bind:bulkText
              {bulkResult}
              {saving}
              onBulkSubmit={handleBulkSubmit}
              {onClose}
            />
          {:else}
            <form onsubmit={handleSubmit} class="flex flex-col gap-3">
              <MistralUsageLane {isMistral} bind:formMistralUsageType bind:formName {labelCls} />

              <div>
                <label for="connName" class={labelCls}>
                  Name <span class="text-red-500">*</span>
                </label>
                <input
                  id="connName"
                  type="text"
                  required
                  bind:value={formName}
                  placeholder={
                    isOllamaLocal ? 'Ollama Local' : isOvh ? 'OVHcloud AI' : 'Production Key'
                  }
                  class={inputCls}
                />
              </div>

              <CredentialField
                {isOllamaLocal}
                {isOvh}
                bind:ollamaLocalOptIn
                {credentialLabel}
                {credentialIsOptional}
                {isCookie}
                bind:formApiKey
                {credentialPlaceholder}
                {validating}
                {saving}
                {labelCls}
                {inputCls}
                onValidate={handleValidate}
              />

              {#if providerId === 'commandcode'}
                <div class="flex flex-col gap-1.5">
                  <div class="flex gap-2">
                    <Button
                      variant="secondary"
                      onclick={handleCommandcodeAutoImport}
                      disabled={commandcodeImport === 'running' || saving}
                    >
                      {commandcodeImport === 'running' ? 'Reading…' : 'Auto-import from this host'}
                    </Button>
                  </div>
                  <p
                    class="text-xs {commandcodeImport === 'failed'
                      ? 'text-red-500'
                      : 'text-text-muted'}"
                  >
                    {#if commandcodeImport === 'failed'}
                      {commandcodeImportNote ||
                        "Auto-import failed. Run 'commandcode login' in a terminal on this host first."}
                    {:else if commandcodeImport === 'done'}
                      Key found in ~/.commandcode/auth.json and filled in above — save the
                      connection.
                    {:else}
                      Reads the Command Code CLI credential from ~/.commandcode/auth.json on the
                      machine running the gateway.
                    {/if}
                  </p>
                </div>
              {/if}

              <AwsCredentialFields
                {usesAwsCredentialForm}
                bind:accessKeyId={awsData.accessKeyId}
                bind:sessionToken={awsData.sessionToken}
                bind:profile={awsData.profile}
                bind:region={awsData.region}
                {labelCls}
                {inputCls}
              />

              {#if validation === 'success' || validation === 'failed'}
                <div class="flex items-center gap-2 -mt-2">
                  <span
                    class="inline-flex items-center gap-1.5 rounded-full font-semibold px-2.5 py-1 text-xs {validation ===
                    'success'
                      ? 'bg-green-500/10 text-green-600 dark:text-green-400'
                      : 'bg-red-500/10 text-red-600 dark:text-red-400'}"
                  >
                    {validation === 'success' ? 'Valid' : 'Invalid'}
                  </span>
                  {#if validationNote}
                    <span
                      class="text-xs {validation === 'success'
                        ? 'text-text-muted'
                        : 'text-red-500'} break-words"
                    >
                      {validationNote}
                    </span>
                  {/if}
                </div>
              {:else if validationNote}
                <p class="text-xs text-text-muted break-words -mt-2">{validationNote}</p>
              {/if}
              {#if isXaiApiKey}
                <p class="text-xs text-text-muted">
                  Use a direct xAI API key from console.x.ai. This is separate from Grok Build
                  OAuth.
                </p>
              {/if}
              {#if isCookie && providerAuthHint}
                <p class="text-xs text-text-muted">
                  {providerAuthHint}
                  {#if providerWebsite}
                    {' '}
                    <a
                      href={providerWebsite}
                      target="_blank"
                      rel="noopener noreferrer"
                      class="text-primary underline"
                    >
                      Open {providerWebsite.replace(/^https?:\/\//, '')}
                    </a>
                  {/if}
                </p>
              {/if}

              <AddConnectionWebLogin
                {providerId}
                {browserLogin}
                {browserLoginNote}
                {chromeImport}
                {chromeImportNote}
                bind:formDeepSeekCookie
                {labelCls}
                {inputCls}
                onBrowserLogin={handleBrowserLogin}
                onChromeImport={handleChromeImport}
                onDeepSeekBrowserLogin={handleDeepSeekBrowserLogin}
                onDeepSeekChromeImport={handleDeepSeekChromeImport}
              />
              <OpenDesignSignInSection
                {isOpenDesign}
                {openDesignSignIn}
                {openDesignSignedInAs}
                {openDesignAuthUrl}
                {openDesignUserCode}
                {openDesignSignInError}
                bind:formOpenDesignControlKey
                {labelCls}
                {inputCls}
                onStartOpenDesignSignIn={startOpenDesignSignIn}
              />

              {#if providerRegions}
                <div>
                  <label for="connRegion" class={labelCls}>Region</label>
                  <div class={selectWrapCls}>
                    <select id="connRegion" bind:value={region} class={selectCls}>
                      {#each providerRegions as r (r.id)}
                        <option value={r.id}>{r.label}</option>
                      {/each}
                    </select>
                    <div
                      class="absolute inset-y-0 right-0 flex items-center pr-3 pointer-events-none text-text-muted"
                    >
                      <span class="material-symbols-outlined text-[20px]">expand_more</span>
                    </div>
                  </div>
                </div>
              {/if}

              {#if isCompatible}
                <div>
                  <label for="connDefaultModel" class={labelCls}>
                    Default Model <span class="text-red-500">*</span>
                  </label>
                  <input
                    id="connDefaultModel"
                    type="text"
                    bind:value={formDefaultModel}
                    placeholder={isAnthropic ? 'claude-3-5-sonnet-latest' : 'gpt-4o-mini'}
                    class="{inputCls} font-mono"
                  />
                </div>
              {/if}

              {#if isCloudflareAi}
                <div
                  class="bg-sidebar/50 p-3.5 rounded-lg border border-accent/20 flex flex-col gap-3"
                >
                  <h3 class="font-semibold mb-3 text-sm">Cloudflare Workers AI</h3>
                  <div>
                    <label for="cfAccountId" class={labelCls}>Account ID</label>
                    <input
                      id="cfAccountId"
                      type="text"
                      bind:value={cloudflareAccountId}
                      placeholder="abc123def456..."
                      class="{inputCls} font-mono"
                    />
                  </div>
                  <p class="text-xs text-text-muted mt-2">
                    Find your Account ID in the right sidebar of
                    <a
                      href="https://dash.cloudflare.com"
                      target="_blank"
                      rel="noopener noreferrer"
                      class="text-primary underline"
                    >
                      dash.cloudflare.com
                    </a>
                  </p>
                </div>
              {/if}

              <AzureConnectionFields
                {isAzure}
                bind:azureEndpoint={azureData.azureEndpoint}
                bind:apiVersion={azureData.apiVersion}
                bind:deployment={azureData.deployment}
                bind:deploymentMode={azureData.deploymentMode}
                bind:deploymentNames={azureData.deploymentNames}
                bind:organization={azureData.organization}
                {labelCls}
                {inputCls}
              />

              <AddConnectionSaveFields
                {error}
                {isCompatible}
                bind:formPriority
                bind:formProxyPoolId
                {proxyPools}
                bind:formIgnoreRateLimit
                {saving}
                {saveDisabled}
                {labelCls}
                {inputCls}
                {selectWrapCls}
                {selectCls}
                noneProxyPoolValue={NONE_PROXY_POOL_VALUE}
                {onClose}
              />
            </form>
          {/if}
        </div>
      </div>
    </div>
  </div>
{/if}
