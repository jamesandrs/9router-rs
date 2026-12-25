<script lang="ts">
  import { RefreshCw, Sliders } from 'lucide-svelte'
  import Card from '../../shared/ui/Card.svelte'
  import Toggle from '../../shared/ui/Toggle.svelte'
  import Button from '../../shared/ui/Button.svelte'
  import {
    isCompactUnitsEnabled,
    isProviderTogglePersistent,
    setCompactUnits,
    setProviderTogglePersistent,
  } from '../../shared/lib/compactNumber'
  import {
    isAdvancedSettingsVisible,
    setAdvancedSettingsVisible,
    ANIMATION_LEVELS,
    getAnimationLevel,
    setAnimationLevel,
  } from '../../shared/lib/displayPrefs'
  import {
    isFavoritesEnabled,
    isIconRailEnabled,
    setFavoritesEnabled,
    setIconRailEnabled,
  } from '../../shared/lib/sidebarPrefs.svelte'
  import {
    CURRENCY_CATALOG,
    DEFAULT_RATES,
    describeRates,
    formatCost,
    type DisplayCurrency,
  } from '../../shared/lib/currency'

  interface Props {
    advancedSettings: boolean
    currencyCode: string
    currencyRates: Record<string, number>
    currencyShowBoth: boolean
    isRefreshingRates: boolean
    ratesMessage: string | null
    currencySetting: () => DisplayCurrency
    onSetRate: (code: string, raw: string) => void
    onRefreshRates: () => Promise<void>
  }

  let {
    advancedSettings = $bindable(),
    currencyCode = $bindable(),
    currencyRates,
    currencyShowBoth = $bindable(),
    isRefreshingRates,
    ratesMessage,
    currencySetting,
    onSetRate,
    onRefreshRates,
  }: Props = $props()

  // Unit abbreviation is a localStorage-only preference (compactUnits key);
  // there is no server-side setting for it.
  // Provider card on/off switch visibility (providerTogglePersistent,
  // localStorage). On = always visible; off = hover reveal on desktop.
  let providerTogglePersistent = $state(isProviderTogglePersistent())
  // Animation level (displayAnimationLevel, localStorage). Applied to <html> so
  // the global rules in index.css can read it without per-component classes.
  let animationLevel = $state(getAnimationLevel())
  let compactUnits = $state(isCompactUnitsEnabled())
  // Usage detail panels (Activity Heatmap, Node Health) start collapsed; the
  // switch below flips that default (detailsExpandedByDefault, localStorage).
  // Pinned sidebar entries (navFavoritesEnabled, localStorage). On by default:
  // the section is empty until something is pinned, so an untouched install
  // gains nothing and loses nothing.
  let favoritesEnabled = $state(isFavoritesEnabled())
  // Collapse to icons (navIconRail, localStorage). Off by default because it
  // hides every label at once, which is a layout to opt into.
  let iconRail = $state(isIconRailEnabled())
