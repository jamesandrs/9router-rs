// One MiniMax Code account's last daily check-in outcome, as the background
// loop records it. Mirrors internal/minimaxcheckin.Result.
export interface MiniMaxCheckinResult {
  outcome: 'claimed' | 'done' | 'inactive' | 'ineligible' | 'failed'
  credit: number
  streak: number
  message?: string
  provider: string
  account: string
  accountId: string
  checkedAt: string
}

// One AutoClaw account's last daily sign-in outcome. Mirrors
// internal/autoclawcheckin.Result. AutoClaw has no background loop: this is
// recorded only when the operator presses Claim in the Quota Tracker.
export interface AutoClawCheckinResult {
  outcome: 'claimed' | 'done' | 'inactive' | 'ineligible' | 'failed'
  credit: number
  message?: string
  provider: string
  account: string
  accountId: string
  checkedAt: string
}
