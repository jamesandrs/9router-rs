import type { ModelCaps } from '../../../api/types/models'

/** Compact token count: 262144 -> "262k", 1048576 -> "1M". */
export function formatTokens(value: number): string {
  if (!Number.isFinite(value) || value <= 0) return ''
  if (value >= 1_048_576) {
    const m = value / 1_048_576
    return `${Number.isInteger(m) ? m : m.toFixed(1)}M`
  }
  if (value >= 1000) return `${Math.round(value / 1000)}k`
  return `${value}`
}

/**
 * Context + max-output chip for a model row (Harry:
 * show context+max output like bansos-router-go, all
 * providers). Empty when caps carry neither limit.
 */
export function capsLabel(caps?: Partial<ModelCaps> | null): string {
  const context = formatTokens(caps?.contextWindow ?? 0)
  const output = formatTokens(caps?.maxOutput ?? 0)
  if (context && output) return `${context} ctx · ${output} out`
  if (context) return `${context} ctx`
  if (output) return `${output} out`
  return ''
}

/** Thinking effort levels chip text, e.g. "effort low–high". */
export function effortLabel(caps?: Partial<ModelCaps> | null): string {
  const levels = (caps?.thinkingLevels ?? []).filter((level) => level !== 'none')
  if (!caps?.reasoning || levels.length === 0) return ''
  return levels.length === 1
    ? `effort ${levels[0]}`
    : `effort ${levels[0]}–${levels[levels.length - 1]}`
}
