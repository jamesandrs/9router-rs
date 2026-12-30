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

