<p align="center">
  <img src="assets/logo.svg" width="160" height="160" alt="9router-rs logo">
</p>

<h1 align="center">9router-rs</h1>

<p align="center"><b>9Router, rewritten in Rust — checked against the original at every step.</b></p>

9router-rs is a Rust rewrite of [9Router](https://github.com/decolua/9router),
the LLM routing gateway that connects coding tools to free and paid model
providers behind one OpenAI/Anthropic-compatible endpoint. It is ported from
[9router-go](https://github.com/luqman-v1/9router-go), the Go implementation,
with the original [9Router](https://github.com/decolua/9router) as the
behavior reference where the two differ. The Zen free and Kilo free lanes
are ported from [bansos-router-go](https://github.com/jamesandrs/bansos-router-go)
instead: it is device-verified against those gates, and the original
9router-go Zen free lane does not work.

This is not a line-by-line copy and it does not reuse either project's
repository layout or configuration. The crate structure, tooling and
conventions here are our own (see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md));
what is preserved exactly is behavior, proven unit by unit with
[rust-anything](https://github.com/erkamyaman/rust-anything): record what the
original does, replay the same inputs against the Rust port, and gate the
result before a unit is called done (see [docs/PORTING.md](docs/PORTING.md)).

## Status

Working gateway, pre-1.0: the first tagged release is still being
prepared, so install from a release archive once one is published, or
build from source below. What works today:

- **Free lanes, zero config:** OpenCode Zen (`oc/…`) and Kilo Code
  (`kc/…`) with live catalogs, the Bun-exact TLS fingerprint, and
  incremental SSE streaming on chat, Responses, and Anthropic messages.
- **API-key providers:** OpenAI, Anthropic, OpenRouter, Gemini,
  TokenHarbor, Cloudflare Workers AI (`cf/…`), GLM Coding Plan
  (`glm/…`), Ollama Cloud (`ollama/…`), Ollama Local (keyless,
  loopback), and custom OpenAI/Anthropic-compatible nodes.
- **OAuth providers:** Kiro (`kr/…`) and MiniMax Code/Global
  (`mmc/…`/`mmg/…`) with one-click login, quota tracking, and
  per-connection usage.
  Qoder/Qoder CN/Team (`qd/…`/`qdcn/…`/`qdteam/…`) sign-in, model
  sync, quota, and daily check-in are in; Qoder inference is not yet.
  The Antigravity (`agy/…`) direct lane is removed: stored
  credentials purge on load, dead combo/cache/disabled refs
  prune, historical request-log labels keep their name/icon,
  and the `agy/` prefix / `antigravity-cli` id are not reused.
- **Routing:** combos with failover and model parking, fusion
  execution, intra-provider key/account failover (same provider
  only, priority order; `disableFallback` stops cross-provider/
  model fallback, never same-provider key/account failover or
  Warp egress rotation), per-API-key governance
  (rate/context/session limits, plans, key templates), media
  endpoints (embeddings, images, TTS/STT,
  rerank, moderations).
- **Warp rotation (opt-in):** own Rust MASQUE egress rotation for
  quota-burnt free lanes — no WireGuard, no Go. The Warp pool is
  shared, so it escapes a burnt IP without guaranteeing fresh quota.
  Two rotation regimes: Warp off, Zen identity
  rotation only (max 3, daily/long waits surface);
  Warp on, egress hops (60 hops / 180s) with burn
  only on quota-shaped 429. Fresh registration
  prefers a new /64 but may accept a burnt /64
  best-effort after bounded retries. Bun-exact TLS
  is variant 0 only; variants 1-3 deliberately
  drop MLKEM/session-ticket for rotation diversity.
  One global rotation gate (shared active egress;
  per-lane gates would race the accept), proactive
  due rotations retry after the gate frees. Smart
  rotation: a proven-200 egress stays sticky until a
  429/error, then rotation continues inside the same
  client request (no resend) until a 200 again; on
  hop/deadline budget exhaustion the upstream 429
  surfaces verbatim.
- **Dashboard + observability:** embedded Svelte UI at `/dashboard`,
  provider setup tutorials, quota tracker, playground, detailed
  request logs (correlation id, TTFT, redacted payloads/headers),
  retention controls, token saver (Caveman + RTK), guardrails, evals.

Known gaps and pending decisions (Qoder inference, ZCode/Claude/Codex/Copilot
lanes, omp TypeScript extension, device legs still owed) are listed in
[docs/PORTING.md](docs/PORTING.md#known-gaps-and-divergences) — that
file is the source of truth for what is actually done.

## Install from a release

Download the archive for your platform from the GitHub Releases page
(`9router-rs-vX.Y.Z-<target>.tar.gz`, or `.zip` on Windows), verify it
against its `.sha256` file, unpack, and run the binary — it bundles
the dashboard and needs no other files:

```bash
sha256sum -c 9router-rs-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz.sha256
tar -xzf 9router-rs-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz
cd 9router-rs-vX.Y.Z-x86_64-unknown-linux-gnu
./9router-rs doctor   # resolved config + provider lanes
./9router-rs serve    # http://127.0.0.1:20128/dashboard
```

Each archive also carries `README.md`, `LICENSE`, and `NOTICE`.
Android/Termux arm64 uses the cross-compiled artifact instead; see
[docs/ANDROID-TERMUX.md](docs/ANDROID-TERMUX.md) for install,
checksum/attestation verification, and rollback.

**Upgrade:** stop the old binary (`9router-rs stop`), verify the new
archive's checksum, replace the binary, start again. State in
`~/.9router-rs` (or `ROUTER_DATA_DIR`) is kept and migrated in place;
keep the previous binary until the new one passes `doctor` and a
test request, so rollback is just swapping it back.

## Quick start (from source)

```bash
cargo run --release -- doctor   # resolved config + provider lanes
cargo run --release -- serve    # HTTP router on 127.0.0.1:20128
```

Configuration is optional: `ROUTER_HOST`, `ROUTER_PORT` and
`ROUTER_DATA_DIR` come from the process environment (state defaults
to `~/.9router-rs`, so `start --bg` / `stop` / `status` need no env
setup). On first `serve`/`start` the binary also generates
`<data_dir>/.env` (mode 600, with a generated vault master key) and
loads the known keys from it on later launches; the process
environment always wins and the file is never overwritten. A fresh
install's dashboard login is on with the default password `123456`
— change it in Settings > Security; non-loopback binds are refused
until you do. Existing installs keep their login state untouched.

Or with Docker: `docker compose up --build` (port 20128, named volume
for data; the image builds the dashboard and health-checks `/health`).

Point a coding tool at `http://127.0.0.1:20128/v1` with any model id
from `GET /v1/models` (ids carry their provider prefix, e.g.
`oc/<model>`, `kr/<model>`, `combo/<name>`). For oh-my-pi, run
`9router-rs connect --omp` (see [docs/OMP.md](docs/OMP.md)).

## Stack

Latest-everything policy: dependencies, plugins and tools are
resolved against crates.io/upstream at change time; Dependabot
opens bumps for cargo, web and Actions (pins such as the Rust
toolchain and `wreq` are deliberate and recorded in
docs/PORTING.md). CI is manual-dispatch, cold (no cache storage);
the Android artifact workflow pins Rust 1.100.1.

| Piece | Choice |
| --- | --- |
| Language | Rust, edition 2024, toolchain pinned in `rust-toolchain.toml` (bump deliberately) |
| Async runtime | [tokio](https://crates.io/crates/tokio) |
| HTTP server | [actix-web](https://crates.io/crates/actix-web) |
| Upstream client | [wreq](https://crates.io/crates/wreq) (BoringSSL) — Bun-exact TLS fingerprint |
| Storage | SQLite via [rusqlite](https://crates.io/crates/rusqlite) (bundled) |
| CLI | [clap](https://crates.io/crates/clap) (derive) |
| Serialization | [serde](https://crates.io/crates/serde) + [serde_json](https://crates.io/crates/serde_json) (`preserve_order`) |
| Errors | [thiserror](https://crates.io/crates/thiserror) in libraries, [anyhow](https://crates.io/crates/anyhow) in the binary |
| Logging | [tracing](https://crates.io/crates/tracing) |
| Dashboard | Svelte 5 + Vite, Bun package manager, embedded at compile time |
| Port verification | [rust-anything](https://github.com/erkamyaman/rust-anything) (`analyze` → `record` → `diff` → `gate`) |
| Checks | rustfmt, clippy (pedantic), cargo-nextest, cargo-deny, oxlint/oxfmt, vitest |

## Dashboard build

The dashboard is the [9router-go](https://github.com/luqman-v1/9router-go)
Svelte UI vendored under [`web/`](web/README.md), served at `/dashboard`
by the same binary. `web/dist/` is never committed: CI, release, and
Docker builds compile it with Bun + Vite before `cargo build`, so
release binaries always bundle the real dashboard.

```bash
cd web
bun install --frozen-lockfile
bun run build
cd ..
cargo build --release
./target/release/9router-rs serve   # http://127.0.0.1:20128/dashboard
```

A plain `cargo build --release` without the web build still compiles
and serves a placeholder at `/dashboard`; the API is unaffected.
Release builds use fat LTO + `panic = "abort"` + full strip. For a
device-local build tuned to the exact CPU (never committed, CI stays
portable): `RUSTFLAGS="-C target-cpu=native" cargo build --release`.

Web checks: `bun run check` (oxfmt check + oxlint type-aware +
typecheck, warnings denied), `bun run test` (vitest), `bun run lint`,
`bun run fmt` (oxfmt). See [`web/README.md`](web/README.md) for dev
mode, hidden tabs, and re-syncing from upstream.

## Development

```bash
cargo install just cargo-nextest cargo-deny rust-anything  # latest tools
just check        # fmt + clippy pedantic + tests + cargo-deny
just update       # cargo update (latest everything) + full check
scripts/check.sh  # same gate plus docs guard, release build, doctor smoke
```

Architecture, porting status, and decision records live in
[docs/](docs/README.md). Contributing rules are in
[CONTRIBUTING.md](CONTRIBUTING.md); security reports go through
[SECURITY.md](SECURITY.md), never a public issue.

## Credits

- [9Router](https://github.com/decolua/9router) by
  [decolua](https://github.com/decolua) and contributors — the original
  project this rewrites.
- [9router-go](https://github.com/luqman-v1/9router-go) by
  [Luqmanul Hakim](https://github.com/luqman-v1) — the Go implementation
  this port records behavior from; its Svelte dashboard (`web/`) is
  vendored here under MIT with attribution in
  [`web/README.md`](web/README.md).
- [bansos-router-go](https://github.com/jamesandrs/bansos-router-go) —
  the device-verified Zen/Kilo free-lane implementation this port records
  those lanes from.
- [rust-anything](https://github.com/erkamyaman/rust-anything) by
  [erkamyaman](https://github.com/erkamyaman) — the record/replay/gate
  tooling every ported unit must pass.
- [rtk-ai/rtk](https://github.com/rtk-ai/rtk) and
  [usque-rs](https://github.com/imYangliu/usque-rs) — adapted material
  attributed in [`NOTICE`](NOTICE).

## License

[MIT](LICENSE), with the original projects' copyright notices preserved
in [`NOTICE`](NOTICE).
