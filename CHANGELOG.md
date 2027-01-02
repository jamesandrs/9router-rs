# Changelog

<!-- User-facing net effect only, one section per release.
     Roll "## Unreleased" to "## X.Y.Z — YYYY-MM-DD" before
     tagging; the release workflow extracts that section
     (heading must start with "## " + the version) as the
     release notes. Development diary belongs in git history. -->

## Unreleased

First release. 9router-rs is a Rust rewrite of
[9Router](https://github.com/decolua/9router): one
OpenAI/Anthropic-compatible endpoint in front of free and paid
model providers, with an embedded dashboard, for coding tools.

### Added

- **OVHcloud/Warp/stop/mobile fixes:** OVHcloud key
  check surfaces the upstream remedy message (fresh-key
  403 authorize URL) instead of a bare label; model sync
  keeps the seeded catalogue on pre-dial failure and
  retries a rejected keyed listing anonymously, and the
  provider page renders the synced list once (no Custom
  Providers duplicate). Warp status is read-only (never
  triggers a generation build), settings/Warp saves time
  out instead of hanging, and `stop` escalates
  SIGTERM→SIGKILL itself after identity re-check. CLI
  Tools dialog fits 360px (bounded height, internal
  scroll, shrinkable tier/manual fields). WorkBuddy is
  the only Buddy lane (CodeBuddy Intl/CN removed, stored
  rows/aliases heal, never dial); WorkBuddy synced
  models render, persist across restart, and ignore a
  stored free-only mode.

- **Warp wedge recovery, log truth, effort preservation:**
  Warp initial-build/rotation/fresh/prewarm slot marks are
  RAII-released and stale-stolen, every tunnel rebuild leg
  is time-bounded, a dead active tunnel rebuilds instead
  of serving 502s forever, and rotation/producer panics
  are caught fail-closed with persist/log intact. A
  post-200 provider error frame, a buffered error body, or
  a post-record translation 502 now logs as the error the
  client got (never 200/ok); a completed tool stream
  (valid `finish_reason`, then a provider error chunk —
  DeepSeek shape, including nameless index-only tool
  deltas repaired with synthesized id/name) completes
  with `[DONE]`, never a 502. Effort `max`/`xhigh`
  survives Anthropic-compatible, MiniMax (M4 verbatim,
  others thinking budget), Kiro, Qoder, Buddy, and custom
  passthrough lanes; Gemini/Antigravity clamp honestly to
  their `high` cap.

- **Smart rotation stays in-request:** every
  Warp-selected lane (Zen/Kilo, custom/builtin API-key
  incl. TokenHarbor/Gemini, Kiro/Antigravity inference)
  keeps rotating and retrying inside the same
  client request on quota/transient 429 (including
  `x-should-retry: false` quota and "try again" wording),
  IP-flag 403, upstream 5xx, and network/SOCKS failures
  (dead tunnel / Host unreachable rebuilds another egress
  within the same claimed hop) until success or the
  hop/deadline budget; the client never resends to trigger
  the next rotation. Non-retryable 4xx and policy/shape
  refusals still surface. Warp state persist/reload and
  settings-save persist run on blocking threads outside
  the supervisor lock, and Warp panel building polls are
  read-only and bounded, so rotation/save no longer stall
  the dashboard; disable-fallback stops cross-provider/model
  fallback only — Warp egress rotation (same model) always runs; burnt egresses replenish on their original expiry (re-burns never extend), and a clean rotated egress is never lane-parked. Custom-provider chat streams are normalized:
  missing `finish_reason` terminal synthesized
  (`tool_calls` when tool deltas arrived), DeepSeek
  tool-delta quirks repaired (missing index/type,
  object arguments, singular `tool_call`), malformed
  frames dropped, upstream mid-stream errors surfaced
  without a fake finish.

- **OVHcloud AI lane:** `ovh/<model>` models
  (seeded catalogue, live model sync, direct only —
  never Warp or a relay, 429 rate-limit parking).
  Connect from the Free providers list with an
  optional API key: a set key is sealed, sent as
  Bearer, and multiple keyed connections fail over
  in priority order; no key connects anonymous.
  Sync offers all models / free only: the anonymous
  listing is the free set, a keyed listing merges in
  paid keyed-only models.

- **WorkBuddy lane:** WorkBuddy (`wb/`, device
  sign-in, account-discovered models from the
  account's `/v3/config` catalogue) with
  same-provider account failover. CodeBuddy CN/Intl
  are not offered; stored CodeBuddy refs are pruned
  on load and never dialed. No daily check-in.

- **CLI Tools connect commands:** `9router-rs connect
  --<tool>` for Claude Code (`--claude-code --haiku/--sonnet/
  --opus/--fable` tier pins), Codex (`--model`,
  `--subagent-model`), OpenCode (`--model`, `--small-model`,
  `--explorer-model`), Droid, Crush, Kilo, Cline (`--model`,
  `--plan-model`), Pi (repeatable `--model`), and omp
  (discovery, optional `--default-model`/`--smol-model`/
  `--slow-model` role pins). Each writes/merges the tool's
  real config preserving existing settings, idempotently,
  with `--dry-run` preview. The CLI Tools page shows the
  exact command with a per-slot model picker sourced from
  live `/v1/models`, declares model discovery per tool, and
  the manual snippet reflects the same picks; the omp guide
  moved there from the Endpoint page. Request Logs gains
  Warnings and Errors + Warnings filters.

- **Fast, honest startup:** the server binds before loading
  state, the pricing catalog cache parses on a background
  thread (static fallback until it swaps in), activity boot
  scans history once with no startup `quick_check`, and
  `start --bg` claims started only once `/health` answers
  (failure kills the child and prints the log tail).
  Disabled accounts get their own Disabled tab/badge and
  leave Active counts, quota fetches, and test sweeps;
  synced custom models drop the duplicate trash button
  (eye disable is the exclusion). Qoder code 110/112
  billing envelopes surface as a clear quota/plan error
  with the pricing link, not raw nested JSON.


- **Remaining-checklist slice:** Zen identity pool wired
  env-gated with conversation-root affinity, Kilo replay
  automatic once a replay model is configured (task and
  machine ids rotate per hop), provider capture records
  dial URL with secret headers masked, Kiro usage derived
  from context-usage percentage (labelled estimated),
  service-worker dist check moved out of the unit suite
  (`bun run check:sw`).

- **Qoder chat works:** Qoder / Qoder CN / Qoder Team models
  now answer chat and model test instead of
  `502 custom provider qoder is not configured` (the lane was
  missing and requests fell through to the custom-node path).

- **Warp countdown truth + rotation hardening.**
  Cooldown rows now name provider, model, parked
  (exact upstream reset) vs cooling (nominal window),
  reason, and requests served per quota unit. The
  burnt ledger merges across processes under lock,
  concurrent 429 legs single-flight one rotation
  (burn never lands on the fresh egress), pacing and
  backoff are jittered, and proactive rotation is
  opt-in (default: keep a working egress until 429).
  429/403 triage reads structured error codes on
  Zen, Kilo, and custom lanes; Zen burned sessions
  persist with reset parking and identity-bound
  TLS variant/UA (epoch-only, count no longer churns
  shape). Request-log legs carry masked dispatch
  egress key/epoch/reset; transient and rotation
  pacing jitter per leg. Kilo replay is a config
  knob (`warp.kiloReplay`/`kiloReplayModel`,
  default off). Lane park: 8 burnt units + rotation
  within 120s parks sibling churn. Unknown-epoch
  legs never burn; Kilo replay keeps the caller
  task id; served map prunes/caps; fresh-slot
  builds claim their slot; transient overload
  surfaces after 8 structured-code retries;
  state lock carries PID (dead-owner steal only);
  quota windows break down per model with a masked
  quota-unit inventory; `?probe=0` status is
  side-effect-free; active egress IP is masked
  like the ledger; Zen hops record narrative legs.

- **Caveman v5.1.0 exact:** Token Saver modes are now
  Caveman / Ultracave / Megacave with the upstream
  [JuliusBrussee/caveman](https://github.com/JuliusBrussee/caveman)
  v5.1.0 skill prompts embedded verbatim builtin (no
  external runtime); legacy lite/full/ultra/wenyan*
  settings resolve to the new modes.

- **Mr.Clean plugin** (Token Saver, default off):
  [rawwff/mr-clean](https://github.com/rawwff/mr-clean)
  lean Clean Code core injected on coding requests only
  (non-coding turns inject nothing); the GoF catalog and
  review checklist append only on explicit design-pattern
  or code-review asks. Unmeasured style prompt, no savings
  counted.

- **Request Logs: Warp marker + full in/out.** Rows and
  attempt legs that egressed through Warp carry a Warp chip
  (search `warp` filters to them; pending rows stay unmarked
  until the dial is known). The detail Pipeline now records
  all four payloads — client request/response and the exact
  provider request (body + redacted headers) and provider
  response for every lane (Zen, Kilo, custom, Kiro,
  Antigravity, MiniMax, media) — up to 1 MiB each instead of
  32 KiB, so agent-sized prompts are no longer truncated;
  retention (max 1000 detail rows) still bounds the total.

- **Sidebar categories by task:** Gateway (Endpoint & Keys,
  Providers, Models, Combos), Monitoring (Usage, Quotas,
  Request Logs, Console Logs), Tools (Playground, Token Saver,
  Evals), System (Security, Circuit Breakers, Settings).
  Shorter consistent names; the command palette still matches
  the former names (Quota Tracker, Combo & Vision Adapter,
  Model Breakers) and shows each entry's category.

- **Qoder + MiniMax Code daily check-in** loops (30-minute,
  Settings toggles) claim per stored account with ledgers
  and check-in-now routes; **MiniMax Code / Global**
  provider: device OAuth, static models, Anthropic chat
  lane, signed usage credits. Sites never share credentials.

- **Transport resilience (all providers):** a pre-response
  connect failure (DNS/TCP/TLS/proxy, e.g. OpenCode Zen
  `client error (Connect)`) redials the identical request on
  a fresh connection before surfacing or falling over to
  another model (Warp lanes rotate egress instead); the
  error names the failure kind, and Zen surfaces the full
  cause chain. Live streams are no longer cut by a 120s
  total timeout mid-generation, thinking pauses get a 180s
  upstream-idle bound with client keepalives, and a stream
  that ends without `[DONE]`/finish records
  `stream_truncated` instead of ok. MiniMax chat gets the
  standard 120s buffered bound (was 20s) and a mid-body cut
  is a named 502, never a silently truncated reply.

- **Disable Fallback** stops fallback across providers
  and models only: stored first combo model (no
  round-robin/smart/fusion ordering), one host/endpoint,
  no Warp rotation, no Zen identity rotation. Keys and
  accounts inside the same provider still fail over in
  priority order (custom/API-key, Kiro, Antigravity,
  Qoder, MiniMax), including streaming requests.
  Dead routing controls (connection fallback strategy,
  force fallback, combo member attempt cap) are removed;
  request logs cap at a hard maximum of 1000 detail records
  (`maxRequestRecords` 1–1000; 0/over-max heals to 1000, the
  usage ledger is never auto-pruned, Off records nothing)
  with pause/new-rows and confirmed Clean; compression
  analytics lists the latest 20 requests newest-first with
  per-filter counts and separates RTK/dedup/compact/Headroom
  savings instead of labelling everything RTK; dead Headroom
  extras toggles are removed; Request Logs shows
  running requests as pending rows, provider attempts as
  numbered legs with provider/connection/status, and refreshes
  live without blanking the table; custom models
  route by node-id spelling as well as prefix, and disabled
  models / caps overrides keyed by node id apply.
  Request Logs follows the OmniRoute layout: Live/Paused pill
  with stat badges (stored/running/ok/err/combo/keys),
  refresh-cadence picker (2/5/10/30s), provider/model/API-key
  facet filters and provider quick chips driving the server
  query, correlation-ID filter with grouped latest-per-group
  view and healed/failed group badges, sort menu, status-code
  column, decluttered row chips, shown-rows totals footer,
  and a TTFT-vs-generation timeline in the detail view.

- **Antigravity canonical naming:** provider id
  `antigravity-cli`, models as `agy/…`. Legacy
  `antigravity`/`ag/…` spellings still route and stored
  accounts, combos and model lists heal to canonical.
  Permission (403) failures surface as 403 instead of a
  misleading credential-rejected 401, and failed attempts
  that fall over to a fallback now appear in request logs.
  This is a direct Google sign-in lane, not the `agy` CLI.
  Account failover now covers quota (429) as well as auth
  (401/403) on Antigravity and Kiro, and key rejection /
  quota on custom connections: a disabled or exhausted
  first account/key no longer terminally fails a request
  another active account can serve. Limit shapes beyond
  429 advance in priority order too — 402 credits,
  quota-worded 400, and 200 error envelopes — while plain
  request-shaped 4xx stays terminal. Token Saver page
  loading forever and Usage ⇄ Request Logs navigation
  desync are fixed. A bare Antigravity 429
  (`RESOURCE_EXHAUSTED` with no quota marker — a refusal
  of the request content, e.g. a third-party agent system
  prompt, at full quota while the playground probe
  passes) now retries once on the same model/account/host
  with the system instruction folded into the first user
  turn; marked quota 429s stay terminal for account
  failover. Bare tier catalog ids (`gemini-helium`,
  `gemini-3.8-flash`, …) map to their served wire ids,
  and free-tier quota no longer invents 100% per-model
  rows from the model listing.

- **Free lanes, zero config:** OpenCode Zen (`oc/…`) and Kilo
  Code (`kc/…`) with live catalogs, the Bun-exact TLS
  fingerprint the Zen gate checks, ordered-JSON request
  shaping, and incremental SSE streaming. Zen/Kilo free quota
  is a per-IP 5-hour window scoped per provider; on 429 the
  router rotates (identity, then Warp egress when enabled)
  until a request succeeds, within a bounded budget.
- **API-key providers:** OpenAI, Anthropic, OpenRouter,
  Google Gemini, TokenHarbor,
  Cloudflare Workers AI (`cf/@cf/…`, per-connection Account ID
  on a locked Cloudflare template, model sync publishing
  free-allocation rows as free and other text models as paid
  (free/all sync toggle), 10,000 Neurons/day
  notice), GLM Coding Plan (`glm/…` on Z.ai's official coding
  endpoint), Ollama Cloud (`ollama/…`), and Ollama Local
  (`ollama-local/…`, keyless, locked to
  `http://127.0.0.1:11434/v1`, explicit private-networking
  opt-in with dashboard login on), plus custom
  OpenAI/Anthropic-compatible provider nodes with
  per-connection model sync union, listing caps (context,
  output, vision, thinking efforts, tools) resolved with
  manual caps winning, and validate returning model ids.
  Provider categories are ordered Free, API, OAuth.
- **OAuth providers:** Kiro (`kr/…`, device and Google/GitHub
  social login) and Antigravity (`ag/…`, one-click embedded
  client with manual override, callback and paste flows,
  project auto-recovery, tiered Gemini thinking levels), on a
  generic OAuth core (PKCE, loopback + paste). Account email
  is stored, so re-login replaces the account instead of
  duplicating it. Kiro/Antigravity carry a default-off terms
  acknowledgement, as do the generic PKCE providers
  (Claude/Codex/xAI/GitLab), whose stored connections now
  refresh single-flight with backoff, backfill email, and
  keep Codex account claims sealed. The Endpoint page carries
  a copy/download oh-my-pi discovery snippet (env-var key,
  never embedded).
- **Compatible APIs:** OpenAI chat completions, Responses
  (plus alias), and Anthropic messages, streaming and
  non-streaming, with tool/thinking/media history repair;
  embeddings, rerank, moderations, image generations/edits,
  text-to-speech, and speech-to-text. `GET /v1/models`
  publishes prefixed ids with context/output limits, reasoning
  ladder (to `xhigh`/`max`), and modalities, so discovery
  clients such as oh-my-pi work out of the box
  (see `docs/OMP.md`).
- **Combos, fusion, failover:** ordered combo failover with
  same-model retry and transient-error model parking
  (including 5xx combo heads, which park instead of paying a
  full upstream attempt on every request), fusion/smart
  execution, and per-API-key governance: TPM/RPH/RPD limits,
  context limit, queue timeout, session caps, plans, and key
  templates.
- **Warp egress rotation (opt-in, default off):** an own Rust
  MASQUE implementation (no WireGuard, no Go) that rotates the
  egress IP when a free lane is quota-burnt — zero-config
  automatic mode with reset-account rotation, a quota-/64
  burnt ledger (IPv4 exact) with cooldown countdowns, prewarmed
  bench/keypool, optional Kiro/Antigravity inference lanes,
  and current egress IP/colo in Settings. The Warp pool is
  shared, so rotation escapes a burnt IP but cannot guarantee
  fresh quota; there is no region/country picker (it never
  moved egress).
- **Dashboard:** embedded Svelte UI served by the same binary
  at `/dashboard` (release binaries always bundle it; a plain
  `cargo build` without the web build serves a placeholder and
  the API is unaffected). Provider setup tutorials, quota
  tracker (supported providers only), usage analytics,
  playground with grouped model picker, per-model thinking
  options and masked headers, console log with pause/resume,
  and beginner key/sync/test guidance per provider.
- **Observability:** SQLite usage ledger and request details
  with enforced retention settings (age/count/size, dry-run
  prune), detailed request logs — correlation id shared by
  combo/fusion legs, time-to-first-token, stream chunk count,
  tokens/sec, redacted bounded client request/response
  payloads, caps/effort/thinking snapshot, redacted headers,
  upstream error — and storage status reporting.
- **Token saver:** Caveman lite/full/ultra style prompts,
  tool-output dedup and compaction, injection guard, Headroom built-in and external, and RTK tool-output compression (embedded TOML
  filter catalog and handler families, user/project filters
  with SHA-256 trust; fail-open, counts-only stats).
- **Guardrails, evals, hooks:** inbound/outbound/streaming
  PII and prompt-injection enforcement, response-schema
  validation with no remote `$ref` dial-out, secret gate,
  privacy placeholders, evals suites with runner and UI, and
  operator pre/post-call HTTP hooks.
- **Accounts and security:** client API keys with enforcement,
  dashboard login (Argon2id) with TOTP second factor
  (guessing throttled before code verification), an
  AES-256-GCM credential vault whose rotation re-wraps
  provider, OAuth, and TOTP secrets and fails closed on
  partial/corrupt sealed or plan/template state,
  generated `<data_dir>/.env`
  (mode 600) on first run, and non-loopback binds refused
  until the fresh-install default dashboard password
  (`123456`) is changed. `9router-rs auth reset-password`
  recovers local access.
- **CLI and platforms:** `serve`, `start --bg`, `stop`,
  `status`, `doctor`, `auth`, and `warp` commands; state
  defaults to `~/.9router-rs` with no env setup; legacy bansos
  config import; Docker image and compose file; release
  archives for Linux, macOS, and Windows with SHA-256
  checksums, and a cross-compiled Android/Termux arm64 binary
  with checksum and build-provenance attestation
  (see `docs/ANDROID-TERMUX.md`).
- **Pricing and caps:** synced models.dev pricing and model
  caps are the single source for the provider page, model
  settings, quota views, and `/v1/models`.

### Changed

- **Whizzler not adopted:** the v1.0.5 trial as a
  cargo replacement measured `whizzler check` at
  381s vs cargo 358s, failed on inline-asm `cmovz`,
  and requires a nightly compiler plugin against
  this repo's pinned stable toolchain; cargo +
  clippy remain the gate.

- Streaming is incremental on every lane: `stream:true`
  commits live and delivers frames as they arrive on chat,
  messages, and Responses, including combo/fusion legs,
  instead of buffering the whole body.
- Model caps, thinking effort, and quota are unified across
  providers (Zen, Kilo, Kiro, Antigravity, Gemini, TokenHarbor,
  Cloudflare, GLM, Ollama, custom) instead of Zen/Kilo-only
  fallbacks; Gemini sync merges native token limits and
  display names.
- Routine request logging is quieter: slow-request threshold
  raised, sync/attempt chatter demoted to debug, and the
  console log can be paused without losing the pending count.
- The web toolchain is plain Vite + oxlint/oxfmt + vitest with
  Bun as package manager; `web/dist` is built by CI/release
  and never committed.

### Fixed

- **Connection priority/fallback/disabled:** creates
  append at the end of their pool (UI `priority:1` no
  longer ties every row), tied legacy priorities heal
  by creation order, priority edits and reorders
  renumber the whole pool (OAuth pools span legacy +
  canonical Antigravity spellings), a key-only update
  never re-enables a disabled connection, disabled
  Zen/Kilo lanes refuse before any dial and combo
  failover advances, custom walks advance on 404
  (400 stays terminal), Antigravity/Kiro advance to
  the next account on 5xx/network errors, and
  per-provider round-robin strategy (sticky limit)
  rotates the custom/OAuth connection start offset.
- **Custom models read ctx=out (1M/1M, 256k/256k):**
  a listing echoing its context as max output no longer
  publishes it as an output cap — output unknown,
  ctx-only chip. Baked equal manual rows and pre-fix
  sync caches heal on load; import no longer bakes a
  whole-window output. Output-only listings no longer
  invent a context equal to the output, baked ctx=out
  overrides heal, and every caps surface agrees.
  Synced custom models can be deleted: removal writes a
  persistent exclusion (absent from `/v1/models`,
  survives resync), including manual rows also synced.
- **429 rotation hardening (DeepSeek audit):** burned
  Zen sessions are remembered in a bounded TTL set, so
  parallel conversations burning different sessions no
  longer forget each other; the TLS fingerprint variant
  is bound to the minted identity + egress epoch instead
  of cycling by global rotation count, and a fresh mint
  never reuses the previous variant; identity-rotation
  retries wait a jittered 100–500 ms backoff instead of
  redialing in lockstep.
- **Observability capture modes:** Full (default, every
  request), Errors + Warnings (detail rows only for
  errors and degraded successes — failover or upstream
  error; clean successes keep only their usage-ledger
  row), and Off (explicit zero-trace). A stored retired
  `errors_only` setting still heals to Full on read and
  on the next settings save.

- **Qoder quota said no bucket; MiniMax check-in
  "unavailable" showed as failed:** Qoder usage now reads
  the sash usage envelope first (dedicated SOTA/QBot
  packages are their own rows, snake_case buckets parse,
  a free account's explicit zero pool renders as
  0 credits left under a Free plan instead of "no quota
  bucket reported"), with `quota/usage` as the enterprise
  and fallback read and PAT sign-ins reading on their job
  token. MiniMax signed calls preserve the envelope code:
  Global's explicit per-account unavailability
  (1406010471) and subscribers-only refusal (1406011050,
  verified against the paid-plan read) are ineligible
  outcomes with the reason on the card, not failures, and
  no longer burn the 5xx retry budget.

- **OpenCode playground 429 died without rotating to a
  clean IP:** reactive Warp hops were capped at the old
  default 3 hops / 75s, so the 4th burnt egress surfaced
  terminal 429 (reproduced locally: hop=3, 44s, dead).
  Default is now 60 hops inside a 180s deadline and
  stored old-default `maxHops: 3`/`15` heal to 60:
  15 fast pooled hops exhausted in ~3s on device, so
  omp had to retry ~8x to wait out rotation. Reactive
  hops also no longer accept a known-burnt pooled
  egress (a near-certain repeat 429); they resample
  with pacing inside the same request instead.
  Responses-wire Zen models also never rotated: the 429
  shape check demanded the chat wire's `<env>` block,
  which the responses transform never injects.

- **Prune usage history grew the database file:**
  manual prunes (usage history, Request Log details,
  Clean) now compact after deleting (`VACUUM` +
  truncating WAL checkpoint), and Compact Database
  truncates the WAL too. A delete alone only appended
  WAL frames and freelist pages, so the on-disk total
  rose instead of shrinking; prune results report the
  database size afterwards.

- **MiniMax check-in always failed; Qoder quota read
  0/∞:** the MiniMax sign-in panel requires an IANA
  `timezone_id` (missing answered `invalid timezone_id`) —
  status/claim now send the local zone, float/string panel
  numerics parse, and the failure reason shows on the card
  instead of tooltip-only. Qoder's org bucket names its
  total `cap` (read as 0 and dropped), zeroed buckets no
  longer render as exhausted `0 / ∞`, and the year-9999
  no-expiry sentinel no longer counts down millions of
  days; no reported bucket is a named message.

- **Custom-provider caps still showed ctx=out, then every
  model "33k out":** manual rows baked by an earlier
  import carried context == max output == the listing
  context, a valid-looking pair the contradictory-snapshot
  heal did not catch; that baked pair now heals to the
  synced listing. The parser also stamped a static
  32,768 output cap on Adaption hosted ids whose listing
  declares context only — removed: output cap is listing
  truth only (omitted stays unknown, never invented),
  baked 32,768 rows heal, and pre-fix sync caches resync
  promptly on serve.

- **Usage Analytics counted errors only in Errors Only
  mode:** the mode gated the whole activity record, so
  successful requests left no ledger or rollup row. It now
  gates only the diagnostic detail row; successes still
  count in analytics, quota and per-key usage.

- **Request Logs / Usage Analytics blank on a full log
  store:** stats, log-list, rollup and startup reads loaded
  every retained row's payload stages (up to 1 MiB × 6 per
  row × 1000 rows) under the store lock, so polls took
  seconds-to-minutes, recording queued behind them, and
  the daemon could OOM. Bulk reads are now payload-free;
  payload stages load only for the one detail row opened,
  and the in-memory recent ring no longer pins payloads.

- **Warp countdown is the exact per-IP usage reset:**
  a burnt egress now stores the upstream reset from its
  own 429 (`Retry-After` / reset headers / body reset
  fields) instead of a shared day countdown. Kilo's
  anonymous per-IP quota is hourly, so Kilo burns no
  longer show a 15h+ UTC-midnight countdown (legacy
  day-stored Kilo entries heal to burn + 1h); Zen keeps
  its UTC-day reset, exact when upstream sends it.

- **Warp/Zen 429 rotation actually rotates the fingerprint:**
  the TLS variant computed on identity rotation is now
  applied on the wire (MLKEM / session-ticket ClientHello
  variants), the rotation count persists across restarts
  so UA pool + variant no longer reset to slot 0, and a
  caller OpenCode UA is no longer downgraded to the pool.
  Warp burnt egresses are scoped per model (one model's
  quota 429 no longer burns the /64 for every model), and
  429s are classified before burning: quota-shaped burns
  and hops, session/transient hops without burning,
  shape-invalid and `x-should-retry: false` surface.

- Custom-provider rate limits (Adaption "Inference rate
  limit reached for this user; retry after 60 seconds"
  on first API use while the playground worked): the
  declared output budget is clamped down to the catalog
  cap before dialing (a stale/wrong advertised cap let
  clients declare up to 1M output tokens, exceeding a
  per-user TPM window by itself), and same-model retry
  now reads a body-only "retry after N seconds" wait
  instead of redialing at 1s/2s inside the window and
  spending more of the user's budget on guaranteed 429s.

- Request Logs detail Payloads tab now shows the JSON
  in / sent at each stage like OmniRoute — client raw
  request, translated OpenAI request, provider request,
  raw provider response, normalized OpenAI response,
  exact client response sent, pipeline error, and
  provider/OpenAI/client event streams — as a collapsible
  JSON tree (SSE frames parsed), instead of four
  conflated plain-text blocks where the client response
  duplicated the provider body. A stage a lane did not
  capture is omitted, never relabelled. Pending rows
  show JSON in + caller headers live and the open detail
  follows the request to its completed/failed row;
  failed rows carry every captured stage plus the error.
- Completed live streams no longer record 499
  `client_disconnected` (TokenHarbor): `[DONE]` now ends
  the producer — pipeline terminal flushed, request
  recorded ok — instead of waiting for upstream EOF
  while the client closes on `[DONE]` and the upstream
  holds the socket. A disconnect, idle timeout, or
  transport cut after the finish/`[DONE]` chunk was
  delivered likewise records ok; a disconnect
  mid-generation still records 499.
- MiniMax Code / Global quota now shows in the quota
  tracker (credits balance plus M Plan interval/weekly
  windows with reset times): the connections were filtered
  out web-side, the usage reply shape did not match the
  parser, string balances read as 0, and the M Plan windows
  were never fetched. A credits refusal now keeps the
  upstream message after "usage limit reached:" instead of
  hiding which limit ran out.
- Qoder / Qoder CN / Qoder Team quota now shows in the
  quota tracker: connections join the eligible rows and
  the usage read fetches personal, organization, and
  add-on promo credits from the site's own openapi host
  (an expired device token says re-authorize instead of
  showing nothing).
- Antigravity parallel tool calls no longer concatenate
  into one invalid-JSON argument blob in omp: synthesized
  tool-call ids are unique across the whole streamed turn
  (they restarted at `call_0` per SSE frame, and omp
  merges streaming calls by id), and an upstream Gemini
  `functionCall.id` is preserved verbatim.
- Request Logs pending rows show the model caps snapshot
  (context window, max output, effort, thinking) captured
  at ingress instead of "caps not recorded" until the
  request completes.
- RTK overhead on agent histories: identical tool outputs
  resent every turn are served from a bounded in-memory
  cache of compressed text (4 MiB, FIFO, keyed by
  command/output digest + registry generation + disabled
  set; raw/passthrough output is never stored, nothing is
  logged or persisted) instead of re-running the engine
  over the whole history per request. The walk is in
  place (no history deep-clones), tool-call arguments are
  only JSON-parsed when a command key can be present, and
  the error scan / secret redaction / log-summary paths no
  longer lowercase-allocate per line.
- Custom providers sync models automatically like every
  other provider: the compatible page renders the synced
  /models list (with context/output/effort/vision caps)
  and a Sync models button instead of the manual
  import-preview choose flow, sync truth is reported for
  custom nodes, and enabling/editing a connection or
  node resyncs immediately. Manual add stays as the
  no-/models-endpoint fallback.
- API-key providers' Add Connection opens the API-key modal,
  never an OAuth sign-in: the catalog flow decides (GLM's id
  sat in the OAuth device-code list, so its Coding Plan key
  field was unreachable), and the OAuth modal refuses
  API-key-only providers outright.
- MiniMax provider icon ships (`minimax.svg`): API, CN, and
  MiniMax Code CN/Global (`mmc`/`mmg`) tiles no longer 404
  to the initials badge.
- MiniMax Code Sync Models works: the synced list now
  publishes to `/v1/models` and the provider page (was
  cached but never served, so sync looked like a no-op
  and `mmc/…` requests 400'd unknown model); `mmc`/`mmg`
  spellings resolve for sync and routing.
- Qoder / Qoder CN / Qoder Team Sync Models works: each
  active account fetches its COSY-signed model catalogue
  (PAT exchanged for a job token first), the synced list
  publishes as `qd/`/`qdcn/`/`qdteam/` models with caps,
  and the provider page renders it with sync truth (was
  no sync lane at all — Sync Models answered no active
  connections).
- Qoder / Qoder CN / Qoder Teams Add Connection works: the
  device sign-in opens the account-selection page and polls
  to completion (was stuck on "Waiting for popup
  authorization…" — the backend answered the device start
  with a named 501 and the modal kept spinning; a failed
  start now shows its error instead).
- Headroom setup: the built-in engine no longer shows Proxy
  URL / Timeout fields (nothing to set — it runs in-process);
  they appear only for the external proxy engine.
- Navbar spacing is one rhythm again on touch devices:
  sidebar items 32px with 2px gaps and 12/4 section labels
  (no stacked margins, first label flush), bottom summary
  aligned to the nav inset, and topbar actions all 32px.
- Request logs: failed attempts that fall over (or retry)
  now record as error legs beside the final row instead of
  vanishing; stored detail rows prune oldest-first to
  `maxRequestRecords` on write and fully on startup, and
  the log total counts retained details rather than the
  never-pruned usage ledger. The Request Logs toolbar is
  compact on mobile: window selector inside the card, no
  detached Overview row, search icon clear of the
  placeholder, Columns desktop-only.
- Streaming buffers are bounded end to end: oversize SSE
  frames drop instead of growing memory, whole-body drains
  and pre-commit peeks cap out, stalled committed streams
  time out with a terminal frame, and request-log capture
  honors observability-off without serializing the payload.
- Kiro chat no longer fails with `400 Improperly formed
  request.` on agent requests: the system prompt rides the
  first user turn instead of a top-level field the gateway
  rejects, history is canonicalized (merged alternating
  turns, one-to-one tool use/result pairing, orphaned or
  unspecced tool turns flattened to text), tool specs are
  sanitized (name/description caps, `additionalProperties`
  and empty `required` stripped, union types collapsed),
  and a 400/404 from one Kiro surface falls through to the
  next (Q, then CodeWhisperer, then runtime) instead of
  failing the request. The Ollama Local tile shows the
  Ollama mark instead of a broken icon.
- Built-in RTK compresses tool output only, following the
  original RTK logic — never system/user/assistant prompt text.
  Tool results now pair sequentially with the call registered
  before them, so a reused call id cannot let a later shell
  command compress an earlier protected read/edit result, and a
  result with no preceding call passes through verbatim. A
  payload mirrored across a result's `output`/`text`/`content`
  fields is counted once in the compression stats instead of
  once per field. Compound agent shell commands
  (`cd repo && cargo test 2>&1 | tail -50`, wrappers,
  redirections, `bash -lc '…'`) reduce to the one producing
  command and compress like the bare form instead of passing
  through at 0%; multi-producer commands, transforming
  pipeline stages, and stdout redirected to a file still pass
  through verbatim.
- Detailed request logs are reachable and populated: the Usage
  section is named Request Logs and owns
  `/dashboard/usage/details` (reloads and bookmarks no longer
  drop back to Overview), its window defaults to all recorded
  requests instead of hiding everything before local midnight,
  pagination matches the page size. Request Logs also has
  its own always-visible sidebar entry (hiding Usage no
  longer bounces it, and the log table cannot be hidden by
  a stored panel arrangement). Legacy activity rows heal on
  read — Go `success`/`failed` statuses, epoch stamps, NULL
  counters, corrupt meta — and one unparseable row is
  skipped with a warning instead of blanking the whole log.
- Cloudflare Workers AI, GLM Coding Plan, and Ollama Cloud
  pages now load and render the server-synced model list with
  its sync status (sync previously looked like a no-op), so
  thinking/reasoning caps keyed to synced models show; their
  step-by-step setup guides are reachable on the provider page
  (collapsed by default, like every setup guide) and are no
  longer shadowed by the generic custom-provider guide.
- Adding an API key to a custom provider works again: the
  dashboard sent its node kind (`compatible`) as the auth type,
  which the server refused as out of scope. Connection create
  also accepts the node-prefix and built-in node-id provider
  spellings and any `apiKey` casing. The model picker/import
  list for a Kiro/Antigravity account (keyed by connection id)
  answers with that account's models and sync status instead
  of a not-implemented refusal.
- Every provider account can now be disabled and re-enabled
  from the dashboard — free lanes, API-key/custom connections,
  and OAuth accounts (Kiro, Antigravity, and the generic OAuth
  core). OAuth toggles previously fell into a named-gap refusal;
  disabling an account removes it from routing and model
  listing, and re-login reactivates it. Account reorder and
  delete work for OAuth and API-key pools too.
- Repeated combo-head 502s no longer re-attempt the dead head
  on every request: lane errors and 5xx replies park the model
  and preflight skips to the fallback, keeping the lane's real
  status instead of masking it as 502.
- Antigravity chat (API and playground share one selection)
  tries signed-in accounts in order — model owners first —
  refreshing each credential and failing over to the next
  account when one is still rejected (401/403) after refresh,
  instead of terminally failing on the first account. Token
  refresh reloads the stored row under the single-flight lock
  (a concurrent refresh rotating the refresh token no longer
  makes the next caller grant with a stale token), and a
  forced refresh after an upstream rejection is not answered
  from the failure cooldown with the rejected token. The
  detailed request log now records and shows the serving
  connection/account (`connectionId`) for OAuth and custom
  lanes, and auth failures keep the bounded upstream message
  instead of an anonymous "credential rejected". Antigravity
  usage now labels every quota bucket with its family
  (`family`/`familyLabel`: Gemini vs Claude/GPT, including
  buckets named only in bucket text and per-model fallback
  rows), and the setup guide separates Google sign-in,
  manual/Enterprise project, and the separate Gemini
  API-key provider.
- Antigravity tiered Gemini models send a clean wire id with
  `thinkingConfig.thinkingLevel` instead of a synthetic tier
  suffix, and `maxOutputTokens` clamps to the upstream cap.
  Tool parameters sanitize to the Gemini schema shape: union
  types such as `["string", "null"]` collapse to one type
  plus `nullable`, `anyOf`/`oneOf`/`allOf`/`$ref`/`const`
  resolve, and JSON-Schema keywords the upstream proto
  cannot parse drop instead of rejecting the whole request
  as a 400.
- Gemini API requests normalize to the OpenAI-compatibility
  wire shape: thinking effort clamps into the accepted
  `minimal`–`high` ladder (`none` only where thinking can
  actually be disabled), Anthropic/Responses effort spellings
  fold across, tool parameter schemas reduce to the subset
  Google's schema proto accepts (no `type` arrays, `$ref`,
  or `additionalProperties`), and the output cap clamps to
  65,536 instead of the whole request rejecting upstream
  as a 502.
- Warp rotation no longer burns identity rotations per egress
  on IP-quota 429s, endpoint candidates no longer include the
  non-enrolled anycast default whose certificate fails the
  pin, and pin-failure cooldowns are keyed so a fresh
  registration is not poisoned by an old account's failure.
- Kiro/Antigravity connections store the account email;
  existing email-less rows backfill on the next quota read.
- Catalog fetch, model sync, and provider toggles can no
  longer wedge `/v1/models` or report healthy models as down;
  sync is single-flight per provider.

### Removed

- AutoClaw (credits card, check-in, OAuth flow, model list)
  removed entirely; the quota tracker defaults to supported
  providers only.
- Warp region/country picker removed from UI, CLI, config,
  steering, and status: it never moved egress off the
  assigned colo. Burnt zen/kilo egress now expires at UTC
  midnight (not rolling 5h); default auto-hops is 3.
- `/bansos-go/*` read routes and `/healthz` removed; the
  dashboard uses `/api/*` and health is `GET /health`.

### Security

- Dashboard and API credentials are masked before entering UI
  state or request-log payloads; stored detail is re-redacted
  on exposure, including inline image data.
- Non-loopback binds are refused while the default dashboard
  password is unchanged; the generated `.env` and vault key
  are mode 600 and never overwritten.
- Secret settings are screened case-insensitively (matching
  the config loader's field folding), so case-variant keys
  cannot bypass the settings/export guards or echo back;
  config writes use exclusive temp files, `stop` verifies
  the pid really is this router before signaling, `warp`
  refuses a malformed config instead of replacing it, and
  `doctor` is read-only and exits nonzero on errors.
- Release archives ship `LICENSE` and `NOTICE` (RTK and
  usque-rs attribution) beside the binary, with a SHA-256
  checksum file per archive.
