# Changelog

## Unreleased

### Added

- Observability & storage retention: persisted
  retention settings (`retentionDays`,
  `maxRequestRecords`, `maxStorageMb`,
  `usageHistoryRetentionDays`, observability mode)
  are now enforced by bounded retention passes
  (previously hardcoded 30d/5000 and never read);
  status view reports storage sizes, row counts,
  oldest/newest, last retention pass, over-cap.
  The manual prune endpoint enforces the same
  settings over request details only (age/count/size
  split, dry-run counts; ledger untouched — it
  previously defaulted to 7 days and deleted ledger
  rows too).
- Detailed request logs: per-request detail carries
  caps snapshot fields (`contextWindow`,
  `maxOutputTokens`, `effort`, `thinking`),
  upstream error, status/latency/tokens/cost, and
  redacted request/response headers (re-redacted on
  exposure); dashboard request-details shows caps
  (Gemini/Kiro included) and headers directly. The
  forward path now populates them per request
  (buffered, live-stream, combo/fusion legs and
  media): effort/thinking + caller headers captured
  at ingress, caps resolved from the served model,
  upstream error from the error/terminal-429 body,
  response headers from the upstream reply.
- Playground: searchable grouped provider→model
  picker, mobile layout with 44px touch targets,
  per-model thinking/effort options from caps
  (`reasoning_effort`/`thinking` now pass through
  the playground body instead of being dropped),
  per-turn request/response headers with credentials
  masked before entering UI state.
- Provider setup tutorials: beginner step-by-step
  panel per provider/category in the connections UI
  (reachable from provider detail + overview),
  including where to get keys, sync, test, and
  Kiro/Antigravity default-off ToS notes.

### Fixed

- Warp 429 escape + cert spam (device probe
  `a5f83cd` PASS=92 FAIL=6): Zen stream exhausted
  8 hops in 50.6s with the 75s deadline unspent —
  automatic maxHops is now 15 (stored 3/8 heal),
  and the Zen executor no longer burns 3 identity
  rotations per egress on IP-quota 429s when Warp
  reactive rotation will hop egress instead.
  Endpoint candidates no longer append the
  non-enrolled H2 anycast default whose cert fails
  the per-enrollment SPKI pin
  (`CERTIFICATE_VERIFY_FAILED` in device logs);
  pin-failure cooldown is keyed by endpoint+pin so
  a fresh registration is not poisoned by an old
  account's failure, and generic tls/http2 errors
  no longer count as pin scope.

### Fixed

