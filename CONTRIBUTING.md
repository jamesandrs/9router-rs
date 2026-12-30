# Contributing

## Setup

Rust via [rustup](https://rustup.rs) — `rust-toolchain.toml` pins the
exact toolchain (bump deliberately, with the workflow inputs), then:

```bash
cargo install rust-anything cargo-nextest cargo-deny just   # latest, always
cargo run -- doctor
pre-commit install   # optional; hooks mirror the checks below
```

Dashboard work also needs [Bun](https://bun.sh):
`cd web && bun install --frozen-lockfile` (see `web/README.md`).

## Dev loop

```bash
just check         # fmt + clippy pedantic + nextest + cargo-deny
just update        # cargo update (latest everything), then just check
scripts/check.sh   # same gate plus docs guard, release build, doctor smoke
cd web && bun run check && bun run test   # when the UI moved
```

Verify locally first, like the device will: fresh isolated data-dir
`serve` smoke over the affected legs, not only unit tests. CI is
manual-dispatch confirmation, not the debug loop, and it stores no
caches.

## Porting a unit

Behavior comes from the per-lane source in
[docs/PORTING.md](docs/PORTING.md) through
[rust-anything](https://github.com/erkamyaman/rust-anything) —
record, replay, gate — as described there. Rust only outside
`web/`; where a source's license bars reuse, clean-room from
behavior. In the same change: update the PORTING status/gaps,
`CHANGELOG.md` (user-facing net effect only), and any user docs
the unit changes. No diaries, dates, hashes, or test counts in
docs. New crates are added when their first gated unit lands.

## Dependencies

Latest release of everything, always. Bump in the workspace
manifest (or `web/package.json`), run the full check suite plus
the affected parity gates, and record any held bump with its
reason in `docs/PORTING.md`.
