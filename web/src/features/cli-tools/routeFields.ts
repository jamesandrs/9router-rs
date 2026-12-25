/**
 * Advisory model-route fields for CliToolConfigForm.
 *
 * The suggestion list comes from the connected listing, and a typed id
 * the gateway cannot route right now gets a warning next to the field
 * instead of failing after Apply. These functions decide which fields
 * are worth checking and what each verdict says; the form owns the
 * fetching and rendering.
 */
import type { ModelRouteCheck } from '../../api/client'
import { isClaudeCodeModelAlias, modelRouteWarning } from '../../shared/lib/cliModelRoute'

// The gateway refuses a compact model it cannot use, so the form refuses it
// first rather than applying and erroring (upstream isValidClaudeCompactModel).
export function compactModelErrorFor(compactModel: string): string {
  const value = compactModel.trim()
  if (value === '') return ''
  if (value.length > 512 || value.includes(',')) return 'too long or contains a comma'
  if (!/^[\x20-\x7E]+$/.test(value)) return 'must be printable ASCII'
  if (value.replace(/\[1m\]$/i, '').trim() === '') return 'needs a model id'
  return ''
}

export interface RouteFieldValues {
  toolId: string
  model: string
  tierSonnet: string
  tierOpus: string
  tierHaiku: string
  compactModel: string
  compactModelError: string
}

export function routeFieldsFor({
  toolId,
  model,
  tierSonnet,
  tierOpus,
  tierHaiku,
  compactModel,
  compactModelError,
}: RouteFieldValues): Record<string, string> {
  const fields =
    toolId === 'claude'
      ? [
          { key: 'model', value: model },
          { key: 'tierSonnet', value: tierSonnet },
          { key: 'tierOpus', value: tierOpus },
          { key: 'tierHaiku', value: tierHaiku },
          { key: 'compactModel', value: compactModel },
        ]
      : [{ key: 'model', value: model }]
  const out: Record<string, string> = {}
  for (const field of fields) {
    const value = field.value.trim()
    if (value === '' || isClaudeCodeModelAlias(toolId, value)) continue
    if (field.key === 'compactModel' && compactModelError !== '') continue
    out[field.key] = value
  }
  return out
}

export function routeWarningsFor(
  routeFields: Record<string, string>,
  routeVerdicts: Record<string, ModelRouteCheck>
): Record<string, string> {
  const out: Record<string, string> = {}
  for (const [key, value] of Object.entries(routeFields)) {
    const warning = modelRouteWarning(routeVerdicts[value])
    if (warning) out[key] = warning
  }
  return out
}
