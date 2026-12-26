import {
  api,
  type APIKey,
  type ApiKeyBudget,
  type APIKeyPolicy,
  type Combo,
  type Plan,
  type ProviderConnection,
  type ProviderNode,
} from '../../api/client'
import { formatTokenAmount, parseTokenAmount } from '../../shared/lib/tokenUnits'

// Pure form logic for ApiKeyPolicyModal: seeding, parsing, validation and
// payload assembly. The modal owns the reactive state and the template; every
// decision that can be made from values alone lives here so the validation
// rules (0 = unlimited, unparseable amounts refused rather than stored as 0)
// are testable without mounting the dialog.

export function toLocalInput(rfc3339?: string): string {
  if (!rfc3339) return ''
  const parsed = new Date(rfc3339)
  if (Number.isNaN(parsed.getTime())) return ''
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${parsed.getFullYear()}-${pad(parsed.getMonth() + 1)}-${pad(parsed.getDate())}T${pad(parsed.getHours())}:${pad(parsed.getMinutes())}`
}

export function toRFC3339(local: string): string {
  if (!local) return ''
  const parsed = new Date(local)
  if (Number.isNaN(parsed.getTime())) return ''
  return parsed.toISOString()
}

export function nonNegative(value: number): number {
  return Number.isFinite(value) && value > 0 ? Math.floor(value) : 0
}

// A token amount is read from the text field into a whole count. An amount
// the parser cannot read is refused here rather than stored as 0: 0 means
// "unlimited", so a typo would silently remove the ceiling the operator
// was trying to set. Null is the refusal; the caller shows tokenAmountError.
export function tokenAmount(value: string): number | null {
  const trimmed = value.trim()
  if (!trimmed) return 0
  return parseTokenAmount(trimmed)
}

export function tokenAmountError(label: string): string {
  return `${label} is not a token amount. Use a number, or a scale like 500K, 2M or 1B.`
}

// The per-period cost budget seed: integer micros back to a dollar string,
// blank when no cost limit is stored (blank is the explicit clear on save).
export function initialBudgetUsd(apiKey: APIKey): string {
  return apiKey.limitMicros ? String(Number((apiKey.limitMicros / 1e6).toFixed(6))) : ''
}

// The spend read is paid when the key could be budgeted: a column on the
// key, or a plan assigned to it (a plan can arm the budget while every
// column reads zero).
export function keyCouldBeArmed(apiKey: APIKey): boolean {
  return (
    (apiKey.limitMicros ?? 0) > 0 ||
    (apiKey.tempBudgetIncreaseMicros ?? 0) > 0 ||
    (apiKey.limitTokens ?? 0) > 0 ||
    !!apiKey.planId
  )
}

// Temp-raise seed: micros back to a dollar string, blank when no raise.
export function initialTempRaiseUsd(apiKey: APIKey): string {
  return apiKey.tempBudgetIncreaseMicros
    ? String(Number((apiKey.tempBudgetIncreaseMicros / 1e6).toFixed(6)))
    : ''
}

// Per-session budget seed: micros back to dollars, blank when off.
export function initialSessionBudgetUsd(apiKey: APIKey): string {
  return apiKey.maxBudgetPerSession
    ? String(Number((apiKey.maxBudgetPerSession / 1e6).toFixed(6)))
    : ''
}

// Metadata must be a JSON object when present; anything else is refused with
// the message the dialog shows, or null when the value may be saved.
export function metadataError(metadataValue: string): string | null {
  if (!metadataValue) return null
  try {
    const parsed: unknown = JSON.parse(metadataValue)
    if (parsed === null || typeof parsed !== 'object' || Array.isArray(parsed)) {
      return 'Metadata must be a JSON object, e.g. {"customerId":"acme"}'
    }
  } catch {
    return 'Metadata is not valid JSON'
  }
  return null
}

// Per-period cost budget. A blank is an explicit "no cost limit" (0),
// matching how the other unset columns read as unlimited; a value the
// parser cannot read is refused (null) rather than stored as 0.
export function budgetMicrosFromUsd(rawUsd: string): number | null {
  const trimmed = rawUsd.trim()
  if (!trimmed) return 0
  const parsed = Number.parseFloat(trimmed)
  if (Number.isNaN(parsed) || parsed < 0 || !Number.isFinite(parsed)) return null
  return Math.round(parsed * 1e6)
}

export const BUDGET_USD_ERROR =
  'Period budget is not a dollar amount. Use a number like 25 or 25.50.'
export const ALERT_PCT_ERROR = 'Alert percentage must be between 0 and 100.'

export function alertPctValid(alertPct: number): boolean {
  return Number.isFinite(alertPct) && alertPct >= 0 && alertPct <= 100
}

export interface PolicyFormFields {
  rpm: number
  tpm: number
  rph: number
  rpd: number
  concurrency: number
  tokenQuota: number
  contextLimit: number
  queueTimeoutMs: number
  expiresLocal: string
  metadata: string
  name: string
  planId: string
  limitMicros: number
  limitTokens: number
  budgetPeriod: string
  alertPct: number
  hardCutoff: boolean
  tempBudgetIncreaseMicros: number
  tempBudgetExpiryLocal: string
  maxBudgetPerSession: number
  maxIterations: number
  requireSessionID: boolean
}

export function buildApiKeyPolicy(fields: PolicyFormFields): APIKeyPolicy {
  return {
    rateLimitRpm: nonNegative(fields.rpm),
    rateLimitRph: nonNegative(fields.rph),
    rateLimitRpd: nonNegative(fields.rpd),
    rateLimitTpm: nonNegative(fields.tpm),
    rateLimitConcurrency: nonNegative(fields.concurrency),
    tokenQuota: fields.tokenQuota,
    contextLimit: fields.contextLimit,
    queueTimeoutMs: nonNegative(fields.queueTimeoutMs),
    expiresAt: toRFC3339(fields.expiresLocal),
    metadata: fields.metadata,
    name: fields.name.trim(),
    // The plan is written only when one is selected: an empty string is a
    // deliberate detach, and the server refuses an id that does not exist
    // rather than storing a dangling one.
    planId: fields.planId,
    // Per-period budget. Always sending the cost as an explicit number
    // matters: the server treats an omitted limitMicros as "keep stored
    // value", so 0 is the only way to clear a cost limit.
    limitMicros: fields.limitMicros,
    limitTokens: fields.limitTokens,
    budgetPeriod: fields.budgetPeriod,
    alertPct: fields.alertPct,
    hardCutoff: fields.hardCutoff,
    // Temp raise always sent explicit (0/empty clears), replace never stacks.
    tempBudgetIncreaseMicros: fields.tempBudgetIncreaseMicros,
    tempBudgetExpiry: toRFC3339(fields.tempBudgetExpiryLocal),
    // Session caps always sent explicit (0/false clears).
    maxBudgetPerSession: fields.maxBudgetPerSession,
    maxIterations: nonNegative(fields.maxIterations),
    requireSessionID: fields.requireSessionID,
  }
}

// Micros to dollars, two decimals, the same shape PlansView uses.
export function fmtMicros(micros: number): string {
  return `$${(micros / 1_000_000).toFixed(2)}`
}

// formatTokenAmount writes 0 as "", which would render "Spent  of ..."; the
// fallback keeps a zero axis legible.
export function fmtTokens(tokens: number): string {
  return formatTokenAmount(tokens) || '0'
}

// Status chip colours reuse the Badge palette: success / warning / danger.
export const BUDGET_STATUS_LABEL: Record<ApiKeyBudget['status'], string> = {
  ok: 'OK',
  approaching: 'Approaching',
  exhausted: 'Exhausted',
}
export const BUDGET_STATUS_CLASSES: Record<ApiKeyBudget['status'], string> = {
  ok: 'bg-success/10 text-success border border-success/25',
  approaching: 'bg-warning/10 text-warning border border-warning/25',
  exhausted: 'bg-danger/10 text-danger border border-danger/25',
}

// --- Loaders ---------------------------------------------------------------
// Thin reads for the modal's open/picker fetches. State transitions and the
// error banner stay in the modal; these only shape the wire answers.

export async function fetchAllowlist(keyId: string): Promise<string[]> {
  const res = await api.getApiKeyModels(keyId)
  return res.models ?? []
}

export function allowlistLoadError(err: unknown): string {
  return `Could not load the model allowlist: ${err instanceof Error ? err.message : String(err)}. Saving the policy will not change the allowlist — press Reload first.`
}

// The picker lists what the gateway publishes: provider nodes, their
// connections, and combos. Each source catches on its own: one failing
// request must not leave the picker empty, which would read as "this
// gateway publishes nothing".
export async function fetchPickerSources(): Promise<{
  nodes: ProviderNode[]
  connections: ProviderConnection[]
  combos: Combo[]
}> {
  const [nodes, connections, combos] = await Promise.all([
    api.getProviderNodes().catch(() => [] as ProviderNode[]),
    api.getConnections().catch(() => [] as ProviderConnection[]),
    api.getCombos().catch(() => [] as Combo[]),
  ])
  return { nodes, connections, combos }
}

export async function fetchPlans(): Promise<Plan[]> {
  try {
    const res = await api.getPlans()
    return res.plans ?? []
  } catch {
    return []
  }
}

export async function fetchKeyBudget(keyId: string): Promise<ApiKeyBudget> {
  return api.getKeyBudget(keyId)
}
