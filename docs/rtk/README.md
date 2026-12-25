# RTK rework ledger — R0 pin, fixtures, license

Status: R0-R6 (pin/fixtures, TOML engine, embedded 62-filter
catalog, handler families, router integration; legacy JSON
engine deleted, F21 closed) + R7 config/stats/API/UI/doctor
migration.

## Pin (one source, no HEAD mixing)

- Upstream: [rtk-ai/rtk](https://github.com/rtk-ai/rtk) (Rust Token Killer).
- Pin: **v1.4.0**, commit `53db0fe8254ac6589b4c7f8ff8e4d00b880a3a56`
  (verified `releases/latest` 2026-12-25; tag checkout re-verified R0).
- Method: read as text only; original code never built or run. Fixtures
  derive from inline tests only (Jayden decision 2026-12-25).
- Delta vs audit HEAD `a73d9bb`: none relied on; every count below is
  re-measured at the tag. In-tree version at tag reads 1.4.0.

## Decisions locked (Jayden + Pax gate, 2026-12-25)

- Unknown command: original passthrough; no content-detect fallback.
  Command metadata required; content fallback is a divergence needing
  fresh Jayden approval.
- Fixtures: inline-test corpus only, no sandboxed original-binary run.
- R8 user filters/trust: Jayden 2026-12-25 "Ship R8 too" —
  ships after R7; no trust system means do not ship R8.
- Excluded in-router: hooks/rewrite/init, exec, exit codes, stderr
  separation, interactive, tee/recall raw store, discover, telemetry,
  pipelines/engine/proxy. No binary/exec/shell; fail-open; never-worse;
  counts-only stats; no content logging.
- Stats estimator unified in R6 on original bytes/4 (below);
  totals discontinuity vs legacy dual estimator is stated
  here and in CHANGELOG; persisted marker landed R7.
- Refactor F21 (rtk.rs split) folded into R1-R6.

## License map at pin (file-by-file boundary)

| path at pin | license | rule for 9router-rs |
|---|---|---|
| root crate `rtk` (`src/`) | Apache-2.0 | adapt + NOTICE/provenance |
| `text/` crate | Apache-2.0 | adapt allowed, same attribution |
| `engine/` incl. `engine/builtin/*.toml` | BUSL-1.1 to 2030-09-09 | **do not copy**; clean-room |
| `proxy/` (`rtk-proxy`) | BUSL-1.1 to 2030-09-09 | **do not copy**; out of scope |
| `plugin/` crate | BUSL-1.1 (Cargo.toml; no LICENSE file in tree) | **do not copy** |

BUSL Additional Use Grant covers production use as part of RTK AI Labs'
own `rtk` binary / `rtk-proxy` daemon only; it does not cover
9router-rs. Generic strategies (dedup, cap, ANSI strip) are
reimplemented from behavior or taken from Apache parts only. Where an
expected output exists only in BUSL areas, fixtures record a
behavior-spec note, never copied text or code. Root `NOTICE` carries
the Apache attribution for material vendored from R0 onward.

## TOML catalog inventory at pin

62 files in `src/filters/`, one filter each, 62 filters, **151 inline
tests**, every filter has inline tests. Builtin files carry **no**
`schema_version` line: `build.rs` concatenates alphabetically and
prepends `schema_version = 1`, validating TOML + duplicate names.
User/project files must declare `schema_version = 1` themselves
(`TomlFilterFile.schema_version`, checked `!= 1` rejected).
`TomlFilterDef` is `deny_unknown_fields`; `match_command` required,
every other field optional/defaulted.

Schema fields (`src/core/toml_filter.rs` `TomlFilterDef`) and builtin
usage count /62:

| field | stage | used |
|---|---|---|
| `description` | metadata | 62 |
| `match_command` | routing, anchored branches | 62 |
| `exclude_command` | routing passthrough | 1 |
| `strip_ansi` | 1 | 57 |
| `replace` (pattern/replacement, `$1`) | 2 line-by-line | 0 |
| `match_output` (pattern/message/unless) | 3 blob short-circuit | 11 |
| `strip_lines_matching` | 4 drop (XOR keep) | 56 |
| `keep_lines_matching` | 4 keep-only | 1 |
| `truncate_lines_at` | 5 per-line chars | 21 |
| `head_lines` | 6 | 0 |
| `tail_lines` | 6 | 4 |
| `max_lines` | 7 absolute cap + marker | 52 |
| `on_empty` | 8 empty-result message | 26 |
| `filter_stderr` | runner merges stderr | 1 |

Pipeline order fixed: strip_ansi, replace, match_output, strip/keep,
truncate_lines_at, head/tail, max_lines, on_empty. Registry order
first-match: project `.rtk/filters.toml`, user
`~/.config/rtk/filters.toml`, builtin, passthrough. Custom files are
SHA-256 trust-gated; parse/compile errors warn + skip, never block.
In-router mapping: builtin only until R8; `filter_stderr` is a
documented no-op (tool result is one blob).

Coverage table (filter, representative command, inline tests, fields
beyond description/match_command; ansi=strip_ansi, strip/keep=
strip/keep_lines_matching, max=max_lines, empty=on_empty,
trunc=truncate_lines_at, mout=match_output, tail=tail_lines,
excl=exclude_command, stderr=filter_stderr):

| filter | command | tests | fields |
|---|---|---|---|
| ansible-playbook | `ansible-playbook` | 2 | max,ansi,strip |
| basedpyright | `basedpyright` | 3 | max,empty,ansi,strip |
| biome | `biome` | 3 | max,empty,ansi,strip |
| brew-install | `brew install` | 2 | mout,max,ansi,strip |
| bundle-install | `bundle install` | 4 | mout,max,ansi,strip |
| composer-install | `composer install` | 2 | mout,max,ansi,strip |
| df | `df` | 2 | max,ansi,trunc |
| dotnet-build | `dotnet build` | 3 | mout,max,ansi,strip |
| du | `du` | 2 | max,strip,trunc |
| fail2ban-client | `fail2ban-client` | 2 | max,strip |
| gcc | `gcc` | 4 | max,empty,ansi,strip |
| gcloud | `gcloud` | 2 | max,ansi,strip,trunc |
| hadolint | `hadolint` | 2 | max,ansi,strip,trunc |
| helm | `helm` | 3 | ansi,strip,trunc |
| iptables | `iptables` | 2 | max,strip,trunc |
| jira | `jira` | 2 | max,ansi,strip,trunc |
| jj | `jj log` | 2 | excl,max,ansi,strip,trunc |
| jq | `jq` | 2 | max,ansi,strip,trunc |
| just | `just` | 3 | max,ansi,strip,trunc |
| liquibase | `liquibase` | 4 | stderr,max,empty,ansi,strip |
| make | `make` | 3 | empty,strip,tail |
| markdownlint | `markdownlint` | 2 | max,ansi,strip,trunc |
| mise | `mise run` | 3 | max,empty,ansi,strip,trunc |
| mix-compile | `mix compile` | 2 | max,empty,ansi,strip |
| mix-format | `mix format` | 2 | max,empty |
| nx | `nx` | 2 | max,ansi,strip,trunc |
| ollama | `ollama run` | 3 | ansi,strip |
| oxlint | `oxlint` | 3 | max,empty,ansi,strip |
| ping | `ping` | 3 | ansi,strip,tail |
| pio-run | `pio run` | 2 | max,empty,ansi,strip |
| poetry-install | `poetry install` | 3 | mout,max,ansi,strip |
| pre-commit | `pre-commit` | 2 | max,ansi,strip |
| ps | `ps` | 2 | max,ansi,trunc |
| pulumi-destroy | `pulumi destroy` | 2 | empty,ansi,strip |
| pulumi-preview | `pulumi preview` | 2 | empty,ansi,strip |
| pulumi-refresh | `pulumi refresh` | 2 | empty,ansi,strip |
| pulumi-stack | `pulumi stack` | 2 | mout,empty,ansi,strip |
| pulumi-up | `pulumi up` | 2 | empty,ansi,strip |
| quarto-render | `quarto render` | 2 | mout,max,ansi,strip |
| rsync | `rsync` | 3 | mout,max,ansi,strip |
| shellcheck | `shellcheck` | 2 | max,ansi,strip |
| shopify-theme | `shopify theme push` | 2 | max,empty,ansi,strip,tail |
| skopeo | `skopeo` | 3 | max,empty,ansi,strip,trunc |
| sops | `sops` | 2 | max,ansi,strip |
| spring-boot | `mvn spring-boot:run` | 2 | keep,max,ansi |
| ssh | `ssh` | 3 | max,ansi,strip,trunc |
| stat | `stat` | 3 | max,ansi,strip,trunc |
| swift-build | `swift build` | 3 | mout,max,ansi,strip |
| systemctl-status | `systemctl status` | 2 | max,ansi,strip |
| task | `task` | 3 | max,empty,ansi,strip,trunc |
| terraform-plan | `terraform plan` | 2 | max,empty,ansi,strip |
| tofu-fmt | `tofu fmt` | 2 | max,empty,ansi |
| tofu-init | `tofu init` | 2 | max,empty,ansi,strip |
| tofu-plan | `tofu plan` | 2 | max,empty,ansi,strip |
| tofu-validate | `tofu validate` | 2 | mout,ansi |
| trunk-build | `trunk build` | 2 | max,empty,ansi,strip,tail |
| turbo | `turbo` | 3 | max,empty,ansi,strip,trunc |
| ty | `ty` | 3 | max,empty,ansi,strip |
| uv-sync | `uv sync` | 2 | mout,max,ansi,strip |
| xcodebuild | `xcodebuild` | 4 | max,empty,ansi,strip |
| yadm | `yadm` | 2 | max,ansi,strip,trunc |
| yamllint | `yamllint` | 2 | max,ansi,strip,trunc |

## Rust command modules at pin

71 non-`mod.rs` files under `src/cmds/` (84 `.rs` incl. `mod.rs`),
2,268 `#[test]` attributes in `src/cmds/`. These route before TOML;
`RUST_HANDLED_COMMANDS` in `toml_filter.rs` reserves 50 command names
(ls, tree, read, smart, git, gh, aws, psql, pnpm, err, test, json,
deps, env, find, diff, log, docker, kubectl, summary, grep, init,
wget, wc, gain, config, ctest, vitest, prisma, tsc, next, lint,
prettier, format, playwright, cargo, npm, npx, curl, discover, ruff,
pytest, mypy, pip, sqlfluff, go, golangci-lint, rewrite, bypass,
verify, learn). A TOML filter matching a reserved name never
activates upstream; R5 must reproduce the routing table.

- `cloud/` (5): `aws_cmd`, `container`, `curl_cmd`, `psql_cmd`, `wget_cmd`
- `dotnet/` (4): `binlog`, `dotnet_cmd`, `dotnet_format_report`, `dotnet_trx`
- `git/` (5): `diff_cmd`, `gh_cmd`, `git_cmd`, `glab_cmd`, `gt_cmd`
- `go/` (2): `go_cmd`, `golangci_cmd`
- `js/` (12): `bun_cmd`, `deno_cmd`, `lint_cmd`, `next_cmd`, `ng_cmd`, `npm_cmd`,
  `playwright_cmd`, `pnpm_cmd`, `prettier_cmd`, `prisma_cmd`, `tsc_cmd`, `vitest_cmd`
- `jvm/` (2): `gradlew_cmd`, `mvn_cmd`
- `php/` (11): `artisan_cmd`, `ecs_cmd`, `paratest_cmd`, `pest_cmd`, `php_cmd`, `phpstan_cmd`,
  `phpt_cmd`, `phpunit_cmd`, `pint_cmd`, `test_output`, `utils`
- `python/` (6): `mypy_cmd`, `pip_cmd`, `pytest_cmd`, `ruff_cmd`, `sqlfluff_cmd`, `uv_cmd`
- `ruby/` (3): `rake_cmd`, `rspec_cmd`, `rubocop_cmd`
- `rust/` (2): `cargo_cmd`, `runner`
- `scala/` (1): `sbt_cmd`
- `system/` (18): `ast_grep_cmd`, `constants`, `ctest_cmd`, `deps`, `env_cmd`, `find_cmd`,
  `format_cmd`, `json_cmd`, `local_llm`, `log_cmd`, `ls`, `nix_cmd`, `pipe_cmd`, `read`,
  `search`, `summary`, `tree`, `wc_cmd`

Family units: R3 git/gh/glab + system read/search family, R4
test/build/lint, R5 package/cloud/system/misc. Flag-injection
families (JSON output modes) are semantic-equivalence in-router, not
byte; text-only families claim byte where fixtures prove it.

## Fixture corpus (R0 deliverable)

`crates/router-server/tests/fixtures/rtk/toml-inline.json`: 151
fixtures, all 62 filters, extracted verbatim from inline
`[[tests.<filter>]]` at the pin (Apache-2.0). Per fixture: `id`,
`filter`, `command` (representative invocation authored to match
`match_command`, regex-validated at extraction; inline tests carry no
command), `match_command`, `input`, `expected`,
`equivalence: "byte"`, and `source` (repo, pin, commit, file, test
name, license). One fixture per line; long lines are fixture data,
not code. R2 gate: every fixture exact-pass against the vendored
catalog; R1 adds synthetic schema/pipeline edge fixtures.

Known corpus gaps for R1 (no builtin inline coverage): `replace`
stage, `head_lines` and head+tail omission markers, anchored-branch
validation, strip/keep mutual exclusion, `exclude_command` (1 user),
`keep_lines_matching` (1), `filter_stderr` (1, in-router no-op),
registry precedence/trust (R8), lossiness/recall hints (excluded).
Synthetic fixtures for these derive from `toml_filter.rs` unit-test
behavior (Apache) or authored spec, marked semantic/spec, never from
BUSL engine/proxy text.

## rust-anything record

R0 is inventory/fixtures/license only: no ported logic, no bridge or
record/replay applies. Record/replay starts R1 (TOML engine) against
this corpus; each later unit states byte vs semantic per fixture and
exact-diff counts. Savings % is not match proof.

## R1 TOML engine core (2026-12-25)

Landed `router-server::tokensaver::rtk::{mod,schema,engine,registry}`
(not wired into the request path; legacy `crate::rtk` JSON engine
stays live until R6, no embedded catalog until R2). Adapted from
pin `src/core/toml_filter.rs` + Apache `text/` `strip_ansi`/
`truncate` (NOTICE): schema v1 `deny_unknown_fields`, anchored
top-level-branch validation (inline flags allowed), strip XOR keep,
fixed 8-stage pipeline byte-exact incl. omission/truncation
markers, `match_output`/`unless`, `on_empty`, `filter_stderr`
stdout+stderr concat merge, BTreeMap name order, first-match,
builtin `schema_version = 1` prepend semantics, warn-and-skip
structured `LoadWarning`s (upstream prints; router counts/logs,
no content). Router shell in `compress`: unknown-command
passthrough (no content-detect), 10MiB input cap, never-worse
(`apply` keeps documented upstream longer-than-input exceptions:
`on_empty`, markers, `truncate_lines_at < 3`, `replace`
expansion), fail-open, lossiness metadata without tee payload
(no raw retention). User/project filters + trust absent (R8).
`toml` 1.2.3 added (latest on crates.io at change).

Record/replay: R0 corpus replayed against test-only fixture
definitions (62 files extracted verbatim at pin, concatenated
alphabetically as upstream `build.rs`; that fixture concat was
deleted in R2 once the production catalog embedded the same
files): **151/151 byte-exact** under upstream
`rtk verify` trailing-newline trimming (149/151 untrimmed; the 2
differ only by expected trailing newline). Synthetic edges for
corpus gaps (`replace` chained backrefs, head/head+tail markers,
anchored validation, strip/keep exclusion, exclude, keep,
`filter_stderr`, unless, on_empty, ANSI, unicode truncate) +
bounded deterministic fuzz (4,000 cases: malformed TOML/regex
never panic, fail-open, never-worse, unknown passthrough).
Savings % is not match proof; exact diff is.

## R2 embedded TOML catalog (2026-12-25)

Production catalog landed, still not wired into the request path
(R6) and JSON/old RTK untouched. Layout:
`crates/router-server/src/tokensaver/rtk/filters/*.toml` — 62
files, one per filter, names matching upstream, vendored
**verbatim** from pin `src/filters/` (Apache-2.0, root `NOTICE`),
inline `[[tests.*]]` preserved (151). Byte identity: every file
`cmp`-identical to the pin checkout when vendored, SHA-256 set
identical to upstream's, recorded in
`docs/rtk/builtin-filters.sha256` (verify from repo root:
`sha256sum -c docs/rtk/builtin-filters.sha256`). Never hand-edit
a vendored file; re-vendor from a new pin + regenerate hashes.
TOML data max 103 lines (`helm.toml`), 73,291 bytes total;
code files stay <=800 lines.

Embedding (`tokensaver::rtk::catalog`) mirrors upstream
`build.rs` without a build script: `BUILTIN_FILTER_SOURCES`
`include_str!` list in alphabetical file order, concatenated
lazily exactly as upstream (schema_version = 1 prepended once,
`# --- <file> ---` header per file, content, blank line) into
`builtin_toml()`. `builtin()` parses+compiles once into a static
`Registry` (compile-once, `LazyLock`); `builtin_warnings()`
keeps structured warn-and-skip events. Registry order is
`BTreeMap` filter-name order (here identical to file order:
every filter name equals its file stem), first match wins,
unknown command passthrough. `Registry::inventory()` exposes
name/description/match_command metadata in lookup order for the
R7 filters API/UI. Corpus replay now runs against this
production catalog; the R0/R1 test-only fixture concat
`tests/fixtures/rtk/builtin-filters.toml` was deleted as
redundant (same 62 files, now embedded for real).

Gate evidence: 62/62 compile, **zero load warnings of any
kind**; corpus **151/151** byte-exact under upstream verify
trimming, **149/151** untrimmed (2 differ only by expected
trailing newline); representative corpus command first-matches
its own filter for all 62 (no catalog-internal shadowing);
inventory 62 with descriptions + anchored match patterns;
unknown-command passthrough through `compress(builtin(), ..)`.
Shadow/reserved: no vendored `match_command` matches any of the
50 `RUST_HANDLED_COMMANDS` names, so zero `ShadowedReserved`
warnings at the pin. Interaction stated for R3-R5: handler
families route before TOML for reserved names upstream; when a
family lands, recheck filters whose representative command that
family claims (e.g. package/cloud/system namesakes) — the TOML
filter stays the fallback for non-reserved invocations, exactly
upstream routing. Binary size: embedded payload is the 73,291
TOML bytes plus the 62-entry source table in rodata (debug
binary measured in the R2 report; release rebuild not run for
this data-only delta).

## R3 git/search/read handler families (2026-12-25)

Landed `tokensaver::rtk::handlers::{mod,diff,git,forge,search,
read,system,manifest}` (not wired into the request path; R6;
legacy JSON RTK untouched). Pure `command + stdout/stderr ->
output + metadata` transformers adapted from pin Apache
`src/cmds/git/{git,gh,glab,diff}_cmd.rs` and
`src/cmds/system/{search,find_cmd,ls,tree,read,wc_cmd,log_cmd,
json_cmd,env_cmd,deps,summary}.rs` (text-only, never built/run).
`compress_with_handlers`: claimed names route before TOML,
unclaimed shapes fall back to TOML, unknown passthrough;
shell-words parsing (quotes/escapes/`VAR=` prefix/basename,
compound operators unclaimed, no exec/shell); 10MiB cap,
never-worse, fail-open, stderr preserved verbatim appended,
error diagnostics never compacted, lossiness metadata, no
content logging/retention (tee hints dropped everywhere).

Coverage: 19 claimed names = 14 of the 50 reserved
(`git gh grep find ls tree read diff log json env deps
summary wc`) + plain spellings upstream rewrites (`glab rg
cat head tail`). Remaining 36 reserved are R4/R5 (`smart aws
psql pnpm err test docker kubectl init wget gain config ctest
vitest prisma tsc next lint prettier format playwright cargo
npm npx curl discover ruff pytest mypy pip sqlfluff go
golangci-lint rewrite bypass verify learn`). Shadow recheck:
no builtin TOML `match_command` matches any claimed/reserved
name (zero `ShadowedReserved`, asserted in tests); TOML stays
fallback for unclaimed shapes of claimed names.

Byte-exact on shaped output (upstream inline-test shapes
replayed): `compact_diff` (100/hunk, leading-context budget,
`+a -d`, truncation notes), porcelain status, injected-format
log filter, branch/stash/commit/checkout confirmations,
gh/glab `format_*` on injected JSON, pr checks table, grep
`file\0line:` form + `clean_line`/`compact_path`/fold prefix,
find grouped render, `ls -l` `compact_ls`, tree summary
drop, read windows/smart-truncate/line-numbers, wc formats,
log dedup summary, JSON compact/schema, env categories,
deps manifest summaries, summary heuristics.

Semantic divergences (flag injection impossible in-router;
plain output mapped, never claimed byte): long `git status`
(state/detached + hint-strip, no porcelain/`status_max_*`
caps), plain `git log` entries/oneline (limit 10, width 80),
`git diff` without injected `--stat` header, gh/glab plain
tables (list cap + `… +N more` only), grep plain
`file:line:` parsing (caps 25/file, 200 total; unparseable
majority passthrough), find noise-dir drop disclosed as
filtered count, plain `ls` names, tree noise-subtree prune,
`cat`/`head`/`tail` passthrough (read default level none /
already windowed), standalone `diff` unified -> compact
(file-pair comparison excluded, needs files), `env`
secret-named values redacted, `summary` success inferred
(no exit code), `deps` from printed manifest text (no dir
scan), write-action `ok` only on success-shaped output,
`git add` silence preserved (no stat probe). Excluded as
before: exec/hooks/rewrite/exit/stderr separation/tee/
interactive/discover/telemetry; `gt`, `smart`, `ast-grep`
not in R3 scope.

Gate evidence in the R3 report: cargo exact delta from 344,
clippy workspace all-targets pedantic `-D warnings`, fmt,
corpus 151/151, routes/config untouched, isolated serve
smoke. Fixtures: 26 new handler tests (byte shapes above +
semantic plain variants labeled in test names/comments).

## R4 test/build/lint handler families (2026-12-25)

Landed `tokensaver::rtk::handlers::check::{mod,diag,rust,go,
python,js,jvm,lang,shaped}` (not wired into the request path; R6;
legacy JSON RTK untouched). Pure transformers adapted from
pin Apache `src/cmds/{rust,go,python,js,jvm,dotnet,php,ruby,
scala}` + `system/ctest_cmd.rs` (text-only, never built/run).
Claimed names route before TOML, unclaimed shapes fall back
to TOML, unknown passthrough; 10MiB cap, never-worse,
fail-open, stderr appended verbatim, no content logging.

Coverage: 39 claimed names = 15 more of the 50 reserved
(`cargo go golangci-lint pytest ruff mypy sqlfluff vitest
tsc next lint prettier playwright prisma ctest`; R3+R4 =
29/50) + plain spellings (`cargo-nextest jest mocha eslint
flake8 ng gradle gradlew mvn mvnw sbt dotnet phpunit
paratest pest phpstan pint ecs artisan rspec rubocop rake
python/python3 -m <module>`). Remaining 21 reserved are R5
(`smart aws psql pnpm err test docker kubectl init wget
gain config format npm npx curl discover pip rewrite bypass
verify learn`). Shadow recheck: zero `ShadowedReserved`
warnings; `dotnet build` and `mvn spring-boot:run` shapes
are unclaimed and fall back to their vendored TOML filters
(asserted); `biome`/`oxlint`/`ty`/`basedpyright` stay TOML
upstream and are not claimed. `format`/`test`/`err`
meta-wrappers (exec upstream) stay R5.

Byte-shaped on shaped/native output: cargo test aggregate,
cargo build/check success+diagnostic blocks, clippy header/
grouping, nextest summary, `go test -json` and golangci
JSON grouping, pytest summary/failure format, ctest
success/failure/no-tests formats, sbt test summary, PHPUnit
header counts, and shaped-JSON renderers (ruff/sqlfluff/
eslint top-rules/files/violations, phpstan/rspec/rubocop
grouped, vitest/jest/playwright `PASS (p) FAIL (f)` with
dependency frames stripped). Maven without an English
BUILD footer and gradle verbose shapes pass through
unfiltered, upstream guards. Semantic plain mapping
(flag injection impossible in-router): go test plain
(detail-before-`--- FAIL` buffered, package lines exact,
no passed count invented), golangci/ruff/eslint/vitest/
jest/playwright plain, tsc/mypy/flake8/sqlfluff/phpstan/
rubocop grouped diagnostics (every `file:line` kept),
gradle/maven/sbt failed-task/`[ERROR]` lines + summary
exact, dotnet test/phpunit/pest/rspec/mocha failures-only
+ summary exact, next/ng/prisma/prettier error lines.
Mocha has no upstream module; same failures-only shape.

Divergences stated: failure/diagnostic lists uncapped
(upstream `CAP_*` + tee hint; no tee store in-router, never
hide failures — bodies line-capped with explicit markers);
deterministic rule ordering (upstream `HashMap` ties);
success never synthesized from empty/unrecognized stdout
(diagnostics may sit in stderr, appended verbatim; check
families are exempt from the R3 error-shaped passthrough
because failures-only compaction is their job and they
preserve headers/locations/summaries); exit-code branches
(`failed (exit N)`, golangci exit 1->0) unavailable;
`cargo install` success/error shapes included with the
cargo family. Fixtures: 14 new tests (`byte_*` shaped,
`semantic_*` plain) incl. 25-failure never-hide, stderr
verbatim, TOML shadow fallback, unknown passthrough;
corpus 151/151 unchanged.

## R5 package/cloud/system handler families (2026-12-25)

Landed `tokensaver::rtk::handlers::ops::{mod,package,
cloud,container,net,wrapper,tests}` (not wired into the
request path; R6; legacy JSON RTK untouched). Pure
transformers adapted from pin Apache `src/cmds/{js,
python,cloud,system}` (text-only, never built/run).
Claimed names route before TOML, unclaimed shapes fall
back to TOML (`uv sync`, `poetry install` filters),
unknown passthrough; 10MiB cap, never-worse, fail-open,
stderr appended verbatim, no content logging.

**Recount correction:** `RUST_HANDLED_COMMANDS` at the
pin has **51** entries, not 50 as R0-R4 ledgers said
(miscount inherited from the audit; list itself was
verbatim). R3 14 + R4 15 + R5 14 = **43/51 claimed**;
the remaining 8 are CLI-meta excluded in-router.
Claimed plain spellings beyond reserved: R3 `glab rg
cat head tail`, R4 `cargo-nextest jest mocha eslint
flake8 ng gradle gradlew mvn mvnw sbt dotnet phpunit
paratest pest phpstan pint ecs artisan rspec rubocop
rake python/python3 -m <module>`, R5 `yarn bun bunx
deno pip3 uv oc gt ast-grep nix`. Shadow recheck: zero
`ShadowedReserved` warnings (asserted); no builtin TOML
`match_command` matches any claimed/reserved name, and
the 62-filter TOML inventory table above is unchanged
(62 files, 151 inline tests, corpus 151/151).

Reserved routing table, complete (51):

| name | routing |
|---|---|
| ls | handler R3 |
| tree | handler R3 |
| read | handler R3 |
| smart | handler R5 |
| git | handler R3 |
| gh | handler R3 |
| aws | handler R5 |
| psql | handler R5 |
| pnpm | handler R5 |
| err | handler R5 |
| test | handler R5 |
| json | handler R3 |
| deps | handler R3 |
| env | handler R3 |
| find | handler R3 |
| diff | handler R3 |
| log | handler R3 |
| docker | handler R5 |
| kubectl | handler R5 |
| summary | handler R3 |
| grep | handler R3 |
| init | excluded — hook/agent registration + config write (exec/filesystem) |
| wget | handler R5 |
| wc | handler R3 |
| gain | excluded — stats store read (dashboard equivalent R7; no tracking DB in-router) |
| config | excluded — config file read/write (dashboard/config API R7) |
| ctest | handler R4 |
| vitest | handler R4 |
| prisma | handler R4 |
| tsc | handler R4 |
| next | handler R4 |
| lint | handler R4 |
| prettier | handler R4 |
| format | handler R5 |
| playwright | handler R4 |
| cargo | handler R4 |
| npm | handler R5 |
| npx | handler R5 |
| curl | handler R5 |
| discover | excluded — agent-history session scan (no session access in-router) |
| ruff | handler R4 |
| pytest | handler R4 |
| mypy | handler R4 |
| pip | handler R5 |
| sqlfluff | handler R4 |
| go | handler R4 |
| golangci-lint | handler R4 |
| rewrite | excluded — hook command rewriting before exec (command already ran) |
| bypass | excluded — exec unfiltered (unknown/passthrough already verbatim) |
| verify | excluded — runs TOML inline tests (corpus test in CI, not a command transform) |
| learn | excluded — learns corrections from session history (no session access) |

Cmds-module map, complete (71 non-`mod.rs` files):
cloud 5/5 implemented R5 (`aws_cmd container curl_cmd
psql_cmd wget_cmd`); dotnet `dotnet_cmd` R4, `binlog
dotnet_format_report dotnet_trx` support parsers behind
R4 dotnet shapes, no standalone command; git `diff_cmd
gh_cmd git_cmd glab_cmd` R3, `gt_cmd` R5 semantic;
go 2/2 R4; js `lint next ng playwright prettier prisma
tsc vitest` R4, `bun deno npm pnpm` R5; jvm 2/2 R4;
php `artisan ecs paratest pest phpstan phpunit pint`
R4, `php_cmd phpt_cmd test_output utils` support/exec
runners behind R4 shapes, no standalone claim; python
`mypy pytest ruff sqlfluff` R4, `pip uv` R5; ruby 3/3
R4; rust `cargo_cmd` R4, `runner` support (err/test
wrappers R5); scala `sbt_cmd` R4; system `ctest` R4,
`deps env find json log ls read search summary tree wc`
R3, `ast_grep_cmd format_cmd local_llm nix_cmd` R5,
`constants` support table (noise dirs, R3), `pipe_cmd`
excluded (stdin pipeline exec/filter chaining; printed
output passes through). Implemented/support/excluded
accounts for 71/71; TOML-only families (`biome oxlint
ty basedpyright poetry` + 62-filter catalog) stay TOML
exactly as upstream.

Byte-shaped on shaped input: npm line filter, pnpm
install/failure + JSON list/outdated, bun pkg/`pm ls`,
deno lint/check, pip JSON list/outdated, aws JSON
filters (sts/ec2/ecs/rds/cfn+events/lambda/iam/logs/
dynamodb/s3api/eks/sqs/security-groups), kubectl
`-o json` pods/services, docker/compose `--format` tab
rows, psql table/expanded, black format. Semantic
plain mapping (flag injection impossible in-router):
pnpm/pip plain tables, yarn (no upstream handler;
npm-shaped), pip install/show, uv run without exit
code (error-shaped takes diagnostics branch, else
50-line/500-char cap; empty never synthesizes `ok`),
aws generic structured JSON minify + s3 ls/transfer,
docker/kubectl plain tables, log dedup + tail-100
(upstream `--tail 100` injection), curl non-JSON
500-byte cap (upstream TTY-only; agent is the reader)
+ header keep, wget one-liner (size parsed from log,
upstream stats the file), smart heuristic on printed
content (upstream reads the file), err/test
diagnostics/failures extraction (upstream execs),
format shape-detect (upstream project-file detect),
gt/ast-grep/nix printed-output filters. Deterministic
ordering where upstream iterates HashMaps (pnpm deps
sorted). Failure lists capped with explicit overflow
markers; errors preserved, never hidden.

Secrets (stronger than upstream, which redacts
nothing): transformed output is redacted in the ops
shell — auth/cookie/api-key headers, secret-named
`key=value`/`key: value`, AWS `AKIA`/`ASIA` key ids,
Bearer tokens, URL userinfo; aws
`secretsmanager get-secret-value` emits name/ARN/
version only, never the value; generic aws/curl JSON
secret-named keys masked recursively; psql
secret-named columns masked; curl request echo (`>`
lines) dropped; `aws configure` claimed so credential
display is redacted. (R6 update: appended stderr is
secret-redacted with the transform; passthrough shapes
stay verbatim — see R6 section.) Lossiness: caps/dedup/summaries drop lines
with explicit `… +N more` markers; no tee/recall store.

Fixtures: 16 new tests (`byte_*` shaped, `semantic_*`
plain) incl. secret-redaction legs, excluded-meta +
unknown passthrough, stderr verbatim; corpus 151/151
unchanged. Gate evidence in the R5 report: cargo exact
delta from 384, clippy workspace all-targets pedantic
`-D warnings`, fmt, routes/config untouched, isolated
serve smoke.

## R6 router integration replace (2026-12-25)

Wired `tokensaver::rtk::integration::compress_messages`
into `forward::attempt` (bypass header -> RTK -> personas,
once per request, fusion legs never re-run it, savings on
the main/judge activity row only) and deleted the legacy
engine: `crates/router-server/src/rtk.rs` (2,786 lines,
6 tests) + `rtk_filters/` (68 JSON). F21 folded/closed.

- Command metadata required: recovered from the assistant
  tool call matching each result id — chat `tool_calls`
  (function or flat), Responses `function_call`, Anthropic
  `tool_use`; argument keys `command`/`cmd`/`script`/
  `CommandLine`, argv arrays, one nesting level
  (`input`/`args`/`arguments`/`params`). Bare non-JSON
  argument strings are never guessed. No command or
  unknown command: verbatim passthrough, no content-detect,
  no generic truncation (Jayden decision).
- Tool-output text only (chat `role=tool`, Responses
  `function_call_output`, Anthropic `tool_result` blocks
  and top-level items, string or text parts).
  Protected agent tools (read/edit/grep/glob/…) and
  error-shaped results (`is_error`, `status=error`,
  `Error:`/`Exception:`/traceback prefixes) skip whole.
- No 500B floor (original has none): small outputs go
  through never-worse; documented exceptions are
  `on_empty`/omission markers inside the pipeline
  (still bounded by `compress` never-worse) and secret
  redaction lengthening a short masked value.
- Fail-open: leaf panic/error returns original text;
  10MiB cap; no content logging/retention.
- Secrets: transformed output is credential-redacted in
  `compress_with_handlers` for every family (stdout
  transform + appended stderr; TOML path included).
  Passthrough/protected/error output is verbatim by
  design — the router does not rewrite output it did
  not claim. Stronger than upstream, which redacts
  nothing.
- Stats: keys are original handler/filter names
  (`cargo-test`, `git-status`, `make`, …); persisted
  shape unchanged so old activity rows decode (legacy
  Go ids remain in old rows). Estimator unified on
  original bytes/4 per leaf, request total = sum of
  leaves; legacy whole-body vs per-leaf dual estimator
  is gone. **Discontinuity:** `tokensSaved` totals
  before/after R6 are not directly comparable.
  Persisted discontinuity marker + per-filter enable
  map are R7.
- Config: plugin toggle default-off preserved; intensity
  levels deprecated (original is on/off). Stored
  `plugins.rtk.level` and flat `rtkIntensity` heal to
  neutral on load/write/persist; settings view reports
  compat `rtkIntensity: "standard"`; writes of any
  intensity are tolerated and healed. Legacy
  `rtkMode`/`rtkMaxLines`/`rtkMaxChars`/`rtkDeduplicate`/
  `rtkCategories`/`rtkFilters`/`rtkRawRetention` raw
  fields round-trip untouched but no longer drive the
  engine (R7 migration maps/drops them logged).
- API: routes unchanged. `POST /api/tokensaver/rtk/test`
  takes `{text, command?, stderr?}` (legacy `config`
  accepted, ignored); compat response fields kept,
  `detectedCategory`/`matchedFilter` carry the original
  handler/filter name; new `command`/`passthrough`/
  `lossiness`/`engine`/`estimator`. No command answers
  verbatim with `passthrough: "no-command"`.
  `GET /api/tokensaver/rtk/filters` returns 62 TOML
  entries + 82 claimed handler commands (144 total)
  with compat `id`/`label`/`category`/`description`/
  `priority: 0`/`enabled: true` plus `kind` and
  `matchCommand`/`commands`; top-level `count`/
  `tomlFilters`/`handlerCommands`/`engine`/`estimator`/
  `deprecatedLevels`.
- Dashboard panel: toggle + read-only catalog + test
  bench with command input; intensity/mode/limit/
  category/filter-toggle/retention controls removed
  (they drove nothing in the original engine).

Gate: cargo workspace 401 (400 baseline - 6 deleted
legacy tests + 7 new integration tests), RTK targeted
75 incl. corpus 151/151, clippy workspace all-targets
pedantic `-D warnings` complete, fmt clean, routes
inventory unchanged (handler signatures only), fresh
isolated serve smoke (RTK off/on, settings GET/PUT,
login/models — legs in the R6 report).

## R7 config/stats/API/UI/doctor (2026-12-25)

- Enable map: raw `rtkFilterEnabled` sparse map
  catalog-id -> bool; absent = enabled (default all
  enabled), only `false` entries for known ids (62
  TOML names + 82 handler commands = 144) persist.
  Unknown names/non-bool values drop on heal. A
  disabled handler command or TOML filter passes
  through verbatim (`passthrough: "disabled"` on the
  test bench; request path identical). Plugin toggle
  stays default-off; bypass/unknown passthrough
  unchanged. Mutations ride the existing dashboard
  auth/CSRF gate; no new routes.
- Legacy heal (settings write + import persist it;
  request path maps in-memory so a legacy file works
  before its first write; export carries the healed
  shape): `rtkFilters` old ids map by exact namesake,
  else handler-prefix (`git-status` -> `git`),
  `test-<handler>`, or curated specials
  (`shell-ls` -> `ls`, `json-output` -> `json`, …),
  else dropped; `rtkCategories`
  (git/build/test/package/docker/system) map to that
  family's handler commands; `rtkMode`/`rtkMaxLines`/
  `rtkMaxChars`/`rtkDeduplicate`/`rtkRawRetention`/
  `rtkIntensity` drop (original is on/off, fixed
  pipeline limits, no raw retention). Mapped/dropped
  counts are logged. Settings view never echoes the
  legacy keys; `rtkIntensity: "standard"` compat
  field kept, everything else legacy is breaking-
  removed from the view (stored values heal away).
- Stats marker: raw `rtkStatsMarker`
  `{version: 2, estimator: "bytes/4", sinceMs}`
  stamped on first healed write/import, never
  rewritten once valid, never invented on export.
  Totals are preserved across the R6 estimator
  break; the marker states pre-marker runs may mix
  the legacy dual estimator. Activity/rollup rows
  decode old and new unchanged (shape never changed;
  legacy Go ids remain in old rows).
- Gain: `GET /api/analytics/compression` adds
  `rtkGain` (estimator, totalTokensSaved, runs,
  avgSavingsPct, top-10 byFilter, discontinuity
  note) in both empty and populated shapes; existing
  fields untouched. Panel shows gain + marker +
  discontinuity, catalog search + kind filter
  (all/TOML/handlers/disabled) and per-entry toggles
  writing the sparse map.
- Filters API entries carry real `enabled`;
  top-level `disabledCount` + `statsMarker` added.
  Test bench honors the enable map.
- Doctor: `rtk:` line — enabled/disabled, catalog
  62 TOML + 82 handlers (144), disabled names,
  catalog warnings, stats marker, user filters not
  configured (R8). Activity savings suffix unchanged.

Original `~/.config/rtk/config.toml` mapping:

| original section | 9router-rs equivalent |
|---|---|
| `[tracking]` SQLite gain/recall | activity counts + `rtkGain`; no recall store, counts only |
| `[display]` | dashboard panel (gain/catalog/bench) |
| `[filters]` ignore dirs/files | per-filter enable map `rtkFilterEnabled`; user TOML is R8 |
| `[retriever]` tee/recall | excluded in-router (no raw retention) |
| `[telemetry]` | excluded (none) |
| `[hooks]` rewrite/init | excluded (router sees tool results) |
| `[limits]` per-command caps | fixed handler/TOML pipeline limits, not configurable |
| `[awareness]` | excluded (agent-side) |
| env `RTK_DISABLED` / `RTK_NO_TOML=1` | plugin toggle default-off + bypass header; per-filter map covers NO_TOML by disabling TOML ids |

## R8 user/project TOML filters + SHA-256 trust (2026-12-25)

Jayden: ship it. Original registry order project
`.rtk/filters.toml` -> user `~/.config/rtk/filters.toml`
-> builtin, first-match, SHA-256 trust-gated, is mapped
in-router (no cwd project): user =
`<data_dir>/rtk/filters.toml`, project = raw setting
`rtkProjectFiltersPath` naming a `filters.toml` file
(absolute, or relative to the data dir and unable to
escape it; unset = no project source). Precedence
project > user > builtin; handlers still route before
TOML, so a custom filter matching a claimed handler
command only fires on shapes the handler leaves
unclaimed (shadow-handler + shadowed-reserved +
shadow-builtin warnings surface in API/panel/doctor).

- Trust: hashes persist in `<data_dir>/rtk/trusted.json`
  (0600, atomic tmp+rename). Status per source:
  missing / untrusted / trusted / changed (edited after
  trust) / invalid. Only trusted sources enter the
  merged registry; untrusted/changed/invalid silently
  skip on the request path (never prompt, never block),
  exactly upstream. Corrupt trust store fails open to
  builtin-only with a `trust-store-corrupt` warning.
- API: `GET /api/tokensaver/rtk/filters` adds `sources`
  (status, path, hash + prefix, trusted prefix, filter
  names/ids, structured warnings) and `customFilters`;
  trusted custom filters join the catalog as
  `kind: "custom"` with namespaced ids
  `user:<name>` / `project:<name>` (enable map +
  stats keys; disabling one passes that command
  verbatim, builtin is not retried). Bench answers
  `source: project|user|builtin|handler|null`.
  `POST /api/tokensaver/rtk/trust`
  `{source, action: trust|revoke}` pins/drops the
  current hash; dashboard auth + CSRF ride the `/api/*`
  gate. Panel lists sources with hash prefixes,
  warnings, Trust/Re-trust/Revoke, project-path input,
  and a Custom catalog kind.
- Safety: schema_version=1 required; basename must be
  `filters.toml`; canonical file must stay under the
  configured root (symlink escape rejected); bounds
  256KiB file, 64 filters/source, 1024-char patterns/
  texts, 64 rules/filter, line caps <= 1,000,000;
  per-filter bound/compile/unanchored failures drop
  only that filter, whole-file failures skip the
  source. Warnings are codes + filter names only —
  never file content or parser snippets. No exec/shell.
- Reload: request path content-hash-checks (SHA-256
  of both sources + trust store + project-path
  setting) behind a process cache and reparses on
  change — mtime+length missed same-length edits
  inside one coarse Android/Termux mtime tick (device
  FAIL 2026-12-25: trust 200, bench still untrusted);
  trust/revoke also invalidate the cache outright,
  dashboard reads force a fresh load. Doctor `rtk:`
  line ends
  with per-source status/filter/warning counts.

## R9 fuzz/perf/ledger + device prep (2026-12-25)

### Landed ledger (main SHAs)

| unit | landed main | what |
|---|---|---|
| F5 (pre) | `d1c494e` | forward executor split; RTK base |
| R0 | `c14136d` | pin v1.4.0 `53db0fe`, 151 fixtures, license |
| R1 | `b65ffc1` | TOML schema-v1 engine, 8-stage byte-exact |
| R2 | `154d1f9` (+`0b9e5af` delete) | 62 TOML vendored verbatim, embedded |
| R3 | `6ea3983` | git/search/read handler families |
| R4 | `e9153aa` | test/build/lint handler families |
| R5 | `fc8b997` | package/cloud/system + coverage table |
| R6 | `0759bca` (+deletes to `c952d8f`) | wiring; legacy JSON engine deleted |
| R7 | `e24971a` | enable map, gain, marker, doctor |
| R8 | `0522028` | user/project TOML + SHA-256 trust |
| R9 | this unit | fuzz/perf/ledger/device batch prep |

Coverage final: 62 TOML filters (151 inline fixtures,
byte-exact under upstream verify trimming, 149/151
untrimmed), 82 claimed handler commands, reserved
`RUST_HANDLED_COMMANDS` 43/51 claimed, 8 excluded
CLI-meta (`init gain config discover rewrite bypass
verify learn`, reasons in R5 table). Catalog API
144 = 62 + 82 before custom sources.

Divergences (complete list; detail per unit above):
flag-injection families are semantic-equivalence on
plain output, not byte; no exec/hooks/rewrite/init/
discover/telemetry; no tee/recall raw store (counts
only); exit codes unavailable; stderr appended
secret-redacted instead of upstream-unfiltered;
secret redaction stronger than upstream (upstream
redacts nothing), passthrough/protected/error verbatim;
failure lists uncapped vs upstream cap+tee;
deterministic ordering vs upstream HashMap ties;
empty output never synthesizes success; stats
estimator unified bytes/4 with R7 discontinuity
marker (pre-R6 totals not comparable); intensity
levels deprecated to on/off; custom project source is
a configured path, not cwd `.rtk/`; BUSL
`engine/`+`proxy/`+`plugin/` not copied (clean-room
behavior only), Apache parts adapted with root
`NOTICE` + per-file provenance.

Config/stats/trust usage: plugin toggle `rtkEnabled`
default-off, bypass header
`X-9Router-Token-Saver: off|0|false|bypass`,
per-filter sparse `rtkFilterEnabled` (absent =
enabled), gain at `GET /api/analytics/compression`
`rtkGain`, bench `POST /api/tokensaver/rtk/test`
`{text, command?, stderr?}`, catalog
`GET /api/tokensaver/rtk/filters`, trust
`POST /api/tokensaver/rtk/trust`
`{source, action: trust|revoke}`; user filters
`<data_dir>/rtk/filters.toml`, project raw setting
`rtkProjectFiltersPath`, trust pins
`<data_dir>/rtk/trusted.json` 0600; edited file =
`changed`, silently skipped until re-trusted.

### Fuzz (R9, deterministic, bounded)

New `fuzz_tests.rs`, 14,100 cases + 4,000 existing
R1: handlers 6,000 (claimed/TOML/unknown/garbage
commands, random shapes, planted secrets), TOML soup
4,000 (malformed schema/regex, unicode, 200KB lines),
custom bounds/trust churn 600 (soup, >256KiB file,
trust/revoke), integration extraction 3,000
(chat/Responses/Anthropic, arg encodings, id mismatch,
protected tools), check never-hide 500 (planted pytest
failures). Invariants: no panic, unknown/no-command
verbatim, never-worse (redaction/marker slack only),
transformed output secret-free, failure headers
preserved, untrusted custom never transforms.

Bugs found + fixed with the fuzz as regression:
(1) pytest `FAILED` lines outside FAILURES/short-
summary sections were dropped while a failed summary
rendered an empty Failures list — now collected.
(2) Secret redaction checked only the first `=`/`:` per
line, leaking `api_key=` after a `===` banner on
handler-joined lines — now scans all separators and
all Bearer tokens. (3) Word-splitting renders put
`Bearer` and its token on separate lines — bare token
line after Bearer/Authorization now masked.

### Perf (local release, x86_64 sandbox, 2026-12-25)

Measured with a throwaway release example over the
public API (deleted after measuring; LTO profile as
shipped). Registry compile-once first access
15.6ms (62 TOML parse+regex compile), cached access
29ns. Per-request compress: git status 200 files
0.206ms, cargo test 400 tests 0.037ms, 1MiB docker
logs 1.44ms (plan cap 25ms/1MiB leaf — 17x headroom
on sandbox CPU; Redmi will be slower, device batch
is the real check), 1MiB unknown passthrough
0.042ms (clone only), make TOML fallback on 100KB
0.255ms, custom stat-cache hit 4.4us. Embedded
catalog 73,291 bytes TOML; legacy engine removed in
R6 was 198,872 bytes source (rtk.rs + 68 JSON).
Release binary delta vs pre-RTK not rebuilt locally
(full LTO rebuild both sides); example binary
linking router-server: 3,145,216 bytes stripped.

### Device checklist

Batch: `~/workspace/rtk-device-batch.fish` (one fish
paste; auto-selects the android-artifact run by
headSha `0522028…`, verifies sha256 + attestation,
isolated data dir, port parsed from the start line).
Legs: health/models, login default, RTK off default,
bench no-command verbatim, enable, bench cargo-test /
git-status / unknown verbatim, filters 144 + sources,
user filter untrusted verbatim -> trust -> transform
`source=user` -> edit -> changed verbatim -> re-trust,
disable `user:frob` verbatim, restore RTK off,
doctor `rtk:` line, stop server, cookie jar removed.
No Actions dispatch in the batch (manual dispatch
first if no run exists for the headSha). Device PASS
is Jayden-reported; until then R9 is local-gate only.
