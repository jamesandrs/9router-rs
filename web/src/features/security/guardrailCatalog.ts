import type { SpamPeriod } from '../../api/client'

// Guardrail catalog + pure presentation helpers for SecurityPanel: the
// scope/detector/action vocabularies, stored-config parsing, and label/tone
// mapping. The panel and its child cards own state and fetching; nothing
// here touches either.

export type BadgeTone =
  | 'default'
  | 'neutral'
  | 'primary'
  | 'success'
  | 'warning'
  | 'danger'
  | 'error'
  | 'info'
  | 'outline'

// Chain scope is dropped (never resolved in any source):
// no editor/filter option; stored chain rows still list
// under All scopes with effective stored_not_resolved
// and stay deletable.
export const SCOPES = [
  { id: 'global', label: 'Global', hint: 'Applies to every request' },
  {
    id: 'provider',
    label: 'Provider',
    hint: 'Resolves outbound by actual final provider (zen/kilo/local); never inbound — provider is unknown pre-routing',
  },
  { id: 'model', label: 'Model', hint: 'Resolves outbound by requested model' },
  { id: 'apikey', label: 'API key', hint: 'One client key' },
] as const

export const DETECTORS = [
  { id: 'pii', label: 'PII', hint: 'Email, IP, NIK, cards, IBAN' },
  { id: 'secrets', label: 'Secrets', hint: 'API keys, bearer tokens, credentials' },
  { id: 'injection', label: 'Prompt injection', hint: 'Override and exfiltration attempts' },
  { id: 'custom', label: 'Custom pattern', hint: 'User-defined regular expressions' },
  {
    id: 'json_schema',
    label: 'Response schema',
    hint: 'Judges answers against the request response_format json_schema; only block refuses (buffered 451), streaming audit-only',
  },
] as const

export const ACTIONS = [
  { id: 'allow', label: 'Allow', hint: 'Detect but never act' },
  { id: 'log_only', label: 'Log only', hint: 'Record the decision (default)' },
  { id: 'warn', label: 'Warn', hint: 'Audit only — request forwarded unchanged' },
  { id: 'mask', label: 'Mask', hint: 'Replace matches with [REDACTED] inbound + outbound' },
  { id: 'block', label: 'Block', hint: 'Reject inbound 400 / outbound non-stream 451' },
] as const

export function scopeRank(scope: string): number {
  const idx = SCOPES.findIndex((s) => s.id === scope)
  return idx === -1 ? SCOPES.length : idx
}

export function parseConfig(raw: string): {
  detectors: string[]
  action: string
  customPatterns: Array<{ name: string; regex: string; replacement?: string }>
} {
  try {
    const cfg = JSON.parse(raw) as {
      detectors?: unknown
      action?: unknown
      customPatterns?: unknown
    }
    return {
      detectors: Array.isArray(cfg.detectors) ? cfg.detectors.map(String) : [],
      action: typeof cfg.action === 'string' ? cfg.action : 'log_only',
      customPatterns: Array.isArray(cfg.customPatterns) ? cfg.customPatterns : [],
    }
  } catch {
    return { detectors: [], action: 'log_only', customPatterns: [] }
  }
}

export function actionTone(action: string): BadgeTone {
  if (action === 'block') return 'danger'
  if (action === 'mask') return 'warning'
  if (action === 'warn') return 'info'
  return 'neutral'
}

export function detectorLabel(id: string): string {
  return DETECTORS.find((d) => d.id === id)?.label ?? id
}

export function scopeLabel(scope: string): string {
  return SCOPES.find((s) => s.id === scope)?.label ?? scope
}

export function formatWhen(iso: string): string {
  const date = new Date(iso)
  if (Number.isNaN(date.getTime())) return iso
  return date.toLocaleString(undefined, {
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  })
}

export const SPAM_PERIODS: Array<{ id: SpamPeriod; label: string }> = [
  { id: '24h', label: 'Last 24 hours' },
  { id: '7d', label: 'Last 7 days' },
  { id: '30d', label: 'Last 30 days' },
  { id: 'all', label: 'All time' },
]

export function spamStatusTone(status: string, code: number): BadgeTone {
  if (code === 429) return 'warning'
  if (status === 'success') return 'success'
  return 'danger'
}
