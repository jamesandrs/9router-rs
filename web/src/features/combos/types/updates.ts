import { INHERIT_STRATEGY } from './strategy'
import type { ComboStrategyInfo } from './strategy'
import { MAX_BUDGET_CALLS, MAX_BUDGET_WINDOW_MINUTES, MAX_FIRST_TOKEN_TIMEOUT_MS } from './timeouts'

/**
 * Merge a per-combo strategy patch into `settings.comboStrategies`. Upstream
 * #4576: this used to drop the entry whenever the chosen value was the
 * default `fallback`, which silently threw away an explicit choice — the
 * combo then resolved to the global strategy instead. Only `inherit` (or an
 * empty judge-clearing case, see clearJudgeModel) removes an override now.
 */
export function updateComboStrategy(
  currentStrategies: Record<string, ComboStrategyInfo>,
  comboName: string,
  newStrategy: string
): Record<string, ComboStrategyInfo> {
  const updated = { ...currentStrategies }
  if (newStrategy === INHERIT_STRATEGY) {
    const rest = { ...updated[comboName] }
    delete rest.fallbackStrategy
    if (Object.keys(rest).length === 0) delete updated[comboName]
    else updated[comboName] = rest
    return updated
  }
  updated[comboName] = { ...updated[comboName], fallbackStrategy: newStrategy }
  return updated
}

export function updateFirstTokenGrace(
  currentStrategies: Record<string, ComboStrategyInfo>,
  comboName: string,
  firstTokenGraceMs: number | undefined
): Record<string, ComboStrategyInfo> {
  if (
    firstTokenGraceMs !== undefined &&
    (!Number.isSafeInteger(firstTokenGraceMs) ||
      firstTokenGraceMs < 0 ||
      firstTokenGraceMs > MAX_FIRST_TOKEN_TIMEOUT_MS)
  ) {
    return currentStrategies
  }
  const next = { ...currentStrategies[comboName] }
  if (firstTokenGraceMs === undefined) delete next.firstTokenGraceMs
  else next.firstTokenGraceMs = firstTokenGraceMs
  return { ...currentStrategies, [comboName]: next }
}

/** Update only the response timeout, leaving strategy inheritance untouched. */
export function updateFirstTokenTimeout(
  currentStrategies: Record<string, ComboStrategyInfo>,
  comboName: string,
  firstTokenTimeoutMs: number
): Record<string, ComboStrategyInfo> {
  if (
    !Number.isSafeInteger(firstTokenTimeoutMs) ||
    firstTokenTimeoutMs < 0 ||
    firstTokenTimeoutMs > MAX_FIRST_TOKEN_TIMEOUT_MS
  )
    return currentStrategies
  return {
    ...currentStrategies,
    [comboName]: { ...currentStrategies[comboName], firstTokenTimeoutMs },
  }
}

/**
 * Set (or clear, with 0) a combo's per-window request ceiling. The counter is
 * process-local server-side, so the value is a spend limit for this process,
 * not a durable budget.
 */
export function updateComboBudgetCalls(
  currentStrategies: Record<string, ComboStrategyInfo>,
  comboName: string,
  budgetCalls: number
): Record<string, ComboStrategyInfo> {
  if (!Number.isSafeInteger(budgetCalls) || budgetCalls < 0 || budgetCalls > MAX_BUDGET_CALLS)
    return currentStrategies
  const updated = { ...currentStrategies }
  const current = { ...updated[comboName] }
  if (budgetCalls === 0) {
    delete current.budgetCalls
    if (Object.keys(current).length === 0) delete updated[comboName]
    else updated[comboName] = current
    return updated
  }
  updated[comboName] = { ...current, budgetCalls }
  return updated
}

/**
 * Set (or clear, with 0) the window a combo's call ceiling spans. A blank
 * field means "the backend default", not "zero window": an explicit 0 clears
 * the field so the default applies again, while a window that never recycles
 * would cap the combo permanently after the first `budgetCalls` requests.
 */
export function updateComboBudgetWindow(
  currentStrategies: Record<string, ComboStrategyInfo>,
  comboName: string,
  windowMs: number
): Record<string, ComboStrategyInfo> {
  if (
    !Number.isSafeInteger(windowMs) ||
    windowMs < 0 ||
    windowMs > MAX_BUDGET_WINDOW_MINUTES * 60000
  )
    return currentStrategies
  const updated = { ...currentStrategies }
  const current = { ...updated[comboName] }
  if (windowMs === 0) {
    delete current.budgetWindowMs
    if (Object.keys(current).length === 0) delete updated[comboName]
    else updated[comboName] = current
    return updated
  }
  updated[comboName] = { ...current, budgetWindowMs: windowMs }
  return updated
}
/** Set (or clear) the combo's advertised context window mode. `min` is the
 * default and is cleared so the backend zero value applies. `custom`
 * requires contextWindow to be set alongside it.
 */
