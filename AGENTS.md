# AGENTS.md

9router-rs: Rust rewrite of [9Router](https://github.com/decolua/9router),
ported from [9router-go](https://github.com/luqman-v1/9router-go), with
Zen/Kilo free lanes from
[bansos-router-go](https://github.com/jamesandrs/bansos-router-go)
(device-verified; 9router-go Zen free does not work). Credits and links
stay in the README; structure and config are our own. Current final
port status, sources per lane, and known gaps: `docs/PORTING.md`.

## Non-negotiables

- **Rust only** outside the website UI (`web/`). No external
  Go/TypeScript/other-language sidecars, proxies, or VPN helpers.
  For Warp specifically: no WireGuard transport or code — pure Rust
  MASQUE port; the registration bootstrap string is the one named
  exception (see `docs/PORTING.md`).
- **rust-anything for every ported behavior.** Record the original,
  replay against Rust, `gate` must pass before a unit is done. No
  hand-copied behavior without a recording; where a license bars
  reuse, clean-room from behavior and say so in `docs/PORTING.md`.
- **Docs are final-state only.** `docs/PORTING.md` carries current
  status and important gaps (including rust-anything port
  development), `CHANGELOG.md` the user-facing net effect. No unit
  diaries, dates, hashes, or PASS counts in either; update them in
  the same change that moves the behavior.
- **Latest everything.** Dependencies, plugins, tools, toolchain:
  latest release, always. Resolve against crates.io / upstream at
  the time of the change; do not copy a version from memory or from
  the source repos. Exact pins (toolchain, `wreq`) exist only
  because they are the latest usable release; re-verify the Bun
  `ClientHello` (local capture, never a public echo service behind
  a proxy) on any `wreq` bump.
- **Verify locally before commit, on every branch.** Fresh isolated
  data-dir `serve` smoke reproducing the device legs (API +
  `doctor`), `cargo fmt --check`, clippy pedantic `-D warnings`,
  tests, web checks when the UI moved. State the local evidence in
  the push report. Sandbox-vs-device discrepancies are reproduced
  locally or root-caused; no UI-only fix claims. CI confirms; it
  does not debug. No device batch until the same legs pass locally.
- **No CI cache storage, no per-commit builds.** Workflows are
  manual dispatch / tag only, failures report in the run summary,
  never as auto-opened issues. Workflow files are pushed by a
  maintainer; needed workflow changes are written into
  `docs/MAINTAINER.md` instead of edited directly.
- **Zero-config defaults** for the free lanes; no manual API-key or
  env setup steps where the software can configure itself.
- Mentions of the original or sister repositories are linked, first
  prominent mention per file; code spans and commands stay unlinked.
