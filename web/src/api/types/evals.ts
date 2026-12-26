// Evals API shapes (G5 server, G6 UI). Mirrors
// crates/router-server/src/{evals,routes/evals}.rs: builtin
// suites ship embedded and are never persisted, custom suites
// and runs live in evals.sqlite3.

export type EvalStrategy = 'exact' | 'contains' | 'regex' | 'custom'

export interface EvalMessage {
  role: string
  content: string
}

export interface EvalCase {
  id: string
  name: string
  /** Per-case model; empty/absent falls back at run time. */
  model?: string
  input: { messages: EvalMessage[]; max_tokens?: number }
  expected: { strategy: EvalStrategy; value: string }
  tags?: string[]
}

export interface EvalSuite {
  id: string
  name: string
  description?: string
  /** 'builtin' suites are read-only; 'custom' suites are CRUD. */
  source: string
  cases: EvalCase[]
  caseCount: number
  createdAt?: string
  updatedAt?: string
}

export interface EvalCaseResult {
  caseId: string
  caseName: string
  passed: boolean
  durationMs: number
  actualSnippet: string
  error?: string
}

export interface EvalRun {
  id: string
  suiteId: string
  suiteName: string
  targetType: string
  targetId?: string
  targetLabel: string
  apiKeyId?: string
  passRate: number
  total: number
  passed: number
  failed: number
  avgLatencyMs: number
  results: EvalCaseResult[]
  createdAt: string
  summary?: { total: number; passed: number; failed: number; passRate: number }
}

export interface EvalsIndex {
  suites: EvalSuite[]
  recentRuns: EvalRun[]
}

export interface EvalRunRequest {
  suiteId: string
  target: { type: 'suite-default' | 'model' | 'combo'; id?: string }
  apiKeyId?: string
}
