<script lang="ts">
  import { showAlertDialog } from '../../shared/lib/alertDialog'
  import { onDestroy, onMount } from 'svelte'
  import { Check, Loader2, Save, User } from 'lucide-svelte'
  import Button from '../../shared/ui/Button.svelte'
  import {
    api,
    getAuthHeaders,
    responseErrorMessage,
    type DatabaseStats,
    type Settings,
  } from '../../api/client'
  import { oidcClientSecretUpdate } from '../../shared/lib/oidcSettings'
  import { isAdvancedSettingsVisible } from '../../shared/lib/displayPrefs'
  import { saveUsagePanels, usagePanelsDirty } from '../../shared/lib/usagePanel.svelte'
  import { normalizeNavOrder, orderHiddenNav } from '../../shared/lib/nav'
  import {
    CURRENCY_CATALOG,
    describeRefreshRates,
    normalizeDisplayCurrency,
    type DisplayCurrency,
  } from '../../shared/lib/currency'
  import ProfileLayoutEditor from './ProfileLayoutEditor.svelte'
  import RoutingStrategyCard from './RoutingStrategyCard.svelte'
  import SsoCard from './SsoCard.svelte'
  import BrandingCard from './BrandingCard.svelte'
  import RuntimeStorageCard from './RuntimeStorageCard.svelte'
  import SecurityCard from './SecurityCard.svelte'
  import ObservabilityCard from './ObservabilityCard.svelte'
  import GatewayProcessCard from './GatewayProcessCard.svelte'
  import WarpCard from './WarpCard.svelte'
  import SystemPromptCard from './SystemPromptCard.svelte'
  import DisplayCard from './DisplayCard.svelte'
  import BackupAuthModal from './BackupAuthModal.svelte'
  import { setDisplayCurrency } from '../../shared/lib/currency.svelte'

  interface Props {
    settings?: Settings
    onRefresh?: () => void
  }

  let { settings = {}, onRefresh }: Props = $props()

  // General Settings State
  let requireLogin = $state(false)
  let defaultPassword = $state(false)
  let sessionTimeout = $state('24h')
  let observabilityMode = $state<'full' | 'errors_only' | 'off'>('full')
  // Defaults match the backend retention defaults (30d / 1000):
  // a save landing before settings load must not silently raise
  // the stored cap to 5000 and stop the prune draining.
  let retentionDays = $state<number>(30)
  let maxRequestRecords = $state<number>(1000)
  let maxStorageMb = $state<number>(0)
  let usageHistoryRetentionDays = $state<number>(0)
  let dbStats = $state<DatabaseStats | null>(null)
  let dbStatsError = $state<string | null>(null)
  // Global System Prompt State
  let enableSystemPrompt = $state(false)
  let systemPromptPrefix = $state('')
  let systemPromptSuffix = $state('')
  let appName = $state('')
  let appLogoUrl = $state('')
  let appDescription = $state('')
  let appTagline = $state('')
  let loginLogo = $state('')
  let trayAppName = $state('')
  let trayIcon = $state('')

  // Routing Strategy State
  let fallbackStrategy = $state('failover')

  // The heavy blocks below — the currency rate grid, the per-panel Usage list
  // with its arrangement controls, and the sidebar feature-visibility row — stay
  // folded until this is on. A disclosure preference like the two above, not a
  // feature flag: the currency still formats every cost and the arrangement
  // still drives the Usage page while folded.
  let advancedSettings = $state(isAdvancedSettingsVisible())
  // Usage-page panel visibility and arrangement. The card below edits the draft
  // in lib/usagePanel.svelte.ts; the global Save writes it with the rest of the
  // form, so an edit there raises the same bottom-right reminder a switch does.

  let stickyRoundRobinLimit = $state(3)
  let comboStrategy = $state('first-model')
  // 0 means off: the member walk keeps its exhaustive behaviour until an
  // operator asks for a bound.
  let comboMemberAttemptCap = $state(0)
  // Milliseconds; 0 means off, so an upgrade never shortens a generation.
  let totalRequestTimeoutMs = $state(0)
  let forceFallback = $state(false)
  let disableFallback = $state(false)
  let qoderCheckin = $state(false)
  let minimaxCheckin = $state(false)
  // Codex plan order: off by default, and the tier list is empty until the
  // operator fills it, so an untouched install keeps today's routing.
  let codexPlanOrderEnabled = $state(false)
  let codexPlanOrderTiers = $state<string[]>([])

  // Feature Visibility: ids of the sidebar entries this deployment hides. The
  // entry list itself lives in web/src/shared/lib/nav.ts, shared with the sidebar.
  let hiddenNav = $state<string[]>([])
  // The order those entries are drawn in. Empty means "the order
  // web/src/shared/lib/nav.ts declares", which is what Reset order writes back.
  let navOrder = $state<string[]>([])
  // A visibility change is not saved until the operator presses Save, so the
  // button is offered on its own for a few seconds after a change.
  let showSaveHint = $state(false)
  let saveHintTimer: ReturnType<typeof setTimeout> | null = null
  // Currency & rates: the display currency every cost surface reads. The catalog
  // and the formatting rules live in web/src/shared/lib/currency.ts.
  let currencyCode = $state('USD')
  let currencyRates = $state<Record<string, number>>({})
  let currencyShowBoth = $state(false)
  let currencyUpdatedAt = $state<string | undefined>(undefined)
  let isRefreshingRates = $state(false)
  let ratesMessage = $state<string | null>(null)

  // SSO State
  let authMode = $state<'password' | 'oidc' | 'saml'>('password')
  let oidcIssuerUrl = $state('')
  let oidcClientId = $state('')
  // The client secret is write-only: GET /api/settings strips it, so it is
  // never loaded into this field (see the loadSettings SSO block, which
  // deliberately has no oidcClientSecret line). A blank field keeps the
  // stored secret; typing a value replaces it.
  let oidcClientSecret = $state('')
  let oidcScopes = $state('openid profile email')
  let oidcLoginLabel = $state('Sign in with OIDC')

  let samlEntryPoint = $state('')
  let samlIssuer = $state('')
  let samlCert = $state('')
  let samlLoginLabel = $state('Sign in with SAML SSO')

  // Save states
  let isSavingSettings = $state(false)
  let saveSuccess = $state(false)

  // Database Backup / Import
  let isDownloadingBackup = $state(false)
  let isImportingBackup = $state(false)
  let dbPassword = $state('')
  let dbAuthOpen = $state(false)
  let pendingImportFile: File | null = $state(null)

  $effect(() => {
    if (settings) {
      requireLogin = !!settings.requireLogin
      defaultPassword = settings.defaultPassword === true
      if (
        settings.observabilityMode === 'full' ||
        settings.observabilityMode === 'errors_only' ||
        settings.observabilityMode === 'off'
      ) {
        observabilityMode = settings.observabilityMode
      }
      if (typeof settings.retentionDays === 'number') retentionDays = settings.retentionDays
      if (typeof settings.maxRequestRecords === 'number')
        maxRequestRecords = settings.maxRequestRecords
      if (typeof settings.maxStorageMb === 'number') maxStorageMb = settings.maxStorageMb
      if (typeof settings.usageHistoryRetentionDays === 'number') {
        usageHistoryRetentionDays = settings.usageHistoryRetentionDays
      }
      if (typeof settings.sessionTimeout === 'string') sessionTimeout = settings.sessionTimeout
      if (typeof settings.fallbackStrategy === 'string')
        fallbackStrategy = settings.fallbackStrategy
      if (typeof settings.stickyRoundRobinLimit === 'number')
        stickyRoundRobinLimit = settings.stickyRoundRobinLimit
      if (typeof settings.comboStrategy === 'string') comboStrategy = settings.comboStrategy
      if (typeof settings.comboMemberAttemptCap === 'number')
        comboMemberAttemptCap = settings.comboMemberAttemptCap
      if (typeof settings.totalRequestTimeoutMs === 'number')
        totalRequestTimeoutMs = settings.totalRequestTimeoutMs
      if (typeof settings.forceFallback === 'boolean') forceFallback = settings.forceFallback
      if (typeof settings.disableFallback === 'boolean') disableFallback = settings.disableFallback
      if (typeof settings.qoderCheckin === 'boolean') qoderCheckin = settings.qoderCheckin
      if (typeof settings.minimaxCheckin === 'boolean') minimaxCheckin = settings.minimaxCheckin
      if (typeof settings.codexPlanOrderEnabled === 'boolean') {
        codexPlanOrderEnabled = settings.codexPlanOrderEnabled
      }
      if (Array.isArray(settings.codexPlanOrderTiers)) {
        codexPlanOrderTiers = settings.codexPlanOrderTiers.filter((t) => typeof t === 'string')
      }

      // Global system prompt
      enableSystemPrompt = !!settings.systemPromptEnabled
      if (typeof settings.systemPromptPrefix === 'string')
        systemPromptPrefix = settings.systemPromptPrefix
      if (typeof settings.systemPromptSuffix === 'string')
        systemPromptSuffix = settings.systemPromptSuffix

      // SSO
      if (settings.authMode === 'oidc' || settings.authMode === 'saml') authMode = settings.authMode
      if (typeof settings.oidcIssuerUrl === 'string') oidcIssuerUrl = settings.oidcIssuerUrl
      if (typeof settings.oidcClientId === 'string') oidcClientId = settings.oidcClientId
      if (typeof settings.oidcScopes === 'string') oidcScopes = settings.oidcScopes
      if (typeof settings.oidcLoginLabel === 'string') oidcLoginLabel = settings.oidcLoginLabel

      if (typeof settings.samlEntryPoint === 'string') samlEntryPoint = settings.samlEntryPoint
      if (typeof settings.samlIssuer === 'string') samlIssuer = settings.samlIssuer
      if (typeof settings.samlCert === 'string') samlCert = settings.samlCert
      if (typeof settings.samlLoginLabel === 'string') samlLoginLabel = settings.samlLoginLabel

      // Feature Visibility
      hiddenNav = orderHiddenNav(settings.navVisibility)
      navOrder = normalizeNavOrder(settings.navVisibility)

      // Whitelabel branding
      if (typeof settings.appName === 'string') appName = settings.appName
      if (typeof settings.appLogoUrl === 'string') appLogoUrl = settings.appLogoUrl
      if (typeof settings.appDescription === 'string') appDescription = settings.appDescription
      if (typeof settings.appTagline === 'string') appTagline = settings.appTagline
      if (typeof settings.loginLogo === 'string') loginLogo = settings.loginLogo
      if (typeof settings.trayAppName === 'string') trayAppName = settings.trayAppName
      if (typeof settings.trayIcon === 'string') trayIcon = settings.trayIcon

      // Currency
      applyCurrency(settings.displayCurrency)
    }
  })

  async function loadSettings() {
    try {
      const s = await api.getSettings()
      if (s) {
        requireLogin = !!s.requireLogin
        defaultPassword = s.defaultPassword === true
        if (s.sessionTimeout) sessionTimeout = String(s.sessionTimeout)
        if (s.fallbackStrategy) fallbackStrategy = String(s.fallbackStrategy)
        if (typeof s.stickyRoundRobinLimit === 'number')
          stickyRoundRobinLimit = s.stickyRoundRobinLimit
        // Feature Visibility
        hiddenNav = orderHiddenNav(s.navVisibility)
        navOrder = normalizeNavOrder(s.navVisibility)
        if (s.comboStrategy) comboStrategy = String(s.comboStrategy)
        if (typeof s.comboMemberAttemptCap === 'number')
          comboMemberAttemptCap = s.comboMemberAttemptCap
        if (typeof s.totalRequestTimeoutMs === 'number')
          totalRequestTimeoutMs = s.totalRequestTimeoutMs
        if (typeof s.forceFallback === 'boolean') forceFallback = s.forceFallback
        if (typeof s.disableFallback === 'boolean') disableFallback = s.disableFallback
        if (typeof s.codexPlanOrderEnabled === 'boolean') {
          codexPlanOrderEnabled = s.codexPlanOrderEnabled
        }
        if (Array.isArray(s.codexPlanOrderTiers)) {
          codexPlanOrderTiers = s.codexPlanOrderTiers.filter((t) => typeof t === 'string')
        }
        enableSystemPrompt = !!s.systemPromptEnabled
        if (typeof s.systemPromptPrefix === 'string') systemPromptPrefix = s.systemPromptPrefix
        if (typeof s.systemPromptSuffix === 'string') systemPromptSuffix = s.systemPromptSuffix
        if (typeof s.appName === 'string') appName = s.appName
        if (typeof s.appLogoUrl === 'string') appLogoUrl = s.appLogoUrl
        if (typeof s.appDescription === 'string') appDescription = s.appDescription
        if (typeof s.appTagline === 'string') appTagline = s.appTagline
        if (typeof s.loginLogo === 'string') loginLogo = s.loginLogo
        if (typeof s.trayAppName === 'string') trayAppName = s.trayAppName
        if (typeof s.trayIcon === 'string') trayIcon = s.trayIcon

        if (s.authMode === 'oidc' || s.authMode === 'saml') authMode = s.authMode
        if (s.oidcIssuerUrl) oidcIssuerUrl = String(s.oidcIssuerUrl)
        if (s.oidcClientId) oidcClientId = String(s.oidcClientId)
        if (s.oidcScopes) oidcScopes = String(s.oidcScopes)
        if (s.oidcLoginLabel) oidcLoginLabel = String(s.oidcLoginLabel)

        if (s.samlEntryPoint) samlEntryPoint = String(s.samlEntryPoint)
        if (s.samlIssuer) samlIssuer = String(s.samlIssuer)
        if (s.samlCert) samlCert = String(s.samlCert)
        if (s.samlLoginLabel) samlLoginLabel = String(s.samlLoginLabel)
        applyCurrency(s.displayCurrency)
      }
    } catch {
      // silent
    }
  }

  onMount(() => {
    loadSettings()
    // The storage card below renders its numbers and its actions from dbStats, so
    // it stays empty (and the ledger row count and prune button stay hidden)
    // until something asks for them. Without this the operator has to press a
    // button that is not on the page yet in order to see the page.
    loadDbStats()
  })

  /** Offers the save button for a few seconds after a visibility change. */
  function markUnsaved() {
    showSaveHint = true
    if (saveHintTimer) clearTimeout(saveHintTimer)
    saveHintTimer = setTimeout(() => (showSaveHint = false), 4000)
  }

  onDestroy(() => {
    if (saveHintTimer) clearTimeout(saveHintTimer)
  })

  /**
   * Any edit in the settings form raises the save reminder. Controls that save
   * themselves opt out with data-save-hint="off": the Display card, whose
   * preferences live in localStorage, the password form, the backup file
   * picker, and the backup password dialog.
   *
   * The switches are <button role="switch">, so they emit click rather than
   * input/change; every other button in the form either saves on its own or
   * opens a dialog, so only a switch click counts.
   */
  function handleSettingsInput(event: Event) {
    const target = event.target as HTMLElement | null
    if (target?.closest('[data-save-hint="off"]')) return
    if (event.type === 'click' && !target?.closest('button[role="switch"]')) return
    markUnsaved()
  }

  /** Pushes the stored currency setting into the panel's fields and the store. */
  function applyCurrency(value: unknown) {
    const normalized = normalizeDisplayCurrency(value)
    currencyCode = normalized.code
    currencyRates = { ...normalized.rates }
    currencyShowBoth = normalized.showBoth
    currencyUpdatedAt = normalized.updatedAt
    setDisplayCurrency(normalized)
  }

  /** The object this panel saves, and the one the cost surfaces read. */
  function currencySetting(): DisplayCurrency {
    return {
      code: currencyCode,
      rates: currencyRates,
      showBoth: currencyShowBoth,
      ...(currencyUpdatedAt ? { updatedAt: currencyUpdatedAt } : {}),
    }
  }

  /** An emptied field drops the rate, so the seed shows through again. */
  function setRate(code: string, raw: string) {
    if (raw === '') {
      const next = { ...currencyRates }
      delete next[code]
      currencyRates = next
      return
    }
    const value = Number(raw)
    if (!Number.isFinite(value) || value <= 0) return
    currencyRates = { ...currencyRates, [code]: value }
  }

  /**
   * Asks the server for the live rates the catalog cares about. A failure leaves
   * the manual table untouched — it is a refresh, never a clear.
   */
  async function refreshRates() {
    isRefreshingRates = true
    ratesMessage = null
    try {
      const result = await api.refreshCurrencyRates({
        code: currencyCode,
        showBoth: currencyShowBoth,
        codes: CURRENCY_CATALOG.map((option) => option.code),
      })
      applyCurrency(result.displayCurrency)
      // The server overlays the provider's rates on the manual table, so a code
      // it did not publish kept its rate; say so instead of letting the count
      // read as if those rates had been dropped.
      ratesMessage = describeRefreshRates(
        result.ratesStored,
        result.ratesMissing,
        new URL(result.source).host
      )
      onRefresh?.()
    } catch (err) {
      ratesMessage = `Refresh failed, the rates below are unchanged: ${
        err instanceof Error ? err.message : String(err)
      }`
    } finally {
      isRefreshingRates = false
    }
  }

  async function handleSaveAll() {
    isSavingSettings = true
    saveSuccess = false
    try {
      await api.updateSettings({
        requireLogin,
        sessionTimeout,
        enableObservability: observabilityMode !== 'off',
        observabilityMode,
        retentionDays,
        maxRequestRecords,
        maxStorageMb,
        fallbackStrategy,
        usageHistoryRetentionDays,
        stickyRoundRobinLimit,
        comboStrategy,
        comboMemberAttemptCap,
        totalRequestTimeoutMs,
        forceFallback,
        disableFallback,
        qoderCheckin,
        minimaxCheckin,
        codexPlanOrderEnabled,
        codexPlanOrderTiers,
        systemPromptEnabled: enableSystemPrompt,
        systemPromptPrefix,
        systemPromptSuffix,
        appName: appName.trim(),
        appLogoUrl: appLogoUrl.trim(),
        appDescription: appDescription.trim(),
        appTagline: appTagline.trim(),
        loginLogo: loginLogo.trim(),
        trayAppName: trayAppName.trim(),
        trayIcon: trayIcon.trim(),
        authMode,
        oidcIssuerUrl,
        oidcClientId,
        ...oidcClientSecretUpdate(oidcClientSecret),
        oidcScopes,
        oidcLoginLabel,
        navVisibility: { hidden: hiddenNav, order: navOrder },
        samlEntryPoint,
        samlIssuer,
        samlCert,
        samlLoginLabel,
        displayCurrency: currencySetting(),
      })
      // The arrangement is a localStorage preference, so it is written only once
      // the settings it was edited alongside have been kept.
      if (usagePanelsDirty()) saveUsagePanels()
      saveSuccess = true
      // The secret was just stored server-side; clear it from the form so a
      // later save does not resend it (and it never sits in the page state).
      oidcClientSecret = ''
      showSaveHint = false
      if (saveHintTimer) clearTimeout(saveHintTimer)
      saveHintTimer = null
      onRefresh?.()
      setTimeout(() => (saveSuccess = false), 3000)
    } catch (err) {
      await showAlertDialog(
        `Failed to save settings: ${err instanceof Error ? err.message : String(err)}`
      )
    } finally {
      isSavingSettings = false
    }
  }

  // wires Escape, the overlay and both ✕ buttons to onClose, and an import
  // already in flight is a destructive operation the user must not be able to
  // abandon by pressing a key — dismissing the dialog would leave the POST
  // running and then wipe the database on completion.
  function closeDbAuth() {
    if (isImportingBackup || isDownloadingBackup) return
    dbAuthOpen = false
    dbPassword = ''
    pendingImportFile = null
  }

  function handleDownloadBackup() {
    if (isImportingBackup || isDownloadingBackup) return
    dbPassword = ''
    pendingImportFile = null
    dbAuthOpen = true
  }

  async function runDownloadBackup() {
    isDownloadingBackup = true
    const password = dbPassword
    try {
      const res = await fetch('/api/settings/database', {
        headers: { ...getAuthHeaders(), 'x-9r-password': password },
      })
      if (!res.ok) {
        throw new Error(await responseErrorMessage(res, 'Failed to export database'))
      }
      const blob = await res.blob()
      const url = URL.createObjectURL(blob)
      const a = document.createElement('a')
      const stamp = new Date().toISOString().replace(/[.:]/g, '-')
      a.href = url
      a.download = `9router-backup-${stamp}.json`
      document.body.appendChild(a)
      a.click()
      setTimeout(() => {
        document.body.removeChild(a)
        URL.revokeObjectURL(url)
      }, 1000)
    } catch (err) {
      await showAlertDialog(
        `Failed to download backup: ${err instanceof Error ? err.message : String(err)}`
      )
    } finally {
      isDownloadingBackup = false
      dbAuthOpen = false
      dbPassword = ''
    }
  }

  function handleFileSelected(e: Event) {
    if (isImportingBackup || isDownloadingBackup) return
    const target = e.target as HTMLInputElement
    const file = target.files?.[0]
    if (!file) return

    target.value = ''
    pendingImportFile = file
    dbPassword = ''
    dbAuthOpen = true
  }

  async function runImportBackup() {
    const file = pendingImportFile
    if (!file) return
    // Snapshot the password before the first await: file.text() and
    // JSON.parse() can both yield, and reading live state afterwards would let a
    // concurrent dismissal blank the credential the request is authorized with.
    const password = dbPassword
    isImportingBackup = true
    try {
      let res: Response
      const isZip = file.name.endsWith('.zip') || file.type === 'application/zip'
      if (isZip) {
        const buffer = await file.arrayBuffer()
        res = await fetch('/api/settings/database', {
          method: 'POST',
          headers: {
            ...getAuthHeaders(),
            'x-9r-password': password,
            'Content-Type': 'application/zip',
          },
          body: buffer,
        })
      } else {
        const raw = await file.text()
        const payload = JSON.parse(raw)
        res = await fetch('/api/settings/database', {
          method: 'POST',
          headers: {
            ...getAuthHeaders(),
            'x-9r-password': password,
            'Content-Type': 'application/json',
          },
          body: JSON.stringify(payload),
        })
      }
      if (!res.ok) {
        throw new Error(await responseErrorMessage(res, 'Failed to import database'))
      }
      await showAlertDialog('Database backup imported successfully! Reloading page...')
      window.location.reload()
    } catch (err) {
      await showAlertDialog(
        `Failed to import database: ${err instanceof Error ? err.message : String(err)}`
      )
    } finally {
      isImportingBackup = false
      pendingImportFile = null
      dbAuthOpen = false
      dbPassword = ''
    }
  }

  async function loadDbStats() {
    try {
      dbStats = await api.getDatabaseStats()
      dbStatsError = null
    } catch (err) {
      // The card renders without the numbers rather than not at all: the rows
      // fall back to "—" and the prune/vacuum actions stay reachable, because a
      // failed probe must not take the buttons with it.
      dbStatsError = err instanceof Error ? err.message : String(err)
    }
  }