export function updateComboContextWindowMode(
  currentStrategies: Record<string, ComboStrategyInfo>,
  comboName: string,
  mode: 'min' | 'max' | 'custom' | null
): Record<string, ComboStrategyInfo> {
  if (mode !== null && mode !== 'min' && mode !== 'max' && mode !== 'custom')
    return currentStrategies
  const updated = { ...currentStrategies }
  const current = { ...updated[comboName] }
  if (mode === null || mode === 'min') {
    delete current.contextWindowMode
  } else {
    current.contextWindowMode = mode
  }
  if (Object.keys(current).length === 0) delete updated[comboName]
  else updated[comboName] = current
  return updated
}

/** Set (or clear, with 0) the explicit window advertised in custom mode. */
export function updateComboContextWindow(
  currentStrategies: Record<string, ComboStrategyInfo>,
  comboName: string,
  contextWindow: number
): Record<string, ComboStrategyInfo> {
  if (!Number.isSafeInteger(contextWindow) || contextWindow < 0) return currentStrategies
  const updated = { ...currentStrategies }
  const current = { ...updated[comboName] }
  if (contextWindow === 0) {
    delete current.contextWindow
  } else {
    current.contextWindow = contextWindow
  }
  if (Object.keys(current).length === 0) delete updated[comboName]
  else updated[comboName] = current
  return updated
}

/** The window in minutes for the dashboard input, defaulting to one hour. */

export function updateJudgeModel(
  currentStrategies: Record<string, ComboStrategyInfo>,
  comboName: string,
  judgeModel: string
): Record<string, ComboStrategyInfo> {
  const updated = { ...currentStrategies }
  const current = updated[comboName] || {}
  updated[comboName] = { ...current, judgeModel }
  return updated
}

export function clearJudgeModel(
  currentStrategies: Record<string, ComboStrategyInfo>,
  comboName: string
): Record<string, ComboStrategyInfo> {
  const updated = { ...currentStrategies }
  if (updated[comboName]) {
    const { judgeModel: _, ...rest } = updated[comboName]
    // Clearing the judge must preserve timeout and other inherited settings.
    if (Object.keys(rest).length > 0) {
      updated[comboName] = rest
    } else {
      delete updated[comboName]
    }
  }
  return updated
}

/**
 * Merge a Smart Router policy patch into `settings.comboStrategies`. The
 * policy carries its own stickiness: per-turn is the one policy without a
 * session pin, so it is recorded as sessionSticky:false alongside the name
 * (upstream SmartPolicyModal's onSave payload).
 */
export function updateSmartPolicy(
  currentStrategies: Record<string, ComboStrategyInfo>,
  comboName: string,
  cfg: { smartPolicy: string; sessionSticky: boolean; confidenceThreshold: number }
): Record<string, ComboStrategyInfo> {
  const updated = { ...currentStrategies }
  updated[comboName] = { ...updated[comboName], ...cfg }
  return updated
}

/** Merge a router-model override into `settings.comboStrategies`. */
export function updateRouterModel(
  currentStrategies: Record<string, ComboStrategyInfo>,
  comboName: string,
  routerModel: string
): Record<string, ComboStrategyInfo> {
  const updated = { ...currentStrategies }
  const rest = { ...updated[comboName] }
  if (routerModel) rest.routerModel = routerModel
  else delete rest.routerModel
  updated[comboName] = rest
  return updated
}

/**
 * Shared optimistic-write discipline for the policy saves in CombosView:
 * apply `updated` immediately, and when the server refuses the patch put
 * `previous` back — unless a newer write has already landed on top — and
 * surface the failure through `onError`, so a refused save can never
 * silently persist on screen. Returns whether the patch was accepted.
 */
export async function optimisticPatch<T>(opts: {
  previous: T
  updated: T
  get: () => T
  set: (v: T) => void
  patch: (v: T) => Promise<unknown>
  onError: (message: string) => void
}): Promise<boolean> {
  opts.set(opts.updated)
  try {
    await opts.patch(opts.updated)
    return true
  } catch (e) {
    if (opts.get() === opts.updated) opts.set(opts.previous)
    opts.onError(e instanceof Error ? e.message : String(e))
    return false
  }
}
