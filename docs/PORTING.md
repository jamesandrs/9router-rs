# Porting status

Current final status of the port only: what each area is ported
from, what is done, and what is knowingly missing or different.
History (unit diaries, dates, hashes, test counts) lives in git
history and the changelog, not here. Keep this file short: update
the status tables in the same change that moves an area, and
delete rows that stop being true.

## Rules

- **Rust only** outside the website UI (`web/`, Svelte/TypeScript).
  No Go, TypeScript, or other-language sidecars, proxies, or VPN
  helpers — including for Warp: no WireGuard transport or code.
  The one named exception is the MASQUE registration bootstrap
  string (`tunnel_type=wireguard` with a dummy key, immediately
  patched to MASQUE); it is an API shape, not a transport.
- **rust-anything for every ported behavior.** Record what the
  source does, replay the same inputs against the Rust port, and
  pass `gate` before a unit is called done. Hand-copied behavior
  without a recording does not land. Where a source's license
  bars reuse, the port is clean-room: behavior similar, code our
  own, and the table below says so.
- **Behavior parity over structure parity.** Crate layout,
  config, and conventions are our own; observable behavior is
  preserved and proven. Deliberate divergences are listed under
  Known gaps, never silent.
- **Latest everything.** Dependencies, plugins, tools, and the
  toolchain track their latest release, resolved against the
  registry at change time. The exact pins that remain (toolchain,
  `wreq`) are pinned because they are the latest usable release;
  a held bump records its reason here.
- **Zero-config defaults** for the free lanes; no manual API-key
  or env setup where the software can configure itself.
- Recordings and fixtures use synthetic inputs only — no real
  keys, sessions, or user traffic. Raw evidence trees are not
  committed; summarize the result in the status table instead.

## Sources per lane

