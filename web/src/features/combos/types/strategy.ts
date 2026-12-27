export interface ComboStrategyInfo {
  fallbackStrategy?: string
  judgeModel?: string
  /** Smart Router policy: smart | strict | per-turn | custom. */
  smartPolicy?: string
  /** Explicit false forces per-turn regardless of smartPolicy. */
  sessionSticky?: boolean
  /** 0-1 confidence a System One choice must reach to switch models. */
  confidenceThreshold?: number
  /** System One model that evaluates the route; empty means the free default. */
  routerModel?: string
  /**
   * Milliseconds from candidate start to first usable response; 0/absent
   * disables. Never applied to the last candidate in the chain.
   */
  firstTokenTimeoutMs?: number
  /**
   * Milliseconds a model that timed out stays out of the chain. Absent means
   * the backend default (5 minutes); an explicit 0 re-includes it at once.
   */
  firstTokenGraceMs?: number
  /**
   * Skip the rotation strategy and walk the combo's stored model list in
   * order, so the ordering arranged in the editor is the fallback chain.
   * The capability reorder still runs: a request that needs vision must
   * float a capable model to the front. No effect on the smart strategy,
   * which orders the models itself.
   */
  respectStoredOrder?: boolean
  /**
   * Requests this combo may serve per window. 0/absent means unlimited, so a
   * combo written before the field existed is unaffected. Reaching the
   * ceiling withholds the combo and serves the turn on its first member.
   */
  budgetCalls?: number
  /**
   * Milliseconds the call ceiling spans. Absent means the backend default of
   * one hour; only meaningful alongside budgetCalls. A window longer than the
   * process uptime is never recycled within it.
   */
  budgetWindowMs?: number
  /**
   * How the combo advertises its context window in /v1/models. `min`
   * (default) promises only what every seat can serve; `max` advertises the
   * widest seat window so a fallback chain that can fail past a small-window
   * seat still advertises its full window; `custom` advertises the explicit
   * contextWindow regardless of what the seats report.
   */
  contextWindowMode?: 'min' | 'max' | 'custom'
  /**
   * The explicit window advertised when contextWindowMode is "custom". Zero
   * or absent means "not set" and the combo falls back to min.
   */
  contextWindow?: number
}

/** Valid context window modes a combo strategy row may hold. */
export const COMBO_WINDOW_MODE_MIN = 'min'
export const COMBO_WINDOW_MODE_MAX = 'max'
export const COMBO_WINDOW_MODE_CUSTOM = 'custom'

/**
 * Every strategy a combo card can render. A value the server sends that has
 * no matching <option> leaves the <select> blank while still opening on click,
 * so this list has to cover everything `combo.strategy` can hold — which
 * includes the global routing mode, not just the per-combo overrides.
 */
export const COMBO_STRATEGIES = [
  { value: 'inherit', label: 'Inherit global strategy' },
  { value: 'fallback', label: 'Fallback — try in order' },
  { value: 'round-robin', label: 'Round Robin — rotate' },
  { value: 'sticky', label: 'Sticky — stay until the limit' },
  { value: 'capacity', label: 'Capacity — prefer free tiers' },
  { value: 'smart', label: 'Smart Router — System One' },
  { value: 'fusion', label: 'Fusion — panel + judge' },
  { value: 'tokenmaxxing', label: 'Tokenmaxxing — quota-aware' },
  { value: 'expiry-first', label: 'Expiry First — burn soonest-resetting quota' },
  { value: 'cascade', label: 'Cascade — cheapest first' },
  { value: 'lkgp', label: 'Last Known Good — last served first' },
  { value: 'least-used', label: 'Least Used — spread requests' },
  { value: 'usage-based', label: 'Usage Based — least consumed first' },
  { value: 'random', label: 'Random — shuffle per request' },
  { value: 'strict-random', label: 'Strict Random — shuffle deck' },
] as const

/**
 * The only value that removes a per-combo override. Upstream #4576: the UI
 * used to prune an entry whenever the chosen strategy equalled the default
 * `fallback`, so picking "Fallback" on a combo whose global mode was
 * round-robin looked saved and was not — the combo silently inherited
 * round-robin again. Removal now has to be an explicit choice.
 */
export const INHERIT_STRATEGY = 'inherit'

// The global "Combo Routing Mode" calls try-in-order `first-model`, while a
// combo card calls it `fallback`. applyComboStrategy treats an unrecognised
// value as try-in-order, so the two names are the same behaviour and
// `first-model` resolves to the card's own label rather than a fourth option.
const STRATEGY_ALIASES: Record<string, string> = { 'first-model': 'fallback' }

/** Coerce a server-supplied strategy into one the card can actually display. */
export function resolveComboStrategy(value: string | undefined | null): string {
  if (!value) return 'fallback'
  const resolved = STRATEGY_ALIASES[value] ?? value
  return COMBO_STRATEGIES.some((s) => s.value === resolved) ? resolved : 'fallback'
}

/**
 * The options a strategy <select> renders, with the inherit entry naming the
 * global strategy it would fall back to. Without the name, "Inherit" reads as
 * a sixth routing mode instead of "whatever Combo Routing Mode says".
 */
export function comboStrategyOptions(
  globalStrategy?: string | null
): { value: string; label: string }[] {
  const globalLabel = resolveComboStrategy(globalStrategy)
  return COMBO_STRATEGIES.map((s) =>
    s.value === INHERIT_STRATEGY
      ? { value: s.value, label: `Inherit global — ${globalLabel}` }
      : { value: s.value, label: s.label }
  )
}

/**
 * The strategy a combo actually routes with: its own override when it has one,
 * otherwise the global mode. The server resolves the same precedence (a
 * non-empty per-combo strategy first, the global one second), so the card
 * needs the global value to answer "is this combo fusing?" for an inheriting
 * combo — otherwise a globally-fusing combo shows no judge picker at all.
 */
export function effectiveComboStrategy(
  fallbackStrategy: string | undefined | null,
  globalStrategy?: string | null
): string {
  if (fallbackStrategy) return resolveComboStrategy(fallbackStrategy)
  return resolveComboStrategy(globalStrategy)
}
