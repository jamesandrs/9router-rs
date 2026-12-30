// oh-my-pi (omp) setup guide builder, shared by the CLI
// tools catalog and the Endpoint page card. Pure: the
// caller passes the dashboard origin and whether an API
// key exists; the builder never sees (and never embeds)
// a real key — the keyed variant names the
// NINEROUTER_API_KEY environment variable, which omp
// resolves at runtime, and the no-key variant uses
// `auth: none` for instances with auth off.
//
// Shape per docs/OMP.md: discovery
// (openai-models-list) reads {baseUrl}/models, so there
// is deliberately NO static models list — every
// connected provider/combo appears with its prefixed id
// (oc/…, kr/…, cf/@cf/…, ollama-local/<name>:<tag>).
// `api` + `authHeader: true` are required for the key
// to reach discovery. baseUrl is loopback with the
// dashboard origin's port: omp runs on this machine,
// even when the dashboard was opened via a tunnel name.

export const OMP_API_KEY_ENV = 'NINEROUTER_API_KEY'
export const OMP_MODELS_YML_PATH = '~/.omp/agent/models.yml'
const DEFAULT_PORT = '20128'

export interface OmpGuide {
  /** Loopback base URL omp should call, ending in /v1. */
  baseUrl: string
  /** models.yml content (providers: 9router: …). */
  yaml: string
  /** Shell line exporting the key env var, keyed variant only. */
  exportLine: string | null
  /** Ordered human instructions (intro, yaml, …). */
  instructions: string[]
}

/** Loopback base URL from the dashboard origin's port. */
export function ompBaseUrl(origin: string): string {
  let port = ''
  try {
    port = new URL(origin).port
  } catch {
    port = /:(\d+)(?:\/|$)/.exec(origin)?.[1] ?? ''
  }
  return `http://127.0.0.1:${port || DEFAULT_PORT}/v1`
}

export function buildOmpGuide(input: { origin: string; hasApiKey: boolean }): OmpGuide {
  const baseUrl = ompBaseUrl(input.origin)
  const authLines = input.hasApiKey ? [`    apiKey: ${OMP_API_KEY_ENV}`] : ['    auth: none']
  const yaml = [
    'providers:',
    '  9router:',
    `    baseUrl: ${baseUrl}`,
    ...authLines,
    '    api: openai-completions',
    '    authHeader: true',
    '    discovery:',
    '      type: openai-models-list',
  ].join('\n')
  const exportLine = input.hasApiKey ? `export ${OMP_API_KEY_ENV}=<your-9router-api-key>` : null
  const instructions = [
    `Add a 9router-rs provider to ${OMP_MODELS_YML_PATH} (profiles live in ~/.omp/profiles/<name>/agent/):`,
    yaml,
    input.hasApiKey
      ? `Set the key in your shell (never paste the real key into models.yml): ${exportLine}`
      : 'No API key exists on this instance, so auth is off and `auth: none` discovers without a key. If you create a key later, switch to the apiKey variant and export it.',
    `No static models list: discovery reads ${baseUrl}/models, so every connected provider and combo appears with its prefixed id (oc/…, kr/…, cf/@cf/…, ollama-local/<name>:<tag>). authHeader: true is required for the key to reach discovery.`,
    `Run 'omp models refresh 9router' after changing the config or adding a provider/combo — a failed discovery caches an empty catalog. Then 'omp', and /model to select.`,
    input.hasApiKey
      ? `Verify outside omp first: curl -H "Authorization: Bearer $${OMP_API_KEY_ENV}" ${baseUrl}/models must return 200 with a non-empty data array.`
      : `Verify outside omp first: curl ${baseUrl}/models must return 200 with a non-empty data array.`,
  ]
  return { baseUrl, yaml, exportLine, instructions }
}
