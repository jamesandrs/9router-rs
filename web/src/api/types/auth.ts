export interface RequireLoginResponse {
  requireLogin: boolean
  tunnelDashboardAccess?: boolean
  tunnelUrl?: string
  tailscaleUrl?: string
  hasPassword?: boolean
  authMode?: string
  authenticated?: boolean
}

export interface LoginResponse {
  success: boolean
  mustChangePassword?: boolean
  error?: string
  retryAfter?: number
  resetHint?: string
  remainingBeforeLock?: number
  /** Set when the password verified but the TOTP second factor rejected the code. */
  totpRequired?: boolean
}

// TOTP second factor for dashboard login (issue #2663).
export interface TotpStatus {
  enabled: boolean
  backupCodesRemaining: number
  hasPendingSetup: boolean
}

export interface TotpSetupResponse {
  secret: string
  otpauthUrl: string
  backupCodes: string[]
}

export interface TotpActionResult {
  success: boolean
  enabled?: boolean
  error?: string
  setup?: TotpSetupResponse
}
