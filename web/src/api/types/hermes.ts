// --- Hermes per-profile configuration (upstream decolua/9router#4660) ---

/** One Hermes profile as reported by `GET /api/cli-tools/hermes-profiles`. */
export interface HermesProfile {
  name: string
  dir: string
  isDefault: boolean
  displayName: string | null
  command: string
  alias: string | null
  model: string | null
  baseUrl: string | null
  has9Router: boolean
}

export interface HermesProfilesResponse {
  profiles: HermesProfile[]
}

/** The top-level `model:` block of `~/.hermes/config.yaml`. */
export interface HermesModelBlock {
  default: string
  provider: string
  base_url: string
  api_key: string
}

/** The top-level `delegation:` block. */
export interface HermesDelegationBlock {
  model: string
  provider: string
  base_url: string
}

/** One entry of the `auxiliary:` map, keyed by role id. */
export interface HermesAuxRole {
  model: string
  provider: string
  base_url: string
}

export interface HermesSettings {
  model: HermesModelBlock | null
  delegation: HermesDelegationBlock | null
  auxiliary: Record<string, HermesAuxRole>
}

export interface HermesSettingsResponse {
  installed: boolean
  profile?: { name: string; dir: string; isDefault: boolean }
  settings: HermesSettings | null
  has9Router?: boolean
  configPath?: string
  message?: string
}

/** One `{ role, model }` pair in an apply payload. `default` is the main block. */
export interface HermesSelection {
  role: string
  model: string
}

export interface HermesApplyPayload {
  profile?: string
  baseUrl: string
  apiKey?: string | null
  model?: string
  selections?: HermesSelection[]
  applyToAll?: boolean
}

export interface HermesApplyResult {
  profile: string
  status: 'updated' | 'skipped' | 'failed'
  reason?: string
}

export interface HermesApplyResponse {
  success: boolean
  bulk?: boolean
  results?: HermesApplyResult[]
  updated?: number
  skipped?: number
  message?: string
  error?: string
  profile?: { name: string; dir: string; isDefault: boolean }
  configPath?: string
}

export interface HermesResetResponse {
  success: boolean
  profile?: string
  removed?: { model: boolean; delegation: boolean; auxiliary: string[] }
  kept?: string[]
  message?: string
  error?: string
}
