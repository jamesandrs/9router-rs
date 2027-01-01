# RTK tool-output compression

9router-rs compresses tool output in-router with an adaptation of
[rtk-ai/rtk](https://github.com/rtk-ai/rtk) (Rust Token Killer): the
TOML filter catalog and command-handler families, reimplemented as
a fail-open, never-worse pipeline. This file is the pin, the license
boundary, and the current coverage — not a unit diary.

## Pin (one source, no HEAD mixing)

- Upstream: [rtk-ai/rtk](https://github.com/rtk-ai/rtk), pinned at
  **v1.4.0**, commit `53db0fe8254ac6589b4c7f8ff8e4d00b880a3a56`.
  Everything adapted is measured at that tag; nothing is taken from
  a moving HEAD.
- Method: read as text only; the original code was never built or
  run. Fixtures derive from its inline tests only, replayed through
  the rust-anything loop (see [../PORTING.md](../PORTING.md)).
- Re-pinning means re-measuring the catalog, fixtures, and license
  map at the new tag in one change — never mixing revisions.

## License boundary

| Path at pin | License | Rule for 9router-rs |
| --- | --- | --- |
| root crate `rtk` (`src/`) | Apache-2.0 | Adapt, with `NOTICE` attribution |
| `text/` crate | Apache-2.0 | Adapt allowed, same attribution |
| `engine/` incl. `engine/builtin/*.toml` | BUSL-1.1 | **Do not copy**; clean-room from behavior |
| `proxy/` (`rtk-proxy`) | BUSL-1.1 | **Do not copy**; out of scope |
| `plugin/` crate | BUSL-1.1 | **Do not copy** |

The BUSL Additional Use Grant covers production use as part of RTK
AI Labs' own `rtk` binary / `rtk-proxy` daemon only; it does not
cover 9router-rs. Where an expected output exists only in BUSL
areas, fixtures record a behavior-spec note, never copied text or
code. Root [`NOTICE`](../../NOTICE) carries the Apache attribution;
`builtin-filters.sha256` in this directory is the hash manifest of
the vendored filter files.

Adapted material: the 62 TOML filter definitions with inline tests
from `src/filters/`, vendored verbatim under
`crates/router-server/src/tokensaver/rtk/filters/*.toml`; inline
test fixtures under `crates/router-server/tests/fixtures/rtk/`;
filter-engine behavior from `src/core/toml_filter.rs`; command
families from `src/cmds/`.

## Current coverage

- **62 embedded TOML filters** (schema v1; builtin files carry no
  `schema_version` line — the build prepends and validates it;
  user/project files must declare `schema_version = 1`), each with
  inline-test fixtures replayed byte-exact under upstream verify
  trimming.
- **82 handler commands** across git/search/read, test/build/lint,
  and package/cloud/system families. The catalog API therefore
  lists 144 entries (62 TOML + 82 handlers) before custom sources.
  CLI-meta commands (`init`, `gain`, `config`, `discover`,
  `rewrite`, `bypass`, `verify`, `learn`) are excluded: the router
  sees tool results, it does not run commands.
- **User/project TOML filters** with SHA-256 trust: user filters at
  `<data_dir>/rtk/filters.toml`, project path from the
  `rtkProjectFiltersPath` setting, first-match order
  project → user → builtin, trust pins in
  `<data_dir>/rtk/trusted.json` (mode 600). An edited file is
  `changed` and silently skipped until re-trusted.
- **Config/stats:** plugin toggle `rtkEnabled` (default off),
  bypass header `X-9Router-Token-Saver: off|0|false|bypass`,
  per-filter sparse enable map `rtkFilterEnabled` (absent =
  enabled; only `false` entries for known ids persist), gain at
  `GET /api/analytics/compression` (`rtkGain`), catalog at
  `GET /api/tokensaver/rtk/filters`, test bench at
  `POST /api/tokensaver/rtk/test`, trust at
  `POST /api/tokensaver/rtk/trust`. `doctor` prints an `rtk:` line
  (enabled/disabled, catalog size, warnings, stats marker).
- **Stats** are counts-only on a unified bytes/4 estimator with a
  discontinuity marker: totals from before the estimator unification
  are not comparable, and the marker says so. No raw output is
  retained or logged.
- **Tool output only, never the prompt.** System/user/assistant
  text is never compressed, however command-shaped it looks. A
  result resolves against the tool call registered before it in
  history order (sequential pairing), so a reused call id cannot
  let a later shell command claim an earlier protected read/edit
  result, and a result with no preceding call passes through
  verbatim. Mirrored payload fields inside one result container
  (`output`/`text`/`content` carrying the same text) are replaced
  everywhere but counted once; identical outputs from distinct
  calls are memoized and counted per occurrence. The memo
  is a bounded in-memory cache shared across requests
  (agent histories resend identical tool outputs every
  turn): keyed by command/output digest plus registry
  generation and the disabled-filter set, capped at
  4 MiB of compressed text with FIFO eviction. Only
  compressed text is stored — raw and passthrough output
  never is — and nothing is logged or persisted.

## Divergences (deliberate, complete)

- Unknown command: passthrough. No content-detect fallback —
  command metadata is required.
- No exec/hooks/rewrite/init/discover/telemetry, no tee/recall raw
  store, no exit codes (unavailable in-router). Compound shell
  commands reduce to the one producing command whose output the
  tool-result blob is — silent sequence segments (`cd`, `export`,
  `true`, …) and `echo` markers around it, `tail`/`head`/identity
  `cat` pipeline caps after it, redirections stripped, wrappers
  (`timeout`, `env`, `sudo`, `bash -lc '…'`) unwrapped. Two
  producing segments, a transforming pipeline stage (`grep`,
  `sed`, `jq`, …), loops/conditionals, background jobs, heredocs,
  and stdout redirected to a file pass through verbatim.
- Fail-open and never-worse: any doubt returns the original text;
  passthrough/protected/error output is verbatim; empty output
  never synthesizes success.
- Secret redaction is stronger than upstream (upstream redacts
  nothing); stderr is appended secret-redacted instead of
  upstream-unfiltered. Failure lists are uncapped (upstream caps
  and tees). Ordering is deterministic (upstream has HashMap ties).
- Flag-injection families are semantic-equivalence on plain output,
  not byte-exact.
- Intensity levels are deprecated to on/off with fixed pipeline
  limits; the project filter source is a configured path, not a
  cwd `.rtk/` directory.
- BUSL `engine/` + `proxy/` + `plugin/` are not copied; generic
  strategies (dedup, cap, ANSI strip) are reimplemented from
  behavior or taken from Apache parts only.
