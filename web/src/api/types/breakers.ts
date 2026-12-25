/** One provider/model pair's circuit breaker snapshot. */
export interface ModelBreakerStatus {
  /** `closed` serves normally; `cooling` sits out a cooldown; `disabled` needs a reset. */
  state: 'closed' | 'cooling' | 'disabled'
  provider: string
  model: string
  /** Consecutive model-scoped failures since the last success. */
  failures: number
  /** Cooldown cycles already served, which is what makes the next one longer. */
  cooldowns: number
  /** Milliseconds until the pair is probed again. 0 when there is no timer. */
  retryAfterMs: number
}

/** The panel response: held-back pairs ordered first by the backend. */
export interface ModelBreakerStatusResponse {
  models: ModelBreakerStatus[]
}
