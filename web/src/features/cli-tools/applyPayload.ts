/**
 * The Apply payload for CliToolConfigForm, built from the form values.
 *
 * Kept apart from the submit handler so the exact wire shape — which
 * fields are sent, and which are deliberately sent empty — can be read
 * in one place.
 */
import type { CliToolSettingsApplyPayload } from '../../api/client'

export interface ApplyPayloadInput {
  toolId: string
  url: string
  model: string
  piModels: unknown[]
  effectiveApiKey: string
  tierSonnet: string
  tierOpus: string
  tierHaiku: string
  tierFable: string
  autoCompactWindow: string
  customCompactWindow: string
  compactModel: string
}

export function buildApplyPayload({
  toolId,
  url,
  model,
  piModels,
  effectiveApiKey,
  tierSonnet,
  tierOpus,
  tierHaiku,
  tierFable,
  autoCompactWindow,
  customCompactWindow,
  compactModel,
}: ApplyPayloadInput): CliToolSettingsApplyPayload {
  const payload: CliToolSettingsApplyPayload = {
    baseUrl: url,
    model: model.trim(),
  }
  if (toolId === 'pi' && piModels.length > 0) {
    payload.models = piModels
  }
  if (effectiveApiKey) {
    payload.apiKey = effectiveApiKey
  }

  if (toolId === 'claude') {
    const tiers: Record<string, string> = {}
    if (tierSonnet.trim()) tiers.sonnet = tierSonnet.trim()
    if (tierOpus.trim()) tiers.opus = tierOpus.trim()
    if (tierHaiku.trim()) tiers.haiku = tierHaiku.trim()
    if (tierFable.trim()) tiers.fable = tierFable.trim()
    if (Object.keys(tiers).length > 0) {
      payload.tiers = tiers
    }

    if (autoCompactWindow !== 'default') {
      payload.autoCompactWindow =
        autoCompactWindow === 'custom' ? customCompactWindow.trim() : autoCompactWindow
    }

    // Always sent for Claude, so clearing the field removes the override
    // instead of an absent field leaving the old one in place.
    payload.compactModel = compactModel.trim()
  }
  return payload
}
