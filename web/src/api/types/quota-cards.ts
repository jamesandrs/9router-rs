/**
 * AutoClaw desktop-agent credits (Zai account points), served from the local
 * snapshot the collector writes — see GET /api/usage/autoclaw-credits.
 */
export interface AutoClawCredits {
  total: number
  rewardPoints?: number | null
  ledger: Array<{ description: string; date: string; amount: number }>
  capturedAt: string
  source: string
}

// GLM Reset Cards (Z.ai international). Mirrors the Go GLMResetCard and
// GLMResetCardsResponse types.
export interface GLMResetCard {
  recordId: string
  type: 'FIVE_HOUR' | 'WEEK'
  expiresAt: string // RFC3339 UTC
}

export interface GLMResetCardsResponse {
  availableCount: number
  cards: GLMResetCard[]
  error?: string
}

export interface GLMResetCardRedeemResponse {
  reset: boolean
  alreadyUsed?: boolean
  uncertain?: boolean
  code: string
  message: string
  recordId: string
  type: string
  requestId: string
  error?: string
}

// ZCode claimable plan campaign (e.g. Weekend Build). Mirrors the Go
// zcodeClaimablePlan and zcodeClaimResult types.
export interface ZcodeClaimablePlan {
  planId: string
  name: string
  description?: string
  priority: number
  totalTokens: number
  allowanceDay?: number
  period?: string
}

export interface ZcodeClaimableResponse {
  connectionId: string
  plans: ZcodeClaimablePlan[]
}

export interface ZcodeClaimResponse {
  claimed: boolean
  planId: string
  code: number
  message?: string
}
