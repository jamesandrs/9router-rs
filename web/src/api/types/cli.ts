// --- CLI Tools Configuration (Claude Code, Codex, OpenCode, Droid, Crush, Kilo, Cline, Pi, OMP) ---
export interface CliToolSettingsResponse {
  tool: string
  installed: boolean
  has9Router?: boolean
  files?: Array<{ path: string; format: string; purpose: string }>
  plan?: Array<{
    path: string
    purpose: string
    removeFile?: boolean
    edits?: Array<{ keyPath: string[] }>
  }>
  currentConfig?: {
    baseUrl?: string
    apiKey?: string
    hasApiKey?: boolean
    model?: string
    tiers?: Record<string, string>
    autoCompactWindow?: string | number
    compactModel?: string
  }
  message?: string
}

export interface CliToolSettingsApplyPayload {
  baseUrl: string
  apiKey?: string
  model?: string
  models?: unknown[]
  tiers?: Record<string, string>
  autoCompactWindow?: string
  /** Claude-only: the model its conversation-compaction turns are served by. Empty removes the override. */
  compactModel?: string
}

export interface CliToolSettingsApplyResponse {
  success: boolean
  tool: string
  changed: boolean
  backups?: string[]
  message?: string
}
