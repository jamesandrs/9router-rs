import type { Combo, SmartRule, SmartRulePreview } from '../../../api/client'
import type { ComboStrategyInfo } from './strategy'

/**
 * Every matching mode a rule can carry, with the hint the editor shows beside
 * the pattern. The hints are the contract: a glob's `*` spans `/`, a keyword is
 * a substring, and a regex needs its `re:` prefix.
 */
export const SMART_RULE_MODES = [
  {
    value: 'glob',
    label: 'Glob',
    hint: 'Whole id, case-insensitive. * spans "/" — kenari/deepseek*',
  },
  { value: 'keyword', label: 'Keyword', hint: 'Case-insensitive substring — deepseek' },
  {
    value: 'regex',
    label: 'Regex',
    hint: 'Prefix with re:, matched whole — re:^kenari/deepseek-v\\d+$',
  },
] as const

/** Mirrors internal/combos/smart.DefaultMaxMembers. */
export const DEFAULT_SMART_RULE_MAX_MEMBERS = 20

/**
 * Read a combo's stored rules. An absent, malformed or non-array column reads
 * as no rules: the combo still routes on its stored models, and a broken column
 * must not take the editor down with it.
 */
export function parseSmartRules(raw: string | undefined | null): SmartRule[] {
  if (!raw) return []
  let decoded: unknown
  try {
    decoded = JSON.parse(raw)
  } catch {
    return []
  }
  if (!Array.isArray(decoded)) return []
  const out: SmartRule[] = []
  decoded.forEach((entry, i) => {
    const r = entry as Record<string, unknown>
    if (!r || typeof r !== 'object' || typeof r.pattern !== 'string' || !r.pattern.trim()) return
    out.push({
      id: typeof r.id === 'string' && r.id ? r.id : `r${i + 1}`,
      pattern: r.pattern,
      mode: r.mode === 'keyword' || r.mode === 'regex' ? r.mode : 'glob',
      effect: r.effect === 'exclude' ? 'exclude' : 'include',
      enabled: r.enabled !== false,
      maxMembers:
        typeof r.maxMembers === 'number' && r.maxMembers >= 0
          ? r.maxMembers
          : DEFAULT_SMART_RULE_MAX_MEMBERS,
      allKinds: r.allKinds === true,
      resolved: Array.isArray(r.resolved) ? (r.resolved as string[]) : [],
      excluded: Array.isArray(r.excluded) ? (r.excluded as string[]) : [],
    })
  })
  return out
}

/** One line describing what a rule does, and what the preview measured. */
export function smartRuleSummary(rule: SmartRule, preview?: SmartRulePreview): string {
  const verb = rule.effect === 'exclude' ? 'Removes' : 'Adds'
  const cap = rule.maxMembers > 0 ? `max ${rule.maxMembers}` : 'no cap'
  if (!preview) return `${verb} · ${cap}`
  const matches = `${preview.applied} of ${preview.matched} match${preview.matched === 1 ? '' : 'es'}`
  return preview.capped
    ? `${verb} ${matches} · capped at ${rule.maxMembers}`
    : `${verb} ${matches} · ${cap}`
}

/** How many rules a combo carries, for the card badge. */
export function smartRuleCount(combo: Combo): number {
  return parseSmartRules(combo.matchRules).length
}

/**
 * Group a combo's members by provider, keeping the order inside each group.
 *
 * A combo is a fallback chain, so the ordering is the operator's to arrange —
 * this is a one-shot tool, not a standing sort: the operator presses it, sees
 * the grouped order, and can drag anything back. The provider key is the
 * segment before the first "/", and a member without one keeps its own
 * position in a trailing group rather than being folded into the first
 * provider's block.
 *
 * Providers are ordered by first appearance, not alphabetically: the operator
 * arranged the first member of each provider deliberately, and re-sorting the
 * providers themselves would discard that.
 */
export function sortMembersByProvider(models: string[]): string[] {
  const groups = new Map<string, string[]>()
  const order: string[] = []
  const bare: string[] = []
  for (const m of models) {
    const slash = m.indexOf('/')
    if (slash <= 0) {
      bare.push(m)
      continue
    }
    const provider = m.slice(0, slash)
    let group = groups.get(provider)
    if (!group) {
      group = []
      groups.set(provider, group)
      order.push(provider)
    }
    group.push(m)
  }
  const out: string[] = []
  for (const provider of order) out.push(...(groups.get(provider) ?? []))
  out.push(...bare)
  return out
}

/** The policy chip label a smart combo card shows (upstream getPolicyBadgeLabel). */
export function smartPolicyLabel(info: ComboStrategyInfo): string {
  const policy = info.smartPolicy || (info.sessionSticky === false ? 'per-turn' : 'smart')
  if (policy === 'strict') return 'Strict Lock'
  if (policy === 'per-turn') return 'Per-Turn'
  if (policy === 'custom') {
    const raw = info.confidenceThreshold
    const pct = Math.round((raw || 0.8) * (raw && raw <= 1 ? 100 : 1))
    return `Custom (≥${pct || 80}%)`
  }
  return 'Smart (≥80%)'
}

/** Router chip label: names the configured/default router only;
 * resolution is a runtime catalog fact (doctor reports it), so
 * the label never claims active routing. */
export function smartRouterLabel(routerModel: string): string {
  return routerModel || 'Auto — oc/jev-1.13-free (default)'
}