</script>

<div class="flex flex-col gap-3">
  <!-- PAGE HEADER & SAVE BUTTON -->
  <div class="flex flex-col sm:flex-row sm:items-center justify-between gap-3">
    <div class="space-y-1">
      <div class="flex items-center gap-2">
        <div class="p-2 rounded-lg bg-brand-500/10 text-brand-500">
          <User class="w-5 h-5" />
        </div>
        <div>
          <h1
            class="font-headline text-2xl sm:text-3xl font-bold text-text-main tracking-tight flex items-center gap-2"
          >
            Settings & Profile
          </h1>
          <p class="font-body text-xs sm:text-sm text-text-muted">
            System configuration, authentication credentials, and local data storage
          </p>
        </div>
      </div>
    </div>

    <button
      type="button"
      onclick={handleSaveAll}
      disabled={isSavingSettings}
      class="flex items-center gap-1.5 px-3.5 py-2 rounded-lg bg-brand-500 hover:bg-brand-600 disabled:opacity-50 text-white font-semibold text-xs transition cursor-pointer shadow-md shadow-brand-500/20"
    >
      {#if isSavingSettings}
        <Loader2 class="w-3.5 h-3.5 animate-spin" />
        <span>Saving...</span>
      {:else if saveSuccess}
        <Check class="w-3.5 h-3.5" />
        <span>Settings Saved!</span>
      {:else}
        <Save class="w-3.5 h-3.5" />
        <span>Save Changes</span>
      {/if}
    </button>
  </div>

  <div
    class="grid grid-cols-1 lg:grid-cols-2 gap-3"
    oninput={handleSettingsInput}
    onchange={handleSettingsInput}
    onclick={handleSettingsInput}
    role="presentation"
  >
    <RuntimeStorageCard
      {isDownloadingBackup}
      {isImportingBackup}
      onDownloadBackup={handleDownloadBackup}
      onFileSelected={handleFileSelected}
    />

    <SecurityCard bind:requireLogin {defaultPassword} bind:sessionTimeout {onRefresh} />
    <SsoCard
      bind:authMode
      bind:oidcIssuerUrl
      bind:oidcClientId
      bind:oidcClientSecret
      bind:oidcScopes
      bind:samlEntryPoint
      bind:samlIssuer
      bind:samlCert
    />
    <RoutingStrategyCard
      bind:fallbackStrategy
      bind:stickyRoundRobinLimit
      bind:comboStrategy
      bind:comboMemberAttemptCap
      bind:totalRequestTimeoutMs
      bind:forceFallback
      bind:disableFallback
      bind:qoderCheckin
      bind:minimaxCheckin
      bind:codexPlanOrderEnabled
      bind:codexPlanOrderTiers
      onDirty={markUnsaved}
    />

    <ObservabilityCard
      bind:observabilityMode
      bind:retentionDays
      bind:maxRequestRecords
      bind:maxStorageMb
      bind:usageHistoryRetentionDays
      {dbStats}
      {dbStatsError}
      onLoadDbStats={loadDbStats}
    />

    <GatewayProcessCard />

    <WarpCard />

    <SystemPromptCard bind:enableSystemPrompt bind:systemPromptPrefix bind:systemPromptSuffix />
    <BrandingCard
      bind:appName
      bind:appLogoUrl
      bind:appDescription
      bind:appTagline
      bind:loginLogo
      bind:trayAppName
      bind:trayIcon
      {onRefresh}
    />
    <DisplayCard
      bind:advancedSettings
      bind:currencyCode
      {currencyRates}
      bind:currencyShowBoth
      {isRefreshingRates}
      {ratesMessage}
      {currencySetting}
      onSetRate={setRate}
      onRefreshRates={refreshRates}
    />
    <ProfileLayoutEditor {advancedSettings} bind:hiddenNav bind:navOrder onDirty={markUnsaved} />

    <!-- Save reminder: an operator who flipped a switch must not walk away
         without saving. It appears on a change and hides itself again after a
         few seconds (markUnsaved). -->
    {#if showSaveHint}
      <div
        role="status"
        class="fixed bottom-5 right-5 z-40 flex items-center gap-3 rounded-[10px] border border-border bg-surface-2 px-3.5 py-3 shadow-[var(--shadow-soft)]"
      >
        <span class="text-xs text-text-muted">Unsaved changes</span>
        <Button variant="primary" onclick={handleSaveAll} loading={isSavingSettings}>
          <Save class="w-3.5 h-3.5" />
          <span>Save</span>
        </Button>
      </div>
    {/if}

    <BackupAuthModal
      {dbAuthOpen}
      bind:dbPassword
      {pendingImportFile}
      {isDownloadingBackup}
      {isImportingBackup}
      onClose={closeDbAuth}
      onDownload={runDownloadBackup}
      onImport={runImportBackup}
    />
  </div>
</div>