</script>

    <!-- SECTION: Display. Unit abbreviation, the usage-detail default, an
         advanced-settings disclosure that unfolds the currency rates, the
         per-panel Usage list and the sidebar features, and the display currency
         itself. The switches here are localStorage preferences that apply at
         once, like the two toggles at the top: every change still raises the
         save reminder, because the currency they sit beside is a saved setting. -->
    <Card padding="md" class="space-y-3">
      <div class="flex items-center justify-between card-title-row pb-2 border-b border-border">
        <div class="flex items-center gap-2">
          <Sliders class="w-4 h-4 text-brand-500" />
          <h2 class="text-sm font-bold text-text-main">Display</h2>
        </div>
      </div>

      <div class="flex items-center justify-between gap-3">
        <div class="min-w-0">
          <p class="text-xs font-semibold text-text-main">Unit abbreviation</p>
          <p class="text-[11px] text-text-subtle">Large numbers as 亿/万 (zh) or M/B (en); off → full numbers</p>
        </div>
        <Toggle
          checked={compactUnits}
          size="sm"
          label="Unit abbreviation"
          onChange={(val: boolean) => {
            setCompactUnits(val)
            compactUnits = isCompactUnitsEnabled()
          }}
        />
      </div>

      <div class="flex items-center justify-between gap-3">
        <div class="min-w-0">
          <p class="text-xs font-semibold text-text-main">Advanced settings</p>
          <p class="text-[11px] text-text-subtle">
            Unfolds the currency rates, the Sidebar card and the per-panel Usage list below. Folding
            them back changes nothing about what they do.
          </p>
        </div>
        <Toggle
          checked={advancedSettings}
          size="sm"
          label="Advanced settings"
          onChange={(val: boolean) => {
            setAdvancedSettingsVisible(val)
            advancedSettings = isAdvancedSettingsVisible()
          }}
        />
      </div>
      <div class="flex items-center justify-between gap-3">
        <div class="min-w-0">
          <p class="text-xs font-semibold text-text-main">Provider card toggle</p>
          <p class="text-[11px] text-text-subtle">
            Show the on/off switch on each provider card permanently on desktop
            instead of revealing it on hover.
          </p>
        </div>
        <Toggle
          checked={providerTogglePersistent}
          size="sm"
          label="Provider card toggle persistence"
          onChange={(val) => {
            setProviderTogglePersistent(val)
            providerTogglePersistent = val
          }}
        />
      </div>
      <div class="flex items-center justify-between gap-3">
        <div class="min-w-0">
          <p class="text-xs font-semibold text-text-main">Pinned entries</p>
          <p class="text-[11px] text-text-subtle">
            A Pinned section at the top of the sidebar for the 2–3 entries you use most. Pin one from
            the search palette, or from the star beside a search result.
          </p>
        </div>
        <Toggle
          checked={favoritesEnabled}
          size="sm"
          label="Pinned entries"
          onChange={(val) => {
            setFavoritesEnabled(val)
            favoritesEnabled = val
          }}
        />
      </div>
      <div class="flex items-center justify-between gap-3">
        <div class="min-w-0">
          <p class="text-xs font-semibold text-text-main">Collapse to icons</p>
          <p class="text-[11px] text-text-subtle">
            Shrink the sidebar to a 56px icon rail. Every label is replaced by its icon with a
            tooltip, which frees the width for the page beside it.
          </p>
        </div>
        <Toggle
          checked={iconRail}
          size="sm"
          label="Collapse to icons"
          onChange={(val) => {
            setIconRailEnabled(val)
            iconRail = val
          }}
        />
      </div>
      <div class="grid min-w-0 grid-cols-1 gap-2 border-t border-border pt-3 sm:grid-cols-[minmax(0,1fr)_9rem] sm:items-center">
        <div class="min-w-0">
          <p class="text-xs font-semibold text-text-main">Animation level</p>
          <p class="text-[11px] text-text-subtle">
            How much the dashboard animates. Minimal drops blur and transitions but
            keeps loading spinners; Off stops those too.
          </p>
        </div>
        <select
          aria-label="Animation level"
          bind:value={animationLevel}
          onchange={() => setAnimationLevel(animationLevel)}
          class="min-w-0 rounded-lg border border-border bg-bg px-2 py-1 text-xs text-text-main focus:outline-none focus:border-brand-500 cursor-pointer"
        >
          {#each ANIMATION_LEVELS as option (option.id)}
            <option value={option.id}>{option.label}</option>
          {/each}
        </select>
      </div>
      <div class="space-y-3 border-t border-border pt-3">
        <p class="text-xs font-semibold text-text-main">Currency</p>

        <p class="text-[11px] text-text-subtle leading-relaxed">
          Every cost is measured in USD and shown here in the currency you pick. The rates are yours
          to keep: edit them, or refresh them from a public provider.
        </p>

        <div class="space-y-3">
          <div class="space-y-1">
            <label for="currency-code" class="text-xs font-semibold text-text-main">Display currency</label>
            <select
              id="currency-code"
              bind:value={currencyCode}
              class="w-full px-3 py-2 rounded-lg bg-bg border border-border text-xs text-text-main focus:outline-none focus:border-brand-500"
            >
              {#each CURRENCY_CATALOG as option (option.code)}
                <option value={option.code}>{option.code} — {option.label}</option>
              {/each}
            </select>
          </div>
          <div class="flex items-center justify-between gap-3">
            <span class="text-xs text-text-main">Show USD next to the converted amount</span>
            <Toggle
              checked={currencyShowBoth}
              size="sm"
              label="Show USD next to the converted amount"
              onChange={(val) => (currencyShowBoth = val)}
            />
          </div>
        </div>

        {#if advancedSettings}
        <div class="space-y-1">
          <p class="text-xs text-text-main">Rates — one USD in each currency</p>
          <div class="grid grid-cols-2 sm:grid-cols-3 gap-2">
            {#each CURRENCY_CATALOG as option (option.code)}
              <label class="flex items-center gap-2 rounded-[10px] border border-border-subtle px-2 py-1.5">
                <span class="w-9 text-[11px] font-semibold text-text-muted">{option.code}</span>
                <input
                  type="number"
                  min="0"
                  step="any"
                  inputmode="decimal"
                  value={currencyRates[option.code] ?? ''}
                  placeholder={String(DEFAULT_RATES[option.code] ?? '')}
                  oninput={(e) => onSetRate(option.code, (e.target as HTMLInputElement).value)}
                  class="w-full bg-transparent text-xs text-text-main focus:outline-none"
                />
              </label>
            {/each}
          </div>
        </div>
        {/if}

        <div class="flex flex-wrap items-center justify-between gap-2">
          <p class="text-[11px] text-text-subtle">
            1 USD = {formatCost(1, { code: currencyCode, rates: currencyRates, showBoth: false })} ·
            {describeRates(currencySetting())}
          </p>
          <Button variant="secondary" size="sm" onclick={onRefreshRates} loading={isRefreshingRates}>
            <RefreshCw class="w-3.5 h-3.5 text-text-muted" />
            <span>Update currency</span>
          </Button>
        </div>

        {#if ratesMessage}
          <p class="text-[11px] text-text-muted leading-relaxed">{ratesMessage}</p>
        {/if}
      </div>
    </Card>
