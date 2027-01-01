/**
 * Listing-declared limits safe to bake into a manual row.
 * A whole-window output (maxOutput >= contextWindow) is
 * the context restated, not an output cap — providers
 * publishing context only (Adaption docs) echo it as
 * max output and every row read ctx=out. Drop it: output
 * unknown, ctx-only chip. Non-finite/non-positive drop.
 */
export function declaredLimits(obj: Record<string, unknown>): {
  contextWindow?: number
  maxOutput?: number
} {
  const positive = (value: unknown): number | undefined =>
    typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : undefined
  const contextWindow = positive(obj.declaredContextWindow)
  const maxOutput = positive(obj.declaredMaxOutput)
  return {
    ...(contextWindow ? { contextWindow } : {}),
    ...(maxOutput && (!contextWindow || maxOutput < contextWindow) ? { maxOutput } : {}),
  }
}
