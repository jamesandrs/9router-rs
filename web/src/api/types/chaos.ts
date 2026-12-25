// Chaos Mode (OmniRoute parity): fan one task out to the selected providers
// and compare the answers.
export interface ChaosProviderOverride {
  providerId: string
  modelId?: string
  enabled?: boolean
}

export interface ChaosConfig {
  enabled: boolean
  defaultMode: 'parallel' | 'collaborative'
  providerOverrides: ChaosProviderOverride[]
  systemPrompt?: string
  timeoutMs: number
  maxTokens: number
}

export interface ChaosRunInput {
  task: string
  providers?: string[]
  mode?: 'parallel' | 'collaborative'
  systemPrompt?: string
  maxTokens?: number
}

export interface ChaosModelResult {
  providerId: string
  providerName: string
  modelId: string
  status: 'success' | 'error' | 'skipped'
  content: string | null
  error?: string
  durationMs: number
}

export interface ChaosRunResult {
  task: string
  mode: 'parallel' | 'collaborative'
  startedAt: string
  totalProviders: number
  totalResults: number
  models: ChaosModelResult[]
  summary?: string
}
