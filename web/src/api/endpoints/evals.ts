import type { EvalRun, EvalRunRequest, EvalSuite, EvalsIndex } from '../types'
import { request } from '../runtime'

const evalsEndpoints = {
  // Evals: builtin + custom suites, recent runs, sequential runner.
  getEvals: () => request<EvalsIndex>('/api/evals'),
  saveEvalSuite: (suite: Partial<EvalSuite>) =>
    request<EvalSuite>('/api/evals/suites', {
      method: 'POST',
      body: JSON.stringify(suite),
    }),
  deleteEvalSuite: (id: string) =>
    request<{ deleted: boolean }>(`/api/evals/suites/${encodeURIComponent(id)}`, {
      method: 'DELETE',
    }),
  runEvalSuite: (run: EvalRunRequest) =>
    request<EvalRun>('/api/evals/run', {
      method: 'POST',
      body: JSON.stringify(run),
    }),
}

export default evalsEndpoints
