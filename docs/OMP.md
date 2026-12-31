# oh-my-pi (omp) discovery

9router-rs serves every connected provider's models from
`GET /v1/models` (OpenAI list shape: `object: "list"`,
`data[].id/owned_by/context_length/max_completion_tokens`,
plus `name`, `supported_endpoint_types`, reasoning ladder,
and modalities for discovery clients). omp does not
auto-discover a custom endpoint: declare it in
`~/.omp/agent/models.yml` with a discovery type.

```yaml
providers:
  9router:
    baseUrl: http://127.0.0.1:20128/v1
    apiKey: NINEROUTER_API_KEY # env var name (export it; never paste the key here)
    api: openai-completions
    authHeader: true # sends Authorization: Bearer <key>
    discovery:
      type: openai-models-list # reads {baseUrl}/models
```

Notes:

- `baseUrl` must end in `/v1`: chat posts to
  `{baseUrl}/chat/completions`, and `openai-models-list`
  reads `{baseUrl}/v1/models` without doubling `/v1`.
- `api` is required whenever `discovery` is set, and
  `authHeader: true` is required for the key to reach
  discovery. Without it, a key-protected 9router-rs
  answers `401` and omp shows no models.
- `apiKey` is first treated as an environment variable
  name; if unset, the literal string is sent as the
  token, which also fails auth. Export it
  (`export NINEROUTER_API_KEY=<your-9router-api-key>`,
  key from the dashboard Keys tab) rather than pasting
  the literal key into `models.yml`. The Endpoint page
  and the CLI tools catalog generate this snippet
  (copy/download) with your dashboard port.
- If no API keys exist in 9router-rs, auth is off and
  `auth: none` (no `apiKey`) also discovers; the
  generated snippet switches to that variant.
- `discovery.type: proxy` works too: rows advertise
  `supported_endpoint_types: ["openai", "anthropic"]`,
  so omp routes via `/v1/chat/completions`.
- Published ids carry the provider prefix: Zen models
  are `oc/<bare>`, Kilo models `kc/<bare>` (so omp
  shows `9router/oc/hy4-flash`, not `9router/hy4-flash`),
  Kiro `kr/<bare>`, AntigravityCLI `agy/<bare>` (legacy `ag/` still routes),
  Cloudflare `cf/@cf/<vendor>/<model>`, GLM
  `glm/<bare>`, Ollama Cloud `ollama/<name>:<tag>`,
  Ollama Local `ollama-local/<name>:<tag>` (keyless,
  locked loopback `127.0.0.1:11434`, login + opt-in),
  custom
  nodes `{prefix}/<bare>`, and combos `combo/<name>`
  with the same discovery fields as model rows
  (reasoning, architecture modalities, limits,
  thinking ladder; caps/limits from the narrowest
  combo leaf).
- After changing the config, force a refresh
  (`omp models refresh 9router`): a failed discovery can
  cache an empty catalog in omp's `models.db`. Refresh
  the same way after adding a combo or a provider
  connection, or omp keeps the stale catalog without
  the new combo/models.
- Verify outside omp first:
  `curl -H "Authorization: Bearer <key>" http://127.0.0.1:20128/v1/models`
  must return `200` with a non-empty `data` array.