- Kiro and Antigravity connections now store the
  account email (both stored `""` before, so the
  dashboard showed no email and re-login piled up a
  duplicate row instead of replacing the account's):
  Antigravity reads the Google `userinfo` endpoint
  (the `userinfo.email` scope was already requested)
  or the `id_token` claim at connect; Kiro reads
  token/social response fields, the access-token
  claim, or `getUsageLimits?isEmailRequired=true`
  (`userInfo.email`). Existing email-less rows
  backfill fill-only on the next quota read; capture
  is best-effort and never fails a connect. Kiro
  API-key connections have no account email.

### Changed

- Incremental SSE streaming, all lanes (Harry: omp
  answered like plain JSON; test local first):
  `stream:true` now commits live on chat, messages,
  and responses for Zen (chat + responses wire),
  Kilo, custom openai/anthropic-compatible, Kiro
  (eventstream), and Antigravity (Gemini SSE);
  combo fallback/smart/sticky commit the winning
  member, fusion panel legs stay buffered by
  construction and the judge/single-answer final leg
  streams. Every lane normalizes to chat SSE
  incrementally, peeks the first decisive frame
  pre-commit (error/transport/first-frame-bound
  fail over uncommitted), then flows through the
  outbound pipeline — guardrails hold-back
  (mask/block, precommit 451 when nothing released),
  privacy placeholder restore across frames, lane
  encoder — over a bounded channel with
  backpressure. Local drip timing proof per lane
  (first chunk well before upstream completion);
  no device claim yet.

- Warp rotation simplified to the reference shape
  (Harry: reset-account automatic, all references
  win): manual/reactive rotation registers a
  brand-new account first and accepts its first
  egress; burnt ledger is exact-IP only
  (provider-scoped 5h), legacy prefix/colo/country/
  /64 keys prune on sight; no colo/prefix/recent/
  country rejection, no anycast wider scan
  (enrolled endpoint only), no country loop or
  transport flip. Bench/keypool pooled rotation is
  the proactive path and the registration-cooldown/
  failure fallback only. `forceRegistration` is
  legacy config (always-on behavior, toggle removed
  from Advanced).

### Changed

- Kiro/Antigravity Warp lanes are now opt-in
  (Advanced selector, Auth group; `kr`/`ag` aliases
  heal to `kiro`/`antigravity`, defaults stay
  zen/kilo): inference POSTs only
  (`generateAssistantResponse`,
  `streamGenerateContent`/`generateContent`) dial
  through the Warp SOCKS front, fail-closed 502
  when the lane is selected but egress is
  unavailable — never silent direct. Auth, sync,
  usage, refresh, and project resolution stay
  direct; loopback stub bases skip the proxy. A
  Kiro/Antigravity 429 is account quota, not egress
  IP: verbatim terminal 429 (body + Retry-After
  preserved), no burn, no reactive rotation, no
  endpoint/connect retry, no outer redial.

- Warp 429 rotation is now bench + keypool
  automatic: pre-verified bench spares (default 3)
  promote best-scored first (cooldown, handshake,
  age, transport, slot record — never FIFO), pooled
  registrations order by persisted per-slot stats
  (success/failure, latency EWMA, 10min burnt-slot
  rest, cooling slots skipped), and reactive hops
  rotate bench/keypool candidates until 200 inside
  an automatic bound (default 8 hops, max 12, 75s
  per-request deadline from first claim, 30s max
  per rotation) — never a 2-minute hang, never
  silent direct. Status/UI show bench/keypool/
  auto-hops with scores, stored IPs hidden. No
  account farming (opencode-hop Gretong axis
  deliberately not copied; behavior only).

- Warp UI is now zero-config automatic (Harry:
  "UI still old? moving to automatically warp?"):
  main panel shows Automatic Warp state, current
  IP/colo/region, best region, zen/kilo 5h/IP
  labels and the 429 cooldown queue shortest-first;
  every manual knob (lanes, transport, endpoint
  override, toggles, numbers, fresh rotate) moved
  into collapsed Advanced options. The broken
  manual endpoint override 162.159.198.2[:443]
  migrates to empty (automatic anycast) in config
  normalization and in the settings payload; the
  enrolled credential endpoint is untouched.

### Fixed

- Warp bench/keypool reliability: prewarm spawns
  only the bench deficit (full bench spawns none,
  initial-build sentinel excluded) and never warms
  a cooling slot when only cooling slots remain;
  rotation/prewarm outcomes persist on success,
  error, timeout, admission, and failure (persist
  failures now log); pool replenishment registers
  at most once per rotation into the first missing
  slot (sparse pools no longer reuse an existing
  slot); bench admission/promotion treat same-/64
  hosts as duplicates; seen-egress exhaustion
  counts consecutive repeats only and judges the
  exhausting candidate before stopping; stale
  (TTL-expired or dead-task) spares are pruned on
  promotion and status; idle-egress expiry check
  runs before the last-used stamp that defeated it.
- Warp rotate 502 after 30s (burnt SIN): colo-burnt
  discarded every SIN candidate and fresh
  re-registered 3x for a non-SIN colo anycast cannot
  deliver, so pooled fallback never accepted and the
  30s rotation timeout fired. Colo-only burnt with a
  clean new IP/prefix now accepts best-effort (fresh
  and pooled, bench drained first), sampling is
  deadline-aware (judged fallback accepted with
  reserve, fail-fast honest otherwise), fresh
  duplicate near deadline falls back pooled, and
  proactive rotation is 30s-bounded too.
- Streaming plain JSON in omp (Harry): a stream
  request whose upstream answered plain JSON
  (custom/Gemini/TokenHarbor/Kiro/Antigravity/combo)
  passed JSON through to the SSE client. Chat,
  responses-wire, and Anthropic stream replies now
  always raise JSON completions to SSE chunks
  (role/reasoning/content/tool/finish/[DONE], usage
  when include_usage), SSE bodies under wrong
  content-types normalize with a guaranteed [DONE],
  and SSE answers carry no-cache/no-buffer headers.
  Custom upstreams are asked for text/event-stream
  on stream requests. Delivery remains
  buffered-whole-body — incremental upstream
  streaming is a named gap, not faked.
- Gemini slow fallback (Harry log: 46s slow 200,
  repeated fallback WARN): stream requests to
  custom/Gemini lanes get a 20s first-byte bound —
  a silent thinking upstream fails over to the next
  connection/model instead of holding the caller
  (non-stream keeps 120s). Preflight cooling skips
  log at debug, not a repeated upstream-rejected
  WARN on every request.
- Warp provider selector (Harry queue): Advanced
  lanes are now a combo-picker-style searchable
  grouped checklist with selected chips (Free
  zen/kilo, API Key gemini/tokenharbor, custom
  providers by prefix, saved lanes preserved),
  replacing comma-slug text. Kiro/Antigravity join
  as Auth inference-only lanes (above).
- TokenHarbor provider envelope (Harry device
  PASS=56 FAIL=1 harbor-models-provider): provider-
  models/caps/route-check flipped from `tokenharbor`
  to the internal node id once the first connection
  seeded the built-in node. Built-in nodes now
  report the catalog id everywhere; custom nodes
  keep their node id.

- Warp H3 fallback when H2 pin cooling (Harry after
  clearing endpoint: rotation fail-closed attempt4
  auto-h3 195.1, H2 pin 198.2 cert cooldown not
  retried, H3 failing too): auto no longer
  short-circuits onto a cooling pin (UDP-blocked
  latch exempted auto-h3 and ignored pin cooldown),
  sequencer spends every attempt on H3 diversity
  with budget +2, every tried endpoint excluded
  next attempt, H3 success unlatches UDP-blocked.
  Fallback is wider H3 — never direct egress.

- Warp pin retry loop (Harry logs: H2 162.159.198.2
  CERTIFICATE_VERIFY_FAILED attempts 3/4/6, wider
  scan burnt SIN, best-scored 22142 hop 429, quota
  escape flipping h2 same endpoint): pin failure
  now remembered 30min process-wide, H2 single
  attempt, escape never flips to pin-broken H2,
  burnt-colo wider scan capped 3, long colo/prefix
  cooldown candidate discarded not fallback.

- Combo picker thinking icons + synced lists (Harry):
  provider-models entries carried no caps, so
  oc/kc/gemini/harbor showed no thinking icon;
  gemini/tokenharbor/kiro/antigravity were not
  live-catalog providers, so TokenHarbor sync-all
  never showed in combos (static list only). Backend
  entries now carry isVL/isReasoning/capabilities/
  context/max/thinking_levels; picker reads those
  lanes live and caps aliases.

- Warp/quota/logs render + SIN cert loop (Harry
  device 2026-12-30: omp kc/oc + combo pass, Warp &
  quota tracker not, log jump-to-latest not, Warp
  certificate failed SIN SG, Warp UI still old).
  Roots: best-region + zen/kilo 5h/IP labels were
  gated on an active tunnel, so a down/cert-failed
  Warp showed the old panel (service worker is
  network-first/no-cache, index no-cache, hashed
  assets immutable — not a stale bundle); quota card
  showed the per-IP message instead of its rows;
  jump-to-latest was absolutely positioned inside
  the scroll content and scrolled away, scroll ran
  before layout. Warp cert: slot/attempt rotation
  pushed the enrolled pin endpoint out of the
  bounded H3 scan, anycast certs fail the SPKI pin,
  and that tls-pin failure latched UDP-blocked +
  forced early H2, looping on the SIN H2 pin.
  Fix: labels render with no active tunnel, quota
  rows render with the message, jump button outside
  the viewport with rAF scroll, enrolled endpoint
  first in H3 scan, tls-pin never latches
  UDP-blocked or forces early H2, actual endpoint
  in connect errors. Rotation bounded: 45s total
  deadline (was ~2min stacked fresh+pooled),
  tls/http2 fresh failure falls back pooled at once
  instead of re-registering, fresh attempts <=3,
  registration API timeout 12s, sample-failure warn
  once per build (retries debug).

- omp combos + `/v1/models` prefixes (Harry
  2026-12-30): Zen models publish `oc/<bare>` and
  Kilo models `kc/<bare>` (omp showed
  `9router/hy4-flash`, exact is `9router/oc/hy4-flash`);
  oc/kc only, `kr/`/`ag/`/custom/combo spellings
  unchanged, bare spellings still route. Combo rows
  now carry the full omp discovery shape model rows
  have (reasoning, architecture modalities, limits,
  top_provider, thinking ladder; caps/limits from the
  narrowest leaf, 128k/4k floor for an empty combo) —
  combos were not recognized in omp. Per-key allowlist
  treats bare and `oc/`/`kc/`/`combo/` spellings as
  the same model. Refresh omp discovery
  (`omp models refresh 9router`) after adding combos.

- Zen/Kilo quota window (Harry 2026-12-30): OpenCode
  is a rolling 5-hour per-IP cooldown, not UTC-day
  reset (Warp panel showed 17.5h to UTC midnight).
  Burnt egress/colo/prefix/country keys are now
  provider-scoped (`provider:zen:` / `provider:kilo:`)
  so a Zen 429 does not burn the same egress for
  Kilo; expiry is exact burn+5h (larger burntMinutes
  wins), legacy unscoped burns count for both until
  expiry. Warp status reports `quotaWindows.zen/kilo`
  (window, burnt count, earliest reset) and compat
  reset fields are earliest live expiry or 0. Quota
  tracker OpenCode/Kilo cards show the per-IP 5h
  window + earliest cooldown reset. Best region
  Smarter automatic 429 (Snap design): zero-config
  judge-combined candidate/best-region scoring (probed colo + cooldown countdown + identity source; cooldown seconds dominate, then
  colo/prefix/recent/country penalties), shortest-
  cooldown candidate kept for reuse after expiry
  (<=60s wait), long-reset candidates discarded,
  legacy long expiries capped/pruned, O(1) burnt
  lookups, cooldown queue shortest-first, stored
  IPs hidden in ledger/last/recent UI+API. Best region
  defaults to active/spare/last sampled colo when
  the endpoint probe cache is empty (was "none
  probed" with live SIN egress), with source label.

- Log/Warp sequencing (Harry 2026-12-30): slow-request INFO threshold 1s→30s (chat/usage normal), kilo attempt + provider sync demoted to debug, MiniMax checkins route answers 200 empty (was 404 poll), console log Pause/Resume freezes snapshot with pending count. Warp exclusion is per-transport (H3 reset on credential endpoint no longer poisons H2 pin, attempts 3-6), failed H2 pin never repeats, sample errors classified tls-pin/address/io-reset.

- AutoClaw removed (Harry 2026-12-30): vendored credits card, check-in claim, OAuth/captcha flow, model list and prefix/alias entries deleted; quota tracker default is supported providers only, labelled as such (no All providers).

- Caps unified: model-settings detected caps read the same synced overlay as provider page/caps/`/v1/models` for Zen/Kilo/Kiro/Antigravity/Gemini/TokenHarbor/custom (was zen/kilo-only, others 128K/4K/no-thinking). Gemini sync merges native `/v1beta/models` token limits/display names over the id-only OpenAI-compat listing, with thinking/vision heuristics; Kiro/Antigravity static caps filled. Quota tracker renders supported providers only (autoclaw anomaly dropped). Cross-protocol `reasoning_details`/`provider_metadata` history stripped before Zen/Kilo/custom upstreams (OpenCode 400), detail text kept as `reasoning_content`. Gemini tool history: real `thought_signature` preserved/replayed (Antigravity decode/encode), dummy `skip_thought_signature_validator` injected when missing (omp 400). Thinking levels now none/low/medium/high/xhigh/max.

- Warp quinn EIO spam + slow H2 fallback (Harry
  2026-12-30): GSO multi-segment sendmsg failed EIO
  per endpoint on device. QUIC socket now reports
  one transmit segment (GSO off), `quinn_udp` logs
  pinned to error unless operator-named, auto H3
  scan capped at 3 endpoints per attempt, and one
  early H2 attempt runs after two H3 failures
  instead of burning every attempt on H3 first.

- Usage 404 spam (2026-12-30, Harry): unknown or
  non-quota provider connection usage returns 200
  empty quotas with a named message instead of 404
  on every quota poll.

- Model caps context/output (2026-12-30, Harry):
  generic/Kiro/Antigravity listings parse context +
  max-output + vision modalities; model rows show
  "200k ctx · 64k out" and thinking effort range for
  every provider, like bansos-router-go.

- TokenHarbor thinking detection + Kiro quota percent
  (2026-12-30, Harry): generic listing rows now set
  reasoning from listing fields or thinking-family
  id/name heuristics; quota UI reads
  remainingPercentage/used-total before bare remaining
  credits (Kiro 0/50 showed 50%, now 100%).

- Antigravity listing empty (2026-12-30, Harry,
  cooling 900s attempt 6, response keys empty):
  manual `Accept-Encoding: gzip` with wreq built
  without gzip decompression made fetchAvailableModels
  JSON unparseable. Header dropped; empty/non-JSON
  success bodies now fall through daily -> sandbox ->
  prod hosts, and the resolve breaker no longer
  stands in front of listing attempts.

- Log spam (Harry 2026-12-30): routine request 200s
  demoted INFO -> debug; slow (>=1s) stays info, 4xx
  warn, 5xx error. Log lines now go through a bounded
  async writer (1024-line queue, drop-on-full) so
  logging never stalls a request.
- TokenHarbor model test 400 (Harry 2026-12-30):
  toolcall models require a non-empty tools array;
  the model probe now retries once with a dummy tool
  when the plain probe is refused for that reason.
- TokenHarbor all/free sync "URL not allowed" (Harry
  2026-12-30): device fake-IP DNS (198.18/15, CGNAT)
  answers for the built-in registry host tripped the
  SSRF private-answer guard. Registry host over https
  (tokenharbor.ai / generativelanguage.googleapis.com)
  now allows private/fake-IP answers in sync + chat
  pinning; metadata answers stay blocked and a
  repointed node keeps the full SSRF check. Blocked
  errors now name the host.

- Antigravity onboard persistent 429 (2026-12-30,
  Harry, cooldown attempt 2): project resolution no
  longer depends on onboardUser. loadCodeAssist retries
  on the daily host with `X-Aicode-Account-Track:
  consumer` + CLI metadata (consumer accounts only
  return `aicode-consumers` tracked); model sync falls
  back to project-omitted then shared-consumer listing
  and persists a validated project, quota/chat use the
  shared consumer project when none is stored, onboard
  uses allowed-default tier on prod, Google
  error details[].reason surfaces bounded, and the
  connect dialog gains a manual Project ID field
  (login/import, or save to an existing connection).
  False-429 identity fixes (Snap research, verified
  firsthand in minhgv/9router ANTIGRAVITY.md):
  load/onboard metadata is CLI shape {ideType} only
  with minimal IDE-UA headers (no X-Goog-Api-Client /
  Client-Metadata fingerprint pair), and text chat
  drops requestType "agent" (rate-limited bucket,
  bare 429) while gaining x-request-source +
  Client-Metadata on inference only.
- Antigravity sync loop (2026-12-30, Harry): sync
  timed out at 60s. Resolve is now hard-budgeted
  (sync 8s, chat/usage 3s, per-connection 12s),
  onboard 429 fails fast into a persisted circuit
  breaker (60s..900s cooldown on the connection,
  last-good/static catalog kept), refresh is
  single-flight with failure cooldown, OAuth sync
  in-flight wait 10s, UI cap 25s.
- Quota data + Antigravity sync bounds (2026-12-30,
  Harry): Kiro getUsageLimits 400 (single GET, no
  profileArn) now discovers/persists the profile,
  routes by profile region, and tries OmniRoute's
  POST JSON-RPC then GET fallbacks with bounded AWS
  errors. Antigravity quota rows parse nested
  remaining{} / quotaSummary.groups / bucketId
  windows, unknown families render, per-model
  quotaInfo is the fallback, empty shapes name
  themselves in the card. OnboardUser 429 gets
  bounded backoff+jitter honoring Retry-After,
  single-flight project resolution, 45s resolve
  deadline, 20s control-plane timeout; sync UI
  shows bounded status with Cancel (60s client cap,
  last good list kept).

- Quota tracker visibility (2026-12-30, Harry):
  stored nav hide lists from the force-hidden era
  kept Quota Tracker invisible, and provider groups
  started collapsed except the first. Quota is now
  always-visible (stored lists stripped) and every
  provider group starts expanded.
- Antigravity project auto-recovery (2026-12-30,
  Harry): model sync demanded reconnect with
  "project unresolved (loadCodeAssist)" although chat
  worked. Project resolution now onboards when the
  project (not just tier) is missing, polls the
  onboard operation, re-queries loadCodeAssist, parses
  all project field paths, persists the resolved
  project sealed, force-refreshes once on 401/403,
  and surfaces bounded upstream errors instead of a
  bare reconnect demand.

- omp discovery (2026-12-30, Harry): 9router-rs
  providers not showing in oh-my-pi. `/v1/models` rows
  now carry discovery fields (name, endpoint types,
  reasoning ladder, modalities, limits); docs/OMP.md
  has the models.yml snippet (discovery type, /v1
  baseUrl, authHeader) omp requires.
- API key regenerate copy (2026-12-30, Harry): rotate
  returned the full secret once but the table discarded
  it, so copy still said "regenerate" after
  regenerating. The one-time secret is kept in memory
  for that row, revealed once, and copyable; server
  storage stays hash+mask only.
- Quota tracker reachable + per-connection OAuth sync
  (2026-12-30, Harry device): the Quota Tracker tab was
  in UNSUPPORTED_NAV_IDS and App never imported
  QuotaTrackerView, and /api/providers/client listed
  only the synthetic lanes — usage API answered 200 but
  no tracker showed. Tab enabled, view lazy-loaded,
  Kiro/Antigravity connections join the eligible list.
  Model sync is per-connection (`provider:<id>` state)
  with a union aggregate: a free Kiro account no longer
  forces the catalog free-only beside a paid account,
  plan-limited is scoped per connection, and chat
  routing picks the connection whose listing owns the
  model. `GET /api/models/caps` answers
  kiro/antigravity/gemini/tokenharbor (was 404).
  Antigravity fetchAvailableModels parses selector
  groups/tiered/default ids, skips disabled/internal,
  re-resolves an empty Cloud Code project, and names
  the response keys on an empty listing.

- Antigravity token grant 400 (2026-12-30, Harry):
  PKCE verifier was 40 chars (RFC 7636 minimum 43),
  pasted callback state was ignored, and a missing
  server session exchanged without code_verifier.
  Verifier/state now 64 chars, paste/handoff carry
  state to the exact session, missing session is a
  named restart-login error, and Google
  error/error_description surface bounded.
- Kiro sync-all visibility (2026-12-30, Harry):
  sync-all showed the same free list silently.
  Upstream ListAvailableModels is plan-scoped, so a
  free-plan account legitimately returns only
  free-plan models; the model list now shows last
  synced time, mode, count, and a plan-limited note
  (paid Opus needs a paid plan), catalogState
  includes kiro/antigravity lanes, and provider
  models carry sync metadata. Antigravity provider
  models branch added (was missing).
- Connection usage quota (2026-12-30, Harry device):
  `GET /api/usage/kiro-<id>` answered 404 while Kiro
  chat worked. The route now dispatches OAuth
  connections to their live quota fetcher (Kiro
  getUsageLimits credits, Antigravity
  retrieveUserQuotaSummary 5h/weekly) for that exact
  connection and answers the quota-card
  `{plan, quotas}` shape; synthetic lanes/unknown ids
  keep the fallback/404, upstream failure is a named
  502 with empty quotas, never fabricated 0%.

- Kiro Google/GitHub login (2026-12-30, Harry device):
  social device flow primary (OmniRoute parity, no
  callback redirect), temporary localhost:3128 listener
  + paste-back fallback, bounded upstream exchange
  errors. Antigravity one-click embedded installed-app
  client default with operator override.

### Changed

- Kiro social callback (2026-12-30, Harry device):
  dashboard serves `GET /oauth/callback` capturing
  code/state with same-origin exchange + copyable URL;
  pasting the full `localhost:3128/oauth/callback?…`
  URL into the generic field now extracts code+state
  and exchanges instead of "Direct OAuth login is not
  supported". Provider sections reordered
  Free / API Key / OAuth.

- Warp region/country picker removed from UI + CLI
  (2026-12-29, Harry): anycast egress follows client
  location and never moved off SIN, so the picker
  promised control it did not have. Stored config
  fields still parse; status shows actual colo/region.
  Burnt 429 egress ledger now lists entries
  (egress/prefix/colo/country, burnt at, expiry)
  with a ticking countdown in the Warp panel and
  `warp status`, pi-bansos style.

### Added

- Antigravity provider (2026-12-29, Harry): Auth
  (OAuth) category with Kiro — providers recategorized
  Free / API Key / Auth like OmniRoute/9router, Kiro
  no longer under Free. Google PKCE connect with an
  operator-supplied OAuth client pair (embedded vendor
  secret not shipped), refresh-token import, default-off
  ToS-risk acknowledgement, vault-sealed masked tokens,
  refresh wired, model sync all/free, `ag/…` chat
  streaming + non-streaming via Cloud Code Assist,
  5-hour/weekly quota usage route, own-drawn icon.

- Kiro provider (2026-12-29, Harry): free tier
  (50 credits/month) behind a default-off ToS-risk
  acknowledgement. AWS Builder ID / IAM Identity
  Center device flow, Google/GitHub social, refresh
  token import, and API key connect; tokens
  vault-sealed and masked, refresh wired, model
  sync all/free with rate multipliers, `kr/…` chat
  streaming + non-streaming via eventstream
  translation, credits usage route, own-drawn icon.
  Built-in Gemini/TokenHarbor internal nodes no
  longer duplicate under Custom Providers.


### Fixed

- Kiro Google/GitHub login stuck after sign-in on
  mobile (2026-12-29, Harry device): desktop `kiro://`
  redirect has no handler in mobile Chrome. Portal
  flow now returns to `localhost:3128/oauth/callback`
  for copy/paste-back, verifier server-side by state.
- Settings Warp panel stuck "checking warp status"
  (2026-12-29, Harry device): status endpoint no
  longer waits on the tunnel dial (background
  ensure-active, cached answer, building/lastError),
  settings render immediately and poll while building.

- Warp force-reset retry (2026-12-29, Harry device):
  auto transport gave up after H3 data-path reset
  on 162.159.197.1 + one H2 pin-endpoint attempt.
  Retries now spend H3 endpoint diversity first
  (reset endpoints excluded, never resurrected in
  a build; rotation 4 / initial 5 attempts), H2
  CONNECT-IP last, and a fresh-registration build
  failure re-registers on another slot (bounded,
  paced; 429/cooldown still pooled fallback).

- TokenHarbor/Gemini model sync (2026-12-29, Harry):
  provider page now offers "Sync all latest models"
  and "Sync free models only"; the synced list (not
  the static registry) renders once synced, free
  filter shows exactly the listed free models, and
  the chosen mode persists across auto-sync. `:free`
  rows are no longer marked paid. Same slice: playground
  /api/keys effect loop on empty key list fixed (loaded
  flag, 3 surfaces); model test now returns + shows the
  reply text and names empty-content replies instead of
  an invisible pass.

- Google Gemini + TokenHarbor provider icons
  (2026-12-29, Harry): neither shipped artwork
  under `web/public/providers/`, so tiles fell
  back to initials after a 404. Own-drawn
  `gemini.svg` (sparkle) + `tokenharbor.svg`
  (anchor) now serve via the png→svg sibling
  route.

- Warp settings UI unreachable since W3 (2026-12-29,
  Harry): WarpPanel lived only in the unimported
  legacy SettingsView; the shipped Settings tab
  (ProfileSettingsView) had no Warp card. WarpCard
  now renders it there, with an import-chain
  regression test. API/CLI were unaffected.

### Changed

- Web toolchain: vite-plus replaced (2026-12-28,
  Harry lead decision) with plain Vite 8.4.6 +
  oxlint 1.99.0 (type-aware) + oxfmt 0.84.0 +
  vitest 5.1.2, exact-pinned. Standalone oxfmt
  also formats `.svelte` (186 files reformatted;
  vp fmt skipped them). No behavior change.

- Web format check enabled (2026-12-28, Harry
  lead decision): whole dashboard tree
  oxfmt-formatted (192 drifted files), `check.fmt`
  now true in `web/vite.config.ts`. Formatting
  only, no behavior change.

### Added

- Google Gemini API + TokenHarbor built-in API-key
  providers (2026-12-29, Harry): catalog API Key
  section, connection create seeds an internal
  openai-compatible node (vault-sealed key, masked
  rows), connection-key model sync, chat routing
  (streaming incl.) over each provider's
  OpenAI-compatible surface. Native Gemini and
  TokenHarbor Anthropic surfaces remain named
  remainders; real-key exchange unproven (stub).

- OAuth O1 core (2026-12-29, Harry): PKCE
  authorize/exchange (claude/codex/xai/gitlab),
  callback-result relay, generic token import;
  tokens vault-sealed, masked connection rows.
  Remaining OAuth flows (Kiro/Gemini O2, rest O3)
  answer named 501 instead of bare 404.

### Fixed

- Warp country loop fix (2026-12-29, device
  PASS46 FAIL16 Zen0/6): reactive burn marks the
  attempted loop country, not the always-ID SIN
  trace country (SG<->MY oscillation); countryMatch
  is trace-country only with countryReason, status
  adds bestColo/bestRegion + quotaResetUnix (UTC
  free-usage reset); maxHops default 3 hard max 5;
  burnt-colo wider endpoint scan (6 samples,
  probed non-burnt APAC preferred, honest SIN
  fallback); connect-retry consumes no loop step.

- Warp country rotation loop (2026-12-29, Harry):
  `warp.countries` (e.g. ID->SG->MY->loop, config/
  CLI `--countries`/settings/UI parity); every
  rotation advances the preferred egress country,
  burnt countries skipped, position persisted;
  status current/next country + match. Endpoint
  probe cache (endpoint->colo) orders anycast scan
  candidates probed target-country/non-burnt-colo
  first (non-SIN escape), alternate-port 8443 scan
  tail. Same Cloudflare egress pool as the
  references (opencode-infinite/pi-bansos): country
  preference is sampling + honest status, anycast
  may not deliver it.

- Warp identity per rotation (2026-12-29): epoch
  change (manual/proactive rotation) burns a
  caller-supplied Zen session too and mints fresh
  session/project/parent; preserving it defeated
  manual rotation for real OpenCode clients.

- Warp prefix quota escape (2026-12-29): burn
  /64+/32 prefix/colo, spread burnt expiry
  UTC-capped, prefix-diverse candidate admission.

- Warp H2 credential endpoint (2026-12-29): H2
  CONNECT-IP restricted to the enrolled credential
  endpoint (device: anycast candidates failed the
  SPKI pin, credential 162.159.198.2 worked); H3
  keeps anycast diversity; quota escape flips
  transport on the same active endpoint.

- Warp colo quota escape (2026-12-29): device SIN
  v6 egresses unique /64s yet all Zen quota-429, so
  reactive burn is colo-level; escape flips transport
  (H3 L4 <-> H2 CONNECT-IP) + relaxes region, v6
  anycast endpoints added, sample-reset endpoints
  excluded on retry (197.1 loop), trace v6-literal
  fallback.

- Warp SIN Zen 429 (2026-12-29): L4 targets resolve
  AAAA-first so egress follows the per-registration
  IPv6 /64 instead of the tiny shared v4 NAT pool
  (device SIN: 2 pairs, all quota-burnt); MASQUE
  endpoint list rotates by pool slot; egress trace
  capped at 10s, CONNECT response 8s; rotation stops
  resampling burnt pairs (seen-set); fresh
  registrations paced 2s; burnt/recent keyed by
  IPv6 /64.

- Warp H3 trace reset (2026-12-28): MASQUE L4
  CONNECT authority is now always the resolved
  IP:port, never the hostname (Cloudflare resets
  hostname-authority CONNECT streams; DoH IP CONNECT
  worked on device while trace/Zen reset on every
  endpoint). Trace sampling falls back to the
  1.1.1.1 IP-literal trace; QUIC keep-alive/idle
  configured; per-attempt sample diagnostics logged.

- Warp APAC weak spots (2026-12-28): duplicate/
  burnt/recent fresh-registration samples retry up
  to 4 fresh registrations then fall back to pooled
  rotation instead of failing closed 502; a failed
  reactive rotation claims another hop from the same
  global budget and retries; rotation exhaustion on
  quota returns the upstream 429 verbatim (Zen/Kilo/
  custom), not a synthetic 502. `maxHops` default
  2 -> 4, clamp 1..=8 (pool 8 headroom).

- Warp server supervisor reload (2026-12-28): CLI
  `warp enable` builds its generation in the CLI
  process (dies on exit); the running server now
  builds its own generation on first status/request,
  re-reads persisted state, and drops stale
  generations when stored config shape changes —
  status no longer reports running=false with a
  usable pool. `lastError` in status.

- Warp partial pool (2026-12-28): registration 429
  mid-pool no longer bricks enable/rotate — fresh
  registrations are paced, a partial pool (>=3) is
  usable, cooldown gates only fresh registrations
  beyond the pool (force-fresh falls back to pooled
  rotation), and egress-sample failures retry fresh
  session/endpoint (auto drops to H2, forced
  transport never switches).

- Warp registration on Android/Termux (2026-12-28):
  registration/enroll HTTPS now trusts bundled Mozilla
  roots plus system paths; the previous default-paths-only
  store was empty on Android and every registration failed
  `CERTIFICATE_VERIFY_FAILED`. MASQUE SPKI pin unchanged.

### Added

- Warp Zen identity-per-egress (2026-12-28): Zen
  session/project/parent identity now rotates with
  the warp egress epoch (proactive, manual, reactive
  429 and connect-failure hops all mint fresh; caller
  session preserved on first hop) — egress change
  alone did not reset Zen's session-keyed limit.
  Connect/SOCKS 502s retry on a fresh egress within
  the global `maxHops` budget instead of surfacing
  immediately. `warp.forceRegistration` (default
  off) + `warp rotate --fresh` / `?fresh=1` force a
  fresh Warp registration per rotation (/64 reset),
  cooldown fail-closed.

- Warp rotation strength (2026-12-28): pool default 8,
  spares 2 (max 5, parallel, TTL, probe-reject),
  `burntMinutes` expiry (default 60), recent-egress
  avoidance, pool replenish, endpoint diversity,
  continental + subregional region taxonomy worldwide
  (`america`, `auto` APAC-priority, subregions),
  richer warp status depth.

- Warp region/location selection (2026-12-28):
  `warp.region` + `regionStrict` in config, CLI,
  settings API and dashboard; colo classification,
  bounded resampling, strict fail-closed, honest
  `regionMatch` status.

- Warp global hop budget (2026-12-28): one per-request
  reactive-rotation budget shared across same-model
  retry, combo failover, fusion legs, custom walk and
  media queue — rotations/burnt per request never
  exceed `maxHops` (default 2); budget exhaustion
  returns the upstream 429 verbatim with no further
  retry/failover dials.

- Warp dashboard panel W3 (2026-12-28): Settings shows
  live warp egress IP/country/colo/region/transport,
  spares/pool and rotation counters; all warp options
  editable with Enable/Disable/Rotate-now. Forced-429
  custom-lane reactive rotation proven locally.

- Warp supervisor W2 (2026-12-28): real
  `warp setup/enable/disable/set/status/rotate` CLI,
  active + pre-warmed spare MASQUE sessions, concurrent
  SOCKS5h fronts, fail-closed allowlisted-lane routing
  (Zen/Kilo/custom opt-in), reactive 429 rotation
  (max hops, burnt ledger) + proactive 20/20, full
  options in config/CLI/settings API, rich status
  (egress IP/country/colo/transport/latency/counters)
  in CLI/doctor/`GET /api/warp/status`,
  `POST /api/warp/rotate`. Default OFF.

- Warp MASQUE W0 spike (2026-12-28): hidden dev
  `warp spike` — own Rust port of the MIT usque-rs
  subset, registration/enrollment, H3 L4 CONNECT +
  H2 CONNECT-IP/smoltcp fallback (L4 is H3-only),
  SOCKS5h front, smart rotation engine. No WireGuard,
  no Go. Proven locally in Pax's VM: direct Zen 429,
  tunnel egress rotation 8-9/10 unique warp=on, Zen +
  Kilo models 200, real Zen chat 429 -> rotate -> 200.
  Nothing routes production traffic yet. W1 lanes are
  now a generic provider allowlist.

- Warp rotation W1 (2026-12-28): config schema
  `warp{enabled:false,proactive:true,lanes:[zen,kilo],
  maxHops:2}` (opt-in, default OFF), CLI
  `warp setup/enable/disable/status/rotate`
  (`status` real; the rest honest not-implemented
  until the W2 supervisor), doctor warp line.
  Nothing routes through Warp yet.

- Fusion jev honesty (F3, 2026-12-27): `doctor`
  reports whether the default smart router
  `oc/jev-1.13-free` resolves in the availability
  catalog (kind `systemone`) or smart combos fail
  open to stored order; device verification still
  pending. The dashboard router chip labels the
  default as a default only.

- Fusion jev eval proof (F2, 2026-12-27):
  smart-router System One evaluation is proven
  against a stub upstream — choice/confidence
  reordering, session pin, switch only at
  confidence >= 0.8, fail-open on upstream 500
  and eval timeout, state text never logged.
  `judgeModel` naming a `systemone` decision
  model (jev) is now a named 400 instead of
  dispatching it as a chat judge.

- Fusion jev catalog (F1, 2026-12-27):
  `jev-1.13-free` is admitted as a non-chat
  `systemone` catalog row (seed + sync exception
  for type `decision`), so the smart-router
  default `oc/jev-1.13-free` resolves. It is
  excluded from chat model lists, `/v1/models`,
  and fusion panel members; model meta reports
  kind `systemone`.

### Changed

- Activity store is sqlite-only (2026-12-27): the
  JSONL writer and read fallback are removed.
  Pre-existing month files migrate once on first
  serve and are renamed `.migrated` (never deleted);
  doctor reports migration state explicitly and a
  corrupt activity DB is an explicit ERROR with no
  fallback. `ROUTER_ACTIVITY_DB=off` is deprecated
  and ignored with a warning.

### Added

- Governance V7 key templates (2026-12-27): named
  policy snapshots (`/api/key-templates*` list /
  create / preview) are stored — snapshot a live
  key's governance or submit a policy, with Go's
  validation, warnings and acknowledgement flow.
  Creating a key with `templateId` stamps the preset
  onto the new key (explicit fields win); the create
  dialog gains a template picker. No governance
  field remains a 501.

- Governance V6 plans (2026-12-26): plan templates
  (`/api/plans*`) are stored and enforced — a key
  assigned a plan inherits its rate/budget/allowlist
  limits as defaults, global rate defaults apply
  below the plan, and the key's own limits win.
  Deleting a plan detaches its keys instead of
  leaving them dangling. Policy-modal plan saves
  succeed instead of the previous 501.

- Governance V5 session caps (2026-12-26): per-key
  `maxBudgetPerSession`, `maxIterations` and
  `requireSessionID` are stored and enforced — one
  client session's spend and admitted calls are
  capped in memory (24h idle evict), sessionless
  calls refused when the key requires a session id.
  Policy modal gains session-cap fields; saves
  succeed instead of the previous 501.

- Governance V4 temp raise (2026-12-26): per-key
  temporary budget top-up (`tempBudgetIncreaseMicros`
  + `tempBudgetExpiry`) is stored and enforced — the
  period cost ceiling is base + raise until the
  expiry, then the base applies again automatically.
  Policy modal gains raise/expiry fields; saves
  succeed instead of the previous 501.

- Governance V3 queueTimeoutMs (2026-12-26): per-key
  `queueTimeoutMs` is stored and enforced — a request
  that cannot be admitted (concurrency / rate windows)
  waits in a per-key FIFO queue up to the timeout
  instead of an immediate 429; a concurrency cap with
  no explicit timeout queues up to the 60s default.
  Policy-modal saves succeed instead of the previous
  501.

- Governance V2 contextLimit (2026-12-26): per-key
  `contextLimit` is stored and enforced — a request
  over the key's context ceiling has its history
  trimmed to fit (system prompt and current turn
  preserved), its declared output budget clamped to
  the room left, and is refused with 400 only when
  it still cannot fit. Policy-modal saves succeed
  instead of the previous 501. Zero means the
  model's own window applies, as before.

- Governance V1 TPM/RPH/RPD (2026-12-26): per-key
  `rateLimitTpm` (continuous-refill token bucket charged
  the prompt estimate, settled against real usage),
  `rateLimitRph` and `rateLimitRpd` (sliding hour/day
  request windows) are stored and enforced; policy-modal
  saves succeed instead of the previous 501. Zero means
  unlimited, as before.

- Evals UI (G6, 2026-12-26): new Evals tab — builtin
  and custom suites, run against suite defaults, a
  model or a combo with optional API-key attribution,
  per-case pass/fail results, recent runs, and custom
  suite create/edit/delete (builtin suites duplicate
  into editable copies). Runs spend real usage through
  the production chat path.

- Evals (G5, 2026-12-26): golden-set suites API —
  7 builtin suites (44 cases) plus custom suites and
  persisted runs in `evals.sqlite3`; the runner sends
  each case through the production chat path
  sequentially (optional API-key attribution) and
  grades exact/contains/regex. UI follows in G6.

- Guardrails privacy placeholders (G4, 2026-12-26):
  `privacyMaskingEnabled` (default off, Security
  toggle) swaps detected PII/secrets in chat requests
  for stable `{{KIND_8hex}}` placeholders before the
  provider and restores them in the reply, streaming
  split placeholders included. Reverse table is
  request memory only; enabled-but-unmaskable
  (oversize/non-object) holds the request with 503.

- Guardrails mask-allow restore (G3, 2026-12-26):
  values masked inbound are kept in request memory
  only; an outbound echo of exactly those values
  passes unmasked under a mask policy (buffered +
  streaming), unrelated values still mask, block
  never restores, originals never logged/audited.

- Guardrails secret-gate (G2, 2026-12-26): stored
  activity detail holds no bodies/keys (audit-proven);
  its free-text labels now pass an always-on
  credential mask behind Go's literal secret-shape
  gate at record/import, so a key pasted into a model
  or client label never reaches disk.

- Guardrails response-schema (G1, 2026-12-26):
  requests carrying `response_format` `json_schema`
  have the final answer judged against that schema
  (compiled offline at ingress; remote `$ref` or an
  uncompilable schema is a no-op). Violations audit
  with locators only, even with no policy; a policy
  naming the new `json_schema` detector with action
  `block` refuses a violating buffered reply (451).
  Streaming is audit-only at stream end. Rides
  `guardrailsEnabled`.

- Tokensaver Headroom external (S5, 2026-12-26):
  `headroomEnabled` + `headroomEngine: "external"`
  compresses via a user-run headroom proxy
  (`headroomUrl`, default `http://localhost:8787`)
  last in the tokensaver pipeline, fail-open, with
  Go's unsafe-body/reply/byte-gain guards and an
  SSRF-pinned dial (loopback allowed, metadata
  blocked, LAN opt-in). Status + dashboard proxy
  routes are real; built-in engine and proxy
  start/stop/extras are named 501 gaps, and the UI
  says so instead of claiming Active.

- Tokensaver REA-allow (S4, 2026-12-26):
  `reaAllowEnabled` (default off) appends lawful
  reverse-engineering guidance (owned/authorized
  software, refuse unlawful use) to the system prompt
  before RTK, idempotent. Existing system text is
  kept — Go's safety-paragraph stripping is not ported.

- Tokensaver injection guard (S3, 2026-12-26):
  `injectionGuardEnabled` (default on, flag-only) maps
  onto the guardrails injection detector as a warn-audit
  inbound scan — no duplicate detector set, never blocks;
  a guardrails policy already running injection
  supersedes it. Toggle in Token Saver.

- Tokensaver dedup (S1, 2026-12-26): `toolDedupEnabled`
  (default off) folds repeated identical tool results
  (≥500B) to a reference stub after RTK; first copy
  intact, error/protected tools skipped, deterministic
  (prompt-cache safe), savings under category `dedup`.

- Media STT + image edits (M4, 2026-12-26):
  `POST /v1/audio/transcriptions`,
  `/v1/audio/translations`, `/v1/images/edits` multipart
  passthrough to custom provider nodes (combo failover,
  bare model rewrite per member, filename/content-type
  preserved), per-route 32MiB body / 25MiB file / 8-item
  caps named 413, activity kinds `stt`/`images`,
  `kind: "stt"` listings publish `audioInput`.

- Custom provider chat routing (C2b, 2026-12-26):
  `{prefix}/{model}` resolves exact-only (bare ids never
  suffix-match a custom node) in chat/messages/responses
  and combos; strict security needs the prefix in
  `allowedUpstreams`. Active connections fail over in
  priority order on 429/5xx/network with in-memory
  per-connection cooldown (`ignoreRateLimit` exempt).
  Send-time SSRF: static check plus every DNS answer
  classified (metadata/link-local always blocked,
  private/loopback only opt-in + login), dial pinned,
  no proxy/redirects. OpenAI nodes post
  `chat/completions` with the bare model; Anthropic nodes
  convert chat<->Messages (system/tools/tool
  results/images, SSE both ways). Unknown pricing
  records $0 activity under `{prefix}/{model}`.

- Custom provider model sync/catalog (C2a, 2026-12-26):
  each enabled custom node syncs its own `/models`
  provider-direct (first active connection's key, SSRF
  static + DNS recheck, no redirects, no free filter;
  anthropic `display_name` read), cached bare under the
  node id in `provider-models.json` and published as
  `{prefix}/{model}` in inventory/routable/`/api/models`/
  meta/caps/route-check and provider-models. Manual +
  auto sync accept node id/prefix (empty = lanes + nodes),
  per-node auto-sync toggles, connection create kicks a
  background sync, dead custom combo members replace
  same-node, and dead custom key allowlists fail closed
  on a `{prefix}/__deleted__` sentinel instead of widening.

- Custom provider nodes + API-key connections (C1,
  2026-12-26): create/list/update/delete openai-compatible
  (chat) and anthropic-compatible nodes with sealed keys
  in `providers.sqlite3` (0600, never plaintext/exported),
  prefix/name conflict 409s, private/LAN base URLs only
  with explicit opt-in + dashboard login, metadata always
  blocked, combo prune on delete. Model sync/routing is
  the next slice (C2); custom models do not route yet.

- TOTP second factor for dashboard login (T1+T2,
  2026-12-26): setup/enable/disable in Settings >
  Security, authenticator code or single-use backup
  code at login. Secret is vault-sealed in
  `auth.sqlite3` (never plaintext), codes are
  single-use (replay counter), pending setup expires
  in 10 minutes, setup requires login on with a
  changed password, guessing shares the login lockout,
  enable/disable revoke other sessions, and
  `auth reset-password` clears TOTP as the local
  recovery path. Device batch pending (T3).

### Fixed

- CLI broken pipe no longer panics (2026-12-26,
  device-found): `doctor | head` died with a stdio
  broken-pipe panic (SIGABRT). All CLI stdout writes
  now go through locked-stdout `writeln!` helpers;
  `BrokenPipe` exits cleanly with status 0, other I/O
  errors still report and exit 1 (`doctor > /dev/full`
  verified), and closed-stderr warning writes cannot
  panic either. Full `doctor` output byte-identical;
  +5 regression tests (cargo 425 → 430).

- RTK R9 fuzz hardening (2026-12-25): pytest `FAILED`
  lines outside the FAILURES/short-summary sections
  are no longer dropped under a failed summary;
  secret redaction now scans every `key=value` pair
  and Bearer token on handler-joined lines (was
  first-separator-only, leaking `api_key=` after a
  `===` banner) and masks a bare token line after a
  split `Bearer` line. Found by 14,100 new
  deterministic fuzz cases; no behavior change
  otherwise.

### Added

- RTK custom TOML filters with SHA-256 trust (R8,
  2026-12-25): drop `filters.toml` in
  `<data_dir>/rtk/` (user) and/or point
  `rtkProjectFiltersPath` at a project `filters.toml`;
  precedence project > user > builtin, first match
  wins, schema_version=1. Files are silently skipped
  until trusted from the dashboard panel (hash pin in
  `rtk/trusted.json`, 0600); editing a trusted file
  un-trusts it until re-trusted. Panel/API show
  per-source status, hash prefix, filter names and
  warnings; custom filters toggle via the enable map
  under `user:`/`project:` ids.

### Changed

- Activity store is SQLite-only (J1 JSONL writer
  removal, 2026-12-27): no `events-*.jsonl` is written
  or read as a fallback. Pre-existing month files are
  migrated into `activity.sqlite3` once on first serve
  (corrupt lines counted) and renamed
  `events-*.jsonl.migrated`, never deleted, so
  prune/clear cannot resurrect old rows.
  `ROUTER_ACTIVITY_DB=off` no longer selects a JSONL
  rollback — it is ignored with a logged warning. A
  corrupt activity DB is an explicit doctor ERROR
  instead of silently serving JSONL.

- RTK config/stats migration (R7, 2026-12-25):
  per-filter enable toggles for the 144-entry catalog
  (default all enabled, disabled entries pass through
  verbatim), gain-style stats in the panel and
  compression analytics, a persisted stats marker for
  the bytes/4 estimator break (totals preserved), and
  a doctor RTK line. Legacy `rtkMode`/`rtkMaxLines`/
  `rtkCategories`/`rtkFilters`/retention settings heal
  away on write/import (filter/category disables map
  to the new catalog where a namesake exists).

- RTK now matches original [rtk-ai/rtk](https://github.com/rtk-ai/rtk)
  v1.4.0 inside 9router-rs (R6, 2026-12-25): handler
  families + 62 embedded TOML filters replace the
  Go/JS-derived JSON engine (68 JSON filters deleted).
  Command metadata is required — unknown or
  command-less tool results pass through verbatim, no
  content detection, no 500B floor, protected/error
  results skipped, transformed output secret-redacted.
  Intensity levels are deprecated (on/off only; stored
  levels heal). Stats keys are original handler/filter
  names and the estimator is unified bytes/4, so
  `tokensSaved` totals before/after are not directly
  comparable. Test bench now takes the command;
  filters API returns the TOML + handler catalog.

### Fixed

- Plain `confirm()` / `prompt()` dialogs are gone (Jayden
  2026-12-25): all 21 confirmations and both typed prompts
  (PRUNE / RESTART) now render in the shared AlertDialog
  queue with action labels (Delete/Remove/Disable/Restart/…),
  destructive styling with Cancel focused so Enter cannot
  fire them, and inline validation that keeps the dialog
  open on a typed-confirmation mismatch. Escape/backdrop
  cancel exactly like the native dialogs.

- Alert text now matches current logic (Jayden
  2026-12-25): model-sync dialog states the
  provider-direct free-only wholesale replace +
  dead-entry prune, partial/failure keep the last
  good list with the error, revived counts cleared
  Deprecated marks, and non-Zen/Kilo providers get
  a named not-available notice instead of a fake
  sync failure. Test All buttons no longer claim a
  test that never runs; prune/vacuum `success:false`
  answers no longer read as success; proxy-apply
  counts state updated vs failed.

### Documentation

- Refactor F complete (2026-12-25/26): all 42
  >800-line split candidates from the `aa9f1e9`
  recount are split into domain folders at ≤800 lines
  (F1–F20, F22–F24, plus F24b for the
  `rtk/custom/mod.rs` 823-line regrowth; F21 closed
  by the RTK R6 deletion of `rtk.rs`). Final recount:
  only the 2 generated exceptions remain >800 —
  `web/src/shared/lib/models.ts` 9,096 and
  `crates/router-core/src/pricing/tables.rs` 1,906,
  each with a recorded sunset trigger. Moves verbatim,
  API/routes/config identical, zero new suppressions;
  cargo 430, clippy pedantic `-D warnings`, rustdoc
  `-D warnings`, workspace allow exceptions 0, web
  suppressions 0. Remaining Rust suppressions 143
  instances / 140 sites (too_many_lines 61, casts 53,
  result_large_err 13, too_many_arguments 8,
  struct_excessive_bools 7, cast_sign_loss 1,
  unreadable_literal 1) are queued as warning slices
  W4–W14, none grandfathered. Device F18–F20 ALL PASS
  at `e18865f` (2026-12-26); final F22–F24b + EPIPE
  device batch pending. Full slice table in
  `docs/PORTING.md`.

- Duplicate-history rewrite + stack device PASS
  (2026-12-25): Jayden "Done" device PASS for the
  Refactor E/alerts/caveman stack, alert-text fix,
  and confirm/prompt conversion at pre-rewrite head
  `ed59799`. History then rewritten 161 → 158
  commits, dropping only the first of each
  identical-tree duplicate pair (`437b45c` U1,
  `d773491` U2, `62d96b3` B); old head `ed59799` →
  `55d33e2`, tree `aa9f1e9` identical, 132 SHAs
  unchanged, 26 remapped. Key mapping: U1
  `8a4bbdf` → `4265d1b`, U2 `be5a59e` → `7adcaa1`,
  B `800909f` → `ace4126`, stack `f60d7a3` →
  `cc8b26d`, alert text `77e7bb1` → `0a23839`,
  final `ed59799` → `55d33e2`; full 26-row table
  in `docs/PORTING.md`. Backup branch
  `backup-pre-rewrite-ed59799` retained until
  device PASS on the rewritten head, deleted only
  on Jayden's word. Existing clones: fresh clone
  or `git reset --hard origin/main`, never
  pull-merge old main. Refactor F recount at this
  tree: 44 files >800 lines = 42 candidates + 2
  exceptions; F1 starts after rewritten-head
  device PASS + Pax re-gate.
- Refactor E + alerts + caveman ledger: stacked
  E1 `81537b9` → E2 `69561ad` → E3 `7ae9965` →
  alerts `d17ca3c` → caveman `94fd130` on `c957b1f`,
  local gate PASS (cargo 332, clippy complete, `vp
  build`, web 1,321/16 skipped, smoke), device
  PASS recorded in the rewrite entry above.
  Supersedes
  `c957b1f` "English only" wording: caveman is
  lite/full/ultra only with original prompts verbatim
  incl. preserve-dominant-language. Refactor F
  (split >800-line server monoliths) planned after
  device PASS. Detail in `docs/PORTING.md`.
- Refactor B–D ledger: device PASS at final head
  `7f7ebd5` (Jayden "Done", 2026-12-25 SGT; attested
  artifact, health/dashboard/doctor/chat + visual
  unchanged). Chain: U3 ledger `a497959` → B
  `800909f` (server `lib.rs` 10,385 → 277) → C
  `8331d8d` (guardrails/config split) → D `7f7ebd5`
  (web app/features/shared/styles). B push anomaly:
  first snapshot timed out and landed late as
  `62d96b3`, retry `800909f` is identical content
  (same `lib.rs` blob) — a no-content duplicate,
  removed in the 2026-12-25 rewrite above.
  Pax should-fix recorded:
  (1) D's 323 legacy shims are sunset-only — no new
  imports from legacy `components/`/`lib/` paths;
  internal imports point at `app/`/`features/`/
  `shared/` real paths, and a later delete-capable
  pass drops the shims. (2) The 28 unmoved
  components are named in `docs/PORTING.md` with
  reason (27 `$bindable` props a spread wrapper
  cannot forward `bind:` for + ModelsToolbar
  instance export); they move in that same
  delete-capable pass, not via wrappers. (3) Next
  refactor keeps the per-slice process gate: one
  commit per slice, local gate PASS (cargo count
  unchanged/fmt/clippy or `vp build`/web tests +
  fresh smoke) before the next slice starts,
  moves/import/visibility only with every non-move
  logic line enumerated.

### Changed

- Refactor E1 (router-server folders): prefix-grouped flat
  files move under domain folders with short names —
  `dashboard/{api,models,stub,usage,writes,ui}`,
  `forward/{attempt,auth,combo,executor,reply,send}`,
  `routes/{admin,auth,catalog,compat,database,keys,models,
  policy,provider,sync,usage,write}`, `sync/{catalog,models}`,
  `tests/{auth,dashboard,forward,gate,support}`. Moves +
  import-path rewrites only, zero behavior; old paths are
  deleted in the same commit, no shims. Remaining flat files
  are single-domain modules (`activity`, `auth`, `keys`,
  `tokensaver`, …).
- Refactor E2 (folder organization, other crates):
  prefix-grouped flat files move under domain folders
  with short names — core `pricing/{synced,tables}`,
  `config/store`, `config/tests/{load,migrate}`;
  providers `zen/{catalog,executor,identity,transform}`,
  `models/sync`; translator `json/{string,ordered,value}`,
  `tools/{caller,dsml,sanitize}`, `responses/endpoint`.
  Old file paths deleted, no shims; historical public
  module paths preserved by re-export
  (`config_store`, `zen_catalog`, `models_sync`,
  `json_string`, `caller_tools`, `responses_endpoint`,
  …), internal imports point at real paths. Moves +
  wiring/imports only, zero behavior.
- Refactor E3 web folder cleanup (moves/deletes
  only, zero visual/behavior): the 323 slice-D
  legacy shims under `web/src/components/` +
  `web/src/lib/` are deleted (325 shim files at
  this head incl. root `App.svelte`, plus the
  unreferenced bindable-forwarding
  `components/CombosView.svelte` wrapper), the 27
  remaining `$bindable`/`bind:this` components move
  to their real `app/`/`features/`/`shared/ui/`
  paths, `api/types_cli.ts` groups under
  `api/types/cli.ts`, and the six orphaned caveman
  wenyan/Indonesian prompt assets are deleted.
  Internal imports point at real paths only;
  `vite.config.ts` legacy test excludes removed.
  Root `main.ts`/`index.css`/`vite-env.d.ts` stay
  as framework entry files.
- Caveman selector is lite/full/ultra only (Jayden
  2026-12-25): the System Prompt Language selector
  and the wenyan levels are removed from Token
  Saver; the injected persona is the original
  lite/full/ultra prompt verbatim, including its
  preserve-the-user's-dominant-language rule (not
  English-only, no "always reply in English").
  Wenyan levels are original caveman, removed by
  Jayden's lite/full/ultra-only choice; the Bahasa
  Indonesia `id` trio and language selector were
  Go-local custom-language additions, removed.
  Indonesian patterns in caveman input compression
  are retained. Stored flat/nested/scope `wenyan*`
  levels heal to `full` on load, settings writes of
  `cavemanLevel: wenyan*` store `full`, and
  `cavemanLanguage` writes are tolerated but
  normalized away (never stored, legacy stored value
  dropped on next settings write, never echoed by
  `GET /api/settings`). `POST
  /api/tokensaver/caveman/test` ignores a legacy
  `language` field and previews the selected
  lite/full/ultra prompt. Divergence from
  9router-go recorded in `docs/PORTING.md`. The six
  orphaned prompt assets
  (`caveman-{wenyan,wenyan-lite,wenyan-ultra,
  lite-id,full-id,ultra-id}.md`) were unreferenced
  and are deleted in refactor E3 above.
  lite-id,full-id,ultra-id}.md`) are unreferenced;
  snapshot push cannot delete, the delete-capable
  pass removes them.
- All remaining plain `alert()` sites are AlertDialogs
  (Jayden 2026-12-25): the 61 sites / 15 files listed as
  audit exceptions in the model-sync entry below (its
  per-file counts sum to 61, not 62) now enqueue on one
  shared FIFO queue (`web/src/shared/lib/alertDialog.ts`)
  rendered by `AlertDialogHost` mounted once in the app
  shell; `ProviderModelsSection`'s local dialog state
  migrates to the same queue. Message text is verbatim.
  Async handlers `await showAlertDialog(...)`, preserving
  blocking `alert()` sequencing (refresh/modal-close/
  reload/finally still run after acknowledgement); sync
  callbacks (Test All buttons, `onSaveError`) fire-and-
  forget into the queue, which never overwrites an open
  dialog. `confirm()` (21 sites) and `window.prompt()`
  (2 sites) are untouched; ModelsView sync toast
  untouched. No `alert()` call site remains in
  `web/src` (comments only).
- Model-sync notices are an accessible AlertDialog,
  not plain `alert()` (Jayden 2026-12-25). New
  `web/src/shared/ui/AlertDialog.svelte`:
  `role="alertdialog"`, `aria-modal`,
  `aria-labelledby`/`aria-describedby`, OK autofocus
  (Enter/Space closes), Tab focus trap, topmost-only
  Escape via `escapeStack`, backdrop click close,
  body scroll lock, return focus to the trigger.
  `ProviderModelsSection` converts its whole
  same-pattern family (27 post-action `alert()` sites:
  sync, fetch/add/remove/custom-model results) to one
  dialog state; the sync dialog is titled "Model
  sync" and its message carries the counts
  (synced lanes, failed lanes + last error, revived
  models) on success and the error on failure. No
  `window.alert` remains in that flow (grep + wiring
  test). Audit exceptions, not converted in this
  change (62 sites, same dialog can adopt them
  later): `features/profile/ProfileSettingsView`
  (12), `features/connections/
  ProviderConnectionsCard` (8),
  `features/connections/ProviderOAuthModal` (6),
  `components/TunnelSection` (5, legacy bindable),
  `features/settings/SettingsView` (4),
  `features/connections/ProviderDetailView` (4),
  `components/ApiKeyCreateModal` (4, legacy
  bindable), `features/media/MediaWebView` (3),
  `features/connections/ProvidersOverviewGrid` (3),
  `components/connections/ApplyProxyModal` (3,
  legacy bindable), `features/media/
  MediaProviderDetail` (2), `features/media/
  MediaKindView` (2), `components/tunnel/
  TunnelCloudflareTab` (2, legacy bindable),
  `components/connections/ConnectionsView` (2,
  legacy bindable), `features/quota/
  QuotaTrackerView` (1).
- Refactor slice D: web dashboard structure. 323 files
  moved verbatim into `web/src/app/` (App/TopBar/
  ChangelogModal + shell test), `web/src/features/
  <domain>/` (187 former `components/` files across 21
  domains), `web/src/shared/ui/` (17 former `lib/ui`
  primitives + Pagination) and `web/src/shared/lib/`
  (118 former `lib/` modules); `api/`, `main.ts` and
  `assets/` stay. The snapshot push cannot delete
  files, so each old path keeps a minimal shim
  (`.ts`: `export *`; `.svelte`: spread-props wrapper,
  plus module type re-exports for the 6 components
  exporting types — a Svelte default re-export does
  not compile). 28 components did not move: 27 with
  `$bindable` props (a spread wrapper cannot forward
  `bind:`; incl. Sidebar/CommandPalette/UpdateModal/
  Input) and ModelsToolbar (instance export
  `focusSearch` via `bind:this`); the two pre-existing
  typed spread wrappers (Analytics/Connections top
  views) are retained as legacy entries. Internal
  imports all point at the real new paths (521
  specifier rewrites in 137 files; shims are legacy
  only, so no duplicate module instances), 30 import
  lines re-wrapped to stay within 100 cols, 26
  test path-string fixes, 18 comment path fixes.
  `index.css` (1,170 lines) split sequentially into
  `styles/{tokens,base,components,motion,density}.css`
  (140/262/635/42/91) with `index.css` as a 5-line
  `@import` shim in the original cascade order
  (5 font `url()` paths rebased); `vite.config.ts`
  model-catalog chunk regex follows `shared/lib/
  models.ts` and the test runner excludes the legacy
  test-shim paths so moved suites run once. Zero
  behavior: routes inventory (119 ids/paths) diff
  empty, bundle chunk-for-chunk identical sizes
  (JS 1,452,673 B, CSS 122,975 B byte-identical,
  same CSS hash; JS diff is chunk-hash fragments
  only), no new >100-col lines (3,539 -> 3,525,
  all pre-existing vendored). `vp build` pass, full
  web suite unchanged (111 files, 1,306 passed,
  16 skipped; picker/filter/preset included), all
  122 Svelte shims compile warning-free, fresh
  isolated smoke: doctor/health/dashboard + asset
  refs 200 (new bundle embedded), default login,
  `/api/models`, settings + tokensaver RTK filters
  200. Backend untouched (no cargo gate needed;
  debug binary rebuilt only to embed the new dist
  for smoke). A later delete-capable pass can drop
  the 323 shims and move the 28 exceptions.
- Refactor slice C: `guardrails.rs` split from 4,569
  lines into wiring/re-exports only (140 lines) plus 13
  domain modules under `guardrails/` (types/detectors/
  engine/mask/policy/resolver/audit/store/dashboard/
  inbound/outbound/stream/stream_extract; each <=470
  lines) and the inline tests split into four test
  modules + `test_support` (each <=757); `config_store.rs`
  (2,686 lines) moved into the `config/` domain beside
  the unchanged `config/env.rs` (446) — types/json/
  settings/load/save/precedence/migrate (each <=622)
  plus two test modules, `config/mod.rs` wiring only
  (36), and `config_store.rs` kept as a 25-line
  re-export shim so `router_core::config_store::<name>`
  and `guardrails::<name>` public paths are unchanged.
  Moves only: every original body line is verbatim
  in the new tree (modulo indent/`pub(super)`) except 7
  tracing sites pinned to the original
  `router_server::guardrails` target, 3 doc-link lines,
  and 14 rustfmt re-wraps; 67 `pub(super)` visibility
  insertions, generated imports/re-exports/headers.
  Route-literal (18) and config/guardrails key-token
  (280/876) inventories identical; >100-col lines are
  52 pre-existing verbatim string/fixture lines
  (guardrails 41 -> 38 after the tracing wraps, config
  14 = 14). Cargo 332 passed (44+33+203+52), clippy
  `--all-targets -D warnings` clean, fmt clean; fresh
  isolated smoke 24/24: health/dashboard/models,
  fresh-default login, doctor, settings write +
  guardrails warn/mask/block legs (warn/mask reached
  upstream 200, block exact 400 envelope, audit
  warn/mask/block, matched text absent from logs API,
  data dir and server logs), policy/settings/block
  persisted across restart, `.env` port precedence
  (file 20198 over default, process env 20199 over
  file).
- Refactor slice B: `router-server` `lib.rs` split from
  10,385 lines into wiring/re-exports only (277 lines,
  `serve` + module declarations) plus 21 domain modules
  (state/routes/error, auth/catalog/keys/write/policy/
  admin/provider/sync/database/usage/models routes,
  forward auth/driver/combo/attempt/send, reply
  translation, compat routes; each <=627 lines) and the
  inline tests split into four test modules +
  `test_support`. Moves only: body token multiset
  identical modulo `pub(crate)` visibility, generated
  imports/re-exports, 3 `crate::health::` qualifications
  (fn/module name collision), and rustfmt re-wraps;
  route-literal inventory identical (373). Public API
  unchanged (`serve` + existing `pub mod`s; new modules
  `pub(crate)`). Cargo 332 passed (44+33+203+52),
  clippy `--all-targets -D warnings` clean, fmt clean;
  fresh isolated smoke: doctor/health/dashboard/models,
  fresh-default login, keys create+use, chat reached
  Zen upstream (429 free-limit envelope), usage reads.
- U3 device PASS 2026-12-25 (SGT) at `32db0e1`: Jayden
  confirmed overall good after the endpoint-spacing and
  dead-model iterations, then the select-all active-only
  ("3 active of 9") and Apply Recommended ADHD fixes;
  final verdict "Worked". Endpoint Local/Tunnel/Tailscale
  rows compact (title baseline -> first content ~46px ->
  ~24px), dead/unsupported models auto-pruned/replaced on
  load + sync and never shown in options, ADHD listed ==
  applied at full. Cargo 332 passed, clippy
  `--all-targets -D warnings` clean, fmt clean; Pax gate
  PASS.

- Token Saver "Apply Recommended" now activates ADHD
  (Jayden device visual): the guide listed RTK + Caveman
  + ADHD but the apply payload hardcoded
  `adhdEnabled: false`. Recommendations are one list
  (`recommendedPreset.ts`) driving the header, guide
  cards, and the derived apply payload — listed set ==
  applied set, regression-tested incl. ADHD full;
  Ponytail/Headroom stay off per the guide tip.

- Provider models select-all counts active models only
  (Jayden device visual): 3 active + 6 disabled read
  "9 of 9 selected" and swept disabled rows in. The
  header checkbox now selects/counts enabled rows only
  ("Select all (3 active of 9)", "3 of 3 active selected
  · 6 disabled excluded"); disabled rows stay individually
  pickable (re-enable) and survive the sweep. ModelsView
  and the combo picker have no select-all; audited.
- Clippy pedantic clean again after the dead-model prune:
  `map_or_default`, if-let, `prune_disabled` extracted
  (`prune_raw` was 107/100 lines). Full workspace suite
  332 passed, clippy `--all-targets -D warnings` clean,
  fmt clean.

- Endpoint card compact + dead models stripped/replaced
  (Jayden device visual). Home API Endpoint: single-line
  header (icon + title + inline subtitle, card pad 12,
  header->content 4px) and Local/Tunnel/Tailscale are one
  32px row each (dot + label + URL/status + menu inline);
  API Keys card same header stack. Title baseline -> first
  content ~46px -> ~24px. Dead/unsupported models are now
  removed everywhere and replaced in stored lists, never
  shown unavailable/struck-through: on load and after every
  successful provider sync, dead `disabledModels` ids,
  dead-target aliases and dead deprecations are stripped,
  combo members are replaced with the first supported
  same-lane model (enabled preferred, deduped, order kept;
  removed only when nothing supported exists), and key
  allowlists drop dead entries (all-dead replaced with the
  first supported model, never emptied into "all"). A lane
  judges only after a successful sync; bare ids only when
  both lanes synced. Provider-page unavailable section and
  combo-modal unavailable badge removed.
- U3 UI density + smoothness. One compact spacing scale
  (tokens in `web/src/index.css`: 4/8/12/16/20/24, page
  pad 16, card 14, modal 16, section gap 12, control
  height 32, table cell 8x10, sidebar item 32, radius
  8/10, type 12/13/14/16/20) replaces per-view magic
  numbers: page padding 40 -> 16, sidebar 288 -> 240,
  topbar 64 -> 48, oversized padding/gaps normalized
  (distinct spacing steps 19 -> 15, max `p-` 48 -> 20px,
  avg 12.5 -> 10.9px). Motion is compositor-only:
  `transition-all` 66 -> 0 (colour/opacity/transform
  150ms), backdrop blur 35 -> 0 (opaque sidebar/topbar
  surfaces), heavy/custom shadows 71 -> 0 (soft shadow
  only), radius 2xl/3xl -> 10px, `prefers-reduced-motion`
  honored, long model list uses `content-visibility`.
  No JS/API behavior change. Evidence: local
  `bun install --frozen-lockfile` + `vp build` PASS
  (12s; dist CSS contains page-shell/long-list/
  reduced-motion, zero blur/transition-all);
  svelte-check config is pre-existing broken under
  TypeScript 7 (no contentMappers), backend untouched.
- Dead models in options after sync (Jayden device
  visual). Root: the combo/keys model picker only fetched
  live catalogues for cursor/cline/zed/claude/commandcode,
  so opencode/kilocode fell back to the static written
  registry in `web/src/lib/models.ts` (dead/paid ids), and
  custom-model/alias rows merged on top; the provider page
  likewise listed static built-ins + custom rows +
  suggested-fetcher models. Synced lanes now list the
  gateway's synced free-only ids only (picker live fetch,
  provider page from `/api/providers/{lane}/models`, no
  static/custom/alias/suggested merge; pre-first-sync the
  gateway's written free-only fallback is labeled
  `(static fallback)` in the picker group). A stored combo
  member outside the routable set shows `unavailable` and
  stays removable, never selectable. Backend inventory/
  routable/`/v1/models` were already synced-only
  (`catalog_snapshot`); playground/cli-tools/keys already
  read routable/picker. Static registry remains only for
  capability heuristics, the absent codex/media editors,
  and quota sort order.
- U3 spacing follow-up (Jayden device visual: home/API
  endpoint/tunnel/tailscale title->content and navbar
  item/title spacing still big/inconsistent; audited all
  152 web components). One rhythm everywhere: title
  block margin 12, subtitle 2 under title, content 12
  under title (no stacked space-y + mb), bordered title
  rows pb8 + content 4, card header/body 14/12, section
  gap 12, sidebar brand px12 py8, nav item 32px px10
  icon16 gap8 items 2 apart, section label 12 above /
  4 below, topbar px12 title/subtitle gap2 actions
  gap8. Global outliers >=16px: space-y-4 67->0,
  gap-4 99->0, mb-4 56->0 (LoginView hero only),
  mt-4 25->0, pt-4 37->0, py-4 68->0, p-5 22->0,
  table cells px-4/py-2.5-3 -> px10/py8; remaining
  p-4 is modal-overlay inset only, LoginView hero
  spacing intentional. No JS/API change.
- U1 decoupling + first-launch defaults. The legacy
  `~/.bansos/config.json` import is removed entirely: no
  import, marker or backup is created on fresh or existing
  installs, doctor has no legacy line, and config
  schema/defaults/comments are 9router-rs's own (stored
  default port now 20128; an already-written
  `config.json` loads unchanged, unknown plugin entries
  such as `serena`/`antislop` drop on load/save, plugin
  toggles default off). Zen/Kilo provider logic and its
  provenance comments stay; remaining `bansos` mentions
  in crates/web are those, the removed `/bansos-go/*`
  404 test, and the no-import test fixture.
- `<data_dir>/.env` is generated mode 0600 on first
  `serve`/`start` (fresh and existing installs), never
  overwritten, with a generated `ROUTER_MASTER_KEY`
  (base64 32 bytes) plus commented defaults. Known keys
  load from it on every command; the process environment
  wins; malformed lines warn by line number without
  echoing content. When sealed credential slots already
  exist no master is invented — the line stays blank/
  commented with a warning, since a new key could not
  open them. Doctor reports presence/mode/master-set
  only. `ROUTER_DATA_DIR` stays process-env only (the
  data dir is resolved before `.env` can be found).
- Fresh installs default to dashboard login ON with the
  default password `123456` (Argon2id-hashed at seed,
  `password_changed=false`), replacing the setup wizard.
  `defaultPassword` surfaces in auth status + settings,
  login/settings UI warn, and non-loopback binds are
  refused while the default is unchanged (even with an
  active key) naming the change. Existing installs are
  untouched: decided on/off, set passwords (migrated as
  changed) and undecided-with-data login-off all stay.
  CLI `auth reset-password` keeps its explicit behavior
  (clear + login off + revoke; it does not restore the
  default).
  Device PASS 2026-12-24 at `8a4bbdf` (Termux, attested
  artifact): isolated fresh dir with `~/.bansos/config.json`
  present — bansos log lines 0, no backup/marker, `.env`
  mode 600 with master line, hash unchanged across
  restart, settings no-session 401, status
  requireLogin/defaultPassword true, wrong login 401,
  `123456` 200 + cookie, change → old 401 / new 200 /
  defaultPassword false, master + new password absent
  from log, doctor auth/env lines. Real install: the
  before-probe was invalid (server stale/not running, so
  no status JSON); after restart health 200,
  requireLogin false / hasPassword false — existing
  login-off state unchanged — and real `.env` created
  mode 600. History nit: the U1 push timed out and the
  retry landed an identical-content duplicate commit
  (`437b45c` under `8a4bbdf`); tree content is correct,
  no rewrite attempted.

### Fixed

- Device visual follow-ups at `be3ee75`. Zen free filter
  live-audited against `opencode.ai/zen/v1/models`
  (145 listed): genuinely free chat = every price field
  zero (text + cache + audio/image), exactly 9 models
  incl. `big-pickle`; `jev-1.13-free` is type `decision`
  (not chat), and historical models.dev `-free` ids
  (beam-free, glm-4.7-free, grok-code…) are absent from
  the Zen listing and answer `Model is unavailable`
  upstream — dead, not resurrected. Filter now requires
  all price fields zero (paid cache/audio disqualifies).
  Disabled dead ids no longer listed as models:
  inventory drops disabled-but-absent entries, provider
  page splits live disabled vs unavailable/removable.
  Home API-endpoint title->content stack tightened
  (gap-title 12 -> 8, smaller title/icon row, row gap
  12 -> 8); navbar section label stack prev-item ->
  label 16 -> 8px, label -> first item 6 -> 4px.
  Search inputs: icon at left-2.5 + 16px overlapped
  text at pl-4; all icon search inputs now pl-9.

- Quota reset race (device FAIL 2026-12-24): reset-quota
  stamped its marker from the second-precision RFC3339
  string, so same-second pre-reset activity still counted
  and the first post-reset chat stayed 429. The marker is
  now (activity head row id, precise wall-clock ms); usage
  counts rows after the marker id regardless of timestamp
  granularity (timestamp fallback for activity-id reuse
  after a clear and for pre-fix markers). Regression:
  same-ms pre/post-reset rows + second reset fixture,
  immediate-reset smoke x3.

### Added

- U2 provider-direct model sync. Each enabled lane's own
  `/models` listing (URL derived from the registry
  `base_url` via `endpoint()`) is now the availability
  source, replacing the written default model lists:
  synced lists replace defaults wholesale (new ids appear,
  removed ids disappear from `/v1/models`, dashboard,
  routing and allowlist filtering; a combo left with no
  available member answers the named no-available-models
  error, a removed/paid id answers `unknown model`).
  Free lanes list FREE models only, filtered from provider
  listing metadata: Zen zero `cost.text` input/output
  prices (incl. `big-pickle`) else the `-free` suffix;
  Kilo explicit `isFree`, else zero prompt+completion
  pricing, else `:free` (`kilo-auto/free` always;
  operator extra ids keep recorded paid gating). No paid
  id is ever listed on a free lane. models.dev is a
  pricing/capabilities overlay only, never availability.
  Auto-sync toggle default ON (`modelAutoSync`, per-lane
  `modelAutoSyncProviders`, `modelSyncIntervalMinutes`
  default 360, clamp 15..1440, validated writes), startup
  + periodic background sync off the request path,
  single-flight per lane, timeout + failure backoff
  (15m doubling capped at interval). Cache
  `<data_dir>/provider-models.json` atomic 0600 per lane
  `{syncedAt, models, error, attempts}`; failure keeps
  the last good list labeled `stale` with the named
  error; before the first success a lane serves its
  written free-only fallback labeled `static` (Zen seeds;
  Kilo empty). Disabled providers are never synced or
  listed (manual sync skips them, counted). Manual sync
  per provider/all via the existing
  `/api/models/sync` + live-catalog refresh (works with
  auto off). Doctor + `catalogState` + Models page show
  per-lane source/stale/count/age/error, auto toggles,
  interval and sync-now. Only providers actually present
  sync (Zen/Kilo; no LLM7/OVH lanes exist — their dead
  references and the vendored web-registry LLM7 rows are
  removed; remaining mentions are historical ledger
  entries). Local/custom generic OpenAI-shaped listing
  parsing exists in `router-providers::models_sync` for a
  future wired lane; no such lane is invented here.
  Evidence: cargo 328 (44+33+199+52; +12 sync tests:
  per-provider free-only parse fixtures, generic shape,
  static free-only, replace/stale, due/toggle/disabled/
  backoff, settings parse/validation, cache roundtrip
  0600 + corrupt fallback, doctor labels), fmt +
  clippy `-D warnings` clean. Fresh serve smoke with
  `ROUTER_CATALOG_SYNC=off` (models.dev off, no
  model-catalog.json): background auto-sync Zen 9 +
  Kilo 15, exactly matching direct listing free counts
  (Zen 145 listed -> 9 free chat; Kilo 480 -> 15 isFree)
  and ids (Zen `big-pickle` + 8 `-free`; Kilo
  `kilo-auto/free` + 14 free), `/v1/models` counts match,
  cache 0600, settings overlay/validation/toggle-off,
  manual sync with auto off, disabled Kilo unlisted +
  skipped then re-enabled, chat 200, paid
  `claude-fable-5` 400 unknown model, doctor sync lines.
  Web bundle CI-built (no local node_modules). Device
  PASS 2026-12-24 at `be5a59e` (attested artifact,
  isolated data dir): fresh auto-sync already `synced`
  at poll 0 — Zen 9 + Kilo 15, total 24, `/v1/models`
  24, Zen ids all `-free`/`big-pickle`, paid
  `claude-fable-5` 400 unknown model; auto-sync toggle
  off persisted across restart, manual sync with auto
  off synced 2, Kilo disable unlisted + manual sync
  404 skipped, re-enable relisted 15, chat
  `big-pickle` 200, cache mode 600, doctor
  `model sync: auto on every 360m` with
  opencode 9 / kilocode 15 synced; real install
  health 200, doctor synced 9/15.
- Per-key governance G1+G2: client keys now enforce
  `expiresAt` (expired answers the identical 401 shape as
  an unknown secret — no expiry oracle), model allowlist
  (`allowedModels`/`access.allow`, exact model or combo
  spelling either way, denied 403 `model_not_allowed`,
  `/v1/models` filtered), `rateLimitRpm` (fixed UTC-minute
  window, 429 + `Retry-After`) and
  `rateLimitConcurrency` (in-flight cap, slot held for the
  whole buffered forward, released on every exit).
  `tokenQuota` (lifetime input+output tokens from
  activity, main row only — fusion legs excluded) and the
  period budget (`limitMicros`/`budgetUsd` cost ceiling +
  `limitTokens` token ceiling, `budgetPeriod`
  daily/weekly/monthly/total, UTC windows, weekly =
  ISO Monday) refuse pre-dial with 429
  `quota_exceeded`/`budget_exceeded` (+ `Retry-After` to
  window end for period budgets) when `hardCutoff` is on
  (default); `hardCutoff: false` warns and allows.
  `alertPct` drives the budget read's `approaching`
  status. Free/unpriced turns cost $0, so the cost axis
  never trips on free lanes — stated in the policy modal
  and the budget read's `note`. `POST
  /api/keys/{id}/reset-quota` stamps a reset marker
  (earlier activity stops counting; history untouched),
  `GET|PUT /api/keys/{id}/models` and `GET
  /api/keys/{id}/budget` are real, and the key list
  carries computed `usedTokens`/`spentMicros`/
  `remaining*`. Governance columns migrate additively
  into `keys.sqlite3` with unlimited defaults; ungoverned
  keys and the playground/no-key surface are
  byte-identical (zero counters). Plans/templates,
  TPM/RPH/RPD, context limit, queue timeout and
  per-session caps stay a named 501 when nonzero, with a
  honesty banner in the policy modal. Doctor counts
  governed/expired/expiring keys. Governance logic lives
  in its own `governance` module (types, windows, rate
  counters, pre-dial gate); `keys` owns storage/auth and
  `lib` only wiring/lane envelopes. Local evidence:
  cargo 313, fmt + clippy pedantic `-D warnings` clean,
  fresh serve smoke (expired=unknown 401 byte-identical,
  allowlist 403 + models filtered, RPM third 429 +
  Retry-After, tokenQuota/budget 429s, reset-quota
  re-allows, free-lane $0 budget never trips, TPM/context
  501s, doctor counts, secrets absent) and a live
  concurrency leg (slow pre-hook holds the slot, second
  request 429 `concurrency_exceeded`, release re-allows).
  Pax gate PASS. Device PASS 2026-12-24 (Jayden, Termux,
  isolated data dir port 17070, attested artifact): at
  `afdf6eb` every leg passed — expired 401 byte-identical
  to unknown, allowlist 403 + models filtered (0 vs 26),
  RPM=2 third 429 + Retry-After, tokenQuota second 429,
  daily budget second 429 + Retry-After, ungoverned 200,
  secrets 0 in data dir, doctor `5 governed, 1 expired`
  — except quota-after-reset stayed 429 (same-second
  marker race, Fixed above). Fix `2c6e601` re-probe PASS:
  two immediate cycles of over-quota 429 -> reset 200 ->
  chat 200 ok, secret occurrences 0, doctor
  `1 governed, 0 expired`, real install health 200 on
  20128.

- Guardrails provider-scope resolution: provider policies
  now resolve outbound (non-stream + streaming) by the
  ACTUAL final provider of the winning attempt (combo
  retry winner, fusion judge/main reply), named as
  activity `upstream` names it (`zen`/`kilo`/`llm7`/`ovh`/
  `local`/custom source id). Precedence is
  global → provider → model → apikey, replace-not-merge.
  Inbound stays global + apikey (provider unknown
  pre-routing, a combo spans providers). Deliberate
  divergence from 9router-go, whose resolver supports the
  provider scope but no production call site populates it.
  **Stored provider warn/mask/block policies start
  enforcing outbound once `guardrailsEnabled` is on** —
  check for stale provider rows before upgrading.
  `effectiveAction` for provider rows reads
  `outbound:<action>`; outbound audit rows record the
  provider and resolved scope (`resolved scope provider
  (zen)`), never matched text. Defaults unchanged: no
  provider policy, byte-identical pass-through.
  Device PASS 2026-12-24 at `390e367` (Termux, attested
  artifact, isolated data dir, ok-pattern): fresh
  guardrails off; global warn chat 200 ok, audit
  discovered actual provider `zen`, reason
  `resolved scope global`; provider=zen block
  `effectiveAction: outbound:block`, chat 451 exact,
  audit provider zen reason `resolved scope provider
  (zen)`, stream 502 exact plain body; retarget
  nonexistent provider chat 200 ok; model warn
  overrides provider block chat 200, audit provider zen
  reason `resolved scope model (big-pickle)`; chain
  create 400 named; inbound audit rows 0; policies
  deleted, guardrails disabled, real install restored
  health 200.

- Operator HTTP hooks: `preCallHooks`/`postCallHooks`
  settings now execute (Go parity) instead of being
  stored and silently ignored. Pre hooks run per attempt
  after tokensavers + inbound guardrails (4xx verdict
  relayed verbatim, terminal; 2xx JSON object rewrites
  the request, chained; mutations are not re-scanned).
  Post hooks run after outbound guardrails on the
  buffered reply (observe/rewrite; blocking failure
  withholds with 503 `hook_error`). Fail-open by
  default, timeout 5s cap 30s. SSRF guard: DNS resolved,
  validated, and pinned per hop including redirects;
  loopback allowed, metadata/link-local always blocked,
  private blocked unless `ALLOW_PRIVATE_NETWORKING=1`.
  Audit logs carry stage/index/outcome/status/latency
  only — never the hook URL or body. Doctor reports
  configured pre/post counts. No dashboard editor
  (settings JSON only, Go parity). External-code plugins
  remain out of scope: no plugin system exists in
  9router/9router-go to port. Device PASS 2026-12-24
  at `5fcffb9` (Termux, attested artifact, isolated
  data dir + local Python hook server on loopback):
  defaults hooks empty + antislop absent, no-hooks
  chat ok, observe envelope stages
  `[pre_call, post_call]`, pre mutate banana->ok,
  verdict 403 exact body, fail-open 500 chat 200,
  blocking 503 exact `hook_error` with URL token
  absent, post rewrite `REWRITTEN`, SSRF metadata
  blocking 503 with token/IP absent, hooks cleared,
  token absent from data dir/doctor/hook events,
  real install restored health 200.

### Removed

- Antislop plugin toggle: it was config-only dead state
  (no engine in any source). Dropped from doctor,
  settings view/write, and legacy import/heal (like
  serena); existing config values are tolerated and
  drop on next save. Device PASS 2026-12-24 at
  `5fcffb9`: legacy import dropped antislop + serena
  (logged), doctor `plugins: all off` with no
  antislop, settings antislop absent before and
  after an antislop PUT.

- Guardrails chain scope: dropped. It never resolved in
  any source (9router-go's resolver chain excludes it).
  The dashboard no longer offers it, creating a chain
  policy or moving a policy into chain is a named 400,
  and stored chain rows are tolerated — listed under All
  scopes with `effectiveAction: stored_not_resolved`,
  editable in place (toggle/name/config), deletable —
  but never resolved. No policy-import surface exists, so
  stored rows only arrive via the local guardrails store.

### Fixed

- Guardrails streaming mask/block now also judge the
  OpenRouter-style `reasoning_details[].text`/`summary`
  duplicate of the reasoning delta (device-found
  2026-12-24 at `a89503e`: masking `reasoning` alone
  left the duplicate readable on the chat wire;
  messages/responses encoders dropped it). Each entry
  is its own thinking-details channel, so split values
  are judged whole and masked/blocked like the primary
  reasoning channel. Device PASS 2026-12-24 at
  `3d1ddce` on the corrected rerun (below).

### Changed

- Small-decisions bundle (Jayden accepted all,
  2026-12-24): Responses terminal `response.output`
  keeping both message and tool items at reused
  `output_index` 0 is now an accepted divergence from
  Go (its index-keyed terminal map drops one; decolua
  JS keeps both) — fixture
  `responses_output_index_reuse_keeps_terminal_items`.
  Rust toolchain is exact-pinned: `rust-toolchain.toml`
  channel `1.100.1` instead of floating `stable` (the
  float caused the 2026-12-22 android E0463 missing-std
  failure); workflow toolchain inputs match and the
  interim `RUSTUP_TOOLCHAIN` env override is dropped
  (workflow files land via Jayden's commit). Bump the
  pin deliberately, locally verified, never by drift.

### Added

- Guardrails streaming enforcement: outbound streaming
  responses now enforce the same stored warn/mask/block
  policy on chat/messages/responses (incl. `/responses`)
  and playground chat when `guardrailsEnabled` is on,
  scanning text, tool-call argument, and thinking/
  reasoning deltas per channel with a bounded 512-char
  hold-back under mask/block, so a value split across
  deltas is judged whole before any of it is released
  (single matches longer than 512 chars are outside the
  bound, same as Go). Warn/log_only release frames
  immediately byte-identical with audit deduped per
  stream+detector+channel; mask rewrites only touched
  frames (clean frames relay raw bytes); block before
  any frame settles answers plain 502, block after a
  settled prefix drops held frames and ends the lane
  stream with its terminal (OpenAI finish `stop` +
  `[DONE]`, Anthropic `message_stop`, Responses
  `response.failed` code `guardrail_blocked`).
  Resolution global -> model -> API key, default off
  (disabled/allow/log_only zero hold-back), fail-open
  oversize/store/frame-parse audited, upstream error
  frames unscanned, matched text never logged or
  persisted. Blocked turns record an activity error row
  (`finish_reason` `guardrail_blocked`, verdict status
  451) retaining provider usage/cost. The transform runs
  over the normalized chat-shape SSE after every
  combo/fusion attempt (non-retryable; legs not scanned
  individually), so Anthropic/Responses wire shapes —
  including done/full-text frames assembled from deltas —
  inherit the verdict. Go streaming recording executed
  against pin `82f140b` with Go 1.27.5: 14 cases, 6
  byte-exact, 3 content-exact (touched-frame key order),
  1 audit-dedupe divergence, 4 safer divergences where
  Go leaks (chat tool/reasoning deltas, Responses
  done/full-text, mask crossing the release boundary).
  Device PASS 2026-12-24 at `3d1ddce` (corrected
  rerun; first run at `a89503e` found the
  `reasoning_details` leak fixed above, plus two probe
  artifacts — activity detail nesting and all-strings
  extraction interleaving split deltas): disabled
  stream 200 ok per-field, outbound logs 0; block
  stream chat/messages/responses 502 exact plain body
  x3, audit block thinking x3, activity
  `guardrail_blocked` 502; warn 200 ok per-field;
  mask 200 `[MARKER]` ok-absent per-field x3 lanes,
  chat raw-ok-count 0, audit mask text 3 / thinking 6;
  log_only/allow 200 ok, allow logs unchanged;
  inbound audit rows 0; real restore health 200.

- Guardrails outbound enforcement (non-streaming):
  the same stored warn/mask/block policy now also
  enforces on buffered responses for
  chat/messages/responses (incl. `/responses`) and
  playground chat when `guardrailsEnabled` is on.
  Warn is audit-only (response byte-identical), mask
  rewrites matched string values to `[REDACTED]`
  (keep-label/custom replacements preserved; top-level
  response identity fields `id`/`object`/`model`/
  `status`/`type`/`role`/`stop_reason` etc. never
  masked, nested content/tool values masked), block
  answers Go's 451 envelope
  (`guardrail_error`, code 451) identically on every
  lane and is non-retryable — the scan runs once on
  the final reply after every combo/fusion attempt,
  so no failover leg sees refused content. Outbound
  resolution is global -> model -> API key on the
  requested model (model policies now resolve
  outbound; provider/chain stay
  `stored_not_resolved`). **Streaming responses are
  not scanned** (no audit either) — stated in the
  Security panel, `doctor`, and policy `scopeNote`.
  Blocked turns record an activity error row
  (`status_code` 451, `finish_reason`
  `guardrail_blocked`) retaining provider usage/cost;
  pricing unchanged. Plain-text buffered bodies scan
  as text (Go `ScanResponseBody` parity); oversize/
  store errors fail open audited; upstream error
  replies pass unscanned. Default remains off;
  matched text is never logged or persisted. Go
  recording executed against pin `82f140b` with Go
  1.27.5: 19 cases, 18 exact, 1 tagged divergence
  (structural top-level exclusion), closing the
  inbound slice's Pax should-fix.
  Device PASS 2026-12-24 at `c370f1f` (attested
  artifact, isolated data; deterministic `ok`-pattern
  rerun — the first `OUTBOUND-12345` echo probe was
  invalid because the device model never echoed the
  marker, so no leg could fire): fresh
  `guardrailsEnabled` False, disabled chat 200 `ok`
  with 0 outbound logs; enabled block exact 451 on
  chat/messages/responses, outbound audit `block:3`,
  activity total +1 with error-row usage retained;
  streaming under block 200 with audit unchanged
  (unscanned); warn/log_only 200 `ok` with matching
  audit rows, mask 200 `[MARKER]`, allow 200 logs
  unchanged, inbound audit rows 0; real restore
  health 200.

- Guardrails inbound enforcement (slice 1): stored
  warn/mask/block policies now enforce inbound on
  chat/messages/responses (incl. `/responses`) and
  playground chat as soon as `guardrailsEnabled` is on —
  **if you stored a warn/mask/block policy during the
  log-only era and left the switch on, it starts
  enforcing on upgrade** (`doctor` flags this). Warn is
  audit-only (traffic byte-identical), mask rewrites
  matched string values to `[REDACTED]` (keep-label and
  custom replacements preserved; keys and top-level
  `model`/`stream`/id fields never masked), block rejects
  with Go's 400 envelope before the provider and writes
  no activity row, only the guardrail audit row.
  Resolution stays global + API key; provider/model/chain
  policies report `effectiveAction:
  "stored_not_resolved"` and outbound/streaming scanning
  remains deferred. Oversize/non-JSON/store-error bodies
  forward unscanned (fail-open, audited without matched
  text). Default remains off; matched text is never
  logged or persisted.
  Device PASS 2026-12-24 at `459b99c` (attested
  artifact, isolated data): fresh `guardrailsEnabled`
  false; block policy while disabled chat 200, 0 logs;
  enabled block exact 400 envelope on
  chat/messages/responses, activity total unchanged
  (1 -> 1), 3 `block`/`email` audit rows, marker absent
  from the data dir; warn/mask/log_only chats 200 with
  matching audit rows; allow and disabled-again chats 200
  with logs unchanged; real install restored health 200.
  Limits stated: the mask leg proves 200 + audit +
  marker-absent, not that upstream saw `[REDACTED]` (no
  mock upstream), and the recorded Go mask shapes were
  transcribed from pin source, not executed against Go —
  executing that recording is the next guardrails unit.

- RTK savings stats: chat requests RTK compresses now
  record counts-only `tokensSaved` (whole-body len/4
  estimator) and per-filter `rtkCategoryCounts` on the
  activity row (main/judge leg only, no fusion double
  count, no sample/content stored or logged). Compression
  analytics (`/api/analytics/compression`) aggregates
  totals, by-mode/provider/model, hourly trend, top savers
  and `byRtkCategory`; usage stats gains
  `totalTokensSaved` when nonzero; `doctor` appends the
  RTK total + per-filter breakdown when nonzero. RTK off
  or bypassed records nothing (defaults unchanged).
  Scope is RTK only: caveman input compression stays
  unmeasured, matching Go.
  Device PASS 2026-12-24 at `6e7801d`: fresh/off 0,
  on saved 1753 (`git-branch` count 1, category 1702),
  usage total matches, bypass unchanged, doctor suffix
  exact, marker absent, real restore health 200.

- Credential vault (keys/auth 1b): set
  `ROUTER_MASTER_KEY` (base64 32-byte, env only) to seal
  `kiloApiKey` and local-upstream API keys at rest with
  AES-256-GCM envelope encryption (per-secret data key,
  Go wire format); plaintext migrates on boot, blank
  writes preserve, wrong/absent/malformed master keys
  fail named in `doctor` without overwriting sealed
  material. Security panel vault status/rotate endpoints
  are live (counts only; rotation re-wraps data keys).
  Settings/export/import share one secret denylist
  (ciphertext and `mitmSudoEncrypted` strip too),
  nested secret-shaped fields sanitize recursively,
  pre-existing secret override headers strip on
  read/export/persist, and unused webhook/tunnel/
  tailscale secret writes refuse with a named 501.
  A sealed slot that cannot open with the current or
  previous master refuses any change by name (wrong-
  master overwrite, planted sealed pair, deletion);
  blank/identical writes preserve it byte-identical.
  Note: bansos legacy backups are not rewritten and may
  still hold pre-import plaintext (doctor counts them).
  Envelope parity is recorded against real Go vault:
  380/380 exact projection replay (385 generated,
  5 duplicates deduped; two fuzz seeds),
  Go-sealed material opens in Rust and Rust-sealed
  material opens in Go (120/120); base64 errors now
  name the input byte exactly as Go.
  Device PASS 2026-12-24 at `b5850eb`: doctor
  migration sealed 2 / plaintext 0, config mode 600;
  mitm/secrets absent from settings, export, and
  import with the sealed pair preserved; wrong-master
  PUT refused with config byte-identical; absent-master
  planted pair refused and not persisted; correct-master
  PUT sealed; rotate rewrapped 1, failures []; previous-
  only doctor wording exact; real install restored
  health 200, vault disabled with no credential slots
  (opt-in master key not set on the real install).

- Activity reads now come from SQLite (`usageHistory`)
  with the JSONL month files kept dual-written as
  fallback/rollback: `ROUTER_ACTIVITY_DB=off`, a corrupt
  database, or a failed database read serves JSONL
  instead (counted and logged, never silently empty),
  and a missed dual-write unions both stores until the
  next start backfills. Diagnostic detail rows are
  retained 30 days / newest 5,000 (Go bounds); the
  usage ledger itself is kept until the operator prune
  endpoints run, which bound both stores together.
  `doctor` reports the read source, row counts vs
  JSONL, reconciliation, and retention bounds.
  Device PASS 2026-12-24 at `f070abe`: seeded total
  2; locked-database prune `success: false` pruned 0
  with JSONL intact and total still 2; chat made 3;
  prune removed the 2 old rows (`success: true`),
  total 1, doctor reconciled rows 1 / JSONL 1;
  DB-ahead doctor wording exact after JSONL removal
  and total still 1 from SQLite; rollback
  (`ROUTER_ACTIVITY_DB=off`) total 0; corrupt
  database doctor ERROR with JSONL fallback; real
  install restored health 200, doctor rows 45 /
  JSONL 45 reconciled.

- Caps/meta and `/v1/models` now read the synced
  models.dev snapshot: synced modalities only turn
  vision/pdf/audio/video on, synced limits fill only
  unset context/output (own/provider caps and operator
  overrides win), combos fold narrowest-leaf, and
  `/v1/models` entries carry `capabilities` with
  `context_length`/`max_completion_tokens` mirrors.
  Kilo keying gap preserved; no cache, defaults
  unchanged. Device PASS 2026-12-24 at `d6bfff8`:
  seeded cache doctor modalities 1 limits 1 schema
  current; `/v1/models` 26 entries, capability fields
  on all; big-pickle vision/audio on with context
  200000 / output 32000 (own caps win over synced
  999000/9999), caps and meta views agree; real
  install 25 entries, capabilities on all 25, vision
  on 9, context populated on all 25, hy4-flash-free
  vision on context 1048576.

### Fixed

- Activity prune/clear ordering: the SQLite delete now
  runs first in one transaction and a locked database
  aborts before JSONL is touched, reporting
  `success: false` instead of silently succeeding while
  pruned rows resurrect from the unpruned database.
  Import-replace propagates the same failure, and
  `doctor` now distinguishes DB-ahead-of-JSONL (backfill
  will not remove DB rows) from JSONL-ahead.
  Device-verified 2026-12-24 at `f070abe` (locked
  prune above; no resurrection after unlock).

- Guardrails follow-ups: `doctor` now reports the
  guardrails state (on/off, log-only clamp, policy and
  audit-log counts, retention bound, scope note);
  audit rows are retained 90 days / newest 10,000
  (pruned best-effort on insert and serve-open,
  fail-open); policy views carry a `scopeNote`
  (inbound resolves global + API key only —
  provider/model/chain policies are stored, not
  resolved inbound); the Security panel no longer
  claims enforcing/masking/blocking (warn/mask/block
  are stored, effective action log only) and its
  toggle defaults off like the typed setting.
- RTK settings view: fresh installs showed RTK
  Active/`standard` while doctor/effective were off —
  the TokenSaver component defaulted on and read
  `!== false`; it now defaults off and reads
  `=== true`, matching the settings API
  (`rtkEnabled: false` fresh, fixture-proven).
  Device PASS 2026-12-24 at `4c68cdc` for the
  guardrails follow-ups: doctor line exact (off,
  log-only clamp, policies 0/0 → 1/1, retention
  90d/10,000, scope note), provider policy
  `effectiveAction: log_only` + `scopeNote`, RTK
  true/false PUT → restart read exact, real restore
  health 200. RTK anomaly then still open (fresh
  isolated device `rtkEnabled: true`, doctor
  `plugins: rtk/full` vs sandbox false); closed by
  the default-off fix below, device PASS at
  `4d741ce`.
- RTK default off: fresh installs could show RTK
  Active/`standard` — the TokenSaver component
  defaulted on (now off, reads `=== true`), and a
  fresh data dir under a HOME with a bansos config
  imported the bansos plugin seed (rtk on/full)
  verbatim via legacy import, turning RTK effectively
  on. The exact-seed fix still missed the real device
  shape (a `serena` plugin entry), so legacy import now
  forces every known plugin toggle off in any
  representation (nested/flat/case/level-only, incl.
  under `settings`) in the persisted migrated file, and
  drops unknown plugin entries entirely (`serena` is not
  bundled in 9router/9router-go; drop logged). Already-
  migrated installs heal the same way: unknown entries
  dropped, known toggles forced off only while nested
  plugins still match the bansos backup. Explicit
  canonical state is preserved: no-marker config keeps
  even unknown entries, post-migration enables stay on.
  Verified locally doctor-first + serve per variant:
  `rtkEnabled: false` + doctor `plugins: all off`.
  Root cause: the unknown `serena` entry bailed the
  exact-seed check and doctor persisted an RTK-on
  migrated marker. Device PASS 2026-12-24 at
  `4d741ce`: doctor fresh `plugins: all off`,
  migrated config known 5 plugins with rtk
  `enabled: false`, `serena` absent from config and
  settings, fresh `rtkEnabled: false`, explicit
  PUT true survived restart, real restore health
  200.

- Caveman level persistence: switching level (e.g.
  `wenyan-ultra` back to `full`) now persists across
  restart. The settings write landed in nested
  `plugins` while the stale flat `cavemanLevel` from
  the previous save stayed in raw config, and persist's
  canonical-wins flat expansion shadowed the new level;
  written toggle fields now drop their stale flat twins
  (all plugin toggles, wholesale `plugins` updates too).
  Fixture round-trips every caveman level
  PUT → persist → reload with `cavemanInputMode`
  flipping alongside.
  Device PASS 2026-12-23: `wenyan-ultra`, `full` and
  `lite` each survived restart exactly (level nit
  closed).
- Catalog cache-schema resync: installs whose
  models.dev cache predates modalities/limits (pricing
  rows only, empty `models`/`providers`) now heal on
  serve — a prompt unconditional resync (the persisted
  ETag is withheld, so a 304 cannot keep modalities/
  limits empty) stamps the cache schema and populates
  modalities/limits. A failed heal keeps the old
  pricing, retries on the normal cadence/next boot
  (never a loop), and `doctor` labels the schema state;
  with `ROUTER_CATALOG_SYNC=off` nothing syncs and
  doctor says the resync is pending but off. Foreign
  cache sections are never clobbered by the heal.
  Device PASS 2026-12-23: seeded pre-schema cache
  healed to `schema current` (rows 12980, modalities
  9688, limits 10035, `schemaVersion 2`); real cache
  healed the same.

### Added

- RTK tool-output compression (tokensaver T1b): the
  TokenSaver RTK toggle now runs the real engine —
  68 filters (git/build/test/package/docker/system
  lanes, coverage/hexdump/base64/lockfile/devserver/
  npm-ls special lanes, normalize + dedup stages)
  compress large tool results in chat/Responses/Claude
  shapes before the style savers, with protected
  (read/grep/edit/…) and error results left untouched
  and `X-9Router-Token-Saver` bypassing everything.
  `POST /api/tokensaver/rtk/test` and
  `GET /api/tokensaver/rtk/filters` answer for real
  (dashboard-gated, sample never logged or stored),
  replacing the T1a 501 named gaps. Default off;
  all-off traffic is byte-identical.
  Device PASS-with-anomaly 2026-12-23: filters 68
  incl. `git-status`, rtk/test saved 92.7% (357 → 26
  tokens), chats 200 off/on/bypass/disabled, sample
  marker absent from log, real restore health 200.
  Anomaly then: fresh settings read
  `rtkEnabled: true` / `standard` while `doctor`
  reported `plugins: all off`; root-caused to the
  legacy bansos import (see Fixed) and closed,
  device PASS 2026-12-24 at `4d741ce`.

- Guardrails (log-only): inbound PII / prompt-injection /
  secrets detectors with policy CRUD and audit logs/stats
  in the Security panel (`/api/guardrails/*`). Policies
  keep their configured warn/mask/block action, but this
  unit enforces log-only: requests are never mutated or
  blocked, policy views report `effectiveAction:
  "log_only"`, and audit rows name the clamp. The tap is
  opt-in (`guardrailsEnabled`, default off) and matched
  text is never logged — findings carry detector, span
  and severity only. Outbound scanning, masking and
  blocking are deferred.
  Device PASS 2026-12-23: default off, block policy
  reported `effectiveAction: "log_only"`, seeded chat
  still 200 with one clamp-reason log row, matched
  text absent from logs and the whole data dir, stats
  counted it, disabling stopped new rows.
- Synced-catalog modalities/limits (models.dev): the
  background catalog sync now also ports input modalities
  (vision/pdf/audio/video) and token limits, not just
  pricing. `/api/models` capabilities gain pdf/videoInput
  from the synced catalog (modalities only ever turn a
  capability on), and context/output fill from synced
  limits when the catalog row leaves them unset, before
  the 128k/4k defaults; combos fold the same per-leaf
  overlay. Cache `models`/`providers` sections are typed
  (Go shape); a foreign section that cannot parse typed
  is still preserved verbatim, never clobbered. Doctor
  reports modality/limit row counts. Keying honesty is
  unchanged: the Zen lane reads models.dev `opencode`
  rows, and the Kilo lane keeps Go's keying gap
  (kc/kilocode never reach models.dev `kilo` rows), so
  synced modalities/limits do not cover the Kilo lane.
  Caps/meta views and `/v1/models` do not read the synced
  snapshot yet.

  Device PASS 2026-12-23: `/api/models` 12 entries,
  capability fields present, context/output populated,
  hy4-flash-free vision on. Live synced modalities since
  device-proven by the cache-schema heal above
  (modalities 9688, limits 10035, real cache same).
- Token saver style prompts (unit T1a): the Caveman,
  Ponytail and ADHD dashboard toggles now actually inject
  their system prompts (lite/full/ultra, caveman wenyan and
  Indonesian variants included), in that order, once per
  request, with per-key/per-model caveman scopes, the
  auto-clarity bypass for security/destructive/detail
  requests, optional caveman input-prompt compression
  (English + Indonesian filler, preserve keywords), and the
  `X-9Router-Token-Saver: off` per-request opt-out.
  `POST /api/tokensaver/caveman/test` powers the dashboard
  preview/test (sample text is never logged). RTK
  compression is the next unit (T1b); until it lands, its
  dashboard test/filter endpoints answer an explicit
  dashboard-gated 501 naming RTK/T1b instead of 404. Caveman wenyan levels now persist
  instead of silently reverting to full. Device PASS
  2026-12-23: defaults off, caveman/test compress
  16→8 tokens (50% saved), RTK 501×2, wenyan persists,
  caveman/bypass/input-mode chats 200, sample absent
  from log. (The level-switch-back persistence nit
  found in that batch is fixed above.)

- Dashboard login + bind revisit (unit 1a-iii): a fresh
  install gets a loopback-only setup wizard (set a
  password or explicitly skip); existing installs upgrade
  with login off and are never locked out. There is no
  default password. Passwords are Argon2id (OWASP
  parameters) in a separate `auth.sqlite3`; sessions are
  opaque, server-side and revocable (logout, password
  change, require-login toggle and the new local-only
  `9router-rs auth reset-password` CLI all revoke
  immediately; there is no remote reset endpoint). Once
  login is on, the dashboard API requires the session
  cookie — a client API key never grants dashboard
  access, and a session never grants `/v1` — with CSRF
  checks on mutations and per-IP failed-login backoff
  (the correct password always works). Always-protected
  routes (shutdown, restart, lockouts, TOTP, database
  export/import) require a session even with login off,
  apart from Go's storage-maintenance exception. TOTP,
  SSO and CLI-token are named 501 gaps. Non-loopback
  binds are now possible only with requireLogin on, a
  password set and at least one active client key;
  otherwise the bind is refused naming each missing
  piece, with no escape hatch, and doctor/start warn
  that plain HTTP on a LAN is sniffable (use a tunnel or
  TLS reverse proxy). Settings report the real
  `requireApiKey`/`requireLogin`/`hasPassword` state.
  Device PASS 2026-12-23: bind refuse naming pieces,
  wizard setup, 401 separations, Argon2id login
  123/121/120ms, bind allow + plain-HTTP warning,
  CLI reset kills old password, existing install
  restored login-off (no lockout).

- Client API key enforcement (unit 1a-ii): once any key is
  stored, the engine lanes (`GET /v1/models`,
  `POST /v1/chat/completions`, `POST /v1/messages`,
  `POST /v1/responses`, `POST /responses`) require it — no
  loopback exemption — while `/health` stays public and the
  dashboard is unchanged until login lands (1a-iii). With
  zero stored keys auth stays off, so existing installs are
  never locked out, and deleting the last key reopens the
  lanes; a toggled-off key keeps enforcement on and answers
  inactive. Keys are accepted via `Authorization: Bearer`
  or `X-API-Key`, and via `?key=`/`?apiKey=` only on
  streaming turns (the secret is never logged — request
  traces carry the path without the query string). A
  corrupt or unreadable keys database fails closed with a
  named 503 instead of opening the lanes. Revocation is
  immediate (database lookup every request, no cache).
  Repeated failed attempts from one IP back off with
  429 + `Retry-After` after 10 failures in 60 seconds,
  while a correct key from that IP always works. Usage is
  attributed per key: activity events carry the key id and
  a name snapshot (deleted keys keep a labeled history
  bucket), the usage-by-key view is real, and
  `usedCount`/`lastUsedAt` update coalesced (one write per
  5 seconds per key, never through the credential backup).
  The two silent state changes warn explicitly: deleting
  the last key returns a `warning` that auth is now off
  (plus an audit log line), toggling off the last active
  key returns a `warning` that `/v1` will 401, and
  `doctor` mirrors the no-active-key state. The dashboard
  does not surface these warnings yet (1a-iii). Device
  PASS 2026-12-23 (Termux): CI run 51312287192, artifact
  sha256:881e7367… attestation verified on device; health
  ok, doctor bind loopback ok / keys none; no-keys models
  200, create 200, no-key 401 on all five lanes, health
  200, bad key 401, good-key models/chat 200, stream
  query-key 200, secret absent from responses and log,
  usage bucket `probe-1aii` active (2 requests);
  toggle-off-last warning + doctor WARNING (0 active) +
  401 inactive, toggle-on no warning, rotate old 401 /
  new 200, delete-last warning (auth off) + models 200
  with deleted history retained inactive; corrupt-DB leg
  (backup taken first) health 200 / models 503 / doctor
  ERROR, restored health/models 200, doctor keys none,
  final health ok.

- Client API keys, storage + dashboard CRUD (unit 1a-i;
  enforcement is 1a-ii): keys now live in their own
  `<data_dir>/keys.sqlite3` (0600, WAL), separate from the
  activity DB so an activity rollback can never take
  credentials with it, with a numbered 0600 snapshot before
  every mutation (retention 3; a failed backup fails the
  write). Secrets are minted server-side (`sk-` + 256-bit
  hex), shown exactly once at create/rotate, and stored
  only as a SHA-256 hash plus masked display — the list
  always answers `key: ""`, which the dashboard already
  handles (no reveal button, copy errors honestly instead
  of copying the mask). Create/list/delete/bulk-delete
  (per-key partial failure)/toggle/rotate/name+note edit
  match the dashboard contract; rotate replaces the hash
  in one statement so the old secret stops resolving on
  the next lookup (no auth cache). Per-key governance
  (quota/budget/rate limits/allowlists/plans/expiry) is
  deliberately not stored yet: writes carrying it, and the
  policy/models/budget/plans/import/reset-quota routes,
  answer an explicit 501 named gap instead of silently
  ignoring values nothing enforces. Caller-supplied
  secrets/ids are rejected. `doctor` reports
  `keys: N stored, M active` (counts only). Auth stays off
  until 1a-ii enforcement lands; creating a key does not
  yet gate `/v1/*`. Until dashboard login lands, the
  keys API itself is loopback-only: non-loopback peers,
  non-loopback `Host` headers (DNS rebinding) and
  cross-origin browser requests are refused with 403,
  while local tools (curl) keep working. Backup snapshots
  coalesce within 60 seconds so a burst of edits cannot
  rotate away every good backup, and `doctor` reports a
  corrupt keys database as an explicit error. Device PASS
  2026-12-23 ~16:55 WIB (Termux, port 20128): stale pid
  handled, start/health ok, empty list, bad-Host and
  cross-origin Origin refusals 403, create/rotate shown
  once, masked list (`key: ""`, `sk-a•••d5a4`), toggle
  false/true, governance `tokenQuota` create 501,
  `keys.sqlite3`/shm/wal/`bak.1` all `-rw-------`, doctor
  `keys: 1 stored, 1 active (enforcement in 1a-ii)`,
  delete ok, empty list, health ok. UI reveal/copy and
  attestation/headSha were not in the pasted output and
  are not claimed.

- Synced-catalog pricing from models.dev: the router now
  syncs list prices in the background (first pass 30s after
  serve, then every 24h, ETag-aware, 50MiB cap, plain
  non-lane client) into `<data_dir>/model-catalog.json`
  (0600, atomic), loads the cache at boot, and resolves
  overlay > provider table > free > synced > canonical >
  patterns — free ids (`big-pickle`, `cline-free/…`) stay
  zero even against a paid synced row, and a synced miss
  falls through to the static tables with no invented rate.
  Malformed/negative/incomplete rows drop and count instead
  of failing the sync; failures keep the previous snapshot.
  `doctor` labels the source: `pricing catalog: models.dev
  cache … synced … (age …, fresh/stale) rows N malformed M
  last error: …`, with absent/malformed/off explicit, plus
  the keying truth on every line: synced prices the Zen
  lane via models.dev `opencode` rows only — `kc`/
  `kilocode` never reaches `kilo` rows (Go keying gap
  preserved), so the Kilo lane is priced by the static
  tables/overlay, not the synced catalog.
  `ROUTER_CATALOG_SYNC=off` stops the refresh (a seeded
  cache still prices). Pricing only: modalities/limits are
  not synced, but a foreign cache's `models`/`providers`
  sections survive every rewrite verbatim. Parse memory is
  bounded (raw JSON slices, no whole-body DOM): 13.5MiB
  peak on the live 7.4MB catalog, 68.3MiB at the 50MiB cap
  scale. Device PASS 2026-12-23 at `79927f9` (run
  51286555769, attestation verified): seeded fresh,
  synced-only 1.5/2.5/0.15, free zero, malformed/absent
  fallback, live sync 12,984 rows cache 0600, stale +
  kill-switch legs.

- A1 activity SQLite dual-write: usage history now also
  lands in a bundled-SQLite store
  (`activity/activity.sqlite3`, Go-named
  `usageHistory`/`usageDaily`/`requestDetails` tables),
  backfilled idempotently from the existing JSONL with
  numbered backups and doctor reconciliation
  (`activity db: sqlite 3.55.0 … reconciled`). JSONL stays
  authoritative this stage; rollback is deleting the DB or
  `ROUTER_ACTIVITY_DB=off`. Database vacuum is real now and
  stats report reclaimable bytes; backup import reports
  activity sections as ignored instead of dropping them
  silently. Record-path SQLite lock wait is bounded
  (100ms, then counted+logged; JSONL stands) and
  `tokens`/`meta`/daily payloads carry a `_v` shape marker.
  Device-verified 2026-12-23 (attested CI artifact,
  doctor `reconciled`, restart persistence 42 -> 43 rows
  after one chat); JSONL remains authoritative until the
  read-switch unit after a device-verified release.

- Fusion/smart combo execution: `fusion` runs a capped
  panel (first 5 resolved members, beyond-cap skipped with a
  named log) in parallel and a judge model synthesizes one
  answer from anonymized panel responses; per-leg activity
  rows record alongside the judge row. `smart` routes by
  System One evaluation with session pinning (strict /
  smart-switch / per-turn), failing open to stored order on
  any evaluation failure — including when the default router
  model is absent from the catalog. Combo `customPrompt`
  prefix injection, per-combo `fallbackStatusCodes`, and
  sticky-head precedence land with it.

- Paid-model pricing: rate tables (162 canonical + 239
  provider + 54 pattern rows), `userModelPricing` settings
  overlay (live on write, no restart), Anthropic
  `cost`/`cost_details` stamp, activity/dashboard cost, and
  OpenRouter-shaped pricing on `/v1/models` + `/api/models`
  (combo inherits first leaf). Free/unpriced models omit
  cost exactly; no rate is invented.

### Fixed

- Split-JSON SSE chunks (one JSON object across multiple events)
  are rejoined instead of dropped on Anthropic/Responses/fold
  lanes, capped at 1 MiB with named drop reasons. Buffered tool
  arguments are capped (1 MiB/tool, 4 MiB total, DSML 1 MiB);
  overflow fails the stream with a named error instead of
  emitting truncated arguments.

- Anthropic streaming buffers tool arguments and emits one
  sanitized `input_json_delta` per tool at finish (no raw
  fragments), streams prose until a DSML marker then flushes
  cleaned text + `tool_use` blocks (no raw DSML leak), splits
  cache tokens in terminal usage, and falls back to a
  body-size prompt estimate when upstream reports no usage.
  Reasoning-only replies no longer duplicate thinking as text.

- Responses stream `output_index` matches Go/JS reuse
  (message choice index, tool tool-call index, both commonly
  0); terminal output still keeps every item in order.
  Blank-name history calls drop per item with no empty turn.
- Responses stream: Markdown openers split across chunks emit
  in one piece (hold-back), tool items announce only once id
  and name are both known, and unparseable tool arguments
  close as `response.incomplete` instead of completed.
- Responses requests with malformed input shapes (non-string
  typed fields, non-object items, scalar/object input) reject
  with a named 400 instead of being forwarded unconverted.
- Responses stream reasoning precedence + `<think>` split match Go (one source wins).
- Anthropic tool history repaired: missing results inserted, missing call ids minted.

- Responses stream: `response.created` is lazy (first choice
  chunk, Go shape/id), usage-only chunks emit nothing.
- Anthropic lowering drops argumentless tool calls (with
  their results) when the same tool elsewhere has arguments.

### Added

- Anthropic responses promote inline DSML tool calls to
  `tool_use` blocks and strip the markup from prose; model
  echo follows the upstream response name.
- Non-streaming Responses usage matches the streaming shape
  (cache/reasoning details), and length-truncated turns
  render as incomplete.

- Anthropic requests carry image/document media and
  tool-result images, replay inline tool additions/removals,
  and non-streaming tool arguments are sanitized per tool
  (Read limits/pages, search/fetch fallbacks, alias repair).

- Legacy bansos config import: a `~/.bansos/config.json` is
  imported into the data dir on first run (backup + marker
  left behind, legacy file untouched).

- Stub sweep: the remaining visible dashboard routes now answer
  Go-shaped instead of 404 — synthetic connection
  update/reorder/test, provider-node validate/availability
  (SSRF-guarded), provider header overrides (applied to Kilo
  only; Zen keeps its exact Bun identity), per-model caps
  overrides, model/combo test probes, catalog sync and
  live-refresh, notifications, jailbreak model catalog,
  proxy-pools empty shape, version check + changelog, database
  stats/prune/export/import/vacuum, currency refresh, logo
  upload/serve, and tunnel disabled status. Out-of-scope chains
  (custom/key providers, proxy pools, tunnel, self-update)
  refuse explicitly with a named gap instead of faking success.

### Fixed

- Non-loopback bind refused while dashboard auth is off (no
  escape hatch; `unsafeAllowNonLoopbackBind` dropped with a
  warning). Loopback only until keys/auth land.


- Responses stream terminal usage now carries the token details
  upstream reported: cached and reasoning tokens, cache-write
  counts (folded into the context total when the provider excluded
  them), and the 5m/1h cache split, in 9router-go's exact shape.

- Responses `additional_tools` input items now merge into the
  declared tools (body tools first), and reasoning
  `encrypted_content` rides on the following assistant message
  for continuity (stripped again on the Zen gate wire). Flat
  function tools are no longer dropped, and `functions.`-prefixed
  tool names are normalized like upstream.

- Responses custom tools now round-trip as custom tools on
  streaming replies: names declared `type:"custom"` (including
  via `additional_tools`/namespaces, or seen in history) thread
  from request lowering to the stream encoder, so their calls
  emit `custom_tool_call` items with `custom_tool_call_input`
  events carrying the unwrapped freeform input instead of
  function-call JSON arguments. The names never reach the
  provider body.

- Responses content parts now convert like 9router-go: text and
  image parts become chat parts (image `file_id` fallback,
  `detail` preserved), and file/refusal/other parts reach the
  chat wire verbatim instead of being dropped; all-text part
  arrays are no longer joined into one string.

- Responses requests with a roleless message item are now refused
  locally with the exact `input[i].role` parameter named, instead
  of forwarding an empty role upstream; typeless items without
  content are skipped instead of refused.

- Anthropic translation closer to 9router-go: thinking maps
  to `reasoning_effort`, billing header stripped from system
  (cache prefix stable), invalid `max_tokens` omitted instead
  of 400, usage cache tokens split out of `input_tokens`,
  reasoning blocks preserved, `content_filter` -> `refusal`.


- Legacy bansos import hardening: canonical config, backups
  and marker are mode 0600, backups are numbered and never
  overwritten, a deleted canonical config no longer
  resurrects from legacy, and `doctor` reports migrated
  state + backup count. Combo strategies that are stored
  but not honoured yet (fusion/smart/…) now log a warning
  once per combo+strategy (with fallback named) instead of
  silently executing stored order. Legacy-import backups are
  retention-bounded to the 3 newest.


- Kilo non-stream SSE fold keeps tool calls verbatim;
  sticky combo strategy honoured; plugin toggles migrate
  to flat canonical keys on save.

- Combos whose members use dashboard lane prefixes
  (`oc/big-pickle`, `kc/kilo-auto/free`) now execute instead
  of returning "no available models"; mismatched prefixes are
  dropped rather than misrouted, nested combos flatten, and
  round-robin strategy rotates the starting member.

- Kilo replies no longer pass through the Zen injected-tool
  filter/caller-tools bridging (bansos Zen-gate logic, now
  Zen-scoped): Kilo tool calls are preserved untouched.
  Dead translator helpers removed.

- `/health` now answers the 9router-go shape
  (`{"status":"ok","stall":{"count":N,"maxMs":M}}` with CORS
  headers and an OPTIONS preflight) instead of the leftover
  bansos-router-go payload; `/api/health` is the same handler
  and stall counters are measured by a drift recorder.
  Bansos audit: a Kilo error no longer points at
  `~/.bansos/config.json`, dead bansos state-dir helpers are
  gone, and retry/client/failover headers use `x-9router-*`
  names; legacy `x-bansos-*` inbound spellings and the own
  `/healthz` route are dropped (neither is in 9router-go;
  probes use `/health`).
- State now defaults to `~/.9router-rs` instead of a relative
  `./data`, so `start --bg` / `stop` / `status` agree on the pid
  file with no env setup. Before, `stop` without the
  `ROUTER_DATA_DIR` used at start missed the pid file, the old
  binary kept running, and copying a rebuild over it failed
  with `Text file busy`. `ROUTER_DATA_DIR` still overrides;
  Docker already pinned its own directory.
- Connection toggle from the dashboard now lands: the UI sends
  numeric `isActive: 1/0`, which the update handler ignored
  (bool-only parsing), answering `isActive: true` either way.
  Flag fields accept bool, number, and string spellings.
- Model test no longer reports a healthy Zen model as
  `HTTP 200: empty reply`: the probe judged the raw forced-SSE
  upstream body instead of the folded chat completion. It now
  folds first and applies the Go verdict (error envelope,
  provider status, no-choices, reasoning-only note).

- JSON string parser was O(n^2): it revalidated UTF-8 of the whole
  remaining input per character, wedging `/v1/models` for minutes
  on device while classifying the multi-MB models.dev index.
  ASCII fast path + bounded char decode; classify also moved to
  `spawn_blocking` so the catalog timeout can fire.

- Catalog fetch can no longer wedge `/v1/models`: hard 25s outer
  timeout (seed fallback), step logging, 10s connect timeout,
  chat send bounded at 120s. Device build recipe (NDK + libclang +
  NDK static libc++) documented in `docs/DEVICE-AB.md`; build +
  serve verified on Termux.

### Changed

- HTTP server migrated from axum to actix-web (all routes:
  `/v1/*`, `/api/*`, dashboard SPA, health), for actix-web's
  release cadence (axum 0.8.9 Apr 2026, still pre-1.0).
  Behavior parity kept: route shapes, trailing-slash variants,
  2MiB body cap, SSE streams, restart re-exec; two workers.
- `/bansos-go/*` read routes removed (dashboard uses `/api/*`
  only); they now 404. Activity recording stays for `/api`
  usage reads.
- Dashboard branding is 9router-rs throughout: crab-9 logo
  (`assets/logo.svg`) replaces the vendored 9router-go
  favicon/icons/logo, brand name/support/update text rebranded,
  service-worker cache renamed. Upstream MIT attribution stays.
- `porting/units/` rust-anything evidence removed after the
  migration passed (2026-12-22); counts and commits stay in
  `docs/PORTING.md`, see `porting/README.md`.

- Build warnings eliminated and optimization maximized: all 285
  Svelte compiler warnings, the >500kB chunk warning and lint
  warnings fixed at root; dashboard tab views are lazy-loaded
  chunks and hidden tabs no longer ship (entry JS 1864→303kB,
  dist 3616→3057kB); web tooling is full Vite+ (`vp lint/fmt/
  check/test`, type-aware lint, 1298 web tests passing); Rust
  release profile is fat LTO + panic=abort + full strip.

### Added

- Dashboard writes from 9router-go handlers: settings
  PUT/PATCH, combos CRUD + smart preview/load/reconcile,
  models custom/disabled/auto-disable/health/alias writes,
  cache deletes, model-breaker resets, console level/clear,
  playground chat, and system restart (real re-exec), all
  persisted over `config.json` and live-applied without a
  restart. Recorded 134/134 exact against the Go handlers.
  Keys CRUD/enforcement stays undecided and unimplemented.

- Dashboard usage/models `/api` reads from 9router-go handlers:
  usage stats/chart/dashboard/request-details/stream, models
  inventory/routable/meta/disabled/alias/health/caps/route-check,
  console logs (+stream), model breakers, cache/compression
  empty states. Recorded 2498 cases exact under rust-anything;
  cost stays 0 on the free lanes.
- `.gitattributes`: vendored `web/` no longer skews GitHub
  language stats.

- Dashboard UI vendored from 9router-go `web/` (Svelte 5, MIT,
  attribution in `web/README.md`), pruned to Zen/Kilo scope
  (unsupported tabs forced hidden, provider artwork pruned),
  built with Bun + Vite+ (`vp`) and embedded into the binary at
  compile time. `web/dist/` is never committed: CI/release build
  it on demand, a plain `cargo build` serves a placeholder at
  `/dashboard`. Serving mirrors upstream `web/embed.go` (SPA
  fallback, immutable hashed assets, precompressed variants);
  dashboard auth is off (`/api/settings/require-login`,
  `/api/auth/status`). The `/api/*` surface behind the pages
  lands in following units.

- Dashboard core `/api` reads from 9router-go handlers under
  rust-anything (2912/2912 exact, gate passed): settings
  (sanitized config passthrough, plugin toggles overlaid, no
  key material), synthetic OpenCode Free + Kilo Code
  connections, provider catalog, combos, empty
  keys/nodes/notifications, version/health, suggested-models
  behind an exact two-URL allowlist. Usage/models reads and
  writes land in following units.

- Dashboard READ APIs + activity recording, ported from
  bansos-router-go under rust-anything (3713/3713 exact, gate
  passed, fuzz 204/204 + 201/201 + 4054/4054 + 4057/4057),
  landed as `router-server::{dashboard,activity}`: `GET
  /health`, `/bansos-go/status|config|logs|doctor|relay|usage|
  events` under the bansos prefix (config/logs/doctor
  loopback-only; settings views never expose keys), doctor-lite
  (`update: null`, `harnesses: []`), and completed/error forward
  activity persisted as month JSONL + day rollups. Backup,
  adapters, autostart, write endpoints and the UI bundle remain
  unported.

- Combo failover execution + same-model retry enforcement:
  `combo/<name>` requests walk members in order (else
  closest-shape failover), 429/5xx retries with
  Retry-After/backoff inside the stored retry budget, cooldown
  parks, capability/envelope/stream-error failover and security
  gates, ported from bansos-router-go under rust-anything
  (3055/3055 exact, gate passed, fuzz 219/219 + 219/219 +
  2389/2389 + 2400/2400), landed as `router-server::failover`.
  Sandbox probe: Zen 429 failed over to Kilo 200.

- Storage/config foundation: `<data_dir>/config.json` load and
  normalization ported from bansos-router-go under rust-anything
  (2441/2441 exact, gate passed, fuzz 172/172 + 177/177 +
  3630/3630), landed as `router-core::config_store` (retry,
  combos, plugins config, security config, body-size cap,
  atomic JSON write, effective port/bind, start args, config
  warnings). Env/`--port` still win; the file's bind/port apply
  only when explicitly set, so zero-config defaults are
  unchanged. `doctor` prints the stored config and warnings,
  `/api/providers` carries a config summary (Kilo key never
  exposed), combos list as `combo/<name>` in `/v1/models`
  (failover execution is a later unit), and Kilo key/models
  fall back to the file when env is unset.

- `POST /v1/responses` (plus `/responses` alias): Responses turn
  lowered to chat (recorded 653/653 exact, gate passed), forwarded
  over Zen/Kilo lanes, reply raised via `RenderResponse` or the
  Responses stream encoder.

- Translator sub-unit B: stream + Anthropic ported from
  bansos-router-go under rust-anything (3223/3223 exact, gate
  passed, fuzz 170/170 + 158/158 + 4685/4685), landed as
  `router-translator::{anthropic, caller_tools, stream}` and wired
  into the server: responses-wire reply decode, injected-tool-call
  filter on streamed chat, forced-stream fold for non-stream chat,
  and `POST /v1/messages` (non-stream + streaming). Sandbox probe:
  messages/chat 200 both modes.

- Translator sub-unit A: responses encode/decode (non-stream)
  ported from bansos-router-go under rust-anything (1893/1893
  exact, gate passed, fuzz 1454/1454 + 1450/1450 + 2876/2876),
  landed as `router-translator::responses` and wired into the Zen
  executor's responses-wire outbound (zen-executor re-recorded
  912/912). Stream translation and Anthropic are next.

- Kilo free lane: catalog classification (`:free` twin dedupe,
  extra-id gating), config/headers/pace ported from
  bansos-router-go under rust-anything (1581/1581 exact, gate
  passed, fuzz 236/236 + 236/236 + 2395/2395), landed as
  `router-providers::kilo` and wired into the server (merged
  `/v1/models`, paced Kilo chat). Sandbox probe: 15 Kilo models
  live, chat 200.

- Zen live gate device-verified on Termux 2026-12-22: catalog live,
  chat 200 streaming with zero rotations.

- `9router-rs start --bg` / `stop` / `status`: background daemon
  with pid + log files in the data dir; `start --bg` verifies the
  child stayed up and the port answers before claiming success.

- Zen lane wired into the server: `GET /v1/models` (live catalog
  fetch, seed fallback) and `POST /v1/chat/completions` (attempt
  build + 429 rotation executor over the Bun-fingerprint client).
  Device A/B steps in `docs/DEVICE-AB.md`.


- Sixth ported unit: Zen executor cores (max-token clamp,
  retry-after parsing, client error mapping, attempt build, catalog
  fetch classification) from bansos-router-go, recorded/diffed/gated
  with rust-anything (768/768 exact, fuzz 306/306 + 303/303 +
  1566/1566), landed as `router-providers::zen_executor` with the
  async 429 fingerprint-rotation driver.


- Fifth ported unit: Zen request transforms (fingerprint read+shell
  tools, `<env>` system prompt, edit to `apply_edit`, read path-key
  normalization, gated-tool restriction with `mcp__bansos__`
  aliasing, history/`tool_choice` retargeting, responses sanitizing,
  retry shape, bridged-call restoration) from bansos-router-go,
  recorded/diffed/gated with rust-anything (891/891 exact, fuzz
  603/603 + 600/600 + 1660/1660), landed as
  `router-providers::zen_transform`.


- Fourth ported unit: Zen identity/headers (UA pin/pool, session and
  request id layout, identity file + load state machine, opencode
  header shaping, fingerprint rotation, SQLite row selection) from
  bansos-router-go `internal/upstreams`, recorded/diffed/gated with
  rust-anything (1648/1648 exact, fuzz 840/840 + 845/845 +
  3530/3530), landed as `router-providers::zen_identity`. Recording
  injected the full identity state and normalized minted values;
  burned-session passthrough is discarded before the rotated identity
  fills headers, UA precedence is env pin > rotated pool > caller >
  fallback, and authorization defaults to `Bearer public`.


- Third ported unit: Zen catalog classification (`ZenEntryIsFree`,
  `ZenModelFromIndex`, seed catalog, listing/index merge, catalog
  filter loop) from bansos-router-go `internal/upstreams`,
  recorded/diffed/gated with rust-anything (1022/1022 exact, fuzz
  990/990 + 991/991 + 1855/1855), landed as
  `router-providers::zen_catalog` over the new native
  `router-translator::value` (jsonv shape with `undefined` and JS
  coercions). Diff caught jsonv `AsString` returning number literals
  as text; fuzz caught Go amd64 float→int overflow semantics.


- Second ported unit: ordered JSON marshal (Zen gate body shaping)
  from [bansos-router-go](https://github.com/jamesandrs/bansos-router-go)
  `internal/server/ordered.go`, recorded/diffed/gated with
  rust-anything (851/851 exact, fuzz 820/820 + 815/815 + 1256/1256),
  landed as `router-translator::ordered`. Recording went through
  exported wrappers in a throwaway bansos copy (the originals are
  unexported); the native `Value` keeps number literals byte-exact,
  which `serde_json` cannot promise.

- First ported unit: jsonv string core (`AppendString`, `Units`,
  `SliceText`) from
  [bansos-router-go](https://github.com/jamesandrs/bansos-router-go),
  recorded/diffed/gated with rust-anything (208/208 exact, fuzz
  316/316), landed as `router-translator::json_string`. Zen/Kilo lanes
  record from bansos-router-go (device-verified); the original
  9router-go Zen free lane does not work.

- Workspace foundation: `router-core` (zero-config env configuration),
  `router-providers` (Zen free + Kilo free registry, Bun-exact TLS
  fingerprint client via wreq/BoringSSL), `router-server` (axum
  `/healthz`, `/api/providers`), `router-cli` (`serve`, `doctor`).
- Logo (`assets/logo.svg`, `assets/logo.png`).
- Porting rules and unit ledger (`docs/PORTING.md`): every behavior is
  ported from [9router-go](https://github.com/luqman-v1/9router-go) under
  [rust-anything](https://github.com/erkamyaman/rust-anything) record /
  replay / gate, Zen free first, Kilo free second.
- Latest-dependency policy with Dependabot for Cargo and GitHub Actions.
- Repo ecosystem: issue/PR templates with parity-evidence checklist,
  CODEOWNERS, SECURITY / SUPPORT / CODE_OF_CONDUCT, ADRs, roadmap,
  `justfile` task runner, pre-commit hooks (latest revs), cargo-deny,
  Dockerfile + compose, manual-dispatch CI and tag-driven release
  workflow with checksums and changelog-sourced categorized notes.
