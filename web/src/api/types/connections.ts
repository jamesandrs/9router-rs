// Typed API client for 9router-rs Native Dashboard

export interface ProviderConnection {
  id: string
  provider: string
  authType: string
  name: string | null
  email: string | null
  priority: number | null
  isActive: number // 1 or 0
  data: string // JSON string
  createdAt: string
  updatedAt: string
  /** The connection's own default model (data JSON `defaultModel`). */
  defaultModel?: string
  /** Masked hint of the stored credential; the raw secret is never listed. */
  apiKeyMasked?: string
  testStatus?: string | null
  lastError?: string | null
  lastErrorModel?: string | null
  lastErrorSource?: 'chat' | null
  displayName?: string | null
  assignedModel?: string | null
  mediaEnabled?: boolean
  isMediaActive?: boolean
  disabledKinds?: string[]
  /** Operator flag: keep serving while the account-scoped rate-limit cooldown is active. */
  ignoreRateLimit?: boolean
  providerSpecificData?: {
    assignedModel?: string | null
    disabledKinds?: string[]
    mediaEnabled?: boolean
    isMediaActive?: boolean
    [key: string]: unknown
  }
}
