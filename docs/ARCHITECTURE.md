# Architecture

Our own layout, not a copy of
[9router-go](https://github.com/luqman-v1/9router-go)'s `internal/` tree or
[9Router](https://github.com/decolua/9router)'s Next.js structure. Behavior
is ported; structure is designed for Rust. What each area is ported from
and what is still missing lives in [PORTING.md](PORTING.md).

## Workspace

| Crate | Owns |
| --- | --- |
| `router-core` | Configuration (env + `<data_dir>/.env`), shared errors, ids, pricing tables, credential vault, SHA-256. No server IO. |
| `router-providers` | Zen free and Kilo free lanes: catalogs, request shaping, identity, the Bun-exact TLS fingerprint client (`wreq`/BoringSSL), model sync/caps. |
| `router-translator` | OpenAI chat / Responses / Anthropic message translation, ordered-JSON gate shaping, streaming frame translation, tool repair. |
| `router-server` | The actix-web HTTP surface and everything behind it: compatible API + dashboard/management routes, forwarding/failover, combos/fusion, built-in and custom providers, OAuth/Kiro/Antigravity/Qoder/MiniMax, Warp MASQUE rotation, SQLite activity store + observability, tokensaver/RTK, guardrails/evals/hooks, governance, auth/keys, embedded dashboard assets. |
| `router-cli` | The `9router-rs` binary: `serve`, `start --bg`, `stop`, `status`, `doctor`, `auth`, `warp`, `connect --omp`. |

There is no separate store or dashboard crate: persistence (rusqlite,
bundled SQLite) and the embedded web UI live in `router-server`, where
their only consumers are. Crates are added when a gated unit needs one,
not before — no stub crates.

The dashboard (`web/`, Svelte 5 + Vite, Bun) is vendored from
9router-go and embedded at compile time from `web/dist/` when present;
without it the binary serves a placeholder page and the API is
unaffected. See [../web/README.md](../web/README.md).

## Request path

Ingress (`routes/`) authenticates the client key and applies
governance, resolves the model/combo, then `forward/` runs attempts
through failover classification: transient errors park the model and
fall through to the next combo member; Zen 429s rotate session
identity and, when enabled, Warp egress; Kilo's task/machine
identity is stable (anonymous quota is per IP), so Kilo 429s
rotate Warp egress only. The translator shapes the upstream
body (ordered JSON where a gate checks it) and translates streaming
frames back incrementally — `stream:true` commits live, never
buffered whole. Every request lands in the SQLite ledger with a
request-detail row (correlation id, TTFT, redacted payloads/headers)
under the retention settings.

## Rules

- **Rust only** outside the website UI. No Go/TypeScript sidecars,
  proxies, or VPN helpers; Warp is an own Rust MASQUE port with no
  WireGuard transport (bootstrap string exception in PORTING.md).
- **Latest everything.** Dependencies, plugins, tools and the
  toolchain track their latest release. Dependabot opens the bumps;
  `cargo update` runs before a release; a bump that breaks a parity
  gate is fixed or held with the reason recorded in
  [PORTING.md](PORTING.md), never silently pinned forever. The exact
  pins are the toolchain (in `rust-toolchain.toml`, bumped
  deliberately with the workflow inputs) and `wreq` (latest release
  is the 6.0.0 release-candidate line and its BoringSSL `ClientHello`
  matches Bun exactly — any successor must re-pass the local
  fingerprint capture, never a public echo service behind a proxy,
  before it replaces it).
- **No unsafe.** `unsafe_code = "forbid"` workspace-wide.
- **Clippy pedantic** on, with the few shape-fighting lints allowed in
  the workspace manifest and nowhere else.
- **Behavior parity over structure parity.** When the source's shape
  and idiomatic Rust disagree, Rust wins and the recording proves the
  behavior did not move.
- **Zero-config defaults.** `9router-rs serve` works with no config
  file, no API key and no setup step for the free lanes; state
  defaults to `~/.9router-rs`.
- **Docs stay final-state.** PORTING.md and CHANGELOG.md describe
  current status and user-facing net effect only — no diaries,
  dates, hashes, or test counts. `scripts/check.sh` guards their
  size so they cannot regrow into logs.