| Area | Recording / behavior source | Notes |
| --- | --- | --- |
| Zen free (`oc/`) + Kilo free (`kc/`) | [bansos-router-go](https://github.com/jamesandrs/bansos-router-go) | Device-verified against those gates; the [9router-go](https://github.com/luqman-v1/9router-go) Zen free lane does not work, so it is a secondary reference here, never the recording source. |
| Core gateway, translator, storage, dashboard API, combos/fusion, tokensaver, guardrails, governance, media, custom providers, OAuth core | [9router-go](https://github.com/luqman-v1/9router-go), with [9Router](https://github.com/decolua/9router) as reference where they differ | Dashboard UI vendored from 9router-go `web/` (MIT) — see [../web/README.md](../web/README.md). |
| Kiro (`kr/`), Antigravity (canonical provider `antigravity-cli`, model prefix `agy/`; legacy `antigravity`/`ag/` spellings heal) | 9Router / [OmniRoute](https://github.com/diegosouzapw/OmniRoute) behavior, checked firsthand | Neither reference had the correct Kiro callback; ours is proven against the real flow. Antigravity ships the embedded installed-app client pair for one-click login like the references, with manual override. |
| API-key providers: OpenAI, Anthropic, OpenRouter, Gemini, TokenHarbor, Cloudflare Workers AI (`cf/`), GLM Coding Plan (`glm/`), Ollama Cloud (`ollama/`) | Each vendor's official API | Official endpoints and keys only; no impersonation of another product's plan or client. |
| Warp MASQUE rotation | Own Rust port of the L4/CONNECT-IP subset shape in [usque-rs](https://github.com/imYangliu/usque-rs) (MIT, attribution in `NOTICE`) | pi-bansos (open source, mechanics/logic used fully at e0704a9, ported Rust-native with attribution in `NOTICE`; no wgcf/wireproxy sidecars), opencode-infinite, opencode-hop, Aether, warpeer-rs are behavior reference only — no code taken (licenses bar it or are absent). bansos-router-go GPL-3.0-only claim flagged for license audit: Zen/Kilo lanes are clean-room behavior ports until verified, no code copy into this MIT tree. |
| RTK tool-output compression | [rtk-ai/rtk](https://github.com/rtk-ai/rtk) Apache-2.0 parts at the pin in [rtk/README.md](rtk/README.md) | BUSL-1.1 parts (`engine/`, `proxy/`, `plugin/`) are never copied; clean-room from behavior where needed. |
| Detailed request logs / observability | OmniRoute-shaped contract, audited firsthand | Pending rows, provider-attempt legs, client/provider payloads where captured; gaps below — not OmniRoute parity. |
| Pricing / model caps | models.dev synced catalog + provider listings | Synced overlay is the single source for caps and pricing. |

## The rust-anything loop

Per unit, using
[rust-anything](https://github.com/erkamyaman/rust-anything)
(latest, always):

```bash
cargo install rust-anything
rust-anything analyze <source>     # ranked units, readiness, risks
rust-anything bridge <source> <unit>
rust-anything record <crate>       # what the original returns/throws/prints
# write the Rust unit
rust-anything diff <crate>         # replay the recording against Rust
rust-anything gate <crate>         # behavior + build + tests + review checks
```

A unit is done when `gate` passes. The gate report names what
the recording did not cover; that uncovered part goes in Known
gaps below, not waved away. For whole-server behavior (streaming
frames, error reshaping, header order) the `app` commands
(`app capture`, `app replay`, `app shadow`) are the equivalent
loop against the running source server.

Local verification is part of the loop, not a substitute for it:
fresh isolated data-dir `serve` smoke reproducing the device
legs, `cargo fmt --check`, clippy pedantic `-D warnings`, tests,
and the affected parity gates — before commit, on every branch.
A device batch is sent only after the same legs pass locally.

## Current status

"Landed" = on main with local gate evidence; it is not
device proof. Rows below owe the on-device leg listed
under Known gaps until a device probe passes them.

| Area | Status |
| --- | --- |
| Workspace / CLI / server | Landed, device pending. Five crates (see [ARCHITECTURE.md](ARCHITECTURE.md)); `serve`/`start --bg`/`stop`/`status`/`doctor`/`auth`/`warp`/`connect --<tool>` (claude-code/codex/opencode/droid/crush/kilo/cline/pi/omp config writers, per-slot model flags, `--dry-run`, preserve-existing merge; shapes from 9router-go clientconfig); zero-config state in `~/.9router-rs`, generated `<data_dir>/.env` (mode 600, vault master key), fresh-install dashboard login on with a default password that must be changed before non-loopback binds. |
| Zen free + Kilo free lanes | Landed, device pending. Live catalogs, Bun-exact TLS fingerprint (`wreq`/BoringSSL), ordered-JSON body shaping, identity/tool transforms, incremental SSE, per-egress-/64 UTC-day quota windows scoped per provider/model, 429 classification (quota burns+hops, session/transient hops clean, shape-invalid/no-retry surfaces), TLS fingerprint variant bound to the minted identity + egress epoch (fresh mint never reuses the previous variant) + UA pool applied on rotation with the count persisted across restarts, burned sessions kept in a bounded TTL set, identity-rotation retries jittered. Published ids `oc/<bare>` / `kc/<bare>`. JA4 evidence is a local raw-ClientHello capture test (`ja4_local_client_hello_capture`: 17 ciphers, 12 extensions + SNI = 13, ALPN `http/1.1`, i.e. `t13d1713h1` with a domain SNI) — never an echo service behind a TLS-intercepting proxy, which would report the proxy. Kilo is a single synthetic lane, not an account walk: one persisted machine identity, caller session header or persisted task id (fresh task id minted per Warp hop, machine stable), request pacer, operator header overrides on this lane only, quota window rolling hour per egress/model (not Zen's UTC day); `providerStrategies` round-robin therefore has no Kilo/Zen candidate list to rotate — it rotates the multi-account walks (custom, Antigravity, Kiro, Qoder, MiniMax). |
| Translator | Landed, device pending. OpenAI chat, Responses, and Anthropic messages in both directions, streaming and non-streaming, tool/thinking/media history repair. |
| Streaming (SSE) | Landed, device pending. `stream:true` commits live and delivers incrementally on chat, messages, and Responses, all lanes including combos/fusion legs; no buffered-whole-body delivery. Frame/drain/peek buffers are capped, committed producers have idle/total timeouts, and detailed-log capture is observability-gated and bounded. |
| Combos / fusion / failover | Landed, device pending. Combo failover with same-model retry, transient classification and model parking (including 5xx), fusion/smart execution with capped legs, Antigravity `agy/` combo lane (legacy `ag/` heals), capacity/tokenmaxxing/random strategies honoured (others warn, stored order), judge disabled-filtered, single-answer fusion serves panel reply without re-dispatch, smart classifier sees latest user turn only, reasoning priced as completion subset and `-free`/`:free` at zero, per-key governance (TPM/RPH/RPD, context limit, queue timeout, session caps, plans, key templates). Transport: pre-response connect failures (DNS/TCP/TLS/proxy) redial the identical request on a fresh client (Zen/Kilo/custom/Kiro/Antigravity/MiniMax direct lanes; Warp rotates egress instead), errors name the transport kind (Zen full cause chain), live streams carry no 120s total timeout (producer idle 180s/total 1800s, client keepalives), disable-fallback holds 120s for the first frame instead of ending a thinking upstream at 20s, EOF without `[DONE]`/finish records `stream_truncated`, `[DONE]` flushes the lane terminal and completes ok without waiting for upstream EOF (disconnect/timeout/cut after finish/`[DONE]` delivered records ok, not 499 `client_disconnected`), MiniMax buffered chat bound 120s with named mid-body-cut 502. Global `disableFallback` stops cross-provider/model fallback only: stored combo head only (no smart/strategy ordering or rotation-counter advance), one Antigravity host / Kiro endpoint, Warp egress rotation and Zen identity minting per hop still run (same model/provider); keys/accounts inside the same provider still fail over in priority order on every lane (custom/API-key, Kiro, Antigravity, Qoder, MiniMax, streaming included), with cooldown skip; dead routing settings (`fallbackStrategy`, `forceFallback`, `comboMemberAttemptCap`) drop on write and their controls are removed, `disableFallback` writes are bool-validated and canonicalized. |
| Providers — Free | Zen, Kilo (above), plus OVHcloud AI (`ovh/`, optional-API-key OpenAI-compatible lane — anonymous without a key, sealed Bearer key with intra-provider failover when set from bansos-router evidence only, built-in custom node with locked direct base — never Warp/relay, seeded 17-model catalogue with caps, live `GET /models` sync filtering non-chat/contextless rows with seeded caps and live context winning, thinking-control fields stripped, 429 `Retry-After` connection park, intra-provider walk only, no quota API — bare rate-limit note; key check surfaces the upstream message, sync keeps seeded catalogue on pre-dial failure and retries a rejected keyed listing anonymously, synced list renders once with no Custom Providers duplicate; sync menu offers all/free-only — anonymous listing is the free set, keyed listing merges paid keyed-only rows, free-only filters them). Unknown live chat rows publish on listing evidence alone; bansos also probes unknown ids with a 1-token chat turn before publishing, which this lane does not (no probe burn). |
| Providers — API key | Landed, device pending: OpenAI, Anthropic (OpenAI-compatible surface), OpenRouter, Gemini, TokenHarbor, Cloudflare Workers AI (per-connection Account ID, locked `api.cloudflare.com` template, `models/search` sync publishing every Text Generation row, curated free-allocation allowlist rows flagged free and the rest paid so the free/all sync toggle decides; per-connection model sync union for builtin/custom nodes (failed connection keeps last-good in the union); validate returns the listing model ids; one caps resolver (listing, models.dev, manual row, override) feeds caps, `/v1/models`, inventory and meta), GLM Coding Plan (Z.ai coding endpoint, static fallback catalog), Ollama Cloud (colon-tag ids), Ollama Local (keyless, exact `http://127.0.0.1:11434/v1` allowlist, explicit private-networking opt-in + dashboard login, base locked, never Warp-routed), plus custom OpenAI/Anthropic-compatible nodes. Gemini chat bodies normalize to the OpenAI-compatibility wire shape (effort clamped to the accepted ladder, output cap 65,536, thought signatures preserved). Categories ordered Free, API, OAuth; no duplicate rows. Custom model output cap is listing truth only — a listing that omits it, or echoes the whole context window as max output, leaves the cap unknown (ctx-only display, no static per-id stamp or floor beside a known context; baked equal snapshots heal, pre-fix sync caches heal on load and resync on serve). Custom chat declared output budget clamps down to the catalog cap before dialing (never raised, unknown cap verbatim); same-model retry honours a body-only "retry after N seconds" wait, not just `Retry-After` headers. |
| Providers — OAuth / Auth | Landed, device pending: OAuth core (PKCE, loopback + paste flows), Kiro (device + social portal, real-account verified; canonical conversation — system inside first user turn, merged alternating history, paired tool use/results with orphan flattening, sanitized tool specs, Q/CodeWhisperer/runtime surface fallback on 400/404), Antigravity (canonical `antigravity-cli`/`agy/`, legacy `antigravity`/`ag/` rows, combos and routes heal; embedded client, callback + paste, project auto-recovery, account selection owners-first with auth-failure failover to the next signed-in account and refresh reload-under-lock, tiered Gemini thinking levels, bare tier catalog ids mapped to served wire ids, bare-429 (`RESOURCE_EXHAUSTED` without quota markers) content refusals retried once same model/account/host with systemInstruction folded into contents, streamed tool-call ids unique per turn (upstream `functionCall.id` preserved, synthesized ids never repeat across SSE frames), tool parameters sanitized to the Gemini schema proto — union types collapse to one type plus `nullable`, compositions/`$ref`/`const` resolve, unknown JSON-Schema keywords drop). Account email stored; re-login replaces credentials on the same row and preserves its enabled/disabled state. Enable/disable, reorder, and delete work for every account kind (free, API-key/custom, OAuth); disabled accounts leave routing and model listing. Provider-models resolves per-account connection ids (`kiro-<hash>`, `antigravity-<hash>`) to the account lane; connection create accepts node-prefix, built-in node-id, and `apiKey`-casing spellings. Default-off ToS acknowledgement for Kiro/Antigravity. A 403 from Antigravity is permission (project/model/tier), surfaced verbatim after per-host failover, never relabeled a credential 401; failed failover attempts record as request-log legs beside the final row. WorkBuddy (`wb/`, OAuth device flow, per-account `/v3/config` catalogue with media-only rows dropped, body/history/schema repair + conversation-attribution headers, frequency-limit 6004 as 429) — intra-provider account failover only, forced upstream stream buffered/folded (no live commit), refresh via `X-Refresh-Token` envelope. CodeBuddy CN/Intl are not offered; stored CodeBuddy connections/catalog/combo/disabled/alias/allowlist refs heal as dead on load and never dial. Claude/Codex/xAI/GitLab PKCE shells have no inference/models/quota lane: new connects answer named 501 (existing rows keep refresh/delete); lanes remain decision-pending (below). |
| Quota / usage | Landed, device pending. Per-connection usage quota for supported providers; built-in API-key connections join the quota tracker rows (no fabricated balance where no usage fetcher exists), Kiro/Antigravity project + quota tracking (free-tier Antigravity shows summary windows only, never misleading 100% per-model listing rows; Antigravity buckets carry `family`/`familyLabel`, Gemini vs Claude/GPT separate, guide separates Google sign-in / manual-Enterprise project / Gemini API-key provider), synced caps (context/output/thinking ladder to `xhigh`/`max`) unified across provider page, model settings, and `/v1/models`; MiniMax Code/Global quota (signed workspace+membership merge, credits balance string-or-number, M Plan interval/weekly percent windows from `coding_plan/remains`, name-keyed quotas map, tracker rows web+server eligible, refused sign-in refresh-retry, credits refusal 402/403→429 preserving the upstream message incl. CJK quota words); WorkBuddy bare no-usage message (no usage endpoint published). |
| Dashboard | Landed, device pending. Vendored Svelte UI embedded in the binary (placeholder page when `web/dist` was not built), management API, provider setup tutorials, playground (grouped model picker, per-model thinking options, masked headers), quota tracker, request logs. Unsupported upstream tabs stay hidden (see web README). |
| Observability | Landed, device pending. SQLite activity store (ledger + request details), retention settings enforced (age/count/size, dry-run prune), detailed request logs: serving connection/account id, correlation id shared by combo/fusion legs, TTFT, stream chunk count, TPS, redacted bounded client request/response payloads, caps/effort/thinking snapshot, redacted headers, upstream error; Request Logs lives in Monitoring beside Console Logs, canonical `/dashboard/request-logs` (legacy usage paths alias), typed JSON/SSE payload envelopes with assembled message, OmniRoute stage-separated Payloads (client raw JSON in, translated OpenAI request, exact provider request, raw provider response, normalized OpenAI response, exact client body sent, pipeline error, provider/OpenAI/client stream chunks; uncaptured stages null, never relabelled; pending detail shows JSON in + caller headers live and follows completion/failure by correlation), server q/status filters (incl. `pending`), live pending rows merged into the list (running requests visible with elapsed and the ingress caps/effort/thinking snapshot, no 120s vanish), provider-attempt legs (provider/connection/model/status/error/duration/attempt index/start; inner lane legs merged by the attempt driver, client payload never relabelled as a leg payload), provider request payload + redacted headers captured at the exact dial on every lane (Zen/Kilo/custom/Kiro/Antigravity/MiniMax/media) and provider response payload on buffered legs and as raw stream chunks, payloads bounded at 1 MiB each (full in/out; over-bound truncates with marker, retention bounds total; bulk stats/list/rollup/startup reads are payload-free and stages load only for the one detail row opened, recent ring payload-free — a full store must never starve recording or OOM the daemon), Warp-routed marker + masked dispatch egressKey/epoch/resetAt per attempt/leg (truthful egress: lane enabled and actually dialed via Warp; MiniMax/Ollama-local never marked, pending rows unmarked) with row/detail chip and `q=warp` search, silent live-tail merge by id without table unmount, pause badge by id delta, mobile full-screen detail sheet, max detail records hard maximum 1000 (`maxRequestRecords` 1–1000, `0`/over-max heals/clamps to 1000, oldest pruned on write/startup/manual prune; age/size bounds drain likewise, ledger never auto-pruned; mode `off` records nothing incl. pending rows, `errors_warnings` keeps detail only for errors and warn rows (ok but degraded: failover/upstream error, same definition as the warn filter; clean successes ledger-only, pending rows still register), otherwise every request keeps its detail row and the retired `errors_only` value heals to `full` on read and on the next settings write; settings writes canonicalize/validate these keys; in-flight rows and the daemon console log are bounded; pause/new-rows poll and confirmed Clean; manual prunes/Clean and Compact Database run `VACUUM` + truncating WAL checkpoint so the on-disk total actually shrinks — a WAL-mode delete alone appends WAL frames/freelist and grows it), defaults to all recorded requests, the log table cannot be hidden by a stored panel arrangement, and legacy activity rows (Go status vocabulary, epoch stamps, NULL counters, corrupt meta) heal on read with unparseable rows skipped and warned, never blanking the log. Console log pause/resume. Log truth = client outcome: post-commit provider error frame before a valid finish records 502 `stream_error` with the upstream message, buffered >=400/error-frame/error-envelope replies record error rows, and post-record translation/fold failures amend the retained row (ring + detail + ledger) to the final client status; an error chunk after a valid finish is dropped (completed tool stream, DeepSeek nameless-delta shape repaired with synthesized `call_{index}` id + declared-tool name inference) and completes ok with `[DONE]`. Effort `max`/`xhigh` preserved on Anthropic-compatible (`output_config.effort` verbatim), MiniMax (M4 verbatim, other models thinking-budget ladder), Kiro (`additionalModelRequestFields`, upstream acceptance device-unproven), Qoder (`parameters.reasoning_effort`), Buddy (all spellings normalized to `reasoning_effort`), and custom passthrough; Gemini/Antigravity honest-clamp to `high`/`HIGH`. |
| Tokensaver / RTK | Landed, device pending. Caveman v5.1.0 caveman/ultracave/megacave prompts verbatim builtin (legacy lite/full/ultra/wenyan* resolve), dedup, compact, injection guard, Headroom built-in (in-process large tool-result compression) + external, RTK TOML filter catalog + handler families + user/project filters with SHA-256 trust; compound shell commands reduce to the one producing command (silent prefixes, wrappers, redirections, tail/head caps); marker/source/file-mutating segments and multi-producer/opaque shapes pass through so their output is never dropped; dead toggles (safe cleanup, custom system prompt, prompt/semantic cache, headroom autostart/code-aware/Kompress extras) removed — extras/process management stays a named 501 with no UI surface, headroom status reads not-installed/not-running while disabled, built-in compresses large tool results only with the RTK protected-tool set; compression analytics separates rtk/dedup/compact/headroom modes (RTK gain counts RTK categories only) and lists the latest 20 requests newest-first with per-filter counts; Mr.Clean (rawwff/mr-clean v2.0.0, MIT) builtin coding-only plugin with on-demand GoF/review references; style savers labelled unmeasured, no unmeasured savings-percentage claims, plugins default off with Apply Recommended opt-in; counts-only stats, fail-open, never-worse; repeat-history tool outputs served from a bounded in-memory compressed-text cache (4 MiB FIFO, digest+registry-generation keyed, raw/passthrough never stored) with an in-place walk, so per-turn overhead no longer scales with full history re-compression. |
| Guardrails / evals / hooks | Landed, device pending. Inbound/outbound/streaming enforcement, response-schema validation (no remote `$ref` dial-out), secret gate, privacy placeholders, mask-allow restore, evals store/runner/UI, operator pre/post-call HTTP hooks. |
| Media | Landed, device pending. Embeddings, rerank, moderations, image generations/edits, TTS, STT. |
| Auth / keys / vault | Landed, device pending. Client API keys with enforcement and governance, dashboard login (Argon2id), TOTP second factor (code verification throttled before verify once the per-IP failure bucket is at threshold — correct code waits out the window), AES-256-GCM credential vault (rotation re-wraps provider keys, OAuth access/refresh/data, and armed/pending TOTP secrets; partial sealed pairs and corrupt plan/template policies fail closed, never as plaintext/allow-all/unplanned), non-loopback bind refused until the default password is changed. |
| Warp rotation | Landed, device pending, opt-in. Own Rust MASQUE (HTTP/3 CONNECT + HTTP/2 CONNECT-IP, smoltcp netstack, pinned-SPKI mTLS); zero-config automatic 429 rotation until success within an efficient bound: reset-account automatic, quota-/64 burnt ledger (IPv4 exact) with countdown/cooldown, burnt candidates last-resort only, shortest-first reuse after expiry, bench/keypool prewarm, opt-in Kiro/Antigravity inference lanes. Current egress shown masked (`egress#…`) with colo in Settings; raw/stored IPs hidden. Per-model burnt rows and the quota-unit inventory (provider/model/state/served/reset, server-capped) render in the Warp panel. Burnt egress expiry is the exact per-IP upstream reset from its 429 (Retry-After/reset fields, stored per entry); nominal fallback Zen UTC midnight, Kilo rolling hour (legacy day-stored Kilo entries heal to burn+1h); default 60 hops/request inside a 180s deadline (old defaults 3/15 heal to 60; 15 fast pooled hops exhausted in ~3s, forcing ~8 client retries; reactive hops resample instead of accepting a known-burnt pooled egress). No region/country picker in config, steering, or status: it never moved egress. Proactive rotation is opt-in (default off: keep a working egress until 429/connect failure). Burnt ledger persists in `warp/state.json` with locked multi-process merge (union, latest expiry wins, expired dropped) and unique tmp writes; countdown rows name provider, model, parked (exact upstream reset) vs cooling (nominal window), reason, and requests served per quota unit; per-provider egress summary in status. Concurrent legs on one egress single-flight by epoch (one rotation, burn never lands on the fresh egress); registration pacing and rotation backoff are jittered. 429/403 triage classifies structured error codes first (quota burns provider+model scoped, transient hops clean with bounded in-place retry, policy/shape-gate surfaces, IP-flag 403 hops clean) on Zen, Kilo, and custom lanes. SOCKS/ProxyConnect tunnel failures (raw wreq chain and the spaced `proxy connect` transport label) rotate egress no-burn and retry in-request on every Warp-selected lane — Zen/Kilo, custom/builtin API-key (TokenHarbor/Gemini), Kiro/Antigravity inference (their 429 stays terminal account quota); a tunnel failure never parks the connection/key. Qoder/buddy/MiniMax dial direct and never resolve the Warp gate. Zen identity: burned sessions persist with reset parking, TLS variant + UA bind to the minted identity/egress epoch, caller session never clobbers the global identity, conversation affinity is preserved under quota-session rotation. Kilo task and machine ids rotate per hop; Kilo hop/terminal logs carry masked egress unit + epoch + budget. Re-burning a live burnt unit never extends its expiry (pool replenishes on schedule); Kilo lane park never blocks a clean active egress and its retry-after is the park lift, not the soonest reset. Kilo replay on Zen terminal 429 is automatic once a replay model is configured (`warp.kiloReplayModel`/env model; explicit `warp.kiloReplay:false` always wins; never under disable-fallback). Identity pool is wired env-gated (`ROUTER_ZEN_IDENTITY_POOL=1`, default off): new conversation root mints a pooled identity up to cap, bound root reuses, checkin on every send exit incl. live-commit failure, health/cooldown — affinity only, not a quota escape (quota is /64+model). No proxy/Tor chain: direct→Warp only. Wedge recovery: initial-build sentinel and rotation/fresh/prewarm slot marks are RAII-released on cancel/panic and stale-stolen after 90s, initial build is deadline-bounded (60s), rotation runs spawned under an owned gate (caller cancel cannot release it mid-rotation; panic caught, persist still runs), every tunnel leg (SOCKS handshake/DoH, H3 CONNECT submit, CONNECT-IP handshake/ready/open/pump) is time-bounded, a finished active SOCKS task is dropped and rebuilt on next ensure, poisoned std mutexes recover instead of disabling the hop deadline/cache. |
| omp (oh-my-pi) | Landed via discovery, device pending. `/v1/models` carries prefixes, reasoning ladder, modalities, and limits for `openai-models-list` discovery; combos included; `9router-rs connect --omp` writes the managed discovery block (optional default/smol/slow role pins); CLI Tools page shows the connect command + per-slot picker for every supported tool, omp guide moved there from Endpoint. See [OMP.md](OMP.md). No TypeScript extension (see gaps). |
| Android / Termux | Landed, device pending. Cross-compiled `aarch64-linux-android` artifact with checksum + provenance attestation; install/rollback in [ANDROID-TERMUX.md](ANDROID-TERMUX.md). |

## Known gaps and divergences

Only what is still true; remove entries as they close.

- **Decision pending — impersonation/ToS lanes:** Qoder/Qoder CN/Team device sign-in ported from 9router-go (local PKCE + nonce account-selection page, server-side session, deviceToken poll with pending/errorCode handling, userinfo identity incl. Teams org label, stable derived machine id, sealed connection); Qoder/Qoder CN/Team model sync ported from 9router-go (COSY-signed `/algo/api/v2/model/list` per account, PAT→job-token exchange, api2/api3/gateway host per token kind, display-name aliases, synced list publishes `qd/`/`qdcn/`/`qdteam/`); Qoder/Qoder CN/Team inference ported from 9router-go executor (per-account catalog model_config echo minus source, agent_chat_generation payload, WAF body encoding, COSY signature over encoded bytes, api2/api3/gateway host per token kind, envelope SSE unwrap/fold, billing 403, queue 503); Qoder/Qoder CN/Team quota read (per-site openapi sash `/sash/api/v2/me/usage` envelope primary — personal/organization/add-on/dedicated rows, org `cap` total, snake_case buckets, free `personal_standard` zero pool as 0 credits left, year-9999 expiry sentinel as no expiry — with `quota/usage` for enterprise envelopes and as fallback, PAT reads on the exchanged job token, re-authorize message on dead device token) and Qoder rows join the quota tracker; Qoder/Qoder CN/Team + MiniMax Code/Global daily check-in loops, ledgers and routes ported from 9router-go (MiniMax panel sends the required IANA `timezone_id`; Global ineligibility codes 1406010471/1406011050 classify as ineligible with the reason shown, envelope codes preserved on signed-call refusals); MiniMax Code/Global provider (device OAuth PKCE, refresh rotation, static models, mavis Anthropic chat, signed usage) ported; Copilot inference pending; ZCode Start Plan, Claude, Codex lanes not implemented. Antigravity sign-in methods listed (Google OAuth/manual-Enterprise project/import-refresh/Gemini API-key separate), revoke endpoint (Google upstream best-effort + local delete), refresh-status endpoint surfaces reconnect-required on 401-after-refresh.
  Each would impersonate another product's client or plan;
  none lands without an explicit maintainer decision. GLM ships
  only the official Coding Plan API-key lane, not ZCode.
- **Decision pending — omp extension:** no TypeScript omp
  extension; it would break the Rust-only rule. Discovery
  (`docs/OMP.md`) is the supported integration until that rule
  is revisited.
- **Device legs pending:** the fixup stack U1-U11 (providers
  caps/catalog/quota, Warp UTC burnt/picker removal, SSE caps,
  Request Logs System + parsed payloads + retention cap, UI/UX
  sweep + connect --omp, RTK/plugins/headroom builtin, combos/
  fusion/translator, media/security/config/CLI, OAuth gaps
  incl. Antigravity 401-after-refresh reconnect, quality/
  docs) plus Cloudflare/GLM/Ollama, Antigravity thinking,
  combo parking, Warp burnt-egress rotation, Ollama Local and
  PKCE refresh/ack are proven locally only and owe one full
  on-device probe. Local proof does not close a device leg.
  rust-anything record/diff/gate evidence is missing for the
  fixup stack and the device-probe fix slice after it (Qoder
  lane, custom caps/delete, keys priority/fallback/disabled,
  strict disableFallback, log prefixes, Antigravity usage,
  sw.ts) and the remaining-checklist slice (identity-pool
  affinity, Kilo automatic replay/hop identity, capture
  URL/masking, Kiro estimated usage, sw check script) and
  the WorkBuddy lane —
  no bridged unit in tree, admitted, not claimed.
  Those units are proven by targeted TDD tests against the
  audited roots, not by rust-anything replay.
- **Warp egress is a shared pool.** Rotation escapes a burnt
  egress IP; it cannot guarantee a fresh quota, because the
  pool is shared with every other Warp user. Country/region
  selection does not move egress and is not offered.
- **Observability scope:** client and provider request/response
  payloads plus redacted provider request headers are captured
  at the exact dial (see Observability above; uncaptured stages
  read as not-captured, never the client payload relabelled).
  Per-dial URL is captured as the `:url` pseudo-header (query stripped, secret headers masked at capture) on Zen/Kilo/custom/Kiro/Antigravity/Qoder/MiniMax dials; there is no resilience-action
  list, and upstream provider headers are not exposed to the
  playground. Not OmniRoute parity. Payloads are redacted and
  bounded.
- **OAuth remainder:** generic PKCE refresh, email backfill,
  and Codex account-claim capture are done; inference routing
  for Claude/Codex/xAI/GitLab/Copilot stays decision-pending
  (named 501 shells; upstream OAuth inference needs a
  separate ToS/impersonation decision, not silently dialed); Qoder
  inference is buffered (envelope SSE unwrapped/folded, no
  live commit, no queue polling — 10605 is a retryable 503,
  no attachment upload or context-tier/prompt-compat rewrites,
  catalog fetched per request)
  above, and chatgpt SIWC/loopback proxies plus xAI OIDC
  discovery are not finished. Kiro and Antigravity are
  complete.
- **WorkBuddy gaps:** No daily check-in exists for
  WorkBuddy in either reference (searched, including
  VansRouter), so none is implemented — no check-in
  endpoint is invented. Chat is buffered (forced
  upstream stream folded/re-emitted, no live commit)
  and dials direct (never Warp-marked).
- **Whizzler rejected (trial evidence):** whizzler
  v1.0.5 was trialled as a cargo replacement and is
  not adopted: `whizzler check` took 381s vs cargo
  358s on this tree (slower, not faster), its codegen
  failed on inline-asm `cmovz`, and it needs a
  nightly compiler plugin where this repo pins the
  exact stable toolchain (`rust-toolchain.toml`,
  1.100.1) for reproducible CI/Android artifacts.
  Cargo + clippy stay the dev/CI gate; do not
  re-pitch without new evidence beating all three.
- **File-size splits deferred:** several modules
  exceed the ~800-line cap; splitting them is
  deferred to a dedicated refactor slice, not
  folded into provider/fix work.
- **Native surfaces:** no native Gemini `generateContent`
  surface and no TokenHarbor Anthropic surface; both are
  reached through the OpenAI-compatible lanes.
- **Dashboard:** upstream tabs with no backend here (CLI tools,
  chaos, persona, plans, media providers, proxy pools, skills)
  stay hidden rather than stubbed. Legacy-path web shims from
  the folder refactor remain until a delete-capable pass drops
  them; no new imports from legacy paths.
- **Divergences kept on purpose:** 5xx combo heads park for
  60s (the bansos source does not park 5xx); AutoClaw was
  removed entirely;
  `/healthz` is not served (`/health` is the route).

## Adding a unit

1. Pick the source from the table above; if the lane is new,
   add its row (source, license, clean-room or adapted) first.
2. Record with rust-anything (synthetic inputs only), write the
   Rust unit, `diff` clean, `gate` passes. Name what the
   recording did not cover.
3. Verify locally like the device will: fresh isolated data
   dir, `serve` smoke over the unit's legs (API + `doctor`),
   fmt/clippy/tests, web checks if the UI moved. State the
   local evidence in the change description.
4. Update this file's status/gaps, `CHANGELOG.md` (user-facing
   net effect only), and any user docs the unit changes — in
   the same change.
5. Device leg last, small probe first; a full batch only once
   the shared root cause is cleared. Close the gap entry only
   when the device leg passes.
