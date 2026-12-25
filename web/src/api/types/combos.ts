export interface Combo {
  id: string
  name: string
  kind: string | null
  models: string // JSON array string
  strategy: string
  createdAt: string
  updatedAt: string
  /** Raw JSON of the combo's smart rules. Absent means the combo has none. */
  matchRules?: string
  /** Combo-specific system prompt; unset falls back to the global custom prompt. */
  customPrompt?: string
  /** Derived server-side: the members the rules currently own. */
  autoMembers?: string[]
}

/** One smart-select rule: a pattern plus the membership it currently owns. */
export interface SmartRule {
  id: string
  pattern: string
  mode: 'glob' | 'keyword' | 'regex'
  effect: 'include' | 'exclude'
  enabled: boolean
  /** 0 means unlimited. */
  maxMembers: number
  allKinds: boolean
  resolved?: string[]
  excluded?: string[]
}

/** What one rule would contribute, as the preview endpoint reports it. */
export interface SmartRulePreview {
  id: string
  matched: number
  applied: number
  capped: boolean
}

/** The dry run of a rule list against the live model set. */
export interface ComboRulesPreview {
  combo: string
  candidates: number
  models: string[]
  added: string[]
  removed: string[]
  rules: SmartRulePreview[]
}
